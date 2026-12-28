#![windows_subsystem = "windows"]
//! DeskGlaze：Windows 10 / 11 桌面外壳，用 Dock + 顶栏替代系统任务栏。
//! 单 UI 线程 + 事件驱动；空闲时阻塞在 GetMessage，不占 CPU。
#[macro_use]
mod lang;
mod layer;
mod about;
mod admin;
mod app;
mod appmenu;
mod autostart;
mod backup;
mod bar;
mod beat;
mod canvas;
mod catalog;
mod center;
mod config;
mod desk;
mod dist;
mod dock;
mod drop;
mod fade;
mod feedback;
mod end;
mod fan;
mod fx;
mod gear;
mod hid_gear;
mod glance;
mod gfx;
mod glide;
mod helper;
mod iconset;
mod hot;
mod island;
mod jshost;
mod jump;
mod launcher;
mod layout;
mod lens;
mod lunar;
mod mac_icons;
mod media;
mod migrate;
mod monitor;
mod ncm;
mod news;
mod panel;
mod people;
mod notify;
mod osd;
mod pinyin;
mod live;
mod plog;
mod plugin;
mod seek;
mod popup;
mod qrc;
mod settings;
#[cfg(feature = "shot")]
mod shot;
mod sys;
mod taskbar;
mod tile;
mod startpins;
mod store;
mod update;
mod user;
mod uwp;
mod view;
mod wall;
mod weather;
mod wifi;
mod winkey;
mod quiet;
mod tasks;
mod tray;

use std::cell::RefCell;
use std::collections::VecDeque;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::DwmFlush;

/// 等到屏幕下一次刷新。Windows 11 有专门的节拍可等，比等一次合成提交准；没有时照旧
pub fn vsync() {
    type Wait = unsafe extern "system" fn(u32, *const core::ffi::c_void, u32) -> u32;
    static CLOCK: std::sync::OnceLock<Option<Wait>> = std::sync::OnceLock::new();
    let clock = CLOCK.get_or_init(|| unsafe {
        use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
        if std::env::var("DESKGLAZE_PACE").as_deref() == Ok("flush") { return None; }
        let f = GetProcAddress(LoadLibraryW(windows::core::w!("dcomp.dll")).ok()?, windows::core::s!("DCompositionWaitForCompositorClock"))?;
        Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, Wait>(f))
    });
    unsafe {
        match clock {
            // 返回 0 是到点了；别的（超时、出错）就按旧办法等，免得空转
            Some(f) if f(0, std::ptr::null(), 100) == 0 => {}
            _ => if DwmFlush().is_err() { std::thread::sleep(std::time::Duration::from_millis(8)); }
        }
    }
}
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const WM_APPBAR: u32 = WM_APP + 1;
pub const WM_NOTE: u32 = WM_APP + 2;
pub const WM_OPEN: u32 = WM_APP + 3;
/// 回收站里的东西变了，见 tasks::watch_bin
pub const WM_BIN: u32 = WM_APP + 4;
pub const NOTE_TRAY: usize = 1;
pub const NOTE_TASKS: usize = 2;
pub const NOTE_EXPLORER: usize = 3;
pub const NOTE_STATUS: usize = 4;
pub const NOTE_VOLUME: usize = 5;
pub const NOTE_AUDIODEV: usize = 6;
pub const NOTE_NOTIF: usize = 7;
pub const NOTE_ICON: usize = 8;
pub const NOTE_INFO: usize = 9;
pub const NOTE_PLUGIN: usize = 10;
pub const NOTE_PICKED: usize = 11;
pub const NOTE_MEDIA: usize = 12;
pub const NOTE_WALL: usize = 13;
pub const NOTE_ADMIN: usize = 14;
pub const NOTE_NET: usize = 15;
pub const NOTE_APPS: usize = 16;
pub const NOTE_LENS: usize = 17;
pub const NOTE_CLIP: usize = 18;
pub const NOTE_MON: usize = 19;
pub const NOTE_BORN: usize = 20;
/// 在系统代管的标题栏按钮上按下了鼠标（见 fx.rs）
pub const NOTE_PRESS: usize = 28;
/// 窗口不经过我们就最小化了，替身已顶上；动画开始往图标里收（见 fx.rs）
pub const NOTE_SHRUNK: usize = 29;
pub const NOTE_PEEK: usize = 30;
pub const NOTE_STORE: usize = 21;
pub const NOTE_PICS: usize = 22;
pub const NOTE_GLASS: usize = 23;
pub const NOTE_WIFI: usize = 24;
pub const NOTE_BIN: usize = 25;
pub const NOTE_NICS: usize = 26;
/// 角标的动画换了一帧
pub const NOTE_BADGE: usize = 27;
pub const NOTE_SLOT: usize = 31;
pub const NOTE_UPDATE: usize = 40;
/// 管理员助手启动好了，可以给它派活
pub const NOTE_HELPER: usize = 42;
/// 不抢焦点的面板开着时，点到了别处或按了 Esc
pub const NOTE_AWAY: usize = 60;
/// 插件文件变了，见 hot.rs
pub const NOTE_HOT: usize = 41;
/// 图标插件的图片解好了，见 iconset.rs
pub const NOTE_ICONSET: usize = 61;
pub const GLASS_CLASS: PCWSTR = w!("DeskGlazeGlass");
pub const SURF_CLASS: PCWSTR = w!("DeskGlazeSurface");
pub const CTL_CLASS: PCWSTR = w!("DeskGlazeCtl");

