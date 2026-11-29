//! 程序主体：窗口类、快捷键、托盘菜单、截图与粘贴流程

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::Instant;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::DROPEFFECT_COPY;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::basket::{self, Action, Basket, Item};
use crate::capture::{grab, window_rects};
use crate::clipboard;
use crate::gfx::Gfx;
use crate::overlay::{self, Exported, Outcome, Overlay};
use crate::settings::{self, Settings};
use crate::tray::{self, Tray, WM_TRAY};
use crate::util::*;

pub const MSG_CLASS: PCWSTR = w!("ScreenBasket.Msg");
/// 再次启动程序时，通知已在运行的那个去截图
pub const WM_CAPTURE_REQ: u32 = WM_APP + 2;

const HK_CAPTURE: i32 = 1;
const HK_PASTE: i32 = 2;

const T_WAIT_KEYS: usize = 10;
const T_SEQ: usize = 11;
const T_TRIM: usize = 12;

const ID_CAPTURE: usize = 1;
const ID_PASTE: usize = 2;
const ID_CLEAR: usize = 3;
const ID_MODE_FILES: usize = 4;
const ID_MODE_SEQ: usize = 5;
const ID_CLEAR_AFTER: usize = 6;
const ID_AUTOSTART: usize = 7;
const ID_FOLDER: usize = 8;
const ID_EXIT: usize = 9;

struct App {
    g: Gfx,
    hinst: HINSTANCE,
    msg: HWND,
    settings: Settings,
    tray: Tray,
    basket: Basket,
    overlay: Option<Overlay>,
    prev_fg: HWND,
    dir: PathBuf,
    count: usize,
    paste_hotkey: bool,
    capture_hotkey: bool,
    wait_keys: Option<Instant>,
    seq: VecDeque<PathBuf>,
    taskbar_created: u32,
    /// 要在全局状态借用之外做的事（它们会跑模态循环）
    pending_save: Option<Exported>,
    pending_drag: Option<PathBuf>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// 借用全局状态；正在处理别的消息时（重入）返回 None，交给默认处理
fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|c| {
        let mut b = c.try_borrow_mut().ok()?;
        let a = b.as_mut()?;
        Some(f(a))
    })
}

pub fn run(autostart: bool) {
    unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let arrow = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        register(hinst, MSG_CLASS, msg_proc, CS_HREDRAW, HCURSOR::default());
        register(hinst, overlay::class_name(), overlay_proc, CS_DBLCLKS, HCURSOR::default());
        register(hinst, basket::class_name(), basket_proc, CS_HREDRAW, arrow);
        tray::enable_dark_menus();

        let g = match Gfx::new() {
            Ok(g) => g,
            Err(e) => {
                let text = HSTRING::from(format!("图形组件初始化失败：{e}"));
                MessageBoxW(None, &text, w!("截图篮"), MB_ICONERROR);
                return;
            }
        };
        let Ok(msg) = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            MSG_CLASS,
            w!("截图篮"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            hinst,
            None,
        ) else {
            return;
        };
        let Ok(basket) = Basket::new(hinst) else { return };
        let mut tray = Tray::new(msg);
        tray.update(&g, 0);
        tray.add();

        let capture_hotkey =
            RegisterHotKey(msg, HK_CAPTURE, MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT, 'Q' as u32).is_ok();
        if !capture_hotkey {
            tray.balloon("Ctrl+Shift+Q 被占用了", "别的程序占用了这个快捷键，暂时可以点托盘图标截图。");
        } else if !autostart {
            tray.balloon("截图篮已在后台运行", "按 Ctrl+Shift+Q 截图，截好的图会收进右下角的篮子。");
        }

        let app = App {
            g,
            hinst,
            msg,
            settings: Settings::load(),
            tray,
            basket,
            overlay: None,
            prev_fg: HWND::default(),
            dir: settings::shots_dir(),
            count: 0,
            paste_hotkey: false,
            capture_hotkey,
            wait_keys: None,
            seq: VecDeque::new(),
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
            pending_save: None,
            pending_drag: None,
        };
        APP.with(|c| *c.borrow_mut() = Some(app));
        #[cfg(debug_assertions)]
        demo();
        trim_memory();

        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        with_app(|a| a.tray.remove());
    }
}

