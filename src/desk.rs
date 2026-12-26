//! 桌面图标的位置。顶栏和 Dock 占位会改变屏幕的可用区域，Explorer 随之重排图标，退出后也不会还原，
//! 多块屏时还可能把副屏的图标挪走。所以占位之前记下位置，占位之后把跑到别的屏的送回去，退出时放回原处。
//! 主人自己挪过的不动；桌面设成「自动排列图标」时完全不管。
use std::collections::HashMap;
use std::sync::Mutex;
use windows::core::Interface;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

type Pos = (i32, i32);
type Icons = HashMap<String, Pos>;

/// 自动隐藏只是临时改变工作区。重启三秒整理会把期间的手动移动误当作 Explorer 重排。
pub enum Change { Layout, AutoHide }

impl Change {
    pub fn needs_snapshot(self, previous: &[[i32; 4]], next: &[[i32; 4]]) -> bool {
        matches!(self, Self::Layout) && !previous.is_empty() && previous != next
    }
}

/// 占位前、占位后的位置，以及记录时的屏幕布局：布局变了，旧位置就没有意义
#[derive(Clone, Debug, Default, PartialEq)]
struct Memo { screens: String, before: Icons, after: Icons, /** Explorer 已经排完，after 有效 */ done: bool }
/// 问 Explorer 时会顺带处理别的消息，可能又绕回这里，所以每次都取出来用、用完放回，不占着锁
static MEMO: Mutex<Option<Memo>> = Mutex::new(None);

fn file() -> std::path::PathBuf { crate::config::dir().join("desktop.state") }

impl Memo {
    /// 每行：占位前 x|y|占位后 x|y|图标；第一行是屏幕布局
    fn text(&self) -> String {
        let mut s = format!("{}\n", self.screens);
        for (k, b) in &self.before { if let Some(a) = self.after.get(k) { s += &format!("{}|{}|{}|{}|{k}\n", b.0, b.1, a.0, a.1); } }
        s
    }
    fn parse(s: &str) -> Option<Memo> {
        let mut l = s.lines();
        let mut m = Memo { screens: l.next()?.into(), done: true, ..Default::default() };
        for l in l {
            let mut p = l.splitn(5, '|');
            let mut n = || p.next()?.parse::<i32>().ok();
            let (Some(a), Some(b), Some(c), Some(d)) = (n(), n(), n(), n()) else { continue };
            let Some(k) = p.next() else { continue };
            m.before.insert(k.into(), (a, b));
            m.after.insert(k.into(), (c, d));
        }
        Some(m)
    }
    /// 占位期间主人自己挪过、新放上来的，以现在的位置为准
    fn fold(&mut self, now: &Icons) {
        for (k, p) in now { if self.after.get(k) != Some(p) { self.before.insert(k.clone(), *p); } }
        self.before.retain(|k, _| now.contains_key(k));
    }
    /// 退出时要放回去的：只有 Explorer 挪动的那些
    fn undo(&self, now: &Icons) -> Icons {
        now.iter().filter(|(k, p)| self.after.get(*k) == Some(*p)).filter_map(|(k, p)| self.before.get(k).filter(|b| *b != p).map(|b| (k.clone(), *b))).collect()
    }
}

fn has(r: &RECT, p: Pos) -> bool { p.0 >= r.left && p.0 < r.right && p.1 >= r.top && p.1 < r.bottom }
/// 占位后跑到别的屏、或者哪块屏上都看不到的图标：送回原来那块屏的可用区域。屏是 (整块, 可用区域)
fn lost(before: &Icons, now: &Icons, all: &[(RECT, RECT)], cell: Pos) -> Icons {
    let at = |p: Pos| all.iter().position(|s| has(&s.0, p));
    now.iter().filter_map(|(k, p)| {
        let b = *before.get(k)?;
        let i = at(b)?;
        if at(*p) == Some(i) { return None; }
        let w = all[i].1;
        let fit = |v: i32, a: i32, z: i32, c: i32| v.min(z - c).max(a);
        Some((k.clone(), (fit(b.0, w.left, w.right, cell.0), fit(b.1, w.top, w.bottom, cell.1))))
    }).collect()
}

fn screens() -> Vec<(RECT, RECT)> { crate::view::displays().iter().map(|i| (i.rect, crate::view::work_of(i.mon).unwrap_or(i.rect))).collect() }
fn layout() -> String {
    let mut v: Vec<String> = crate::view::displays().iter().map(|i| format!("{},{},{},{},{}", i.rect.left, i.rect.top, i.rect.right, i.rect.bottom, i.dpi)).collect();
    v.sort();
    v.join(";")
}

struct Pidl(*mut ITEMIDLIST);
impl Drop for Pidl { fn drop(&mut self) { unsafe { CoTaskMemFree(Some(self.0 as _)); } } }

