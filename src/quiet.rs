//! 不抢焦点的面板（控制中心、日历、通知中心、系统监视）：打开时正在用的应用仍是活动窗口，
//! 系统就不会去改它的标题栏和阴影——抢焦点的话，那圈阴影会在面板一开一关时跟着变淡、变深。
//! 代价是收不到「失去焦点」和键盘，所以面板开着的这一会儿自己看着：点到别处、按了 Esc 就通知界面线程关面板。
//! 钩子放在单独的线程：界面忙的时候也不会拖慢整个系统的鼠标键盘；面板一关就撤掉。
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering::SeqCst};
use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::WindowsAndMessaging::*;

/// 钩子线程的编号，0 表示没开
static THREAD: AtomicU32 = AtomicU32::new(0);
static UI: AtomicIsize = AtomicIsize::new(0);
/// 从什么时候开始看着的（GetTickCount64）
static SINCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// 面板刚开的这一小会儿。换应用的消息来得晚，打开之前切的窗口不能算到它头上
pub fn fresh() -> bool { unsafe { windows::Win32::System::SystemInformation::GetTickCount64() }.saturating_sub(SINCE.load(SeqCst)) < 350 }

fn away() { unsafe { let _ = PostMessageW(Some(HWND(UI.load(SeqCst) as _)), crate::WM_NOTE, WPARAM(crate::NOTE_AWAY), LPARAM(0)); } }

/// 点在这个窗口上算不算「点到别处」。我们自己不抢焦点的窗口（面板本身、顶栏、Dock）不算，它们照旧自己处理
fn outside(pid: u32, ex: u32) -> bool { pid != std::process::id() || ex & WS_EX_NOACTIVATE.0 == 0 }

unsafe extern "system" fn mouse(n: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if n == HC_ACTION as i32 && matches!(wp.0 as u32, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN) {
        let h = GetAncestor(WindowFromPoint((*(lp.0 as *const MSLLHOOKSTRUCT)).pt), GA_ROOT);
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        if outside(pid, GetWindowLongW(h, GWL_EXSTYLE) as u32) { away(); }
    }
    CallNextHookEx(None, n, wp, lp)
}

unsafe extern "system" fn key(n: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // Esc 归面板，不再交给下面的应用
    if n == HC_ACTION as i32 && wp.0 as u32 == WM_KEYDOWN && (*(lp.0 as *const KBDLLHOOKSTRUCT)).vkCode == VK_ESCAPE.0 as u32 { away(); return LRESULT(1); }
    CallNextHookEx(None, n, wp, lp)
}

/// 面板打开时开始看着，关闭时停下。ui：收通知的窗口
pub fn watch(on: bool, ui: HWND) {
    // 自检时不装钩子：人在旁边点一下鼠标就会把正在测的面板关掉
    if cfg!(feature = "shot") && std::env::var_os("DESKGLAZE_QUIET").is_none() { return; }
    let id = THREAD.load(SeqCst);
    if on == (id != 0) { return; }
    if !on {
        THREAD.store(0, SeqCst);
        unsafe { let _ = PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0)); }
        return;
    }
    UI.store(ui.0 as isize, SeqCst);
    SINCE.store(unsafe { windows::Win32::System::SystemInformation::GetTickCount64() }, SeqCst);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        let hooks = [SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), None, 0), SetWindowsHookExW(WH_KEYBOARD_LL, Some(key), None, 0)];
        if let Some(e) = hooks.iter().find_map(|h| h.as_ref().err()) { crate::config::log(&format!("面板无法留意别处的点击: {e}")); }
        let mut m = MSG::default();
        // 先建好消息队列，再告诉外面可以发 WM_QUIT 了
        let _ = PeekMessageW(&mut m, None, 0, 0, PM_NOREMOVE);
        let _ = tx.send(GetCurrentThreadId());
        while GetMessageW(&mut m, None, 0, 0).0 > 0 {}
        for h in hooks.into_iter().flatten() { let _ = UnhookWindowsHookEx(h); }
    });
    THREAD.store(rx.recv().unwrap_or(0), SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn own_passive_windows_are_not_outside() {
        let me = std::process::id();
        assert!(outside(me + 1, WS_EX_NOACTIVATE.0));
        // 设置窗口是我们的，但它会拿焦点：点它也要收起面板
        assert!(outside(me, WS_EX_LAYERED.0));
        assert!(!outside(me, WS_EX_LAYERED.0 | WS_EX_NOACTIVATE.0));
    }
}
