//! 蓝牙鼠标、键盘、耳机的电量。读的是系统「设置」里显示的同一份数据；
//! 用自带 2.4G 接收器的设备各家协议不同，系统不知道电量，这里也没有。
use windows::core::PCWSTR;
use windows::Win32::Foundation::DEVPROPKEY;

#[derive(Clone, Debug, PartialEq)]
pub struct Gear { pub name: String, pub pct: u8 }

#[link(name = "cfgmgr32")]
extern "system" {
    fn CM_Get_Device_ID_List_SizeW(len: *mut u32, filter: PCWSTR, flags: u32) -> u32;
    fn CM_Get_Device_ID_ListW(filter: PCWSTR, buf: *mut u16, len: u32, flags: u32) -> u32;
    fn CM_Locate_DevNodeW(dev: *mut u32, id: PCWSTR, flags: u32) -> u32;
    fn CM_Get_DevNode_PropertyW(dev: u32, key: *const DEVPROPKEY, kind: *mut u32, buf: *mut u8, len: *mut u32, flags: u32) -> u32;
}
const fn key(fmtid: u128, pid: u32) -> DEVPROPKEY { DEVPROPKEY { fmtid: windows::core::GUID::from_u128(fmtid), pid } }
const BATTERY: DEVPROPKEY = key(0x104EA319_6EE2_4701_BD47_8DDBF425BBE5, 2);
const LINKED: DEVPROPKEY = key(0x83DA6326_97A6_4088_9453_A1923F573B29, 15);
const NAME: DEVPROPKEY = key(0xB725F130_47EF_101A_A5F1_02608C9EEBAC, 10);

fn ids(kind: &str) -> Vec<String> {
    let k = windows::core::HSTRING::from(kind);
    // 1 = 按枚举器筛选，0x100 = 只要现在在的
    let (mut n, f) = (0, 0x101);
    unsafe {
        if CM_Get_Device_ID_List_SizeW(&mut n, PCWSTR(k.as_ptr()), f) != 0 || n == 0 { return vec![]; }
        let mut b = vec![0u16; n as usize];
        if CM_Get_Device_ID_ListW(PCWSTR(k.as_ptr()), b.as_mut_ptr(), n, f) != 0 { return vec![]; }
        b.split(|c| *c == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect()
    }
}
fn prop(dev: u32, k: &DEVPROPKEY) -> Option<Vec<u8>> {
    let (mut b, mut n, mut t) = (vec![0u8; 512], 512, 0);
    (unsafe { CM_Get_DevNode_PropertyW(dev, k, &mut t, b.as_mut_ptr(), &mut n, 0) } == 0 && n > 0).then(|| { b.truncate(n as usize); b })
}
/// 设备编号里的蓝牙地址：同一个设备的各项服务靠它归到一起
fn addr(id: &str) -> Option<String> {
    let up = id.to_uppercase();
    up.split(|c: char| !c.is_ascii_alphanumeric()).rfind(|s| s.len() == 12 && s.bytes().all(|b| b.is_ascii_hexdigit()) && !matches!(*s, "000000000000" | "00805F9B34FB")).map(String::from)
}
/// 一条记录：(地址, 名称（只有设备本身那条有）, 电量, 是否连着)
type Row = (String, Option<String>, Option<u8>, Option<bool>);
fn merge(rows: Vec<Row>) -> Vec<Gear> {
    let mut v: Vec<Row> = vec![];
    for r in rows {
        match v.iter_mut().find(|x| x.0 == r.0) {
            Some(x) => { x.1 = x.1.take().or(r.1); x.2 = x.2.or(r.2); x.3 = match (x.3, r.3) { (Some(a), Some(b)) => Some(a || b), (a, b) => a.or(b) }; }
            None => v.push(r),
        }
    }
    let mut v: Vec<Gear> = v.into_iter().filter(|r| r.3 == Some(true)).filter_map(|r| Some(Gear { name: r.1?, pct: r.2.filter(|p| *p <= 100)? })).collect();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}
/// 连着的蓝牙设备。要逐个问系统，放在工作线程里调用
pub fn list() -> Vec<Gear> {
    let mut rows = vec![];
    for id in ["BTHENUM", "BTHLE", "BTHLEDEVICE"].iter().flat_map(|k| ids(k)) {
        let Some(a) = addr(&id) else { continue };
        let (mut d, w) = (0, windows::core::HSTRING::from(&id));
        if unsafe { CM_Locate_DevNodeW(&mut d, PCWSTR(w.as_ptr()), 0) } != 0 { continue; }
        let name = id.to_uppercase().contains("DEV_").then(|| prop(d, &NAME)).flatten().map(|b| {
            let u: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
            String::from_utf16_lossy(&u)
        }).filter(|s| !s.is_empty());
        rows.push((a, name, prop(d, &BATTERY).map(|b| b[0]), prop(d, &LINKED).map(|b| b[0] != 0)));
    }
    merge(rows)
}
/// 按名字猜图标；猜不出就用蓝牙标志
pub fn icon(name: &str) -> u32 {
    let n = name.to_lowercase();
    let has = |v: &[&str]| v.iter().any(|x| n.contains(x));
    if has(&["mouse", "鼠标", "mx master", "mx anywhere"]) { 0xE962 } else if has(&["keyboard", "键盘", "keys"]) { 0xE92E }
    else if has(&["buds", "pods", "head", "ear", "耳机", "wh-", "wf-", "beats"]) { 0xE7F6 } else if has(&["controller", "手柄", "gamepad"]) { 0xE7FC } else { 0xE702 }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn merges_services() {
        assert_eq!(addr(r"BTHENUM\DEV_A1B2C3D4E5F6\7&1A2B3C&0&BLUETOOTHDEVICE_A1B2C3D4E5F6").as_deref(), Some("A1B2C3D4E5F6"));
        assert_eq!(addr(r"BTHENUM\{0000111E-0000-1000-8000-00805F9B34FB}_VID&0001004C\7&1A&0&A1B2C3D4E5F6_C00000000").as_deref(), Some("A1B2C3D4E5F6"));
        assert_eq!(addr(r"BTHENUM\{0000110B-0000-1000-8000-00805F9B34FB}_LOCALMFG&0000\7&1A&0&000000000000_00000000"), None);
        let r = |a: &str, n: Option<&str>, p, on| (a.to_string(), n.map(String::from), p, on);
        let v = merge(vec![r("A", None, Some(80), None), r("A", Some("耳机"), None, Some(true)), r("B", Some("没连着"), Some(50), Some(false)), r("C", Some("不报电量"), None, Some(true)), r("D", Some("Mouse"), Some(15), Some(true))]);
        assert_eq!(v, [Gear { name: "Mouse".into(), pct: 15 }, Gear { name: "耳机".into(), pct: 80 }]);
    }
    #[test]
    fn lists_without_failing() { for g in list() { assert!(g.pct <= 100 && !g.name.is_empty()); } }
}
