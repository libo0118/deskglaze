//! 反馈问题：把描述、软件和系统信息、运行日志整理好，打开填好的 GitHub Issue 页面，由主人自己点提交。
//! 程序不会自己上传任何东西。仓库是公开的，所以日志先去掉用户名、电脑名、邮箱和网址参数，发之前还能看到全文。
use crate::config::{dir, Config};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};

/// 描述框的输入焦点
pub const FOCUS: &str = "#bug";
/// 描述最多多少字
pub const MOST: usize = 1000;
const NEW: &str = "https://github.com/perfree/deskglaze/issues/new";
/// 链接的长度上限。实测超过约 7000 时 GitHub 报错；没登录时它把链接再编码一次带去登录页，
/// 那个地址超过约 8000 就会丢掉已填的内容，所以两种长度都要管
const RAW: usize = 6000;
const TWICE: usize = 7000;

/// 正在写的反馈，关掉设置窗口也留着
pub struct Draft { pub text: String, pub log: bool, /** 按过按钮后的结果，文字的标识 */ pub said: &'static str }
pub static DRAFT: Mutex<Draft> = Mutex::new(Draft { text: String::new(), log: true, said: "" });

fn reg(k: PCWSTR) -> Option<String> {
    use windows::Win32::System::Registry::*;
    let mut b = [0u16; 64];
    let mut n = size_of_val(&b) as u32;
    let ok = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"), k, RRF_RT_REG_SZ, None, Some(b.as_mut_ptr() as _), Some(&mut n)) }.is_ok();
    if !ok { return None; }
    Some(String::from_utf16_lossy(&b[..(n as usize / 2).min(b.len())]).trim_end_matches('\0').into())
}
fn ubr() -> u32 {
    use windows::Win32::System::Registry::*;
    let (mut v, mut n) = (0u32, 4u32);
    let _ = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"), w!("UBR"), RRF_RT_REG_DWORD, None, Some(&mut v as *mut _ as _), Some(&mut n)) };
    v
}
/// 软件和系统的版本，启动时也记进日志
pub fn versions() -> String {
    let s = |k| reg(k).unwrap_or_default();
    format!("DeskGlaze {} {} · Windows {} {} {}.{}", env!("CARGO_PKG_VERSION"), std::env::consts::ARCH, if crate::sys::win10() { 10 } else { 11 }, s(w!("DisplayVersion")), s(w!("CurrentBuildNumber")), ubr())
}
fn cards() -> &'static str {
    static V: OnceLock<String> = OnceLock::new();
    V.get_or_init(|| unsafe {
        use windows::Win32::Graphics::Dxgi::*;
        let Ok(f) = CreateDXGIFactory1::<IDXGIFactory1>() else { return String::new() };
        let mut v: Vec<String> = vec![];
        for i in 0..8 {
            let Ok(d) = f.EnumAdapters1(i).and_then(|a| a.GetDesc1()) else { break };
            if d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 { continue; }
            let n = String::from_utf16_lossy(&d.Description).trim_end_matches('\0').trim().to_string();
            if !v.contains(&n) { v.push(n); }
        }
        v.join(", ")
    })
}
/// 软件和系统信息，一行一项。配置只挑和显示有关的几项
pub fn about(c: &Config) -> Vec<String> {
    let screens = crate::view::displays().iter().map(|i| format!("{}×{} {:.0}%", i.rect.right - i.rect.left, i.rect.bottom - i.rect.top, i.dpi * 100.0)).collect::<Vec<_>>().join(", ");
    let b = |v: bool| v as u8;
    vec![
        versions(),
        t!("bug.gpu", cards()),
        t!("bug.screens", screens),
        t!("bug.options", format!("style={} lens={} palette={} bar={}/{} dock={}/{} genie={} wobble={} hide_taskbar={} tray_host={} admin={} lang={}", c.style, b(c.lens), c.palette, b(c.bar), c.bar_pos, b(c.dock), c.dock_pos, b(c.genie), b(c.wobble), b(c.hide_taskbar), b(c.tray_host), b(c.admin), c.lang)),
        t!("bug.plugins", if c.plugins.is_empty() { "-".into() } else { c.plugins.join(", ") }),
    ]
}

