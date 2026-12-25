//! 窗口动画：神奇效果（打开、关闭、最小化、还原）与拖动晃动。
//! 不注入别的进程：用系统的窗口捕获取得画面，在鼠标穿透的覆盖层上做网格变形。
//! 动画期间真窗口临时变透明并打上标记，任何异常退出后都由 rescue() 恢复。
//! 独立线程；显卡资源只在需要时创建，空闲几秒后全部释放。
use crate::config::log;
use crate::tasks::{self, hw};
use std::cell::Cell;
use std::sync::atomic::*;
use windows::Win32::System::SystemInformation::{GetTickCount, GetTickCount64};
use windows::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::core::{s, w, Interface, Result, BOOL, PCWSTR};
use windows::Graphics::Capture::*;
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::WinRT::Direct3D11::*;
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
use windows::Win32::UI::WindowsAndMessaging::*;

/// 窗口收进去的位置（屏幕物理像素）
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot { pub x: f32, pub y: f32, pub w: f32 }

pub enum Cmd {
    /// 动画结束后窗口已最小化 / 关闭；由 Dock 或菜单发起
    Min(isize, Spot),
    Close(isize, Spot),
    /// 在标题栏按钮上按下了鼠标：提前备好画面，看接下来是最小化还是关闭
    Press(isize, Spot),
    Restore(isize, Spot),
    Open(isize, Spot),
    Drag(isize),
    Quit,
}

static TX: Mutex<Option<Sender<Cmd>>> = Mutex::new(None);
/// 透明期间打在窗口上的标记
const MARK: PCWSTR = w!("DeskGlaze.Fade");

/// 交给动画线程；线程不可用时返回原命令，由调用者直接执行
pub fn send(c: Cmd) -> std::result::Result<(), Cmd> {
    let mut t = TX.lock().unwrap();
    if t.is_none() {
        let (tx, rx) = channel();
        if std::thread::Builder::new().name("fx".into()).spawn(move || run(rx)).is_err() { return Err(c); }
        *t = Some(tx);
    }
    let r = t.as_ref().unwrap().send(c).map_err(|e| e.0);
    if r.is_err() { *t = None; }
    r
}
pub fn stop() {
    if let Some(t) = TX.lock().unwrap().take() { let _ = t.send(Cmd::Quit); }
    rescue();
}
/// 恢复所有仍处于透明状态的窗口（上次异常退出留下的也包括在内）
pub fn rescue() {
    unsafe extern "system" fn cb(h: HWND, _: LPARAM) -> BOOL {
        if !GetPropW(h, MARK).0.is_null() { fade(h, false); }
        true.into()
    }
    unsafe { let _ = EnumWindows(Some(cb), LPARAM(0)); }
}

// ---------- 变形 ----------

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Box4 { pub l: f32, pub t: f32, pub r: f32, pub b: f32 }
impl Box4 {
    fn w(&self) -> f32 { self.r - self.l }
    fn h(&self) -> f32 { self.b - self.t }
}

fn smooth(x: f32) -> f32 { let x = x.clamp(0.0, 1.0); x * x * (3.0 - 2.0 * x) }

/// 神奇效果：t = 0 是原样，1 是完全收进图标。返回纹理坐标 (u, v) 处的屏幕位置。
/// 先是两侧向图标弯曲、底边伸向图标，然后整个画面沿着弯曲的通道滑进去
pub fn genie(w: Box4, s: Spot, t: f32, u: f32, v: f32) -> (f32, f32) {
    let bend = smooth(t / 0.5);
    let k = ((t - 0.2) / 0.8).clamp(0.0, 1.0);
    let slide = k * k * (2.0 - k);
    // 图标不在窗口下方时，仍留一段通道
    let end = s.y.max(w.t + 40.0);
    let rest = w.t + w.h() * v;
    let reach = rest + (end - w.b) * bend * v.clamp(0.0, 1.0);
    let y = (reach + (end - w.t) * slide).min(end.max(rest * (1.0 - bend)));
    let p = smooth((y - w.t) / (end - w.t)) * bend;
    let l = w.l + (s.x - s.w / 2.0 - w.l) * p;
    let r = w.r + (s.x + s.w / 2.0 - w.r) * p;
    (l + (r - l) * u, y)
}

const COLS: usize = 12;
const ROWS: usize = 9;
/// 晃动：每个网格点由弹簧拉向自己的目标，抓住的位置最硬，越远越软
pub struct Jelly { p: Vec<[f32; 4]>, k: Vec<f32> }
impl Jelly {
    fn at(b: Box4, i: usize) -> (f32, f32) { (b.l + b.w() * (i % COLS) as f32 / (COLS - 1) as f32, b.t + b.h() * (i / COLS) as f32 / (ROWS - 1) as f32) }
    pub fn new(b: Box4, (gx, gy): (f32, f32)) -> Jelly {
        let n = COLS * ROWS;
        let k = (0..n).map(|i| {
            let (dx, dy) = ((i % COLS) as f32 / (COLS - 1) as f32 - gx, (i / COLS) as f32 / (ROWS - 1) as f32 - gy);
            let d = ((dx * dx + dy * dy).sqrt() / 1.2).min(1.0);
            2200.0 * (1.0 - d).powi(2) + 190.0
        }).collect();
        Jelly { p: (0..n).map(|i| { let (x, y) = Self::at(b, i); [x, y, 0.0, 0.0] }).collect(), k }
    }
    /// 推进 dt 秒；返回是否已经静止
    pub fn step(&mut self, b: Box4, dt: f32) -> bool {
        let n = (dt.min(0.05) / 0.004).ceil().max(1.0);
        let h = dt.min(0.05) / n;
        let (mx, my) = (b.w() * 0.3, b.h() * 0.3);
        let mut calm = true;
        for (i, (p, k)) in self.p.iter_mut().zip(&self.k).enumerate() {
            let (tx, ty) = Self::at(b, i);
            let c = 2.0 * 0.32 * k.sqrt();
            for _ in 0..n as usize {
                p[2] += ((tx - p[0]) * k - p[2] * c) * h;
                p[3] += ((ty - p[1]) * k - p[3] * c) * h;
                p[0] += p[2] * h;
                p[1] += p[3] * h;
            }
            // 甩得再快也不至于拉得太长
            p[0] = p[0].clamp(tx - mx, tx + mx);
            p[1] = p[1].clamp(ty - my, ty + my);
            calm &= (p[0] - tx).abs() + (p[1] - ty).abs() < 0.6 && p[2].abs() + p[3].abs() < 12.0;
        }
        calm
    }
    /// 网格内双线性插值，网格外按边缘延伸
    pub fn pos(&self, u: f32, v: f32) -> (f32, f32) {
        let (x, y) = (u * (COLS - 1) as f32, v * (ROWS - 1) as f32);
        let (i, j) = ((x.floor().max(0.0) as usize).min(COLS - 2), (y.floor().max(0.0) as usize).min(ROWS - 2));
        let (fx, fy) = (x - i as f32, y - j as f32);
        let g = |a: usize, b: usize, c: usize| self.p[b * COLS + a][c];
        let f = |c| (g(i, j, c) * (1.0 - fx) + g(i + 1, j, c) * fx) * (1.0 - fy) + (g(i, j + 1, c) * (1.0 - fx) + g(i + 1, j + 1, c) * fx) * fy;
        (f(0), f(1))
    }
}

