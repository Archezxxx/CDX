use std::ptr::null_mut;
use windows_sys::Win32::{
    Foundation::{COLORREF, RECT},
    Graphics::{Gdi::HDC, GdiPlus::*},
};

pub(super) struct Smoothing(usize);

impl Smoothing {
    pub(super) fn start() -> Self {
        let mut token = 0;
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            ..Default::default()
        };
        unsafe {
            GdiplusStartup(&mut token, &input, null_mut());
        }
        Self(token)
    }
}

impl Drop for Smoothing {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                GdiplusShutdown(self.0);
            }
        }
    }
}

fn argb(color: COLORREF) -> u32 {
    0xff00_0000 | ((color & 0xff) << 16) | (color & 0xff00) | ((color >> 16) & 0xff)
}

pub(super) unsafe fn shape(
    dc: HDC,
    r: RECT,
    diameter: i32,
    fill: Option<(COLORREF, Option<COLORREF>)>,
    edge: Option<COLORREF>,
) -> bool {
    let width = (r.right - r.left) as f32 - 1.0;
    let height = (r.bottom - r.top) as f32 - 1.0;
    if width <= 0.0 || height <= 0.0 {
        return true;
    }
    let mut graphics = null_mut();
    if GdipCreateFromHDC(dc, &mut graphics) != 0 {
        return false;
    }
    GdipSetSmoothingMode(graphics, SmoothingModeAntiAlias8x8);
    let mut path = null_mut();
    if GdipCreatePath(FillModeWinding, &mut path) != 0 {
        GdipDeleteGraphics(graphics);
        return false;
    }
    let (x, y) = (r.left as f32 + 0.5, r.top as f32 + 0.5);
    let d = (diameter as f32).min(width).min(height).max(1.0);
    GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
    GdipAddPathArc(path, x + width - d, y, d, d, 270.0, 90.0);
    GdipAddPathArc(path, x + width - d, y + height - d, d, d, 0.0, 90.0);
    GdipAddPathArc(path, x, y + height - d, d, d, 90.0, 90.0);
    GdipClosePathFigure(path);
    if let Some((top, bottom)) = fill {
        let brush: *mut GpBrush = if let Some(bottom) = bottom {
            let mut gradient = null_mut();
            let area = RectF {
                X: x,
                Y: y,
                Width: width,
                Height: height,
            };
            GdipCreateLineBrushFromRect(
                &area,
                argb(top),
                argb(bottom),
                LinearGradientModeVertical,
                WrapModeTileFlipXY,
                &mut gradient,
            );
            gradient.cast()
        } else {
            let mut solid = null_mut();
            GdipCreateSolidFill(argb(top), &mut solid);
            solid.cast()
        };
        if !brush.is_null() {
            GdipFillPath(graphics, brush, path);
            GdipDeleteBrush(brush);
        }
    }
    if let Some(edge) = edge {
        let mut pen = null_mut();
        if GdipCreatePen1(argb(edge), 1.0, UnitPixel, &mut pen) == 0 {
            GdipDrawPath(graphics, pen, path);
            GdipDeletePen(pen);
        }
    }
    GdipDeletePath(path);
    GdipDeleteGraphics(graphics);
    true
}
