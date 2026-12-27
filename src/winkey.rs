//! 单独按一下 Win 键或双击修饰键（Ctrl/Alt/Shift/Win）当全局快捷键用。
//! 单按 Win 只在「按下 Win、没碰别的键就松开」时介入，Win+D、Win+E 这些组合键原样放行。
//! 松开时补发一个没有实际含义的键：系统把它当成 Win 组合键，不再弹开始菜单；
//! 我们又把「Win+这个键」注册成全局快捷键，于是照常收到 WM_HOTKEY，也有权取得前台焦点。
//! 双击修饰键（double+ctrl / double+alt / double+shift / double+win）绝不拦截或吞掉按键本身，
//! 仅在两次干净短按间隔不超过 DOUBLE_MS 时向主窗口投递 WM_HOTKEY。
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, AtomicUsize, Ordering::SeqCst};
use windows::Win32::Foundation::*;
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// 补发的键：0xE8 在 Windows 里未分配；0xE9..=0xEC 属 OEM 保留段，用作双击修饰键触发真实 WM_HOTKEY 以获得前台焦点许可（失败时回退 PostMessageW）
pub const TAP: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);
pub fn double_vk(m: u8) -> VIRTUAL_KEY { VIRTUAL_KEY(0xE9 + m as u16) }
/// 注册时要带的修饰键：双击 Win 的键是在 Win 还按着时补发的，不写上就对不上；其他的都在松开之后才补发
pub fn double_mod(m: u8) -> HOT_KEY_MODIFIERS { if m == 3 { MOD_WIN } else { HOT_KEY_MODIFIERS(0) } }
/// 自己补发的按键带上这个记号，钩子见到就放行
const MARK: usize = 0x4447_574B;
/// 双击修饰键的单次按下上限和两次松开最大间隔（毫秒）
const TAP_MS: u64 = 350;
const DOUBLE_MS: u64 = 400;

/// 钩子线程的编号，0 表示没开
static THREAD: AtomicU32 = AtomicU32::new(0);
static WIN_SOLO: AtomicBool = AtomicBool::new(false);
static DOUBLE_UI: AtomicIsize = AtomicIsize::new(0);
static DOUBLE_IDS: [AtomicUsize; 4] = [const { AtomicUsize::new(0) }; 4];
static DOUBLE_SIG: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static DOUBLE_VIA_HK: [AtomicBool; 4] = [const { AtomicBool::new(false) }; 4];
static DOUBLE_GEN: [AtomicU32; 4] = [const { AtomicU32::new(0) }; 4];
thread_local! {
    static SOLO: Cell<bool> = const { Cell::new(false) };
    static TAPS: std::cell::RefCell<[TapState; 4]> = const { std::cell::RefCell::new([TapState { down_at: None, up_at: None, dirty: false }; 4]) };
    static SEEN_GEN: Cell<[u32; 4]> = const { Cell::new([0; 4]) };
}

/// 解析双击修饰键：0=ctrl 1=alt 2=shift 3=win
pub fn parse_double(s: &str) -> Option<u8> {
    match s.trim().to_ascii_lowercase().as_str() {
        "double+ctrl" => Some(0),
        "double+alt" => Some(1),
        "double+shift" => Some(2),
        "double+win" => Some(3),
        _ => None,
    }
}
fn mod_of(vk: VIRTUAL_KEY) -> Option<usize> {
    match vk {
        VK_LCONTROL | VK_RCONTROL | VK_CONTROL => Some(0),
        VK_LMENU | VK_RMENU | VK_MENU => Some(1),
        VK_LSHIFT | VK_RSHIFT | VK_SHIFT => Some(2),
        VK_LWIN | VK_RWIN => Some(3),
        _ => None,
    }
}

#[derive(Clone, Copy, Default)]
struct TapState { down_at: Option<u64>, up_at: Option<u64>, dirty: bool }

fn sync_gen(states: &mut [TapState; 4], seen: &mut [u32; 4], gens: [u32; 4]) {
    for i in 0..4 {
        if seen[i] != gens[i] {
            states[i] = TapState::default();
            seen[i] = gens[i];
        }
    }
}

