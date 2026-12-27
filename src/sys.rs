//! 系统状态与控制：音量、亮度、网络、电量、无线、输入法、主题、媒体、虚拟桌面。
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
use windows::Win32::UI::TextServices::{CLSID_TF_InputProcessorProfiles, ITfInputProcessorProfileMgr, GUID_TFCAT_TIP_KEYBOARD, TF_INPUTPROCESSORPROFILE, TF_PROFILETYPE_INPUTPROCESSOR};
use windows::Win32::UI::WindowsAndMessaging::*;

const THEME: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
const DEVICE_NAME: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 14 };

fn reg_dw(k: PCWSTR, v: PCWSTR) -> Option<u32> {
    let (mut x, mut n) = (0u32, 4u32);
    unsafe { RegGetValueW(HKEY_CURRENT_USER, k, v, RRF_RT_REG_DWORD, None, Some(&mut x as *mut _ as _), Some(&mut n)) }.is_ok().then_some(x)
}
/// Windows「设置 → 辅助功能 → 文本大小」，1 是没改过
pub fn text_scale() -> f32 { reg_dw(w!("Software\\Microsoft\\Accessibility"), w!("TextScaleFactor")).unwrap_or(100).clamp(100, 225) as f32 / 100.0 }
fn reg_bin(k: PCWSTR, v: PCWSTR) -> Vec<u8> {
    let mut b = vec![0u8; 4096];
    let mut n = b.len() as u32;
    let ok = unsafe { RegGetValueW(HKEY_CURRENT_USER, k, v, RRF_RT_REG_BINARY, None, Some(b.as_mut_ptr() as _), Some(&mut n)) }.is_ok();
    b.truncate(if ok { n as usize } else { 0 });
    b
}