#[derive(Debug)]
pub enum Ev {
    Move(isize, i32, i32),
    Leave(isize),
    Down(isize, u8, i32, i32),
    Up(isize, u8, i32, i32),
    Dbl(isize, i32, i32),
    Wheel(isize, i32),
    Key(isize, u16),
    Char(isize, u16),
    Blur(isize),
    Focus(isize),
    Cancel(isize),
    Drop(isize, Vec<String>, i32, i32),
    /// 从别处拖着东西经过 / 离开（或已放下），见 drop.rs
    Over(isize, i32, i32),
    Out(isize),
    /// 开始菜单、搜索这类系统面板出现了
    Start,
    Timer(usize),
    Hotkey(usize),
    Shell(u32, isize),
    Note(usize),
    Open(usize),
    Bright(f32),
    Toast(isize),
    /// 在别的窗口的标题栏按钮上按下了鼠标 / 开始拖动别的窗口
    Press(isize),
    Shrunk(isize),
    Peek(isize),
    Drag(isize),
    /// 新窗口已被藏住，等着做打开动画
    Born(isize),
    Dirty,
    Display,
    Theme,
    /// 系统的文本大小可能变了
    Text,
    Wall,
    Power,
    FullScreen,
    TaskbarState,
}

thread_local! {
    static APP: RefCell<Option<app::App>> = const { RefCell::new(None) };
    static QUEUE: RefCell<VecDeque<Ev>> = const { RefCell::new(VecDeque::new()) };
    static MSGS: RefCell<(u32, u32)> = const { RefCell::new((0, 0)) };
}

/// 事件分发。处理途中又来的事件（COM / 窗口调用引起的重入）排队，由最外层依次处理。
fn emit(e: Ev) {
    QUEUE.with(|q| q.borrow_mut().push_back(e));
    APP.with(|a| {
        let Ok(mut a) = a.try_borrow_mut() else { return };
        let Some(a) = a.as_mut() else { return };
        while let Some(e) = QUEUE.with(|q| q.borrow_mut().pop_front()) { a.handle(e); }
    });
}

