use anyhow::{Result, ensure};
use std::ptr;
use windows::Win32::{
    Foundation::{COLORREF, RECT},
    Graphics::{Gdi::*, GdiPlus::*},
};

pub struct Graphics(usize);
impl Graphics {
    pub fn start() -> Result<Self> {
        let mut token = 0;
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            ..Default::default()
        };
        ensure!(
            unsafe { GdiplusStartup(&mut token, &input, ptr::null_mut()) }.0 == 0,
            "Starting control graphics"
        );
        Result::Ok(Self(token))
    }
}
impl Drop for Graphics {
    fn drop(&mut self) {
        unsafe { GdiplusShutdown(self.0) }
    }
}

pub fn fill(dc: HDC, r: RECT, color: COLORREF) {
    unsafe {
        SetDCBrushColor(dc, color);
        FillRect(dc, &r, HBRUSH(GetStockObject(DC_BRUSH).0));
    }
}
pub fn rounded(dc: HDC, r: RECT, radius: f32, color: COLORREF) {
    let width = (r.right - r.left) as f32;
    let height = (r.bottom - r.top) as f32;
    let diameter = (radius * 2.0).min(width).min(height);
    if diameter <= 1.0 {
        fill(dc, r, color);
        return;
    }
    let x = r.left as f32;
    let y = r.top as f32;
    let argb =
        0xff000000 | ((color.0 & 0xff) << 16) | (color.0 & 0xff00) | ((color.0 >> 16) & 0xff);
    unsafe {
        let mut graphics = ptr::null_mut();
        if GdipCreateFromHDC(dc, &mut graphics).0 != 0 {
            fill(dc, r, color);
            return;
        }
        GdipSetSmoothingMode(graphics, SmoothingModeAntiAlias);
        GdipSetPixelOffsetMode(graphics, PixelOffsetModeHalf);
        let mut path = ptr::null_mut();
        if GdipCreatePath(FillModeWinding, &mut path).0 == 0 {
            for (left, top, angle) in [
                (x, y, 180.),
                (x + width - diameter, y, 270.),
                (x + width - diameter, y + height - diameter, 0.),
                (x, y + height - diameter, 90.),
            ] {
                GdipAddPathArc(path, left, top, diameter, diameter, angle, 90.);
            }
            GdipClosePathFigure(path);
            let mut brush = ptr::null_mut();
            if GdipCreateSolidFill(argb, &mut brush).0 == 0 {
                GdipFillPath(graphics, brush.cast(), path);
                GdipDeleteBrush(brush.cast());
            }
            GdipDeletePath(path);
        }
        GdipDeleteGraphics(graphics);
    }
}
pub fn inset(r: RECT, n: i32) -> RECT {
    RECT {
        left: r.left + n,
        top: r.top + n,
        right: r.right - n,
        bottom: r.bottom - n,
    }
}
pub fn button(dc: HDC, r: RECT, radius: f32, edge: COLORREF, face: COLORREF, thickness: i32) {
    rounded(dc, r, radius, edge);
    if face != edge {
        rounded(
            dc,
            inset(r, thickness),
            (radius - thickness as f32).max(0.),
            face,
        );
    }
}
pub fn text(dc: HDC, rect: RECT, value: &str, color: COLORREF, center: bool) {
    if value.is_empty() {
        return;
    }
    unsafe {
        let mut graphics = ptr::null_mut();
        let mut font = ptr::null_mut();
        let mut format = ptr::null_mut();
        let mut brush = ptr::null_mut();
        let argb =
            0xff000000 | ((color.0 & 0xff) << 16) | (color.0 & 0xff00) | ((color.0 >> 16) & 0xff);
        let mut utf16: Vec<u16> = value.encode_utf16().collect();
        let ok = GdipCreateFromHDC(dc, &mut graphics).0 == 0
            && GdipCreateFontFromDC(dc, &mut font).0 == 0
            && GdipCreateStringFormat(StringFormatFlagsNoWrap.0, 0, &mut format).0 == 0
            && GdipCreateSolidFill(argb, &mut brush).0 == 0;
        if ok {
            GdipSetTextRenderingHint(graphics, TextRenderingHintAntiAliasGridFit);
            GdipSetStringFormatAlign(
                format,
                if center {
                    StringAlignmentCenter
                } else {
                    StringAlignmentNear
                },
            );
            GdipSetStringFormatLineAlign(format, StringAlignmentCenter);
            GdipSetStringFormatTrimming(format, StringTrimmingEllipsisCharacter);
            let area = RectF {
                X: rect.left as f32,
                Y: rect.top as f32,
                Width: (rect.right - rect.left) as f32,
                Height: (rect.bottom - rect.top) as f32,
            };
            GdipDrawString(
                graphics,
                windows::core::PCWSTR(utf16.as_ptr()),
                utf16.len() as i32,
                font,
                &area,
                format,
                brush.cast(),
            );
        }
        if !brush.is_null() {
            GdipDeleteBrush(brush.cast());
        }
        if !format.is_null() {
            GdipDeleteStringFormat(format);
        }
        if !font.is_null() {
            GdipDeleteFont(font);
        }
        if !graphics.is_null() {
            GdipDeleteGraphics(graphics);
        }
        if !ok {
            SetTextColor(dc, color);
            SetBkMode(dc, TRANSPARENT);
            let mut bounds = rect;
            let align = if center { DT_CENTER } else { DT_LEFT };
            DrawTextW(
                dc,
                &mut utf16,
                &mut bounds,
                DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS | align,
            );
        }
    }
}
