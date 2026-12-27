//! 无线局域网面板：开关、附近的网络、连接和断开。用系统的 WLAN 接口，后台线程只在面板开着时运行。
//! 密码只交给系统保存，不写配置、不进日志；连接失败时只删掉自己刚建的那份网络配置，已保存的网络从不改动。
use crate::gfx::*;
use crate::popup::*;
use crate::*;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::core::{GUID, HSTRING};
use windows::Networking::Connectivity::{NetworkConnectivityLevel, NetworkInformation};
use windows::Win32::NetworkManagement::WiFi::*;

/// 面板上的操作
#[derive(Clone, Debug, PartialEq)]
pub enum Do { Open, Back, Power, /** 点了一个网络 */ Pick(Vec<u8>), Join, /** 显示 / 隐藏密码 */ Peek, Leave, /** 打开登录网页 */ Portal }

/// 加密方式；Other 是企业认证等，交给系统处理
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Lock { Open, Owe, Wpa(bool), Wpa2(bool), Sae, Other }
impl Lock {
    fn of(secure: bool, auth: i32, cipher: i32) -> Lock {
        let tkip = cipher == DOT11_CIPHER_ALGO_TKIP.0;
        match DOT11_AUTH_ALGORITHM(auth) {
            DOT11_AUTH_ALGO_80211_OPEN if !secure => Lock::Open,
            DOT11_AUTH_ALGO_OWE => Lock::Owe,
            DOT11_AUTH_ALGO_WPA_PSK => Lock::Wpa(tkip),
            DOT11_AUTH_ALGO_RSNA_PSK => Lock::Wpa2(tkip),
            DOT11_AUTH_ALGO_WPA3_SAE => Lock::Sae,
            _ => Lock::Other,
        }
    }
    fn key(self) -> bool { matches!(self, Lock::Wpa(_) | Lock::Wpa2(_) | Lock::Sae) }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Net { pub ssid: Vec<u8>, pub name: String, /** 信号 1..=4 格 */ pub bars: u8, pub lock: Lock, /** 系统里保存过的配置名，没有为空 */ pub saved: String, pub on: bool }

/// 列不出网络的原因
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Why { /** 没有无线网卡 */ None, /** 没有定位权限 */ Denied, /** 系统服务没开等 */ Fail }

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub on: Option<bool>, pub nets: Vec<Net>, pub why: Option<Why>, pub scan: bool,
    /// 打开后第一次查找还没有结果
    pub first: bool,
    /// 正在连接的网络；连接失败的网络和原因
    pub busy: Option<Vec<u8>>, pub fail: Option<(Vec<u8>, String)>,
    /// 已连上但要在网页里登录
    pub portal: bool,
}
pub static STATE: Mutex<State> = Mutex::new(State { on: None, nets: Vec::new(), why: None, scan: true, first: true, busy: None, fail: None, portal: false });

enum Msg { Join(Net, Option<String>), Power(bool), Leave, Stop, /** 扫描完了 */ Scanned, Changed, /** 连接有了结果：配置名、原因 */ Done(String, u32) }
static TX: Mutex<Option<Sender<Msg>>> = Mutex::new(None);
/// 第几次打开；旧线程收尾时不再改动界面
static GEN: AtomicUsize = AtomicUsize::new(0);
/// 上次查到的网络：很快又打开时先显示它们，不用从头等
static SEEN: Mutex<Option<(Instant, Vec<Net>)>> = Mutex::new(None);
const FRESH: Duration = Duration::from_secs(300);
/// 正在运行的线程数
#[cfg(feature = "shot")]
pub static LIVE: AtomicUsize = AtomicUsize::new(0);
fn tell(m: Msg) { if let Some(t) = TX.lock().unwrap().as_ref() { let _ = t.send(m); } }

fn start(ui: HWND) {
    let gen = GEN.fetch_add(1, SeqCst) + 1;
    let (tx, rx) = channel();
    if let Some(old) = TX.lock().unwrap().replace(tx.clone()) { let _ = old.send(Msg::Stop); }
    let old = SEEN.lock().unwrap().as_ref().filter(|s| s.0.elapsed() < FRESH).map(|s| s.1.clone()).unwrap_or_default();
    *STATE.lock().unwrap() = State { scan: true, first: true, nets: old.clone(), ..Default::default() };
    let ui = ui.0 as isize;
    let _ = std::thread::Builder::new().name("wifi".into()).stack_size(512 * 1024).spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        #[cfg(feature = "shot")]
        LIVE.fetch_add(1, SeqCst);
        work(ui, gen, tx, rx, old);
        #[cfg(feature = "shot")]
        LIVE.fetch_sub(1, SeqCst);
        CoUninitialize();
    });
}
pub fn stop() {
    if let Some(t) = TX.lock().unwrap().take() { let _ = t.send(Msg::Stop); }
}

// ---------- 系统接口（工作线程） ----------

