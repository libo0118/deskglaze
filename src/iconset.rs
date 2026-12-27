//! 应用图标从哪来：主人单独选的 → 图标文件夹里同名的 → 图标插件 → 系统的。
//! 图标插件只是一张对照表加一包图片（plugin.ini 里的 icons=、icon_app=、icon_sys=），不运行程序。
//! 图片解到 icon-packs\<插件>-<校验>\，压缩包没变就不再解。
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::Mutex;

/// 一包图片解开后最多多少、最多几个文件：防止有问题的压缩包占满磁盘
const MAX: usize = 128 << 20;
const COUNT: usize = 8192;
/// 能换的内置图标，和「设置 → 图标」里的一样
pub const SYS: [&str; 7] = ["prefs", "apps", "logo", "control", "bell", "bin", "bin1"];

/// 清单里写的
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Decl { /** 压缩包的文件名 */ pub zip: String, /** (应用名、程序名或应用标识，图片) */ pub apps: Vec<(String, String)>, pub sys: Vec<(String, String)> }
impl Decl {
    pub fn none(&self) -> bool { self.zip.is_empty() && self.apps.is_empty() && self.sys.is_empty() }
    /// 读清单里的一行；不是图标的返回 false
    pub fn read(&mut self, k: &str, v: &str) -> bool {
        let pair = || { let (a, f) = v.rsplit_once('|')?; let f = f.trim(); file_ok(f).then(|| (a.split(',').map(key).filter(|s| !s.is_empty()).collect::<Vec<_>>(), f.to_string())) };
        match k {
            "icons" => if v.to_lowercase().ends_with(".zip") && crate::jshost::plain(v) { self.zip = v.into() },
            "icon_app" => if let Some((a, f)) = pair() { self.apps.extend(a.into_iter().map(|a| (a, f.clone()))); },
            "icon_sys" => if let Some((a, f)) = pair() { self.sys.extend(a.into_iter().filter(|a| SYS.contains(&a.as_str())).map(|a| (a, f.clone()))); },
            _ => return false,
        }
        true
    }
}
/// 图片只能是文件名，不带路径
fn file_ok(s: &str) -> bool { crate::jshost::plain(s) && (crate::tasks::is_image(s) || s.to_lowercase().ends_with(".ico")) }
/// 比较用的写法：小写，chrome.exe 和 chrome 一样
fn key(s: &str) -> String { let s = s.trim().to_lowercase(); s.strip_suffix(".exe").map(String::from).unwrap_or(s) }
/// 路径里的程序名，不带扩展名
pub fn stem(p: &str) -> String { let f = p.rsplit(['\\', '/']).next().unwrap_or(p); f.rsplit_once('.').map_or(f, |x| x.0).to_lowercase() }

/// 打开方式里的程序名或应用标识：AppsFolder 里的可能是路径，也可能是标识
pub fn prog(t: &str) -> String { match t.strip_prefix(crate::launcher::PREFIX) { Some(id) if !id.contains('\\') => id.to_lowercase(), _ => stem(t) } }

/// 一个启用着的图标插件
#[derive(Clone, Debug, PartialEq)]
pub struct Spec { pub id: String, pub dir: PathBuf, pub decl: Decl }
/// 准备好的：名字、内置图标 → 图片的完整路径
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Set { apps: HashMap<String, String>, sys: HashMap<String, String> }

impl Set { fn has(&self, f: &str) -> bool { self.apps.values().chain(self.sys.values()).any(|x| x == f) } }
/// 这张图片是图标插件的，不能当成主人选的存进配置
pub fn lent(sets: &[Set], f: &str) -> bool { sets.iter().any(|s| s.has(f)) || Path::new(f).starts_with(root()) }

/// 照先后找一个应用的图标，names 按可靠程度排。排在前面的图标包优先
pub fn find<'a>(folder: &'a HashMap<String, String>, sets: &'a [Set], names: &[&str]) -> Option<&'a str> {
    let names: Vec<String> = names.iter().map(|n| key(n)).filter(|n| !n.is_empty()).collect();
    std::iter::once(folder).chain(sets.iter().map(|s| &s.apps)).find_map(|m| names.iter().find_map(|n| m.get(n))).map(String::as_str)
}
/// k 是「#bell」这样的键
pub fn builtin<'a>(sets: &'a [Set], k: &str) -> Option<&'a str> { let k = k.strip_prefix('#')?; sets.iter().find_map(|s| s.sys.get(k)).map(String::as_str) }

