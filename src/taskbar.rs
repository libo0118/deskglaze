//! 隐藏 / 恢复系统任务栏，以及崩溃后负责恢复的守护进程。绝不结束或注入 explorer。
use std::cell::Cell;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const AUTOHIDE: isize = 1;

thread_local! {
    static HIDDEN: Cell<bool> = const { Cell::new(false) };
    static HOOK: Cell<(isize, u32)> = const { Cell::new((0, 0)) };
}

fn state_file() -> std::path::PathBuf {
    crate::config::dir().join("taskbar.state")
}

pub fn pid_of(h: HWND) -> u32 {
    let mut p = 0;
    unsafe { GetWindowThreadProcessId(h, Some(&mut p)) };
    p
}

fn shell_pid() -> u32 {
    let h = unsafe { GetShellWindow() };
    if h.0.is_null() { 0 } else { pid_of(h) }
}

fn find(class: PCWSTR) -> Vec<HWND> {
    let sp = shell_pid();
    let mut v = vec![];
    let mut after: Option<HWND> = None;
    // 枚举途中窗口层级可能变化，限制次数以免兜圈
    for _ in 0..64 {
        let Ok(h) = (unsafe { FindWindowExW(None, after, class, None) }) else { break };
        if h.0.is_null() { break; }
        if sp != 0 && pid_of(h) == sp { v.push(h); }
        after = Some(h);
    }
    v
}

/// Explorer 的真任务栏（排除我们自己的托盘窗口）
pub fn explorer_tray() -> Option<HWND> {
    find(w!("Shell_TrayWnd")).first().copied()
}

/// 任务栏能处理消息了（刚登录时 Explorer 还在启动）；shown：还要求已经显示出来
pub fn ready(shown: bool) -> bool {
    explorer_tray().is_some_and(|h| unsafe {
        (!shown || IsWindowVisible(h).as_bool()) && SendMessageTimeoutW(h, WM_NULL, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, 500, None).0 != 0
    })
}

fn bars() -> Vec<HWND> {
    let mut v = find(w!("Shell_TrayWnd"));
    v.extend(find(w!("Shell_SecondaryTrayWnd")));
    v
}

fn abm(msg: u32, h: HWND, lp: isize) -> usize {
    let mut d = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, hWnd: h, lParam: LPARAM(lp), ..Default::default() };
    crate::tray::direct(|| unsafe { SHAppBarMessage(msg, &mut d) })
}

/// 打在变透明的任务栏上的标记，恢复时（可能是守护进程、下次启动）据此撤掉
const VEIL: PCWSTR = w!("DeskGlaze.Veil");
fn style(h: HWND) -> i32 { unsafe { GetWindowLongW(h, GWL_EXSTYLE) } }
/// 藏起来的同时变成全透明：占位、显示器变化时 Explorer 会把任务栏重新显示出来，
/// 等我们收到通知再藏总要慢一拍，透明了就不会闪一下
fn veil(h: HWND) {
    unsafe {
        let (ex, mut a, mut f) = (style(h), 255u8, LAYERED_WINDOW_ATTRIBUTES_FLAGS(0));
        let ours = !GetPropW(h, VEIL).0.is_null();
        if ex & WS_EX_LAYERED.0 as i32 != 0 {
            // 别的软件设的样式不碰
            if !ours || GetLayeredWindowAttributes(h, None, Some(&mut a), Some(&mut f)).is_ok() && a == 0 { return; }
        }
        if IsHungAppWindow(h).as_bool() || SetPropW(h, VEIL, Some(HANDLE(1 as _))).is_err() { return; }
        SetWindowLongW(h, GWL_EXSTYLE, ex | WS_EX_LAYERED.0 as i32);
        if SetLayeredWindowAttributes(h, COLORREF(0), 0, LWA_ALPHA).is_err() { unveil(h); }
    }
}
fn unveil(h: HWND) {
    unsafe {
        if GetPropW(h, VEIL).0.is_null() { return; }
        let _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
        SetWindowLongW(h, GWL_EXSTYLE, style(h) & !(WS_EX_LAYERED.0 as i32));
        let _ = RemovePropW(h, VEIL);
    }
}

