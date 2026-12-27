//! 导出、导入全部设置，重装系统或换电脑时用。备份是一个普通的 zip：
//! config.ini、插件和插件的数据、图标文件夹、语言补充，以及设置里引用到的其他位置的图片。
//! 图标路径里的配置目录写成 HOME，导入时换成那台电脑上的位置。
use crate::config::{dir, Config};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const HOME: &str = "%DESKGLAZE%";
/// 备份里的文件夹；其余的（缓存、日志、下载的临时文件）都能重新生成
const DIRS: [&str; 5] = ["plugins", "plugins-data", "icons", "images", "lang"];
/// 设置方案，见 Act::Slot
const SLOTS: [&str; 3] = ["slot1.ini", "slot2.ini", "slot3.ini"];
const MAX: usize = 512 << 20;
const COUNT: usize = 20000;

/// 上次导出、导入的结果，显示在设置里
pub static LAST: Mutex<String> = Mutex::new(String::new());
/// PICKED 里用的键
pub const DONE: &str = "#backup-done";
pub const LOADED: &str = "#backup-loaded";

type Files = Vec<(String, Vec<u8>)>;

/// 收集文件夹里的所有文件，不跟着链接走
fn walk(root: &Path, at: &str, out: &mut Files) -> std::io::Result<()> {
    let d = match std::fs::read_dir(root.join(at)) { Ok(d) => d, Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()), Err(e) => return Err(e) };
    for f in d {
        let f = f?;
        let (n, t) = (format!("{at}/{}", f.file_name().to_string_lossy()), f.file_type()?);
        if t.is_dir() { walk(root, &n, out)?; } else if t.is_file() { out.push((n, std::fs::read(f.path())?)); }
    }
    Ok(())
}

/// 图片路径 → 备份里的写法；配置目录以外的图片另外带上
fn port(p: &str, home: &Path, out: &mut Files) -> String {
    if let Ok(r) = Path::new(p).strip_prefix(home) { return format!("{HOME}\\{}", r.to_string_lossy()); }
    let l = p.to_lowercase();
    if !(crate::tasks::is_image(p) || l.ends_with(".ico")) { return p.into(); }
    let Ok(b) = std::fs::read(p) else { return p.into() };
    let n = format!("{:016x}.{}", { use std::hash::{Hash, Hasher}; let mut h = std::hash::DefaultHasher::new(); b.hash(&mut h); h.finish() }, l.rsplit('.').next().unwrap_or("png"));
    let name = format!("images/{n}");
    if !out.iter().any(|f| f.0 == name) { out.push((name, b)); }
    format!("{HOME}\\images\\{n}")
}
/// 设置里引用的图片
fn paths(c: &mut Config) -> impl Iterator<Item = &mut String> {
    c.icons.iter_mut().map(|i| &mut i.1).chain(c.pins.iter_mut().map(|p| &mut p.icon)).filter(|p| !p.is_empty())
}

fn pack(mut c: Config, home: &Path) -> std::io::Result<Vec<u8>> {
    let mut v = vec![];
    for d in DIRS { walk(home, d, &mut v)?; }
    for s in SLOTS { if let Ok(b) = std::fs::read(home.join(s)) { v.push((s.into(), b)); } }
    for p in paths(&mut c) { *p = port(p, home, &mut v); }
    v.insert(0, ("config.ini".into(), c.text().into_bytes()));
    if v.len() > COUNT || v.iter().map(|f| f.1.len()).sum::<usize>() > MAX { return Err(std::io::Error::other(t!("backup.err.big"))); }
    Ok(crate::update::stored(&v.iter().map(|(n, b)| (n.as_str(), &b[..])).collect::<Vec<_>>()))
}

/// 读出备份：(设置, 其余文件)。有不认识的文件就整个不要
fn open(z: &[u8], home: &Path) -> Option<(Config, Files)> {
    let mut v = crate::update::members_in(z, MAX, COUNT, |b| std::str::from_utf8(b).ok().map(String::from))?;
    let at = v.iter().position(|f| f.0 == "config.ini")?;
    let mut c = Config::parse(std::str::from_utf8(&v.remove(at).1).ok()?);
    if !v.iter().all(|(n, _)| SLOTS.contains(&n.as_str()) || n.split_once('/').is_some_and(|(d, _)| DIRS.contains(&d))) { return None; }
    let h = home.to_string_lossy().into_owned();
    for p in paths(&mut c) { if let Some(r) = p.strip_prefix(HOME) { *p = format!("{h}{r}"); } }
    Some((c, v))
}

