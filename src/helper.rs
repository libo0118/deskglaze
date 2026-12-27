//! 应用列表的临时子进程：枚举应用、取图标会把 Shell 和第三方扩展加载进进程且不再释放，
//! 放到子进程里，面板关闭即结束，内存全部归还；扩展崩溃也不影响 Dock。
//! 协议（管道，小端）：子 → 父先发应用列表，再按请求逐个发图标；父 → 子每行一个目标。
use crate::launcher::Item;
use crate::tasks::{self, Pixels};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};

const MAX: u32 = 4 << 20;

fn put(o: &mut impl Write, b: &[u8]) -> std::io::Result<()> {
    o.write_all(&(b.len() as u32).to_le_bytes())?;
    o.write_all(b)
}
fn num(i: &mut impl Read) -> std::io::Result<u32> {
    let mut b = [0; 4];
    i.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}
fn get(i: &mut impl Read) -> std::io::Result<Vec<u8>> {
    let n = num(i)?;
    if n > MAX { return Err(std::io::ErrorKind::InvalidData.into()); }
    let mut b = vec![0; n as usize];
    i.read_exact(&mut b)?;
    Ok(b)
}
fn text(i: &mut impl Read) -> std::io::Result<String> { get(i).map(|b| String::from_utf8_lossy(&b).into_owned()) }

fn put_list(o: &mut impl Write, v: &[Item]) -> std::io::Result<()> {
    o.write_all(&(v.len() as u32).to_le_bytes())?;
    for i in v { for s in i.pack() { put(o, s.as_bytes())?; } }
    o.flush()
}
fn get_list(i: &mut impl Read) -> std::io::Result<Vec<Item>> {
    (0..num(i)?).map(|_| Ok(Item::unpack(text(i)?, text(i)?, &text(i)?))).collect()
}
fn put_icon(o: &mut impl Write, key: &str, p: &Option<Pixels>) -> std::io::Result<()> {
    put(o, key.as_bytes())?;
    let (n, px) = p.as_ref().map(|p| (p.0, &p.1[..])).unwrap_or((0, &[]));
    o.write_all(&n.to_le_bytes())?;
    put(o, px)?;
    o.flush()
}
fn get_icon(i: &mut impl Read) -> std::io::Result<(String, Option<Pixels>)> {
    let (k, n, px) = (text(i)?, num(i)?, get(i)?);
    // 像素数对不上就当作没有图标
    Ok((k, (n > 0 && px.len() as u64 == n as u64 * n as u64 * 4).then_some((n, px))))
}

/// 子进程入口；父进程退出或关闭管道后自行结束。
/// 图标由几个线程同时取：慢在等待磁盘和 Shell 扩展，不是计算。缩放和底板也在这里做完，界面线程拿到就能画
pub fn child(size: i32, tile: bool) {
    use windows::Win32::System::Com::*;
    crate::tile::ON.store(tile, std::sync::atomic::Ordering::Relaxed);
    let o = Mutex::new(std::io::BufWriter::new(std::io::stdout()));
    if put_list(&mut *o.lock().unwrap(), &tasks::all_apps()).is_err() { return; }
    let (tx, rx) = channel::<String>();
    let rx = Mutex::new(rx);
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); }
                loop {
                    let Ok(t) = rx.lock().unwrap().recv() else { return };
                    // Shell 同时应付多个请求时偶尔会失败，稍等再试
                    let p = (0..4).find_map(|k| { if k > 0 { std::thread::sleep(std::time::Duration::from_millis(40 << k)); } tasks::shell_icon(&t, size) }).filter(|_| !tasks::generic(&t)).map(|p| crate::tile::apply(crate::launcher::shrink(p, size as u32)));
                    if put_icon(&mut *o.lock().unwrap(), &t, &p).is_err() { std::process::exit(0); }
                }
            });
        }
        for t in std::io::stdin().lock().lines() { let Ok(t) = t else { break }; let _ = tx.send(t); }
        drop(tx);
    });
}

