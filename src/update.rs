//! 在线更新：每小时向 GitHub 问一次最新发布，有新版本时弹横幅，同一个版本一天只弹一次；下载、安装都要主人点了才做。
//!
//! 安全约束，修改时务必保持：
//! - exe 没有代码签名，唯一的凭据是 GitHub 接口给出的 SHA-256。它只认直连 api.github.com 取到的，
//!   经加速站或别处得知的新版本只能打开发布页，不能自动安装
//! - 压缩包可以走任意加速源，大小和校验值对不上就丢弃；安装前从同一份内存再核对一次
//! - 只接受名字、地址都符合约定的文件，只装比当前更新的版本
//! - 配好了签名清单（release.conf）就只认它，见 dist.rs；验不过时最多告诉主人有新版本，不会退回上面的装法
//!
//! 替换过程：运行中的 exe 不能覆盖但可以改名，所以旧的改名为 *.update-old.exe 再放上新的。
//! 随后由旧 exe 充当看护（--after-update）：等主进程和守护进程都退出，启动新版本，起不来就换回去。
//! 看护用的是旧版本自己的代码，新旧版本之间没有任何约定，以后可以随意修改。
use crate::app::{App, T_UPDATE};
use crate::config::log;
use crate::popup::Act;
use crate::dist::{self, Role};
use crate::store;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::core::{w, HSTRING, PWSTR};
use windows::Data::Json::JsonObject;
use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const REPO: &str = "libo0118/deskglaze";
const MAX_ZIP: usize = 16 << 20;
const MAX_EXE: usize = 32 << 20;
const EXE: &str = "deskglaze.exe";
/// 只装与自己架构相同的版本：(文件名里的架构, exe 头里的机器类型)
const ARCH: (&str, [u8; 2]) = if cfg!(target_arch = "aarch64") { ("arm64", [0x64, 0xAA]) } else { ("x64", [0x64, 0x86]) };
/// 自己横幅的编号：点了就下载 / 只打开设置。系统通知的编号从小往上排，不会撞上
pub const NOTE_GET: u32 = u32::MAX;
pub const NOTE_SEE: u32 = u32::MAX - 1;
/// 管理员助手是旧版本。MAX - 2 是插件的提醒（notify::PLUG）
pub const NOTE_HELP: u32 = u32::MAX - 3;
/// 装着的插件有更新
pub const NOTE_PLUGS: u32 = u32::MAX - 4;
/// 多久在后台看一次插件目录（秒）
const PLUGS_EVERY: u64 = 6 * 3600;
/// 是不是我们自己的横幅
pub fn own_note(id: u32) -> bool { matches!(id, NOTE_GET | NOTE_SEE | NOTE_HELP | NOTE_PLUGS) }
/// 助手的提醒：每天最多一次，同一个助手版本一共提醒几天
const HELP_DAYS: u32 = 3;
/// 这个版本自带的其他文件。磁盘上的与它一字不差（主人没改过）才会随更新替换
const KNOWN: [(&str, &[u8]); 2] = [("LICENSE", include_bytes!("../LICENSE")), ("恢复系统任务栏.cmd", include_bytes!("../dist/恢复系统任务栏.cmd"))];

type Ver = (u32, u32, u32);
#[derive(Clone, Debug, PartialEq)]
pub struct Rel { ver: Ver, tag: String, /** (大小, SHA-256)；没有可信的校验值时为空，不能自动安装 */ file: Option<(usize, String)>, news: Vec<crate::news::Line> }
#[derive(Clone, Copy, Debug, PartialEq)]
enum Stage { Idle, Check, Load, Ready, Swap }
pub struct Up { rel: Option<Rel>, stage: Stage, err: String, /** 结果来自加速站，不一定准 */ far: bool, /** 现在这个版本有问题，已被撤下 */ bad: bool, /** 等着弹的横幅 (标题, 内容) */ say: Option<(String, String)> }
pub static UP: Mutex<Up> = Mutex::new(Up { rel: None, stage: Stage::Idle, err: String::new(), far: false, bad: false, say: None });

// ---------- 版本与发布信息 ----------

pub(crate) fn ver(s: &str) -> Option<Ver> {
    let v: Vec<u32> = s.split('.').map(|p| if (1..=6).contains(&p.len()) && p.bytes().all(|c| c.is_ascii_digit()) { p.parse().ok() } else { None }).collect::<Option<_>>()?;
    if let [a, b, c] = v[..] { Some((a, b, c)) } else { None }
}
fn show(v: Ver) -> String { format!("{}.{}.{}", v.0, v.1, v.2) }
pub(crate) fn mine() -> Ver {
    // 自检：假装是别的版本
    #[cfg(feature = "shot")]
    if let Some(v) = std::env::var("DESKGLAZE_VER").ok().and_then(|v| ver(&v)) { return v; }
    ver(env!("CARGO_PKG_VERSION")).unwrap_or((u32::MAX, 0, 0))
}
fn asset(tag: &str) -> String { format!("DeskGlaze-{tag}-{}.zip", ARCH.0) }
fn link(tag: &str) -> String { format!("https://github.com/{REPO}/releases/download/{tag}/{}", asset(tag)) }
fn page(tag: Option<&str>) -> String { format!("https://github.com/{REPO}/releases{}", tag.map(|t| format!("/tag/{t}")).unwrap_or_default()) }
fn hex64(s: &str) -> bool { s.len() == 64 && s.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) }

/// 解析发布信息。sure：直连 api.github.com 取得的，只有这时才采用其中的校验值
fn parse(s: &str, sure: bool) -> Option<Rel> {
    let j = JsonObject::Parse(&HSTRING::from(s)).ok()?;
    let text = |o: &JsonObject, k: &str| o.GetNamedString(&HSTRING::from(k)).ok().map(|s| s.to_string());
    let tag = text(&j, "tag_name")?;
    let ver = ver(tag.strip_prefix('v')?)?;
    if ["draft", "prerelease"].iter().any(|k| j.GetNamedBoolean(&HSTRING::from(*k)).unwrap_or(false)) { return None; }
    let find = || {
        let v = j.GetNamedArray(&HSTRING::from("assets")).ok()?;
        let a = (0..v.Size().ok()?).filter_map(|i| v.GetObjectAt(i).ok()).find(|a| text(a, "name").is_some_and(|n| n == asset(&tag)))?;
        if text(&a, "browser_download_url")? != link(&tag) { return None; }
        let sha = text(&a, "digest")?.strip_prefix("sha256:").filter(|h| hex64(h))?.to_string();
        let size = a.GetNamedNumber(&HSTRING::from("size")).ok()?;
        (1.0..=MAX_ZIP as f64).contains(&size).then_some((size as usize, sha))
    };
    let file = if sure { find() } else { None };
    // 说明只在可信时显示
    let news = if sure { crate::news::parse(&text(&j, "body").unwrap_or_default()) } else { vec![] };
    Some(Rel { ver, tag, file, news })
}