pub fn hide() {
    let Some(main) = explorer_tray() else { return };
    let st = abm(ABM_GETSTATE, main, 0) as isize;
    // 原始状态先落盘，守护进程据此恢复；已有文件说明上次异常退出，保留更早的真实状态
    if !state_file().exists() && std::fs::write(state_file(), st.to_string()).is_err() {
        crate::config::log("无法写入 taskbar.state，放弃隐藏任务栏");
        return;
    }
    if st & AUTOHIDE == 0 {
        abm(ABM_SETSTATE, main, st | AUTOHIDE);
    }
    HIDDEN.set(true);
    hide_windows(main);
}

fn hide_windows(main: HWND) {
    for b in bars() {
        veil(b);
        if unsafe { IsWindowVisible(b) }.as_bool() { unsafe { let _ = ShowWindowAsync(b, SW_HIDE); } }
    }
    watch(main);
}

pub fn keep_hidden() {
    if !HIDDEN.get() { return; }
    if let Some(main) = explorer_tray() { hide_windows(main); }
}

// 部分双屏系统会撤销 ABM_SETSTATE。只释放与隐藏任务栏完全吻合的一条，不覆盖其他 AppBar。
const WORK: PCWSTR = w!("DeskGlaze.WorkArea");
const EDGES: [u32; 4] = [ABE_LEFT, ABE_TOP, ABE_RIGHT, ABE_BOTTOM];
/// 矩形某条边的坐标
fn side(r: RECT, e: u32) -> i32 { match e { ABE_LEFT => r.left, ABE_TOP => r.top, ABE_RIGHT => r.right, _ => r.bottom } }
fn with_side(mut r: RECT, e: u32, v: i32) -> RECT {
    *match e { ABE_LEFT => &mut r.left, ABE_TOP => &mut r.top, ABE_RIGHT => &mut r.right, _ => &mut r.bottom } = v;
    r
}
/// 停在 e 边的任务栏朝屏幕里面的那条边
fn inner(bar: RECT, e: u32) -> i32 { side(bar, (e + 2) % 4) }
/// e 边的空白正好是停在那里的任务栏。两头可以让开别的占位（如顶栏）
fn strip(screen: RECT, work: RECT, bar: RECT, e: u32) -> bool {
    side(work, e) != side(screen, e) && side(bar, e) == side(screen, e) && inner(bar, e) == side(work, e)
        && [(e + 1) % 4, (e + 3) % 4].into_iter().all(|p| [side(screen, p), side(work, p)].contains(&side(bar, p)))
}

fn set_work(mut work: RECT) -> bool {
    // 不写用户配置，不广播给 Explorer，否则它会立即把占位改回去。
    unsafe { SystemParametersInfoW(SPI_SETWORKAREA, 0, Some(&mut work as *mut _ as _), Default::default()) }.is_ok()
}

#[derive(Clone, Copy, PartialEq)]
struct WorkArea { screen: RECT, work: RECT, bar: RECT }

fn work_area(b: HWND) -> Option<WorkArea> {
    use windows::Win32::Graphics::Gdi::*;
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let mut bar = RECT::default();
    unsafe {
        GetWindowRect(b, &mut bar).ok()?;
        if !GetMonitorInfoW(MonitorFromWindow(b, MONITOR_DEFAULTTONULL), &mut info).as_bool() { return None; }
    }
    Some(WorkArea { screen: info.rcMonitor, work: info.rcWork, bar })
}

// SPI_SETWORKAREA 写入整个矩形。写前重读，其他 AppBar 已改变任一边就留待下次核对。
fn change_side(expected: WorkArea, current: Option<WorkArea>, e: u32, to: i32, write: impl FnOnce(RECT) -> bool) -> bool {
    current == Some(expected) && write(with_side(expected.work, e, to))
}