impl Spec {
    /// 压缩包有没有换过
    pub fn stamp(&self) -> Option<(u64, std::time::SystemTime)> { let m = std::fs::metadata(self.dir.join(&self.decl.zip)).ok().filter(|m| m.is_file())?; Some((m.len(), m.modified().ok()?)) }
}
/// 解开后放的文件夹：压缩包换了，名字就不一样，图标缓存也跟着失效
fn home(root: &Path, s: &Spec) -> Option<PathBuf> {
    let m = s.stamp()?;
    // 自带的哈希换了编译器版本可能不同，那时只是再解一次
    let mut h = std::hash::DefaultHasher::new();
    (&s.decl.zip, m).hash(&mut h);
    Some(root.join(format!("{}-{:016x}", s.id, h.finish())))
}
/// 压缩包里的图片，不管放在第几层文件夹；重名的以先出现的为准
fn unzip(z: &Path, to: &Path) -> Result<(), String> {
    let b = std::fs::read(z).map_err(|e| e.to_string())?;
    let v = crate::update::members_in(&b, MAX, COUNT, crate::plugin::zip_name).ok_or(t!("icons.err.zip"))?;
    let tmp = to.with_extension(format!("tmp{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let put = || {
        std::fs::create_dir_all(&tmp)?;
        let mut seen = std::collections::HashSet::new();
        for (n, b) in &v {
            let n = n.rsplit('/').next().unwrap_or(n);
            if file_ok(n) && seen.insert(n.to_lowercase()) { std::fs::write(tmp.join(n), b)?; }
        }
        std::fs::rename(&tmp, to)
    };
    put().map_err(|e: std::io::Error| { let _ = std::fs::remove_dir_all(&tmp); e.to_string() })
}
/// 解好了的文件夹（没有压缩包的是 None）→ 对照表
fn index(s: &Spec, dir: Option<&Path>) -> Set {
    let mut o = Set::default();
    let mut files = HashMap::new();
    for f in dir.and_then(|d| std::fs::read_dir(d).ok()).into_iter().flatten().flatten() {
        let (n, p) = (f.file_name().to_string_lossy().to_lowercase(), f.path().to_string_lossy().into_owned());
        if let Some((k, _)) = n.rsplit_once('.') { o.apps.insert(key(k), p.clone()); }
        files.insert(n, p);
    }
    // 图片也可以直接放在插件文件夹里
    let at = |f: &str| files.get(&f.to_lowercase()).cloned().or_else(|| Some(s.dir.join(f)).filter(|p| p.is_file()).map(|p| p.to_string_lossy().into_owned()));
    // 写明的比同名的优先；重复写的以先写的为准
    for (k, f) in s.decl.apps.iter().rev() { if let Some(p) = at(f) { o.apps.insert(k.clone(), p); } }
    for (k, f) in s.decl.sys.iter().rev() { if let Some(p) = at(f) { o.sys.insert(k.clone(), p); } }
    o
}
/// 删掉没人用的旧文件夹，只认自己起的名字
fn sweep(root: &Path, keep: &[PathBuf]) {
    for f in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let n = f.file_name().to_string_lossy().into_owned();
        let mine = n.split('.').next().and_then(|n| n.rsplit_once('-')).is_some_and(|(_, h)| h.len() == 16 && h.bytes().all(|c| c.is_ascii_hexdigit()));
        if mine && !keep.contains(&f.path()) { let _ = std::fs::remove_dir_all(f.path()); }
    }
}
type Built = (Vec<Set>, Vec<(String, String)>);
/// 全部准备好，返回图标和出的问题 (插件, 原因)
fn build(root: &Path, v: &[Spec]) -> Built {
    let (mut sets, mut errs, mut keep) = (vec![], vec![], vec![]);
    for s in v {
        let dir = if s.decl.zip.is_empty() { None } else {
            match home(root, s).ok_or_else(|| t!("icons.err.none", s.decl.zip)).and_then(|d| if d.is_dir() { Ok(d) } else { unzip(&s.dir.join(&s.decl.zip), &d).map(|_| d) }) {
                Ok(d) => { keep.push(d.clone()); Some(d) }
                Err(e) => { errs.push((s.id.clone(), e)); None }
            }
        };
        sets.push(index(s, dir.as_deref()));
    }
    sweep(root, &keep);
    (sets, errs)
}