/// 签名清单的内层数据
#[derive(Clone, Debug, serde::Deserialize)]
pub struct AppDoc { version: String, tag: String, notes: Vec<String>, /** 完整的发布说明；0.2.4 及以前的清单里没有 */ #[serde(default)] body: String, assets: Assets, revoked: Vec<String> }
#[derive(Clone, Debug, serde::Deserialize)]
struct Assets { x64: Asset, arm64: Asset }
#[derive(Clone, Debug, serde::Deserialize)]
struct Asset { name: String, size: usize, sha256: String }
impl dist::Doc for AppDoc {
    const ROLE: Role = Role::App;
    fn check(&self) -> bool {
        let ok = |a: &Asset, arch: &str| a.name == format!("DeskGlaze-{}-{arch}.zip", self.tag) && (1..=MAX_ZIP).contains(&a.size) && hex64(&a.sha256);
        ver(&self.version).is_some() && self.tag == format!("v{}", self.version) && ok(&self.assets.x64, "x64") && ok(&self.assets.arm64, "arm64") && self.revoked.iter().all(|v| ver(v).is_some())
    }
}
impl AppDoc {
    fn bad(&self, v: Ver) -> bool { self.revoked.iter().any(|r| ver(r) == Some(v)) }
    /// 只有验过签的才走到这里。指着的版本被撤下时没有可装的
    fn rel(&self) -> Option<Rel> {
        let (ver, a) = (ver(&self.version)?, if ARCH.0 == "arm64" { &self.assets.arm64 } else { &self.assets.x64 });
        // 没有完整说明时，用清单里那几行
        let news = || if self.body.is_empty() { crate::news::parse(&self.notes.iter().map(|n| format!("- {n}\n")).collect::<String>()) } else { crate::news::parse(&self.body) };
        (!self.bad(ver)).then(|| Rel { ver, tag: self.tag.clone(), file: Some((a.size, a.sha256.clone())), news: news() })
    }
}

/// 压缩包依次尝试的地址：默认先直连再走加速站；主人选了加速源就先用它
fn urls(tag: &str, src: usize, own: &str) -> Vec<String> {
    let g = link(tag);
    let mut v: Vec<String> = store::mirrors(src, own).iter().map(|m| format!("{m}{g}")).collect();
    v.insert(if src >= 3 { 1.min(v.len()) } else { 0 }, g);
    v
}

/// 有签名清单时的下载地址：自动时国内镜像在前，主人选了别的就放最后
fn links(tag: &str, src: usize, own: &str) -> Vec<String> {
    let mut v = urls(tag, src, own);
    v.insert(if src == 0 { 0 } else { v.len() }, dist::mirror(Role::App, tag, &asset(tag)));
    v
}

/// 问最新版本：直连接口，不行再问 github.com 网页，最后经加速站。返回 (发布, 是否来自加速站)
fn latest(src: usize, own: &str) -> Result<(Rel, bool), String> {
    let d = tmp_dir();
    let _ = std::fs::create_dir_all(&d);
    let get = |u: String, kind: &str, sure: bool| {
        let read = |b: &[u8]| std::str::from_utf8(b).ok().and_then(|s| parse(s, sure));
        store::grab(&[u], &d, 1 << 20, 8, kind, |b| read(b).is_some()).ok().and_then(|b| read(&b.0))
    };
    let api = format!("https://api.github.com/repos/{REPO}/releases/latest");
    if let Some(r) = get(api.clone(), "application/vnd.github+json", true) { return Ok((r, false)); }
    // 接口按 IP 限流（每小时 60 次），共用出口的网络常常用完；网页只能得知版本号
    if let Some(r) = get(format!("https://github.com/{REPO}/releases/latest"), "application/json", false) { return Ok((r, false)); }
    store::mirrors(src, own).into_iter().find_map(|m| get(format!("{m}{api}"), "application/vnd.github+json", false)).map(|r| (r, true)).ok_or(t!("update.err.net").into())
}

// ---------- 状态 ----------

fn tmp_dir() -> PathBuf { crate::config::dir().join("update") }
fn zip_file() -> PathBuf { tmp_dir().join("update.zip") }
/// 几个小标记：last 上次查到结果的时间（只用来显示），seen 最近提醒过的版本和日期，failed 上次更新退回了
fn state() -> PathBuf { crate::config::dir().join("update.ini") }
fn recall(k: &str) -> Option<String> { std::fs::read_to_string(state()).ok()?.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=').map(String::from)) }
fn keep(k: &str, v: &str) {
    static LOCK: Mutex<()> = Mutex::new(());
    let _l = LOCK.lock().unwrap();
    let old = std::fs::read_to_string(state()).unwrap_or_default();
    let mut s: String = old.lines().filter(|l| l.split('=').next() != Some(k)).map(|l| format!("{l}\n")).collect();
    if !v.is_empty() { s += &format!("{k}={v}\n"); }
    let _ = std::fs::write(state(), s);
}
fn unix() -> u64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) }
fn last() -> u64 { recall("last").and_then(|v| v.parse().ok()).unwrap_or(0) }
/// 提醒过的记号：版本加当地日期。换了版本或过了零点就对不上，会再提醒
fn mark(tag: &str, t: &SYSTEMTIME) -> String { format!("{tag} {:04}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay) }
fn today(tag: &str) -> String { mark(tag, &unsafe { windows::Win32::System::SystemInformation::GetLocalTime() }) }

/// 通知中心里这几条现在说的是哪个版本：(编号, 版本)。主人清掉时按它记
static ABOUT: Mutex<Vec<(u32, String)>> = Mutex::new(Vec::new());
/// 记录用的名字；主程序的两种编号说的是同一件事
fn hid(id: u32) -> &'static str { match id { NOTE_PLUGS => "hid_plugs", NOTE_HELP => "hid_helper", _ => "hid_app" } }
/// 主人把它们从通知中心清掉了：同样的更新不再放回去
pub fn dismissed(ids: &[u32]) { let v = ABOUT.lock().unwrap().clone(); for (id, what) in v.iter().filter(|a| ids.contains(&a.0)) { keep(hid(*id), what); } }
fn plugs_title(v: &[(String, String)]) -> String { t!("update.plugs", v.len()) }
fn plugs_body(v: &[(String, String)]) -> String { t!("update.plugs.go", v.iter().map(|n| n.1.as_str()).take(3).collect::<Vec<_>>().join(" · ")) }
/// 有没有没提醒过的插件更新。old 是提醒过的，空格隔开；有新的才返回要记下的
fn fresh<'a>(old: Option<&str>, now: impl Iterator<Item = &'a str>) -> Option<String> {
    let (old, now): (Vec<&str>, Vec<&str>) = (old.unwrap_or("").split(' ').collect(), now.collect());
    now.iter().any(|n| !old.contains(n)).then(|| now.join(" "))
}
/// 要不要提醒更新助手。old 是上次的记录「助手版本 已提醒天数 日期」，要提醒时返回新的记录
fn nudge(old: Option<&str>, ver: &str, day: &str) -> Option<String> {
    let v: Vec<&str> = old.unwrap_or("").split(' ').collect();
    let n = match v[..] {
        [o, n, d] if o == ver => { if d == day { return None; } n.parse().unwrap_or(0) }
        _ => 0,
    };
    (n < HELP_DAYS).then(|| format!("{ver} {} {day}", n + 1))
}

/// 后台执行，结束后通知界面；线程起不来就回到 back
fn go(ui: isize, back: Stage, f: impl FnOnce() + Send + 'static) {
    let ok = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || {
        f();
        unsafe { let _ = PostMessageW(Some(HWND(ui as _)), crate::WM_NOTE, WPARAM(crate::NOTE_UPDATE), LPARAM(0)); }
    }).is_ok();
    if !ok { UP.lock().unwrap().stage = back; }
}
/// 从 from 进入 to；正忙着别的就不动
fn enter(from: Stage, to: Stage) -> bool {
    let mut u = UP.lock().unwrap();
    if u.stage != from { return false; }
    (u.stage, u.err) = (to, String::new());
    true
}

/// 照签名清单检查
fn check_signed(src: usize, own: &str, asked: bool) {
    let r = dist::latest::<AppDoc>(src, own, asked);
    // 验不过、连不上：主人自己点的，再从 GitHub 问问有没有新版本，只告诉他，不能装
    let hint = if r.is_err() && asked { latest(src, own).ok().map(|r| Rel { file: None, news: vec![], ..r.0 }) } else { None };
    let mut u = UP.lock().unwrap();
    u.stage = Stage::Idle;
    match r {
        Ok(g) => {
            let r = g.doc.rel().filter(|r| r.ver > mine());
            (u.far, u.bad) = (false, g.doc.bad(mine()));
            if let (Some(r), true) = (&r, asked) { keep("seen", &today(&r.tag)); }
            u.rel = r;
            keep("last", &unix().to_string());
        }
        Err(e) => {
            u.err = e.text().into();
            if let Some(h) = hint.filter(|h| h.ver > mine() && u.rel.is_none()) { keep("seen", &today(&h.tag)); u.rel = Some(h); }
        }
    }
}
/// 安装前再看一眼：这个版本没有被撤下，清单没有过期，还是同一个包
fn still(rel: &Rel, src: usize, own: &str) -> Result<(), String> {
    let g = match dist::latest::<AppDoc>(src, own, false) { Ok(g) => g, Err(dist::Bad::Net) => dist::cached::<AppDoc>().filter(|g| !g.late).ok_or(dist::Bad::Late.text())?, Err(e) => return Err(e.text().into()) };
    if g.doc.rel().is_some_and(|r| r.ver == rel.ver && r.file == rel.file) { Ok(()) } else { Err(t!("update.err.changed").into()) }
}