// ---------- 窗口状态 ----------

fn style(h: HWND) -> i32 { unsafe { GetWindowLongW(h, GWL_EXSTYLE) } }
fn layered(h: HWND) -> bool { style(h) as u32 & WS_EX_LAYERED.0 != 0 }

/// 动画期间真窗口是否正被我们临时设为 1/255 透明（避免此时后台抓帧拍到透明空图）
pub fn is_faded(h: HWND) -> bool { unsafe { !GetPropW(h, MARK).0.is_null() } }

/// 临时变透明 / 恢复。只处理本来没有分层样式的窗口，恢复时原样去掉
fn fade(h: HWND, on: bool) -> bool {
    unsafe {
        if on {
            if layered(h) || SetPropW(h, MARK, Some(HANDLE(1 as _))).is_err() { return false; }
            SetWindowLongW(h, GWL_EXSTYLE, style(h) | WS_EX_LAYERED.0 as i32);
            // 留 1/255 的不透明度：窗口仍然接收鼠标
            if layered(h) && SetLayeredWindowAttributes(h, COLORREF(0), 1, LWA_ALPHA).is_ok() { return true; }
        }
        let _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
        SetWindowLongW(h, GWL_EXSTYLE, style(h) & !(WS_EX_LAYERED.0 as i32));
        let _ = RemovePropW(h, MARK);
        let _ = RedrawWindow(Some(h), None, None, RDW_ERASE | RDW_INVALIDATE | RDW_FRAME | RDW_ALLCHILDREN);
    }
    false
}
/// 是否仍按我们设的那样透明着
fn veiled(h: HWND) -> bool {
    let (mut a, mut f) = (255u8, LAYERED_WINDOW_ATTRIBUTES_FLAGS(0));
    layered(h) && unsafe { GetLayeredWindowAttributes(h, None, Some(&mut a), Some(&mut f)) }.is_ok() && f.contains(LWA_ALPHA) && a <= 1
}
/// 会自己改窗口样式或透明度的窗口（如某些自绘界面的远程软件）：藏不住，
/// 硬做动画会同时看到真窗口和变形的画面。发现一次就记下，以后只用系统动画
static SHY: Mutex<Vec<isize>> = Mutex::new(Vec::new());
fn shy(h: HWND) -> bool { SHY.lock().unwrap().contains(&(h.0 as isize)) }
fn mark_shy(h: HWND) {
    let mut v = SHY.lock().unwrap();
    v.retain(|x| *x != h.0 as isize && unsafe { IsWindow(Some(hw(*x))) }.as_bool());
    v.push(h.0 as isize);
}
/// 关掉 / 恢复系统给这个窗口的过渡动画，免得两种动画重叠
fn quiet(h: HWND, on: bool) -> bool {
    let v = BOOL::from(on);
    unsafe { DwmSetWindowAttribute(h, DWMWA_TRANSITIONS_FORCEDISABLED, &v as *const _ as _, 4) }.is_ok()
}
/// 离开作用域时必定恢复
struct Quiet(HWND);
impl Drop for Quiet { fn drop(&mut self) { quiet(self.0, false); } }
struct Fade(HWND);
impl Drop for Fade { fn drop(&mut self) { fade(self.0, false); } }

/// 看得见的边框（不含阴影），与捕获的画面一致
fn frame(h: HWND) -> Option<Box4> {
    let mut r = RECT::default();
    unsafe { DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as _, size_of::<RECT>() as u32) }.ok()?;
    (r.right - r.left > 40 && r.bottom - r.top > 40).then_some(Box4 { l: r.left as f32, t: r.top as f32, r: r.right as f32, b: r.bottom as f32 })
}
fn there(h: HWND) -> bool { unsafe { IsWindow(Some(h)).as_bool() && IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() } }
fn moving(h: HWND) -> bool {
    #[cfg(feature = "shot")]
    if !unsafe { GetPropW(h, w!("DeskGlaze.Test")) }.0.is_null() { return true; }
    let mut g = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    unsafe { GetGUIThreadInfo(GetWindowThreadProcessId(h, None), &mut g).is_ok() && g.flags.contains(GUI_INMOVESIZE) }
}
fn held() -> bool { unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0 } }
fn pump() { unsafe { let mut m = MSG::default(); while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() { DispatchMessageW(&m); } } }

/// 鼠标是否按在标题栏右侧的最小化 / 关闭按钮上。最大化按钮除外：它的系统动画要保留
pub fn on_buttons(h: HWND) -> bool {
    let mut p = POINT::default();
    let Some(f) = frame(h) else { return false };
    unsafe {
        let _ = GetCursorPos(&mut p);
        let s = GetDpiForWindow(h).max(96) as f32 / 96.0;
        let (x, y) = (p.x as f32, p.y as f32);
        x <= f.r && x >= f.r - 150.0 * s && y >= f.t && y <= f.t + 48.0 * s
    }
}
/// 动画速度（百分比）
pub static SPEED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(100);
/// 自绘的菜单、提示一类：置顶、工具窗口、不能激活，或者没有最小化按钮
pub fn menuish(h: HWND) -> bool {
    let (ex, st) = (style(h) as u32, unsafe { GetWindowLongW(h, GWL_STYLE) } as u32);
    ex & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) != 0 || st & WS_MINIMIZEBOX.0 == 0
}
/// 普通的应用主窗口才做打开动画：有标题栏、可调大小、没有所有者
fn main_like(h: HWND) -> bool {
    unsafe {
        let st = GetWindowLongW(h, GWL_STYLE) as u32;
        st & WS_CAPTION.0 == WS_CAPTION.0 && st & WS_THICKFRAME.0 != 0 && !menuish(h) && style(h) as u32 & WS_EX_TOPMOST.0 == 0 && there(h) && tasks::cloaked(h) == 0 && GetWindow(h, GW_OWNER).unwrap_or_default().0.is_null()
    }
}

// ---------- 新窗口 ----------
// 等系统通知「有新窗口」时它早已显示，再藏起来重播就会看到两次。
// 系统自带的打开动画一旦开始，藏窗口也打断不了它，画面上仍会先弹一次。
// 所以分两步：窗口刚创建（或刚隐藏）、还没显示时，先关掉它的系统动画，并趁应用处理消息的空当提前藏好；
// 没能提前藏的，露面的瞬间立刻藏。都没赶上就不做我们的动画，保证只出现一次。

static ARMED: AtomicBool = AtomicBool::new(false);
static HUSH: AtomicU64 = AtomicU64::new(0);
static EYE: AtomicIsize = AtomicIsize::new(0);
/// 已藏住、还没开始动画的窗口。界面卡住时到点自动放出来
static HELD: Mutex<Vec<(isize, Instant)>> = Mutex::new(Vec::new());
/// 还没显示、已关掉系统动画的窗口：(窗口, 何时创建或隐藏, 是否已提前藏好)
static PREP: Mutex<Vec<(isize, Instant, bool)>> = Mutex::new(Vec::new());
/// 这么久还没显示就不再等，恢复原样
const WAIT: Duration = Duration::from_secs(4);
const HOLD: Duration = Duration::from_millis(400);
/// 露面后超过这么久才轮到我们，就不再藏了
const LATE: u32 = 10;