/// 桌面的图标视图；坐标原点是所有屏拼起来的左上角
struct Desk { view: IFolderView2, org: Pos }
impl Desk {
    fn open() -> windows::core::Result<Desk> {
        unsafe {
            let w: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL)?;
            let (none, mut h) = (VARIANT::default(), 0);
            let d = w.FindWindowSW(&none, &none, SWC_DESKTOP, &mut h, SWFO_NEEDDISPATCH)?;
            let b: IShellBrowser = d.cast::<IServiceProvider>()?.QueryService(&SID_STopLevelBrowser)?;
            Ok(Desk { view: b.QueryActiveShellView()?.cast()?, org: (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN)) })
        }
    }
    fn auto(&self) -> bool { unsafe { self.view.GetCurrentFolderFlags() }.map_or(true, |f| f & FWF_AUTOARRANGE.0 as u32 != 0) }
    fn cell(&self) -> Pos { let mut p = POINT::default(); unsafe { let _ = self.view.GetSpacing(&mut p); } (p.x.clamp(32, 400), p.y.clamp(32, 400)) }
    fn each(&self, mut f: impl FnMut(String, Pidl, Pos)) -> windows::core::Result<()> {
        unsafe {
            for i in 0..self.view.ItemCount(SVGIO_ALLVIEW)? {
                // 数的途中图标可能增减，单个取不到就跳过
                let (Ok(id), Ok(item)) = (self.view.Item(i).map(Pidl), self.view.GetItem::<IShellItem>(i)) else { continue };
                let (Ok(p), Ok(n)) = (self.view.GetItemPosition(id.0), item.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING)) else { continue };
                let name = n.to_string().unwrap_or_default();
                CoTaskMemFree(Some(n.0 as _));
                if !name.is_empty() { f(name, id, (p.x + self.org.0, p.y + self.org.1)); }
            }
        }
        Ok(())
    }
    fn icons(&self) -> windows::core::Result<Icons> { let mut m = Icons::new(); self.each(|k, _, p| { m.insert(k, p); })?; Ok(m) }
    fn put(&self, to: &Icons) -> windows::core::Result<()> {
        if to.is_empty() { return Ok(()); }
        let (mut ids, mut at) = (vec![], vec![]);
        self.each(|k, id, _| if let Some(p) = to.get(&k) { ids.push(id); at.push(POINT { x: p.0 - self.org.0, y: p.1 - self.org.1 }); })?;
        let v: Vec<*const ITEMIDLIST> = ids.iter().map(|i| i.0 as *const _).collect();
        if v.is_empty() { return Ok(()); }
        unsafe { self.view.SelectAndPositionItems(v.len() as u32, v.as_ptr(), Some(at.as_ptr()), SVSI_POSITIONITEM.0 as u32) }
    }
}

fn save(m: &Memo) { let _ = std::fs::write(file(), m.text()); }
fn note(what: &str, r: windows::core::Result<()>) { if let Err(e) = r { crate::config::log(&format!("{what}: {e}")); } }

/// 占位之前：记下图标现在的位置。上次没来得及还原的（崩溃、关机）先还原
pub fn remember() {
    if cfg!(feature = "shot") { return; }
    note("记录桌面图标", (|| {
        if file().exists() { restore(); }
        let d = Desk::open()?;
        if d.auto() { return Ok(()); }
        let v = d.icons()?;
        *MEMO.lock().unwrap() = Some(Memo { screens: layout(), before: v.clone(), after: v, done: false });
        Ok(())
    })());
}
/// 占位即将改变：先认下主人这段时间自己挪动的
pub fn before_change() {
    if cfg!(feature = "shot") { return; }
    let Some(mut m) = MEMO.lock().unwrap().take() else { return };
    // 上次改变后 Explorer 还没排完，分不清是谁挪的
    if m.done { if let Ok(v) = Desk::open().and_then(|d| d.icons()) { m.fold(&v); m.done = false; } }
    *MEMO.lock().unwrap() = Some(m);
}
/// 占位生效、Explorer 排完之后：找回跑丢的图标，记下现在的位置
pub fn settle() {
    if cfg!(feature = "shot") { return; }
    let Some(mut m) = MEMO.lock().unwrap().take() else { return };
    if m.screens != layout() { return forget(); }
    note("整理桌面图标", (|| {
        let d = Desk::open()?;
        if d.auto() { return Ok(()); }
        d.put(&lost(&m.before, &d.icons()?, &screens(), d.cell()))?;
        m.after = d.icons()?;
        m.done = true;
        save(&m);
        Ok(())
    })());
    *MEMO.lock().unwrap() = Some(m);
}
/// 显示器增减或分辨率变了：图标本来就会重排，旧位置作废
pub fn check() { let old = MEMO.lock().unwrap().as_ref().is_some_and(|m| m.screens != layout()); if old { forget(); } }
fn forget() { *MEMO.lock().unwrap() = None; let _ = std::fs::remove_file(file()); }