fn check(ui: isize, src: usize, own: String, asked: bool) {
    if !enter(Stage::Idle, Stage::Check) { return; }
    if dist::on(Role::App) { return go(ui, Stage::Idle, move || check_signed(src, &own, asked)); }
    go(ui, Stage::Idle, move || {
        let r = latest(src, &own);
        let mut u = UP.lock().unwrap();
        u.stage = Stage::Idle;
        match r {
            Ok((r, far)) => {
                u.far = far;
                let new = r.ver > mine();
                // 加速站说没有新版本不算数，不更新检查时间；有新版本但没拿到校验值也一样
                let sure = !far && (!new || r.file.is_some());
                // 主人自己点的检查，结果就在眼前，不再弹横幅
                if new && asked { keep("seen", &today(&r.tag)); }
                // 先前拿到过校验值的，不被这次没有的盖掉
                let better = u.rel.as_ref().is_some_and(|o| o.file.is_some() && (o.ver > r.ver || o.ver == r.ver && r.file.is_none()));
                if !better { u.rel = new.then_some(r); }
                if sure { keep("last", &unix().to_string()); }
            }
            Err(e) => u.err = e,
        }
    });
}

fn load(ui: isize, src: usize, own: String) {
    let Some((tag, ver, size, sha)) = UP.lock().unwrap().rel.as_ref().and_then(|r| r.file.clone().map(|f| (r.tag.clone(), r.ver, f.0, f.1))) else { return };
    if !enter(Stage::Idle, Stage::Load) { return; }
    go(ui, Stage::Idle, move || {
        let d = tmp_dir();
        let r = std::fs::create_dir_all(&d).map_err(|e| t!("store.err.write", e))
            .and_then(|_| {
                let good = |b: &[u8]| b.len() == size && store::sha(b) == sha;
                if dist::on(Role::App) { dist::take(&links(&tag, src, &own), size, 180, &own, good) } else { store::grab(&urls(&tag, src, &own), &d, size, 180, "application/octet-stream", good).map(|r| r.0) }
            })
            .and_then(|b| { unpack(&b)?; std::fs::write(zip_file(), b).map_err(|e| t!("store.err.write", e)) });
        let mut u = UP.lock().unwrap();
        u.stage = if r.is_ok() { Stage::Ready } else { Stage::Idle };
        u.say = Some(if r.is_ok() { (t!("update.ready", show(ver)), t!("update.ready.go").into()) } else { (t!("update.failed").into(), t!("update.failed.go").into()) });
        if let Err(e) = r { log(&format!("下载更新失败: {e}")); u.err = e; }
    });
}

fn install(ui: isize, src: usize, own: String) {
    let Some(rel) = UP.lock().unwrap().rel.clone() else { return };
    let Some((ver, sha)) = rel.file.clone().map(|f| (rel.ver, f.1)) else { return };
    if !enter(Stage::Ready, Stage::Swap) { return; }
    go(ui, Stage::Ready, move || {
        let r = (|| {
            if dist::on(Role::App) { still(&rel, src, &own)?; }
            let b = std::fs::read(zip_file()).ok().filter(|b| store::sha(b) == sha).ok_or(t!("update.err.lost"))?;
            if ver <= mine() { return Err(t!("update.err.older").into()); }
            let files = unpack(&b)?;
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            swap(&exe, &files.iter().find(|f| f.0 == EXE).ok_or(t!("update.err.exe"))?.1)?;
            if let Err(e) = guard(&exe) {
                return Err(match undo(&exe) { Ok(()) => t!("update.err.back", e), Err(_) => t!("update.err.manual", e) });
            }
            extras(exe.parent().unwrap_or(Path::new(".")), &files);
            Ok::<_, String>(())
        })();
        match r {
            // 正常退出：主进程会自己恢复任务栏，剩下的交给看护
            Ok(()) => { log(&format!("更新到 {}，正在重新启动", show(ver))); unsafe { let _ = PostMessageW(Some(HWND(ui as _)), WM_CLOSE, WPARAM(0), LPARAM(0)); } }
            Err(e) => {
                log(&format!("安装更新失败: {e}"));
                let mut u = UP.lock().unwrap();
                // 文件坏了就重新下载，其他情况可以直接再试
                let gone = e == t!("update.err.changed");
                if gone { u.rel = None; }
                (u.stage, u.err) = (if gone || e == t!("update.err.lost") { Stage::Idle } else { Stage::Ready }, e);
            }
        }
    });
}

// ---------- 替换 exe ----------

/// 与 exe 同在一个文件夹、只有本模块会用的名字；不碰主人自己留的 *.old.exe
fn side(exe: &Path, k: &str) -> PathBuf { exe.with_file_name(format!("{}.update-{k}.exe", exe.file_stem().unwrap_or_default().to_string_lossy())) }
/// 看护由 *.update-old.exe 得知原来的名字
fn origin(me: &Path) -> Option<PathBuf> { Some(me.with_file_name(format!("{}.exe", me.file_name()?.to_str()?.strip_suffix(".update-old.exe")?))) }
/// 杀毒软件可能正在扫描刚写好的文件，多试几次
fn mv(a: &Path, b: &Path) -> std::io::Result<()> {
    for _ in 0..10 { if std::fs::rename(a, b).is_ok() { return Ok(()); } std::thread::sleep(Duration::from_millis(150)); }
    std::fs::rename(a, b)
}

/// 换上新的 exe，旧的留在旁边。任何一步失败都回到原样
fn swap(exe: &Path, data: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let (new, old) = (side(exe, "new"), side(exe, "old"));
    if old.exists() { std::fs::remove_file(&old).map_err(|_| t!("update.err.busy"))?; }
    let put = || { let mut f = std::fs::File::create(&new)?; f.write_all(data)?; f.sync_all() };
    if let Err(e) = put() {
        let _ = std::fs::remove_file(&new);
        return Err(if e.kind() == std::io::ErrorKind::PermissionDenied { t!("update.err.denied").into() } else { t!("store.err.write", e) });
    }
    let r = if std::fs::read(&new).is_ok_and(|b| b == data) { mv(exe, &old).map_err(|e| t!("update.err.swap", e)) } else { Err(t!("update.err.guard").into()) };
    if r.is_err() { let _ = std::fs::remove_file(&new); return r; }
    if let Err(e) = mv(&new, exe) {
        let back = mv(&old, exe);
        let _ = std::fs::remove_file(&new);
        return Err(match back { Ok(()) => t!("update.err.kept", e), Err(_) => t!("update.err.half", old.display(), exe.file_name().unwrap_or_default().to_string_lossy()) });
    }
    Ok(())
}
/// 换回旧的 exe；新的可能已经被安全软件删掉
fn undo(exe: &Path) -> std::io::Result<()> {
    let (new, old) = (side(exe, "new"), side(exe, "old"));
    let _ = std::fs::remove_file(&new);
    if exe.exists() { mv(exe, &new)?; }
    if let Err(e) = mv(&old, exe) { let _ = mv(&new, exe); return Err(e); }
    let _ = std::fs::remove_file(&new);
    Ok(())
}
/// 说明文件、恢复脚本：磁盘上的还是本版本原样才替换，不新增文件，失败也不影响更新
fn extras(dir: &Path, files: &[(String, Vec<u8>)]) {
    for (n, was) in KNOWN {
        let (p, t) = (dir.join(n), dir.join(format!("{n}.update-new")));
        let Some((_, b)) = files.iter().find(|f| f.0 == n && f.1 != was) else { continue };
        if std::fs::read(&p).is_ok_and(|x| x == was) && (std::fs::write(&t, b).is_err() || std::fs::rename(&t, &p).is_err()) { let _ = std::fs::remove_file(&t); }
    }
}
/// 清掉上次更新留下的文件；看护还没退出时删不掉，下个小时再来
fn tidy() {
    let Ok(exe) = std::env::current_exe() else { return };
    for k in ["old", "new"] { let p = side(&exe, k); if p.exists() { let _ = std::fs::remove_file(p); } }
    if tmp_dir().exists() { let _ = std::fs::remove_dir_all(tmp_dir()); }
}

// ---------- 看护：由旧 exe 运行 ----------

fn guard(exe: &Path) -> std::io::Result<()> {
    let ids = [std::process::id(), crate::taskbar::GUARD.load(std::sync::atomic::Ordering::Relaxed)];
    let mk = |flags: u32| Command::new(side(exe, "old")).arg("--after-update").args(ids.map(|i| i.to_string())).creation_flags(flags).spawn().map(|_| ());
    // 与守护进程一样，尽量脱离所在作业
    mk(0x0100_0008).or_else(|_| mk(0x0000_0008))
}

