//! 窗口枚举、应用识别、图标获取、激活与启动。
use crate::admin::{self, Op};
use std::collections::HashMap;
use windows::core::{w, Interface, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::Storage::EnhancedStorage::*;
use windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::PropertiesSystem::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub type Pixels = (u32, Vec<u8>);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Win {
    pub hwnd: isize,
    /// 归组键：打包应用用 AUMID，桌面应用用小写 exe 路径，网页应用两者相加，Java / Python 程序见 Prog
    pub key: String,
    pub exe: String,
    pub aumid: String,
    pub title: String,
    /// 所在的显示器
    pub mon: isize,
    /// 在别的虚拟桌面上，这里不列出（见 App::scan）
    pub away: bool,
    /// Java / Python 程序怎样再次打开：(程序, 参数)；空的是没有把握，不能固定
    pub open: (String, String),
}

/// 由 Java、Python 代为启动的程序。它们的 exe 都一样，要看命令行才知道是谁
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Prog {
    pub key: String,
    /// 再次打开用的参数。命令行里可能有登录令牌（Minecraft 就是），而固定项要写进配置文件，
    /// 所以只有「几个无害的选项 + 完整路径的 jar 或脚本」才给，其余一律留空
    pub args: String,
}

/// 是不是代为启动别的程序的 exe
pub fn host(exe: &str) -> Option<&'static str> {
    let e = exe.rsplit(['\\', '/']).next()?.to_ascii_lowercase();
    let n = e.strip_suffix(".exe")?;
    if n == "java" || n == "javaw" { return Some("java"); }
    // python、pythonw、python3.13 等
    let v = n.strip_prefix("python")?;
    v.strip_prefix('w').unwrap_or(v).chars().all(|c| c.is_ascii_digit() || c == '.').then_some("python")
}

/// 从参数（不含 exe 本身）认出是哪个程序；直接打开解释器的返回 None
pub fn prog(exe: &str, args: &[String]) -> Option<Prog> {
    let h = host(exe)?;
    let full = |s: &str| s.as_bytes().get(1..3) == Some(b":\\") || s.as_bytes().get(1..3) == Some(b":/");
    let (mut i, mut safe) = (0, true);
    while let Some(a) = args.get(i) {
        let next = args.get(i + 1);
        let (id, file) = match (h, a.as_str()) {
            ("java", "-jar") => (next?, true),
            ("java", "-m" | "--module") | ("python", "-m") => (next?, false),
            ("java", "-cp" | "-classpath" | "--class-path" | "-p" | "--module-path" | "--upgrade-module-path" | "--add-modules" | "--limit-modules" | "--add-opens" | "--add-exports" | "--add-reads")
            | ("python", "-W" | "-X") => { safe = false; i += 2; continue; }
            ("python", "-c" | "-") => return None,
            (_, s) if s.starts_with(['-', '@']) => {
                safe &= if h == "java" { ["-X", "-ea", "-Dfile.encoding=", "-Dsun.", "-Dswing.", "-Dawt."].iter().any(|p| s.starts_with(p)) } else { !s.starts_with("--") && s.len() <= 4 };
                i += 1;
                continue;
            }
            // Java 的主类没有类路径打不开；Python 的就是脚本
            _ => (a, h == "python"),
        };
        let end = if a == id { i + 1 } else { i + 2 };
        let ok = safe && file && full(id) && end == args.len() && !args.iter().any(|a| a.contains(['|', '"', '\n', '\r']) || a.ends_with('\\'));
        return Some(Prog {
            key: format!("{h}|{}", id.replace('/', "\\").to_lowercase()),
            args: if ok { args.iter().map(|a| if a.contains(' ') { format!("\"{a}\"") } else { a.clone() }).collect::<Vec<_>>().join(" ") } else { String::new() },
        });
    }
    None
}

fn split_cmd(s: &str) -> Vec<String> {
    if s.trim().is_empty() { return vec![]; }
    unsafe {
        let mut n = 0;
        let p = CommandLineToArgvW(&HSTRING::from(s), &mut n);
        if p.is_null() { return vec![]; }
        let v = (0..n as usize).map(|i| (*p.add(i)).to_string().unwrap_or_default()).collect();
        let _ = LocalFree(Some(HLOCAL(p as _)));
        v
    }
}
/// 只有参数、没有 exe 的一段（快捷方式、固定项里的）
fn split_args(s: &str) -> Vec<String> { split_cmd(&format!("x {s}")).into_iter().skip(1).collect() }

#[link(name = "ntdll")]
unsafe extern "system" { fn NtQueryInformationProcess(h: HANDLE, class: i32, buf: *mut std::ffi::c_void, len: u32, need: *mut u32) -> i32; }

/// 进程的命令行。可能含有令牌、密码，不要写进日志和配置
fn cmd_of(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        // 60 是 ProcessCommandLineInformation：开头一个 UNICODE_STRING，文字紧跟在后面
        let mut need = 0u32;
        NtQueryInformationProcess(h, 60, std::ptr::null_mut(), 0, &mut need);
        let mut b = vec![0u64; (need as usize).clamp(16, 1 << 17).div_ceil(8)];
        let r = NtQueryInformationProcess(h, 60, b.as_mut_ptr() as _, (b.len() * 8) as u32, &mut need);
        let _ = CloseHandle(h);
        if r < 0 { return None; }
        let u = &*(b.as_ptr() as *const UNICODE_STRING);
        if u.Buffer.is_null() { return None; }
        Some(String::from_utf16_lossy(std::slice::from_raw_parts(u.Buffer.0, u.Length as usize / 2)))
    }
}

/// 这个进程在运行哪个 Java / Python 程序，以及用什么再次打开
fn prog_of(pid: u32, exe: &str) -> Option<(Prog, String)> {
    host(exe)?;
    let v = split_cmd(&cmd_of(pid)?);
    let p = prog(exe, v.get(1..)?)?;
    // 虚拟环境里的 python 会转去运行原版，命令行里留着的才是虚拟环境的那个
    let a = &v[0];
    let via = a.contains(":\\") && host(a) == host(exe) && std::path::Path::new(a).is_file();
    Some((p, if via { a.clone() } else { exe.into() }))
}

pub fn exe_of(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut b = [0u16; 1024];
        let mut n = b.len() as u32;
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n);
        let _ = CloseHandle(h);
        r.ok()?;
        Some(String::from_utf16_lossy(&b[..n as usize]))
    }
}

/// 进程的启动时间，查不到返回 0。pid 会被系统重复使用，两者都相同才是同一个进程
pub fn start_of(pid: u32) -> u64 {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return 0 };
        let mut t = [FILETIME::default(); 4];
        let [a, b, c, d] = &mut t;
        let r = GetProcessTimes(h, a, b, c, d);
        let _ = CloseHandle(h);
        if r.is_ok() { (t[0].dwHighDateTime as u64) << 32 | t[0].dwLowDateTime as u64 } else { 0 }
    }
}

pub fn process_aumid(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut b = [0u16; 256];
        let mut n = b.len() as u32;
        let r = GetApplicationUserModelId(h, &mut n, Some(PWSTR(b.as_mut_ptr())));
        let _ = CloseHandle(h);
        (r == ERROR_SUCCESS && n > 1).then(|| String::from_utf16_lossy(&b[..n as usize - 1]))
    }
}

fn prop_string(ps: &IPropertyStore, k: &PROPERTYKEY) -> Option<String> {
    unsafe {
        let v = ps.GetValue(k).ok()?;
        let p = PropVariantToStringAlloc(&v).ok()?;
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as _));
        (!s.is_empty()).then_some(s)
    }
}

fn window_aumid(h: HWND) -> Option<String> {
    let ps: IPropertyStore = unsafe { SHGetPropertyStoreForWindow(h) }.ok()?;
    prop_string(&ps, &PKEY_AppUserModel_ID)
}

pub fn title_of(h: HWND) -> String {
    let mut b = [0u16; 256];
    // GetWindowText 对其他进程不发送消息，不会因对方卡死而阻塞
    let n = unsafe { GetWindowTextW(h, &mut b) };
    String::from_utf16_lossy(&b[..n.max(0) as usize])
}

pub fn class_of(h: HWND) -> String {
    let mut b = [0u16; 128];
    let n = unsafe { GetClassNameW(h, &mut b) };
    String::from_utf16_lossy(&b[..n.max(0) as usize])
}

pub fn cloaked(h: HWND) -> u32 {
    #[cfg(feature = "shot")]
    if crate::shot::away(h) { return 2; }
    let mut c = 0u32;
    unsafe { let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut c as *mut _ as _, 4); }
    c
}

/// 开始菜单或系统搜索开着时它的位置。通知中心、输入法等也是这个窗口类，要看是哪个程序
pub fn start_rect() -> Option<RECT> {
    unsafe {
        let h = GetForegroundWindow();
        if class_of(h) != "Windows.UI.Core.CoreWindow" || !IsWindowVisible(h).as_bool() || cloaked(h) != 0 { return None; }
        let exe = exe_of(crate::taskbar::pid_of(h))?.to_lowercase();
        // 新版 Windows 11 打开开始菜单时，前台是 SearchHost；Windows 10 的搜索是 SearchApp 或 SearchUI
        if !["startmenuexperiencehost.exe", "searchhost.exe", "searchapp.exe", "searchui.exe"].contains(&exe.rsplit('\\').next()?) { return None; }
        let mut r = RECT::default();
        GetWindowRect(h, &mut r).ok().map(|_| r)
    }
}

/// 几何与样式判定：是不是应用自己画的贴边置顶消息弹窗（如 QQ、微信、飞书、Telegram 等的右下角/角落通知卡片）
pub fn is_floating_popup_window(r: RECT, mon: RECT, scale: f32, ex: u32, non_taskbar: bool, is_menu: bool) -> bool {
    if is_menu || ex & WS_EX_TOPMOST.0 == 0 || !non_taskbar { return false; }
    let s = scale.max(0.5);
    let (w, h) = ((r.right - r.left) as f32 / s, (r.bottom - r.top) as f32 / s);
    if !(120.0..=640.0).contains(&w) || !(40.0..=320.0).contains(&h) { return false; }
    let dl = (r.left - mon.left) as f32 / s;
    let dr = (mon.right - r.right) as f32 / s;
    let dt = (r.top - mon.top) as f32 / s;
    let db = (mon.bottom - r.bottom) as f32 / s;
    let near_corner = (dl <= 120.0 || dr <= 120.0) && (dt <= 420.0 || db <= 420.0);
    let top_center = dt <= 160.0 && (((r.left + r.right) - (mon.left + mon.right)).abs() as f32 / (2.0 * s)) <= 140.0;
    near_corner || top_center
}

/// 该桌面程序此刻是否已在屏幕上显示着自己的浮动消息弹窗（用于避免闪烁代记与原生自绘弹窗同时出现）
pub fn has_floating_popup(exe: &str, exclude_wins: &[isize]) -> bool {
    if cfg!(feature = "shot") || exe.is_empty() { return false; }
    struct Probe<'a> { exe: &'a str, exclude: &'a [isize], me: u32, found: bool }
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> windows::core::BOOL {
        let p = &mut *(l.0 as *mut Probe<'_>);
        if p.found { return false.into(); }
        if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() { return true.into(); }
        let id = h.0 as isize;
        if p.exclude.contains(&id) { return true.into(); }
        let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
        if ex & WS_EX_TOPMOST.0 == 0 { return true.into(); }
        let mut r = RECT::default();
        if GetWindowRect(h, &mut r).is_err() || r.right <= r.left || r.bottom <= r.top { return true.into(); }
        let pid = crate::taskbar::pid_of(h);
        if pid == 0 || pid == p.me { return true.into(); }
        if !exe_of(pid).is_some_and(|e| e.eq_ignore_ascii_case(p.exe)) { return true.into(); }
        if cloaked(h) != 0 { return true.into(); }
        let st = GetWindowLongW(h, GWL_STYLE) as u32;
        let non_taskbar = !GetPropW(h, w!("ITaskList_Deleted")).0.is_null()
            || ex & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) != 0
            || !GetWindow(h, GW_OWNER).unwrap_or_default().0.is_null()
            || st & WS_THICKFRAME.0 == 0;
        let is_menu = class_of(h) == "#32768";
        let mon = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(mon, &mut info).as_bool() { return true.into(); }
        let scale = windows::Win32::UI::HiDpi::GetDpiForWindow(h).max(96) as f32 / 96.0;
        if is_floating_popup_window(r, info.rcMonitor, scale, ex, non_taskbar, is_menu) {
            p.found = true;
            return false.into();
        }
        true.into()
    }
    let mut probe = Probe { exe, exclude: exclude_wins, me: std::process::id(), found: false };
    unsafe { let _ = EnumWindows(Some(each), LPARAM(&mut probe as *mut _ as isize)); }
    probe.found
}

pub fn key_for(exe: &str, aumid: &str) -> String {
    if aumid.contains('!') { return aumid.to_lowercase(); }
    let e = exe.to_lowercase();
    // 浏览器安装的网页应用各自独立成组
    if aumid.contains("_crx_") || aumid.contains("-pwa") { return format!("{e}|{}", aumid.to_lowercase()); }
    e
}

pub struct Tasks {
    cache: HashMap<isize, (u32, String, String, Option<(Prog, String)>)>,
    vdm: Option<IVirtualDesktopManager>,
}

impl Tasks {
    pub fn new() -> Tasks {
        Tasks { cache: HashMap::new(), vdm: unsafe { CoCreateInstance(&VirtualDesktopManager, None, CLSCTX_ALL).ok() } }
    }