/// 调试版：`--demo N` 塞 N 张已有截图进篮子，`--demo-open N` 还会直接展开
#[cfg(debug_assertions)]
fn demo() {
    let args: Vec<String> = std::env::args().collect();
    let Some(i) = args.iter().position(|a| a.starts_with("--demo")) else { return };
    if args[i] == "--demo-capture" {
        with_app(|a| {
            a.start_capture();
            if let Some(ov) = a.overlay.as_mut() {
                ov.demo_select(&a.g, crate::util::Rect::new(520.0, 260.0, 720.0, 420.0));
            }
        });
        return;
    }
    let expand = args[i] == "--demo-open";
    let n: usize = args.get(i + 1).and_then(|v| v.parse().ok()).unwrap_or(5);
    with_app(|a| {
        let mut files: Vec<_> = std::fs::read_dir(&a.dir)
            .map(|d| d.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "png")).collect())
            .unwrap_or_default();
        files.sort();
        let start = files.len().saturating_sub(n);
        a.basket.demo(&a.g, &files[start..], expand);
        a.sync();
    });
}

unsafe fn register(
    hinst: HINSTANCE,
    name: PCWSTR,
    proc_: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
    style: WNDCLASS_STYLES,
    cursor: HCURSOR,
) {
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style,
        lpfnWndProc: Some(proc_),
        hInstance: hinst,
        hCursor: cursor,
        lpszClassName: name,
        ..Default::default()
    };
    RegisterClassExW(&wc);
}

// ───────────────────────── 窗口过程 ─────────────────────────

unsafe extern "system" fn msg_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_TRAY && matches!(lp.0 as u32, WM_RBUTTONUP | WM_CONTEXTMENU) {
        show_menu(hwnd);
        return LRESULT(0);
    }
    if let Some(Some(r)) = with_app(|a| a.on_msg(msg, wp, lp)) {
        return r;
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

unsafe extern "system" fn overlay_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let r = with_app(|a| a.on_overlay(msg, wp, lp));
    if let Some(Some((ex, owner))) = with_app(|a| a.pending_save.take().map(|ex| (ex, a.msg))) {
        save_as(owner, ex);
    }
    if let Some(Some(r)) = r {
        return r;
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

/// 另存为：弹出系统的保存对话框，记住上次的文件夹
unsafe fn save_as(owner: HWND, ex: Exported) {
    let name = format!("截图_{}.png", stamp());
    if let Some(path) = save_dialog(owner, settings::save_dir(), &name) {
        with_app(|a| {
            if a.g.save_png(&ex.wic, &path).is_ok() {
                let png = std::fs::read(&path).ok();
                clipboard::set_image(a.msg, &ex.px, ex.w, ex.h, png.as_deref());
                if let Some(dir) = path.parent() {
                    settings::set_save_dir(dir);
                }
            }
        });
    }
    with_app(|a| {
        a.restore_fg();
        a.schedule_trim(800);
    });
}

unsafe fn save_dialog(owner: HWND, dir: Option<PathBuf>, name: &str) -> Option<PathBuf> {
    let dlg: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
    let filter = [COMDLG_FILTERSPEC { pszName: w!("PNG 图片"), pszSpec: w!("*.png") }];
    dlg.SetFileTypes(&filter).ok()?;
    dlg.SetDefaultExtension(w!("png")).ok()?;
    dlg.SetTitle(w!("保存截图")).ok()?;
    dlg.SetFileName(&HSTRING::from(name)).ok()?;
    if let Some(d) = dir.filter(|d| d.is_dir()) {
        if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(d.as_os_str()), None) {
            let _ = dlg.SetFolder(&item);
        }
    }
    dlg.Show(owner).ok()?;
    let item = dlg.GetResult().ok()?;
    let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
    let s = p.to_string().ok();
    CoTaskMemFree(Some(p.0 as *const _));
    s.map(PathBuf::from)
}

/// 把一张截图当文件拖出去：网页和桌面端的输入框都认
unsafe fn drag_file(hwnd: HWND, path: &Path) {
    let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(path.as_os_str()), None) else {
        return;
    };
    let Ok(data) = item.BindToHandler::<_, IDataObject>(None, &BHID_DataObject) else { return };
    let _ = SHDoDragDrop(hwnd, &data, None, DROPEFFECT_COPY);
}