/// 子进程由工作线程启动，界面线程不等待。(已关闭, 进程)
type Slot = Arc<Mutex<(bool, Option<Child>)>>;
/// 选择图标文件的子进程：文件对话框会把 Shell 和扩展加载进来，用完即退出。结果写到标准输出
pub fn pick_file() {
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::UI::Controls::Dialogs::*;
    let wide = |s: String| s.encode_utf16().collect::<Vec<u16>>();
    let kinds = wide(format!("{}\0*.png;*.ico;*.jpg;*.jpeg;*.webp;*.bmp;*.exe\0\0", t!("pick.kinds")));
    let title = wide(format!("{}\0", t!("pick.title")));
    let mut b = [0u16; 1024];
    let mut o = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32, lpstrFile: PWSTR(b.as_mut_ptr()), nMaxFile: b.len() as u32,
        lpstrFilter: PCWSTR(kinds.as_ptr()), lpstrTitle: PCWSTR(title.as_ptr()),
        Flags: OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR | OFN_EXPLORER | OFN_HIDEREADONLY, ..Default::default()
    };
    if unsafe { GetOpenFileNameW(&mut o) }.as_bool() {
        let n = b.iter().position(|&c| c == 0).unwrap_or(0);
        print!("{}", String::from_utf16_lossy(&b[..n]));
    }
}
/// 备份存到哪里，或者导入哪个备份
pub fn pick_backup(save: bool) {
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::UI::Controls::Dialogs::*;
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (kinds, title, ext) = (wide(&format!("{}\0*.zip\0", t!("pick.backup"))), wide(if save { t!("set.backup.save") } else { t!("set.backup.load") }), wide("zip"));
    let mut b = [0u16; 1024];
    if save {
        let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        for (o, c) in b.iter_mut().zip(format!("DeskGlaze-{}-{:02}-{:02}.zip", t.wYear, t.wMonth, t.wDay).encode_utf16()) { *o = c; }
    }
    let mut o = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32, lpstrFile: PWSTR(b.as_mut_ptr()), nMaxFile: b.len() as u32,
        lpstrFilter: PCWSTR(kinds.as_ptr()), lpstrTitle: PCWSTR(title.as_ptr()), lpstrDefExt: PCWSTR(ext.as_ptr()),
        Flags: OFN_NOCHANGEDIR | OFN_EXPLORER | OFN_HIDEREADONLY | if save { OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST } else { OFN_FILEMUSTEXIST }, ..Default::default()
    };
    if unsafe { if save { GetSaveFileNameW(&mut o) } else { GetOpenFileNameW(&mut o) } }.as_bool() {
        let n = b.iter().position(|&c| c == 0).unwrap_or(0);
        print!("{}", String::from_utf16_lossy(&b[..n]));
    }
}
/// 选择要放进分组的文件或文件夹，可以多选；每行输出一个
pub fn pick_many(dir: bool) {
    use windows::core::HSTRING;
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::*;
    let pick = || -> windows::core::Result<Vec<String>> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL)?;
            // 选中快捷方式时要它本身，不要它指向的文件
            let o = d.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_ALLOWMULTISELECT | FOS_NODEREFERENCELINKS;
            d.SetOptions(if dir { o | FOS_PICKFOLDERS } else { o })?;
            d.SetTitle(&HSTRING::from(t!("group.pick")))?;
            d.Show(None)?;
            let v = d.GetResults()?;
            (0..v.GetCount()?).map(|i| { let p = v.GetItemAt(i)?.GetDisplayName(SIGDN_FILESYSPATH)?; let s = p.to_string().unwrap_or_default(); CoTaskMemFree(Some(p.0 as _)); Ok(s) }).collect()
        }
    };
    let Ok(v) = pick() else { return };
    // 选完要把面板重新打开，先让出前台权限
    unsafe { let _ = windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(windows::Win32::UI::WindowsAndMessaging::ASFW_ANY); }
    print!("{}", v.join("\n"));
}
/// 在工作线程调用：打开选择框并等待结果
pub fn ask_file() -> Option<String> { ask(&["--pick"]) }
pub fn ask(args: &[&str]) -> Option<String> {
    let c = Command::new(std::env::current_exe().ok()?).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).spawn().ok()?;
    unsafe { let _ = windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(c.id()); }
    let o = c.wait_with_output().ok()?;
    Some(String::from_utf8_lossy(&o.stdout).trim().to_string()).filter(|s| !s.is_empty())
}

pub struct Helper { slot: Slot, tx: Sender<String> }

fn end(mut c: Child) {
    // 子进程只读取信息，直接结束是安全的
    let _ = c.kill();
    let _ = c.wait();
}

impl Helper {
    pub fn start(tile: bool, on_list: impl FnOnce(Vec<Item>) + Send + 'static, on_icon: impl Fn(String, Option<Pixels>) + Send + 'static) -> std::io::Result<Helper> {
        let (tx, rx) = channel::<String>();
        let slot = Slot::default();
        let s = slot.clone();
        // 启动进程要几十毫秒，写管道也可能阻塞，都不能放在界面线程
        std::thread::Builder::new().stack_size(128 * 1024).spawn(move || {
            let c = std::env::current_exe().and_then(|e| Command::new(e).args(["--apps", if tile { "1" } else { "0" }]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn());
            let mut c = match c { Ok(c) => c, Err(e) => return crate::config::log(&format!("应用列表进程启动失败: {e}")) };
            let (i, o) = (c.stdin.take(), c.stdout.take());
            {
                let mut s = s.lock().unwrap();
                // 还没启动完面板就关了
                if s.0 { drop(s); return end(c); }
                s.1 = Some(c);
            }
            let (Some(mut i), Some(o)) = (i, o) else { return };
            let _ = std::thread::Builder::new().stack_size(128 * 1024).spawn(move || {
                let mut o = BufReader::new(o);
                let Ok(v) = get_list(&mut o) else { return };
                on_list(v);
                while let Ok((k, p)) = get_icon(&mut o) { on_icon(k, p); }
            });
            for t in rx { if writeln!(i, "{t}").is_err() { return; } }
        })?;
        Ok(Helper { slot, tx })
    }
    pub fn icon(&self, target: &str) { let _ = self.tx.send(target.into()); }
}
impl Drop for Helper {
    fn drop(&mut self) {
        let c = { let mut s = self.slot.lock().unwrap(); s.0 = true; s.1.take() };
        if let Some(c) = c { let _ = std::thread::Builder::new().stack_size(64 * 1024).spawn(move || end(c)); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn protocol() {
        let v = vec![Item::new("画图", "a!b", "", ""), Item::default()];
        let mut b = vec![];
        put_list(&mut b, &v).unwrap();
        put_icon(&mut b, "k", &Some((2, vec![7; 16]))).unwrap();
        put_icon(&mut b, "none", &None).unwrap();
        put_icon(&mut b, "bad", &Some((3, vec![7; 16]))).unwrap();
        let mut r = &b[..];
        assert_eq!(get_list(&mut r).unwrap(), v);
        assert!(matches!(get_icon(&mut r).unwrap(), (k, Some((2, p))) if k == "k" && p.len() == 16));
        assert!(get_icon(&mut r).unwrap().1.is_none());
        assert!(get_icon(&mut r).unwrap().1.is_none());
        assert!(get_icon(&mut r).is_err());
    }
}
