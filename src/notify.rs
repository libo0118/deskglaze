//! 通知：官方 UserNotificationListener。只有主人在 Windows 隐私设置中允许后才读取；
//! 未授权时系统原生通知照常工作。通知内容只在内存中，不写日志。
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::*;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::core::{s, w, Interface, GUID, HSTRING, PCWSTR, PWSTR};
use windows::UI::Notifications::Management::*;
use windows::UI::Notifications::*;
use windows::Win32::Foundation::*;
use windows::Win32::Storage::EnhancedStorage::{PKEY_AppUserModel_ID, PKEY_AppUserModel_ToastActivatorCLSID};
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Notifications::INotificationActivationCallback;
use windows::Win32::UI::Shell::{ApplicationActivationManager, IApplicationActivationManager, IShellItem2, SHCreateItemFromParsingName, ShellExecuteW, AO_NONE};
use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, GetForegroundWindow, GetWindowThreadProcessId, IsIconic, PostMessageW, ASFW_ANY, SW_SHOWNORMAL};

#[derive(Clone, Debug, PartialEq)]
pub struct Note { pub id: u32, pub app: String, pub aumid: String, pub title: String, pub body: String, /** UTC FILETIME */ pub time: i64 }

pub enum Cmd { Sync, /** 通知库变了，看看通知有没有变 */ Check, Quiet, Remove(u32), RemoveMany(Vec<u32>), Clear, Ask }

pub static LIST: Mutex<Vec<Note>> = Mutex::new(Vec::new());
pub static FRESH: Mutex<Vec<Note>> = Mutex::new(Vec::new());
/// 不走系统通知的应用（微信、飞书等）闪烁图标时，我们代记的一条：(通知, 是否弹横幅)；aumid 里放程序路径
static LOCAL: Mutex<Vec<(Note, bool)>> = Mutex::new(Vec::new());
/// 本程序自己的、要一直留在通知中心的（有更新等），见 hold
static HELD: Mutex<Vec<Note>> = Mutex::new(Vec::new());
const OURS: u32 = 0xF000_0000;
/// 插件弹的提醒用这个编号，aumid 里放插件标识；不进通知列表
pub const PLUG: u32 = u32::MAX - 2;
impl Note {
    pub fn plug(&self) -> Option<&str> { (self.id == PLUG).then_some(&self.aumid) }
    /// 来自系统通知中心的真实通知（非闪烁代记、非插件/更新提示）
    pub fn is_system(&self) -> bool { self.id < OURS && !self.aumid.is_empty() }
    /// 图标/窗口闪烁时由本程序代记的「有新消息」
    pub fn is_local(&self) -> bool { self.id >= OURS && self.id < PLUG && !self.aumid.is_empty() }
    /// 点了之后做什么
    pub fn act(&self) -> crate::popup::Act { match self.plug() { Some(id) => crate::popup::Act::PlugOpen(id.into()), None => crate::popup::Act::NoteOpen(self.id, self.aumid.clone()) } }
}
pub fn now_filetime() -> i64 {
    let f = unsafe { windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime() };
    ((f.dwHighDateTime as i64) << 32) | f.dwLowDateTime as i64
}
/// 每个程序只留最新一条；banner 为假时只记进通知中心和 Dock 红点（例如应用自身已弹出消息卡片）
pub fn local(app: &str, exe: &str, banner: bool) {
    static ID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(OURS);
    let time = now_filetime();
    let mut l = LOCAL.lock().unwrap();
    l.retain(|(n, _)| !n.aumid.eq_ignore_ascii_case(exe));
    l.push((Note { id: ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed), app: app.into(), aumid: exe.into(), title: t!("notify.message").into(), body: t!("notify.message.open").into(), time }, banner));
    drop(l);
    send(Cmd::Sync);
}
/// 留在通知中心的换成这几条：事情办完就不在里面了。没变的保留原来的时间；不另外弹横幅
pub fn hold(v: Vec<Note>) {
    let mut h = HELD.lock().unwrap();
    let new = held(&h, v, now_filetime());
    if *h == new { return; }
    let done: Vec<u32> = h.iter().map(|n| n.id).filter(|id| !new.iter().any(|n| n.id == *id)).collect();
    *h = new;
    drop(h);
    forget(|n| done.contains(&n.id));
    send(Cmd::Sync);
}
fn held(old: &[Note], new: Vec<Note>, now: i64) -> Vec<Note> {
    new.into_iter().map(|n| Note { time: old.iter().find(|o| (o.id, &o.title, &o.body) == (n.id, &n.title, &n.body)).map_or(now, |o| o.time), ..n }).collect()
}
/// 有没有替这个程序记着新消息：Dock 图标上亮红点
pub fn waiting(exe: &str) -> bool { !exe.is_empty() && LOCAL.lock().unwrap().iter().any(|(n, _)| n.aumid.eq_ignore_ascii_case(exe)) }
/// 主人点通知去了这个应用：它还排着队的横幅不用再弹
pub fn opened_match(mut f: impl FnMut(&Note) -> bool) {
    // 判断时可能要向系统查应用路径，不能一直锁着队列：先抄一份出来比
    let all = FRESH.lock().unwrap().clone();
    let hit: Vec<Note> = all.into_iter().filter(|n| f(n)).collect();
    if !hit.is_empty() { FRESH.lock().unwrap().retain(|n| !hit.contains(n)); }
}
/// 主人已经切到这个程序：代记的那条不用留了
pub fn seen(exe: &str) {
    if exe.is_empty() { return; }
    FRESH.lock().unwrap().retain(|n| !(n.is_local() && n.aumid.eq_ignore_ascii_case(exe)));
    let mut l = LOCAL.lock().unwrap();
    let k = l.len();
    l.retain(|(n, _)| !n.aumid.eq_ignore_ascii_case(exe));
    if l.len() != k { drop(l); send(Cmd::Sync); }
}

static ALLOWED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static TX: OnceLock<Mutex<Sender<Cmd>>> = OnceLock::new();

pub fn allowed() -> bool { ALLOWED.load(std::sync::atomic::Ordering::Relaxed) }
/// 离屏自检用编造的通知时打开：真实的通知不再读进来，点了、清了也不会动到系统里的
#[cfg(feature = "shot")]
pub static FAKE: AtomicBool = AtomicBool::new(false);
fn faked() -> bool {
    #[cfg(feature = "shot")]
    { FAKE.load(Relaxed) }
    #[cfg(not(feature = "shot"))]
    { false }
}
pub fn send(c: Cmd) {
    match &c { Cmd::Remove(id) => forget(|n| n.id == *id), Cmd::RemoveMany(v) => forget(|n| v.contains(&n.id)), Cmd::Clear => forget(|_| true), _ => {} }
    if faked() { if let Cmd::Remove(id) = c { LIST.lock().unwrap().retain(|n| n.id != id); } return; }
    if let Some(t) = TX.get() { let _ = t.lock().unwrap().send(c); }
}

