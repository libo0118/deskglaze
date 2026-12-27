//! 管理员助手：普通权限的程序无权控制以管理员身份运行的窗口（UIPI），由一个很小的提权进程代劳。
//! 首次启用时经 UAC 确认一次，把自身复制到 Program Files 并登记计划任务，之后由任务直接启动。
//!
//! 安全约束，修改时务必保持：
//! - 任务只能指向 Program Files 里的副本。指向用户可写的目录，等于让任何程序都能替换它来提权
//! - 任何程序都能给助手发消息，所以只接受下面几个固定的操作，不转发 WM_COMMAND 等任意消息
//! - 替主程序接管 Win 键时只处理「单按 Win」，补发的键是写死的，不把按键内容交给任何人
//! - 提权进程不写日志、不读配置、不信环境变量：这些都受普通权限的程序控制
use crate::config::log;
use crate::tasks::hw;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::time::Duration;
use windows::core::{w, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// 原有消息的含义变了就改这个类名，避免和已安装的旧助手混用
const CLASS: PCWSTR = w!("DeskGlazeAdmin1");
/// 只是多了操作、或助手一侧的行为有变化时改这个（窗口标题）：旧助手照常用，不认识的操作它会忽略。
/// 助手不会自己更新，改了这里，老用户升级后才会收到提醒
const VER: PCWSTR = w!("3");
const WM_DO: u32 = WM_APP + 1;
const EXE: &str = "deskglaze-admin.exe";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op { Quit = 0, Min = 1, Max = 2, Restore = 3, Close = 4, /** 单按 Win 键由助手接管 */ Keys = 5, NoKeys = 6, /** 关掉 / 恢复系统给这个窗口的过渡动画 */ Calm = 7, Uncalm = 8 }
impl Op {
    fn from(n: usize) -> Option<Op> { [Op::Quit, Op::Min, Op::Max, Op::Restore, Op::Close, Op::Keys, Op::NoKeys, Op::Calm, Op::Uncalm].into_iter().find(|o| *o as usize == n) }
}

static ON: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicBool = AtomicBool::new(false);
/// 要不要助手接管 Win 键
static KEYS: AtomicBool = AtomicBool::new(false);

fn find() -> Option<HWND> { unsafe { FindWindowW(CLASS, None).ok().filter(|h| !h.0.is_null()) } }

// ---------- 普通权限的主程序一侧 ----------

/// 请助手操作窗口；未启用或助手不在时什么也不做
pub fn send(op: Op, h: isize) {
    if !ON.load(SeqCst) { return; }
    let Some(a) = find() else { return };
    unsafe {
        let _ = AllowSetForegroundWindow(crate::taskbar::pid_of(a));
        let _ = PostMessageW(Some(a), WM_DO, WPARAM(op as usize), LPARAM(h));
    }
}

/// 请助手关掉 / 恢复一个窗口的系统过渡动画，好播我们自己的。返回助手在不在、会不会
pub fn calm(h: isize, on: bool) -> bool {
    if !ON.load(SeqCst) || unsafe { FindWindowW(CLASS, VER) }.is_err() { return false; }
    send(if on { Op::Calm } else { Op::Uncalm }, h);
    true
}

/// 单按 Win 键打开应用面板：以管理员身份运行的窗口（很多游戏都是）在前台时，得由助手来接管
pub fn keys(on: bool) { if KEYS.swap(on, SeqCst) || on { keys_again(); } }
/// 助手刚启动，把要不要接管告诉它
pub fn keys_again() { send(if KEYS.load(SeqCst) { Op::Keys } else { Op::NoKeys }, 0); }
pub fn ver() -> String { unsafe { VER.to_string() }.unwrap_or_default() }
/// 正在运行的助手是旧版本，有些操作它不会
pub fn stale() -> bool { find().is_some() && unsafe { FindWindowW(CLASS, VER) }.is_err() }

/// 用「以管理员身份运行」单独提权了，资源管理器等仍是普通权限。UAC 关掉时大家权限一样，不算
pub fn raised() -> bool { elevation() == Some(TokenElevationTypeFull) }
/// 只有「管理员账户 + 未提权」才需要助手：已提权时用不上，标准账户提权后是另一个用户
pub fn useful() -> bool { elevation() == Some(TokenElevationTypeLimited) }
fn elevation() -> Option<TOKEN_ELEVATION_TYPE> {
    unsafe {
        let mut t = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut t).ok()?;
        let (mut k, mut n) = (TOKEN_ELEVATION_TYPE::default(), 0);
        let r = GetTokenInformation(t, TokenElevationType, Some(&mut k as *mut _ as _), size_of_val(&k) as u32, &mut n);
        let _ = CloseHandle(t);
        r.ok().map(|_| k)
    }
}