    /// 会不会出现在任务栏上；会的话，是不是在别的虚拟桌面上
    fn eligible(&self, h: HWND) -> Option<bool> {
        unsafe {
            if !IsWindowVisible(h).as_bool() { return None; }
            let ex = WINDOW_EX_STYLE(GetWindowLongW(h, GWL_EXSTYLE) as u32);
            let app = ex.contains(WS_EX_APPWINDOW);
            if ex.contains(WS_EX_TOOLWINDOW) && !app { return None; }
            if ex.contains(WS_EX_NOACTIVATE) && !app { return None; }
            let owner = GetWindow(h, GW_OWNER).unwrap_or_default();
            if !owner.0.is_null() && !app { return None; }
            if !GetPropW(h, w!("ITaskList_Deleted")).0.is_null() { return None; }
            let away = match cloaked(h) {
                0 => false,
                #[cfg(feature = "shot")]
                2 if crate::shot::away(h) => true,
                // 被 Shell 隐藏：其他虚拟桌面上的真实窗口要保留，挂起的 UWP 幽灵窗口要丢弃
                2 if self.vdm.as_ref().and_then(|v| v.IsWindowOnCurrentVirtualDesktop(h).ok()).is_some_and(|b| !b.as_bool()) => true,
                _ => return None,
            };
            (!matches!(class_of(h).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Windows.UI.Core.CoreWindow")).then_some(away)
        }
    }

    pub fn list(&mut self) -> Vec<Win> {
        unsafe extern "system" fn cb(h: HWND, l: LPARAM) -> windows::core::BOOL {
            (*(l.0 as *mut Vec<HWND>)).push(h);
            true.into()
        }
        let mut all: Vec<HWND> = Vec::with_capacity(256);
        unsafe { let _ = EnumWindows(Some(cb), LPARAM(&mut all as *mut _ as isize)); }
        let me = std::process::id();
        let mut out = vec![];
        for h in all {
            let Some(away) = self.eligible(h) else { continue };
            let pid = crate::taskbar::pid_of(h);
            if pid == me { continue; }
            let id = h.0 as isize;
            let fresh = self.cache.get(&id).is_none_or(|c| c.0 != pid);
            if fresh {
                let exe = exe_of(pid).unwrap_or_default();
                let aumid = window_aumid(h).or_else(|| process_aumid(pid)).unwrap_or_default();
                // UWP 宿主窗口可能尚未写入 AUMID，下次再认
                if exe.to_lowercase().ends_with("applicationframehost.exe") && aumid.is_empty() { continue; }
                let prog = prog_of(pid, &exe);
                self.cache.insert(id, (pid, exe, aumid, prog));
            }
            let (_, exe, aumid, prog) = self.cache[&id].clone();
            let title = title_of(h);
            if title.is_empty() && exe.is_empty() { continue; }
            // 商店版 Python 不能直接从安装目录打开
            let open = prog.as_ref().filter(|p| !p.0.args.is_empty() && !exe.to_lowercase().contains("\\windowsapps\\")).map(|p| (p.1.clone(), p.0.args.clone())).unwrap_or_default();
            let key = prog.map(|p| p.0.key).unwrap_or_else(|| key_for(&exe, &aumid));
            out.push(Win { hwnd: id, key, exe, aumid, title, mon: crate::view::note_mon(id), away, open });
        }
        self.cache.retain(|k, _| out.iter().any(|w| w.hwnd == *k));
        crate::view::keep_mons(|k| out.iter().any(|w| w.hwnd == k));
        // Z 序会变，按句柄排序保证稳定
        out.sort_by_key(|w| w.hwnd);
        out
    }
}

pub fn hw(h: isize) -> HWND { HWND(h as _) }

pub fn activate(h: isize) {
    let w = hw(h);
    unsafe {
        // 管理员窗口不接受普通权限的还原请求，交给助手
        // Chrome 等窗口有时会停在所有显示器之外，点 Dock 只能把焦点给一个看不见的窗口。
        // 先搬回来再排队还原：还原不能改成同步的，窗口没响应时会把整个界面一起卡住
        bring_back(w);
        let was = GetForegroundWindow();
        if IsIconic(w).as_bool() && !ShowWindowAsync(w, SW_RESTORE).as_bool() { return admin::send(Op::Restore, h); }
        if SetForegroundWindow(w).as_bool() { return; }
        if !IsIconic(w).as_bool() { SwitchToThisWindow(w, true); return; }
        // 还原是异步的，窗口这时可能还最小化着。SwitchToThisWindow 会再还原它一次：第一次回到最大化，
        // 第二次就把最大化取消了，窗口莫名变小。所以等它露面再切；等的时候主人切到了别处就算了
        let (was, asked) = (was.0 as isize, windows::Win32::System::SystemInformation::GetTickCount());
        std::thread::spawn(move || {
            for _ in 0..100 {
                std::thread::sleep(std::time::Duration::from_millis(5));
                if !IsIconic(hw(h)).as_bool() { break; }
            }
            if !IsIconic(hw(h)).as_bool() && left_behind(h, was, asked) { front(h); }
        });
    }
}
/// 请求还原之后窗口没到前台，该再切一次。was、asked：请求那一刻的前台窗口和时间。
/// 前台换成了别的窗口时，看主人动没动过键盘鼠标：动过，多半是自己切走的，不拉回来；
/// 没动过，是收起、还原途中系统自己挑的下一个窗口，不能让要还原的窗口留在它后面
pub fn left_behind(h: isize, was: isize, asked: u32) -> bool {
    let now = unsafe { GetForegroundWindow() };
    // 它自己弹出的对话框在前面，不算
    let own = !now.0.is_null() && unsafe { GetAncestor(now, GA_ROOTOWNER) } == hw(h);
    let (at, _) = crate::sys::last_input();
    stuck(now.0 as isize, was, h, own, at.wrapping_sub(asked) as i32 > 0)
}
fn stuck(now: isize, was: isize, h: isize, own: bool, touched: bool) -> bool { now != h && !own && (now == 0 || now == was || !touched) }
/// 把已经露面的窗口切到前台，不动它的位置和大小
pub fn front(h: isize) {
    let w = hw(h);
    unsafe { if !IsIconic(w).as_bool() && !SetForegroundWindow(w).as_bool() { SwitchToThisWindow(w, true); } }
}

/// 窗口用来判断所在位置的矩形：最小化时用还原后的普通位置
fn place_of(h: HWND) -> Option<RECT> {
    unsafe {
        if IsIconic(h).as_bool() {
            let mut p = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            GetWindowPlacement(h, &mut p).ok()?;
            Some(p.rcNormalPosition)
        } else {
            let mut r = RECT::default();
            GetWindowRect(h, &mut r).ok()?;
            Some(r)
        }
    }
}
fn hits(r: RECT, s: RECT) -> bool { r.right > s.left && r.left < s.right && r.bottom > s.top && r.top < s.bottom }
/// 矩形是否完全离开这些屏幕
fn lost_on(r: RECT, screens: &[RECT]) -> bool { r.right > r.left && r.bottom > r.top && !screens.iter().any(|s| hits(r, *s)) }
fn lost(h: HWND) -> bool {
    let Some(r) = place_of(h) else { return false };
    unsafe { MonitorFromRect(&r, MONITOR_DEFAULTTONULL).is_invalid() }
}
/// 把窗口放回工作区：尺寸还能用就保持原大小并居中，过小或超出屏幕时改成大约 1100×760
fn fit_back(normal: RECT, work: RECT) -> RECT {
    let ww = (work.right - work.left).max(1);
    let wh = (work.bottom - work.top).max(1);
    let (mut w, mut h) = (normal.right - normal.left, normal.bottom - normal.top);
    if w < 48 || h < 48 || w > ww || h > wh {
        w = ww.min(1100).max(320.min(ww));
        h = wh.min(760).max(240.min(wh));
    }
    w = w.clamp(1, ww);
    h = h.clamp(1, wh);
    let left = work.left + (ww - w) / 2;
    let top = work.top + (wh - h) / 2;
    RECT { left, top, right: left + w, bottom: top + h }
}
fn bring_back(h: HWND) {
    if !lost(h) { return; }
    unsafe {
        // 下面几步都要等窗口自己处理，没响应的不碰
        if IsHungAppWindow(h).as_bool() { return; }
        // 正在还原的窗口有一瞬间已经不算最小化、坐标却还停在屏幕外，大小也还是最小化时的一小条。
        // 这时照着搬，窗口就被改成那么小。还原后的位置在屏幕里的，过一会儿再看一眼是不是真丢了
        if !IsIconic(h).as_bool() {
            let mut p = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            if GetWindowPlacement(h, &mut p).is_ok() && !MonitorFromRect(&p.rcNormalPosition, MONITOR_DEFAULTTONULL).is_invalid() {
                std::thread::sleep(std::time::Duration::from_millis(120));
                if !lost(h) { return; }
            }
        }
        let Some(normal) = place_of(h) else { return };
        let mut mon = MonitorFromRect(&normal, MONITOR_DEFAULTTONEAREST);
        if mon.is_invalid() { mon = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY); }
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(mon, &mut info).as_bool() { return; }
        let d = fit_back(normal, info.rcWork);
        if IsIconic(h).as_bool() {
            // 还最小化着：只改「还原后的位置」，接下来的还原会落到这里。这个位置是相对工作区算的
            let mut p = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            if GetWindowPlacement(h, &mut p).is_err() { return; }
            let (ox, oy) = (info.rcWork.left - info.rcMonitor.left, info.rcWork.top - info.rcMonitor.top);
            p.rcNormalPosition = RECT { left: d.left - ox, top: d.top - oy, right: d.right - ox, bottom: d.bottom - oy };
            p.showCmd = SW_SHOWMINIMIZED.0 as u32;
            let _ = SetWindowPlacement(h, &p);
            return;
        }
        if IsZoomed(h).as_bool() { let _ = ShowWindow(h, SW_RESTORE); }
        let _ = SetWindowPos(h, None, d.left, d.top, d.right - d.left, d.bottom - d.top, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}
/// 用 WM_SYSCOMMAND 让应用自己处理；管理员窗口会被系统拒绝，转交助手
fn command(h: isize, c: u32, op: Op) {
    let r = unsafe { PostMessageW(Some(hw(h)), WM_SYSCOMMAND, WPARAM(c as usize), LPARAM(0)) };
    if r.is_err_and(|e| e.code() == E_ACCESSDENIED) { admin::send(op, h); }
}
pub fn minimize(h: isize) { command(h, SC_MINIMIZE, Op::Min); }
pub fn close(h: isize) { command(h, SC_CLOSE, Op::Close); }
pub fn zoom(h: isize) {
    if unsafe { IsZoomed(hw(h)) }.as_bool() { command(h, SC_RESTORE, Op::Restore) } else { command(h, SC_MAXIMIZE, Op::Max) }
}

// ---------- 图标与名称 ----------

pub fn shell_icon(target: &str, size: i32) -> Option<Pixels> {
    if let Some(p) = crate::uwp::icon(target, size) { return Some(p); }
    unsafe {
        let it: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(target), None).ok()?;
        let get = |n: i32| {
            let hb = it.GetImage(SIZE { cx: n, cy: n }, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK).ok()?;
            let p = crate::gfx::hbitmap_pixels(hb);
            let _ = DeleteObject(hb.into());
            p.filter(|p| p.1.chunks_exact(4).any(|c| c[3] != 0))
        };
        let p = get(size)?;
        // 只有小图标的程序：按小尺寸取就没有边框，也不会缩在中间
        if framed(&p) { get(48).or(Some(p)) } else { Some(p) }
    }
}
/// 应用只有小图标、要的又大时，系统会把它原样放在中间，外面再加一圈半透明细框
fn framed((n, px): &Pixels) -> bool {
    let n = *n as usize;
    if n < 72 { return false; }
    // 离边 d 的一圈，去掉四个圆角
    let ring = |d: usize| (8..n - 8).flat_map(move |i| [(i, d), (i, n - 1 - d), (d, i), (n - 1 - d, i)]).map(|(x, y)| px[(y * n + x) * 4 + 3]);
    ring(0).all(|a| (1..160).contains(&a)) && ring(5).all(|a| a == 0)
}

/// 应用自己没有图标，系统给的是「空白文档」或通用窗口图标
pub fn generic(target: &str) -> bool {
    unsafe {
        let stock = |id| { let mut i = SHSTOCKICONINFO { cbSize: size_of::<SHSTOCKICONINFO>() as u32, ..Default::default() }; SHGetStockIconInfo(id, SHGSI_SYSICONINDEX, &mut i).ok().map(|_| i.iSysImageIndex) };
        let Ok(it) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(target), None) else { return false };
        let Ok(id) = SHGetIDListFromObject(&it) else { return false };
        let mut f = SHFILEINFOW::default();
        let ok = SHGetFileInfoW(PCWSTR(id as _), Default::default(), Some(&mut f), size_of::<SHFILEINFOW>() as u32, SHGFI_PIDL | SHGFI_SYSICONINDEX) != 0;
        CoTaskMemFree(Some(id as _));
        ok && [SIID_DOCNOASSOC, SIID_APPLICATION].into_iter().filter_map(stock).any(|i| i == f.iIcon)
    }
}

pub fn is_image(p: &str) -> bool {
    let l = p.to_lowercase();
    [".png", ".jpg", ".jpeg", ".bmp", ".webp"].iter().any(|e| l.ends_with(e))
}

/// 图片文件 → 正方形图标，保持比例、居中，边长不超过 size
pub fn image_icon(path: &str, size: i32) -> Option<Pixels> {
    if std::fs::metadata(path).ok()?.len() > 16 << 20 { return None; }
    image_bytes(&std::fs::read(path).ok()?, size)
}
pub fn image_bytes(b: &[u8], size: i32) -> Option<Pixels> {
    use windows::Win32::Graphics::Imaging::*;
    unsafe {
        let f: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let d = f.CreateDecoderFromStream(&SHCreateMemStream(Some(b))?, std::ptr::null(), WICDecodeMetadataCacheOnDemand).ok()?;
        let s = d.GetFrame(0).ok()?;
        let (mut w, mut h) = (0u32, 0u32);
        s.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 || w > 8192 || h > 8192 { return None; }
        let n = size as u32;
        let k = (n as f32 / w.max(h) as f32).min(1.0);
        let (tw, th) = (((w as f32 * k) as u32).clamp(1, n), ((h as f32 * k) as u32).clamp(1, n));
        let z = f.CreateBitmapScaler().ok()?;
        z.Initialize(&s, tw, th, WICBitmapInterpolationModeFant).ok()?;
        let c = f.CreateFormatConverter().ok()?;
        c.Initialize(&z, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom).ok()?;
        let mut v = vec![0u8; (tw * th * 4) as usize];
        c.CopyPixels(std::ptr::null(), tw * 4, &mut v).ok()?;
        Some(crate::gfx::square(tw as i32, th as i32, v))
    }
}

pub fn window_icon(h: isize) -> Option<Pixels> {
    unsafe {
        let ask = |k: u32| {
            let mut r = 0usize;
            SendMessageTimeoutW(hw(h), WM_GETICON, WPARAM(k as usize), LPARAM(0), SMTO_ABORTIFHUNG, 80, Some(&mut r));
            r as isize
        };
        let mut i = ask(ICON_BIG);
        if i == 0 { i = GetClassLongPtrW(hw(h), GCLP_HICON) as isize; }
        if i == 0 { i = ask(ICON_SMALL2); }
        if i == 0 { return None; }
        crate::gfx::hicon_pixels(HICON(i as _))
    }
}

/// 正在看的窗口图标：有些软件用它表示状态（录制中、已连接……），这时 Dock 要跟着换。
/// 平时仍用 exe 里的，因为窗口上的往往只有 32 像素
#[derive(Default)]
pub struct Looks { wins: HashMap<isize, Look>, shown: HashMap<String, u64> }
struct Look { key: String, at: std::time::Instant, base: u64 }
/// 窗口出现后这么久以内换的图标，算启动时的正常设置
const SETTLE: std::time::Duration = std::time::Duration::from_secs(5);
impl Looks {
    /// 窗口现在的图标是 now，Dock 该用它（返回真）还是用应用本来的图标。same 判断它和本来的是不是同一幅，只在需要时才算
    fn differs(&mut self, win: isize, key: &str, now: u64, same: impl FnOnce() -> bool) -> bool {
        if self.wins.len() > 128 { self.wins.retain(|h, _| unsafe { IsWindow(Some(hw(*h))) }.as_bool()); }
        let l = self.wins.entry(win).or_insert_with(|| Look { key: key.into(), at: std::time::Instant::now(), base: now });
        // 句柄会被系统重复使用
        if l.key != key { *l = Look { key: key.into(), at: std::time::Instant::now(), base: now }; }
        if l.at.elapsed() < SETTLE { l.base = now; }
        if l.base == now { return false; }
        // 启动慢的软件过了很久才设好自己的图标，不算换
        if same() { l.base = now; return false; }
        true
    }
    /// 取这个应用现在的图标。check 为真表示只是看看有没有变，没变返回 None
    pub fn load(&mut self, key: &str, win: isize, check: bool, plain: impl Fn() -> Option<Pixels>) -> Option<Option<Pixels>> {
        use std::hash::{Hash, Hasher};
        let mut now = window_icon(win);
        let id = now.as_ref().map_or(0, |p| { let mut s = std::collections::hash_map::DefaultHasher::new(); p.hash(&mut s); s.finish() | 1 });
        let own = id != 0 && self.differs(win, key, id, || plain().is_some_and(|p| now.as_ref().is_some_and(|n| alike(n, &p))));
        let show = if own { id } else { 0 };
        let old = self.shown.insert(key.into(), show).unwrap_or(0);
        if check && old == show { return None; }
        Some(if own { now.take() } else { plain().or(now) })
    }
}
/// 大小不同的两张图是不是同一幅：缩成 8×8 格，哪一格都不能差太多（角上多个小圆点也算不同）
fn alike(a: &Pixels, b: &Pixels) -> bool {
    let grid = |(n, px): &Pixels| -> Vec<f32> {
        let n = *n as usize;
        let mut o = vec![0f32; 8 * 8 * 4];
        let mut c = vec![0f32; 8 * 8];
        for y in 0..n { for x in 0..n {
            let k = y * 8 / n * 8 + x * 8 / n;
            c[k] += 1.0;
            for i in 0..4 { o[k * 4 + i] += px[(y * n + x) * 4 + i] as f32; }
        } }
        for (i, v) in o.iter_mut().enumerate() { *v /= c[i / 4].max(1.0); }
        o
    };
    grid(a).chunks_exact(4).zip(grid(b).chunks_exact(4)).all(|(p, q)| p.iter().zip(q).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max) < 64.0)
}