fn wide(b: &[u16]) -> String { String::from_utf16_lossy(&b[..b.iter().position(|c| *c == 0).unwrap_or(b.len())]) }
/// 网络名是一串字节：多数是 UTF-8，老路由器可能是本地编码
fn name_of(b: &[u8]) -> String {
    let s = String::from_utf8(b.to_vec()).unwrap_or_else(|_| {
        let mut w = [0u16; 64];
        // 0 = CP_ACP
        let n = unsafe { windows::Win32::Globalization::MultiByteToWideChar(0, Default::default(), b, Some(&mut w)) };
        String::from_utf16_lossy(&w[..n.max(0) as usize])
    });
    s.chars().filter(|c| !c.is_control()).collect()
}
fn bars(q: u32) -> u8 { match q { 0..=25 => 1, 26..=50 => 2, 51..=75 => 3, _ => 4 } }

/// 同一个网络会按配置、频段出现几次，合成一条；已连接的在前，其次是保存过的，再按信号强弱。
/// 信号只分四格，格数相同按名称排，不会一直跳来跳去
fn tidy(v: Vec<Net>) -> Vec<Net> {
    let mut o: Vec<Net> = vec![];
    for n in v {
        match o.iter_mut().find(|x| x.ssid == n.ssid) {
            Some(x) => {
                x.bars = x.bars.max(n.bars);
                x.on |= n.on;
                if x.saved.is_empty() && !n.saved.is_empty() { (x.saved, x.lock) = (n.saved, n.lock); }
            }
            None => o.push(n),
        }
    }
    o.sort_by(|a, b| (!a.on, a.saved.is_empty(), 4 - a.bars, a.name.to_lowercase(), &a.ssid).cmp(&(!b.on, b.saved.is_empty(), 4 - b.bars, b.name.to_lowercase(), &b.ssid)));
    o
}

/// 补上上次见过、这次还没查到的
fn fill(mut v: Vec<Net>, old: &[Net]) -> Vec<Net> {
    v.extend(old.iter().filter(|o| !v.iter().any(|n| n.ssid == o.ssid)).map(|o| Net { on: false, ..o.clone() }).collect::<Vec<_>>());
    tidy(v)
}

unsafe fn adapter(h: HANDLE) -> Result<GUID, Why> {
    let mut p = std::ptr::null_mut();
    if WlanEnumInterfaces(h, None, &mut p) != 0 || p.is_null() { return Err(Why::Fail); }
    let v = std::slice::from_raw_parts((*p).InterfaceInfo.as_ptr(), (*p).dwNumberOfItems as usize);
    // 有几块网卡时用正连着的那块
    let r = v.iter().find(|i| i.isState == wlan_interface_state_connected).or(v.first()).map(|i| i.InterfaceGuid).ok_or(Why::None);
    WlanFreeMemory(p as _);
    r
}
unsafe fn list(h: HANDLE, id: &GUID) -> Result<Vec<Net>, Why> {
    let mut p = std::ptr::null_mut();
    match WlanGetAvailableNetworkList(h, id, 0, None, &mut p) {
        0 if !p.is_null() => {}
        // 5 = 拒绝访问：较新的 Windows 11 要有定位权限才能看附近的网络
        5 => return Err(Why::Denied),
        // 无线关着时也会失败，不算错
        _ => return Ok(vec![]),
    }
    let v = std::slice::from_raw_parts((*p).Network.as_ptr(), (*p).dwNumberOfItems as usize);
    let r = v.iter().filter(|n| n.dot11Ssid.uSSIDLength > 0 && n.dot11BssType == dot11_BSS_type_infrastructure).map(|n| {
        let ssid = n.dot11Ssid.ucSSID[..n.dot11Ssid.uSSIDLength.min(32) as usize].to_vec();
        let lock = if n.bNetworkConnectable.as_bool() { Lock::of(n.bSecurityEnabled.as_bool(), n.dot11DefaultAuthAlgorithm.0, n.dot11DefaultCipherAlgorithm.0) } else { Lock::Other };
        Net { name: name_of(&ssid), ssid, bars: bars(n.wlanSignalQuality), lock, saved: if n.dwFlags & WLAN_AVAILABLE_NETWORK_HAS_PROFILE != 0 { wide(&n.strProfileName) } else { String::new() }, on: n.dwFlags & WLAN_AVAILABLE_NETWORK_CONNECTED != 0 }
    }).collect();
    WlanFreeMemory(p as _);
    Ok(tidy(r))
}
/// 控制中心只读已连接的无线网络，不扫描；默认路由也可能走有线或 VPN。
pub fn connected_ssid() -> Option<String> {
    NetworkInformation::GetConnectionProfiles().ok()?.into_iter().find_map(|p| {
        if !p.IsWlanConnectionProfile().ok()? || p.GetNetworkConnectivityLevel().ok()? == NetworkConnectivityLevel::None { return None; }
        let name = p.WlanConnectionProfileDetails().ok()?.GetConnectedSsid().ok()?.to_string_lossy();
        let name: String = name.chars().filter(|c| !c.is_control()).collect();
        (!name.trim().is_empty()).then_some(name)
    })
}

/// 连着无线，但只有登录网页后才能上网
fn portal() -> bool {
    NetworkInformation::GetInternetConnectionProfile().is_ok_and(|p| p.IsWlanConnectionProfile() == Ok(true) && p.GetNetworkConnectivityLevel() == Ok(NetworkConnectivityLevel::ConstrainedInternetAccess))
}