unsafe extern "system" fn surf_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let id = h.0 as isize;
    let (x, y) = (lp.0 as i16 as i32, (lp.0 >> 16) as i16 as i32);
    match m {
        WM_MOUSEMOVE => {
            let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
            let _ = TrackMouseEvent(&mut t);
            emit(Ev::Move(id, x, y));
        }
        // 开发版测试钩子：锁屏时用消息模拟鼠标，系统会立刻判定「已离开」，需要忽略
        WM_MOUSELEAVE if cfg!(debug_assertions) && std::env::var_os("DESKGLAZE_HOLD").is_some() => {}
        WM_MOUSELEAVE => emit(Ev::Leave(id)),
        WM_LBUTTONDOWN => emit(Ev::Down(id, 0, x, y)),
        WM_RBUTTONDOWN => emit(Ev::Down(id, 1, x, y)),
        WM_MBUTTONDOWN => emit(Ev::Down(id, 2, x, y)),
        WM_LBUTTONUP => emit(Ev::Up(id, 0, x, y)),
        WM_RBUTTONUP => emit(Ev::Up(id, 1, x, y)),
        WM_MBUTTONUP => emit(Ev::Up(id, 2, x, y)),
        WM_LBUTTONDBLCLK => emit(Ev::Dbl(id, x, y)),
        WM_MOUSEWHEEL => emit(Ev::Wheel(id, (wp.0 >> 16) as i16 as i32)),
        WM_KEYDOWN => { emit(Ev::Key(id, wp.0 as u16)); }
        WM_CHAR => emit(Ev::Char(id, wp.0 as u16)),
        WM_ACTIVATE if wp.0 & 0xFFFF == 0 => emit(Ev::Blur(id)),
        // 激活时必须自己取得键盘焦点，否则按键不会送到这个窗口
        WM_ACTIVATE => { let _ = SetFocus(Some(h)); emit(Ev::Focus(id)); }
        WM_CAPTURECHANGED => emit(Ev::Cancel(id)),
        WM_MOUSEACTIVATE => {
            let na = GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_NOACTIVATE.0 != 0;
            return LRESULT(if na { MA_NOACTIVATE } else { MA_ACTIVATE } as isize);
        }
        WM_SETCURSOR => { SetCursor(LoadCursorW(None, settings::cursor(id)).ok()); return LRESULT(1); }
        WM_DROPFILES => {
            let d = HDROP(wp.0 as _);
            let mut p = POINT::default();
            let _ = DragQueryPoint(d, &mut p);
            let mut v = vec![];
            for i in 0..DragQueryFileW(d, u32::MAX, None) {
                let mut b = vec![0u16; DragQueryFileW(d, i, None) as usize + 1];
                let n = DragQueryFileW(d, i, Some(&mut b));
                v.push(String::from_utf16_lossy(&b[..n as usize]));
            }
            DragFinish(d);
            emit(Ev::Drop(id, v, p.x, p.y));
        }
        WM_DESTROY => { let _ = windows::Win32::System::Ole::RevokeDragDrop(h); }
        _ => return DefWindowProcW(h, m, wp, lp),
    }
    LRESULT(0)
}

