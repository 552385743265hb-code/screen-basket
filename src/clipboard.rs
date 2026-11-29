//! 剪贴板：单张图片（DIB + PNG）、多张图片（文件列表），以及模拟 Ctrl+V

use std::path::PathBuf;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Threading::Sleep;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::DROPFILES;

const CF_DIB: u32 = 8;
const CF_HDROP: u32 = 15;

fn open(hwnd: HWND) -> bool {
    // 别的程序可能正占着剪贴板，稍等重试
    for _ in 0..20 {
        if unsafe { OpenClipboard(hwnd) }.is_ok() {
            return true;
        }
        unsafe { Sleep(15) };
    }
    false
}

unsafe fn put(format: u32, bytes: &[u8]) {
    let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)) else { return };
    let p = GlobalLock(h) as *mut u8;
    if p.is_null() {
        let _ = GlobalFree(h);
        return;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
    let _ = GlobalUnlock(h);
    if SetClipboardData(format, HANDLE(h.0)).is_err() {
        let _ = GlobalFree(h);
    }
}

unsafe fn as_bytes<T>(v: &T) -> &[u8] {
    std::slice::from_raw_parts(v as *const T as *const u8, size_of::<T>())
}

/// 单张图片：24 位 DIB（兼容性最好）+ PNG（浏览器、新应用优先用）
pub fn set_image(hwnd: HWND, px: &[u8], w: u32, h: u32, png: Option<&[u8]>) -> bool {
    let stride = ((w * 3 + 3) & !3) as usize;
    let header = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w as i32,
        biHeight: h as i32,
        biPlanes: 1,
        biBitCount: 24,
        biCompression: BI_RGB.0,
        biSizeImage: (stride * h as usize) as u32,
        ..Default::default()
    };
    let mut dib = Vec::with_capacity(size_of::<BITMAPINFOHEADER>() + stride * h as usize);
    dib.extend_from_slice(unsafe { as_bytes(&header) });
    let mut row = vec![0u8; stride];
    for y in (0..h as usize).rev() {
        let src = &px[y * w as usize * 4..(y + 1) * w as usize * 4];
        for x in 0..w as usize {
            row[x * 3..x * 3 + 3].copy_from_slice(&src[x * 4..x * 4 + 3]);
        }
        dib.extend_from_slice(&row);
    }
    if !open(hwnd) {
        return false;
    }
    unsafe {
        let _ = EmptyClipboard();
        put(CF_DIB, &dib);
        if let Some(png) = png {
            put(RegisterClipboardFormatW(w!("PNG")), png);
        }
        let _ = CloseClipboard();
    }
    true
}

/// 多张图片：以文件列表的形式放进剪贴板，AI 对话框里一次粘贴进去
pub fn set_files(hwnd: HWND, paths: &[PathBuf]) -> bool {
    let df = DROPFILES {
        pFiles: size_of::<DROPFILES>() as u32,
        pt: POINT::default(),
        fNC: FALSE,
        fWide: TRUE,
    };
    let mut bytes = unsafe { as_bytes(&df) }.to_vec();
    for p in paths {
        for u in p.to_string_lossy().encode_utf16().chain([0]) {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
    }
    bytes.extend_from_slice(&[0, 0]);
    if !open(hwnd) {
        return false;
    }
    unsafe {
        let _ = EmptyClipboard();
        put(CF_HDROP, &bytes);
        // 告诉目标程序这是"复制"而不是"剪切"
        put(RegisterClipboardFormatW(w!("Preferred DropEffect")), &1u32.to_le_bytes());
        let _ = CloseClipboard();
    }
    true
}

fn key(vk: VIRTUAL_KEY, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// 往当前前台窗口发一次 Ctrl+V
pub fn send_ctrl_v() {
    let inputs = [key(VK_CONTROL, false), key(VK_V, false), key(VK_V, true), key(VK_CONTROL, true)];
    unsafe {
        SendInput(&inputs, size_of::<INPUT>() as i32);
    }
}

/// 快捷键里的修饰键是否都已松开（没松开就发 Ctrl+V 会变成别的组合键）
pub fn keys_released() -> bool {
    [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN, VK_V]
        .iter()
        .all(|k| unsafe { GetAsyncKeyState(k.0 as i32) } >= 0)
}
