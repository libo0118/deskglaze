//! 系统状态与控制：音量、亮度、网络、电量、无线、输入法、主题、媒体、虚拟桌面、自启动。
use windows::core::{implement, interface, w, IUnknown, IUnknown_Vtbl, Interface, GUID, HRESULT, HSTRING, PCWSTR};
use windows::Devices::Radios::*;
use windows::Media::Control::*;
use windows::Win32::Foundation::*;
use windows::Win32::Media::Audio::Endpoints::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::Networking::WinSock::AF_UNSPEC;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::StructuredStorage::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Power::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::UI::Input::Ime::ImmGetDefaultIMEWnd;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const THEME: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
const DEVICE_NAME: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 14 };
const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");

fn reg_dw(k: PCWSTR, v: PCWSTR) -> Option<u32> {
    let (mut x, mut n) = (0u32, 4u32);
    unsafe { RegGetValueW(HKEY_CURRENT_USER, k, v, RRF_RT_REG_DWORD, None, Some(&mut x as *mut _ as _), Some(&mut n)) }.is_ok().then_some(x)
}
fn reg_bin(k: PCWSTR, v: PCWSTR) -> Vec<u8> {
    let mut b = vec![0u8; 4096];
    let mut n = b.len() as u32;
    let ok = unsafe { RegGetValueW(HKEY_CURRENT_USER, k, v, RRF_RT_REG_BINARY, None, Some(b.as_mut_ptr() as _), Some(&mut n)) }.is_ok();
    b.truncate(if ok { n as usize } else { 0 });
    b
}

pub fn transparency() -> bool { reg_dw(THEME, w!("EnableTransparency")).unwrap_or(1) != 0 }
/// 顶栏 / Dock 跟随「Windows 模式」
pub fn dark() -> bool {
    if cfg!(debug_assertions) && std::env::var_os("DESKGLAZE_DARK").is_some() { return true; }
    reg_dw(THEME, w!("SystemUsesLightTheme")).unwrap_or(1) == 0 }
pub fn set_dark(on: bool) {
    let v = (!on) as u32;
    unsafe {
        for n in [w!("SystemUsesLightTheme"), w!("AppsUseLightTheme")] {
            let _ = RegSetKeyValueW(HKEY_CURRENT_USER, THEME, n, REG_DWORD.0, Some(&v as *const _ as _), 4);
        }
        let s = w!("ImmersiveColorSet");
        let _ = SendNotifyMessageW(HWND_BROADCAST, WM_SETTINGCHANGE, WPARAM(0), LPARAM(s.0 as isize));
    }
}

pub fn autostart() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, w!("DeskGlaze"), RRF_RT_REG_SZ, None, None, None) }.is_ok()
}
pub fn set_autostart(on: bool) {
    unsafe {
        if on {
            let Ok(e) = std::env::current_exe() else { return };
            let s: Vec<u16> = format!("\"{}\"", e.display()).encode_utf16().chain([0]).collect();
            let _ = RegSetKeyValueW(HKEY_CURRENT_USER, RUN, w!("DeskGlaze"), REG_SZ.0, Some(s.as_ptr() as _), (s.len() * 2) as u32);
        } else {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, w!("DeskGlaze"));
        }
    }
}

/// 旧名的自启项换成新名，指向当前程序
pub fn migrate_autostart() {
    unsafe {
        if RegGetValueW(HKEY_CURRENT_USER, RUN, w!("PerfreeDock"), RRF_RT_REG_SZ, None, None, None).is_err() { return; }
        set_autostart(true);
        if autostart() { let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, w!("PerfreeDock")); }
    }
}

/// (桌面总数, 当前序号)
pub fn desktops() -> (usize, usize) {
    let k = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\VirtualDesktops");
    let (all, cur) = (reg_bin(k, w!("VirtualDesktopIDs")), reg_bin(k, w!("CurrentVirtualDesktop")));
    let n = (all.len() / 16).max(1);
    (n, all.chunks_exact(16).position(|c| c == cur).unwrap_or(0))
}
/// 虚拟桌面注册表变化时通知界面（事件驱动，不轮询）
pub fn watch_desktops(ui: HWND) {
    let ui = ui.0 as isize;
    let _ = std::thread::Builder::new().stack_size(64 * 1024).spawn(move || unsafe {
        let mut k = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\VirtualDesktops"), None, KEY_NOTIFY | KEY_READ, &mut k).is_err() { return; }
        while RegNotifyChangeKeyValue(k, true, REG_NOTIFY_CHANGE_LAST_SET | REG_NOTIFY_CHANGE_NAME, None, false).is_ok() {
            let _ = PostMessageW(Some(HWND(ui as _)), crate::WM_NOTE, WPARAM(crate::NOTE_STATUS), LPARAM(0));
            std::thread::sleep(std::time::Duration::from_millis(60));
        }
    });
}

