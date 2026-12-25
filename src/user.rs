//! 当前登录用户的名称和头像。只读取本机系统里的资料，不联网。
use std::sync::OnceLock;
use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::NetworkManagement::NetManagement::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::WindowsProgramming::GetUserNameW;

/// (名称, 头像文件；没有设置头像时为空)
pub fn get() -> &'static (String, String) {
    static U: OnceLock<(String, String)> = OnceLock::new();
    U.get_or_init(|| (name(), picture().unwrap_or_default()))
}

fn name() -> String {
    unsafe {
        let (mut b, mut n) = ([0u16; 257], 257u32);
        if GetUserNameW(Some(PWSTR(b.as_mut_ptr())), &mut n).is_err() { return t!("user.unknown").into(); }
        let login = String::from_utf16_lossy(&b[..n.saturating_sub(1) as usize]);
        // 微软账户、改过显示名的账户另有全名
        let mut p: *mut u8 = std::ptr::null_mut();
        let ok = NetUserGetInfo(PCWSTR::null(), &HSTRING::from(&login), 10, &mut p);
        let full = if ok == 0 && !p.is_null() { (*(p as *const USER_INFO_10)).usri10_full_name.to_string().unwrap_or_default() } else { String::new() };
        if !p.is_null() { let _ = NetApiBufferFree(Some(p as _)); }
        if full.trim().is_empty() { login } else { full.trim().into() }
    }
}

fn picture() -> Option<String> {
    let k = HSTRING::from(format!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\AccountPicture\\Users\\{}", crate::admin::user_sid()?));
    ["Image96", "Image192", "Image64", "Image448"].iter().find_map(|v| {
        let (mut b, mut n) = ([0u16; 520], 1040u32);
        unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, &k, &HSTRING::from(*v), RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY, None, Some(b.as_mut_ptr() as _), Some(&mut n)) }.is_ok().then(|| String::from_utf16_lossy(&b[..(n as usize / 2).saturating_sub(1)])).filter(|f| std::path::Path::new(f).is_file())
    })
}
