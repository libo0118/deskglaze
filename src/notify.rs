//! 通知：官方 UserNotificationListener。只有主人在 Windows 隐私设置中允许后才读取；
//! 未授权时系统原生通知照常工作。通知内容只在内存中，不写日志。
use std::collections::HashSet;
use std::sync::mpsc::*;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use windows::core::{s, w, HSTRING, PWSTR};
use windows::UI::Notifications::Management::*;
use windows::UI::Notifications::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, SW_SHOWNORMAL};

#[derive(Clone, Debug, PartialEq)]
pub struct Note { pub id: u32, pub app: String, pub aumid: String, pub title: String, pub body: String, /** UTC FILETIME */ pub time: i64 }

pub enum Cmd { Sync, Remove(u32), RemoveMany(Vec<u32>), Clear, Ask }

pub static LIST: Mutex<Vec<Note>> = Mutex::new(Vec::new());
pub static FRESH: Mutex<Vec<Note>> = Mutex::new(Vec::new());
/// 不走系统通知的应用（微信、飞书等自己画弹窗）闪烁图标时，我们代记的一条；aumid 里放程序路径
static LOCAL: Mutex<Vec<Note>> = Mutex::new(Vec::new());
const OURS: u32 = 0xF000_0000;
/// 插件弹的提醒用这个编号，aumid 里放插件标识；不进通知列表
pub const PLUG: u32 = u32::MAX - 2;
impl Note {
    pub fn plug(&self) -> Option<&str> { (self.id == PLUG).then_some(&self.aumid) }
    /// 点了之后做什么
    pub fn act(&self) -> crate::popup::Act { match self.plug() { Some(id) => crate::popup::Act::PlugOpen(id.into()), None => crate::popup::Act::NoteOpen(self.id, self.aumid.clone()) } }
}
/// 每个程序只留最新一条
pub fn local(app: &str, exe: &str) {
    static ID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(OURS);
    let f = unsafe { windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime() };
    let time = ((f.dwHighDateTime as i64) << 32) | f.dwLowDateTime as i64;
    let mut l = LOCAL.lock().unwrap();
    l.retain(|n| n.aumid != exe);
    l.push(Note { id: ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed), app: app.into(), aumid: exe.into(), title: t!("notify.message").into(), body: t!("notify.message.open").into(), time });
    drop(l);
    send(Cmd::Sync);
}
/// 有没有替这个程序记着新消息：Dock 图标上亮红点
pub fn waiting(exe: &str) -> bool { !exe.is_empty() && LOCAL.lock().unwrap().iter().any(|n| n.aumid.eq_ignore_ascii_case(exe)) }
/// 主人点通知去了这个应用：它还排着队的横幅不用再弹
pub fn opened(aumid: &str) { if !aumid.is_empty() { FRESH.lock().unwrap().retain(|n| n.aumid != aumid); } }
/// 主人已经切到这个程序：代记的那条不用留了
pub fn seen(exe: &str) {
    let mut l = LOCAL.lock().unwrap();
    let k = l.len();
    l.retain(|n| !n.aumid.eq_ignore_ascii_case(exe));
    if l.len() != k { drop(l); send(Cmd::Sync); }
}

static ALLOWED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static TX: OnceLock<Mutex<Sender<Cmd>>> = OnceLock::new();

pub fn allowed() -> bool { ALLOWED.load(std::sync::atomic::Ordering::Relaxed) }
pub fn send(c: Cmd) {
    if let Some(t) = TX.get() { let _ = t.lock().unwrap().send(c); }
}

/// 通知库的索引头（48 字节，只含变更计数，不含通知内容）变了就同步一次。
/// 目录监听不可用：系统会延迟更新内存映射文件的时间戳。由界面线程现有的每秒定时器调用。
pub fn poll() {
    use std::io::Read;
    static LAST: Mutex<[u8; 48]> = Mutex::new([0; 48]);
    static AGAIN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !allowed() { return; }
    static PATH: OnceLock<std::path::PathBuf> = OnceLock::new();
    let p = PATH.get_or_init(|| std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("Microsoft\\Windows\\Notifications\\wpndatabase.db-shm"));
    let mut b = [0u8; 48];
    if std::fs::File::open(p).and_then(|mut f| f.read_exact(&mut b)).is_err() { return; }
    let mut l = LAST.lock().unwrap();
    let changed = *l != b;
    *l = b;
    // 变化后下一秒再补一次，避免计数先于通知可读
    if AGAIN.swap(changed, std::sync::atomic::Ordering::Relaxed) || changed { send(Cmd::Sync); }
}