/// 弹过的（横幅或灵动岛），新的在前：很多应用的通知弹完就被系统收走，留着才能回看。只在内存里，主人点过、清掉的不留
static SHOWN: Mutex<Vec<Note>> = Mutex::new(Vec::new());
/// 灵动岛里最多回看几条
pub const RECENT: usize = 5;
fn forget(f: impl Fn(&Note) -> bool) { SHOWN.lock().unwrap().retain(|n| !f(n)); }
pub fn forget_all() { forget(|_| true); }
pub fn remember(n: &Note) {
    let mut n = n.clone();
    // 插件的提醒、本程序的提示没有时间
    if n.time == 0 { n.time = now_filetime(); }
    let mut v = SHOWN.lock().unwrap();
    v.retain(|x| x.id != n.id || n.id == PLUG);
    v.insert(0, n);
    v.truncate(20);
}
/// 最近几条：通知中心里的，加上弹过但已经不在里面的。skip 是不要的（主人静音的应用）
pub fn recent(skip: impl Fn(&Note) -> bool) -> Vec<Note> {
    let list = LIST.lock().unwrap().clone();
    let shown = SHOWN.lock().unwrap().clone();
    merge(list, shown, skip)
}
fn merge(list: Vec<Note>, shown: Vec<Note>, skip: impl Fn(&Note) -> bool) -> Vec<Note> {
    let mut v = list;
    for n in shown {
        // 代记的「有新消息」在切到那个应用后就没用了；应用重发的同一条也不列两遍
        if n.is_local() || v.iter().any(|x| x.id == n.id && n.id != PLUG || (&x.aumid, &x.title, &x.body) == (&n.aumid, &n.title, &n.body)) { continue; }
        v.push(n);
    }
    v.retain(|n| !skip(n));
    v.sort_by_key(|n| std::cmp::Reverse(n.time));
    v.truncate(RECENT);
    v
}

/// 通知库的索引头（48 字节，只含变更计数，不含通知内容）变了就同步一次。
/// 目录监听不可用：系统会延迟更新内存映射文件的时间戳。由界面线程现有的每秒定时器调用。
pub fn poll() {
    use std::io::Read;
    static LAST: Mutex<([u8; 48], Pace)> = Mutex::new(([0; 48], Pace { want: 0, sent: None, moved: None }));
    if !allowed() { return; }
    static PATH: OnceLock<std::path::PathBuf> = OnceLock::new();
    let p = PATH.get_or_init(|| std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("Microsoft\\Windows\\Notifications\\wpndatabase.db-shm"));
    let mut b = [0u8; 48];
    if std::fs::File::open(p).and_then(|mut f| f.read_exact(&mut b)).is_err() { return; }
    let mut l = LAST.lock().unwrap();
    let changed = l.0 != b;
    l.0 = b;
    if l.1.step(changed, &IDLE, Instant::now()) { send(Cmd::Check); }
}
/// 连着几次同步都没发现通知有变化。有变化就清零
static IDLE: AtomicU32 = AtomicU32::new(0);
/// 通知库一直在变、通知却没变（系统或别的应用在反复写库，也可能是我们的读取引起的）时，同步越来越稀，免得跟着空转
struct Pace { /** 还要同步几次 */ want: u8, sent: Option<Instant>, /** 库上次变化 */ moved: Option<Instant> }
impl Pace {
    fn gap(idle: u32) -> Duration { Duration::from_secs(match idle { 0..=5 => 0, n => (1u64 << (n - 5).min(5)).min(30) }) }
    fn step(&mut self, changed: bool, idle: &AtomicU32, now: Instant) -> bool {
        let mut gap = Self::gap(idle.load(Relaxed));
        if changed {
            // 变化后下一秒再补一次，避免计数先于通知可读
            self.want = 2;
            self.moved = Some(now);
        } else if self.moved.is_none_or(|t| now - t > gap + Duration::from_secs(5)) {
            // 隔了比同步间隔还久都没再变：消停了，恢复随到随读
            idle.store(0, Relaxed);
            gap = Duration::ZERO;
        }
        if self.want == 0 || self.sent.is_some_and(|t| now - t < gap) { return false; }
        self.want -= 1;
        self.sent = Some(now);
        true
    }
}

/// 每条通知是哪个应用发的。每读一次 `AppInfo`，系统都会在推送日志里记一条 3049，所以同一个应用只读一次
#[derive(Default)]
struct Apps {
    /// 通知编号 →（通知时间，应用名，应用标识，读过几次）
    ids: HashMap<u32, (i64, String, String, u8)>,
    /// 库里记的应用标识 →（应用名，应用标识）
    names: HashMap<String, (String, String)>,
}
/// 读不到应用信息时最多试几次
const APP_TRIES: u8 = 3;
/// key 是库里记的应用标识，不知道就是空的
fn app_of(apps: &mut Apps, id: u32, time: i64, key: &str, load: impl FnOnce() -> (String, String)) -> (String, String) {
    // 系统重建通知库后编号会从头来，时间对不上就不是同一条
    let tries = match apps.ids.get(&id) {
        Some((t, app, aumid, n)) if *t == time => {
            if !aumid.is_empty() || *n >= APP_TRIES { return (app.clone(), aumid.clone()); }
            *n
        }
        _ => 0,
    };
    let (app, aumid) = apps.names.get(key).cloned().unwrap_or_else(load);
    if !key.is_empty() && !app.is_empty() && !aumid.is_empty() { apps.names.insert(key.into(), (app.clone(), aumid.clone())); }
    apps.ids.insert(id, (time, app.clone(), aumid.clone(), tries + 1));
    (app, aumid)
}

/// 库里的一条通知：编号，内容有没有变的凭据，应用标识
type Row = (u32, String, String);
/// 要不要向系统取通知：库里的通知变了，或者有的还没取到（库可能比接口先看到，最多取 3 次）。库读不了就只能每次都取
fn stale(rows: &Option<Vec<Row>>, was: &Option<Vec<Row>>, sys: &[Note], tries: u8) -> bool {
    let Some(v) = rows else { return true };
    rows != was || tries < 3 && v.iter().any(|r| !sys.iter().any(|n| n.id == r.0))
}

/// 任何一项读不到都不丢弃整条通知：至少显示是哪个应用、什么时候
fn read(n: &UserNotification, apps: &mut Apps, rows: &[Row]) -> Option<Note> {
    let id = n.Id().ok()?;
    let time = n.CreationTime().map(|t| t.UniversalTime).unwrap_or(0);
    let (app, aumid) = app_of(apps, id, time, rows.iter().find(|r| r.0 == id).map_or("", |r| &r.2), || {
        let info = n.AppInfo().ok();
        let app = info.as_ref().and_then(|i| i.DisplayInfo().ok()).and_then(|d| d.DisplayName().ok()).map(|s| s.to_string()).unwrap_or_default();
        (app, info.and_then(|i| i.AppUserModelId().ok()).map(|s| s.to_string()).unwrap_or_default())
    });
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
    Some(Note { id, app, aumid, title, body: t.collect::<Vec<_>>().join("\n"), time })
}

/// 取图标、打开应用用的目标：系统通知给的是应用标识，代记的是程序路径
pub fn target(aumid: &str) -> String { if aumid.contains(":\\") { aumid.into() } else { format!("shell:AppsFolder\\{}", aumid.replace('/', "\\")) } }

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

fn banner_handled(aumid: &str) -> bool {
    if aumid.is_empty() { return true; }
    let norm = aumid.replace('/', "\\");
    let g = MINE.lock().unwrap();
    g.as_ref().is_some_and(|m| m.iter().any(|(a, _)| a.eq_ignore_ascii_case(aumid) || a.eq_ignore_ascii_case(&norm)))
        || banner(aumid) == Some(0)
        || (norm != aumid && banner(&norm) == Some(0))
}

// ---------- 点了去哪 ----------
// 监听接口只给文字。应用写在通知里的「点击后打开什么」在系统的通知库里（内容是应用发来的原始 XML），
// 用系统自带的 SQLite 只读打开，按监听接口给的编号取：两边编号相同。

