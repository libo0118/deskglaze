//! 托盘宿主 + ITaskbarList（进度 / 角标）接收端。
//! 应用总是把图标发给第一个 Shell_TrayWnd，我们排在前面抄录一份，再原样转发给 Explorer，
//! 因此本程序退出后所有图标仍在系统任务栏里。独立线程运行，界面卡顿不会拖慢其他应用。
use std::collections::HashMap;
use std::sync::atomic::*;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};
use windows::core::{w, GUID, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[repr(C)]
#[derive(Clone, Copy)]
struct Nid32 {
    cb: u32, hwnd: u32, uid: u32, flags: u32, cbmsg: u32, hicon: u32, tip: [u16; 128], state: u32, state_mask: u32,
    info: [u16; 256], version: u32, info_title: [u16; 64], info_flags: u32, guid: GUID, balloon: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TrayData { sig: u32, msg: u32, nid: Nid32 }

/// 座位：同一程序开了几份（如两个微信）时，图标的程序、编号、提示文字都一样，只能按先后排号来区分
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Seat {
    /// 同一程序里的第几个，从 1 起
    pub n: u8,
    pub pid: u32,
    /// 进程的启动时间，和 pid 一起才认得准是哪个进程
    pub start: u64,
    /// 新排号的时间；对号入座的没有
    pub born: Option<Instant>,
}

/// 排过号、还没重新登记的图标。本程序或 Explorer 重启后，各应用重新登记的先后不定，靠它坐回原位
#[derive(Clone, Debug, PartialEq)]
struct Kept { key: String, uid: u32, guid: Option<GUID>, seat: Seat }
static KEPT: Mutex<Vec<Kept>> = Mutex::new(Vec::new());
/// 座位有变化，等界面线程存盘
static SEATED: AtomicBool = AtomicBool::new(false);
/// 这么短的时间里先后登记的，算是同时
const BURST: Duration = Duration::from_secs(10);

#[derive(Clone, Default)]
pub struct Icon {
    pub hwnd: isize,
    pub uid: u32,
    pub guid: Option<GUID>,
    pub cbmsg: u32,
    pub version: u32,
    pub tip: String,
    pub hidden: bool,
    /// 主人在 Windows 设置里选择了「始终显示」
    pub promoted: bool,
    pub px: Option<(u32, Vec<u8>)>,
    /// 图像版本号，0 表示还没有收到过图像
    pub rev: u64,
    pub exe: String,
    pub aumid: String,
    pub rect: RECT,
    /// 图像被应用清空了（闪烁时的「灭」）
    pub blank: bool,
    /// 最近一次「灭」的时间和连续次数
    pub blink: Option<(Instant, u32)>,
    pub seat: Seat,
}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Task { pub progress: u32, pub state: u32, pub overlay: bool }

pub static ICONS: LazyLock<Mutex<Vec<Icon>>> = LazyLock::new(Default::default);
pub static TASKS: LazyLock<Mutex<HashMap<isize, Task>>> = LazyLock::new(Default::default);
static OWN: AtomicIsize = AtomicIsize::new(0);
static BAND: AtomicIsize = AtomicIsize::new(0);
static UI: AtomicIsize = AtomicIsize::new(0);
static REV: AtomicU64 = AtomicU64::new(1);
static DIRECT: AtomicUsize = AtomicUsize::new(0);
/// 剩余的快速复位次数：Explorer 切换状态后会短暂抢回第一位
static BOOST: AtomicUsize = AtomicUsize::new(0);
const WM_BOOST: u32 = WM_APP + 9;
const WM_RESYNC: u32 = WM_APP + 10;
static SELF_CAST: Mutex<Option<Instant>> = Mutex::new(None);

/// 图标列表的副本，绘制时用；known 为真的图标不带像素
pub fn snap(known: impl Fn(u64) -> bool) -> Vec<Icon> {
    ICONS.lock().unwrap().iter().map(|i| Icon {
        hwnd: i.hwnd, uid: i.uid, guid: i.guid, cbmsg: i.cbmsg, version: i.version, tip: i.tip.clone(), hidden: i.hidden, promoted: i.promoted,
        px: if known(i.rev) { None } else { i.px.clone() }, rev: i.rev, exe: i.exe.clone(), aumid: i.aumid.clone(), rect: i.rect, blank: i.blank, blink: i.blink, seat: i.seat,
    }).collect()
}
/// 托盘图标是否对应某个 Dock 固定项（按完整 exe 路径或打包应用 AUMID 精确匹配，排除浏览器 PWA）
pub fn matches_key(key: &str, exe: &str, aumid: &str) -> bool {
    if key.is_empty() || key.contains('|') { return false; }
    (!exe.is_empty() && exe.eq_ignore_ascii_case(key))
        || (aumid.contains('!') && aumid.eq_ignore_ascii_case(key))
}
fn active_icon(i: &Icon, alive: bool) -> bool {
    alive
        && !i.exe.is_empty()
        && i.rev != 0
        && (!i.hidden || i.blink.is_some_and(|(t, _)| t.elapsed().as_secs() < 5))
        && !i.exe.to_ascii_lowercase().ends_with("\\explorer.exe")
}
fn active(i: &Icon) -> bool {
    active_icon(i, unsafe { IsWindow(Some(HWND(i.hwnd as _))) }.as_bool())
}
/// 当前存活的托盘图标 (exe, aumid)，供 Dock 同步缩进托盘的应用状态
pub fn live_entries() -> Vec<(String, String)> {
    ICONS.lock().unwrap().iter().filter(|i| active(i)).map(|i| (i.exe.clone(), i.aumid.clone())).collect()
}
/// 查找可单击唤醒的托盘图标 (hwnd, uid)；缺少回调消息的图标不返回，让调用方退回正常启动
pub fn target_for(key: &str) -> Option<(isize, u32)> {
    ICONS.lock().unwrap().iter()
        .find(|i| active(i) && i.cbmsg != 0 && matches_key(key, &i.exe, &i.aumid))
        .map(|i| (i.hwnd, i.uid))
}
/// 写回绘制后的位置
pub fn set_rects(v: &[Icon]) {
    for i in ICONS.lock().unwrap().iter_mut() {
        if let Some(n) = v.iter().find(|n| (n.hwnd, n.uid, n.guid) == (i.hwnd, i.uid, i.guid)) { i.rect = n.rect; }
    }
}
/// 按程序名（如 agentspeed.exe）查找托盘图标，可选临时覆盖其屏幕坐标以引导原生弹窗贴近插件
pub fn find_by_exe(exe: &str, rect: Option<RECT>) -> Option<(isize, u32)> {
    let mut l = ICONS.lock().unwrap();
    let i = l.iter_mut().find(|i| i.key().eq_ignore_ascii_case(exe))?;
    if let Some(r) = rect { i.rect = r; }
    Some((i.hwnd, i.uid))
}
/// 查找某个应用在托盘中的全部可见驻留图标（支持微信/飞书多开），按 seat.n 排序返回 (hwnd, uid, label)
pub fn find_all_for_app(exe_or_target: &str) -> Vec<(isize, u32, String)> {
    let base = exe_or_target.rsplit(['\\', '/']).next().unwrap_or("").trim();
    if exe_or_target.trim().is_empty() && base.is_empty() { return vec![]; }
    let l = ICONS.lock().unwrap();
    let mut hits: Vec<&Icon> = l.iter().filter(|i| {
        !i.hidden && (
            (!i.exe.is_empty() && i.exe.eq_ignore_ascii_case(exe_or_target))
            || (!base.is_empty() && i.key().eq_ignore_ascii_case(base))
        )
    }).collect();
    hits.sort_by_key(|i| (i.seat.n, i.seat.start));
    let multi = hits.len() > 1;
    hits.into_iter().map(|i| {
        let lbl = if multi { format!("{}（{}）", i.name(), i.seat.n.max(1)) } else { i.name() };
        (i.hwnd, i.uid, lbl)
    }).collect()
}
pub fn has_for_app(exe_or_target: &str) -> bool {
    let base = exe_or_target.rsplit(['\\', '/']).next().unwrap_or("").trim();
    if exe_or_target.trim().is_empty() && base.is_empty() { return false; }
    let l = ICONS.lock().unwrap();
    l.iter().any(|i| {
        !i.hidden && (
            (!i.exe.is_empty() && i.exe.eq_ignore_ascii_case(exe_or_target))
            || (!base.is_empty() && i.key().eq_ignore_ascii_case(base))
        )
    })
}

/// Explorer 没有回应时暂停转发。所有应用的托盘调用都排队经过这里，逐条等它超时会让整个桌面卡住
struct Gate { until: Option<Instant>, missed: bool }
static GATE: Mutex<Gate> = Mutex::new(Gate { until: None, missed: false });
const WAIT: u32 = 500;
const PAUSE: Duration = Duration::from_secs(5);
impl Gate {
    fn open(&mut self, now: Instant) -> bool {
        let ok = self.until.is_none_or(|t| now >= t);
        self.missed |= !ok;
        ok
    }
    /// 返回 true 表示刚恢复且漏发过消息，需要请应用重新登记图标
    fn done(&mut self, ok: bool, now: Instant) -> bool {
        if !ok { (self.until, self.missed) = (Some(now + PAUSE), true); return false; }
        self.until = None;
        std::mem::take(&mut self.missed)
    }
}

fn own() -> HWND { HWND(OWN.load(Ordering::SeqCst) as _) }
fn created() -> u32 { static M: std::sync::OnceLock<u32> = std::sync::OnceLock::new(); *M.get_or_init(|| unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) }) }
/// 界面上看得见的内容的摘要：图标的个数、顺序、图像、提示、显隐。应用反复发来一模一样的「更新」时用它判断不必重画
fn face() -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for i in ICONS.lock().unwrap().iter() { (i.hwnd, i.uid, i.rev, i.hidden, i.blank, i.promoted, &i.tip, &i.exe).hash(&mut h); }
    h.finish()
}
fn tell_ui(what: usize) {
    unsafe { let _ = PostMessageW(Some(HWND(UI.load(Ordering::Relaxed) as _)), crate::WM_NOTE, WPARAM(what), LPARAM(0)); }
}