/// 任何一项读不到都不丢弃整条通知：至少显示是哪个应用、什么时候
fn read(n: &UserNotification) -> Option<Note> {
    let id = n.Id().ok()?;
    let info = n.AppInfo().ok();
    let app = info.as_ref().and_then(|i| i.DisplayInfo().ok()).and_then(|d| d.DisplayName().ok()).map(|s| s.to_string()).unwrap_or_default();
    let aumid = info.and_then(|i| i.AppUserModelId().ok()).map(|s| s.to_string()).unwrap_or_default();
    let texts = |b: NotificationBinding| -> Vec<String> {
        b.GetTextElements().map(|t| t.into_iter().filter_map(|t| t.Text().ok()).map(|s| s.to_string()).filter(|s| !s.trim().is_empty()).collect()).unwrap_or_default()
    };
    let v = n.Notification().and_then(|x| x.Visual()).ok();
    let mut t = v.as_ref().and_then(|v| v.GetBinding(&KnownNotificationBindings::ToastGeneric().ok()?).ok()).map(texts).unwrap_or_default();
    // 老程序用的是旧模板（ToastText01 等），不在 ToastGeneric 里
    if t.is_empty() { t = v.and_then(|v| v.Bindings().ok()).into_iter().flatten().map(texts).find(|t| !t.is_empty()).unwrap_or_default(); }
    let mut t = t.into_iter();
    let title = t.next().unwrap_or_else(|| t!("notify.untitled").into());
    let app = if app.is_empty() { aumid.rsplit(['\\', '.']).next().unwrap_or("").to_string() } else { app };
    Some(Note { id, app, aumid, title, body: t.collect::<Vec<_>>().join("\n"), time: n.CreationTime().map(|t| t.UniversalTime).unwrap_or(0) })
}

/// 取图标、打开应用用的目标：系统通知给的是应用标识，代记的是程序路径
pub fn target(aumid: &str) -> String { if aumid.contains(":\\") { aumid.into() } else { format!("shell:AppsFolder\\{aumid}") } }

// ---------- 系统横幅 ----------
// 自己显示横幅时，把各应用的系统横幅关掉：就是「设置 → 通知 → 某应用 → 显示通知横幅」那个开关，
// 写进去立即生效，通知照常进通知中心。把横幅窗口移出屏幕不可靠：系统约 100 毫秒后会把它放回来。
// 只动原本开着的，动过哪些记在 banners.txt 里；退出、关掉本功能、--restore 时原样还回去。

static OWN: AtomicBool = AtomicBool::new(false);
/// None 是还没读记录；每项是（应用在注册表里的键名，原来是否明确写着「开」）
static MINE: Mutex<Option<Vec<(String, bool)>>> = Mutex::new(None);
const SETTINGS: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Notifications\\Settings";

/// 设置里选了「用 Dock 样式显示通知」
pub fn own(on: bool) { OWN.store(on, Relaxed); send(Cmd::Sync); }
/// 退出前：把系统横幅还给系统。之后通知线程不会再关
pub fn quit() { OWN.store(false, Relaxed); banners(false); }

