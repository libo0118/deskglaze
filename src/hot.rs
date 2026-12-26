//! 插件文件改了就自动重新载入：盯着插件目录，停笔 400 毫秒后通知界面线程。
use std::sync::Mutex;
use std::time::Duration;
use windows::core::HSTRING;
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

/// 文件变过的插件，由界面线程取走
pub static CHANGED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// 只认清单和程序文件：插件往自己文件夹里写数据、缓存时不能重启它，否则会没完没了
fn counts(p: &str) -> bool {
    const EXT: [&str; 13] = ["ini", "js", "mjs", "ps1", "psm1", "py", "bat", "cmd", "vbs", "exe", "dll", "lua", "rb"];
    p.rsplit_once('.').is_some_and(|(_, e)| EXT.iter().any(|x| e.eq_ignore_ascii_case(x)))
}
/// 一条变化 → 哪个插件；不用理会的返回 None。path 相对于插件目录
fn whose(path: &str, act: FILE_ACTION) -> Option<&str> {
    match path.split_once('\\') {
        Some((id, rest)) => counts(rest).then_some(id),
        // 插件文件夹本身：增删、改名才算（商店安装就是整个文件夹换进来），里面有动静时它的修改时间也会变
        None => (act != FILE_ACTION_MODIFIED).then_some(path),
    }
}
/// FILE_NOTIFY_INFORMATION 一条接一条：下一条的偏移、动作、名字的字节数、名字
fn read(b: &[u8]) -> Vec<String> {
    let n = |i: usize| b.get(i..i + 4).map_or(0, |x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]));
    let (mut v, mut at) = (vec![], 0);
    loop {
        let Some(s) = b.get(at + 12..at + 12 + n(at + 8) as usize) else { break };
        let s = String::from_utf16_lossy(&s.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>());
        if let Some(id) = whose(&s, FILE_ACTION(n(at + 4))) { if !v.iter().any(|x| x == id) { v.push(id.to_string()); } }
        match n(at) { 0 => break, k => at += k as usize }
    }
    v
}

pub fn watch(ui: HWND) {
    let ui = ui.0 as isize;
    let _ = std::thread::Builder::new().stack_size(128 * 1024).spawn(move || loop {
        let d = crate::plugin::user_dir();
        let _ = std::fs::create_dir_all(&d);
        unsafe {
            if let Ok(h) = CreateFileW(&HSTRING::from(d.as_os_str()), FILE_LIST_DIRECTORY.0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, None, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, None) {
                // 按 4 字节对齐
                let mut b = vec![0u32; 4096];
                let mut n = 0u32;
                while ReadDirectoryChangesW(h, b.as_mut_ptr() as _, 16384, true, FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_SIZE, Some(&mut n), None, None).is_ok() {
                    let v = read(std::slice::from_raw_parts(b.as_ptr() as *const u8, n as usize));
                    // 0 是变化太多装不下：不知道是谁，只重新扫描
                    if n > 0 && v.is_empty() { continue; }
                    { let mut c = CHANGED.lock().unwrap(); for id in v { if !c.contains(&id) { c.push(id); } } }
                    // 等写完；这期间的变化系统替我们记着，下一轮一起取
                    std::thread::sleep(Duration::from_millis(400));
                    let _ = PostMessageW(Some(HWND(ui as _)), crate::WM_NOTE, WPARAM(crate::NOTE_HOT), LPARAM(0));
                }
                let _ = CloseHandle(h);
            }
        }
        // 目录被删了之类：过一会儿再盯
        std::thread::sleep(Duration::from_secs(10));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn which() {
        assert_eq!((whose("a\\main.js", FILE_ACTION_MODIFIED), whose("a\\lib\\x.PS1", FILE_ACTION_ADDED)), (Some("a"), Some("a")));
        // 数据文件、文件夹的修改时间不算；整个文件夹换进来算
        assert_eq!((whose("a\\state.json", FILE_ACTION_MODIFIED), whose("a", FILE_ACTION_MODIFIED), whose("a", FILE_ACTION_RENAMED_NEW_NAME)), (None, None, Some("a")));
    }
    #[test]
    fn records() {
        let one = |next: u32, act: FILE_ACTION, s: &str| {
            let w: Vec<u8> = s.encode_utf16().flat_map(u16::to_le_bytes).collect();
            let mut b: Vec<u8> = [next, act.0, w.len() as u32].into_iter().flat_map(u32::to_le_bytes).chain(w).collect();
            b.resize(b.len().next_multiple_of(4), 0);
            b
        };
        let a = one(0, FILE_ACTION_MODIFIED, "甲\\plugin.ini");
        let mut b = one(a.len() as u32, FILE_ACTION_MODIFIED, "甲\\plugin.ini");
        b.extend(one(0, FILE_ACTION_ADDED, "b"));
        assert_eq!((read(&a), read(&b), read(&[])), (vec!["甲".to_string()], vec!["甲".to_string(), "b".into()], vec![]));
        assert!(read(&b[..20]).is_empty());
    }
}