/// 通知 XML 里声明的点击动作
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Open {
    /// activationType="protocol"：经安全校验后的协议链接（如 QQ 会话链接）
    Protocol(String),
    /// 默认 / foreground 且带 launch 参数：交给应用注册的 COM 激活器或 UWP 激活器直达对应页面
    Launch(String),
    /// `<toast>` 未写 launch，但通知库带 Tag：交由 Electron Notification Activator 触发 `NotificationClicked()`
    Tag(String),
}
/// 带跳转参数的通知：（编号，跳转动作）
static OPENS: Mutex<Vec<(u32, Open)>> = Mutex::new(Vec::new());
fn open_action(id: u32) -> Option<Open> { OPENS.lock().unwrap().iter().find(|l| l.0 == id).map(|l| l.1.clone()) }
/// 界面侧立即收掉已点通知，系统侧 `RemoveNotification` 延后到激活完成再发，避免提前触发应用 `Dismissed` 销毁通知对象
pub fn dismiss_ui(id: u32) { forget(|n| n.id == id); LIST.lock().unwrap().retain(|n| n.id != id); }
/// 读取通知的点击跳转动作：缓存未命中且是系统通知时，当场只读查一次通知库，避免刚到通知时 WAL 尚未落盘导致漏跳
pub fn open_action_now(id: u32) -> Option<Open> {
    if let Some(a) = open_action(id) { return Some(a); }
    if id >= OURS { return None; }
    static SQ: OnceLock<Option<Sq>> = OnceLock::new();
    let s = SQ.get_or_init(sq_load).as_ref()?;
    let found = payloads(s, &[id])?;
    let (_, xml, tag) = found.into_iter().find(|(i, _, _)| *i == id)?;
    let act = open_of_row(&xml, &tag)?;
    let mut o = OPENS.lock().unwrap();
    o.retain(|l| l.0 != id);
    o.push((id, act.clone()));
    Some(act)
}
/// 带头像的通知：（编号，图片文件，是否裁成圆形）
static LOGOS: Mutex<Vec<(u32, String, bool)>> = Mutex::new(Vec::new());
pub fn logo(id: u32) -> Option<(String, bool)> { LOGOS.lock().unwrap().iter().find(|l| l.0 == id).map(|l| (l.1.clone(), l.2)) }
/// 离屏自检：给编造的通知配头像
#[cfg(feature = "shot")]
pub fn fake_logo(id: u32, file: &str, round: bool) { LOGOS.lock().unwrap().push((id, file.into(), round)); }

fn fallback_open(app: &str, fallback_win: Option<isize>, fallback_tray: Option<(isize, u32)>) {
    if let Some(h) = fallback_win {
        crate::tasks::activate(h);
    } else if let Some((h, u)) = fallback_tray {
        if !crate::tray::wake(h, u) && !app.is_empty() { crate::tasks::launch(&target(app), ""); }
    } else if !app.is_empty() {
        crate::tasks::launch(&target(app), "");
    }
}

/// 传空用户输入列表时显式传 NULL（不传 Rust 空切片的悬空对齐地址），避免跨进程 COM 封送异常
unsafe fn invoke_toast_activator(clsid: &GUID, aumid: &str, args: &str) -> bool {
    let Ok(cb) = CoCreateInstance::<_, INotificationActivationCallback>(clsid, None, CLSCTX_LOCAL_SERVER) else { return false };
    let a = HSTRING::from(aumid);
    let p = HSTRING::from(args);
    (Interface::vtable(&cb).Activate)(Interface::as_raw(&cb), PCWSTR::from_raw(a.as_ptr()), PCWSTR::from_raw(p.as_ptr()), std::ptr::null(), 0).is_ok()
}

fn guid_braced(g: &GUID) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.data1, g.data2, g.data3, g.data4[0], g.data4[1], g.data4[2], g.data4[3], g.data4[4], g.data4[5], g.data4[6], g.data4[7]
    )
}

/// Electron 的 `windows_toast_activator.cc` 注册表默认名固定为 `"Electron Notification Activator"`；
/// 仅对此类激活器按 `type=click&tag=<Tag>` 协议调用，避免向非 Electron 激活器传入自定义参数。
fn is_electron_activator(clsid: &GUID) -> bool {
    let sub = HSTRING::from(format!("Software\\Classes\\CLSID\\{}", guid_braced(clsid)));
    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let mut buf = [0u16; 128];
        let mut bytes = (buf.len() * 2) as u32;
        unsafe {
            if RegGetValueW(root, &sub, None, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as _), Some(&mut bytes)).is_ok() {
                let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                if String::from_utf16_lossy(&buf[..len]).trim().eq_ignore_ascii_case("Electron Notification Activator") {
                    return true;
                }
            }
        }
    }
    false
}

fn fg_matches_app(exe: Option<&str>, aumid: &str) -> bool {
    let fg = unsafe { GetForegroundWindow() };
    if fg.0.is_null() || unsafe { IsIconic(fg) }.as_bool() { return false; }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(fg, Some(&mut pid)); }
    if pid == 0 || pid == std::process::id() { return false; }
    if !aumid.is_empty() && !aumid.contains(":\\") && crate::tasks::process_aumid(pid).is_some_and(|a| a.eq_ignore_ascii_case(aumid)) {
        return true;
    }
    let want = exe.map(str::to_string).or_else(|| crate::tasks::aumid_exe(aumid));
    want.is_some_and(|e| crate::tasks::exe_of(pid).is_some_and(|fe| fe.eq_ignore_ascii_case(&e)))
}

/// 打开通知自带的协议链接，和在系统通知中心点它一样；打不开就退回到切窗、唤醒托盘或打开应用
pub fn follow(id: u32, link: String, app: String, fallback_win: Option<isize>, fallback_tray: Option<(isize, u32)>) {
    // 趁刚收到点击输入先放行前台权限，避免后台应用通过协议拉起窗口时被系统拦截成任务栏闪烁
    unsafe { let _ = AllowSetForegroundWindow(ASFW_ANY); }
    let _ = std::thread::Builder::new().stack_size(512 * 1024).spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let r = ShellExecuteW(None, w!("open"), &HSTRING::from(&link), None, None, SW_SHOWNORMAL);
        if r.0 as isize <= 32 { fallback_open(&app, fallback_win, fallback_tray); }
        send(Cmd::Remove(id));
        CoUninitialize();
    });
}

/// 通过 Windows 官方 COM 激活接口把 `<toast launch="...">` 交给目标应用（Chrome / Edge / UWP 等），
/// 实现直达对应标签页或应用内页面；未注册激活器或调用失败时退回切窗/唤醒托盘/启动应用。
pub fn activate_launch(id: u32, aumid: String, args: String, fallback_win: Option<isize>, fallback_tray: Option<(isize, u32)>) {
    unsafe { let _ = AllowSetForegroundWindow(ASFW_ANY); }
    let _ = std::thread::Builder::new().stack_size(512 * 1024).spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let ok = if aumid.contains('!') {
            match packed(&aumid) {
                Packed::Com(clsid) => invoke_toast_activator(&clsid, &aumid, &args),
                Packed::Args => CoCreateInstance::<_, IApplicationActivationManager>(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER)
                    .and_then(|mgr| mgr.ActivateApplication(&HSTRING::from(&aumid), &HSTRING::from(&args), AO_NONE))
                    .is_ok(),
                Packed::Plain => false,
            }
        } else if let Some(clsid) = toast_clsid(&aumid) {
            invoke_toast_activator(&clsid, &aumid, &args)
        } else {
            false
        };
        if ok {
            std::thread::sleep(std::time::Duration::from_millis(120));
        } else {
            fallback_open(&aumid, fallback_win, fallback_tray);
        }
        send(Cmd::Remove(id));
        CoUninitialize();
    });
}

