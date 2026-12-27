//! 窗口动画：神奇效果（打开、关闭、最小化、还原）与拖动晃动。
//! 不注入别的进程：用系统的窗口捕获取得画面，在鼠标穿透的覆盖层上做网格变形。
//! 动画期间真窗口临时变透明并打上标记，任何异常退出后都由 rescue() 恢复。
//! 独立线程；显卡资源只在需要时创建，空闲十几秒后全部释放。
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
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VIRTUAL_KEY, VK_F4, VK_LBUTTON, VK_MENU};
use windows::Win32::UI::Input::{GetRawInputData, RegisterRawInputDevices, HRAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RIDEV_INPUTSINK, RIDEV_REMOVE, RID_INPUT};
use windows::Win32::UI::WindowsAndMessaging::*;

/// 窗口收进去的位置（屏幕物理像素）
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub x: f32, pub y: f32, pub w: f32,
    /// Dock 在哪边：0 底边 1 左 2 右。画面朝那边流过去
    pub side: u8,
    /// Dock 收起着：离屏幕边缘还有多远。最小化时 Dock 会探出来接，用不上；关闭、还原时落在屏幕边缘
    pub off: f32,
}
impl Spot {
    /// 落到屏幕边缘
    pub fn sunk(self) -> Spot { match self.side { 1 => Spot { x: self.x - self.off, off: 0.0, ..self }, 2 => Spot { x: self.x + self.off, off: 0.0, ..self }, _ => Spot { y: self.y + self.off, off: 0.0, ..self } } }
}

pub enum Cmd {
    /// 动画结束后窗口已最小化 / 关闭；由 Dock 或菜单发起
    Min(isize, Spot),
    Close(isize, Spot),
    /// 在标题栏按钮上按下了鼠标：提前备好画面，看接下来是最小化还是关闭
    Press(isize, Spot),
    /// 点击托盘图标收起主窗口：等待窗口隐藏后播放收起动画（bool = 点击前该窗口是否为前台）
    TrayHide(isize, Spot, bool),
    Restore(isize, Spot),
    Open(isize, Spot),
    Drag(isize),
    /// 窗口已经最小化（Win+D、Win+↓、应用自己收起），替身正顶在原处
    Shrink(isize, Spot),
    /// 多半马上要用到：提前建好显卡资源；给了窗口的（鼠标正停在它的标题栏按钮上）顺便开始取它的画面
    Warm(isize),
    Quit,
}
impl Cmd {
    fn win(&self) -> isize { match self { Cmd::Min(h, _) | Cmd::Close(h, _) | Cmd::Press(h, _) | Cmd::TrayHide(h, _, _) | Cmd::Restore(h, _) | Cmd::Open(h, _) | Cmd::Drag(h) | Cmd::Shrink(h, _) | Cmd::Warm(h) => *h, Cmd::Quit => 0 } }
    /// 种类编号：最小化、关闭排在 PRESS 之前
    fn kind(&self) -> u8 { match self { Cmd::Min(..) => 0, Cmd::Close(..) => 1, Cmd::Press(..) => PRESS, Cmd::Restore(..) => 3, Cmd::Open(..) => 4, Cmd::Drag(..) => 5, Cmd::Quit => 6, Cmd::Shrink(..) => 7, Cmd::TrayHide(..) => TRAY_HIDE, Cmd::Warm(..) => 9 } }
}
const PRESS: u8 = 2;
const TRAY_HIDE: u8 = 8;
/// 正在做的动画该不该给新命令让位
#[derive(Clone, Copy, PartialEq)]
enum Hurry { No, /** 有命令在等，尽快交出线程 */ Soon, /** 等不起（按在标题栏按钮上、退出），立即交出 */ Now }

static TX: Mutex<Option<Sender<Cmd>>> = Mutex::new(None);
/// 透明期间打在窗口上的标记
const MARK: PCWSTR = w!("DeskGlaze.Fade");
/// 仅由临时预备路径关闭系统过渡时打的标记，方便退出或看门狗兜底恢复
const QUIET: PCWSTR = w!("DeskGlaze.Quiet");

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
    arm(false);
    shield_down(0, false);
    if let Some(t) = TX.lock().unwrap().take() { let _ = t.send(Cmd::Quit); }
    rescue();
}
/// 开始往图标里收了：收起着的 Dock 探出来接
fn peek(h: isize) { unsafe { let _ = PostMessageW(Some(HWND(EYE.load(Ordering::Relaxed) as _)), crate::WM_NOTE, WPARAM(crate::NOTE_PEEK), LPARAM(h)); } }
/// 恢复所有仍处于透明状态、或预先关掉了系统过渡的窗口（上次异常退出留下的也包括在内）
pub fn rescue() {
    unsafe extern "system" fn cb(h: HWND, _: LPARAM) -> BOOL {
        if !GetPropW(h, MARK).0.is_null() { fade(h, false); }
        if calmed(h) { calm(h, false); }
        else if !GetPropW(h, QUIET).0.is_null() { quiet(h, false); }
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
/// Dock 在两侧时把坐标转 90°，仍按「往下流」算，再转回来
pub fn genie(w: Box4, s: Spot, t: f32, u: f32, v: f32) -> (f32, f32) {
    match s.side {
        1 => { let (x, y) = flow(Box4 { l: w.t, r: w.b, t: -w.r, b: -w.l }, Spot { x: s.y, y: -s.x, ..s }, t, v, 1.0 - u); (-y, x) }
        2 => { let (x, y) = flow(Box4 { l: w.t, r: w.b, t: w.l, b: w.r }, Spot { x: s.y, y: s.x, ..s }, t, v, u); (y, x) }
        _ => flow(w, s, t, u, v),
    }
}
/// 沿流动的方向切得密
fn mesh(s: Spot) -> (usize, usize) { if s.side == 0 { (3, 100) } else { (100, 3) } }
/// 先是两侧向图标弯曲、底边伸向图标，然后整个画面沿着弯曲的通道滑进去
fn flow(w: Box4, s: Spot, t: f32, u: f32, v: f32) -> (f32, f32) {
    let bend = smooth(t / 0.5);
    let k = ((t - 0.2) / 0.8).clamp(0.0, 1.0);
    let slide = k * k * (2.0 - k);
    // 图标不在窗口下方时，仍留一段通道
    let end = s.y.max(w.t + 40.0);
    let rest = w.t + w.h() * v;
    let reach = rest + (end - w.b) * bend * v.clamp(0.0, 1.0);
    // 窗口有一截在图标下方的：弯曲的同时收回来
    let y = (reach + (end - w.t) * slide).min(end.max(rest + (end - rest) * bend));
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
        if !on && GetPropW(h, MARK).0.is_null() { return false; }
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
/// 曾在显示时自行清掉 WS_EX_LAYERED 的窗口：后续展开不再改动其分层样式，直接用背景遮罩挡住过渡期
static STRIP: Mutex<Vec<isize>> = Mutex::new(Vec::new());
fn stripper(h: HWND) -> bool { STRIP.lock().unwrap().contains(&(h.0 as isize)) }
fn mark_strip(h: HWND) {
    let id = h.0 as isize;
    let mut v = STRIP.lock().unwrap();
    v.retain(|x| *x != id && unsafe { IsWindow(Some(hw(*x))) }.as_bool());
    v.push(id);
}
/// 非 WS_EX_NOREDIRECTIONBITMAP 窗口（或已知会清掉 WS_EX_LAYERED 的窗口）在显示前铺设背景遮罩，
/// 避免在 SetWindowRgn(empty) + 去分层时触发 Win11 DWM 整窗白闪，也不干扰 WGC 单窗捕获。
fn needs_shield(h: HWND) -> bool {
    stripper(h) || (style(h) as u32 & WS_EX_NOREDIRECTIONBITMAP.0 == 0)
}
/// 透明度现在的样子，记日志用
fn veil_note(h: HWND) -> String {
    let (mut a, mut f) = (255u8, LAYERED_WINDOW_ATTRIBUTES_FLAGS(0));
    let ok = unsafe { GetLayeredWindowAttributes(h, None, Some(&mut a), Some(&mut f)) }.is_ok();
    format!("样式 {:08X} 标记 {} 属性 {} 透明度 {a} 标志 {}", style(h) as u32, is_faded(h), ok, f.0)
}
/// 关掉 / 恢复系统给这个窗口的过渡动画，免得两种动画重叠
fn quiet(h: HWND, on: bool) -> bool {
    // 预先关掉的一直关着，由 calm() 统一恢复
    if !on {
        unsafe { let _ = RemovePropW(h, QUIET); }
        if calmed(h) { return true; }
    }
    let v = BOOL::from(on);
    let r = unsafe { DwmSetWindowAttribute(h, DWMWA_TRANSITIONS_FORCEDISABLED, &v as *const _ as _, 4) };
    let ok = r.is_ok();
    // 以管理员身份运行的窗口（任务管理器）不让我们改，请管理员助手代劳
    if r.is_err_and(|e| e.code() == E_ACCESSDENIED) {
        let id = h.0 as isize;
        let mut v = HIGH.lock().unwrap();
        if on == v.contains(&id) { return true; }
        v.retain(|x| *x != id);
        if !crate::admin::calm(id, on) { return false; }
        if on { v.push(id); }
        return true;
    }
    if on && ok && !calmed(h) {
        unsafe { let _ = SetPropW(h, QUIET, Some(HANDLE(1 as _))); }
    }
    ok
}
/// 由管理员助手代为关掉系统过渡的窗口；其中一直照看着的（窗口不让我们打标记，只能记在这里）
static HIGH: Mutex<Vec<isize>> = Mutex::new(Vec::new());
static HIGH_CALM: Mutex<Vec<isize>> = Mutex::new(Vec::new());
/// 助手刚启动（或刚更新）：以前请它关的它已经恢复了，重新来过
pub fn helper_back() {
    HIGH.lock().unwrap().clear();
    let v = std::mem::take(&mut *HIGH_CALM.lock().unwrap());
    CALMED.lock().unwrap().0.retain(|x| !v.contains(&x.0));
    DULL.lock().unwrap().clear();
}
/// 离开作用域时必定恢复
struct Quiet(HWND);
impl Drop for Quiet { fn drop(&mut self) { if !prepped(self.0) { quiet(self.0, false); } } }
struct Fade(HWND);
impl Drop for Fade { fn drop(&mut self) { fade(self.0, false); } }

/// 藏起画布，放到所有窗口的最底下。不能只取消置顶：那样它会停在普通窗口的最前面，紧挨着主人刚用的窗口。
/// Win+D 收起时系统记下「这个窗口排在画布后面」，恢复时照着放回去，而画布正置顶播动画，窗口就跟着变成置顶，别的窗口再也盖不住它
fn park(h: HWND) { unsafe { let _ = SetWindowPos(h, Some(HWND_BOTTOM), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_HIDEWINDOW); } }

/// 看得见的边框（不含阴影），与捕获的画面一致
pub fn frame(h: HWND) -> Option<Box4> {
    let mut r = RECT::default();
    unsafe { DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as _, size_of::<RECT>() as u32) }.ok()?;
    (r.right - r.left > 40 && r.bottom - r.top > 40).then_some(Box4 { l: r.left as f32, t: r.top as f32, r: r.right as f32, b: r.bottom as f32 })
}
fn there(h: HWND) -> bool { unsafe { IsWindow(Some(h)).as_bool() && IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() } }
/// 已经从屏幕上消失。系统设置这类应用关闭时先被系统遮住、播它自己的缩小淡出，几十毫秒后才真正隐藏：
/// 一遮住就算消失，立刻把我们的画面盖上去，否则两种动画会叠在一起闪一下
fn gone(h: HWND) -> bool { !there(h) || tasks::cloaked(h) != 0 }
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
    unsafe { let _ = GetCursorPos(&mut p); }
    on_buttons_at(h, p)
}
pub fn on_buttons_at(h: HWND, p: POINT) -> bool {
    let Some(f) = frame(h) else { return false };
    let s = unsafe { GetDpiForWindow(h) }.max(96) as f32 / 96.0;
    let (x, y) = (p.x as f32, p.y as f32);
    x <= f.r && x >= f.r - 150.0 * s && y >= f.t && y <= f.t + 48.0 * s
}
/// 合并短时间内同一窗口的重复按压事件（WH_MOUSE_LL 与其他按压监听可能同时触发）
fn press_allowed(prev: (isize, u64), h: isize, now: u64) -> bool {
    !(prev.0 == h && now.wrapping_sub(prev.1) < 250)
}
pub fn allow_press(h: isize, now: u64) -> bool {
    thread_local! { static LAST: Cell<(isize, u64)> = const { Cell::new((0, 0)) }; }
    LAST.with(|c| {
        let ok = press_allowed(c.get(), h, now);
        if ok { c.set((h, now)); }
        ok
    })
}
pub fn allow_tray_press(h: isize, now: u64) -> bool {
    thread_local! { static LAST: Cell<(isize, u64)> = const { Cell::new((0, 0)) }; }
    LAST.with(|c| {
        let ok = press_allowed(c.get(), h, now);
        if ok { c.set((h, now)); }
        ok
    })
}
/// 按下的地方还可能是最小化 / 关闭按钮：问窗口自己。自绘标题栏多半答「客户区」，也算；
/// 明确答了标题栏、最大化按钮、菜单、边框的不算，免得白白打断正在播的动画
fn pressed(h: HWND) -> bool {
    let (mut p, mut r) = (POINT::default(), 0usize);
    unsafe {
        let _ = GetCursorPos(&mut p);
        SendMessageTimeoutW(h, WM_NCHITTEST, WPARAM(0), LPARAM(((p.y as i16 as i32) << 16 | (p.x as u16 as i32)) as isize), SMTO_ABORTIFHUNG, 30, Some(&mut r));
    }
    !matches!(r as u32, HTCAPTION | HTSYSMENU | HTMENU | HTMAXBUTTON | HTHELP | HTLEFT..=HTBORDER)
}
/// 在标题栏按钮上按下了鼠标：备好画面，等着看是最小化还是关闭。
/// 问窗口「按在哪」可能要等对方几十毫秒，放到单独的线程去问：动画线程正在画别的窗口时一帧也不耽误
pub fn press_cmd(h: isize, s: Spot) {
    // 用键盘关的，鼠标在哪都一样
    if KEYED.swap(0, Ordering::Relaxed) == h { let _ = send(Cmd::Press(h, s)); return; }
    let ask = move || if pressed(hw(h)) { let _ = send(Cmd::Press(h, s)); };
    if std::thread::Builder::new().name("hit".into()).stack_size(64 * 1024).spawn(ask).is_err() { ask(); }
}
/// 多半马上要做动画（鼠标到了 Dock 上、切换窗口的界面打开了）：让动画线程先把显卡资源建好
pub fn warm() {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = unsafe { GetTickCount64() };
    if !ARMED.load(Ordering::Relaxed) || now.wrapping_sub(LAST.swap(now, Ordering::Relaxed)) < 1000 { return; }
    let _ = send(Cmd::Warm(0));
}
/// 没做成动画的原因记进日志，反馈问题时一看便知
fn skip(c: &Cmd, why: &str) -> Result<()> {
    miss(match c { Cmd::Min(..) => "最小化", Cmd::Close(..) => "关闭", Cmd::Press(..) => "标题栏按钮", Cmd::TrayHide(..) => "托盘收起", Cmd::Restore(..) => "还原", Cmd::Open(..) => "打开", _ => "拖动" }, hw(c.win()), why);
    Ok(())
}
fn miss(kind: &str, h: HWND, why: &str) { log(&format!("动画跳过（{kind}）: {why} [{}]", tasks::class_of(h))); }
/// 动画速度（百分比）
pub static SPEED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(100);
/// 自绘的菜单、提示一类：置顶、工具窗口、不能激活，或者没有最小化按钮
pub fn menuish(h: HWND) -> bool {
    let (ex, st) = (style(h) as u32, unsafe { GetWindowLongW(h, GWL_STYLE) } as u32);
    ex & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) != 0 || st & WS_MINIMIZEBOX.0 == 0
}
/// 普通的应用主窗口才做打开动画：有标题栏、可调大小、没有所有者
fn main_like_at(h: HWND, allow_topmost: bool) -> bool {
    unsafe {
        let st = GetWindowLongW(h, GWL_STYLE) as u32;
        st & WS_CAPTION.0 == WS_CAPTION.0 && st & WS_THICKFRAME.0 != 0 && !menuish(h) && (allow_topmost || style(h) as u32 & WS_EX_TOPMOST.0 == 0) && there(h) && tasks::cloaked(h) == 0 && GetWindow(h, GW_OWNER).unwrap_or_default().0.is_null()
    }
}
fn main_like(h: HWND) -> bool { main_like_at(h, false) }
/// 查找托盘图标所属进程当前可见且未最小化的最上层主窗口（用于点击托盘收起时的神奇效果）
pub fn visible_main(owner: isize) -> Option<isize> {
    if !ARMED.load(Ordering::Relaxed) { return None; }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hw(owner), Some(&mut pid)); }
    if pid == 0 { return None; }
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        let (pid, out) = &mut *(lp.0 as *mut (u32, Option<isize>));
        let mut wpid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut wpid));
        if wpid == *pid && main_like(h) {
            *out = Some(h.0 as isize);
            return false.into();
        }
        true.into()
    }
    let mut ctx = (pid, None);
    unsafe { let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut _ as isize)); }
    ctx.1
}

// ---------- 新窗口 ----------
// 等系统通知「有新窗口」时它早已显示，再藏起来重播就会看到两次。
// 系统自带的打开动画一旦开始，藏窗口也打断不了它，画面上仍会先弹一次。
// 所以分两步：窗口刚创建（或刚隐藏）、还没显示时，先关掉它的系统动画，并趁应用处理消息的空当提前藏好；
// 没能提前藏的，露面的瞬间立刻藏。都没赶上就不做我们的动画，保证只出现一次。

static ARMED: AtomicBool = AtomicBool::new(false);
static HUSH: AtomicU64 = AtomicU64::new(0);
static EYE: AtomicIsize = AtomicIsize::new(0);
/// 已藏住、还没开始动画的窗口：(窗口, 时间, 是否实际施加过 fade)
static HELD: Mutex<Vec<(isize, Instant, bool)>> = Mutex::new(Vec::new());
/// 还没显示、已关掉系统动画的窗口：(窗口, 何时创建或隐藏, 是否已提前藏好或遮罩, 是否实际施加过 fade)
static PREP: Mutex<Vec<(isize, Instant, bool, bool)>> = Mutex::new(Vec::new());
/// 这么久还没显示就不再等，恢复原样
const WAIT: Duration = Duration::from_secs(4);
const HOLD: Duration = Duration::from_millis(800);
/// 露面后超过这么久才轮到我们，就不再藏了
const LATE: u32 = 10;

