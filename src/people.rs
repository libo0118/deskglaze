//! 关于页的作者和贡献者：每次打开都向 GitHub 取最新的名单和头像，取到之前、取不到时用上次存下的。
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

const API: &str = "https://api.github.com/repos/perfree/deskglaze/contributors?per_page=100";
pub const AUTHOR: &str = "perfree";
const AUTHOR_ID: u64 = 34746579;
/// 一次都没连上过时显示的名单，按提交数排；平时以 GitHub 上的为准，不用跟着改
const KNOWN: [(&str, u64); 14] = [("shixiaogaoya", 131505478), ("AhYi8", 56581248), ("dreamlonglll", 45619412), ("mochi0x0", 172157407), ("ibi6", 195998689), ("stabey", 36232531), ("HGithub000", 103265208), ("972321940", 29475950), ("Karos44", 138860460), ("OddlyLabs", 97203022), ("ChiMings", 121717136), ("asuka832", 266648357), ("k10876", 49755726), ("onceMisery", 37446017)];
/// 刚取过就不再取：没登录的，一个 IP 每小时一共只能问 60 次，检查更新也算在里面
const GAP: Duration = Duration::from_secs(300);
/// 一个头像最大多少
const PIC: usize = 512 << 10;

#[derive(Clone, Debug, PartialEq)]
pub struct Person { pub name: String, pub id: u64 }
#[derive(Default)]
pub struct People { /** 不含作者 */ pub list: Vec<Person>, /** 头像已经在本地的 */ pics: Vec<u64>, pub loading: bool, /** 这次没取到：没连上，或者次数用完了 */ pub failed: bool, when: Option<Instant> }
static PEOPLE: Mutex<People> = Mutex::new(People { list: vec![], pics: vec![], loading: false, failed: false, when: None });