pub fn arm(on: bool) { ARMED.store(on, Ordering::Relaxed); }
/// 刚点过托盘右键：随后出现的窗口多半是菜单
pub fn hush() { HUSH.store(unsafe { GetTickCount64() } + 1500, Ordering::Relaxed); }
/// 眼线程的编号，以及叫它挂上、摘下系统事件钩子的消息（钩子只能由挂它的线程摘）
static EYE_TID: AtomicU32 = AtomicU32::new(0);
const EYE_ON: u32 = WM_APP + 1;
const EYE_OFF: u32 = WM_APP + 2;
/// 关掉了打开动画：摘下钩子。否则全系统每个窗口、控件的创建销毁显示隐藏都会白白叫醒眼线程
pub fn blind() {
    arm(false);
    let t = EYE_TID.load(Ordering::Relaxed);
    if t != 0 { unsafe { let _ = PostThreadMessageW(t, EYE_OFF, WPARAM(0), LPARAM(0)); } }
}
pub fn eye(ui: HWND) {
    if EYE.swap(ui.0 as isize, Ordering::Relaxed) != 0 {
        let t = EYE_TID.load(Ordering::Relaxed);
        if t != 0 { unsafe { let _ = PostThreadMessageW(t, EYE_ON, WPARAM(0), LPARAM(0)); } }
        return;
    }
    let _ = std::thread::Builder::new().name("eye".into()).stack_size(256 * 1024).spawn(|| unsafe {
        let _ = windows::Win32::System::Threading::SetThreadPriority(windows::Win32::System::Threading::GetCurrentThread(), windows::Win32::System::Threading::THREAD_PRIORITY_HIGHEST);
        let watch = || SetWinEventHook(EVENT_OBJECT_CREATE, EVENT_OBJECT_HIDE, None, Some(born), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);
        let mut hook = watch();
        let mut m = MSG::default();
        // 先让消息队列建好，再公布线程号
        let _ = PeekMessageW(&mut m, None, WM_USER, WM_USER, PM_NOREMOVE);
        EYE_TID.store(windows::Win32::System::Threading::GetCurrentThreadId(), Ordering::Relaxed);
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            if m.hwnd.0.is_null() && m.message == EYE_ON {
                if hook.0.is_null() { hook = watch(); }
            } else if m.hwnd.0.is_null() && m.message == EYE_OFF {
                if !hook.0.is_null() { let _ = windows::Win32::UI::Accessibility::UnhookWinEvent(hook); hook = HWINEVENTHOOK::default(); }
                // 不再收得到「显示了」「销毁了」：正照看着的窗口全部恢复原样
                let v = std::mem::take(&mut *PREP.lock().unwrap());
                for (id, _, done) in v { if done { fade(hw(id), false); } quiet(hw(id), false); }
            } else if m.message == WM_TIMER {
                let mut v = HELD.lock().unwrap();
                let old: Vec<isize> = v.iter().filter(|x| x.1.elapsed() > HOLD).map(|x| x.0).collect();
                v.retain(|x| !old.contains(&x.0));
                let idle = v.is_empty();
                drop(v);
                for h in old { fade(hw(h), false); quiet(hw(h), false); }
                if !early() && idle { let _ = KillTimer(None, m.wParam.0); TICK.store(0, Ordering::Relaxed); }
            } else { DispatchMessageW(&m); }
        }
    });
}
static TICK: AtomicUsize = AtomicUsize::new(0);
/// 眼线程的定时器：只在有窗口要照看时开着
fn tick() { if TICK.load(Ordering::Relaxed) == 0 { TICK.store(unsafe { SetTimer(None, 0, 10, None) }, Ordering::Relaxed); } }
/// 对方线程此刻能马上处理消息
fn awake(h: HWND, ms: u32) -> bool { unsafe { SendMessageTimeoutW(h, WM_NULL, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG | SMTO_BLOCK, ms, None).0 != 0 } }
/// 趁窗口还没显示、应用又恰好在处理消息，提前藏好；返回还有没有要等的
fn early() -> bool {
    // 没等到「销毁了」的通知就消失的窗口不再留着
    let v = { let mut v = PREP.lock().unwrap(); v.retain(|x| unsafe { IsWindow(Some(hw(x.0))) }.as_bool()); v.clone() };
    let mut left = false;
    for (id, t, done) in v {
        let h = hw(id);
        if unsafe { IsWindowVisible(h) }.as_bool() { continue; }
        if t.elapsed() > WAIT {
            if done && awake(h, 5) { fade(h, false); PREP.lock().unwrap().iter_mut().filter(|x| x.0 == id).for_each(|x| x.2 = false); } else if done { left = true; }
            continue;
        }
        left = true;
        if done || !maybe_main(h) || menuish(h) || layered(h) || !awake(h, 4) || unsafe { IsWindowVisible(h) }.as_bool() { continue; }
        if fade(h, true) {
            let mut v = PREP.lock().unwrap();
            match v.iter_mut().find(|x| x.0 == id) { Some(x) => x.2 = true, None => { drop(v); fade(h, false); } }
        }
    }
    left
}
/// 可能是应用主窗口：顶层、有标题栏、没有所有者
fn maybe_main(h: HWND) -> bool {
    let st = unsafe { GetWindowLongW(h, GWL_STYLE) } as u32;
    st & WS_CHILD.0 == 0 && st & WS_CAPTION.0 == WS_CAPTION.0 && style(h) as u32 & WS_EX_TOOLWINDOW.0 == 0 && unsafe { GetWindow(h, GW_OWNER) }.unwrap_or_default().0.is_null()
}
unsafe extern "system" fn born(_: HWINEVENTHOOK, ev: u32, h: HWND, obj: i32, child: i32, _: u32, at: u32) {
    if obj != 0 || child != 0 || h.0.is_null() { return; }
    let id = h.0 as isize;
    if ev != EVENT_OBJECT_SHOW {
        if ev == EVENT_OBJECT_DESTROY { SHY.lock().unwrap().retain(|x| *x != id); PREP.lock().unwrap().retain(|x| x.0 != id); return; }
        // 刚创建或刚隐藏。已经在显示的来不及了
        if ARMED.load(Ordering::Relaxed) && !IsWindowVisible(h).as_bool() && maybe_main(h) && !shy(h) && quiet(h, true) {
            let mut v = PREP.lock().unwrap();
            v.retain(|x| x.0 != id);
            v.push((id, Instant::now(), false));
            tick();
            // 处理的空当里它已经显示了：系统动画可能已开始
            if IsWindowVisible(h).as_bool() && ev == EVENT_OBJECT_CREATE { v.retain(|x| x.0 != id); drop(v); quiet(h, false); }
        }
        return;
    }
    let Some(done) = ({ let mut v = PREP.lock().unwrap(); v.iter().position(|x| x.0 == id).map(|i| v.remove(i).2) }) else { return };
    if hold(h, at, done) { return; }
    if done { fade(h, false); }
    quiet(h, false);
}
/// 藏住刚露面的窗口并通知界面；返回是否藏住了
unsafe fn hold(h: HWND, at: u32, done: bool) -> bool {
    if !ARMED.load(Ordering::Relaxed) { return false; }
    let late = || GetTickCount().wrapping_sub(at);
    if GetTickCount64() < HUSH.load(Ordering::Relaxed) || !main_like(h) || frame(h).is_none() { return false; }
    // 提前藏好的直接用；否则现在藏。改样式要等对方线程处理消息，它正忙时会拖很久，先试一下
    if !(done && layered(h)) && (late() > LATE || layered(h) || !awake(h, LATE.saturating_sub(late()).max(1)) || !fade(h, true)) { return false; }
    #[cfg(feature = "shot")]
    log(&format!("藏住新窗口用时 {} ms 提前={done}", late()));
    HELD.lock().unwrap().push((h.0 as isize, Instant::now()));
    tick();
    let _ = PostMessageW(Some(HWND(EYE.load(Ordering::Relaxed) as _)), crate::WM_NOTE, WPARAM(crate::NOTE_BORN), LPARAM(h.0 as isize));
    true
}
/// 动画线程接手；已经到点放出来的不再处理
fn take(h: isize) -> bool { let mut v = HELD.lock().unwrap(); let n = v.len(); v.retain(|x| x.0 != h); v.len() < n }

