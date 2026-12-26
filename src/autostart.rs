//! 登录时自动启动。用「登录时触发」的计划任务：注册表 Run 里的程序要等 Explorer 空闲，
//! 再一个接一个启动，前面的软件一慢就跟着等，实测能拖到半分钟以上。
//! 任务只对当前用户、普通权限，创建时不需要管理员；公司策略等原因创建不了时退回 Run。
use crate::config::log;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::core::{w, BSTR, PCWSTR};
use windows::Win32::System::Com::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::TaskScheduler::*;
use windows::Win32::System::Variant::VARIANT;

/// 由任务启动时带的参数：这时 Explorer 可能还没准备好，要先等任务栏
pub const ARG: &str = "--logon";
const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
/// 任务管理器「启动应用」里的开关，首字节是奇数表示被用户禁用
const APPROVED: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run");
const NAME: PCWSTR = w!("DeskGlaze");
const OLD: PCWSTR = w!("PerfreeDock");

/// 设置页每次重画都会问，短时间内用上次的结果
static SEEN: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
/// 迁移在后台线程，别和界面上的开关同时改
static LOCK: Mutex<()> = Mutex::new(());

pub fn on() -> bool {
    let mut s = SEEN.lock().unwrap();
    if let Some((t, v)) = *s { if t.elapsed() < Duration::from_secs(3) { return v; } }
    let v = run_on(NAME) || task_on();
    *s = Some((Instant::now(), v));
    v
}

pub fn set(on: bool) {
    let _l = LOCK.lock().unwrap();
    if on {
        let Ok(e) = std::env::current_exe() else { return };
        enable(&e.to_string_lossy());
    } else {
        run_del(NAME);
        if let Err(e) = task_del() { log(&format!("删除自启动任务失败: {e}")); }
    }
    *SEEN.lock().unwrap() = None;
}

/// 把旧版本写在 Run 里的自启动换成计划任务。被用户在任务管理器里禁用的不动
pub fn migrate() {
    let _ = std::thread::Builder::new().stack_size(256 * 1024).spawn(|| {
        unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
        {
            let _l = LOCK.lock().unwrap();
            // 旧名的程序换成当前程序
            if run_on(OLD) {
                if let Ok(e) = std::env::current_exe() { if enable(&e.to_string_lossy()) { run_del(OLD); } }
            } else if run_on(NAME) {
                // 沿用登记的路径：当前运行的可能是另一份（比如开发时编译的）
                if let Some(e) = run_get(NAME).as_deref().and_then(exe_of).filter(|e| std::path::Path::new(e).exists()) {
                    match task_add(e) {
                        Ok(()) => { run_del(NAME); log("自启动已改用计划任务"); }
                        Err(e) => log(&format!("自启动无法改用计划任务，继续用注册表: {e}")),
                    }
                }
            }
            *SEEN.lock().unwrap() = None;
        }
        unsafe { CoUninitialize(); }
    });
}

/// 等 Explorer 的任务栏出来并能回应，否则藏不住它、托盘也接管不了
pub fn wait_shell() {
    let t = Instant::now();
    // 别的软件也可能藏着任务栏，过了 5 秒就不再要求它看得见
    while !crate::taskbar::ready(t.elapsed() < Duration::from_secs(5)) {
        if t.elapsed() > Duration::from_secs(60) { return log("等不到系统任务栏，直接启动"); }
        std::thread::sleep(Duration::from_millis(100));
    }
    // 刚显示出来时 Explorer 还在排自己的图标
    std::thread::sleep(Duration::from_millis(500));
    log(&format!("登录启动，等任务栏用了 {} ms", t.elapsed().as_millis()));
}

fn enable(exe: &str) -> bool {
    match task_add(exe) {
        Ok(()) => { run_del(NAME); true }
        Err(e) => {
            log(&format!("创建自启动任务失败，改用注册表: {e}"));
            run_set(NAME, &format!("\"{exe}\""))
        }
    }
}

// ---------- 注册表 ----------