fn put(home: &Path, c: &Config, v: &Files) -> std::io::Result<()> {
    // 原来的设置留一份，导错了能换回去
    let old = home.join("config.ini");
    if old.is_file() { std::fs::copy(&old, home.join("config.before-import.ini"))?; }
    for (n, b) in v {
        let p = home.join(n.replace('/', "\\"));
        if let Some(d) = p.parent() { std::fs::create_dir_all(d)?; }
        std::fs::write(p, b)?;
    }
    // 设置最后写：前面失败时现在的设置不受影响
    let tmp = home.join("config.tmp");
    std::fs::write(&tmp, c.text())?;
    std::fs::rename(tmp, old)
}

fn told(r: Result<String, String>) -> bool {
    let ok = r.is_ok();
    let s = r.unwrap_or_else(|e| { crate::config::log(&format!("备份: {e}")); e });
    *LAST.lock().unwrap() = s;
    ok
}
/// 在工作线程调用：问保存到哪里再导出。没选位置返回 false
pub fn save(c: Config) -> bool {
    let Some(f) = crate::helper::ask(&["--pick", "backup-save"]) else { return false };
    told(pack(c, &dir()).and_then(|z| std::fs::write(&f, z)).map(|_| t!("backup.saved", f)).map_err(|e| t!("backup.err", e)));
    true
}
/// 在工作线程调用：选一个备份并放好文件。返回 None 是没选，Some(true) 要重新载入
pub fn load() -> Option<bool> {
    let f = PathBuf::from(crate::helper::ask(&["--pick", "backup-open"])?);
    let r = std::fs::read(&f).map_err(|e| t!("backup.err", e)).and_then(|z| {
        let (c, v) = open(&z, &dir()).ok_or(t!("backup.err.file").to_string())?;
        put(&dir(), &c, &v).map_err(|e| t!("backup.err", e))
    });
    Some(told(r.map(|_| t!("backup.loaded").to_string())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Pin;

    #[test]
    fn moves_to_another_computer() {
        let root = std::env::temp_dir().join(format!("deskglaze-backup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (a, b, out) = (root.join("甲"), root.join("乙"), root.join("图片"));
        for d in [&a.join("plugins\\weather"), &a.join("icons"), &a.join("store-cache"), &b, &out] { std::fs::create_dir_all(d).unwrap(); }
        std::fs::write(a.join("plugins\\weather\\plugin.ini"), "name=天气").unwrap();
        std::fs::write(a.join("icons\\qq.png"), "inside").unwrap();
        std::fs::write(a.join("store-cache\\x"), "cache").unwrap();
        std::fs::write(out.join("微信.png"), "outside").unwrap();
        std::fs::write(b.join("config.ini"), "icon=30").unwrap();
        let s = |p: PathBuf| p.to_string_lossy().into_owned();
        let mut c = Config { plugins: vec!["weather".into()], ..Default::default() };
        c.icon = 60.0;
        c.icons = vec![("a".into(), s(a.join("icons\\qq.png"))), ("b".into(), s(out.join("微信.png"))), ("c".into(), "C:\\没有了.png".into())];
        c.pins = vec![Pin { name: "x".into(), target: "C:\\x.exe".into(), icon: s(out.join("微信.png")), ..Default::default() }];
        let z = pack(c.clone(), &a).unwrap();
        let (n, v) = open(&z, &b).unwrap();
        // 同一张图只带一份；缓存不带
        assert_eq!(v.iter().filter(|f| f.0.starts_with("images/")).count(), 1);
        assert!(v.iter().all(|f| !f.0.contains("store-cache")));
        put(&b, &n, &v).unwrap();
        let got = Config::parse(&std::fs::read_to_string(b.join("config.ini")).unwrap());
        assert_eq!((got.icon, &got.plugins, &got.pins[0].target), (60.0, &c.plugins, &c.pins[0].target));
        assert_eq!(std::fs::read_to_string(&got.icons[0].1).unwrap(), "inside");
        assert_eq!(std::fs::read_to_string(&got.icons[1].1).unwrap(), "outside");
        assert_eq!((&got.icons[2].1[..], &got.pins[0].icon), ("C:\\没有了.png", &got.icons[1].1));
        assert_eq!(std::fs::read_to_string(b.join("plugins\\weather\\plugin.ini")).unwrap(), "name=天气");
        assert_eq!(std::fs::read_to_string(b.join("config.before-import.ini")).unwrap(), "icon=30");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn refuses_what_is_not_a_backup() {
        let h = Path::new("C:\\h");
        let z = |v: &[(&str, &[u8])]| open(&crate::update::stored(v), h).is_some();
        assert!(z(&[("config.ini", b"icon=50")]) && z(&[("config.ini", b""), ("plugins/a/plugin.ini", b""), ("slot1.ini", b"")]));
        assert!(!z(&[("plugins/a/plugin.ini", b"")]));
        for n in ["a.exe", "../plugins/a", "plugins/../../a", "C:/a", "other/a", "plugins"] { assert!(!z(&[("config.ini", b""), (n, b"x")]), "{n}"); }
        assert!(open(b"not a zip", h).is_none());
    }
}