// ---------- 显卡 ----------

const SHADER: &str = r#"
Texture2D t : register(t0); SamplerState s : register(s0);
cbuffer C : register(b0) { float2 size; float2 scale; float radius; float shade; float alpha; float soft; };
struct V { float4 p : SV_Position; float2 u : TEXCOORD0; };
V vs(float2 p : POSITION, float2 u : TEXCOORD0) { V o; o.p = float4(p, 0, 1); o.u = u; return o; }
float sd(float2 p, float r) { float2 q = abs(p - size * .5) - size * .5 + r; return length(max(q, 0)) + min(max(q.x, q.y), 0) - r; }
float4 ps(V i) : SV_Target {
  float2 p = i.u * size;
  float d = sd(p, radius);
  float e = max(length(fwidth(p)) * .7, .0001);
  float4 c = t.Sample(s, saturate(i.u) * scale) * saturate(.5 - d / e);
  float o = max(sd(p - float2(0, soft * .25), radius), 0) / max(soft, 1);
  c.a += (1 - c.a) * shade * saturate(1 - o) * saturate(1 - o);
  return c * alpha;
}"#;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Consts { size: [f32; 2], scale: [f32; 2], radius: f32, shade: f32, alpha: f32, soft: f32 }

/// 容得下最密的网格：神奇效果 5×102 格，晃动 26×20 格
const MAX_V: usize = 102 * 6 * 6;

struct Gpu {
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    winrt: IDirect3DDevice,
    vb: ID3D11Buffer,
    cb: ID3D11Buffer,
    // 覆盖层
    hwnd: HWND,
    chain: IDXGISwapChain1,
    rtv: ID3D11RenderTargetView,
    _comp: (IDCompositionDevice, IDCompositionTarget, IDCompositionVisual),
    area: RECT,
    up: Cell<bool>,
}
impl Drop for Gpu { fn drop(&mut self) { unsafe { let _ = DestroyWindow(self.hwnd); } } }

fn screen() -> RECT {
    let g = |i| unsafe { GetSystemMetrics(i) };
    let (x, y) = (g(SM_XVIRTUALSCREEN), g(SM_YVIRTUALSCREEN));
    RECT { left: x, top: y, right: x + g(SM_CXVIRTUALSCREEN), bottom: y + g(SM_CYVIRTUALSCREEN) }
}

fn compile(entry: windows::core::PCSTR, target: windows::core::PCSTR) -> Result<Vec<u8>> {
    let mut b = None;
    unsafe {
        D3DCompile(SHADER.as_ptr() as _, SHADER.len(), None, None, None, entry, target, 0, 0, &mut b, None)?;
        let b = b.ok_or_else(windows::core::Error::empty)?;
        Ok(std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()).to_vec())
    }
}

