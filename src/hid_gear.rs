//! 2.4G / USB HID 与 Xbox 无线手柄电量探测（只读或公开协议）。
//!
//! 分三层覆盖，均在控制中心后台线程调用：
//! 1. 标准 USB HID Battery Strength（UsagePage 0x0006 / Usage 0x0020）：厂商无关，覆盖雷柏/CHERRY/Keychron 等；
//! 2. 主流公开 2.4G/USB 协议：Logitech HID++ 2.0、Razer 90B Feature Report、CompX 鼠标/键盘、AULA CB 33B、Sony DualSense/DS4；
//! 3. Xbox 无线手柄：动态加载 `xinput1_4.dll` 的 `XInputGetBatteryInformation`；
//! 对 2.4G 休眠鼠标保留 5 分钟缓存（接收器拔出即刻清除），避免静置十几秒后电量条闪烁消失。
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::{GUID, PCSTR, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
    SetupDiGetDeviceInterfaceDetailW, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT,
    SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W,
};
use windows::Win32::Devices::HumanInterfaceDevice::{
    HidD_FlushQueue, HidD_FreePreparsedData, HidD_GetAttributes, HidD_GetFeature, HidD_GetHidGuid,
    HidD_GetPreparsedData, HidD_GetProductString, HidD_SetFeature, HidP_Feature, HidP_GetButtonCaps,
    HidP_GetCaps, HidP_GetScaledUsageValue, HidP_GetUsageValue, HidP_GetValueCaps, HidP_Input,
    HidP_Output, HIDD_ATTRIBUTES, HIDP_BUTTON_CAPS, HIDP_CAPS, HIDP_VALUE_CAPS,
    PHIDP_PREPARSED_DATA,
};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_IO_PENDING, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_OVERLAPPED,
    FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

use crate::gear::{Gear, Kind};

const VID_LOGITECH: u16 = 0x046D;
const VID_RAZER: u16 = 0x1532;
const VID_SONY: u16 = 0x054C;
const VID_COMPX: u16 = 0x3554;
const VID_AULA_CB_WIRELESS: u16 = 0x089D;
const VID_AULA_CB_WIRED: u16 = 0x088D;

const USAGE_PAGE_GENERIC_DEVICE_CONTROLS: u16 = 0x0006;
const USAGE_BATTERY_STRENGTH: u16 = 0x0020;

const HID_SLEEP_GRACE_SECS: u64 = 5 * 60;
const HIDPP_SW_ID: u8 = 0x0A;

#[derive(Clone, Debug)]
struct CachedEntry {
    name: String,
    kind: Kind,
    pct: u8,
    charging: bool,
    updated_at: Instant,
}

#[derive(Clone, Debug)]
struct HidReading {
    id: String,
    gear: Gear,
}

static HID_CACHE: OnceLock<Mutex<HashMap<String, CachedEntry>>> = OnceLock::new();
static SCAN_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn cache_lock() -> &'static Mutex<HashMap<String, CachedEntry>> {
    HID_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn scan_lock() -> &'static Mutex<()> {
    SCAN_LOCK.get_or_init(|| Mutex::new(()))
}

struct HidHandle(HANDLE);
impl Drop for HidHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct EventHandle(HANDLE);
impl Drop for EventHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BatteryCap {
    report_id: u8,
    feature: bool,
    logical_max: i32,
}