const SHIELD_WAIT: Duration = Duration::from_millis(1200);
const SHIELD_PLAY: Duration = Duration::from_millis(2000);
const SHIELD_CLASS: PCWSTR = w!("DeskGlaze.Shield");

struct ShieldState {
    hwnd: isize,
    target: isize,
    rect: RECT,
    pending: Option<(u64, isize, RECT)>,
    until: Option<Instant>,
    gen: u64,
    shown_gen: u64,
    visible: bool,
}
static SHIELD: Mutex<ShieldState> = Mutex::new(ShieldState {
    hwnd: 0,
    target: 0,
    rect: RECT { left: 0, top: 0, right: 0, bottom: 0 },
    pending: None,
    until: None,
    gen: 0,
    shown_gen: 0,
    visible: false,
});

fn rect_covers(outer: RECT, inner: Box4) -> bool {
    inner.l >= outer.left as f32 - 2.0
        && inner.t >= outer.top as f32 - 2.0
        && inner.r <= outer.right as f32 + 2.0
        && inner.b <= outer.bottom as f32 + 2.0
}
fn shield_active(id: isize) -> bool {
    let st = SHIELD.lock().unwrap();
    st.target == id && st.visible && st.until.is_some_and(|u| Instant::now() < u)
}
fn shield_covers(id: isize, b: Box4) -> bool {
    let st = SHIELD.lock().unwrap();
    st.target == id && st.visible && st.until.is_some() && rect_covers(st.rect, b)
}
fn shield_take(id: isize) -> bool {
    let mut st = SHIELD.lock().unwrap();
    if st.target == id && st.visible && st.until.is_some() {
        st.until = Some(Instant::now() + SHIELD_PLAY);
        true
    } else {
        false
    }
}
fn send_shield(sh: isize, msg: u32, sync: bool, ms: u32, wp: usize, lp: isize) -> bool {
    if sh == 0 { return false; }
    unsafe {
        if sync {
            SendMessageTimeoutW(hw(sh), msg, WPARAM(wp), LPARAM(lp), SMTO_ABORTIFHUNG | SMTO_BLOCK, ms, None).0 != 0
        } else {
            PostMessageW(Some(hw(sh)), msg, WPARAM(wp), LPARAM(lp)).is_ok()
        }
    }
}
/// 让现在的遮罩失效；返回 (遮罩窗口, 是否要收起, 显示的是第几代)
fn shield_drop(st: &mut ShieldState) -> (isize, bool, u64) {
    st.gen = st.gen.wrapping_add(1);
    if let Some((_, hbmp, _)) = st.pending.take() {
        unsafe { let _ = DeleteObject(HGDIOBJ(hbmp as _)); }
    }
    st.target = 0;
    st.until = None;
    (st.hwnd, st.visible, st.shown_gen)
}
fn shield_down(id: isize, sync: bool) {
    let (sh, need_hide, shown_gen) = {
        let mut st = SHIELD.lock().unwrap();
        if id != 0 && st.target != id { return; }
        shield_drop(&mut st)
    };
    if need_hide {
        let (wp, lp) = if sync { (0, 0) } else { (shown_gen as usize, 1) };
        send_shield(sh, WM_SHIELD_HIDE, sync, 100, wp, lp);
    }
}
fn shield_tick() -> bool {
    // 判断到期和失效在同一把锁里，免得撤掉别的线程刚续期的遮罩
    let (sh, need_hide, shown_gen) = {
        let mut st = SHIELD.lock().unwrap();
        match st.until {
            Some(u) if Instant::now() >= u => shield_drop(&mut st),
            Some(_) => return true,
            None => return false,
        }
    };
    if need_hide { send_shield(sh, WM_SHIELD_HIDE, false, 100, shown_gen as usize, 1); }
    false
}
struct ShieldGuard(isize, bool);
impl Drop for ShieldGuard {
    fn drop(&mut self) { if self.1 { shield_down(self.0, true); } }
}
fn expected_rect(h: HWND) -> Option<RECT> {
    unsafe {
        let mut r = RECT::default();
        let m = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let has_mi = GetMonitorInfoW(m, &mut mi).as_bool();
        if IsIconic(h).as_bool() {
            let mut wp = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            if GetWindowPlacement(h, &mut wp).is_err() { return None; }
            if wp.flags.contains(WPF_RESTORETOMAXIMIZED) {
                if !has_mi { return None; }
                r = mi.rcWork;
            } else {
                r = wp.rcNormalPosition;
                if has_mi {
                    let (dx, dy) = (mi.rcWork.left - mi.rcMonitor.left, mi.rcWork.top - mi.rcMonitor.top);
                    r.left += dx; r.right += dx; r.top += dy; r.bottom += dy;
                }
            }
        } else if GetWindowRect(h, &mut r).is_err() {
            return None;
        }
        if r.right - r.left <= 40 || r.bottom - r.top <= 40 { return None; }
        let (mut dx, mut dy) = (0u32, 0u32);
        let dpi = if windows::Win32::UI::HiDpi::GetDpiForMonitor(m, windows::Win32::UI::HiDpi::MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() && dx > 0 {
            dx
        } else {
            GetDpiForWindow(h)
        };
        let s = dpi.max(96) as f32 / 96.0;
        let (px, pt, pb) = ((28.0 * s) as i32, (18.0 * s) as i32, (36.0 * s) as i32);
        let sc = screen();
        let out = RECT {
            left: (r.left - px).max(sc.left),
            top: (r.top - pt).max(sc.top),
            right: (r.right + px).min(sc.right),
            bottom: (r.bottom + pb).min(sc.bottom),
        };
        (out.right > out.left && out.bottom > out.top).then_some(out)
    }
}
fn shield_up(id: isize) -> bool {
    let Some(r) = expected_rect(hw(id)) else { return false };
    let (sh, need_hide) = {
        let mut st = SHIELD.lock().unwrap();
        if st.hwnd == 0 { return false; }
        if st.target == id && st.visible && st.until.is_some() && st.rect == r {
            st.until = Some(Instant::now() + SHIELD_WAIT);
            return true;
        }
        (st.hwnd, st.visible)
    };
    if need_hide {
        if !send_shield(sh, WM_SHIELD_HIDE, true, 100, 0, 0) { return false; }
        unsafe { let _ = DwmFlush(); }
    }
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let hbmp = unsafe {
        let sdc = GetDC(None);
        if sdc.0.is_null() { return false; }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let bmp = CreateDIBSection(Some(sdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0);
        let Ok(bmp) = bmp else { ReleaseDC(None, sdc); return false; };
        let mdc = CreateCompatibleDC(Some(sdc));
        if mdc.0.is_null() {
            let _ = DeleteObject(bmp.into());
            ReleaseDC(None, sdc);
            return false;
        }
        let old = SelectObject(mdc, bmp.into());
        let ok = BitBlt(mdc, 0, 0, w, h, Some(sdc), r.left, r.top, SRCCOPY).is_ok();
        let _ = GdiFlush();
        SelectObject(mdc, old);
        let _ = DeleteDC(mdc);
        ReleaseDC(None, sdc);
        if !ok { let _ = DeleteObject(bmp.into()); return false; }
        bmp.0 as isize
    };
    let my_gen = {
        let mut st = SHIELD.lock().unwrap();
        st.gen = st.gen.wrapping_add(1);
        let g = st.gen;
        if let Some((_, old, _)) = st.pending.replace((g, hbmp, r)) {
            unsafe { let _ = DeleteObject(HGDIOBJ(old as _)); }
        }
        st.target = id;
        st.rect = r;
        st.until = Some(Instant::now() + SHIELD_WAIT);
        g
    };
    let sent = send_shield(sh, WM_SHIELD_SHOW, true, 150, 0, 0);
    let mut need_hide = false;
    let ok = {
        let mut st = SHIELD.lock().unwrap();
        if sent && st.gen == my_gen && st.shown_gen == my_gen && st.target == id && st.visible {
            true
        } else {
            if st.pending.as_ref().is_some_and(|p| p.0 == my_gen) {
                if let Some((_, old, _)) = st.pending.take() {
                    unsafe { let _ = DeleteObject(HGDIOBJ(old as _)); }
                }
            }
            if st.gen == my_gen {
                st.gen = st.gen.wrapping_add(1);
                st.target = 0;
                st.until = None;
            }
            need_hide = st.visible && st.shown_gen == my_gen;
            false
        }
    };
    if !ok {
        if need_hide { send_shield(sh, WM_SHIELD_HIDE, false, 100, my_gen as usize, 1); }
        return false;
    }
    unsafe { let _ = DwmFlush(); }
    let tid = EYE_TID.load(Ordering::Relaxed);
    if tid != 0 { unsafe { let _ = PostThreadMessageW(tid, EYE_TICK, WPARAM(0), LPARAM(0)); } }
    true
}
unsafe extern "system" fn shield_proc(sh: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_SHIELD_SHOW => {
            let item = {
                let mut st = SHIELD.lock().unwrap();
                match st.pending.take() {
                    Some((pg, hbmp, r)) if pg == st.gen => Some((pg, hbmp, r)),
                    Some((_, hbmp, _)) => {
                        let _ = DeleteObject(HGDIOBJ(hbmp as _));
                        None
                    }
                    None => None,
                }
            };
            if let Some((pg, hbmp, r)) = item {
                let sdc = GetDC(None);
                let mdc = CreateCompatibleDC(Some(sdc));
                let mut ok = false;
                if !sdc.0.is_null() && !mdc.0.is_null() {
                    let old = SelectObject(mdc, HGDIOBJ(hbmp as _));
                    let (pt_dst, sz, pt_src) = (POINT { x: r.left, y: r.top }, SIZE { cx: r.right - r.left, cy: r.bottom - r.top }, POINT { x: 0, y: 0 });
                    let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: 0 };
                    let ulw = UpdateLayeredWindow(sh, Some(sdc), Some(&pt_dst), Some(&sz), Some(mdc), Some(&pt_src), COLORREF(0), Some(&blend), ULW_ALPHA).is_ok();
                    SelectObject(mdc, old);
                    if ulw {
                        ok = SetWindowPos(sh, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW).is_ok();
                    }
                }
                if !mdc.0.is_null() { let _ = DeleteDC(mdc); }
                if !sdc.0.is_null() { ReleaseDC(None, sdc); }
                let _ = DeleteObject(HGDIOBJ(hbmp as _));
                if ok {
                    let mut st = SHIELD.lock().unwrap();
                    if st.gen == pg {
                        st.shown_gen = pg;
                        st.visible = true;
                    } else {
                        drop(st);
                        let _ = ShowWindow(sh, SW_HIDE);
                    }
                }
            }
            LRESULT(0)
        }
        WM_SHIELD_HIDE => {
            let hide = {
                let mut st = SHIELD.lock().unwrap();
                if lp.0 != 0 && st.shown_gen != wp.0 as u64 {
                    false
                } else {
                    st.visible = false;
                    true
                }
            };
            if hide { let _ = ShowWindow(sh, SW_HIDE); }
            LRESULT(0)
        }
        _ => DefWindowProcW(sh, msg, wp, lp),
    }
}

