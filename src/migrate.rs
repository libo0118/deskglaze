//! 从旧名 Perfree Dock 迁移：关闭旧版、复制配置、改开机自启项。
use std::path::Path;
use std::time::Duration;
use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::*;

/// 请旧版正常退出（它会自己还原任务栏）
pub fn close_old() {
    unsafe {
        if let Ok(h) = FindWindowW(w!("PerfreeDockCtl"), w!("main")) {
            let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

/// 等旧版退出并占住它的互斥量，避免新旧两版同时争抢任务栏。句柄保留到进程结束
fn take_over() -> bool {
    close_old();
    for _ in 0..80 {
        unsafe {
            let Ok(m) = CreateMutexW(None, true, w!("Local\\PerfreeDock")) else { return false };
            if GetLastError() != ERROR_ALREADY_EXISTS { return true; }
            let _ = CloseHandle(m);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

/// 返回 false 表示旧版没有退出，不应继续启动
pub fn run() -> bool {
    if !take_over() {
        crate::config::log("旧版 Perfree Dock 仍在运行，请先退出它");
        return false;
    }
    let new = crate::config::dir();
    if let Err(e) = copy_config(&new.with_file_name("PerfreeDock"), &new) {
        crate::config::log(&format!("迁移旧配置失败: {e}"));
    }
    crate::autostart::migrate();
    true
}

/// 只在新目录还没有配置时复制；config.ini 最后写，中途失败下次会重试
fn copy_config(old: &Path, new: &Path) -> std::io::Result<()> {
    let (from, to) = (old.join("config.ini"), new.join("config.ini"));
    if to.exists() || !from.exists() { return Ok(()); }
    copy_dir(old, new)?;
    std::fs::copy(from, to)?;
    Ok(())
}

/// 不覆盖已有文件
fn copy_dir(old: &Path, new: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(new)?;
    for e in std::fs::read_dir(old)? {
        let e = e?;
        let (n, t) = (e.file_name(), new.join(e.file_name()));
        if n == "config.ini" || n == "log.txt" { continue; }
        if e.file_type()?.is_dir() { copy_dir(&e.path(), &t)?; } else if !t.exists() { std::fs::copy(e.path(), t)?; }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn copies_once() {
        let d = std::env::temp_dir().join(format!("deskglaze-test-{}", std::process::id()));
        let (old, new) = (d.join("old"), d.join("new"));
        fs::create_dir_all(old.join("plugins").join("a")).unwrap();
        fs::write(old.join("config.ini"), "icon=30").unwrap();
        fs::write(old.join("log.txt"), "x").unwrap();
        fs::write(old.join("plugins").join("a").join("plugin.ini"), "name=a").unwrap();
        copy_config(&old, &new).unwrap();
        assert_eq!(fs::read_to_string(new.join("config.ini")).unwrap(), "icon=30");
        assert!(new.join("plugins").join("a").join("plugin.ini").exists() && !new.join("log.txt").exists());
        assert!(old.join("config.ini").exists());
        // 已有新配置时不再覆盖
        fs::write(new.join("config.ini"), "icon=50").unwrap();
        copy_config(&old, &new).unwrap();
        assert_eq!(fs::read_to_string(new.join("config.ini")).unwrap(), "icon=50");
        fs::remove_dir_all(d).unwrap();
    }
}
