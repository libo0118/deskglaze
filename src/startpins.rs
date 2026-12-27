//! 系统开始菜单里固定的应用，给应用面板的「开始菜单」样式用。
//! 列表用系统自带的 Export-StartLayout 导出：Windows 11 是 JSON，Windows 10 是 XML。导出和对照应用都在临时子进程里做，
//! 结果存一份；开始菜单没变过就不再导出。
use crate::launcher::{Item, PREFIX};
use crate::tasks;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{FILETIME, HWND, LPARAM, WPARAM};
use windows::Win32::System::Registry::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

/// 开始菜单里的一项
#[derive(Debug, PartialEq, Clone)]
enum Pin { /** 应用标识，与 shell:AppsFolder 里的一致 */ Id(String), /** 快捷方式的路径 */ Link(String) }

#[derive(Default)]
struct State { /** (名称, 目标)；None 是还没读到 */ pins: Option<Vec<(String, String)>>, stamp: u64, busy: bool, failed: bool, read: bool, at: Option<Instant> }
static STATE: Mutex<State> = Mutex::new(State { pins: None, stamp: 0, busy: false, failed: false, read: false, at: None });

fn file() -> PathBuf { crate::config::dir().join("start.pins") }

/// 现在知道的列表。Err(真) 是读不到，Err(假) 是还在读
pub fn list() -> Result<Vec<(String, String)>, bool> { let s = STATE.lock().unwrap(); s.pins.clone().ok_or(s.failed) }
/// 没有对应到应用、只能按快捷方式打开的那些
pub fn extras() -> Vec<Item> {
    let s = STATE.lock().unwrap();
    s.pins.iter().flatten().filter(|p| !p.1.starts_with(PREFIX)).map(|p| Item::link(&p.0, &p.1)).collect()
}

fn pack(stamp: u64, v: &[(String, String)]) -> String { v.iter().fold(format!("{stamp}\n"), |s, p| s + &p.0 + "\t" + &p.1 + "\n") }
fn unpack(s: &str) -> Option<(u64, Vec<(String, String)>)> {
    let mut l = s.lines();
    let stamp = l.next()?.parse().ok()?;
    Some((stamp, l.filter_map(|x| x.split_once('\t')).map(|(n, t)| (n.into(), t.into())).collect()))
}

/// 打开面板时调用：先用上次的，开始菜单变过再重新读。读完发 NOTE_APPS
pub fn refresh(ui: HWND) {
    {
        let mut s = STATE.lock().unwrap();
        if !s.read {
            s.read = true;
            if let Some((t, v)) = std::fs::read_to_string(file()).ok().and_then(|x| unpack(&x)) { (s.stamp, s.pins) = (t, Some(v)); }
        }
        if s.busy { return; }
        s.busy = true;
    }
    let ui = ui.0 as isize;
    let job = move || {
        let now = stamp();
        {
            let mut s = STATE.lock().unwrap();
            // 认不出有没有变过时，隔一会儿才重新读
            let same = if now == 0 { s.at.is_some_and(|t| t.elapsed() < Duration::from_secs(60)) } else { now == s.stamp };
            if s.pins.is_some() && same { s.busy = false; return; }
        }
        let got = crate::helper::ask(&["--start-pins"]).and_then(|s| unpack(&s)).map(|x| x.1);
        let mut s = STATE.lock().unwrap();
        (s.busy, s.failed, s.at) = (false, got.is_none(), Some(Instant::now()));
        if let Some(v) = got {
            let _ = std::fs::write(file(), pack(now, &v));
            s.stamp = now;
            if s.pins.as_ref() == Some(&v) { return; }
            s.pins = Some(v);
        }
        drop(s);
        unsafe { let _ = PostMessageW(Some(HWND(ui as _)), crate::WM_NOTE, WPARAM(crate::NOTE_APPS), LPARAM(0)); }
    };
    if std::thread::Builder::new().stack_size(256 * 1024).spawn(job).is_err() { STATE.lock().unwrap().busy = false; }
}

