//! 从别的程序拖东西到 Dock、顶栏上。WM_DROPFILES 只在松手后才来，悬停期间要靠 IDropTarget 才知道：
//! 拖着停在图标上一会儿就把那个应用的窗口切到前面，好继续拖进去（和系统任务栏一样）。
//! 松手时仍转成 WM_DROPFILES，后面的处理与原来相同，也不会让拖出方一直等着。
use crate::{emit, tasks, Ev};
use std::cell::Cell;
use windows::core::{implement, Ref, Result};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::Com::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::*;
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::DROPFILES;
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_DROPFILES};

/// 停多久切过去；一个应用有几个窗口时，继续停着每隔多久换下一个
pub const FIRST: u32 = 500;
pub const NEXT: u32 = 1200;

/// 正拖着东西停在某个应用上
pub struct Spring { pub id: String, wins: Vec<isize>, n: usize }
impl Spring {
    /// mru：最近用过的在前。最前面那个已经在前台、又有别的窗口时，从下一个开始
    pub fn new(id: String, wins: &[isize], mru: &[isize], fg: isize) -> Spring {
        let mut wins = wins.to_vec();
        wins.sort_by_key(|h| mru.iter().position(|m| m == h).unwrap_or(usize::MAX));
        let n = (wins.len() > 1 && wins[0] == fg) as usize;
        Spring { id, wins, n }
    }
    /// 该切到哪个窗口，之后还要不要接着换
    pub fn next(&mut self) -> Option<(isize, bool)> {
        let h = *self.wins.get(self.n % self.wins.len().max(1))?;
        self.n += 1;
        Some((h, self.wins.len() > 1))
    }
}

fn hdrop() -> FORMATETC { FORMATETC { cfFormat: CF_HDROP.0, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 } }

/// 松手时回给拖出方的结果。只能移动的不收：回了「移动」，对方会把原文件删掉
fn effect(files: bool, allowed: DROPEFFECT) -> DROPEFFECT {
    if !files { return DROPEFFECT_NONE; }
    [DROPEFFECT_COPY, DROPEFFECT_LINK].into_iter().find(|e| allowed.0 & e.0 != 0).unwrap_or(DROPEFFECT_NONE)
}

#[implement(IDropTarget)]
struct Target { hwnd: isize, /** 能在这里放下文件；否则只管悬停 */ take: bool, files: Cell<bool> }

impl Target {
    fn at(&self, pt: &POINTL) -> POINT {
        let mut p = POINT { x: pt.x, y: pt.y };
        unsafe { let _ = ScreenToClient(tasks::hw(self.hwnd), &mut p); }
        p
    }
    fn over(&self, pt: &POINTL, e: *mut DROPEFFECT) {
        if !e.is_null() { unsafe { *e = effect(self.files.get(), *e); } }
        let p = self.at(pt);
        emit(Ev::Over(self.hwnd, p.x, p.y));
    }
}

impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(&self, d: Ref<IDataObject>, _: MODIFIERKEYS_FLAGS, pt: &POINTL, e: *mut DROPEFFECT) -> Result<()> {
        self.files.set(self.take && d.as_ref().is_some_and(|d| unsafe { d.QueryGetData(&hdrop()) } == S_OK));
        self.over(pt, e);
        Ok(())
    }
    // 鼠标不动也会一直来：Dock 自己在动（弹出、放大）时，指着的图标会变
    fn DragOver(&self, _: MODIFIERKEYS_FLAGS, pt: &POINTL, e: *mut DROPEFFECT) -> Result<()> { self.over(pt, e); Ok(()) }
    fn DragLeave(&self) -> Result<()> { emit(Ev::Out(self.hwnd)); Ok(()) }
    fn Drop(&self, d: Ref<IDataObject>, _: MODIFIERKEYS_FLAGS, pt: &POINTL, e: *mut DROPEFFECT) -> Result<()> {
        let ok = self.files.get() && d.as_ref().is_some_and(|d| unsafe { post(d, tasks::hw(self.hwnd), self.at(pt)) }.is_ok());
        if !e.is_null() { unsafe { *e = effect(ok, *e); } }
        emit(Ev::Out(self.hwnd));
        Ok(())
    }
}

/// 复制一份文件列表，写上落点，当作 WM_DROPFILES 发给窗口；由收的那边释放
unsafe fn post(d: &IDataObject, h: HWND, at: POINT) -> Result<()> {
    let mut m = d.GetData(&hdrop())?;
    let r = (|| {
        let src = m.u.hGlobal;
        let n = GlobalSize(src);
        if n < size_of::<DROPFILES>() { return Err(E_INVALIDARG.into()); }
        let copy = GlobalAlloc(GMEM_MOVEABLE, n)?;
        let (a, b) = (GlobalLock(src) as *const u8, GlobalLock(copy) as *mut u8);
        let ok = !a.is_null() && !b.is_null();
        if ok {
            std::ptr::copy_nonoverlapping(a, b, n);
            // DROPFILES 按 1 字节对齐，直接写字段即可
            let f = b as *mut DROPFILES;
            (*f).pt = at;
            (*f).fNC = false.into();
        }
        if !a.is_null() { let _ = GlobalUnlock(src); }
        if !b.is_null() { let _ = GlobalUnlock(copy); }
        let r = if ok { PostMessageW(Some(h), WM_DROPFILES, WPARAM(copy.0 as usize), LPARAM(0)) } else { Err(E_OUTOFMEMORY.into()) };
        if r.is_err() { let _ = GlobalFree(Some(copy)); }
        r
    })();
    ReleaseStgMedium(&mut m);
    r
}

