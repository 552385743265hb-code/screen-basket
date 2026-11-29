//! 截图篮：可拖动的悬浮球，平时只显示张数；悬停片刻或点击后展开，
//! 按截图先后顺序排列、标号，可勾选要粘贴的几张。另含截图飞进球里的动画。

use std::f32::consts::PI;
use std::path::PathBuf;
use std::time::Instant;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::gfx::*;
use crate::overlay::Exported;
use crate::settings;
use crate::util::*;

/// 强调色（苹果系统蓝）
pub const ACCENT: u32 = 0x0A84FF;
const ACCENT_HOT: u32 = 0x3395FF;

const ANIM_TIMER: usize = 1;
const WM_MOUSELEAVE: u32 = 0x02A3;

// 尺寸（逻辑像素，乘以缩放比例 s 后使用）
const BALL: f32 = 50.0;
const EDGE: f32 = 20.0;
const PAD: f32 = 12.0;
const GAP: f32 = 8.0;
const CELL_W: f32 = 120.0;
const SINGLE_W: f32 = 248.0;
const MIN_INNER: f32 = 220.0;
const BTN_H: f32 = 34.0;
const SHADOW: f32 = 24.0;

// 时长（秒）
const FLY_SECS: f32 = 0.45;
const HOVER_SECS: f32 = 0.2;
const DWELL_SECS: f32 = 0.3;
const BUMP_SECS: f32 = 0.38;
const LEAVE_DELAY: f32 = 0.35;

pub fn class_name() -> PCWSTR {
    w!("ScreenBasket.Basket")
}

/// 篮子里的一张截图：原图在硬盘上，内存里只留缩略图
pub struct Item {
    pub path: PathBuf,
    pub selected: bool,
    tw: u32,
    th: u32,
    px: Vec<u8>,
    bmp: Option<ID2D1Bitmap>,
}

impl Item {
    pub fn new(g: &Gfx, path: PathBuf, src: &IWICBitmapSource, w: u32, h: u32, s: f32) -> Result<Self> {
        // 缩略图按最大显示尺寸（单张展开时）铺满所需的大小生成
        let k = ((SINGLE_W * s) / w as f32).max((SINGLE_W * 0.625 * s) / h as f32).min(1.0);
        let tw = ((w as f32 * k).round() as u32).max(1);
        let th = ((h as f32 * k).round() as u32).max(1);
        let px = g.scaled(src, tw, th)?;
        Ok(Self { path, selected: true, tw, th, px, bmp: None })
    }

    fn ensure(&mut self, g: &Gfx, rt: &ID2D1RenderTarget) -> Option<ID2D1Bitmap> {
        if self.bmp.is_none() {
            if self.px.is_empty() {
                // 画布重建过：从硬盘重新生成缩略图
                let (px, w, h) = g.load(&self.path).ok()?;
                let wb = g.wic_bitmap(w, h, &px).ok()?;
                self.px = g.scaled(&wb, self.tw, self.th).ok()?;
            }
            self.bmp = bitmap(rt, self.tw, self.th, self.px.as_ptr(), self.tw * 4).ok();
            if self.bmp.is_some() {
                // 位图里已有一份，内存里的像素可以丢掉
                self.px = Vec::new();
            }
        }
        self.bmp.clone()
    }
}

struct Fly {
    from: Rect,
    to: Rect,
    start: Instant,
    px: Vec<u8>,
    w: u32,
    h: u32,
    bmp: Option<ID2D1Bitmap>,
    item: Option<Item>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Ball,
    Item(usize),
    Remove(usize),
    Paste,
    Clear,
}

pub enum Action {
    None,
    PasteAll,
    /// 把这张图拖出去（拖进 AI 的输入框）
    DragOut(PathBuf),
}

/// 默认光从左上方来
const LIGHT_ANGLE: f32 = -2.356;
/// 落图时从球边扩散出去的一圈涟漪
const RIPPLE_SECS: f32 = 0.7;

struct Layout {
    ball: Rect,
    panel: Rect,
    cells: Vec<Rect>,
    clear: Rect,
    paste: Rect,
}

pub struct Basket {
    pub hwnd: HWND,
    pub fly_hwnd: HWND,
    pub items: Vec<Item>,
    canvas: Option<Layered>,
    fly_canvas: Option<Layered>,
    fly: Option<Fly>,
    /// 球心（屏幕坐标）
    center: (f32, f32),
    hover: f32,
    hover_on: bool,
    dwell_at: Option<Instant>,
    leave_at: Option<Instant>,
    bump: Option<Instant>,
    hot: Option<Hit>,
    press: Option<(POINT, Option<Hit>)>,
    dragging: bool,
    drag_orig: (f32, f32),
    /// 刚拖完：鼠标离开之前不自动展开
    suppress: bool,
    /// 玻璃高光的方向（弧度），跟着鼠标转
    glint: f32,
    glint_target: f32,
    /// 落图涟漪的起始时间
    ripple: Option<Instant>,
    hits: Vec<(Hit, Rect)>,
    tracking: bool,
    timer: bool,
    last: Instant,
    visible: bool,
    suspended: bool,
    s: f32,
    work: RECT,
    dark: bool,
}