struct HidIface {
    path: String,
    vid: u16,
    pid: u16,
    usage_page: u16,
    usage: u16,
    in_len: usize,
    out_len: usize,
    feat_len: usize,
    report_ids_in: Vec<u8>,
    report_ids_out: Vec<u8>,
    product: String,
    battery_caps: Vec<BatteryCap>,
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn from_wide(slice: &[u16]) -> String {
    let n = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    String::from_utf16_lossy(&slice[..n])
}

fn is_supported_vid(vid: u16) -> bool {
    matches!(
        vid,
        VID_LOGITECH
            | VID_RAZER
            | VID_SONY
            | VID_COMPX
            | VID_AULA_CB_WIRELESS
            | VID_AULA_CB_WIRED
    )
}

fn is_battery_strength(usage_page: u16, usage: u16) -> bool {
    usage_page == USAGE_PAGE_GENERIC_DEVICE_CONTROLS && usage == USAGE_BATTERY_STRENGTH
}

fn value_cap_usage(cap: &HIDP_VALUE_CAPS) -> Option<u16> {
    if cap.IsRange {
        None
    } else {
        Some(unsafe { cap.Anonymous.NotRange.Usage })
    }
}

fn collect_battery_caps(caps: &[HIDP_VALUE_CAPS], feature: bool) -> Vec<BatteryCap> {
    let mut out = Vec::new();
    for cap in caps {
        if !value_cap_usage(cap).is_some_and(|u| is_battery_strength(cap.UsagePage, u)) {
            continue;
        }
        let item = BatteryCap { report_id: cap.ReportID, feature, logical_max: cap.LogicalMax };
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

fn battery_pct_from_raw(raw: i64, logical_max: i32) -> Option<u8> {
    if raw <= 0 {
        return None;
    }
    let max = if logical_max > 1 { logical_max as i64 } else { 100 };
    let pct = if max == 100 { raw } else { (raw * 100 + max / 2) / max };
    Some(pct.clamp(1, 100) as u8)
}

fn vendor_label(vid: u16) -> Option<&'static str> {
    match vid {
        0x24AE => Some("雷柏"),
        0x046A => Some("CHERRY"),
        0x04D9 => Some("Holtek"),
        0x05AC => Some("Apple"),
        0x0C45 => Some("SINO WEALTH"),
        0x2717 => Some("Xiaomi"),
        _ => None,
    }
}

fn model_hint(vid: u16, pid: u16) -> Option<&'static str> {
    match (vid, pid) {
        (0x24AE, 0x1412) => Some("Rapoo VT3"),
        (0x046A, 0x00EA) | (0x046A, 0x00E3) => Some("CHERRY MX 3.0S"),
        _ => None,
    }
}

fn clean_product(raw: &str, fallback: &str) -> String {
    let s = raw.trim();
    let low = s.to_ascii_lowercase();
    if s.is_empty()
        || low == "2.4g wireless receiver"
        || low == "wireless-receiver"
        || low == "wireless receiver"
        || low == "usb receiver"
        || low == "hid-compliant device"
        || low == "composite device"
    {
        fallback.to_string()
    } else {
        s.to_string()
    }
}

fn generic_name(vid: u16, pid: u16, product: &str) -> String {
    let cleaned = clean_product(product, "");
    let low = cleaned.to_ascii_lowercase();
    if !cleaned.is_empty() && !low.contains("receiver") {
        return cleaned;
    }
    if let Some(m) = model_hint(vid, pid) {
        return m.to_string();
    }
    match vendor_label(vid) {
        Some(v) => format!("{v} 无线设备"),
        None => "无线外设".to_string(),
    }
}

fn infer_kind(name: &str, fallback: Kind) -> Kind {
    let low = name.to_ascii_lowercase();
    if low.contains("keyboard") || low.contains("keys") || low.contains("g915") || low.contains("mx 3.0") || low.contains("键盘") {
        Kind::Keyboard
    } else if low.contains("headset") || low.contains("barracuda") || low.contains("blackshark") || low.contains("g733") || low.contains("buds") || low.contains("pods") || low.contains("耳机") {
        Kind::Headset
    } else if low.contains("controller") || low.contains("dualsense") || low.contains("dualshock") || low.contains("xbox") || low.contains("gamepad") || low.contains("手柄") {
        Kind::Gamepad
    } else if low.contains("mouse") || low.contains("master") || low.contains("anywhere") || low.contains("viper") || low.contains("deathadder") || low.contains("superlight") || low.contains("vt3") || low.contains("sc580") || low.contains("鼠标") {
        Kind::Mouse
    } else {
        fallback
    }
}

fn generic_kind(iface: &HidIface, name: &str) -> Kind {
    if iface.usage_page == 0x0001 && iface.usage == 0x0006 {
        return Kind::Keyboard;
    }
    if iface.usage_page == 0x0001 && matches!(iface.usage, 0x0002 | 0x0001) {
        return Kind::Mouse;
    }
    infer_kind(name, Kind::Auto)
}

fn open_hid(path: &str, access: u32, overlapped: bool) -> Option<HidHandle> {
    let w = to_wide(path);
    let flags = if overlapped { FILE_FLAG_OVERLAPPED } else { FILE_FLAGS_AND_ATTRIBUTES(0) };
    let h = unsafe {
        CreateFileW(
            PCWSTR(w.as_ptr()),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            flags,
            None,
        )
        .ok()?
    };
    if h.is_invalid() || h == INVALID_HANDLE_VALUE { None } else { Some(HidHandle(h)) }
}

fn open_meta(path: &str) -> Option<HidHandle> { open_hid(path, 0, false) }
fn open_rw(path: &str) -> Option<HidHandle> { open_hid(path, FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0, true) }
fn open_ro(path: &str) -> Option<HidHandle> { open_hid(path, FILE_GENERIC_READ.0, true) }

fn collect_report_ids(ppd: PHIDP_PREPARSED_DATA, caps: &HIDP_CAPS) -> (Vec<u8>, Vec<u8>) {
    let (mut in_ids, mut out_ids) = (Vec::new(), Vec::new());
    unsafe {
        if caps.NumberInputValueCaps > 0 {
            let mut n = caps.NumberInputValueCaps;
            let mut v = vec![HIDP_VALUE_CAPS::default(); n as usize];
            if HidP_GetValueCaps(HidP_Input, v.as_mut_ptr(), &mut n, ppd).is_ok() {
                for c in &v[..n as usize] { if !in_ids.contains(&c.ReportID) { in_ids.push(c.ReportID); } }
            }
        }
        if caps.NumberInputButtonCaps > 0 {
            let mut n = caps.NumberInputButtonCaps;
            let mut b = vec![HIDP_BUTTON_CAPS::default(); n as usize];
            if HidP_GetButtonCaps(HidP_Input, b.as_mut_ptr(), &mut n, ppd).is_ok() {
                for c in &b[..n as usize] { if !in_ids.contains(&c.ReportID) { in_ids.push(c.ReportID); } }
            }
        }
        if caps.NumberOutputValueCaps > 0 {
            let mut n = caps.NumberOutputValueCaps;
            let mut v = vec![HIDP_VALUE_CAPS::default(); n as usize];
            if HidP_GetValueCaps(HidP_Output, v.as_mut_ptr(), &mut n, ppd).is_ok() {
                for c in &v[..n as usize] { if !out_ids.contains(&c.ReportID) { out_ids.push(c.ReportID); } }
            }
        }
        if caps.NumberOutputButtonCaps > 0 {
            let mut n = caps.NumberOutputButtonCaps;
            let mut b = vec![HIDP_BUTTON_CAPS::default(); n as usize];
            if HidP_GetButtonCaps(HidP_Output, b.as_mut_ptr(), &mut n, ppd).is_ok() {
                for c in &b[..n as usize] { if !out_ids.contains(&c.ReportID) { out_ids.push(c.ReportID); } }
            }
        }
    }
    (in_ids, out_ids)
}

fn collect_all_battery_caps(ppd: PHIDP_PREPARSED_DATA, caps: &HIDP_CAPS) -> Vec<BatteryCap> {
    let mut out = Vec::new();
    unsafe {
        if caps.NumberFeatureValueCaps > 0 {
            let mut n = caps.NumberFeatureValueCaps;
            let mut v = vec![HIDP_VALUE_CAPS::default(); n as usize];
            if HidP_GetValueCaps(HidP_Feature, v.as_mut_ptr(), &mut n, ppd).is_ok() {
                out.extend(collect_battery_caps(&v[..n as usize], true));
            }
        }
        if caps.NumberInputValueCaps > 0 {
            let mut n = caps.NumberInputValueCaps;
            let mut v = vec![HIDP_VALUE_CAPS::default(); n as usize];
            if HidP_GetValueCaps(HidP_Input, v.as_mut_ptr(), &mut n, ppd).is_ok() {
                out.extend(collect_battery_caps(&v[..n as usize], false));
            }
        }
    }
    out
}

fn enumerate_ifaces() -> Vec<HidIface> {
    let mut out = Vec::new();
    unsafe {
        let hid_guid: GUID = HidD_GetHidGuid();
        let Ok(dev_info) = SetupDiGetClassDevsW(
            Some(&hid_guid),
            PCWSTR::null(),
            None,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        ) else {
            return out;
        };
        let mut idx = 0u32;
        loop {
            let mut if_data = SP_DEVICE_INTERFACE_DATA {
                cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiEnumDeviceInterfaces(dev_info, None, &hid_guid, idx, &mut if_data).is_err() {
                break;
            }
            idx += 1;
            let mut req_size = 0u32;
            let _ = SetupDiGetDeviceInterfaceDetailW(dev_info, &if_data, None, 0, Some(&mut req_size), None);
            if req_size < 8 || req_size > 8192 {
                continue;
            }
            let mut buf = vec![0u8; req_size as usize];
            let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            if SetupDiGetDeviceInterfaceDetailW(dev_info, &if_data, Some(detail), req_size, None, None).is_err() {
                continue;
            }
            let ptr = &(*detail).DevicePath as *const u16;
            let max_u16 = (req_size as usize).saturating_sub(4) / 2;
            let path = from_wide(std::slice::from_raw_parts(ptr, max_u16));
            if path.is_empty() {
                continue;
            }
            let Some(h) = open_meta(&path) else { continue };
            let mut attr = HIDD_ATTRIBUTES { Size: std::mem::size_of::<HIDD_ATTRIBUTES>() as u32, ..Default::default() };
            if !HidD_GetAttributes(h.0, &mut attr) {
                continue;
            }
            let known = is_supported_vid(attr.VendorID);
            let mut ppd = PHIDP_PREPARSED_DATA::default();
            if !HidD_GetPreparsedData(h.0, &mut ppd) {
                continue;
            }
            let mut caps = HIDP_CAPS::default();
            let caps_ok = HidP_GetCaps(ppd, &mut caps).is_ok();
            let (report_ids_in, report_ids_out) = if caps_ok && known {
                collect_report_ids(ppd, &caps)
            } else {
                (Vec::new(), Vec::new())
            };
            let battery_caps = if caps_ok { collect_all_battery_caps(ppd, &caps) } else { Vec::new() };
            let _ = HidD_FreePreparsedData(ppd);
            if !caps_ok || (!known && battery_caps.is_empty()) {
                continue;
            }
            let mut wprod = vec![0u16; 128];
            let product = if HidD_GetProductString(h.0, wprod.as_mut_ptr() as *mut _, (wprod.len() * 2) as u32) {
                from_wide(&wprod).trim().to_string()
            } else {
                String::new()
            };
            out.push(HidIface {
                path,
                vid: attr.VendorID,
                pid: attr.ProductID,
                usage_page: caps.UsagePage,
                usage: caps.Usage,
                in_len: caps.InputReportByteLength as usize,
                out_len: caps.OutputReportByteLength as usize,
                feat_len: caps.FeatureReportByteLength as usize,
                report_ids_in,
                report_ids_out,
                product,
                battery_caps,
            });
        }
        let _ = SetupDiDestroyDeviceInfoList(dev_info);
    }
    out
}

fn hid_write(h: HANDLE, data: &[u8], timeout_ms: u32) -> bool {
    unsafe {
        let Ok(ev) = CreateEventW(None, true, false, PCWSTR::null()) else { return false };
        let _g = EventHandle(ev);
        let mut ov = OVERLAPPED { hEvent: ev, ..Default::default() };
        let mut written = 0u32;
        if WriteFile(h, Some(data), Some(&mut written), Some(&mut ov)).is_ok() {
            return written > 0;
        }
        if GetLastError() != ERROR_IO_PENDING {
            return false;
        }
        if WaitForSingleObject(ev, timeout_ms) == WAIT_OBJECT_0 {
            GetOverlappedResult(h, &ov, &mut written, false).is_ok() && written > 0
        } else {
            let _ = CancelIoEx(h, Some(&ov));
            let _ = GetOverlappedResult(h, &ov, &mut written, true);
            false
        }
    }
}

fn hid_read(h: HANDLE, buf: &mut [u8], timeout_ms: u32) -> usize {
    unsafe {
        let Ok(ev) = CreateEventW(None, true, false, PCWSTR::null()) else { return 0 };
        let _g = EventHandle(ev);
        let mut ov = OVERLAPPED { hEvent: ev, ..Default::default() };
        let mut read = 0u32;
        if ReadFile(h, Some(buf), Some(&mut read), Some(&mut ov)).is_ok() {
            return read as usize;
        }
        if GetLastError() != ERROR_IO_PENDING {
            return 0;
        }
        if WaitForSingleObject(ev, timeout_ms) == WAIT_OBJECT_0 {
            if GetOverlappedResult(h, &ov, &mut read, false).is_ok() { read as usize } else { 0 }
        } else {
            let _ = CancelIoEx(h, Some(&ov));
            let _ = GetOverlappedResult(h, &ov, &mut read, true);
            0
        }
    }
}

fn hid_exchange<F>(h: HANDLE, req: &[u8], in_len: usize, timeout_ms: u32, mut pred: F) -> Option<Vec<u8>>
where
    F: FnMut(&[u8]) -> bool,
{
    if in_len == 0 {
        return None;
    }
    unsafe {
        let _ = HidD_FlushQueue(h);
        let Ok(ev_r) = CreateEventW(None, true, false, PCWSTR::null()) else { return None };
        let _g = EventHandle(ev_r);
        let mut ov_r = OVERLAPPED { hEvent: ev_r, ..Default::default() };
        let mut buf = vec![0u8; in_len];
        let mut read = 0u32;
        let (mut pending, mut ready) = (false, false);
        if ReadFile(h, Some(&mut buf), Some(&mut read), Some(&mut ov_r)).is_ok() {
            ready = true;
        } else if GetLastError() == ERROR_IO_PENDING {
            pending = true;
        }
        if !hid_write(h, req, 150) {
            if pending {
                let _ = CancelIoEx(h, Some(&ov_r));
                let _ = GetOverlappedResult(h, &ov_r, &mut read, true);
            }
            return None;
        }
        let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);
        for attempt in 0..8 {
            let n = if attempt == 0 && (ready || pending) {
                if ready {
                    read as usize
                } else {
                    let rem = deadline.saturating_duration_since(Instant::now());
                    if rem.is_zero() {
                        let _ = CancelIoEx(h, Some(&ov_r));
                        let _ = GetOverlappedResult(h, &ov_r, &mut read, true);
                        return None;
                    }
                    if WaitForSingleObject(ev_r, rem.as_millis().clamp(20, 220) as u32) == WAIT_OBJECT_0 {
                        if GetOverlappedResult(h, &ov_r, &mut read, false).is_ok() { read as usize } else { 0 }
                    } else {
                        let _ = CancelIoEx(h, Some(&ov_r));
                        let _ = GetOverlappedResult(h, &ov_r, &mut read, true);
                        0
                    }
                }
            } else {
                let rem = deadline.saturating_duration_since(Instant::now());
                if rem.is_zero() { break; }
                buf.fill(0);
                hid_read(h, &mut buf, rem.as_millis().clamp(20, 220) as u32)
            };
            if n == 0 {
                break;
            }
            if pred(&buf[..n]) {
                buf.truncate(n);
                return Some(buf);
            }
        }
        None
    }
}

// ---------- 1. Logitech HID++ 2.0 ----------
fn parse_hidpp_battery(params: &[u8]) -> Option<(u8, bool)> {
    if params.len() < 3 { return None; }
    let pct = params[0];
    if pct == 0 || pct > 100 { return None; }
    Some((pct, matches!(params[2], 1..=4)))
}

fn hidpp_exchange(h: HANDLE, long_report: bool, dev_idx: u8, feat_idx: u8, func_id: u8, params: &[u8]) -> Option<Vec<u8>> {
    let (rid, len) = if long_report { (0x11u8, 20usize) } else { (0x10u8, 7usize) };
    let mut req = vec![0u8; len];
    req[0] = rid;
    req[1] = dev_idx;
    req[2] = feat_idx;
    req[3] = ((func_id & 0x0F) << 4) | (HIDPP_SW_ID & 0x0F);
    let n = params.len().min(len - 4);
    req[4..4 + n].copy_from_slice(&params[..n]);
    hid_exchange(h, &req, len, 130, |r| {
        if r.len() < 7 || r[1] != dev_idx { return false; }
        if r[2] == 0xFF || r[2] == 0x8F { return true; }
        r[2] == feat_idx && (r[3] & 0x0F) == HIDPP_SW_ID
    })
    .filter(|r| r.len() >= 7 && r[2] != 0xFF && r[2] != 0x8F)
}

fn hidpp_feature(h: HANDLE, long_report: bool, dev_idx: u8, id: u16) -> Option<u8> {
    let r = hidpp_exchange(h, long_report, dev_idx, 0x00, 0x00, &[(id >> 8) as u8, (id & 0xFF) as u8, 0])?;
    (r[4] != 0).then_some(r[4])
}

fn hidpp_name(h: HANDLE, long_report: bool, dev_idx: u8) -> Option<String> {
    let feat = hidpp_feature(h, long_report, dev_idx, 0x0005)?;
    let lr = hidpp_exchange(h, long_report, dev_idx, feat, 0x00, &[])?;
    let name_len = (lr[4] as usize).min(48);
    if name_len == 0 { return None; }
    let chunk = if long_report { 16 } else { 3 };
    let (mut bytes, mut off) = (Vec::with_capacity(name_len), 0usize);
    while off < name_len {
        let r = hidpp_exchange(h, long_report, dev_idx, feat, 0x01, &[off as u8])?;
        let take = (name_len - off).min(chunk).min(r.len().saturating_sub(4));
        if take == 0 { break; }
        bytes.extend_from_slice(&r[4..4 + take]);
        off += take;
    }
    let s = String::from_utf8_lossy(&bytes).trim_matches('\0').trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn query_logitech(iface: &HidIface) -> Vec<HidReading> {
    if iface.usage_page != 0xFF00 { return vec![]; }
    let long = iface.out_len == 20 && iface.in_len == 20;
    let short = iface.out_len == 7 && iface.in_len == 7;
    if !long && !short { return vec![]; }
    let Some(h) = open_rw(&iface.path) else { return vec![] };
    let mut out = Vec::new();
    let mut direct = false;
    for &slot in &[0xFFu8, 1, 2, 3, 4, 5, 6] {
        if direct && slot != 0xFF { break; }
        let reading = if let Some(f) = hidpp_feature(h.0, long, slot, 0x1004) {
            hidpp_exchange(h.0, long, slot, f, 0x01, &[]).and_then(|r| parse_hidpp_battery(&r[4..]))
        } else if let Some(f) = hidpp_feature(h.0, long, slot, 0x1000) {
            hidpp_exchange(h.0, long, slot, f, 0x00, &[]).and_then(|r| parse_hidpp_battery(&r[4..]))
        } else {
            None
        };
        let Some((pct, charging)) = reading else { continue };
        if slot == 0xFF { direct = true; }
        let name = hidpp_name(h.0, long, slot)
            .or_else(|| {
                let p = iface.product.trim();
                (!p.is_empty() && !p.to_ascii_lowercase().contains("receiver")).then(|| p.to_string())
            })
            .unwrap_or_else(|| "Logitech 2.4G".to_string());
        let kind = infer_kind(&name, Kind::Mouse);
        out.push(HidReading {
            id: format!("hid:logi:{:04x}:{slot}", iface.pid),
            gear: Gear { name, pct, charging, kind },
        });
    }
    out
}

// ---------- 2. CompX 2.4G (Mouse 0x08 / Keyboard 0x13) ----------
fn build_compx_mouse_pkt(len: usize, include_rid: bool) -> Vec<u8> {
    let mut pkt = vec![0u8; len.max(17)];
    pkt[0] = 0x08;
    pkt[1] = 0x04;
    let start = if include_rid { 0 } else { 1 };
    let sum = pkt[start..16].iter().fold(0u8, |a, &b| a.wrapping_add(b));
    pkt[16] = 0x55u8.wrapping_sub(sum);
    pkt
}

fn parse_compx_mouse(resp: &[u8]) -> Option<(u8, bool)> {
    if resp.len() < 8 || resp[0] != 0x08 || resp[1] != 0x04 { return None; }
    let pct = resp[6];
    (pct > 0 && pct <= 100).then_some((pct, resp[7] != 0))
}

fn build_compx_kb_pkt() -> [u8; 20] {
    let mut pkt = [0u8; 20];
    pkt[0] = 0x13;
    pkt[1] = 0x4A;
    pkt[19] = pkt[..19].iter().fold(0u8, |a, &b| a.wrapping_add(b));
    pkt
}

fn parse_compx_kb(resp: &[u8]) -> Option<(u8, bool)> {
    if resp.len() < 20 || resp[0] != 0x13 || (resp[1] & 0x7F) != 0x4A { return None; }
    let sum = resp[..19].iter().fold(0u8, |a, &b| a.wrapping_add(b));
    if resp[19] != sum { return None; }
    let pct = resp[5];
    (pct > 0 && pct <= 100).then_some((pct, resp[6] == 0x10))
}

fn query_compx(iface: &HidIface) -> Option<HidReading> {
    if iface.usage_page != 0xFF02 || iface.out_len < 17 || iface.in_len < 17 { return None; }
    let h = open_rw(&iface.path)?;
    let has_kb = iface.report_ids_out.contains(&0x13) || iface.report_ids_in.contains(&0x13);
    let has_ms = iface.report_ids_out.contains(&0x08) || iface.report_ids_in.contains(&0x08);
    if has_kb && iface.out_len == 20 && iface.in_len == 20 {
        let pkt = build_compx_kb_pkt();
        for attempt in 0..2 {
            if let Some(r) = hid_exchange(h.0, &pkt, 20, 200, |r| r.len() >= 20 && r[0] == 0x13 && (r[1] & 0x7F) == 0x4A) {
                if let Some((pct, charging)) = parse_compx_kb(&r) {
                    return Some(HidReading {
                        id: format!("hid:compx-kb:{:04x}:{:04x}", iface.vid, iface.pid),
                        gear: Gear { name: clean_product(&iface.product, "2.4G 无线键盘"), pct, charging, kind: Kind::Keyboard },
                    });
                }
            }
            if attempt == 0 { std::thread::sleep(Duration::from_millis(20)); }
        }
    }
    if has_ms || !has_kb {
        for include_rid in [true, false] {
            let pkt = build_compx_mouse_pkt(iface.out_len, include_rid);
            if let Some(r) = hid_exchange(h.0, &pkt, iface.in_len, 160, |r| r.len() >= 8 && r[0] == 0x08 && r[1] == 0x04) {
                if let Some((pct, charging)) = parse_compx_mouse(&r) {
                    return Some(HidReading {
                        id: format!("hid:compx-ms:{:04x}:{:04x}", iface.vid, iface.pid),
                        gear: Gear { name: clean_product(&iface.product, "2.4G 无线鼠标"), pct, charging, kind: Kind::Mouse },
                    });
                }
            }
        }
    }
    None
}

// ---------- 3. AULA / CompX-CB 33B ----------
#[derive(Debug, PartialEq, Eq)]
enum AulaReply {
    Online { identity: String, pct: u8, charging: bool },
    Asleep,
}

fn parse_aula_cb(resp: &[u8]) -> Option<AulaReply> {
    if resp.len() < 16 || resp[1] != 0x30 { return None; }
    if resp[2] == 2 { return Some(AulaReply::Asleep); }
    if resp[2] != 0 { return None; }
    if resp[15] == 0 { return Some(AulaReply::Asleep); }
    let pct = resp[14];
    if pct == 0 || pct > 100 { return None; }
    let charging = resp[13] == 1 || resp[13] == 2;
    let identity: String = resp[5..9].iter().filter(|b| b.is_ascii_alphanumeric()).map(|&b| b as char).collect();
    Some(AulaReply::Online { identity, pct, charging })
}

fn query_aula_cb(iface: &HidIface) -> Option<HidReading> {
    if iface.usage_page != 0xFF02 || iface.usage != 0x0000 || iface.out_len != 33 || iface.in_len != 33 {
        return None;
    }
    let h = open_rw(&iface.path)?;
    let mut pkt = [0u8; 33];
    pkt[1] = 0x30;
    pkt[3] = 0x01;
    for attempt in 0..2 {
        if let Some(r) = hid_exchange(h.0, &pkt, 33, 220, |r| r.len() >= 16 && r[1] == 0x30) {
            if let Some(parsed) = parse_aula_cb(&r) {
                return match parsed {
                    AulaReply::Online { identity, pct, charging } => {
                        let name = if identity == "M137" { "AULA SC580".to_string() } else { clean_product(&iface.product, "2.4G 无线鼠标") };
                        Some(HidReading {
                            id: format!("hid:aulacb:{:04x}:{:04x}", iface.vid, iface.pid),
                            gear: Gear { name, pct, charging, kind: Kind::Mouse },
                        })
                    }
                    AulaReply::Asleep => None,
                };
            }
        }
        if attempt == 0 { std::thread::sleep(Duration::from_millis(20)); }
    }
    None
}

// ---------- 4. Razer 90B Feature Report ----------
fn build_razer_pkt(len: usize, tx_id: u8, cls: u8, cmd: u8) -> Vec<u8> {
    let off = if len >= 91 { 1 } else { 0 };
    let mut buf = vec![0u8; len.max(90 + off)];
    buf[off + 1] = tx_id;
    buf[off + 5] = 0x02;
    buf[off + 6] = cls;
    buf[off + 7] = cmd;
    buf[off + 88] = buf[off + 2..off + 88].iter().fold(0u8, |a, &b| a ^ b);
    buf
}

fn parse_razer_battery(buf: &[u8]) -> Option<u8> {
    let off = if buf.len() >= 91 { 1 } else { 0 };
    if buf.len() < off + 90 || buf[off] != 0x02 || buf[off + 6] != 0x07 || buf[off + 7] != 0x80 {
        return None;
    }
    let raw = buf[off + 9] as u16;
    (raw > 0).then(|| ((raw * 100 + 127) / 255).clamp(1, 100) as u8)
}

fn query_razer(iface: &HidIface) -> Option<HidReading> {
    if !(90..=92).contains(&iface.feat_len) { return None; }
    let h = open_rw(&iface.path)?;
    for &tx_id in &[0x1Fu8, 0x3F, 0xFF] {
        let req = build_razer_pkt(iface.feat_len, tx_id, 0x07, 0x80);
        if !unsafe { HidD_SetFeature(h.0, req.as_ptr() as *const _, req.len() as u32) } { continue; }
        std::thread::sleep(Duration::from_millis(35));
        let mut resp = vec![0u8; iface.feat_len];
        if !unsafe { HidD_GetFeature(h.0, resp.as_mut_ptr() as *mut _, resp.len() as u32) } { continue; }
        if let Some(pct) = parse_razer_battery(&resp) {
            let mut charging = false;
            let req_c = build_razer_pkt(iface.feat_len, tx_id, 0x07, 0x84);
            if unsafe { HidD_SetFeature(h.0, req_c.as_ptr() as *const _, req_c.len() as u32) } {
                std::thread::sleep(Duration::from_millis(25));
                let mut rc = vec![0u8; iface.feat_len];
                if unsafe { HidD_GetFeature(h.0, rc.as_mut_ptr() as *mut _, rc.len() as u32) } {
                    let off = if rc.len() >= 91 { 1 } else { 0 };
                    if rc.len() >= off + 10 && rc[off] == 0x02 && rc[off + 7] == 0x84 {
                        charging = rc[off + 9] != 0;
                    }
                }
            }
            let name = clean_product(&iface.product, "Razer 2.4G");
            let kind = infer_kind(&name, Kind::Mouse);
            return Some(HidReading {
                id: format!("hid:razer:{:04x}", iface.pid),
                gear: Gear { name, pct, charging, kind },
            });
        }
    }
    None
}

// ---------- 5. Sony DualSense / DualShock 4 ----------
fn parse_sony_battery(pid: u16, report: &[u8]) -> Option<(u8, bool)> {
    if report.is_empty() { return None; }
    if matches!(pid, 0x0CE6 | 0x0DF2) {
        let b = match report[0] {
            0x01 if report.len() > 53 => report[53],
            0x31 if report.len() > 54 => report[54],
            _ => return None,
        };
        let state = (b >> 4) & 0x0F;
        let level = (b & 0x0F).min(10);
        let pct = if state == 2 { 100 } else { (level * 10 + 5).min(100) };
        Some((pct, state == 1))
    } else if matches!(pid, 0x05C4 | 0x09CC) {
        let b = match report[0] {
            0x01 if report.len() > 30 => report[30],
            0x11 if report.len() > 32 => report[32],
            _ => return None,
        };
        let cable = (b & 0x10) != 0;
        let level = (b & 0x0F).min(10);
        let pct = if cable && level >= 10 { 100 } else { (level * 10 + 5).min(100) };
        Some((pct, cable && pct < 100))
    } else {
        None
    }
}

fn query_sony(iface: &HidIface) -> Option<HidReading> {
    if iface.usage_page != 0x0001 || !matches!(iface.pid, 0x0CE6 | 0x0DF2 | 0x05C4 | 0x09CC) || iface.in_len < 32 {
        return None;
    }
    let h = open_ro(&iface.path)?;
    let mut buf = vec![0u8; iface.in_len];
    let n = hid_read(h.0, &mut buf, 90);
    if n == 0 { return None; }
    let (pct, charging) = parse_sony_battery(iface.pid, &buf[..n])?;
    let name = if matches!(iface.pid, 0x0CE6 | 0x0DF2) { "DualSense" } else { "DualShock 4" }.to_string();
    Some(HidReading {
        id: format!("hid:sony:{:04x}", iface.pid),
        gear: Gear { name, pct, charging, kind: Kind::Gamepad },
    })
}

// ---------- 6. Standard HID Battery Strength (0x0006:0x0020) ----------
fn query_generic(iface: &HidIface) -> Option<HidReading> {
    if iface.battery_caps.is_empty() { return None; }
    let h = open_rw(&iface.path)
        .or_else(|| open_ro(&iface.path))
        .or_else(|| open_meta(&iface.path))?;
    let mut ppd = PHIDP_PREPARSED_DATA::default();
    if !unsafe { HidD_GetPreparsedData(h.0, &mut ppd) } { return None; }

    let read_val = |kind, report: &[u8], lmax: i32| -> Option<u8> {
        let mut raw = 0u32;
        if unsafe { HidP_GetUsageValue(kind, USAGE_PAGE_GENERIC_DEVICE_CONTROLS, None, USAGE_BATTERY_STRENGTH, &mut raw, ppd, report) }.is_ok() {
            return battery_pct_from_raw(raw as i64, lmax);
        }
        let mut scaled = 0i32;
        if unsafe { HidP_GetScaledUsageValue(kind, USAGE_PAGE_GENERIC_DEVICE_CONTROLS, None, USAGE_BATTERY_STRENGTH, &mut scaled, ppd, report) }.is_ok() {
            return battery_pct_from_raw(scaled as i64, lmax);
        }
        None
    };

    let mut pct: Option<u8> = None;
    for cap in iface.battery_caps.iter().filter(|c| c.feature) {
        if iface.feat_len < 2 { continue; }
        let mut buf = vec![0u8; iface.feat_len];
        buf[0] = cap.report_id;
        if !unsafe { HidD_GetFeature(h.0, buf.as_mut_ptr() as *mut _, buf.len() as u32) } { continue; }
        if let Some(p) = read_val(HidP_Feature, &buf, cap.logical_max) {
            pct = Some(p);
            break;
        }
    }
    if pct.is_none() {
        for cap in iface.battery_caps.iter().filter(|c| !c.feature) {
            if iface.in_len < 2 { continue; }
            let Some(hr) = open_ro(&iface.path) else { break };
            let mut buf = vec![0u8; iface.in_len];
            let n = hid_read(hr.0, &mut buf, 140);
            if n == 0 || (cap.report_id != 0 && buf[0] != cap.report_id) { continue; }
            if let Some(p) = read_val(HidP_Input, &buf[..n], cap.logical_max) {
                pct = Some(p);
                break;
            }
        }
    }
    unsafe { let _ = HidD_FreePreparsedData(ppd); }
    let pct = pct?;
    let name = generic_name(iface.vid, iface.pid, &iface.product);
    let kind = generic_kind(iface, &name);
    Some(HidReading {
        id: format!("hid:gen:{:04x}:{:04x}", iface.vid, iface.pid),
        gear: Gear { name, pct, charging: false, kind },
    })
}

// ---------- 7. Xbox Wireless Controllers (Dynamic XInput 1.4) ----------
#[repr(C)]
struct XInputBatteryInfo {
    battery_type: u8,
    battery_level: u8,
}
type XInputGetBatFn = unsafe extern "system" fn(u32, u8, *mut XInputBatteryInfo) -> u32;

fn map_xinput_battery(bat_type: u8, level: u8) -> Option<u8> {
    // 0 = DISCONNECTED, 1 = WIRED, 2 = ALKALINE, 3 = NIMH, 0xFF = UNKNOWN
    if matches!(bat_type, 0 | 1) { return None; }
    Some(match level {
        0 => 5,
        1 => 25,
        2 => 65,
        3 => 100,
        _ => return None,
    })
}

fn query_xinput() -> Vec<Gear> {
    static FN: OnceLock<Option<XInputGetBatFn>> = OnceLock::new();
    let Some(get_bat) = *FN.get_or_init(|| unsafe {
        let dll = to_wide("xinput1_4.dll");
        let h = LoadLibraryW(PCWSTR(dll.as_ptr())).ok()?;
        let p = GetProcAddress(h, PCSTR(b"XInputGetBatteryInformation\0".as_ptr()))?;
        Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, XInputGetBatFn>(p))
    }) else {
        return vec![];
    };
    let mut out = Vec::new();
    for slot in 0..4u32 {
        let mut info = XInputBatteryInfo { battery_type: 0, battery_level: 0 };
        if unsafe { get_bat(slot, 0, &mut info) } == 0 {
            if let Some(pct) = map_xinput_battery(info.battery_type, info.battery_level) {
                let name = if slot == 0 { "Xbox Controller".to_string() } else { format!("Xbox Controller #{}", slot + 1) };
                out.push(Gear { name, pct, charging: false, kind: Kind::Gamepad });
            }
        }
    }
    out
}

fn apply_sleep_grace(
    cache: &mut HashMap<String, CachedEntry>,
    live: &[HidReading],
    present_prefixes: &HashSet<String>,
    now: Instant,
) -> Vec<Gear> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for r in live {
        seen.insert(r.id.clone());
        cache.insert(r.id.clone(), CachedEntry {
            name: r.gear.name.clone(),
            kind: r.gear.kind,
            pct: r.gear.pct,
            charging: r.gear.charging,
            updated_at: now,
        });
        out.push(r.gear.clone());
    }
    cache.retain(|id, e| {
        now.saturating_duration_since(e.updated_at) < Duration::from_secs(HID_SLEEP_GRACE_SECS)
            && present_prefixes.iter().any(|p| id.starts_with(p))
    });
    for (id, e) in cache.iter() {
        if !seen.contains(id) {
            out.push(Gear { name: e.name.clone(), pct: e.pct, charging: e.charging, kind: e.kind });
        }
    }
    out
}