/// 释放藏起来的任务栏在 e 边留下的空白（ABE_*）
pub(crate) fn free_side(screen: RECT, work: RECT, e: u32) {
    if !HIDDEN.get() { return; }
    for b in bars() {
        let mut bar = RECT::default();
        unsafe {
            if IsWindowVisible(b).as_bool() || GetWindowRect(b, &mut bar).is_err() || !strip(screen, work, bar, e) { continue; }
            // 本次未写入时，只撤销本次新建的标记，不能丢掉之前的恢复责任。
            let marked = !GetPropW(b, WORK).0.is_null();
            if !marked && SetPropW(b, WORK, Some(HANDLE(1 as _))).is_err() { return; }
            let expected = WorkArea { screen, work, bar };
            if (IsWindowVisible(b).as_bool() || !change_side(expected, work_area(b), e, side(screen, e), set_work)) && !marked {
                let _ = RemovePropW(b, WORK);
            }
        }
        break;
    }
}

fn restore_work(b: HWND, mut read: impl FnMut(HWND) -> Option<WorkArea>, write: impl FnOnce(RECT) -> bool) -> bool {
    if unsafe { GetPropW(b, WORK) }.0.is_null() { return true; }
    let Some(area) = read(b) else { return false };
    let WorkArea { screen, work, bar } = area;
    let freed = EDGES.into_iter().find(|&e| side(work, e) == side(screen, e) && strip(screen, with_side(work, e, inner(bar, e)), bar, e));
    if let Some(e) = freed { if !change_side(area, read(b), e, inner(bar, e), write) { return false; } }
    // 已写回或 Explorer 已重新布局，不再需要恢复这条边。
    unsafe { RemovePropW(b, WORK) }.is_ok()
}

/// 恢复任务栏。可在任何进程中调用；没有状态文件时只在 force 下动作，且只显示出来：
/// 主程序可能刚还原过并删掉了记录，再改会关掉用户自己开的自动隐藏。
pub fn restore(force: bool) {
    // 自检与正在用的那份同时运行，别去动它藏起来的任务栏
    if cfg!(feature = "shot") { return; }
    HIDDEN.set(false);
    let (h, _) = HOOK.replace((0, 0));
    if h != 0 {
        unsafe { let _ = UnhookWinEvent(HWINEVENTHOOK(h as _)); }
    }
    let mut restored = true;
    for b in bars() {
        restored &= restore_work(b, work_area, set_work);
        unveil(b);
    }
    let saved = std::fs::read_to_string(state_file()).ok().and_then(|s| s.trim().parse::<isize>().ok());
    if saved.is_none() && !force { return; }
    let Some(main) = explorer_tray() else { return };
    if let Some(st) = saved { abm(ABM_SETSTATE, main, st); }
    for b in bars() {
        unsafe {
            let _ = ShowWindow(b, SW_SHOWNA);
            // 「藏起来」是排队交给 Explorer 的（hide、on_show），上面这句却是插队立刻生效：
            // 刚藏完就退出时，还排着的「藏」会落在它后面，任务栏最后还是藏着。再排一个「显示」跟在所有「藏」的后面
            let _ = ShowWindowAsync(b, SW_SHOWNA);
        }
    }
    // 任一屏失败都保留状态文件，让守护进程重试；不影响其他屏和任务栏本身的恢复。
    if restored { let _ = std::fs::remove_file(state_file()); }
}

unsafe extern "system" fn on_show(_: HWINEVENTHOOK, _: u32, h: HWND, obj: i32, _: i32, _: u32, _: u32) {
    // Explorer 里每个菜单、提示、缩略图显示都会到这里：先看类名，是任务栏才去核对
    if obj == 0 && HIDDEN.get() && matches!(crate::tasks::class_of(h).as_str(), "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") && bars().contains(&h) {
        // 新接的显示器、重启后的 Explorer 会建新的任务栏
        veil(h);
        let _ = ShowWindowAsync(h, SW_HIDE);
    }
}

fn watch(main: HWND) {
    let pid = pid_of(main);
    let (h, p) = HOOK.get();
    if h != 0 && p == pid { return; }
    unsafe {
        if h != 0 { let _ = UnhookWinEvent(HWINEVENTHOOK(h as _)); }
        let k = SetWinEventHook(EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW, None, Some(on_show), pid, 0, WINEVENT_OUTOFCONTEXT);
        HOOK.set((k.0 as isize, pid));
    }
}