/// 启动助手，没装过就先请求安装。安装被拒绝或失败时通知界面关掉开关，不会每次启动都弹 UAC
pub fn start(ui: HWND) {
    if cfg!(feature = "shot") || !useful() { return; }
    ON.store(true, SeqCst);
    if BUSY.swap(true, SeqCst) { return; }
    let ui = ui.0 as isize;
    let r = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || {
        let ok = run_task() || (elevate("--admin-install") && run_task());
        BUSY.store(false, SeqCst);
        if !ok {
            log("管理员助手未启用：安装被取消或失败");
            unsafe { let _ = PostMessageW(Some(hw(ui)), crate::WM_NOTE, WPARAM(crate::NOTE_ADMIN), LPARAM(0)); }
        } else if !ON.load(SeqCst) { quit(); }
    });
    if r.is_err() { BUSY.store(false, SeqCst); }
}
pub fn stop() {
    ON.store(false, SeqCst);
    quit();
}
fn quit() { if let Some(a) = find() { unsafe { let _ = PostMessageW(Some(a), WM_DO, WPARAM(Op::Quit as usize), LPARAM(0)); } } }

pub fn installed() -> bool { folder().is_some_and(|d| d.join(EXE).exists()) }

fn run_task() -> bool { installed() && task_name().is_some_and(|n| schtasks(&["/run", "/tn", &n])) }

/// 经 UAC 以管理员身份运行自己并等待结果
fn elevate(arg: &str) -> bool {
    let Ok(e) = std::env::current_exe() else { return false };
    let (e, a) = (HSTRING::from(e.as_os_str()), HSTRING::from(arg));
    unsafe {
        let mut i = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32, fMask: SEE_MASK_NOASYNC | SEE_MASK_NOCLOSEPROCESS,
            lpVerb: w!("runas"), lpFile: PCWSTR(e.as_ptr()), lpParameters: PCWSTR(a.as_ptr()), nShow: SW_HIDE.0, ..Default::default()
        };
        if ShellExecuteExW(&mut i).is_err() || i.hProcess.is_invalid() { return false; }
        WaitForSingleObject(i.hProcess, INFINITE);
        let mut c = 1;
        let r = GetExitCodeProcess(i.hProcess, &mut c);
        let _ = CloseHandle(i.hProcess);
        r.is_ok() && c == 0
    }
}
pub fn remove() { elevate("--admin-uninstall"); }
/// 换成当前版本的助手。取消了也没关系，旧的还在
pub fn update() { if elevate("--admin-install") { run_task(); } }

// ---------- 路径与计划任务 ----------

/// 路径一律问系统要，不用环境变量
fn folder() -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as _));
        s.map(|s| PathBuf::from(s).join("DeskGlaze"))
    }
}

fn schtasks(args: &[&str]) -> bool {
    let mut b = [0u16; 260];
    let n = unsafe { GetSystemDirectoryW(Some(&mut b)) } as usize;
    if n == 0 || n > b.len() { return false; }
    let exe = PathBuf::from(String::from_utf16_lossy(&b[..n])).join("schtasks.exe");
    std::process::Command::new(exe).args(args).creation_flags(CREATE_NO_WINDOW.0).output().is_ok_and(|o| o.status.success())
}