/// 把窗口现在的图标存成 ico。固定了的 Java / Python 程序没在运行时也要显示自己的图标
pub fn keep_icon(h: isize, key: &str) -> Option<String> {
    use std::hash::{Hash, Hasher};
    let (n, px) = window_icon(h)?;
    let mut s = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut s);
    let d = crate::config::dir().join("icons");
    std::fs::create_dir_all(&d).ok()?;
    let f = d.join(format!("{:016x}.ico", s.finish()));
    std::fs::write(&f, ico(n, &px)?).ok()?;
    Some(f.to_string_lossy().into_owned())
}

/// 是不是 keep_icon 存的。交给系统取的话会当成缩略图，缩小还加一圈边框
pub fn kept_icon(f: &str) -> bool { f.ends_with(".ico") && std::path::Path::new(f).parent().is_some_and(|p| p == crate::config::dir().join("icons")) }

/// 预乘的 BGRA → 只有一张图的 ico
fn ico(n: u32, px: &[u8]) -> Option<Vec<u8>> {
    if !(1..=256).contains(&n) || px.len() != (n * n * 4) as usize { return None; }
    let mask = n.div_ceil(32) * 4 * n;
    let mut o = vec![0, 0, 1, 0, 1, 0, n as u8, n as u8, 0, 0, 1, 0, 32, 0];
    o.extend((40 + n * n * 4 + mask).to_le_bytes());
    o.extend(22u32.to_le_bytes());
    // BITMAPINFOHEADER：高度是颜色和遮罩两张加起来的
    for v in [40, n, n * 2, 1 | 32 << 16, 0, n * n * 4 + mask, 0, 0, 0, 0] { o.extend(v.to_le_bytes()); }
    for row in px.chunks_exact(n as usize * 4).rev() {
        for p in row.chunks_exact(4) {
            let a = p[3] as u32;
            let c = |v: u8| if a == 0 { 0 } else { ((v as u32 * 255 + a / 2) / a).min(255) as u8 };
            o.extend([c(p[0]), c(p[1]), c(p[2]), p[3]]);
        }
    }
    o.resize(o.len() + mask as usize, 0);
    Some(o)
}

pub fn stock_icon(id: SHSTOCKICONID) -> Option<Pixels> {
    unsafe {
        let mut i = SHSTOCKICONINFO { cbSize: size_of::<SHSTOCKICONINFO>() as u32, ..Default::default() };
        SHGetStockIconInfo(id, SHGSI_ICONLOCATION, &mut i).ok()?;
        res_icon(PCWSTR(i.szPath.as_ptr()), i.iIcon, 96)
    }
}
/// 「文件|序号」指明的图标
pub fn file_icon(s: &str, size: i32) -> Option<Pixels> {
    let (f, i) = s.rsplit_once('|')?;
    res_icon(&HSTRING::from(f), i.parse().ok()?, size)
}
fn res_icon(file: impl windows::core::Param<PCWSTR>, i: i32, size: i32) -> Option<Pixels> {
    unsafe {
        let mut ic = HICON::default();
        // 文件里没有这个图标时返回 S_FALSE，不给图标
        SHDefExtractIconW(file, i, 0, Some(&mut ic), None, size as u32).ok().ok()?;
        if ic.is_invalid() { return None; }
        let p = crate::gfx::hicon_pixels(ic);
        let _ = DestroyIcon(ic);
        p
    }
}

static BIN_FULL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn bin_cached() -> bool {
    BIN_FULL.load(std::sync::atomic::Ordering::SeqCst)
}

fn user_sid() -> Option<&'static str> {
    static SID: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    SID.get_or_init(|| unsafe {
        use windows::Win32::Security::{Authorization::ConvertSidToStringSidW, GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
        let mut tok = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok).ok()?;
        let mut need = 0u32;
        let _ = GetTokenInformation(tok, TokenUser, None, 0, &mut need);
        if (need as usize) < size_of::<TOKEN_USER>() { let _ = CloseHandle(tok); return None; }
        let mut buf = vec![0u64; (need as usize).div_ceil(size_of::<u64>())];
        let ok = GetTokenInformation(tok, TokenUser, Some(buf.as_mut_ptr() as _), (buf.len() * size_of::<u64>()) as u32, &mut need).is_ok();
        let _ = CloseHandle(tok);
        if !ok { return None; }
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut p = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut p).ok()?;
        let s = p.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(p.0 as _)));
        s
    }).as_deref()
}

/// 这个回收站目录里有没有删掉的东西。每一项是一对文件：$I 记着原来的位置，$R 是内容本身；
/// 只剩 $I 的是残留，资源管理器不算它，这里也不算
fn has_bin_entry(dir: &str) -> bool {
    use windows::Win32::Storage::FileSystem::*;
    unsafe {
        let mut fd = WIN32_FIND_DATAW::default();
        let Ok(h) = FindFirstFileExW(&HSTRING::from(format!("{dir}\\$I*")), FindExInfoBasic, &mut fd as *mut _ as _, FindExSearchNameMatch, None, FIND_FIRST_EX_FLAGS(0)) else {
            return false;
        };
        let mut found = false;
        loop {
            let n = fd.cFileName.iter().position(|c| *c == 0).unwrap_or(fd.cFileName.len());
            let name = String::from_utf16_lossy(&fd.cFileName[..n]);
            let body = || GetFileAttributesW(&HSTRING::from(format!("{dir}\\$R{}", name.get(2..).unwrap_or("")))) != INVALID_FILE_ATTRIBUTES || GetLastError() != ERROR_FILE_NOT_FOUND;
            if fd.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 == 0 && body() {
                found = true;
                break;
            }
            if FindNextFileW(h, &mut fd).is_err() { break; }
        }
        let _ = FindClose(h);
        found
    }
}

/// 快速判断回收站是否非空：只探测本地卷 `$Recycle.Bin` 是否存在任意一对 `$I*` / `$R*`，找到第 1 对即停。
/// 避免 `SHQueryRecycleBinW` 全量遍历所有条目（文件多或被安全软件 Hook `CreateFileW` 时会耗时数分钟）。
pub fn bin_full() -> bool {
    use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
    use windows::Win32::System::Diagnostics::Debug::{SetThreadErrorMode, SEM_FAILCRITICALERRORS, THREAD_ERROR_MODE};
    let sid = user_sid();
    unsafe {
        let mut prev = THREAD_ERROR_MODE(0);
        let changed = SetThreadErrorMode(SEM_FAILCRITICALERRORS, Some(&mut prev)).is_ok();
        let mask = GetLogicalDrives();
        let mut full = false;
        for i in 0..26u32 {
            if mask & (1 << i) == 0 { continue; }
            let drive = (b'A' + i as u8) as char;
            let root = HSTRING::from(format!("{drive}:\\"));
            // 3 = DRIVE_FIXED, 2 = DRIVE_REMOVABLE（不触碰光驱和网络驱动器）
            let dt = GetDriveTypeW(&root);
            if dt != 3 && dt != 2 { continue; }
            if let Some(sid) = sid {
                if has_bin_entry(&format!("{drive}:\\$Recycle.Bin\\{sid}")) { full = true; break; }
            }
            // FAT32 / exFAT 等无 SID 子目录的卷直接将 `$I*` 放在 `$Recycle.Bin` 下
            if has_bin_entry(&format!("{drive}:\\$Recycle.Bin")) { full = true; break; }
        }
        if changed { let _ = SetThreadErrorMode(prev, None); }
        full
    }
}

/// 能不能一直盯着这个盘：盯着的时候盘弹不出来，所以 USB、存储卡、虚拟磁盘都不盯，问不出来的也不盯
fn stays(drive: char) -> bool {
    use windows::Win32::Storage::FileSystem::*;
    const QUERY: u32 = 0x002D_1400; // IOCTL_STORAGE_QUERY_PROPERTY
    unsafe {
        let Ok(h) = CreateFileW(&HSTRING::from(format!("\\\\.\\{drive}:")), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, Default::default(), None) else { return false };
        // STORAGE_PROPERTY_QUERY 全 0 就是查询设备描述；STORAGE_DEVICE_DESCRIPTOR 的 BusType 在第 28 字节
        let (q, mut o, mut n) = ([0u32; 3], [0u32; 256], 0u32);
        let ok = windows::Win32::System::IO::DeviceIoControl(h, QUERY, Some(q.as_ptr() as _), 12, Some(o.as_mut_ptr() as _), 1024, Some(&mut n), None).is_ok();
        let _ = CloseHandle(h);
        // 4 火线 7 USB 12 SD 13 MMC 14、15 虚拟磁盘
        ok && n >= 32 && ![4, 7, 12, 13, 14, 15].contains(&o[7])
    }
}

/// 回收站里一有东西进出就发 WM_BIN。线程平时睡着，不占 CPU；没盯着的盘由每分钟的检查兜底。
/// 不用 SHChangeNotifyRegister：实测有的电脑上一条通知都收不到
pub fn watch_bin(ui: HWND) {
    use windows::Win32::Storage::FileSystem::*;
    let ui = ui.0 as isize;
    let _ = std::thread::Builder::new().stack_size(128 * 1024).spawn(move || unsafe {
        let Some(sid) = user_sid() else { return };
        let mask = GetLogicalDrives();
        let mut v: Vec<HANDLE> = (0..26u8).filter(|i| mask & (1 << i) != 0).map(|i| (b'A' + i) as char)
            // 3 = DRIVE_FIXED
            .filter(|d| GetDriveTypeW(&HSTRING::from(format!("{d}:\\"))) == 3 && stays(*d))
            .filter_map(|d| FindFirstChangeNotificationW(&HSTRING::from(format!("{d}:\\$Recycle.Bin\\{sid}")), false, FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME).ok()).collect();
        while !v.is_empty() {
            let i = WaitForMultipleObjects(&v, false, INFINITE).0 as usize;
            if i >= v.len() { return crate::config::log("回收站监听中断，改为每分钟检查"); }
            if PostMessageW(Some(HWND(ui as _)), crate::WM_BIN, WPARAM(0), LPARAM(0)).is_err() { return; }
            // 一次删很多时别跟着忙
            std::thread::sleep(std::time::Duration::from_millis(100));
            // 目录没了之类：不再盯这个盘
            if FindNextChangeNotification(v[i]).is_err() { let _ = FindCloseChangeNotification(v.remove(i)); }
        }
    });
}

/// 后台核对回收站状态，避免阻塞界面线程；查询期间又有请求则结束后再查一次
pub fn bin_async(ui: HWND) {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    static WANT: AtomicUsize = AtomicUsize::new(0);
    if WANT.fetch_add(1, SeqCst) > 0 { return; }
    let ui = ui.0 as isize;
    let r = std::thread::Builder::new().stack_size(128 * 1024).spawn(move || loop {
        let n = WANT.load(SeqCst);
        let v = bin_full();
        if BIN_FULL.swap(v, SeqCst) != v {
            unsafe { let _ = PostMessageW(Some(HWND(ui as _)), crate::WM_NOTE, WPARAM(crate::NOTE_BIN), LPARAM(0)); }
        }
        if WANT.compare_exchange(n, 0, SeqCst, SeqCst).is_ok() { return; }
    });
    if r.is_err() { WANT.store(0, SeqCst); }
}

pub fn display_name(target: &str) -> Option<String> {
    unsafe {
        if target.to_lowercase().ends_with(".exe") {
            let ps: Option<IPropertyStore> = SHGetPropertyStoreFromParsingName(&HSTRING::from(target), None, GPS_DEFAULT).ok();
            if let Some(d) = ps.and_then(|p| prop_string(&p, &PKEY_FileDescription)) { return Some(d); }
        }
        let it: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(target), None).ok()?;
        let p = it.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as _));
        s.map(|s| s.trim_end_matches(".lnk").trim_end_matches(".exe").to_string())
    }
}

/// 快捷方式 → (目标 exe, AUMID)
pub fn resolve_link(path: &str) -> Option<(String, String)> { read_link(path).map(|l| (l.0, l.1)) }
/// 快捷方式 → (目标 exe, AUMID, 参数)
fn read_link(path: &str) -> Option<(String, String, String)> {
    unsafe {
        let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        l.cast::<IPersistFile>().ok()?.Load(&HSTRING::from(path), STGM_READ).ok()?;
        let mut b = [0u16; 1024];
        let _ = l.GetPath(&mut b, std::ptr::null_mut(), 0);
        let n = b.iter().position(|&c| c == 0).unwrap_or(0);
        let id = l.cast::<IPropertyStore>().ok().and_then(|p| prop_string(&p, &PKEY_AppUserModel_ID)).unwrap_or_default();
        // 参数可以很长，放不下就当没有
        let mut a = vec![0u16; 8192];
        let args = l.GetArguments(&mut a).ok().map(|_| String::from_utf16_lossy(&a[..a.iter().position(|&c| c == 0).unwrap_or(0)])).unwrap_or_default();
        Some((String::from_utf16_lossy(&b[..n]), id, args))
    }
}

/// 固定项 → 归组键。目标是 Java / Python 时要看参数才知道是哪个程序
pub fn pin_key(t: &str, args: &str) -> String {
    prog(t, &split_args(args)).map(|p| p.key).unwrap_or_else(|| target_key(t))
}