/// 不分大小写地替换；只认 ASCII 的大小写
fn swap(s: &str, from: &str, to: &str) -> String {
    if from.is_empty() { return s.into(); }
    let (a, f) = (s.as_bytes(), from.as_bytes());
    let (mut o, mut i, mut from_i) = (String::new(), 0, 0);
    while i + f.len() <= a.len() {
        if s.is_char_boundary(i) && a[i..i + f.len()].eq_ignore_ascii_case(f) { o += &s[from_i..i]; o += to; i += f.len(); from_i = i; } else { i += 1; }
    }
    o + &s[from_i..]
}
/// 去掉能认出是谁的内容：用户文件夹、用户名、电脑名、邮箱、网址里 ? 后面的参数
fn scrub(s: &str, home: &str, names: &[String]) -> String {
    let mut s = swap(s, home, "%USERPROFILE%");
    // 别的用户的文件夹
    for mark in ["\\users\\", "/users/"] {
        let mut from = 0;
        while let Some(i) = s[from..].to_ascii_lowercase().find(mark).map(|i| from + i + mark.len()) {
            let n = s[i..].find(['\\', '/', '"', '\n', ':']).unwrap_or(s.len() - i);
            s.replace_range(i..i + n, "***");
            from = i + 3;
        }
    }
    // 太短的名字会误伤普通单词
    for n in names.iter().filter(|n| n.chars().count() > 2) { s = swap(&s, n, "***"); }
    let word = |t: &str| {
        if let Some(i) = t.find("://").and_then(|k| t[k..].find('?').map(|i| k + i)) { return format!("{}?…", &t[..i]); }
        // 只换邮箱本身，前后的标点留着
        let part = |c: char| c.is_ascii_alphanumeric() || ".-_+".contains(c);
        if let Some(i) = t.find('@') {
            let a = t[..i].len() - t[..i].chars().rev().take_while(|c| part(*c)).count();
            let b = i + 1 + t[i + 1..].chars().take_while(|c| part(*c)).count();
            if a < i && t[i + 1..b].contains('.') { return format!("{}***{}", &t[..a], &t[b..]); }
        }
        t.to_string()
    };
    s.split('\n').map(|l| l.split(' ').map(word).collect::<Vec<_>>().join(" ")).collect::<Vec<_>>().join("\n")
}
fn clean(s: &str) -> String {
    let v = |k: &str| std::env::var(k).unwrap_or_default();
    scrub(s, &v("USERPROFILE"), &[v("USERNAME"), v("COMPUTERNAME")])
}

/// 最近的日志，已去掉个人信息。界面逐帧重画，几秒内不重复读文件
pub fn recent() -> Vec<String> {
    static LAST: Mutex<Option<(Instant, Vec<String>)>> = Mutex::new(None);
    let mut m = LAST.lock().unwrap();
    if let Some((_, v)) = m.as_ref().filter(|l| l.0.elapsed() < Duration::from_secs(3)) { return v.clone(); }
    let read = |n: &str| std::fs::read(dir().join(n)).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let v = tail(&(read("log.old.txt") + &read("log.txt")));
    *m = Some((Instant::now(), v.clone()));
    v
}
/// 最后 200 行，总共不超过 20000 字
fn tail(s: &str) -> Vec<String> {
    let mut left = 20000usize;
    let mut v: Vec<&str> = s.lines().rev().filter(|l| !l.trim().is_empty()).take(200).take_while(|l| { let n = l.chars().count() + 1; let ok = n <= left; left = left.saturating_sub(n); ok }).collect();
    v.reverse();
    clean(&v.join("\n")).lines().map(String::from).collect()
}

/// 代码块；内容里的 ``` 不能把它提前结束
fn block(v: &[String]) -> String { format!("```\n{}\n```", v.join("\n").replace("```", "'''")) }
/// 完整的反馈
pub fn full(text: &str, about: &[String], log: Option<&[String]>) -> String {
    let mut s = format!("### {}\n{}\n\n### {}\n{}\n", t!("bug.what"), text.trim(), t!("bug.about"), block(about));
    if let Some(l) = log { s += &format!("\n### {}\n{}\n", t!("bug.log"), block(l)); }
    s
}
fn enc(s: &str) -> String {
    s.bytes().fold(String::new(), |mut o, b| { if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { o.push(b as char) } else { o += &format!("%{b:02X}") } o })
}
fn link(title: &str, body: &str) -> Option<String> {
    let u = format!("{NEW}?title={}&body={}", enc(title), enc(body));
    (u.len() <= RAW && u.len() + 2 * u.matches('%').count() <= TWICE).then_some(u)
}
/// (要打开的链接, 放不下、要主人粘贴的内容, 告诉主人什么)
fn plan(text: &str, about: &[String], log: Option<&[String]>) -> (String, Option<String>, &'static str) {
    let first = text.trim().lines().next().unwrap_or("").trim();
    let mut title: String = first.chars().take(40).collect();
    if title.len() < first.len() { title.push('…'); }
    if let Some(u) = link(&title, &full(text, about, log)) { return (u, None, "bug.said.all"); }
    if let Some(l) = log {
        let short = full(text, about, None) + &format!("\n### {}\n{}\n", t!("bug.log"), t!("bug.paste"));
        if let Some(u) = link(&title, &short) { return (u, Some(block(l)), "bug.said.log"); }
    }
    (link(&title, t!("bug.paste")).unwrap_or(NEW.into()), Some(full(text, about, log)), "bug.said.full")
}