fn run_get(name: PCWSTR) -> Option<String> {
    let mut b = [0u16; 1024];
    let mut n = size_of_val(&b) as u32;
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, name, RRF_RT_REG_SZ, None, Some(b.as_mut_ptr() as _), Some(&mut n)) }.is_ok()
        .then(|| String::from_utf16_lossy(&b[..n as usize / 2]).trim_end_matches('\0').to_string())
}
/// 登记了，并且没有被任务管理器禁用
fn run_on(name: PCWSTR) -> bool {
    if run_get(name).is_none() { return false; }
    let mut b = [0u8; 64];
    let mut n = b.len() as u32;
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, APPROVED, name, RRF_RT_REG_BINARY, None, Some(b.as_mut_ptr() as _), Some(&mut n)) };
    r.is_err() || n == 0 || b[0] & 1 == 0
}
fn run_set(name: PCWSTR, v: &str) -> bool {
    let s: Vec<u16> = v.encode_utf16().chain([0]).collect();
    unsafe {
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, APPROVED, name);
        RegSetKeyValueW(HKEY_CURRENT_USER, RUN, name, REG_SZ.0, Some(s.as_ptr() as _), (s.len() * 2) as u32).is_ok()
    }
}
fn run_del(name: PCWSTR) {
    unsafe {
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, name);
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, APPROVED, name);
    }
}
/// 命令行里的程序路径
fn exe_of(s: &str) -> Option<&str> {
    let s = s.trim();
    let e = match s.strip_prefix('"') { Some(r) => r.split('"').next()?, None => s };
    (!e.is_empty()).then_some(e)
}

// ---------- 计划任务 ----------

/// 每个用户一个任务
fn task_name(sid: &str) -> BSTR { BSTR::from(format!("DeskGlaze Autostart {sid}")) }
fn folder() -> windows::core::Result<ITaskFolder> {
    unsafe {
        let s: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let no = VARIANT::default();
        s.Connect(&no, &no, &no, &no)?;
        s.GetFolder(&BSTR::from("\\"))
    }
}
fn sid() -> windows::core::Result<String> { crate::admin::user_sid().ok_or_else(windows::core::Error::from_thread) }

fn task_on() -> bool {
    let f = || unsafe { folder()?.GetTask(&task_name(&sid()?))?.Enabled() };
    f().is_ok_and(|v: windows::Win32::Foundation::VARIANT_BOOL| v.as_bool())
}
fn task_add(exe: &str) -> windows::core::Result<()> {
    let (sid, no) = (sid()?, VARIANT::default());
    unsafe { folder()?.RegisterTask(&task_name(&sid), &BSTR::from(task_xml(&sid, exe)), TASK_CREATE_OR_UPDATE.0, &no, &no, TASK_LOGON_INTERACTIVE_TOKEN, &no)?; }
    Ok(())
}
/// 本来就没有也算成功
fn task_del() -> windows::core::Result<()> {
    let (f, n) = (folder()?, task_name(&sid()?));
    unsafe { f.DeleteTask(&n, 0) }.or_else(|e| if e.code() == windows::Win32::Foundation::ERROR_FILE_NOT_FOUND.to_hresult() { Ok(()) } else { Err(e) })
}

fn task_xml(sid: &str, exe: &str) -> String {
    let exe = exe.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    // 优先级默认是 7（低于正常），从 Dock 打开的程序也会继承，所以要改成正常；
    // 默认还会在用电池时不启动、三天后强制结束
    format!(r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>DeskGlaze: start when I sign in</Description></RegistrationInfo>
  <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{sid}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="Author"><UserId>{sid}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>Parallel</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>4</Priority>
  </Settings>
  <Actions Context="Author"><Exec><Command>"{exe}"</Command><Arguments>{ARG}</Arguments><WorkingDirectory>%USERPROFILE%</WorkingDirectory></Exec></Actions>
</Task>
"#)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exe_from_command() {
        assert_eq!(exe_of(r#""D:\a b\x.exe""#), Some(r"D:\a b\x.exe"));
        assert_eq!(exe_of(r#""D:\a b\x.exe" --y"#), Some(r"D:\a b\x.exe"));
        assert_eq!(exe_of(r"D:\a b\x.exe"), Some(r"D:\a b\x.exe"));
        assert_eq!(exe_of("\"\""), None);
        assert_eq!(exe_of(" "), None);
    }
    /// 真的登记再删掉，不碰注册表。会动到真实的自启动任务，已经有了就不测
    #[test]
    #[ignore]
    fn live() {
        unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
        assert!(!task_on(), "已有自启动任务");
        task_add(&std::env::current_exe().unwrap().to_string_lossy()).unwrap();
        let on = task_on();
        task_del().unwrap();
        assert!(on && !task_on());
        task_del().unwrap();
        assert!(crate::taskbar::ready(false));
    }
    /// 只让系统校验格式，不真的登记
    #[test]
    fn xml_is_valid() {
        let sid = sid().unwrap();
        let x = task_xml(&sid, r"C:\A & B\x.exe");
        assert!(x.contains(r#"<Command>"C:\A &amp; B\x.exe"</Command><Arguments>--logon</Arguments>"#));
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let no = VARIANT::default();
            folder().unwrap().RegisterTask(&task_name("test"), &BSTR::from(x), TASK_VALIDATE_ONLY.0, &no, &no, TASK_LOGON_INTERACTIVE_TOKEN, &no).map(|_| ()).or_else(|e| if e.code().is_ok() { Ok(()) } else { Err(e) }).unwrap();
        }
    }
}