static GEN: AtomicUsize = AtomicUsize::new(0);
static DONE: Mutex<Option<(usize, Built)>> = Mutex::new(None);
fn root() -> PathBuf { crate::config::dir().join("icon-packs") }
/// 不用解压的当场给出结果；要解压的在后台做，好了发 NOTE_ICONSET，再用 take 取
pub fn load(v: Vec<Spec>, ui: isize) -> Option<Built> {
    let gen = GEN.fetch_add(1, SeqCst) + 1;
    let r = root();
    if v.iter().all(|s| s.decl.zip.is_empty() || home(&r, s).is_none_or(|d| d.is_dir())) { return Some(build(&r, &v)); }
    let _ = std::thread::Builder::new().stack_size(512 * 1024).spawn(move || {
        // 一次只做一个：连着开关插件时，不会两边同时解、同时清理
        static ONE: Mutex<()> = Mutex::new(());
        let _g = ONE.lock();
        if GEN.load(SeqCst) != gen { return; }
        let b = build(&r, &v);
        *DONE.lock().unwrap() = Some((gen, b));
        unsafe { let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(Some(windows::Win32::Foundation::HWND(ui as _)), crate::WM_NOTE, windows::Win32::Foundation::WPARAM(crate::NOTE_ICONSET), windows::Win32::Foundation::LPARAM(0)); }
    });
    None
}
/// 后台做好的；期间又改过的不要
pub fn take() -> Option<Built> { DONE.lock().unwrap().take().filter(|d| d.0 == GEN.load(SeqCst)).map(|d| d.1) }

#[cfg(test)]
mod tests {
    use super::*;
    /// 不压缩的 zip
    fn zip(v: &[(&[u8], &[u8])]) -> Vec<u8> {
        let (mut o, mut dir) = (vec![], vec![]);
        for (n, b) in v {
            let at = o.len() as u32;
            let mut h = vec![];
            for x in [0u16, 0, 0, 0] { h.extend(x.to_le_bytes()); }
            for x in [crate::update::crc32(b), b.len() as u32, b.len() as u32] { h.extend(x.to_le_bytes()); }
            h.extend((n.len() as u16).to_le_bytes());
            h.extend(0u16.to_le_bytes());
            o.extend(b"PK\x03\x04\x14\0"); o.extend(&h); o.extend(*n); o.extend(*b);
            dir.extend(b"PK\x01\x02\x14\0\x14\0"); dir.extend(&h); dir.extend([0u8; 10]); dir.extend(at.to_le_bytes()); dir.extend(*n);
        }
        let (at, n) = (o.len() as u32, v.len() as u16);
        o.extend(&dir);
        o.extend(b"PK\x05\x06\0\0\0\0"); o.extend(n.to_le_bytes()); o.extend(n.to_le_bytes()); o.extend((dir.len() as u32).to_le_bytes()); o.extend(at.to_le_bytes()); o.extend([0, 0]);
        o
    }
    fn room(n: &str) -> PathBuf { let d = std::env::temp_dir().join(format!("deskglaze-iconset-{n}-{}", std::process::id())); let _ = std::fs::remove_dir_all(&d); std::fs::create_dir_all(d.join("p")).unwrap(); d }
    fn decl(v: &[(&str, &str)]) -> Decl { let mut d = Decl::default(); for (k, x) in v { assert!(d.read(k, x), "{k}"); } d }

