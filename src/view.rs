//! 多显示器：每块屏一个 View（顶栏、Dock、弹出面板、占位、全屏状态）。
//! App 里平时放着「主位」那块屏的数据，其余的在 rest；处理别的屏时临时换进来，做法与 in_prefs 相同。
//! 托盘、灵动岛、通知横幅、设置窗口只在主位上。
use crate::app::App;
use crate::bar::Bar;
use crate::config::Config;
use crate::dock::Dock;
use crate::gfx::Gfx;
use crate::popup::Popup;
use crate::taskbar::AppBar;
use crate::*;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::*;

/// 一块显示器
#[derive(Clone, Debug, PartialEq)]
pub struct Info { /** 设备接口路径：插拔、重启后不变，用来记住设置 */ pub id: String, pub mon: isize, pub rect: RECT, /** 界面的缩放：系统缩放再乘上设置里的界面缩放 */ pub scale: f32, /** 系统缩放 */ pub dpi: f32, /** 刷新率 */ pub hz: u32, pub primary: bool }

/// 设置里的界面缩放（百分比），以及要不要再乘上 Windows 的「文本大小」
static UI: AtomicU32 = AtomicU32::new(100);
static FOLLOW: AtomicBool = AtomicBool::new(false);
pub fn set_ui(k: f32, follow: bool) { UI.store((k * 100.0).round() as u32, SeqCst); FOLLOW.store(follow, SeqCst); }
pub fn follows() -> bool { FOLLOW.load(SeqCst) }
/// 界面在系统缩放之外再放大多少
pub fn ui() -> f32 { UI.load(SeqCst) as f32 / 100.0 * if follows() { crate::sys::text_scale() } else { 1.0 } }
/// 放得再大，屏幕也要容得下设置窗口，否则没法再调回来；本来就小的屏幕不额外放大
fn fit_ui(dpi: f32, ui: f32, w: i32, h: i32) -> f32 {
    let most = (w as f32 / dpi / 740.0).min(h as f32 / dpi / 480.0).max(1.0);
    dpi * ui.min(most)
}

/// 所有显示器，主屏在最前，其余从左到右
pub fn displays() -> Vec<Info> {
    unsafe extern "system" fn cb(m: HMONITOR, _: HDC, _: *mut RECT, l: LPARAM) -> windows::core::BOOL {
        (*(l.0 as *mut Vec<HMONITOR>)).push(m);
        true.into()
    }
    let mut all: Vec<HMONITOR> = vec![];
    unsafe { let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut all as *mut _ as isize)); }
    let mut v: Vec<Info> = all.into_iter().filter_map(info).collect();
    // 自检默认只看主屏，结果才稳定
    #[cfg(feature = "shot")]
    if std::env::var_os("DESKGLAZE_SCREENS").is_none() { v.retain(|i| i.primary); }
    // 正在切换显示器时可能一块都枚举不到
    if v.is_empty() { v.extend(info(unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) })); }
    v.sort_by_key(|i| (!i.primary, i.rect.left, i.rect.top));
    v
}