const KEEP: SET_WINDOW_POS_FLAGS = SET_WINDOW_POS_FLAGS(SWP_NOMOVE.0 | SWP_NOSIZE.0 | SWP_NOACTIVATE.0);

/// 临时让位，使 f 中的 AppBar 调用直达 Explorer（转发的 ABM_SETPOS 不生效）
pub fn direct<R>(f: impl FnOnce() -> R) -> R {
    let o = own();
    if o.0.is_null() { return f(); }
    DIRECT.fetch_add(1, Ordering::SeqCst);
    unsafe {
        let _ = SetWindowPos(o, Some(HWND_NOTOPMOST), 0, 0, 0, 0, KEEP);
        let _ = SetWindowPos(o, Some(HWND_BOTTOM), 0, 0, 0, 0, KEEP);
    }
    let r = f();
    if DIRECT.fetch_sub(1, Ordering::SeqCst) == 1 {
        raise();
        unsafe { let _ = PostMessageW(Some(o), WM_BOOST, WPARAM(0), LPARAM(0)); }
    }
    r
}

fn raise() {
    let o = own();
    if o.0.is_null() || DIRECT.load(Ordering::SeqCst) > 0 { return; }
    unsafe {
        if FindWindowW(w!("Shell_TrayWnd"), None).unwrap_or_default() != o {
            let _ = SetWindowPos(o, Some(HWND_TOPMOST), 0, 0, 0, 0, KEEP);
        }
    }
}

fn broadcast() {
    *SELF_CAST.lock().unwrap() = Some(Instant::now());
    unsafe { let _ = SendNotifyMessageW(HWND_BROADCAST, created(), WPARAM(0), LPARAM(0)); }
}
/// 位置稳定后再请所有应用登记一次
static AGAIN: AtomicBool = AtomicBool::new(false);
/// 请所有应用登记图标：马上请一次，让图标尽快出现；等位置稳定了再请一次，补上漏掉的。
/// 启动和 Explorer 重启后的头一两秒，Explorer 会反复抢回第一位，这期间应用发的消息直接到了它那里：
/// 漏掉登记就没有图标，漏掉协议版本就弹不出右键菜单
fn gather(h: HWND) {
    AGAIN.store(true, Ordering::Relaxed);
    unsafe { let _ = PostMessageW(Some(h), WM_BOOST, WPARAM(0), LPARAM(0)); }
    broadcast();
}
/// 单独请一个应用重新登记。同一个窗口短时间内只请一次，免得它每次都只来「更新」时没完没了
fn ask(h: isize) {
    static LAST: Mutex<Option<(isize, Instant)>> = Mutex::new(None);
    {
        let mut l = LAST.lock().unwrap();
        if l.is_some_and(|(w, t)| w == h && t.elapsed() < BURST) { return; }
        *l = Some((h, Instant::now()));
    }
    unsafe { let _ = SendNotifyMessageW(HWND(h as _), created(), WPARAM(0), LPARAM(0)); }
}

pub fn start(ui: HWND) {
    UI.store(ui.0 as isize, Ordering::Relaxed);
    if !own().0.is_null() { return; }
    std::thread::Builder::new().stack_size(256 * 1024).spawn(|| unsafe { host() }).ok();
}