fn dir() -> PathBuf { crate::config::dir().join("people") }
fn pic(id: u64) -> PathBuf { dir().join(format!("{id}.img")) }
/// GitHub 用户名只有字母、数字和连字符；会拼进网址，别的一律不要
fn plain(s: &str) -> bool { !s.is_empty() && s.len() <= 39 && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') }
fn parse(b: &[u8]) -> Option<Vec<Person>> {
    #[derive(Deserialize)]
    struct Raw { login: String, id: u64, #[serde(rename = "type")] kind: String }
    let v: Vec<Raw> = serde_json::from_slice(b).ok()?;
    if v.is_empty() { return None; }
    // 机器人账号不算
    Some(v.into_iter().filter(|r| r.kind == "User" && plain(&r.login) && !r.login.eq_ignore_ascii_case(AUTHOR)).map(|r| Person { name: r.login, id: r.id }).collect())
}
fn is_pic(b: &[u8]) -> bool { b.starts_with(&[0xFF, 0xD8, 0xFF]) || b.starts_with(b"\x89PNG") || b.starts_with(b"GIF8") || b.starts_with(b"RIFF") }

impl People {
    /// 头一次用到时，先摆上存下的名单
    fn ready(&mut self) {
        if !self.list.is_empty() { return; }
        self.list = std::fs::read(dir().join("list.json")).ok().and_then(|b| parse(&b)).filter(|v| !v.is_empty())
            .unwrap_or_else(|| KNOWN.iter().map(|(n, id)| Person { name: (*n).into(), id: *id }).collect());
        self.look();
    }
    fn ids(&self) -> Vec<u64> { std::iter::once(AUTHOR_ID).chain(self.list.iter().map(|p| p.id)).collect() }
    fn look(&mut self) { self.pics = self.ids().into_iter().filter(|id| pic(*id).is_file()).collect(); }
    /// 头像文件，还没下载到就没有
    pub fn face(&self, id: u64) -> Option<PathBuf> { self.pics.contains(&id).then(|| pic(id)) }
    pub fn author(&self) -> Option<PathBuf> { self.face(AUTHOR_ID) }
}
pub fn get<T>(f: impl FnOnce(&People) -> T) -> T { let mut p = PEOPLE.lock().unwrap(); p.ready(); f(&p) }

/// 打开了关于页：在后台取一次新的，好了通知设置窗口重画
pub fn refresh(ui: isize) {
    {
        let mut p = PEOPLE.lock().unwrap();
        p.ready();
        if p.loading || p.when.is_some_and(|t| t.elapsed() < GAP) { return; }
        (p.loading, p.failed) = (true, false);
    }
    let tell = move || unsafe { let _ = PostMessageW(Some(HWND(ui as _)), crate::WM_NOTE, WPARAM(crate::NOTE_PICS), LPARAM(0)); };
    let ok = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || {
        let tmp = dir().join("tmp");
        let _ = std::fs::create_dir_all(&tmp);
        let new = crate::store::grab(&[API.into()], &tmp, 1 << 20, 10, "application/vnd.github+json", |b| parse(b).is_some()).ok();
        let want: Vec<u64> = {
            let mut p = PEOPLE.lock().unwrap();
            if let Some(v) = new.as_ref().and_then(|(b, _)| parse(b)) { (p.list, p.when) = (v, Some(Instant::now())); } else { p.failed = true; }
            p.look();
            // 名单没取到时，头像只补还没有的
            p.ids().into_iter().filter(|id| new.is_some() || !p.pics.contains(id)).collect()
        };
        if let Some((b, _)) = &new { let _ = crate::dist::write(&dir().join("list.json"), b); }
        tell();
        for v in want.chunks(12) { faces(v, &tmp); tell(); }
        let _ = std::fs::remove_dir_all(&tmp);
        PEOPLE.lock().unwrap().loading = false;
        tell();
    }).is_ok();
    if !ok { PEOPLE.lock().unwrap().loading = false; }
}
/// 一个 curl 并行下载几个头像，网址里只有数字
fn faces(v: &[u64], tmp: &Path) {
    #[cfg(feature = "shot")]
    if std::env::var("DESKGLAZE_BLOCK").is_ok_and(|b| "https://avatars.githubusercontent.com".contains(&b)) { return; }
    let to: String = v.iter().map(|id| format!(" -o {id} \"https://avatars.githubusercontent.com/u/{id}?s=96\"")).collect();
    let _ = crate::plugin::exec(&format!("curl.exe -sfL -Z --parallel-max 6 --proto =https --proto-redir =https --connect-timeout 4 --max-time 12 --max-filesize {PIC}{to}"), tmp, 20, 96);
    for id in v {
        let Some(b) = std::fs::read(tmp.join(id.to_string())).ok().filter(|b| is_pic(b)) else { continue };
        // 没换头像就不重写：文件时间变了会重新解码，头像会闪一下
        if std::fs::read(pic(*id)).is_ok_and(|o| o == b) || crate::dist::write(&pic(*id), &b).is_ok() {
            let mut p = PEOPLE.lock().unwrap();
            if !p.pics.contains(id) { p.pics.push(*id); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn list() {
        let one = |n: &str, id: u64, k: &str| format!(r#"{{"login":"{n}","id":{id},"type":"{k}","contributions":3}}"#);
        let s = format!("[{},{},{},{},{}]", one("Perfree", 1, "User"), one("a-b1", 2, "User"), one("x[bot]", 3, "Bot"), one("a/../b", 4, "User"), one("c", 5, "User"));
        assert_eq!(parse(s.as_bytes()).unwrap(), [Person { name: "a-b1".into(), id: 2 }, Person { name: "c".into(), id: 5 }]);
        // 问得太多时返回的是一段说明，不是名单
        assert!(parse(br#"{"message":"API rate limit exceeded"}"#).is_none() && parse(b"[]").is_none() && parse(b"").is_none());
        assert!(KNOWN.iter().all(|k| plain(k.0) && k.0 != AUTHOR));
        assert!(is_pic(b"\x89PNG\r\n") && !is_pic(b"<html>"));
    }
}