fn banner(app: &str) -> Option<u32> {
    let (mut x, mut n) = (0u32, 4u32);
    unsafe { RegGetValueW(HKEY_CURRENT_USER, &HSTRING::from(format!("{SETTINGS}\\{app}")), w!("ShowBanner"), RRF_RT_REG_DWORD, None, Some(&mut x as *mut _ as _), Some(&mut n)) }.is_ok().then_some(x)
}
fn set_banner(app: &str, v: Option<u32>) {
    let k = HSTRING::from(format!("{SETTINGS}\\{app}"));
    unsafe {
        match v {
            Some(v) => { let _ = RegSetKeyValueW(HKEY_CURRENT_USER, &k, w!("ShowBanner"), REG_DWORD.0, Some(&v as *const _ as _), 4); }
            None => { let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, &k, w!("ShowBanner")); }
        }
    }
}
/// 发过通知的应用：系统在应用第一次发通知时建它的键，键名由系统决定，所以只枚举、不自己拼
fn apps() -> Vec<String> { apps_in(SETTINGS) }
/// 标识里带反斜杠的（{已知文件夹}\a\b.exe）会被系统建成一层套一层的键，设置在最里面那层；中间几层是空的，不算应用
fn apps_in(base: &str) -> Vec<String> {
    let (mut todo, mut v) = (vec![String::new()], vec![]);
    while let Some(at) = todo.pop() {
        let path = if at.is_empty() { base.to_string() } else { format!("{base}\\{at}") };
        let (mut k, mut values, mut subs) = (HKEY::default(), 0u32, vec![]);
        unsafe {
            if RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(path), None, KEY_READ, &mut k).is_err() { continue; }
            let _ = RegQueryInfoKeyW(k, None, None, None, None, None, None, Some(&mut values), None, None, None, None);
            for i in 0..5000 {
                let mut name = [0u16; 256];
                let mut n = name.len() as u32;
                if RegEnumKeyExW(k, i, Some(PWSTR(name.as_mut_ptr())), &mut n, None, None, None, None).is_err() { break; }
                let name = String::from_utf16_lossy(&name[..n as usize]);
                subs.push(if at.is_empty() { name } else { format!("{at}\\{name}") });
            }
            let _ = RegCloseKey(k);
        }
        if !at.is_empty() && (subs.is_empty() || values > 0) { v.push(at); }
        todo.extend(subs);
    }
    v
}
fn mine_file() -> std::path::PathBuf { crate::config::dir().join("banners.txt") }
fn banners(on: bool) {
    // 离屏自检不碰主人的系统设置
    if cfg!(feature = "shot") { return; }
    let mut g = MINE.lock().unwrap();
    let mine = g.get_or_insert_with(|| {
        std::fs::read_to_string(mine_file()).unwrap_or_default().lines().filter_map(|l| l.split_once('\t')).map(|(a, h)| (a.to_string(), h == "1")).collect()
    });
    if on && OWN.load(Relaxed) {
        // 已经关着的不记：要么是主人自己关的，要么是我们上次关的。我们关过、主人又打开的，也不再动
        let add: Vec<(String, bool)> = apps().into_iter().filter(|a| !mine.iter().any(|m| m.0 == *a))
            .filter_map(|a| match banner(&a) { Some(0) => None, v => Some((a, v.is_some())) }).collect();
        if add.is_empty() { return; }
        mine.extend(add.iter().cloned());
        // 先记账再动手：中途被结束也能还原
        let text: String = mine.iter().map(|(a, h)| format!("{a}\t{}\n", if *h { "1" } else { "-" })).collect();
        if std::fs::write(mine_file(), text).is_err() { mine.truncate(mine.len() - add.len()); return; }
        for (a, _) in &add { set_banner(a, Some(0)); }
    } else if !on && !mine.is_empty() {
        for (a, had) in mine.drain(..) { if banner(&a) == Some(0) { set_banner(&a, had.then_some(1)); } }
        let _ = std::fs::remove_file(mine_file());
    }
}

// ---------- 点了去哪 ----------
// 监听接口只给文字。应用写在通知里的「点击后打开什么」在系统的通知库里（内容是应用发来的原始 XML），
// 用系统自带的 SQLite 只读打开，按监听接口给的编号取：两边编号相同。

/// 带链接的通知：（编号，链接）
static LINKS: Mutex<Vec<(u32, String)>> = Mutex::new(Vec::new());
pub fn link(id: u32) -> Option<String> { LINKS.lock().unwrap().iter().find(|l| l.0 == id).map(|l| l.1.clone()) }
/// 带头像的通知：（编号，图片文件，是否裁成圆形）
static LOGOS: Mutex<Vec<(u32, String, bool)>> = Mutex::new(Vec::new());
pub fn logo(id: u32) -> Option<(String, bool)> { LOGOS.lock().unwrap().iter().find(|l| l.0 == id).map(|l| (l.1.clone(), l.2)) }
/// 离屏自检：给编造的通知配头像
#[cfg(feature = "shot")]
pub fn fake_logo(id: u32, file: &str, round: bool) { LOGOS.lock().unwrap().push((id, file.into(), round)); }