// ---------- 声音 ----------

fn enumerator() -> Option<IMMDeviceEnumerator> { unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok() } }

#[implement(IAudioEndpointVolumeCallback)]
struct VolCb(isize);
impl IAudioEndpointVolumeCallback_Impl for VolCb_Impl {
    fn OnNotify(&self, _: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows::core::Result<()> {
        unsafe { PostMessageW(Some(HWND(self.0 as _)), crate::WM_NOTE, WPARAM(crate::NOTE_VOLUME), LPARAM(0)) }
    }
}
#[implement(IMMNotificationClient)]
struct DevCb(isize);
impl IMMNotificationClient_Impl for DevCb_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> windows::core::Result<()> { Ok(()) }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> windows::core::Result<()> { Ok(()) }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> windows::core::Result<()> { Ok(()) }
    fn OnDefaultDeviceChanged(&self, _: EDataFlow, r: ERole, _: &PCWSTR) -> windows::core::Result<()> {
        if r == eConsole { unsafe { let _ = PostMessageW(Some(HWND(self.0 as _)), crate::WM_NOTE, WPARAM(crate::NOTE_AUDIODEV), LPARAM(0)); } }
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> windows::core::Result<()> { Ok(()) }
}

pub struct Audio { en: IMMDeviceEnumerator, ep: Option<IAudioEndpointVolume>, meter: std::cell::OnceCell<Option<IAudioMeterInformation>>, cb: IAudioEndpointVolumeCallback, _dev: IMMNotificationClient }

impl Audio {
    pub fn new(ui: HWND) -> Option<Audio> {
        let en = enumerator()?;
        let dev: IMMNotificationClient = DevCb(ui.0 as isize).into();
        unsafe { let _ = en.RegisterEndpointNotificationCallback(&dev); }
        let mut a = Audio { en, ep: None, meter: Default::default(), cb: VolCb(ui.0 as isize).into(), _dev: dev };
        a.rebind();
        Some(a)
    }
    pub fn rebind(&mut self) {
        unsafe {
            if let Some(e) = self.ep.take() { let _ = e.UnregisterControlChangeNotify(&self.cb); }
            self.meter = Default::default();
            self.ep = self.en.GetDefaultAudioEndpoint(eRender, eConsole).and_then(|d| d.Activate(CLSCTX_ALL, None)).ok();
            if let Some(e) = &self.ep { let _ = e.RegisterControlChangeNotify(&self.cb); }
        }
    }
    /// 当前输出电平 0..1，给音乐动画用；首次调用才创建
    pub fn peak(&self) -> f32 {
        let m = self.meter.get_or_init(|| unsafe { self.en.GetDefaultAudioEndpoint(eRender, eConsole).and_then(|d| d.Activate(CLSCTX_ALL, None)).ok() });
        m.as_ref().and_then(|m| unsafe { m.GetPeakValue() }.ok()).unwrap_or(0.0)
    }
    /// (0..1, 静音)
    pub fn get(&self) -> Option<(f32, bool)> {
        let e = self.ep.as_ref()?;
        unsafe { Some((e.GetMasterVolumeLevelScalar().ok()?, e.GetMute().ok()?.as_bool())) }
    }
    pub fn set(&self, v: f32) {
        if let Some(e) = &self.ep {
            unsafe {
                let _ = e.SetMasterVolumeLevelScalar(v.clamp(0.0, 1.0), std::ptr::null());
                if v > 0.0 { let _ = e.SetMute(false, std::ptr::null()); }
            }
        }
    }
    pub fn mute(&self, m: bool) {
        if let Some(e) = &self.ep { unsafe { let _ = e.SetMute(m, std::ptr::null()); } }
    }
    /// 输出设备：(id, 名称, 是否默认)
    pub fn outputs(&self) -> Vec<(String, String, bool)> {
        let mut v = vec![];
        unsafe {
            let id = |d: &IMMDevice| d.GetId().ok().map(|p| { let s = p.to_string().unwrap_or_default(); CoTaskMemFree(Some(p.0 as _)); s });
            let cur = self.en.GetDefaultAudioEndpoint(eRender, eConsole).ok().and_then(|d| id(&d));
            let Ok(c) = self.en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else { return v };
            for i in 0..c.GetCount().unwrap_or(0) {
                let Ok(d) = c.Item(i) else { continue };
                let name = d.OpenPropertyStore(STGM_READ).and_then(|p| p.GetValue(&DEVICE_NAME)).ok().and_then(|p| {
                    let s = PropVariantToStringAlloc(&p).ok()?;
                    let r = s.to_string().ok();
                    CoTaskMemFree(Some(s.0 as _));
                    r
                });
                if let (Some(i), Some(n)) = (id(&d), name) {
                    let on = Some(&i) == cur.as_ref();
                    v.push((i, n, on));
                }
            }
        }
        v
    }
}

// 系统没有公开「切换默认输出设备」的接口，这是音频工具普遍使用的未公开接口；失败时不影响其他功能
#[interface("f8679f50-850a-41cf-9c72-430f290290c8")]
unsafe trait IPolicyConfig: IUnknown {
    fn m1(&self) -> HRESULT; fn m2(&self) -> HRESULT; fn m3(&self) -> HRESULT; fn m4(&self) -> HRESULT; fn m5(&self) -> HRESULT;
    fn m6(&self) -> HRESULT; fn m7(&self) -> HRESULT; fn m8(&self) -> HRESULT; fn m9(&self) -> HRESULT; fn m10(&self) -> HRESULT;
    fn set_default(&self, id: PCWSTR, role: ERole) -> HRESULT;
}
pub fn set_output(id: &str) {
    const CLSID: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
    unsafe {
        if let Ok(p) = CoCreateInstance::<_, IPolicyConfig>(&CLSID, None, CLSCTX_ALL) {
            let s = HSTRING::from(id);
            for r in [eConsole, eMultimedia, eCommunications] { let _ = p.set_default(PCWSTR(s.as_ptr()), r); }
        }
    }
}

// ---------- 亮度（内置屏） ----------

fn lcd<R>(f: impl FnOnce(HANDLE) -> Option<R>) -> Option<R> {
    unsafe {
        let h = CreateFileW(w!("\\\\.\\LCD"), (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None).ok()?;
        let r = f(h);
        let _ = CloseHandle(h);
        r
    }
}
pub fn brightness() -> Option<f32> {
    lcd(|h| unsafe {
        let mut b = [0u8; 3];
        let mut n = 0;
        DeviceIoControl(h, 0x23_0498, None, 0, Some(b.as_mut_ptr() as _), 3, Some(&mut n), None).ok()?;
        (n == 3).then(|| if on_ac() { b[1] } else { b[2] } as f32 / 100.0)
    })
}
pub fn set_brightness(v: f32) {
    let p = (v.clamp(0.01, 1.0) * 100.0).round() as u8;
    lcd(|h| unsafe {
        let b = [3u8, p, p];
        DeviceIoControl(h, 0x23_049C, Some(b.as_ptr() as _), 3, None, 0, None, None).ok()
    });
}

// ---------- 电源 ----------

fn power() -> SYSTEM_POWER_STATUS {
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { let _ = GetSystemPowerStatus(&mut s); }
    s
}
fn on_ac() -> bool { power().ACLineStatus == 1 }
/// 系统是否处于省电模式
pub fn saver() -> bool { power().SystemStatusFlag == 1 }
/// (百分比, 接通电源)；台式机返回 None
pub struct Battery { pub pct: u8, pub ac: bool, pub charging: bool, /** 充满或用完还要多少秒 */ pub left: Option<u64>, pub watt: f32 }
impl Battery {
    pub fn note(&self) -> String {
        let t = self.left.map(crate::monitor::span);
        match (self.ac, self.charging, t) {
            (true, true, Some(t)) => t!("battery.charging.left", t),
            (true, true, None) => t!("battery.charging").into(),
            (true, false, _) => if self.pct >= 95 { t!("battery.full").into() } else { t!("battery.idle").into() },
            (false, _, Some(t)) => t!("battery.left", t),
            _ => t!("battery.using").into(),
        }
    }
}
/// 电池详情；没有电池返回 None
pub fn battery_info() -> Option<Battery> {
    use windows::Win32::System::Power::*;
    let (pct, ac) = battery()?;
    let mut s = SYSTEM_BATTERY_STATE::default();
    let ok = unsafe { CallNtPowerInformation(SystemBatteryState, None, 0, Some(&mut s as *mut _ as _), size_of::<SYSTEM_BATTERY_STATE>() as u32) }.is_ok();
    if !ok { return Some(Battery { pct, ac, charging: false, left: None, watt: 0.0 }); }
    // 单位毫瓦 / 毫瓦时；放电时为负。刚插拔电源时读不到，为 0x80000000
    let rate = if s.Rate == 0x8000_0000 { 0 } else { s.Rate as i32 };
    let charging = s.Charging && rate > 0;
    let left = if charging { Some((s.MaxCapacity.saturating_sub(s.RemainingCapacity)) as u64 * 3600 / rate as u64) } else { Some(s.EstimatedTime as u64).filter(|t| *t > 0 && *t < 86400 * 4) };
    Some(Battery { pct, ac, charging, left: left.filter(|t| *t > 0), watt: rate.unsigned_abs() as f32 / 1000.0 })
}
pub fn battery() -> Option<(u8, bool)> {
    let s = power();
    (s.BatteryFlag & 128 == 0 && s.BatteryLifePercent <= 100).then_some((s.BatteryLifePercent, s.ACLineStatus == 1))
}

// ---------- 网络 ----------

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Net { Off, Wifi, Wired }

/// 看系统路由表里默认路由走哪块网卡；只查本机，不发任何数据包
pub fn net() -> Net {
    unsafe {
        let mut idx = 0u32;
        if GetBestInterface(0x0808_0808, &mut idx) != 0 { return Net::Off; }
        let mut r = MIB_IF_ROW2 { InterfaceIndex: idx, ..Default::default() };
        if GetIfEntry2(&mut r).is_err() { return Net::Wired; }
        if r.Type == 71 { return Net::Wifi; }
        if r.Type == 6 && r.InterfaceAndOperStatusFlags._bitfield & 1 != 0 { return Net::Wired; }
        // VPN / 虚拟网卡：看看物理无线网卡是否在线
        let mut t = std::ptr::null_mut();
        let mut wifi = false;
        if GetIfTable2(&mut t).is_ok() {
            let rows = std::slice::from_raw_parts((*t).Table.as_ptr(), (*t).NumEntries as usize);
            wifi = rows.iter().any(|r| r.Type == 71 && r.InterfaceAndOperStatusFlags._bitfield & 1 != 0 && r.OperStatus.0 == 1);
            FreeMibTable(t as _);
        }
        if wifi { Net::Wifi } else { Net::Wired }
    }
}
unsafe extern "system" fn ip_changed(ctx: *const core::ffi::c_void, _: *const MIB_IPINTERFACE_ROW, _: MIB_NOTIFICATION_TYPE) {
    let _ = PostMessageW(Some(HWND(ctx as _)), crate::WM_NOTE, WPARAM(crate::NOTE_STATUS), LPARAM(0));
}
/// 最近一次后台查询的结果
pub static NET: std::sync::Mutex<Net> = std::sync::Mutex::new(Net::Off);
/// 睡眠唤醒、断网时网卡查询可能要等驱动，不能放在界面线程。查询期间又有请求则结束后再查一次
pub fn net_async(ui: HWND) {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    static WANT: AtomicUsize = AtomicUsize::new(0);
    if WANT.fetch_add(1, SeqCst) > 0 { return; }
    let ui = ui.0 as isize;
    let r = std::thread::Builder::new().stack_size(128 * 1024).spawn(move || loop {
        let n = WANT.load(SeqCst);
        let v = net();
        *NET.lock().unwrap() = v;
        unsafe { let _ = PostMessageW(Some(HWND(ui as _)), crate::WM_NOTE, WPARAM(crate::NOTE_NET), LPARAM(0)); }
        if WANT.compare_exchange(n, 0, SeqCst, SeqCst).is_ok() { return; }
    });
    if r.is_err() { WANT.store(0, SeqCst); }
}
pub fn watch_net(ui: HWND) {
    let mut h = HANDLE::default();
    unsafe { let _ = NotifyIpInterfaceChange(AF_UNSPEC, Some(ip_changed), Some(ui.0 as _), false, &mut h); }
}

/// 在工作线程（MTA）调用：(Wi-Fi 开, 蓝牙开)；None 表示没有该硬件
pub fn radios() -> (Option<bool>, Option<bool>) {
    let mut r = (None, None);
    if let Some(l) = Radio::GetRadiosAsync().ok().and_then(|o| o.join().ok()) {
        for x in l {
            let on = x.State().map(|s| s == RadioState::On).unwrap_or(false);
            match x.Kind() { Ok(RadioKind::WiFi) => r.0 = Some(on), Ok(RadioKind::Bluetooth) => r.1 = Some(on), _ => {} }
        }
    }
    r
}
pub fn set_radio(wifi: bool, on: bool) {
    let want = if wifi { RadioKind::WiFi } else { RadioKind::Bluetooth };
    let _ = Radio::RequestAccessAsync().and_then(|o| o.join());
    if let Some(l) = Radio::GetRadiosAsync().ok().and_then(|o| o.join().ok()) {
        for x in l {
            if x.Kind() == Ok(want) { let _ = x.SetStateAsync(if on { RadioState::On } else { RadioState::Off }).and_then(|o| o.join()); }
        }
    }
}

// ---------- 媒体（在工作线程调用） ----------

#[derive(Clone, Default, Debug)]
pub struct Media { pub title: String, pub artist: String, pub playing: bool }

fn session() -> Option<GlobalSystemMediaTransportControlsSession> {
    GlobalSystemMediaTransportControlsSessionManager::RequestAsync().ok()?.join().ok()?.GetCurrentSession().ok()
}
pub fn media() -> Option<Media> {
    let s = session()?;
    let p = s.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
    let playing = s.GetPlaybackInfo().and_then(|i| i.PlaybackStatus()).ok() == Some(GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing);
    let m = Media { title: p.Title().unwrap_or_default().to_string(), artist: p.Artist().unwrap_or_default().to_string(), playing };
    (!m.title.is_empty()).then_some(m)
}
pub fn media_cmd(c: u8) {
    let Some(s) = session() else { return };
    let _ = match c { 0 => s.TrySkipPreviousAsync(), 1 => s.TryTogglePlayPauseAsync(), _ => s.TrySkipNextAsync() }.and_then(|o| o.join());
}

// ---------- 输入法 ----------

/// 前台窗口的输入状态：「中」「英」或语言缩写
pub fn ime(fg: HWND) -> String {
    unsafe {
        let tid = GetWindowThreadProcessId(fg, None);
        let mut gi = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        let f = if GetGUIThreadInfo(tid, &mut gi).is_ok() && !gi.hwndFocus.0.is_null() { gi.hwndFocus } else { fg };
        let lang = GetKeyboardLayout(GetWindowThreadProcessId(f, None)).0 as usize & 0x3FF;
        match lang {
            0x04 => {
                let iw = ImmGetDefaultIMEWnd(f);
                if iw.0.is_null() { return "中".into(); }
                let ask = |c: usize| {
                    let mut r = 0usize;
                    let ok = SendMessageTimeoutW(iw, 0x283, WPARAM(c), LPARAM(0), SMTO_ABORTIFHUNG, 60, Some(&mut r)).0 != 0;
                    ok.then_some(r)
                };
                // 第一问已经说明是英文时不再问第二次：每问一次都要跨进程等对方回答
                if ask(5) == Some(0) { return "英".into(); }
                match ask(1) { Some(m) if m & 1 == 0 => "英", _ => "中" }.into()
            }
            0x09 => "ENG".into(),
            0x11 => "あ".into(),
            0x12 => "가".into(),
            _ => "⌨".into(),
        }
    }
}

// ---------- 全局快捷键 ----------

/// 「ctrl+alt+t」→ (修饰键, 虚拟键码)。除 F1-F24 外必须带修饰键；单独的「win」见 winkey.rs
pub fn parse_hotkey(s: &str) -> Option<(u32, u32)> {
    if s.trim().eq_ignore_ascii_case("win") { return Some((MOD_WIN.0, crate::winkey::TAP.0 as u32)); }
    let (mut m, mut k) = (0, None);
    for p in s.to_lowercase().split('+').map(str::trim) {
        match p {
            "alt" => m |= MOD_ALT.0,
            "ctrl" => m |= MOD_CONTROL.0,
            "shift" => m |= MOD_SHIFT.0,
            "win" => m |= MOD_WIN.0,
            _ if k.is_some() => return None,
            _ => k = Some(match p {
                "space" => VK_SPACE.0 as u32, "tab" => VK_TAB.0 as u32, "enter" => VK_RETURN.0 as u32,
                "left" => VK_LEFT.0 as u32, "right" => VK_RIGHT.0 as u32, "up" => VK_UP.0 as u32, "down" => VK_DOWN.0 as u32, "`" => VK_OEM_3.0 as u32,
                _ if p.len() == 1 && p.as_bytes()[0].is_ascii_alphanumeric() => p.as_bytes()[0].to_ascii_uppercase() as u32,
                _ => { let n: u32 = p.strip_prefix('f')?.parse().ok().filter(|n| (1..=24).contains(n))?; VK_F1.0 as u32 + n - 1 }
            }),
        }
    }
    let k = k?;
    (m != 0 || (VK_F1.0 as u32..=VK_F24.0 as u32).contains(&k)).then_some((m, k))
}

// ---------- 电源菜单 ----------

pub fn lock() { unsafe { let _ = windows::Win32::System::Shutdown::LockWorkStation(); } }
pub fn sleep() {
    std::thread::spawn(|| unsafe {
        let mut c = SYSTEM_POWER_CAPABILITIES::default();
        // 新式待机（S0）机器没有传统睡眠，关闭屏幕即进入待机
        if GetPwrCapabilities(&mut c) && (c.AoAc || !c.SystemS3) {
            let _ = SendNotifyMessageW(GetShellWindow(), WM_SYSCOMMAND, WPARAM(SC_MONITORPOWER as usize), LPARAM(2));
            return;
        }
        shutdown_privilege();
        if !SetSuspendState(false, false, false) { crate::config::log("睡眠失败"); }
    });
}
unsafe fn shutdown_privilege() {
    use windows::Win32::Security::*;
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    let mut t = HANDLE::default();
    if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut t).is_err() { return; }
    let mut p = TOKEN_PRIVILEGES { PrivilegeCount: 1, ..Default::default() };
    p.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
    if LookupPrivilegeValueW(None, w!("SeShutdownPrivilege"), &mut p.Privileges[0].Luid).is_ok() {
        let _ = AdjustTokenPrivileges(t, false, Some(&p), 0, None, None);
    }
    let _ = CloseHandle(t);
}
/// 走系统自带 shutdown.exe：正常关闭流程，应用仍可提示保存
pub fn shutdown(arg: &'static str) {
    use std::os::windows::process::CommandExt;
    let mut c = std::process::Command::new("shutdown.exe");
    c.arg(arg);
    if arg != "/l" { c.args(["/t", "0"]); }
    let _ = c.creation_flags(0x0800_0000).spawn();
}

#[allow(dead_code)]
fn _unused(_: &IUnknown, _: &IUnknown_Vtbl) -> Option<()> { let _ = <IUnknown as Interface>::IID; None }

#[cfg(test)]
mod tests {
    use super::parse_hotkey;
    #[test]
    fn hotkeys() {
        assert_eq!(parse_hotkey("Ctrl + Alt + T"), Some((3, 0x54)));
        assert_eq!(parse_hotkey("alt+space"), Some((1, 0x20)));
        assert_eq!(parse_hotkey("f12"), Some((0, 0x7B)));
        assert_eq!((parse_hotkey(" Win "), parse_hotkey("win+e")), (Some((8, 0xE8)), Some((8, 0x45))));
        for bad in ["t", "ctrl", "ctrl+t+y", "ctrl+f99", "", "ctrl+啊"] { assert_eq!(parse_hotkey(bad), None, "{bad}"); }
    }
}