impl Gpu {
    fn new() -> Result<Gpu> {
        let none = windows::core::Error::empty;
        unsafe {
            let (mut dev, mut ctx) = (None, None);
            D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx))?;
            let (dev, ctx) = (dev.ok_or_else(none)?, ctx.ok_or_else(none)?);
            let dxgi: IDXGIDevice = dev.cast()?;
            let winrt = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)?.cast()?;
            // 着色器只编译一次：空闲几秒就会释放显卡资源，下次动画重建时不必再编译
            static CODE: std::sync::OnceLock<(Vec<u8>, Vec<u8>)> = std::sync::OnceLock::new();
            let (v, p) = match CODE.get() { Some(c) => c, None => { let c = (compile(s!("vs"), s!("vs_4_0"))?, compile(s!("ps"), s!("ps_4_0"))?); CODE.get_or_init(|| c) } };
            let (mut vs, mut ps, mut il, mut sm, mut bl) = (None, None, None, None, None);
            dev.CreateVertexShader(&v, None, Some(&mut vs))?;
            dev.CreatePixelShader(&p, None, Some(&mut ps))?;
            let e = |n, off| D3D11_INPUT_ELEMENT_DESC { SemanticName: n, Format: DXGI_FORMAT_R32G32_FLOAT, AlignedByteOffset: off, InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA, ..Default::default() };
            dev.CreateInputLayout(&[e(s!("POSITION"), 0), e(s!("TEXCOORD"), 8)], &v, Some(&mut il))?;
            dev.CreateSamplerState(&D3D11_SAMPLER_DESC { Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR, AddressU: D3D11_TEXTURE_ADDRESS_CLAMP, AddressV: D3D11_TEXTURE_ADDRESS_CLAMP, AddressW: D3D11_TEXTURE_ADDRESS_CLAMP, MaxLOD: f32::MAX, ..Default::default() }, Some(&mut sm))?;
            // 预乘透明度混合
            let mut bd = D3D11_BLEND_DESC::default();
            bd.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC { BlendEnable: true.into(), SrcBlend: D3D11_BLEND_ONE, DestBlend: D3D11_BLEND_INV_SRC_ALPHA, BlendOp: D3D11_BLEND_OP_ADD, SrcBlendAlpha: D3D11_BLEND_ONE, DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA, BlendOpAlpha: D3D11_BLEND_OP_ADD, RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8 };
            dev.CreateBlendState(&bd, Some(&mut bl))?;
            // 网格会翻折，双面都画
            let mut rs = None;
            dev.CreateRasterizerState(&D3D11_RASTERIZER_DESC { FillMode: D3D11_FILL_SOLID, CullMode: D3D11_CULL_NONE, DepthClipEnable: true.into(), ..Default::default() }, Some(&mut rs))?;
            let buf = |n: usize, bind: D3D11_BIND_FLAG| -> Result<ID3D11Buffer> {
                let mut b = None;
                dev.CreateBuffer(&D3D11_BUFFER_DESC { ByteWidth: n as u32, Usage: D3D11_USAGE_DYNAMIC, BindFlags: bind.0 as u32, CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32, ..Default::default() }, None, Some(&mut b))?;
                b.ok_or_else(none)
            };
            let (vb, cb) = (buf(MAX_V * 16, D3D11_BIND_VERTEX_BUFFER)?, buf(size_of::<Consts>(), D3D11_BIND_CONSTANT_BUFFER)?);

            let area = screen();
            let (w, h) = (area.right - area.left, area.bottom - area.top);
            let ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED;
            let hwnd = CreateWindowExW(ex, crate::GLASS_CLASS, PCWSTR::null(), WS_POPUP, area.left, area.top, w, h, None, None, None, None)?;
            let on = BOOL::from(true);
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, &on as *const _ as _, 4);
            let make = || -> Result<_> {
                let f: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
                let d = DXGI_SWAP_CHAIN_DESC1 { Width: w as u32, Height: h as u32, Format: DXGI_FORMAT_B8G8R8A8_UNORM, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT, BufferCount: 2, SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED, ..Default::default() };
                let chain = f.CreateSwapChainForComposition(&dev, &d, None)?;
                let mut rtv = None;
                dev.CreateRenderTargetView(&chain.GetBuffer::<ID3D11Texture2D>(0)?, None, Some(&mut rtv))?;
                let c: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
                let t = c.CreateTargetForHwnd(hwnd, true)?;
                let v = c.CreateVisual()?;
                v.SetContent(&chain)?;
                t.SetRoot(&v)?;
                c.Commit()?;
                Ok((chain, rtv.ok_or_else(none)?, (c, t, v)))
            };
            let (chain, rtv, comp) = match make() { Ok(x) => x, Err(e) => { let _ = DestroyWindow(hwnd); return Err(e); } };
            ctx.IASetInputLayout(il.as_ref());
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.IASetVertexBuffers(0, 1, Some(&Some(vb.clone())), Some(&16), Some(&0));
            ctx.VSSetShader(vs.as_ref(), None);
            ctx.PSSetShader(ps.as_ref(), None);
            ctx.PSSetSamplers(0, Some(&[sm]));
            ctx.PSSetConstantBuffers(0, Some(&[Some(cb.clone())]));
            ctx.OMSetBlendState(bl.as_ref(), None, u32::MAX);
            ctx.RSSetState(rs.as_ref());
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT { Width: w as f32, Height: h as f32, MaxDepth: 1.0, ..Default::default() }]));
            Ok(Gpu { dev, ctx, winrt, vb, cb, hwnd, chain, rtv, _comp: comp, area, up: Cell::new(false) })
        }
    }

    fn fill<T: Copy>(&self, b: &ID3D11Buffer, v: &[T]) -> Result<()> {
        unsafe {
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(b, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut m))?;
            std::ptr::copy_nonoverlapping(v.as_ptr(), m.pData as *mut T, v.len());
            self.ctx.Unmap(b, 0);
        }
        Ok(())
    }

    /// 画一帧并等待显示器刷新。pad 是网格向外多画的像素，用于抗锯齿边缘和阴影
    fn draw(&self, c: &Cap, (cols, rows): (usize, usize), pad: f32, radius: f32, shade: f32, alpha: f32, pos: impl Fn(f32, f32) -> (f32, f32)) -> Result<()> {
        let Some((_, srv, tw, th)) = &c.tex else { return Ok(()) };
        let (w, h) = (c.size.0 as f32, c.size.1 as f32);
        let (aw, ah) = ((self.area.right - self.area.left) as f32, (self.area.bottom - self.area.top) as f32);
        let (pu, pv) = (pad / w, pad / h);
        // 外圈单独占一格，内部均匀
        let grid = |n: usize, p: f32| -> Vec<f32> { std::iter::once(-p).chain((0..=n).map(|i| i as f32 / n as f32)).chain([1.0 + p]).collect() };
        let (us, vs) = (grid(cols, pu), grid(rows, pv));
        let pt = |u: f32, v: f32| { let (x, y) = pos(u, v); [(x - self.area.left as f32) / aw * 2.0 - 1.0, 1.0 - (y - self.area.top as f32) / ah * 2.0, u, v] };
        let mut out: Vec<[f32; 4]> = Vec::with_capacity((us.len() - 1) * (vs.len() - 1) * 6);
        let mut top: Vec<[f32; 4]> = us.iter().map(|u| pt(*u, vs[0])).collect();
        for v in &vs[1..] {
            let bot: Vec<[f32; 4]> = us.iter().map(|u| pt(*u, *v)).collect();
            for i in 0..us.len() - 1 { out.extend([top[i], top[i + 1], bot[i], bot[i], top[i + 1], bot[i + 1]]); }
            top = bot;
        }
        debug_assert!(out.len() <= MAX_V);
        out.truncate(MAX_V);
        self.fill(&self.vb, &out)?;
        self.fill(&self.cb, &[Consts { size: [w, h], scale: [w / *tw as f32, h / *th as f32], radius, shade, alpha, soft: pad }])?;
        unsafe {
            self.ctx.OMSetRenderTargets(Some(&[Some(self.rtv.clone())]), None);
            self.ctx.ClearRenderTargetView(&self.rtv, &[0.0; 4]);
            self.ctx.PSSetShaderResources(0, Some(&[Some(srv.clone())]));
            self.ctx.Draw(out.len() as u32, 0);
            #[cfg(feature = "shot")]
            probe::frame(self);
            self.chain.Present(1, DXGI_PRESENT(0)).ok()
        }
    }
    /// 放到指定窗口之后（下方）；None 表示置顶
    fn show(&self, after: Option<HWND>) {
        let z = after.unwrap_or(HWND_TOPMOST);
        unsafe { let _ = SetWindowPos(self.hwnd, Some(z), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW); }
        self.up.set(true);
    }
    fn hide(&self) {
        if !self.up.replace(false) { return; }
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_HIDEWINDOW);
            // 清空，下次显示时不会闪出旧画面
            self.ctx.OMSetRenderTargets(Some(&[Some(self.rtv.clone())]), None);
            self.ctx.ClearRenderTargetView(&self.rtv, &[0.0; 4]);
            let _ = self.chain.Present(0, DXGI_PRESENT(0));
        }
    }
    /// 将刚通过 WGC 捕获到的窗口 GPU 纹理直接缩存为最小化预览帧（避免最小化瞬间抓不到或与动画抢时机）
    fn save_shot(&self, h: HWND, cap: &Cap) {
        if !tasks::shots_enabled() { return; }
        let Some((src, _, tw, th)) = &cap.tex else { return };
        let (w, ht) = (cap.size.0.clamp(0, *tw as i32) as u32, cap.size.1.clamp(0, *th as i32) as u32);
        if w < 16 || ht < 16 { return; }
        unsafe {
            let mut d = D3D11_TEXTURE2D_DESC::default();
            src.GetDesc(&mut d);
            (d.BindFlags, d.MiscFlags, d.Usage, d.CPUAccessFlags) = (0, 0, D3D11_USAGE_STAGING, D3D11_CPU_ACCESS_READ.0 as u32);
            let mut st = None;
            if self.dev.CreateTexture2D(&d, None, Some(&mut st)).is_err() { return; }
            let Some(st) = st else { return };
            self.ctx.CopyResource(&st, src);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            if self.ctx.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut m)).is_ok() {
                let pitch = m.RowPitch as usize;
                let total = pitch.saturating_mul(d.Height as usize);
                if !m.pData.is_null() && pitch >= (w * 4) as usize && total >= (ht as usize - 1) * pitch + (w * 4) as usize {
                    let raw = std::slice::from_raw_parts(m.pData as *const u8, total);
                    tasks::store_bgra_pitch(h.0 as isize, raw, pitch, w, ht);
                }
                self.ctx.Unmap(&st, 0);
            }
        }
    }
}

