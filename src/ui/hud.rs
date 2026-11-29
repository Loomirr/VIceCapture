use super::*;

#[derive(Clone, Copy)]
pub(super) struct Layout {
    pub area: RECT,
    pub dpi: i32,
    pub height: i32,
}

impl Layout {
    fn size(self, scale: u32) -> (i32, i32) {
        let width = (self.area.right - self.area.left).max(1);
        let height = (self.area.bottom - self.area.top).max(1);
        let factor = (f64::from(self.dpi) * f64::from(scale) / 9600.0)
            .min(f64::from(width) / f64::from(HUD_WIDTH))
            .min(f64::from(height) / f64::from(self.height));
        (
            (f64::from(HUD_WIDTH) * factor).round().max(1.0) as i32,
            (f64::from(self.height) * factor).round().max(1.0) as i32,
        )
    }

    pub fn rect(self, corner: Corner, custom: [f64; 2], scale: u32) -> RECT {
        let [x, y] = match corner {
            Corner::TopLeft => [0.0, 0.0],
            Corner::TopRight => [1.0, 0.0],
            Corner::BottomLeft => [0.0, 1.0],
            Corner::BottomRight => [1.0, 1.0],
            Corner::Custom => custom,
        };
        let (w, h) = self.size(scale);
        let left = self.area.left
            + (x * f64::from((self.area.right - self.area.left - w).max(0))).round() as i32;
        let top = self.area.top
            + (y * f64::from((self.area.bottom - self.area.top - h).max(0))).round() as i32;
        RECT {
            left,
            top,
            right: left + w,
            bottom: top + h,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_geometry_survives_window_and_dpi_changes() {
        let layout = Layout {
            area: RECT {
                left: -1100,
                top: 20,
                right: -60,
                bottom: 720,
            },
            dpi: 96,
            height: 200,
        };
        let start = POINT { x: -1060, y: 50 };
        let rect = layout.rect(Corner::TopLeft, [0.0; 2], 100);
        let mut drag = Drag {
            layout,
            rect,
            start,
            handle: Handle::at(rect, start, 96),
            scale: 100,
            preview: None,
        };
        drag.update(POINT {
            x: start.x + 360,
            y: start.y + 250,
        });
        let (pos, scale) = drag.preview.unwrap();
        assert_eq!(pos, [0.5, 0.5]);
        assert_eq!(scale, 100);
        let expanded = Layout {
            area: RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            },
            dpi: 144,
            ..layout
        };
        let big = expanded.rect(Corner::Custom, pos, scale);
        assert_eq!(
            (big.left, big.top, big.right, big.bottom),
            (720, 390, 1200, 690)
        );
        drag.update(POINT { x: 9999, y: -9999 });
        assert_eq!(drag.preview.unwrap().0, [1.0, 0.0]);
    }

    #[test]
    fn resize_from_any_edge_or_corner_keeps_the_opposite_anchor() {
        let layout = Layout {
            area: RECT {
                left: 0,
                top: 0,
                right: 1600,
                bottom: 1000,
            },
            dpi: 96,
            height: 200,
        };
        let rect = layout.rect(Corner::Custom, [0.5, 0.5], 100);
        for sx in [-1, 0, 1] {
            for sy in [-1, 0, 1] {
                if (sx, sy) == (0, 0) {
                    continue;
                }
                let start = POINT {
                    x: rect.left + 160 + sx * 158,
                    y: rect.top + 100 + sy * 98,
                };
                let mut drag = Drag {
                    layout,
                    rect,
                    start,
                    handle: Handle::at(rect, start, 96),
                    scale: 100,
                    preview: None,
                };
                drag.update(POINT {
                    x: start.x + sx * 80,
                    y: start.y + sy * 50,
                });
                let (pos, scale) = drag.preview.unwrap();
                assert_eq!(scale, 125);
                let r = layout.rect(Corner::Custom, pos, scale);
                assert_eq!(
                    (r.left, r.top),
                    (rect.left - 40 * (1 - sx), rect.top - 25 * (1 - sy))
                );
                drag.update(start);
                assert!(drag.preview.is_none());
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Handle {
    x: i32,
    y: i32,
}

impl Handle {
    fn at(rect: RECT, point: POINT, dpi: i32) -> Self {
        let edge = (7 * dpi / 96).max(1);
        let corner = (16 * dpi / 96).max(edge);
        let axis = |point: i32, lo: i32, hi: i32, radius: i32| {
            if point < lo + radius {
                -1
            } else if point >= hi - radius {
                1
            } else {
                0
            }
        };
        let x = axis(point.x, rect.left, rect.right, corner);
        let y = axis(point.y, rect.top, rect.bottom, corner);
        if x != 0 && y != 0 {
            Self { x, y }
        } else {
            Self {
                x: axis(point.x, rect.left, rect.right, edge),
                y: axis(point.y, rect.top, rect.bottom, edge),
            }
        }
    }
    fn cursor(self) -> PCWSTR {
        match (self.x, self.y) {
            (0, 0) => IDC_SIZEALL,
            (0, _) => IDC_SIZENS,
            (_, 0) => IDC_SIZEWE,
            (x, y) if x == y => IDC_SIZENWSE,
            _ => IDC_SIZENESW,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Drag {
    pub layout: Layout,
    rect: RECT,
    start: POINT,
    handle: Handle,
    scale: u32,
    pub preview: Option<([f64; 2], u32)>,
}

impl Drag {
    fn update(&mut self, point: POINT) {
        let dx = point.x - self.start.x;
        let dy = point.y - self.start.y;
        if dx == 0 && dy == 0 {
            self.preview = None;
            return;
        }
        let r = self.rect;
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let (sx, sy) = (self.handle.x, self.handle.y);
        let (left, top, scale) = if sx == 0 && sy == 0 {
            (r.left + dx, r.top + dy, self.scale)
        } else {
            // Project onto the dragged edge or diagonal to keep text and panel proportions together.
            let ax = f64::from(sx * w);
            let ay = f64::from(sy * h);
            let growth = (f64::from(dx) * ax + f64::from(dy) * ay) / (ax * ax + ay * ay);
            let relative = 9600.0 * f64::from(w) / f64::from(HUD_WIDTH * self.layout.dpi);
            let scale = (relative * (1.0 + growth)).round().clamp(75.0, 150.0) as u32;
            let (nw, nh) = self.layout.size(scale);
            (
                r.left + (w - nw) * (1 - sx) / 2,
                r.top + (h - nh) * (1 - sy) / 2,
                scale,
            )
        };
        let area = self.layout.area;
        let (width, height) = self.layout.size(scale);
        let fraction = |offset: i32, travel: i32| {
            if travel <= 0 {
                0.5
            } else {
                (f64::from(offset) / f64::from(travel)).clamp(0.0, 1.0)
            }
        };
        let pos = [
            fraction(left - area.left, area.right - area.left - width),
            fraction(top - area.top, area.bottom - area.top - height),
        ];
        self.preview = Some((pos, scale));
    }
}

pub(super) unsafe extern "system" fn proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        if let Some(shared) = window_data(window, message, lparam) {
            let point = || {
                let mut p = POINT {
                    x: lparam.0 as i16 as i32,
                    y: (lparam.0 >> 16) as i16 as i32,
                };
                let _ = ClientToScreen(window, &mut p);
                p
            };
            match message {
                WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
                WM_SETCURSOR => {
                    let mut rect = RECT::default();
                    let mut cursor = POINT::default();
                    if GetWindowRect(window, &mut rect).is_ok() && GetCursorPos(&mut cursor).is_ok()
                    {
                        let handle = shared.hud_drag.get().map(|d| d.handle).unwrap_or_else(|| {
                            Handle::at(rect, cursor, GetDpiForWindow(window) as i32)
                        });
                        if let Ok(shape) = LoadCursorW(None, handle.cursor()) {
                            SetCursor(Some(shape));
                            return LRESULT(1);
                        }
                    }
                }
                WM_LBUTTONDOWN => {
                    let mut rect = RECT::default();
                    if let Some((layout, scale)) = shared.hud_layout.get()
                        && GetWindowRect(window, &mut rect).is_ok()
                    {
                        let start = point();
                        shared.hud_drag.set(Some(Drag {
                            layout,
                            rect,
                            start,
                            handle: Handle::at(rect, start, layout.dpi),
                            scale,
                            preview: None,
                        }));
                        SetCapture(window);
                    }
                    return LRESULT(0);
                }
                WM_MOUSEMOVE | WM_LBUTTONUP => {
                    if let Some(mut drag) = shared.hud_drag.get() {
                        drag.update(point());
                        if message == WM_LBUTTONUP {
                            shared.hud_drag.set(None);
                            let _ = ReleaseCapture();
                            if let Some((pos, scale)) = drag.preview {
                                shared
                                    .commands
                                    .borrow_mut()
                                    .push(Command::PlaceHud(pos, scale));
                            }
                        } else {
                            shared.hud_drag.set(Some(drag));
                        }
                        shared.layout_changed.set(true);
                    }
                    return LRESULT(0);
                }
                WM_CANCELMODE | WM_CAPTURECHANGED => {
                    if shared.hud_drag.take().is_some() {
                        shared.layout_changed.set(true);
                        if message == WM_CANCELMODE {
                            let _ = ReleaseCapture();
                        }
                    }
                }
                WM_RBUTTONUP => {
                    shared.commands.borrow_mut().push(Command::Settings);
                    return LRESULT(0);
                }
                WM_SIZE => {
                    let _ = InvalidateRect(Some(window), None, false);
                    return LRESULT(0);
                }
                WM_ERASEBKGND => return LRESULT(1),
                WM_PAINT => {
                    paint_window(window, |canvas| draw_hud(canvas, &shared.view.borrow()));
                    return LRESULT(0);
                }
                _ => {}
            }
        }
        DefWindowProcW(window, message, wparam, lparam)
    }
}
