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
    for b in bars() {
        veil(b);
        unsafe { let _ = ShowWindowAsync(b, SW_HIDE); }
    }
    HIDDEN.set(true);
    watch(main);
}

pub fn keep_hidden() {
    if HIDDEN.get() && bars().iter().any(|b| unsafe { IsWindowVisible(*b) }.as_bool()) {
        hide();
    }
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
    for b in bars() { unveil(b); }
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
    let _ = std::fs::remove_file(state_file());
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

/// 守护进程：等主进程结束（无论正常、崩溃还是被强杀），随后恢复任务栏。
/// 托盘线程卡死会拖住所有应用，所以连续多次没有回应就结束主进程，把桌面还给系统。
pub fn watchdog(pid: u32) {
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, false, pid) {
            let (mut tray, mut ui) = (0, 0);
            // 按次数而不是时长判断，睡眠期间不会误计
            while WaitForSingleObject(h, 10_000) == WAIT_TIMEOUT {
                tray = if alive(pid, w!("Shell_TrayWnd")) { 0 } else { tray + 1 };
                ui = if alive(pid, crate::CTL_CLASS) { 0 } else { ui + 1 };
                if ui == 3 { crate::config::log("界面线程长时间没有回应"); }
                if tray == 3 {
                    crate::config::log("托盘线程卡死，结束主进程并恢复系统任务栏");
                    let _ = TerminateProcess(h, 1);
                    WaitForSingleObject(h, 5000);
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
        if !state_file().exists() { return; }
        restore(false);
        std::thread::sleep(std::time::Duration::from_millis(500));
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
        std::process::Command::new(&exe).arg("--watchdog").arg(std::process::id().to_string()).creation_flags(flags).spawn().map(|c| GUARD.store(c.id(), std::sync::atomic::Ordering::Relaxed)).is_ok()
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
