//! 在线安装插件。
//!
//! 插件在单独的仓库里，合并后自动生成清单 index.txt，记着提交号和每个文件的 SHA-256。
//! 清单只从 GitHub 或 jsDelivr 取；文件可以走任意加速源，但校验值对不上就丢弃，所以加速源不需要被信任。
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

/// 设置窗口里这一页的标识；下载源的选择也以它为名存在配置里
pub const PAGE: &str = ":store";
/// 下载源：自动、GitHub、jsDelivr、加速 1、加速 2、自定义
pub const SOURCES: [&str; 6] = ["source.auto", "GitHub", "jsDelivr", "source.mirror1", "source.mirror2", "source.custom"];
const REPO: &str = "perfree/deskglaze-plugins";
pub const HOME: &str = "https://github.com/perfree/deskglaze-plugins";
const FAST: [&str; 2] = ["https://gh-proxy.com/", "https://ghproxy.net/"];
/// 分类；清单里写的不在其中时归入最后一个
/// 各分类显示的名称，与 KINDS 一一对应；清单里写的始终是中文
pub const NAMES: [&str; 6] = ["store.kind.system", "store.kind.music", "store.kind.time", "store.kind.work", "store.kind.life", "store.kind.other"];
pub const KINDS: [&str; 6] = ["系统", "音乐", "时间", "效率", "生活", "其他"];
const BIG: usize = 1 << 20;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Have { No, Same, Differs }
#[derive(Clone, Debug, PartialEq)]
pub struct File { pub name: String, pub sha: String, pub size: usize }
#[derive(Clone, Debug, PartialEq)]
pub struct Entry { pub id: String, pub name: String, pub desc: String, pub by: String, /** KINDS 的序号 */ pub kind: usize, pub run: bool, pub files: Vec<File>, pub icon: Option<File>, pub preview: Option<File>, pub have: Have }
#[derive(Default)]
pub struct Shop { pub list: Vec<Entry>, pub loading: bool, pub err: String, pub late: bool, /** 已经下载好的图片（校验值） */ pub pics: Vec<String>, /** 没下载到的（下载源 + 校验值），刷新或换源后再试 */ fail: Vec<String>, pub busy: Option<String>, tag: String, when: Option<Instant> }
pub static SHOP: Mutex<Shop> = Mutex::new(Shop { list: vec![], loading: false, err: String::new(), late: false, pics: vec![], fail: vec![], busy: None, tag: String::new(), when: None });

fn old_dir() -> PathBuf { crate::config::dir().join("plugins-old") }
fn pic_dir() -> PathBuf { crate::config::dir().join("store-cache") }
/// 图片在本地的缓存文件，以校验值命名
pub fn pic(f: &File) -> PathBuf { pic_dir().join(format!("{}{}", f.sha, &f.name[f.name.len() - 4..])) }
fn tmp_dir() -> PathBuf { crate::config::dir().join("plugins-tmp") }
/// 文件夹名、文件名都只允许这些字符：既不会跑出插件目录，也不会影响命令行
fn plain(s: &str) -> bool { !s.is_empty() && s.len() <= 64 && !s.starts_with('.') && !s.ends_with('.') && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) }

impl Entry {
    /// 名称、说明、作者、分类里包含每一个搜索词；pick：0 全部，1 已安装，之后是各分类
    pub fn fits(&self, pick: usize, find: &str) -> bool {
        let all = format!("{} {} {} {} {} {}", self.name, self.desc, self.by, self.id, KINDS[self.kind], crate::lang::tr(NAMES[self.kind])).to_lowercase();
        (match pick { 0 => true, 1 => self.have != Have::No, n => self.kind == n - 2 }) && find.to_lowercase().split_whitespace().all(|w| all.contains(w))
    }
}