/// 针对不写 `<toast launch>` 的现代 Electron 应用：通过其注册的 `Electron Notification Activator`
/// 传入 `type=click&tag=<Tag>` 触发应用内 `NotificationClicked()` 跳转具体会话/页面；
/// 激活后若应用未自动置顶（例如只切了页面或旧通知已过期），自动补切到对应窗口。
pub fn activate_tag(id: u32, aumid: String, tag: String, exe: Option<String>, fallback_win: Option<isize>, fallback_tray: Option<(isize, u32)>) {
    unsafe { let _ = AllowSetForegroundWindow(ASFW_ANY); }
    let _ = std::thread::Builder::new().stack_size(512 * 1024).spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let ok = toast_clsid(&aumid)
            .filter(is_electron_activator)
            .is_some_and(|clsid| invoke_toast_activator(&clsid, &aumid, &format!("type=click&tag={tag}")));
        if ok {
            std::thread::sleep(std::time::Duration::from_millis(160));
            if !fg_matches_app(exe.as_deref(), &aumid) {
                fallback_open(&aumid, fallback_win, fallback_tray);
            }
        } else {
            fallback_open(&aumid, fallback_win, fallback_tray);
        }
        send(Cmd::Remove(id));
        CoUninitialize();
    });
}

/// 商店应用怎么接通知里的参数
#[derive(Debug, PartialEq)]
enum Packed {
    /// 清单里登记了通知激活器
    Com(GUID),
    /// 真正的 UWP：参数作为启动参数交给应用
    Args,
    /// 打包的桌面程序又没登记激活器：参数会变成命令行，可能被当成文件名，只能单纯打开
    Plain,
}
fn packed(aumid: &str) -> Packed {
    let read = || {
        let (family, app) = aumid.split_once('!')?;
        Some(packed_of(&std::fs::read_to_string(package_dir(family)?.join("AppxManifest.xml")).ok()?, app))
    };
    read().unwrap_or(Packed::Plain)
}
fn packed_of(xml: &str, app: &str) -> Packed {
    let found = xml.match_indices("<Application").find_map(|(i, t)| {
        let s = &xml[i + t.len()..];
        // <Applications> 不是
        if !s.starts_with(|c: char| c.is_ascii_whitespace()) { return None; }
        let a = attrs(s);
        a.iter().any(|x| x.0 == "Id" && x.1.eq_ignore_ascii_case(app)).then(|| (a, &s[..s.find("</Application>").unwrap_or(s.len())]))
    });
    let Some((a, body)) = found else { return Packed::Plain };
    if let Some(i) = body.find("ToastActivatorCLSID") {
        let id = attrs(&body[i..]).first().map(|x| x.1.trim().trim_matches(['{', '}']));
        return id.and_then(|c| unsafe { CLSIDFromString(&HSTRING::from(format!("{{{c}}}"))) }.ok()).map_or(Packed::Plain, Packed::Com);
    }
    // 桌面程序的入口固定是 Windows.FullTrustApplication 这类，或者改用 RuntimeBehavior 声明、不写入口
    let uwp = a.iter().any(|x| x.0 == "EntryPoint" && !x.1.to_ascii_lowercase().starts_with("windows."))
        && !a.iter().any(|x| x.0.ends_with("RuntimeBehavior") && !x.1.eq_ignore_ascii_case("windowsApp"));
    if uwp { Packed::Args } else { Packed::Plain }
}
fn package_dir(family: &str) -> Option<std::path::PathBuf> {
    use windows::Win32::Storage::Packaging::Appx::{GetPackagePathByFullName, GetPackagesByPackageFamily};
    let family = HSTRING::from(family);
    let (mut n, mut len) = (0u32, 0u32);
    unsafe {
        let _ = GetPackagesByPackageFamily(&family, &mut n, None, &mut len, None);
        if n == 0 || len == 0 { return None; }
        let (mut names, mut buf) = (vec![PWSTR::null(); n as usize], vec![0u16; len as usize]);
        if GetPackagesByPackageFamily(&family, &mut n, Some(names.as_mut_ptr()), &mut len, Some(PWSTR(buf.as_mut_ptr()))).is_err() { return None; }
        let full = PCWSTR(names.first()?.0);
        let mut k = 0u32;
        let _ = GetPackagePathByFullName(full, &mut k, None);
        if k == 0 { return None; }
        let mut dir = vec![0u16; k as usize];
        if GetPackagePathByFullName(full, &mut k, Some(PWSTR(dir.as_mut_ptr()))).is_err() { return None; }
        Some(String::from_utf16_lossy(&dir[..dir.iter().position(|c| *c == 0).unwrap_or(dir.len())]).into())
    }
}

/// 读取应用注册的 Toast COM 激活器 CLSID：优先注册表 AppUserModelId\CustomActivator，再查开始菜单快捷方式（缓存 60 秒失配重扫）
fn toast_clsid(aumid: &str) -> Option<GUID> {
    if aumid.is_empty() || aumid.contains('!') { return None; }
    if let Some(g) = reg_toast_clsid(HKEY_CURRENT_USER, aumid).or_else(|| reg_toast_clsid(HKEY_LOCAL_MACHINE, aumid)) {
        return Some(g);
    }
    static SHORTCUTS: Mutex<Option<(std::time::Instant, HashMap<String, GUID>)>> = Mutex::new(None);
    let key = aumid.to_ascii_lowercase();
    {
        let g = SHORTCUTS.lock().unwrap();
        if let Some((at, map)) = g.as_ref() {
            if let Some(clsid) = map.get(&key) { return Some(*clsid); }
            if at.elapsed().as_secs() < 60 { return None; }
        }
    }
    let map = scan_start_menu_clsids();
    let hit = map.get(&key).copied();
    *SHORTCUTS.lock().unwrap() = Some((std::time::Instant::now(), map));
    hit
}

fn reg_toast_clsid(root: HKEY, aumid: &str) -> Option<GUID> {
    let mut buf = [0u16; 128];
    let mut bytes = (buf.len() * 2) as u32;
    let sub = HSTRING::from(format!("Software\\Classes\\AppUserModelId\\{aumid}"));
    unsafe {
        if RegGetValueW(root, &sub, w!("CustomActivator"), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as _), Some(&mut bytes)).is_err() { return None; }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let s = String::from_utf16_lossy(&buf[..len]);
        CLSIDFromString(&HSTRING::from(s.trim())).ok()
    }
}

fn scan_start_menu_clsids() -> HashMap<String, GUID> {
    let mut out = HashMap::new();
    let mut dirs = vec![];
    if let Some(a) = std::env::var_os("APPDATA") { dirs.push(std::path::PathBuf::from(a).join("Microsoft\\Windows\\Start Menu\\Programs")); }
    if let Some(p) = std::env::var_os("ProgramData") { dirs.push(std::path::PathBuf::from(p).join("Microsoft\\Windows\\Start Menu\\Programs")); }
    while let Some(dir) = dirs.pop() {
        let Ok(rd) = std::fs::read_dir(dir) else { continue };
        for entry in rd.flatten() {
            let path = entry.path();
            if path.is_dir() { dirs.push(path); continue; }
            if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")) { continue; }
            if let Some((aumid, clsid)) = shortcut_toast_clsid(&path) {
                out.entry(aumid.to_ascii_lowercase()).or_insert(clsid);
            }
        }
    }
    out
}