#[allow(non_upper_case_globals)]
unsafe extern "system" fn event(d: *mut L2_NOTIFICATION_DATA, ctx: *mut core::ffi::c_void) {
    let (Some(d), Some(tx)) = (d.as_ref(), (ctx as *const Sender<Msg>).as_ref()) else { return };
    if d.NotificationSource != WLAN_NOTIFICATION_SOURCE_ACM { return; }
    let m = match WLAN_NOTIFICATION_ACM(d.NotificationCode as i32) {
        wlan_notification_acm_scan_complete | wlan_notification_acm_scan_fail => Msg::Scanned,
        wlan_notification_acm_connection_complete | wlan_notification_acm_connection_attempt_fail if !d.pData.is_null() && d.dwDataSize as usize >= std::mem::offset_of!(WLAN_CONNECTION_NOTIFICATION_DATA, dwFlags) => {
            let c = d.pData as *const WLAN_CONNECTION_NOTIFICATION_DATA;
            Msg::Done(wide(&std::ptr::addr_of!((*c).strProfileName).read_unaligned()), std::ptr::addr_of!((*c).wlanReasonCode).read_unaligned())
        }
        wlan_notification_acm_scan_list_refresh | wlan_notification_acm_disconnected => Msg::Changed,
        _ => return,
    };
    let _ = tx.send(m);
}