/// 一个窗口的实时画面
struct Cap { pool: Direct3D11CaptureFramePool, session: GraphicsCaptureSession, asked: SizeInt32, tex: Option<(ID3D11Texture2D, ID3D11ShaderResourceView, u32, u32)>, size: (i32, i32) }
impl Drop for Cap { fn drop(&mut self) { let _ = self.session.Close(); let _ = self.pool.Close(); } }
impl Cap {
    fn new(g: &Gpu, h: HWND) -> Result<Cap> {
        let f = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem = unsafe { f.CreateForWindow(h)? };
        let asked = item.Size()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&g.winrt, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, asked)?;
        let session = pool.CreateCaptureSession(&item)?;
        let _ = session.SetIsCursorCaptureEnabled(false);
        // 去不掉黄色边框的旧系统上不做动画，免得难看
        session.SetIsBorderRequired(false)?;
        session.StartCapture()?;
        Ok(Cap { pool, session, asked, tex: None, size: (0, 0) })
    }
    /// 有新画面就取来；返回是否已有画面
    fn poll(&mut self, g: &Gpu) -> Result<bool> {
        while let Ok(f) = self.pool.TryGetNextFrame() {
            let n = f.ContentSize()?;
            let a: IDirect3DDxgiInterfaceAccess = f.Surface()?.cast()?;
            unsafe {
                let t: ID3D11Texture2D = a.GetInterface()?;
                let mut d = D3D11_TEXTURE2D_DESC::default();
                t.GetDesc(&mut d);
                if self.tex.as_ref().is_none_or(|x| (x.2, x.3) != (d.Width, d.Height)) {
                    (d.BindFlags, d.MiscFlags, d.Usage, d.CPUAccessFlags) = (D3D11_BIND_SHADER_RESOURCE.0 as u32, 0, D3D11_USAGE_DEFAULT, 0);
                    let (mut c, mut v) = (None, None);
                    g.dev.CreateTexture2D(&d, None, Some(&mut c))?;
                    let c = c.ok_or_else(windows::core::Error::empty)?;
                    g.dev.CreateShaderResourceView(&c, None, Some(&mut v))?;
                    self.tex = Some((c, v.ok_or_else(windows::core::Error::empty)?, d.Width, d.Height));
                }
                if let Some(x) = &self.tex { g.ctx.CopyResource(&x.0, &t); }
                self.size = (n.Width.min(d.Width as i32).max(1), n.Height.min(d.Height as i32).max(1));
            }
            let _ = f.Close();
            if (n.Width, n.Height) != (self.asked.Width, self.asked.Height) && n.Width > 0 && n.Height > 0 {
                self.asked = n;
                self.pool.Recreate(&g.winrt, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, n)?;
            }
        }
        Ok(self.tex.is_some())
    }
    fn wait(&mut self, g: &Gpu, ms: u64) -> Result<bool> {
        let t = Instant::now();
        while !self.poll(g)? {
            if t.elapsed() > Duration::from_millis(ms) { return Ok(false); }
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(true)
    }
}

/// 自检：统计每帧间隔，并把画布（只含测试窗口的画面）隔几帧存成图片
#[cfg(feature = "shot")]
pub mod probe {
    use super::*;
    pub static TIMES: Mutex<Vec<Instant>> = Mutex::new(Vec::new());
    /// 每隔几帧存一张；0 = 不存
    pub static EVERY: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    pub static NAME: Mutex<String> = Mutex::new(String::new());
    pub(super) fn frame(g: &Gpu) {
        let n = { let mut t = TIMES.lock().unwrap(); t.push(Instant::now()); t.len() };
        let e = EVERY.load(std::sync::atomic::Ordering::Relaxed);
        if e == 0 || n % e != 0 { return; }
        let _ = unsafe { save(g, n) };
    }
    unsafe fn save(g: &Gpu, n: usize) -> Result<()> {
        let src: ID3D11Texture2D = g.rtv.GetResource()?.cast()?;
        let mut d = D3D11_TEXTURE2D_DESC::default();
        src.GetDesc(&mut d);
        (d.BindFlags, d.MiscFlags, d.Usage, d.CPUAccessFlags) = (0, 0, D3D11_USAGE_STAGING, D3D11_CPU_ACCESS_READ.0 as u32);
        let mut t = None;
        g.dev.CreateTexture2D(&d, None, Some(&mut t))?;
        let t = t.ok_or_else(windows::core::Error::empty)?;
        g.ctx.CopyResource(&t, &src);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        g.ctx.Map(&t, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
        // 缩小一半保存
        let (w, h) = (d.Width as usize / 2, d.Height as usize / 2);
        let mut o = vec![0u8; 54 + w * h * 4];
        o[0..2].copy_from_slice(b"BM");
        for (at, v) in [(2, (54 + w * h * 4) as i32), (10, 54), (14, 40), (18, w as i32), (22, -(h as i32)), (26, 1 | 32 << 16)] { o[at..at + 4].copy_from_slice(&v.to_le_bytes()); }
        for y in 0..h {
            let row = std::slice::from_raw_parts((m.pData as *const u8).add(y * 2 * m.RowPitch as usize), d.Width as usize * 4);
            for x in 0..w { o[54 + (y * w + x) * 4..][..4].copy_from_slice(&row[x * 8..x * 8 + 4]); }
        }
        g.ctx.Unmap(&t, 0);
        let _ = std::fs::write(crate::config::dir().join(format!("fx-{}-{n:03}.bmp", NAME.lock().unwrap())), o);
        Ok(())
    }
}

// ---------- 线程 ----------

struct Fx { rx: Receiver<Cmd>, gpu: Option<Gpu>, next: Option<Cmd> }

fn plain(c: &Cmd) {
    // 自检时还原窗口不抢主人的焦点
    #[cfg(feature = "shot")]
    if let Cmd::Restore(h, _) = c { unsafe { let _ = ShowWindowAsync(hw(*h), SW_SHOWNOACTIVATE); } return; }
    match c { Cmd::Min(h, _) => tasks::minimize(*h), Cmd::Close(h, _) => tasks::close(*h), Cmd::Restore(h, _) => tasks::activate(*h), _ => {} }
}

fn run(rx: Receiver<Cmd>) {
    unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
    let mut f = Fx { rx, gpu: None, next: None };
    let mut idle = Instant::now();
    loop {
        let c = match f.next.take() {
            Some(c) => c,
            // 覆盖层还在时要继续处理窗口消息，否则会拖慢系统广播
            None if f.gpu.is_some() => match f.rx.recv_timeout(Duration::from_millis(40)) {
                Ok(c) => c,
                Err(RecvTimeoutError::Timeout) => { pump(); if idle.elapsed() > Duration::from_secs(4) { f.gpu = None; } continue; }
                Err(_) => return,
            },
            None => match f.rx.recv() { Ok(c) => c, Err(_) => return },
        };
        if matches!(c, Cmd::Quit) { return; }
        // 屏幕布局变了：重建覆盖层
        if f.gpu.as_ref().is_some_and(|g| g.area != screen()) { f.gpu = None; }
        if f.gpu.is_none() {
            match Gpu::new() { Ok(g) => f.gpu = Some(g), Err(e) => { log(&format!("动画不可用: {e}")); plain(&c); continue; } }
        }
        let mut done = false;
        #[allow(clippy::let_and_return)]
        let r = f.play(&c, &mut done);
        if let Some(g) = &f.gpu { g.hide(); }
        if let Err(e) = r { log(&format!("动画中断: {e}")); f.gpu = None; }
        // 无论动画成败，主人要的操作必须执行，且只执行一次
        if !done { plain(&c); }
        idle = Instant::now();
    }
}

impl Fx {
    fn busy(&mut self) -> bool {
        if self.next.is_none() { self.next = self.rx.try_recv().ok(); }
        self.next.is_some()
    }
    fn play(&mut self, c: &Cmd, done: &mut bool) -> Result<()> {
        match c {
            Cmd::Min(h, s) | Cmd::Close(h, s) | Cmd::Press(h, s) => self.vanish(c, hw(*h), *s, done),
            Cmd::Restore(h, s) | Cmd::Open(h, s) => self.appear(c, hw(*h), *s, done),
            Cmd::Drag(h) => self.drag(hw(*h)),
            Cmd::Quit => Ok(()),
        }
    }
    fn radius(h: HWND) -> f32 { if unsafe { IsZoomed(h) }.as_bool() { 0.0 } else { 8.0 * unsafe { GetDpiForWindow(h) }.max(96) as f32 / 96.0 } }