fn shortcut_toast_clsid(path: &std::path::Path) -> Option<(String, GUID)> {
    unsafe {
        let it: IShellItem2 = SHCreateItemFromParsingName(&HSTRING::from(path.as_os_str()), None).ok()?;
        let clsid = it.GetCLSID(&PKEY_AppUserModel_ToastActivatorCLSID).ok()?;
        if clsid == GUID::zeroed() { return None; }
        let p = it.GetString(&PKEY_AppUserModel_ID).ok()?;
        let aumid = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as _));
        let aumid = aumid.filter(|s| !s.is_empty())?;
        Some((aumid, clsid))
    }
}

/// 严格解析起始标签里的属性；遇到未闭合引号或未闭合标签时返回 None
fn tag_attrs(s: &str) -> Option<Vec<(&str, &str)>> {
    let (mut s, mut v) = (s.trim_start(), vec![]);
    loop {
        if s.starts_with('>') || s.starts_with("/>") { return Some(v); }
        let eq = s.find('=')?;
        let name = s[..eq].trim();
        if name.is_empty() || name.contains(['>', '/', '<']) { return None; }
        let val = s[eq + 1..].trim_start();
        let q = val.chars().next().filter(|c| *c == '"' || *c == '\'')?;
        let end = val[1..].find(q)?;
        v.push((name, &val[1..1 + end]));
        s = val[2 + end..].trim_start();
    }
}