/// 打开通知自带的链接，和在系统通知中心点它一样；打不开就退回到打开应用
pub fn follow(link: String, app: String) {
    let _ = std::thread::Builder::new().stack_size(512 * 1024).spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let r = ShellExecuteW(None, w!("open"), &HSTRING::from(&link), None, None, SW_SHOWNORMAL);
        if r.0 as isize <= 32 && !app.is_empty() { crate::tasks::launch(&target(&app), ""); }
        CoUninitialize();
    });
}

/// 只认应用声明为协议链接的（activationType="protocol"）：这种就是让系统直接打开 launch 里的链接
fn link_of(xml: &str) -> Option<String> {
    let a = attrs(&xml[xml.find("<toast")? + 6..]);
    let get = |k: &str| a.iter().find(|x| x.0 == k).map(|x| x.1);
    if get("activationType")? != "protocol" { return None; }
    let u = unescape(get("launch")?);
    safe(&u).then_some(u)
}
/// 应用用来换掉自己图标的那张图，多半是发送人头像：（本机文件，是否裁成圆形）
fn logo_of(xml: &str, aumid: &str) -> Option<(String, bool)> {
    xml.match_indices("<image").find_map(|(i, _)| {
        let a = attrs(&xml[i + 6..]);
        let get = |k: &str| a.iter().find(|x| x.0 == k).map(|x| x.1);
        if get("placement")? != "appLogoOverride" { return None; }
        Some((on_disk(&unescape(get("src")?), aumid)?, get("hint-crop") == Some("circle")))
    })
}
/// 一个标签里的属性，s 从标签名之后开始；值还是转义着的
fn attrs(s: &str) -> Vec<(&str, &str)> {
    let (mut s, mut v) = (s.trim_start(), vec![]);
    while let Some(eq) = s.find('=') {
        let name = s[..eq].trim();
        // 标签已经结束，这个等号是后面元素的
        if name.contains(['>', '/', '<']) { break; }
        let val = s[eq + 1..].trim_start();
        let Some(q) = val.chars().next().filter(|c| *c == '"' || *c == '\'') else { break };
        let Some(end) = val[1..].find(q) else { break };
        v.push((name, &val[1..1 + end]));
        s = val[2 + end..].trim_start();
    }
    v
}
/// 图片地址 → 本机文件。只认本机盘符下的：不联网取图；
/// 网络路径（\\主机\…）一打开就会向那台主机登录，不能由通知内容决定
fn on_disk(src: &str, aumid: &str) -> Option<String> {
    let s = src.trim();
    let low = s.to_ascii_lowercase();
    let p = if low.starts_with("file:///") { percent(&s[8..]) } else if low.starts_with("ms-appdata:///") {
        // 商店应用自己的数据目录
        let (kind, rest) = s[14..].split_once('/')?;
        let dir = match kind.to_ascii_lowercase().as_str() { "local" => "LocalState", "temp" => "TempState", "roaming" => "RoamingState", _ => return None };
        let pack = aumid.split_once('!')?.0;
        if pack.is_empty() || !pack.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)) { return None; }
        format!("{}\\Packages\\{pack}\\{dir}\\{}", std::env::var("LOCALAPPDATA").ok()?, percent(rest))
    } else { s.to_string() }.replace('/', "\\");
    let b = p.as_bytes();
    (b.len() > 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\' && !p.chars().any(|c| c.is_control())).then_some(p)
}
/// 地址里的 %XX
fn percent(s: &str) -> String {
    let (b, mut o, mut i) = (s.as_bytes(), Vec::with_capacity(s.len()), 0);
    while i < b.len() {
        let x = (b[i] == b'%').then(|| s.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(h, 16).ok());
        match x { Some(x) => { o.push(x); i += 3 } None => { o.push(b[i]); i += 1 } }
    }
    String::from_utf8_lossy(&o).into_owned()
}
fn unescape(s: &str) -> String {
    let (mut o, mut r) = (String::with_capacity(s.len()), s);
    while let Some(i) = r.find('&') {
        o.push_str(&r[..i]);
        r = &r[i..];
        let c = r.find(';').filter(|j| *j <= 10).and_then(|j| Some((j, match &r[1..j] {
            "amp" => '&', "lt" => '<', "gt" => '>', "quot" => '"', "apos" => '\'',
            e => char::from_u32(match e.strip_prefix("#x").or(e.strip_prefix("#X")) { Some(h) => u32::from_str_radix(h, 16).ok()?, None => e.strip_prefix('#')?.parse().ok()? })?,
        })));
        match c { Some((j, c)) => { o.push(c); r = &r[j + 1..]; } None => { o.push('&'); r = &r[1..]; } }
    }
    o.push_str(r);
    o
}
/// 链接来自通知内容，谁都能发通知，所以只放行「协议:内容」。
/// 盘符路径、带扩展名的名字、file:、shell: 以及本程序的 runas: 前缀会直接运行程序，一律不认
fn safe(u: &str) -> bool {
    let Some((s, rest)) = u.split_once(':') else { return false };
    s.len() >= 2 && !rest.is_empty() && s.starts_with(|c: char| c.is_ascii_alphabetic()) && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '+')
        && !["file", "shell", "runas", "javascript", "vbscript", "data"].contains(&s.to_ascii_lowercase().as_str()) && !u.chars().any(|c| c.is_control())
}