/// 主进程的某个窗口是否还在处理消息；没有这个窗口也算正常
fn alive(pid: u32, class: PCWSTR) -> bool {
    let mut after: Option<HWND> = None;
    for _ in 0..64 {
        let Ok(h) = (unsafe { FindWindowExW(None, after, class, None) }) else { return true };
        if h.0.is_null() { return true; }
        if pid_of(h) == pid { return unsafe { SendMessageTimeoutW(h, WM_NULL, WPARAM(0), LPARAM(0), SMTO_BLOCK, 2000, None) }.0 != 0; }
        after = Some(h);
    }
    true
}

/// 卡死后由守护进程重新启动的
pub const AGAIN: &str = "--recovered";
/// 没有回应的次数够了没有。托盘线程卡死会拖住所有应用，三次（约半分钟）就动手；
/// 界面线程多等一会儿：六次，约一分钟
fn stuck(tray: u32, ui: u32) -> bool { tray >= 3 || ui >= 6 }
/// 要不要再启动：重启过的那份十分钟内又卡死，说明重启也没用，把桌面还给系统就好
fn again(recovered: bool, up: std::time::Duration) -> bool { !recovered || up.as_secs() >= 600 }

/// 守护进程：等主进程结束（无论正常、崩溃还是被强杀），随后恢复任务栏。
/// 主进程连续多次没有回应就结束它，把桌面还给系统，再重新启动。
pub fn watchdog(pid: u32, recovered: bool) {
    let born = std::time::Instant::now();
    let mut revive = false;
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE | PROCESS_QUERY_INFORMATION, false, pid) {
            let (mut tray, mut ui) = (0, 0);
            // 按次数而不是时长判断，睡眠期间不会误计
            while WaitForSingleObject(h, 10_000) == WAIT_TIMEOUT {
                tray = if alive(pid, w!("Shell_TrayWnd")) { 0 } else { tray + 1 };
                ui = if alive(pid, crate::CTL_CLASS) { 0 } else { ui + 1 };
                if ui == 3 { crate::config::log("界面线程长时间没有回应"); }
                if stuck(tray, ui) {
                    // 停在断点上的不算卡死
                    let mut debug = windows::core::BOOL(0);
                    if windows::Win32::System::Diagnostics::Debug::CheckRemoteDebuggerPresent(h, &mut debug).is_ok() && debug.as_bool() { continue; }
                    revive = again(recovered, born.elapsed());
                    crate::config::log(&format!("{}线程卡死，结束主进程并恢复系统任务栏{}", if tray >= 3 { "托盘" } else { "界面" }, if revive { "，随后重新启动" } else { "；刚重启过又卡死，不再重启" }));
                    let _ = TerminateProcess(h, 1);
                    // 没结束掉就不能再开一份
                    revive &= WaitForSingleObject(h, 5000) == WAIT_OBJECT_0;
                    break;
                }
            }
            let _ = CloseHandle(h);
        }
    }
    crate::fx::rescue();
    // 主进程没来得及还的系统横幅
    crate::notify::quit();
    // Explorer 可能正在重启，多试几次
    for _ in 0..40 {
        if !state_file().exists() { break; }
        restore(false);
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    if revive {
        let r = std::env::current_exe().and_then(|e| std::process::Command::new(e).arg(AGAIN).spawn());
        if let Err(e) = r { crate::config::log(&format!("重新启动失败: {e}")); }
    }
}

/// 守护进程的编号，更新后重启时要等它退出
pub static GUARD: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
pub fn spawn_watchdog() -> bool {
    static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if DONE.load(std::sync::atomic::Ordering::Relaxed) { return true; }
    use std::os::windows::process::CommandExt;
    let Ok(exe) = std::env::current_exe() else { return false };
    let mk = |flags: u32| {
        std::process::Command::new(&exe).arg("--watchdog").arg(std::process::id().to_string()).args(std::env::args().nth(1).filter(|a| a == AGAIN)).creation_flags(flags).spawn().map(|c| GUARD.store(c.id(), std::sync::atomic::Ordering::Relaxed)).is_ok()
    };
    // 尽量脱离所在作业，避免与主进程一起被结束；不允许时退回普通启动
    let ok = mk(0x0100_0008) || mk(0x0000_0008);
    DONE.store(ok, std::sync::atomic::Ordering::Relaxed);
    ok
}

// ---------- 屏幕边缘占位（AppBar） ----------