/// 固定项目标 → 归组键
pub fn target_key(t: &str) -> String {
    if let Some(a) = t.strip_prefix("shell:AppsFolder\\") {
        // AppsFolder 里的桌面应用会以 {已知文件夹GUID}\路径 或自定义 AUMID 表示
        if a.contains('!') { return a.to_lowercase(); }
        if let Some(p) = appsfolder_exe(t) { return p.to_lowercase(); }
        return a.to_lowercase();
    }
    if t.to_lowercase().ends_with(".lnk") {
        if let Some((exe, id, args)) = read_link(t) {
            if exe.is_empty() && t.to_lowercase().ends_with("file explorer.lnk") {
                return format!("{}\\explorer.exe", std::env::var("SystemRoot").unwrap_or("C:\\Windows".into())).to_lowercase();
            }
            return prog(&exe, &split_args(&args)).map(|p| p.key).unwrap_or_else(|| key_for(&exe, &id));
        }
    }
    t.to_lowercase()
}

fn appsfolder_exe(t: &str) -> Option<String> {
    unsafe {
        let it: IShellItem2 = SHCreateItemFromParsingName(&HSTRING::from(t), None).ok()?;
        let p = it.GetString(&PKEY_Link_TargetParsingPath).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as _));
        s.filter(|s| s.to_lowercase().ends_with(".exe"))
    }
}

/// 解析应用目标对应的本地文件路径，用于右键「打开文件位置」；UWP 商店应用等无本地路径时返回 None
pub fn reveal_path(t: &str) -> Option<String> {
    if let Some(a) = t.strip_prefix("shell:AppsFolder\\") {
        if a.contains('!') { return None; }
        let p = unsafe {
            SHCreateItemFromParsingName::<_, _, IShellItem2>(&HSTRING::from(t), None).ok().and_then(|it| {
                let raw = it.GetString(&PKEY_Link_TargetParsingPath).ok()?;
                let s = raw.to_string().ok();
                CoTaskMemFree(Some(raw.0 as _));
                s
            })
        };
        if let Some(path) = p.map(|s| env_path(&s)).filter(|s| !s.is_empty() && std::path::Path::new(s).exists()) {
            return Some(path);
        }
        let fallback = env_path(a);
        if std::path::Path::new(&fallback).exists() {
            return Some(fallback);
        }
        return None;
    }
    let path = env_path(t);
    if !path.is_empty() && std::path::Path::new(&path).exists() {
        return Some(path);
    }
    None
}

/// 从通知或开始菜单的应用标识反查桌面程序路径（UWP/商店应用含 `!`，不按路径匹配）。
pub fn aumid_exe(aumid: &str) -> Option<String> {
    if aumid.is_empty() || aumid.contains('!') { return None; }
    let norm = aumid.replace('/', "\\");
    if norm.contains(":\\") { return Some(norm); }
    let key = norm.to_ascii_lowercase();
    static CACHE: std::sync::OnceLock<std::sync::Mutex<HashMap<String, Option<String>>>> = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    if let Some(hit) = cache.lock().unwrap().get(&key) { return hit.clone(); }
    let found = appsfolder_exe(&format!("shell:AppsFolder\\{norm}"));
    let mut g = cache.lock().unwrap();
    if g.len() >= 128 { g.clear(); }
    g.insert(key, found.clone());
    found
}

// ---------- 启动 ----------

/// 把文件放进剪贴板，可在资源管理器里粘贴
pub fn copy_files(v: &[String]) {
    let mut w: Vec<u16> = v.iter().flat_map(|f| f.encode_utf16().chain([0])).collect();
    w.push(0);
    let d = DROPFILES { pFiles: size_of::<DROPFILES>() as u32, fWide: true.into(), ..Default::default() };
    // 15 = CF_HDROP
    unsafe { put_clip(15, &[std::slice::from_raw_parts(&d as *const _ as *const u8, size_of::<DROPFILES>()), std::slice::from_raw_parts(w.as_ptr() as *const u8, w.len() * 2)].concat()); }
}
/// 剪贴板里复制的文件
pub fn clip_files() -> Vec<String> {
    use windows::Win32::System::DataExchange::*;
    unsafe {
        if OpenClipboard(None).is_err() { return vec![]; }
        let v = GetClipboardData(15).map(|h| {
            let d = HDROP(h.0);
            (0..DragQueryFileW(d, u32::MAX, None)).map(|i| {
                let mut b = vec![0u16; DragQueryFileW(d, i, None) as usize + 1];
                let n = DragQueryFileW(d, i, Some(&mut b)) as usize;
                String::from_utf16_lossy(&b[..n])
            }).collect()
        }).unwrap_or_default();
        let _ = CloseClipboard();
        v
    }
}
/// 把文件拖出去（系统标准拖放，松手才返回）；返回是否放下了
pub fn drag_files(v: &[String]) -> bool {
    use windows::Win32::System::Com::IDataObject;
    use windows::Win32::System::Ole::*;
    if v.is_empty() { return false; }
    unsafe {
        let ids: Vec<_> = v.iter().map(|f| ILCreateFromPathW(&HSTRING::from(f)).cast_const()).filter(|p| !p.is_null()).collect();
        let r = (|| -> windows::core::Result<bool> {
            let d: IDataObject = SHCreateShellItemArrayFromIDLists(&ids)?.BindToHandler(None, &BHID_DataObject)?;
            OleInitialize(None)?;
            let r = SHDoDragDrop(None, &d, None, DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK);
            OleUninitialize();
            Ok(r?.0 != 0)
        })();
        for p in ids { ILFree(Some(p)); }
        r.unwrap_or(false)
    }
}
pub fn copy_text(s: &str) {
    let w: Vec<u16> = s.encode_utf16().chain([0]).collect();
    unsafe { put_clip(13, std::slice::from_raw_parts(w.as_ptr() as *const u8, w.len() * 2)); }
}
unsafe fn put_clip(kind: u32, data: &[u8]) {
    use windows::Win32::System::{DataExchange::*, Memory::*};
    let Ok(m) = GlobalAlloc(GMEM_MOVEABLE, data.len()) else { return };
    let p = GlobalLock(m) as *mut u8;
    if p.is_null() { let _ = GlobalFree(Some(m)); return; }
    std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
    let _ = GlobalUnlock(m);
    if OpenClipboard(None).is_err() { let _ = GlobalFree(Some(m)); return; }
    let _ = EmptyClipboard();
    // 成功后内存归系统；没交出去的自己释放
    if SetClipboardData(kind, Some(HANDLE(m.0))).is_err() { let _ = GlobalFree(Some(m)); }
    let _ = CloseClipboard();
}
/// 剪贴板历史用的全文。密码管理器等声明「不要记录」的内容返回 None
pub fn clip_note() -> Option<String> {
    use windows::Win32::System::{DataExchange::*, Memory::*};
    unsafe {
        // 复制的程序可能还占着剪贴板
        let mut n = 0;
        while OpenClipboard(None).is_err() { n += 1; if n > 5 { return None; } std::thread::sleep(std::time::Duration::from_millis(8)); }
        let id = |s: PCWSTR| RegisterClipboardFormatW(s);
        let barred = [w!("ExcludeClipboardContentFromMonitorProcessing"), w!("Clipboard Viewer Ignore")].into_iter().any(|s| IsClipboardFormatAvailable(id(s)).is_ok())
            || GetClipboardData(id(w!("CanIncludeInClipboardHistory"))).ok().is_some_and(|h| { let g = HGLOBAL(h.0); let p = GlobalLock(g) as *const u32; let no = !p.is_null() && GlobalSize(g) >= 4 && *p == 0; let _ = GlobalUnlock(g); no });
        let t = if barred { None } else { GetClipboardData(13).ok().and_then(|h| {
            let g = HGLOBAL(h.0);
            let p = GlobalLock(g) as *const u16;
            if p.is_null() { return None; }
            // 太长的不留，免得占内存
            let v = std::slice::from_raw_parts(p, GlobalSize(g) / 2);
            let n = v.iter().position(|c| *c == 0).unwrap_or(v.len());
            let s = (n <= 65536).then(|| String::from_utf16_lossy(&v[..n]));
            let _ = GlobalUnlock(g);
            s
        }) };
        let _ = CloseClipboard();
        t.filter(|s| !s.trim().is_empty())
    }
}

/// 剪贴板里的文字（第一行）
pub fn clip_text() -> String { clip_all().lines().next().unwrap_or("").trim().to_string() }
pub fn clip_all() -> String {
    use windows::Win32::System::{DataExchange::*, Memory::*};
    unsafe {
        if OpenClipboard(None).is_err() { return String::new(); }
        let t = GetClipboardData(13).ok().and_then(|h| {
            let g = HGLOBAL(h.0);
            let p = GlobalLock(g) as *const u16;
            if p.is_null() { return None; }
            let v = std::slice::from_raw_parts(p, GlobalSize(g) / 2);
            let s = String::from_utf16_lossy(&v[..v.iter().position(|c| *c == 0).unwrap_or(v.len())]);
            let _ = GlobalUnlock(g);
            Some(s)
        }).unwrap_or_default();
        let _ = CloseClipboard();
        t
    }
}

/// 展开 %APPDATA% 这类环境变量
pub(crate) fn env_path(s: &str) -> String {
    if !s.contains('%') || s.contains("://") { return s.into(); }
    let mut b = [0u16; 2048];
    let n = unsafe { windows::Win32::System::Environment::ExpandEnvironmentStringsW(&HSTRING::from(s), Some(&mut b)) } as usize;
    if n == 0 || n > b.len() { s.into() } else { String::from_utf16_lossy(&b[..n - 1]) }
}

/// 不一定装了 Windows Terminal，启动别名也可能被关掉，没有就用 PowerShell
pub fn terminal() -> &'static str {
    // 应用别名是一种特殊链接，exists() 会说它不存在
    let has = || std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("wt.exe").symlink_metadata().is_ok()));
    if has() { "wt.exe" } else { "powershell.exe" }
}

pub fn launch(target: &str, args: &str) {
    // Dock/面板多为 WS_EX_NOACTIVATE，趁刚收到点击输入先放行前台权限，避免冷启动的应用被压在后面
    unsafe { let _ = AllowSetForegroundWindow(ASFW_ANY); }
    // runas: 前缀表示以管理员身份运行，由系统弹出确认
    let (target, admin) = match target.strip_prefix("runas:") { Some(t) => (t, true), None => (target, false) };
    let (t, a) = (env_path(target), args.to_string());
    // 独立线程：某些 Shell 扩展会卡很久
    let _ = std::thread::Builder::new().stack_size(512 * 1024).spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let (f, p) = (HSTRING::from(&t), HSTRING::from(&a));
        // Java / Python 程序常按当前文件夹找资源，用 jar 或脚本所在的，和双击打开时一样
        let own = host(&t).and_then(|_| split_args(&a).pop()).filter(|f| f.contains(":\\")).unwrap_or_else(|| t.clone());
        let dir = std::path::Path::new(&own).parent().filter(|_| t.contains(":\\")).map(|d| HSTRING::from(d.as_os_str())).unwrap_or_default();
        let mut i = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32, fMask: SEE_MASK_NOASYNC, lpFile: PCWSTR(f.as_ptr()), lpVerb: if admin { w!("runas") } else { PCWSTR::null() },
            lpParameters: if a.is_empty() { PCWSTR::null() } else { PCWSTR(p.as_ptr()) },
            lpDirectory: if dir.is_empty() { PCWSTR::null() } else { PCWSTR(dir.as_ptr()) },
            nShow: SW_SHOWNORMAL.0, ..Default::default()
        };
        if let Err(e) = ShellExecuteExW(&mut i) { crate::config::log(&format!("启动失败 {t}: {e}")); }
        CoUninitialize();
    });
}

/// 托盘图标属于 exe，要打开它的界面时该启动哪个。apps 是开始菜单里各应用的程序路径：
/// 有它自己就是它；没有时，同一个文件夹里正好只有一个应用，那就是它的主程序；拿不准的仍用它自己
fn tray_main<'a>(exe: &'a str, apps: &'a [String]) -> &'a str {
    if apps.iter().any(|a| a.eq_ignore_ascii_case(exe)) { return exe; }
    let dir = |p: &str| p.rsplit_once('\\').map(|x| x.0.to_lowercase()).unwrap_or_default();
    let d = dir(exe);
    let win = std::env::var("SystemRoot").unwrap_or("C:\\Windows".into()).to_lowercase();
    // 系统文件夹里的程序彼此无关
    if d.is_empty() || d == win || d.starts_with(&format!("{win}\\")) { return exe; }
    let mut same = apps.iter().filter(|a| a.to_lowercase().ends_with(".exe") && dir(a) == d);
    match same.next() { Some(a) if same.all(|b| b.eq_ignore_ascii_case(a)) => a, _ => exe }
}
/// 打开托盘图标对应的应用。应用列表平时不在内存里，现查；要问 Shell，放在工作线程
pub fn open_tray_app(exe: String) {
    // 和 launch 一样，趁刚收到点击先放行前台权限
    unsafe { let _ = AllowSetForegroundWindow(ASFW_ANY); }
    let _ = std::thread::Builder::new().stack_size(512 * 1024).spawn(move || {
        unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); }
        // 带参数的入口（如「火绒日志」）没有 exe，不算主程序
        let apps: Vec<String> = all_apps().iter().filter(|a| a.tier == 0 && !a.exe.is_empty()).filter_map(|a| reveal_path(&a.target)).collect();
        launch(tray_main(&exe, &apps), "");
        unsafe { CoUninitialize(); }
    });
}

pub fn recycle(files: &[String], ui: HWND) {
    let mut from: Vec<u16> = files.iter().flat_map(|f| f.encode_utf16().chain([0])).collect();
    from.push(0);
    let ui = ui.0 as isize;
    let _ = std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        // FOF_ALLOWUNDO：只进回收站，绝不直接删除；放不进回收站时系统会弹窗询问
        let mut o = SHFILEOPSTRUCTW { wFunc: FO_DELETE, pFrom: PCWSTR(from.as_ptr()), fFlags: (FOF_ALLOWUNDO.0 | FOF_WANTNUKEWARNING.0) as u16, ..Default::default() };
        let _ = SHFileOperationW(&mut o);
        CoUninitialize();
        bin_async(HWND(ui as _));
    });
}