    /// 沿神奇曲线走一遍；有新命令时立即跳到终点
    fn genie(&mut self, cap: &mut Cap, h: HWND, mut b: Box4, s: Spot, rad: f32, back: bool) -> Result<()> {
        let t0 = Instant::now();
        let ms = if back { 400.0 } else { 430.0 } * 100.0 / SPEED.load(std::sync::atomic::Ordering::Relaxed).clamp(50, 200) as f32;
        loop {
            pump();
            let k = (t0.elapsed().as_secs_f32() * 1000.0 / ms).min(1.0);
            let end = k >= 1.0 || self.busy();
            let g = self.gpu.as_ref().unwrap();
            // 最小化收起动画期间窗口已离屏，冻结最后一帧供动画结束存作预览，避免被空帧覆盖
            if back || there(h) { let _ = cap.poll(g); }
            if back && !veiled(h) { mark_shy(h); return Ok(()); }
            if back { if let Some(n) = frame(h).filter(|_| there(h)) { b = n; } }
            // 收起：由慢到快；展开：由快到慢
            let t = if end { if back { 0.0 } else { 1.0 } } else if back { (1.0 - k).powf(1.6) } else { k.powf(1.25) };
            g.draw(cap, (3, 100), 2.0, rad, 0.0, ((1.0 - t) / 0.08).min(1.0), |u, v| genie(b, s, t, u, v))?;
            if end { return Ok(()); }
        }
    }

    fn vanish(&mut self, c: &Cmd, h: HWND, s: Spot, done: &mut bool) -> Result<()> {
        if !there(h) { return Ok(()); }
        let press = matches!(c, Cmd::Press(..));
        if press {
            // 9 = 最大化按钮
            let mut p = POINT::default();
            let mut r = 0usize;
            unsafe {
                let _ = GetCursorPos(&mut p);
                SendMessageTimeoutW(h, WM_NCHITTEST, WPARAM(0), LPARAM(((p.y as i16 as i32) << 16 | (p.x as u16 as i32)) as isize), SMTO_ABORTIFHUNG, 30, Some(&mut r));
            }
            if r == HTMAXBUTTON as usize { return Ok(()); }
        }
        let Some(b) = frame(h) else { return Ok(()) };
        let rad = Self::radius(h);
        let g = self.gpu.as_ref().unwrap();
        let mut cap = Cap::new(g, h)?;
        if !cap.wait(g, 250)? || !quiet(h, true) { return Ok(()); }
        let _q = Quiet(h);
        // 画面先垫在真窗口正下方，窗口消失的瞬间不会露出空档
        g.draw(&cap, (3, 100), 2.0, rad, 0.0, 1.0, |u, v| genie(b, s, 0.0, u, v))?;
        if there(h) { g.show(Some(h)); }
        *done = true;
        plain(c);
        let t = Instant::now();
        // 从松开鼠标（或发出命令）起最多等 1.2 秒
        let mut free = t;
        loop {
            if !there(h) { break; }
            // 弹出「是否保存」、取消点击、移动了窗口：都不做动画
            if press && held() { free = Instant::now(); }
            if free.elapsed() > Duration::from_millis(1200) || t.elapsed() > Duration::from_secs(5) { return Ok(()); }
            if frame(h).is_some_and(|n| n != b) || self.busy() { return Ok(()); }
            let g = self.gpu.as_ref().unwrap();
            let _ = cap.poll(g);
            pump();
            g.draw(&cap, (3, 100), 2.0, rad, 0.0, 1.0, |u, v| genie(b, s, 0.0, u, v))?;
        }
        let minimized = unsafe { IsIconic(h) }.as_bool();
        self.gpu.as_ref().unwrap().show(None);
        let r = self.genie(&mut cap, h, b, s, rad, false);
        if tasks::shots_enabled() && (minimized || unsafe { IsIconic(h) }.as_bool()) {
            if let Some(g) = &self.gpu { g.save_shot(h, &cap); }
        }
        r
    }

