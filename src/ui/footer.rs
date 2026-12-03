use super::*;

// Keys are ordered for reading across a row, starting with the playback controls.
const KEYS: &[(&str, &str)] = &[
    ("F11 / ↵", "Fullscreen"),
    ("I", "Live setup"),
    ("G", "Frame gen"),
    ("R", "RTX VSR"),
    ("Hold C", "Compare"),
    ("O", "Performance"),
    ("F8", "Save hitch"),
    ("F9", "Rewind"),
    ("F4", "Save clip"),
    ("F5", "Screenshot"),
    ("F7", "Protect HUD"),
    ("Hold F6", "Full HUD"),
    ("S", "Filter"),
    ("M", "Mute"),
    ("↑ ↓", "Volume"),
    ("F10", "Settings"),
    ("P", "Profiles"),
    ("1–9", "Load profile"),
    ("H", "Toolbar"),
    ("Esc", "Back"),
];

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Layout {
    dpi: i32,
    width: i32,
    keys_width: i32,
    pub stats_width: i32,
    content_y: i32,
    pub control_y: i32,
    pub height: i32,
}

impl Layout {
    pub fn new(
        width_px: i32,
        dpi: i32,
        settings: &Settings,
        docked: bool,
        peek: bool,
        bar_height: i32,
    ) -> Self {
        let width = width_px * 96 / dpi;
        let inner = (width - 36).max(1);
        let wing = (inner - super::BAR_WIDTH) / 2 - 14;
        let stacked = wing < 320 && (settings.show_keybinds || docked);
        let side = if stacked && settings.show_keybinds && docked {
            (inner - 14) / 2
        } else if stacked {
            inner
        } else {
            wing
        };
        let keys_width = if settings.show_keybinds {
            side.max(1)
        } else {
            0
        };
        let stats_width = if docked { side.max(1) } else { 0 };
        let key_rows = if keys_width > 0 {
            (KEYS.len() as i32 + Self::key_cols(keys_width) - 1) / Self::key_cols(keys_width)
        } else {
            0
        };
        let items = (settings.hud_timing as i32) * 5
            + settings.hud_cpu as i32
            + (settings.hud_memory as i32 + settings.hud_gpu as i32) * 2;
        let cols = Self::stat_cols(stats_width);
        let stat_rows = if docked {
            (items.max(1) + cols - 1) / cols
        } else {
            0
        };
        let compact = settings.hud_compact && !peek;
        let plot_height = if docked && settings.hud_pacing && !compact {
            PLOT_HEIGHT
        } else {
            0
        };
        let rows_height = (key_rows * 21).max(if compact && docked {
            19
        } else {
            stat_rows * 19 + plot_height
        });
        let height = if stacked {
            bar_height + 6 + rows_height
        } else {
            bar_height.max(rows_height)
        };
        Self {
            dpi,
            width,
            keys_width,
            stats_width,
            height,
            control_y: if stacked {
                0
            } else {
                (height - bar_height) / 2
            },
            content_y: if stacked { bar_height + 6 } else { 0 },
        }
    }
    fn key_cols(w: i32) -> i32 {
        (w / 113).clamp(1, 7)
    }
    fn stat_cols(w: i32) -> i32 {
        (w / 144).clamp(1, 5)
    }
    pub fn pixels(self, dip: i32) -> i32 {
        (dip * self.dpi + 48) / 96
    }
}