/// 系统功能对应的入口和快捷键。入口留空表示没有
fn entry(cmd: &str) -> Option<(&'static str, &'static [VIRTUAL_KEY])> {
    Some(match cmd {
        ":desktop" => ("", &[VK_LWIN, VK_D]),
        ":shot" => ("ms-screenclip:", &[VK_LWIN, VK_SHIFT, VK_S]),
        // Windows 10 的截图工具不能录屏，用游戏栏
        ":record" if crate::sys::win10() => ("", &[VK_LWIN, VK_G]),
        // 新写法 ms-screenclip://capture/video 只认打包应用，我们用只会打开主窗口
        ":record" => ("ms-screenclip:?type=recording", &[VK_LWIN, VK_SHIFT, VK_R]),
        ":cast" => ("ms-settings-connectabledevices:devicediscovery", &[VK_LWIN, VK_K]),
        _ => return None,
    })
}
/// 系统里登记过这种链接。没登记的直接打开会弹出「选择应用」
fn has_scheme(uri: &str) -> bool {
    use windows::Win32::System::Registry::*;
    let Some((s, _)) = uri.split_once(':') else { return false };
    let mut k = HKEY::default();
    unsafe {
        let ok = RegOpenKeyExW(HKEY_CLASSES_ROOT, &HSTRING::from(s), None, KEY_READ, &mut k).is_ok();
        if ok { let _ = RegCloseKey(k); }
        ok
    }
}
/// 显示桌面、截图、录屏、投屏：直接找系统打开，不行才模拟快捷键。
/// 快捷键可能被系统策略关掉、被别的软件占用，前台是管理员窗口时也发不过去
pub fn system(cmd: &str) {
    let Some((uri, ks)) = entry(cmd) else { return };
    let desktop = cmd == ":desktop";
    unsafe { let _ = AllowSetForegroundWindow(ASFW_ANY); }
    std::thread::spawn(move || unsafe {
        // 等面板收起、焦点回到原应用
        std::thread::sleep(std::time::Duration::from_millis(90));
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let r = if desktop {
            CoCreateInstance::<_, IShellDispatch4>(&Shell, None, CLSCTX_ALL).and_then(|s| s.ToggleDesktop())
        } else if has_scheme(uri) {
            let f = HSTRING::from(uri);
            let mut i = SHELLEXECUTEINFOW { cbSize: size_of::<SHELLEXECUTEINFOW>() as u32, fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI, lpFile: PCWSTR(f.as_ptr()), nShow: SW_SHOWNORMAL.0, ..Default::default() };
            ShellExecuteExW(&mut i)
        } else { Err(E_NOTIMPL.into()) };
        CoUninitialize();
        if let Err(e) = r {
            if desktop || !uri.is_empty() { crate::config::log(&format!("系统入口打不开，改用快捷键 {uri}: {e}")); }
            keys(ks);
        }
    });
}

/// 发送组合键，如 [VK_LWIN, VK_N]
pub fn keys(ks: &[VIRTUAL_KEY]) {
    let mk = |k: VIRTUAL_KEY, up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: k, dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) }, ..Default::default() } },
    };
    let v: Vec<INPUT> = ks.iter().map(|&k| mk(k, false)).chain(ks.iter().rev().map(|&k| mk(k, true))).collect();
    unsafe { SendInput(&v, size_of::<INPUT>() as i32); }
}

/// 开始菜单全部应用，已标好分类
/// 带盘符的路径且文件已不在。「::{…}」是资源管理器、控制面板这类系统入口，不是路径
pub fn gone(p: &str) -> bool {
    let b = p.as_bytes();
    b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && !std::path::Path::new(p).exists()
}
pub fn all_apps() -> Vec<crate::launcher::Item> {
    let mut v: Vec<_> = app_list().into_iter().map(|x| x.0).collect();
    v.sort_by_key(|a| a.name.to_lowercase());
    v.dedup_by(|a, b| a.target == b.target);
    v
}
/// (应用, 指向的程序, 参数)
pub fn app_list() -> Vec<(crate::launcher::Item, String, String)> {
    let mut v = vec![];
    unsafe {
        let Ok(f): windows::core::Result<IShellItem> = SHCreateItemFromParsingName(w!("shell:AppsFolder"), None) else { return vec![] };
        let Ok(e): windows::core::Result<IEnumShellItems> = f.BindToHandler(None, &BHID_EnumItems) else { return vec![] };
        let own = |p: PWSTR| { let s = p.to_string().unwrap_or_default(); CoTaskMemFree(Some(p.0 as _)); s };
        loop {
            let mut it = [None];
            if e.Next(&mut it, None).is_err() { break; }
            let Some(it) = it[0].take() else { break };
            let get = |k| it.GetDisplayName(k).ok().map(own);
            let (Some(n), Some(id)) = (get(SIGDN_NORMALDISPLAY), get(SIGDN_PARENTRELATIVEPARSING)) else { continue };
            let i2 = it.cast::<IShellItem2>().ok();
            let prop = |k: &PROPERTYKEY| i2.as_ref().and_then(|i| i.GetString(k).ok()).map(own).unwrap_or_default();
            let (path, args) = (prop(&PKEY_Link_TargetParsingPath), prop(&PKEY_Link_Arguments));
            let mut i = crate::launcher::Item::new(&n, &id, &path, &args);
            // 程序已经删掉、只剩快捷方式的失效入口
            if gone(&path) { i.tier = 2; }
            v.push((i, path, args));
        }
    }
    crate::launcher::demote(&mut v);
    v
}
/// 快捷方式的信息；文件不在时为 None
pub fn link_info(f: &str) -> Option<crate::startpins::Link> {
    if !std::path::Path::new(f).is_file() { return None; }
    unsafe {
        let it: IShellItem2 = SHCreateItemFromParsingName(&HSTRING::from(f), None).ok()?;
        let own = |p: PWSTR| { let s = p.to_string().unwrap_or_default(); CoTaskMemFree(Some(p.0 as _)); s };
        let prop = |k: &PROPERTYKEY| it.GetString(k).map(own).unwrap_or_default();
        Some((it.GetDisplayName(SIGDN_NORMALDISPLAY).map(own).ok()?, prop(&PKEY_AppUserModel_ID), prop(&PKEY_Link_TargetParsingPath), prop(&PKEY_Link_Arguments)))
    }
}

const SHOT_W: u32 = 448;
const SHOT_H: u32 = 260;
const SHOT_MAGIC: &[u8; 4] = b"DGS1";