/// 登记窗口。单独提权运行时不登记：系统会挡住资源管理器的拖放，留给 DragAcceptFiles 那条路
pub fn watch(h: HWND, take: bool) {
    if crate::admin::raised() { return; }
    let t: IDropTarget = Target { hwnd: h.0 as isize, take, files: Cell::new(false) }.into();
    if let Err(e) = unsafe { RegisterDragDrop(h, &t) } { crate::config::log(&format!("无法接收拖放: {e}")); }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn spring_order() {
        let mut s = Spring::new("a".into(), &[1, 2, 3], &[3, 1], 9);
        assert_eq!([s.next(), s.next(), s.next(), s.next()], [3, 1, 2, 3].map(|h| Some((h, true))));
        // 最近用的已经在前台：直接看下一个；只有一个窗口就还是它
        assert_eq!(Spring::new("a".into(), &[1, 2], &[2, 1], 2).next(), Some((1, true)));
        assert_eq!(Spring::new("a".into(), &[2], &[2], 2).next(), Some((2, false)));
        assert_eq!(Spring::new("a".into(), &[], &[], 0).next(), None);
    }
    /// 用系统真正的数据对象走一遍：进入、松手，窗口收到的文件和落点都要对
    #[test]
    fn drop_becomes_message() {
        use windows::core::{w, HSTRING};
        use windows::Win32::UI::Shell::*;
        use windows::Win32::UI::WindowsAndMessaging::*;
        unsafe {
            OleInitialize(None).unwrap();
            let h = CreateWindowExW(WS_EX_TOOLWINDOW, w!("Static"), w!(""), WS_POPUP, 100, 200, 300, 80, None, None, None, None).unwrap();
            let file = std::env::current_exe().unwrap();
            let id = ILCreateFromPathW(&HSTRING::from(file.as_path()));
            let d: IDataObject = SHCreateShellItemArrayFromIDLists(&[id.cast_const()]).unwrap().BindToHandler(None, &BHID_DataObject).unwrap();
            ILFree(Some(id));
            let mk = |take| -> IDropTarget { Target { hwnd: h.0 as isize, take, files: Cell::new(false) }.into() };
            let (key, pt, all) = (MODIFIERKEYS_FLAGS(0), POINTL { x: 130, y: 215 }, DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK);
            let mut m = MSG::default();
            // 顶栏只管悬停，不收文件
            let (t, mut e) = (mk(false), all);
            t.DragEnter(&d, key, pt, &mut e).unwrap();
            assert_eq!(e, DROPEFFECT_NONE);
            let (t, mut e) = (mk(true), all);
            t.DragEnter(&d, key, pt, &mut e).unwrap();
            assert_eq!(e, DROPEFFECT_COPY);
            assert!(!PeekMessageW(&mut m, Some(h), WM_DROPFILES, WM_DROPFILES, PM_REMOVE).as_bool());
            e = all;
            t.Drop(&d, key, pt, &mut e).unwrap();
            assert_eq!(e, DROPEFFECT_COPY);
            assert!(PeekMessageW(&mut m, Some(h), WM_DROPFILES, WM_DROPFILES, PM_REMOVE).as_bool());
            let (f, mut p, mut b) = (HDROP(m.wParam.0 as _), POINT::default(), [0u16; 1024]);
            let _ = DragQueryPoint(f, &mut p);
            assert_eq!((DragQueryFileW(f, u32::MAX, None), p.x, p.y), (1, 30, 15));
            let n = DragQueryFileW(f, 0, Some(&mut b)) as usize;
            assert!(String::from_utf16_lossy(&b[..n]).eq_ignore_ascii_case(&file.to_string_lossy()));
            DragFinish(f);
            let _ = DestroyWindow(h);
        }
    }
    #[test]
    fn never_answers_move() {
        let all = DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK;
        assert_eq!(effect(true, all), DROPEFFECT_COPY);
        assert_eq!(effect(true, DROPEFFECT_LINK | DROPEFFECT_MOVE), DROPEFFECT_LINK);
        assert_eq!(effect(true, DROPEFFECT_MOVE), DROPEFFECT_NONE);
        assert_eq!(effect(false, all), DROPEFFECT_NONE);
    }
}