/// Windows 11 从 22000 起；读不到时当作新系统
pub fn win10() -> bool {
    static OLD: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OLD.get_or_init(|| {
        let mut b = [0u16; 16];
        let mut n = size_of_val(&b) as u32;
        let ok = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"), w!("CurrentBuildNumber"), RRF_RT_REG_SZ, None, Some(b.as_mut_ptr() as _), Some(&mut n)) }.is_ok();
        ok && String::from_utf16_lossy(&b).trim_end_matches('\0').parse::<u32>().is_ok_and(|v| v < 22000)
    })
}
/// 系统主题色，0xAABBGGRR
pub fn accent_menu() -> Option<u32> { reg_dw(w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent"), w!("AccentColorMenu")) }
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

/// (桌面总数, 当前序号)
pub fn desktops() -> (usize, usize) {
    let k = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\VirtualDesktops");
    let (all, mut cur) = (reg_bin(k, w!("VirtualDesktopIDs")), reg_bin(k, w!("CurrentVirtualDesktop")));
    // Windows 10 按登录会话分开存
    if win10() {
        let mut id = 0u32;
        unsafe { let _ = windows::Win32::System::RemoteDesktop::ProcessIdToSessionId(std::process::id(), &mut id); }
        let k = HSTRING::from(format!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\SessionInfo\\{id}\\VirtualDesktops"));
        let v = reg_bin(PCWSTR(k.as_ptr()), w!("CurrentVirtualDesktop"));
        if !v.is_empty() { cur = v; }
    }
    let n = (all.len() / 16).max(1);
    (n, all.chunks_exact(16).position(|c| c == cur).unwrap_or(0))
}
/// 虚拟桌面注册表变化时通知界面（事件驱动，不轮询）
pub fn watch_desktops(ui: HWND) {
    watch_key(ui, w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\VirtualDesktops"));
    if win10() { watch_key(ui, w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\SessionInfo")); }
}
fn watch_key(ui: HWND, key: PCWSTR) {
    let (ui, key) = (ui.0 as isize, key.0 as usize);
    let _ = std::thread::Builder::new().stack_size(64 * 1024).spawn(move || unsafe {
        let mut k = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(key as _), None, KEY_NOTIFY | KEY_READ, &mut k).is_err() { return; }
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

/// 可以单独看网速的网卡。用名字认：VPN 每次连接都会换一块新网卡，名字不变
pub struct Nic { pub name: String, pub desc: String, pub up: bool }
/// 最近一次后台列出的网卡，连着的在前
pub static NICS: std::sync::Mutex<Vec<Nic>> = std::sync::Mutex::new(vec![]);
/// 在后台列出网卡（可能要等驱动），查询期间的请求合并到同一线程再查一次。
pub fn nics_async(ui: HWND) {
    use std::sync::atomic::{AtomicBool, Ordering::{AcqRel, Acquire, Release}};
    static BUSY: AtomicBool = AtomicBool::new(false);
    static PENDING: AtomicBool = AtomicBool::new(false);
    // 先登记请求，再看有没有线程能接手。
    PENDING.store(true, Release);
    if BUSY.swap(true, AcqRel) { return; }
    // 把守卫交给闭包，创建线程失败或查询时 panic 都会复位。
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) { PENDING.store(false, Release); BUSY.store(false, Release); }
    }
    let reset = Reset;
    let ui = ui.0 as isize;
    let _ = std::thread::Builder::new().stack_size(128 * 1024).spawn(move || {
        loop {
            while PENDING.swap(false, AcqRel) {
                let v = nics();
                *NICS.lock().unwrap() = v;
                unsafe { let _ = PostMessageW(Some(HWND(ui as _)), crate::WM_NOTE, WPARAM(crate::NOTE_NICS), LPARAM(0)); }
            }
            // 检查完到交还 BUSY 之间也可能来了请求。没人接手就自己接着查。
            BUSY.swap(false, AcqRel);
            if !PENDING.load(Acquire) || BUSY.swap(true, AcqRel) { break; }
        }
        // 已交还 BUSY，不能再清掉下一次查询的状态。
        std::mem::forget(reset);
    });
}
fn nics() -> Vec<Nic> {
    let mut v = vec![];
    unsafe {
        let mut t = std::ptr::null_mut();
        if GetIfTable2(&mut t).is_err() { return v; }
        for r in std::slice::from_raw_parts((*t).Table.as_ptr(), (*t).NumEntries as usize) {
            let text = |s: &[u16]| String::from_utf16_lossy(s.split(|c| *c == 0).next().unwrap_or(&[]));
            let name = text(&r.Alias);
            if nic_ok(&name, r.Type, r.InterfaceAndOperStatusFlags._bitfield, r.OperStatus.0) { v.push(Nic { name, desc: text(&r.Description), up: r.OperStatus.0 == 1 }); }
        }
        FreeMibTable(t as _);
    }
    v.sort_by(|a, b| (!a.up, &a.name).cmp(&(!b.up, &b.name)));
    v
}
/// 只留「网络连接」里看得到的：去掉筛选器、回环、隧道、已经不在的，以及系统隐藏的（名字带 *，主人起不了这样的名字）
fn nic_ok(name: &str, kind: u32, flags: u8, oper: i32) -> bool { flags & 2 == 0 && !matches!(kind, 24 | 131) && oper != 6 && !name.is_empty() && !name.contains('*') }
/// 网卡的 (标识, 收到, 发出) 字节数；名字为空时取正在上网的那块
pub fn octets(nic: &str) -> Option<(u64, u64, u64)> {
    let mut r = MIB_IF_ROW2::default();
    unsafe {
        let e = if nic.is_empty() { GetBestInterface(0x0808_0808, &mut r.InterfaceIndex) } else { ConvertInterfaceAliasToLuid(&HSTRING::from(nic), &mut r.InterfaceLuid).0 };
        if e != 0 || GetIfEntry2(&mut r).is_err() { return None; }
        Some((r.InterfaceLuid.Value, r.InOctets, r.OutOctets))
    }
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

/// 正在用的输入法：语言、输入法、它的哪一种方案。键盘布局和老式（IMM）输入法没有后两项，用 hkl 区分
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Tip { pub lang: u16, clsid: GUID, profile: GUID, hkl: u32 }

/// 整个桌面当前的输入法。
/// 系统按线程记着这个值，线程第一次问过之后，别处按 Win+空格 换了它也不更新；
/// 只有新线程（且是单线程套间）问到的才是现在的，所以每次都另开一个
pub fn tip() -> Option<Tip> {
    // 开着「为每个应用窗口使用不同的输入法」时，问到的不一定是前台窗口的：宁可不画图标也不画错
    let mut own = windows::core::BOOL(0);
    if unsafe { SystemParametersInfoW(SPI_GETTHREADLOCALINPUTSETTINGS, 0, Some(&mut own as *mut _ as _), Default::default()) }.is_ok() && own.as_bool() { return None; }
    std::thread::Builder::new().stack_size(256 * 1024).spawn(|| unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().ok()?;
        let r = (|| {
            let m: ITfInputProcessorProfileMgr = CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER).ok()?;
            let mut p = TF_INPUTPROCESSORPROFILE::default();
            m.GetActiveProfile(&GUID_TFCAT_TIP_KEYBOARD, &mut p).ok()?;
            let tip = p.dwProfileType == TF_PROFILETYPE_INPUTPROCESSOR;
            Some(Tip { lang: p.langid, clsid: if tip { p.clsid } else { GUID::zeroed() }, profile: if tip { p.guidProfile } else { GUID::zeroed() }, hkl: if tip { 0 } else { p.hkl.0 as usize as u32 } })
        })();
        CoUninitialize();
        r
    }).ok()?.join().ok()?
}

/// 最后一次键盘鼠标操作：(时刻, 过去了多少毫秒)
pub fn last_input() -> (u32, u32) {
    let mut l = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, ..Default::default() };
    unsafe { let _ = GetLastInputInfo(&mut l); (l.dwTime, windows::Win32::System::SystemInformation::GetTickCount().wrapping_sub(l.dwTime)) }
}

/// 注册表里的一段文字，空的当作没有
fn reg_text(root: HKEY, k: &HSTRING, v: PCWSTR) -> Option<String> {
    let mut b = [0u16; 520];
    let mut n = size_of_val(&b) as u32;
    unsafe { RegGetValueW(root, k, v, RRF_RT_REG_SZ, None, Some(b.as_mut_ptr() as _), Some(&mut n)) }.ok().ok()?;
    Some(String::from_utf16_lossy(&b[..b.iter().position(|c| *c == 0)?])).filter(|s| !s.is_empty())
}
/// 老式（IMM）输入法的登记位置；普通键盘布局不是输入法，没有
fn imm_key(hkl: u32) -> Option<HSTRING> { (hkl >> 28 == 0xE).then(|| HSTRING::from(format!("SYSTEM\\CurrentControlSet\\Control\\Keyboard Layouts\\{hkl:08x}"))) }
fn tip_key(t: &Tip) -> HSTRING { HSTRING::from(format!("SOFTWARE\\Microsoft\\CTF\\TIP\\{{{:?}}}\\LanguageProfile\\0x{:08x}\\{{{:?}}}", t.clsid, t.lang, t.profile)) }

/// 输入法的名字，短到放得进顶栏；普通键盘布局则为空
pub fn tip_name(t: &Tip) -> String {
    let full = if t.clsid == GUID::zeroed() {
        imm_key(t.hkl).and_then(|k| reg_text(HKEY_LOCAL_MACHINE, &k, w!("Layout Text")))
    } else {
        let k = tip_key(t);
        [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER].into_iter().find_map(|root| {
            // 「@文件,-编号」是跟着系统语言走的名字
            let local = reg_text(root, &k, w!("Display Description")).and_then(|s| {
                if !s.starts_with('@') { return Some(s); }
                let mut b = [0u16; 128];
                unsafe { windows::Win32::UI::Shell::SHLoadIndirectString(&HSTRING::from(&s), &mut b, None) }.ok()?;
                Some(String::from_utf16_lossy(&b[..b.iter().position(|c| *c == 0)?])).filter(|s| !s.is_empty())
            });
            local.or_else(|| reg_text(root, &k, w!("Description")))
        })
    };
    short_ime(&full.unwrap_or_default())
}
/// 去掉「中文(简体) - 」「输入法」「Microsoft」这些不用来区分的字，最多留 5 个汉字宽
fn short_ime(s: &str) -> String {
    let all = s.rsplit(" - ").next().unwrap_or(s).trim();
    let mut s = all.strip_prefix("Microsoft ").unwrap_or(all);
    for t in ["输入法", "Input Method", "IME"] { if let Some((a, _)) = s.split_once(t) { s = a.trim(); } }
    if s.is_empty() { s = all; }
    let mut n = 0;
    s.chars().take_while(|c| { n += if c.is_ascii() { 1 } else { 2 }; n <= 10 }).collect::<String>().trim_end().into()
}

/// 输入法安装时登记的图标，写成「文件|序号」；没登记则为空。老式输入法的图标在它自己的文件里
pub fn tip_icon(t: &Tip) -> String {
    if t.clsid == GUID::zeroed() {
        let f = imm_key(t.hkl).and_then(|k| reg_text(HKEY_LOCAL_MACHINE, &k, w!("Ime File")));
        return f.map(|f| format!("{}\\System32\\{f}|0", std::env::var("SystemRoot").unwrap_or("C:\\Windows".into()))).unwrap_or_default();
    }
    let k = tip_key(t);
    [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER].into_iter().find_map(|root| {
        let f = reg_text(root, &k, w!("IconFile"))?;
        let (mut i, mut n) = (0u32, 4u32);
        let _ = unsafe { RegGetValueW(root, &k, w!("IconIndex"), RRF_RT_REG_DWORD, None, Some(&mut i as *mut _ as _), Some(&mut n)) };
        Some(format!("{f}|{}", i as i32))
    }).unwrap_or_default()
}

/// 前台窗口的键盘语言（主语言编号）
fn lang_of(h: HWND) -> usize { unsafe { GetKeyboardLayout(GetWindowThreadProcessId(h, None)).0 as usize & 0x3FF } }
fn focus_of(fg: HWND) -> HWND {
    unsafe {
        let mut gi = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        if GetGUIThreadInfo(GetWindowThreadProcessId(fg, None), &mut gi).is_ok() && !gi.hwndFocus.0.is_null() { gi.hwndFocus } else { fg }
    }
}
/// 这个输入法和前台窗口的语言对得上
pub fn tip_fits(t: &Tip, fg: HWND) -> bool { t.lang as usize & 0x3FF == lang_of(focus_of(fg)) }

/// 前台窗口的输入状态：「中」「英」或语言缩写
pub fn ime(fg: HWND) -> String {
    unsafe {
        let f = focus_of(fg);
        match lang_of(f) {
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
/// 电脑支持、并且开启了休眠
pub fn can_hibernate() -> bool {
    let mut c = SYSTEM_POWER_CAPABILITIES::default();
    unsafe { GetPwrCapabilities(&mut c) && c.SystemS4 && c.HiberFilePresent }
}
pub fn hibernate() {
    std::thread::spawn(|| unsafe {
        shutdown_privilege();
        if !SetSuspendState(true, false, false) { crate::config::log("休眠失败"); }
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
    use super::{nic_ok, nics, octets, parse_hotkey};
    #[test]
    fn adapters() {
        assert!(nic_ok("以太网", 6, 5, 2) && nic_ok("WLAN", 71, 5, 1) && nic_ok("wg0", 53, 0, 1));
        // 筛选器、回环、隧道、不在的、系统隐藏的
        for (n, k, f, o) in [("以太网-QoS-0000", 6, 7, 1), ("Loopback", 24, 0, 1), ("Teredo", 131, 0, 1), ("本地连接", 53, 0, 6), ("本地连接* 9", 6, 0, 1), ("", 6, 5, 1)] { assert!(!nic_ok(n, k, f, o), "{n}"); }
        // 列出来的按名字都能读到流量，不同的网卡标识不同
        let mut v: Vec<u64> = nics().iter().map(|n| octets(&n.name).unwrap_or_else(|| panic!("{}", n.name)).0).collect();
        let n = v.len();
        v.sort();
        v.dedup();
        assert_eq!(v.len(), n);
        assert!(octets("没有这块网卡").is_none());
    }
    #[test]
    fn hotkeys() {
        assert_eq!(parse_hotkey("Ctrl + Alt + T"), Some((3, 0x54)));
        assert_eq!(parse_hotkey("alt+space"), Some((1, 0x20)));
        assert_eq!(parse_hotkey("f12"), Some((0, 0x7B)));
        assert_eq!((parse_hotkey(" Win "), parse_hotkey("win+e")), (Some((8, 0xE8)), Some((8, 0x45))));
        for bad in ["t", "ctrl", "ctrl+t+y", "ctrl+f99", "", "ctrl+啊"] { assert_eq!(parse_hotkey(bad), None, "{bad}"); }
    }
}

#[cfg(test)]
mod tip_tests {
    use super::*;
    #[test]
    fn ime_names_are_short() {
        for (a, b) in [("搜狗拼音输入法", "搜狗拼音"), ("微信输入法", "微信"), ("中文(简体) - 极品五笔输入法 2019", "极品五笔"), ("Microsoft Pinyin", "Pinyin"), ("微软拼音", "微软拼音"), ("Microsoft IME", "Microsoft"), ("输入法", "输入法"), ("", "")] {
            assert_eq!(short_ime(a), b, "{a}");
        }
    }
    #[test]
    fn old_style_imes_are_told_apart() {
        let t = |hkl| Tip { lang: 0x804, clsid: GUID::zeroed(), profile: GUID::zeroed(), hkl };
        assert!(t(0xE0200804) != t(0xE0210804));
        assert!(imm_key(0xE0200804).is_some_and(|k| k.to_string_lossy().ends_with("\\e0200804")));
        // 普通键盘布局没有图标和名字
        assert!(imm_key(0x08040804).is_none() && tip_icon(&t(0x04090409)).is_empty() && tip_name(&t(0x04090409)).is_empty());
    }
    /// 真的按 Win+空格 切走再切回来，要装着两个以上输入法，只手动运行：cargo test live_tip -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_tip() {
        unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); }
        let next = || { crate::tasks::keys(&[VK_LWIN, VK_SPACE]); std::thread::sleep(std::time::Duration::from_millis(1200)); tip() };
        let a = tip();
        let b = next();
        let mut c = next();
        for _ in 0..6 { if c == a { break; } c = next(); }
        let used = || unsafe {
            let mut t = [FILETIME::default(); 4];
            let [x, y, k, u] = &mut t;
            let _ = windows::Win32::System::Threading::GetProcessTimes(windows::Win32::System::Threading::GetCurrentProcess(), x, y, k, u);
            (t[2].dwLowDateTime as u64 + t[3].dwLowDateTime as u64) / 10
        };
        let (t, u) = (std::time::Instant::now(), used());
        for _ in 0..200 { tip(); }
        println!("{:?} -> {:?} -> {:?}；每次 {:?}，占处理器 {} 微秒", a.map(|t| tip_icon(&t)), b.map(|t| tip_icon(&t)), c.map(|t| tip_icon(&t)), t.elapsed() / 200, (used() - u) / 200);
        assert!(a.is_some() && a != b && a == c);
    }
}