unsafe fn host() {
    let Some(ex) = crate::taskbar::explorer_tray() else { return };
    load_seats();
    let hi: HINSTANCE = GetModuleHandleW(None).unwrap().into();
    RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(tray_proc), hInstance: hi, lpszClassName: w!("Shell_TrayWnd"), ..Default::default() });
    RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(band_proc), hInstance: hi, lpszClassName: w!("DeskGlazeBand"), ..Default::default() });
    let mut r = RECT::default();
    let _ = GetWindowRect(ex, &mut r);
    let Ok(h) = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST, w!("Shell_TrayWnd"), PCWSTR::null(), WS_POPUP,
        r.left, r.top, r.right - r.left, r.bottom - r.top, None, None, Some(hi), None) else { return };
    if let Ok(b) = CreateWindowExW(WINDOW_EX_STYLE(0), w!("DeskGlazeBand"), PCWSTR::null(), WS_POPUP, 0, 0, 0, 0, None, None, Some(hi), None) {
        for m in WM_USER..WM_USER + 100 { let _ = ChangeWindowMessageFilterEx(b, m, MSGFLT_ALLOW, None); }
        BAND.store(b.0 as isize, Ordering::SeqCst);
        // ITaskbarList 通过托盘窗口上的这个属性找到接收者
        let _ = SetPropW(h, w!("TaskbandHWND"), Some(HANDLE(b.0)));
    }
    let _ = ChangeWindowMessageFilterEx(h, WM_COPYDATA, MSGFLT_ALLOW, None);
    OWN.store(h.0 as isize, Ordering::SeqCst);
    raise();
    let hook = SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, None, Some(on_fg), 0, 0, WINEVENT_OUTOFCONTEXT);
    gather(h);
    let mut m = MSG::default();
    while GetMessageW(&mut m, None, 0, 0).as_bool() { DispatchMessageW(&m); }
    let _ = UnhookWinEvent(hook);
}

pub fn stop() {
    let o = own();
    if !o.0.is_null() {
        unsafe { SendMessageTimeoutW(o, WM_CLOSE, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, 1000, None); }
        ICONS.lock().unwrap().clear();
        TASKS.lock().unwrap().clear();
    }
}

unsafe extern "system" fn on_fg(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) { raise() }

fn wstr(s: &[u16]) -> String {
    let n = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..n]).trim().to_string()
}

/// Windows「任务栏角溢出」设置：HKCU\Control Panel\NotifyIconSettings\*\IsPromoted
fn promoted(exe: &str, uid: u32) -> bool {
    use windows::core::PWSTR;
    use windows::Win32::System::Registry::*;
    if exe.is_empty() { return false; }
    let exe = exe.to_lowercase();
    let mut root = HKEY::default();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, w!("Control Panel\\NotifyIconSettings"), None, KEY_READ, &mut root) }.is_err() { return false; }
    let mut hit = false;
    for i in 0..2000 {
        let mut name = [0u16; 64];
        let mut n = name.len() as u32;
        if unsafe { RegEnumKeyExW(root, i, Some(PWSTR(name.as_mut_ptr())), &mut n, None, None, None, None) }.is_err() { break; }
        let k = PCWSTR(name.as_ptr());
        let mut path = [0u16; 520];
        let mut c = size_of_val(&path) as u32;
        if unsafe { RegGetValueW(root, k, w!("ExecutablePath"), RRF_RT_REG_SZ, None, Some(path.as_mut_ptr() as _), Some(&mut c)) }.is_err() { continue; }
        if !same_exe(&wstr(&path).to_lowercase(), &exe) { continue; }
        let dw = |v: PCWSTR| {
            let (mut x, mut c) = (0u32, 4u32);
            unsafe { RegGetValueW(root, k, v, RRF_RT_REG_DWORD, None, Some(&mut x as *mut _ as _), Some(&mut c)) }.is_ok().then_some(x)
        };
        if dw(w!("IsPromoted")) != Some(1) { continue; }
        // 同一程序有多个图标时按编号区分；编号每次启动都变的程序没有精确项，退回按程序匹配
        hit = true;
        if dw(w!("UID")) == Some(uid) { break; }
    }
    unsafe { let _ = RegCloseKey(root); }
    hit
}
/// 系统可能把路径记成 {已知文件夹GUID}\相对路径（均已小写）
fn same_exe(saved: &str, exe: &str) -> bool {
    match saved.strip_prefix('{').and_then(|s| s.split_once('}')) { Some((_, rest)) => rest.len() > 1 && exe.ends_with(rest), None => saved == exe }
}

impl Kept {
    fn of(i: &Icon) -> Kept { Kept { key: i.key(), uid: i.uid, guid: i.guid, seat: i.seat } }
    /// 是不是同一个进程的同一个图标
    fn fits(&self, i: &Icon) -> bool { self.key == i.key() && (self.uid, self.guid, self.seat.pid, self.seat.start) == (i.uid, i.guid, i.seat.pid, i.seat.start) }
}
fn seats_file() -> std::path::PathBuf { crate::config::dir().join("tray.state") }
/// 每行：程序|图标编号|GUID|pid|启动时间|座位号。只有一个图标的程序不用记
fn seats_text(v: &[Kept]) -> String {
    v.iter().filter(|k| k.seat.n > 1 || v.iter().filter(|x| x.key == k.key).count() > 1)
        .map(|k| format!("{}|{}|{}|{}|{}|{}\n", k.key, k.uid, k.guid.map_or(0, |g| g.to_u128()), k.seat.pid, k.seat.start, k.seat.n)).collect()
}
fn seats_from(s: &str) -> Vec<Kept> {
    s.lines().filter_map(|l| {
        let mut p = l.split('|');
        let key = p.next()?.to_string();
        let mut num = || p.next()?.trim().parse::<u128>().ok();
        let (uid, guid, pid, start, n) = (num()? as u32, num()?, num()? as u32, num()? as u64, num()? as u8);
        (n > 0).then(|| Kept { key, uid, guid: (guid != 0).then(|| GUID::from_u128(guid)), seat: Seat { n, pid, start, born: None } })
    }).collect()
}
/// 读回上次的座位，在应用重新登记之前
pub fn load_seats() { *KEPT.lock().unwrap() = seats_from(&std::fs::read_to_string(seats_file()).unwrap_or_default()); }
/// 座位有变化就存盘。写文件可能会卡，不能放在托盘线程，由界面线程调用
pub fn save_seats() {
    if !SEATED.swap(false, Ordering::Relaxed) { return; }
    let mut v: Vec<Kept> = ICONS.lock().unwrap().iter().map(Kept::of).collect();
    v.extend(KEPT.lock().unwrap().iter().cloned());
    let (t, f) = (seats_text(&v), seats_file());
    if std::fs::read_to_string(&f).unwrap_or_default() != t { let _ = std::fs::write(f, t); }
}
/// 新图标入座，返回它在列表里的位置。认得的坐回原位，不认得的补最小的空号，已经坐下的不动；
/// 只有几乎同时登记的几个例外：它们到来的先后是偶然的，按程序启动的先后排
fn sit(l: &mut Vec<Icon>, mut x: Icon, kept: &mut Vec<Kept>, now: Instant) -> usize {
    let key = x.key();
    if let Some(k) = kept.iter().position(|k| k.fits(&x)) { x.seat.n = kept.remove(k).seat.n; } else {
        let used: Vec<u8> = l.iter().filter(|i| i.key() == key).map(|i| i.seat.n).chain(kept.iter().filter(|k| k.key == key).map(|k| k.seat.n)).collect();
        let free = (1..u8::MAX).find(|n| !used.contains(n)).unwrap_or(u8::MAX);
        x.seat.born = Some(now);
        let mut late: Vec<&mut Icon> = l.iter_mut().filter(|i| i.key() == key && i.seat.start > x.seat.start && i.seat.born.is_some_and(|t| now.duration_since(t) < BURST)).collect();
        late.sort_by_key(|i| i.seat.start);
        let mut n: Vec<u8> = late.iter().map(|i| i.seat.n).chain([free]).collect();
        n.sort();
        x.seat.n = n[0];
        for (i, n) in late.into_iter().zip(&n[1..]) { i.seat.n = *n; }
    }
    // 同一程序的几个按座位号排先后，谁重启过都不会颠倒
    let at = l.iter().position(|i| i.key() == key && i.seat.n > x.seat.n).unwrap_or(l.len());
    l.insert(at, x);
    at
}
/// 这个程序是不是有几个图标
pub fn twin(i: &Icon, all: &[Icon]) -> bool { let k = i.key(); all.iter().filter(|x| crate::bar::shown(x) && x.key() == k).count() > 1 }
/// 显示用的名字；同一程序有几个图标时带上编号，好分清是哪一个
pub fn label(i: &Icon, all: &[Icon]) -> String { if twin(i, all) { format!("{}（{}）", i.name(), i.seat.n) } else { i.name() } }

