//! 托盘图标：运行时用 Direct2D 画出来，跟随任务栏深浅色；篮子里有图时右上角亮一个蓝点

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::basket::ACCENT;
use crate::gfx::*;
use crate::util::*;

pub const WM_TRAY: u32 = WM_APP + 1;

pub struct Tray {
    hwnd: HWND,
    icon: HICON,
    tip: String,
}

fn fill(dst: &mut [u16], s: &str) {
    let n = dst.len() - 1;
    for (d, c) in dst.iter_mut().zip(s.encode_utf16().take(n)) {
        *d = c;
    }
}

impl Tray {
    pub fn new(hwnd: HWND) -> Self {
        Self { hwnd, icon: HICON::default(), tip: "截图篮".into() }
    }

    fn data(&self) -> NOTIFYICONDATAW {
        let mut d = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_TRAY,
            hIcon: self.icon,
            ..Default::default()
        };
        fill(&mut d.szTip, &self.tip);
        d
    }

    pub fn add(&self) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_ADD, &self.data());
        }
    }

    pub fn remove(&self) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.data());
        }
    }

    /// 按篮子里的张数更新图标和提示文字
    pub fn update(&mut self, g: &Gfx, count: usize) {
        let old = self.icon;
        if let Ok(icon) = make_icon(g, taskbar_light(), count > 0) {
            self.icon = icon;
        }
        self.tip = if count > 0 { format!("截图篮 · {count} 张") } else { "截图篮".into() };
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &self.data());
            if !old.is_invalid() && old != self.icon {
                let _ = DestroyIcon(old);
            }
        }
    }

    pub fn balloon(&self, title: &str, text: &str) {
        let mut d = self.data();
        d.uFlags = NIF_INFO;
        d.dwInfoFlags = NIIF_NONE | NIIF_NOSOUND;
        fill(&mut d.szInfoTitle, title);
        fill(&mut d.szInfo, text);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &d);
        }
    }
}

/// 取景框四角 + 中间一块小方片
fn make_icon(g: &Gfx, light: bool, dot: bool) -> Result<HICON> {
    let (_, s) = primary_work_area();
    let size = (16.0 * s).round().max(16.0) as u32;
    let k = size as f32 / 16.0;
    let color = if light { 0x1C1C1E } else { 0xFFFFFF };
    unsafe {
        let wb = g.wic.CreateBitmap(size, size, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)?;
        {
            let rt = g
                .d2d
                .CreateWicBitmapRenderTarget(&wb, &rt_props(D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_ALPHA_MODE_PREMULTIPLIED))?;
            let br = rt.CreateSolidColorBrush(&rgba(color, 1.0), None)?;
            rt.BeginDraw();
            rt.Clear(Some(&rgba(0, 0.0)));
            let (a, b, l, w) = (1.75 * k, 16.0 * k - 1.75 * k, 4.5 * k, 1.5 * k);
            let corners = [(a, a, 1.0, 1.0), (b, a, -1.0, 1.0), (b, b, -1.0, -1.0), (a, b, 1.0, -1.0)];
            for (i, (cx, cy, dx, dy)) in corners.into_iter().enumerate() {
                if dot && i == 1 {
                    continue;
                }
                rt.DrawLine(pt(cx, cy), pt(cx + dx * l, cy), &br, w, &g.round);
                rt.DrawLine(pt(cx, cy), pt(cx, cy + dy * l), &br, w, &g.round);
            }
            rt.FillRoundedRectangle(&Rect::new(5.0 * k, 6.0 * k, 6.0 * k, 4.0 * k).rr(1.2 * k), &br);
            if dot {
                br.SetColor(&rgba(ACCENT, 1.0));
                rt.FillEllipse(&circle(12.5 * k, 3.5 * k, 3.0 * k), &br);
            }
            rt.EndDraw(None, None)?;
        }
        let mut px = vec![0u8; (size * size * 4) as usize];
        wb.CopyPixels(std::ptr::null(), size * 4, &mut px)?;
        // 图标要的是非预乘 alpha
        for p in px.chunks_exact_mut(4) {
            let a = p[3] as u32;
            if a > 0 && a < 255 {
                for c in &mut p[..3] {
                    *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
                }
            }
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size as i32,
                biHeight: -(size as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let color_bmp = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
        std::ptr::copy_nonoverlapping(px.as_ptr(), bits as *mut u8, px.len());
        let mask = CreateBitmap(size as i32, size as i32, 1, 1, None);
        let info = ICONINFO { fIcon: TRUE, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color_bmp };
        let icon = CreateIconIndirect(&info);
        let _ = DeleteObject(color_bmp);
        let _ = DeleteObject(mask);
        icon
    }
}

/// 让右键菜单跟随系统深色模式（uxtheme 未公开接口，失败就算了）
pub fn enable_dark_menus() {
    unsafe {
        let Ok(h) = LoadLibraryW(w!("uxtheme.dll")) else { return };
        if let Some(f) = GetProcAddress(h, PCSTR(135usize as *const u8)) {
            let set: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(f);
            set(1);
        }
        if let Some(f) = GetProcAddress(h, PCSTR(136usize as *const u8)) {
            let flush: unsafe extern "system" fn() = std::mem::transmute(f);
            flush();
        }
    }
}
