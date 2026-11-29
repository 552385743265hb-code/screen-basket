//! 截图篮：连续截图，一次粘贴给 AI

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod annot;
mod app;
mod basket;
mod capture;
mod clipboard;
mod gfx;
#[cfg(debug_assertions)]
mod icon;
mod overlay;
mod settings;
mod tray;
mod util;

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW};

fn main() {
    // 调试版：`--make-icon <路径.ico>` 用悬浮球的画法导出程序图标，然后退出
    #[cfg(debug_assertions)]
    {
        let args: Vec<String> = std::env::args().collect();
        if let Some(i) = args.iter().position(|a| a == "--make-icon") {
            let out = std::path::PathBuf::from(args.get(i + 1).map_or("assets\\icon.ico", |s| s.as_str()));
            unsafe {
                let _ = windows::Win32::System::Ole::OleInitialize(None);
            }
            match gfx::Gfx::new().and_then(|g| icon::export(&g, &out)) {
                Ok(()) => println!("已导出 {}", out.display()),
                Err(e) => eprintln!("导出失败：{e}"),
            }
            return;
        }
    }
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _mutex = CreateMutexW(None, TRUE, w!("Local\\ScreenBasket.SingleInstance"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // 已经在运行了：让它直接开始截图（把 exe 固定到任务栏，点一下就能截）
            if let Ok(h) = FindWindowW(app::MSG_CLASS, None) {
                let _ = PostMessageW(h, app::WM_CAPTURE_REQ, WPARAM(0), LPARAM(0));
            }
            return;
        }
        // OLE 初始化（单线程套间），拖放要用
        let _ = windows::Win32::System::Ole::OleInitialize(None);
    }
    let autostart = std::env::args().any(|a| a == "--autostart");
    app::run(autostart);
}