fn fit_shot(w: u32, h: u32) -> (u32, u32) {
    let k = (SHOT_W as f32 / w as f32).min(SHOT_H as f32 / h as f32).min(1.0);
    (((w as f32 * k).round() as u32).max(1), ((h as f32 * k).round() as u32).max(1))
}
fn near_black(px: &[u8]) -> bool {
    let n = px.len() / 4;
    n == 0 || px.chunks_exact(4).filter(|p| p[0] < 8 && p[1] < 8 && p[2] < 8).count() * 100 / n > 95
}
/// 将 DWMWA_EXTENDED_FRAME_BOUNDS 映射到原始抓拍位图内的裁剪矩形，裁掉 Win11 隐形缩放边框
fn crop_rect(wr: RECT, ef: RECT) -> (u32, u32, u32, u32) {
    let (rw, rh) = ((wr.right - wr.left).max(0) as u32, (wr.bottom - wr.top).max(0) as u32);
    if rw == 0 || rh == 0 { return (0, 0, 0, 0); }
    let l = (ef.left - wr.left).clamp(0, rw as i32) as u32;
    let t = (ef.top - wr.top).clamp(0, rh as i32) as u32;
    let r = (ef.right - wr.left).clamp(0, rw as i32) as u32;
    let b = (ef.bottom - wr.top).clamp(0, rh as i32) as u32;
    if r > l && b > t && r - l >= 16 && b - t >= 16 { (l, t, r - l, b - t) } else { (0, 0, rw, rh) }
}
/// 处理 alpha 并裁掉 Qt/分层窗口外圈透明阴影；传统 GDI 窗口（alpha 为 0 但有彩色像素）整体补全为不透明
fn prepare_shot_region(px: &mut [u8], sw: u32, _sh: u32, crop: (u32, u32, u32, u32)) -> (u32, u32, u32, u32) {
    let (cx, cy, cw, ch) = crop;
    if cw < 16 || ch < 16 { return crop; }
    let (mut gdi_nz, mut opaque) = (0usize, 0usize);
    let (mut min_x, mut max_x, mut min_y, mut max_y) = (cx + cw, cx, cy + ch, cy);
    for y in cy..cy + ch {
        let row = (y * sw) as usize;
        for x in cx..cx + cw {
            let i = (row + x as usize) * 4;
            let a = px[i + 3];
            if a == 0 && (px[i] != 0 || px[i + 1] != 0 || px[i + 2] != 0) {
                px[i + 3] = 255;
                gdi_nz += 1;
            } else if a >= 240 {
                opaque += 1;
            }
            if px[i + 3] >= 96 {
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
        }
    }
    let total = (cw as usize) * (ch as usize);
    if opaque == 0 || gdi_nz * 20 > total {
        for y in cy..cy + ch {
            let row = (y * sw) as usize;
            for x in cx..cx + cw { px[(row + x as usize) * 4 + 3] = 255; }
        }
        return crop;
    }
    let (fx, fy, fw, fh) = if min_x <= max_x && min_y <= max_y {
        let (mx, my) = (cw * 15 / 100, ch * 15 / 100);
        let nx0 = cx + (min_x - cx).min(mx);
        let ny0 = cy + (min_y - cy).min(my);
        let nx1 = cx + cw - (cx + cw - 1 - max_x).min(mx);
        let ny1 = cy + ch - (cy + ch - 1 - max_y).min(my);
        if nx1 > nx0 && ny1 > ny0 && nx1 - nx0 >= 16 && ny1 - ny0 >= 16 { (nx0, ny0, nx1 - nx0, ny1 - ny0) } else { crop }
    } else {
        crop
    };
    // Direct2D 需要预乘 BGRA；确保半透明圆角边缘满足 rgb <= a，避免发白或黑边伪影
    for y in fy..fy + fh {
        let row = (y * sw) as usize;
        for x in fx..fx + fw {
            let i = (row + x as usize) * 4;
            let a = px[i + 3];
            if a < 255 && (px[i] > a || px[i + 1] > a || px[i + 2] > a) {
                let a16 = a as u16;
                for c in 0..3 { px[i + c] = ((px[i + c] as u16 * a16 + 127) / 255) as u8; }
            }
        }
    }
    (fx, fy, fw, fh)
}
/// 区域均值缩小（box filter），支持自定义行步长（既供 PrintWindow 也供 D3D11 纹理映射直接缩放）
fn scale_shot_pitch(src: &[u8], row_pitch: usize, (cx, cy, cw, ch): (u32, u32, u32, u32), dw: u32, dh: u32, force_opaque: bool) -> Vec<u8> {
    let mut o = vec![0u8; (dw * dh * 4) as usize];
    for dy in 0..dh {
        let y0 = cy + (dy as u64 * ch as u64 / dh as u64) as u32;
        let y1 = (cy + ((dy + 1) as u64 * ch as u64 / dh as u64) as u32).max(y0 + 1).min(cy + ch);
        for dx in 0..dw {
            let x0 = cx + (dx as u64 * cw as u64 / dw as u64) as u32;
            let x1 = (cx + ((dx + 1) as u64 * cw as u64 / dw as u64) as u32).max(x0 + 1).min(cx + cw);
            let (mut b, mut g, mut r, mut a, mut n) = (0u32, 0u32, 0u32, 0u32, 0u32);
            for sy in y0..y1 {
                let row = sy as usize * row_pitch;
                for sx in x0..x1 {
                    let s = row + sx as usize * 4;
                    let pa = if force_opaque { 255 } else { src[s + 3] };
                    let (mut pb, mut pg, mut pr) = (src[s], src[s + 1], src[s + 2]);
                    if !force_opaque && pa < 255 && (pb > pa || pg > pa || pr > pa) {
                        let a16 = pa as u16;
                        pb = ((pb as u16 * a16 + 127) / 255) as u8;
                        pg = ((pg as u16 * a16 + 127) / 255) as u8;
                        pr = ((pr as u16 * a16 + 127) / 255) as u8;
                    }
                    b += pb as u32;
                    g += pg as u32;
                    r += pr as u32;
                    a += pa as u32;
                    n += 1;
                }
            }
            let half = n / 2;
            let d = ((dy * dw + dx) * 4) as usize;
            o[d] = ((b + half) / n) as u8;
            o[d + 1] = ((g + half) / n) as u8;
            o[d + 2] = ((r + half) / n) as u8;
            o[d + 3] = ((a + half) / n) as u8;
        }
    }
    o
}
fn scale_shot_crop(src: &[u8], sw: u32, _sh: u32, crop: (u32, u32, u32, u32), dw: u32, dh: u32) -> Vec<u8> {
    scale_shot_pitch(src, sw as usize * 4, crop, dw, dh, false)
}
#[cfg(test)]
fn scale_shot(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    scale_shot_crop(src, sw, sh, (0, 0, sw, sh), dw, dh)
}

/// 「窗口预览」开关状态；关闭时所有路径（含动画线程与后台抓帧线程）禁止截图、入库与落盘
static SHOTS_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// 留下来的预览帧：窗口 → (宽, 高, 像素)
static SHOTS: std::sync::Mutex<Option<HashMap<isize, (u32, u32, Vec<u8>)>>> = std::sync::Mutex::new(None);

pub fn shots_enabled() -> bool { SHOTS_ON.load(std::sync::atomic::Ordering::SeqCst) }

fn remove_shots_file(path: &std::path::Path) {
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(path.with_extension("tmp"));
}

/// 同步「窗口预览」开关；关闭时在持锁状态清空内存缓存并删除已有磁盘缓存文件，杜绝在途后台线程回写
pub fn set_shots_enabled(on: bool) {
    {
        let mut g = SHOTS.lock().unwrap();
        SHOTS_ON.store(on, std::sync::atomic::Ordering::SeqCst);
        if !on { *g = None; }
    }
    if !on && !cfg!(feature = "shot") { remove_shots_file(&shot_cache_path()); }
}

/// 立即清空内存中的所有预览帧（不依赖调用方局部记录）
pub fn clear_shots() { *SHOTS.lock().unwrap() = None; }

/// 让后台线程给窗口留一帧。抓一帧要几十毫秒，还得等那个窗口自己画，放在界面线程上会让动画掉帧
pub fn shoot(h: isize) {
    if !shots_enabled() { return; }
    static TX: std::sync::OnceLock<std::sync::mpsc::Sender<isize>> = std::sync::OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<isize>();
        std::thread::spawn(move || for h in rx {
            if !shots_enabled() { continue; }
            // 排到的时候已经最小化或正在做还原渐隐就不抓，免得把之前留好的那帧盖掉
            let w = hw(h);
            if unsafe { IsIconic(w) }.as_bool() || crate::fx::is_faded(w) { continue; }
            if let Some(s) = snapshot(h) {
                let mut g = SHOTS.lock().unwrap();
                if shots_enabled() { g.get_or_insert_with(HashMap::new).insert(h, s); }
            }
        });
        tx
    });
    let _ = tx.send(h);
}
/// 同步抓一帧并写入缓存（无动画最小化前调用，避免后台线程与最小化竞态）
pub fn capture_now(h: isize) -> bool {
    if !shots_enabled() { return false; }
    let w = hw(h);
    if unsafe { IsIconic(w) }.as_bool() || crate::fx::is_faded(w) { return false; }
    let Some(s) = snapshot(h) else { return false };
    let mut g = SHOTS.lock().unwrap();
    if !shots_enabled() { return false; }
    g.get_or_insert_with(HashMap::new).insert(h, s);
    true
}
/// 直接接收 WGC 捕获到的 GPU 纹理字节（按 row_pitch 裁掉透明外边并均值缩小后入库）
pub fn store_bgra_pitch(h: isize, src: &[u8], row_pitch: usize, sw: u32, sh: u32) -> bool {
    if !shots_enabled() { return false; }
    if h == 0 || sw < 16 || sh < 16 || row_pitch < (sw * 4) as usize || src.len() < (sh as usize - 1) * row_pitch + (sw * 4) as usize { return false; }
    let (mut opaque, mut min_x, mut max_x, mut min_y, mut max_y) = (0usize, sw, 0u32, sh, 0u32);
    for y in 0..sh {
        let row = y as usize * row_pitch;
        for x in 0..sw {
            let a = src[row + x as usize * 4 + 3];
            if a >= 240 { opaque += 1; }
            if a >= 96 {
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
        }
    }
    let force_opaque = opaque == 0;
    let crop = if !force_opaque && min_x <= max_x && min_y <= max_y {
        let (mx, my) = (sw * 15 / 100, sh * 15 / 100);
        let nx0 = min_x.min(mx);
        let ny0 = min_y.min(my);
        let nx1 = sw - (sw - 1 - max_x).min(mx);
        let ny1 = sh - (sh - 1 - max_y).min(my);
        if nx1 > nx0 && ny1 > ny0 && nx1 - nx0 >= 16 && ny1 - ny0 >= 16 { (nx0, ny0, nx1 - nx0, ny1 - ny0) } else { (0, 0, sw, sh) }
    } else {
        (0, 0, sw, sh)
    };
    let (dw, dh) = fit_shot(crop.2, crop.3);
    let px = scale_shot_pitch(src, row_pitch, crop, dw, dh, force_opaque);
    if near_black(&px) { return false; }
    let mut g = SHOTS.lock().unwrap();
    if !shots_enabled() { return false; }
    g.get_or_insert_with(HashMap::new).insert(h, (dw, dh, px));
    true
}
pub fn has_shot(h: isize) -> bool { SHOTS.lock().unwrap().as_ref().is_some_and(|m| m.contains_key(&h)) }
pub fn shot_size(h: isize) -> Option<(u32, u32)> { SHOTS.lock().unwrap().as_ref()?.get(&h).map(|s| (s.0, s.1)) }
pub fn shot<R>(h: isize, f: impl FnOnce(u32, u32, &[u8]) -> R) -> Option<R> { SHOTS.lock().unwrap().as_ref()?.get(&h).map(|s| f(s.0, s.1, &s.2)) }
pub fn keep_shots(live: impl Fn(isize) -> bool) { if let Some(m) = SHOTS.lock().unwrap().as_mut() { m.retain(|h, _| live(*h)); } }

fn shot_cache_path() -> std::path::PathBuf { std::env::temp_dir().join("deskglaze-shots.bin") }

fn encode_shots(entries: &[(isize, u32, u64, u32, u32, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(SHOT_MAGIC);
    out.extend_from_slice(&(entries.len().min(32) as u32).to_le_bytes());
    for &(h, pid, st, w, ht, px) in entries.iter().take(32) {
        if w < 16 || ht < 16 || w > SHOT_W || ht > SHOT_H || px.len() != (w * ht * 4) as usize { continue; }
        out.extend_from_slice(&(h as i64).to_le_bytes());
        out.extend_from_slice(&pid.to_le_bytes());
        out.extend_from_slice(&st.to_le_bytes());
        out.extend_from_slice(&w.to_le_bytes());
        out.extend_from_slice(&ht.to_le_bytes());
        out.extend_from_slice(px);
    }
    out
}

fn decode_shots(buf: &[u8]) -> Vec<(isize, u32, u64, u32, u32, Vec<u8>)> {
    if buf.len() < 8 || &buf[..4] != SHOT_MAGIC { return vec![]; }
    let count = u32::from_le_bytes(buf[4..8].try_into().unwrap()) as usize;
    let mut off = 8;
    let mut out = Vec::with_capacity(count.min(32));
    for _ in 0..count.min(32) {
        if off + 28 > buf.len() { break; }
        let h = i64::from_le_bytes(buf[off..off + 8].try_into().unwrap()) as isize;
        let pid = u32::from_le_bytes(buf[off + 8..off + 12].try_into().unwrap());
        let st = u64::from_le_bytes(buf[off + 12..off + 20].try_into().unwrap());
        let w = u32::from_le_bytes(buf[off + 20..off + 24].try_into().unwrap());
        let ht = u32::from_le_bytes(buf[off + 24..off + 28].try_into().unwrap());
        off += 28;
        if w < 16 || ht < 16 || w > SHOT_W || ht > SHOT_H { break; }
        let n = (w as usize) * (ht as usize) * 4;
        if off + n > buf.len() { break; }
        out.push((h, pid, st, w, ht, buf[off..off + n].to_vec()));
        off += n;
    }
    out
}

fn save_shots_to(path: &std::path::Path) {
    if !shots_enabled() {
        remove_shots_file(path);
        return;
    }
    let snap: Vec<(isize, u32, u32, Vec<u8>)> = {
        let g = SHOTS.lock().unwrap();
        match g.as_ref() {
            Some(m) => m.iter().map(|(&h, (w, ht, px))| (h, *w, *ht, px.clone())).collect(),
            None => Vec::new(),
        }
    };
    let mut live = Vec::new();
    for (h, w, ht, px) in snap {
        let wh = hw(h);
        if !unsafe { IsWindow(Some(wh)) }.as_bool() { continue; }
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(wh, Some(&mut pid)); }
        let st = if pid != 0 { start_of(pid) } else { 0 };
        if pid != 0 && st != 0 { live.push((h, pid, st, w, ht, px)); }
    }
    if !shots_enabled() || live.is_empty() {
        remove_shots_file(path);
        return;
    }
    let refs: Vec<_> = live.iter().map(|(h, p, s, w, ht, px)| (*h, *p, *s, *w, *ht, px.as_slice())).collect();
    let data = encode_shots(&refs);
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, data).is_ok() { let _ = std::fs::rename(&tmp, path); }
}

/// 退出前把已抓到的预览帧暂存到系统临时目录，重启或升级 DeskGlaze 后最小化窗口仍直接有缩略图（运行期不写盘）；
/// 预览关闭或无有效帧时主动清理旧文件
pub fn save_shots() { save_shots_to(&shot_cache_path()); }

fn load_shots_from(path: &std::path::Path) {
    if !shots_enabled() {
        remove_shots_file(path);
        return;
    }
    let buf = std::fs::read(path);
    // 无论文件是否有效，读取后立即删除，避免未加密窗口截图长期留在磁盘上
    remove_shots_file(path);
    let Ok(buf) = buf else { return };
    let entries = decode_shots(&buf);
    if entries.is_empty() { return; }
    let mut restored = HashMap::new();
    for (h, pid, st, w, ht, px) in entries {
        let wh = hw(h);
        if !unsafe { IsWindow(Some(wh)) }.as_bool() { continue; }
        let mut cur_pid = 0u32;
        unsafe { GetWindowThreadProcessId(wh, Some(&mut cur_pid)); }
        if cur_pid == pid && start_of(cur_pid) == st {
            restored.insert(h, (w, ht, px));
        }
    }
    if !restored.is_empty() {
        let mut g = SHOTS.lock().unwrap();
        if shots_enabled() {
            let m = g.get_or_insert_with(HashMap::new);
            for (h, v) in restored { m.entry(h).or_insert(v); }
        }
    }
}

/// 启动时按 (hwnd, pid, 进程启动时间) 精准恢复上次暂存的预览帧，并在读取后立刻删除临时文件
pub fn load_shots() { load_shots_from(&shot_cache_path()); }

/// 窗口实际可见内容区的宽高比（供预览卡自适应宽度使用）
pub fn window_aspect(h: isize, iconic: bool) -> Option<f32> {
    unsafe {
        let w = hw(h);
        if !iconic {
            let mut ef = RECT::default();
            if DwmGetWindowAttribute(w, DWMWA_EXTENDED_FRAME_BOUNDS, &mut ef as *mut _ as _, size_of::<RECT>() as u32).is_ok() {
                let (ew, eh) = (ef.right - ef.left, ef.bottom - ef.top);
                if ew >= 16 && eh >= 16 { return Some(ew as f32 / eh as f32); }
            }
            let mut wr = RECT::default();
            if GetWindowRect(w, &mut wr).is_ok() {
                let (rw, rh) = (wr.right - wr.left, wr.bottom - wr.top);
                if rw >= 16 && rh >= 16 { return Some(rw as f32 / rh as f32); }
            }
        } else {
            let mut p = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            if GetWindowPlacement(w, &mut p).is_ok() {
                let (nw, nh) = (p.rcNormalPosition.right - p.rcNormalPosition.left, p.rcNormalPosition.bottom - p.rcNormalPosition.top);
                if nw >= 16 && nh >= 16 { return Some(nw as f32 / nh as f32); }
            }
        }
        None
    }
}

/// 自己把整幅画面交给系统的窗口（UpdateLayeredWindow，如 EasyConnect）。PrintWindow 会让它把自己重画一遍，
/// 有些界面库经不起，之后就一直白屏、点不动，所以不抓；最小化后的预览用系统缩略图和图标代替
pub fn self_drawn(w: HWND) -> bool {
    let mut f = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
    unsafe { GetWindowLongW(w, GWL_EXSTYLE) as u32 & WS_EX_LAYERED.0 != 0 && GetLayeredWindowAttributes(w, None, None, Some(&mut f)).is_err() }
}

/// 窗口还在屏幕上时抓一帧，最小化后预览用。不还原、不改窗口位置。
pub fn snapshot(h: isize) -> Option<(u32, u32, Vec<u8>)> {
    unsafe {
        let w = hw(h);
        if h == 0 || !IsWindow(Some(w)).as_bool() || IsHungAppWindow(w).as_bool() || cloaked(w) != 0 || crate::fx::is_faded(w) || self_drawn(w) { return None; }
        let iconic = IsIconic(w).as_bool();
        let mut wr = RECT::default();
        if GetWindowRect(w, &mut wr).is_err() { return None; }
        let (mut width, mut height) = (wr.right - wr.left, wr.bottom - wr.top);
        // 最小化窗口的 GetWindowRect 只是标题栏大小，改用还原后的普通位置
        if iconic || width < 16 || height < 16 || width > 8192 || height > 8192 {
            let mut p = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            if GetWindowPlacement(w, &mut p).is_ok() {
                let (nw, nh) = (p.rcNormalPosition.right - p.rcNormalPosition.left, p.rcNormalPosition.bottom - p.rcNormalPosition.top);
                if nw >= 16 && nh >= 16 { (width, height) = (nw, nh); }
            }
        }
        if width < 16 || height < 16 || width > 8192 || height > 8192 { return None; }
        let mut ef = wr;
        let has_ef = !iconic && DwmGetWindowAttribute(w, DWMWA_EXTENDED_FRAME_BOUNDS, &mut ef as *mut _ as _, size_of::<RECT>() as u32).is_ok();
        let mem = CreateCompatibleDC(None);
        if mem.is_invalid() { return None; }
        let bi = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: width, biHeight: -height, biPlanes: 1, biBitCount: 32, ..Default::default() }, ..Default::default() };
        let mut bits = std::ptr::null_mut();
        let Ok(hb) = CreateDIBSection(Some(mem), &bi, DIB_RGB_COLORS, &mut bits, None, 0) else { let _ = DeleteDC(mem); return None; };
        let old = SelectObject(mem, hb.into());
        // 2 = PW_RENDERFULLCONTENT，这个 crate 版本没有导出这个常量
        let mut ok = PrintWindow(w, mem, PRINT_WINDOW_FLAGS(2)).as_bool();
        if !ok { ok = PrintWindow(w, mem, PRINT_WINDOW_FLAGS(0)).as_bool(); }
        let _ = GdiFlush();
        let raw = if ok && !bits.is_null() { Some(std::slice::from_raw_parts(bits as *const u8, (width * height * 4) as usize).to_vec()) } else { None };
        SelectObject(mem, old);
        let _ = DeleteObject(hb.into());
        let _ = DeleteDC(mem);
        let mut px = raw?;
        let (sw, sh) = (width as u32, height as u32);
        let init_crop = if has_ef { crop_rect(wr, ef) } else { (0, 0, sw, sh) };
        let crop = prepare_shot_region(&mut px, sw, sh, init_crop);
        let (dw, dh) = fit_shot(crop.2, crop.3);
        let px = if crop == (0, 0, sw, sh) && (dw, dh) == (sw, sh) { px } else { scale_shot_crop(&px, sw, sh, crop, dw, dh) };
        if near_black(&px) { return None; }
        Some((dw, dh, px))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_keeps_the_window_you_moved_to() {
        // 前台没变过，或者空着：再切一次
        assert!(stuck(1, 1, 7, false, true) && stuck(0, 1, 7, false, true));
        // 没人动过键鼠，前台却成了别的窗口：是系统挑的，也要切
        assert!(stuck(2, 1, 7, false, false));
        // 已经在前台，主人切到了别处，或者前面的是它自己的对话框
        assert!(!stuck(7, 1, 7, false, false) && !stuck(2, 1, 7, false, true) && !stuck(3, 1, 7, true, false));
    }
    #[test]
    fn system_entries() {
        for c in [":desktop", ":shot", ":record", ":cast"] { assert_eq!(entry(c).unwrap().1[0], VK_LWIN, "{c}"); }
        assert!(entry(":tasks").is_none());
        assert!(has_scheme("ms-settings:"));
        assert!(!has_scheme("deskglaze-no-such-scheme:") && !has_scheme(""));
    }

    /// 真的切换桌面、打开截图录屏和投屏，会影响当前桌面，只手动运行：cargo test live_system -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_system() {
        let front = || class_of(unsafe { GetForegroundWindow() });
        let desk = |c: &str| matches!(c, "Progman" | "WorkerW");
        let until = |ok: &dyn Fn(&str) -> bool| {
            let t = std::time::Instant::now();
            while !ok(&front()) && t.elapsed().as_secs() < 8 { std::thread::sleep(std::time::Duration::from_millis(20)); }
            let (c, ms) = (front(), t.elapsed().as_millis());
            assert!(ok(&c), "{ms} 毫秒后还是 {c}");
            std::thread::sleep(std::time::Duration::from_millis(1000));
            format!("{c} {ms} 毫秒")
        };
        if desk(&front()) { system(":desktop"); until(&|c| !desk(c)); }
        system(":desktop");
        println!("显示桌面: {}", until(&desk));
        system(":desktop");
        println!("切回窗口: {}", until(&|c| !desk(c)));
        for c in [":shot", ":record", ":cast"] {
            let a = front();
            system(c);
            println!("{c}: {}", until(&|b| b != a && !b.is_empty()));
            keys(&[VK_ESCAPE]);
            std::thread::sleep(std::time::Duration::from_millis(1000));
        }
    }

    #[test]
    fn bin_entry_matches_only_index_files() {
        let dir = std::env::temp_dir().join(format!("deskglaze_bin_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let at = &dir.display().to_string();
        assert!(!has_bin_entry(at));
        std::fs::write(dir.join("desktop.ini"), b"[.ShellClassInfo]").unwrap();
        std::fs::write(dir.join("$R123456.txt"), b"data").unwrap();
        std::fs::create_dir(dir.join("$Isubdir")).unwrap();
        assert!(!has_bin_entry(at));
        // 只剩信息、没有内容的是残留，不算
        std::fs::write(dir.join("$I999999.txt"), b"meta").unwrap();
        assert!(!has_bin_entry(at));
        std::fs::write(dir.join("$I777777"), b"meta").unwrap();
        std::fs::create_dir(dir.join("$R777777")).unwrap();
        assert!(has_bin_entry(at));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 真的往回收站放一个小文件，看通知多久到；之后只删掉自己放的这一个。只手动运行
    #[test]
    #[ignore]
    fn bin_watch_live() {
        use std::time::{Duration, Instant};
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let h = CreateWindowExW(Default::default(), w!("STATIC"), w!(""), WS_POPUP, 0, 0, 0, 0, None, None, None, None).unwrap();
            let wait = |ms: u64| {
                let t = Instant::now();
                let mut m = MSG::default();
                while t.elapsed() < Duration::from_millis(ms) {
                    while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() { if m.message == crate::WM_BIN { return Some(t.elapsed()); } let _ = DispatchMessageW(&m); }
                    std::thread::sleep(Duration::from_millis(5));
                }
                None
            };
            watch_bin(h);
            while wait(1000).is_some() {}
            let ext = format!("dgtest{}", std::process::id());
            let f = std::env::temp_dir().join(format!("a.{ext}"));
            std::fs::write(&f, b"x").unwrap();
            recycle(&[f.to_string_lossy().to_string()], HWND::default());
            let put = wait(8000);
            while wait(500).is_some() {}
            let full = bin_full();
            let dir = format!("{}\\$Recycle.Bin\\{}", &f.to_string_lossy()[..2], user_sid().unwrap());
            let mine: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| *x == *ext)).collect();
            for p in &mine { std::fs::remove_file(p).unwrap(); }
            let out = wait(8000);
            println!("放进去 {put:?} 移走 {out:?}，清掉自己的 {} 个文件", mine.len());
            assert!(put.is_some() && out.is_some() && full && mine.len() == 2);
        }
    }

    /// 与系统自己的统计对一遍；回收站东西多时很慢，只手动运行
    #[test]
    #[ignore]
    fn bin_full_matches_system() {
        let mut i = SHQUERYRBINFO { cbSize: size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
        unsafe { SHQueryRecycleBinW(None, &mut i).unwrap(); }
        assert_eq!(bin_full(), { i.i64NumItems } > 0);
    }

    #[test]
    fn bin_full_is_fast() {
        let t = std::time::Instant::now();
        let _ = bin_full();
        assert!(t.elapsed() < std::time::Duration::from_secs(2), "bin_full took {:?}", t.elapsed());
    }

    fn r(l: i32, t: i32, r: i32, b: i32) -> RECT { RECT { left: l, top: t, right: r, bottom: b } }

    #[test]
    fn finds_windows_parked_off_every_screen() {
        let screens = [r(0, 0, 1920, 1080), r(-1920, 0, 0, 1080)];
        assert!(!lost_on(r(100, 100, 900, 700), &screens));
        assert!(!lost_on(r(-1800, 40, -200, 800), &screens));
        // 只露出一条边仍算在屏上
        assert!(!lost_on(r(1900, 100, 2500, 700), &screens));
        assert!(lost_on(r(-21333, -21333, -20333, -20733), &screens));
        assert!(lost_on(r(4000, 4000, 5100, 4760), &screens));
    }

    #[test]
    fn puts_lost_windows_back_inside_the_work_area() {
        let work = r(0, 40, 1920, 1040);
        let kept = fit_back(r(-21333, -21333, -20333, -20733), work);
        assert_eq!((kept.right - kept.left, kept.bottom - kept.top), (1000, 600));
        assert!(kept.left >= work.left && kept.top >= work.top && kept.right <= work.right && kept.bottom <= work.bottom);
        // 过小或比屏幕还大：改成舒适尺寸
        let tiny = fit_back(r(-100, -100, -80, -80), work);
        assert_eq!((tiny.right - tiny.left, tiny.bottom - tiny.top), (1100, 760));
        let huge = fit_back(r(-8000, -8000, 8000, 8000), work);
        assert_eq!((huge.right - huge.left, huge.bottom - huge.top), (1100, 760));
        assert!(tiny.left >= work.left && huge.bottom <= work.bottom);
    }

    /// 真的打开一下开始菜单，会影响当前桌面，只手动运行：cargo test live_start -- --ignored
    #[test]
    #[ignore]
    fn live_start() {
        let wait = |want: bool| (0..30).any(|_| { std::thread::sleep(std::time::Duration::from_millis(50)); start_rect().is_some() == want });
        assert!(start_rect().is_none());
        keys(&[VK_CONTROL, VK_ESCAPE]);
        let open = wait(true);
        println!("开始菜单 {:?}", start_rect());
        if open { keys(&[VK_ESCAPE]); }
        assert!(open && wait(false));
    }
    #[test]
    fn activate_moves_an_offscreen_window_back() {
        unsafe {
            unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT { DefWindowProcW(h, m, w, l) }
            let class = w!("DeskGlazeOffscreenFixture");
            let wc = WNDCLASSW { lpfnWndProc: Some(proc), lpszClassName: class, ..Default::default() };
            let _ = RegisterClassW(&wc);
            let hwnd = CreateWindowExW(WINDOW_EX_STYLE(0), class, w!("deskglaze offscreen fixture"), WS_OVERLAPPEDWINDOW | WS_VISIBLE, 80, 80, 640, 480, None, None, None, None).unwrap();
            let _ = SetWindowPos(hwnd, None, -21333, -21333, 640, 480, SWP_NOZORDER | SWP_NOACTIVATE);
            assert!(lost(hwnd));
            // 最小化着的：只改还原后的位置，窗口本身不动
            let _ = ShowWindow(hwnd, SW_SHOWMINNOACTIVE);
            assert!(lost(hwnd));
            bring_back(hwnd);
            assert!(IsIconic(hwnd).as_bool() && !lost(hwnd));
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = SetWindowPos(hwnd, None, -21333, -21333, 640, 480, SWP_NOZORDER | SWP_NOACTIVATE);
            assert!(lost(hwnd));
            activate(hwnd.0 as isize);
            assert!(!lost(hwnd));
            let mut got = RECT::default();
            GetWindowRect(hwnd, &mut got).unwrap();
            assert!(got.right - got.left >= 48 && got.bottom - got.top >= 48);
            let _ = DestroyWindow(hwnd);
        }
    }

    #[test]
    fn preview_frames_stay_small_and_reject_black() {
        assert_eq!(fit_shot(1920, 1080), (448, 252));
        assert_eq!(fit_shot(200, 100), (200, 100));
        assert!(near_black(&[0, 0, 0, 255].repeat(20)));
        assert!(!near_black(&[40, 80, 120, 255].repeat(20)));
        // 区域均值缩放：(1,4,7,10)=22→6, (2,5,8,11)=26→7, (3,6,9,12)=30→8
        let src = [1u8, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255];
        assert_eq!(scale_shot(&src, 2, 2, 1, 1), vec![6, 7, 8, 255]);
    }

    #[test]
    fn preview_crop_shadow_trim_and_session_cache_roundtrip() {
        // Win11 隐形边框裁切
        assert_eq!(crop_rect(r(100, 100, 1100, 700), r(108, 100, 1092, 692)), (8, 0, 984, 592));
        assert_eq!(crop_rect(r(0, 0, 100, 80), r(95, 0, 100, 80)), (0, 0, 100, 80));

        // 分层窗口（模拟 Qt/微信）：裁掉 4px 透明阴影，保留 32x24 实体界面
        let (sw, sh) = (40u32, 32u32);
        let mut px = vec![0u8; (sw * sh * 4) as usize];
        for y in 0..sh {
            for x in 0..sw {
                let i = ((y * sw + x) * 4) as usize;
                if x >= 4 && x < 36 && y >= 4 && y < 28 {
                    px[i..i + 4].copy_from_slice(&[240, 240, 240, 255]);
                } else {
                    px[i..i + 4].copy_from_slice(&[10, 10, 10, 30]);
                }
            }
        }
        assert_eq!(prepare_shot_region(&mut px, sw, sh, (0, 0, sw, sh)), (4, 4, 32, 24));

        // 传统 GDI 窗口：客户区 alpha=0 但有白色内容，整体补全为不透明且不裁切
        let mut gdi = vec![0u8; (32 * 24 * 4) as usize];
        for p in gdi.chunks_exact_mut(4) { p.copy_from_slice(&[250, 250, 250, 0]); }
        assert_eq!(prepare_shot_region(&mut gdi, 32, 24, (0, 0, 32, 24)), (0, 0, 32, 24));
        assert!(gdi.chunks_exact(4).all(|p| p[3] == 255));

        // WGC 带行对齐填充（row_pitch > sw*4）的纹理直接缩存入库
        let pitch = 48usize * 4;
        let mut pitched = vec![0u8; pitch * 32];
        for y in 0..32u32 {
            for x in 0..40u32 {
                let i = y as usize * pitch + x as usize * 4;
                if x >= 4 && x < 36 && y >= 4 && y < 28 {
                    pitched[i..i + 4].copy_from_slice(&[120, 180, 240, 255]);
                }
            }
        }
        let _guard = SHOT_TEST_LOCK.lock().unwrap();
        let prev = shots_enabled();
        SHOTS_ON.store(true, std::sync::atomic::Ordering::SeqCst);
        let fake_h = 0x7FFF_0001isize;
        assert!(store_bgra_pitch(fake_h, &pitched, pitch, 40, 32));
        assert_eq!(shot_size(fake_h), Some((32, 24)));
        keep_shots(|h| h != fake_h);
        SHOTS_ON.store(prev, std::sync::atomic::Ordering::SeqCst);

        // 重启会话缓存编解码往返与损坏数据防护
        let sample = vec![80u8; (20 * 16 * 4) as usize];
        let enc = encode_shots(&[(12345, 999, 777777, 20, 16, &sample)]);
        let dec = decode_shots(&enc);
        assert_eq!(dec.len(), 1);
        assert_eq!((dec[0].0, dec[0].1, dec[0].2, dec[0].3, dec[0].4), (12345, 999, 777777, 20, 16));
        assert_eq!(dec[0].5, sample);
        assert!(decode_shots(b"BAD!").is_empty());
        assert!(decode_shots(&enc[..20]).is_empty());
    }

    static SHOT_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn shots_disabled_leaves_no_frames_and_cleans_disk_cache() {
        let _guard = SHOT_TEST_LOCK.lock().unwrap();
        let prev = shots_enabled();
        let dir = std::env::temp_dir().join(format!("deskglaze_shot_privacy_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cache = dir.join("deskglaze-shots.bin");
        let tmp = cache.with_extension("tmp");

        let hwnd = unsafe {
            unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT { DefWindowProcW(h, m, w, l) }
            let class = w!("DeskGlazeShotPrivacyFixture");
            let wc = WNDCLASSW { lpfnWndProc: Some(proc), lpszClassName: class, hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as _), ..Default::default() };
            let _ = RegisterClassW(&wc);
            CreateWindowExW(WINDOW_EX_STYLE(0), class, w!("deskglaze shot privacy fixture"), WS_OVERLAPPEDWINDOW | WS_VISIBLE, 80, 80, 320, 240, None, None, None, None).unwrap()
        };
        let id = hwnd.0 as isize;
        let bgra = vec![200u8; 32 * 24 * 4];

        // 1. 预览关闭时：所有路径都不截图、不入库、不写盘，并删除已有旧文件
        SHOTS_ON.store(false, std::sync::atomic::Ordering::SeqCst);
        clear_shots();
        std::fs::write(&cache, b"stale").unwrap();
        std::fs::write(&tmp, b"stale-tmp").unwrap();
        assert!(!store_bgra_pitch(id, &bgra, 32 * 4, 32, 24));
        assert!(!capture_now(id));
        shoot(id);
        std::thread::sleep(std::time::Duration::from_millis(60));
        assert!(!has_shot(id));
        save_shots_to(&cache);
        assert!(!cache.exists() && !tmp.exists());

        // 关闭状态下调用 load_shots_from：不恢复帧，并清理残留缓存文件
        std::fs::write(&cache, b"stale").unwrap();
        load_shots_from(&cache);
        assert!(!has_shot(id) && !cache.exists());

        // 2. 预览开启时：退出保存后重启恢复，并在 load_shots_from 读取后立即删除磁盘文件
        SHOTS_ON.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(store_bgra_pitch(id, &bgra, 32 * 4, 32, 24));
        assert!(has_shot(id));
        save_shots_to(&cache);
        assert!(cache.exists());

        clear_shots();
        assert!(!has_shot(id));
        load_shots_from(&cache);
        assert!(has_shot(id));
        assert!(!cache.exists() && !tmp.exists(), "load_shots 读取有效缓存后必须立即删盘");

        // 3. 损坏缓存文件在读取后同样立即删除
        std::fs::write(&cache, b"CORRUPT").unwrap();
        load_shots_from(&cache);
        assert!(!cache.exists(), "load_shots 读取无效缓存后也必须立即删盘");

        // 4. 内存缓存为空（SHOTS == None）时，save_shots_to 同样主动删除旧文件
        clear_shots();
        std::fs::write(&cache, b"stale-when-none").unwrap();
        save_shots_to(&cache);
        assert!(!cache.exists(), "SHOTS 为 None 时 save_shots 也应删掉残留旧文件");

        // 5. 运行中由开转关：清空内存缓存且退出不再写盘
        assert!(capture_now(id));
        assert!(has_shot(id));
        SHOTS_ON.store(false, std::sync::atomic::Ordering::SeqCst);
        clear_shots();
        assert!(!has_shot(id));
        save_shots_to(&cache);
        assert!(!cache.exists());

        unsafe { let _ = DestroyWindow(hwnd); }
        let _ = std::fs::remove_dir_all(&dir);
        SHOTS_ON.store(prev, std::sync::atomic::Ordering::SeqCst);
    }

    #[test]
    fn snapshot_keeps_a_frame_after_minimize() {
        unsafe {
            unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT { DefWindowProcW(h, m, w, l) }
            let class = w!("DeskGlazePreviewFixture");
            let wc = WNDCLASSW { lpfnWndProc: Some(proc), lpszClassName: class, hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as _), ..Default::default() };
            let _ = RegisterClassW(&wc);
            let hwnd = CreateWindowExW(WINDOW_EX_STYLE(0), class, w!("deskglaze preview fixture"), WS_OVERLAPPEDWINDOW | WS_VISIBLE, 80, 80, 640, 480, None, None, None, None).unwrap();
            let id = hwnd.0 as isize;
            let shot = snapshot(id);
            let _ = ShowWindow(hwnd, SW_SHOWMINNOACTIVE);
            let after = snapshot(id);
            let _ = DestroyWindow(hwnd);
            let (w, h, px) = shot.expect("visible window should yield a preview frame");
            assert!(w > 16 && h > 16 && px.len() == (w * h * 4) as usize);
            // 最小化后 PrintWindow 不一定还能画出内容，有帧就继续用，没有也不算失败
            if let Some((w, h, px)) = after { assert!(w > 16 && h > 16 && px.len() == (w * h * 4) as usize); }
        }
    }

    /// 自绘的分层窗口不能被叫去重画；只是设了透明度的照常抓
    #[test]
    fn self_drawn_window_is_never_asked_to_paint() {
        use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
        static ASKED: AtomicU32 = AtomicU32::new(0);
        unsafe {
            unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
                if matches!(m, WM_PAINT | WM_PRINT | WM_PRINTCLIENT | WM_ERASEBKGND | WM_NCPAINT) { ASKED.fetch_add(1, SeqCst); }
                DefWindowProcW(h, m, w, l)
            }
            let class = w!("DeskGlazeSelfDrawnFixture");
            let _ = RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), lpszClassName: class, hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as _), ..Default::default() });
            let new = |s| CreateWindowExW(WS_EX_LAYERED | WS_EX_NOACTIVATE, class, w!("deskglaze self drawn fixture"), s, 80, 80, 200, 120, None, None, None, None).unwrap();
            let h = new(WS_POPUP);
            let dc = CreateCompatibleDC(None);
            let bi = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: 200, biHeight: -120, biPlanes: 1, biBitCount: 32, ..Default::default() }, ..Default::default() };
            let mut bits = std::ptr::null_mut();
            let hb = CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
            std::slice::from_raw_parts_mut(bits as *mut u8, 200 * 120 * 4).fill(200);
            let old = SelectObject(dc, hb.into());
            let b = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8, ..Default::default() };
            UpdateLayeredWindow(h, None, None, Some(&SIZE { cx: 200, cy: 120 }), Some(dc), Some(&POINT::default()), COLORREF(0), Some(&b), ULW_ALPHA).unwrap();
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            ASKED.store(0, SeqCst);
            let (own, shot, asked) = (self_drawn(h), snapshot(h.0 as isize), ASKED.load(SeqCst));
            let _ = DestroyWindow(h);
            SelectObject(dc, old);
            let _ = DeleteObject(hb.into());
            let _ = DeleteDC(dc);
            assert!(own && shot.is_none());
            assert_eq!(asked, 0);

            let h = new(WS_POPUP);
            SetLayeredWindowAttributes(h, COLORREF(0), 240, LWA_ALPHA).unwrap();
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            // 等它画完、显示出来
            let _ = UpdateWindow(h);
            for _ in 0..3 { let _ = DwmFlush(); }
            let (own, shot) = (self_drawn(h), snapshot(h.0 as isize));
            let _ = DestroyWindow(h);
            assert!(!own, "只是半透明的窗口被当成自绘的");
            assert!(shot.is_some(), "没抓到");
        }
    }

    #[test]
    fn minimized_window_still_has_a_dwm_thumbnail() {
        unsafe {
            unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT { DefWindowProcW(h, m, w, l) }
            let class = w!("DeskGlazeMinimizedThumbFixture");
            let wc = WNDCLASSW { lpfnWndProc: Some(proc), lpszClassName: class, hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as _), ..Default::default() };
            let _ = RegisterClassW(&wc);
            let hwnd = CreateWindowExW(WINDOW_EX_STYLE(0), class, w!("deskglaze minimized thumb fixture"), WS_OVERLAPPEDWINDOW | WS_VISIBLE, 80, 80, 640, 480, None, None, None, None).unwrap();
            let dest = CreateWindowExW(WS_EX_TOOLWINDOW, class, w!("deskglaze thumb dest"), WS_POPUP, 0, 0, 32, 32, None, None, None, None).unwrap();
            let _ = ShowWindow(hwnd, SW_SHOWMINNOACTIVE);
            assert!(IsIconic(hwnd).as_bool());
            let thumb = DwmRegisterThumbnail(dest, hwnd);
            let size = thumb.as_ref().ok().and_then(|t| DwmQueryThumbnailSourceSize(*t).ok());
            if let Ok(t) = thumb { let _ = DwmUnregisterThumbnail(t); }
            let _ = DestroyWindow(dest);
            let _ = DestroyWindow(hwnd);
            let sz = size.expect("minimized window should still provide a DWM thumbnail");
            assert!(sz.cx > 16 && sz.cy > 16, "thumbnail size {}x{}", sz.cx, sz.cy);
        }
    }

    #[test]
    fn floating_popup_window_classifier() {
        let mon = RECT { left: 0, top: 0, right: 2560, bottom: 1440 };
        let top = WS_EX_TOPMOST.0;
        // 典型右下角消息弹窗（如 QQ 364×100 @ 1.25x = 455×125 物理像素）
        assert!(is_floating_popup_window(RECT { left: 2085, top: 1258, right: 2540, bottom: 1383 }, mon, 1.25, top, true, false));
        // 堆叠在右下角上方的第 2-3 条弹窗 & 顶部居中弹窗
        assert!(is_floating_popup_window(RECT { left: 2085, top: 1000, right: 2540, bottom: 1125 }, mon, 1.25, top, true, false));
        assert!(is_floating_popup_window(RECT { left: 1050, top: 40, right: 1510, bottom: 140 }, mon, 1.25, top, true, false));
        // 较大的悬停资料卡（322×456 逻辑像素）、主窗口、屏幕中央对话框、右键菜单、非置顶窗都不误判
        assert!(!is_floating_popup_window(RECT { left: 2121, top: 858, right: 2524, bottom: 1428 }, mon, 1.25, top, true, false));
        assert!(!is_floating_popup_window(RECT { left: 600, top: 200, right: 1900, bottom: 1100 }, mon, 1.25, top, true, false));
        assert!(!is_floating_popup_window(RECT { left: 1050, top: 620, right: 1510, bottom: 740 }, mon, 1.25, top, true, false));
        assert!(!is_floating_popup_window(RECT { left: 2085, top: 1258, right: 2540, bottom: 1383 }, mon, 1.25, top, true, true));
        assert!(!is_floating_popup_window(RECT { left: 2085, top: 1258, right: 2540, bottom: 1383 }, mon, 1.25, 0, true, false));
        assert!(!is_floating_popup_window(RECT { left: 2085, top: 1258, right: 2540, bottom: 1383 }, mon, 1.25, top, false, false));
    }
}