/// 等一个进程结束；kill：到时间还没退出就强行结束
fn wait(pid: u32, ms: u32, kill: bool) {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return };
        let born = |h: HANDLE| { let mut t = [FILETIME::default(); 4]; let [a, b, c, d] = &mut t; GetProcessTimes(h, a, b, c, d).ok().map(|_| (t[0].dwHighDateTime as u64) << 32 | t[0].dwLowDateTime as u64) };
        // 比自己晚出生的，是编号被别的程序重新用了
        if born(h).is_some_and(|t| born(GetCurrentProcess()).is_some_and(|me| t <= me)) && WaitForSingleObject(h, ms) == WAIT_TIMEOUT && kill {
            log("旧进程迟迟没有退出，已强行结束");
            let _ = TerminateProcess(h, 1);
            WaitForSingleObject(h, 5000);
        }
        let _ = CloseHandle(h);
    }
}
/// 主程序窗口正常处理消息的进程
fn running() -> Vec<u32> {
    let (mut v, mut after) = (vec![], None);
    for _ in 0..64 {
        let Ok(h) = (unsafe { FindWindowExW(None, after, crate::CTL_CLASS, w!("main")) }) else { break };
        if h.0.is_null() { break; }
        if unsafe { SendMessageTimeoutW(h, WM_NULL, WPARAM(0), LPARAM(0), SMTO_BLOCK, 2000, None) }.0 != 0 { v.push(crate::taskbar::pid_of(h)); }
        after = Some(h);
    }
    v
}
fn image(pid: u32) -> Option<PathBuf> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let (mut b, mut n) = ([0u16; 1024], 1024);
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n);
        let _ = CloseHandle(h);
        r.ok().map(|_| PathBuf::from(String::from_utf16_lossy(&b[..n as usize])))
    }
}
/// 启动新版本，稳定运行 8 秒才算成功
fn trial(exe: &Path) -> Result<(), String> {
    let mut c = Command::new(exe).current_dir(exe.parent().unwrap_or(Path::new("."))).spawn().map_err(|e| t!("update.err.start", e))?;
    let (t, mut up) = (Instant::now(), None::<Instant>);
    while t.elapsed() < Duration::from_secs(45) {
        std::thread::sleep(Duration::from_millis(250));
        let now = running();
        if let Ok(Some(s)) = c.try_wait() {
            // 正在关机，或者主人抢先自己打开了一个，都不是新版本的问题
            let other = now.iter().filter_map(|p| image(*p)).any(|p| p.to_string_lossy().eq_ignore_ascii_case(&exe.to_string_lossy()));
            return if other || unsafe { GetSystemMetrics(SM_SHUTTINGDOWN) } != 0 { Ok(()) } else { Err(t!("update.err.quit", s)) };
        }
        match up { _ if !now.contains(&c.id()) => up = None, None => up = Some(Instant::now()), Some(u) if u.elapsed() > Duration::from_secs(8) => return Ok(()), _ => {} }
    }
    let _ = c.kill();
    let _ = c.wait();
    Err(t!("update.err.hang").into())
}
/// --after-update 主进程 守护进程
pub fn finish(args: &[String]) {
    let Some((me, exe)) = std::env::current_exe().ok().and_then(|p| origin(&p).map(|e| (p, e))) else { return };
    let id = |i: usize| args.get(i).and_then(|a| a.parse().ok()).unwrap_or(0);
    wait(id(0), 20_000, true);
    // 守护进程要等它收尾完，否则它会把新版本刚藏好的任务栏又放出来
    wait(id(1), 25_000, false);
    crate::taskbar::restore(false);
    let Err(e) = trial(&exe) else { return };
    log(&format!("新版本{e}，换回旧版本"));
    // 新版本的守护进程同样需要一点时间收尾
    std::thread::sleep(Duration::from_millis(1500));
    crate::taskbar::restore(false);
    keep("failed", "1");
    let run = match undo(&exe) { Ok(()) => exe, Err(e) => { log(&format!("换回旧版本失败: {e}")); me } };
    let _ = Command::new(&run).current_dir(run.parent().unwrap_or(Path::new("."))).spawn();
}

// ---------- 压缩包 ----------

/// 压缩包里的路径：拒绝绝对路径、盘符、上级目录和 Windows 会改写的名字
fn safe(s: &str) -> Option<Vec<&str>> {
    let v: Vec<&str> = s.split(['/', '\\']).collect();
    let ok = |p: &&str| !p.is_empty() && !p.ends_with(['.', ' ']) && !p.starts_with(' ') && !p.chars().any(|c| c.is_control() || matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|'));
    (s.len() <= 260 && v.iter().all(ok)).then_some(v)
}
/// 与自己架构相同的 Windows 程序
fn is_exe(b: &[u8]) -> bool {
    let at = b.get(60..64).map(|x| u32::from_le_bytes(x.try_into().unwrap()) as usize).unwrap_or(usize::MAX);
    b.starts_with(b"MZ") && at < b.len() && b[at..].starts_with(b"PE\0\0") && b[at + 4..].starts_with(&ARCH.1)
}

/// 解出 DeskGlaze 文件夹里的文件，全部在内存里进行。有一处不对就整个不要
fn unpack(z: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let v = entries(z).ok_or(t!("update.err.zip"))?;
    if v.iter().filter(|f| f.0 == EXE).count() != 1 || !v.iter().any(|f| f.0 == EXE && is_exe(&f.1)) { return Err(t!("update.err.noexe").into()); }
    Ok(v)
}
fn entries(z: &[u8]) -> Option<Vec<(String, Vec<u8>)>> { Some(members(z, MAX_EXE)?.into_iter().filter_map(|(n, b)| Some((n.strip_prefix("DeskGlaze/").filter(|n| !n.contains('/'))?.to_string(), b))).collect()) }
/// 所有文件 (用 / 隔开的路径, 内容)；max 是解压后的总大小上限
pub(crate) fn members(z: &[u8], max: usize) -> Option<Vec<(String, Vec<u8>)>> { members_in(z, max, 64, |b| std::str::from_utf8(b).ok().map(String::from)) }
/// count 是最多几项，text 把文件名变成文字
pub(crate) fn members_in(z: &[u8], max: usize, count: usize, text: impl Fn(&[u8]) -> Option<String>) -> Option<Vec<(String, Vec<u8>)>> {
    let u16 = |i: usize| z.get(i..i.checked_add(2)?).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize);
    let u32 = |i: usize| Some(u16(i)? | u16(i.checked_add(2)?)? << 16);
    // 末尾的目录记录，后面最多跟 64 KB 注释
    let end = (z.len().saturating_sub(22 + 65535)..=z.len().checked_sub(22)?).rev().find(|i| z[*i..].starts_with(b"PK\x05\x06"))?;
    let (n, mut at, mut left, mut v) = (u16(end + 10)?, u32(end + 16)?, max, vec![]);
    if n > count { return None; }
    for _ in 0..n {
        if !z.get(at..)?.starts_with(b"PK\x01\x02") { return None; }
        let (flag, how, crc, len, size, nl, head) = (u16(at + 8)?, u16(at + 10)?, u32(at + 16)?, u32(at + 20)?, u32(at + 24)?, u16(at + 28)?, u32(at + 42)?);
        let name = text(z.get(at + 46..at + 46 + nl)?)?;
        at += 46 + nl + u16(at + 30)? + u16(at + 32)?;
        // 文件夹条目以斜杠结尾
        let dir = name.ends_with(['/', '\\']);
        let path = safe(name.strip_suffix(['/', '\\']).unwrap_or(&name))?;
        if dir { continue; }
        // 加密的不要；解压后的总大小有上限
        if flag & 1 != 0 || !z.get(head..)?.starts_with(b"PK\x03\x04") { return None; }
        left = left.checked_sub(size)?;
        let from = head + 30 + u16(head + 26)? + u16(head + 28)?;
        let raw = z.get(from..from.checked_add(len)?)?;
        let b = match how { 0 if len == size => raw.to_vec(), 8 => inflate(raw, size)?, _ => return None };
        if crc32(&b) as usize != crc { return None; }
        v.push((path.join("/"), b));
    }
    Some(v)
}
/// 拼一个压缩包：(名字, 压缩方式, 原始长度, 校验, 数据)
fn zip(v: &[(&str, u16, u32, u32, &[u8])]) -> Vec<u8> {
    let (mut z, mut dir) = (vec![], vec![]);
    for (n, how, size, crc, d) in v {
        let mut h = vec![20, 0, 0, 8];
        h.extend(how.to_le_bytes());
        h.extend([0; 4]);
        for x in [*crc, d.len() as u32, *size] { h.extend(x.to_le_bytes()); }
        h.extend((n.len() as u32).to_le_bytes());
        dir.extend(b"PK\x01\x02\x14\x00".iter().chain(&h));
        dir.extend([0; 10]);
        dir.extend((z.len() as u32).to_le_bytes());
        dir.extend(n.bytes());
        z.extend(b"PK\x03\x04".iter().chain(&h).copied().chain(n.bytes()).chain(d.iter().copied()));
    }
    let (at, n) = (z.len() as u32, v.len() as u16);
    z.extend(&dir);
    z.extend(b"PK\x05\x06\0\0\0\0");
    for x in [n, n] { z.extend(x.to_le_bytes()); }
    z.extend((dir.len() as u32).to_le_bytes().into_iter().chain(at.to_le_bytes()).chain([0, 0]));
    z
}
/// 不压缩的压缩包
pub(crate) fn stored(v: &[(&str, &[u8])]) -> Vec<u8> { zip(&v.iter().map(|(n, b)| (*n, 0, b.len() as u32, crc32(b), *b)).collect::<Vec<_>>()) }
pub(crate) fn crc32(b: &[u8]) -> u32 { !b.iter().fold(!0u32, |c, x| (0..8).fold(c ^ *x as u32, |c, _| c >> 1 ^ (0xEDB8_8320 & (c & 1).wrapping_neg()))) }