fn draw(canvas: &Canvas, layout: Layout, view: &View) {
    let c = Canvas {
        base_width: layout.width.max(1),
        base_height: layout.height.max(1),
        ..*canvas
    };
    chrome::fill(c.surface, c.rect(0, 0, c.base_width, c.base_height), BLACK);
    let space = layout.height - layout.content_y;
    if layout.keys_width > 0 {
        let cols = Layout::key_cols(layout.keys_width);
        let cell = (layout.keys_width / cols).min(135);
        let rows = (KEYS.len() as i32 + cols - 1) / cols;
        let top = layout.content_y + (space - rows * 21) / 2;
        for (i, &(key, action)) in KEYS.iter().enumerate() {
            let i = i as i32;
            let x = 18 + i % cols * cell;
            let y = top + i / cols * 21;
            let key_width = if key.chars().count() > 4 {
                43
            } else if key.chars().count() > 1 {
                28
            } else {
                18
            };
            c.round(c.rect(x, y + 2, x + key_width, y + 19), 6, BUTTON, STROKE);
            c.text(
                c.rect(x, y + 1, x + key_width, y + 19),
                key,
                BLUE,
                11,
                650,
                true,
            );
            c.text(
                c.rect(x + key_width + 3, y, x + cell - 2, y + 21),
                action,
                MUTED,
                12,
                500,
                false,
            );
        }
    }
    if layout.stats_width > 0 {
        let cols = Layout::stat_cols(layout.stats_width);
        let x0 = layout.width - 18 - layout.stats_width;
        if view.compact_hud && !view.hud_peek {
            c.text(
                c.rect(x0, layout.content_y, x0 + layout.stats_width, layout.height),
                &view.compact_reading,
                PINK,
                12,
                600,
                false,
            );
            return;
        }
        let cell = layout.stats_width / cols;
        let mut items = Vec::new();
        if let Some(r) = view.rates {
            items.extend([
                (format!("Input  {:.1} FPS", r.input), BLUE),
                (format!("Output  {:.1} FPS", r.output), PINK),
                (r.game_label(), MUTED),
                (format!("Generated  {:.1} FPS", r.generated), MUTED),
            ]);
        }
        items.extend(view.dock_stats.iter().cloned().map(|s| (s, MUTED)));
        if items.is_empty() {
            items.push((view.stats.first().cloned().unwrap_or_default(), MUTED));
        }
        let rows = (items.len() as i32 + cols - 1) / cols;
        let plot_height = if view.pacing_plot.is_some() {
            PLOT_HEIGHT
        } else {
            0
        };
        let top = layout.content_y + (space - rows * 19 - plot_height).max(0) / 2;
        for (i, (text, color)) in items.iter().enumerate() {
            let i = i as i32;
            let x = x0 + i % cols * cell;
            let y = top + i / cols * 19;
            c.text(
                c.rect(x, y, x + cell - 2, y + 19),
                text,
                *color,
                12,
                600,
                false,
            );
        }
        if let Some(plot) = &view.pacing_plot {
            draw_pacing(&c, x0, top + rows * 19, layout.stats_width, plot);
        }
    }
}

pub(super) unsafe extern "system" fn proc(window: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        if let Some(shared) = window_data(window, msg, l) {
            match msg {
                WM_ERASEBKGND => return LRESULT(1),
                WM_PAINT => {
                    paint_window(window, |c| {
                        draw(c, shared.footer.get(), &shared.view.borrow())
                    });
                    return LRESULT(0);
                }
                WM_RBUTTONUP => {
                    shared.commands.borrow_mut().push(Command::Settings);
                    return LRESULT(0);
                }
                _ => {}
            }
        }
        DefWindowProcW(window, msg, w, l)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_dock_reserves_graph_space_only_while_peeking() {
        let settings = Settings {
            show_keybinds: false,
            hud_compact: true,
            hud_pacing: true,
            hud_timing: true,
            ..Settings::default()
        };
        let compact = Layout::new(644, 96, &settings, true, false, BAR_HEIGHT);
        let peek = Layout::new(644, 96, &settings, true, true, BAR_HEIGHT);
        let detailed = Layout::new(
            644,
            96,
            &Settings {
                hud_compact: false,
                ..settings
            },
            true,
            false,
            BAR_HEIGHT,
        );
        assert_eq!(compact.height - compact.content_y, 19);
        assert_eq!(peek.height, detailed.height);
        assert!(peek.height >= compact.height + PLOT_HEIGHT);
    }

    #[test]
    fn footer_fits_beside_or_below_controls_at_different_display_scales() {
        let settings = Settings::default();
        for dpi in [96, 144, 192] {
            for width in [644, 844, 1750, 2444] {
                let layout = Layout::new(width * dpi / 96, dpi, &settings, true, false, BAR_HEIGHT);
                let (left, right) = (18 + layout.keys_width, width - 18 - layout.stats_width);
                assert!(left < right);
                if width >= 1750 {
                    assert!(
                        left < (width - super::BAR_WIDTH) / 2
                            && right > (width + super::BAR_WIDTH) / 2
                    );
                    assert!(layout.control_y + BAR_HEIGHT <= layout.height);
                } else {
                    assert!(layout.content_y >= layout.control_y + BAR_HEIGHT);
                }
                let key_rows = KEYS
                    .len()
                    .div_ceil(Layout::key_cols(layout.keys_width) as usize);
                assert!(layout.content_y + key_rows as i32 * 21 <= layout.height);
            }
        }

        let hidden = Settings {
            show_keybinds: false,
            ..settings
        };
        let layout = Layout::new(644, 96, &hidden, false, false, BAR_HEIGHT);
        assert_eq!(
            (layout.keys_width, layout.stats_width, layout.height),
            (0, 0, BAR_HEIGHT)
        );
    }
}
