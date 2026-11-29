//! 屏幕捕获、窗口枚举（用于自动吸附）、马赛克底图

use std::ffi::c_void;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::util::Rect;

/// 整个虚拟桌面（所有显示器）的一帧画面，像素为 BGRA，alpha 已置 255
pub struct Shot {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub px: Vec<u8>,
}

pub fn grab() -> Option<Shot> {
    unsafe {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let w = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let h = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if w <= 0 || h <= 0 {
            return None;
        }
        let sdc = GetDC(None);
        let mdc = CreateCompatibleDC(sdc);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let result = match CreateDIBSection(mdc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(hbm) => {
                let old = SelectObject(mdc, hbm);
                let ok = BitBlt(mdc, 0, 0, w, h, sdc, x, y, ROP_CODE(SRCCOPY.0 | CAPTUREBLT.0)).is_ok();
                let mut shot = None;
                if ok && !bits.is_null() {
                    let mut px = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize).to_vec();
                    for a in px.iter_mut().skip(3).step_by(4) {
                        *a = 255;
                    }
                    shot = Some(Shot { x, y, w, h, px });
                }
                SelectObject(mdc, old);
                let _ = DeleteObject(hbm);
                shot
            }
            Err(_) => None,
        };
        let _ = DeleteDC(mdc);
        ReleaseDC(None, sdc);
        result
    }
}

/// 马赛克底图：每个格子取平均色，绘制时用最近邻放大
pub struct Mosaic {
    pub px: Vec<u8>,
    pub w: u32,
    pub h: u32,
    pub cell: u32,
}

pub fn pixelate(shot: &Shot, cell: u32) -> Mosaic {
    let (w, h) = (shot.w as u32, shot.h as u32);
    let (mw, mh) = (w.div_ceil(cell), h.div_ceil(cell));
    let mut px = vec![0u8; (mw * mh * 4) as usize];
    for by in 0..mh {
        for bx in 0..mw {
            let (x0, y0) = (bx * cell, by * cell);
            let (x1, y1) = ((x0 + cell).min(w), (y0 + cell).min(h));
            let (mut r, mut g, mut b, mut n) = (0u32, 0u32, 0u32, 0u32);
            let mut yy = y0;
            while yy < y1 {
                let row = (yy * w) as usize * 4;
                let mut xx = x0;
                while xx < x1 {
                    let i = row + xx as usize * 4;
                    b += shot.px[i] as u32;
                    g += shot.px[i + 1] as u32;
                    r += shot.px[i + 2] as u32;
                    n += 1;
                    xx += 2;
                }
                yy += 2;
            }
            let n = n.max(1);
            let o = ((by * mw + bx) * 4) as usize;
            px[o] = (b / n) as u8;
            px[o + 1] = (g / n) as u8;
            px[o + 2] = (r / n) as u8;
            px[o + 3] = 255;
        }
    }
    Mosaic { px, w: mw, h: mh, cell }
}

/// 可见窗口和显示器的矩形，按 Z 序从上到下；坐标相对于 origin
pub fn window_rects(origin: (i32, i32), skip: &[HWND]) -> Vec<Rect> {
    struct Ctx {
        list: Vec<RECT>,
        skip: Vec<HWND>,
    }

    unsafe extern "system" fn on_win(hwnd: HWND, lp: LPARAM) -> BOOL {
        let ctx = &mut *(lp.0 as *mut Ctx);
        if ctx.skip.contains(&hwnd) || !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return TRUE;
        }
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if ex & WS_EX_TRANSPARENT.0 != 0 {
            return TRUE;
        }
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut c_void, 4).is_ok() && cloaked != 0 {
            return TRUE;
        }
        let mut name = [0u16; 64];
        let n = GetClassNameW(hwnd, &mut name).max(0) as usize;
        let cls = String::from_utf16_lossy(&name[..n]);
        if cls == "Progman" || cls == "WorkerW" {
            return TRUE;
        }
        let mut r = RECT::default();
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut r as *mut RECT as *mut c_void,
            size_of::<RECT>() as u32,
        )
        .is_err()
        {
            let _ = GetWindowRect(hwnd, &mut r);
        }
        if r.right - r.left >= 8 && r.bottom - r.top >= 8 {
            ctx.list.push(r);
        }
        TRUE
    }

    unsafe extern "system" fn on_mon(_m: HMONITOR, _dc: HDC, r: *mut RECT, lp: LPARAM) -> BOOL {
        let ctx = &mut *(lp.0 as *mut Ctx);
        ctx.list.push(*r);
        TRUE
    }

    let mut ctx = Ctx { list: Vec::new(), skip: skip.to_vec() };
    unsafe {
        let _ = EnumWindows(Some(on_win), LPARAM(&mut ctx as *mut Ctx as isize));
        let _ = EnumDisplayMonitors(None, None, Some(on_mon), LPARAM(&mut ctx as *mut Ctx as isize));
    }
    ctx.list
        .iter()
        .map(|r| {
            Rect::new(
                (r.left - origin.0) as f32,
                (r.top - origin.1) as f32,
                (r.right - r.left) as f32,
                (r.bottom - r.top) as f32,
            )
        })
        .collect()
}