/// 开始菜单的布局变了它就变；0 是认不出
fn stamp() -> u64 {
    // Windows 11：布局存在这个文件里
    let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let f = PathBuf::from(local).join("Packages\\Microsoft.Windows.StartMenuExperienceHost_cw5n1h2txyewy\\LocalState\\start2.bin");
    if let Some(t) = std::fs::metadata(f).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()) { return t.as_nanos() as u64; }
    // Windows 10：存在注册表里
    const AT: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\CloudStore\\Store\\Cache\\DefaultAccount");
    unsafe {
        let mut k = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, AT, None, KEY_READ, &mut k).is_err() { return 0; }
        let mut last = 0;
        for i in 0.. {
            let (mut b, mut n) = ([0u16; 256], 256u32);
            if RegEnumKeyExW(k, i, Some(windows::core::PWSTR(b.as_mut_ptr())), &mut n, None, None, None, None).is_err() { break; }
            let name = String::from_utf16_lossy(&b[..n as usize]);
            if !name.contains("start.tilegrid") { continue; }
            let mut c = HKEY::default();
            if RegOpenKeyExW(k, &HSTRING::from(format!("{name}\\Current")), None, KEY_READ, &mut c).is_err() { continue; }
            let mut t = FILETIME::default();
            if RegQueryInfoKeyW(c, None, None, None, None, None, None, None, None, None, None, Some(&mut t)).is_ok() { last = last.max((t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64); }
            let _ = RegCloseKey(c);
        }
        let _ = RegCloseKey(k);
        last
    }
}

/// 子进程入口：输出和 start.pins 一样的内容，读不到就什么也不输出
pub fn child() {
    let Some(s) = export() else { return };
    let Some(v) = parse(&s) else { return crate::config::log("开始菜单的固定列表看不懂") };
    print!("{}", pack(0, &resolve(v, &tasks::app_list(), &|f| tasks::link_info(f))));
}

fn export() -> Option<String> {
    use std::os::windows::process::CommandExt;
    let d = std::env::temp_dir().join(format!("deskglaze-start-{}", std::process::id()));
    std::fs::create_dir_all(&d).ok()?;
    let json = !crate::sys::win10();
    let f = d.join(if json { "start.json" } else { "start.xml" });
    let exe = PathBuf::from(std::env::var_os("SystemRoot")?).join("System32\\WindowsPowerShell\\v1.0\\powershell.exe");
    let cmd = format!("Export-StartLayout -Path '{}'", f.to_string_lossy().replace('\'', "''"));
    use std::process::{Command, Stdio};
    let c = Command::new(exe).args(["-NoProfile", "-NonInteractive", "-Command", &cmd]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(0x0800_0000).spawn();
    let r = c.and_then(|mut c| {
        let t = Instant::now();
        while c.try_wait()?.is_none() {
            if t.elapsed() > Duration::from_secs(20) { let _ = c.kill(); let _ = c.wait(); break; }
            std::thread::sleep(Duration::from_millis(20));
        }
        std::fs::read(&f)
    });
    let _ = std::fs::remove_dir_all(&d);
    match r {
        Ok(b) => Some(decode(&b)),
        Err(e) => { crate::config::log(&format!("读不到开始菜单的固定列表: {e}")); None }
    }
}
fn decode(b: &[u8]) -> String {
    if let Some(r) = b.strip_prefix(&[0xFF, 0xFE]) { return String::from_utf16_lossy(&r.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>()); }
    String::from_utf8_lossy(b.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(b)).into_owned()
}

fn parse(s: &str) -> Option<Vec<Pin>> { if s.trim_start().starts_with('<') { parse_xml(s) } else { parse_json(s) } }

/// Windows 11：{"pinnedList":[{"packagedAppId":…},{"desktopAppLink":…},…]}；文件夹里的也按顺序取出来
fn parse_json(s: &str) -> Option<Vec<Pin>> {
    fn walk(v: &serde_json::Value, o: &mut Vec<Pin>) {
        match v {
            serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, o)),
            serde_json::Value::Object(m) => {
                let t = |k: &str| m.get(k).and_then(|x| x.as_str()).filter(|x| !x.is_empty()).map(String::from);
                if let Some(x) = t("packagedAppId").or_else(|| t("desktopAppId")) { o.push(Pin::Id(x)); }
                else if let Some(x) = t("desktopAppLink") { o.push(Pin::Link(x)); }
                // 网页等固定的磁贴不是应用
                else { m.iter().filter(|x| x.0 != "secondaryTile").for_each(|x| walk(x.1, o)); }
            }
            _ => {}
        }
    }
    let v: serde_json::Value = serde_json::from_str(s).ok()?;
    let mut o = vec![];
    walk(v.get("pinnedList")?, &mut o);
    Some(o)
}