pub fn arm(on: bool) {
    let t = EYE_TID.load(Ordering::Relaxed);
    // 界面每秒来一次：有提前藏好的窗口时顺便叫眼线程核对一遍
    if t != 0 && PREP.lock().unwrap().iter().any(|x| x.2) { unsafe { let _ = PostThreadMessageW(t, EYE_SWEEP, WPARAM(0), LPARAM(0)); } }
    if ARMED.swap(on, Ordering::SeqCst) == on { return; }
    mouse_look();
    // 能不能做动画变了：要不要听鼠标也跟着变
    if t != 0 { unsafe { let _ = PostThreadMessageW(t, EYE_LOOK, WPARAM(0), LPARAM(0)); } }
}
/// 刚点过托盘右键：随后出现的窗口多半是菜单
pub fn hush() { HUSH.store(unsafe { GetTickCount64() } + 1500, Ordering::Relaxed); }
/// 眼线程的编号，以及叫它挂上、摘下系统事件钩子的消息（钩子只能由挂它的线程摘）
static EYE_TID: AtomicU32 = AtomicU32::new(0);
const EYE_ON: u32 = WM_APP + 1;
const EYE_OFF: u32 = WM_APP + 2;
const EYE_LOOK: u32 = WM_APP + 3;
const EYE_SWEEP: u32 = WM_APP + 4;
const EYE_TICK: u32 = WM_APP + 5;
const WM_SHIELD_SHOW: u32 = WM_APP + 6;
const WM_SHIELD_HIDE: u32 = WM_APP + 7;
const EYE_HOVER: u32 = WM_APP + 8;
/// 上次把鼠标位置告诉眼线程的时间
static MOVED: AtomicU32 = AtomicU32::new(0);
/// 兜底监听标题栏右上角左键按下：部分自绘标题栏框架（如 GPUI）会吞掉 WM_NCLBUTTONDOWN 而不调 SetCapture，
/// 收不到 EVENT_SYSTEM_CAPTURESTART。回调内不做锁、SendMessage 或耗时操作，只异步投递 NOTE_PRESS。
unsafe extern "system" fn mouse_ll(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // 鼠标在动：每隔几十毫秒把位置告诉眼线程，停到标题栏按钮上就提前取画面，手再快也赶得上。
    // 这里只读两个数、发一条消息，不能拖慢鼠标
    if code >= 0 && wp.0 == WM_MOUSEMOVE as usize && lp.0 != 0 && HOVER.load(Ordering::Relaxed) && ARMED.load(Ordering::Relaxed) {
        let m = &*(lp.0 as *const MSLLHOOKSTRUCT);
        if m.time.wrapping_sub(MOVED.load(Ordering::Relaxed)) >= 40 {
            MOVED.store(m.time, Ordering::Relaxed);
            let t = EYE_TID.load(Ordering::Relaxed);
            if t != 0 { let _ = PostThreadMessageW(t, EYE_HOVER, WPARAM(m.pt.x as u32 as usize), LPARAM(m.pt.y as isize)); }
        }
    }
    if code >= 0 && wp.0 == WM_LBUTTONDOWN as usize && ARMED.load(Ordering::Relaxed) && lp.0 != 0 {
        let pt = (*(lp.0 as *const MSLLHOOKSTRUCT)).pt;
        let hit = WindowFromPoint(pt);
        if !hit.0.is_null() {
            let root = GetAncestor(hit, GA_ROOT);
            if !root.0.is_null() && crate::taskbar::pid_of(root) != std::process::id() && !menuish(root) && on_buttons_at(root, pt) {
                let ui = EYE.load(Ordering::Relaxed);
                if ui != 0 {
                    let _ = PostMessageW(Some(HWND(ui as _)), crate::WM_NOTE, WPARAM(crate::NOTE_PRESS), LPARAM(root.0 as isize));
                }
            }
        }
    }
    CallNextHookEx(None, code, wp, lp)
}
/// 低级鼠标钩子单独用一个线程：全系统的鼠标移动都要等它返回，不能和会等别的窗口回话的眼线程放在一起
static MOUSE_TID: AtomicU32 = AtomicU32::new(0);
/// 鼠标停到标题栏按钮上时提前取画面。Windows 10 上取画面要让窗口自己重画一遍，只是路过就不打扰它
static HOVER: AtomicBool = AtomicBool::new(false);
/// 鼠标现在停在哪：停在别人窗口的最小化 / 关闭按钮一带就叫动画线程预热
unsafe fn hover(p: POINT) {
    thread_local! { static LAST: Cell<(isize, u32)> = const { Cell::new((0, 0)) }; }
    if !ARMED.load(Ordering::Relaxed) { return; }
    let hit = WindowFromPoint(p);
    if hit.0.is_null() { return; }
    let root = GetAncestor(hit, GA_ROOT);
    if root.0.is_null() || crate::taskbar::pid_of(root) == std::process::id() || menuish(root) || !on_buttons_at(root, p) { return; }
    // 还停在同一个窗口上：隔一会儿续一次，画面不至于过期
    let (id, now) = (root.0 as isize, GetTickCount());
    if LAST.get().0 == id && now.wrapping_sub(LAST.get().1) < 400 { return; }
    LAST.set((id, now));
    let _ = send(Cmd::Warm(id));
}
fn mouse_look() {
    let t = MOUSE_TID.load(Ordering::SeqCst);
    if t != 0 { unsafe { let _ = PostThreadMessageW(t, EYE_LOOK, WPARAM(0), LPARAM(0)); } }
}
fn mouse_watch() {
    #[cfg(feature = "shot")]
    if crate::shot::real().is_none() { return; }
    let _ = std::thread::Builder::new().name("mouse".into()).stack_size(128 * 1024).spawn(|| unsafe {
        let mut m = MSG::default();
        // 先有消息队列，别人才能发消息过来
        let _ = PeekMessageW(&mut m, None, WM_USER, WM_USER, PM_NOREMOVE);
        MOUSE_TID.store(windows::Win32::System::Threading::GetCurrentThreadId(), Ordering::SeqCst);
        HOVER.store(!crate::sys::win10(), Ordering::Relaxed);
        let mut hook: Option<HHOOK> = None;
        loop {
            let on = ARMED.load(Ordering::SeqCst);
            if on && hook.is_none() {
                hook = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_ll), None, 0).ok();
            } else if !on {
                if let Some(k) = hook.take() { let _ = UnhookWindowsHookEx(k); }
            }
            if !GetMessageW(&mut m, None, 0, 0).as_bool() { break; }
        }
        if let Some(k) = hook { let _ = UnhookWindowsHookEx(k); }
    });
}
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
    mouse_watch();
    let _ = std::thread::Builder::new().name("eye".into()).stack_size(256 * 1024).spawn(|| unsafe {
        let _ = windows::Win32::System::Threading::SetThreadPriority(windows::Win32::System::Threading::GetCurrentThread(), windows::Win32::System::Threading::THREAD_PRIORITY_HIGHEST);
        let _ = RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(shield_proc), lpszClassName: SHIELD_CLASS, ..Default::default() });
        if let Ok(sh) = CreateWindowExW(WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST, SHIELD_CLASS, PCWSTR::null(), WS_POPUP, 0, 0, 0, 0, None, None, None, None) {
            let on = BOOL::from(true);
            let _ = DwmSetWindowAttribute(sh, DWMWA_TRANSITIONS_FORCEDISABLED, &on as *const _ as _, 4);
            SHIELD.lock().unwrap().hwnd = sh.0 as isize;
        }
        // 「揭开遮罩」单独挂一个：两段之间隔着位置变化等极频繁的事件，不能连成一段
        type Hook = unsafe extern "system" fn(HWINEVENTHOOK, u32, HWND, i32, i32, u32, u32);
        let watch = || {
            let v: [(u32, u32, Hook); 6] = [
                (EVENT_OBJECT_CREATE, EVENT_OBJECT_HIDE, born),
                (EVENT_OBJECT_UNCLOAKED, EVENT_OBJECT_UNCLOAKED, born),
                (EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZEEND, born),
                (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, front),
                (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZESTART, shrunk),
                (EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZEEND, moved),
            ];
            v.map(|(a, b, f)| SetWinEventHook(a, b, None, Some(f), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS))
        };
        let mut hook = watch();
        // 只用来收原始鼠标输入、从不显示的窗口
        SINK.store(CreateWindowExW(Default::default(), crate::GLASS_CLASS, PCWSTR::null(), WS_POPUP, 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None).unwrap_or_default().0 as isize, Ordering::Relaxed);
        let mut m = MSG::default();
        // 先让消息队列建好，再公布线程号
        let _ = PeekMessageW(&mut m, None, WM_USER, WM_USER, PM_NOREMOVE);
        EYE_TID.store(windows::Win32::System::Threading::GetCurrentThreadId(), Ordering::Relaxed);
        tune(GetForegroundWindow());
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            if m.hwnd.0.is_null() && m.message == EYE_ON {
                if hook[0].0.is_null() { hook = watch(); }
                tune(GetForegroundWindow());
            } else if m.hwnd.0.is_null() && m.message == EYE_LOOK {
                tune(GetForegroundWindow());
            } else if m.hwnd.0.is_null() && m.message == EYE_TICK {
                tick();
            } else if m.hwnd.0.is_null() && m.message == EYE_SWEEP {
                sweep();
            } else if m.hwnd.0.is_null() && m.message == EYE_HOVER {
                hover(POINT { x: m.wParam.0 as u32 as i32, y: m.lParam.0 as i32 });
            } else if m.message == WM_INPUT {
                click(HRAWINPUT(m.lParam.0 as _));
                DispatchMessageW(&m);
            } else if m.hwnd.0.is_null() && m.message == EYE_OFF {
                listen(false);
                keys(false);
                for k in hook.iter_mut().filter(|k| !k.0.is_null()) { let _ = windows::Win32::UI::Accessibility::UnhookWinEvent(*k); *k = HWINEVENTHOOK::default(); }
                shield_down(0, false);
                // 不再收得到「显示了」「销毁了」：正照看着的窗口全部恢复原样
                let v = std::mem::take(&mut *PREP.lock().unwrap());
                for (id, _, _, faded) in v { release_or_defer(id, faded); }
            } else if m.message == WM_TIMER {
                let mut v = HELD.lock().unwrap();
                // 只看一次时间：分两次看，刚好在中间到期的会既不保留也不恢复
                let now = Instant::now();
                let due = |x: &(isize, Instant, bool)| now.saturating_duration_since(x.1) > HOLD;
                let old: Vec<(isize, Instant, bool)> = v.iter().filter(|x| due(x)).copied().collect();
                v.retain(|x| !due(x));
                let mut keep = Vec::new();
                drop(v);
                for (h, t, faded) in old {
                    shield_down(h, false);
                    if !faded || !IsWindow(Some(hw(h))).as_bool() || awake(hw(h), 5) {
                        if faded { fade(hw(h), false); }
                        quiet(hw(h), false);
                    } else {
                        keep.push((h, t, faded));
                    }
                }
                let idle = {
                    let mut v = HELD.lock().unwrap();
                    v.extend(keep);
                    v.is_empty()
                };
                let sh_left = shield_tick();
                let (waiting, slow, stood) = (early(), patient(), usher());
                if !waiting && !slow && !stood && !sh_left && idle { let _ = KillTimer(None, m.wParam.0); TICK.store(0, Ordering::Relaxed); }
            } else { DispatchMessageW(&m); }
        }
    });
}
static TICK: AtomicUsize = AtomicUsize::new(0);
/// 眼线程的定时器：只在有窗口要照看时开着
fn tick() { if TICK.load(Ordering::Relaxed) == 0 { TICK.store(unsafe { SetTimer(None, 0, 10, None) }, Ordering::Relaxed); } }
/// 在眼线程上立即恢复窗口原样；若它暂未响应且被淡出过，交给 HELD 定时器稍后重试
fn release_or_defer(id: isize, faded: bool) {
    let h = hw(id);
    if !faded || !unsafe { IsWindow(Some(h)) }.as_bool() || awake(h, 5) {
        if faded { fade(h, false); }
        quiet(h, false);
        return;
    }
    {
        let mut v = HELD.lock().unwrap();
        match v.iter_mut().find(|x| x.0 == id) {
            Some(x) => x.2 = true,
            None => v.push((id, Instant::now(), true)),
        }
    }
    tick();
}
/// 窗口处于「未显示」或「已最小化」状态时，点击托盘图标还原前都可以提前隐藏并接管展开动效
fn can_prep(visible: bool, iconic: bool) -> bool { !visible || iconic }
/// 用户即将左键点击托盘图标：在把点击交给对方程序之前，先把它仍在 PREP 里的（或 DeskGlaze 启动前就已藏在托盘 / 最小化的）
/// 主窗口提前藏好，避免重新 ShowWindow / SW_RESTORE 时先闪一帧或漏掉打开动画。返回是否预藏了窗口。
pub fn prep_hwnd(owner: isize) -> bool {
    if !ARMED.load(Ordering::Relaxed) || visible_main(owner).is_some() { return false; }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hw(owner), Some(&mut pid)); }
    if pid == 0 { return false; }
    prep_pid(pid)
}
fn exe_matches(proc_path: &str, want: &str) -> bool {
    if proc_path.eq_ignore_ascii_case(want) { return true; }
    !want.contains(['\\', '/']) && std::path::Path::new(proc_path).file_name().and_then(|s| s.to_str()).is_some_and(|n| n.eq_ignore_ascii_case(want))
}
/// 可能是应用主窗口的预备候选：排除不可调大小、置顶、工具窗口及无标题的内部隐藏辅助窗口（如 Chromium 的 Chrome_WidgetWin_0），
/// 避免给不会显示出来的辅助窗口误挂 DeskGlaze.Shield 遮住真实主窗口。
unsafe fn prep_candidate(h: HWND) -> bool {
    can_prep(IsWindowVisible(h).as_bool(), IsIconic(h).as_bool())
        && maybe_main(h)
        && (GetWindowLongW(h, GWL_STYLE) as u32 & WS_THICKFRAME.0 != 0)
        && !menuish(h)
        && style(h) as u32 & WS_EX_TOPMOST.0 == 0
        && GetWindowTextLengthW(h) > 0
}
/// 用户点击 Dock / 菜单启动某个程序：若该程序已有进程在运行且主窗口藏在托盘或最小化，
/// 提前遮罩/隐藏它，避免单实例唤醒时走 LateVeil 而偶发闪一帧完整界面。
pub fn prep_exe(exe: &str) -> bool {
    if !ARMED.load(Ordering::Relaxed) || exe.is_empty() { return false; }
    let mut seen: Vec<u32> = Vec::new();
    let mut pids: Vec<u32> = Vec::new();
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        let (want, seen, pids) = &mut *(lp.0 as *mut (&str, Vec<u32>, Vec<u32>));
        if prep_candidate(h) {
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, Some(&mut pid));
            if pid != 0 && !seen.contains(&pid) {
                seen.push(pid);
                if tasks::exe_of(pid).is_some_and(|p| exe_matches(&p, want)) {
                    pids.push(pid);
                }
            }
        }
        true.into()
    }
    let mut ctx = (exe, std::mem::take(&mut seen), std::mem::take(&mut pids));
    unsafe { let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut _ as isize)); }
    let pids = ctx.2;
    let mut touched = false;
    for pid in pids { touched |= prep_pid(pid); }
    touched
}
fn prep_pid(pid: u32) -> bool {
    let mut targets: Vec<isize> = Vec::new();
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        let (pid, out) = &mut *(lp.0 as *mut (u32, Vec<isize>));
        let mut wpid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut wpid));
        if wpid == *pid && prep_candidate(h) {
            out.push(h.0 as isize);
        }
        true.into()
    }
    let mut ctx = (pid, std::mem::take(&mut targets));
    unsafe { let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut _ as isize)); }
    let targets = ctx.1;
    let mut touched = false;
    for id in targets {
        let h = hw(id);
        let already_faded = PREP.lock().unwrap().iter().find(|x| x.0 == id).is_some_and(|x| x.3);
        // 有画面在飞时拍背景遮罩会把它们拍进去：藏得住的窗口就只藏、不铺遮罩
        let shielded = if needs_shield(h) && (FLYING.load(Ordering::Relaxed) == 0 || stripper(h) || layered(h)) { shield_up(id) } else { false };
        let is_strip = stripper(h);
        let mut faded = already_faded && veiled(h);
        if shielded || faded {
            let _ = quiet(h, true);
        }
        if !faded && !is_strip && !layered(h) && awake(h, 60) {
            let _ = quiet(h, true);
            faded = fade(h, true);
        }
        let ok = shielded || faded;
        if ok {
            let mut v = PREP.lock().unwrap();
            match v.iter_mut().find(|x| x.0 == id) {
                Some(x) => { x.1 = Instant::now(); x.2 = true; x.3 = faded; }
                None => v.push((id, Instant::now(), true, faded)),
            }
            touched = true;
        }
    }
    if touched {
        let tid = EYE_TID.load(Ordering::Relaxed);
        if tid != 0 { unsafe { let _ = PostThreadMessageW(tid, EYE_TICK, WPARAM(0), LPARAM(0)); } }
    }
    touched
}
/// 对方线程此刻能马上处理消息
fn awake(h: HWND, ms: u32) -> bool { unsafe { SendMessageTimeoutW(h, WM_NULL, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG | SMTO_BLOCK, ms, None).0 != 0 } }
/// 趁窗口还没显示、应用又恰好在处理消息，提前藏好；返回还有没有要等的
fn early() -> bool {
    // 没等到「销毁了」的通知就消失的窗口不再留着
    let v = { let mut v = PREP.lock().unwrap(); v.retain(|x| unsafe { IsWindow(Some(hw(x.0))) }.as_bool()); v.clone() };
    let mut left = false;
    for (id, t, done, _faded) in v {
        let h = hw(id);
        let iconic = unsafe { IsIconic(h) }.as_bool();
        // 已经藏好的一直留到它露面：收在托盘里的应用（ChatGPT、飞书）隔多久再打开都接得住。
        // 万一漏掉了「显示了」的通知，由 sweep() 兜底放出来
        if !can_prep(shown(h), iconic) || done { continue; }
        // 系统的收起动画还在播，等它播完再藏
        if Instant::now() < t { left = true; continue; }
        if t.elapsed() > WAIT {
            // 最小化的窗口一直没能藏住（自带透明效果、应用没响应）：放手，还原时照旧由系统来播
            if iconic {
                PREP.lock().unwrap().retain(|x| x.0 != id);
                quiet(h, false);
                let mut d = DULL.lock().unwrap();
                if !d.contains(&id) { d.push(id); }
            }
            continue;
        }
        left = true;
        if done || stripper(h) || !maybe_main(h) || menuish(h) || layered(h) || !awake(h, 4) || unsafe { !can_prep(shown(h), IsIconic(h).as_bool()) } { continue; }
        if fade(h, true) {
            let mut v = PREP.lock().unwrap();
            match v.iter_mut().find(|x| x.0 == id) { Some(x) => { x.2 = true; x.3 = true; }, None => { drop(v); fade(h, false); } }
        }
    }
    left
}
/// 兜底：提前藏好的窗口已经露面，却连续两次（约两秒）都没人接手，说明漏掉了通知，立即恢复原样
fn sweep() {
    static SEEN: Mutex<Vec<isize>> = Mutex::new(Vec::new());
    let now: Vec<(isize, bool)> = PREP.lock().unwrap().iter().filter(|x| x.2 && shown(hw(x.0)) && !unsafe { IsIconic(hw(x.0)) }.as_bool()).map(|x| (x.0, x.3)).collect();
    let mut seen = SEEN.lock().unwrap();
    for (id, faded) in &now {
        if seen.contains(id) {
            PREP.lock().unwrap().retain(|x| x.0 != *id);
            shield_down(*id, false);
            release_or_defer(*id, *faded);
            miss("打开", hw(*id), "没收到窗口显示的通知，已恢复原样");
        }
    }
    *seen = now.into_iter().map(|x| x.0).collect();
}
/// 可能是应用主窗口：顶层、有标题栏、没有所有者
fn maybe_main(h: HWND) -> bool {
    let st = unsafe { GetWindowLongW(h, GWL_STYLE) } as u32;
    st & WS_CHILD.0 == 0 && st & WS_CAPTION.0 == WS_CAPTION.0 && style(h) as u32 & WS_EX_TOOLWINDOW.0 == 0 && unsafe { GetWindow(h, GW_OWNER) }.unwrap_or_default().0.is_null()
}
/// 刚创建、样式还没补齐的主窗口：ChatGPT 创建时没有标题栏样式，快显示时才加上。
/// 只认画面由显卡直接合成的；露面时判断不是主窗口就原样放开
fn soon_main(h: HWND) -> bool {
    let (st, ex) = (unsafe { GetWindowLongW(h, GWL_STYLE) } as u32, style(h) as u32);
    st & (WS_CHILD.0 | WS_POPUP.0) == 0 && st & WS_SYSMENU.0 != 0 && ex & WS_EX_NOREDIRECTIONBITMAP.0 != 0 && ex & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) == 0 && unsafe { GetWindow(h, GW_OWNER) }.unwrap_or_default().0.is_null()
}
/// 真的出现在屏幕上了。系统设置这类应用的窗口先「显示」却被系统遮着，过几十毫秒才揭开，遮着时不算
fn shown(h: HWND) -> bool { unsafe { IsWindowVisible(h) }.as_bool() && tasks::cloaked(h) == 0 }
unsafe extern "system" fn born(_: HWINEVENTHOOK, ev: u32, h: HWND, obj: i32, child: i32, _: u32, at: u32) {
    if obj != 0 || child != 0 || h.0.is_null() { return; }
    let id = h.0 as isize;
    if ev != EVENT_OBJECT_SHOW && ev != EVENT_OBJECT_UNCLOAKED && ev != EVENT_SYSTEM_MINIMIZEEND {
        if ev == EVENT_OBJECT_DESTROY {
            STRIP.lock().unwrap().retain(|x| *x != id);
            PREP.lock().unwrap().retain(|x| x.0 != id);
            FRESH.lock().unwrap().retain(|x| *x != id);
            DULL.lock().unwrap().retain(|x| *x != id);
            shield_down(id, false);
            return;
        }
        // 藏起来过的不再算新窗口：再露面时画面是现成的
        if ev == EVENT_OBJECT_HIDE {
            FRESH.lock().unwrap().retain(|x| *x != id);
            // 收进托盘：不再预先关着，再露面时按新窗口处理
            if calmed(h) { CALMED.lock().unwrap().0.retain(|x| x.0 != id); calm(h, false); }
        }
        // 刚创建或刚隐藏。已经在显示的来不及了
        if ARMED.load(Ordering::Relaxed) && !shown(h) && (maybe_main(h) || ev == EVENT_OBJECT_CREATE && soon_main(h)) && style(h) as u32 & WS_EX_TOPMOST.0 == 0 && quiet(h, true) {
            if ev == EVENT_OBJECT_CREATE { let mut f = FRESH.lock().unwrap(); f.retain(|x| *x != id && IsWindow(Some(hw(*x))).as_bool()); f.push(id); }
            let faded = veiled(h);
            let done = faded || shield_active(id);
            let mut v = PREP.lock().unwrap();
            v.retain(|x| x.0 != id);
            v.push((id, Instant::now(), done, faded));
            tick();
            // 处理的空当里它已经显示了：系统动画可能已开始
            if shown(h) && ev == EVENT_OBJECT_CREATE { v.retain(|x| x.0 != id); drop(v); quiet(h, false); }
        }
        return;
    }
    // 显示了却还遮着：留着，等揭开时再接手。没显示就揭开的不管
    if ev == EVENT_OBJECT_SHOW && tasks::cloaked(h) != 0 || ev == EVENT_OBJECT_UNCLOAKED && !IsWindowVisible(h).as_bool() { return; }
    // 「即将还原」的通知可能比窗口真正还原早到一点：我们藏着的窗口等它一下，否则会被当成没露面而放掉
    if ev == EVENT_SYSTEM_MINIMIZEEND && prepped(h) {
        let t = Instant::now();
        while IsIconic(h).as_bool() && t.elapsed() < Duration::from_millis(60) { std::thread::sleep(Duration::from_millis(1)); }
    }
    let Some((since, done, faded)) = ({ let mut v = PREP.lock().unwrap(); v.iter().position(|x| x.0 == id).map(|i| { let x = v.remove(i); (x.1, x.2, x.3) }) }) else { return };
    // 遮了很久才揭开：多半是从别的虚拟桌面切回来，不是刚打开
    if ev == EVENT_OBJECT_UNCLOAKED && since.elapsed() > WAIT {
        shield_down(id, false);
        release_or_defer(id, faded);
        return;
    }
    let fresh = { let mut f = FRESH.lock().unwrap(); let n = f.len(); f.retain(|x| *x != id); f.len() < n };
    if hold(h, at, done, faded, fresh) { return; }
    shield_down(id, false);
    release_or_defer(id, faded);
}

// ---------- 系统代管标题栏的应用 ----------
// 系统设置、计算器这类应用（UWP）的标题栏按钮由系统代画：按下去时没有「开始捕获鼠标」的通知，
// 松手十几毫秒后窗口就被遮住，那时再取画面已经来不及。所以只在这类窗口位于前台时直接听鼠标按键。
// 听的是原始输入而不是钩子：系统不等我们处理，不会拖慢任何人的鼠标