/// 双击修饰键纯状态机：返回触发的修饰键序号（0..4）
fn step_double(states: &mut [TapState; 4], m: Option<usize>, down: bool, held: bool, other_mods: bool, now: u64, mask: u8) -> Option<u8> {
    let Some(m) = m else {
        if down { for s in states.iter_mut() { s.dirty = true; s.up_at = None; } }
        return None;
    };
    if down {
        if held { states[m].dirty = true; states[m].up_at = None; return None; }
        for (i, s) in states.iter_mut().enumerate() {
            if i != m { s.dirty = true; s.up_at = None; }
        }
        states[m].down_at = Some(now);
        states[m].dirty = other_mods;
        if other_mods { states[m].up_at = None; }
        return None;
    }
    let t0 = states[m].down_at.take()?;
    if (mask & (1 << m)) == 0 || states[m].dirty || now.saturating_sub(t0) > TAP_MS {
        states[m].up_at = None;
        return None;
    }
    if states[m].up_at.is_some_and(|prev| now.saturating_sub(prev) <= DOUBLE_MS) {
        states[m] = TapState::default();
        Some(m as u8)
    } else {
        states[m].up_at = Some(now);
        None
    }
}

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

fn pair_of(vk: VIRTUAL_KEY) -> Option<VIRTUAL_KEY> {
    match vk {
        VK_LCONTROL => Some(VK_RCONTROL), VK_RCONTROL => Some(VK_LCONTROL),
        VK_LMENU => Some(VK_RMENU), VK_RMENU => Some(VK_LMENU),
        VK_LSHIFT => Some(VK_RSHIFT), VK_RSHIFT => Some(VK_LSHIFT),
        VK_LWIN => Some(VK_RWIN), VK_RWIN => Some(VK_LWIN),
        _ => None,
    }
}

unsafe extern "system" fn hook(n: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if n == HC_ACTION as i32 {
        let k = &*(lp.0 as *const KBDLLHOOKSTRUCT);
        if k.dwExtraInfo != MARK {
            let vk = VIRTUAL_KEY(k.vkCode as u16);
            // 钩子先于系统更新按键状态，所以这里读到的是按下之前的
            let on = |v: VIRTUAL_KEY| GetAsyncKeyState(v.0 as i32) < 0;
            let down = matches!(wp.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            let held = down && on(vk);
            let ui = DOUBLE_UI.load(SeqCst);
            let mask = (0..4).fold(0u8, |m, i| if DOUBLE_IDS[i].load(SeqCst) != 0 { m | (1 << i) } else { m });
            if mask != 0 && ui != 0 {
                let m = mod_of(vk);
                let other_down = pair_of(vk).is_some_and(on);
                let other_mods = down && !held && m.is_some_and(|cur| {
                    other_down || [(0, VK_CONTROL), (1, VK_MENU), (2, VK_SHIFT), (3, VK_LWIN), (3, VK_RWIN)]
                        .into_iter()
                        .any(|(idx, kv)| idx != cur && on(kv))
                });
                let gens = [DOUBLE_GEN[0].load(SeqCst), DOUBLE_GEN[1].load(SeqCst), DOUBLE_GEN[2].load(SeqCst), DOUBLE_GEN[3].load(SeqCst)];
                let hit = TAPS.with(|s| {
                    let mut st = s.borrow_mut();
                    let mut seen = SEEN_GEN.get();
                    sync_gen(&mut st, &mut seen, gens);
                    SEEN_GEN.set(seen);
                    step_double(&mut st, m, down, held, other_mods, GetTickCount64(), mask)
                });
                if let Some(idx) = hit {
                    let i = idx as usize;
                    let (id, via_hk) = (DOUBLE_IDS[i].load(SeqCst), DOUBLE_VIA_HK[i].load(SeqCst));
                    if via_hk && !other_down {
                        let ext = (k.flags.0 & LLKHF_EXTENDED.0) != 0;
                        // Win 键必须先发未分配键再松开 Win，避免系统弹出开始菜单并重置 SOLO
                        let ok = if idx == 3 {
                            let ok = tap_before_up(vk, ext, double_vk(idx));
                            if ok { SOLO.set(false); }
                            ok
                        } else {
                            tap_after_up(vk, ext, double_vk(idx))
                        };
                        if ok { return LRESULT(1); }
                    }
                    if id != 0 { let _ = PostMessageW(Some(HWND(ui as _)), WM_HOTKEY, WPARAM(id), LPARAM(0)); }
                }
            }
            if WIN_SOLO.load(SeqCst) {
                let win = vk == VK_LWIN || vk == VK_RWIN;
                let press = win && down;
                let other = if vk == VK_LWIN { VK_RWIN } else { VK_LWIN };
                let (solo, tap) = step(SOLO.get(), win, down, held, press && [VK_CONTROL, VK_MENU, VK_SHIFT, other].into_iter().any(on));
                SOLO.set(solo);
                // 没能补发时放行原来的松开，绝不让 Win 键卡在按下状态
                if tap && release(vk) { return LRESULT(1); }
            }
        }
    }
    CallNextHookEx(None, n, wp, lp)
}

/// 先补发修饰键松开，再发送带记号的未分配虚拟键以触发真实 WM_HOTKEY
fn tap_after_up(mod_vk: VIRTUAL_KEY, ext: bool, vk: VIRTUAL_KEY) -> bool {
    let mk = |k, f| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: k, dwFlags: f, dwExtraInfo: MARK, ..Default::default() } } };
    let up = KEYEVENTF_KEYUP | if ext { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
    let v = [mk(mod_vk, up), mk(vk, KEYBD_EVENT_FLAGS(0)), mk(vk, KEYEVENTF_KEYUP)];
    unsafe { SendInput(&v, size_of::<INPUT>() as i32) == v.len() as u32 }
}