/// 0 打开 GitHub 1 复制全文 2 用记事本看全文 3 带不带日志
pub fn act(k: u8, c: &Config) {
    let mut d = DRAFT.lock().unwrap();
    if k == 3 { d.log ^= true; return; }
    if k == 0 && d.text.trim().is_empty() { d.said = "bug.said.empty"; return; }
    let (info, log) = (about(c), d.log.then(recent));
    match k {
        0 => {
            let (url, paste, said) = plan(&d.text, &info, log.as_deref());
            if let Some(p) = paste { crate::tasks::copy_text(&p); }
            crate::tasks::launch(&url, "");
            d.said = said;
        }
        1 => { crate::tasks::copy_text(&full(&d.text, &info, log.as_deref())); d.said = "bug.said.copied"; }
        _ => {
            let f = dir().join("feedback.txt");
            if std::fs::write(&f, full(&d.text, &info, log.as_deref()).replace('\n', "\r\n")).is_ok() { crate::tasks::launch("notepad.exe", &format!("\"{}\"", f.display())); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private() {
        let f = |s: &str| scrub(s, "C:\\Users\\Zhang San", &["Zhang San".into(), "MY-PC".into(), "ab".into()]);
        assert_eq!(f("启动失败 c:\\users\\zhang san\\a.exe: 找不到"), "启动失败 %USERPROFILE%\\a.exe: 找不到");
        assert_eq!(f("D:\\Users\\别人\\x \\\\my-pc\\共享 zhang san"), "D:\\Users\\***\\x \\\\***\\共享 ***");
        assert_eq!(f("C:\\Users\\甲\\a C:\\Users\\乙"), "C:\\Users\\***\\a C:\\Users\\***");
        assert_eq!(f("取 https://a.b/c?token=1&k=2 失败"), "取 https://a.b/c?… 失败");
        assert_eq!(f("账号：a.b@c.com，ab x@y"), "账号：***，ab x@y");
        assert_eq!(f("第一行\n  第二行"), "第一行\n  第二行");
    }
    #[test]
    fn links() {
        crate::lang::set(1);
        let info = ["DeskGlaze 1".to_string()];
        let log = |n: usize| vec!["12-25 日志 100%".to_string(); n];
        let ok = |u: &str| u.starts_with(NEW) && u.len() <= RAW && u.len() + 2 * u.matches('%').count() <= TWICE;
        let (u, p, s) = plan("打不开 & 闪\n第二行", &info, Some(&log(3)));
        assert!(ok(&u) && p.is_none() && s == "bug.said.all" && u.contains("title=%E6%89%93%E4%B8%8D%E5%BC%80%20%26%20%E9%97%AA&body="));
        // 日志放不下：只让主人粘贴日志
        let (u, p, s) = plan("打不开", &info, Some(&log(200)));
        assert!(ok(&u) && s == "bug.said.log" && p.is_some_and(|p| p.starts_with("```") && !p.contains("DeskGlaze")));
        // 描述也放不下：全文粘贴
        let (u, p, s) = plan(&"很长".repeat(MOST / 2), &info, None);
        assert!(ok(&u) && s == "bug.said.full" && p.is_some_and(|p| p.contains("DeskGlaze 1")));
        assert_eq!(block(&["a```b".into()]), "```\na'''b\n```");
    }
    #[test]
    fn last_lines() {
        let s = (0..500).map(|i| format!("行{i}\n")).collect::<String>();
        let v = tail(&s);
        assert_eq!((v.len(), v[0].as_str(), v[199].as_str()), (200, "行300", "行499"));
        assert!(tail(&"长".repeat(30000)).is_empty() && tail("").is_empty());
    }
    #[test]
    fn system() { let v = versions(); assert!(v.contains(env!("CARGO_PKG_VERSION")) && v.contains("Windows 1"), "{v}"); }
}