impl Icon {
    /// 记住主人的选择用：程序文件名；读不到程序路径时用图标编号
    pub fn key(&self) -> String { match self.exe.rsplit('\\').next() { Some(n) if !n.is_empty() => n.to_lowercase(), _ => format!("#{}", self.uid) } }
    /// 单独指定这一个图标用的键。文件名里不会有冒号，不会和别的程序混淆
    pub fn own(&self) -> String { format!("{}:{}", self.key(), self.seat.n) }
    pub fn name(&self) -> String {
        let t = self.tip.lines().next().unwrap_or("").trim();
        if t.is_empty() { let k = self.exe.rsplit('\\').next().unwrap_or(""); if k.is_empty() { t!("tray.unnamed").into() } else { k.trim_end_matches(".exe").trim_end_matches(".EXE").into() } } else { t.into() }
    }
}
/// 分成直接显示的和收进「更多」的：主人指定过的照办，其余自动
pub fn split(want: &[Option<bool>], promoted: &[bool], max: usize) -> (Vec<usize>, Vec<usize>) {
    let left: Vec<usize> = (0..want.len()).filter(|&i| want[i] != Some(false)).collect();
    let (v, _) = pick(&left.iter().map(|&i| want[i] == Some(true) || promoted[i]).collect::<Vec<_>>(), max);
    let show: Vec<usize> = v.into_iter().map(|k| left[k]).collect();
    let rest = (0..want.len()).filter(|i| !show.contains(i)).collect();
    (show, rest)
}

/// 决定哪些图标直接显示：超出上限时「始终显示」的优先，其余收进「更多」。返回 (按原顺序的下标, 是否有溢出)
pub fn pick(promoted: &[bool], max: usize) -> (Vec<usize>, bool) {
    if promoted.len() <= max { return ((0..promoted.len()).collect(), false); }
    let mut room = max.saturating_sub(1).saturating_sub(promoted.iter().filter(|p| **p).count());
    let v: Vec<usize> = (0..promoted.len()).filter(|&i| promoted[i] || { let ok = room > 0; room = room.saturating_sub(1); ok }).collect();
    let more = v.len() < promoted.len();
    (v, more)
}

/// 顶栏在屏幕上的位置和贴着的边，应用问「任务栏在哪」时用它回答；没有顶栏时为空
pub static BAR: Mutex<Option<(RECT, u32)>> = Mutex::new(None);

/// 图标开始闪烁的程序，由界面线程取走
pub static ALERT: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// 又「灭」了一次。短时间内连着两次才算闪烁，一轮闪烁只报一次
fn blink(b: &mut Option<(Instant, u32)>, now: Instant) -> bool {
    let n = match *b { Some((t, n)) if now.duration_since(t) < Duration::from_secs(3) => n + 1, _ => 1 };
    *b = Some((now, n));
    n == 2
}