static SINK: AtomicIsize = AtomicIsize::new(0);
static EARS: AtomicBool = AtomicBool::new(false);
fn framed(h: HWND) -> bool { tasks::class_of(h) == "ApplicationFrameWindow" }
/// 开始 / 停止听鼠标；只在眼线程上调用
fn listen(on: bool) {
    let sink = HWND(SINK.load(Ordering::Relaxed) as _);
    if sink.0.is_null() || EARS.load(Ordering::Relaxed) == on { return; }
    // 1, 2 = 通用桌面设备里的鼠标
    let d = RAWINPUTDEVICE { usUsagePage: 1, usUsage: 2, dwFlags: if on { RIDEV_INPUTSINK } else { RIDEV_REMOVE }, hwndTarget: if on { sink } else { HWND::default() } };
    if unsafe { RegisterRawInputDevices(&[d], size_of::<RAWINPUTDEVICE>() as u32) }.is_ok() { EARS.store(on, Ordering::Relaxed); }
}
/// 前台换了窗口，或者能不能做动画变了：只在做得了动画、前台又是这类窗口时听
fn tune(h: HWND) { keys(ARMED.load(Ordering::Relaxed)); listen(ARMED.load(Ordering::Relaxed) && !h.0.is_null() && framed(h)); }
/// 刚用 Alt+F4 关的窗口
static KEYED: AtomicIsize = AtomicIsize::new(0);
/// 开始 / 停止听键盘，只为认出 Alt+F4；只在眼线程上调用。同样是原始输入，不会拖慢打字，别的键看都不看
fn keys(on: bool) {
    static ON: AtomicBool = AtomicBool::new(false);
    let sink = HWND(SINK.load(Ordering::Relaxed) as _);
    // 自检时不听主人的键盘
    if cfg!(feature = "shot") || sink.0.is_null() || ON.load(Ordering::Relaxed) == on { return; }
    // 1, 6 = 通用桌面设备里的键盘
    let d = RAWINPUTDEVICE { usUsagePage: 1, usUsage: 6, dwFlags: if on { RIDEV_INPUTSINK } else { RIDEV_REMOVE }, hwndTarget: if on { sink } else { HWND::default() } };
    if unsafe { RegisterRawInputDevices(&[d], size_of::<RAWINPUTDEVICE>() as u32) }.is_ok() { ON.store(on, Ordering::Relaxed); }
}
/// 按下 Alt：前台窗口可能马上被 Alt+F4 关掉，也可能要切换窗口，先预热。接着按下 F4：等它消失
unsafe fn typed(key: u16) {
    if !ARMED.load(Ordering::Relaxed) || !matches!(VIRTUAL_KEY(key), VK_MENU | VK_F4) { return; }
    if key == VK_F4.0 && GetAsyncKeyState(VK_MENU.0 as i32) >= 0 { return; }
    let h = GetForegroundWindow();
    if h.0.is_null() || crate::taskbar::pid_of(h) == std::process::id() || !main_like(h) { return; }
    let id = h.0 as isize;
    if key == VK_F4.0 { KEYED.store(id, Ordering::Relaxed); press(h); return; }
    // 按住时系统会不停重复
    thread_local! { static LAST: Cell<(isize, u32)> = const { Cell::new((0, 0)) }; }
    let now = GetTickCount();
    if LAST.get().0 == id && now.wrapping_sub(LAST.get().1) < 400 { return; }
    LAST.set((id, now));
    let _ = send(Cmd::Warm(id));
}
// ---------- 不经过我们的最小化 ----------
// Win+D、Win+↓、应用自己收起：收到通知时窗口已经没了，系统动画也已开始。
// 所以平时就关掉看得见的窗口的系统过渡（打上标记，退出、关掉神奇效果、异常退出后都会还原），
// 收到通知的瞬间在原处顶上一个替身：自己的空窗口，里面是系统保留的那个窗口最后的画面（DWM 缩略图）。
// 动画线程从替身取得画面后接着播。

/// 预先关掉了系统过渡的标记
const CALM: PCWSTR = w!("DeskGlaze.Calm");
fn calmed(h: HWND) -> bool { (unsafe { !GetPropW(h, CALM).0.is_null() }) || HIGH_CALM.lock().unwrap().contains(&(h.0 as isize)) }
fn calm(h: HWND, on: bool) -> bool {
    unsafe {
        if on {
            // 先打标记再关，中途退出也找得回来
            if SetPropW(h, CALM, Some(HANDLE(1 as _))).is_err() {
                if !quiet(h, true) { return false; }
                let mut v = HIGH_CALM.lock().unwrap();
                v.retain(|x| *x != h.0 as isize && IsWindow(Some(hw(*x))).as_bool());
                v.push(h.0 as isize);
                return true;
            }
            if quiet(h, true) { return true; }
        }
        let _ = RemovePropW(h, CALM);
        HIGH_CALM.lock().unwrap().retain(|x| *x != h.0 as isize);
        if !on || !is_faded(h) { quiet(h, false); }
    }
    false
}
/// 正照看着的窗口和它们最后的位置；第二项：上一次见到、下一次就接手的
static CALMED: Mutex<(Vec<(isize, Box4)>, Vec<isize>)> = Mutex::new((Vec::new(), Vec::new()));
/// 界面每秒来一次：这些窗口可以接手。已最小化的放开，这样 Alt+Tab 还原时系统动画照旧
pub fn tend(wins: &[isize]) {
    // 自检时不碰主人正在用的窗口
    #[cfg(feature = "shot")]
    let wins = &wins.iter().copied().filter(|h| tasks::title_of(hw(*h)) == "DeskGlazeProbe" || Some(*h) == crate::shot::real()).collect::<Vec<_>>()[..];
    let mut c = CALMED.lock().unwrap();
    let (old, seen) = std::mem::take(&mut *c);
    let flying = |h: isize| STAND.lock().unwrap().iter().any(|s| s.win == h);
    // 刚最小化的多留一轮：一下收起很多窗口时，通知还排着队，这时放开就漏掉动画了
    static LEFT: Mutex<Vec<isize>> = Mutex::new(Vec::new());
    let mut left = LEFT.lock().unwrap();
    let before = std::mem::take(&mut *left);
    for (h, b) in old {
        let w = hw(h);
        if wins.contains(&h) && unsafe { IsIconic(w) }.as_bool() && !before.contains(&h) { left.push(h); c.0.push((h, b)); continue; }
        if wins.contains(&h) && there(w) { c.0.push((h, frame(w).unwrap_or(b))); } else if flying(h) { c.0.push((h, b)); } else {
            calm(w, false);
            // 最小化后由我们藏着、等着还原的：系统过渡接着关着
            if prepped(w) { quiet(w, true); }
        }
    }
    for h in wins {
        let w = hw(*h);
        if c.0.iter().any(|x| x.0 == *h) || !there(w) || loose(*h) { continue; }
        // 刚露面或刚还原的，等系统动画播完再接手
        if !seen.contains(h) { c.1.push(*h); continue; }
        if let Some(b) = frame(w) { if calm(w, true) { c.0.push((*h, b)); } }
    }
    drop(c);
    // 已经最小化、还没藏好的（我们启动前就收着的、收起时没赶上的）：补上
    if ARMED.load(Ordering::Relaxed) {
        for h in wins { if unsafe { IsIconic(hw(*h)) }.as_bool() { stow(hw(*h), false); } }
    }
    DULL.lock().unwrap().retain(|x| unsafe { IsIconic(hw(*x)) }.as_bool());
}
/// 我们自己展开完的窗口：系统的动画没有在播，马上就能照看，不必等界面巡检两轮。
/// 这样刚打开、刚还原就按 Win+D 或 Win+↓，收起时也是神奇效果
fn adopt(h: HWND) {
    let id = h.0 as isize;
    if !ARMED.load(Ordering::Relaxed) || !there(h) || loose(id) { return; }
    let mut c = CALMED.lock().unwrap();
    if c.0.iter().any(|x| x.0 == id) { return; }
    if let Some(b) = frame(h) { if calm(h, true) { c.0.push((id, b)); } }
}

// ---------- 不经过我们的还原 ----------
// Alt+Tab、再按一次 Win+D、任务视图、应用自己弹回来：收到通知时窗口已经露面，再藏就会闪。
// 所以窗口一最小化就趁它看不见先藏好（变透明、关掉系统过渡），之后不管从哪里还原，露面的都是我们的画面。
// 藏不住的（自带透明效果、权限更高、应用没响应）不碰，还原时照旧是系统的动画。

/// 试过、藏不住的最小化窗口：还原之前不再试
static DULL: Mutex<Vec<isize>> = Mutex::new(Vec::new());
fn prepped(h: HWND) -> bool { PREP.lock().unwrap().iter().any(|x| x.0 == h.0 as isize) }
/// 动画线程自己来还原这个窗口：不再等「显示了」的通知。返回它是不是已经藏好
fn unprep(h: HWND) -> Option<bool> {
    let mut v = PREP.lock().unwrap();
    v.iter().position(|x| x.0 == h.0 as isize).map(|i| v.remove(i).3)
}
/// 还原时做得了展开动画的窗口：和露面时 hold() 的要求一致，免得藏了又不做
fn restorable(h: HWND) -> bool {
    let st = unsafe { GetWindowLongW(h, GWL_STYLE) } as u32;
    st & WS_VISIBLE.0 != 0 && st & WS_THICKFRAME.0 != 0 && maybe_main(h) && !menuish(h) && style(h) as u32 & WS_EX_TOPMOST.0 == 0 && tasks::cloaked(h) == 0
}
/// 记下刚最小化的窗口，由眼线程趁应用有空时藏好。wait：系统的收起动画正在播，等它播完
fn stow(h: HWND, wait: bool) {
    let id = h.0 as isize;
    if !restorable(h) || layered(h) || stripper(h) || DULL.lock().unwrap().contains(&id) { return; }
    {
        let mut v = PREP.lock().unwrap();
        if v.iter().any(|x| x.0 == id) { return; }
        if !quiet(h, true) { return; }
        v.push((id, Instant::now() + Duration::from_millis(if wait { 350 } else { 0 }), false, false));
    }
    let t = EYE_TID.load(Ordering::Relaxed);
    if t != 0 { unsafe { let _ = PostThreadMessageW(t, EYE_TICK, WPARAM(0), LPARAM(0)); } }
}
/// 刚在标题栏上按过鼠标的窗口：可能要最大化、还原，先把系统动画还给它，过一会儿再接手
static LOOSE: Mutex<Vec<(isize, Instant)>> = Mutex::new(Vec::new());
const REST: Duration = Duration::from_millis(1500);
/// 在标题栏上按下了鼠标，而且不是最小化 / 关闭按钮
pub fn loosen(h: HWND) {
    if !calmed(h) { return; }
    let (mut p, mut r) = (POINT::default(), 0usize);
    let Some(f) = frame(h) else { return };
    unsafe {
        let _ = GetCursorPos(&mut p);
        let s = GetDpiForWindow(h).max(96) as f32 / 96.0;
        let (x, y) = (p.x as f32, p.y as f32);
        if x < f.l || x > f.r || y < f.t - 8.0 * s || y > f.t + 48.0 * s { return; }
        SendMessageTimeoutW(h, WM_NCHITTEST, WPARAM(0), LPARAM(((p.y as i16 as i32) << 16 | (p.x as u16 as i32)) as isize), SMTO_ABORTIFHUNG, 20, Some(&mut r));
        if keeps(r as u32, (f.r - x) / s) { return; }
    }
    release(h);
}
/// 按的是最小化、关闭按钮。自绘标题栏多半答「客户区」，看离右边多远：右边第二个是最大化
fn keeps(hit: u32, right: f32) -> bool {
    match hit { HTMINBUTTON | HTCLOSE => true, HTMAXBUTTON | HTCAPTION => false, _ => right < 46.0 || right > 92.0 && right < 150.0 }
}
fn release(h: HWND) {
    let id = h.0 as isize;
    { let mut v = LOOSE.lock().unwrap(); v.retain(|x| x.0 != id && x.1.elapsed() < REST); v.push((id, Instant::now())); }
    let mut c = CALMED.lock().unwrap();
    c.0.retain(|x| x.0 != id);
    c.1.retain(|x| *x != id);
    calm(h, false);
}
/// 还在最大化、还原，或者鼠标还按着
fn loose(h: isize) -> bool {
    let mut v = LOOSE.lock().unwrap();
    let Some(x) = v.iter_mut().find(|x| x.0 == h) else { return false };
    if held() { x.1 = Instant::now(); }
    x.1.elapsed() < REST
}
/// 记下移动、贴边之后的位置
fn note_box(h: HWND) { if there(h) { if let (Some(x), Some(b)) = (CALMED.lock().unwrap().0.iter_mut().find(|x| x.0 == h.0 as isize), frame(h)) { x.1 = b; } } }

