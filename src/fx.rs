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
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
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
    Quit,
}
impl Cmd {
    fn win(&self) -> isize { match self { Cmd::Min(h, _) | Cmd::Close(h, _) | Cmd::Press(h, _) | Cmd::TrayHide(h, _, _) | Cmd::Restore(h, _) | Cmd::Open(h, _) | Cmd::Drag(h) | Cmd::Shrink(h, _) => *h, Cmd::Quit => 0 } }
    /// 种类编号：最小化、关闭排在 PRESS 之前
    fn kind(&self) -> u8 { match self { Cmd::Min(..) => 0, Cmd::Close(..) => 1, Cmd::Press(..) => PRESS, Cmd::Restore(..) => 3, Cmd::Open(..) => 4, Cmd::Drag(..) => 5, Cmd::Quit => 6, Cmd::Shrink(..) => 7, Cmd::TrayHide(..) => TRAY_HIDE } }
}
const PRESS: u8 = 2;
const TRAY_HIDE: u8 = 8;
/// 正在做的动画该不该给新命令让位
#[derive(Clone, Copy, PartialEq)]
enum Hurry { No, /** 加快收尾 */ Soon, /** 立即结束 */ Now }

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
    let ok = unsafe { DwmSetWindowAttribute(h, DWMWA_TRANSITIONS_FORCEDISABLED, &v as *const _ as _, 4) }.is_ok();
    if on && ok && !calmed(h) {
        unsafe { let _ = SetPropW(h, QUIET, Some(HANDLE(1 as _))); }
    }
    ok
}
/// 离开作用域时必定恢复
struct Quiet(HWND);
impl Drop for Quiet { fn drop(&mut self) { quiet(self.0, false); } }
struct Fade(HWND);
impl Drop for Fade { fn drop(&mut self) { fade(self.0, false); } }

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
/// 兜底监听标题栏右上角左键按下：部分自绘标题栏框架（如 GPUI）会吞掉 WM_NCLBUTTONDOWN 而不调 SetCapture，
/// 收不到 EVENT_SYSTEM_CAPTURESTART。回调内不做锁、SendMessage 或耗时操作，只异步投递 NOTE_PRESS。
unsafe extern "system" fn mouse_ll(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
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
fn mouse_look() {
    let t = MOUSE_TID.load(Ordering::SeqCst);
    if t != 0 { unsafe { let _ = PostThreadMessageW(t, EYE_LOOK, WPARAM(0), LPARAM(0)); } }
}
fn mouse_watch() {
    if cfg!(feature = "shot") { return; }
    let _ = std::thread::Builder::new().name("mouse".into()).stack_size(128 * 1024).spawn(|| unsafe {
        let mut m = MSG::default();
        // 先有消息队列，别人才能发消息过来
        let _ = PeekMessageW(&mut m, None, WM_USER, WM_USER, PM_NOREMOVE);
        MOUSE_TID.store(windows::Win32::System::Threading::GetCurrentThreadId(), Ordering::SeqCst);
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
            } else if m.message == WM_INPUT {
                click(HRAWINPUT(m.lParam.0 as _));
                DispatchMessageW(&m);
            } else if m.hwnd.0.is_null() && m.message == EYE_OFF {
                listen(false);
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
        let shielded = if needs_shield(h) { shield_up(id) } else { false };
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
        // 已经藏好的一直留到它露面：收在托盘里的应用（ChatGPT、飞书）隔多久再打开都接得住。
        // 万一漏掉了「显示了」的通知，由 sweep() 兜底放出来
        if unsafe { !can_prep(shown(h), IsIconic(h).as_bool()) } || done || t.elapsed() > WAIT { continue; }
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
        if ARMED.load(Ordering::Relaxed) && !shown(h) && maybe_main(h) && style(h) as u32 & WS_EX_TOPMOST.0 == 0 && quiet(h, true) {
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
fn tune(h: HWND) { listen(ARMED.load(Ordering::Relaxed) && !h.0.is_null() && framed(h)); }
// ---------- 不经过我们的最小化 ----------
// Win+D、Win+↓、应用自己收起：收到通知时窗口已经没了，系统动画也已开始。
// 所以平时就关掉看得见的窗口的系统过渡（打上标记，退出、关掉神奇效果、异常退出后都会还原），
// 收到通知的瞬间在原处顶上一个替身：自己的空窗口，里面是系统保留的那个窗口最后的画面（DWM 缩略图）。
// 动画线程从替身取得画面后接着播。

/// 预先关掉了系统过渡的标记
const CALM: PCWSTR = w!("DeskGlaze.Calm");
fn calmed(h: HWND) -> bool { unsafe { !GetPropW(h, CALM).0.is_null() } }
fn calm(h: HWND, on: bool) -> bool {
    unsafe {
        if on {
            // 先打标记再关，中途退出也找得回来
            if SetPropW(h, CALM, Some(HANDLE(1 as _))).is_err() { return false; }
            if quiet(h, true) { return true; }
        }
        let _ = RemovePropW(h, CALM);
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
    let wins = &wins.iter().copied().filter(|h| tasks::title_of(hw(*h)) == "DeskGlazeProbe").collect::<Vec<_>>()[..];
    let mut c = CALMED.lock().unwrap();
    let (old, seen) = std::mem::take(&mut *c);
    let flying = |h: isize| STAND.lock().unwrap().iter().any(|s| s.win == h);
    for (h, b) in old {
        let w = hw(h);
        if wins.contains(&h) && there(w) { c.0.push((h, frame(w).unwrap_or(b))); } else if flying(h) { c.0.push((h, b)); } else { calm(w, false); }
    }
    for h in wins {
        let w = hw(*h);
        if c.0.iter().any(|x| x.0 == *h) || !there(w) || loose(*h) { continue; }
        // 刚露面或刚还原的，等系统动画播完再接手
        if !seen.contains(h) { c.1.push(*h); continue; }
        if let Some(b) = frame(w) { if calm(w, true) { c.0.push((*h, b)); } }
    }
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
const CROWD: usize = 10;
/// 不做动画了，撤掉替身
pub fn leave(h: isize) { for s in STAND.lock().unwrap().iter_mut().filter(|s| s.win == h) { s.done = true; } }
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
fn claimed(h: HWND) -> bool { CLAIM.lock().unwrap().is_some_and(|c| c.0 == h.0 as isize && c.1.elapsed() < Duration::from_secs(6)) }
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
    if obj != 0 || !ARMED.load(Ordering::Relaxed) || !calmed(h) || claimed(h) { return; }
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
    // 点的是后台窗口：正是按下的那一下把它带到了前台，那时还没开始听
    if EARS.load(Ordering::Relaxed) && held() && on_buttons(h) { press(h); }
}
/// 一条原始鼠标输入：左键按在这类窗口的标题栏按钮上就通知界面
unsafe fn click(raw: HRAWINPUT) {
    let (mut b, mut n, hd) = ([0u64; 8], 64u32, size_of::<RAWINPUTHEADER>());
    if GetRawInputData(raw, RID_INPUT, Some(b.as_mut_ptr() as _), &mut n, hd as u32) == u32::MAX { return; }
    let p = b.as_ptr() as *const u8;
    // 开头是类型，0 = 鼠标；按键标志在鼠标数据的第 4 字节：1 = 左键按下，4 = 右键按下（左右键互换时用它）
    let down = if GetSystemMetrics(SM_SWAPBUTTON) != 0 { 4 } else { 1 };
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
            // 着色器只编译一次：空闲十几秒就会释放显卡资源，下次动画重建时不必再编译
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

    /// 画一帧并等待显示器刷新
    fn draw(&self, c: &Cap, grid: (usize, usize), pad: f32, radius: f32, shade: f32, alpha: f32, pos: impl Fn(f32, f32) -> (f32, f32)) -> Result<()> {
        if c.tex.is_none() { return Ok(()); }
        self.clear();
        self.lay(c, grid, pad, radius, shade, alpha, pos)?;
        self.present()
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
        unsafe { self.chain.Present(1, DXGI_PRESENT(0)).ok() }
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
impl Drop for Live { fn drop(&mut self) { let _ = self.session.Close(); let _ = self.pool.Close(); } }

/// 一个窗口的画面。Windows 10 去不掉实时捕获的黄色边框，那里没有 live，只拍一张
/// fresh：窗口刚露面，可能还没画好，还能再等几次
struct Cap { hwnd: HWND, fresh: u32, live: Option<Live>, tex: Option<(ID3D11Texture2D, ID3D11ShaderResourceView, u32, u32)>, size: (i32, i32) }
impl Cap {
    fn new(g: &Gpu, h: HWND) -> Result<Cap> {
        if crate::sys::win10() { return Ok(Cap { hwnd: h, fresh: 0, live: None, tex: None, size: (0, 0) }); }
        let f = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem = unsafe { f.CreateForWindow(h)? };
        let asked = item.Size()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&g.winrt, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, asked)?;
        let session = pool.CreateCaptureSession(&item)?;
        let _ = session.SetIsCursorCaptureEnabled(false);
        // 去不掉黄色边框的旧系统上不做动画，免得难看
        session.SetIsBorderRequired(false)?;
        session.StartCapture()?;
        Ok(Cap { hwnd: h, fresh: 0, live: Some(Live { pool, session, asked }), tex: None, size: (0, 0) })
    }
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
    fn wait(&mut self, g: &Gpu, ms: u64) -> Result<bool> {
        let t = Instant::now();
        while !self.poll(g)? {
            if t.elapsed() > Duration::from_millis(ms) { return Ok(false); }
            std::thread::sleep(Duration::from_millis(if self.live.is_some() { 2 } else { 20 }));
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

/// queue：动画期间收到、还没轮到的命令；cur：正在做的那条的（窗口, 种类）
struct Fx { rx: Receiver<Cmd>, gpu: Option<Gpu>, queue: std::collections::VecDeque<Cmd>, cur: (isize, u8), /** 这条命令何时轮到 */ began: Instant }
/// 显卡资源空闲这么久才释放：留久一点，隔一会儿再点标题栏按钮时不必重建，赶得上手速
const IDLE: Duration = Duration::from_secs(12);

fn plain(c: &Cmd) {
    // 自检时还原窗口不抢主人的焦点
    #[cfg(feature = "shot")]
    if let Cmd::Restore(h, _) = c { unsafe { let _ = ShowWindowAsync(hw(*h), SW_SHOWNOACTIVATE); } return; }
    match c { Cmd::Min(h, _) => tasks::minimize(*h), Cmd::Close(h, _) => tasks::close(*h), Cmd::Restore(h, _) => tasks::activate(*h), Cmd::Shrink(h, _) => leave(*h), _ => {} }
}

fn run(rx: Receiver<Cmd>) {
    unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
    let mut f = Fx { rx, gpu: None, queue: Default::default(), cur: (0, 0), began: Instant::now() };
    let mut idle = Instant::now();
    loop {
        f.cur = (0, 0);
        let c = match f.queue.pop_front() {
            Some(c) => c,
            None => {
                let c = if f.gpu.is_some() {
                    // 覆盖层还在时要继续处理窗口消息，否则会拖慢系统广播
                    match f.rx.recv_timeout(Duration::from_millis(40)) {
                        Ok(c) => c,
                        Err(RecvTimeoutError::Timeout) => { pump(); if idle.elapsed() > IDLE { f.gpu = None; } continue; }
                        Err(_) => return,
                    }
                } else { match f.rx.recv() { Ok(c) => c, Err(_) => return } };
                match f.sift(c) { Some(c) => c, None => continue }
            }
        };
        if matches!(c, Cmd::Quit) { return; }
        f.cur = (c.win(), c.kind());
        f.began = Instant::now();
        // 屏幕布局变了：重建覆盖层
        if f.gpu.as_ref().is_some_and(|g| g.area != screen()) { f.gpu = None; }
        if f.gpu.is_none() {
            match Gpu::new() { Ok(g) => f.gpu = Some(g), Err(e) => { log(&format!("动画不可用: {e}")); plain(&c); continue; } }
        }
        let mut done = false;
        #[allow(clippy::let_and_return)]
        let r = f.play(&c, &mut done);
        if let Some(g) = &f.gpu { g.hide(); }
        if let Err(e) = r { let _ = skip(&c, &format!("中途出错 {e}")); f.gpu = None; }
        // 无论动画成败，主人要的操作必须执行，且只执行一次
        if !done { plain(&c); }
        idle = Instant::now();
    }
}

impl Fx {
    /// 新来的命令要不要。不要的两种：
    /// 同一个窗口的重复操作（连点 Dock 时前台窗口还没更新，会再发一次最小化；最小化、关闭途中又按到它的标题栏）；
    /// 鼠标并没有按在标题栏按钮上
    fn sift(&self, c: Cmd) -> Option<Cmd> {
        let (h, k) = (c.win(), c.kind());
        if h != 0 && h == self.cur.0 && (k == self.cur.1 || k == PRESS && (self.cur.1 < PRESS || self.cur.1 == TRAY_HIDE)) { return None; }
        if k == PRESS && !pressed(hw(h)) { return None; }
        Some(c)
    }
    /// 收下新来的命令排队，并告诉正在做的动画要不要让位。
    /// 按在标题栏按钮上的等不起：松手前就得备好画面，立即让；其余的只需加快收尾
    fn hurry(&mut self) -> Hurry {
        while let Ok(c) = self.rx.try_recv() { if let Some(c) = self.sift(c) { self.queue.push_back(c); } }
        if self.queue.iter().any(|c| matches!(c, Cmd::Press(..) | Cmd::Quit)) { Hurry::Now } else if self.queue.is_empty() { Hurry::No } else { Hurry::Soon }
    }
    fn play(&mut self, c: &Cmd, done: &mut bool) -> Result<()> {
        match c {
            Cmd::Min(h, s) | Cmd::Close(h, s) | Cmd::Press(h, s) | Cmd::TrayHide(h, s, _) => self.vanish(c, hw(*h), *s, done),
            Cmd::Restore(h, s) | Cmd::Open(h, s) => self.appear(c, hw(*h), *s, done),
            Cmd::Drag(h) => self.drag(hw(*h)),
            Cmd::Shrink(..) => { *done = true; self.shrink(c) }
            Cmd::Quit => Ok(()),
        }
    }

    /// 已经最小化的窗口：从替身取画面，一起收进各自的图标。Win+D 时一下来好几个
    fn shrink(&mut self, c: &Cmd) -> Result<()> {
        struct Fly { h: isize, s: Spot, b: Box4, rad: f32, cap: Cap }
        /// 怎么离开都撤掉替身
        struct Out(Vec<isize>);
        impl Drop for Out { fn drop(&mut self) { for h in &self.0 { leave(*h); } } }
        let Cmd::Shrink(h, s) = c else { return Ok(()) };
        let mut all = vec![(*h, *s)];
        let t = Instant::now();
        // 每个替身都会有一条命令跟着来，等齐了一起飞
        loop {
            self.hurry();
            let (more, rest): (Vec<_>, Vec<_>) = self.queue.drain(..).partition(|c| matches!(c, Cmd::Shrink(..)));
            self.queue = rest.into();
            for c in more { if let Cmd::Shrink(h, s) = c { if !all.iter().any(|x| x.0 == h) { all.push((h, s)); } } }
            let due = STAND.lock().unwrap().iter().filter(|s| !s.done && !all.iter().any(|x| x.0 == s.win)).count();
            if due == 0 || !self.queue.is_empty() || t.elapsed() > Duration::from_millis(80) { break; }
            std::thread::sleep(Duration::from_millis(3));
        }
        let _out = Out(all.iter().map(|x| x.0).collect());
        unsafe { let _ = DwmFlush(); }
        let g = self.gpu.as_ref().unwrap();
        let mut fly: Vec<Fly> = vec![];
        for (h, s) in all {
            let Some((host, b, flat)) = STAND.lock().unwrap().iter().find(|x| x.win == h && !x.done).map(|x| (hw(x.host), x.b, x.flat)) else { continue };
            let Ok(mut cap) = Cap::new(g, host) else { continue };
            // Windows 10 上直接拍屏幕：先把它的替身提到最前，免得拍到别的替身
            if cap.live.is_none() {
                unsafe { let _ = SetWindowPos(host, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS); let _ = DwmFlush(); let _ = DwmFlush(); }
                if let Some((w, t, px)) = blit(b) { cap.put(g, (w, t), &px)?; }
            }
            fly.push(Fly { h, s, b, rad: if flat || crate::sys::win10() { 0.0 } else { Self::radius(hw(h)) }, cap });
        }
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(250) {
            let mut all = true;
            for f in fly.iter_mut().filter(|f| f.cap.live.is_some()) { all &= f.cap.poll(g)?; }
            if all { break; }
            std::thread::sleep(Duration::from_millis(2));
        }
        fly.retain(|f| f.cap.tex.is_some());
        if fly.is_empty() { return skip(c, "没拿到替身的画面"); }
        for f in &fly { peek(f.h); }
        let ms = 430.0 * 100.0 / SPEED.load(Ordering::Relaxed).clamp(50, 200) as f32;
        let (mut k, mut last, mut first) = (0.0f32, Instant::now(), true);
        loop {
            pump();
            // 又被还原了的（再按一次 Win+D）立即让开
            fly.retain(|f| first || unsafe { IsIconic(hw(f.h)) }.as_bool());
            let (hurry, now) = (self.hurry(), Instant::now());
            if !first { k = if hurry == Hurry::Now { 1.0 } else { (k + (now - last).as_secs_f32() * 1000.0 / ms * if hurry == Hurry::Soon { 4.0 } else { 1.0 }).min(1.0) }; }
            last = now;
            let (g, p) = (self.gpu.as_ref().unwrap(), k.powf(1.25));
            g.clear();
            for f in &fly { g.lay(&f.cap, mesh(f.s), 2.0, f.rad, 0.0, ((1.0 - p) / 0.08).min(1.0), |u, v| genie(f.b, f.s, p, u, v))?; }
            g.present()?;
            if first {
                g.show(None);
                // 我们的画面上了屏再撤替身
                unsafe { let _ = DwmFlush(); }
                for f in &fly { leave(f.h); }
                (first, last) = (false, Instant::now());
            }
            if k >= 1.0 || fly.is_empty() { break; }
        }
        if tasks::shots_enabled() { if let Some(g) = &self.gpu { for f in &fly { g.save_shot(hw(f.h), &f.cap); } } }
        Ok(())
    }
    fn radius(h: HWND) -> f32 { if crate::sys::win10() || unsafe { IsZoomed(h) }.as_bool() { 0.0 } else { 8.0 * unsafe { GetDpiForWindow(h) }.max(96) as f32 / 96.0 } }

    /// 沿神奇曲线走一遍；有新命令在等时四倍速收尾，等不起的立即跳到终点
    fn genie(&mut self, cap: &mut Cap, h: HWND, mut b: Box4, s: Spot, rad: f32, back: bool, shielded: bool, faded: bool) -> Result<()> {
        let ms = if back { 400.0 } else { 430.0 } * 100.0 / SPEED.load(std::sync::atomic::Ordering::Relaxed).clamp(50, 200) as f32;
        let (mut k, mut last) = (0.0f32, Instant::now());
        let mut marked = false;
        loop {
            pump();
            let (now, hurry) = (Instant::now(), self.hurry());
            k = if hurry == Hurry::Now { 1.0 } else { (k + (now - last).as_secs_f32() * 1000.0 / ms * if hurry == Hurry::Soon { 4.0 } else { 1.0 }).min(1.0) };
            last = now;
            let end = k >= 1.0;
            let g = self.gpu.as_ref().unwrap();
            // 最小化收起动画期间窗口已离屏，冻结最后一帧供动画结束存作预览，避免被空帧覆盖
            if back || !gone(h) { let _ = cap.poll(g); }
            if back {
                let v = veiled(h);
                if !v {
                    if faded && !marked {
                        miss("展开", h, &format!("动画途中透明度被改了（{}）", veil_note(h)));
                        mark_strip(h);
                        marked = true;
                    }
                    if !shielded {
                        return Ok(());
                    }
                }
                if let Some(n) = frame(h).filter(|_| there(h)) {
                    b = n;
                    if !v && shielded && !shield_covers(h.0 as isize, b) {
                        return Ok(());
                    }
                }
            }
            // 收起：由慢到快；展开：由快到慢
            let t = if end { if back { 0.0 } else { 1.0 } } else if back { (1.0 - k).powf(1.6) } else { k.powf(1.25) };
            g.draw(cap, mesh(s), 2.0, rad, 0.0, ((1.0 - t) / 0.08).min(1.0), |u, v| genie(b, s, t, u, v))?;
            if end { return Ok(()); }
        }
    }

    fn vanish(&mut self, c: &Cmd, h: HWND, s: Spot, done: &mut bool) -> Result<()> {
        let press = matches!(c, Cmd::Press(..));
        let tray_hide = matches!(c, Cmd::TrayHide(..));
        let tray_fg = matches!(c, Cmd::TrayHide(_, _, true));
        let is_min = matches!(c, Cmd::Min(..));
        if !there(h) { return skip(c, if press { "还没备好画面，窗口已经收起" } else { "窗口已经不在" }); }
        let Some(b) = frame(h) else { return skip(c, "取不到窗口边框") };
        let rad = Self::radius(h);
        // 尽早关掉系统自带过渡动画，避免等待首帧捕获期间先闪一次原生动画
        if !quiet(h, true) { return skip(c, "关不掉系统动画"); }
        let _q = Quiet(h);
        let g = self.gpu.as_ref().unwrap();
        let mut cap = Cap::new(g, h)?;
        if !cap.wait(g, 250)? { return skip(c, "250 毫秒内没拿到窗口画面"); }
        // 点标题栏按钮时窗口何时收起由应用决定。备好之前它就收起了：系统动画已经播了一段，
        // 这时再盖上完整的画面播我们的，看起来就是先缩了一下又闪回来，所以不播
        claim(Some(h));
        /// 没等到它消失就离开：以后再收起时照常用替身
        struct Free(bool);
        impl Drop for Free { fn drop(&mut self) { if self.0 { claim(None); } } }
        let mut unclaim = Free(true);
        if gone(h) { return skip(c, &format!("备好画面用了 {} 毫秒，窗口已先一步收起", self.began.elapsed().as_millis())); }
        let fg_now = unsafe { GetForegroundWindow() };
        let put_top = is_min || (tray_hide && (fg_now == h || (tray_fg && crate::taskbar::pid_of(fg_now) == std::process::id())));
        // 最小化（以及前台窗口点托盘收起）不会弹出「是否保存」对话框：直接把静止画面置顶盖住真窗口并等合成器刷新，
        // 窗口消失与动画开始之间完全无缝、不切换 Z 序
        g.draw(&cap, mesh(s), 2.0, rad, 0.0, 1.0, |u, v| genie(b, s, 0.0, u, v))?;
        let vis_now = !gone(h);
        if !vis_now && tray_hide { return Ok(()); }
        if vis_now {
            if put_top {
                g.show(None);
                unsafe { let _ = DwmFlush(); }
            } else {
                g.show(Some(h));
                if tray_hide { unsafe { let _ = DwmFlush(); } }
            }
        }
        *done = true;
        plain(c);
        let t = Instant::now();
        // 从松开鼠标（或发出命令）起最多等 1.2 秒（托盘收起 450 毫秒）
        let mut free = t;
        let mut rival: Option<Instant> = None;
        // 点标题栏按钮松手后，有的应用（Chrome）先把窗口清成一片空白，过一两帧才真正收起。
        // 所以松手的那一刻把画面定格、盖到真窗口上面；盖 150 毫秒它还在（点的不是最小化 / 关闭），就退回下面接着等。
        // 0 = 还按着，画面垫在下面；1 = 刚松手，盖在上面；2 = 退回下面
        let (mut stage, mut lid) = (0u8, t);
        loop {
            if gone(h) { break; }
            if press && stage == 0 && !held() {
                (stage, lid) = (1, Instant::now());
                // 紧贴在它上方：它自己弹出的菜单、对话框仍在更上面
                self.gpu.as_ref().unwrap().show(Some(unsafe { GetWindow(h, GW_HWNDPREV) }.ok().filter(|p| unsafe { GetWindowLongW(*p, GWL_EXSTYLE) } as u32 & WS_EX_TOPMOST.0 == 0).unwrap_or(HWND_TOP)));
            } else if stage == 1 && lid.elapsed() > Duration::from_millis(150) {
                stage = 2;
                self.gpu.as_ref().unwrap().show(Some(h));
            }
            // 弹出「是否保存」、取消点击、移动了窗口：都不做动画。按标题栏却没点按钮是常事，不记日志
            if (press || tray_hide) && held() { free = Instant::now(); }
            if free.elapsed() > Duration::from_millis(if tray_hide { 450 } else { 1200 }) || t.elapsed() > Duration::from_secs(5) { return if press { Ok(()) } else { skip(c, "窗口迟迟没有消失") }; }
            if frame(h).is_some_and(|n| n != b) { return if press { Ok(()) } else { skip(c, "窗口移动或改了大小") }; }
            // 别的命令在等：窗口多半马上就消失，再等一小会儿，不要白白丢掉这次动画
            match self.hurry() {
                Hurry::No => {}
                Hurry::Soon if rival.get_or_insert_with(Instant::now).elapsed() < Duration::from_millis(150) => {}
                _ => return if press { Ok(()) } else { skip(c, "窗口还没消失，先让给新的操作") },
            }
            if press || (tray_hide && held()) {
                let g = self.gpu.as_ref().unwrap();
                if stage != 1 { let _ = cap.poll(g); }
                pump();
                g.draw(&cap, mesh(s), 2.0, rad, 0.0, 1.0, |u, v| genie(b, s, 0.0, u, v))?;
            } else {
                pump();
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        unclaim.0 = false;
        let minimized = unsafe { IsIconic(h) }.as_bool();
        // 最小化时收起着的 Dock 会探出来接，关闭时落到屏幕边缘
        let s = if minimized { peek(h.0 as isize); s } else { s.sunk() };
        if !put_top { self.gpu.as_ref().unwrap().show(None); }
        let r = self.genie(&mut cap, h, b, s, rad, false, false, false);
        if tasks::shots_enabled() && (minimized || unsafe { IsIconic(h) }.as_bool()) {
            if let Some(g) = &self.gpu { g.save_shot(h, &cap); }
        }
        r
    }

    fn appear(&mut self, c: &Cmd, h: HWND, s: Spot, done: &mut bool) -> Result<()> {
        let (open, s) = (matches!(c, Cmd::Open(..)), s.sunk());
        let taken = if open { take(h.0 as isize) } else { Some(false) };
        let Some(mut faded) = taken else {
            shield_down(h.0 as isize, false);
            return skip(c, "轮到时已超时放出");
        };
        if !quiet(h, true) {
            if open { shield_down(h.0 as isize, false); }
            return skip(c, "关不掉系统动画");
        }
        let _q = Quiet(h);
        let mut shielded = if open { shield_take(h.0 as isize) } else { false };
        if !open {
            if needs_shield(h) { shielded = shield_up(h.0 as isize); }
            if !stripper(h) { faded = fade(h, true); }
            if !faded && !shielded { return skip(c, "藏不住：窗口自带透明效果或权限更高"); }
        }
        let _f = Fade(h);
        let _sh = ShieldGuard(h.0 as isize, shielded);
        *done = true;
        plain(c);
        let t = Instant::now();
        while !there(h) || frame(h).is_none() {
            if t.elapsed() > Duration::from_millis(500) { return skip(c, "500 毫秒内窗口没有露面"); }
            std::thread::sleep(Duration::from_millis(3));
        }
        let g = self.gpu.as_ref().unwrap();
        let mut cap = Cap::new(g, h)?;
        cap.fresh = 6;
        if !cap.wait(g, 300)? { return skip(c, "300 毫秒内没拿到窗口画面"); }
        let Some(b) = frame(h) else { return skip(c, "取不到窗口边框") };
        if shielded && !shield_covers(h.0 as isize, b) {
            shield_down(h.0 as isize, true);
            shielded = false;
        }
        let rad = Self::radius(h);
        let v = veiled(h);
        if !v {
            if faded { mark_strip(h); }
            if !shielded {
                return skip(c, &format!("开始前透明度被改了（{}）", veil_note(h)));
            }
        }
        g.draw(&cap, mesh(s), 2.0, rad, 0.0, 0.0, |u, v| genie(b, s, 1.0, u, v))?;
        g.show(None);
        self.genie(&mut cap, h, b, s, rad, true, shielded, faded)?;
        drop(_f);
        // 等真窗口重新显示出来再撤掉遮罩与覆盖层，开启窗口预览时补留一帧最新预览
        unsafe { let _ = DwmFlush(); let _ = DwmFlush(); }
        drop(_sh);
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
            if !moving(h) || self.hurry() != Hurry::No { return Ok(()); }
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
            if !there(h) || self.hurry() != Hurry::No { break; }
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
    const S: Spot = Spot { x: 1300.0, y: 1400.0, w: 60.0, side: 0, off: 0.0 };

    #[test]
    fn sifts_repeats() {
        let f = Fx { rx: channel().1, gpu: None, queue: Default::default(), cur: (7, Cmd::Min(7, S).kind()), began: Instant::now() };
        // 同一个窗口：重复的最小化、途中又按到标题栏，都不要；还原、关闭要
        assert!(f.sift(Cmd::Min(7, S)).is_none() && f.sift(Cmd::Press(7, S)).is_none());
        assert!(f.sift(Cmd::Restore(7, S)).is_some() && f.sift(Cmd::Close(7, S)).is_some());
        // 别的窗口照收
        assert!(f.sift(Cmd::Min(8, S)).is_some() && f.sift(Cmd::Quit).is_some());
        // 晃动途中按标题栏按钮不算重复（0 号窗口答不出命中测试，按「可能是按钮」处理）
        let f = Fx { cur: (0, 5), ..f };
        assert!(f.sift(Cmd::Drag(0)).is_some() && f.sift(Cmd::Press(0, S)).is_some());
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