pub fn user_sid() -> Option<String> {
    unsafe {
        let mut t = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut t).ok()?;
        // TOKEN_USER 需要按指针对齐
        let (mut b, mut n) = ([0usize; 32], 0);
        let r = GetTokenInformation(t, TokenUser, Some(b.as_mut_ptr() as _), size_of_val(&b) as u32, &mut n);
        let _ = CloseHandle(t);
        r.ok()?;
        let mut s = PWSTR::null();
        ConvertSidToStringSidW((*(b.as_ptr() as *const TOKEN_USER)).User.Sid, &mut s).ok()?;
        let v = s.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(s.0 as _)));
        v
    }
}
/// 每个用户一个任务
fn task_name() -> Option<String> { user_sid().map(|s| format!("DeskGlaze Admin Helper {s}")) }

fn task_xml(sid: &str, exe: &str) -> String {
    let exe = exe.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    // 默认设置会在用电池时不启动、三天后强制结束，都要改掉
    format!(r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>DeskGlaze: control windows that run as administrator</Description></RegistrationInfo>
  <Principals><Principal id="Author"><UserId>{sid}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>Parallel</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
  </Settings>
  <Actions Context="Author"><Exec><Command>"{exe}"</Command><Arguments>--admin-helper</Arguments></Exec></Actions>
</Task>
"#)
}

// ---------- 提权进程一侧 ----------

/// 处理提权进程的参数；不是则返回 None。必须在接触配置目录和日志之前调用
pub fn entry(arg: &str) -> Option<i32> {
    match arg {
        "--admin-install" => Some(install().is_none() as i32),
        "--admin-uninstall" => Some(uninstall().is_none() as i32),
        "--admin-helper" => { let _ = unsafe { serve() }; Some(0) }
        _ => None,
    }
}

/// 助手运行时文件被占用，先请它退出再重试
fn retry(mut f: impl FnMut() -> std::io::Result<()>) -> Option<()> {
    quit();
    for _ in 0..30 {
        if f().is_ok() { return Some(()); }
        std::thread::sleep(Duration::from_millis(100));
    }
    None
}

fn install() -> Option<()> {
    let (dir, me) = (folder()?, std::env::current_exe().ok()?);
    std::fs::create_dir_all(&dir).ok()?;
    let exe = dir.join(EXE);
    retry(|| std::fs::copy(&me, &exe).map(|_| ()))?;
    let xml = dir.join("task.xml");
    let b: Vec<u8> = task_xml(&user_sid()?, &exe.to_string_lossy()).encode_utf16().fold(vec![0xFF, 0xFE], |mut v, c| { v.extend(c.to_le_bytes()); v });
    std::fs::write(&xml, b).ok()?;
    let ok = schtasks(&["/create", "/f", "/tn", &task_name()?, "/xml", &xml.to_string_lossy()]);
    let _ = std::fs::remove_file(xml);
    ok.then_some(())
}

fn uninstall() -> Option<()> {
    let dir = folder()?;
    schtasks(&["/delete", "/f", "/tn", &task_name()?]);
    let exe = dir.join(EXE);
    if exe.exists() { retry(|| std::fs::remove_file(&exe))?; }
    // 只删空目录
    let _ = std::fs::remove_dir(dir);
    Some(())
}

/// 关掉了系统过渡的窗口，助手退出前全部恢复
static CALMED: std::sync::Mutex<Vec<isize>> = std::sync::Mutex::new(Vec::new());
unsafe fn transitions(h: HWND, off: bool) {
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED};
    let v = windows::core::BOOL::from(off);
    let ok = DwmSetWindowAttribute(h, DWMWA_TRANSITIONS_FORCEDISABLED, &v as *const _ as _, 4).is_ok();
    let mut c = CALMED.lock().unwrap();
    c.retain(|x| *x != h.0 as isize && IsWindow(Some(hw(*x))).as_bool());
    if off && ok { c.push(h.0 as isize); }
}
fn uncalm_all() { let v = CALMED.lock().unwrap().clone(); for h in v { unsafe { transitions(hw(h), false); } } }