unsafe extern "system" fn basket_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        // 点篮子不抢焦点：光标留在 AI 的输入框里
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_NCHITTEST => {
            let fly = with_app(|a| a.basket.fly_hwnd == hwnd).unwrap_or(false);
            if fly {
                return LRESULT(HTTRANSPARENT as isize);
            }
        }
        _ => {}
    }
    let r = with_app(|a| a.on_basket(hwnd, msg, wp, lp));
    if let Some(Some(path)) = with_app(|a| a.pending_drag.take()) {
        drag_file(hwnd, &path);
    }
    if let Some(Some(r)) = r {
        return r;
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

/// 托盘右键菜单。菜单的模态循环期间不能占着全局状态，所以分三段借用
unsafe fn show_menu(hwnd: HWND) {
    let Some(menu) = with_app(|a| a.build_menu()) else { return };
    let mut p = POINT::default();
    let _ = GetCursorPos(&mut p);
    let _ = SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, p.x, p.y, 0, hwnd, None);
    let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
    let _ = DestroyMenu(menu);
    if cmd.0 > 0 {
        with_app(|a| a.command(cmd.0 as usize));
    }
}

impl App {
    fn on_msg(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let ok = Some(LRESULT(0));
        unsafe {
            match msg {
                WM_HOTKEY => {
                    match wp.0 as i32 {
                        HK_CAPTURE => self.start_capture(),
                        HK_PASTE => self.request_paste(),
                        _ => {}
                    }
                    ok
                }
                WM_CAPTURE_REQ => {
                    self.start_capture();
                    ok
                }
                WM_TRAY => {
                    if lp.0 as u32 == WM_LBUTTONUP {
                        self.start_capture();
                    }
                    ok
                }
                WM_TIMER => {
                    match wp.0 {
                        T_WAIT_KEYS => {
                            let timeout = self.wait_keys.map_or(true, |t| t.elapsed().as_secs_f32() > 3.0);
                            if clipboard::keys_released() || timeout {
                                let _ = KillTimer(self.msg, T_WAIT_KEYS);
                                self.wait_keys = None;
                                self.do_paste();
                            }
                        }
                        T_SEQ => self.seq_step(),
                        T_TRIM => {
                            let _ = KillTimer(self.msg, T_TRIM);
                            trim_memory();
                        }
                        _ => {}
                    }
                    ok
                }
                WM_SETTINGCHANGE | WM_DISPLAYCHANGE | WM_DPICHANGED => {
                    self.tray.update(&self.g, self.count);
                    self.basket.refresh(&self.g);
                    None
                }
                _ if msg == self.taskbar_created && msg != 0 => {
                    // 资源管理器重启后托盘图标要重新加
                    self.tray.add();
                    self.tray.update(&self.g, self.count);
                    ok
                }
                _ => None,
            }
        }
    }

    fn on_overlay(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let ov = self.overlay.as_mut()?;
        match msg {
            WM_SETCURSOR => {
                unsafe {
                    SetCursor(LoadCursorW(None, ov.cursor).unwrap_or_default());
                }
                return Some(LRESULT(1));
            }
            WM_ERASEBKGND => return Some(LRESULT(1)),
            _ => {}
        }
        let (r, out) = ov.handle(&self.g, msg, wp, lp);
        match out {
            Outcome::Done => self.finish_capture(),
            Outcome::Save => {
                // 关掉框选层，保存对话框在借用之外再弹
                if let Some(Ok(ex)) = self.close_overlay() {
                    self.pending_save = Some(ex);
                }
                self.basket.resume(&self.g);
            }
            Outcome::Cancel => self.cancel_capture(),
            Outcome::Stay => {}
        }
        r
    }