unsafe extern "system" fn ctl_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (hook, created) = MSGS.with(|m| *m.borrow());
    match m {
        WM_TIMER => emit(Ev::Timer(wp.0)),
        WM_HOTKEY => emit(Ev::Hotkey(wp.0)),
        WM_NOTE if wp.0 == NOTE_BORN => emit(Ev::Born(lp.0)),
        WM_NOTE if wp.0 == NOTE_PRESS => emit(Ev::Press(lp.0)),
        WM_NOTE if wp.0 == NOTE_SHRUNK => emit(Ev::Shrunk(lp.0)),
        WM_NOTE if wp.0 == NOTE_PEEK => emit(Ev::Peek(lp.0)),
        WM_NOTE => emit(Ev::Note(wp.0)),
        // 一次删很多文件会连着来，停下来再查
        WM_BIN => { SetTimer(Some(h), app::T_BIN, 200, None); }
        WM_OPEN => emit(Ev::Open(wp.0)),
        WM_APPBAR => {
            if wp.0 as u32 == ABN_FULLSCREENAPP { emit(Ev::FullScreen) }
            if wp.0 as u32 == ABN_STATECHANGE { emit(Ev::TaskbarState) }
        }
        WM_DISPLAYCHANGE => emit(Ev::Display),
        WM_CLIPBOARDUPDATE => emit(Ev::Note(NOTE_CLIP)),
        WM_SETTINGCHANGE => {
            if lp.0 != 0 && PCWSTR(lp.0 as _).to_string().is_ok_and(|s| s == "ImmersiveColorSet") { emit(Ev::Theme) }
            if wp.0 as u32 == SPI_SETDESKWALLPAPER.0 { emit(Ev::Wall) }
            if wp.0 as u32 == SPI_SETWORKAREA.0 && APP_CTL.get() == Some(&(h.0 as isize)) { emit(Ev::TaskbarState); }
            if view::follows() { emit(Ev::Text) }
        }
        WM_POWERBROADCAST => {
            if wp.0 as u32 == PBT_POWERSETTINGCHANGE && lp.0 != 0 {
                let ps = &*(lp.0 as *const windows::Win32::System::Power::POWERBROADCAST_SETTING);
                if ps.PowerSetting == windows::core::GUID::from_u128(0xaded5e82_b909_4619_9949_f5d71dac0bcb) && ps.DataLength >= 4 {
                    let pct = u32::from_le_bytes(std::ptr::read_unaligned(ps.Data.as_ptr() as *const [u8; 4]));
                    emit(Ev::Bright((pct.min(100) as f32) / 100.0));
                    return LRESULT(1);
                }
            }
            emit(Ev::Power);
            return LRESULT(1);
        }
        // 不阻止关机；先还原任务栏设置（系统关机/注销时不把截图写盘）
        WM_QUERYENDSESSION => return LRESULT(1),
        WM_ENDSESSION => { if wp.0 != 0 { shutdown_clean(false); } }
        WM_CLOSE => {
            shutdown_clean(true);
            // 等 Explorer 按恢复后的可用区域排完，再放回图标；关机时来不及，留到下次启动
            if !cfg!(feature = "shot") { std::thread::sleep(std::time::Duration::from_millis(500)); }
            desk::restore();
            PostQuitMessage(0);
        }
        _ if m == hook && hook != 0 => emit(Ev::Shell(wp.0 as u32, lp.0)),
        _ if m == created && created != 0 => {}
        _ => return DefWindowProcW(h, m, wp, lp),
    }
    LRESULT(0)
}

fn shutdown_clean(keep_shots: bool) {
    if !cfg!(feature = "shot") {
        if keep_shots { tasks::save_shots(); } else { tasks::set_shots_enabled(false); }
    }
    // 先放下界面（释放占位），再停托盘，最后恢复任务栏
    let a = APP.with(|a| a.try_borrow_mut().ok().and_then(|mut a| a.take()));
    fade::stop();
    let unsaved = a.as_ref().filter(|a| a.cfg_unsaved).map(|a| a.cfg.clone());
    drop(a);
    lens::set(false, HWND::default());
    fx::stop();
    tray::stop();
    notify::quit();
    taskbar::restore(false);
    if let Some(cfg) = unsaved { let _ = cfg.save(); }
}

unsafe extern "system" fn on_event(_: HWINEVENTHOOK, ev: u32, h: HWND, obj: i32, child: i32, _: u32, _: u32) {
    if obj != 0 || child != 0 || h.0.is_null() { return; }
    if ev == EVENT_OBJECT_UNCLOAKED && tasks::class_of(h) == "Windows.UI.Core.CoreWindow" {
        if matches!(tasks::title_of(h).as_str(), "新通知" | "New notification") { emit(Ev::Toast(h.0 as isize)); } else { emit(Ev::Start); }
        return;
    }
    emit(Ev::Dirty);
}