struct Index { tag: String, time: u64, list: Vec<Entry> }
fn parse(s: &str) -> Option<Index> { parse_in(crate::lang::code(), s) }
fn parse_in(code: &str, s: &str) -> Option<Index> {
    let (mut tag, mut time, mut v) = (String::new(), 0, Vec::<Entry>::new());
    for l in s.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        if let Some(id) = l.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            if !plain(id) { return None; }
            v.push(Entry { id: id.into(), name: id.into(), desc: String::new(), by: String::new(), kind: KINDS.len() - 1, run: false, files: vec![], icon: None, preview: None, have: Have::No });
            continue;
        }
        let (k, x) = l.split_once('=')?;
        // name.en= 这样的行只在对应语言下使用；清单里排在原文后面，直接盖掉
        let k = match k.split_once('.') { Some((k, c)) if c == code => k, Some(_) => continue, None => k };
        match (k, v.last_mut()) {
            ("ref", None) => tag = x.into(),
            ("time", None) => time = x.parse().ok()?,
            ("author", Some(e)) => e.by = x.chars().take(24).collect(),
            ("name", Some(e)) => e.name = x.chars().take(24).collect(),
            ("desc", Some(e)) => e.desc = x.into(),
            ("tag", Some(e)) => e.kind = KINDS.iter().position(|t| *t == x).unwrap_or(KINDS.len() - 1),
            ("run", Some(e)) => e.run = x == "1",
            // 图片只在商店里显示，不随插件安装
            (k @ ("file" | "icon" | "preview"), Some(e)) => {
                let p: Vec<_> = x.split('|').collect();
                let [name, sha, size] = p[..] else { return None };
                let size = size.parse().ok().filter(|n| *n <= BIG)?;
                if !plain(name) || sha.len() != 64 { return None; }
                if !sha.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) { return None; }
                let f = File { name: name.into(), sha: sha.into(), size };
                match k {
                    "file" => e.files.push(f),
                    _ if ![".png", ".jpg"].iter().any(|x| name.ends_with(x)) => return None,
                    "icon" => e.icon = Some(f),
                    _ => e.preview = Some(f),
                }
            }
            // 以后新增的键，旧版本跳过
            _ => {}
        }
    }
    let ok = |e: &Entry| (1..=20).contains(&e.files.len()) && e.files.iter().any(|f| f.name == "plugin.ini");
    (plain(&tag) && v.iter().all(ok)).then_some(Index { tag, time, list: v })
}

pub fn sha(b: &[u8]) -> String {
    use windows::Win32::Security::Cryptography::*;
    let mut o = [0u8; 32];
    if unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, b, &mut o) }.is_err() { return String::new(); }
    o.iter().map(|b| format!("{b:02x}")).collect()
}

/// 已装的与清单是否一致
fn check(e: &Entry) -> Have {
    let d = crate::plugin::user_dir().join(&e.id);
    if !d.join("plugin.ini").is_file() { return Have::No; }
    if e.files.iter().all(|f| std::fs::read(d.join(&f.name)).is_ok_and(|b| sha(&b) == f.sha)) { Have::Same } else { Have::Differs }
}
/// 本地插件有变化后重新核对
pub fn scan() { for e in &mut SHOP.lock().unwrap().list { e.have = check(e); } }