/// 占位释放、任务栏恢复之后：把被 Explorer 挪动的图标放回原处
pub fn restore() {
    if cfg!(feature = "shot") { return; }
    let live = MEMO.lock().unwrap().take();
    let Some(mut m) = live.or_else(|| Memo::parse(&std::fs::read_to_string(file()).ok()?)) else { return };
    if m.screens == layout() {
        note("还原桌面图标", (|| {
            let d = Desk::open()?;
            if d.auto() { return Ok(()); }
            let now = d.icons()?;
            // 刚占位就退出：还没来得及记占位后的位置，全部放回
            if !m.done { m.after = now.clone(); }
            d.put(&m.undo(&now))
        })());
    }
    let _ = std::fs::remove_file(file());
}

#[cfg(test)]
mod tests {
    use super::*;
    fn icons(v: &[(&str, Pos)]) -> Icons { v.iter().map(|(k, p)| (k.to_string(), *p)).collect() }
    fn r(l: i32, t: i32, r: i32, b: i32) -> RECT { RECT { left: l, top: t, right: r, bottom: b } }

    #[test]
    fn auto_hide_does_not_restart_desktop_snapshot() {
        let shown = [[0, 45, 108, 0], [0; 4]];
        let hidden = [[0, 0, 108, 0], [0; 4]];
        assert!(!Change::AutoHide.needs_snapshot(&shown, &hidden));
        assert!(!Change::AutoHide.needs_snapshot(&hidden, &shown));
        assert!(Change::Layout.needs_snapshot(&shown, &hidden));
        assert!(!Change::Layout.needs_snapshot(&shown, &shown));
        assert!(!Change::Layout.needs_snapshot(&[], &shown));
    }

    #[test]
    fn manual_icon_moves_survive_auto_hide() {
        let before = icons(&[("a", (10, 5)), ("b", (-600, 20)), ("c", (140, 5))]);
        let after = icons(&[("a", (10, 50)), ("b", (-600, 20)), ("c", (140, 50))]);
        let mut m = Memo { before, after, done: true, ..Default::default() };
        // 单屏顶栏收起后，主人挪动主屏和副屏的图标，c 仍在 Explorer 挪到的位置。
        let now = icons(&[("a", (330, 400)), ("b", (-300, 150)), ("c", (140, 50))]);
        if Change::AutoHide.needs_snapshot(&[[0, 45, 0, 0], [0; 4]], &[[0; 4]; 2]) {
            m.after = now.clone();
        }
        assert_eq!(m.undo(&now), icons(&[("c", (140, 5))]));
    }

    #[test]
    fn puts_back_only_what_explorer_moved() {
        let mut m = Memo { screens: "x".into(), before: icons(&[("a", (0, 0)), ("b", (0, 100)), ("c", (0, 200))]), after: icons(&[("a", (0, 30)), ("b", (0, 130)), ("c", (0, 200))]), done: true };
        // b 被主人挪走了，d 是新放的，c 本来就没动
        let now = icons(&[("a", (0, 30)), ("b", (500, 500)), ("c", (0, 200)), ("d", (90, 90))]);
        assert_eq!(m.undo(&now), icons(&[("a", (0, 0))]));
        // 占位再次改变前先认下来：之后退出时 b、d 留在主人放的地方
        m.fold(&now);
        assert_eq!(m.before, icons(&[("a", (0, 0)), ("b", (500, 500)), ("c", (0, 200)), ("d", (90, 90))]));
        // 删掉的不再记
        m.fold(&icons(&[("a", (0, 30))]));
        assert_eq!(m.before.len(), 1);
    }
    #[test]
    fn finds_lost_icons() {
        // 副屏在左边，坐标为负
        let all = [(r(0, 0, 1920, 1080), r(0, 30, 1920, 1000)), (r(-1920, 0, 0, 1080), r(-1920, 30, 0, 1000))];
        let before = icons(&[("a", (10, 0)), ("b", (-1900, 0)), ("c", (-100, 1000)), ("d", (-500, 500))]);
        let now = icons(&[("a", (10, 30)), ("b", (200, 30)), ("c", (5000, 5000)), ("d", (-500, 530)), ("new", (9000, 0))]);
        // 同一块屏里的小挪动不管；跑到主屏的、看不见的送回副屏，并避开顶栏和 Dock
        assert_eq!(lost(&before, &now, &all, (100, 100)), icons(&[("b", (-1900, 30)), ("c", (-100, 900))]));
    }
    #[test]
    fn memo_roundtrip() {
        let m = Memo { screens: "0,0,1920,1080,1".into(), before: icons(&[("C:\\桌面\\a.lnk", (-5, 0))]), after: icons(&[("C:\\桌面\\a.lnk", (-5, 30))]), done: true };
        assert_eq!(Memo::parse(&m.text()), Some(m));
        assert!(Memo::parse("").is_none() && Memo::parse("x\n1|2|坏的\n").unwrap().before.is_empty());
    }
}