pub struct AppBar { hwnd: HWND, edge: u32, on: bool, /** 上次登记的 (屏幕, 大小) */ last: (RECT, i32) }

impl AppBar {
    pub fn new(hwnd: HWND, edge: u32) -> Self { AppBar { hwnd, edge, on: false, last: Default::default() } }

    /// 换到屏幕的另一条边
    pub fn side(&mut self, edge: u32) { if edge != self.edge { self.release(); self.edge = edge; } }
    pub fn reserve(&mut self, screen: RECT, size: i32) {
        if cfg!(feature = "shot") { return; }
        // 要等 Explorer 回话，没变就不去打扰；被它冲掉时 check_reserve 会先释放再登记
        if self.on && self.last == (screen, size) { return; }
        self.last = (screen, size);
        let edge = self.edge;
        let mut d = APPBARDATA {
            cbSize: size_of::<APPBARDATA>() as u32, hWnd: self.hwnd, uCallbackMessage: crate::WM_APPBAR, uEdge: self.edge, ..Default::default()
        };
        crate::tray::direct(|| unsafe {
            if !self.on { SHAppBarMessage(ABM_NEW, &mut d); self.on = true; }
            d.rc = screen;
            match edge { ABE_TOP => d.rc.bottom = screen.top + size, ABE_LEFT => d.rc.right = screen.left + size, ABE_RIGHT => d.rc.left = screen.right - size, _ => d.rc.top = screen.bottom - size }
            SHAppBarMessage(ABM_SETPOS, &mut d);
        });
    }