/// 自己填的加速地址：必须是 https，不含会影响命令行的字符
fn custom(s: &str) -> Option<String> {
    let s = s.trim();
    let ok = s.len() > 12 && s.starts_with("https://") && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '/' | '.' | '-' | '_'));
    ok.then(|| format!("{}/", s.trim_end_matches('/')))
}
fn raw(tag: &str, p: &str) -> String { format!("https://raw.githubusercontent.com/{REPO}/{tag}/{p}") }
fn cdn(tag: &str, p: &str) -> String { format!("https://cdn.jsdelivr.net/gh/{REPO}@{tag}/{p}") }
/// 依次尝试的地址：选中的在最前，不通时退回官方源；「自动」最后才用加速站
fn urls(src: usize, own: &str, tag: &str, p: &str) -> Vec<String> {
    let (g, j) = (raw(tag, p), cdn(tag, p));
    match src {
        1 => vec![g, j],
        2 => vec![j, g],
        3 | 4 => vec![format!("{}{g}", FAST[src - 3]), j, g],
        5 => custom(own).map(|c| format!("{c}{g}")).into_iter().chain([j, g]).collect(),
        _ => vec![j, g.clone(), format!("{}{g}", FAST[0]), format!("{}{g}", FAST[1])],
    }
}
/// 可以拼在 GitHub 文件地址前面的加速站，选中的在最前；选了 GitHub 就不用。给主程序的更新用
pub fn mirrors(src: usize, own: &str) -> Vec<String> {
    match src {
        1 => vec![],
        3 | 4 => vec![FAST[src - 3].into(), FAST[4 - src].into()],
        5 => custom(own).into_iter().collect(),
        _ => FAST.map(String::from).to_vec(),
    }
}
/// 返回内容和它来自第几个地址
fn fetch(v: &[String], dir: &Path, good: impl Fn(&[u8]) -> bool) -> Result<(Vec<u8>, usize), String> { grab(v, dir, BIG, 7, "application/vnd.github.raw", good) }
/// max 是大小上限，secs 是每个地址最多用的秒数，kind 是想要的内容类型
pub fn grab(v: &[String], dir: &Path, max: usize, secs: u32, kind: &str, good: impl Fn(&[u8]) -> bool) -> Result<(Vec<u8>, usize), String> {
    let mut bad = false;
    for (i, u) in v.iter().enumerate() {
        // 自检：模拟连不上某些地址
        #[cfg(feature = "shot")]
        if std::env::var("DESKGLAZE_BLOCK").is_ok_and(|b| u.contains(&b)) { continue; }
        let _ = std::fs::remove_file(dir.join("download"));
        // 只允许 https，跳转后也一样
        let r = crate::plugin::exec(&format!("curl.exe -sfL --proto =https --proto-redir =https --connect-timeout 4 --max-time {secs} --speed-limit 4096 --speed-time 12 --max-filesize {max} -H \"Accept: {kind}\" -o download \"{u}\""), dir, secs + 13, 64);
        if r.is_err() { continue; }
        match std::fs::read(dir.join("download")) { Ok(b) if good(&b) => { let _ = std::fs::remove_file(dir.join("download")); return Ok((b, i)); } _ => bad = true }
    }
    Err(if bad { t!("store.err.sha") } else { t!("store.err.net") }.into())
}