/// 收下图标消息；返回我们这里是否办成了
fn record(d: &TrayData) -> bool {
    let n = &d.nid;
    let hwnd = n.hwnd as i32 as isize;
    let guid = (n.flags & 0x20 != 0).then_some(n.guid);
    let uid = n.uid;
    let same = move |i: &Icon| match guid { Some(g) => i.guid == Some(g), None => i.hwnd == hwnd && i.uid == uid };
    // 查进程和注册表较慢，不能占着锁
    let fresh = d.msg < 2 && !ICONS.lock().unwrap().iter().any(same);
    let mut new = Icon { hwnd, uid, guid, ..Default::default() };
    if fresh {
        let pid = crate::taskbar::pid_of(HWND(hwnd as _));
        new.exe = crate::tasks::exe_of(pid).unwrap_or_default();
        new.aumid = crate::tasks::process_aumid(pid).unwrap_or_default();
        new.promoted = promoted(&new.exe, uid);
        (new.seat.pid, new.seat.start) = (pid, crate::tasks::start_of(pid));
        // 已经退出的程序不再占座
        KEPT.lock().unwrap().retain(|k| k.seat.start != 0 && crate::tasks::start_of(k.seat.pid) == k.seat.start);
    }
    let live = |i: &Icon| unsafe { IsWindow(Some(HWND(i.hwnd as _))) }.as_bool();
    let mut l = ICONS.lock().unwrap();
    match d.msg {
        0 | 1 => {
            let k = match l.iter().position(same) {
                Some(k) => k,
                None => {
                    // 按 NIF_GUID 更新但未带有效窗口句柄且此前未登记：不要插入无效空句柄项
                    if hwnd == 0 { return false; }
                    // 没打招呼就退出的先清掉，座位才空得出来
                    l.retain(live);
                    SEATED.store(true, Ordering::Relaxed);
                    sit(&mut l, new, &mut KEPT.lock().unwrap(), Instant::now())
                }
            };
            let i = &mut l[k];
            // H.NotifyIcon / WinUI 3 等基于 NIF_GUID 的应用在 NIM_MODIFY 时常传 hWnd = 0，不能覆盖已登记的有效句柄
            if hwnd != 0 { i.hwnd = hwnd; }
            if let Some(g) = guid { i.guid = Some(g); }
            let lit = !i.hidden && !i.blank;
            if n.flags & 1 != 0 { i.cbmsg = n.cbmsg; }
            if n.flags & 2 != 0 {
                // 必须立即拷贝像素，应用返回后可能销毁句柄
                // 图标句柄为空是要求清空：微信这类应用靠「有图、没图」来回切换来闪烁
                let px = if n.hicon == 0 { (i.rev != 0).then(|| (16, vec![0; 16 * 16 * 4])) } else { crate::gfx::hicon_pixels(HICON(n.hicon as i32 as isize as _)) };
                if let Some(p) = px {
                    i.blank = p.1.iter().all(|b| *b == 0);
                    if i.px.as_ref() != Some(&p) {
                        i.px = Some(p);
                        i.rev = REV.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            if n.flags & 4 != 0 { i.tip = wstr(&n.tip); }
            if n.flags & 8 != 0 && n.state_mask & 1 != 0 { i.hidden = n.state & 1 != 0; }
            if lit && i.rev != 0 && (i.hidden || i.blank) && blink(&mut i.blink, Instant::now()) { ALERT.lock().unwrap().push(i.exe.clone()); }
        }
        2 => l.retain(|i| !same(i)),
        4 => match l.iter_mut().find(|i| same(i)) { Some(i) => i.version = n.version, None => return false },
        _ => return false,
    }
    l.retain(live);
    drop(l);
    // 没登记过却来「更新」：它登记时我们没收到，图标画得出来，点击却不知道发给谁
    if fresh && d.msg == 1 && hwnd != 0 { ask(hwnd); }
    // 重新登记时 Explorer 里已经有这个图标，会回答「失败」；照搬的话应用就不再声明协议版本，
    // 我们会按旧协议发消息，微信、飞书这类只认新协议的应用便收不到右键；
    // 已登记图标的 NIM_MODIFY（如 H.NotifyIcon 在创建后按 GUID 取消 NIS_HIDDEN）同样应报告成功
    matches!(d.msg, 0 | 4) || (d.msg == 1 && !fresh)
}

/// 自检用：替某个窗口登记图标，和真的收到它的消息一样处理
#[cfg(feature = "shot")]
pub fn enlist(hwnd: isize, tip: &str) {
    let mut d: TrayData = unsafe { std::mem::zeroed() };
    (d.nid.hwnd, d.nid.flags, d.nid.hicon) = (hwnd as u32, 2 | 4, unsafe { LoadIconW(None, IDI_APPLICATION) }.map_or(0, |i| i.0 as isize as u32));
    for (a, b) in d.nid.tip.iter_mut().zip(tip.encode_utf16()) { *a = b; }
    record(&d);
}

unsafe fn forward(to: Option<HWND>, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let Some(to) = to else { return LRESULT(0) };
    if m != WM_COPYDATA && !InSendMessage().as_bool() {
        let _ = PostMessageW(Some(to), m, w, l);
        return LRESULT(0);
    }
    if !GATE.lock().unwrap().open(Instant::now()) { return LRESULT(0); }
    let mut r = 0usize;
    // 等待期间会重入本窗口过程，不能占着 GATE
    let ok = SendMessageTimeoutW(to, m, w, l, SMTO_ABORTIFHUNG, WAIT, Some(&mut r)).0 != 0;
    // 目标窗口已不存在（Explorer 重启）不算没回应
    let ok = ok || !IsWindow(Some(to)).as_bool();
    if GATE.lock().unwrap().done(ok, Instant::now()) { let _ = PostMessageW(Some(own()), WM_RESYNC, WPARAM(0), LPARAM(0)); }
    LRESULT(r as isize)
}

/// Shell_NotifyIconGetRect 分两次问：第一次要左上角，第二次要宽和高（不是右下角）
fn corner(r: RECT, what: u32) -> isize {
    let (x, y) = if what == 1 { (r.left, r.top) } else { (r.right - r.left, r.bottom - r.top) };
    ((x & 0xFFFF) | (y << 16)) as isize
}
/// 应用问任务栏位置（ABM_GETTASKBARPOS）：Explorer 答的是已隐藏的那条，改成我们的顶栏。
/// 结果放在调用方给的共享内存里：前 40 字节是 APPBARDATA，边在 12，矩形在 16
unsafe fn place_bar(b: &[u8]) {
    let u = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
    if u(40) != windows::Win32::UI::Shell::ABM_GETTASKBARPOS { return; }
    let Some((r, edge)) = *BAR.lock().unwrap() else { return };
    let p = windows::Win32::UI::Shell::SHLockShared(HANDLE((u(48) as u64 | (u(52) as u64) << 32) as _), u(56)) as *mut u8;
    if p.is_null() { return; }
    (p.add(12) as *mut u32).write_unaligned(edge);
    (p.add(16) as *mut RECT).write_unaligned(r);
    let _ = windows::Win32::UI::Shell::SHUnlockShared(p as _);
}

unsafe extern "system" fn tray_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_COPYDATA if l.0 != 0 => {
            let c = &*(l.0 as *const COPYDATASTRUCT);
            let (mut noted, mut fine) = (false, false);
            if c.dwData == 1 && c.cbData >= 32 && !c.lpData.is_null() {
                let mut d: TrayData = std::mem::zeroed();
                let n = (c.cbData as usize).min(size_of::<TrayData>());
                std::ptr::copy_nonoverlapping(c.lpData as *const u8, &mut d as *mut _ as *mut u8, n);
                if d.sig == 0x3475_3423 {
                    let was = face();
                    fine = record(&d);
                    // 有要保存的座位、要提醒的闪烁，或者看得见的内容变了，才叫界面重画
                    if SEATED.load(Ordering::Relaxed) || !ALERT.lock().unwrap().is_empty() || face() != was { tell_ui(crate::NOTE_TRAY); }
                    noted = true;
                }
            } else if c.dwData == 3 && c.cbData >= 40 && !c.lpData.is_null() {
                // Shell_NotifyIconGetRect：回答我们画的位置，应用的弹窗才会出现在顶栏旁
                let b = std::slice::from_raw_parts(c.lpData as *const u8, c.cbData as usize);
                let u = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
                let (what, hw, uid) = (u(4), u(16) as i32 as isize, u(20));
                let id = GUID { data1: u(24), data2: u(28) as u16, data3: (u(28) >> 16) as u16, data4: b[32..40].try_into().unwrap() };
                let same = |i: &&Icon| if id != GUID::zeroed() { i.guid == Some(id) } else { i.hwnd == hw && i.uid == uid };
                let r = ICONS.lock().unwrap().iter().find(|i| i.rect.right > 0 && same(i)).map(|i| i.rect);
                if let Some(r) = r { return LRESULT(corner(r, what)); }
            }
            let r = forward(crate::taskbar::explorer_tray(), m, w, l);
            if c.dwData == 0 && c.cbData == 64 && !c.lpData.is_null() { place_bar(std::slice::from_raw_parts(c.lpData as *const u8, 64)); }
            // Explorer 没回应时我们已经收下图标，报告成功，免得应用反复重试
            if noted && r.0 == 0 && (fine || GATE.lock().unwrap().until.is_some()) { LRESULT(1) } else { r }
        }
        WM_RESYNC => {
            let due = SELF_CAST.lock().unwrap().is_none_or(|t| t.elapsed().as_secs() >= 30);
            if due { broadcast(); }
            LRESULT(0)
        }
        WM_BOOST => {
            BOOST.store(50, Ordering::Relaxed);
            SetTimer(Some(h), 1, 60, None);
            LRESULT(0)
        }
        WM_TIMER => {
            raise();
            let b = BOOST.load(Ordering::Relaxed);
            if b > 0 {
                BOOST.store(b - 1, Ordering::Relaxed);
                if b == 1 {
                    SetTimer(Some(h), 1, 2500, None);
                    if AGAIN.swap(false, Ordering::Relaxed) { broadcast(); }
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = RemovePropW(h, w!("TaskbandHWND"));
            let _ = DestroyWindow(HWND(BAND.swap(0, Ordering::SeqCst) as _));
            let _ = DestroyWindow(h);
            LRESULT(0)
        }
        WM_DESTROY => { OWN.store(0, Ordering::SeqCst); PostQuitMessage(0); LRESULT(0) }
        _ if m == created() => {
            let mine = SELF_CAST.lock().unwrap().is_some_and(|t| t.elapsed().as_millis() < 3000);
            if !mine {
                // Explorer 重启了：重新占位并重新收集，座位给它们留着
                let old = std::mem::take(&mut *ICONS.lock().unwrap());
                KEPT.lock().unwrap().extend(old.iter().map(Kept::of));
                raise();
                gather(h);
                tell_ui(crate::NOTE_EXPLORER);
            }
            LRESULT(0)
        }
        WM_COMMAND => forward(crate::taskbar::explorer_tray(), m, w, l),
        _ if (WM_USER..0x8000).contains(&m) => forward(crate::taskbar::explorer_tray(), m, w, l),
        _ => DefWindowProcW(h, m, w, l),
    }
}

unsafe extern "system" fn band_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if !(WM_USER..0x8000).contains(&m) { return DefWindowProcW(h, m, w, l); }
    let (hw, v) = (w.0 as isize, l.0);
    let mut hit = true;
    {
        let mut t = TASKS.lock().unwrap();
        match m - WM_USER {
            64 => { let e = t.entry(hw).or_default(); e.progress = v as u32; if e.state == 0 { e.state = 2; } }
            65 => t.entry(hw).or_default().state = v as u32,
            79 => t.entry(hw).or_default().overlay = v != 0,
            _ => hit = false,
        }
        if hit && t.len() > 64 { t.retain(|k, _| IsWindow(Some(HWND(*k as _))).as_bool()); }
    }
    if hit { tell_ui(crate::NOTE_TASKS); }
    let ex = crate::taskbar::explorer_tray().map(|t| HWND(GetPropW(t, w!("TaskbandHWND")).0)).filter(|b| !b.0.is_null() && b.0 != h.0);
    forward(ex, m, w, l)
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Phase { Down, Up, Dbl }
const NIN_SELECT: u32 = WM_USER;
/// 一次动作对应的消息。按下和松开必须跟着真实鼠标分开发：
/// 提前发「松开」，应用的菜单会在按键还没抬起时弹出，随后真正的松开又把它关掉
fn msgs(btn: u8, p: Phase, version: u32) -> Vec<u32> {
    let mut v = match (btn, p) {
        (1, Phase::Up) => vec![WM_RBUTTONUP, WM_CONTEXTMENU],
        (1, _) => vec![WM_MOUSEMOVE, WM_RBUTTONDOWN],
        (2, Phase::Up) => vec![WM_MBUTTONUP],
        (2, _) => vec![WM_MOUSEMOVE, WM_MBUTTONDOWN],
        (_, Phase::Up) => vec![WM_LBUTTONUP, NIN_SELECT],
        (_, Phase::Dbl) => vec![WM_LBUTTONDBLCLK],
        _ => vec![WM_MOUSEMOVE, WM_LBUTTONDOWN],
    };
    if version < 3 { v.retain(|m| *m != WM_CONTEXTMENU && *m != NIN_SELECT); }
    v
}
/// 把点击交给应用，协议与系统任务栏一致。btn：0 左键 1 右键 2 中键
pub fn click(i: &Icon, btn: u8, p: Phase, x: i32, y: i32) {
    unsafe { let _ = AllowSetForegroundWindow(crate::taskbar::pid_of(HWND(i.hwnd as _))); }
    tell(i, &msgs(btn, p, i.version), x, y);
}
/// 鼠标在图标上：移动、停留、离开。新消息浮窗靠它弹出和收起
pub fn hover(i: &Icon, k: Hover, x: i32, y: i32) {
    match k {
        Hover::Move => tell(i, &[WM_MOUSEMOVE], x, y),
        Hover::Stay if i.version >= 4 => tell(i, &[WM_USER + 6], x, y),
        Hover::Leave if i.version >= 4 => tell(i, &[WM_USER + 7], x, y),
        _ => {}
    }
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hover { Move, Stay, Leave }
fn tell(i: &Icon, v: &[u32], x: i32, y: i32) {
    if i.cbmsg == 0 { return; }
    unsafe {
        let h = HWND(i.hwnd as _);
        for &m in v {
            let (w, l) = if i.version >= 4 {
                ((x as u16 as usize) | ((y as u16 as usize) << 16), (m as usize | ((i.uid as usize & 0xFFFF) << 16)) as isize)
            } else {
                (i.uid as usize, m as isize)
            };
            let _ = PostMessageW(Some(h), i.cbmsg, WPARAM(w), LPARAM(l));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 用到全局图标表的测试不能同时跑
    static ONE: Mutex<()> = Mutex::new(());
    #[test]
    fn gate() {
        let (t, s) = (Instant::now(), Duration::from_secs(1));
        let mut g = Gate { until: None, missed: false };
        assert!(g.open(t) && !g.done(true, t));
        assert!(!g.done(false, t));
        // 暂停期内直接放弃，不再逐条等待
        assert!(!g.open(t + s) && !g.open(t + PAUSE - s));
        // 到期后放行一条试探，成功则要求重新登记，且只要求一次
        assert!(g.open(t + PAUSE) && g.done(true, t + PAUSE));
        assert!(g.open(t + PAUSE) && !g.done(true, t + PAUSE));
    }
    #[test]
    fn blinking() {
        let _one = ONE.lock().unwrap();
        // 像微信那样在「有图」和「空」之间来回换
        let hw = unsafe { GetDesktopWindow() }.0 as isize;
        let on = unsafe { LoadIconW(None, IDI_APPLICATION) }.unwrap().0 as isize as u32;
        let send = |hicon: u32| {
            let mut d: TrayData = unsafe { std::mem::zeroed() };
            (d.msg, d.nid.hwnd, d.nid.uid, d.nid.flags, d.nid.hicon) = (1, hw as u32, 77, 2, hicon);
            record(&d);
            ICONS.lock().unwrap().iter().find(|i| i.uid == 77).map(|i| (i.blank, i.rev)).unwrap()
        };
        // 还没给过图像就发空的，不算
        assert_eq!(send(0), (false, 0));
        let a = send(on);
        assert!(!a.0 && a.1 > 0);
        let b = send(0);
        assert!(b.0 && b.1 > a.1 && ALERT.lock().unwrap().is_empty());
        assert!(!send(on).0 && send(0).0);
        assert_eq!(ALERT.lock().unwrap().len(), 1);
        // 继续闪不重复报
        send(on); send(0);
        assert_eq!(ALERT.lock().unwrap().len(), 1);
        // 隔很久才变一次的不是闪烁
        let (t, mut s) = (Instant::now(), None);
        assert!(!blink(&mut s, t) && !blink(&mut s, t + Duration::from_secs(9)) && blink(&mut s, t + Duration::from_secs(10)));
        ICONS.lock().unwrap().retain(|i| i.uid != 77);
    }
    #[test]
    fn guid_modify_with_zero_hwnd_preserves_icon() {
        let _one = ONE.lock().unwrap();
        let hw = unsafe { GetDesktopWindow() }.0 as isize;
        let on = unsafe { LoadIconW(None, IDI_APPLICATION) }.unwrap().0 as isize as u32;
        let g = GUID::from_u128(0xD503A734_5245_C6B1_00F6_849B08A6CC23);
        ICONS.lock().unwrap().retain(|i| i.guid != Some(g));

        // 1. NIM_ADD with NIF_GUID + NIS_HIDDEN (H.NotifyIcon TryCreate)
        let mut add: TrayData = unsafe { std::mem::zeroed() };
        add.msg = 0;
        add.nid.hwnd = hw as u32;
        add.nid.flags = 1 | 2 | 8 | 0x20;
        add.nid.cbmsg = 0x400;
        add.nid.hicon = on;
        add.nid.state = 1;
        add.nid.state_mask = 1;
        add.nid.guid = g;
        assert!(record(&add));

        // 2. NIM_SETVERSION with NIF_GUID + hWnd=0
        let mut ver: TrayData = unsafe { std::mem::zeroed() };
        ver.msg = 4;
        ver.nid.hwnd = 0;
        ver.nid.flags = 0x20;
        ver.nid.version = 4;
        ver.nid.guid = g;
        assert!(record(&ver));

        // 3. NIM_MODIFY with NIF_GUID + hWnd=0 + state=0 (unhide)
        let mut show: TrayData = unsafe { std::mem::zeroed() };
        show.msg = 1;
        show.nid.hwnd = 0;
        show.nid.flags = 8 | 0x20;
        show.nid.state = 0;
        show.nid.state_mask = 1;
        show.nid.guid = g;
        assert!(record(&show));

        let got = ICONS.lock().unwrap().iter().find(|i| i.guid == Some(g)).map(|i| (i.hwnd, i.version, i.hidden, i.rev > 0));
        assert_eq!(got, Some((hw, 4, false, true)));
        ICONS.lock().unwrap().retain(|i| i.guid != Some(g));
    }
    #[test]
    fn missed_add() {
        let _one = ONE.lock().unwrap();
        // 应用登记时 Explorer 恰好占着第一位，我们只收到后来的「更新」：图标画得出来，点击却不知道发给谁
        fn send(h: HWND, msg: u32, flags: u32) {
            let mut d: TrayData = unsafe { std::mem::zeroed() };
            (d.msg, d.nid.hwnd, d.nid.uid, d.nid.flags, d.nid.cbmsg) = (msg, h.0 as isize as u32, 78, flags, if flags & 1 != 0 { 0x8385 } else { 0 });
            d.nid.hicon = unsafe { LoadIconW(None, IDI_APPLICATION) }.unwrap().0 as isize as u32;
            record(&d);
        }
        static ASKED: AtomicUsize = AtomicUsize::new(0);
        // 和微信一样：听说任务栏重建了就重新登记
        unsafe extern "system" fn app(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            if m == created() { ASKED.fetch_add(1, Ordering::SeqCst); send(h, 0, 3); }
            DefWindowProcW(h, m, w, l)
        }
        let h = unsafe {
            let hi: HINSTANCE = GetModuleHandleW(None).unwrap().into();
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(app), hInstance: hi, lpszClassName: w!("DeskGlazeTestApp"), ..Default::default() });
            CreateWindowExW(Default::default(), w!("DeskGlazeTestApp"), PCWSTR::null(), WS_POPUP, 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(hi), None)
        }.unwrap();
        let now = || (ICONS.lock().unwrap().iter().find(|i| i.uid == 78).map(|i| i.cbmsg), ASKED.load(Ordering::SeqCst));
        send(h, 1, 2);
        assert_eq!(now(), (Some(0x8385), 1));
        // 补齐之后不再问；短时间里又只来「更新」的，也不反复打扰
        send(h, 1, 2);
        send(h, 2, 0);
        send(h, 1, 2);
        assert_eq!(now(), (Some(0), 1));
        unsafe { let _ = DestroyWindow(h); }
        ICONS.lock().unwrap().retain(|i| i.uid != 78);
    }
    #[test]
    fn clicks() {
        // 旧协议的应用（如微信）靠 RBUTTONUP 弹菜单，按下时绝不能提前收到
        assert!(!msgs(1, Phase::Down, 0).contains(&WM_RBUTTONUP));
        assert_eq!(msgs(1, Phase::Up, 0), [WM_RBUTTONUP]);
        assert_eq!(msgs(1, Phase::Up, 4), [WM_RBUTTONUP, WM_CONTEXTMENU]);
        assert_eq!(msgs(0, Phase::Up, 4), [WM_LBUTTONUP, NIN_SELECT]);
        assert_eq!(msgs(0, Phase::Dbl, 4), [WM_LBUTTONDBLCLK]);
    }
    #[test]
    fn icon_rect() {
        let r = RECT { left: 1861, top: 0, right: 1895, bottom: 37 };
        assert_eq!((corner(r, 1), corner(r, 2)), (1861, 34 | 37 << 16));
    }
    #[test]
    fn overflow() {
        assert_eq!(pick(&[false; 8], 8), ((0..8).collect(), false));
        // 第 9 个图标最后才来，但主人设为始终显示：必须可见
        let mut p = [false; 9];
        p[8] = true;
        assert_eq!(pick(&p, 8), (vec![0, 1, 2, 3, 4, 5, 8], true));
        assert_eq!(pick(&[true; 10], 8), ((0..10).collect(), false));
        assert_eq!(pick(&[false, true], 0), (vec![1], true));
        // 主人指定的优先：常驻的不受上限影响，收起的即使 Windows 里设为始终显示也收起
        let (y, n) = (Some(true), Some(false));
        assert_eq!(split(&[None, n, y, None], &[false, true, false, false], 8), (vec![0, 2, 3], vec![1]));
        assert_eq!(split(&[y; 5], &[false; 5], 3), ((0..5).collect(), vec![]));
        assert_eq!(split(&[None, None, None, y], &[false; 4], 3), (vec![0, 3], vec![1, 2]));
    }
    #[test]
    fn cached_icon_stays_shown() {
        let _one = ONE.lock().unwrap();
        let icon = |uid, rev, px| Icon { hwnd: 1, uid, px, rev, exe: "c:\\a.exe".into(), ..Default::default() };
        *ICONS.lock().unwrap() = vec![icon(1, 7, Some((1, vec![0; 4]))), icon(2, 0, None)];
        // 位图已缓存时快照不带像素，图标仍要显示；从没收到过图像的不显示
        let v = snap(|_| true);
        assert!(v[0].px.is_none() && crate::bar::shown(&v[0]));
        assert!(!crate::bar::shown(&v[1]));
    }
    /// 开着的几个微信，除了进程没有任何区别
    fn wx(pid: u32, start: u64) -> Icon { Icon { hwnd: pid as isize, rev: 1, tip: "微信".into(), exe: "D:\\Weixin\\Weixin.exe".into(), seat: Seat { pid, start, ..Default::default() }, ..Default::default() } }
    fn seats(l: &[Icon]) -> Vec<(u32, u8)> { l.iter().map(|i| (i.seat.pid, i.seat.n)).collect() }
    #[test]
    fn seating() {
        let (t, mut l, mut k) = (Instant::now(), vec![], vec![]);
        // 本程序刚启动，后开的微信先来登记：仍按启动先后排
        for x in [wx(20, 200), wx(30, 300), wx(10, 100)] { sit(&mut l, x, &mut k, t); }
        assert_eq!(seats(&l), [(10, 1), (20, 2), (30, 3)]);
        // 第一个重启：补回 1 号，另外两个不动
        let t = t + Duration::from_secs(60);
        l.remove(0);
        sit(&mut l, wx(40, 400), &mut k, t);
        assert_eq!(seats(&l), [(40, 1), (20, 2), (30, 3)]);
        // 早就开着、很晚才登记的，不能把坐好的挤走
        sit(&mut l, wx(5, 50), &mut k, t + BURST);
        assert_eq!(seats(&l), [(40, 1), (20, 2), (30, 3), (5, 4)]);
        // 别的程序各排各的
        let at = sit(&mut l, Icon { exe: "c:\\qq.exe".into(), ..wx(50, 500) }, &mut k, t);
        assert_eq!((at, l[at].seat.n), (4, 1));
    }
    #[test]
    fn seats_survive_restart() {
        let (t, mut l, mut k) = (Instant::now(), vec![], vec![]);
        for x in [wx(40, 400), Icon { exe: "c:\\qq.exe".into(), ..wx(50, 500) }] { sit(&mut l, x, &mut k, t); }
        sit(&mut l, Icon { guid: Some(GUID::from_u128(7)), ..wx(60, 600) }, &mut k, t);
        // 40 号进程比 20 号晚启动，却坐在 1 号：第一个微信重启过
        sit(&mut l, wx(20, 200), &mut k, t + BURST);
        assert_eq!(seats(&l), [(40, 1), (50, 1), (60, 2), (20, 3)]);
        let text = seats_text(&l.iter().map(Kept::of).collect::<Vec<_>>());
        assert_eq!(text, "weixin.exe|0|0|40|400|1\nweixin.exe|0|7|60|600|2\nweixin.exe|0|0|20|200|3\n");
        // 存下再读回，不管谁先登记都坐回原位；座位有人占着时，新来的往后排
        let (mut k, mut l) = (seats_from(&text), vec![]);
        assert_eq!(k.len(), 3);
        for x in [wx(70, 700), wx(20, 200), Icon { guid: Some(GUID::from_u128(7)), ..wx(60, 600) }, wx(40, 400)] { sit(&mut l, x, &mut k, t); }
        assert_eq!(seats(&l), [(40, 1), (60, 2), (20, 3), (70, 4)]);
        assert!(k.is_empty() && seats_from("坏的\nweixin.exe|0|0|1|2\na|0|0|1|2|0\n").is_empty());
    }
    #[test]
    fn one_out_one_in() {
        let (t, mut l, mut k) = (Instant::now(), vec![], vec![]);
        sit(&mut l, wx(10, 100), &mut k, t);
        // 只有一个时记程序名，名字也不带编号
        let mut c = crate::config::Config::default();
        assert_eq!((label(&l[0], &l), c.tray_key(&l[0], &l)), ("微信".into(), "weixin.exe".into()));
        sit(&mut l, wx(20, 200), &mut k, t);
        // 以前按程序收起的：两个都收起
        c.trays = vec![("weixin.exe".into(), false)];
        assert_eq!(c.tray_split(&l), (vec![], vec![0, 1]));
        // 单独把第一个放出来，第二个不受影响
        assert_eq!((label(&l[0], &l), label(&l[1], &l)), ("微信（1）".into(), "微信（2）".into()));
        c.trays.push((c.tray_key(&l[0], &l), true));
        assert_eq!((c.tray_split(&l), c.trays[1].0.as_str()), ((vec![0], vec![1]), "weixin.exe:1"));
        // 第二个退出后再改第一个，改的仍是它自己的那条
        l.pop();
        assert_eq!(c.tray_key(&l[0], &l), "weixin.exe:1");
    }
    #[test]
    fn saved_path() {
        assert!(same_exe("{6d809377-6af0-444b-8957-a3773f02200e}\\a\\b.exe", "c:\\program files\\a\\b.exe"));
        assert!(!same_exe("c:\\x\\b.exe", "c:\\y\\b.exe"));
    }
    #[test]
    fn dock_tray_matching() {
        // Win32 桌面应用按完整 exe 路径大小写不敏感匹配
        assert!(matches_key("d:\\apps\\tencent\\weixin\\weixin.exe", "D:\\apps\\Tencent\\Weixin\\Weixin.exe", ""));
        assert!(!matches_key("d:\\apps\\tencent\\qq\\qq.exe", "D:\\apps\\Tencent\\Weixin\\Weixin.exe", ""));
        // 打包应用按 AUMID 匹配，浏览器 PWA（含 |）不能误匹配浏览器主托盘
        assert!(matches_key("vendor.app_123!app", "C:\\Program Files\\WindowsApps\\app.exe", "Vendor.App_123!App"));
        assert!(!matches_key("c:\\chrome.exe|_crx_abc", "C:\\chrome.exe", ""));
        assert!(!matches_key("", "C:\\a.exe", ""));

        let base = Icon { rev: 1, exe: "D:\\apps\\Tencent\\QQ\\QQ.exe".into(), ..Default::default() };
        assert!(active_icon(&base, true));
        assert!(!active_icon(&base, false));
        // 永久隐藏或未收到图像或 explorer 不算活跃托盘应用
        assert!(!active_icon(&Icon { hidden: true, ..base.clone() }, true));
        assert!(!active_icon(&Icon { rev: 0, ..base.clone() }, true));
        assert!(!active_icon(&Icon { exe: "C:\\Windows\\explorer.exe".into(), ..base.clone() }, true));
        // 闪烁期间短暂隐藏仍视为活跃
        assert!(active_icon(&Icon { hidden: true, blink: Some((Instant::now(), 1)), ..base }, true));
    }
}