#[cfg(test)]
mod prog_tests {
    use super::*;
    const JW: &str = "C:\\Program Files\\Java\\bin\\javaw.exe";
    fn p(exe: &str, a: &str) -> Option<Prog> { prog(exe, &split_args(a)) }

    fn solid(n: u32, c: [u8; 4]) -> Pixels { (n, c.repeat((n * n) as usize)) }

    #[test]
    fn same_picture_at_other_sizes() {
        let a = solid(32, [200, 80, 10, 255]);
        assert!(alike(&a, &solid(96, [200, 80, 10, 255])) && alike(&a, &solid(48, [190, 90, 20, 255])));
        assert!(!alike(&a, &solid(96, [10, 80, 200, 255])) && !alike(&a, &solid(32, [0; 4])));
        // 右下角多一个红点
        let mut b = a.clone();
        for y in 22..32 { for x in 22..32 { let i = (y * 32 + x) * 4; b.1[i..i + 4].copy_from_slice(&[0, 0, 255, 255]); } }
        assert!(!alike(&a, &b));
    }

    #[test]
    fn icon_follows_the_window_only_after_it_settles() {
        let mut l = Looks::default();
        let old = |l: &mut Looks| l.wins.get_mut(&1).unwrap().at -= SETTLE;
        // 启动时换来换去不算
        assert!(!l.differs(1, "a", 10, || false) && !l.differs(1, "a", 11, || false));
        old(&mut l);
        assert!(!l.differs(1, "a", 11, || panic!("没变不用比较")));
        assert!(l.differs(1, "a", 12, || false), "换了状态图标");
        assert!(!l.differs(1, "a", 11, || false), "换回来");
        // 很晚才设好的本来图标
        assert!(!l.differs(1, "a", 13, || true) && !l.differs(1, "a", 13, || false));
        // 句柄给了别的应用
        assert!(!l.differs(1, "b", 14, || false));
    }