fn tell(ui: isize, what: usize) { unsafe { let _ = PostMessageW(Some(HWND(ui as _)), crate::WM_NOTE, WPARAM(what), LPARAM(0)); } }
fn go(ui: isize, f: impl FnOnce() + Send + 'static) -> bool { std::thread::Builder::new().stack_size(256 * 1024).spawn(move || { f(); tell(ui, crate::NOTE_STORE); }).is_ok() }

/// 一张要显示的图片
struct Want { id: String, file: File, tag: String, src: usize, own: String }
/// 等着下载的和正在下载的
struct Line { q: Vec<Want>, now: Vec<String>, running: usize }
static LINE: Mutex<Line> = Mutex::new(Line { q: vec![], now: vec![], running: 0 });

/// 卡片滚动到眼前才调用：排队下载图片。返回是否还在加载（false 表示没有下载到）
pub fn want(s: &Shop, ui: isize, id: &str, f: &File, src: usize, own: &str) -> bool {
    if s.fail.contains(&format!("{src}{}", f.sha)) { return false; }
    let mut l = LINE.lock().unwrap();
    if l.now.contains(&f.sha) || l.q.iter().any(|w| w.file.sha == f.sha) { return true; }
    l.q.push(Want { id: id.into(), file: f.clone(), tag: s.tag.clone(), src, own: own.into() });
    // 最多三路同时下载，先好的先显示
    if l.running < 3 {
        let ok = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || loop {
            let part = {
                let mut l = LINE.lock().unwrap();
                // 最后滚到的最先下载
                let n = l.q.len().saturating_sub(2);
                let v = l.q.split_off(n);
                if v.is_empty() { l.running -= 1; return; }
                l.now.extend(v.iter().map(|w| w.file.sha.clone()));
                v
            };
            let mine: Vec<String> = part.iter().map(|w| w.file.sha.clone()).collect();
            pics(part);
            LINE.lock().unwrap().now.retain(|s| !mine.contains(s));
            tell(ui, crate::NOTE_PICS);
        }).is_ok();
        if ok { l.running += 1; }
    }
    true
}
/// 一个 curl 并行下载几张图片，核对后才放进缓存
fn pics(mut left: Vec<Want>) {
    let d = pic_dir();
    let _ = std::fs::create_dir_all(&d);
    let mark = |v: &mut Vec<Want>| v.retain(|w| {
        let ok = std::fs::read(pic(&w.file)).is_ok_and(|b| sha(&b) == w.file.sha);
        if ok { SHOP.lock().unwrap().pics.push(w.file.sha.clone()); }
        !ok
    });
    mark(&mut left);
    for k in 0..6 {
        let v: Vec<(String, &File)> = left.iter().filter_map(|w| Some((urls(w.src, &w.own, &w.tag, &format!("plugins/{}/{}", w.id, w.file.name)).into_iter().nth(k)?, &w.file))).collect();
        if v.is_empty() { break; }
        #[cfg(feature = "shot")]
        if let Ok(b) = std::env::var("DESKGLAZE_BLOCK") { if v.iter().any(|x| x.0.contains(&b)) { std::thread::sleep(Duration::from_millis(400)); continue; } }
        let to: String = v.iter().map(|(u, f)| format!(" -o {}.part \"{u}\"", f.sha)).collect();
        let _ = crate::plugin::exec(&format!("curl.exe -sfL -Z --parallel-max 6 --proto =https --proto-redir =https --connect-timeout 4 --max-time 12 --max-filesize {BIG}{to}"), &d, 20, 96);
        for (_, f) in v {
            let p = d.join(format!("{}.part", f.sha));
            if std::fs::read(&p).is_ok_and(|b| b.len() == f.size && sha(&b) == f.sha) { let _ = std::fs::rename(&p, pic(f)); } else { let _ = std::fs::remove_file(&p); }
        }
        mark(&mut left);
    }
    SHOP.lock().unwrap().fail.extend(left.iter().map(|w| format!("{}{}", w.src, w.file.sha)));
}
/// 删掉清单里已经没有的图片
fn tidy(list: &[Entry]) {
    let keep: Vec<PathBuf> = list.iter().flat_map(|e| [&e.icon, &e.preview]).flatten().map(pic).collect();
    for f in std::fs::read_dir(pic_dir()).into_iter().flatten().flatten() { if f.file_name() != INDEX && !f.path().extension().is_some_and(|e| e == "part") && !keep.contains(&f.path()) { let _ = std::fs::remove_file(f.path()); } }
}

const INDEX: &str = "index.txt";
fn show(x: &Index) {
    let mut s = SHOP.lock().unwrap();
    (s.tag, s.list) = (x.tag.clone(), x.list.clone());
    for e in &mut s.list { e.have = check(e); }
}
/// 最新的清单 (内容, 是否可能过时)。都来自 GitHub 或 jsDelivr
fn latest() -> Option<(String, bool)> {
    let d = tmp_dir();
    let _ = std::fs::create_dir_all(&d);
    let text = |b: &[u8]| std::str::from_utf8(b).ok().map(String::from);
    let good = |b: &[u8]| text(b).is_some_and(|t| parse(&t).is_some());
    let get = |u: String| fetch(&[u], &d, good).ok().and_then(|(b, _)| text(&b));
    if let Some(t) = get(raw("main", INDEX)) { return Some((t, false)); }
    // 文件域名不通时，向 github.com 问最新提交号，再从 jsDelivr 取那个提交的内容：固定到提交的地址不会有旧缓存
    let head = |b: &[u8]| { let t = String::from_utf8_lossy(b); let i = t.find(" refs/heads/main")?; let h = t.get(i.checked_sub(40)?..i)?; h.bytes().all(|c| c.is_ascii_hexdigit()).then(|| h.to_string()) };
    let sha = fetch(&[format!("https://github.com/{REPO}.git/info/refs?service=git-upload-pack")], &d, |b| head(b).is_some()).ok().and_then(|(b, _)| head(&b));
    if let Some(t) = sha.and_then(|h| get(cdn(&h, INDEX))) { return Some((t, false)); }
    if let Some(t) = get(format!("https://api.github.com/repos/{REPO}/contents/{INDEX}?ref=main")) { return Some((t, false)); }
    // jsDelivr 对分支有长达 12 小时的缓存，最后才用
    get(cdn("main", INDEX)).map(|t| (t, true))
}