impl Basket {
    pub fn new(hinst: HINSTANCE) -> Result<Self> {
        unsafe {
            let ex = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
            let hwnd = CreateWindowExW(ex, class_name(), w!("截图篮"), WS_POPUP, 0, 0, 1, 1, None, None, hinst, None)?;
            let fly_hwnd = CreateWindowExW(
                ex | WS_EX_TRANSPARENT,
                class_name(),
                w!("截图篮"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                hinst,
                None,
            )?;
            let center = match settings::ball_pos() {
                Some((x, y)) => (x as f32, y as f32),
                None => {
                    let (wk, s) = primary_work_area();
                    let off = (EDGE + BALL / 2.0) * s;
                    (wk.right as f32 - off, wk.bottom as f32 - off)
                }
            };
            let mut b = Self {
                hwnd,
                fly_hwnd,
                items: Vec::new(),
                canvas: None,
                fly_canvas: None,
                fly: None,
                center,
                hover: 0.0,
                hover_on: false,
                dwell_at: None,
                leave_at: None,
                bump: None,
                hot: None,
                press: None,
                dragging: false,
                drag_orig: center,
                suppress: false,
                glint: LIGHT_ANGLE,
                glint_target: LIGHT_ANGLE,
                ripple: None,
                hits: Vec::new(),
                tracking: false,
                timer: false,
                last: Instant::now(),
                visible: false,
                suspended: false,
                s: 1.0,
                work: RECT::default(),
                dark: false,
            };
            b.refresh_metrics();
            Ok(b)
        }
    }

    pub fn scale(&self) -> f32 {
        self.s
    }

    /// 勾选中的截图，按截图先后顺序
    pub fn selected_paths(&self) -> Vec<PathBuf> {
        self.items.iter().filter(|i| i.selected).map(|i| i.path.clone()).collect()
    }

    /// 球所在显示器的工作区和缩放；顺便把球限制在屏幕内
    fn refresh_metrics(&mut self) {
        let (work, s) = work_area_at(self.center.0 as i32, self.center.1 as i32);
        self.work = work;
        self.s = s;
        self.dark = apps_dark();
        self.clamp_center();
    }

    fn clamp_center(&mut self) {
        let r = BALL / 2.0 * self.s;
        let w = &self.work;
        self.center.0 = self.center.0.clamp(w.left as f32 + r, (w.right as f32 - r).max(w.left as f32 + r));
        self.center.1 = self.center.1.clamp(w.top as f32 + r, (w.bottom as f32 - r).max(w.top as f32 + r));
    }

    /// 显示器、缩放或主题变了
    pub fn refresh(&mut self, g: &Gfx) {
        self.refresh_metrics();
        self.paint(g);
    }

    // ───────────────────────── 对外操作 ─────────────────────────

    /// 截图前藏起来（不然会被截进去）
    pub fn hide_for_capture(&mut self) {
        self.land();
        self.end_drag();
        self.collapse_now();
        self.bump = None;
        self.stop_anim();
        self.hide();
        self.suspended = true;
        self.refresh_metrics();
    }

    /// 截图取消后恢复显示
    pub fn resume(&mut self, g: &Gfx) {
        self.suspended = false;
        self.paint(g);
    }

    /// 新截图飞进悬浮球
    pub fn add(&mut self, g: &Gfx, item: Item, ex: Exported) {
        self.land();
        self.suspended = false;
        self.refresh_metrics();
        let (w, h) = (ex.w, ex.h);
        // 飞行用的图不需要太大
        let k = (1600.0 / w.max(h) as f32).min(1.0);
        let (px, fw, fh) = if k < 1.0 {
            let (fw, fh) = (((w as f32 * k) as u32).max(1), ((h as f32 * k) as u32).max(1));
            match g.scaled(&ex.wic, fw, fh) {
                Ok(px) => (px, fw, fh),
                Err(_) => (ex.px, w, h),
            }
        } else {
            (ex.px, w, h)
        };
        self.fly = Some(Fly {
            from: ex.screen,
            to: self.layout().ball,
            start: Instant::now(),
            px,
            w: fw,
            h: fh,
            bmp: None,
            item: Some(item),
        });
        self.paint(g);
        self.paint_fly(g);
        unsafe {
            let _ = SetWindowPos(
                self.fly_hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
        self.start_anim();
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.end_drag();
        self.collapse_now();
        self.hide();
        // 画布和缩略图位图一起释放
        self.canvas = None;
    }

    fn collapse_now(&mut self) {
        self.hover = 0.0;
        self.hover_on = false;
        self.dwell_at = None;
        self.leave_at = None;
        self.hot = None;
        self.press = None;
    }

    fn remove(&mut self, g: &Gfx, i: usize) {
        if i < self.items.len() {
            self.items.remove(i);
        }
        self.hot = None;
        if self.items.is_empty() {
            self.clear();
        } else {
            self.paint(g);
        }
    }

    fn hide(&mut self) {
        if self.visible {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.visible = false;
        }
    }

    /// 飞行动画直接结束，图片落进篮子
    fn land(&mut self) {
        if let Some(mut f) = self.fly.take() {
            unsafe {
                let _ = ShowWindow(self.fly_hwnd, SW_HIDE);
            }
            if let Some(item) = f.item.take() {
                self.items.push(item);
            }
            self.fly_canvas = None;
            self.bump = Some(Instant::now());
            self.ripple = Some(Instant::now());
        }
    }

    /// 调试用：直接塞几张图进来并展开，不用真的去截图
    #[cfg(debug_assertions)]
    pub fn demo(&mut self, g: &Gfx, paths: &[PathBuf], expand: bool) {
        for p in paths {
            if let Ok((px, w, h)) = g.load(p) {
                if let Ok(wb) = g.wic_bitmap(w, h, &px) {
                    if let Ok(it) = Item::new(g, p.clone(), &wb, w, h, self.s) {
                        self.items.push(it);
                    }
                }
            }
        }
        if let Some(it) = self.items.get_mut(1) {
            it.selected = false;
        }
        if expand {
            self.hover = 1.0;
            self.hover_on = true;
        }
        // SB_RIPPLE=1 时假装刚落了一张图，方便连拍涟漪动画
        if std::env::var("SB_RIPPLE").is_ok() {
            self.bump = Some(Instant::now());
            self.ripple = Some(Instant::now());
            self.start_anim();
        }
        self.paint(g);
    }

    // ───────────────────────── 消息 ─────────────────────────

    pub fn handle(&mut self, g: &Gfx, msg: u32, wp: WPARAM, lp: LPARAM) -> (Option<LRESULT>, Action) {
        let done = Some(LRESULT(0));
        match msg {
            WM_TIMER if wp.0 == ANIM_TIMER => {
                self.tick(g);
                (done, Action::None)
            }
            WM_MOUSEMOVE => {
                let (x, y) = lparam_xy(lp);
                let act = self.on_move(g, x, y);
                (done, act)
            }
            WM_MOUSELEAVE => {
                self.tracking = false;
                if !self.dragging {
                    self.dwell_at = None;
                    self.suppress = false;
                    self.hot = None;
                    self.glint_target = LIGHT_ANGLE;
                    if self.hover_on {
                        self.leave_at = Some(Instant::now());
                    }
                    self.start_anim();
                }
                (done, Action::None)
            }
            WM_LBUTTONDOWN => {
                let (x, y) = lparam_xy(lp);
                self.press = Some((cursor(), self.hit(x, y)));
                self.dwell_at = None;
                (done, Action::None)
            }
            WM_LBUTTONUP => {
                let (x, y) = lparam_xy(lp);
                let press = self.press.take();
                if self.dragging {
                    self.end_drag();
                    self.suppress = true;
                    self.refresh_metrics();
                    settings::save_ball_pos(self.center.0 as i32, self.center.1 as i32);
                    self.paint(g);
                    return (done, Action::None);
                }
                let h = self.hit(x, y);
                let act = match (h, press.and_then(|p| p.1)) {
                    (Some(h), Some(p)) if h == p => self.click(g, h),
                    _ => Action::None,
                };
                (done, act)
            }
            WM_CAPTURECHANGED => {
                if self.dragging {
                    self.end_drag();
                    settings::save_ball_pos(self.center.0 as i32, self.center.1 as i32);
                }
                (done, Action::None)
            }
            WM_SETCURSOR => {
                let c = if self.dragging {
                    IDC_SIZEALL
                } else if self.hot.is_some() {
                    IDC_HAND
                } else {
                    IDC_ARROW
                };
                unsafe {
                    SetCursor(LoadCursorW(None, c).unwrap_or_default());
                }
                (Some(LRESULT(1)), Action::None)
            }
            _ => (None, Action::None),
        }
    }

    fn on_move(&mut self, g: &Gfx, x: f32, y: f32) -> Action {
        let p = cursor();
        if self.dragging {
            self.center = (
                self.drag_orig.0 + (p.x - self.press_pt().x) as f32,
                self.drag_orig.1 + (p.y - self.press_pt().y) as f32,
            );
            self.refresh_metrics();
            self.paint(g);
            return Action::None;
        }
        if let Some((pp, ph)) = self.press {
            let d = ((p.x - pp.x) as f32).hypot((p.y - pp.y) as f32);
            if d > 5.0 * self.s {
                match ph {
                    // 按住缩略图拖：把这张图拖出去，面板先收起来别挡住目标
                    Some(Hit::Item(i) | Hit::Remove(i)) => {
                        self.press = None;
                        self.hover_on = false;
                        self.leave_at = None;
                        self.hot = None;
                        self.suppress = true;
                        self.start_anim();
                        if let Some(it) = self.items.get(i) {
                            return Action::DragOut(it.path.clone());
                        }
                    }
                    // 按住球或面板空白处拖：移动悬浮球
                    None | Some(Hit::Ball) => self.start_drag(g),
                    _ => {}
                }
                return Action::None;
            }
        }
        // 收起时高光朝着鼠标
        if self.hover < 1.0 {
            self.glint_target = ((p.y as f32 - self.center.1).atan2(p.x as f32 - self.center.0)).clamp(-PI, PI);
            self.start_anim();
        }
        if !self.tracking {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            unsafe {
                let _ = TrackMouseEvent(&mut tme);
            }
            self.tracking = true;
        }
        self.leave_at = None;
        // 碰到球后停一小会儿才展开，路过不打扰
        if !self.hover_on && !self.suppress && self.press.is_none() && self.dwell_at.is_none() {
            self.dwell_at = Some(Instant::now());
            self.start_anim();
        }
        let h = self.hit(x, y);
        if h != self.hot {
            self.hot = h;
            if !self.timer {
                self.paint(g);
            }
        }
        Action::None
    }

    fn press_pt(&self) -> POINT {
        self.press.map(|p| p.0).unwrap_or_default()
    }

    fn start_drag(&mut self, g: &Gfx) {
        self.dragging = true;
        self.drag_orig = self.center;
        self.hover = 0.0;
        self.hover_on = false;
        self.dwell_at = None;
        self.leave_at = None;
        self.hot = None;
        unsafe {
            SetCapture(self.hwnd);
            SetCursor(LoadCursorW(None, IDC_SIZEALL).unwrap_or_default());
        }
        self.paint(g);
    }

    fn end_drag(&mut self) {
        if self.dragging {
            self.dragging = false;
            unsafe {
                let _ = ReleaseCapture();
            }
        }
    }

    fn click(&mut self, g: &Gfx, h: Hit) -> Action {
        match h {
            Hit::Ball => {
                self.dwell_at = None;
                self.hover_on = true;
                self.start_anim();
                Action::None
            }
            Hit::Paste => {
                if self.items.iter().any(|i| i.selected) {
                    Action::PasteAll
                } else {
                    Action::None
                }
            }
            Hit::Clear => {
                self.clear();
                Action::None
            }
            Hit::Remove(i) => {
                self.remove(g, i);
                Action::None
            }
            Hit::Item(i) => {
                if let Some(it) = self.items.get_mut(i) {
                    it.selected = !it.selected;
                }
                self.paint(g);
                Action::None
            }
        }
    }

    fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        self.hits.iter().find(|(_, r)| r.contains(x, y)).map(|(h, _)| *h)
    }

    // ───────────────────────── 动画 ─────────────────────────

    fn start_anim(&mut self) {
        if !self.timer {
            unsafe {
                SetTimer(self.hwnd, ANIM_TIMER, 15, None);
            }
            self.timer = true;
            self.last = Instant::now();
        }
    }

    fn stop_anim(&mut self) {
        if self.timer {
            unsafe {
                let _ = KillTimer(self.hwnd, ANIM_TIMER);
            }
            self.timer = false;
        }
    }

    fn animating(&self) -> bool {
        let target = if self.hover_on { 1.0 } else { 0.0 };
        self.fly.is_some()
            || self.bump.is_some()
            || self.ripple.is_some()
            || self.dwell_at.is_some()
            || self.leave_at.is_some()
            || self.hover != target
            || angle_diff(self.glint, self.glint_target).abs() > 0.01
    }

    fn tick(&mut self, g: &Gfx) {
        let now = Instant::now();
        let dt = (now - self.last).as_secs_f32().min(0.05);
        self.last = now;
        if self.dwell_at.is_some_and(|t| t.elapsed().as_secs_f32() >= DWELL_SECS) {
            self.dwell_at = None;
            self.hover_on = true;
        }
        if self.leave_at.is_some_and(|t| t.elapsed().as_secs_f32() >= LEAVE_DELAY) {
            self.leave_at = None;
            self.hover_on = false;
        }
        let d = dt / HOVER_SECS;
        self.hover = if self.hover_on { (self.hover + d).min(1.0) } else { (self.hover - d).max(0.0) };
        if self.bump.is_some_and(|b| b.elapsed().as_secs_f32() >= BUMP_SECS) {
            self.bump = None;
        }
        if self.ripple.is_some_and(|b| b.elapsed().as_secs_f32() >= RIPPLE_SECS) {
            self.ripple = None;
        }
        let diff = angle_diff(self.glint, self.glint_target);
        self.glint += diff * (1.0 - (-dt * 9.0).exp());
        if diff.abs() <= 0.01 {
            self.glint = self.glint_target;
        }
        if let Some(f) = &self.fly {
            if f.start.elapsed().as_secs_f32() >= FLY_SECS {
                self.land();
            } else {
                self.paint_fly(g);
            }
        }
        self.paint(g);
        if !self.animating() {
            self.stop_anim();
        }
    }

    // ───────────────────────── 布局 ─────────────────────────

    fn layout(&self) -> Layout {
        let s = self.s;
        let d = BALL * s;
        let ball = Rect::new(self.center.0 - d / 2.0, self.center.1 - d / 2.0, d, d).round();
        let wk = Rect::new(
            self.work.left as f32,
            self.work.top as f32,
            (self.work.right - self.work.left) as f32,
            (self.work.bottom - self.work.top) as f32,
        );

        let n = self.items.len().max(1);
        let cols = match n {
            1 => 1,
            2..=6 => 2,
            _ => 3,
        };
        let rows = n.div_ceil(cols);
        let gap = GAP * s;
        let mut cw = if cols == 1 { SINGLE_W * s } else { CELL_W * s };
        let mut ch = cw * 0.625;
        let fixed = (PAD * 2.0 + BTN_H + GAP * 1.5) * s;
        // 太多张放不下时整体缩小格子
        let avail = wk.h - 2.0 * EDGE * s - fixed;
        let need = rows as f32 * ch + (rows - 1) as f32 * gap;
        if need > avail {
            ch = ((avail - (rows - 1) as f32 * gap) / rows as f32).max(28.0 * s);
            cw = ch / 0.625;
        }
        let grid_w = cols as f32 * cw + (cols - 1) as f32 * gap;
        let grid_h = rows as f32 * ch + (rows - 1) as f32 * gap;
        let inner = grid_w.max(MIN_INNER * s);
        let (pw, ph) = (inner + PAD * 2.0 * s, fixed + grid_h);

        // 面板从球所在的角展开，朝屏幕空的一侧
        let right = ball.cx() > wk.cx();
        let bottom = ball.cy() > wk.cy();
        let m = 4.0 * s;
        let px = if right { ball.r() - pw } else { ball.x }.clamp(wk.x + m, (wk.r() - pw - m).max(wk.x + m));
        let py = if bottom { ball.b() - ph } else { ball.y }.clamp(wk.y + m, (wk.b() - ph - m).max(wk.y + m));
        let panel = Rect::new(px, py, pw, ph).round();

        // 按截图先后顺序：从左上角开始，先横后竖
        let gx = panel.x + PAD * s + (inner - grid_w) / 2.0;
        let cells = (0..self.items.len())
            .map(|i| {
                let (row, col) = (i / cols, i % cols);
                Rect::new(gx + col as f32 * (cw + gap), panel.y + PAD * s + row as f32 * (ch + gap), cw, ch).round()
            })
            .collect();
        let btn_top = panel.b() - (PAD + BTN_H) * s;
        let clear = Rect::new(panel.x + PAD * s, btn_top, 72.0 * s, BTN_H * s).round();
        let bx = clear.r() + gap;
        let paste = Rect::new(bx, btn_top, panel.r() - PAD * s - bx, BTN_H * s).round();
        Layout { ball, panel, cells, clear, paste }
    }

    // ───────────────────────── 绘制 ─────────────────────────

    fn paint(&mut self, g: &Gfx) {
        if self.suspended {
            return;
        }
        if self.items.is_empty() {
            self.hide();
            return;
        }
        let mut canvas = match self.canvas.take() {
            Some(c) => c,
            None => match Layered::new(g) {
                Ok(c) => c,
                Err(_) => return,
            },
        };
        let ok = unsafe { self.draw(g, &mut canvas) }.is_ok();
        if ok {
            self.canvas = Some(canvas);
            if !self.visible {
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                }
                self.visible = true;
            }
        } else {
            // 画布出错：连同绑定在它上面的位图一起作废，下次重建
            for it in &mut self.items {
                it.bmp = None;
            }
        }
    }

    unsafe fn draw(&mut self, g: &Gfx, canvas: &mut Layered) -> Result<()> {
        let s = self.s;
        let lay = self.layout();
        let t = ease_out(self.hover);
        let expanded = self.hover >= 1.0;
        let area = if self.hover > 0.0 { union(&lay.panel, &lay.ball) } else { lay.ball };
        let bounds = area.inflate(SHADOW * s).round();
        let (ox, oy) = (bounds.x, bounds.y);
        let (w, h) = (bounds.w as i32, bounds.h as i32);
        let loc = |r: Rect| r.offset(-ox, -oy);

        canvas.begin(w, h)?;
        let rt: &ID2D1RenderTarget = &canvas.rt;
        let br = rt.CreateSolidColorBrush(&rgba(0, 1.0), None)?;
        let (fg, bg, line) = if self.dark { (0xF5F5F7, 0x232325, 0xFFFFFF) } else { (0x1C1C1E, 0xF7F7F9, 0x000000) };
        let ball = loc(lay.ball);
        self.hits.clear();
        let n = self.items.len();

        // 展开的面板：从球的位置长出来
        if t > 0.001 {
            let pr = Rect::lerp(&ball, &loc(lay.panel), t);
            let rad = lerp(ball.w / 2.0, 14.0 * s, t);
            shadow(rt, &br, pr, rad, t, s);
            br.SetColor(&rgba(bg, 0.97 * t));
            rt.FillRoundedRectangle(&pr.rr(rad), &br);
            br.SetColor(&rgba(line, 0.10 * t));
            rt.DrawRoundedRectangle(&pr.inflate(-0.5).rr(rad), &br, 1.0, None);

            let num_font = g.font(UI_FONT, 11.5 * s, DWRITE_FONT_WEIGHT_BOLD)?;
            for i in 0..n {
                let cell = loc(lay.cells[i]);
                let r = Rect::lerp(&ball, &cell, t);
                let a = ((t - 0.15) / 0.85).clamp(0.0, 1.0);
                if a <= 0.01 {
                    continue;
                }
                let rad = 8.0 * s * t;
                let (tw, th) = (self.items[i].tw as f32, self.items[i].th as f32);
                let sel = self.items[i].selected;
                if let Some(bmp) = self.items[i].ensure(g, rt) {
                    draw_image(rt, &bmp, tw, th, r, rad, a);
                }
                if !sel {
                    // 没勾选的压暗
                    br.SetColor(&rgba(0, 0.45 * a));
                    rt.FillRoundedRectangle(&r.rr(rad), &br);
                }
                let hot = expanded && matches!(self.hot, Some(Hit::Item(j) | Hit::Remove(j)) if j == i);
                if hot && sel {
                    br.SetColor(&rgba(0, 0.10));
                    rt.FillRoundedRectangle(&r.rr(rad), &br);
                }
                if sel {
                    br.SetColor(&rgba(ACCENT, a));
                    rt.DrawRoundedRectangle(&r.inflate(-1.0 * s).rr((rad - s).max(0.0)), &br, 2.0 * s, None);
                } else {
                    br.SetColor(&rgba(line, 0.14 * a));
                    rt.DrawRoundedRectangle(&r.inflate(-0.5).rr(rad), &br, 1.0, None);
                }
                // 左上角的序号：第几张截的
                let (cx, cy) = (r.x + 15.0 * s, r.y + 15.0 * s);
                let rr = 10.5 * s;
                if sel {
                    br.SetColor(&rgba(ACCENT, a));
                    rt.FillEllipse(&circle(cx, cy, rr), &br);
                    br.SetColor(&rgba(0xFFFFFF, a));
                    rt.DrawEllipse(&circle(cx, cy, rr), &br, 1.5 * s, None);
                } else {
                    br.SetColor(&rgba(0, 0.35 * a));
                    rt.FillEllipse(&circle(cx, cy, rr), &br);
                    br.SetColor(&rgba(0xFFFFFF, 0.85 * a));
                    rt.DrawEllipse(&circle(cx, cy, rr), &br, 1.5 * s, None);
                }
                br.SetColor(&rgba(0xFFFFFF, a));
                text_in(g, rt, &br, &(i + 1).to_string(), &num_font, Rect::new(cx - rr, cy - rr, rr * 2.0, rr * 2.0));

                if expanded {
                    let rm = Rect::new(r.r() - 26.0 * s, r.y + 6.0 * s, 20.0 * s, 20.0 * s);
                    if hot {
                        let rm_hot = self.hot == Some(Hit::Remove(i));
                        br.SetColor(&rgba(0x000000, if rm_hot { 0.78 } else { 0.55 }));
                        rt.FillEllipse(&circle(rm.cx(), rm.cy(), 10.0 * s), &br);
                        br.SetColor(&rgba(0xFFFFFF, 0.95));
                        let d = 3.6 * s;
                        rt.DrawLine(pt(rm.cx() - d, rm.cy() - d), pt(rm.cx() + d, rm.cy() + d), &br, 1.6 * s, &g.round);
                        rt.DrawLine(pt(rm.cx() + d, rm.cy() - d), pt(rm.cx() - d, rm.cy() + d), &br, 1.6 * s, &g.round);
                    }
                    self.hits.push((Hit::Remove(i), rm.inflate(2.0 * s)));
                    self.hits.push((Hit::Item(i), r));
                }
            }

            // 底部按钮
            let ba = ((t - 0.4) / 0.6).clamp(0.0, 1.0);
            if ba > 0.0 {
                let font = g.font(UI_FONT, 13.0 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
                let clear = loc(lay.clear);
                let paste = loc(lay.paste);
                let rad = 9.0 * s;
                let ch = self.hot == Some(Hit::Clear);
                br.SetColor(&rgba(line, if ch { 0.13 } else { 0.07 } * ba));
                rt.FillRoundedRectangle(&clear.rr(rad), &br);
                br.SetColor(&rgba(fg, 0.9 * ba));
                text_in(g, rt, &br, "清空", &font, clear);

                let k = self.items.iter().filter(|i| i.selected).count();
                let ph = self.hot == Some(Hit::Paste) && k > 0;
                let pa = if k > 0 { ba } else { ba * 0.4 };
                br.SetColor(&rgba(if ph { ACCENT_HOT } else { ACCENT }, pa));
                rt.FillRoundedRectangle(&paste.rr(rad), &br);
                br.SetColor(&rgba(0xFFFFFF, pa));
                let label = if k <= 1 { "粘贴".to_string() } else { format!("粘贴 {k} 张") };
                text_in(g, rt, &br, &label, &font, paste);
                if expanded {
                    self.hits.push((Hit::Clear, clear));
                    self.hits.push((Hit::Paste, paste));
                }
            }
        }

        // 收起时的悬浮球：玻璃质感，叠放图标 + 张数
        let ba = 1.0 - t;
        if ba > 0.01 {
            // 落图涟漪：从球边扩散出去，越远越淡
            if let Some(rp) = self.ripple {
                let p = (rp.elapsed().as_secs_f32() / RIPPLE_SECS).min(1.0);
                let e = ease_out(p);
                let fade = (1.0 - p) * (1.0 - p);
                br.SetColor(&rgba(if self.dark { 0x64D2FF } else { ACCENT }, 0.55 * fade * ba));
                let rr = ball.w / 2.0 + e * 18.0 * s;
                rt.DrawEllipse(&circle(ball.cx(), ball.cy(), rr), &br, (2.2 - 1.4 * e) * s, None);
            }
            let pulse = self.bump.map_or(0.0, |b| (PI * (b.elapsed().as_secs_f32() / BUMP_SECS).min(1.0)).sin());
            rt.SetTransform(&scale_at(1.0 + 0.06 * pulse, ball.cx(), ball.cy()));
            let look = BallLook { s, dark: self.dark, glint: self.glint, a: ba, pulse, count: Some(n) };
            glass_ball(g, rt, &br, ball, &look)?;
            rt.SetTransform(&identity());
            if self.hover < 1.0 {
                self.hits.push((Hit::Ball, ball));
            }
        }
        canvas.present(self.hwnd, ox as i32, oy as i32, w, h)
    }

    fn paint_fly(&mut self, g: &Gfx) {
        let s = self.s;
        let Some(f) = self.fly.as_mut() else { return };
        let p = (f.start.elapsed().as_secs_f32() / FLY_SECS).min(1.0);
        let e = ease_in_out(p);
        let r = Rect::lerp(&f.from, &f.to, e);
        let b = r.inflate(SHADOW * s).round();
        if self.fly_canvas.is_none() {
            self.fly_canvas = Layered::new(g).ok();
        }
        let Some(canvas) = self.fly_canvas.as_mut() else { return };
        let (w, h) = (b.w as i32, b.h as i32);
        unsafe {
            if canvas.begin(w, h).is_err() {
                return;
            }
            let rt: &ID2D1RenderTarget = &canvas.rt;
            if f.bmp.is_none() {
                f.bmp = bitmap(rt, f.w, f.h, f.px.as_ptr(), f.w * 4).ok();
            }
            let local = r.offset(-b.x, -b.y);
            // 越飞越圆，最后正好变成球
            let rad = lerp(0.0, local.w.min(local.h) / 2.0, e * e);
            if let Ok(br) = rt.CreateSolidColorBrush(&rgba(0, 1.0), None) {
                shadow(rt, &br, local, rad, e, s);
                if let Some(bmp) = &f.bmp {
                    draw_image(rt, bmp, f.w as f32, f.h as f32, local, rad, 1.0);
                }
                br.SetColor(&rgba(0xFFFFFF, 0.35 * e));
                rt.DrawRoundedRectangle(&local.inflate(-0.5).rr(rad), &br, 1.0, None);
            }
            let _ = canvas.present(self.fly_hwnd, b.x as i32, b.y as i32, w, h);
        }
    }
}

/// 球的外观参数
#[derive(Clone, Copy)]
pub struct BallLook {
    /// 尺寸缩放（逻辑像素 → 物理像素）
    pub s: f32,
    pub dark: bool,
    /// 高光方向（弧度）
    pub glint: f32,
    /// 整体透明度
    pub a: f32,
    /// 落图弹跳 0~1
    pub pulse: f32,
    /// 张数；None 表示画成程序图标（不写数字、图案居中放大、球体不透明、只留贴边光）
    pub count: Option<usize>,
}

/// 玻璃球：居中恒定的柔光 + 半透明球体 + 叠放的图片图标和张数。
/// 深色是烟灰玻璃，浅色是磨砂白玻璃，跟随系统主题。
pub unsafe fn glass_ball(
    g: &Gfx,
    rt: &ID2D1RenderTarget,
    br: &ID2D1SolidColorBrush,
    ball: Rect,
    look: &BallLook,
) -> Result<()> {
    let BallLook { s, dark, glint, a, pulse, count } = *look;
    let icon = count.is_none();
    let (cx, cy, r) = (ball.cx(), ball.cy(), ball.w / 2.0);
    // 高光方向只跟着鼠标微微偏一点，光晕本身不动
    let (lx, ly) = (glint.cos(), glint.sin());
    const CYAN: u32 = 0x64D2FF;

    // 浅色：先垫一层很淡的投影，白球放在白底上也分得清
    if !dark && !icon {
        let sr = r + 9.0 * s;
        let shade = radial(
            rt,
            (cx, cy + 2.0 * s),
            sr,
            &[(0.0, 0, 0.0), ((r - 3.0 * s) / sr, 0, 0.0), (r / sr, 0, 0.14 * a), (1.0, 0, 0.0)],
        )?;
        rt.FillEllipse(&circle(cx, cy + 2.0 * s, sr), &shade);
    }

    // 外圈光晕：居中、恒定。外面一层大而柔，里面一层紧贴球边、更亮
    let (halo_c, halo_a, ring_c, ring_a) =
        if dark { (CYAN, 0.34, CYAN, 0.62) } else { (0x5AC8FA, 0.30, ACCENT, 0.42) };
    let layers: &[(u32, f32, f32)] = if icon { &[(ring_c, 0.8, 7.0)] } else { &[(halo_c, halo_a, 19.0), (ring_c, ring_a, 7.0)] };
    for &(c, alpha, spread) in layers {
        let gr = r + spread * s;
        let edge = r / gr;
        let glow = radial(
            rt,
            (cx, cy),
            gr,
            &[(0.0, c, 0.0), (edge * 0.9, c, 0.0), (edge, c, alpha * a), (1.0, c, 0.0)],
        )?;
        rt.FillEllipse(&circle(cx, cy, gr), &glow);
    }

    // 球体：靠光源处略亮
    let (hi, hi_a, lo, lo_a) =
        if dark { (0x4A4A4E, 0.74, 0x1C1C1E, 0.86) } else { (0xFFFFFF, 0.94, 0xD6E0EE, 0.90) };
    // 图标要不透明，不然贴在桌面上会透出底色
    let (hi_a, lo_a) = if icon { (1.0, 1.0) } else { (hi_a, lo_a) };
    let body = radial(
        rt,
        (cx + lx * r * 0.35, cy + ly * r * 0.35),
        r * 1.45,
        &[(0.0, hi, hi_a * a), (1.0, lo, lo_a * a)],
    )?;
    rt.FillEllipse(&circle(cx, cy, r), &body);

    // 背光一侧的一抹青色折射
    let tint = radial(
        rt,
        (cx - lx * r * 0.6, cy - ly * r * 0.6),
        r * 0.85,
        &[(0.0, CYAN, if dark { 0.16 } else { 0.12 } * a), (1.0, CYAN, 0.0)],
    )?;
    rt.FillEllipse(&circle(cx, cy, r), &tint);

    // 高光：迎光一侧一团柔白，避开中间的图标
    let spec = radial(
        rt,
        (cx + lx * r * 0.55, cy + ly * r * 0.55),
        r * 0.62,
        &[(0.0, 0xFFFFFF, if dark { 0.62 } else { 0.95 } * a), (0.5, 0xFFFFFF, if dark { 0.22 } else { 0.40 } * a), (1.0, 0xFFFFFF, 0.0)],
    )?;
    rt.FillEllipse(&circle(cx, cy, r), &spec);
    // 再点一颗集中的亮斑，像玻璃上反射的灯
    let (sx, sy) = (cx + lx * r * 0.6, cy + ly * r * 0.6);
    let dot = radial(
        rt,
        (sx, sy),
        r * 0.26,
        &[(0.0, 0xFFFFFF, 0.95 * a), (0.45, 0xFFFFFF, 0.55 * a), (1.0, 0xFFFFFF, 0.0)],
    )?;
    rt.FillEllipse(&circle(sx, sy, r * 0.26), &dot);

    // 背光一侧沿边一道淡淡的反光，玻璃感更足
    let bounce = radial(
        rt,
        (cx - lx * r * 0.78, cy - ly * r * 0.78),
        r * 0.45,
        &[(0.0, 0xFFFFFF, if dark { 0.20 } else { 0.35 } * a), (1.0, 0xFFFFFF, 0.0)],
    )?;
    rt.FillEllipse(&circle(cx, cy, r), &bounce);

    // 亮边：迎光处亮、背光处淡；外面再描一圈细线压住轮廓
    let (rim_hi, rim_lo) = if dark { (0.92, 0.12) } else { (1.0, 0.45) };
    let rim = linear(
        rt,
        (cx + lx * r, cy + ly * r),
        (cx - lx * r, cy - ly * r),
        &[(0.0, 0xFFFFFF, rim_hi * a), (1.0, 0xFFFFFF, rim_lo * a)],
    )?;
    rt.DrawEllipse(&circle(cx, cy, r - 0.9 * s), &rim, 1.6 * s, None);
    br.SetColor(&rgba(0, if dark { 0.35 } else { 0.10 } * a));
    rt.DrawEllipse(&circle(cx, cy, r + 0.3 * s), br, 0.8 * s, None);

    // 叠放的两张图：后一张描边、前一张实心带小山小太阳；落图时轻轻跳一下、错开一点
    let (fg, cut) = if dark { (0xF5F5F7, 0x2C2C2E) } else { (0x1C1C1E, 0xF4F6FA) };
    // 图案自己的缩放：程序图标里没有数字，图案放大居中
    let k = if icon { s * 1.5 } else { s };
    let lift = 2.5 * s * pulse;
    let spread = 1.5 * s * pulse;
    let (cw, ch, cr) = (17.0 * k, 13.0 * k, 2.6 * k);
    let (icx, icy) = if icon { (cx, cy + 0.5 * k) } else { (cx, cy - 5.0 * s - lift) };
    let front = Rect::new(icx - cw / 2.0 - 1.6 * k, icy - ch / 2.0 + 1.6 * k, cw, ch);
    let back = front.offset(3.4 * k + spread, -3.4 * k - spread);
    br.SetColor(&rgba(fg, 0.55 * a));
    rt.DrawRoundedRectangle(&back.inflate(-0.65 * k).rr(cr), br, 1.3 * k, None);
    // 前一张外圈留一道和球体同色的缝，跟后一张分开
    br.SetColor(&rgba(cut, a));
    rt.FillRoundedRectangle(&front.inflate(1.3 * k).rr(cr + 1.3 * k), br);
    br.SetColor(&rgba(fg, 0.92 * a));
    rt.FillRoundedRectangle(&front.rr(cr), br);
    // 画面：太阳 + 两座山
    br.SetColor(&rgba(cut, a));
    rt.FillEllipse(&circle(front.x + 4.6 * k, front.y + 4.0 * k, 1.6 * k), br);
    let (fx, fy) = (front.x, front.y);
    let foot = fy + ch - 2.3 * k;
    let hills = g.path(|sk| {
        let p = |x: f32, y: f32| pt(fx + x * k, y);
        sk.BeginFigure(p(2.3, foot), D2D1_FIGURE_BEGIN_FILLED);
        sk.AddLine(p(7.4, fy + 5.6 * k));
        sk.AddLine(p(10.4, fy + 8.6 * k));
        sk.AddLine(p(11.8, fy + 7.2 * k));
        sk.AddLine(p(14.7, foot));
        sk.EndFigure(D2D1_FIGURE_END_CLOSED);
    })?;
    rt.FillGeometry(&hills, br, None);

    // 张数：小一号，放在图标下面
    if let Some(n) = count {
        let font = g.font(UI_FONT, 11.5 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
        let label = if n > 99 { "99+".to_string() } else { n.to_string() };
        br.SetColor(&rgba(fg, 0.78 * a));
        text_in(g, rt, br, &label, &font, Rect::new(cx - r, cy + 5.0 * s, 2.0 * r, 13.0 * s));
    }
    Ok(())
}

fn cursor() -> POINT {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    p
}

/// 两个角度之差，取最短的那一边
fn angle_diff(from: f32, to: f32) -> f32 {
    let mut d = (to - from) % (2.0 * PI);
    if d > PI {
        d -= 2.0 * PI;
    } else if d < -PI {
        d += 2.0 * PI;
    }
    d
}

fn stops(list: &[(f32, u32, f32)]) -> Vec<D2D1_GRADIENT_STOP> {
    list.iter().map(|&(position, c, a)| D2D1_GRADIENT_STOP { position, color: rgba(c, a) }).collect()
}

unsafe fn radial(rt: &ID2D1RenderTarget, c: (f32, f32), r: f32, list: &[(f32, u32, f32)]) -> Result<ID2D1RadialGradientBrush> {
    let col = rt.CreateGradientStopCollection(&stops(list), D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
    let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
        center: pt(c.0, c.1),
        gradientOriginOffset: pt(0.0, 0.0),
        radiusX: r,
        radiusY: r,
    };
    rt.CreateRadialGradientBrush(&props, None, &col)
}

unsafe fn linear(rt: &ID2D1RenderTarget, a: (f32, f32), b: (f32, f32), list: &[(f32, u32, f32)]) -> Result<ID2D1LinearGradientBrush> {
    let col = rt.CreateGradientStopCollection(&stops(list), D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
    let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: pt(a.0, a.1), endPoint: pt(b.0, b.1) };
    rt.CreateLinearGradientBrush(&props, None, &col)
}

fn union(a: &Rect, b: &Rect) -> Rect {
    let (l, t) = (a.x.min(b.x), a.y.min(b.y));
    Rect::new(l, t, a.r().max(b.r()) - l, a.b().max(b.b()) - t)
}

unsafe fn text_in(g: &Gfx, rt: &ID2D1RenderTarget, br: &ID2D1SolidColorBrush, text: &str, fmt: &IDWriteTextFormat, r: Rect) {
    let t = u16s(text);
    if let Ok((l, w, h)) = g.layout(&t, fmt, 2000.0) {
        rt.DrawTextLayout(pt(r.cx() - w / 2.0, r.cy() - h / 2.0), &l, br, D2D1_DRAW_TEXT_OPTIONS_NONE);
    }
}