/// 枚举当前 2.4G / USB HID 与 Xbox 无线外设电量（带 5 分钟休眠保活缓存）。
pub fn list() -> Vec<Gear> {
    let _guard = match scan_lock().try_lock() {
        Ok(g) => g,
        Err(_) => {
            let now = Instant::now();
            return cache_lock()
                .lock()
                .unwrap()
                .values()
                .filter(|e| now.saturating_duration_since(e.updated_at) < Duration::from_secs(HID_SLEEP_GRACE_SECS))
                .map(|e| Gear { name: e.name.clone(), pct: e.pct, charging: e.charging, kind: e.kind })
                .collect();
        }
    };

    let ifaces = enumerate_ifaces();
    let mut live: Vec<HidReading> = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut prefixes: HashSet<String> = HashSet::new();
    let mut probed_razer: HashSet<u16> = HashSet::new();
    let mut probed_sony: HashSet<u16> = HashSet::new();
    let mut vendor_hit: HashSet<(u16, u16)> = HashSet::new();
    let mut probed_gen: HashSet<(u16, u16)> = HashSet::new();

    for iface in &ifaces {
        match iface.vid {
            VID_LOGITECH => {
                prefixes.insert(format!("hid:logi:{:04x}:", iface.pid));
                for r in query_logitech(iface) {
                    vendor_hit.insert((iface.vid, iface.pid));
                    if seen_ids.insert(r.id.clone()) { live.push(r); }
                }
            }
            VID_COMPX => {
                prefixes.insert(format!("hid:compx-kb:{:04x}:{:04x}", iface.vid, iface.pid));
                prefixes.insert(format!("hid:compx-ms:{:04x}:{:04x}", iface.vid, iface.pid));
                if let Some(r) = query_compx(iface) {
                    vendor_hit.insert((iface.vid, iface.pid));
                    if seen_ids.insert(r.id.clone()) { live.push(r); }
                }
            }
            VID_AULA_CB_WIRELESS | VID_AULA_CB_WIRED => {
                prefixes.insert(format!("hid:aulacb:{:04x}:{:04x}", iface.vid, iface.pid));
                if let Some(r) = query_aula_cb(iface) {
                    vendor_hit.insert((iface.vid, iface.pid));
                    if seen_ids.insert(r.id.clone()) { live.push(r); }
                }
            }
            VID_RAZER => {
                prefixes.insert(format!("hid:razer:{:04x}", iface.pid));
                if (90..=92).contains(&iface.feat_len) && probed_razer.insert(iface.pid) {
                    if let Some(r) = query_razer(iface) {
                        vendor_hit.insert((iface.vid, iface.pid));
                        if seen_ids.insert(r.id.clone()) { live.push(r); }
                    }
                }
            }
            VID_SONY => {
                prefixes.insert(format!("hid:sony:{:04x}", iface.pid));
                if iface.usage_page == 0x0001 && probed_sony.insert(iface.pid) {
                    if let Some(r) = query_sony(iface) {
                        vendor_hit.insert((iface.vid, iface.pid));
                        if seen_ids.insert(r.id.clone()) { live.push(r); }
                    }
                }
            }
            _ => {}
        }
    }

    // 标准 HID Battery Strength（0x0006:0x0020）：覆盖未知厂商，也作为已知厂商未命中时的回退
    for iface in &ifaces {
        if iface.battery_caps.is_empty() || vendor_hit.contains(&(iface.vid, iface.pid)) {
            continue;
        }
        prefixes.insert(format!("hid:gen:{:04x}:{:04x}", iface.vid, iface.pid));
        if probed_gen.insert((iface.vid, iface.pid)) {
            if let Some(r) = query_generic(iface) {
                if seen_ids.insert(r.id.clone()) { live.push(r); }
            }
        }
    }

    let mut out = {
        let mut cache = cache_lock().lock().unwrap();
        apply_sleep_grace(&mut cache, &live, &prefixes, Instant::now())
    };
    out.extend(query_xinput());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vendor_packets() {
        assert_eq!(parse_hidpp_battery(&[84, 4, 0, 0]), Some((84, false)));
        assert_eq!(parse_hidpp_battery(&[62, 4, 1, 0]), Some((62, true)));
        assert_eq!(parse_hidpp_battery(&[0, 0, 0]), None);

        let mp = build_compx_mouse_pkt(20, true);
        assert_eq!(mp[..=16].iter().fold(0u8, |a, &b| a.wrapping_add(b)), 0x55);
        let mut mr = [0u8; 20];
        mr[0] = 0x08; mr[1] = 0x04; mr[6] = 73; mr[7] = 1;
        assert_eq!(parse_compx_mouse(&mr), Some((73, true)));

        let kp = build_compx_kb_pkt();
        assert_eq!(kp[19], 0x5D);
        let kr = [0x13, 0x4A, 0x01, 0x00, 0x02, 0x61, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xC2];
        assert_eq!(parse_compx_kb(&kr), Some((97, false)));

        let mut ar = [0u8; 33];
        ar[1] = 0x30; ar[2] = 0; ar[5..9].copy_from_slice(b"M137"); ar[14] = 88; ar[15] = 1;
        assert_eq!(parse_aula_cb(&ar), Some(AulaReply::Online { identity: "M137".into(), pct: 88, charging: false }));
        ar[2] = 2;
        assert_eq!(parse_aula_cb(&ar), Some(AulaReply::Asleep));

        let rp = build_razer_pkt(91, 0x1F, 0x07, 0x80);
        assert_eq!((rp.len(), rp[7], rp[8]), (91, 0x07, 0x80));
        let mut rr = vec![0u8; 91];
        rr[1] = 0x02; rr[7] = 0x07; rr[8] = 0x80; rr[10] = 204;
        assert_eq!(parse_razer_battery(&rr), Some(80));

        let mut ds = vec![0u8; 64];
        ds[0] = 0x01; ds[53] = 0x16;
        assert_eq!(parse_sony_battery(0x0CE6, &ds), Some((65, true)));
    }

    #[test]
    fn normalizes_generic_and_xinput_and_sleep_grace() {
        assert!(is_battery_strength(0x0006, 0x0020));
        assert!(!is_battery_strength(0xFF00, 0x0020));
        assert_eq!(battery_pct_from_raw(0, 100), None);
        assert_eq!(battery_pct_from_raw(204, 255), Some(80));
        assert_eq!(battery_pct_from_raw(7, 10), Some(70));

        assert_eq!(map_xinput_battery(0, 3), None);
        assert_eq!(map_xinput_battery(1, 3), None);
        assert_eq!(map_xinput_battery(2, 2), Some(65));
        assert_eq!(map_xinput_battery(3, 3), Some(100));

        assert_eq!(generic_name(0x24AE, 0x1412, "2.4G Wireless Receiver"), "Rapoo VT3");
        assert_eq!(generic_name(0x046A, 0x00EA, ""), "CHERRY MX 3.0S");
        assert_eq!(generic_name(0x24AE, 0x1412, "Rapoo VT3 Mouse"), "Rapoo VT3 Mouse");

        let t0 = Instant::now();
        let mut cache = HashMap::new();
        let prefixes: HashSet<String> = ["hid:logi:c548:".to_string()].into_iter().collect();
        let live = vec![HidReading {
            id: "hid:logi:c548:1".into(),
            gear: Gear { name: "MX Master 3S".into(), pct: 85, charging: false, kind: Kind::Mouse },
        }];
        assert_eq!(apply_sleep_grace(&mut cache, &live, &prefixes, t0).len(), 1);
        // 接收器仍在且 45s 内休眠 -> 保留缓存电量
        let kept = apply_sleep_grace(&mut cache, &[], &prefixes, t0 + Duration::from_secs(45));
        assert_eq!(kept, vec![Gear { name: "MX Master 3S".into(), pct: 85, charging: false, kind: Kind::Mouse }]);
        // 超过 5 分钟 -> 自动过期
        assert!(apply_sleep_grace(&mut cache, &[], &prefixes, t0 + Duration::from_secs(301)).is_empty());
        // 拔掉接收器 -> 立即清除
        let _ = apply_sleep_grace(&mut cache, &live, &prefixes, t0);
        assert!(apply_sleep_grace(&mut cache, &[], &HashSet::new(), t0 + Duration::from_secs(5)).is_empty());
    }

    #[test]
    fn lists_without_failing() {
        for g in list() {
            assert!(g.pct <= 100 && !g.name.is_empty());
        }
    }
}