    fn on_basket(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        if hwnd != self.basket.hwnd {
            return None;
        }
        let (r, act) = self.basket.handle(&self.g, msg, wp, lp);
        match act {
            Action::PasteAll => self.request_paste(),
            Action::DragOut(p) => self.pending_drag = Some(p),
            Action::None => {}
        }
        self.sync();
        r
    }

    // ───────────────────────── 截图 ─────────────────────────

    fn start_capture(&mut self) {
        if self.overlay.is_some() || !self.seq.is_empty() {
            return;
        }
        unsafe {
            self.prev_fg = GetForegroundWindow();
            self.basket.hide_for_capture();
            self.sync();
            // 等桌面合成器把篮子真正撤下屏幕再截
            let _ = DwmFlush();
            let Some(shot) = grab() else {
                self.basket.resume(&self.g);
                return;
            };
            let skip = [self.msg, self.basket.hwnd, self.basket.fly_hwnd];
            let cands = window_rects((shot.x, shot.y), &skip);
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            let s = dpi_scale_at(p.x, p.y);
            match Overlay::open(&self.g, self.hinst, shot, cands, s) {
                Ok(o) => self.overlay = Some(o),
                Err(_) => self.basket.resume(&self.g),
            }
        }
    }

    /// 导出选区后关掉框选层
    fn close_overlay(&mut self) -> Option<Result<Exported>> {
        let mut ov = self.overlay.take()?;
        let ex = ov.export(&self.g);
        ov.destroy();
        Some(ex)
    }

    fn restore_fg(&self) {
        unsafe {
            if !self.prev_fg.is_invalid() && IsWindow(self.prev_fg).as_bool() {
                let _ = SetForegroundWindow(self.prev_fg);
            }
        }
    }

    fn finish_capture(&mut self) {
        let Some(ex) = self.close_overlay() else { return };
        self.restore_fg();
        match ex {
            Ok(ex) => self.accept(ex),
            Err(_) => self.basket.resume(&self.g),
        }
        self.sync();
        self.schedule_trim(1500);
    }

    fn cancel_capture(&mut self) {
        if let Some(mut ov) = self.overlay.take() {
            ov.destroy();
        }
        self.restore_fg();
        self.basket.resume(&self.g);
        self.schedule_trim(300);
    }

    /// 截好的图：存盘、进剪贴板、飞进篮子
    fn accept(&mut self, ex: Exported) {
        let path = self.dir.join(format!("截图_{}.png", stamp()));
        let saved = self.g.save_png(&ex.wic, &path).is_ok();
        let png = if saved { std::fs::read(&path).ok() } else { None };
        clipboard::set_image(self.msg, &ex.px, ex.w, ex.h, png.as_deref());
        if !saved {
            // 存不下来就只放剪贴板
            self.basket.resume(&self.g);
            return;
        }
        match Item::new(&self.g, path, &ex.wic, ex.w, ex.h, self.basket.scale()) {
            Ok(item) => self.basket.add(&self.g, item, ex),
            Err(_) => self.basket.resume(&self.g),
        }
    }

    fn schedule_trim(&self, ms: u32) {
        unsafe {
            SetTimer(self.msg, T_TRIM, ms, None);
        }
    }

    // ───────────────────────── 粘贴 ─────────────────────────

    /// 快捷键或按钮触发：等修饰键松开后再发 Ctrl+V
    fn request_paste(&mut self) {
        if self.basket.items.is_empty() || !self.seq.is_empty() {
            return;
        }
        self.wait_keys = Some(Instant::now());
        unsafe {
            SetTimer(self.msg, T_WAIT_KEYS, 30, None);
        }
    }

    fn do_paste(&mut self) {
        // 只粘贴勾选的，按截图先后顺序
        let paths = self.basket.selected_paths();
        if paths.is_empty() {
            return;
        }
        if self.settings.paste_files {
            if clipboard::set_files(self.msg, &paths) {
                clipboard::send_ctrl_v();
            }
            if self.settings.clear_after {
                self.basket.clear();
            }
            self.sync();
            self.schedule_trim(500);
        } else {
            self.seq = paths.into();
            self.seq_step();
        }
    }