    #[test]
    fn spots_the_frame_around_small_icons() {
        let make = |n: usize, f: &dyn Fn(usize, usize) -> u8| -> Pixels { (n as u32, (0..n * n).flat_map(|i| [0, 0, 0, f(i % n, i / n)]).collect()) };
        let edge = |n: usize, x: usize, y: usize| x.min(y).min(n - 1 - x).min(n - 1 - y);
        for n in [96, 128, 256] {
            let mid = |x: usize, y: usize| (n / 2 - 24..n / 2 + 24).contains(&x) && (n / 2 - 24..n / 2 + 24).contains(&y);
            assert!(framed(&make(n, &|x, y| if mid(x, y) { 255 } else { [48, 36, 0][edge(n, x, y).min(2)] })), "{n}");
            // 铺满的、四周留白的、边缘柔化的、自己画了实线框的都不算
            assert!(!framed(&make(n, &|_, _| 255)) && !framed(&make(n, &|x, y| if mid(x, y) { 255 } else { 0 })));
            assert!(!framed(&make(n, &|x, y| [60, 200, 255][edge(n, x, y).min(2)])));
            assert!(!framed(&make(n, &|x, y| if edge(n, x, y) < 2 { 255 } else { 0 })));
        }
        assert!(!framed(&make(48, &|_, _| 48)));
    }

    /// 真的让系统取一次：拿只有 32 像素图标的文件
    #[test]
    fn small_icon_fills_the_picture() {
        unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); }
        let f = std::env::temp_dir().join(format!("deskglaze-small-{}.ico", std::process::id()));
        std::fs::write(&f, ico(32, &[10u8, 20, 200, 255].repeat(32 * 32)).unwrap()).unwrap();
        let p = shell_icon(f.to_str().unwrap(), 128);
        let _ = std::fs::remove_file(&f);
        let (n, px) = p.unwrap();
        let n = n as usize;
        let solid = (0..n).filter(|x| px[(n / 2 * n + x) * 4 + 3] > 200).count();
        assert!(solid * 10 >= n * 9, "{solid} / {n}");
    }

    #[test]
    fn hosts() {
        for e in [JW, "java.exe", "D:\\py\\python.exe", "pythonw.exe", "python3.13.exe", "pythonw3.exe"] { assert!(host(e).is_some(), "{e}"); }
        for e in ["", "java", "javac.exe", "pythonista.exe", "C:\\java\\idea64.exe", "C:\\x\\java.lnk"] { assert!(host(e).is_none(), "{e}"); }
    }

    #[test]
    fn minecraft_is_named_but_its_token_is_not_kept() {
        let m = p(JW, "-Xmx2G -Djava.library.path=C:\\n -cp C:\\a.jar;C:\\b.jar net.minecraft.client.main.Main --username me --accessToken SECRET").unwrap();
        assert_eq!(m, Prog { key: "java|net.minecraft.client.main.main".into(), args: String::new() });
        // 参数在 jar 后面的也一样
        assert_eq!(p(JW, "-jar D:\\x.jar --token SECRET").unwrap().args, "");
        assert_eq!(p(JW, "-Dpassword=SECRET -jar D:\\x.jar").unwrap().args, "");
    }

    #[test]
    fn simple_programs_can_reopen() {
        let a = p(JW, "-Xmx1G -jar \"D:\\my app\\A.jar\"").unwrap();
        assert_eq!(a, Prog { key: "java|d:\\my app\\a.jar".into(), args: "-Xmx1G -jar \"D:\\my app\\A.jar\"".into() });
        // 存下来的参数再读一次，还是同一个程序
        assert_eq!(pin_key("E:\\other\\java.exe", &a.args), a.key);
        assert_eq!(p("python.exe", "-u D:/t/a.py").unwrap(), Prog { key: "python|d:\\t\\a.py".into(), args: "-u D:/t/a.py".into() });
        // 不知道当前文件夹，相对路径不能固定
        assert_eq!(p("pythonw.exe", "a.py").unwrap().args, "");
        assert_eq!(p("python.exe", "-m idlelib").unwrap(), Prog { key: "python|idlelib".into(), args: String::new() });
        for a in ["", "-c print(1)", "-jar"] { assert!(p(JW, a).is_none() || a.starts_with("-c"), "{a}"); }
        assert!(p("python.exe", "-c print(1)").is_none() && p("notepad.exe", "D:\\a.py").is_none());
    }

    #[test]
    fn other_apps_keep_their_key() {
        assert_eq!(pin_key("C:\\App\\A.exe", "--x"), "c:\\app\\a.exe");
        assert_eq!(pin_key(JW, ""), JW.to_lowercase());
    }

    #[test]
    fn own_command_line() {
        let v = split_cmd(&cmd_of(std::process::id()).unwrap());
        assert_eq!(v, std::env::args().collect::<Vec<_>>());
    }

    #[test]
    fn ico_reads_back() {
        unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); }
        let mut px = vec![0u8; 32 * 32 * 4];
        px[..4].copy_from_slice(&[10, 20, 200, 255]);
        px[4..8].copy_from_slice(&[0, 64, 128, 128]);
        let f = std::env::temp_dir().join(format!("deskglaze-ico-{}.ico", std::process::id()));
        std::fs::write(&f, ico(32, &px).unwrap()).unwrap();
        let r = image_icon(f.to_str().unwrap(), 32);
        let _ = std::fs::remove_file(&f);
        let (n, o) = r.unwrap();
        assert_eq!((n, o.len()), (32, px.len()));
        assert!(o.iter().zip(&px).all(|(a, b)| a.abs_diff(*b) <= 2));
    }

    #[test]
    fn tray_program_opens_its_main_program() {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let (tray, main) = ("C:\\Program Files\\Huorong\\Sysdiag\\bin\\HipsTray.exe", "C:\\Program Files\\Huorong\\Sysdiag\\bin\\HipsMain.exe");
        // 同一个程序有两个入口也算一个
        assert_eq!(tray_main(tray, &v(&["C:\\a\\b.exe", main, &main.to_uppercase()])), main);
        // 开始菜单里就是它自己；旁边有好几个应用；一个也没有：都用它自己
        assert_eq!(tray_main(tray, &v(&[main, tray])), tray);
        assert_eq!(tray_main(tray, &v(&[main, "C:\\Program Files\\Huorong\\Sysdiag\\bin\\Other.exe"])), tray);
        assert_eq!(tray_main(tray, &v(&["C:\\a\\b.exe"])), tray);
        let sys = format!("{}\\System32\\", std::env::var("SystemRoot").unwrap());
        let (a, b) = (format!("{sys}x.exe"), format!("{sys}notepad.exe"));
        assert_eq!(tray_main(&a, &[b]), a);
    }

    #[test]
    fn reveal_path_resolves_local_and_skips_uwp() {
        assert_eq!(reveal_path("shell:AppsFolder\\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"), None);
        assert_eq!(reveal_path("shell:AppsFolder\\nonexistent-app-id-12345"), None);
        let exe = std::env::current_exe().unwrap();
        let exe_s = exe.to_string_lossy().into_owned();
        assert_eq!(reveal_path(&exe_s), Some(exe_s.clone()));
        assert_eq!(reveal_path(&format!("shell:AppsFolder\\{exe_s}")), Some(exe_s));
    }
}