fn esc(s: &str) -> String { s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;") }
/// 密码格式对不对：8 到 63 个字符，或 64 位十六进制
pub fn key_ok(s: &str) -> bool {
    s.bytes().all(|c| (32..127).contains(&c)) && ((8..=63).contains(&s.len()) || s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
}
/// 新网络的配置；公共网络不自动连接
fn profile(n: &Net, key: Option<&str>) -> Option<String> {
    let enc = |t: bool| if t { "TKIP" } else { "AES" };
    let (auth, enc) = match n.lock { Lock::Open => ("open", "none"), Lock::Owe => ("OWE", "AES"), Lock::Wpa(t) => ("WPAPSK", enc(t)), Lock::Wpa2(t) => ("WPA2PSK", enc(t)), Lock::Sae => ("WPA3SAE", "AES"), Lock::Other => return None };
    let shared = match (n.lock.key(), key) {
        (true, Some(k)) => format!("<sharedKey><keyType>{}</keyType><protected>false</protected><keyMaterial>{}</keyMaterial></sharedKey>", if k.len() == 64 { "networkKey" } else { "passPhrase" }, esc(k)),
        (true, None) => return None,
        _ => String::new(),
    };
    let hex: String = n.ssid.iter().map(|b| format!("{b:02X}")).collect();
    let (name, mode) = (esc(&n.name), if n.lock.key() { "auto" } else { "manual" });
    Some(format!("<?xml version=\"1.0\"?><WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\"><name>{name}</name><SSIDConfig><SSID><hex>{hex}</hex></SSID></SSIDConfig><connectionType>ESS</connectionType><connectionMode>{mode}</connectionMode><MSM><security><authEncryption><authentication>{auth}</authentication><encryption>{enc}</encryption><useOneX>false</useOneX></authEncryption>{shared}</security></MSM></WLANProfile>"))
}
/// 存进系统；已有同名的不覆盖
unsafe fn save(h: HANDLE, id: &GUID, xml: &str) -> u32 {
    let (x, mut why) = (HSTRING::from(xml), 0);
    // 先存给所有用户（与系统自己的做法相同），不允许时只存给当前用户
    match WlanSetProfile(h, id, 0, &x, PCWSTR::null(), false, None, &mut why) { 5 => WlanSetProfile(h, id, WLAN_PROFILE_USER, &x, PCWSTR::null(), false, None, &mut why), r => r }
}
fn reason(c: u32, fresh: bool) -> String {
    match c {
        WLAN_REASON_CODE_MSMSEC_PSK_MISMATCH_SUSPECTED | WLAN_REASON_CODE_MSMSEC_KEY_START_TIMEOUT | WLAN_REASON_CODE_MSMSEC_KEY_SUCCESS_TIMEOUT => if fresh { t!("wifi.err.key").into() } else { t!("wifi.err.changed").into() },
        _ => if fresh { t!("wifi.err.check").into() } else { t!("wifi.err.later").into() },
    }
}

/// 正在进行的连接；fresh 是这次新建的配置
struct Busy { ssid: Vec<u8>, name: String, fresh: bool, key: bool, at: Instant }

unsafe fn work(ui: isize, gen: usize, tx: Sender<Msg>, rx: Receiver<Msg>, mut old: Vec<Net>) {
    let mut now = State { scan: true, first: true, ..Default::default() };
    let show = |s: &State| {
        if GEN.load(SeqCst) != gen { return; }
        let mut o = STATE.lock().unwrap();
        // 没变就不重绘
        if *o == *s { return; }
        *o = s.clone();
        drop(o);
        let _ = PostMessageW(Some(HWND(ui as _)), WM_NOTE, WPARAM(NOTE_WIFI), LPARAM(0));
    };
    let (mut h, mut ver) = (HANDLE::default(), 0);
    if WlanOpenHandle(2, None, &mut ver, &mut h) != 0 {
        (now.why, now.scan, now.first) = (Some(Why::Fail), false, false);
        return show(&now);
    }
    let ctx = Box::into_raw(Box::new(tx));
    WlanRegisterNotification(h, WLAN_NOTIFICATION_SOURCE_ACM, true, Some(event), Some(ctx as _), None, None);
    let mut busy: Option<Busy> = None;
    let mut closing = false;
    let mut scanned: Option<Instant> = None;
    loop {
        if !closing {
            now.on = sys::radios().0;
            let id = adapter(h);
            now.why = id.err();
            match id {
                Ok(id) if now.on != Some(false) => {
                    match list(h, &id) { Ok(v) => now.nets = v, Err(w) => { now.nets.clear(); now.why = Some(w); } }
                    // 开着时每 20 秒重新扫描
                    if scanned.is_none_or(|t| t.elapsed() > Duration::from_secs(20)) { now.scan = WlanScan(h, &id, None, None, None) == 0; scanned = Some(Instant::now()); }
                }
                _ => { now.nets.clear(); (now.scan, scanned) = (false, None); }
            }
            if scanned.is_some_and(|t| t.elapsed() > Duration::from_secs(6)) { now.scan = false; }
            // 第一次查找完之前，系统给的列表常常只有已连接的：缺的先用上次的补上
            now.first &= now.scan;
            if !now.first { old.clear(); } else if now.on == Some(true) { now.nets = fill(std::mem::take(&mut now.nets), &old); }
            if !now.first && now.why.is_none() && !now.nets.is_empty() { *SEEN.lock().unwrap() = Some((Instant::now(), now.nets.clone())); }
            now.portal = now.nets.iter().any(|n| n.on) && portal();
            now.busy = busy.as_ref().map(|b| b.ssid.clone());
            show(&now);
        } else if busy.is_none() { break; }
        // 连接的结果：配置名、原因；没有等到按失败算
        let mut done: Option<u32> = None;
        match rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Msg::Stop) => closing = true,
            Ok(Msg::Scanned) => now.scan = false,
            Ok(Msg::Changed) | Err(RecvTimeoutError::Timeout) => {}
            Ok(Msg::Done(n, c)) => if busy.as_ref().is_some_and(|b| b.name == n) { done = Some(c); },
            Ok(Msg::Power(on)) => { now.fail = None; (now.scan, now.first) = (on, on); sys::set_radio(true, on); scanned = None; }
            Ok(Msg::Leave) => if let Ok(id) = adapter(h) { WlanDisconnect(h, &id, None); },
            Ok(Msg::Join(n, key)) => if let (None, Ok(id)) = (&busy, adapter(h)) {
                now.fail = None;
                let fresh = n.saved.is_empty();
                let name = if fresh { n.name.clone() } else { n.saved.clone() };
                let r = if fresh { profile(&n, key.as_deref()).map_or(87, |x| save(h, &id, &x)) } else { 0 };
                if r != 0 {
                    // 183 = 已存在
                    now.fail = Some((n.ssid, if r == 183 { t!("wifi.err.same") } else { t!("wifi.err.refused") }.into()));
                } else {
                    let p = HSTRING::from(&name);
                    let c = WLAN_CONNECTION_PARAMETERS { wlanConnectionMode: wlan_connection_mode_profile, strProfile: PCWSTR(p.as_ptr()), dot11BssType: dot11_BSS_type_infrastructure, ..Default::default() };
                    busy = Some(Busy { ssid: n.ssid, name, fresh, key: n.lock.key(), at: Instant::now() });
                    if WlanConnect(h, &id, &c, None) != 0 { done = Some(u32::MAX); }
                }
            },
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if busy.as_ref().is_some_and(|b| b.at.elapsed() > Duration::from_secs(30)) { done = done.or(Some(u32::MAX)); }
        if let (Some(c), Some(b)) = (done, busy.take_if(|_| done.is_some())) {
            if c != WLAN_REASON_CODE_SUCCESS {
                if b.fresh { if let Ok(id) = adapter(h) { WlanDeleteProfile(h, &id, &HSTRING::from(&b.name), None); } }
                now.fail = Some((b.ssid, reason(c, b.fresh && b.key)));
            }
        }
    }
    // 关闭时会等正在进行的回调结束，之后才能释放
    WlanCloseHandle(h, None);
    drop(Box::from_raw(ctx));
}

// ---------- 界面 ----------

fn signal(b: u8) -> u32 { match b { 1 => 0xE872, 2 => 0xE873, 3 => 0xE874, _ => 0xE701 } }
const RED: u32 = 0xFF453A;
const ROW: f32 = 36.0;
/// 列表最高多少，再多就滚动
const TALL: f32 = 380.0;

impl app::App {
    pub fn wifi_do(&mut self, d: &Do) {
        let st = STATE.lock().unwrap().clone();
        match d {
            Do::Open | Do::Back => {
                let w = (self.screen.right - self.screen.left) as f32 / self.scale;
                let at = match &self.pop { Some(Popup { kind: Kind::Control | Kind::Wifi, at, .. }) => *at, _ => At::BelowRight(w - 8.0) };
                self.close_pop();
                if *d == Do::Back { return self.open_control(at); }
                self.toggle(Kind::Wifi, at);
                if matches!(self.pop, Some(Popup { kind: Kind::Wifi, .. })) { start(self.ctl); }
            }
            Do::Power => if let Some(on) = st.on { tell(Msg::Power(!on)); },
            Do::Leave => tell(Msg::Leave),
            // 系统检测网络用的地址，会被转到登录网页
            Do::Portal => { self.close_pop(); tasks::launch("http://www.msftconnecttest.com/redirect", ""); }
            Do::Peek => { if let Some(p) = &mut self.pop { p.pick ^= 1; } self.draw_pop(); }
            Do::Pick(id) => {
                let Some(n) = st.nets.iter().find(|n| n.ssid == *id) else { return };
                if n.on || st.busy.is_some() { return; }
                if n.saved.is_empty() && n.lock == Lock::Other { self.close_pop(); return tasks::launch("ms-availablenetworks:", ""); }
                let ask = n.saved.is_empty() && n.lock.key();
                let Some(p) = &mut self.pop else { return };
                let same = p.page.as_deref() == Some(&hex(id));
                (p.page, p.pick) = (None, 0);
                p.query.clear();
                if ask { if !same { p.page = Some(hex(id)); } } else { tell(Msg::Join(n.clone(), None)); }
                self.draw_pop();
            }
            Do::Join => {
                let Some(p) = &self.pop else { return };
                let Some(n) = st.nets.iter().find(|n| p.page.as_deref() == Some(&hex(&n.ssid))) else { return };
                if st.busy.is_none() && key_ok(&p.query) { tell(Msg::Join(n.clone(), Some(p.query.clone()))); }
            }
        }
    }
    /// 状态变了：重画；连上之后收起密码框
    pub fn wifi_tick(&mut self) {
        self.on_pop(|a| {
            let Some(p) = a.pop.as_mut().filter(|p| matches!(p.kind, Kind::Wifi)) else { return };
            let st = STATE.lock().unwrap();
            if p.page.as_ref().is_some_and(|k| !st.nets.iter().any(|n| hex(&n.ssid) == *k && !n.on)) && st.busy.is_none() { p.page = None; p.query.clear(); }
            drop(st);
            a.draw_pop();
        })
    }
    /// 密码框里输入；返回是否处理了
    pub fn wifi_type(&mut self, c: u16) {
        let Some(p) = self.pop.as_mut().filter(|p| p.page.is_some()) else { return };
        if c == 22 { p.query += tasks::clip_text().trim(); } else if let Some(c) = char::from_u32(c as u32) { p.query.push(c); }
        p.query = p.query.chars().filter(|c| (' '..='~').contains(c)).take(64).collect();
        self.draw_pop();
    }

    pub fn wifi(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>) -> (f32, f32, f32) {
        let st = STATE.lock().unwrap().clone();
        let mac = self.cfg.mac_icons;
        let w = 332.0;
        let (x0, cw) = (M + 12.0, w - 24.0);
        let (fg, fg2, white, red) = (g.fg(), g.fg2(), rgba(0xFFFFFF, 1.0), rgba(RED, 1.0));
        let over = |r: R| r.has(p.mouse.0, p.mouse.1);
        // 标题：返回、名称、总开关
        let b = R::new(x0 - 2.0, M + 10.0, 28.0, 28.0);
        if mac {
            if over(b) { g.fill(b, 14.0, g.hover()); } else { g.fill(b, 14.0, g.track()); }
            crate::mac_icons::chevron_left(g, b.inset(4.0), fg);
        } else {
            if over(b) { g.fill(b, 14.0, g.hover()); }
            g.glyph(0xE76B, b, 11.0, fg);
        }
        hits.push((b, Act::Wlan(Do::Back)));
        g.text(t!("wifi.title"), R::new(x0 + 30.0, b.y, 180.0, 28.0), 14.0, true, Al::L, fg);
        // 还在查找：标题旁边转圈；第一次查找时，网络的位置先放几行占位
        let wait = st.first && st.why.is_none() && st.on != Some(false) && st.nets.iter().all(|n| n.on);
        let (live, t) = (self.fx_ok(), self.born.elapsed().as_secs_f32());
        if st.scan && st.why.is_none() && st.on != Some(false) && live {
            self.loading.set(true);
            let (cx, cy) = (x0 + 30.0 + g.width(t!("wifi.title"), 14.0, true) + 16.0, b.y + 14.0);
            let v: Vec<_> = (0..=24).map(|i| { let a = (t / 0.9).fract() * std::f32::consts::TAU + i as f32 / 24.0 * 4.4; (cx + 5.5 * a.sin(), cy - 5.5 * a.cos()) }).collect();
            g.poly(&v, fg2, 1.6);
        }
        if let Some(on) = st.on {
            let s = R::new(x0 + cw - 42.0, b.y + 3.5, 40.0, 21.0);
            g.fill(s, 10.5, if on { g.accent } else { g.track() });
            g.knob(R::new(s.x + if on { 15.0 } else { 2.0 }, s.y + 2.0, 23.0, 17.0));
            hits.push((s.inset(-4.0), Act::Wlan(Do::Power)));
        }
        let mut y = M + 46.0;
        let mut max = 0.0;
        let note = |y: &mut f32, v: &[&str]| { for t in v { g.text(t, R::new(x0 + 6.0, *y, cw - 12.0, 20.0), 12.0, false, Al::L, fg2); *y += 20.0; } *y += 8.0; };
        let link = |y: &mut f32, hits: &mut Vec<(R, Act)>, t: &str, u: &str| {
            let r = R::new(x0, *y, cw, 32.0);
            if over(r) { g.fill(r, g.soft(9.0), g.hover()); }
            g.text(t, R::new(r.x + 8.0, r.y, r.w - 30.0, r.h), 12.5, false, Al::L, fg);
            g.glyph(0xE76C, R::new(r.x + r.w - 22.0, r.y, 14.0, r.h), 9.0, fg2);
            hits.push((r, Act::Launch(u.into(), String::new())));
            *y += 32.0;
        };
        match st.why {
            Some(Why::None) => note(&mut y, &[t!("wifi.none")]),
            Some(Why::Fail) => note(&mut y, &[t!("wifi.service")]),
            Some(Why::Denied) => {
                note(&mut y, &[t!("wifi.location.1"), t!("wifi.location.2"), t!("wifi.location.3")]);
                link(&mut y, hits, t!("wifi.location.go"), "ms-settings:privacy-location");
            }
            None if st.on == Some(false) => note(&mut y, &[t!("wifi.off")]),
            None if st.nets.is_empty() && !wait => note(&mut y, &[if st.scan { t!("wifi.scan") } else { t!("wifi.empty") }]),
            None => {
                // 先算总高，再按滚动位置画
                let page = |n: &Net| !n.on && p.page.as_deref() == Some(&hex(&n.ssid));
                let bad = |n: &Net| st.fail.as_ref().filter(|f| f.0 == n.ssid && st.busy.is_none()).map(|f| f.1.as_str());
                let tall = |n: &Net| ROW + if page(n) { 42.0 } else { 0.0 } + if bad(n).is_some() || page(n) && !p.query.is_empty() && !key_ok(&p.query) { 20.0 } else { 0.0 } + if n.on && st.portal { 34.0 } else { 0.0 };
                let part = |n: &Net| if n.on { 0 } else if !n.saved.is_empty() { 1 } else { 2 };
                let mut all = 0.0;
                let mut last = 9;
                for n in &st.nets { if part(n) != last { last = part(n); if last > 0 { all += 26.0; } } all += tall(n); }
                if wait { all += 26.0 + 3.0 * ROW; }
                let sh = (self.screen.bottom - self.screen.top) as f32 / self.scale;
                let see = all.min(TALL.min((sh - 260.0).max(120.0)));
                max = all - see;
                let area = R::new(x0, y, cw, see);
                g.clip(Some(area));
                // 只有露出来的部分能点
                let mut hit = |r: R, d: Do| { let (t, b) = (r.y.max(area.y), (r.y + r.h).min(area.y + area.h)); if b > t { hits.push((R { y: t, h: b - t, ..r }, Act::Wlan(d))); } };
                let hot = |r: R| over(r) && over(area);
                let mut q = y - p.scroll.clamp(0.0, max);
                last = 9;
                for n in &st.nets {
                    if part(n) != last {
                        last = part(n);
                        if last > 0 { g.text(if last == 1 { t!("wifi.known") } else { t!("wifi.others") }, R::new(x0 + 8.0, q + 4.0, cw - 16.0, 20.0), 11.0, true, Al::L, fg2); q += 26.0; }
                    }
                    let busy = st.busy.as_ref() == Some(&n.ssid);
                    let r = R::new(x0, q, cw, ROW);
                    if mac && n.on {
                        crate::popup::mac_card(g, r.inset(1.0), g.soft(11.0));
                    } else if hot(r) && !n.on {
                        g.fill(r, g.soft(9.0), g.hover());
                    }
                    g.circle(r.x + 20.0, r.y + ROW / 2.0, 13.0, if n.on { g.accent } else { g.track() });
                    if mac {
                        crate::mac_icons::wifi_bars(g, R::new(r.x + 12.0, r.y + ROW / 2.0 - 8.0, 16.0, 16.0), n.bars, if n.on { white } else { fg });
                    } else {
                        g.glyph(signal(n.bars), R::new(r.x + 7.0, r.y + 5.0, 26.0, 26.0), 12.5, if n.on { white } else { fg });
                    }
                    let (side, sw) = if busy { (t!("wifi.joining"), 70.0) } else { ("", 0.0) };
                    let lock = n.lock != Lock::Open && n.lock != Lock::Owe;
                    let end = if n.on { 62.0 } else { sw + if lock { 24.0 } else { 6.0 } };
                    g.text(&n.name, R::new(r.x + 42.0, r.y, cw - 46.0 - end, ROW), 13.0, n.on, Al::L, fg);
                    hit(r, Do::Pick(n.ssid.clone()));
                    if n.on {
                        let c = R::new(r.x + cw - 58.0, r.y + 6.0, 52.0, 24.0);
                        g.fill(c, 12.0, if hot(c) { g.hover() } else { g.track() });
                        if mac { g.stroke(c.inset(0.5), 11.5, g.line(), 0.7); }
                        g.text(t!("wifi.leave"), c, 11.5, false, Al::C, fg);
                        hit(c, Do::Leave);
                    } else {
                        if lock {
                            if mac { crate::mac_icons::lock_sym(g, R::new(r.x + cw - 22.0, r.y + ROW / 2.0 - 6.5, 13.0, 13.0), fg2); }
                            else { g.glyph(0xE72E, R::new(r.x + cw - 24.0, r.y, 16.0, ROW), 10.0, fg2); }
                        }
                        g.text(side, R::new(r.x + cw - 26.0 - sw, r.y, sw, ROW), 11.0, false, Al::R, fg2);
                    }
                    let mut z = q + ROW;
                    if n.on && st.portal {
                        let c = R::new(r.x + 42.0, z, 150.0, 26.0);
                        g.fill(c, 13.0, g.accent);
                        g.text(t!("wifi.portal"), c, 12.0, false, Al::C, white);
                        hit(c, Do::Portal);
                    }
                    if page(n) {
                        let ok = key_ok(&p.query) && st.busy.is_none();
                        let f = R::new(r.x + 8.0, z + 4.0, cw - 78.0, 30.0);
                        g.fill(f, 8.0, g.track());
                        g.stroke(f.inset(0.5), 7.5, g.accent, 1.6);
                        let s: String = if p.pick == 1 { p.query.clone() } else { "•".repeat(p.query.chars().count()) };
                        // 太长时显示末尾，光标始终可见
                        let mut s = s.as_str();
                        while g.width(s, 12.5, false) > f.w - 48.0 { let mut c = s.chars(); c.next(); s = c.as_str(); }
                        if s.is_empty() { g.text(t!("wifi.password"), R::new(f.x + 14.0, f.y, f.w - 46.0, f.h), 12.5, false, Al::L, fg2); }
                        g.text(s, R::new(f.x + 10.0, f.y, f.w - 40.0, f.h), 12.5, false, Al::L, fg);
                        g.fill(R::new(f.x + 11.0 + g.width(s, 12.5, false), f.y + 7.0, 1.5, 16.0), 0.0, g.accent);
                        let e = R::new(f.x + f.w - 30.0, f.y, 28.0, f.h);
                        g.glyph(if p.pick == 1 { 0xED1A } else { 0xE7B3 }, e, 12.0, if hot(e) { fg } else { fg2 });
                        // 点输入框本身不收起
                        hit(f, Do::Pick(vec![]));
                        hit(e, Do::Peek);
                        let c = R::new(r.x + cw - 62.0, f.y, 56.0, f.h);
                        g.fill(c, 8.0, if ok { g.accent } else { g.track() });
                        g.text(t!("wifi.join"), c, 12.5, true, Al::C, if ok { white } else { fg2 });
                        hit(c, Do::Join);
                        z += 42.0;
                    }
                    let tip = bad(n).map(|t| (t, red)).or((page(n) && !p.query.is_empty() && !key_ok(&p.query)).then_some((t!("wifi.password.short"), fg2)));
                    if let Some((t, c)) = tip { g.text(t, R::new(r.x + if page(n) { 10.0 } else { 42.0 }, z - 3.0, cw - 48.0, 18.0), 11.0, false, Al::L, c); }
                    q += tall(n);
                }
                if wait {
                    g.text(t!("wifi.scan"), R::new(x0 + 8.0, q + 4.0, cw - 16.0, 20.0), 11.0, true, Al::L, fg2);
                    for (i, w) in [128.0, 92.0, 150.0].into_iter().enumerate() {
                        let y = q + 26.0 + i as f32 * ROW;
                        for (r, rad) in [(R::new(x0 + 7.0, y + 5.0, 26.0, 26.0), 13.0), (R::new(x0 + 42.0, y + 12.0, w, 12.0), 6.0)] {
                            // 一行比一行晚一点，看起来往下流
                            if live { g.shine(r, rad, ((t / 1.3 - i as f32 * 0.09).rem_euclid(1.0) * 1.25).min(1.0)); } else { g.fill(r, rad, g.track()); }
                        }
                    }
                }
                g.clip(None);
                y += see + 6.0;
            }
        }
        g.fill(R::new(x0 + 4.0, y, cw - 8.0, 1.0), 0.0, g.line());
        y += 5.0;
        if st.why.is_some() { link(&mut y, hits, t!("wifi.system"), "ms-availablenetworks:"); }
        link(&mut y, hits, t!("wifi.settings"), "ms-settings:network-wifi");
        (w, y + 8.0 - M, max)
    }
}
fn hex(b: &[u8]) -> String { b.iter().map(|b| format!("{b:02x}")).collect() }

/// 自检用的假数据
#[cfg(feature = "shot")]
pub fn fake(k: &str) {
    let n = |name: &str, bars, lock, saved: bool, on| Net { ssid: name.as_bytes().to_vec(), name: name.into(), bars, lock, saved: if saved { name.into() } else { String::new() }, on };
    let mut s = State { on: Some(true), nets: tidy(vec![n("我的网络", 4, Lock::Wpa2(false), true, true), n("Office-5G", 3, Lock::Sae, true, false), n("咖啡馆 Free", 2, Lock::Open, false, false), n("Neighbor", 4, Lock::Wpa2(false), false, false), n("名字特别特别特别特别特别长的一个无线网络", 1, Lock::Other, false, false)]), ..Default::default() };
    match k {
        "off" => { s.on = Some(false); s.nets.clear(); }
        "denied" => { s.why = Some(Why::Denied); s.nets.clear(); }
        "busy" => s.busy = Some(b"Neighbor".to_vec()),
        "fail" => s.fail = Some((b"Neighbor".to_vec(), t!("wifi.err.key").into())),
        "portal" => s.portal = true,
        "first" => { (s.scan, s.first) = (true, true); s.nets.retain(|n| n.on); }
        "blank" => { (s.scan, s.first, s.on) = (true, true, None); s.nets.clear(); }
        "again" => s.scan = true,
        "many" => s.nets = tidy((0..30).map(|i| n(&format!("Net {i:02}"), (i % 4 + 1) as u8, Lock::Wpa2(false), i < 5, i == 0)).collect()),
        _ => {}
    }
    stop();
    GEN.fetch_add(1, SeqCst);
    *STATE.lock().unwrap() = s;
}

#[cfg(test)]
mod tests {
    use super::*;
    fn net(name: &str, bars: u8, lock: Lock, saved: &str, on: bool) -> Net { Net { ssid: name.as_bytes().to_vec(), name: name.into(), bars, lock, saved: saved.into(), on } }
    #[test]
    fn merges() {
        let v = tidy(vec![net("b", 4, Lock::Wpa2(false), "", false), net("a", 2, Lock::Wpa2(false), "", false), net("a", 3, Lock::Wpa2(false), "a", true), net("c", 1, Lock::Open, "c", false)]);
        assert_eq!(v.iter().map(|n| (n.name.as_str(), n.bars, n.saved.as_str(), n.on)).collect::<Vec<_>>(), [("a", 3, "a", true), ("c", 1, "c", false), ("b", 4, "", false)]);
    }
    #[test]
    fn fills_from_last_time() {
        let old = [net("a", 4, Lock::Open, "a", true), net("b", 2, Lock::Sae, "", false)];
        // 查到的以新的为准；上次连着的不算还连着
        let v = fill(vec![net("b", 3, Lock::Sae, "", true)], &old);
        assert_eq!(v.iter().map(|n| (n.name.as_str(), n.bars, n.on)).collect::<Vec<_>>(), [("b", 3, true), ("a", 4, false)]);
        assert_eq!(fill(v.clone(), &[]), v);
    }
    #[test]
    fn keys() {
        assert!(key_ok("12345678") && key_ok(&"a".repeat(63)) && key_ok(&"0F".repeat(32)));
        assert!(!key_ok("1234567") && !key_ok(&"z".repeat(64)) && !key_ok("密码密码密码") && !key_ok(""));
    }
    #[test]
    fn locks() {
        assert_eq!((Lock::of(false, 1, 0), Lock::of(true, 1, 1), Lock::of(true, 7, 4), Lock::of(true, 6, 4), Lock::of(true, 9, 4)), (Lock::Open, Lock::Other, Lock::Wpa2(false), Lock::Other, Lock::Sae));
    }
    #[test]
    fn profiles() {
        let x = profile(&net("A&B", 1, Lock::Wpa2(false), "", false), Some("<pass>'1")).unwrap();
        assert!(x.contains("<name>A&amp;B</name>") && x.contains("<hex>412642</hex>") && x.contains("<keyMaterial>&lt;pass&gt;&apos;1</keyMaterial>"));
        assert!(profile(&net("x", 1, Lock::Wpa2(false), "", false), None).is_none() && profile(&net("x", 1, Lock::Other, "", false), None).is_none());
        assert!(profile(&net("x", 1, Lock::Open, "", false), None).unwrap().contains("<connectionMode>manual"));
    }
    /// 本机才能跑：读列表；各种加密的配置都让系统校验一遍，用的是不存在的网络名，存完立刻删掉。不连接、不断开
    #[test]
    #[ignore]
    fn live() {
        unsafe {
            let (mut h, mut v) = (HANDLE::default(), 0);
            assert_eq!(WlanOpenHandle(2, None, &mut v, &mut h), 0);
            let id = adapter(h).unwrap();
            let l = list(h, &id).unwrap();
            println!("网络 {} 个，已连接 {}，保存过 {}，加密 {:?}", l.len(), l.iter().filter(|n| n.on).count(), l.iter().filter(|n| !n.saved.is_empty()).count(), l.iter().map(|n| n.lock).collect::<Vec<_>>());
            for (i, k) in [Lock::Open, Lock::Owe, Lock::Wpa(true), Lock::Wpa2(false), Lock::Sae].into_iter().enumerate() {
                let mut n = net(&format!("DeskGlaze-selftest-{i}"), 1, k, "", false);
                n.name += " & <测试>";
                n.ssid = n.name.as_bytes()[..30].to_vec();
                let r = save(h, &id, &profile(&n, Some("a<b>&'\"12345")).unwrap());
                let d = WlanDeleteProfile(h, &id, &HSTRING::from(&n.name), None);
                println!("{k:?} 保存 {r} 删除 {d}");
                assert_eq!((r, d), (0, 0), "{k:?}");
            }
            WlanCloseHandle(h, None);
        }
    }
}