type P = *mut core::ffi::c_void;
/// 系统自带的 SQLite（winsqlite3.dll）里用到的几个函数。用到时才加载：没有它也只是少了链接
struct Sq {
    open: unsafe extern "system" fn(*const u8, *mut P, i32, *const u8) -> i32, close: unsafe extern "system" fn(P) -> i32,
    prepare: unsafe extern "system" fn(P, *const u8, i32, *mut P, *mut *const u8) -> i32, bind: unsafe extern "system" fn(P, i32, i64) -> i32,
    step: unsafe extern "system" fn(P) -> i32, reset: unsafe extern "system" fn(P) -> i32, finalize: unsafe extern "system" fn(P) -> i32,
    blob: unsafe extern "system" fn(P, i32) -> *const u8, bytes: unsafe extern "system" fn(P, i32) -> i32,
}
fn sq_load() -> Option<Sq> {
    unsafe {
        let m = LoadLibraryExW(w!("winsqlite3.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
        macro_rules! f { ($n:literal) => { std::mem::transmute(GetProcAddress(m, s!($n))?) } }
        Some(Sq { open: f!("sqlite3_open_v2"), close: f!("sqlite3_close"), prepare: f!("sqlite3_prepare_v2"), bind: f!("sqlite3_bind_int64"), step: f!("sqlite3_step"),
            reset: f!("sqlite3_reset"), finalize: f!("sqlite3_finalize"), blob: f!("sqlite3_column_blob"), bytes: f!("sqlite3_column_bytes") })
    }
}
/// 这些通知的原始内容。None 是库打不开；每次现开现关，不留连接和缓存
fn payloads(s: &Sq, ids: &[u32]) -> Option<Vec<(u32, String)>> {
    let mut path = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Microsoft\\Windows\\Notifications\\wpndatabase.db").to_string_lossy().into_owned().into_bytes();
    path.push(0);
    let (mut db, mut st, mut out): (P, P, _) = (std::ptr::null_mut(), std::ptr::null_mut(), vec![]);
    unsafe {
        // 1 = 只读：不建库、不改库
        let ok = (s.open)(path.as_ptr(), &mut db, 1, std::ptr::null()) == 0
            && (s.prepare)(db, c"SELECT Payload FROM Notification WHERE Id=?1".as_ptr() as _, -1, &mut st, std::ptr::null_mut()) == 0;
        if ok {
            for id in ids {
                (s.reset)(st);
                (s.bind)(st, 1, *id as i64);
                // 100 = 有这一行
                if (s.step)(st) != 100 { continue; }
                let (p, n) = ((s.blob)(st, 0), (s.bytes)(st, 0));
                if !p.is_null() && n > 0 && n < 1 << 20 { out.push((*id, String::from_utf8_lossy(std::slice::from_raw_parts(p, n as usize)).into_owned())); }
            }
        }
        if !st.is_null() { (s.finalize)(st); }
        if !db.is_null() { (s.close)(db); }
        ok.then_some(out)
    }
}

pub fn start(ui: HWND) {
    let (tx, rx) = channel();
    if TX.set(Mutex::new(tx)).is_err() { return; }
    let ui = ui.0 as isize;
    let _ = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || {
        unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
        let tell = || unsafe { let _ = PostMessageW(Some(HWND(ui as _)), crate::WM_NOTE, WPARAM(crate::NOTE_NOTIF), LPARAM(0)); };
        let Ok(l) = UserNotificationListener::Current() else { return };
        let mut seen: HashSet<u32> = HashSet::new();
        let mut first = true;
        // 主人清除过、系统却还在返回的：不再显示
        let mut gone: HashSet<u32> = HashSet::new();
        // 系统横幅现在是不是由我们关着；已经处理过哪些应用；哪些通知查过链接
        let (mut quiet, mut known, mut asked): (bool, HashSet<String>, HashSet<u32>) = (false, HashSet::new(), HashSet::new());
        let mut sq: Option<Option<Sq>> = None;
        let mut cmd = Some(Cmd::Sync);
        loop {
            match cmd.take() {
                Some(Cmd::Ask) => {
                    let ok = l.RequestAccessAsync().and_then(|o| o.join()).ok() == Some(UserNotificationListenerAccessStatus::Allowed);
                    if !ok { crate::tasks::launch("ms-settings:privacy-notifications", ""); }
                }
                Some(c @ (Cmd::Remove(_) | Cmd::RemoveMany(_) | Cmd::Clear)) => {
                    let ids: Vec<u32> = match c {
                        Cmd::Remove(id) => vec![id],
                        Cmd::RemoveMany(v) => v,
                        _ => LIST.lock().unwrap().iter().map(|n| n.id).collect(),
                    };
                    gone.extend(&ids);
                    LOCAL.lock().unwrap().retain(|n| !gone.contains(&n.id));
                    // 界面先更新，不等系统
                    LIST.lock().unwrap().retain(|n| !gone.contains(&n.id));
                    tell();
                    // 逐条移除：ClearNotifications 对非商店程序不可靠
                    let bad: Vec<_> = ids.iter().filter(|id| **id < OURS).filter_map(|id| l.RemoveNotification(*id).err()).collect();
                    if let Some(e) = bad.first() { crate::config::log(&format!("{} 条通知未能从系统中移除: {e}", bad.len())); }
                }
                _ => {}
            }
            let ok = l.GetAccessStatus().ok() == Some(UserNotificationListenerAccessStatus::Allowed);
            ALLOWED.store(ok, std::sync::atomic::Ordering::Relaxed);
            // 没有读取权限就显示不了自己的横幅，系统的必须留着
            let own = ok && OWN.load(Relaxed);
            if own != quiet { banners(own); quiet = own; }
            if ok {
                if let Ok(v) = l.GetNotificationsAsync(NotificationKinds::Toast).and_then(|o| o.join()) {
                    let mut all: Vec<Note> = v.into_iter().filter_map(|n| read(&n)).collect();
                    // 头一回发通知的应用：系统刚给它建了设置项，现在才关得了它的横幅
                    if quiet && all.iter().any(|n| !known.contains(&n.aumid)) { known.extend(all.iter().map(|n| n.aumid.clone())); banners(true); }
                    asked.retain(|id| all.iter().any(|n| n.id == *id));
                    LINKS.lock().unwrap().retain(|l| asked.contains(&l.0));
                    LOGOS.lock().unwrap().retain(|l| asked.contains(&l.0));
                    let new: Vec<u32> = all.iter().map(|n| n.id).filter(|id| !asked.contains(id)).collect();
                    if !new.is_empty() {
                        if let Some(found) = sq.get_or_insert_with(sq_load).as_ref().and_then(|s| payloads(s, &new)) {
                            asked.extend(&new);
                            LINKS.lock().unwrap().extend(found.iter().filter_map(|(id, xml)| Some((*id, link_of(xml)?))));
                            LOGOS.lock().unwrap().extend(found.iter().filter_map(|(id, xml)| {
                                let (f, round) = logo_of(xml, all.iter().find(|n| n.id == *id).map(|n| n.aumid.as_str()).unwrap_or(""))?;
                                Some((*id, f, round))
                            }));
                        }
                    }
                    all.extend(LOCAL.lock().unwrap().iter().cloned());
                    gone.retain(|id| all.iter().any(|n| n.id == *id));
                    all.retain(|n| !gone.contains(&n.id));
                    all.sort_by_key(|n| -n.time);
                    {
                        // 排着队还没弹的横幅：通知已经不在了（被应用换成新的、被清掉、应用已经切到前台）就不必再弹。
                        // 没有应用标识的是本程序自己的提示，不在系统通知里，留着
                        let mut f = FRESH.lock().unwrap();
                        f.retain(|n| n.aumid.is_empty() || all.iter().any(|a| a.id == n.id));
                        if !first { f.extend(all.iter().filter(|n| !seen.contains(&n.id)).cloned()); }
                    }
                    // 内容也要比：下载进度之类的通知会原地更新
                    let same = !first && *LIST.lock().unwrap() == all;
                    seen = all.iter().map(|n| n.id).collect();
                    *LIST.lock().unwrap() = all;
                    first = false;
                    if same { match rx.recv() { Ok(c) => { cmd = Some(c); continue } Err(_) => return } }
                }
            } else {
                *LIST.lock().unwrap() = LOCAL.lock().unwrap().clone();
            }
            tell();
            match rx.recv() { Ok(c) => cmd = Some(c), Err(_) => return }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_apps() {
        let base = format!("Software\\DeskGlazeTest{}", std::process::id());
        let put = |k: &str| unsafe { let _ = RegSetKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(format!("{base}\\{k}")), w!("T"), REG_DWORD.0, Some(&1u32 as *const _ as _), 4); };
        for k in ["MSEdge", "{1AC1}\\WindowsPowerShell\\v1.0\\powershell.exe", "{1AC1}\\charmap.exe"] { put(k); }
        let mut v = apps_in(&base);
        unsafe { let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(&base)); }
        v.sort();
        assert_eq!(v, ["MSEdge", "{1AC1}\\WindowsPowerShell\\v1.0\\powershell.exe", "{1AC1}\\charmap.exe"]);
        assert!(apps_in(&base).is_empty());
    }

    #[test]
    fn links() {
        // QQ 这类：协议链接，属性里的 & 是转义过的
        let x = r#"<toast launch="ntqq-notification:open?a=1&amp;b=%E4%BD%A0&#x21;" activationType="protocol"><visual><binding template="ToastGeneric"><text hint-maxLines="1">a=b</text></binding></visual><audio silent="true"/></toast>"#;
        assert_eq!(link_of(x).as_deref(), Some("ntqq-notification:open?a=1&b=%E4%BD%A0!"));
        // 顺序、引号、空白都不讲究
        assert_eq!(link_of("<toast activationType = 'protocol'\n launch='https://example.com/?q=\"1\"'>").as_deref(), Some("https://example.com/?q=\"1\""));
        // 不是协议链接的：参数只有应用自己看得懂
        assert_eq!(link_of(r#"<toast launch="conversation=7" activationType="foreground"><visual/></toast>"#), None);
        assert_eq!(link_of(r#"<toast launch="https://example.com/"><visual/></toast>"#), None);
        // 没有属性时，不能把后面元素的属性当成自己的
        assert_eq!(link_of(r#"<toast><actions><action launch="https://example.com/" activationType="protocol"/></actions></toast>"#), None);
        assert_eq!(link_of("<tile/>"), None);
        assert_eq!(link_of(r#"<toast launch="https://example.com/" activationType="protocol"#), None);
    }

    #[test]
    fn avatars() {
        let x = r#"<toast><visual><binding template="ToastGeneric"><text>a</text><image src="C:\big.png" placement="hero"/><image placement="appLogoOverride" hint-crop="circle" src="file:///C:/Users/a%20b/%E5%A4%B4.png"/></binding></visual></toast>"#;
        assert_eq!(logo_of(x, "QQ"), Some(("C:\\Users\\a b\\头.png".into(), true)));
        assert_eq!(logo_of(r#"<toast><image placement='appLogoOverride' src='D:/t/a'/></toast>"#, ""), Some(("D:\\t\\a".into(), false)));
        // QQ 留了位置但没给图；只有大图、没有头像
        assert_eq!(logo_of(r#"<toast><image placement="appLogoOverride" hint-crop="circle" src=""/></toast>"#, "QQ"), None);
        assert_eq!(logo_of(r#"<toast><image src="C:\big.png" placement="hero"/></toast>"#, ""), None);
        // 商店应用自己的数据目录
        let base = std::env::var("LOCALAPPDATA").unwrap();
        assert_eq!(on_disk("ms-appdata:///local/img/a.png", "Pkg.Name_8wekyb3d8bbwe!App"), Some(format!("{base}\\Packages\\Pkg.Name_8wekyb3d8bbwe\\LocalState\\img\\a.png")));
        assert_eq!(on_disk("ms-appdata:///temp/a.png", "Pkg_1!App"), Some(format!("{base}\\Packages\\Pkg_1\\TempState\\a.png")));
        // 不联网、不碰网络路径、不认说不清在哪的
        for bad in ["https://example.com/a.png", "http://example.com/a.png", "\\\\host\\share\\a.png", "//host/share/a.png", "file://host/share/a.png", "ms-appx:///Assets/a.png",
            "ms-appdata:///local/a.png", "ms-appdata:///other/a.png", "a.png", "", "C:", "\\\\?\\C:\\a.png"] {
            assert_eq!(on_disk(bad, "NoPackage"), None, "{bad}");
        }
        assert_eq!(on_disk("ms-appdata:///local/a.png", "..\\..!App"), None);
    }

    #[test]
    fn only_real_links_are_opened() {
        for ok in ["ntqq-notification:x", "https://example.com/", "ms-settings:notifications", "mailto:a@example.com"] { assert!(safe(ok), "{ok}"); }
        // 会直接运行程序或提权的，一律不认
        for bad in ["C:\\Windows\\System32\\cmd.exe", "c:/a.exe", "file:///C:/a.exe", "shell:AppsFolder\\x", "runas:cmd.exe", "RunAs:cmd.exe", "cmd.exe:x", "\\\\host\\share\\a.exe", "a.exe", "https:", "", ":x", "1ab:x", "https://a\nb"] {
            assert!(!safe(bad), "{bad}");
        }
        assert_eq!(link_of(r#"<toast launch="runas:cmd.exe" activationType="protocol"/>"#), None);
    }

    /// 动真实的系统设置：关掉所有应用的系统横幅再还原，前后必须一模一样。手动运行
    #[test]
    #[ignore]
    fn banners_round_trip() {
        assert!(!mine_file().exists(), "有上次留下的记录，先运行 deskglaze --restore");
        let snap = || apps().into_iter().map(|a| { let v = banner(&a); (a, v) }).collect::<Vec<_>>();
        let before = snap();
        assert!(!before.is_empty());
        OWN.store(true, Relaxed);
        banners(true);
        let (off, noted) = (snap(), std::fs::read_to_string(mine_file()).unwrap_or_default());
        // 第二次不该再有动作
        banners(true);
        let noted2 = std::fs::read_to_string(mine_file()).unwrap_or_default();
        OWN.store(false, Relaxed);
        banners(false);
        let after = snap();
        let mine = before.iter().filter(|b| b.1 != Some(0)).count();
        println!("应用 {} 个，其中原本就关着的 {} 个，我们关了 {} 个", before.len(), before.len() - mine, mine);
        assert!(off.iter().all(|a| a.1 == Some(0)), "关的时候有漏的");
        assert_eq!(noted.lines().count(), mine);
        assert_eq!(noted, noted2);
        assert_eq!(before, after, "还原后和原来不一样");
        assert!(!mine_file().exists());
    }

    /// 从真实的通知库里取链接。先发一条带协议链接的通知，再手动运行
    #[test]
    #[ignore]
    fn real_links() {
        unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
        let l = UserNotificationListener::Current().unwrap();
        let ids: Vec<u32> = l.GetNotificationsAsync(NotificationKinds::Toast).and_then(|o| o.join()).unwrap().into_iter().filter_map(|n| n.Id().ok()).collect();
        let t = std::time::Instant::now();
        let s = sq_load().expect("winsqlite3.dll");
        let found = payloads(&s, &ids).expect("通知库打不开");
        let links: Vec<String> = found.iter().filter_map(|f| link_of(&f.1)).collect();
        println!("通知 {} 条，库里找到 {} 条，带链接 {} 条，用时 {:?}", ids.len(), found.len(), links.len(), t.elapsed());
        assert_eq!(found.len(), ids.len());
        assert!(links.iter().any(|u| u == "https://example.com/dg-probe?a=1&b=2"), "没取到测试通知的链接");
    }

    #[test]
    fn entities() {
        assert_eq!(unescape("a&amp;b&lt;c&gt;&quot;&apos;&#65;&#x42;"), "a&b<c>\"'AB");
        // 不成对、不认识的原样留着
        assert_eq!(unescape("a&b; &nope; & &#xZZ; &"), "a&b; &nope; & &#xZZ; &");
    }
}