/// 替身。动画线程用完打上 done，由眼线程（它的主人）销毁
struct Stand { win: isize, host: isize, thumb: isize, b: Box4, flat: bool, at: Instant, done: bool }
static STAND: Mutex<Vec<Stand>> = Mutex::new(Vec::new());
/// 动画线程没来得及接手时，替身最多留这么久
const STAY: Duration = Duration::from_millis(1500);
/// 一次最多几个替身，再多的直接消失
const CROWD: usize = 16;
/// 不做动画了，撤掉替身
pub fn leave(h: isize) {
    for s in STAND.lock().unwrap().iter_mut().filter(|s| s.win == h && !s.done) {
        s.done = true;
        // 先藏起来，不等眼线程下一次巡检：晚一两帧就会和我们的画面叠出重影
        unsafe { let _ = ShowWindowAsync(hw(s.host), SW_HIDE); }
    }
}
/// 撤掉用完、过时的；返回还有没有
fn usher() -> bool {
    let mut v = STAND.lock().unwrap();
    v.retain(|s| {
        if !s.done && s.at.elapsed() < STAY { return true; }
        unsafe { let _ = DwmUnregisterThumbnail(s.thumb); let _ = DestroyWindow(hw(s.host)); }
        false
    });
    !v.is_empty()
}
/// 动画线程已备好画面、正等着它消失的窗口，不需要替身
static CLAIM: Mutex<Option<(isize, Instant)>> = Mutex::new(None);
fn claim(h: Option<HWND>) { *CLAIM.lock().unwrap() = h.map(|h| (h.0 as isize, Instant::now())); }
/// 这次最小化是不是动画线程等着的那一次。是的话用掉这条记录：之后它再被收起（还原后马上 Win+↓）照常用替身
fn claimed(h: HWND) -> bool {
    let mut c = CLAIM.lock().unwrap();
    let mine = c.is_some_and(|c| c.0 == h.0 as isize && c.1.elapsed() < Duration::from_secs(6));
    if mine { *c = None; }
    mine
}
/// 系统留下的画面有多大，就用哪个大小对得上的位置：Win+方向键贴边后马上收起时，记着的位置可能还是旧的
fn pick_box(all: &[Box4], (w, h): (i32, i32)) -> Option<Box4> {
    let off = |b: &Box4| (b.w() - w as f32).abs().max((b.h() - h as f32).abs());
    all.iter().copied().filter(|b| off(b) < 40.0).min_by(|a, b| off(a).total_cmp(&off(b)))
}
/// 最小化的窗口原来可能在哪：记着的位置、最大化、普通大小。第二项：最小化前是不是最大化
fn places(h: HWND, last: Option<Box4>) -> (Vec<Box4>, bool) {
    let mut p = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    let mut m = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let _ = GetWindowPlacement(h, &mut p);
        let n = p.rcNormalPosition;
        let (x, y) = last.map_or(((n.left + n.right) / 2, (n.top + n.bottom) / 2), |b| (((b.l + b.r) / 2.0) as i32, ((b.t + b.b) / 2.0) as i32));
        let _ = GetMonitorInfoW(MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST), &mut m);
    }
    let (k, n) = (m.rcWork, p.rcNormalPosition);
    // 普通位置是按工作区算的；外圈有几像素看不见的边框，左右和下面各缩掉一点
    let (dx, dy, e) = ((k.left - m.rcMonitor.left) as f32, (k.top - m.rcMonitor.top) as f32, 7.0 * unsafe { GetDpiForWindow(h) }.max(96) as f32 / 96.0);
    let full = Box4 { l: k.left as f32, t: k.top as f32, r: k.right as f32, b: k.bottom as f32 };
    let free = Box4 { l: n.left as f32 + dx + e, t: n.top as f32 + dy, r: n.right as f32 + dx - e, b: n.bottom as f32 + dy - e };
    (last.into_iter().chain([full, free]).collect(), p.flags.contains(WPF_RESTORETOMAXIMIZED))
}
/// 最小化的窗口还原后会在哪；size 是系统留下的画面的大小
pub fn rest_box(h: HWND, last: Option<Box4>, size: (i32, i32)) -> Option<Box4> { pick_box(&places(h, last).0, size) }
/// 窗口开始最小化
unsafe extern "system" fn shrunk(_: HWINEVENTHOOK, _: u32, h: HWND, obj: i32, _: i32, _: u32, _: u32) {
    if obj != 0 || h.0.is_null() || !ARMED.load(Ordering::Relaxed) { return; }
    // 没预先关掉系统过渡的，系统的收起动画正在播
    let (mine, calm) = (claimed(h), calmed(h));
    stow(h, !calm);
    if !calm || mine { return; }
    let id = h.0 as isize;
    if { let v = STAND.lock().unwrap(); v.len() >= CROWD || v.iter().any(|s| s.win == id && !s.done) } { return; }
    let Some(last) = CALMED.lock().unwrap().0.iter().find(|x| x.0 == id).map(|x| x.1) else { return };
    let (near, flat) = places(h, Some(last));
    let ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED | WS_EX_TOPMOST;
    let Ok(host) = CreateWindowExW(ex, crate::GLASS_CLASS, PCWSTR::null(), WS_POPUP, last.l as i32, last.t as i32, last.w() as i32, last.h() as i32, None, None, None, None) else { return };
    let show = || -> Result<(isize, Box4)> {
        quiet(host, true);
        SetLayeredWindowAttributes(host, COLORREF(0), 255, LWA_ALPHA)?;
        let t = DwmRegisterThumbnail(host, h)?;
        let r = (|| {
            let z = DwmQueryThumbnailSourceSize(t)?;
            let b = pick_box(&near, (z.cx, z.cy)).ok_or_else(windows::core::Error::empty)?;
            let _ = SetWindowPos(host, Some(HWND_TOPMOST), b.l as i32, b.t as i32, b.w() as i32, b.h() as i32, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            DwmUpdateThumbnailProperties(t, &DWM_THUMBNAIL_PROPERTIES { dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY, rcDestination: RECT { left: 0, top: 0, right: b.w() as i32, bottom: b.h() as i32 }, opacity: 255, fVisible: true.into(), ..Default::default() })?;
            Ok((t, b))
        })();
        if r.is_err() { let _ = DwmUnregisterThumbnail(t); }
        r
    };
    match show() {
        Ok((thumb, b)) => {
            STAND.lock().unwrap().push(Stand { win: id, host: host.0 as isize, thumb, b, flat, at: Instant::now(), done: false });
            tick();
            let _ = PostMessageW(Some(HWND(EYE.load(Ordering::Relaxed) as _)), crate::WM_NOTE, WPARAM(crate::NOTE_SHRUNK), LPARAM(id));
        }
        Err(_) => { let _ = DestroyWindow(host); miss("最小化", h, "系统没留下能用的画面"); }
    }
}
/// 拖动、改大小结束
unsafe extern "system" fn moved(_: HWINEVENTHOOK, _: u32, h: HWND, _: i32, _: i32, _: u32, _: u32) { note_box(h); }

/// 告诉界面：在这个窗口的标题栏按钮上按下了鼠标
fn press(h: HWND) { unsafe { let _ = PostMessageW(Some(HWND(EYE.load(Ordering::Relaxed) as _)), crate::WM_NOTE, WPARAM(crate::NOTE_PRESS), LPARAM(h.0 as isize)); } }
unsafe extern "system" fn front(_: HWINEVENTHOOK, _: u32, h: HWND, _: i32, _: i32, _: u32, _: u32) {
    tune(h);
    note_box(h);
    // Alt+Tab、任务视图、系统任务栏：接下来多半要还原某个窗口
    if ARMED.load(Ordering::Relaxed) && matches!(tasks::class_of(h).as_str(), "XamlExplorerHostIslandWindow" | "MultitaskingViewFrame" | "TaskSwitcherWnd" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") { warm(); }
    // 点的是后台窗口：正是按下的那一下把它带到了前台，那时还没开始听
    if EARS.load(Ordering::Relaxed) && held() && on_buttons(h) { press(h); }
}
/// 一条原始输入。键盘：只认 Alt 和 F4 的按下。鼠标：左键按在这类窗口的标题栏按钮上就通知界面
unsafe fn click(raw: HRAWINPUT) {
    let (mut b, mut n, hd) = ([0u64; 8], 64u32, size_of::<RAWINPUTHEADER>());
    if GetRawInputData(raw, RID_INPUT, Some(b.as_mut_ptr() as _), &mut n, hd as u32) == u32::MAX { return; }
    let p = b.as_ptr() as *const u8;
    // 开头是类型，0 = 鼠标；按键标志在鼠标数据的第 4 字节：1 = 左键按下，4 = 右键按下（左右键互换时用它）
    let down = if GetSystemMetrics(SM_SWAPBUTTON) != 0 { 4 } else { 1 };
    // 1 = 键盘；标志在键盘数据的第 2 字节（最低位 = 松开），虚拟键码在第 6 字节
    if *(p as *const u32) == 1 { if *(p.add(hd + 2) as *const u16) & 1 == 0 { typed(*(p.add(hd + 6) as *const u16)); } return; }
    if *(p as *const u32) != 0 || *(p.add(hd + 4) as *const u16) & down == 0 { return; }
    let mut c = POINT::default();
    let _ = GetCursorPos(&mut c);
    let h = GetAncestor(WindowFromPoint(c), GA_ROOT);
    if !h.0.is_null() && framed(h) { loosen(h); if on_buttons(h) { press(h); } }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum HoldAct { Use, ShieldedUse, LateVeil, Shy, Skip }
fn hold_action(done: bool, veiled: bool, shielded: bool, layered: bool, late: u32) -> HoldAct {
    if veiled {
        HoldAct::Use
    } else if shielded {
        HoldAct::ShieldedUse
    } else if !layered && late <= LATE {
        HoldAct::LateVeil
    } else if done {
        HoldAct::Shy
    } else {
        HoldAct::Skip
    }
}
/// 藏住刚露面的窗口并通知界面；返回是否藏住了
unsafe fn hold(h: HWND, at: u32, done: bool, mut faded: bool, fresh: bool) -> bool {
    if !ARMED.load(Ordering::Relaxed) { return false; }
    let late = || GetTickCount().wrapping_sub(at);
    // 托盘菜单、对话框、工具窗口一类本来就不做，不记日志
    let shielded = shield_active(h.0 as isize);
    let hush = GetTickCount64() < HUSH.load(Ordering::Relaxed);
    let ml = main_like_at(h, done || shielded);
    if hush || !ml { return false; }
    if frame(h).is_none() { miss("打开", h, "取不到窗口边框"); return false; }
    // 画面由显卡直接合成的新窗口（飞书等 Chromium 内核的应用）：画出第一帧之前屏幕上什么都没有，晚一点藏也看不出来
    let blank = fresh && style(h) as u32 & WS_EX_NOREDIRECTIONBITMAP.0 != 0;
    let eff_late = if blank { 0 } else { late() };
    let act = hold_action(done, veiled(h), shielded, layered(h), eff_late);
    match act {
        HoldAct::Use => {}
        HoldAct::ShieldedUse => { if faded { mark_strip(h); } }
        HoldAct::Shy => {
            if faded { mark_strip(h); }
            miss("打开", h, "提前藏好的窗口透明度被改了");
            return false;
        }
        HoldAct::LateVeil => {
            if !awake(h, LATE.saturating_sub(late()).max(1)) {
                // 冷启动时应用常常从创建窗口一路忙到显示之后：放进慢队列接着等
                if blank { SLOW.lock().unwrap().push((h.0 as isize, Instant::now())); tick(); return true; }
                miss("打开", h, "应用正忙，来不及藏");
                return false;
            }
            if !fade(h, true) { miss("打开", h, "藏不住"); return false; }
            faded = true;
        }
        HoldAct::Skip => {
            miss("打开", h, if layered(h) { "窗口自带透明效果" } else { "轮到时窗口已经露面太久" });
            return false;
        }
    }
    #[cfg(feature = "shot")]
    log(&format!("藏住新窗口用时 {} ms 提前={done}", late()));
    keep(h, faded);
    true
}
/// 已经藏住：记下并通知界面开始动画
fn keep(h: HWND, faded: bool) {
    HELD.lock().unwrap().push((h.0 as isize, Instant::now(), faded));
    tick();
    unsafe { let _ = PostMessageW(Some(HWND(EYE.load(Ordering::Relaxed) as _)), crate::WM_NOTE, WPARAM(crate::NOTE_BORN), LPARAM(h.0 as isize)); }
}
/// 刚创建、还没露过面的窗口
static FRESH: Mutex<Vec<isize>> = Mutex::new(Vec::new());
/// 露面时应用正忙、暂时藏不了的新窗口：(窗口, 何时露面)
static SLOW: Mutex<Vec<(isize, Instant)>> = Mutex::new(Vec::new());
/// 最多等这么久；再久第一帧多半已经画出来，藏了反而会闪一下
const PATIENT: Duration = Duration::from_millis(300);
/// 应用一有空就把慢队列里的窗口藏住；返回还有没有在等的
fn patient() -> bool {
    let v = SLOW.lock().unwrap().clone();
    for (id, t) in v {
        let h = hw(id);
        let gone = !shown(h);
        if !gone && t.elapsed() <= PATIENT && !awake(h, 2) { continue; }
        SLOW.lock().unwrap().retain(|x| x.0 != id);
        if !gone && t.elapsed() <= PATIENT && !layered(h) && fade(h, true) {
            log(&format!("打开动画: 应用忙了 {} 毫秒才藏住 [{}]", t.elapsed().as_millis(), tasks::class_of(h)));
            keep(h, true);
            continue;
        }
        quiet(h, false);
        if !gone { miss("打开", h, if t.elapsed() > PATIENT { "应用忙了太久，没能藏住" } else { "藏不住" }); }
    }
    !SLOW.lock().unwrap().is_empty()
}
/// 动画线程接手；已经到点放出来的不再处理
fn take(h: isize) -> Option<bool> {
    let mut v = HELD.lock().unwrap();
    v.iter().position(|x| x.0 == h).map(|i| v.remove(i).2)
}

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
    /// 覆盖层现在垫在谁下面（HWND_TOPMOST = 置顶）
    z: Cell<isize>,
    /// 这一帧、上一帧画到的范围：只让系统重新合成这一块，高分屏、多屏时省下大半
    drawn: Cell<Option<RECT>>,
    last: Cell<Option<RECT>>,
    /// 下一帧要整张提交（刚建好、刚清空过）
    whole: Cell<bool>,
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

fn both(a: RECT, b: RECT) -> RECT { RECT { left: a.left.min(b.left), top: a.top.min(b.top), right: a.right.max(b.right), bottom: a.bottom.max(b.bottom) } }
/// 这些顶点在画布上占的范围（像素，四周多留 2）；完全在画布外时没有
fn extent(v: &[[f32; 4]], (w, h): (f32, f32)) -> Option<RECT> {
    let (mut l, mut t, mut r, mut b) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for p in v {
        let (x, y) = ((p[0] + 1.0) / 2.0 * w, (1.0 - p[1]) / 2.0 * h);
        (l, t, r, b) = (l.min(x), t.min(y), r.max(x), b.max(y));
    }
    let o = RECT { left: (l - 2.0).floor().clamp(0.0, w) as i32, top: (t - 2.0).floor().clamp(0.0, h) as i32, right: (r + 2.0).ceil().clamp(0.0, w) as i32, bottom: (b + 2.0).ceil().clamp(0.0, h) as i32 };
    (o.right > o.left && o.bottom > o.top).then_some(o)
}

impl Gpu {
    fn new() -> Result<Gpu> {
        let none = windows::core::Error::empty;
        unsafe {
            let (mut dev, mut ctx) = (None, None);
            D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx))?;
            let (dev, ctx) = (dev.ok_or_else(none)?, ctx.ok_or_else(none)?);
            // 捕获在后台线程上建立，会和动画线程同时用到它
            if let Ok(m) = ctx.cast::<ID3D11Multithread>() { let _ = m.SetMultithreadProtected(true); }
            let dxgi: IDXGIDevice = dev.cast()?;
            // 最多排一帧：跟手，也让「画过几帧」和「上了屏」对得上
            if let Ok(d) = dxgi.cast::<IDXGIDevice1>() { let _ = d.SetMaximumFrameLatency(1); }
            let winrt = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)?.cast()?;
            // 着色器只编译一次：空闲十几秒就会释放显卡资源，下次动画重建时不必再编译
            static CODE: std::sync::OnceLock<(Vec<u8>, Vec<u8>)> = std::sync::OnceLock::new();
            let (v, p) = match CODE.get() { Some(c) => c, None => { let c = (compile(s!("vs"), s!("vs_4_0"))?, compile(s!("ps"), s!("ps_4_0"))?); CODE.get_or_init(|| c) } };
            let (mut vs, mut ps, mut il, mut sm, mut bl) = (None, None, None, None, None);
            dev.CreateVertexShader(&v, None, Some(&mut vs))?;
            dev.CreatePixelShader(&p, None, Some(&mut ps))?;
            let e = |n, off| D3D11_INPUT_ELEMENT_DESC { SemanticName: n, Format: DXGI_FORMAT_R32G32_FLOAT, AlignedByteOffset: off, InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA, ..Default::default() };
            dev.CreateInputLayout(&[e(s!("POSITION"), 0), e(s!("TEXCOORD"), 8)], &v, Some(&mut il))?;
            dev.CreateSamplerState(&D3D11_SAMPLER_DESC { Filter: D3D11_FILTER_ANISOTROPIC, MaxAnisotropy: 16, AddressU: D3D11_TEXTURE_ADDRESS_CLAMP, AddressV: D3D11_TEXTURE_ADDRESS_CLAMP, AddressW: D3D11_TEXTURE_ADDRESS_CLAMP, MaxLOD: f32::MAX, ..Default::default() }, Some(&mut sm))?;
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
            // 一建出来就置顶：刚建好的窗口第一次「显示并置顶」，系统有时只显示、不置顶，动画就整段播在别的窗口后面
            let ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED | WS_EX_TOPMOST;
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
            Ok(Gpu { dev, ctx, winrt, vb, cb, hwnd, chain, rtv, _comp: comp, area, up: Cell::new(false), z: Cell::new(0), drawn: Cell::new(None), last: Cell::new(None), whole: Cell::new(true) })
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

    fn clear(&self) {
        unsafe {
            self.ctx.OMSetRenderTargets(Some(&[Some(self.rtv.clone())]), None);
            self.ctx.ClearRenderTargetView(&self.rtv, &[0.0; 4]);
        }
    }
    fn present(&self) -> Result<()> {
        #[cfg(feature = "shot")]
        probe::frame(self);
        let (now, last) = (self.drawn.take(), self.last.get());
        self.last.set(now);
        let mut d = match (now, last) { (Some(a), Some(b)) => Some(both(a, b)), (a, b) => a.or(b) };
        if self.whole.replace(false) { d = None; }
        let mut p = DXGI_PRESENT_PARAMETERS::default();
        if let Some(r) = &mut d { (p.DirtyRectsCount, p.pDirtyRects) = (1, r); }
        unsafe { self.chain.Present1(1, DXGI_PRESENT(0), &p).ok() }
    }
    /// 叠一个变形的画面上去。pad 是网格向外多画的像素，用于抗锯齿边缘和阴影
    fn lay(&self, c: &Cap, (cols, rows): (usize, usize), pad: f32, radius: f32, shade: f32, alpha: f32, pos: impl Fn(f32, f32) -> (f32, f32)) -> Result<()> {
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
        if let Some(r) = extent(&out, (aw, ah)) { self.drawn.set(Some(self.drawn.get().map_or(r, |d| both(d, r)))); }
        self.fill(&self.vb, &out)?;
        self.fill(&self.cb, &[Consts { size: [w, h], scale: [w / *tw as f32, h / *th as f32], radius, shade, alpha, soft: pad }])?;
        unsafe {
            self.ctx.PSSetShaderResources(0, Some(&[Some(srv.clone())]));
            self.ctx.Draw(out.len() as u32, 0);
        }
        Ok(())
    }
    /// 放到指定窗口之后（下方）；None 表示置顶
    fn show(&self, after: Option<HWND>) {
        let z = after.unwrap_or(HWND_TOPMOST);
        unsafe { let _ = SetWindowPos(self.hwnd, Some(z), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW); }
        // 没置顶上的再来一次
        if after.is_none() && style(self.hwnd) as u32 & WS_EX_TOPMOST.0 == 0 { unsafe { let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE); } }
        self.up.set(true);
        self.z.set(z.0 as isize);
    }
    /// 同 show，已经在那个位置就不动
    fn place(&self, after: Option<HWND>) {
        if self.up.get() && self.z.get() == after.unwrap_or(HWND_TOPMOST).0 as isize { return; }
        self.show(after);
    }
    fn hide(&self) {
        if !self.up.replace(false) { return; }
        unsafe {
            park(self.hwnd);
            // 清空，下次显示时不会闪出旧画面
            self.ctx.OMSetRenderTargets(Some(&[Some(self.rtv.clone())]), None);
            self.ctx.ClearRenderTargetView(&self.rtv, &[0.0; 4]);
            let _ = self.chain.Present(0, DXGI_PRESENT(0));
        }
        self.drawn.set(None);
        self.last.set(None);
        self.whole.set(true);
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

/// 窗口现在的画面（BGRA，不透明）。还没画出内容、整张一个颜色时返回 None，稍后再拍。最后一项：有大片没画过的地方
fn still(h: HWND) -> Option<(i32, i32, Vec<u8>, bool)> {
    use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
    let (f, mut r) = (frame(h)?, RECT::default());
    unsafe {
        GetWindowRect(h, &mut r).ok()?;
        let (w, t) = (r.right - r.left, r.bottom - r.top);
        if w < 16 || t < 16 || w > 8192 || t > 8192 { return None; }
        let dc = CreateCompatibleDC(None);
        let bi = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -t, biPlanes: 1, biBitCount: 32, ..Default::default() }, ..Default::default() };
        let mut bits = std::ptr::null_mut();
        let Ok(bm) = CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0) else { let _ = DeleteDC(dc); return None };
        let old = SelectObject(dc, bm.into());
        // 2 = PW_RENDERFULLCONTENT
        let ok = PrintWindow(h, dc, PRINT_WINDOW_FLAGS(2)).as_bool() && !bits.is_null();
        let _ = GdiFlush();
        let px = ok.then(|| crop(std::slice::from_raw_parts(bits as *const u8, (w * t * 4) as usize), (w, t), [f.l as i32 - r.left, f.t as i32 - r.top, f.r as i32 - r.left, f.b as i32 - r.top]));
        SelectObject(dc, old);
        let _ = DeleteObject(bm.into());
        let _ = DeleteDC(dc);
        px.flatten()
    }
}
/// 从 w×h 的画面里裁出 [左, 上, 右, 下]，并设为不透明；全是一个颜色时返回 None
fn crop(px: &[u8], (w, h): (i32, i32), b: [i32; 4]) -> Option<(i32, i32, Vec<u8>, bool)> {
    let (l, t, r, b) = (b[0].clamp(0, w), b[1].clamp(0, h), b[2].clamp(0, w), b[3].clamp(0, h));
    if r <= l || b <= t { return None; }
    let mut o = Vec::with_capacity(((r - l) * (b - t) * 4) as usize);
    for y in t..b { o.extend_from_slice(&px[((y * w + l) * 4) as usize..((y * w + r) * 4) as usize]); }
    // 没画过的地方连透明度都是 0
    let hollow = o.chunks_exact(4).filter(|p| **p == [0; 4]).count() * 4 > o.len() / 4;
    for p in o.chunks_exact_mut(4) { p[3] = 255; }
    let one = o[..4].to_vec();
    o.chunks_exact(4).any(|p| p != one).then_some((r - l, b - t, o, hollow))
}

/// 屏幕上这一块现在的样子
fn blit(b: Box4) -> Option<(i32, i32, Vec<u8>)> {
    let (w, h) = (b.w() as i32, b.h() as i32);
    unsafe {
        let sdc = GetDC(None);
        let dc = CreateCompatibleDC(Some(sdc));
        let bi = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() }, ..Default::default() };
        let mut bits = std::ptr::null_mut();
        let mut out = None;
        if let Ok(bm) = CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0) {
            let old = SelectObject(dc, bm.into());
            let ok = BitBlt(dc, 0, 0, w, h, Some(sdc), b.l as i32, b.t as i32, SRCCOPY | CAPTUREBLT).is_ok() && !bits.is_null();
            let _ = GdiFlush();
            if ok {
                let mut v = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize).to_vec();
                for p in v.chunks_exact_mut(4) { p[3] = 255; }
                out = Some((w, h, v));
            }
            SelectObject(dc, old);
            let _ = DeleteObject(bm.into());
        }
        let _ = DeleteDC(dc);
        ReleaseDC(None, sdc);
        out
    }
}