/// 取清单；一分钟内取过就不再取
pub fn refresh(ui: isize, force: bool) {
    {
        let mut s = SHOP.lock().unwrap();
        if s.loading || s.busy.is_some() || !force && s.when.is_some_and(|t| t.elapsed() < Duration::from_secs(60)) { return; }
        (s.loading, s.err) = (true, String::new());
        s.fail.clear();
    }
    let ok = go(ui, move || {
        // 先显示上次的，再去取新的
        let kept = std::fs::read_to_string(pic_dir().join(INDEX)).ok().and_then(|t| parse(&t));
        if let Some(k) = &kept { show(k); tell(ui, crate::NOTE_STORE); }
        let new = latest();
        let (net, late) = match &new { Some((_, late)) => (true, *late), None => (false, false) };
        // 取到的可能是旧缓存：只有更新的才换上
        let best = match (new.and_then(|(t, _)| Some((parse(&t)?, t))), kept) {
            (Some((n, _)), Some(k)) if n.time < k.time => Some(k),
            (Some((n, t)), _) => { let _ = std::fs::create_dir_all(pic_dir()); let _ = std::fs::write(pic_dir().join(INDEX), t); Some(n) }
            (None, k) => k,
        };
        if let Some(x) = &best { show(x); }
        {
            let mut s = SHOP.lock().unwrap();
            (s.loading, s.late) = (false, late);
            if net { s.when = Some(Instant::now()); } else { s.err = if best.is_some() { t!("store.err.old") } else { t!("store.err.list") }.into(); }
        }
        if let Some(x) = best.filter(|_| net) { tidy(&x.list); }
    });
    if !ok { SHOP.lock().unwrap().loading = false; }
}