/// Win 双击专用：在 Win 松开之前先发送虚拟键，避免触发开始菜单
fn tap_before_up(mod_vk: VIRTUAL_KEY, ext: bool, vk: VIRTUAL_KEY) -> bool {
    let mk = |k, f| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: k, dwFlags: f, dwExtraInfo: MARK, ..Default::default() } } };
    let up = KEYEVENTF_KEYUP | if ext { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
    let v = [mk(vk, KEYBD_EVENT_FLAGS(0)), mk(vk, KEYEVENTF_KEYUP), mk(mod_vk, up)];
    unsafe { SendInput(&v, size_of::<INPUT>() as i32) == v.len() as u32 }
}

/// 在 Win 松开之前插进 TAP 键
fn release(win: VIRTUAL_KEY) -> bool {
    let mk = |k, f| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: k, dwFlags: f, dwExtraInfo: MARK, ..Default::default() } } };
    let v = [mk(TAP, KEYBD_EVENT_FLAGS(0)), mk(TAP, KEYEVENTF_KEYUP), mk(win, KEYEVENTF_KEYUP | KEYEVENTF_EXTENDEDKEY)];
    unsafe { SendInput(&v, size_of::<INPUT>() as i32) == v.len() as u32 }
}

fn sync_hook(quiet: bool) {
    let want = WIN_SOLO.load(SeqCst) || DOUBLE_IDS.iter().any(|id| id.load(SeqCst) != 0);
    let id = THREAD.load(SeqCst);
    if want == (id != 0) { return; }
    if !want {
        THREAD.store(0, SeqCst);
        unsafe { let _ = PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0)); }
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        let h = match SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), None, 0) {
            Ok(h) => h,
            Err(e) => { if !quiet { crate::config::log(&format!("无法接管键盘快捷键: {e}")); } let _ = tx.send(0); return; }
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
/// 开关单按 Win 监听（管理员助手复用）。
pub fn set(on: bool, quiet: bool) {
    WIN_SOLO.store(on, SeqCst);
    sync_hook(quiet);
}
/// 配置单按 Win 与双击修饰键监听（主程序使用）；sig 用于识别原位改绑 target/args
pub fn configure(win: bool, ui: isize, doubles: &[(u8, usize, bool, u64)], quiet: bool) {
    WIN_SOLO.store(win, SeqCst);
    DOUBLE_UI.store(ui, SeqCst);
    let mut ids = [0usize; 4];
    let mut sigs = [0u64; 4];
    let mut via = [false; 4];
    for &(m, id, via_hk, sig) in doubles { if (m as usize) < 4 { ids[m as usize] = id; via[m as usize] = via_hk; sigs[m as usize] = sig; } }
    for i in 0..4 {
        let old_id = DOUBLE_IDS[i].swap(ids[i], SeqCst);
        let old_via = DOUBLE_VIA_HK[i].swap(via[i], SeqCst);
        let old_sig = DOUBLE_SIG[i].swap(sigs[i], SeqCst);
        if old_id != ids[i] || old_via != via[i] || old_sig != sigs[i] { DOUBLE_GEN[i].fetch_add(1, SeqCst); }
    }
    sync_hook(quiet);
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
    #[test]
    fn double_tap_rules() {
        assert_eq!((parse_double("double+ctrl"), parse_double("DOUBLE+SHIFT"), parse_double("ctrl+a")), (Some(0), Some(2), None));
        let run = |seq: &[(Option<usize>, bool, bool, u64)], mask: u8| -> Vec<u8> {
            let mut st = [TapState::default(); 4];
            seq.iter().filter_map(|&(m, d, h, t)| step_double(&mut st, m, d, h, false, t, mask)).collect()
        };
        // 组合键中的 Ctrl 短按（如 Shift↓ → Ctrl↓ → Ctrl↑ → Shift↑ → Ctrl↓ → Ctrl↑）不触发双击
        {
            let mut st = [TapState::default(); 4];
            assert!(step_double(&mut st, Some(2), true, false, false, 0, 1).is_none());
            assert!(step_double(&mut st, Some(0), true, false, true, 10, 1).is_none());
            assert!(step_double(&mut st, Some(0), false, false, false, 40, 1).is_none());
            assert!(step_double(&mut st, Some(2), false, false, false, 50, 1).is_none());
            assert!(step_double(&mut st, Some(0), true, false, false, 100, 1).is_none());
            assert!(step_double(&mut st, Some(0), false, false, false, 140, 1).is_none());
        }
        // 槽位重配代次变化只清除对应槽位的双击候选，不影响其他槽位
        {
            let mut st = [TapState::default(); 4];
            let mut seen = [0u32; 4];
            assert!(step_double(&mut st, Some(0), true, false, false, 0, 3).is_none());
            assert!(step_double(&mut st, Some(0), false, false, false, 50, 3).is_none());
            assert!(step_double(&mut st, Some(1), true, false, false, 60, 3).is_none());
            assert!(step_double(&mut st, Some(1), false, false, false, 90, 3).is_none());
            sync_gen(&mut st, &mut seen, [1, 0, 0, 0]);
            assert!(st[0].up_at.is_none() && st[1].up_at == Some(90) && seen == [1, 0, 0, 0]);
        }
        assert_eq!([0, 1, 2, 3].map(double_mod), [HOT_KEY_MODIFIERS(0), HOT_KEY_MODIFIERS(0), HOT_KEY_MODIFIERS(0), MOD_WIN]);
        // 正常双击 Ctrl
        assert_eq!(run(&[(Some(0), true, false, 100), (Some(0), false, false, 150), (Some(0), true, false, 260), (Some(0), false, false, 310)], 1), [0]);
        // 间隔过久 / 长按 / 中间按了别的键 / 自动重复 / 未启用
        assert!(run(&[(Some(0), true, false, 0), (Some(0), false, false, 50), (Some(0), true, false, 500), (Some(0), false, false, 550)], 1).is_empty());
        assert!(run(&[(Some(0), true, false, 0), (Some(0), false, false, 400), (Some(0), true, false, 450), (Some(0), false, false, 500)], 1).is_empty());
        assert!(run(&[(Some(0), true, false, 0), (None, true, false, 20), (Some(0), false, false, 40), (Some(0), true, false, 100), (Some(0), false, false, 150)], 1).is_empty());
        assert!(run(&[(Some(0), true, false, 0), (Some(0), false, false, 50), (None, true, false, 100), (Some(0), true, false, 150), (Some(0), false, false, 200)], 1).is_empty());
        assert!(run(&[(Some(0), true, false, 0), (Some(0), true, true, 30), (Some(0), false, false, 50), (Some(0), true, false, 120), (Some(0), false, false, 170)], 1).is_empty());
        assert!(run(&[(Some(0), true, false, 0), (Some(0), false, false, 50), (Some(0), true, false, 120), (Some(0), false, false, 170)], 0).is_empty());
        // 连按四次触发两次
        assert_eq!(run(&[(Some(0), true, false, 0), (Some(0), false, false, 40), (Some(0), true, false, 100), (Some(0), false, false, 140), (Some(0), true, false, 200), (Some(0), false, false, 240), (Some(0), true, false, 300), (Some(0), false, false, 340)], 1), [0, 0]);
        // Ctrl 后接 Alt 不触发
        assert!(run(&[(Some(0), true, false, 0), (Some(0), false, false, 40), (Some(1), true, false, 100), (Some(1), false, false, 140)], 0b11).is_empty());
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