    /// 逐张粘贴：每张之间留一点时间给目标程序处理
    fn seq_step(&mut self) {
        unsafe {
            let _ = KillTimer(self.msg, T_SEQ);
        }
        if let Some(p) = self.seq.pop_front() {
            if let Ok((px, w, h)) = self.g.load(&p) {
                let png = std::fs::read(&p).ok();
                if clipboard::set_image(self.msg, &px, w, h, png.as_deref()) {
                    clipboard::send_ctrl_v();
                }
            }
        }
        if self.seq.is_empty() {
            if self.settings.clear_after {
                self.basket.clear();
            }
            self.sync();
            self.schedule_trim(500);
        } else {
            unsafe {
                SetTimer(self.msg, T_SEQ, 400, None);
            }
        }
    }

    /// 篮子里张数变化后：同步托盘图标和"全部粘贴"快捷键
    fn sync(&mut self) {
        let n = self.basket.items.len();
        if n != self.count {
            self.count = n;
            self.tray.update(&self.g, n);
        }
        let want = n > 0;
        if want != self.paste_hotkey {
            unsafe {
                if want {
                    self.paste_hotkey =
                        RegisterHotKey(self.msg, HK_PASTE, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, VK_V.0 as u32).is_ok();
                } else {
                    let _ = UnregisterHotKey(self.msg, HK_PASTE);
                    self.paste_hotkey = false;
                }
            }
        }
    }

    // ───────────────────────── 托盘菜单 ─────────────────────────

    fn build_menu(&self) -> HMENU {
        unsafe {
            let menu = CreatePopupMenu().unwrap_or_default();
            let mode = CreatePopupMenu().unwrap_or_default();
            let empty = self.basket.items.is_empty();
            let check = |on: bool| if on { MF_CHECKED } else { MF_UNCHECKED };
            let gray = |off: bool| if off { MF_GRAYED } else { MF_ENABLED };
            let item = |m: HMENU, flags: MENU_ITEM_FLAGS, id: usize, text: &str| {
                let t = HSTRING::from(text);
                let _ = AppendMenuW(m, flags, id, &t);
            };
            let cap = if self.capture_hotkey { "截图\tCtrl+Shift+Q" } else { "截图" };
            item(menu, MF_STRING, ID_CAPTURE, cap);
            item(menu, MF_STRING | gray(empty), ID_PASTE, "粘贴选中的截图\tCtrl+Alt+V");
            item(menu, MF_STRING | gray(empty), ID_CLEAR, "清空截图篮");
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            item(mode, MF_STRING | check(self.settings.paste_files), ID_MODE_FILES, "一次粘贴全部");
            item(mode, MF_STRING | check(!self.settings.paste_files), ID_MODE_SEQ, "逐张粘贴");
            let _ = AppendMenuW(menu, MF_POPUP, mode.0 as usize, w!("粘贴方式"));
            item(menu, MF_STRING | check(self.settings.clear_after), ID_CLEAR_AFTER, "粘贴后清空");
            item(menu, MF_STRING | check(settings::autostart()), ID_AUTOSTART, "开机启动");
            item(menu, MF_STRING, ID_FOLDER, "打开截图文件夹");
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            item(menu, MF_STRING, ID_EXIT, "退出");
            menu
        }
    }

    fn command(&mut self, id: usize) {
        match id {
            ID_CAPTURE => self.start_capture(),
            ID_PASTE => self.request_paste(),
            ID_CLEAR => {
                self.basket.clear();
                self.sync();
                self.schedule_trim(300);
            }
            ID_MODE_FILES | ID_MODE_SEQ => {
                self.settings.paste_files = id == ID_MODE_FILES;
                self.settings.save();
            }
            ID_CLEAR_AFTER => {
                self.settings.clear_after = !self.settings.clear_after;
                self.settings.save();
            }
            ID_AUTOSTART => settings::set_autostart(!settings::autostart()),
            ID_FOLDER => settings::open_folder(&self.dir),
            ID_EXIT => unsafe {
                self.tray.remove();
                PostQuitMessage(0);
            },
            _ => {}
        }
    }
}