/// 解析 `<toast>` 的点击动作：
/// - `activationType="protocol"` 仅放行安全协议链接（`Open::Protocol`）
/// - 省略或 `activationType="foreground"` 且带非空 `launch` 参数时返回 `Open::Launch`，交由应用自带激活器处理
fn open_of(xml: &str) -> Option<Open> {
    let i = xml.find("<toast")?;
    let rest = &xml[i + 6..];
    if !rest.starts_with(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/') { return None; }
    let a = tag_attrs(rest)?;
    let get = |k: &str| a.iter().find(|x| x.0 == k).map(|x| x.1);
    let u = unescape(get("launch")?);
    if u.is_empty() || u.chars().any(|c| c.is_control()) { return None; }
    match get("activationType") {
        Some(t) if t.eq_ignore_ascii_case("protocol") => safe(&u).then_some(Open::Protocol(u)),
        None => Some(Open::Launch(u)),
        Some(t) if t.eq_ignore_ascii_case("foreground") => Some(Open::Launch(u)),
        _ => None,
    }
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
fn safe_tag(s: &str) -> bool {
    let t = s.trim();
    !t.is_empty() && t.len() <= 256 && !t.chars().any(|c| c.is_control() || matches!(c, '&' | '='))
}

fn open_of_row(xml: &str, tag: &str) -> Option<Open> {
    open_of(xml).or_else(|| safe_tag(tag).then(|| Open::Tag(tag.trim().into())))
}

/// 这些通知的原始内容与 Tag。None 是库打不开；每次现开现关，不留连接和缓存
fn payloads(s: &Sq, ids: &[u32]) -> Option<Vec<(u32, String, String)>> {
    let mut path = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Microsoft\\Windows\\Notifications\\wpndatabase.db").to_string_lossy().into_owned().into_bytes();
    path.push(0);
    let (mut db, mut st, mut out): (P, P, _) = (std::ptr::null_mut(), std::ptr::null_mut(), vec![]);
    unsafe {
        // 1 = 只读：不建库、不改库
        let ok = (s.open)(path.as_ptr(), &mut db, 1, std::ptr::null()) == 0
            && (s.prepare)(db, c"SELECT Payload, Tag FROM Notification WHERE Id=?1".as_ptr() as _, -1, &mut st, std::ptr::null_mut()) == 0;
        if ok {
            let read_col = |col: i32| -> String {
                let (p, n) = ((s.blob)(st, col), (s.bytes)(st, col));
                if !p.is_null() && n > 0 && n < 1 << 20 {
                    String::from_utf8_lossy(std::slice::from_raw_parts(p, n as usize)).into_owned()
                } else {
                    String::new()
                }
            };
            for id in ids {
                (s.reset)(st);
                (s.bind)(st, 1, *id as i64);
                // 100 = 有这一行
                if (s.step)(st) != 100 { continue; }
                let (xml, tag) = (read_col(0), read_col(1));
                if !xml.is_empty() || !tag.is_empty() { out.push((*id, xml, tag)); }
            }
        }
        if !st.is_null() { (s.finalize)(st); }
        if !db.is_null() { (s.close)(db); }
        ok.then_some(out)
    }
}

/// 库里现有的通知。None 是库读不了
fn toasts(s: &Sq, now: i64) -> Option<Vec<Row>> {
    let mut path = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Microsoft\\Windows\\Notifications\\wpndatabase.db").to_string_lossy().into_owned().into_bytes();
    path.push(0);
    let sql = c"SELECT N.Id, ifnull(N.ArrivalTime,0)||','||ifnull(N.DataVersion,0)||','||ifnull(length(N.Payload),0)||','||(ifnull(N.ExpiryTime,0) BETWEEN 1 AND ?1)||','||\
        ifnull((SELECT group_concat(D.Key||'='||ifnull(D.Value,'')) FROM NotificationData D WHERE D.NotificationId=N.Id),''), ifnull(H.PrimaryId,'') \
        FROM Notification N LEFT JOIN NotificationHandler H ON H.RecordId=N.HandlerId WHERE N.Type='toast' ORDER BY N.Id";
    let (mut db, mut st, mut out): (P, P, _) = (std::ptr::null_mut(), std::ptr::null_mut(), vec![]);
    unsafe {
        // 1 = 只读：不建库、不改库
        let mut ok = (s.open)(path.as_ptr(), &mut db, 1, std::ptr::null()) == 0 && (s.prepare)(db, sql.as_ptr() as _, -1, &mut st, std::ptr::null_mut()) == 0;
        if ok {
            (s.bind)(st, 1, now);
            let col = |i: i32| {
                let (p, n) = ((s.blob)(st, i), (s.bytes)(st, i));
                if p.is_null() || n <= 0 { String::new() } else { String::from_utf8_lossy(std::slice::from_raw_parts(p, n as usize)).into_owned() }
            };
            // 100 = 有一行，101 = 读完了，其他是出错
            let end = loop {
                let r = (s.step)(st);
                if r != 100 { break r; }
                if let Ok(id) = col(0).parse() { out.push((id, col(1), col(2))); }
            };
            ok = end == 101;
        }
        if !st.is_null() { (s.finalize)(st); }
        if !db.is_null() { (s.close)(db); }
        ok.then_some(out)
    }
}

/// 最多重试几次读取通知库正文（刚到通知时 SQLite WAL 可能尚未落盘，而 condensed 历史通知本身无 Payload）
const PAYLOAD_TRIES: u8 = 3;

fn payload_pending(asked: &HashMap<u32, u8>, id: u32) -> bool {
    asked.get(&id).copied().unwrap_or(0) < PAYLOAD_TRIES
}

fn mark_payload_results(asked: &mut HashMap<u32, u8>, queried: &[u32], found_ids: &[u32]) {
    for &id in queried {
        if found_ids.contains(&id) {
            asked.insert(id, u8::MAX);
        } else {
            let e = asked.entry(id).or_insert(0);
            if *e < u8::MAX { *e = e.saturating_add(1); }
        }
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
        let mut apps = Apps::default();
        // 上次向系统取到的通知，以及当时库里的样子、照这个样子取过几次
        let (mut sys, mut was, mut tries): (Vec<Note>, Option<Vec<Row>>, u8) = (vec![], None, 0);
        // 主人清除过、系统却还在返回的：不再显示
        let mut gone: HashSet<u32> = HashSet::new();
        // 系统横幅现在是不是由我们关着；已经确认处理过横幅设置的应用；每条通知读取正文的尝试状态
        let (mut quiet, mut known, mut asked): (bool, HashSet<String>, HashMap<u32, u8>) = (false, HashSet::new(), HashMap::new());
        let mut sq: Option<Option<Sq>> = None;
        let mut cmd = Some(Cmd::Sync);
        loop {
            let mut recheck_banners = false;
            let check = matches!(cmd, Some(Cmd::Check));
            match cmd.take() {
                Some(Cmd::Ask) => {
                    let ok = l.RequestAccessAsync().and_then(|o| o.join()).ok() == Some(UserNotificationListenerAccessStatus::Allowed);
                    if !ok { crate::tasks::launch("ms-settings:privacy-notifications", ""); }
                }
                Some(Cmd::Quiet) => { recheck_banners = true; }
                Some(c @ (Cmd::Remove(_) | Cmd::RemoveMany(_) | Cmd::Clear)) => {
                    let ids: Vec<u32> = match c {
                        Cmd::Remove(id) => vec![id],
                        Cmd::RemoveMany(v) => v,
                        _ => LIST.lock().unwrap().iter().map(|n| n.id).collect(),
                    };
                    gone.extend(&ids);
                    LOCAL.lock().unwrap().retain(|(n, _)| !gone.contains(&n.id));
                    // 主人清掉的更新提醒：记下来，同一个版本不再放回来
                    let ours: Vec<u32> = { let mut h = HELD.lock().unwrap(); let v = h.iter().map(|n| n.id).filter(|id| gone.contains(id)).collect(); h.retain(|n| !gone.contains(&n.id)); v };
                    if !ours.is_empty() { crate::update::dismissed(&ours); }
                    // 界面先更新，不等系统
                    LIST.lock().unwrap().retain(|n| !gone.contains(&n.id));
                    tell();
                    // 逐条移除：ClearNotifications 对非商店程序不可靠
                    let bad: Vec<_> = ids.iter().filter(|id| **id < OURS).filter_map(|id| l.RemoveNotification(*id).err()).collect();
                    if let Some(e) = bad.first() { crate::config::log(&format!("{} 条通知未能从系统中移除: {e}", bad.len())); }
                }
                _ => {}
            }
            // 有的电脑上，向系统取一次通知就会让通知服务写几十 MB 硬盘，写了库又变、又来取，没完没了。
            // 所以先自己只读地看一眼库：通知没变就用上次取到的，不去惊动系统
            let rows = sq.get_or_insert_with(sq_load).as_ref().and_then(|s| toasts(s, now_filetime()));
            let ask = stale(&rows, &was, &sys, tries);
            let ok = if check && !ask { allowed() } else { l.GetAccessStatus().ok() == Some(UserNotificationListenerAccessStatus::Allowed) };
            ALLOWED.store(ok, std::sync::atomic::Ordering::Relaxed);
            // 没有读取权限就显示不了自己的横幅，系统的必须留着
            let own = ok && OWN.load(Relaxed);
            if own != quiet { banners(own); quiet = own; known.clear(); }
            else if recheck_banners && quiet { banners(true); }
            if ok {
                let got = if ask {
                    #[cfg(test)]
                    tests::ASKED.fetch_add(1, Relaxed);
                    l.GetNotificationsAsync(NotificationKinds::Toast).and_then(|o| o.join()).map(|v| v.into_iter().filter_map(|n| read(&n, &mut apps, rows.as_deref().unwrap_or_default())).collect())
                } else { Ok(sys.clone()) };
                if let Ok(mut all) = got {
                    if ask {
                        tries = if rows == was { tries.saturating_add(1) } else { 1 };
                        was = rows;
                        sys = all.clone();
                    }
                    // 头一回发通知的应用：系统刚给它建了设置项，现在才关得了它的横幅；只有确实在注册表里处理过才记入 known，避免键晚写时漏关
                    if quiet && all.iter().any(|n| !n.aumid.is_empty() && !known.contains(&n.aumid)) {
                        banners(true);
                        for n in &all {
                            if !n.aumid.is_empty() && banner_handled(&n.aumid) { known.insert(n.aumid.clone()); }
                        }
                    }
                    apps.ids.retain(|id, _| all.iter().any(|n| n.id == *id));
                    asked.retain(|id, _| all.iter().any(|n| n.id == *id));
                    OPENS.lock().unwrap().retain(|l| all.iter().any(|n| n.id == l.0));
                    LOGOS.lock().unwrap().retain(|l| all.iter().any(|n| n.id == l.0));
                    let new: Vec<u32> = all.iter().map(|n| n.id).filter(|id| payload_pending(&asked, *id)).collect();
                    if !new.is_empty() {
                        if let Some(found) = sq.get_or_insert_with(sq_load).as_ref().and_then(|s| payloads(s, &new)) {
                            let found_ids: Vec<u32> = found.iter().filter(|(_, xml, _)| !xml.is_empty()).map(|(id, _, _)| *id).collect();
                            mark_payload_results(&mut asked, &new, &found_ids);
                            let mut opens = OPENS.lock().unwrap();
                            for (id, xml, tag) in &found {
                                if let Some(act) = open_of_row(xml, tag) {
                                    opens.retain(|l| l.0 != *id);
                                    opens.push((*id, act));
                                }
                            }
                            drop(opens);
                            let mut logos = LOGOS.lock().unwrap();
                            for (id, xml, _) in &found {
                                if xml.is_empty() { continue; }
                                let aumid = all.iter().find(|n| n.id == *id).map(|n| n.aumid.as_str()).unwrap_or("");
                                if let Some((f, round)) = logo_of(xml, aumid) {
                                    logos.retain(|l| l.0 != *id);
                                    logos.push((*id, f, round));
                                }
                            }
                        }
                    }
                    let local_snap: Vec<(Note, bool)> = LOCAL.lock().unwrap().clone();
                    let silent_ids: HashSet<u32> = local_snap.iter().filter(|(_, banner)| !*banner).map(|(n, _)| n.id).collect();
                    all.extend(local_snap.into_iter().map(|(n, _)| n));
                    all.extend(HELD.lock().unwrap().iter().cloned());
                    gone.retain(|id| all.iter().any(|n| n.id == *id));
                    all.retain(|n| !gone.contains(&n.id));
                    all.sort_by_key(|n| -n.time);
                    {
                        // 排着队还没弹的横幅：通知已经不在了（被应用换成新的、被清掉、应用已经切到前台）就不必再弹。
                        // 没有应用标识的是本程序自己的提示，不在系统通知里，留着
                        let mut f = FRESH.lock().unwrap();
                        f.retain(|n| n.aumid.is_empty() || (all.iter().any(|a| a.id == n.id) && !silent_ids.contains(&n.id)));
                        if !first { f.extend(all.iter().filter(|n| !seen.contains(&n.id) && !silent_ids.contains(&n.id) && !crate::update::own_note(n.id)).cloned()); }
                    }
                    // 内容也要比：下载进度之类的通知会原地更新
                    let same = !first && *LIST.lock().unwrap() == all;
                    seen = all.iter().map(|n| n.id).collect();
                    if !faked() { *LIST.lock().unwrap() = all; }
                    first = false;
                    if !same { IDLE.store(0, Relaxed); } else if check { IDLE.fetch_add(1, Relaxed); }
                    if same { match rx.recv() { Ok(c) => { cmd = Some(c); continue } Err(_) => return } }
                }
            } else {
                was = None;
                *LIST.lock().unwrap() = LOCAL.lock().unwrap().iter().map(|(n, _)| n.clone()).chain(HELD.lock().unwrap().iter().cloned()).collect();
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
    fn recent_notes() {
        let n = |id: u32, app: &str, title: &str, time: i64| Note { id, app: app.into(), aumid: app.into(), title: title.into(), body: String::new(), time };
        let ids = |v: Vec<Note>| v.iter().map(|n| n.id).collect::<Vec<_>>();
        let list = vec![n(9, "a", "9", 90), n(4, "b", "4", 40)];
        // 弹过又被系统收走的补上，按时间排；还在列表里的、内容相同的不重复
        assert_eq!(ids(merge(list.clone(), vec![n(9, "a", "9", 90), n(8, "a", "9", 85), n(7, "a", "7", 70)], |_| false)), [9, 7, 4]);
        // 代记的已经看过了；插件的提醒编号都一样，每条都留
        assert_eq!(ids(merge(vec![], vec![n(OURS + 1, "wx", "x", 5), n(PLUG, "p", "1", 3), n(PLUG, "p", "2", 4)], |_| false)), [PLUG, PLUG]);
        assert_eq!(ids(merge(list, vec![], |n| n.aumid == "a")), [4]);
        assert_eq!(ids(merge((0..9).map(|i| n(i, "a", &i.to_string(), i as i64)).collect(), vec![], |_| false)), [8, 7, 6, 5, 4]);
    }

    /// 每秒检查一次，跑 secs 秒，moves 说这一秒库有没有变。返回同步的时刻
    fn paced(secs: u64, useful: bool, moves: impl Fn(u64, &[u64]) -> bool) -> Vec<u64> {
        let (mut p, idle, t0, mut at) = (Pace { want: 0, sent: None, moved: None }, AtomicU32::new(0), Instant::now(), vec![]);
        for s in 0..secs {
            if p.step(moves(s, &at), &idle, t0 + Duration::from_secs(s)) {
                at.push(s);
                if useful { idle.store(0, Relaxed); } else { idle.fetch_add(1, Relaxed); }
            }
        }
        at
    }
    #[test]
    fn sync_slows_down_when_nothing_new() {
        // 变一次：马上同步，下一秒补一次
        assert_eq!(paced(60, false, |s, _| s == 10), [10, 11]);
        // 隔一阵来一条，一直随到随读
        assert_eq!(paced(300, false, |s, _| s % 30 == 0).len(), 20);
        // 通知真的在变（下载进度）：不放慢
        assert_eq!(paced(100, true, |_, _| true).len(), 100);
        // 库不停地写、通知没变：放慢到 30 秒一次
        let v = paced(600, false, |_, _| true);
        assert!(v.len() < 32 && v[v.len() - 1] - v[v.len() - 2] == 30, "{v:?}");
        // 每次同步都引起下一次变化：同样会慢下来，不会自己恢复成每秒一次
        let v = paced(600, false, |s, at| s == 0 || at.last() == Some(&(s - 1)));
        assert!(v.len() < 32 && v[v.len() - 1] - v[v.len() - 2] == 30, "{v:?}");
        // 消停之后又来一条：立即同步
        let v = paced(400, false, |s, _| s < 200 || s == 350);
        assert!(v.ends_with(&[350, 351]), "{v:?}");
    }
    #[test]
    fn app_info_is_read_once() {
        let (mut apps, n) = (Apps::default(), std::cell::Cell::new(0));
        let mut get = |id, time, key: &str, aumid: &str| app_of(&mut apps, id, time, key, || { n.set(n.get() + 1); (aumid.to_uppercase(), aumid.into()) });
        for _ in 0..5 { assert_eq!(get(1, 10, "", "a"), ("A".to_string(), "a".to_string())); }
        assert_eq!(n.get(), 1);
        // 编号被另一条通知用了
        assert_eq!(get(1, 20, "", "b").1, "b");
        assert_eq!(n.get(), 2);
        // 读不到的只试几次；中途读到了就用读到的
        for _ in 0..9 { get(2, 10, "", ""); }
        assert_eq!(n.get(), 2 + APP_TRIES as i32);
        get(3, 10, "", "");
        assert_eq!(get(3, 10, "", "c").1, "c");
        // 同一个应用的下一条不用再读；读不到的不能当成读到了
        let k = n.get();
        for id in 10..20 { assert_eq!(get(id, 10, "d", "d").1, "d"); }
        assert_eq!(n.get(), k + 1);
        get(30, 10, "e", "");
        assert_eq!(get(31, 10, "e", "e").1, "e");
    }
    #[test]
    fn system_is_asked_only_when_changed() {
        let row = |id: u32, v: &str| (id, v.to_string(), "a".to_string());
        let note = |id| Note { id, app: String::new(), aumid: "a".into(), title: String::new(), body: String::new(), time: 0 };
        let one = Some(vec![row(1, "x")]);
        // 头一次、库读不了、被清掉、多了一条、内容更新：要取
        assert!(stale(&one, &None, &[], 0) && stale(&None, &None, &[note(1)], 9) && stale(&Some(vec![]), &one, &[note(1)], 1));
        assert!(stale(&Some(vec![row(1, "x"), row(2, "x")]), &one, &[note(1)], 1) && stale(&Some(vec![row(1, "y")]), &one, &[note(1)], 1));
        // 没变就不取；库里有、接口一直不给的，只多取两次
        assert!(!stale(&one, &one, &[note(1)], 1) && !stale(&Some(vec![]), &Some(vec![]), &[], 1));
        assert!(stale(&one, &one, &[], 1) && stale(&one, &one, &[], 2) && !stale(&one, &one, &[], 3));
    }
    /// 向系统取过几次通知
    pub static ASKED: AtomicU32 = AtomicU32::new(0);
    /// 通知中心里先留几条通知再手动运行：反复同步 8 秒，通知没变就不该再向系统取。期间可以增减通知，看列表跟不跟得上
    #[test]
    #[ignore]
    fn sync_many_times() {
        start(HWND::default());
        std::thread::sleep(Duration::from_millis(500));
        for s in 0..8 {
            poll();
            for _ in 0..10 { std::thread::sleep(Duration::from_millis(100)); send(Cmd::Sync); }
            println!("第 {s} 秒：列表 {} 条，库里 {:?} 条，向系统取过 {} 次", LIST.lock().unwrap().len(), sq_load().and_then(|s| toasts(&s, now_filetime())).map(|v| v.len()), ASKED.load(Relaxed));
        }
        assert!(allowed() && ASKED.load(Relaxed) < 12);
    }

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
        assert_eq!(open_of(x), Some(Open::Protocol("ntqq-notification:open?a=1&b=%E4%BD%A0!".into())));
        // 顺序、引号、空白都不讲究
        assert_eq!(open_of("<toast activationType = 'protocol'\n launch='https://example.com/?q=\"1\"'>"), Some(Open::Protocol("https://example.com/?q=\"1\"".into())));
        // Chrome / Edge / UWP 等带 launch 参数但非协议链接的：交由应用激活器直达对应页面
        assert_eq!(open_of(r#"<toast launch="conversation=7" activationType="foreground"><visual/></toast>"#), Some(Open::Launch("conversation=7".into())));
        assert_eq!(open_of(r#"<toast launch="0|0|Default|https://example.com/"><visual/></toast>"#), Some(Open::Launch("0|0|Default|https://example.com/".into())));
        // background / system 激活和空 launch 不走前台跳转
        assert_eq!(open_of(r#"<toast launch="x" activationType="background"><visual/></toast>"#), None);
        assert_eq!(open_of(r#"<toast launch=""><visual/></toast>"#), None);
        // 没有属性时，不能把后面元素的属性当成自己的
        assert_eq!(open_of(r#"<toast><actions><action launch="https://example.com/" activationType="protocol"/></actions></toast>"#), None);
        assert_eq!(open_of("<tile/>"), None);
        assert_eq!(open_of(r#"<toast launch="https://example.com/" activationType="protocol"#), None);
        // Electron 这类不写 launch 但带 Tag 的通知：回落到 Open::Tag；若已有 launch 则优先 launch
        assert_eq!(open_of_row("<toast><visual/></toast>", "892478e8-6eb9-42b8-9dcd-0edf39a0bad5"), Some(Open::Tag("892478e8-6eb9-42b8-9dcd-0edf39a0bad5".into())));
        assert_eq!(open_of_row("", "892478e8-6eb9-42b8-9dcd-0edf39a0bad5"), Some(Open::Tag("892478e8-6eb9-42b8-9dcd-0edf39a0bad5".into())));
        assert_eq!(open_of_row(r#"<toast launch="0|0|Default|https://example.com/"/>"#, "tag-1"), Some(Open::Launch("0|0|Default|https://example.com/".into())));
        // 含参数分隔符或控制字符的异常 Tag 不放行
        assert_eq!(open_of_row("<toast/>", "a&type=action"), None);
        assert_eq!(open_of_row("<toast/>", "a=b"), None);
        assert_eq!(open_of_row("<toast/>", "a\nb"), None);
        assert_eq!(guid_braced(&GUID::from_u128(0xe1dcfe04_3afb_4274_a2e0_21e8e87c045c)), "{E1DCFE04-3AFB-4274-A2E0-21E8E87C045C}");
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
        assert_eq!(open_of(r#"<toast launch="runas:cmd.exe" activationType="protocol"/>"#), None);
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
        let links: Vec<String> = found.iter().filter_map(|f| match open_of(&f.1)? { Open::Protocol(u) => Some(u), _ => None }).collect();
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

    #[test]
    fn packed_apps() {
        let x = r#"<Package><Applications>
          <Application Id="Desk" Executable="a.exe" EntryPoint="Windows.FullTrustApplication"><Extensions/></Application>
          <Application EntryPoint="Windows.FullTrustApplication" Id="Mail"><desktop:ToastNotificationActivation ToastActivatorCLSID="cf57ab46-9d90-5e9d-b5ec-b13a74e5b68f"/></Application>
          <Application Id="Win32" Executable="b.exe" uap10:RuntimeBehavior="win32App" uap10:TrustLevel="mediumIL"></Application>
          <Application Id="Uwp" Executable="c.exe" EntryPoint="Demo.App"></Application></Applications></Package>"#;
        assert_eq!(packed_of(x, "Desk"), Packed::Plain);
        assert_eq!(packed_of(x, "mail"), Packed::Com(GUID::from_u128(0xcf57ab46_9d90_5e9d_b5ec_b13a74e5b68f)));
        assert_eq!(packed_of(x, "Win32"), Packed::Plain);
        assert_eq!(packed_of(x, "Uwp"), Packed::Args);
        assert_eq!(packed_of(x, "None"), Packed::Plain);
    }
    /// 读本机商店应用的清单，只读不启动。手动运行
    #[test]
    #[ignore]
    fn packed_real() {
        for a in ["Microsoft.WindowsNotepad_8wekyb3d8bbwe!App", "Microsoft.OutlookForWindows_8wekyb3d8bbwe!Microsoft.OutlookforWindows", "Microsoft.XboxGamingOverlay_8wekyb3d8bbwe!App", "No.Such_8wekyb3d8bbwe!App"] {
            println!("{a} {:?}", packed(a));
        }
        assert_eq!(packed("Microsoft.WindowsNotepad_8wekyb3d8bbwe!App"), Packed::Plain);
    }

    #[test]
    fn held_notes_keep_their_time() {
        let n = |id, title: &str, time| Note { id, app: "DeskGlaze".into(), aumid: String::new(), title: title.into(), body: String::new(), time };
        let v = held(&[n(1, "a", 5), n(2, "b", 6)], vec![n(1, "a", 0), n(2, "c", 0), n(3, "d", 0)], 9);
        assert_eq!(v, [n(1, "a", 5), n(2, "c", 9), n(3, "d", 9)]);
        assert!(held(&v, vec![], 9).is_empty());
    }
    #[test]
    fn target_and_local_cleanup() {
        assert_eq!(target("C:\\App\\a.exe"), "C:\\App\\a.exe");
        assert_eq!(target("{6D80}/Nutstore/NutstoreClient.exe"), "shell:AppsFolder\\{6D80}\\Nutstore\\NutstoreClient.exe");
        let exe = "C:\\DeskGlazeTest\\SeenCleanup.exe";
        let sys_aumid = "deskglaze.test.seen";
        let sys_note = Note { id: 42, app: "Demo".into(), aumid: sys_aumid.into(), title: "hi".into(), body: "body".into(), time: 1 };
        let loc_note = Note { id: OURS + 7, app: "Demo".into(), aumid: exe.into(), title: "msg".into(), body: "open".into(), time: 2 };
        assert!(sys_note.is_system() && !sys_note.is_local());
        assert!(loc_note.is_local() && !loc_note.is_system());
        assert!(!Note { id: PLUG, app: "P".into(), aumid: "p".into(), title: String::new(), body: String::new(), time: 0 }.is_local());
        LOCAL.lock().unwrap().push((loc_note.clone(), true));
        FRESH.lock().unwrap().extend([sys_note.clone(), loc_note.clone()]);
        seen("c:\\deskglazetest\\seencleanup.exe");
        assert!(!waiting(exe));
        assert!(!FRESH.lock().unwrap().iter().any(|n| n.aumid.eq_ignore_ascii_case(exe)));
        assert!(FRESH.lock().unwrap().iter().any(|n| n.aumid == sys_aumid));
        opened_match(|n| n.aumid.eq_ignore_ascii_case(sys_aumid));
        assert!(!FRESH.lock().unwrap().iter().any(|n| n.aumid == sys_aumid));
        // 静默代记（应用已有自绘弹窗）：waiting 仍为真，但 banner 标志为假
        local("Demo", exe, false);
        assert!(waiting(exe));
        assert!(LOCAL.lock().unwrap().iter().any(|(n, b)| n.aumid.eq_ignore_ascii_case(exe) && !*b));
        seen(exe);
        assert!(!waiting(exe));
    }

    #[test]
    fn payload_retry_handles_late_wal_and_caps_condensed() {
        let mut asked = HashMap::new();
        assert!(payload_pending(&asked, 10));
        assert!(payload_pending(&asked, 11));
        // 首次只查到 10，11 尚未落盘：10 立刻定型，11 允许重试
        mark_payload_results(&mut asked, &[10, 11], &[10]);
        assert!(!payload_pending(&asked, 10));
        assert!(payload_pending(&asked, 11));
        // 第 2 次补查到 11：立刻定型
        mark_payload_results(&mut asked, &[11], &[11]);
        assert!(!payload_pending(&asked, 11));
        // 确实无 Payload 的历史 condensed 通知：达到上限后停止重复查库
        for _ in 0..PAYLOAD_TRIES {
            assert!(payload_pending(&asked, 12));
            mark_payload_results(&mut asked, &[12], &[]);
        }
        assert!(!payload_pending(&asked, 12));
    }
}
