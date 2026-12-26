//! 单独按一下 Win 键当快捷键用（配置里写 hotkey=win|…），代替系统的开始菜单。
//! 只在「按下 Win、没碰别的键就松开」时介入，Win+D、Win+E 这些组合键原样放行。
//! 松开时补发一个没有实际含义的键：系统把它当成 Win 组合键，不再弹开始菜单；
//! 我们又把「Win+这个键」注册成全局快捷键，于是照常收到 WM_HOTKEY，也有权取得前台焦点。
use std::cell::Cell;
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// 补发的键：0xE8 在 Windows 里未分配，没有键盘会发出它
pub const TAP: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);
/// 自己补发的按键带上这个记号，钩子见到就放行
const MARK: usize = 0x4447_574B;

/// 钩子线程的编号，0 表示没开
static THREAD: AtomicU32 = AtomicU32::new(0);
thread_local! { static SOLO: Cell<bool> = const { Cell::new(false) }; }

/// 收到一个按键后：(是否仍算单独按着 Win, 这一下是不是单按 Win 后松开)。
/// held：这个键之前就按着（长按时的重复）；mods：另有 Ctrl、Alt、Shift 或另一个 Win 按着
fn step(solo: bool, win: bool, down: bool, held: bool, mods: bool) -> (bool, bool) {
    match (win, down) {
        (true, true) => (if held { solo } else { !mods }, false),
        (true, false) => (false, solo),
        (false, true) => (false, false),
        (false, false) => (solo, false),
    }
}

unsafe extern "system" fn hook(n: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if n == HC_ACTION as i32 {
        let k = &*(lp.0 as *const KBDLLHOOKSTRUCT);
        if k.dwExtraInfo != MARK {
            let vk = VIRTUAL_KEY(k.vkCode as u16);
            // 钩子先于系统更新按键状态，所以这里读到的是按下之前的
            let on = |v: VIRTUAL_KEY| GetAsyncKeyState(v.0 as i32) < 0;
            let (win, down) = (vk == VK_LWIN || vk == VK_RWIN, matches!(wp.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN));
            let press = win && down;
            let other = if vk == VK_LWIN { VK_RWIN } else { VK_LWIN };
            let (solo, tap) = step(SOLO.get(), win, down, press && on(vk), press && [VK_CONTROL, VK_MENU, VK_SHIFT, other].into_iter().any(on));
            SOLO.set(solo);
            // 没能补发时放行原来的松开，绝不让 Win 键卡在按下状态
            if tap && release(vk) { return LRESULT(1); }
        }
    }
    CallNextHookEx(None, n, wp, lp)
}

/// 在 Win 松开之前插进 TAP 键
fn release(win: VIRTUAL_KEY) -> bool {
    let mk = |k, f| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: k, dwFlags: f, dwExtraInfo: MARK, ..Default::default() } } };
    let v = [mk(TAP, KEYBD_EVENT_FLAGS(0)), mk(TAP, KEYEVENTF_KEYUP), mk(win, KEYEVENTF_KEYUP | KEYEVENTF_EXTENDEDKEY)];
    unsafe { SendInput(&v, size_of::<INPUT>() as i32) == v.len() as u32 }
}

/// 开关监听。钩子放在单独的线程：界面忙的时候也不会拖慢整个系统的键盘。
/// 主程序和管理员助手各装一个：以管理员身份运行的窗口在前台时，系统不把按键交给普通权限的钩子。
/// 先收到的那个吞掉松开、补发带记号的键，另一个见到记号就放行，不会触发两次。
/// quiet：出错时不写日志，助手用
pub fn set(on: bool, quiet: bool) {
    let id = THREAD.load(SeqCst);
    if on == (id != 0) { return; }
    if !on {
        THREAD.store(0, SeqCst);
        unsafe { let _ = PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0)); }
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        let h = match SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), None, 0) {
            Ok(h) => h,
            Err(e) => { if !quiet { crate::config::log(&format!("无法接管 Win 键: {e}")); } let _ = tx.send(0); return; }
        };
        let mut m = MSG::default();
        // 先建好消息队列，再告诉外面可以发 WM_QUIT 了
        let _ = PeekMessageW(&mut m, None, 0, 0, PM_NOREMOVE);
        let _ = tx.send(GetCurrentThreadId());
        while GetMessageW(&mut m, None, 0, 0).0 > 0 {}
        let _ = UnhookWindowsHookEx(h);
    });
    THREAD.store(rx.recv().unwrap_or(0), SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 依次送入 (是不是 Win, 按下, 已按着, 有修饰键)，数出触发了几次
    fn taps(v: &[(bool, bool, bool, bool)]) -> usize {
        let mut s = false;
        v.iter().filter(|e| { let (n, t) = step(s, e.0, e.1, e.2, e.3); s = n; t }).count()
    }
    const DOWN: (bool, bool, bool, bool) = (true, true, false, false);
    const UP: (bool, bool, bool, bool) = (true, false, false, false);
    const KEY: (bool, bool, bool, bool) = (false, true, false, false);
    const KEY_UP: (bool, bool, bool, bool) = (false, false, false, false);

    #[test]
    fn only_a_lone_win_counts() {
        assert_eq!(taps(&[DOWN, UP, DOWN, UP]), 2);
        // 长按时系统会重复发送按下
        assert_eq!(taps(&[DOWN, (true, true, true, false), UP]), 1);
        assert_eq!(taps(&[DOWN, KEY, KEY_UP, UP]), 0);
        assert_eq!(taps(&[DOWN, KEY, KEY_UP, (true, true, true, false), UP]), 0);
        assert_eq!(taps(&[(true, true, false, true), UP]), 0);
        // 别的键先按着，之后才松开
        assert_eq!(taps(&[KEY, DOWN, KEY_UP, UP]), 1);
        // Win+L 锁屏后收不到松开，回来再按仍然有效
        assert_eq!(taps(&[DOWN, KEY, DOWN, UP]), 1);
    }

    /// 真的按一下 Win 键，会影响当前桌面，只手动运行：cargo test live_tap -- --ignored
    #[test]
    #[ignore]
    fn live_tap() {
        unsafe {
            RegisterHotKey(None, 1, MOD_WIN | MOD_NOREPEAT, TAP.0 as u32).unwrap();
            set(true, false);
            assert_ne!(THREAD.load(SeqCst), 0);
            let hits = || {
                let (mut n, mut m) = (0, MSG::default());
                for _ in 0..60 {
                    while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() { if m.message == WM_HOTKEY { n += 1; } }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                n
            };
            let before = GetForegroundWindow();
            crate::tasks::keys(&[VK_LWIN]);
            let one = hits();
            let front = GetForegroundWindow();
            // F24 没有对应的系统组合键
            crate::tasks::keys(&[VK_LWIN, VK_F24]);
            let combo = hits();
            let stuck = GetAsyncKeyState(VK_LWIN.0 as i32) < 0;
            set(false, false);
            let _ = UnregisterHotKey(None, 1);
            println!("前台 {before:?} -> {front:?} {}", crate::tasks::class_of(front));
            assert_eq!((one, combo, stuck), (1, 0, false));
            assert_eq!(before, front, "开始菜单仍然弹出了");
        }
    }
}