    #[test]
    fn manifest() {
        let d = decl(&[("icons", "a.zip"), ("icon_app", "Chrome.exe, 谷歌浏览器 | c.png"), ("icon_app", "x | ..\\c.png"), ("icon_app", "x | c.exe"), ("icon_app", "没有图片"), ("icon_sys", "bell, tasks | b.ico")]);
        assert_eq!(d.apps, [("chrome".into(), "c.png".into()), ("谷歌浏览器".into(), "c.png".into())]);
        assert_eq!((d.zip.as_str(), d.sys), ("a.zip", vec![("bell".into(), "b.ico".into())]));
        assert!(decl(&[("icons", "..\\a.zip"), ("icons", "C:a.zip"), ("icons", "a.exe")]).none() && !Decl::default().read("icon", "E9D5"));
    }
    #[test]
    fn order() {
        let m = |v: &[(&str, &str)]| v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<HashMap<_, _>>();
        let sets = [Set { apps: m(&[("chrome", "1")]), sys: m(&[]) }, Set { apps: m(&[("google chrome", "2"), ("code", "3")]), sys: m(&[("bell", "4")]) }];
        let names = ["Google Chrome", "chrome"];
        assert_eq!(find(&m(&[("chrome", "0")]), &sets, &names), Some("0"));
        // 前面的图标包只对上程序名，也比后面的优先
        assert_eq!(find(&m(&[]), &sets, &names), Some("1"));
        assert_eq!((find(&m(&[]), &sets, &["", "Code.exe"]), find(&m(&[]), &sets, &["", "没有"])), (Some("3"), None));
        assert_eq!((builtin(&sets, "#bell"), builtin(&sets, "#bin"), builtin(&sets, "bell")), (Some("4"), None, None));
        assert_eq!((stem("C:\\a.b\\Chrome.EXE"), stem("MSEdge"), stem("")), ("chrome".into(), "msedge".into(), "".into()));
        assert_eq!((prog("shell:AppsFolder\\{6D}\\a\\Chrome.exe"), prog("shell:AppsFolder\\Microsoft.VisualStudioCode"), prog("D:\\a\\b.exe")), ("chrome".into(), "microsoft.visualstudiocode".into(), "b".into()));
        assert!(lent(&sets, "4") && !lent(&sets, "0") && lent(&[], &root().join("a").join("b.png").to_string_lossy()));
    }
    #[test]
    fn unpacks_once_and_cleans_up() {
        let d = room("pack");
        let (root, p) = (d.join("out"), d.join("p"));
        // 0xB2E2 是 GBK 的「测」：资源管理器压出来的中文名没有按 UTF-8 存
        std::fs::write(p.join("a.zip"), zip(&[(b"in/Code.png", b"1"), ("微信.png".as_bytes(), b"2"), (b"other/code.PNG", b"3"), (b"run.exe", b"4"), (b"g.png", b"5"), (b"\xB2\xE2.png", b"6")])).unwrap();
        std::fs::write(p.join("loose.png"), "7").unwrap();
        let s = Spec { id: "p".into(), dir: p.clone(), decl: decl(&[("icons", "a.zip"), ("icon_app", "Google Chrome | g.png"), ("icon_app", "code | loose.png"), ("icon_app", "y | 没有.png"), ("icon_sys", "bell | g.png")]) };
        let (sets, errs) = build(&root, std::slice::from_ref(&s));
        assert!(errs.is_empty(), "{errs:?}");
        let body = |n: &str| find(&HashMap::new(), &sets, &[n]).map(|f| std::fs::read_to_string(f).unwrap());
        assert_eq!([body("微信"), body("google chrome"), body("code"), body("run"), body("y")], [Some("2".into()), Some("5".into()), Some("7".into()), None, None]);
        assert_eq!(std::fs::read_to_string(builtin(&sets, "#bell").unwrap()).unwrap(), "5");
        let one = home(&root, &s).unwrap();
        assert!(one.is_dir() && !one.join("run.exe").exists() && std::fs::read_to_string(one.join("Code.png")).unwrap() == "1");
        assert_eq!(std::fs::read_dir(&one).unwrap().count(), 4);
        // 换了压缩包：换一个文件夹，旧的清掉，别人的不碰
        std::fs::create_dir_all(root.join("mine")).unwrap();
        std::fs::write(p.join("a.zip"), zip(&[(b"new-one.png", b"8")])).unwrap();
        build(&root, std::slice::from_ref(&s));
        assert!(!one.exists() && home(&root, &s).unwrap().is_dir() && root.join("mine").is_dir());
        // 坏的、没有的：说明原因，写明的图片照用
        std::fs::write(p.join("a.zip"), "坏的压缩包").unwrap();
        let (sets, errs) = build(&root, std::slice::from_ref(&s));
        assert!(errs.len() == 1 && errs[0].0 == "p" && find(&HashMap::new(), &sets, &["code"]).is_some());
        std::fs::remove_file(p.join("a.zip")).unwrap();
        assert_eq!(build(&root, &[s]).1.len(), 1);
        std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn many_files_and_escapes() {
        let names: Vec<String> = (0..300).map(|i| format!("{i}.png")).collect();
        let v: Vec<(&[u8], &[u8])> = names.iter().map(|n| (n.as_bytes(), &b"x"[..])).collect();
        let z = zip(&v);
        let open = |z: &[u8], max, n| crate::update::members_in(z, max, n, crate::plugin::zip_name).map(|v| v.len());
        assert_eq!((open(&z, MAX, COUNT), open(&z, MAX, 299), open(&z, 299, COUNT)), (Some(300), None, None));
        assert!(crate::update::members(&z, MAX).is_none(), "更新包仍然只收少量文件");
        assert_eq!(open(&zip(&[(b"../a.png", b"x"), (b"C:/a.png", b"x")]), MAX, COUNT), None);
    }
}