unsafe extern "system" fn on_window(_: HWINEVENTHOOK, ev: u32, h: HWND, _: i32, _: i32, _: u32, _: u32) {
    if h.0.is_null() { return; }
    let h = GetAncestor(h, GA_ROOT);
    match ev {
        EVENT_SYSTEM_CAPTURESTART if !fx::menuish(h) => { fx::loosen(h); if fx::on_buttons(h) { emit(Ev::Press(h.0 as isize)); } }
        EVENT_SYSTEM_MOVESIZESTART => emit(Ev::Drag(h.0 as isize)),
        _ => {}
    }
}
/// 窗口动画需要的系统事件；关掉对应开关就不监听
pub fn watch_windows(genie: bool, wobble: bool) {
    thread_local! { static HOOKS: std::cell::Cell<[isize; 2]> = const { std::cell::Cell::new([0; 2]) }; }
    let mut v = HOOKS.get();
    for (h, (on, ev)) in v.iter_mut().zip([(genie, EVENT_SYSTEM_CAPTURESTART), (wobble, EVENT_SYSTEM_MOVESIZESTART)]) {
        unsafe {
            if on && *h == 0 { *h = SetWinEventHook(ev, ev, None, Some(on_window), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS).0 as isize; }
            if !on && *h != 0 { let _ = UnhookWinEvent(HWINEVENTHOOK(*h as _)); *h = 0; }
        }
    }
    HOOKS.set(v);
    if genie { if let Some(c) = APP_CTL.get() { fx::eye(HWND(*c as _)); } } else { fx::blind(); }
}
static APP_CTL: std::sync::OnceLock<isize> = std::sync::OnceLock::new();

fn find_ctl() -> Option<HWND> {
    unsafe { FindWindowW(CTL_CLASS, w!("main")).ok().filter(|h| !h.0.is_null()) }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(c) = args.first().and_then(|a| admin::entry(a)) { std::process::exit(c); }
    std::panic::set_hook(Box::new(|i| config::log(&format!("崩溃: {i}"))));
    match args.first().map(|s| s.as_str()) {
        Some("--plugin-host") => { jshost::main(); return; }
        Some("--watchdog") => { if let Some(p) = args.get(1).and_then(|p| p.parse().ok()) { taskbar::watchdog(p, args.get(2).is_some_and(|a| a == taskbar::AGAIN)); } return; }
        Some("--apps") => { unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); } helper::child(app::APP_ICON, args.get(1).is_some_and(|a| a == "1")); return; }
        Some("--start-pins") => { unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); } startpins::child(); return; }
        Some("--after-update") => { lang::set(config::Config::pick_lang()); update::finish(&args[1..]); return; }
        // 换回更新前的插件，见 docs/distribution.md
        Some("--restore-plugin") => { lang::set(config::Config::pick_lang()); catalog::restore(args.get(1).map(String::as_str)); return; }
        Some("--admin-remove") => { admin::remove(); return; }
        Some("--admin-update") => { admin::update(); return; }
        Some("--pick") => { lang::set(config::Config::pick_lang()); match args.get(1) { Some(k) if k.starts_with("backup-") => helper::pick_backup(k == "backup-save"), Some(k) => helper::pick_many(k == "folder"), None => helper::pick_file() } return; }
        #[cfg(feature = "shot")]
        Some("--shot") => { if let Err(e) = unsafe { run() } { config::log(&format!("自检失败: {e}")); } return; }
        Some("--restore") => {
            migrate::close_old();
            if let Some(h) = find_ctl() { unsafe { let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)); } std::thread::sleep(std::time::Duration::from_millis(1500)); }
            taskbar::restore(true);
            fx::rescue();
            notify::quit();
            return;
        }
        Some("--quit") => { if let Some(h) = find_ctl() { unsafe { let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)); } } return; }
        Some("--open") => {
            let k = match args.get(1).map(|s| s.as_str()) { Some("control") => 1, Some("clock") => 2, Some("apps") => 3, Some("settings") => 4, Some("tray") => 5, Some("menu") => 6, Some("monitor") => 10, Some("about") => 11, Some("wifi") => 12, Some("osd") => 13, Some("osdbright") => 14, Some("notes") => 9, Some("dockmenu") => 7, Some("preview") => 8, Some("dump") => 99, Some(n) if n.parse::<usize>().is_ok_and(|n| n > 1000) => n.parse().unwrap(), _ => 0 };
            if let Some(h) = find_ctl() { unsafe { let _ = PostMessageW(Some(h), WM_OPEN, WPARAM(k), LPARAM(0)); } }
            return;
        }
        _ => {}
    }
    unsafe {
        let _m = CreateMutexW(None, true, w!("Local\\DeskGlaze"));
        if GetLastError() == ERROR_ALREADY_EXISTS { return; }
        if !migrate::run() { return; }
        if args.first().is_some_and(|a| a == autostart::ARG) { autostart::wait_shell(); }
        config::log(&format!("启动 {}", feedback::versions()));
        if let Err(e) = run() {
            config::log(&format!("启动失败: {e}"));
            shutdown_clean(false);
        }
    }
}