    fn appear(&mut self, c: &Cmd, h: HWND, s: Spot, done: &mut bool) -> Result<()> {
        let open = matches!(c, Cmd::Open(..));
        if open && !take(h.0 as isize) || !quiet(h, true) { return Ok(()); }
        // 藏不住的窗口，还原时直接交给系统
        if !open && shy(h) { quiet(h, false); return Ok(()); }
        let _q = Quiet(h);
        // 新窗口在露面时就已藏住
        if !open && !fade(h, true) { return Ok(()); }
        let _f = Fade(h);
        *done = true;
        plain(c);
        let t = Instant::now();
        while !there(h) || frame(h).is_none() {
            if t.elapsed() > Duration::from_millis(500) { return Ok(()); }
            std::thread::sleep(Duration::from_millis(3));
        }
        let g = self.gpu.as_ref().unwrap();
        let mut cap = Cap::new(g, h)?;
        if !cap.wait(g, 300)? { return Ok(()); }
        let Some(b) = frame(h) else { return Ok(()) };
        let rad = Self::radius(h);
        if !veiled(h) { mark_shy(h); return Ok(()); }
        g.draw(&cap, (3, 100), 2.0, rad, 0.0, 0.0, |u, v| genie(b, s, 1.0, u, v))?;
        g.show(None);
        self.genie(&mut cap, h, b, s, rad, true)?;
        drop(_f);
        // 等真窗口重新显示出来再撤掉覆盖层，开启窗口预览时补留一帧最新预览
        unsafe { let _ = DwmFlush(); let _ = DwmFlush(); }
        if tasks::shots_enabled() { tasks::shoot(h.0 as isize); }
        Ok(())
    }

    fn drag(&mut self, h: HWND) -> Result<()> {
        if !there(h) || layered(h) { return Ok(()); }
        let Some(b0) = frame(h) else { return Ok(()) };
        let zoomed = unsafe { IsZoomed(h) }.as_bool();
        let g = self.gpu.as_ref().unwrap();
        let mut cap = Cap::new(g, h)?;
        // 等到确实在移动；只改大小的不处理
        let mut b = loop {
            if !moving(h) || self.busy() { return Ok(()); }
            let _ = cap.poll(self.gpu.as_ref().unwrap());
            if let Some(n) = frame(h).filter(|n| *n != b0) {
                if !zoomed && ((n.w() - b0.w()).abs() > 1.0 || (n.h() - b0.h()).abs() > 1.0) { return Ok(()); }
                if cap.tex.is_some() { break n; }
            }
            std::thread::sleep(Duration::from_millis(8));
        };
        let mut p = POINT::default();
        unsafe { let _ = GetCursorPos(&mut p); }
        let grab = (((p.x as f32 - b.l) / b.w()).clamp(0.0, 1.0), ((p.y as f32 - b.t) / b.h()).clamp(0.0, 1.0));
        let mut j = Jelly::new(b, grab);
        let soft = 22.0 * unsafe { GetDpiForWindow(h) }.max(96) as f32 / 96.0;
        let quieted = quiet(h, true).then(|| Quiet(h));
        let paint = |g: &Gpu, cap: &Cap, j: &Jelly| g.draw(cap, (COLS * 2, ROWS * 2), soft, Self::radius(h), 0.28, 1.0, |u, v| j.pos(u, v));
        let g = self.gpu.as_ref().unwrap();
        paint(g, &cap, &j)?;
        // 不置顶，紧贴在被拖动的窗口上方：Dock 和顶栏仍在最上面
        g.show(Some(unsafe { GetWindow(h, GW_HWNDPREV) }.ok().filter(|p| unsafe { GetWindowLongW(*p, GWL_EXSTYLE) } as u32 & WS_EX_TOPMOST.0 == 0).unwrap_or(HWND_TOP)));
        if !fade(h, true) { return Ok(()); }
        let fd = Fade(h);
        let (mut last, mut free) = (Instant::now(), None);
        loop {
            pump();
            if !there(h) || self.busy() { break; }
            if let Some(n) = frame(h) { b = n; }
            let now = Instant::now();
            let calm = j.step(b, (now - last).as_secs_f32());
            last = now;
            if moving(h) { free = None; } else {
                let t = *free.get_or_insert(now);
                if calm || t.elapsed() > Duration::from_millis(900) { break; }
            }
            let g = self.gpu.as_ref().unwrap();
            let _ = cap.poll(g);
            paint(g, &cap, &j)?;
        }
        drop(fd);
        drop(quieted);
        unsafe { let _ = DwmFlush(); let _ = DwmFlush(); }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const W: Box4 = Box4 { l: 200.0, t: 100.0, r: 1000.0, b: 700.0 };
    const S: Spot = Spot { x: 1300.0, y: 1400.0, w: 60.0 };

    #[test]
    fn genie_ends_match() {
        for i in 0..=10 {
            let v = i as f32 / 10.0;
            let (l, r) = (genie(W, S, 0.0, 0.0, v), genie(W, S, 0.0, 1.0, v));
            assert!((l.0 - W.l).abs() < 0.01 && (r.0 - W.r).abs() < 0.01 && (l.1 - (W.t + W.h() * v)).abs() < 0.01, "{l:?} {r:?}");
            let (l, r) = (genie(W, S, 1.0, 0.0, v), genie(W, S, 1.0, 1.0, v));
            assert!((l.1 - S.y).abs() < 0.5 && (l.0 - 1270.0).abs() < 0.5 && (r.0 - 1330.0).abs() < 0.5, "{l:?} {r:?}");
        }
    }
    #[test]
    fn genie_is_smooth() {
        // 每一行都在上一行下方；相邻帧之间不跳变；不越过图标
        for k in 0..=60 {
            let t = k as f32 / 60.0;
            let ys: Vec<f32> = (0..=50).map(|i| genie(W, S, t, 0.5, i as f32 / 50.0).1).collect();
            assert!(ys.windows(2).all(|y| y[1] >= y[0] - 0.01) && ys[50] <= S.y + 0.01, "t={t}");
            for v in [0.0, 0.5, 1.0] {
                let (a, b) = (genie(W, S, t, 0.0, v), genie(W, S, (t + 1.0 / 60.0).min(1.0), 0.0, v));
                assert!((a.1 - b.1).abs() < 90.0 && (a.0 - b.0).abs() < 90.0, "t={t} {a:?} {b:?}");
            }
        }
    }
    #[test]
    fn genie_survives_overlap() {
        // 窗口盖住或低于图标时也不出现非法坐标
        for y in [-50.0, 90.0, 400.0, 700.0] {
            for k in 0..=20 { for v in [-0.01, 0.0, 0.5, 1.0, 1.01] { let p = genie(W, Spot { y, ..S }, k as f32 / 20.0, 0.3, v); assert!(p.0.is_finite() && p.1.is_finite()); } }
        }
    }
    #[test]
    fn jelly_settles() {
        let mut j = Jelly::new(W, (0.5, 0.02));
        let to = Box4 { l: W.l + 300.0, r: W.r + 300.0, ..W };
        j.step(to, 1.0 / 60.0);
        // 刚拖动时远端落后于抓住的地方，形状发生弯曲
        let (near, far) = (j.pos(0.5, 0.0).0, j.pos(0.5, 1.0).0);
        assert!(near > far + 5.0, "{near} {far}");
        let mut n = 0;
        while !j.step(to, 1.0 / 60.0) { n += 1; assert!(n < 120, "没有静止下来"); }
        let p = j.pos(1.0, 1.0);
        assert!((p.0 - to.r).abs() < 1.0 && (p.1 - to.b).abs() < 1.0);
        // 掉帧也不发散
        let mut j = Jelly::new(W, (0.0, 0.0));
        for _ in 0..200 { j.step(to, 0.2); }
        assert!((j.pos(0.0, 1.0).0 - to.l).abs() < 1.0);
    }
}