fn info(m: HMONITOR) -> Option<Info> {
    unsafe {
        let mut i = MONITORINFOEXW::default();
        i.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if !GetMonitorInfoW(m, &mut i as *mut _ as _).as_bool() { return None; }
        let (mut dx, mut dy) = (0, 0);
        let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        if dx == 0 { dx = GetDpiForSystem(); }
        #[cfg(feature = "shot")]
        if let Some(d) = std::env::var("DESKGLAZE_DPI").ok().and_then(|d| d.parse().ok()) { dx = d; }
        let text = |b: &[u16]| String::from_utf16_lossy(&b[..b.iter().position(|c| *c == 0).unwrap_or(b.len())]);
        let mut d = DISPLAY_DEVICEW { cb: size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
        // 1 = EDD_GET_DEVICE_INTERFACE_NAME
        let got = EnumDisplayDevicesW(PCWSTR(i.szDevice.as_ptr()), 0, &mut d, 1).as_bool();
        let id = Some(text(&d.DeviceID)).filter(|s| got && !s.is_empty()).unwrap_or_else(|| text(&i.szDevice));
        #[cfg(feature = "shot")]
        let hz = 60;
        #[cfg(not(feature = "shot"))]
        let hz = {
            let mut dm = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
            if EnumDisplaySettingsW(PCWSTR(i.szDevice.as_ptr()), ENUM_CURRENT_SETTINGS, &mut dm).as_bool() && dm.dmDisplayFrequency > 1 {
                dm.dmDisplayFrequency.clamp(30, 360)
            } else { 60 }
        };
        // 1 = MONITORINFOF_PRIMARY
        let (r, dpi) = (i.monitorInfo.rcMonitor, dx as f32 / 96.0);
        Some(Info { id, mon: m.0 as isize, rect: r, scale: fit_ui(dpi, ui(), r.right - r.left, r.bottom - r.top), dpi, hz, primary: i.monitorInfo.dwFlags & 1 != 0 })
    }
}

/// 窗口最小化之前的 (所在屏, 普通位置所在屏)
static MONS: std::sync::Mutex<Vec<(isize, isize, isize)>> = std::sync::Mutex::new(Vec::new());
fn mon_now(h: isize) -> isize { unsafe { MonitorFromWindow(tasks::hw(h), MONITOR_DEFAULTTONEAREST) }.0 as isize }
/// 窗口的「普通位置」（不是最大化、最小化时的位置）在哪块屏；查不到返回 0
fn mon_plain(h: isize) -> isize {
    let mut p = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    unsafe { if GetWindowPlacement(tasks::hw(h), &mut p).is_err() { return 0; } MonitorFromRect(&p.rcNormalPosition, MONITOR_DEFAULTTONEAREST).0 as isize }
}
/// 窗口在哪块屏上。最小化的窗口系统按普通位置算，在主屏最大化、普通位置却留在副屏的会算错，所以用最小化之前记下的
pub fn mon_of(h: isize) -> isize {
    let now = mon_now(h);
    if !unsafe { IsIconic(tasks::hw(h)) }.as_bool() { return now; }
    let was = MONS.lock().unwrap().iter().find(|m| m.0 == h).map(|m| (m.1, m.2));
    kept(was, mon_plain(h), now, |m| work_of(m).is_some())
}
/// 最小化的窗口归哪块屏。普通位置换了屏，说明记下之后窗口又挪过；那块屏拔掉了也不能再用
fn kept(was: Option<(isize, isize)>, plain: isize, now: isize, live: impl Fn(isize) -> bool) -> isize {
    was.filter(|w| w.1 == plain && live(w.0)).map_or(now, |w| w.0)
}
/// 同 mon_of，并在没有最小化时记下来
pub fn note_mon(h: isize) -> isize {
    let m = mon_of(h);
    if !unsafe { IsIconic(tasks::hw(h)) }.as_bool() {
        let p = mon_plain(h);
        let mut v = MONS.lock().unwrap();
        match v.iter_mut().find(|x| x.0 == h) { Some(x) => (x.1, x.2) = (m, p), None => v.push((h, m, p)) }
    }
    m
}
/// 已经关掉的窗口不用再记
pub fn keep_mons(f: impl Fn(isize) -> bool) { MONS.lock().unwrap().retain(|m| f(m.0)); }
/// 屏幕上没被占用的区域
pub fn work_of(m: isize) -> Option<RECT> {
    let mut i = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe { GetMonitorInfoW(HMONITOR(m as _), &mut i) }.as_bool().then_some(i.rcWork)
}

/// 主位放在哪块屏：设置里指定的，没接上时用系统主屏
pub fn pick_home(all: &[Info], want: &str) -> usize {
    all.iter().position(|i| !want.is_empty() && i.id == want).or_else(|| all.iter().position(|i| i.primary)).unwrap_or(0)
}
/// 窗口 w 所在的屏该不该由 me 列出：自己屏上的归自己；那块屏上没有 Dock 和任务图标时，归第一块有的
pub fn mine(w: isize, me: isize, listers: &[isize]) -> bool { if listers.contains(&w) { w == me } else { listers.first().is_none_or(|l| *l == me) } }
/// 窗口是否铺满整块屏（包含我们占用的区域）
pub fn covers(r: RECT, s: RECT, zoomed: bool) -> bool { r == s || !zoomed && r.left <= s.left && r.top <= s.top && r.right >= s.right && r.bottom >= s.bottom }

/// 只开自动隐藏 Dock 的屏也没有占位，无边框窗口最大化后可能恰好铺满整屏。
fn maximized_can_fill(c: &crate::config::Opts) -> bool {
    c.bar_on() && c.bar_autohide || c.dock_on() && (c.dock_float && !c.autohide || !c.bar_on() && c.autohide)
}

/// 开始菜单、搜索开着时系统不让别的程序切换前台窗口，点了 Dock 也出不来：先按 Esc 收起它。返回是否收起过
fn close_start() -> bool {
    let open = || tasks::class_of(unsafe { GetForegroundWindow() }) == "Windows.UI.Core.CoreWindow";
    if !open() { return false; }
    // 搜索框里有字时，第一下只清空文字
    for _ in 0..2 {
        tasks::keys(&[windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE]);
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(250) {
            if !open() { return true; }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    true
}
/// 桌面、开始菜单这类系统界面：本来就铺满整块屏，不算全屏或最大化的窗口
pub fn is_shell(class: &str) -> bool { matches!(class, "Progman" | "WorkerW" | "Windows.UI.Core.CoreWindow" | "XamlExplorerHostIslandWindow" | "ForegroundStaging") }
/// 窗口正铺满它所在的整块屏
fn fills(h: HWND) -> bool {
    let (mut r, mut i) = (RECT::default(), MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() });
    unsafe {
        IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() && GetWindowRect(h, &mut r).is_ok()
            && GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut i).as_bool() && covers(r, i.rcMonitor, IsZoomed(h).as_bool())
    }
}

pub struct View {
    pub id: String,
    pub mon: isize,
    pub screen: RECT,
    pub scale: f32,
    pub hz: u32,
    pub bar: Bar,
    pub dock: Dock,
    pub top: AppBar,
    pub bot: AppBar,
    edge: [HWND; 2],
    pub full: bool,
    pub full_win: isize,
    pub pop: Option<Popup>,
    pub sub: Option<Popup>,
    pub pop_from: String,
    pub pressed: String,
    pub closed_at: Option<(u32, Instant)>,
}
impl View {
    fn new(g: &Gfx, i: &Info) -> windows::core::Result<View> {
        let (bar, dock) = (Bar::new(g, i.scale)?, Dock::new(g, i.scale)?);
        let top = ctl_window(w!("top"))?;
        let edge = [top, match ctl_window(w!("bottom")) { Ok(h) => h, Err(e) => { unsafe { let _ = DestroyWindow(top); } return Err(e); } }];
        // 占位窗口从不显示，挪过去只是让系统知道它属于哪块屏
        for h in edge { unsafe { let _ = SetWindowPos(h, None, i.rect.left, i.rect.top, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE); } }
        Ok(View {
            id: i.id.clone(), mon: i.mon, screen: i.rect, scale: i.scale, hz: i.hz, bar, dock, top: AppBar::new(edge[0], ABE_TOP), bot: AppBar::new(edge[1], ABE_BOTTOM), edge,
            full: false, full_win: 0, pop: None, sub: None, pop_from: String::new(), pressed: String::new(), closed_at: None,
        })
    }
    fn has(&self, h: isize) -> bool {
        [&self.bar.surf, &self.bar.sensor, &self.dock.surf, &self.dock.sensor, &self.dock.desk_l, &self.dock.desk_r].into_iter().any(|s| s.hwnd.0 as isize == h)
            || [&self.pop, &self.sub].into_iter().flatten().any(|p| p.has_hwnd(h))
    }
    fn is(&self, i: &Info) -> bool { self.id == i.id && self.mon == i.mon && self.screen == i.rect && self.scale == i.scale && self.hz == i.hz }
}
impl Drop for View {
    fn drop(&mut self) {
        self.top.release();
        self.bot.release();
        for h in self.edge { unsafe { let _ = DestroyWindow(h); } }
    }
}

impl Config {
    /// 这块屏上 (顶栏, Dock) 是否显示；没设置过的都显示
    pub fn on_screen(&self, id: &str) -> (bool, bool) { self.screens.iter().find(|s| s.0 == id).map(|s| (s.1, s.2)).unwrap_or((true, true)) }
    /// 开关某块屏上的顶栏（dock 为假）或 Dock。总开关关着时，打开的意思是「只在这块屏上显示」
    pub fn flip_screen(&mut self, id: &str, dock: bool, all: &[String]) {
        let was = self.on_screen(id);
        let main = if dock { self.o.dock } else { self.o.bar };
        let on = !(main && if dock { was.1 } else { was.0 });
        for x in all {
            let mut s = self.on_screen(x);
            let v = if x == id { on } else if main { continue } else { false };
            if dock { s.1 = v } else { s.0 = v }
            self.screens.retain(|k| k.0 != *x);
            // 与默认相同的不必记
            if s != (true, true) { self.screens.push((x.clone(), s.0, s.1)); }
        }
        if on { if dock { self.o.dock = true } else { self.o.bar = true } }
    }
}

impl App {
    fn swap(&mut self, i: usize) {
        use std::mem::swap;
        let Some(v) = self.rest.get_mut(i) else { return };
        swap(&mut self.id, &mut v.id);
        swap(&mut self.mon, &mut v.mon);
        swap(&mut self.screen, &mut v.screen);
        swap(&mut self.scale, &mut v.scale);
        swap(&mut self.hz, &mut v.hz);
        swap(&mut self.bar, &mut v.bar);
        swap(&mut self.dock, &mut v.dock);
        swap(&mut self.top, &mut v.top);
        swap(&mut self.bot, &mut v.bot);
        swap(&mut self.full, &mut v.full);
        swap(&mut self.full_win, &mut v.full_win);
        swap(&mut self.pop, &mut v.pop);
        swap(&mut self.sub, &mut v.sub);
        swap(&mut self.pop_from, &mut v.pop_from);
        swap(&mut self.pressed, &mut v.pressed);
        swap(&mut self.closed_at, &mut v.closed_at);
    }
    fn goto(&mut self, to: Option<usize>) {
        if let Some(i) = self.at.take() { self.swap(i); }
        if let Some(i) = to { self.swap(i); self.at = to; }
        self.mask();
    }
    /// 把当前这块屏的开关和壁纸放到配置、绘图用得到的地方；换屏、换配置之后都要调用
    pub fn mask(&mut self) {
        let (b, d) = self.cfg.on_screen(&self.id);
        (self.cfg.no_bar, self.cfg.no_dock) = (!b, !d);
        crate::wall::pick(self.mon);
    }
    /// 在某块屏上执行；None 是主位。可以嵌套，结束后回到原来那块
    pub fn at_view<T>(&mut self, to: Option<usize>, f: impl FnOnce(&mut Self) -> T) -> T {
        let was = self.at;
        if was == to { return f(self); }
        self.goto(to);
        let r = f(self);
        self.goto(was);
        r
    }
    /// 正在处理的不是主位
    pub fn away(&self) -> bool { self.at.is_some() }
    pub fn home<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T { self.at_view(None, f) }
    /// 每块屏各执行一遍
    pub fn each(&mut self, mut f: impl FnMut(&mut Self)) {
        self.home(&mut f);
        for i in 0..self.rest.len() { self.at_view(Some(i), &mut f); }
    }
    /// 在开着弹出面板的那块屏上执行（同时只会有一块）；都没开就在主位
    pub fn on_pop<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let i = self.home(|a| a.rest.iter().position(|v| v.pop.is_some()));
        self.at_view(i, f)
    }
    /// 窗口属于哪块屏的界面；只在主位上调用
    pub fn view_of(&self, h: isize) -> Option<usize> { self.rest.iter().position(|v| v.has(h)) }
    pub fn view_on(&mut self, mon: isize) -> Option<usize> { self.home(|a| a.rest.iter().position(|v| v.mon == mon)) }
    /// 鼠标在哪块屏
    pub fn mouse_view(&mut self) -> Option<usize> {
        let mut p = POINT::default();
        unsafe { let _ = GetCursorPos(&mut p); }
        self.view_on(unsafe { MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST) }.0 as isize)
    }
    /// 收起别的屏上的面板
    pub fn close_others(&mut self) {
        let here = self.at;
        for i in std::iter::once(None).chain((0..self.rest.len()).map(Some)) {
            if i != here { self.at_view(i, |a| if !matches!(a.pop, Some(Popup { kind: crate::popup::Kind::Settings, .. })) { a.close_pop() }); }
        }
    }

    pub fn draw_bars(&mut self) { self.each(|a| a.draw_bar()); }
    /// 所有 Dock 下一帧都重画
    pub fn dirty_docks(&mut self) { self.dock.dirty = true; for v in &mut self.rest { v.dock.dirty = true; } }
    pub fn any_full(&self) -> bool { self.full || self.rest.iter().any(|v| v.full) }
    pub fn all_full(&self) -> bool { self.full && self.rest.iter().all(|v| v.full) }
    pub fn max_scale(&self) -> f32 { self.rest.iter().map(|v| v.scale).fold(self.scale, f32::max) }
    /// 顶栏模块是否至少在一块屏上显示着
    pub fn shows(&self, m: &str) -> bool {
        let c = &self.cfg;
        c.bar && c.in_zones(m) && std::iter::once(&self.id).chain(self.rest.iter().map(|v| &v.id)).any(|i| c.on_screen(i).0)
    }

    /// 有 Dock 或任务图标、能列出窗口的屏，主位在前；只在主位上调用
    pub fn find_listers(&self) -> Vec<isize> {
        let c = &self.cfg;
        std::iter::once((&self.id, self.mon)).chain(self.rest.iter().map(|v| (&v.id, v.mon)))
            .filter(|(id, _)| { let (b, d) = c.on_screen(id); c.dock && d || c.bar && b && c.in_zones("tasks") }).map(|v| v.1).collect()
    }
    /// 当前这块屏要不要列出这个窗口
    pub fn lists(&self, w: &tasks::Win) -> bool { !w.away && (self.rest.is_empty() || !self.cfg.wins_here || mine(w.mon, self.mon, &self.listers)) }
    /// 当前这块屏上最前面的窗口。只有一块屏时就是前台窗口；没有时为 0
    pub fn front(&self) -> isize {
        if self.rest.is_empty() || self.fg != 0 && mon_of(self.fg) == self.mon { return self.fg; }
        self.recent()
    }
    /// 这块屏上最近用过、还露着的应用窗口；没有时为 0
    pub fn recent(&self) -> isize {
        self.mru.iter().copied().find(|h| self.wins.iter().any(|w| w.hwnd == *h && w.mon == self.mon) && !unsafe { IsIconic(tasks::hw(*h)) }.as_bool() && !(self.cfg.desk_here && tasks::cloaked(tasks::hw(*h)) != 0)).unwrap_or(0)
    }

    /// 这块屏被全屏窗口占着时是哪个窗口；0 没有
    pub fn full_now(&self) -> isize {
        #[cfg(feature = "shot")]
        if crate::shot::FULL.load(std::sync::atomic::Ordering::Relaxed) { return 1; }
        let f = unsafe { GetForegroundWindow() };
        let h = f.0 as isize;
        let rect = |h: isize| { let mut r = RECT::default(); unsafe { let _ = GetWindowRect(tasks::hw(h), &mut r); } r };
        let own = h != 0 && taskbar::pid_of(f) == std::process::id();
        let shell = h == 0 || is_shell(&tasks::class_of(f));
        let zoomed = unsafe { IsZoomed(f) }.as_bool();
        if !own && !shell && !(zoomed && maximized_can_fill(&self.cfg)) && covers(rect(h), self.screen, zoomed) { return h; }
        // 焦点去了别的屏：这里的全屏窗口还在最上面就保持，免得点一下副屏顶栏就盖到视频上
        let k = self.full_win;
        if self.rest.is_empty() || k == 0 || !shell && mon_of(h) == self.mon { return 0; }
        let s = self.screen;
        let (w, t) = (s.right - s.left, s.bottom - s.top);
        let still = unsafe { IsWindowVisible(tasks::hw(k)).as_bool() && !IsIconic(tasks::hw(k)).as_bool() } && covers(rect(k), s, false)
            && [(2, 2), (1, 1), (3, 1), (1, 3), (3, 3)].iter().any(|(x, y)| unsafe { GetAncestor(WindowFromPoint(POINT { x: s.left + w * x / 4, y: s.top + t * y / 4 }), GA_ROOT) }.0 as isize == k);
        if still { k } else { 0 }
    }

    /// 打开或切到别的应用前调用：收起开始菜单，再从铺满屏幕的游戏手里接过焦点
    pub fn step_out(&self) {
        if cfg!(feature = "shot") { return; }
        if !close_start() { return self.take_front(); }
        // 开始菜单收起时焦点回到了游戏，等它处理完「激活」再接走，否则它会晚一步置顶
        std::thread::sleep(Duration::from_millis(60));
        self.take_front();
        std::thread::sleep(Duration::from_millis(60));
    }
    /// 后面是铺满屏幕的游戏时，先把焦点接到自己手里，和点系统任务栏一样。
    /// 要在收起面板之前调用：收起时焦点会还给游戏，很多窗口化全屏的游戏一拿到焦点就置顶，把 Dock 和要打开的应用都压在下面
    pub fn take_front(&self) {
        if cfg!(feature = "shot") { return; }
        // 开始菜单、我们的面板不在窗口列表里，这里找到的是它们后面的那个
        let Some(k) = self.mru.iter().copied().find(|h| self.wins.iter().any(|w| w.hwnd == *h)) else { return };
        if !fills(tasks::hw(k)) { return; }
        let (d, b) = (&self.dock.surf, &self.bar.surf);
        let Some(s) = [(self.cfg.dock_on(), d), (self.cfg.bar_on(), b)].into_iter().find(|(on, s)| *on && s.shown.get()).map(|x| x.1) else { return };
        unsafe { let _ = SetForegroundWindow(s.hwnd); }
    }

    /// 接上的显示器与现在的界面不一致
    pub fn moved(&self, all: &[Info]) -> bool {
        let n = pick_home(all, &self.cfg.home);
        let i = &all[n];
        i.id != self.id || i.mon != self.mon || i.rect != self.screen || i.scale != self.scale || i.hz != self.hz || self.stale(all)
    }
    /// 主位以外的屏有没有变
    pub fn stale(&self, all: &[Info]) -> bool {
        let n = pick_home(all, &self.cfg.home);
        let v: Vec<&Info> = all.iter().enumerate().filter(|x| x.0 != n).map(|x| x.1).collect();
        v.len() != self.rest.len() || v.iter().zip(&self.rest).any(|(i, r)| !r.is(i))
    }
    /// 重建主位以外的屏
    pub fn rebuild_rest(&mut self, all: &[Info]) {
        let n = pick_home(all, &self.cfg.home);
        // 旧的先放下，占位一起释放
        self.rest.clear();
        for (_, i) in all.iter().enumerate().filter(|x| x.0 != n) {
            match View::new(&self.g, i) { Ok(v) => self.rest.push(v), Err(e) => config::log(&format!("显示器 {} 初始化失败: {e}", i.id)) }
        }
        self.mask();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn at(id: &str, x: i32, primary: bool) -> Info { Info { id: id.into(), mon: x as isize + 1, rect: RECT { left: x, top: 0, right: x + 1920, bottom: 1080 }, scale: 1.0, dpi: 1.0, hz: 60, primary } }
    #[test]
    fn home_screen() {
        let v = [at("a", 0, true), at("b", -1920, false)];
        // 没指定、指定的没接上：都用系统主屏
        assert_eq!((pick_home(&v, ""), pick_home(&v, "b"), pick_home(&v, "c")), (0, 1, 0));
    }
    #[test]
    fn owner() {
        // 两块屏都能列窗口：各管各的
        assert!(mine(1, 1, &[1, 2]) && !mine(1, 2, &[1, 2]) && mine(2, 2, &[1, 2]));
        // 副屏什么都没显示：它的窗口归主位，不会找不到
        assert!(mine(2, 1, &[1]) && !mine(2, 2, &[1]));
        // 只有副屏能列
        assert!(mine(1, 2, &[2]) && !mine(1, 1, &[2]));
    }
    #[test]
    fn minimized() {
        // 在 1 最大化、普通位置在 2：最小化后仍归 1
        assert_eq!(kept(Some((1, 2)), 2, 2, |_| true), 1);
        // 没记过、记下之后又挪过、那块屏拔掉了：按系统算的
        assert_eq!(kept(None, 2, 2, |_| true), 2);
        assert_eq!(kept(Some((1, 1)), 2, 2, |_| true), 2);
        assert_eq!(kept(Some((1, 2)), 2, 2, |m| m != 1), 2);
    }
    #[test]
    fn ui_scale() {
        // 14 英寸 2880×1800、系统缩放 250%：能放大到 150%，再大设置窗口就放不下了
        assert_eq!(fit_ui(2.5, 1.5, 2880, 1800), 3.75);
        assert_eq!(fit_ui(2.5, 2.25, 2880, 1800), 3.75);
        assert_eq!((fit_ui(1.0, 0.75, 1920, 1080), fit_ui(1.0, 2.25, 1920, 1080)), (0.75, 2.25));
        // 屏幕本来就小：不放大，但仍可以缩小
        assert_eq!((fit_ui(2.0, 1.5, 1280, 800), fit_ui(2.0, 0.75, 1280, 800)), (2.0, 1.5));
    }
    #[test]
    fn maximized_without_bar_keeps_auto_hide_dock() {
        let c = crate::config::Opts { dock: true, autohide: true, bar: true, no_bar: true, bar_autohide: false, ..Default::default() };
        assert!(maximized_can_fill(&c));
        assert!(!maximized_can_fill(&crate::config::Opts { no_bar: false, ..c }));
        assert!(!maximized_can_fill(&crate::config::Opts { no_dock: true, ..c }));
        assert!(!maximized_can_fill(&crate::config::Opts { autohide: false, dock_float: false, ..c }));
    }
    #[test]
    fn full_screen() {
        let r = |l, t, r, b| RECT { left: l, top: t, right: r, bottom: b };
        let s = r(-1920, 0, 0, 1080);
        assert!(covers(s, s, true) && covers(r(-1920, 0, 1920, 1080), s, false));
        // 最大化的窗口四边各超出几像素，不是全屏；别的屏上的也不算
        assert!(!covers(r(-1928, -8, 8, 1088), s, true) && !covers(r(0, 0, 1920, 1080), s, false));
    }
    #[test]
    fn switches() {
        let all = ["a".to_string(), "b".to_string()];
        let mut c = Config::default();
        assert_eq!(c.on_screen("b"), (true, true));
        c.flip_screen("b", true, &all);
        assert_eq!((c.on_screen("a"), c.on_screen("b")), ((true, true), (true, false)));
        let d = Config::parse(&c.text());
        assert_eq!(d.screens, c.screens);
        c.flip_screen("b", true, &all);
        assert!(c.screens.is_empty());
        // 总开关关着时，从某块屏打开：只有它显示
        c.dock = false;
        c.flip_screen("b", true, &all);
        assert!(c.dock && !c.on_screen("a").1 && c.on_screen("b").1);
    }
}