/// Windows 10：一组一组的磁贴，文件里不一定按位置排，这里按组、行、列排好
fn parse_xml(s: &str) -> Option<Vec<Pin>> {
    if !s.contains("LayoutModificationTemplate") { return None; }
    let (mut o, mut group, mut folder) = (vec![], 0, None);
    for t in s.split('<').skip(1) {
        let t = t.split('>').next()?;
        let name = t.split(|c: char| c.is_whitespace() || c == '/').find(|x| !x.is_empty()).unwrap_or("");
        let name = name.rsplit(':').next().unwrap_or("");
        let attr = |k: &str| {
            let k = format!("{k}=\"");
            let i = t.match_indices(&k).find(|(i, _)| t[..*i].ends_with(char::is_whitespace))?.0 + k.len();
            t[i..].split('"').next().map(plain).filter(|x| !x.is_empty())
        };
        let n = |k: &str| attr(k).and_then(|x| x.parse::<u32>().ok()).unwrap_or(0);
        match (name, t.starts_with('/')) {
            ("Group", false) => group += 1,
            // 文件夹里的跟着文件夹的位置
            ("Folder", false) if !t.ends_with('/') => folder = Some((n("Row"), n("Column"))),
            ("Folder", true) => folder = None,
            ("Tile" | "DesktopApplicationTile", false) => {
                let p = attr("AppUserModelID").or_else(|| attr("DesktopApplicationID")).map(Pin::Id).or_else(|| attr("DesktopApplicationLinkPath").map(Pin::Link));
                let at = (n("Row"), n("Column"));
                if let Some(p) = p { o.push(((group, folder.unwrap_or(at), at), p)); }
            }
            _ => {}
        }
    }
    o.sort_by_key(|x| x.0);
    Some(o.into_iter().map(|x| x.1).collect())
}
fn plain(s: &str) -> String { s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&") }

/// 快捷方式的信息：(显示名称, 应用标识, 指向的程序, 参数)
pub type Link = (String, String, String, String);

/// 对应到应用列表里的 (名称, 目标)。已经卸载的不要，同一个应用只留第一个
fn resolve(v: Vec<Pin>, apps: &[(Item, String, String)], info: &dyn Fn(&str) -> Option<Link>) -> Vec<(String, String)> {
    let by_id = |id: &str| apps.iter().find(|a| !id.is_empty() && a.0.target.strip_prefix(PREFIX).is_some_and(|t| t.eq_ignore_ascii_case(id)));
    let clean = |s: &str| s.replace(['\t', '\r', '\n'], " ");
    let mut o: Vec<(String, String)> = vec![];
    for p in v {
        let hit = match p {
            Pin::Id(id) => by_id(&id).map(|a| (a.0.name.clone(), a.0.target.clone())),
            Pin::Link(f) => {
                let f = tasks::env_path(&f);
                info(&f).map(|(name, id, path, args)| {
                    let same = |a: &&(Item, String, String)| !path.is_empty() && a.1.eq_ignore_ascii_case(&path) && a.2 == args;
                    // 几个入口指向同一个程序时，名称也一样的优先
                    let a = by_id(&id).or_else(|| apps.iter().filter(same).find(|a| a.0.name == name)).or_else(|| apps.iter().find(same));
                    a.map_or((name, f), |a| (a.0.name.clone(), a.0.target.clone()))
                })
            }
        };
        if let Some(x) = hit.map(|x| (clean(&x.0), x.1)) { if !o.iter().any(|y| y.1 == x.1) { o.push(x); } }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> Pin { Pin::Id(s.into()) }
    fn link(s: &str) -> Pin { Pin::Link(s.into()) }

    #[test]
    fn reads_windows_11() {
        let s = r#"{"pinnedList":[{"desktopAppLink":"%APPDATA%\\a.lnk"},{"packagedAppId":"calc!App"},{"secondaryTile":{"packagedAppId":"edge!App","tileId":"x"}},{"folder":{"name":"夹","pinnedList":[{"packagedAppId":"in!App"}]}},{"desktopAppId":"MSEdge"}]}"#;
        assert_eq!(parse(s), Some(vec![link("%APPDATA%\\a.lnk"), id("calc!App"), id("in!App"), id("MSEdge")]));
        assert_eq!(parse(r#"{"pinnedList":[]}"#), Some(vec![]));
        for bad in ["", "{", "{}", "<html/>"] { assert_eq!(parse(bad), None, "{bad}"); }
        assert_eq!(decode(&[0xEF, 0xBB, 0xBF, b'{']), "{");
        assert_eq!(decode(&[0xFF, 0xFE, b'<', 0]), "<");
    }

    #[test]
    fn reads_windows_10() {
        let s = r#"<LayoutModificationTemplate xmlns:start="x"><LayoutOptions StartTileGroupCellWidth="6" />
          <start:Group Name="A &gt; B">
            <start:DesktopApplicationTile Size="2x2" Column="2" Row="0" DesktopApplicationLinkPath="%APPDATA%\R&amp;D.lnk" />
            <start:Tile Size="2x2" Column="0" Row="0" AppUserModelID="mail!App" />
            <start:Folder Size="2x2" Column="0" Row="2"><start:Tile Size="2x2" Column="0" Row="0" AppUserModelID="in!App" /></start:Folder>
            <start:SecondaryTile AppUserModelID="web!App" TileID="1" Column="0" Row="1" />
            <start:DesktopApplicationTile Size="2x2" Column="2" Row="2" DesktopApplicationID="MSEdge" />
          </start:Group>
          <start:Group Name=""><start:Tile Size="1x1" Column="0" Row="0" AppUserModelID="last!App" /></start:Group></LayoutModificationTemplate>"#;
        assert_eq!(parse(s), Some(vec![id("mail!App"), link("%APPDATA%\\R&D.lnk"), id("in!App"), id("MSEdge"), id("last!App")]));
    }

    #[test]
    fn finds_the_same_app() {
        let app = |n: &str, i: &str, p: &str, a: &str| (Item::new(n, i, p, a), p.to_string(), a.to_string());
        let apps = [app("计算器", "Calc!App", "", ""), app("乙", "id.b", "C:\\x.exe", ""), app("甲", "id.a", "C:\\x.exe", ""), app("带参数", "id.c", "C:\\x.exe", "/1")];
        let info = |f: &str| -> Option<Link> {
            let l = |n: &str, i: &str, p: &str, a: &str| Some((n.to_string(), i.to_string(), p.to_string(), a.to_string()));
            match f { "id" => l("别名", "ID.B", "", ""), "name" => l("甲", "", "c:\\X.exe", ""), "args" => l("甲", "", "C:\\x.exe", "/1"), "own" => l("自己放的", "", "C:\\y.exe", ""), "blank" => l("空", "", "", ""), _ => None }
        };
        let v = vec![id("calc!app"), id("gone!App"), link("id"), link("name"), link("args"), link("own"), link("blank"), link("gone"), id("Calc!App")];
        let t = |s: &str| format!("{PREFIX}{s}");
        let want: Vec<(String, String)> = [("计算器", t("Calc!App")), ("乙", t("id.b")), ("甲", t("id.a")), ("带参数", t("id.c")), ("自己放的", "own".into()), ("空", "blank".into())].into_iter().map(|(a, b)| (a.into(), b)).collect();
        assert_eq!(resolve(v, &apps, &info), want);
        assert_eq!(unpack(&pack(7, &want)), Some((7, want)));
        assert_eq!(unpack("x\na\tb"), None);
    }
}
