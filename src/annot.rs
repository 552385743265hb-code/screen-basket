//! 标注：图形数据与绘制（预览和导出共用同一套画法）

use windows::Win32::Foundation::TRUE;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;

use crate::gfx::Gfx;
use crate::util::*;

pub const TEXT_FONT: &str = "Microsoft YaHei UI";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    Rect,
    Arrow,
    Pen,
    Marker,
    Mosaic,
    Text,
}

pub const TOOLS: [Tool; 6] = [Tool::Rect, Tool::Arrow, Tool::Pen, Tool::Marker, Tool::Mosaic, Tool::Text];

/// 三档粗细：线宽（方框、箭头、画笔）、荧光笔宽、字号，单位是逻辑像素
pub const SIZES: [(f32, f32, f32); 3] = [(2.0, 12.0, 16.0), (3.5, 18.0, 22.0), (6.0, 26.0, 30.0)];

/// 苹果系统色：红、黄、绿、蓝
pub const PALETTE: [u32; 4] = [0xFF3B30, 0xFFCC00, 0x34C759, 0x0A84FF];

#[derive(Clone, Debug)]
pub enum Shape {
    Rect { r: Rect, color: u32, w: f32 },
    Arrow { a: (f32, f32), b: (f32, f32), color: u32, w: f32 },
    Pen { pts: Vec<(f32, f32)>, color: u32, w: f32 },
    /// 荧光笔：半透明的粗笔，重叠处不会叠深
    Marker { pts: Vec<(f32, f32)>, color: u32, w: f32 },
    Mosaic { r: Rect },
    Text { x: f32, y: f32, text: Vec<u16>, color: u32, size: f32 },
}

impl Shape {
    /// 太小、没意义的图形（比如手抖点了一下）
    pub fn degenerate(&self) -> bool {
        match self {
            Shape::Rect { r, .. } | Shape::Mosaic { r } => r.w < 3.0 || r.h < 3.0,
            Shape::Arrow { a, b, .. } => (b.0 - a.0).hypot(b.1 - a.1) < 4.0,
            Shape::Pen { .. } | Shape::Marker { .. } => false,
            Shape::Text { text, .. } => text.is_empty(),
        }
    }
}

pub struct Painter<'a> {
    pub g: &'a Gfx,
    pub rt: &'a ID2D1RenderTarget,
    pub brush: &'a ID2D1SolidColorBrush,
    pub mosaic: Option<&'a ID2D1Bitmap>,
    /// 马赛克底图铺满的区域（当前坐标系下）
    pub mosaic_area: Rect,
}

impl Painter<'_> {
    pub unsafe fn draw(&self, s: &Shape) {
        let (g, rt, br) = (self.g, self.rt, self.brush);
        match s {
            Shape::Rect { r, color, w } => {
                br.SetColor(&rgba(*color, 1.0));
                rt.DrawRectangle(&r.d2d(), br, *w, &g.round);
            }
            Shape::Arrow { a, b, color, w } => {
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                let len = dx.hypot(dy);
                if len < 1.0 {
                    return;
                }
                let (ux, uy) = (dx / len, dy / len);
                let hl = (w * 4.5).min(len * 0.6);
                let hw = hl * 0.55;
                let (bx, by) = (b.0 - ux * hl, b.1 - uy * hl);
                br.SetColor(&rgba(*color, 1.0));
                rt.DrawLine(pt(a.0, a.1), pt(bx + ux, by + uy), br, *w, &g.round);
                if let Ok(geo) = g.path(|k| {
                    k.BeginFigure(pt(b.0, b.1), D2D1_FIGURE_BEGIN_FILLED);
                    k.AddLine(pt(bx - uy * hw, by + ux * hw));
                    k.AddLine(pt(bx + uy * hw, by - ux * hw));
                    k.EndFigure(D2D1_FIGURE_END_CLOSED);
                }) {
                    rt.FillGeometry(&geo, br, None);
                    rt.DrawGeometry(&geo, br, w * 0.6, &g.round);
                }
            }
            Shape::Pen { pts, color, w } | Shape::Marker { pts, color, w } => {
                let alpha = if matches!(s, Shape::Marker { .. }) { 0.42 } else { 1.0 };
                br.SetColor(&rgba(*color, alpha));
                if pts.len() < 2 {
                    if let Some(p) = pts.first() {
                        rt.FillEllipse(&circle(p.0, p.1, w * 0.5), br);
                    }
                    return;
                }
                if let Ok(geo) = g.path(|k| {
                    k.BeginFigure(pt(pts[0].0, pts[0].1), D2D1_FIGURE_BEGIN_HOLLOW);
                    for i in 1..pts.len() - 1 {
                        let (p, q) = (pts[i], pts[i + 1]);
                        k.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT {
                            point1: pt(p.0, p.1),
                            point2: pt((p.0 + q.0) * 0.5, (p.1 + q.1) * 0.5),
                        });
                    }
                    let l = pts[pts.len() - 1];
                    k.AddLine(pt(l.0, l.1));
                    k.EndFigure(D2D1_FIGURE_END_OPEN);
                }) {
                    rt.DrawGeometry(&geo, br, *w, &g.round);
                }
            }
            Shape::Mosaic { r } => {
                if let Some(m) = self.mosaic {
                    rt.PushAxisAlignedClip(&r.d2d(), D2D1_ANTIALIAS_MODE_ALIASED);
                    rt.DrawBitmap(
                        m,
                        Some(&self.mosaic_area.d2d()),
                        1.0,
                        D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                        None,
                    );
                    rt.PopAxisAlignedClip();
                }
            }
            Shape::Text { x, y, text, color, size } => {
                if text.is_empty() {
                    return;
                }
                if let Some((l, _, _)) = text_layout(g, text, *size) {
                    br.SetColor(&rgba(*color, 1.0));
                    rt.DrawTextLayout(pt(*x, *y), &l, br, D2D1_DRAW_TEXT_OPTIONS_NONE);
                }
            }
        }
    }
}

pub fn text_layout(g: &Gfx, text: &[u16], size: f32) -> Option<(IDWriteTextLayout, f32, f32)> {
    let f = g.font(TEXT_FONT, size, DWRITE_FONT_WEIGHT_BOLD).ok()?;
    g.layout(text, &f, 8000.0).ok()
}

/// 文字输入时的光标位置 (x, y) 和文字外框
pub fn caret(g: &Gfx, x: f32, y: f32, text: &[u16], size: f32) -> (f32, f32, Rect) {
    let line = size * 1.32;
    if text.is_empty() {
        return (x, y, Rect::new(x, y, size * 0.6, line));
    }
    let Some((l, w, h)) = text_layout(g, text, size) else {
        return (x, y, Rect::new(x, y, size * 0.6, line));
    };
    let (mut px, mut py) = (0f32, 0f32);
    let mut m = DWRITE_HIT_TEST_METRICS::default();
    unsafe {
        let _ = l.HitTestTextPosition(text.len() as u32 - 1, TRUE, &mut px, &mut py, &mut m);
    }
    let (cx, cy) = if text.last() == Some(&10) {
        (x, y + (h - m.height.max(line * 0.9)).max(0.0))
    } else {
        (x + px, y + py)
    };
    (cx, cy, Rect::new(x, y, w.max(size * 0.6), h.max(line)))
}