/// 从不显示的窗口：收系统消息，或者登记屏幕边缘占位
pub fn ctl_window(name: PCWSTR) -> windows::core::Result<HWND> {
    unsafe { CreateWindowExW(WS_EX_TOOLWINDOW, CTL_CLASS, name, WS_POPUP, 0, 0, 0, 0, None, None, Some(GetModuleHandleW(None)?.into()), None) }
}

unsafe fn run() -> windows::core::Result<()> {
    // 接收拖放要用 OLE，单有 COM 不够
    windows::Win32::System::Ole::OleInitialize(None)?;
    // 上次若异常退出，先还原，再取得真实的任务栏状态
    taskbar::restore(false);
    fx::rescue();
    let hi: HINSTANCE = GetModuleHandleW(None)?.into();
    RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(ctl_proc), hInstance: hi, lpszClassName: CTL_CLASS, ..Default::default() });
    RegisterClassW(&WNDCLASSW { style: CS_DBLCLKS, lpfnWndProc: Some(surf_proc), hInstance: hi, lpszClassName: SURF_CLASS, ..Default::default() });
    unsafe extern "system" fn plain(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT { DefWindowProcW(h, m, w, l) }
    RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(plain), hInstance: hi, lpszClassName: GLASS_CLASS, ..Default::default() });
    let ctl = ctl_window(w!("main"))?;
    let (top, bot) = (ctl_window(w!("top"))?, ctl_window(w!("bottom"))?);
    MSGS.with(|m| *m.borrow_mut() = (RegisterWindowMessageW(w!("SHELLHOOK")), RegisterWindowMessageW(w!("TaskbarCreated"))));

    let _ = APP_CTL.set(ctl.0 as isize);
    let a = app::App::new(ctl, top, bot)?;
    APP.with(|c| *c.borrow_mut() = Some(a));
    let _ = RegisterShellHookWindow(ctl);
    SetWinEventHook(EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED, None, Some(on_event), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);
    emit(Ev::Dirty);
    #[cfg(feature = "shot")]
    { shot::run(); shutdown_clean(false); return Ok(()); }

    #[allow(unreachable_code)]
    let mut m = MSG::default();
    loop {
        let busy = APP.with(|a| a.borrow().as_ref().is_some_and(|a| a.animating()));
        if busy {
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                if m.message == WM_QUIT { return Ok(()); }
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
            APP.with(|a| if let Some(a) = a.borrow_mut().as_mut() { a.tick() });
            vsync();
        } else {
            if !GetMessageW(&mut m, None, 0, 0).as_bool() { return Ok(()); }
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}