struct Bits<'a> { s: &'a [u8], i: usize, b: u32, n: u32 }
impl Bits<'_> {
    /// 一次最多取 16 位
    fn get(&mut self, n: u32) -> Option<usize> {
        while self.n < n { self.b |= (*self.s.get(self.i)? as u32) << self.n; self.i += 1; self.n += 8; }
        let v = self.b & ((1 << n) - 1);
        self.b >>= n;
        self.n -= n;
        Some(v as usize)
    }
}
/// 规范哈夫曼码：各长度的个数、按码排序的符号
struct Tree { count: [u16; 16], sym: Vec<u16> }
impl Tree {
    fn new(len: &[u8]) -> Option<Tree> {
        let mut count = [0u16; 16];
        for l in len { count[*l as usize] += 1; }
        count[0] = 0;
        // 码超出了二叉树能容纳的数量
        count[1..].iter().try_fold(1i32, |left, c| Some(left * 2 - *c as i32).filter(|l| *l >= 0))?;
        let mut sym: Vec<u16> = (0..len.len() as u16).filter(|i| len[*i as usize] > 0).collect();
        sym.sort_by_key(|i| len[*i as usize]);
        Some(Tree { count, sym })
    }
    fn next(&self, b: &mut Bits) -> Option<usize> {
        let (mut code, mut first, mut at) = (0usize, 0usize, 0usize);
        for n in 1..16 {
            code |= b.get(1)?;
            let c = self.count[n] as usize;
            if code < first + c { return self.sym.get(at + code - first).map(|s| *s as usize); }
            at += c;
            (first, code) = ((first + c) << 1, code << 1);
        }
        None
    }
}
/// 解压 deflate 数据；结果必须正好是 size 字节
fn inflate(s: &[u8], size: usize) -> Option<Vec<u8>> {
    let (mut b, mut o) = (Bits { s, i: 0, b: 0, n: 0 }, Vec::with_capacity(size.min(MAX_EXE)));
    loop {
        let last = b.get(1)? == 1;
        let (lit, dist) = match b.get(2)? {
            0 => {
                (b.b, b.n) = (0, 0);
                let (n, m) = (b.get(16)?, b.get(16)?);
                if n ^ m != 0xFFFF || o.len() + n > size { return None; }
                o.extend_from_slice(b.s.get(b.i..b.i + n)?);
                b.i += n;
                if last { break; }
                continue;
            }
            1 => { let l: Vec<u8> = (0..288).map(|i| match i { 0..144 => 8, 144..256 => 9, 256..280 => 7, _ => 8 }).collect(); (Tree::new(&l)?, Tree::new(&[5; 30])?) }
            2 => {
                let (nl, nd, nc) = (b.get(5)? + 257, b.get(5)? + 1, b.get(4)? + 4);
                if nl > 286 || nd > 30 { return None; }
                let mut c = [0u8; 19];
                for i in &[16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15][..nc] { c[*i] = b.get(3)? as u8; }
                let (t, mut l) = (Tree::new(&c)?, Vec::<u8>::new());
                while l.len() < nl + nd {
                    let (v, n) = match t.next(&mut b)? { 16 => (*l.last()?, 3 + b.get(2)?), 17 => (0, 3 + b.get(3)?), 18 => (0, 11 + b.get(7)?), v => (v as u8, 1) };
                    l.extend(std::iter::repeat_n(v, n));
                }
                if l.len() != nl + nd || l[256] == 0 { return None; }
                (Tree::new(&l[..nl])?, Tree::new(&l[nl..])?)
            }
            _ => return None,
        };
        loop {
            let v = lit.next(&mut b)?;
            if v == 256 { break; }
            if v < 256 { o.push(v as u8); } else {
                const L: [u16; 29] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
                const D: [u16; 30] = [1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577];
                let k = v - 257;
                let n = *L.get(k)? as usize + b.get(if (8..28).contains(&k) { k as u32 / 4 - 1 } else { 0 })?;
                let d = dist.next(&mut b)?;
                let far = *D.get(d)? as usize + b.get((d as u32 / 2).saturating_sub(1))?;
                let from = o.len().checked_sub(far)?;
                if o.len() + n > size { return None; }
                for i in from..from + n { o.push(o[i]); }
            }
            if o.len() > size { return None; }
        }
        if last { break; }
    }
    (o.len() == size).then_some(o)
}

// ---------- 界面 ----------

impl Up {
    /// 设置页里显示的 (状态, 按钮, 更新内容)；按钮为 (文字, 是否突出, 动作)
    pub fn view(&self) -> (Vec<String>, Vec<(String, bool, Act)>, Option<(&str, &[crate::news::Line])>) {
        let b = |t: &str, hot: bool, a: Act| (t.to_string(), hot, a);
        let web = |t: &str, hot: bool| b(t, hot, Act::Launch(page(self.rel.as_ref().map(|r| r.tag.as_str())), String::new()));
        // 内容就显示在下面，按钮只用来打开网页
        let more = || web(t!("update.page"), false);
        let src = b(t!("update.source"), false, Act::PlugPage(store::PAGE.into()));
        let me = t!("update.mine", show(mine()));
        let mut s = vec![];
        let v = match (&self.rel, self.stage) {
            (_, Stage::Check) => { s.push(me); vec![b(t!("update.checking"), false, Act::None), web(t!("update.page"), false)] }
            (Some(r), k) => {
                s.push(t!("update.can", me, show(r.ver)));
                match (&r.file, k) {
                    (None, _) => {
                        s.push(if dist::on(Role::App) { t!("update.unsigned") } else { t!("update.nosha") }.into());
                        vec![web(t!("update.page"), true), b(t!("update.again"), false, Act::Update(0))]
                    }
                    (_, Stage::Load) => vec![b(t!("update.loading"), false, Act::None), more()],
                    (_, Stage::Ready) => {
                        s.push(t!("update.checked").into());
                        let mut v = vec![b(t!("update.install"), true, Act::Update(2)), more()];
                        if !self.err.is_empty() { v.push(b(t!("update.reveal"), false, Act::Launch("explorer.exe".into(), format!("/select,\"{}\"", zip_file().display())))); }
                        v
                    }
                    (_, Stage::Swap) => vec![b(t!("update.installing"), false, Act::None)],
                    (Some(f), _) => vec![b(&t!("update.get", f.0.div_ceil(1024)), true, Act::Update(1)), more(), src],
                }
            }
            _ => {
                let t = last();
                s.push(if t == 0 { me } else { t!("update.latest", me, crate::popup::ago((t as i64 + 11_644_473_600) * 10_000_000)) });
                if self.far && self.err.is_empty() { s.push(t!("update.far").into()); }
                vec![b(t!("update.check"), true, Act::Update(0)), web(t!("update.page"), false), src]
            }
        };
        if self.bad { s.push(t!("update.bad").into()); }
        if !self.err.is_empty() { s.push(self.err.clone()); }
        // 打不开 GitHub 时，国内也能手动下载
        let mut v: Vec<_> = v;
        if dist::on(Role::App) && !self.err.is_empty() { v.push(b(t!("update.page.cn"), false, Act::Launch(dist::page(Role::App), String::new()))); }
        (s, v, self.rel.as_ref().filter(|r| !r.news.is_empty()).map(|r| (r.tag.as_str(), &r.news[..])))
    }
}