/// 实时捕获
struct Live { pool: Direct3D11CaptureFramePool, session: GraphicsCaptureSession, asked: SizeInt32 }
/// 关掉捕获要等系统几十毫秒，交给后台线程，不占动画的时间
impl Drop for Live {
    fn drop(&mut self) {
        type Old = Ship<(GraphicsCaptureSession, Direct3D11CaptureFramePool)>;
        static TX: std::sync::OnceLock<Sender<Old>> = std::sync::OnceLock::new();
        let tx = TX.get_or_init(|| {
            let (tx, rx) = channel::<Old>();
            let _ = std::thread::Builder::new().name("capend".into()).spawn(move || { for x in rx { let (a, b) = x.out(); let _ = a.Close(); let _ = b.Close(); } });
            tx
        });
        if let Err(e) = tx.send(Ship((self.session.clone(), self.pool.clone()))) { let (a, b) = e.0.out(); let _ = a.Close(); let _ = b.Close(); }
    }
}
/// 交给别的线程。里面的捕获对象、显卡设备都允许跨线程使用（上下文另开了多线程保护）
struct Ship<T>(T);
unsafe impl<T> Send for Ship<T> {}
impl<T> Ship<T> { fn out(self) -> T { self.0 } }
type Coming = Receiver<Ship<Result<Cap>>>;

