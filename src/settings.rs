//! 设置：存在注册表 HKCU\Software\ScreenBasket；开机启动写 Run 键

use std::path::PathBuf;

use windows::core::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Shell::*;

use crate::util::reg_dword;

const KEY: PCWSTR = w!("Software\\ScreenBasket");
const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_NAME: PCWSTR = w!("ScreenBasket");

pub struct Settings {
    /// true：一次性以文件粘贴全部；false：逐张粘贴
    pub paste_files: bool,
    /// 全部粘贴后清空篮子
    pub clear_after: bool,
}

impl Settings {
    pub fn load() -> Self {
        Self {
            paste_files: reg_dword(KEY, w!("PasteMode")).unwrap_or(0) == 0,
            clear_after: reg_dword(KEY, w!("ClearAfterPaste")).unwrap_or(0) != 0,
        }
    }

    pub fn save(&self) {
        set_dword(w!("PasteMode"), if self.paste_files { 0 } else { 1 });
        set_dword(w!("ClearAfterPaste"), self.clear_after as u32);
    }
}

/// 上次"另存为"选的文件夹
pub fn save_dir() -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    let mut sz = (buf.len() * 2) as u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            KEY,
            w!("SaveDir"),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut sz),
        )
        .ok()
        .ok()?;
    }
    let n = (sz as usize / 2).saturating_sub(1).min(buf.len());
    let s = String::from_utf16_lossy(&buf[..n]);
    (!s.is_empty()).then(|| PathBuf::from(s))
}

pub fn set_save_dir(dir: &std::path::Path) {
    let v: Vec<u16> = dir.to_string_lossy().encode_utf16().chain([0]).collect();
    unsafe {
        let _ = RegSetKeyValueW(
            HKEY_CURRENT_USER,
            KEY,
            w!("SaveDir"),
            REG_SZ.0,
            Some(v.as_ptr() as *const _),
            (v.len() * 2) as u32,
        );
    }
}

/// 悬浮球位置（球心的屏幕坐标）
pub fn ball_pos() -> Option<(i32, i32)> {
    Some((reg_dword(KEY, w!("BallX"))? as i32, reg_dword(KEY, w!("BallY"))? as i32))
}

pub fn save_ball_pos(x: i32, y: i32) {
    set_dword(w!("BallX"), x as u32);
    set_dword(w!("BallY"), y as u32);
}

fn set_dword(name: PCWSTR, v: u32) {
    unsafe {
        let _ = RegSetKeyValueW(HKEY_CURRENT_USER, KEY, name, REG_DWORD.0, Some(&v as *const u32 as *const _), 4);
    }
}

pub fn autostart() -> bool {
    let mut sz = 0u32;
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, RUN_NAME, RRF_RT_REG_SZ, None, None, Some(&mut sz)).is_ok() }
}

pub fn set_autostart(on: bool) {
    unsafe {
        if on {
            let mut buf = [0u16; 1024];
            let n = GetModuleFileNameW(None, &mut buf) as usize;
            let exe = String::from_utf16_lossy(&buf[..n]);
            let cmd: Vec<u16> = format!("\"{exe}\" --autostart").encode_utf16().chain([0]).collect();
            let _ = RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN,
                RUN_NAME,
                REG_SZ.0,
                Some(cmd.as_ptr() as *const _),
                (cmd.len() * 2) as u32,
            );
        } else {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, RUN_NAME);
        }
    }
}

/// 截图保存位置：图片\截图篮
pub fn shots_dir() -> PathBuf {
    let base = unsafe {
        match SHGetKnownFolderPath(&FOLDERID_Pictures, KF_FLAG_DEFAULT, None) {
            Ok(p) => {
                let s = p.to_string().ok();
                CoTaskMemFree(Some(p.0 as *const _));
                s.map(PathBuf::from)
            }
            Err(_) => None,
        }
    };
    let dir = base.unwrap_or_else(std::env::temp_dir).join("截图篮");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub fn open_folder(dir: &std::path::Path) {
    unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(dir.as_os_str()),
            None,
            None,
            windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
        );
    }
}