    pub fn release(&mut self) {
        if !self.on { return; }
        self.on = false;
        let mut d = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, hWnd: self.hwnd, ..Default::default() };
        crate::tray::direct(|| unsafe { SHAppBarMessage(ABM_REMOVE, &mut d) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[test]
    fn only_hidden_taskbar_strip() {
        for screen in [RECT { left: -1920, top: 0, right: 0, bottom: 1080 }, RECT { left: 0, top: 0, right: 2560, bottom: 1440 }] {
            let work = RECT { top: 30, bottom: screen.bottom - 48, ..screen };
            let bar = RECT { top: work.bottom, ..screen };
            let bottom = |work, bar| strip(screen, work, bar, ABE_BOTTOM);
            assert!(bottom(work, bar));
            assert!(!bottom(RECT { bottom: work.bottom - 20, ..work }, bar));
            assert!(!bottom(screen, bar));
            assert!(!bottom(work, RECT { left: bar.left + 1, ..bar }));
        }
    }
    #[test]
    fn strip_on_every_edge() {
        let screen = RECT { left: 0, top: 0, right: 2560, bottom: 1440 };
        for e in EDGES {
            let n = if e == ABE_LEFT || e == ABE_TOP { 62 } else { -62 };
            let work = with_side(screen, e, side(screen, e) + n);
            let bar = with_side(screen, (e + 2) % 4, side(work, e));
            for x in EDGES { assert_eq!(strip(screen, work, bar, x), x == e, "任务栏在 {e}，看 {x}"); }
            // Dock 或别的占位也在这条边：空白比任务栏宽，不动
            assert!(!strip(screen, with_side(work, e, side(work, e) + n), bar, e));
            let area = WorkArea { screen, work, bar };
            assert!(change_side(area, Some(area), e, side(screen, e), |r| r == screen));
        }
        // 任务栏竖着时，上面让开顶栏
        let work = RECT { top: 30, right: 2498, ..screen };
        for top in [0, 30] { assert!(strip(screen, work, RECT { left: 2498, top, ..screen }, ABE_RIGHT)); }
        assert!(!strip(screen, work, RECT { left: 2498, top: 12, ..screen }, ABE_RIGHT));
    }
    #[test]
    fn restore_puts_back_the_right_edge() {
        let screen = RECT { left: 0, top: 0, right: 2560, bottom: 1440 };
        let area = WorkArea { screen, work: RECT { top: 30, ..screen }, bar: RECT { left: 2498, ..screen } };
        let h = unsafe { CreateWindowExW(WS_EX_TOOLWINDOW, w!("Static"), None, WS_POPUP, 0, 0, 1, 1, None, None, None, None) }.unwrap();
        unsafe { SetPropW(h, WORK, Some(HANDLE(1 as _))).unwrap(); }
        assert!(restore_work(h, |_| Some(area), |r| r == RECT { right: 2498, ..area.work }));
        assert!(unsafe { GetPropW(h, WORK) }.0.is_null());
        unsafe { DestroyWindow(h).unwrap(); }
    }
    #[test]
    fn work_area_changes_cancel_write() {
        let screen = RECT { left: -1920, top: 0, right: 0, bottom: 1080 };
        let work = RECT { top: 30, bottom: 1032, ..screen };
        let area = WorkArea { screen, work, bar: RECT { top: work.bottom, ..screen } };
        let changed = WorkArea { work: RECT { left: -1900, ..work }, ..area };
        for current in [None, Some(changed)] {
            assert!(!change_side(area, current, ABE_BOTTOM, screen.bottom, |_| panic!("不能覆盖新占位")));
        }
        assert!(change_side(changed, Some(changed), ABE_BOTTOM, screen.bottom, |r| r == RECT { left: -1900, top: 30, ..screen }));
    }
    #[test]
    fn restore_retries_until_work_is_restored() {
        let screen = RECT { left: 0, top: 0, right: 2560, bottom: 1440 };
        let area = WorkArea { screen, work: RECT { top: 30, ..screen }, bar: RECT { top: 1392, ..screen } };
        let h = unsafe { CreateWindowExW(WS_EX_TOOLWINDOW, w!("Static"), None, WS_POPUP, 0, 0, 1, 1, None, None, None, None) }.unwrap();
        unsafe { SetPropW(h, WORK, Some(HANDLE(1 as _))).unwrap(); }
        let marked = || !unsafe { GetPropW(h, WORK) }.0.is_null();
        assert!(!restore_work(h, |_| None, |_| panic!()));
        assert!(marked());
        let mut reads = [Some(area), None].into_iter();
        assert!(!restore_work(h, |_| reads.next().unwrap(), |_| panic!()));
        assert!(marked());
        assert!(!restore_work(h, |_| Some(area), |_| false));
        assert!(marked());
        assert!(restore_work(h, |_| Some(area), |r| r == RECT { bottom: 1392, ..area.work }));
        assert!(!marked());
        unsafe { SetPropW(h, WORK, Some(HANDLE(1 as _))).unwrap(); }
        let reserved = WorkArea { work: RECT { bottom: 1380, ..area.work }, ..area };
        assert!(restore_work(h, |_| Some(reserved), |_| panic!()));
        assert!(!marked());
        unsafe { DestroyWindow(h).unwrap(); }
    }
    #[test]
    fn revives_once() {
        assert!(!stuck(2, 5) && stuck(3, 0) && stuck(0, 6));
        assert!(again(false, Duration::from_secs(60)) && !again(true, Duration::from_secs(60)) && again(true, Duration::from_secs(700)));
    }
    #[test]
    fn notices_a_hang() {
        use std::sync::mpsc::channel;
        let (up, ready) = channel();
        let (go, wait) = channel::<()>();
        let t = std::thread::spawn(move || unsafe {
            let c = w!("DeskGlazeTestHang");
            unsafe extern "system" fn p(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT { unsafe { DefWindowProcW(h, m, w, l) } }
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(p), lpszClassName: c, ..Default::default() });
            let h = CreateWindowExW(WS_EX_TOOLWINDOW, c, None, WS_POPUP, 0, 0, 0, 0, None, None, None, None).unwrap();
            up.send(()).unwrap();
            // 不取消息，就是卡死的样子
            wait.recv().unwrap();
            let mut m = MSG::default();
            let end = std::time::Instant::now() + Duration::from_secs(3);
            while std::time::Instant::now() < end { while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() { DispatchMessageW(&m); } std::thread::sleep(Duration::from_millis(5)); }
            let _ = DestroyWindow(h);
        });
        ready.recv().unwrap();
        let me = std::process::id();
        assert!(!alive(me, w!("DeskGlazeTestHang")));
        go.send(()).unwrap();
        assert!(alive(me, w!("DeskGlazeTestHang")));
        assert!(alive(me, w!("DeskGlazeNoSuchClass")));
        t.join().unwrap();
    }
}