unsafe fn act(op: Op, h: HWND) {
    // 只操作可见的顶层窗口
    if !IsWindowVisible(h).as_bool() || GetAncestor(h, GA_ROOT) != h { return; }
    let c = match op {
        Op::Quit | Op::Keys | Op::NoKeys => return,
        Op::Calm | Op::Uncalm => return transitions(h, op == Op::Calm),
        Op::Min => SC_MINIMIZE,
        Op::Max => SC_MAXIMIZE,
        Op::Restore => SC_RESTORE,
        Op::Close => SC_CLOSE,
    };
    let _ = PostMessageW(Some(h), WM_SYSCOMMAND, WPARAM(c as usize), LPARAM(0));
    if op == Op::Restore { let _ = SetForegroundWindow(h); }
}

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match (m, Op::from(wp.0)) {
        (WM_DO, Some(Op::Quit)) => PostQuitMessage(0),
        (WM_DO, Some(k @ (Op::Keys | Op::NoKeys))) => crate::winkey::set(k == Op::Keys, true),
        (WM_DO, Some(op)) => act(op, hw(lp.0)),
        (WM_DO, None) => {}
        _ => return DefWindowProcW(h, m, wp, lp),
    }
    LRESULT(0)
}

/// 主程序退出时跟着退出
unsafe fn serve() -> windows::core::Result<()> {
    let Some(main) = crate::find_ctl() else { return Ok(()) };
    let p = OpenProcess(PROCESS_SYNCHRONIZE, false, crate::taskbar::pid_of(main))?.0 as isize;
    std::thread::spawn(move || {
        WaitForSingleObject(HANDLE(p as _), INFINITE);
        uncalm_all();
        std::process::exit(0);
    });
    let hi: HINSTANCE = GetModuleHandleW(None)?.into();
    RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), hInstance: hi, lpszClassName: CLASS, ..Default::default() });
    let h = CreateWindowExW(WS_EX_TOOLWINDOW, CLASS, VER, WS_POPUP, 0, 0, 0, 0, None, None, Some(hi), None)?;
    ChangeWindowMessageFilterEx(h, WM_DO, MSGFLT_ALLOW, None)?;
    let _ = PostMessageW(Some(main), crate::WM_NOTE, WPARAM(crate::NOTE_HELPER), LPARAM(0));
    let mut m = MSG::default();
    while GetMessageW(&mut m, None, 0, 0).as_bool() { DispatchMessageW(&m); }
    uncalm_all();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ops() {
        for o in [Op::Quit, Op::Min, Op::Max, Op::Restore, Op::Close, Op::Keys, Op::NoKeys, Op::Calm, Op::Uncalm] { assert_eq!(Op::from(o as usize), Some(o)); }
        // 加了操作就要改 VER，再改这里：不改的话老用户的助手一直是旧的，也没有提醒
        assert_eq!((Op::from(9), ver().as_str()), (None, "3"));
        assert_eq!(Op::from(usize::MAX), None);
    }
    #[test]
    fn task() {
        assert!(user_sid().unwrap().starts_with("S-1-"));
        assert!(folder().unwrap().is_absolute());
        let x = task_xml("S-1-5-21-1", r"C:\A & B\x.exe");
        assert!(x.contains(r#"<Command>"C:\A &amp; B\x.exe"</Command>"#) && x.contains("<UserId>S-1-5-21-1</UserId>"));
        // 供手动校验：DESKGLAZE_TASK_XML=路径
        if let Some(p) = std::env::var_os("DESKGLAZE_TASK_XML") { std::fs::write(p, task_xml(&user_sid().unwrap(), &folder().unwrap().join(EXE).to_string_lossy())).unwrap(); }
    }
}
