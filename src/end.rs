//! 结束任务：打开菜单时记下进程编号和它的启动时间，确认时再核对一遍，
//! 免得中间它已退出、编号被别的进程用了。系统的关键进程、资源管理器和自己一律不动。
use crate::taskbar::pid_of;
use crate::tasks::{self, hw};
use windows::core::BOOL;
use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// (进程编号, 启动时间)
pub type Proc = (u32, u64);

struct Open(HANDLE);
impl Drop for Open { fn drop(&mut self) { unsafe { let _ = CloseHandle(self.0); } } }
fn open(pid: u32, how: PROCESS_ACCESS_RIGHTS) -> Option<Open> { unsafe { OpenProcess(how, false, pid).ok().map(Open) } }
fn born(p: &Open) -> Option<u64> {
    let mut t = [FILETIME::default(); 4];
    let [a, b, c, d] = &mut t;
    unsafe { GetProcessTimes(p.0, a, b, c, d).ok()?; }
    Some((t[0].dwHighDateTime as u64) << 32 | t[0].dwLowDateTime as u64)
}
/// 窗口真正所属的进程。商店应用的外框由系统代管，里面那层才是它自己
fn owner(h: isize) -> u32 {
    let h = hw(h);
    if tasks::class_of(h) != "ApplicationFrameWindow" { return pid_of(h); }
    unsafe { FindWindowExW(Some(h), None, windows::core::w!("Windows.UI.Core.CoreWindow"), None) }.map(pid_of).unwrap_or(0)
}
fn spared(exe: &str) -> bool {
    let n = exe.rsplit(['\\', '/']).next().unwrap_or("").to_lowercase();
    matches!(n.as_str(), "" | "explorer.exe" | "applicationframehost.exe" | "deskglaze-admin.exe")
}
/// 这些窗口背后可以结束的进程
pub fn targets(wins: &[isize]) -> Vec<Proc> {
    let mut v: Vec<Proc> = vec![];
    for h in wins {
        let pid = owner(*h);
        if pid == 0 || pid == std::process::id() || v.iter().any(|x| x.0 == pid) || spared(&tasks::exe_of(pid).unwrap_or_default()) { continue; }
        if let Some(t) = open(pid, PROCESS_QUERY_LIMITED_INFORMATION).and_then(|p| born(&p)) { v.push((pid, t)); }
    }
    v
}
/// 结束它们；返回有几个没能结束（多半是以管理员身份运行的）
pub fn kill(v: &[Proc]) -> usize {
    v.iter().filter(|(pid, t)| {
        let Some(q) = open(*pid, PROCESS_QUERY_LIMITED_INFORMATION) else { return false };
        // 已经不是当初那个了
        if born(&q) != Some(*t) { return false; }
        // 已经退出，只是还有人拿着它的句柄。259 = 还在运行
        let mut code = 0;
        if unsafe { GetExitCodeProcess(q.0, &mut code) }.is_ok() && code != 259 { return false; }
        let Some(p) = open(*pid, PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION) else { return true };
        let mut key = BOOL(0);
        unsafe { IsProcessCritical(p.0, &mut key).is_err() || key.as_bool() || TerminateProcess(p.0, 1).is_err() }
    }).count()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn kills_only_the_same_process() {
        let run = || std::process::Command::new("ping").args(["-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        let mut c = run();
        let t = born(&open(c.id(), PROCESS_QUERY_LIMITED_INFORMATION).unwrap()).unwrap();
        // 启动时间对不上：编号被别人用了，不能动
        assert_eq!(kill(&[(c.id(), t + 1)]), 0);
        assert!(c.try_wait().unwrap().is_none());
        assert_eq!(kill(&[(c.id(), t)]), 0);
        assert_eq!(c.wait().unwrap().code(), Some(1));
        // 已经退出的不算失败
        assert_eq!(kill(&[(c.id(), t)]), 0);
    }
    #[test]
    fn spares_shell() {
        assert!(spared(r"C:\Windows\explorer.exe") && spared(r"C:\Windows\System32\ApplicationFrameHost.exe") && spared(""));
        assert!(!spared(r"C:\Program Files\App\app.exe"));
    }
}