/// 安装或更新一个插件。src 是下载源序号，own 是自定义加速地址
pub fn install(ui: isize, id: &str, src: usize, own: &str) {
    let (e, tag) = {
        let mut s = SHOP.lock().unwrap();
        if s.busy.is_some() { return; }
        let Some(e) = s.list.iter().find(|e| e.id == id).cloned() else { return };
        (s.busy, s.err) = (Some(id.into()), String::new());
        (e, s.tag.clone())
    };
    let own = own.to_string();
    let ok = go(ui, move || {
        let r = put(&e, |f| fetch(&urls(src, &own, &tag, &format!("plugins/{}/{}", e.id, f.name)), &tmp_dir(), |b| b.len() == f.size && sha(b) == f.sha).map(|x| x.0));
        let mut s = SHOP.lock().unwrap();
        s.busy = None;
        if let Err(x) = r { s.err = t!("store.err.install", e.name, x); }
        let h = check(&e);
        if let Some(x) = s.list.iter_mut().find(|x| x.id == e.id) { x.have = h; }
    });
    if !ok { SHOP.lock().unwrap().busy = None; }
}
/// 全部文件齐了才换上；原来的移到 plugins-old
fn put(e: &Entry, get: impl Fn(&File) -> Result<Vec<u8>, String>) -> Result<(), String> {
    let new = tmp_dir().join(&e.id);
    let io = |x: std::io::Error| t!("store.err.write", x);
    let _ = std::fs::remove_dir_all(&new);
    std::fs::create_dir_all(&new).map_err(io)?;
    for f in &e.files { std::fs::write(new.join(&f.name), get(f)?).map_err(io)?; }
    let dst = crate::plugin::user_dir().join(&e.id);
    std::fs::create_dir_all(crate::plugin::user_dir()).map_err(io)?;
    let old = if dst.exists() { Some(aside(&e.id).map_err(io)?) } else { None };
    if let Err(x) = std::fs::rename(&new, &dst) {
        if let Some(o) = old { let _ = std::fs::rename(o, &dst); }
        return Err(io(x));
    }
    Ok(())
}
/// 移到 plugins-old，不直接删除：里面可能有主人自己改过的东西
fn aside(id: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(old_dir())?;
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let to = old_dir().join(format!("{id}-{t}"));
    std::fs::rename(crate::plugin::user_dir().join(id), &to)?;
    Ok(to)
}
pub fn remove(id: &str) -> bool { !id.is_empty() && !id.contains(['/', '\\', ':']) && id != ".." && id != "." && aside(id).is_ok() }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn find() {
        let h = "a".repeat(64);
        let x = parse(&format!("ref=v\n[todo]\nname=待办清单\ndesc=记事\ntag=效率\nfile=plugin.ini|{h}|5\n[b]\nname=B\ntag=没见过\nfile=plugin.ini|{h}|5\n")).unwrap().list;
        let ids = |p, f: &str| x.iter().filter(|e| e.fits(p, f)).map(|e| e.id.as_str()).collect::<Vec<_>>();
        assert_eq!((ids(0, ""), ids(1, ""), ids(5, ""), ids(7, "")), (vec!["todo", "b"], vec![], vec!["todo"], vec!["b"]));
        assert_eq!((ids(0, " TODO 记事 "), ids(0, "效率"), ids(0, "待办 没有")), (vec!["todo"], vec!["todo"], vec![]));
    }
    #[test]
    fn hostile() {
        let h = "a".repeat(64);
        let one = |id: &str, f: &str| parse(&format!("ref=v1\ntime=7\n[{id}]\nnew=x\nfile={f}|{h}|5\n"));
        assert_eq!(one("ok", "plugin.ini").map(|x| (x.time, x.list[0].files[0].size)), Some((7, 5)));
        assert!(one("..", "plugin.ini").is_none() && one("a/b", "plugin.ini").is_none() && one("ok", "..\\plugin.ini").is_none() && one("ok", "a.ps1").is_none());
        assert!(parse("<html>404</html>").is_none() && parse("").is_none());
        assert!(custom("http://a.example.com").is_none() && custom("https://a.com/\" -o x").is_none() && custom("").is_none());
        assert_eq!(custom(" https://a.example.com/gh ").as_deref(), Some("https://a.example.com/gh/"));
        assert!(!remove("..") && !remove("") && !remove("a/b") && !remove("c:"));
    }
    #[test]
    fn sources() {
        assert_eq!(sha(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        for i in 0..SOURCES.len() { let v = urls(i, "", "v1", "a/plugin.ini"); assert!(v.len() >= 2 && v.iter().all(|u| u.starts_with("https://") && u.ends_with("a/plugin.ini")), "{i}"); }
        assert_eq!(urls(3, "", "v1", "p")[0], format!("https://gh-proxy.com/https://raw.githubusercontent.com/{REPO}/v1/p"));
        assert_eq!(urls(5, "https://x.example.org", "v1", "p")[0], format!("https://x.example.org/https://raw.githubusercontent.com/{REPO}/v1/p"));
    }

    #[test]
    fn languages() {
        let s = &format!("ref=v\n[a]\nname=待办\nname.en=To-do\nname.fr=x\ndesc=记事\ntag=效率\nfile=plugin.ini|{}|5\n", "0".repeat(64));
        let p = |c: &str| { let x = parse_in(c, s).unwrap().list.remove(0); (x.name, x.desc, x.kind) };
        assert_eq!((p("zh"), p("en")), (("待办".into(), "记事".into(), 3), ("To-do".into(), "记事".into(), 3)));
    }
}