/// 一个窗口的画面。Windows 10 去不掉实时捕获的黄色边框，那里没有 live，只拍一张
/// fresh：窗口刚露面，可能还没画好，还能再等几次
struct Cap { hwnd: HWND, fresh: u32, live: Option<Live>, tex: Option<(ID3D11Texture2D, ID3D11ShaderResourceView, u32, u32)>, size: (i32, i32) }
impl Cap {
    /// 在后台线程上建立捕获：一次要几十毫秒，放在动画线程上会让正在播的画面掉帧
    fn order(g: &Gpu, h: HWND) -> Coming {
        let (tx, rx) = channel();
        let (dev, tx2) = (Ship((g.winrt.clone(), h)), tx.clone());
        let job = move || { let (d, h) = dev.out(); let _ = tx.send(Ship(Cap::open(&d, h))); };
        if std::thread::Builder::new().name("cap".into()).spawn(job).is_err() { let _ = tx2.send(Ship(Cap::new(g, h))); }
        rx
    }
    fn new(g: &Gpu, h: HWND) -> Result<Cap> { Cap::open(&g.winrt, h) }
    fn open(dev: &IDirect3DDevice, h: HWND) -> Result<Cap> {
        if crate::sys::win10() { return Ok(Cap { hwnd: h, fresh: 0, live: None, tex: None, size: (0, 0) }); }
        let f = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem = unsafe { f.CreateForWindow(h)? };
        let asked = item.Size()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(dev, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, asked)?;
        let session = pool.CreateCaptureSession(&item)?;
        let _ = session.SetIsCursorCaptureEnabled(false);
        // 去不掉黄色边框的旧系统上不做动画，免得难看
        session.SetIsBorderRequired(false)?;
        session.StartCapture()?;
        Ok(Cap { hwnd: h, fresh: 0, live: Some(Live { pool, session, asked }), tex: None, size: (0, 0) })
    }
    /// 还没开始取
    fn blank(h: HWND) -> Cap { Cap { hwnd: h, fresh: 0, live: None, tex: None, size: (0, 0) } }
    /// 拍一张静态画面，裁到看得见的边框
    fn still(&mut self, g: &Gpu) -> Result<()> {
        // 没响应的窗口会让拍照一直等下去
        if !awake(self.hwnd, 100) { return Ok(()); }
        if self.fresh > 0 { unsafe { let _ = RedrawWindow(Some(self.hwnd), None, None, RDW_INVALIDATE | RDW_UPDATENOW | RDW_FRAME | RDW_ALLCHILDREN); } }
        let Some((w, h, px, hollow)) = still(self.hwnd) else { return Ok(()) };
        if hollow && self.fresh > 0 { self.fresh -= 1; return Ok(()); }
        self.put(g, (w, h), &px)
    }
    /// 把一张现成的图当画面
    fn put(&mut self, g: &Gpu, (w, h): (i32, i32), px: &[u8]) -> Result<()> {
        let d = D3D11_TEXTURE2D_DESC { Width: w as u32, Height: h as u32, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_IMMUTABLE, BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32, ..Default::default() };
        let (mut c, mut v) = (None, None);
        unsafe {
            g.dev.CreateTexture2D(&d, Some(&D3D11_SUBRESOURCE_DATA { pSysMem: px.as_ptr() as _, SysMemPitch: w as u32 * 4, SysMemSlicePitch: 0 }), Some(&mut c))?;
            let c = c.ok_or_else(windows::core::Error::empty)?;
            g.dev.CreateShaderResourceView(&c, None, Some(&mut v))?;
            self.tex = Some((c, v.ok_or_else(windows::core::Error::empty)?, w as u32, h as u32));
        }
        self.size = (w, h);
        Ok(())
    }
    /// 有新画面就取来；返回是否已有画面
    fn poll(&mut self, g: &Gpu) -> Result<bool> {
        if self.live.is_none() && self.tex.is_none() { self.still(g)?; }
        let Some(l) = &mut self.live else { return Ok(self.tex.is_some()) };
        while let Ok(f) = l.pool.TryGetNextFrame() {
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
            if (n.Width, n.Height) != (l.asked.Width, l.asked.Height) && n.Width > 0 && n.Height > 0 {
                l.asked = n;
                l.pool.Recreate(&g.winrt, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, n)?;
            }
        }
        Ok(self.tex.is_some())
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

/// 正在飞的画面数。有画面在飞时别的线程不拍背景遮罩：会把飞到一半的画面拍进去
static FLYING: AtomicUsize = AtomicUsize::new(0);
/// 显卡资源空闲这么久才释放：留久一点，隔一会儿再点标题栏按钮时不必重建，赶得上手速
const IDLE: Duration = Duration::from_secs(12);
/// 鼠标离开标题栏按钮后，预先取着的画面再留这么久
const WARM: Duration = Duration::from_secs(2);
/// 展开播完、真窗口恢复之后，画面至少再盖这么久，等它自己重画好。
/// 按时间算而不是按帧数：高刷新率的屏幕上两帧只有几毫秒，应用根本来不及重画，撤早了会闪
const LINGER: Duration = Duration::from_millis(50);
/// 应用一直没空也不再等
const LINGER_MAX: Duration = Duration::from_millis(180);

/// 一次动画要多少毫秒
fn span(back: bool) -> f32 { (if back { 400.0 } else { 430.0 }) * 100.0 / SPEED.load(Ordering::Relaxed).clamp(50, 200) as f32 }

/// 展开途中真窗口一直藏着：这些守卫跟着画面走，画面怎么结束（播完、出错、退出）真窗口都会恢复
struct Hold { fade: Option<Fade>, shield: ShieldGuard, _quiet: Quiet }

/// 一段正在播的神奇效果。发起它的命令不必等它播完：之后每画一帧都带上它，
/// 所以连着操作几个窗口时各播各的，谁也不用加速让路
struct Flight {
    h: HWND, cap: Cap, b: Box4, s: Spot, rad: f32,
    /// true = 展开
    back: bool,
    /// 时间进度，0 到 1
    k: f32,
    ms: f32,
    last: Option<Instant>,
    hold: Option<Hold>,
    shielded: bool, faded: bool, marked: bool,
    /// 展开到头、真窗口已恢复：(何时, 之后画了几帧)。画面接着盖一会儿
    tail: Option<(Instant, u32)>,
    /// 收进去的是最小化的窗口：它又露面了就让开；播完把这张画面留作预览
    iconic: bool,
    /// 停在现在的形状上，等着看窗口往哪边走
    pause: bool,
    dead: bool,
    /// 还在等画面。等的时候别的画面照飞，几个窗口一起还原、一起收起时也各等各的
    wait: Option<Wait>,
    /// 替身还顶在原处：我们的画面已经画了几帧。上了屏再撤替身、开始收
    stand: Option<u32>,
}
/// since：何时开始等；seen：窗口露面、开始取画面的时间；tried：上次去取的时间；src：从哪个窗口取
struct Wait { since: Instant, seen: Option<Instant>, tried: Option<Instant>, src: HWND, kind: &'static str, coming: Option<Coming>, /** 我们还原它之前谁在前台 */ was: Option<HWND>, /** 什么时候请求的 */ asked: u32 }
impl Flight {
    fn new(h: HWND, cap: Cap, b: Box4, s: Spot, rad: f32, back: bool) -> Flight {
        Flight { h, cap, b, s, rad, back, k: 0.0, ms: span(back), last: None, hold: None, shielded: false, faded: false, marked: false, tail: None, iconic: false, pause: false, dead: false, wait: None, stand: None }
    }
    /// 变形进度：0 是原样，1 是完全收进图标。收起由慢到快，展开由快到慢
    fn t(&self) -> f32 { if self.back { (1.0 - self.k).max(0.0).powf(1.6) } else { self.k.clamp(0.0, 1.0).powf(1.25) } }
    /// 推进到现在
    /// alone：只有它一个在飞。应用正忙时问一声要等上十几毫秒，会让别的画面掉帧，所以有伴时不问、按最长的时间盖
    fn step(&mut self, g: &Gpu, now: Instant, haste: f32, alone: bool) {
        if self.dead || self.wait.is_some() { return; }
        if let Some(n) = &mut self.stand {
            *n += 1;
            // 提交的画面要排队，过两三帧才真正上屏；撤早了会空一帧
            if *n <= 4 { return; }
            self.stand = None;
            leave(self.h.0 as isize);
        }
        if self.pause { self.last = None; return; }
        if let Some((at, n)) = &mut self.tail {
            *n += 1;
            let el = at.elapsed();
            if el >= LINGER_MAX || el >= LINGER && *n >= 3 && alone && awake(self.h, 1) { self.dead = true; }
            return;
        }
        let dt = self.last.map_or(0.0, |l| now.saturating_duration_since(l).as_secs_f32());
        self.last = Some(now);
        self.k = (self.k + dt * 1000.0 / self.ms * haste).min(1.0);
        if !self.back {
            // 收到一半它又露面了，而且不是我们藏着等还原的：真窗口已经在屏幕上，马上让开
            if self.iconic && !unsafe { IsIconic(self.h) }.as_bool() && !is_faded(self.h) { self.dead = true; }
            return;
        }
        if !unsafe { IsWindow(Some(self.h)) }.as_bool() { self.dead = true; return; }
        let _ = self.cap.poll(g);
        let v = veiled(self.h);
        if !v {
            if self.faded && !self.marked {
                miss("展开", self.h, &format!("动画途中透明度被改了（{}）", veil_note(self.h)));
                mark_strip(self.h);
                self.marked = true;
            }
            // 真窗口已经露出来了：立刻让开，不叠两份
            if !self.shielded { self.dead = true; return; }
        }
        if let Some(n) = frame(self.h).filter(|_| there(self.h)) {
            self.b = n;
            if !v && self.shielded && !shield_covers(self.h.0 as isize, n) { self.dead = true; }
        }
    }
    fn lay(&self, g: &Gpu) -> Result<()> {
        let t = self.t();
        g.lay(&self.cap, mesh(self.s), 2.0, self.rad, 0.0, ((1.0 - t) / 0.08).min(1.0), |u, v| genie(self.b, self.s, t, u, v))
    }
}

/// 鼠标停在标题栏按钮上时提前取着的画面
struct Warm { h: HWND, cap: Cap, at: Instant }

/// queue：还没轮到的命令；cur：正在做的那条的（窗口, 种类）
struct Fx {
    rx: Receiver<Cmd>,
    queue: std::collections::VecDeque<Cmd>,
    cur: (isize, u8),
    /** 这条命令何时轮到 */ began: Instant,
    flights: Vec<Flight>,
    /// 在飞的画面的倍速，平时是 1
    haste: f32,
    warm: Option<Warm>,
    /// 要预热的窗口（0 = 只要显卡资源），等手上没有命令时办
    want: Option<isize>,
    /// 收起播完后要留作预览的画面：等没有画面在飞时再从显卡取回，免得卡别的动画一帧
    shots: Vec<(HWND, Cap)>,
    /// 上次用到显卡资源的时间
    idle: Instant,
    gpu: Option<Gpu>,
}

fn plain(c: &Cmd) {
    // 自检时还原窗口不抢主人的焦点
    #[cfg(feature = "shot")]
    if let (Cmd::Restore(h, _), None) = (c, crate::shot::real()) { unsafe { let _ = ShowWindowAsync(hw(*h), SW_SHOWNOACTIVATE); } return; }
    match c { Cmd::Min(h, _) => tasks::minimize(*h), Cmd::Close(h, _) => tasks::close(*h), Cmd::Restore(h, _) => tasks::activate(*h), Cmd::Shrink(h, _) => leave(*h), _ => {} }
}

fn run(rx: Receiver<Cmd>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        // 打开程序时处理器往往正忙：高刷新率的屏幕一帧只有几毫秒，排不上队就掉帧。平时都在等刷新，不占处理器
        let _ = windows::Win32::System::Threading::SetThreadPriority(windows::Win32::System::Threading::GetCurrentThread(), windows::Win32::System::Threading::THREAD_PRIORITY_HIGHEST);
    }
    let mut f = Fx::new(rx);
    loop {
        f.cur = (0, 0);
        let c = match f.queue.pop_front() {
            // 排队期间情况可能变了（同一个窗口的动画已经由别的命令播起来），再筛一遍
            Some(c) => match f.sift(c) { Some(c) => c, None => continue },
            None => {
                let got = if !f.flights.is_empty() {
                    // 没有命令要办：接着画还在飞的画面
                    if let Err(e) = f.paint(|_| Ok(())) { log(&format!("动画中途出错: {e}")); f.reset(); }
                    if f.flights.is_empty() { if let Some(g) = &f.gpu { g.hide(); } f.idle = Instant::now(); }
                    match f.rx.try_recv() { Ok(c) => Some(c), Err(std::sync::mpsc::TryRecvError::Empty) => None, Err(_) => return }
                } else {
                    f.serve();
                    if f.gpu.is_some() {
                        // 覆盖层还在时要继续处理窗口消息，否则会拖慢系统广播
                        match f.rx.recv_timeout(Duration::from_millis(if f.warm.is_some() { 15 } else { 40 })) {
                            Ok(c) => Some(c),
                            Err(RecvTimeoutError::Timeout) => { pump(); if f.warm.is_none() && f.idle.elapsed() > IDLE { f.reset(); } None }
                            Err(_) => return,
                        }
                    } else { match f.rx.recv() { Ok(c) => Some(c), Err(_) => return } }
                };
                match got.and_then(|c| f.take_in(c)) { Some(c) => c, None => continue }
            }
        };
        if matches!(c, Cmd::Quit) { return; }
        f.cur = (c.win(), c.kind());
        f.began = Instant::now();
        // 屏幕布局变了：重建覆盖层
        if f.gpu.as_ref().is_some_and(|g| g.area != screen()) { f.reset(); }
        if f.gpu.is_none() {
            match Gpu::new() { Ok(g) => f.gpu = Some(g), Err(e) => { log(&format!("动画不可用: {e}")); plain(&c); continue; } }
        }
        let mut done = false;
        let r = f.play(&c, &mut done);
        // 出错：在飞的画面全部放下，藏着的真窗口随之恢复
        if let Err(e) = r { let _ = skip(&c, &format!("中途出错 {e}")); f.reset(); }
        else if f.flights.is_empty() { if let Some(g) = &f.gpu { g.hide(); } }
        // 无论动画成败，主人要的操作必须执行，且只执行一次
        if !done { plain(&c); }
        f.idle = Instant::now();
    }
}

impl Fx {
    fn new(rx: Receiver<Cmd>) -> Fx {
        Fx { rx, queue: Default::default(), cur: (0, 0), began: Instant::now(), flights: vec![], haste: 1.0, warm: None, want: None, shots: vec![], idle: Instant::now(), gpu: None }
    }
    /// 放下所有显卡资源。在飞的画面带着的守卫随之恢复各自的真窗口
    fn reset(&mut self) {
        self.flights.clear();
        FLYING.store(0, Ordering::Relaxed);
        self.warm = None;
        self.shots.clear();
        self.gpu = None;
    }
    /// 新来的命令要不要。不要的：同一个窗口的重复操作
    /// （连点 Dock 时前台窗口还没更新，会再发一次最小化；最小化、关闭途中又按到它的标题栏）
    fn sift(&self, c: Cmd) -> Option<Cmd> {
        let (h, k) = (c.win(), c.kind());
        if h != 0 && h == self.cur.0 && (k == self.cur.1 || k == PRESS && (self.cur.1 < PRESS || self.cur.1 == TRAY_HIDE)) { return None; }
        // 它的画面正往图标里收、或正往外展开：同方向的重复操作不要
        let same = |f: &Flight| if f.back { f.tail.is_none() && matches!(k, 3 | 4 | PRESS) } else { matches!(k, 0 | PRESS | TRAY_HIDE) || k == 1 && !f.iconic };
        if h != 0 && self.flights.iter().any(|f| !f.dead && f.h.0 as isize == h && same(f)) { return None; }
        Some(c)
    }
    /// 收下一条命令。预热不排队：记下来等手上没事时办，免得打断正在等窗口消失的动画
    fn take_in(&mut self, c: Cmd) -> Option<Cmd> {
        if let Cmd::Warm(h) = c {
            self.want = Some(match (self.want, h) { (Some(w), 0) => w, _ => h });
            return None;
        }
        self.sift(c)
    }
    /// 收下新来的命令排队，并告诉正在办的命令要不要交出线程。
    /// 在飞的画面不受影响：它们照自己的节奏播完，不加速也不跳到终点
    fn hurry(&mut self) -> Hurry {
        while let Ok(c) = self.rx.try_recv() { if let Some(c) = self.take_in(c) { self.queue.push_back(c); } }
        if self.queue.iter().any(|c| matches!(c, Cmd::Press(..) | Cmd::Quit)) { Hurry::Now } else if self.queue.is_empty() { Hurry::No } else { Hurry::Soon }
    }
    /// 手上没有命令、也没有画面在飞时：办预热，照看预先取着的画面，留预览
    fn serve(&mut self) {
        if let Some(h) = self.want.take() {
            if self.gpu.as_ref().is_some_and(|g| g.area != screen()) { self.reset(); }
            if self.gpu.is_none() { self.gpu = Gpu::new().ok(); }
            self.idle = Instant::now();
            if h != 0 && !crate::sys::win10() {
                if self.warm.as_ref().is_some_and(|w| w.h.0 as isize == h) {
                    if let Some(w) = &mut self.warm { w.at = Instant::now(); }
                } else if let Some(g) = &self.gpu {
                    self.warm = if there(hw(h)) { Cap::new(g, hw(h)).ok().map(|cap| Warm { h: hw(h), cap, at: Instant::now() }) } else { None };
                }
            }
        }
        if self.warm.as_ref().is_some_and(|w| w.at.elapsed() > WARM || !there(w.h)) { self.warm = None; }
        if let (Some(w), Some(g)) = (&mut self.warm, &self.gpu) { let _ = w.cap.poll(g); }
        if !self.shots.is_empty() {
            let v = std::mem::take(&mut self.shots);
            if let Some(g) = &self.gpu { for (h, cap) in &v { g.save_shot(*h, cap); } }
        }
    }

    /// 看看等着的画面备好了没有，备好的从这一帧开始飞
    fn ready(&mut self) {
        for i in 0..self.flights.len() {
            let Some(g) = self.gpu.as_ref() else { return };
            let f = &mut self.flights[i];
            if f.dead || f.pause { continue; }
            let Some(w) = &mut f.wait else { continue };
            let (h, now, kind) = (f.h, Instant::now(), w.kind);
            let fail = |why: &str| { miss(kind, h, why); };
            if !unsafe { IsWindow(Some(h)) }.as_bool() { f.dead = true; continue; }
            if w.seen.is_none() {
                if f.back && (!there(h) || frame(h).is_none()) {
                    if w.since.elapsed() > Duration::from_millis(500) { fail("500 毫秒内窗口没有露面"); f.dead = true; }
                    continue;
                }
                // 还原是异步的，做完再确认一次前台，免得停在别的窗口后面。等的时候主人切到了别处，就不拉回来
                if let Some(was) = w.was.take() {
                    #[cfg(feature = "shot")]
                    let was = if crate::shot::real().is_some() { was } else { h };
                    if was != h && tasks::left_behind(h.0 as isize, was.0 as isize, w.asked) { tasks::front(h.0 as isize); } }
                let rx = w.coming.get_or_insert_with(|| Cap::order(g, w.src));
                match rx.try_recv().map(Ship::out) {
                    Ok(Ok(c)) => f.cap = c,
                    Ok(Err(e)) => { fail(&format!("取不了画面 {e}")); f.dead = true; continue; }
                    Err(std::sync::mpsc::TryRecvError::Empty) if w.since.elapsed() < Duration::from_millis(1000) => continue,
                    Err(_) => { fail("迟迟取不了画面"); f.dead = true; continue; }
                }
                if f.back { f.cap.fresh = 6; }
                w.seen = Some(now);
            }
            // Windows 10 上每次取都要让窗口重画一遍，隔一会儿再试
            if f.cap.live.is_none() && w.tried.is_some_and(|t| t.elapsed() < Duration::from_millis(20)) { continue; }
            let got = f.cap.poll(g);
            w.tried = Some(Instant::now());
            if !matches!(got, Ok(true)) {
                if w.seen.is_some_and(|t| t.elapsed() > Duration::from_millis(300)) { fail("300 毫秒内没拿到窗口画面"); f.dead = true; }
                continue;
            }
            if f.back {
                let id = h.0 as isize;
                let Some(b) = frame(h) else { fail("取不到窗口边框"); f.dead = true; continue };
                f.b = b;
                if f.shielded && !shield_covers(id, b) {
                    shield_down(id, true);
                    f.shielded = false;
                    if let Some(h) = &mut f.hold { h.shield.1 = false; }
                }
                f.rad = Self::radius(h);
                if !veiled(h) {
                    if f.faded { mark_strip(h); f.marked = true; }
                    if !f.shielded { fail(&format!("开始前透明度被改了（{}）", veil_note(h))); f.dead = true; continue; }
                }
            } else { peek(h.0 as isize); }
            f.wait = None;
            // 它的画面还在往图标里收（刚最小化就又还原）：从现在的形状原路展开，不必等它收完再从图标重来
            if !f.back { continue; }
            if let Some(j) = self.flights.iter().position(|x| !x.back && x.h == h && !x.dead && x.wait.is_none()) {
                self.flights[j].dead = true;
                self.flights[j].iconic = false;
                let t = self.flights[j].t();
                leave(h.0 as isize);
                self.flights[i].k = 1.0 - t.clamp(0.0, 1.0).powf(1.0 / 1.6);
            }
        }
    }
    /// 画一帧并等显示器刷新：先是所有在飞的画面，再是当前命令自己的（own）
    fn paint(&mut self, own: impl FnOnce(&Gpu) -> Result<()>) -> Result<()> {
        pump();
        self.ready();
        let Some(g) = self.gpu.as_ref() else { return Ok(()) };
        let (now, haste) = (Instant::now(), self.haste);
        let alone = self.flights.len() == 1;
        for f in &mut self.flights { f.step(g, now, haste, alone); }
        g.clear();
        for f in self.flights.iter().filter(|f| !f.dead && f.wait.is_none()) { f.lay(g)?; }
        own(g)?;
        g.present()?;
        // 有画面在飞时覆盖层必须在最上面
        if !self.flights.is_empty() { g.place(None); }
        self.reap();
        Ok(())
    }
    /// 刚画完一帧：播完的收尾
    fn reap(&mut self) {
        let mut i = 0;
        while i < self.flights.len() {
            let f = &mut self.flights[i];
            if !f.dead && !f.pause && f.wait.is_none() && f.k >= 1.0 {
                if !f.back { f.dead = true; } else if f.tail.is_none() {
                    // 最后一帧和真窗口一模一样、已经送上屏幕：这时恢复真窗口，画面接着盖着等它重画
                    if let Some(h) = &mut f.hold { h.fade = None; }
                    f.tail = Some((Instant::now(), 0));
                }
            }
            if !f.dead { i += 1; continue; }
            if !f.back { leave(f.h.0 as isize); }
            let Flight { h, cap, back, tail, hold, iconic, .. } = self.flights.remove(i);
            FLYING.store(self.flights.len(), Ordering::Relaxed);
            if back {
                // 我们展开完的窗口马上接着照看；先照看再放开系统过渡的守卫，过渡就一直关着
                if tail.is_some() { adopt(h); }
                drop(hold);
                if tail.is_some() && tasks::shots_enabled() { tasks::shoot(h.0 as isize); }
            } else if iconic && tasks::shots_enabled() && unsafe { IsIconic(h) }.as_bool() {
                self.shots.push((h, cap));
            }
        }
    }
    fn launch(&mut self, mut f: Flight) {
        // 往图标里收的画面已经定格，停掉实时捕获，把显卡让给动画
        if !f.back && f.wait.is_none() { f.cap.live = None; }
        self.flights.push(f);
        FLYING.store(self.flights.len(), Ordering::Relaxed);
        // 每次都重新置顶：这期间别的线程可能刚铺了背景遮罩，要盖在它上面
        if let Some(g) = &self.gpu { g.show(None); }
    }
    /// 覆盖层垫到指定窗口下面（None = 置顶）；有画面在飞时一律置顶
    fn place(&self, below: Option<HWND>) { if let Some(g) = &self.gpu { g.place(if self.flights.is_empty() { below } else { None }); } }
    /// 等一小会儿；有画面在飞就接着画，不让它们停顿
    fn rest(&mut self, ms: u64) -> Result<()> {
        if self.flights.is_empty() { std::thread::sleep(Duration::from_millis(ms)); Ok(()) } else { self.paint(|_| Ok(())) }
    }
    /// 等合成器刷新一次；有画面在飞就画一帧（同样是等一次刷新）
    fn beat(&mut self, own: impl FnOnce(&Gpu) -> Result<()>) -> Result<()> {
        if self.flights.is_empty() { unsafe { let _ = DwmFlush(); } Ok(()) } else { self.paint(own) }
    }
    /// 开始取一个窗口的画面；有画面在飞就在后台建立，边等边画
    fn grab(&mut self, h: HWND) -> Result<Cap> {
        let g = self.gpu.as_ref().unwrap();
        if self.flights.is_empty() { return Cap::new(g, h); }
        let (rx, t) = (Cap::order(g, h), Instant::now());
        loop {
            match rx.try_recv().map(Ship::out) {
                Ok(c) => return c,
                Err(std::sync::mpsc::TryRecvError::Empty) if t.elapsed() < Duration::from_millis(500) => self.rest(2)?,
                Err(_) => return Err(windows::core::Error::empty()),
            }
        }
    }
    /// 等窗口的第一帧画面
    fn wait(&mut self, cap: &mut Cap, ms: u64) -> Result<bool> {
        let t = Instant::now();
        loop {
            if cap.poll(self.gpu.as_ref().unwrap())? { return Ok(true); }
            if t.elapsed() > Duration::from_millis(ms) { return Ok(false); }
            self.rest(if cap.live.is_some() { 2 } else { 20 })?;
        }
    }
    /// 让在飞的画面尽快落地（四倍速）。只在非拍屏幕不可之前用：拍的时候画面上不能有它们
    fn rush(&mut self) -> Result<()> {
        let t = Instant::now();
        self.haste = 4.0;
        let mut r = Ok(());
        while r.is_ok() && !self.flights.is_empty() && t.elapsed() < Duration::from_millis(500) { r = self.paint(|_| Ok(())); }
        self.haste = 1.0;
        r
    }

    fn play(&mut self, c: &Cmd, done: &mut bool) -> Result<()> {
        match c {
            Cmd::Min(h, s) | Cmd::Close(h, s) | Cmd::Press(h, s) | Cmd::TrayHide(h, s, _) => self.vanish(c, hw(*h), *s, done),
            Cmd::Restore(h, s) | Cmd::Open(h, s) => self.appear(c, hw(*h), *s, done),
            Cmd::Drag(h) => self.drag(hw(*h)),
            Cmd::Shrink(..) => { *done = true; self.shrink(c) }
            Cmd::Warm(..) | Cmd::Quit => Ok(()),
        }
    }

    /// 已经最小化的窗口：从替身取画面，一起收进各自的图标。Win+D 时一下来好几个
    fn shrink(&mut self, c: &Cmd) -> Result<()> {
        let Cmd::Shrink(h, s) = c else { return Ok(()) };
        let (mut all, mut fly) = (vec![(*h, *s)], Vec::<Flight>::new());
        let t = Instant::now();
        // 每个替身都会有一条命令跟着来，等齐了一起飞
        loop {
            self.hurry();
            let (more, rest): (Vec<_>, Vec<_>) = self.queue.drain(..).partition(|c| matches!(c, Cmd::Shrink(..)));
            self.queue = rest.into();
            for c in more { if let Cmd::Shrink(h, s) = c { if !all.iter().any(|x| x.0 == h) { all.push((h, s)); } } }
            let due = STAND.lock().unwrap().iter().filter(|s| !s.done && !all.iter().any(|x| x.0 == s.win)).count();
            if !crate::sys::win10() || due == 0 || !self.queue.is_empty() || t.elapsed() > Duration::from_millis(80) { break; }
            self.rest(3)?;
        }
        // Windows 10 上直接拍屏幕：先让还在飞的画面落地，免得一起拍进去
        if crate::sys::win10() { self.beat(|_| Ok(()))?; self.rush()?; }
        for (h, s) in all {
            let Some((host, b, flat)) = STAND.lock().unwrap().iter().find(|x| x.win == h && !x.done).map(|x| (hw(x.host), x.b, x.flat)) else { continue };
            // 刚展开到一半又被收起：展开的那份让开，替身接手
            if let Some(f) = self.flights.iter_mut().find(|f| f.back && f.h.0 as isize == h) { f.dead = true; }
            let mut f = Flight::new(hw(h), Cap::blank(host), b, s, if flat || crate::sys::win10() { 0.0 } else { Self::radius(hw(h)) }, false);
            (f.iconic, f.stand) = (true, Some(0));
            if crate::sys::win10() {
                // 先把它的替身提到最前，免得拍到别的替身
                unsafe { let _ = SetWindowPos(host, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS); let _ = DwmFlush(); let _ = DwmFlush(); }
                let shot = blit(b);
                let Some((w, t, px)) = shot else { leave(h); continue };
                f.cap.put(self.gpu.as_ref().unwrap(), (w, t), &px)?;
                peek(h);
                fly.push(f);
                continue;
            }
            f.wait = Some(Wait { since: Instant::now(), seen: None, tried: None, src: host, kind: "最小化", coming: None, was: None, asked: 0 });
            self.launch(f);
        }
        // Windows 10：全部拍完再一起飞，免得把先飞的拍进去
        for f in fly { self.launch(f); }
        Ok(())
    }
    fn radius(h: HWND) -> f32 { if crate::sys::win10() || unsafe { IsZoomed(h) }.as_bool() { 0.0 } else { 8.0 * unsafe { GetDpiForWindow(h) }.max(96) as f32 / 96.0 } }

    fn vanish(&mut self, c: &Cmd, h: HWND, s: Spot, done: &mut bool) -> Result<()> {
        let press = matches!(c, Cmd::Press(..));
        let tray_hide = matches!(c, Cmd::TrayHide(..));
        let tray_fg = matches!(c, Cmd::TrayHide(_, _, true));
        let is_min = matches!(c, Cmd::Min(..));
        if !there(h) { return skip(c, if press { "还没备好画面，窗口已经收起" } else { "窗口已经不在" }); }
        // 它还在展开途中，真窗口藏着：按在看不见的标题栏上不理；要收起、关闭的从现在的形状原路收回去
        if let Some(i) = self.flights.iter().position(|f| f.back && f.h == h && f.tail.is_none() && !f.dead) {
            return if press { Ok(()) } else { self.fold(c, i, s, done) };
        }
        let Some(b) = frame(h) else { return skip(c, "取不到窗口边框") };
        let rad = Self::radius(h);
        // 尽早关掉系统自带过渡动画，避免等待首帧捕获期间先闪一次原生动画
        if !quiet(h, true) { return skip(c, "关不掉系统动画"); }
        let _q = Quiet(h);
        // 鼠标停在按钮上时已经在取它的画面了：直接用，不必从头等第一帧
        let mut cap = match self.warm.take().filter(|w| w.h == h) { Some(w) => w.cap, None => self.grab(h)? };
        if !self.wait(&mut cap, 250)? { return skip(c, "250 毫秒内没拿到窗口画面"); }
        // 点标题栏按钮时窗口何时收起由应用决定。备好之前它就收起了：系统动画已经播了一段，
        // 这时再盖上完整的画面播我们的，看起来就是先缩了一下又闪回来，所以不播
        claim(Some(h));
        /// 没等到它最小化就离开：以后再收起时照常用替身
        struct Free(bool);
        impl Drop for Free { fn drop(&mut self) { if self.0 { claim(None); } } }
        let mut unclaim = Free(true);
        if gone(h) { return skip(c, &format!("备好画面用了 {} 毫秒，窗口已先一步收起", self.began.elapsed().as_millis())); }
        let fg_now = unsafe { GetForegroundWindow() };
        let put_top = is_min || (tray_hide && (fg_now == h || (tray_fg && crate::taskbar::pid_of(fg_now) == std::process::id())));
        // 最小化（以及前台窗口点托盘收起）不会弹出「是否保存」对话框：直接把静止画面置顶盖住真窗口并等合成器刷新，
        // 窗口消失与动画开始之间完全无缝、不切换 Z 序
        let still = |g: &Gpu, cap: &Cap| g.lay(cap, mesh(s), 2.0, rad, 0.0, 1.0, |u, v| genie(b, s, 0.0, u, v));
        self.paint(|g| still(g, &cap))?;
        let vis_now = !gone(h);
        if !vis_now && tray_hide { return Ok(()); }
        // 画面垫在谁下面；None = 置顶。
        // 按在标题栏按钮上的从一开始就盖在最上面：松手到收起往往只有两三毫秒，来不及再换位置；而窗口一收起，
        // 系统就把下一个窗口提到最前，垫着的画面会被它挡住几帧，看着就是闪一下。画面是实时的、鼠标点得穿，盖着看不出来
        let mut under = if put_top || press { None } else { Some(h) };
        if vis_now {
            self.place(under);
            if put_top || tray_hide { self.beat(|g| still(g, &cap))?; }
        }
        *done = true;
        plain(c);
        let t = Instant::now();
        // 从松开鼠标（或发出命令）起最多等 1.2 秒（托盘收起 450 毫秒）
        let mut free = t;
        let mut rival: Option<Instant> = None;
        // 点标题栏按钮松手后，有的应用（Chrome）先把窗口清成一片空白，过一两帧才真正收起。
        // 所以松手的那一刻把画面定格；150 毫秒后它还在（点的不是最小化 / 关闭），就退到它下面接着等。
        // 0 = 还按着，画面实时更新；1 = 刚松手，画面定格；2 = 退到下面
        let (mut stage, mut lid) = (0u8, t);
        loop {
            if gone(h) { break; }
            if press && stage == 0 && !held() {
                (stage, lid) = (1, Instant::now());
            } else if stage == 1 && lid.elapsed() > Duration::from_millis(150) {
                (stage, under) = (2, Some(h));
            }
            self.place(under);
            // 弹出「是否保存」、取消点击、移动了窗口：都不做动画。按标题栏却没点按钮是常事，不记日志
            if (press || tray_hide) && held() { free = Instant::now(); }
            if free.elapsed() > Duration::from_millis(if tray_hide { 450 } else { 1200 }) || t.elapsed() > Duration::from_secs(5) { return if press { Ok(()) } else { skip(c, "窗口迟迟没有消失") }; }
            if frame(h).is_some_and(|n| n != b) {
                // 刚好在上一次检查之后收起的，边框也会变：那正是我们在等的
                if gone(h) { break; }
                return if press { Ok(()) } else { skip(c, "窗口移动或改了大小") };
            }
            // 别的命令在等：窗口多半马上就消失，再等一小会儿，不要白白丢掉这次动画
            match self.hurry() {
                Hurry::No => {}
                Hurry::Soon if rival.get_or_insert_with(Instant::now).elapsed() < Duration::from_millis(150) => {}
                _ => return if press { Ok(()) } else { skip(c, "窗口还没消失，先让给新的操作") },
            }
            if press || (tray_hide && held()) || !self.flights.is_empty() {
                if stage != 1 { let _ = cap.poll(self.gpu.as_ref().unwrap()); }
                self.paint(|g| still(g, &cap))?;
            } else {
                pump();
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        let minimized = unsafe { IsIconic(h) }.as_bool();
        // 最小化的：认领留给「开始最小化」的通知来用掉；关闭、隐藏的没有那条通知，现在就放开
        unclaim.0 = !minimized;
        // 最小化时收起着的 Dock 会探出来接，关闭时落到屏幕边缘
        let s = if minimized { peek(h.0 as isize); s } else { s.sunk() };
        let mut f = Flight::new(h, cap, b, s, rad, false);
        f.iconic = minimized;
        self.launch(f);
        Ok(())
    }

    /// 还在展开途中的窗口又要收起 / 关闭：真窗口一直藏着，等它消失后画面从现在的形状原路收回去
    fn fold(&mut self, c: &Cmd, i: usize, s: Spot, done: &mut bool) -> Result<()> {
        let h = self.flights[i].h;
        self.flights[i].pause = true;
        claim(Some(h));
        *done = true;
        plain(c);
        let (t, mut rival) = (Instant::now(), None::<Instant>);
        while !gone(h) {
            let hurry = self.hurry();
            let yield_now = hurry == Hurry::Now || hurry == Hurry::Soon && rival.get_or_insert_with(Instant::now).elapsed() > Duration::from_millis(150);
            // 没走成（弹出了「是否保存」、应用没理）：接着展开
            if yield_now || t.elapsed() > Duration::from_millis(1200) {
                claim(None);
                if let Some(f) = self.flights.iter_mut().find(|f| f.h == h && f.pause) { f.pause = false; }
                return skip(c, "窗口迟迟没有消失");
            }
            self.paint(|_| Ok(()))?;
        }
        let minimized = unsafe { IsIconic(h) }.as_bool();
        if !minimized { claim(None); }
        let Some(f) = self.flights.iter_mut().find(|f| f.h == h && f.pause) else { return Ok(()) };
        let t = f.t();
        // 真窗口已经看不见了，这时恢复它的透明度不会露出来
        f.hold = None;
        // 画面还没到手就又收起了：屏幕上什么都没有，不必再等
        if f.wait.is_some() { f.dead = true; return Ok(()); }
        (f.back, f.k, f.ms, f.pause, f.last, f.iconic) = (false, t.powf(1.0 / 1.25), span(false), false, None, minimized);
        f.s = if minimized { peek(h.0 as isize); s } else { s.sunk() };
        Ok(())
    }

    fn appear(&mut self, c: &Cmd, h: HWND, s: Spot, done: &mut bool) -> Result<()> {
        let (open, s, id) = (matches!(c, Cmd::Open(..)), s.sunk(), h.0 as isize);
        let taken = if open { take(id) } else { Some(false) };
        let Some(mut faded) = taken else {
            shield_down(id, false);
            return skip(c, "轮到时已超时放出");
        };
        // 从这里起不管怎么离开（关不掉系统动画、等不到画面、中途出错），真窗口的透明度都会恢复
        let fd = Fade(h);
        // 最小化时就由我们藏好了的：这次还原是我们自己发起的，不再等它露面的通知
        if !open { if let Some(f) = unprep(h) { faded = f && veiled(h); } }
        if !quiet(h, true) {
            if open { shield_down(id, false); }
            return skip(c, "关不掉系统动画");
        }
        let q = Quiet(h);
        let mut shielded = if open { shield_take(id) } else { false };
        if !open {
            if !faded && !stripper(h) { faded = fade(h, true); }
            // 背景遮罩是给藏不住、或者会自己改回透明度的窗口兜底的。有画面在飞时拍遮罩会把它们拍进去：
            // 藏得住的就不铺；非铺不可的，先让在飞的落地
            if (needs_shield(h) || !faded) && (!faded || self.flights.is_empty()) {
                self.rush()?;
                shielded = shield_up(id);
            }
            if !faded && !shielded { return skip(c, "藏不住：窗口自带透明效果或权限更高"); }
        }
        let shield = ShieldGuard(id, shielded);
        *done = true;
        let (was, asked) = unsafe { (GetForegroundWindow(), GetTickCount()) };
        plain(c);
        // 露面、取画面都由画面自己等（见 ready），这里马上去办下一条命令：一次还原十来个窗口也能一起展开
        let mut f = Flight::new(h, Cap::blank(h), Box4 { l: 0.0, t: 0.0, r: 1.0, b: 1.0 }, s, 0.0, true);
        (f.shielded, f.faded) = (shielded, faded);
        f.wait = Some(Wait { since: Instant::now(), seen: None, tried: None, src: h, kind: if open { "打开" } else { "还原" }, coming: None, was: (!open).then_some(was), asked });
        // 真窗口的恢复交给画面：播完时先恢复它，画面再盖一会儿才撤，最后撤遮罩
        f.hold = Some(Hold { fade: Some(fd), shield, _quiet: q });
        self.launch(f);
        Ok(())
    }

    fn drag(&mut self, h: HWND) -> Result<()> {
        if !there(h) || layered(h) { return Ok(()); }
        let Some(b0) = frame(h) else { return Ok(()) };
        let zoomed = unsafe { IsZoomed(h) }.as_bool();
        let mut cap = self.grab(h)?;
        // 等到确实在移动；只改大小的不处理
        let mut b = loop {
            if !moving(h) || self.hurry() != Hurry::No { return Ok(()); }
            let _ = cap.poll(self.gpu.as_ref().unwrap());
            if let Some(n) = frame(h).filter(|n| *n != b0) {
                if !zoomed && ((n.w() - b0.w()).abs() > 1.0 || (n.h() - b0.h()).abs() > 1.0) { return Ok(()); }
                if cap.tex.is_some() { break n; }
            }
            self.rest(8)?;
        };
        let mut p = POINT::default();
        unsafe { let _ = GetCursorPos(&mut p); }
        let grab = (((p.x as f32 - b.l) / b.w()).clamp(0.0, 1.0), ((p.y as f32 - b.t) / b.h()).clamp(0.0, 1.0));
        let mut j = Jelly::new(b, grab);
        let soft = 22.0 * unsafe { GetDpiForWindow(h) }.max(96) as f32 / 96.0;
        let quieted = quiet(h, true).then(|| Quiet(h));
        let paint = |g: &Gpu, cap: &Cap, j: &Jelly| g.lay(cap, (COLS * 2, ROWS * 2), soft, Self::radius(h), 0.28, 1.0, |u, v| j.pos(u, v));
        self.paint(|g| paint(g, &cap, &j))?;
        // 不置顶，紧贴在被拖动的窗口上方：Dock 和顶栏仍在最上面
        let above = Some(unsafe { GetWindow(h, GW_HWNDPREV) }.ok().filter(|p| unsafe { GetWindowLongW(*p, GWL_EXSTYLE) } as u32 & WS_EX_TOPMOST.0 == 0).unwrap_or(HWND_TOP));
        self.place(above);
        if !fade(h, true) { return Ok(()); }
        let fd = Fade(h);
        let (mut last, mut free) = (Instant::now(), None);
        loop {
            if !there(h) || self.hurry() != Hurry::No { break; }
            if let Some(n) = frame(h) { b = n; }
            let now = Instant::now();
            let calm = j.step(b, (now - last).as_secs_f32());
            last = now;
            if moving(h) { free = None; } else {
                let t = *free.get_or_insert(now);
                if calm || t.elapsed() > Duration::from_millis(900) { break; }
            }
            let _ = cap.poll(self.gpu.as_ref().unwrap());
            self.place(above);
            self.paint(|g| paint(g, &cap, &j))?;
        }
        drop(fd);
        drop(quieted);
        // 真窗口恢复后画面再盖一会儿，等它重画好；按时间算，高刷新率的屏幕上也够
        let (t, mut n) = (Instant::now(), 0);
        while n < 2 || t.elapsed() < LINGER { self.beat(|g| paint(g, &cap, &j))?; n += 1; }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const W: Box4 = Box4 { l: 200.0, t: 100.0, r: 1000.0, b: 700.0 };
    const S: Spot = Spot { x: 1300.0, y: 1400.0, w: 60.0, side: 0, off: 0.0 };

    #[test]
    fn sifts_repeats() {
        let f = Fx { cur: (7, Cmd::Min(7, S).kind()), ..Fx::new(channel().1) };
        // 同一个窗口：重复的最小化、途中又按到标题栏，都不要；还原、关闭要
        assert!(f.sift(Cmd::Min(7, S)).is_none() && f.sift(Cmd::Press(7, S)).is_none());
        assert!(f.sift(Cmd::Restore(7, S)).is_some() && f.sift(Cmd::Close(7, S)).is_some());
        // 别的窗口照收
        assert!(f.sift(Cmd::Min(8, S)).is_some() && f.sift(Cmd::Quit).is_some());
        // 晃动途中按标题栏按钮不算重复
        let f = Fx { cur: (0, 5), ..f };
        assert!(f.sift(Cmd::Drag(0)).is_some() && f.sift(Cmd::Press(0, S)).is_some());
        // 预热不排队，记下来等空了再办；不带窗口的不顶掉带窗口的
        let mut f = f;
        assert!(f.take_in(Cmd::Warm(9)).is_none() && f.take_in(Cmd::Warm(0)).is_none() && f.want == Some(9));
        assert!(f.take_in(Cmd::Min(8, S)).is_some());
    }
    #[test]
    fn crops() {
        // 4×3，每个像素的蓝色是序号
        let px: Vec<u8> = (0..12u8).flat_map(|i| [i, 0, 0, 0]).collect();
        assert_eq!(crop(&px, (4, 3), [1, 0, 3, 2]), Some((2, 2, vec![1, 0, 0, 255, 2, 0, 0, 255, 5, 0, 0, 255, 6, 0, 0, 255], false)));
        assert_eq!(crop(&[[0; 8], [9; 8]].concat(), (4, 1), [0, 0, 4, 1]).map(|x| x.3), Some(true));
        // 超出的部分截掉；空的、纯色的不要
        assert_eq!(crop(&px, (4, 3), [-5, 2, 9, 9]).map(|x| (x.0, x.1)), Some((4, 1)));
        assert_eq!(crop(&px, (4, 3), [3, 0, 3, 2]), None);
        assert_eq!(crop(&[7; 48], (4, 3), [0, 0, 4, 3]), None);
    }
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
    fn genie_flows_sideways() {
        // 左右两边的 Dock：开头是原样，结尾整个收在图标上；横向次序不乱，并且不越过图标
        for (side, x) in [(1, 30.0), (2, 1900.0)] {
            let s = Spot { x, y: 600.0, side, ..S };
            for i in 0..=10 {
                let q = i as f32 / 10.0;
                for (u, v) in [(0.0, q), (1.0, q), (q, 0.0), (q, 1.0)] {
                    let a = genie(W, s, 0.0, u, v);
                    assert!((a.0 - (W.l + W.w() * u)).abs() < 0.01 && (a.1 - (W.t + W.h() * v)).abs() < 0.01, "{side} {a:?}");
                    let z = genie(W, s, 1.0, u, v);
                    assert!((z.0 - x).abs() < 0.5 && (z.1 - (570.0 + 60.0 * v)).abs() < 0.5, "{side} {z:?}");
                }
            }
            for k in 0..=40 {
                let xs: Vec<f32> = (0..=40).map(|i| genie(W, s, k as f32 / 40.0, i as f32 / 40.0, 0.5).0).collect();
                assert!(xs.windows(2).all(|x| x[1] >= x[0] - 0.01) && xs.iter().all(|p| if side == 1 { *p >= x - 0.01 } else { *p <= x + 0.01 }), "{side} {k}");
            }
        }
    }
    #[test]
    fn dirty_area() {
        // 画布 200×100：左上角 (50, 20) 到 (100, 60)，四周多留 2；超出的截掉；全在外面时没有
        let v = |x: f32, y: f32| [x / 200.0 * 2.0 - 1.0, 1.0 - y / 100.0 * 2.0, 0.0, 0.0];
        let near = |r: Option<RECT>, w: [i32; 4]| r.is_some_and(|r| [r.left, r.top, r.right, r.bottom].iter().zip(w).all(|(a, b)| (a - b).abs() <= 1));
        assert!(near(extent(&[v(50.0, 20.0), v(100.0, 60.0)], (200.0, 100.0)), [48, 18, 102, 62]));
        assert!(near(extent(&[v(-50.0, 20.0), v(300.0, 160.0)], (200.0, 100.0)), [0, 18, 200, 100]));
        assert!(extent(&[v(-50.0, 20.0), v(-10.0, 60.0)], (200.0, 100.0)).is_none());
    }
    #[test]
    fn sinks_to_edge() {
        let s = Spot { off: 25.0, ..S };
        assert_eq!([0, 1, 2].map(|side| { let p = Spot { side, ..s }.sunk(); (p.x, p.y, p.off) }), [(1300.0, 1425.0, 0.0), (1275.0, 1400.0, 0.0), (1325.0, 1400.0, 0.0)]);
    }
    #[test]
    fn keeps_only_min_and_close() {
        // 系统标题栏照窗口的回答；自绘的答客户区，看位置
        assert!(keeps(HTMINBUTTON, 60.0) && keeps(HTCLOSE, 60.0) && !keeps(HTMAXBUTTON, 20.0) && !keeps(HTCAPTION, 120.0));
        assert_eq!([20.0, 70.0, 120.0, 400.0].map(|x| keeps(HTCLIENT, x)), [true, false, true, false]);
    }
    /// 真的建一个窗口：cargo test live_release -- --ignored
    #[test] #[ignore]
    fn live_release() {
        unsafe {
            unsafe extern "system" fn p(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT { unsafe { DefWindowProcW(h, m, w, l) } }
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(p), lpszClassName: w!("DGRelease"), ..Default::default() });
            let h = CreateWindowExW(WS_EX_NOACTIVATE, w!("DGRelease"), w!("r"), WS_OVERLAPPEDWINDOW, 300, 200, 420, 320, None, None, None, None).unwrap();
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            let v = [h.0 as isize];
            tend(&v); tend(&v);
            assert!(calmed(h));
            // 按在标题栏上：马上还回去，这期间不接手，过后再接手
            release(h);
            assert!(!calmed(h));
            tend(&v); tend(&v); tend(&v);
            assert!(!calmed(h));
            std::thread::sleep(REST + Duration::from_millis(100));
            tend(&v); tend(&v);
            assert!(calmed(h));
            tend(&[]);
            assert!(!calmed(h));
            let _ = DestroyWindow(h);
        }
    }
    #[test]
    fn picks_fitting_box() {
        let snapped = Box4 { l: 0.0, t: 0.0, r: 960.0, b: 1040.0 };
        assert_eq!(pick_box(&[W, snapped], (960, 1040)), Some(snapped));
        assert_eq!(pick_box(&[W, snapped], (802, 599)), Some(W));
        assert_eq!(pick_box(&[W, snapped], (300, 200)), None);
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
    #[test]
    fn press_dedup() {
        assert!(press_allowed((0, 0), 10, 1000));
        assert!(!press_allowed((10, 1000), 10, 1005));
        assert!(!press_allowed((10, 1000), 10, 1249));
        assert!(press_allowed((10, 1000), 10, 1250));
        assert!(press_allowed((10, 1000), 20, 1005));
        assert!(allow_press(99, 5000) && !allow_press(99, 5050) && allow_press(99, 5300));
    }
    #[test]
    fn prep_states() {
        assert!(can_prep(false, false));
        assert!(can_prep(true, true));
        assert!(!can_prep(true, false));
    }
    /// 藏起来的画布不能留在应用窗口前面，否则 Win+D 恢复时会把应用窗口带成置顶。全用自己的隐藏窗口，不碰桌面
    #[test]
    fn hidden_canvas_leaves_app_windows() {
        let make = |ex| unsafe { CreateWindowExW(ex | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, w!("Static"), PCWSTR::null(), WS_POPUP, 0, 0, 0, 0, None, None, None, None) }.unwrap();
        let (app, canvas) = (make(WINDOW_EX_STYLE(0)), make(WS_EX_TOPMOST));
        let topmost = |h| style(h) as u32 & WS_EX_TOPMOST.0 != 0;
        assert!(topmost(canvas));
        park(canvas);
        let (mut h, mut below) = (app, false);
        while let Ok(n) = unsafe { GetWindow(h, GW_HWNDNEXT) } { if n == canvas { below = true; break; } h = n; }
        let flags = (topmost(canvas), topmost(app), unsafe { IsWindowVisible(canvas) }.as_bool());
        unsafe { let _ = DestroyWindow(canvas); let _ = DestroyWindow(app); }
        assert!(below, "画布还排在应用窗口前面");
        assert_eq!(flags, (false, false, false));
    }
    #[test]
    fn hold_decisions() {
        assert_eq!(hold_action(true, true, false, true, 0), HoldAct::Use);
        assert_eq!(hold_action(true, true, true, true, 0), HoldAct::Use);
        assert_eq!(hold_action(false, true, true, true, 0), HoldAct::Use);
        assert_eq!(hold_action(false, true, false, true, 0), HoldAct::Use);
        assert_eq!(hold_action(true, false, true, false, 0), HoldAct::ShieldedUse);
        assert_eq!(hold_action(true, false, true, true, 0), HoldAct::ShieldedUse);
        assert_eq!(hold_action(false, false, true, false, 0), HoldAct::ShieldedUse);
        assert_eq!(hold_action(true, false, false, false, 0), HoldAct::LateVeil);
        assert_eq!(hold_action(true, false, false, true, 0), HoldAct::Shy);
        assert_eq!(hold_action(true, false, false, false, LATE + 1), HoldAct::Shy);
        assert_eq!(hold_action(false, false, false, false, LATE), HoldAct::LateVeil);
        assert_eq!(hold_action(false, false, false, false, LATE + 1), HoldAct::Skip);
        assert_eq!(hold_action(false, false, false, true, 0), HoldAct::Skip);
    }
    #[test]
    fn shield_rect_cover() {
        let outer = RECT { left: 100, top: 80, right: 500, bottom: 400 };
        assert!(rect_covers(outer, Box4 { l: 110.0, t: 90.0, r: 490.0, b: 390.0 }));
        assert!(rect_covers(outer, Box4 { l: 98.0, t: 78.0, r: 502.0, b: 402.0 }));
        assert!(!rect_covers(outer, Box4 { l: 90.0, t: 90.0, r: 490.0, b: 390.0 }));
        assert!(!rect_covers(outer, Box4 { l: 110.0, t: 90.0, r: 510.0, b: 390.0 }));
    }
    #[test]
    fn exe_match_rules() {
        assert!(exe_matches(r"C:\Apps\Foo.exe", r"c:\apps\foo.exe"));
        assert!(!exe_matches(r"C:\Other\Foo.exe", r"C:\Apps\Foo.exe"));
        assert!(exe_matches(r"C:\Apps\Foo.exe", "foo.exe"));
        assert!(!exe_matches(r"C:\Apps\Bar.exe", "foo.exe"));
    }
}