impl App {
    /// 启动半分钟后第一次，之后每小时查一次
    pub fn update_tick(&mut self) {
        self.timer(T_UPDATE, 3_600_000);
        if UP.lock().unwrap().stage == Stage::Idle { tidy(); }
        if recall("failed").is_some() {
            keep("failed", "");
            let mut u = UP.lock().unwrap();
            u.err = t!("update.back", show(mine()));
            u.say = Some((u.err.clone(), t!("update.view").into()));
        } else if self.cfg.update { self.update_do(0, false); }
        // 插件目录取回来后 NOTE_STORE 会再走一次 update_note
        if self.cfg.update && dist::on(Role::Store) { self.store_list(false, PLUGS_EVERY); }
        self.update_note();
    }
    /// 0 检查 1 下载 2 安装；asked 是主人自己点的
    pub fn update_do(&mut self, k: u8, asked: bool) {
        let (ui, src, own) = (self.ctl.0 as isize, self.store_src(), self.cfg.val(store::PAGE, "url").unwrap_or("").to_string());
        match k { 0 => check(ui, src, own, asked), 1 => load(ui, src, own), 2 => install(ui, src, own), _ => {} }
        // 从设置页点来时，设置窗口暂时换到了 pop，两个都重画
        self.draw_pop();
        self.draw_prefs();
    }
    /// 后台有了结果：重画设置页，需要时弹横幅。勿扰、全屏时先不弹，下个小时再看；设置页里始终能看到
    pub fn update_note(&mut self) {
        self.draw_prefs();
        self.update_hold();
        let open = self.prefs.as_ref().is_some_and(|p| !p.min);
        let found = {
            let mut u = UP.lock().unwrap();
            if open { u.say = None; }
            if !self.cfg.own_toasts || self.cfg.dnd || self.full { return; }
            if let Some((t, b)) = u.say.take() { Some((NOTE_SEE, t, b)) } else {
                // 关了自动检查就不主动提醒，手动查到的在设置页里看
                u.rel.as_ref().filter(|r| self.cfg.update && u.stage == Stage::Idle && recall("seen") != Some(today(&r.tag))).map(|r| {
                    // 同一个版本一天只提醒一次
                    keep("seen", &today(&r.tag));
                    let ok = r.file.is_some();
                    (if ok { NOTE_GET } else { NOTE_SEE }, t!("update.found", show(r.ver)), if ok { t!("update.found.go") } else { t!("update.view") }.into())
                })
            }
        };
        let Some(n) = found.or_else(|| self.helper_note()).or_else(|| self.plugs_note()) else { return };
        crate::notify::FRESH.lock().unwrap().push(crate::notify::Note { id: n.0, app: "DeskGlaze".into(), aumid: String::new(), title: n.1, body: n.2, time: 0 });
        self.next_toast();
    }
    /// 还没装的更新一直留在通知中心，装好了自动消失；横幅错过了也找得到
    fn update_hold(&self) {
        let mut v: Vec<(u32, String, String, String)> = vec![];
        if let Some(r) = UP.lock().unwrap().rel.as_ref().filter(|_| self.cfg.update) {
            let get = r.file.is_some();
            v.push((if get { NOTE_GET } else { NOTE_SEE }, r.tag.clone(), t!("update.found", show(r.ver)), if get { t!("update.found.go") } else { t!("update.view") }.into()));
        }
        if self.cfg.admin && crate::admin::stale() { v.push((NOTE_HELP, crate::admin::ver(), t!("update.helper").into(), t!("update.helper.go").into())); }
        v.retain(|n| recall(hid(n.0)).as_deref() != Some(n.1.as_str()));
        let new = if self.cfg.update { self.plugs_new() } else { Some(vec![]) };
        match new {
            // 清掉以后又有别的插件更新了，才再放回来
            Some(new) => if fresh(recall(hid(NOTE_PLUGS)).as_deref(), new.iter().map(|n| n.0.as_str())).is_some() { v.push((NOTE_PLUGS, new.iter().map(|n| n.0.as_str()).collect::<Vec<_>>().join(" "), plugs_title(&new), plugs_body(&new))); },
            // 清单正在取，先不动它
            None => if let Some(n) = crate::notify::LIST.lock().unwrap().iter().find(|n| n.id == NOTE_PLUGS) { let what = ABOUT.lock().unwrap().iter().find(|a| a.0 == NOTE_PLUGS).map(|a| a.1.clone()).unwrap_or_default(); v.push((NOTE_PLUGS, what, n.title.clone(), n.body.clone())); },
        }
        *ABOUT.lock().unwrap() = v.iter().map(|n| (n.0, n.1.clone())).collect();
        crate::notify::hold(v.into_iter().map(|(id, _, title, body)| crate::notify::Note { id, app: "DeskGlaze".into(), aumid: String::new(), title, body, time: 0 }).collect());
    }
    /// 启用着的插件里有更新的：(插件和版本, 名称)。清单正在取、过期了时说不准，返回 None
    fn plugs_new(&self) -> Option<Vec<(String, String)>> {
        let s = store::SHOP.lock().unwrap();
        if s.loading || s.look { return None; }
        Some(s.list.iter().filter(|e| self.plugins.list.iter().any(|p| p.on && p.id == e.id && e.newer(&p.version)))
            .filter_map(|e| Some((format!("{}:{}", e.id, e.pick.as_ref()?.pack.sha.get(..12)?), e.name.clone()))).collect())
    }
    /// 主程序更新后管理员助手还是旧的，替换它要过一次 UAC，不能悄悄做，只能提醒
    fn helper_note(&self) -> Option<(u32, String, String)> {
        if !self.cfg.admin || !crate::admin::stale() { return None; }
        keep("helper", &nudge(recall("helper").as_deref(), &crate::admin::ver(), today("").trim())?);
        Some((NOTE_HELP, t!("update.helper").into(), t!("update.helper.go").into()))
    }
    /// 启用着的插件有更新：同一个更新只提醒一次。主人改过的不算
    fn plugs_note(&self) -> Option<(u32, String, String)> {
        if !self.cfg.update { return None; }
        let new = self.plugs_new()?;
        keep("plugs", &fresh(recall("plugs").as_deref(), new.iter().map(|n| n.0.as_str()))?);
        Some((NOTE_PLUGS, plugs_title(&new), plugs_body(&new)))
    }
    /// 点了自己的横幅：打开设置里的「更新」，需要时开始下载；助手的直接去更新
    pub fn update_open(&mut self, id: u32) {
        self.close_pop();
        if id == NOTE_HELP {
            if let Ok(me) = std::env::current_exe() { crate::tasks::launch(&me.to_string_lossy(), "--admin-update"); }
            return;
        }
        self.open_prefs();
        if id == NOTE_PLUGS { return self.in_prefs(|a| { a.setting(Act::Tab(crate::settings::PLUG)); a.setting(Act::PlugKind(store::UP.into())); }); }
        self.in_prefs(|a| a.setting(Act::Tab(crate::settings::UPDATE)));
        if id == NOTE_GET { self.update_do(1, true); }
    }
    /// 自检：返回 (是否还在忙, 状态)；fake 换成一个假的新版本，值是有没有校验值
    #[cfg(feature = "shot")]
    pub fn update_state(&mut self, fake: Option<bool>) -> (bool, String) {
        if let Some(f) = fake {
            let mut u = UP.lock().unwrap();
            u.rel = Some(Rel { ver: (9, 0, 0), tag: "v9.0.0".into(), file: f.then(|| (852768, "0".repeat(64))), news: crate::news::parse(&std::env::var("DESKGLAZE_NEWS").ok().and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or("- 灵动岛：显示更多内容".into())) });
        }
        let u = UP.lock().unwrap();
        (matches!(u.stage, Stage::Check | Stage::Load | Stage::Swap), format!("更新: {:?} {:?} 来自加速站={} 错误={:?} 横幅={:?}", u.stage, u.rel, u.far, u.err, self.toast.as_ref().map(|p| format!("{:?}", p.kind))))
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    const SHA: &str = "ca168fe4137a5f2155b594dc2fd0ba22c3f1eb4b271112ba5990a4030766aa71";
    fn json(tag: &str, name: &str, url: &str, size: &str, digest: &str) -> String {
        format!(r###"{{"tag_name":"{tag}","draft":false,"prerelease":false,"assets":[{{"name":"other.zip","size":1}},{{"name":"{name}","size":{size},"digest":{digest},"browser_download_url":"{url}"}}],"body":"## 标题\r\n\r\n- **灵动岛**：`更快`\r\n\"digest\":\"sha256:x\""}}"###)
    }
    fn real(tag: &str) -> String { json(tag, &asset(tag), &link(tag), "852768", &format!("\"sha256:{SHA}\"")) }

    #[test]
    fn versions() {
        assert!(ver("0.10.0") > ver("0.9.9") && ver("1.0.0") > ver("0.99.99") && ver("0.1.0") == Some((0, 1, 0)));
        for s in ["", "1", "1.2", "1.2.3.4", "1.2.x", "1.2.-3", "1.2.3-beta", "+1.2.3", "1..3", "1.2.9999999"] { assert_eq!(ver(s), None, "{s}"); }
        assert!(mine() < (1000, 0, 0), "Cargo.toml 的版本号要能解析");
    }
    #[test]
    fn plugin_updates_once() {
        let f = |old, v: &[&str]| fresh(old, v.iter().copied());
        assert_eq!((f(None, &[]), f(None, &["a:1"]), f(Some("a:1"), &["a:1"])), (None, Some("a:1".into()), None));
        // 更新了其中一个，剩下的不再提醒；又有新版本才提醒
        assert_eq!((f(Some("a:1 b:1"), &["b:1"]), f(Some("a:1 b:1"), &["a:2", "b:1"])), (None, Some("a:2 b:1".into())));
        assert!(own_note(NOTE_PLUGS));
    }
    #[test]
    fn helper_nudge() {
        assert!(own_note(NOTE_HELP) && !own_note(crate::notify::PLUG), "不能和插件的提醒撞编号");
        let a = nudge(None, "3", "2026-12-27").unwrap();
        assert_eq!(a, "3 1 2026-12-27");
        assert_eq!(nudge(Some(&a), "3", "2026-12-27"), None, "同一天不再提醒");
        let b = nudge(Some(&a), "3", "2026-12-28").unwrap();
        let c = nudge(Some(&b), "3", "2026-12-30").unwrap();
        assert_eq!(c, "3 3 2026-12-30");
        assert_eq!(nudge(Some(&c), "3", "2026-12-31"), None, "提醒够了就不再打扰");
        assert_eq!(nudge(Some(&c), "4", "2026-12-30").as_deref(), Some("4 1 2026-12-30"), "助手又有新版本，重新提醒");
        assert!(nudge(Some("乱写的"), "3", "2026-12-27").is_some());
    }
    #[test]
    fn once_a_day() {
        let at = |m, d, h| SYSTEMTIME { wYear: 2026, wMonth: m, wDay: d, wHour: h, ..Default::default() };
        let seen = mark("v0.2.0", &at(1, 11, 0));
        assert_eq!(seen, mark("v0.2.0", &at(1, 11, 23)), "同一天不再提醒");
        assert_ne!(seen, mark("v0.2.0", &at(1, 12, 0)), "第二天再提醒");
        assert_ne!(seen, mark("v0.2.0", &at(11, 1, 0)), "月和日不能混在一起");
        assert_ne!(seen, mark("v0.2.1", &at(1, 11, 1)), "又出了新版本马上提醒");
    }
    #[test]
    fn release() {
        let r = parse(&real("v0.2.0"), true).unwrap();
        assert_eq!((r.ver, r.tag.as_str(), r.file), ((0, 2, 0), "v0.2.0", Some((852768, SHA.to_string()))));
        assert_eq!(r.news.iter().map(|l| l.1.as_str()).collect::<Vec<_>>(), ["标题", "灵动岛：更快", "\"digest\":\"sha256:x\""]);
        // 不是直连取得的：只知道版本号
        let r = parse(&real("v0.2.0"), false).unwrap();
        assert!(r.file.is_none() && r.news.is_empty());
        // github.com 网页给出的格式
        assert_eq!(parse(r#"{"id":1,"tag_name":"v0.1.0","update_url":"/x"}"#, false).map(|r| r.ver), Some((0, 1, 0)));
        for s in ["", "<html>", "[]", r#"{"message":"API rate limit exceeded"}"#] { assert!(parse(s, true).is_none(), "{s}"); }
        for t in ["0.2.0", "v0.2.0-rc1", "v0.2.0/../x", "v1.2"] { assert!(parse(&real(t), true).is_none(), "{t}"); }
        assert!(parse(&real("v0.2.0").replace("\"prerelease\":false", "\"prerelease\":true"), true).is_none());
    }
    #[test]
    fn signed() {
        use dist::Doc;
        let doc = |f: &dyn Fn(&mut serde_json::Value)| { let mut v = dist::tests::vectors()["app"]["payload"].clone(); f(&mut v); serde_json::from_value::<AppDoc>(v).unwrap() };
        let d = doc(&|_| {});
        let r = d.rel().unwrap();
        let want = if ARCH.0 == "x64" { &d.assets.x64 } else { &d.assets.arm64 };
        assert!(d.check() && r.tag == "v0.2.3" && r.file == Some((want.size, want.sha256.clone())) && r.news.len() == 2);
        let r = doc(&|v| v["body"] = "## 新功能\n- 甲\n- 乙\n- 丙".into()).rel().unwrap();
        assert_eq!((r.news.len(), r.news[0].1.as_str()), (4, "新功能"), "有完整说明时用它");
        // 撤下的不装；架构、标签、大小写错的整份不要
        assert!(doc(&|v| v["revoked"] = serde_json::json!(["0.2.3"])).rel().is_none());
        assert!(doc(&|v| v["revoked"] = serde_json::json!(["0.2.2"])).bad((0, 2, 2)));
        for f in [(&|v: &mut serde_json::Value| { let a = v["assets"]["x64"].clone(); v["assets"]["x64"] = v["assets"]["arm64"].clone(); v["assets"]["arm64"] = a; }) as &dyn Fn(&mut serde_json::Value), &|v| v["tag"] = "v0.2.4".into(), &|v| v["version"] = "0.2".into(), &|v| v["assets"]["x64"]["size"] = 0.into(), &|v| v["assets"]["x64"]["sha256"] = "AB".into(), &|v| v["revoked"] = serde_json::json!(["x"])] { assert!(!doc(f).check()); }
        // 选了 GitHub 时镜像只作后备
        let (a, b) = (links("v0.2.3", 0, ""), links("v0.2.3", 1, ""));
        assert!(a[0].starts_with("https://cnb.cool/") && b[0].starts_with("https://github.com/") && b.last().unwrap().starts_with("https://cnb.cool/"));
    }
    #[test]
    fn digest() {
        let (n, u, d) = (asset("v0.2.0"), link("v0.2.0"), format!("\"sha256:{SHA}\""));
        let file = |n: &str, u: &str, s: &str, d: &str| parse(&json("v0.2.0", n, u, s, d), true).unwrap().file;
        assert!(file(&n, &u, "5", &d).is_some());
        // 名字、地址、大小、校验值有一样不对就不能自动安装
        assert!(file(&asset("v0.3.0"), &u, "5", &d).is_none());
        // 另一种架构的包
        assert!(file(&if ARCH.0 == "x64" { n.replace("x64", "arm64") } else { n.replace("arm64", "x64") }, &u, "5", &d).is_none());
        assert!(file(&n, "https://evil.example/DeskGlaze-v0.2.0-x64.zip", "5", &d).is_none());
        for s in ["0", "-1", "99999999999", "\"5\""] { assert!(file(&n, &u, s, &d).is_none(), "{s}"); }
        for d in ["null", "\"\"", "\"sha512:00\"", "\"sha256:abc\"", &d.to_uppercase()] { assert!(file(&n, &u, "5", d).is_none(), "{d}"); }
    }
    #[test]
    fn mirrors() {
        let g = link("v0.2.0");
        assert_eq!(g, format!("https://github.com/libo0118/deskglaze/releases/download/v0.2.0/DeskGlaze-v0.2.0-{}.zip", ARCH.0));
        for i in 0..store::SOURCES.len() { let v = urls("v0.2.0", i, ""); assert!(v.contains(&g) && v.iter().all(|u| u.starts_with("https://") && u.ends_with(&g)), "{i}"); }
        // 默认先直连，选了加速源就先用它，选 GitHub 则只直连
        assert_eq!((urls("v0.2.0", 0, "")[0].clone(), urls("v0.2.0", 0, "").len(), urls("v0.2.0", 1, "").len()), (g.clone(), 3, 1));
        assert_eq!(urls("v0.2.0", 4, "")[..2], [format!("https://ghproxy.net/{g}"), g.clone()]);
        assert_eq!(urls("v0.2.0", 5, "https://x.example.org"), [format!("https://x.example.org/{g}"), g.clone()]);
        assert_eq!(urls("v0.2.0", 5, "http://x.example.org"), [g]);
    }
    #[test]
    fn paths() {
        assert_eq!(safe("DeskGlaze/恢复系统任务栏.cmd"), Some(vec!["DeskGlaze", "恢复系统任务栏.cmd"]));
        assert_eq!(safe("DeskGlaze\\a.exe"), Some(vec!["DeskGlaze", "a.exe"]));
        for s in ["", "/a", "../a", "a/../b", "a/./b", "a//b", "..\\a", "C:\\a", "C:a", "\\\\srv\\a", "a/b.exe.", "a/b ", "a/b:c", "a/\0b", "DeskGlaze/.. /x"] { assert_eq!(safe(s), None, "{s:?}"); }
        let e = Path::new("D:\\a\\deskglaze.exe");
        assert_eq!(origin(&side(e, "old")).as_deref(), Some(e));
        assert!(origin(e).is_none() && origin(&side(e, "new")).is_none());
    }

    fn pe() -> Vec<u8> { let mut b = b"MZ".to_vec(); b.resize(60, 0); b.extend(64u32.to_le_bytes()); b.extend(b"PE\0\0"); b.extend(ARCH.1); b.extend(b"rest"); b }
    #[test]
    fn package() {
        let p = pe();
        let one = |n: &str| zip(&[("DeskGlaze/deskglaze.exe", 0, p.len() as u32, crc32(&p), &p), (n, 0, 1, crc32(b"x"), b"x")]);
        let v = unpack(&one("DeskGlaze/LICENSE")).unwrap();
        assert_eq!(v, [("deskglaze.exe".to_string(), p.clone()), ("LICENSE".to_string(), b"x".to_vec())]);
        // 别处的文件忽略；路径可疑、主程序重复都整个拒绝
        assert_eq!(unpack(&one("other/x")).unwrap().len(), 1);
        for n in ["DeskGlaze/../x", "../x", "C:/x", "/x", "DeskGlaze/deskglaze.exe"] { assert!(unpack(&one(n)).is_err(), "{n}"); }
        // 换成另一种架构的程序
        let mut q = p.clone();
        q[69] ^= 0x86 ^ 0xAA;
        assert!(is_exe(&p) && !is_exe(&q));
        // 截断、改动、谎报大小、不是程序
        let z = one("DeskGlaze/LICENSE");
        for i in 0..z.len() { assert!(unpack(&z[..i]).is_err(), "{i}"); }
        let mut bad = z.clone();
        bad[60] ^= 1;
        assert!(unpack(&bad).is_err());
        assert!(unpack(&zip(&[("DeskGlaze/deskglaze.exe", 0, u32::MAX, 0, &p)])).is_err());
        assert!(unpack(&zip(&[("DeskGlaze/deskglaze.exe", 0, 4, crc32(b"MZ.."), b"MZ..")])).is_err());
    }
    #[test]
    fn deflate() {
        assert_eq!(crc32(b"123456789"), 0xCBF43926);
        // 固定码 + 回指、原样存储
        assert_eq!(inflate(&[0x4B, 0x4C, 0x84, 0x01, 0x00], 10).as_deref(), Some(&b"aaaaaaaaaa"[..]));
        assert_eq!(inflate(&[1, 3, 0, 0xFC, 0xFF, 7, 8, 9], 3), Some(vec![7, 8, 9]));
        // 长度不符、超出上限、数据不全、类型不对、回指到开头之前
        for (s, n) in [(&[0x4B, 0x4C, 0x84, 0x01, 0x00][..], 9), (&[0x4B, 0x4C, 0x84, 0x01, 0x00], 11), (&[0x4B, 0x4C, 0x84], 10), (&[7], 1), (&[0x03, 0x02, 0x00], 3)] { assert_eq!(inflate(s, n), None, "{s:?}"); }
        // 供手动校验：DESKGLAZE_ZIP=真实发布的压缩包
        if let Some(p) = std::env::var_os("DESKGLAZE_ZIP") {
            let v = unpack(&std::fs::read(p).unwrap()).unwrap();
            for (n, b) in &v { println!("{n} {} {}", b.len(), store::sha(b)); }
            assert!(KNOWN.iter().all(|k| v.iter().any(|f| f.0 == k.0)));
        }
    }

    fn room(n: &str) -> PathBuf { let d = std::env::temp_dir().join(format!("deskglaze-update-{n}-{}", std::process::id())); let _ = std::fs::remove_dir_all(&d); std::fs::create_dir_all(&d).unwrap(); d }
    /// 不是测试：下面用它当「正在运行的程序」
    #[test]
    #[ignore]
    fn sleeper() { std::thread::sleep(Duration::from_secs(20)); }
    #[test]
    fn replace() {
        let d = room("swap");
        let exe = d.join("deskglaze.exe");
        std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
        let mut c = Command::new(&exe).args(["--ignored", "--exact", "update::tests::sleeper"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        // 程序正在运行时替换
        swap(&exe, b"new").unwrap();
        assert!(c.try_wait().unwrap().is_none() && side(&exe, "old").exists() && !side(&exe, "new").exists());
        assert_eq!(std::fs::read(&exe).unwrap(), b"new");
        // 旧文件还在运行：不能再换一次，且不破坏现状
        assert!(swap(&exe, b"newer").is_err());
        assert_eq!(std::fs::read(&exe).unwrap(), b"new");
        undo(&exe).unwrap();
        assert!(std::fs::read(&exe).unwrap().starts_with(b"MZ") && !side(&exe, "old").exists() && !side(&exe, "new").exists());
        c.kill().unwrap();
        c.wait().unwrap();
        std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn replace_fails() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = room("fail");
        let exe = d.join("a.exe");
        std::fs::write(&exe, "old").unwrap();
        // 独占打开，改不了名：保持原样，不留文件
        let f = std::fs::OpenOptions::new().read(true).share_mode(1).open(&exe).unwrap();
        assert!(swap(&exe, b"new").is_err());
        drop(f);
        assert_eq!((std::fs::read(&exe).unwrap(), std::fs::read_dir(&d).unwrap().count()), (b"old".to_vec(), 1));
        // 新的被安全软件删掉，也能换回
        swap(&exe, b"new").unwrap();
        std::fs::remove_file(&exe).unwrap();
        undo(&exe).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"old");
        // 文件夹不允许新建文件
        let acl = |a: &[&str]| assert!(Command::new("icacls").arg(&d).args(a).stdout(std::process::Stdio::null()).status().unwrap().success());
        acl(&["/deny", "*S-1-1-0:(WD)"]);
        let r = swap(&exe, b"new");
        acl(&["/remove:d", "*S-1-1-0"]);
        assert!(r.unwrap_err().contains("不允许写入") && std::fs::read(&exe).unwrap() == b"old" && std::fs::read_dir(&d).unwrap().count() == 1);
        // 没有旧文件可换：现有的留着
        assert!(undo(&exe).is_err());
        assert_eq!(std::fs::read(&exe).unwrap(), b"old");
        std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn others() {
        let d = room("extras");
        let files = [("LICENSE".to_string(), b"L2".to_vec()), (KNOWN[1].0.to_string(), b"C2".to_vec()), ("x.dll".to_string(), b"X".to_vec())];
        // 没改过的替换；改过的、原本没有的都不动
        std::fs::write(d.join("LICENSE"), KNOWN[0].1).unwrap();
        std::fs::write(d.join(KNOWN[1].0), "mine").unwrap();
        extras(&d, &files);
        assert_eq!((std::fs::read(d.join("LICENSE")).unwrap(), std::fs::read(d.join(KNOWN[1].0)).unwrap()), (b"L2".to_vec(), b"mine".to_vec()));
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 2);
        std::fs::remove_dir_all(d).unwrap();
    }
}
