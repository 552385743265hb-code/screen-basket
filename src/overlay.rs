//! 框选层：冻结全屏 → 选区（可吸附窗口）→ 标注 → 导出

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::UI::Input::Ime::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::annot::*;
use crate::basket::ACCENT;
use crate::capture::{pixelate, Mosaic, Shot};
use crate::gfx::*;
use crate::util::*;

pub fn class_name() -> PCWSTR {
    w!("ScreenBasket.Overlay")
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Outcome {
    Stay,
    Cancel,
    Done,
    /// 另存为到自选文件夹
    Save,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Btn {
    Tool(Tool),
    Size(usize),
    Color(usize),
    Undo,
    Save,
    Cancel,
    Done,
}

#[derive(Clone, Copy, Debug)]
enum Drag {
    None,
    NewSel { sx: f32, sy: f32, moved: bool },
    Move { sx: f32, sy: f32, orig: Rect },
    Resize { h: usize, orig: Rect },
    Draw { sx: f32, sy: f32 },
}

struct Res {
    brush: ID2D1SolidColorBrush,
    shot: ID2D1Bitmap,
    mosaic: ID2D1Bitmap,
    label: IDWriteTextFormat,
}

/// 导出结果：带标注的选区图像
pub struct Exported {
    pub wic: IWICBitmap,
    pub px: Vec<u8>,
    pub w: u32,
    pub h: u32,
    /// 选区在屏幕上的位置（飞入动画的起点）
    pub screen: Rect,
}

pub struct Overlay {
    pub hwnd: HWND,
    rt: Option<ID2D1HwndRenderTarget>,
    res: Option<Res>,
    shot: Shot,
    mosaic: Mosaic,
    cands: Vec<Rect>,
    s: f32,
    sel: Option<Rect>,
    hover: Option<Rect>,
    drag: Drag,
    tool: Option<Tool>,
    color: usize,
    size: usize,
    shapes: Vec<Shape>,
    editing: Option<usize>,
    bar: Vec<(Btn, Rect)>,
    bar_rect: Rect,
    seps: [f32; 3],
    hot: Option<Btn>,
    pub cursor: PCWSTR,
    /// 工具条跟随系统深浅色
    dark: bool,
}

impl Overlay {
    pub fn open(g: &Gfx, hinst: HINSTANCE, shot: Shot, cands: Vec<Rect>, s: f32) -> Result<Self> {
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
                class_name(),
                w!("截图篮"),
                WS_POPUP,
                shot.x,
                shot.y,
                shot.w,
                shot.h,
                None,
                None,
                hinst,
                None,
            )?;
            let cell = (10.0 * s).round().max(6.0) as u32;
            let mosaic = pixelate(&shot, cell);
            let mut ov = Self {
                hwnd,
                rt: None,
                res: None,
                shot,
                mosaic,
                cands,
                s,
                sel: None,
                hover: None,
                drag: Drag::None,
                tool: None,
                color: 0,
                size: 1,
                shapes: Vec::new(),
                editing: None,
                bar: Vec::new(),
                bar_rect: Rect::default(),
                seps: [0.0; 3],
                hot: None,
                cursor: IDC_CROSS,
                dark: apps_dark(),
            };
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            ov.update_hover((p.x - ov.shot.x) as f32, (p.y - ov.shot.y) as f32);
            // 先全透明显示、画好第一帧再露出来，避免闪一下黑屏
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA);
            let off = TRUE;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_TRANSITIONS_FORCEDISABLED,
                &off as *const BOOL as *const _,
                size_of::<BOOL>() as u32,
            );
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(hwnd);
            ov.paint(g);
            let _ = ValidateRect(hwnd, None);
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
            Ok(ov)
        }
    }

    /// 调试用：直接给一个选区，看工具条效果
    #[cfg(debug_assertions)]
    pub fn demo_select(&mut self, g: &Gfx, r: Rect) {
        self.sel = Some(r);
        self.hover = None;
        self.tool = Some(Tool::Marker);
        self.paint(g);
    }

    pub fn destroy(&mut self) {
        self.res = None;
        self.rt = None;
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }

    fn full(&self) -> Rect {
        Rect::new(0.0, 0.0, self.shot.w as f32, self.shot.h as f32)
    }

    fn mosaic_area(&self) -> Rect {
        let c = self.mosaic.cell as f32;
        Rect::new(0.0, 0.0, self.mosaic.w as f32 * c, self.mosaic.h as f32 * c)
    }

    fn invalidate(&self) {
        unsafe {
            let _ = InvalidateRect(self.hwnd, None, FALSE);
        }
    }

    // ───────────────────────── 消息 ─────────────────────────

    pub fn handle(&mut self, g: &Gfx, msg: u32, wp: WPARAM, lp: LPARAM) -> (Option<LRESULT>, Outcome) {
        let mut out = Outcome::Stay;
        let handled = unsafe {
            match msg {
                WM_PAINT => {
                    self.paint(g);
                    let _ = ValidateRect(self.hwnd, None);
                    true
                }
                WM_MOUSEMOVE => {
                    let (x, y) = lparam_xy(lp);
                    self.on_move(x, y);
                    true
                }
                WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                    let (x, y) = lparam_xy(lp);
                    out = self.on_down(g, x, y, msg == WM_LBUTTONDBLCLK);
                    true
                }
                WM_LBUTTONUP => {
                    let (x, y) = lparam_xy(lp);
                    self.on_up(x, y);
                    true
                }
                WM_RBUTTONUP => {
                    out = self.on_right();
                    true
                }
                WM_KEYDOWN => {
                    out = self.on_key(VIRTUAL_KEY(wp.0 as u16));
                    true
                }
                WM_CHAR => {
                    self.on_char(g, wp.0 as u16);
                    true
                }
                WM_IME_STARTCOMPOSITION => {
                    self.place_ime(g);
                    false
                }
                _ => false,
            }
        };
        if matches!(out, Outcome::Done | Outcome::Save) {
            self.finish_text();
        }
        (handled.then_some(LRESULT(0)), out)
    }

    fn update_hover(&mut self, x: f32, y: f32) {
        let full = self.full();
        self.hover = self
            .cands
            .iter()
            .filter(|r| r.contains(x, y))
            .map(|r| r.intersect(&full))
            .find(|r| r.w >= 4.0 && r.h >= 4.0);
    }

    fn on_move(&mut self, x: f32, y: f32) {
        let full = self.full();
        let mut dirty = true;
        match self.drag {
            Drag::NewSel { sx, sy, moved } => {
                if moved || (x - sx).abs() > 3.0 || (y - sy).abs() > 3.0 {
                    self.drag = Drag::NewSel { sx, sy, moved: true };
                    self.sel = Some(Rect::from_pts((sx, sy), (x, y)).intersect(&full).round());
                    self.hover = None;
                } else {
                    dirty = false;
                }
            }
            Drag::Move { sx, sy, orig } => {
                let nx = (orig.x + x - sx).clamp(0.0, (full.w - orig.w).max(0.0));
                let ny = (orig.y + y - sy).clamp(0.0, (full.h - orig.h).max(0.0));
                self.sel = Some(Rect::new(nx, ny, orig.w, orig.h).round());
            }
            Drag::Resize { h, orig } => {
                self.sel = Some(resize(orig, h, x, y).intersect(&full).round());
            }
            Drag::Draw { sx, sy } => self.update_draw(sx, sy, x, y),
            Drag::None => {
                if self.sel.is_none() {
                    let old = self.hover;
                    self.update_hover(x, y);
                    dirty = old != self.hover;
                } else {
                    let hot = self.bar_hit(x, y);
                    dirty = hot != self.hot;
                    self.hot = hot;
                }
            }
        }
        self.cursor = self.cursor_at(x, y);
        unsafe {
            SetCursor(LoadCursorW(None, self.cursor).unwrap_or_default());
        }
        if dirty {
            self.invalidate();
        }
    }

    fn on_down(&mut self, g: &Gfx, x: f32, y: f32, dbl: bool) -> Outcome {
        unsafe {
            SetCapture(self.hwnd);
        }
        let Some(sel) = self.sel else {
            self.drag = Drag::NewSel { sx: x, sy: y, moved: false };
            return Outcome::Stay;
        };
        if let Some(b) = self.bar_hit(x, y) {
            return self.press(b);
        }
        if dbl && self.tool.is_none() && sel.contains(x, y) {
            return Outcome::Done;
        }
        if self.editing.is_some() {
            self.finish_text();
            self.invalidate();
            if self.tool != Some(Tool::Text) {
                return Outcome::Stay;
            }
        }
        if let Some(h) = self.handle_hit(&sel, x, y) {
            self.drag = Drag::Resize { h, orig: sel };
            return Outcome::Stay;
        }
        if sel.contains(x, y) {
            match self.tool {
                None => self.drag = Drag::Move { sx: x, sy: y, orig: sel },
                Some(Tool::Text) => self.start_text(g, x, y),
                Some(t) => {
                    self.start_shape(t, x, y);
                    self.drag = Drag::Draw { sx: x, sy: y };
                }
            }
            self.invalidate();
            return Outcome::Stay;
        }
        // 选区外：还没画东西就重新框选
        if self.shapes.is_empty() {
            self.sel = None;
            self.tool = None;
            self.bar.clear();
            self.drag = Drag::NewSel { sx: x, sy: y, moved: false };
            self.update_hover(x, y);
            self.invalidate();
        }
        Outcome::Stay
    }

    fn on_up(&mut self, _x: f32, _y: f32) {
        unsafe {
            let _ = ReleaseCapture();
        }
        match self.drag {
            Drag::NewSel { moved: false, .. } => {
                self.sel = self.hover;
                self.hover = None;
            }
            Drag::NewSel { moved: true, .. } => {
                if let Some(s) = self.sel {
                    if s.w < 3.0 || s.h < 3.0 {
                        self.sel = None;
                    }
                }
            }
            Drag::Draw { .. } => {
                if self.shapes.last().is_some_and(|s| s.degenerate()) {
                    self.shapes.pop();
                }
            }
            Drag::Move { .. } | Drag::Resize { .. } => {
                if let Some(s) = self.sel {
                    if s.w < 1.0 || s.h < 1.0 {
                        self.sel = Some(Rect::new(s.x, s.y, s.w.max(1.0), s.h.max(1.0)));
                    }
                }
            }
            Drag::None => {}
        }
        self.drag = Drag::None;
        self.invalidate();
    }

    fn on_right(&mut self) -> Outcome {
        if self.editing.is_some() {
            self.finish_text();
            self.invalidate();
            return Outcome::Stay;
        }
        if self.sel.is_some() {
            self.sel = None;
            self.shapes.clear();
            self.tool = None;
            self.bar.clear();
            let mut p = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut p);
            }
            self.update_hover((p.x - self.shot.x) as f32, (p.y - self.shot.y) as f32);
            self.invalidate();
            return Outcome::Stay;
        }
        Outcome::Cancel
    }

    fn on_key(&mut self, vk: VIRTUAL_KEY) -> Outcome {
        let ctrl = key_down(VK_CONTROL);
        match vk {
            VK_ESCAPE => {
                if self.editing.is_some() {
                    self.finish_text();
                    self.invalidate();
                    Outcome::Stay
                } else {
                    Outcome::Cancel
                }
            }
            VK_RETURN => {
                if self.editing.is_some() {
                    if !key_down(VK_SHIFT) {
                        self.finish_text();
                        self.invalidate();
                    }
                    Outcome::Stay
                } else if self.sel.is_some() {
                    Outcome::Done
                } else {
                    Outcome::Stay
                }
            }
            VK_Z if ctrl => {
                self.undo();
                Outcome::Stay
            }
            VK_C if ctrl && self.sel.is_some() => Outcome::Done,
            VK_S if ctrl && self.sel.is_some() => Outcome::Save,
            _ => Outcome::Stay,
        }
    }

    fn on_char(&mut self, g: &Gfx, ch: u16) {
        let Some(i) = self.editing else { return };
        if let Some(Shape::Text { text, .. }) = self.shapes.get_mut(i) {
            match ch {
                8 => {
                    if let Some(last) = text.pop() {
                        if (0xDC00..0xE000).contains(&last) {
                            text.pop();
                        }
                    }
                }
                13 => {
                    if key_down(VK_SHIFT) {
                        text.push(10);
                    }
                }
                c if c >= 32 => text.push(c),
                _ => {}
            }
        }
        self.place_ime(g);
        self.invalidate();
    }

    fn press(&mut self, b: Btn) -> Outcome {
        match b {
            Btn::Tool(t) => {
                self.finish_text();
                self.tool = if self.tool == Some(t) { None } else { Some(t) };
            }
            Btn::Color(i) => {
                self.color = i;
                if let Some(idx) = self.editing {
                    if let Some(Shape::Text { color, .. }) = self.shapes.get_mut(idx) {
                        *color = PALETTE[i];
                    }
                }
            }
            Btn::Size(i) => {
                self.size = i;
                let s = self.s;
                if let Some(idx) = self.editing {
                    if let Some(Shape::Text { size, .. }) = self.shapes.get_mut(idx) {
                        *size = (SIZES[i].2 * s).round();
                    }
                }
            }
            Btn::Undo => self.undo(),
            Btn::Save => return Outcome::Save,
            Btn::Cancel => return Outcome::Cancel,
            Btn::Done => return Outcome::Done,
        }
        self.invalidate();
        Outcome::Stay
    }

    fn undo(&mut self) {
        self.editing = None;
        self.shapes.pop();
        self.invalidate();
    }

    // ───────────────────────── 标注 ─────────────────────────

    fn start_shape(&mut self, t: Tool, x: f32, y: f32) {
        let color = PALETTE[self.color];
        let (lw, mw, _) = SIZES[self.size];
        let w = (lw * self.s).max(1.5);
        let shape = match t {
            Tool::Rect => Shape::Rect { r: Rect::new(x, y, 0.0, 0.0), color, w },
            Tool::Arrow => Shape::Arrow { a: (x, y), b: (x, y), color, w },
            Tool::Pen => Shape::Pen { pts: vec![(x, y)], color, w },
            Tool::Marker => Shape::Marker { pts: vec![(x, y)], color, w: mw * self.s },
            Tool::Mosaic => Shape::Mosaic { r: Rect::new(x, y, 0.0, 0.0) },
            Tool::Text => return,
        };
        self.shapes.push(shape);
    }

    fn update_draw(&mut self, sx: f32, sy: f32, x: f32, y: f32) {
        let shift = key_down(VK_SHIFT);
        let Some(last) = self.shapes.last_mut() else { return };
        match last {
            Shape::Rect { r, .. } | Shape::Mosaic { r } => {
                let (mut ex, mut ey) = (x, y);
                if shift {
                    let d = (x - sx).abs().max((y - sy).abs());
                    ex = sx + d * (x - sx).signum();
                    ey = sy + d * (y - sy).signum();
                }
                *r = Rect::from_pts((sx, sy), (ex, ey));
            }
            Shape::Arrow { b, .. } => *b = (x, y),
            Shape::Marker { pts, .. } if shift => {
                // 按住 Shift 画直线（划重点）
                let first = pts[0];
                pts.truncate(1);
                pts.push((x, if (y - first.1).abs() < (x - first.0).abs() { first.1 } else { y }));
            }
            Shape::Pen { pts, .. } | Shape::Marker { pts, .. } => {
                if let Some(&p) = pts.last() {
                    if (p.0 - x).hypot(p.1 - y) >= 1.5 {
                        pts.push((x, y));
                    }
                }
            }
            Shape::Text { .. } => {}
        }
    }

    fn start_text(&mut self, g: &Gfx, x: f32, y: f32) {
        let size = (SIZES[self.size].2 * self.s).round();
        self.shapes.push(Shape::Text { x, y: y - size * 0.66, text: Vec::new(), color: PALETTE[self.color], size });
        self.editing = Some(self.shapes.len() - 1);
        self.place_ime(g);
    }

    fn finish_text(&mut self) {
        if let Some(i) = self.editing.take() {
            if matches!(self.shapes.get(i), Some(Shape::Text { text, .. }) if text.is_empty()) {
                self.shapes.remove(i);
            }
        }
    }

    /// 让输入法的候选框跟着光标走
    fn place_ime(&self, g: &Gfx) {
        let Some(i) = self.editing else { return };
        let Some(Shape::Text { x, y, text, size, .. }) = self.shapes.get(i) else { return };
        let (cx, cy, _) = caret(g, *x, *y, text, *size);
        unsafe {
            let himc = ImmGetContext(self.hwnd);
            if !himc.is_invalid() {
                let cf = COMPOSITIONFORM {
                    dwStyle: CFS_POINT,
                    ptCurrentPos: POINT { x: cx as i32, y: (cy + size * 1.4) as i32 },
                    rcArea: RECT::default(),
                };
                let _ = ImmSetCompositionWindow(himc, &cf);
                let _ = ImmReleaseContext(self.hwnd, himc);
            }
        }
    }

    // ───────────────────────── 命中测试 ─────────────────────────

    fn handle_pts(sel: &Rect) -> [(f32, f32); 8] {
        let (l, t, r, b, cx, cy) = (sel.x, sel.y, sel.r(), sel.b(), sel.cx(), sel.cy());
        [(l, t), (cx, t), (r, t), (r, cy), (r, b), (cx, b), (l, b), (l, cy)]
    }

    fn handle_hit(&self, sel: &Rect, x: f32, y: f32) -> Option<usize> {
        let tol = 7.0 * self.s;
        Self::handle_pts(sel).iter().position(|p| (p.0 - x).abs() <= tol && (p.1 - y).abs() <= tol)
    }

    fn bar_hit(&self, x: f32, y: f32) -> Option<Btn> {
        if !self.bar_rect.contains(x, y) {
            return None;
        }
        self.bar.iter().find(|(_, r)| r.contains(x, y)).map(|(b, _)| *b)
    }

    fn cursor_at(&self, x: f32, y: f32) -> PCWSTR {
        match self.drag {
            Drag::Move { .. } => return IDC_SIZEALL,
            Drag::Resize { h, .. } => return resize_cursor(h),
            Drag::NewSel { .. } | Drag::Draw { .. } => return IDC_CROSS,
            Drag::None => {}
        }
        let Some(sel) = self.sel else { return IDC_CROSS };
        if self.bar_rect.contains(x, y) {
            return IDC_ARROW;
        }
        if let Some(h) = self.handle_hit(&sel, x, y) {
            return resize_cursor(h);
        }
        if sel.contains(x, y) {
            return match self.tool {
                None => IDC_SIZEALL,
                Some(Tool::Text) => IDC_IBEAM,
                Some(_) => IDC_CROSS,
            };
        }
        if self.shapes.is_empty() {
            IDC_CROSS
        } else {
            IDC_ARROW
        }
    }

    // ───────────────────────── 绘制 ─────────────────────────

    fn ensure_rt(&mut self, g: &Gfx) -> Result<()> {
        if self.rt.is_some() {
            return Ok(());
        }
        unsafe {
            let props = rt_props(D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_ALPHA_MODE_IGNORE);
            let hp = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd: self.hwnd,
                pixelSize: D2D_SIZE_U { width: self.shot.w as u32, height: self.shot.h as u32 },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };
            let rt = g.d2d.CreateHwndRenderTarget(&props, &hp)?;
            let brush = rt.CreateSolidColorBrush(&rgba(0xFFFFFF, 1.0), None)?;
            let shot = bitmap(&rt, self.shot.w as u32, self.shot.h as u32, self.shot.px.as_ptr(), self.shot.w as u32 * 4)?;
            let mosaic = bitmap(&rt, self.mosaic.w, self.mosaic.h, self.mosaic.px.as_ptr(), self.mosaic.w * 4)?;
            let label = g.font(UI_FONT, 12.0 * self.s, DWRITE_FONT_WEIGHT_MEDIUM)?;
            self.res = Some(Res { brush, shot, mosaic, label });
            self.rt = Some(rt);
        }
        Ok(())
    }

    fn layout_bar(&mut self) {
        self.bar.clear();
        let Some(sel) = self.sel else {
            self.bar_rect = Rect::default();
            return;
        };
        let s = self.s;
        let (cell, dot, pad, sep) = (32.0 * s, 26.0 * s, 6.0 * s, 11.0 * s);
        let width = pad * 2.0 + TOOLS.len() as f32 * cell + sep + 3.0 * dot + sep + 4.0 * dot + sep + 4.0 * cell;
        let height = cell + pad * 2.0;
        let full = self.full();
        let x = (sel.r() - width).min(full.w - width - 4.0 * s).max(4.0 * s);
        let mut y = sel.b() + 8.0 * s;
        if y + height > full.h - 4.0 * s {
            y = sel.y - 8.0 * s - height;
            if y < 4.0 * s {
                y = sel.b() - height - 8.0 * s;
            }
        }
        self.bar_rect = Rect::new(x, y, width, height).round();
        let (x, y) = (self.bar_rect.x, self.bar_rect.y);
        let mut cx = x + pad;
        let cy = y + pad;
        for t in TOOLS {
            self.bar.push((Btn::Tool(t), Rect::new(cx, cy, cell, cell)));
            cx += cell;
        }
        self.seps[0] = cx + sep * 0.5;
        cx += sep;
        for i in 0..SIZES.len() {
            self.bar.push((Btn::Size(i), Rect::new(cx, cy + (cell - dot) * 0.5, dot, dot)));
            cx += dot;
        }
        self.seps[1] = cx + sep * 0.5;
        cx += sep;
        for i in 0..PALETTE.len() {
            self.bar.push((Btn::Color(i), Rect::new(cx, cy + (cell - dot) * 0.5, dot, dot)));
            cx += dot;
        }
        self.seps[2] = cx + sep * 0.5;
        cx += sep;
        for b in [Btn::Undo, Btn::Save, Btn::Cancel, Btn::Done] {
            self.bar.push((b, Rect::new(cx, cy, cell, cell)));
            cx += cell;
        }
    }

    fn paint(&mut self, g: &Gfx) {
        if self.ensure_rt(g).is_err() {
            return;
        }
        self.layout_bar();
        let failed = {
            let (Some(rt), Some(res)) = (&self.rt, &self.res) else { return };
            let base: &ID2D1RenderTarget = rt;
            let br = &res.brush;
            let full = self.full();
            unsafe {
                rt.BeginDraw();
                rt.SetTransform(&identity());
                rt.DrawBitmap(&res.shot, None, 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);

                if let Some(sel) = self.sel {
                    rt.PushAxisAlignedClip(&sel.d2d(), D2D1_ANTIALIAS_MODE_ALIASED);
                    let p = Painter { g, rt: base, brush: br, mosaic: Some(&res.mosaic), mosaic_area: self.mosaic_area() };
                    for s in &self.shapes {
                        p.draw(s);
                    }
                    rt.PopAxisAlignedClip();
                }

                // 选区以外压暗
                br.SetColor(&rgba(0, 0.42));
                match self.sel.or(self.hover) {
                    Some(c) => {
                        for r in around(&full, &c) {
                            rt.FillRectangle(&r.d2d(), br);
                        }
                    }
                    None => rt.FillRectangle(&full.d2d(), br),
                }

                if let Some(sel) = self.sel {
                    self.draw_frame(base, br, &sel, true);
                    self.draw_label(g, base, br, &res.label, &sel);
                    self.draw_editing(g, base, br);
                    if matches!(self.drag, Drag::None | Drag::Draw { .. }) {
                        self.draw_bar(g, base, br);
                    }
                } else if let Some(h) = self.hover {
                    self.draw_frame(base, br, &h, false);
                    self.draw_label(g, base, br, &res.label, &h);
                }
                rt.EndDraw(None, None).is_err()
            }
        };
        if failed {
            self.res = None;
            self.rt = None;
        }
    }

    unsafe fn draw_frame(&self, rt: &ID2D1RenderTarget, br: &ID2D1SolidColorBrush, r: &Rect, handles: bool) {
        br.SetColor(&rgba(0xFFFFFF, 0.95));
        rt.DrawRectangle(&Rect::new(r.x - 0.5, r.y - 0.5, r.w + 1.0, r.h + 1.0).d2d(), br, 1.0, None);
        if handles && !matches!(self.drag, Drag::NewSel { .. }) {
            let rad = 4.0 * self.s;
            for (x, y) in Self::handle_pts(r) {
                br.SetColor(&rgba(0xFFFFFF, 1.0));
                rt.FillEllipse(&circle(x, y, rad), br);
                br.SetColor(&rgba(0, 0.25));
                rt.DrawEllipse(&circle(x, y, rad), br, 1.0, None);
            }
        }
    }

    unsafe fn draw_label(&self, g: &Gfx, rt: &ID2D1RenderTarget, br: &ID2D1SolidColorBrush, fmt: &IDWriteTextFormat, r: &Rect) {
        let s = self.s;
        let text = u16s(&format!("{} × {}", r.w as i32, r.h as i32));
        let Ok((layout, tw, th)) = g.layout(&text, fmt, 1000.0) else { return };
        let (px, py) = (8.0 * s, 3.5 * s);
        let (bw, bh) = (tw + px * 2.0, th + py * 2.0);
        let mut y = r.y - bh - 8.0 * s;
        if y < 4.0 * s {
            y = r.y + 8.0 * s;
        }
        let x = r.x.min(self.full().w - bw - 4.0 * s).max(4.0 * s);
        let pill = Rect::new(x, y, bw, bh);
        br.SetColor(&rgba(0x1C1C1E, 0.86));
        rt.FillRoundedRectangle(&pill.rr(6.0 * s), br);
        br.SetColor(&rgba(0xFFFFFF, 0.95));
        rt.DrawTextLayout(pt(x + px, y + py), &layout, br, D2D1_DRAW_TEXT_OPTIONS_NONE);
    }

    unsafe fn draw_editing(&self, g: &Gfx, rt: &ID2D1RenderTarget, br: &ID2D1SolidColorBrush) {
        let Some(i) = self.editing else { return };
        let Some(Shape::Text { x, y, text, color, size }) = self.shapes.get(i) else { return };
        let s = self.s;
        let (cx, cy, bounds) = caret(g, *x, *y, text, *size);
        br.SetColor(&rgba(0xFFFFFF, 0.8));
        rt.DrawRoundedRectangle(&bounds.inflate(5.0 * s).rr(4.0 * s), br, 1.0, None);
        br.SetColor(&rgba(*color, 1.0));
        rt.FillRectangle(&Rect::new(cx, cy, (2.0 * s).max(1.5), size * 1.3).d2d(), br);
    }

    unsafe fn draw_bar(&self, g: &Gfx, rt: &ID2D1RenderTarget, br: &ID2D1SolidColorBrush) {
        let s = self.s;
        let bar = self.bar_rect;
        let rad = 10.0 * s;
        shadow(rt, br, bar, rad, 1.0, s);
        // 深色：近黑底白图标；浅色：近白底深图标
        let (bg, line, fill_on, fill_hot) =
            if self.dark { (0x1C1C1E, 0xFFFFFF, 0.18, 0.09) } else { (0xF7F7F9, 0x000000, 0.10, 0.05) };
        br.SetColor(&rgba(bg, 0.96));
        rt.FillRoundedRectangle(&bar.rr(rad), br);
        br.SetColor(&rgba(line, if self.dark { 0.10 } else { 0.12 }));
        rt.DrawRoundedRectangle(&bar.inflate(-0.5).rr(rad), br, 1.0, None);
        for x in self.seps {
            br.SetColor(&rgba(line, if self.dark { 0.14 } else { 0.12 }));
            rt.DrawLine(pt(x, bar.y + 12.0 * s), pt(x, bar.b() - 12.0 * s), br, 1.0, None);
        }
        for (b, r) in &self.bar {
            let active = matches!(b, Btn::Tool(t) if self.tool == Some(*t)) || *b == Btn::Size(self.size);
            let hot = self.hot == Some(*b);
            if !matches!(b, Btn::Color(_) | Btn::Done) && (active || hot) {
                br.SetColor(&rgba(line, if active { fill_on } else { fill_hot }));
                rt.FillRoundedRectangle(&r.inflate(-3.0 * s).rr(7.0 * s), br);
            }
            let alpha = if *b == Btn::Undo && self.shapes.is_empty() { 0.35 } else { 0.92 };
            self.icon(g, rt, br, *b, r, alpha, hot);
        }
    }

    unsafe fn icon(&self, g: &Gfx, rt: &ID2D1RenderTarget, br: &ID2D1SolidColorBrush, b: Btn, r: &Rect, alpha: f32, hot: bool) {
        let s = self.s;
        let (cx, cy) = (r.cx(), r.cy());
        let lw = 1.6 * s;
        let p = |dx: f32, dy: f32| pt(cx + dx * s, cy + dy * s);
        let fg = if self.dark { 0xFFFFFF } else { 0x1C1C1E };
        br.SetColor(&rgba(fg, alpha));
        match b {
            Btn::Tool(Tool::Rect) => {
                rt.DrawRoundedRectangle(&Rect::new(cx - 7.0 * s, cy - 5.5 * s, 14.0 * s, 11.0 * s).rr(2.0 * s), br, lw, None);
            }
            Btn::Tool(Tool::Arrow) => {
                rt.DrawLine(p(-6.0, 6.0), p(6.0, -6.0), br, lw, &g.round);
                rt.DrawLine(p(6.0, -6.0), p(0.0, -6.0), br, lw, &g.round);
                rt.DrawLine(p(6.0, -6.0), p(6.0, 0.0), br, lw, &g.round);
            }
            Btn::Tool(Tool::Pen) => {
                // 一支斜放的铅笔
                if let Ok(geo) = g.path(|k| {
                    k.BeginFigure(p(-6.5, 6.5), D2D1_FIGURE_BEGIN_HOLLOW);
                    k.AddLine(p(-5.5, 2.5));
                    k.AddLine(p(3.5, -6.5));
                    k.AddLine(p(6.5, -3.5));
                    k.AddLine(p(-2.5, 5.5));
                    k.EndFigure(D2D1_FIGURE_END_CLOSED);
                }) {
                    rt.DrawGeometry(&geo, br, lw, &g.round);
                }
                rt.DrawLine(p(1.5, -4.5), p(4.5, -1.5), br, lw, &g.round);
            }
            Btn::Tool(Tool::Marker) => {
                // 荧光笔：一道半透明的粗线 + 笔头
                br.SetColor(&rgba(0xFFCC00, 0.55 * alpha));
                rt.DrawLine(p(-7.0, 6.0), p(3.0, 6.0), br, 3.5 * s, &g.round);
                br.SetColor(&rgba(fg, alpha));
                if let Ok(geo) = g.path(|k| {
                    k.BeginFigure(p(-3.0, 2.5), D2D1_FIGURE_BEGIN_HOLLOW);
                    k.AddLine(p(3.5, -4.0));
                    k.AddLine(p(7.0, -0.5));
                    k.AddLine(p(0.5, 6.0));
                    k.EndFigure(D2D1_FIGURE_END_CLOSED);
                }) {
                    rt.DrawGeometry(&geo, br, lw, &g.round);
                }
            }
            Btn::Size(i) => {
                let r = [2.0, 3.5, 5.5][i] * s;
                rt.FillEllipse(&circle(cx, cy, r), br);
            }
            Btn::Save => {
                // 往下的箭头落进托盘
                rt.DrawLine(p(0.0, -7.0), p(0.0, 2.5), br, lw, &g.round);
                rt.DrawLine(p(-3.5, -1.0), p(0.0, 2.5), br, lw, &g.round);
                rt.DrawLine(p(3.5, -1.0), p(0.0, 2.5), br, lw, &g.round);
                if let Ok(geo) = g.path(|k| {
                    k.BeginFigure(p(-6.5, 1.0), D2D1_FIGURE_BEGIN_HOLLOW);
                    k.AddLine(p(-6.5, 6.5));
                    k.AddLine(p(6.5, 6.5));
                    k.AddLine(p(6.5, 1.0));
                    k.EndFigure(D2D1_FIGURE_END_OPEN);
                }) {
                    rt.DrawGeometry(&geo, br, lw, &g.round);
                }
            }
            Btn::Tool(Tool::Mosaic) => {
                let c = 4.0 * s;
                for i in 0..3 {
                    for j in 0..3 {
                        let a = if (i + j) % 2 == 0 { alpha } else { alpha * 0.35 };
                        br.SetColor(&rgba(fg, a));
                        let q = Rect::new(cx - 6.5 * s + i as f32 * (c + 0.5 * s), cy - 6.5 * s + j as f32 * (c + 0.5 * s), c, c);
                        rt.FillRectangle(&q.d2d(), br);
                    }
                }
            }
            Btn::Tool(Tool::Text) => {
                rt.DrawLine(p(-6.0, -6.0), p(6.0, -6.0), br, lw, &g.round);
                rt.DrawLine(p(0.0, -6.0), p(0.0, 7.0), br, lw, &g.round);
            }
            Btn::Color(i) => {
                br.SetColor(&rgba(PALETTE[i], 1.0));
                rt.FillEllipse(&circle(cx, cy, 6.5 * s), br);
                if i == self.color {
                    br.SetColor(&rgba(fg, 0.95));
                    rt.DrawEllipse(&circle(cx, cy, 9.5 * s), br, 1.6 * s, None);
                } else if hot {
                    br.SetColor(&rgba(fg, 0.35));
                    rt.DrawEllipse(&circle(cx, cy, 9.5 * s), br, 1.2 * s, None);
                }
            }
            Btn::Undo => {
                if let Ok(geo) = g.path(|k| {
                    k.BeginFigure(p(-6.0, -3.0), D2D1_FIGURE_BEGIN_HOLLOW);
                    k.AddLine(p(2.0, -3.0));
                    k.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(8.0, -3.0), point2: p(8.0, 6.0), point3: p(2.0, 6.0) });
                    k.AddLine(p(-2.0, 6.0));
                    k.EndFigure(D2D1_FIGURE_END_OPEN);
                }) {
                    rt.DrawGeometry(&geo, br, lw, &g.round);
                }
                rt.DrawLine(p(-6.0, -3.0), p(-2.5, -6.5), br, lw, &g.round);
                rt.DrawLine(p(-6.0, -3.0), p(-2.5, 0.5), br, lw, &g.round);
            }
            Btn::Cancel => {
                rt.DrawLine(p(-5.0, -5.0), p(5.0, 5.0), br, lw, &g.round);
                rt.DrawLine(p(5.0, -5.0), p(-5.0, 5.0), br, lw, &g.round);
            }
            Btn::Done => {
                br.SetColor(&rgba(if hot { 0x3395FF } else { ACCENT }, 1.0));
                rt.FillRoundedRectangle(&r.inflate(-3.0 * s).rr(8.0 * s), br);
                br.SetColor(&rgba(0xFFFFFF, 1.0));
                if let Ok(geo) = g.path(|k| {
                    k.BeginFigure(p(-6.0, 0.0), D2D1_FIGURE_BEGIN_HOLLOW);
                    k.AddLine(p(-2.0, 4.0));
                    k.AddLine(p(6.0, -5.0));
                    k.EndFigure(D2D1_FIGURE_END_OPEN);
                }) {
                    rt.DrawGeometry(&geo, br, 2.0 * s, &g.round);
                }
            }
        }
    }

    // ───────────────────────── 导出 ─────────────────────────

    /// 把选区和标注合成一张图
    pub fn export(&self, g: &Gfx) -> Result<Exported> {
        let full = self.full();
        let sel = self.sel.ok_or_else(|| Error::from(E_FAIL))?.round().intersect(&full);
        let (w, h) = (sel.w as u32, sel.h as u32);
        if w == 0 || h == 0 {
            return Err(Error::from(E_FAIL));
        }
        unsafe {
            let wb = g.wic.CreateBitmap(w, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)?;
            {
                let rt = g
                    .d2d
                    .CreateWicBitmapRenderTarget(&wb, &rt_props(D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_ALPHA_MODE_PREMULTIPLIED))?;
                let stride = self.shot.w as u32 * 4;
                let off = (sel.y as usize * self.shot.w as usize + sel.x as usize) * 4;
                let crop = bitmap(&rt, w, h, self.shot.px.as_ptr().add(off), stride)?;
                let mosaic = bitmap(&rt, self.mosaic.w, self.mosaic.h, self.mosaic.px.as_ptr(), self.mosaic.w * 4)?;
                let brush = rt.CreateSolidColorBrush(&rgba(0, 1.0), None)?;
                rt.BeginDraw();
                rt.DrawBitmap(&crop, None, 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
                rt.SetTransform(&translate(-sel.x, -sel.y));
                let p = Painter { g, rt: &rt, brush: &brush, mosaic: Some(&mosaic), mosaic_area: self.mosaic_area() };
                for s in &self.shapes {
                    p.draw(s);
                }
                rt.EndDraw(None, None)?;
            }
            let mut px = vec![0u8; (w * h * 4) as usize];
            wb.CopyPixels(std::ptr::null(), w * 4, &mut px)?;
            Ok(Exported { wic: wb, px, w, h, screen: sel.offset(self.shot.x as f32, self.shot.y as f32) })
        }
    }
}

/// 选区四周的四块
fn around(full: &Rect, c: &Rect) -> Vec<Rect> {
    let v = [
        Rect::new(0.0, 0.0, full.w, c.y),
        Rect::new(0.0, c.b(), full.w, full.h - c.b()),
        Rect::new(0.0, c.y, c.x, c.h),
        Rect::new(c.r(), c.y, full.w - c.r(), c.h),
    ];
    v.into_iter().filter(|r| r.w > 0.0 && r.h > 0.0).collect()
}

fn resize(o: Rect, h: usize, x: f32, y: f32) -> Rect {
    let (mut l, mut t, mut r, mut b) = (o.x, o.y, o.r(), o.b());
    match h {
        0 => (l, t) = (x, y),
        1 => t = y,
        2 => (r, t) = (x, y),
        3 => r = x,
        4 => (r, b) = (x, y),
        5 => b = y,
        6 => (l, b) = (x, y),
        _ => l = x,
    }
    Rect::from_pts((l, t), (r, b))
}

fn resize_cursor(h: usize) -> PCWSTR {
    match h {
        0 | 4 => IDC_SIZENWSE,
        2 | 6 => IDC_SIZENESW,
        1 | 5 => IDC_SIZENS,
        _ => IDC_SIZEWE,
    }
}
