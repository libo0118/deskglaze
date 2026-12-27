//! 插件商店。
//!
//! 插件在单独的仓库里，合并后自动生成清单 index.txt，记着提交号和每个文件的 SHA-256。
//! 配好了签名清单（release.conf）时改用 catalog.rs 的新目录，下面这种只用来离线浏览。
//! 清单只从 GitHub 或 jsDelivr 取；文件可以走任意加速源，但校验值对不上就丢弃，所以加速源不需要被信任。
use crate::catalog::{self, Pick, StoreDoc};
use crate::dist::{self, Role};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

/// 设置窗口里这一页的标识；下载源的选择也以它为名存在配置里
pub const PAGE: &str = ":store";
/// 下载源：自动、GitHub、jsDelivr、加速 1、加速 2、自定义
pub const SOURCES: [&str; 6] = ["source.auto", "GitHub", "jsDelivr", "source.mirror1", "source.mirror2", "source.custom"];
pub const REPO: &str = "perfree/deskglaze-plugins";
pub const HOME: &str = "https://github.com/perfree/deskglaze-plugins";
const FAST: [&str; 2] = ["https://gh-proxy.com/", "https://ghproxy.net/"];
/// 有哪些分类由清单决定（开头的 tag= 行，以及插件自己写的）。这里只是旧清单、离线时的先后和译名，新增分类不用改
const NAMES: [&str; 7] = ["store.kind.system", "store.kind.music", "store.kind.time", "store.kind.work", "store.kind.life", "store.kind.theme", "store.kind.other"];
const KINDS: [&str; 7] = ["系统", "音乐", "时间", "效率", "生活", "主题", "其他"];
/// 没写分类的归到这里，始终排在最后
const OTHER: &str = "其他";
/// 筛选条里不是分类的那一项：商店里是已安装，插件页是已启用
pub const HAVE: &str = ":have";
/// 已安装的插件里，有新版本的那一类
pub const UP: &str = ":up";
/// 商店里的精选
pub const BEST: &str = ":best";
/// 插件写的分类；没写的是「其他」
pub fn kind(s: &str) -> String {
    let s: String = s.trim().trim_start_matches(':').chars().filter(|c| !c.is_control()).take(12).collect();
    if s.is_empty() { OTHER.into() } else { s }
}
/// 清单开头列出的一个分类：插件里写的名字，以及各语言的译名（语言, 名称）
#[derive(Clone, Debug, PartialEq)]
pub struct Kind { key: String, names: Vec<(String, String)> }
impl Kind { pub fn new(k: &str, en: &str) -> Kind { Kind { key: kind(k), names: vec![("en".into(), en.chars().take(24).collect())] } } }
/// 一次下载最大多少，也是一个插件所有文件加起来的上限；单个文件不另外限制。
/// 旧清单 index.txt 里仍不能放超过 1 MB 的：0.2.2 及更早的版本遇到了，整个商店都打不开
const BIG: usize = 20 << 20;
/// 商店里的图片：滚动时就会下载，不能太大
const PIC: usize = 4 << 20;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Have { No, Same, Differs, /** 装着的比目录里的新 */ Newer, /** 主人改过，或者不知道是哪来的 */ Edited }
#[derive(Clone, Debug, PartialEq)]
pub struct File { pub name: String, pub sha: String, pub size: usize }
#[derive(Clone, Debug, PartialEq)]
pub struct Entry { pub id: String, pub name: String, pub desc: String, pub by: String, /** 分类，照清单里写的 */ pub kind: String, pub run: bool, pub version: String, /** 至少需要的能力版本 */ pub api: u32, /** 声明的权限 */ pub perms: Vec<String>, pub files: Vec<File>, pub icon: Option<File>, pub preview: Option<File>, pub have: Have, /** 签名目录里选中的版本；旧清单没有 */ pub pick: Option<Pick>, /** 要更新的程序才能用 */ pub old: bool, /** 精选里排第几 */ pub best: Option<usize>, /** 装过多少次，没有数据是 0 */ pub installs: u64, /** 从商店装好以后，主人改过 */ pub touched: bool }
#[derive(Default)]
pub struct Shop { pub list: Vec<Entry>, pub loading: bool, pub err: String, pub late: bool, /** 已经下载好的图片（校验值） */ pub pics: Vec<String>, /** 没下载到的（下载源 + 校验值，什么时候），过一会儿、刷新或换源后再试 */ fail: Vec<(String, Instant)>, pub busy: Option<String>, tag: String, kinds: Vec<Kind>, /** 清单开头 top= 指定的推荐插件 */ pub top: String, when: Option<Instant>, /** 只能看：目录过期了，或者只有旧清单 */ pub look: bool, /** 装着的里面被撤销的 (插件, 原因) */ pub banned: Vec<(String, String)>, /** 等主人再点一次确认的，见 catalog::key */ pub ask: String, /** 上次安装、更新失败的原因 */ pub oops: String }
pub static SHOP: Mutex<Shop> = Mutex::new(Shop { list: vec![], loading: false, err: String::new(), late: false, pics: vec![], fail: vec![], busy: None, tag: String::new(), kinds: vec![], top: String::new(), when: None, look: false, banned: vec![], ask: String::new(), oops: String::new() });

fn old_dir() -> PathBuf { crate::config::dir().join("plugins-old") }
fn old_pics() -> PathBuf { crate::config::dir().join("store-cache") }
/// 新目录的图片单独放：旧版本的缓存原样留着，换回旧版本还能用
fn pic_dir() -> PathBuf { if dist::on(Role::Store) { crate::config::dir().join("store-images-v2") } else { old_pics() } }
/// 图片在本地的缓存文件，以校验值命名
pub fn pic(f: &File) -> PathBuf { pic_dir().join(format!("{}{}", f.sha, &f.name[f.name.len() - 4..])) }
fn tmp_dir() -> PathBuf { crate::config::dir().join("plugins-tmp") }
/// 文件夹名、文件名都只允许这些字符：既不会跑出插件目录，也不会影响命令行
pub fn plain(s: &str) -> bool { !s.is_empty() && s.len() <= 64 && !s.starts_with('.') && !s.ends_with('.') && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) }

impl Entry {
    /// 这个程序太旧，装了也用不了
    pub fn too_new(&self) -> bool { self.old || crate::plugin::above(self.api) }
    /// 有没有新版本，mine 是装着的版本。插件页、商店和更新提醒都以它为准。
    /// 对不上的先比版本号；比不出来时，主人改过的不算，不催着盖掉改动，其余的当作旧版
    pub fn newer(&self, mine: &str) -> bool {
        let v = crate::update::ver;
        !self.too_new() && match self.have { Have::Differs => true, Have::Edited => match (v(&self.version), v(mine)) { (Some(a), Some(b)) if a != b => a > b, _ => !self.touched }, _ => false }
    }
    /// 源代码在哪个仓库
    pub fn repo(&self) -> &str { self.pick.as_ref().map_or(REPO, |p| p.repo()) }
    /// 源代码的网页；老插件都在插件仓库里，各有一个文件夹
    pub fn page(&self) -> String { let r = self.repo(); if r == REPO { format!("https://github.com/{r}/tree/main/plugins/{}", self.id) } else { format!("https://github.com/{r}") } }
}
impl Shop {
    /// 分类显示的名称：清单里的译名，其次是程序自带的，都没有就照原样
    pub fn label(&self, key: &str) -> String { self.label_in(crate::lang::code(), key) }
    fn label_in(&self, code: &str, key: &str) -> String {
        if let Some(n) = self.kinds.iter().find(|k| k.key == key).and_then(|k| k.names.iter().find(|n| n.0 == code)) { return n.1.clone(); }
        KINDS.iter().position(|k| *k == key).map_or(key, |i| crate::lang::tr(NAMES[i])).into()
    }
    /// 已安装的插件归在哪一类：商店里有的听商店的，分类改过后不用等插件更新；没有的看它自己写的
    pub fn kind_of(&self, id: &str, tag: &str) -> String { self.list.iter().find(|e| e.id == id).map_or_else(|| kind(tag), |e| e.kind.clone()) }
    /// 所有分类 (分类, 显示的名称, 几个插件)。先照清单的顺序，再是自带的，最后是只有插件写了的；「其他」总在末尾
    pub fn kinds(&self, used: &[&str]) -> Vec<(String, String, usize)> {
        let mut v: Vec<&str> = vec![];
        for k in self.kinds.iter().map(|k| k.key.as_str()).chain(KINDS).chain(used.iter().copied()).filter(|k| *k != OTHER) { if !v.contains(&k) { v.push(k); } }
        v.push(OTHER);
        v.into_iter().map(|k| (k.into(), self.label(k), used.iter().filter(|u| **u == k).count())).collect()
    }
    /// 名称、说明、作者、分类里包含每一个搜索词；pick：空是全部，HAVE 是已安装，其他是分类
    pub fn fits(&self, e: &Entry, pick: &str, find: &str) -> bool {
        let all = format!("{} {} {} {} {} {}", e.name, e.desc, e.by, e.id, e.kind, self.label(&e.kind)).to_lowercase();
        (match pick { "" => true, HAVE => e.have != Have::No, BEST => e.best.is_some(), k => e.kind == k }) && find.to_lowercase().split_whitespace().all(|w| all.contains(w))
    }
}

struct Index { tag: String, time: u64, top: String, kinds: Vec<Kind>, list: Vec<Entry> }
fn parse(s: &str) -> Option<Index> { parse_in(crate::lang::code(), s) }
fn parse_in(code: &str, s: &str) -> Option<Index> {
    let (mut tag, mut time, mut top, mut kinds, mut v) = (String::new(), 0, String::new(), Vec::<Kind>::new(), Vec::<Entry>::new());
    for l in s.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        if let Some(id) = l.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            if !plain(id) { return None; }
            v.push(Entry { id: id.into(), name: id.into(), desc: String::new(), by: String::new(), kind: OTHER.into(), run: false, version: String::new(), api: 0, perms: vec![], files: vec![], icon: None, preview: None, have: Have::No, pick: None, old: false, best: None, installs: 0, touched: false });
            continue;
        }
        let (k, x) = l.split_once('=')?;
        // 开头的 tag= 列出有哪些分类，跟着的 tag.en= 是它的译名；以前的版本会跳过
        if v.is_empty() {
            if k == "tag" && kinds.len() < 32 { kinds.push(Kind { key: kind(x), names: vec![] }); }
            if let (Some(c), Some(k)) = (k.strip_prefix("tag."), kinds.last_mut()) { k.names.push((c.into(), x.trim().chars().take(24).collect())); }
        }
        // name.en= 这样的行只在对应语言下使用；清单里排在原文后面，直接盖掉
        let k = match k.split_once('.') { Some((k, c)) if c == code => k, Some(_) => continue, None => k };
        match (k, v.last_mut()) {
            ("ref", None) => tag = x.into(),
            ("time", None) => time = x.parse().ok()?,
            ("top", None) => top = x.into(),
            ("author", Some(e)) => e.by = x.chars().take(24).collect(),
            ("name", Some(e)) => e.name = x.chars().take(24).collect(),
            ("desc", Some(e)) => e.desc = x.into(),
            ("tag", Some(e)) => e.kind = kind(x),
            ("run", Some(e)) => e.run = x == "1",
            ("version", Some(e)) => e.version = crate::plugin::ver(x),
            ("api", Some(e)) => e.api = x.parse().unwrap_or(0),
            ("permissions", Some(e)) => e.perms = crate::plugin::perms(x),
            // 图片只在商店里显示，不随插件安装
            (k @ ("file" | "icon" | "preview"), Some(e)) => {
                let p: Vec<_> = x.split('|').collect();
                let [name, sha, size] = p[..] else { return None };
                let size = size.parse().ok()?;
                if !plain(name) || sha.len() != 64 { return None; }
                if !sha.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) { return None; }
                let f = File { name: name.into(), sha: sha.into(), size };
                match k {
                    "file" => e.files.push(f),
                    _ if ![".png", ".jpg"].iter().any(|x| name.ends_with(x)) => return None,
                    "icon" => e.icon = Some(f),
                    _ => e.preview = Some(f),
                }
            }
            // 以后新增的键，旧版本跳过
            _ => {}
        }
    }
    let ok = |e: &Entry| (1..=20).contains(&e.files.len()) && e.files.iter().any(|f| f.name == "plugin.ini");
    if !plain(&tag) || !v.iter().all(ok) { return None; }
    // 总共太大的只跳过那一个插件，图片太大就不显示，其他的照常
    let fits = |f: &File| f.size <= PIC;
    v.retain(|e| e.files.iter().try_fold(0usize, |a, f| a.checked_add(f.size)).is_some_and(|n| n <= BIG));
    for e in &mut v { e.icon = e.icon.take().filter(fits); e.preview = e.preview.take().filter(fits); }
    Some(Index { tag, time, top, kinds, list: v })
}

pub fn sha(b: &[u8]) -> String {
    use windows::Win32::Security::Cryptography::*;
    let mut o = [0u8; 32];
    if unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, b, &mut o) }.is_err() { return String::new(); }
    o.iter().map(|b| format!("{b:02x}")).collect()
}

/// 文件的内容对不对。只是换行写成了 Windows 的样子也算对：内容一样，不必更新
pub fn fits(f: &Path, want: &str) -> bool {
    let Ok(b) = std::fs::read(f) else { return false };
    sha(&b) == want || b.windows(2).any(|w| w == b"\r\n") && {
        let v: Vec<u8> = b.iter().enumerate().filter(|(i, c)| **c != b'\r' || b.get(i + 1) != Some(&b'\n')).map(|x| *x.1).collect();
        sha(&v) == want
    }
}
/// 已装的与清单是否一致
fn check(e: &mut Entry) -> Have {
    if e.pick.is_some() { return catalog::compare(&crate::config::dir(), e); }
    let d = crate::plugin::user_dir().join(&e.id);
    if !d.join("plugin.ini").is_file() { return Have::No; }
    if e.files.iter().all(|f| fits(&d.join(&f.name), &f.sha)) { Have::Same } else { Have::Differs }
}
/// 第几次核对；装好、卸载了插件也加一，还没做完的那次就作废
static TURN: AtomicU32 = AtomicU32::new(0);
/// 在后台重新核对已装的插件，好了重画设置窗口。要把每个文件读一遍，插件多时得一两秒，不能在界面线程上做；
/// 核对时也不占着 SHOP，界面随时要用。商店还没打开过时，先用上次存下的清单，不联网
pub fn scan(ui: isize) {
    static ONE: Mutex<()> = Mutex::new(());
    let n = TURN.fetch_add(1, SeqCst) + 1;
    let _ = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || {
        let _one = ONE.lock().unwrap();
        // 连着点了几下，只做最后一次
        if TURN.load(SeqCst) != n { return; }
        let mut v = SHOP.lock().unwrap().list.clone();
        if v.is_empty() { warm(); return tell(ui, crate::NOTE_PICS); }
        for e in &mut v { e.have = check(e); }
        {
            let mut s = SHOP.lock().unwrap();
            if TURN.load(SeqCst) != n { return; }
            for e in v { if let Some(x) = s.list.iter_mut().find(|x| x.id == e.id && x.version == e.version && x.files == e.files) { (x.have, x.pick, x.touched) = (e.have, e.pick, e.touched); } }
        }
        tell(ui, crate::NOTE_PICS);
    });
}

/// 自己填的加速地址：必须是 https，不含会影响命令行的字符
pub fn custom(s: &str) -> Option<String> {
    let s = s.trim();
    let ok = s.len() > 12 && s.starts_with("https://") && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '/' | '.' | '-' | '_'));
    ok.then(|| format!("{}/", s.trim_end_matches('/')))
}
fn raw(tag: &str, p: &str) -> String { format!("https://raw.githubusercontent.com/{REPO}/{tag}/{p}") }
fn cdn(tag: &str, p: &str) -> String { format!("https://cdn.jsdelivr.net/gh/{REPO}@{tag}/{p}") }
/// 依次尝试的地址：选中的在最前，不通时退回官方源；「自动」最后才用加速站
pub fn urls(src: usize, own: &str, tag: &str, p: &str) -> Vec<String> {
    let (g, j) = (raw(tag, p), cdn(tag, p));
    match src {
        1 => vec![g, j],
        2 => vec![j, g],
        3 | 4 => vec![format!("{}{g}", FAST[src - 3]), j, g],
        5 => custom(own).map(|c| format!("{c}{g}")).into_iter().chain([j, g]).collect(),
        _ => vec![j, g.clone(), format!("{}{g}", FAST[0]), format!("{}{g}", FAST[1])],
    }
}
/// 可以拼在 GitHub 文件地址前面的加速站，选中的在最前；选了 GitHub 就不用。给主程序的更新用
pub fn mirrors(src: usize, own: &str) -> Vec<String> {
    match src {
        1 => vec![],
        3 | 4 => vec![FAST[src - 3].into(), FAST[4 - src].into()],
        5 => custom(own).into_iter().collect(),
        _ => FAST.map(String::from).to_vec(),
    }
}
/// 返回内容和它来自第几个地址
fn fetch(v: &[String], dir: &Path, good: impl Fn(&[u8]) -> bool) -> Result<(Vec<u8>, usize), String> { load(v, dir, 0, good) }
/// size 是文件多大：大的多给些时间，按每秒 32 KB 算；连不上、卡住不动的仍然很快换下一个地址
fn load(v: &[String], dir: &Path, size: usize, good: impl Fn(&[u8]) -> bool) -> Result<(Vec<u8>, usize), String> { grab(v, dir, BIG, 7 + (size >> 15) as u32, "application/vnd.github.raw", good) }
/// max 是大小上限，secs 是每个地址最多用的秒数，kind 是想要的内容类型
pub fn grab(v: &[String], dir: &Path, max: usize, secs: u32, kind: &str, good: impl Fn(&[u8]) -> bool) -> Result<(Vec<u8>, usize), String> {
    let mut bad = false;
    for (i, u) in v.iter().enumerate() {
        // 自检：模拟连不上某些地址
        #[cfg(feature = "shot")]
        if dist::fixtures().is_some() || std::env::var("DESKGLAZE_BLOCK").is_ok_and(|b| u.contains(&b)) { continue; }
        let _ = std::fs::remove_file(dir.join("download"));
        // 只允许 https，跳转后也一样
        let r = crate::plugin::exec(&format!("curl.exe -sfL --proto =https --proto-redir =https --connect-timeout 4 --max-time {secs} --speed-limit 4096 --speed-time 12 --max-filesize {max} -H \"Accept: {kind}\" -o download \"{u}\""), dir, secs + 13, 64);
        if r.is_err() { continue; }
        match std::fs::read(dir.join("download")) { Ok(b) if good(&b) => { let _ = std::fs::remove_file(dir.join("download")); return Ok((b, i)); } _ => bad = true }
    }
    Err(if bad { t!("store.err.sha") } else { t!("store.err.net") }.into())
}

fn tell(ui: isize, what: usize) { unsafe { let _ = PostMessageW(Some(HWND(ui as _)), crate::WM_NOTE, WPARAM(what), LPARAM(0)); } }
fn go(ui: isize, f: impl FnOnce() + Send + 'static) -> bool { std::thread::Builder::new().stack_size(256 * 1024).spawn(move || { f(); tell(ui, crate::NOTE_STORE); }).is_ok() }

/// 图片没下载到，隔多久再试：网络只是断了一下的，不用等到重新打开
const AGAIN: Duration = Duration::from_secs(20);
/// 一张要显示的图片
struct Want { file: File, urls: Vec<String>, src: usize, /** 新目录的，见 dist::take */ own: Option<String> }
/// 等着下载的和正在下载的
struct Line { q: Vec<Want>, now: Vec<String>, running: usize }
static LINE: Mutex<Line> = Mutex::new(Line { q: vec![], now: vec![], running: 0 });

/// 卡片滚动到眼前才调用：排队下载图片。返回是否还在加载（false 表示没有下载到）
pub fn want(s: &Shop, ui: isize, id: &str, f: &File, src: usize, own: &str) -> bool {
    let key = format!("{src}{}", f.sha);
    if s.fail.iter().any(|x| x.0 == key && x.1.elapsed() < AGAIN) { return false; }
    let mut l = LINE.lock().unwrap();
    if l.now.contains(&f.sha) || l.q.iter().any(|w| w.file.sha == f.sha) { return true; }
    let p = s.list.iter().find(|e| e.id == id).and_then(|e| e.pick.as_ref());
    l.q.push(Want { file: f.clone(), urls: p.map_or_else(|| urls(src, own, &s.tag, &format!("plugins/{id}/{}", f.name)), |p| p.links(id, &f.name, src, own)), src, own: p.map(|_| own.into()) });
    // 最多三路同时下载，先好的先显示
    if l.running < 3 {
        let ok = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || loop {
            let part = {
                let mut l = LINE.lock().unwrap();
                // 最后滚到的最先下载
                let n = l.q.len().saturating_sub(2);
                let v = l.q.split_off(n);
                if v.is_empty() { l.running -= 1; return; }
                l.now.extend(v.iter().map(|w| w.file.sha.clone()));
                v
            };
            let mine: Vec<String> = part.iter().map(|w| w.file.sha.clone()).collect();
            pics(part);
            LINE.lock().unwrap().now.retain(|s| !mine.contains(s));
            tell(ui, crate::NOTE_PICS);
        }).is_ok();
        if ok { l.running += 1; }
    }
    true
}
/// 一个 curl 并行下载几张图片，核对后才放进缓存
fn pics(mut left: Vec<Want>) {
    let d = pic_dir();
    let _ = std::fs::create_dir_all(&d);
    let mark = |v: &mut Vec<Want>| v.retain(|w| {
        let ok = std::fs::read(pic(&w.file)).is_ok_and(|b| sha(&b) == w.file.sha);
        if ok { SHOP.lock().unwrap().pics.push(w.file.sha.clone()); }
        !ok
    });
    // 旧缓存里有同一张就不用下载
    if d != old_pics() { for w in &left { let p = pic(&w.file); if let Some(b) = p.file_name().and_then(|n| std::fs::read(old_pics().join(n)).ok()).filter(|b| sha(b) == w.file.sha) { let _ = dist::write(&p, &b); } } }
    mark(&mut left);
    // 新目录的地址里有作者写的内容，不能拼成命令行
    for w in &left { if let Some(own) = &w.own { if let Ok(b) = dist::take(&w.urls, w.file.size, 12, own, |b| b.len() == w.file.size && sha(b) == w.file.sha) { let _ = dist::write(&pic(&w.file), &b); } } }
    mark(&mut left);
    for k in 0..6 {
        let v: Vec<(String, &File)> = left.iter().filter(|w| w.own.is_none()).filter_map(|w| Some((w.urls.get(k)?.clone(), &w.file))).collect();
        if v.is_empty() { break; }
        #[cfg(feature = "shot")]
        if let Ok(b) = std::env::var("DESKGLAZE_BLOCK") { if v.iter().any(|x| x.0.contains(&b)) { std::thread::sleep(Duration::from_millis(400)); continue; } }
        let to: String = v.iter().map(|(u, f)| format!(" -o {}.part \"{u}\"", f.sha)).collect();
        let _ = crate::plugin::exec(&format!("curl.exe -sfL -Z --parallel-max 6 --proto =https --proto-redir =https --connect-timeout 4 --max-time 12 --max-filesize {PIC}{to}"), &d, 20, 96);
        for (_, f) in v {
            let p = d.join(format!("{}.part", f.sha));
            if std::fs::read(&p).is_ok_and(|b| b.len() == f.size && sha(&b) == f.sha) { let _ = std::fs::rename(&p, pic(f)); } else { let _ = std::fs::remove_file(&p); }
        }
        mark(&mut left);
    }
    let mut s = SHOP.lock().unwrap();
    s.fail.retain(|x| x.1.elapsed() < AGAIN);
    s.fail.extend(left.iter().map(|w| (format!("{}{}", w.src, w.file.sha), Instant::now())));
}
/// 删掉清单里已经没有的图片
fn tidy(list: &[Entry]) {
    let keep: Vec<PathBuf> = list.iter().flat_map(|e| [&e.icon, &e.preview]).flatten().map(pic).collect();
    for f in std::fs::read_dir(pic_dir()).into_iter().flatten().flatten() { if f.file_name() != INDEX && !f.path().extension().is_some_and(|e| e == "part") && !keep.contains(&f.path()) { let _ = std::fs::remove_file(f.path()); } }
}

const INDEX: &str = "index.txt";
/// first：只在还没有清单时放上去，不盖掉刚取回来的
fn show(x: &Index, first: bool) {
    let mut list = x.list.clone();
    for e in &mut list { e.have = check(e); }
    let mut s = SHOP.lock().unwrap();
    if first && !s.list.is_empty() { return; }
    (s.tag, s.top, s.kinds, s.list) = (x.tag.clone(), x.top.clone(), x.kinds.clone(), list);
    // 有了签名目录，旧清单就只能看
    s.look = dist::on(Role::Store);
}
fn show_signed(g: &dist::Good<StoreDoc>, first: bool) {
    let root = crate::config::dir();
    let (mut list, banned) = (g.doc.list(crate::lang::code()), g.doc.banned(&root));
    for e in &mut list {
        e.have = check(e);
        // 装着的那个被撤销了：旧一点的也可以换上
        if e.have == Have::Newer && banned.iter().any(|b| b.0 == e.id) { e.have = Have::Differs; }
        if !g.late { catalog::claim(&root, e); }
    }
    let mut s = SHOP.lock().unwrap();
    if first && !s.list.is_empty() { return; }
    (s.tag, s.top, s.kinds, s.list, s.banned, s.look) = (String::new(), g.doc.top(), g.doc.kinds(), list, banned, g.late);
}
fn kept_old() -> Option<Index> { std::fs::read_to_string(old_pics().join(INDEX)).ok().and_then(|t| parse(&t)) }
/// 取签名目录。取不到就继续用上次的
fn refresh_signed(ui: isize, src: usize, own: &str, asked: bool) {
    let kept = dist::cached::<StoreDoc>();
    match &kept { Some(g) => show_signed(g, false), None => if let Some(x) = kept_old() { show(&x, false) } }
    tell(ui, crate::NOTE_STORE);
    let r = dist::latest::<StoreDoc>(src, own, asked);
    if let Ok(g) = &r { show_signed(g, false); }
    let mut s = SHOP.lock().unwrap();
    s.loading = false;
    match r {
        Ok(_) => { s.when = Some(Instant::now()); let list = s.list.clone(); drop(s); tidy(&list); }
        Err(dist::Bad::Net) => s.err = if s.list.is_empty() { t!("store.err.list") } else { t!("store.err.old") }.into(),
        Err(e) => s.err = e.text().into(),
    }
}
/// 插件页也要用分类和还有几个没装
fn warm() {
    if dist::on(Role::Store) { if let Some(g) = dist::cached::<StoreDoc>() { return show_signed(&g, true); } }
    if let Some(x) = kept_old() { show(&x, true); }
}
/// 最新的清单 (内容, 是否可能过时)。都来自 GitHub 或 jsDelivr
fn latest() -> Option<(String, bool)> {
    let d = tmp_dir();
    let _ = std::fs::create_dir_all(&d);
    let text = |b: &[u8]| std::str::from_utf8(b).ok().map(String::from);
    let good = |b: &[u8]| text(b).is_some_and(|t| parse(&t).is_some());
    let get = |u: String| fetch(&[u], &d, good).ok().and_then(|(b, _)| text(&b));
    if let Some(t) = get(raw("main", INDEX)) { return Some((t, false)); }
    // 文件域名不通时，向 github.com 问最新提交号，再从 jsDelivr 取那个提交的内容：固定到提交的地址不会有旧缓存
    let head = |b: &[u8]| { let t = String::from_utf8_lossy(b); let i = t.find(" refs/heads/main")?; let h = t.get(i.checked_sub(40)?..i)?; h.bytes().all(|c| c.is_ascii_hexdigit()).then(|| h.to_string()) };
    let sha = fetch(&[format!("https://github.com/{REPO}.git/info/refs?service=git-upload-pack")], &d, |b| head(b).is_some()).ok().and_then(|(b, _)| head(&b));
    if let Some(t) = sha.and_then(|h| get(cdn(&h, INDEX))) { return Some((t, false)); }
    if let Some(t) = get(format!("https://api.github.com/repos/{REPO}/contents/{INDEX}?ref=main")) { return Some((t, false)); }
    // jsDelivr 对分支有长达 12 小时的缓存，最后才用
    get(cdn("main", INDEX)).map(|t| (t, true))
}

/// 取清单；gap 秒内取过就不再取。force 是主人自己点的刷新
pub fn refresh(ui: isize, force: bool, gap: u64, src: usize, own: &str) {
    {
        let mut s = SHOP.lock().unwrap();
        if s.loading || s.busy.is_some() || !force && s.when.is_some_and(|t| t.elapsed() < Duration::from_secs(gap)) { return; }
        (s.loading, s.err) = (true, String::new());
        s.fail.clear();
    }
    let own = own.to_string();
    let ok = go(ui, move || {
        if dist::on(Role::Store) { return refresh_signed(ui, src, &own, force); }
        // 先显示上次的，再去取新的
        let kept = std::fs::read_to_string(pic_dir().join(INDEX)).ok().and_then(|t| parse(&t));
        if let Some(k) = &kept { show(k, false); tell(ui, crate::NOTE_STORE); }
        let new = latest();
        let (net, late) = match &new { Some((_, late)) => (true, *late), None => (false, false) };
        // 取到的可能是旧缓存：只有更新的才换上
        let best = match (new.and_then(|(t, _)| Some((parse(&t)?, t))), kept) {
            (Some((n, _)), Some(k)) if n.time < k.time => Some(k),
            (Some((n, t)), _) => { let _ = std::fs::create_dir_all(pic_dir()); let _ = std::fs::write(pic_dir().join(INDEX), t); Some(n) }
            (None, k) => k,
        };
        if let Some(x) = &best { show(x, false); }
        {
            let mut s = SHOP.lock().unwrap();
            (s.loading, s.late) = (false, late);
            if net { s.when = Some(Instant::now()); } else { s.err = if best.is_some() { t!("store.err.old") } else { t!("store.err.list") }.into(); }
        }
        if let Some(x) = best.filter(|_| net) { tidy(&x.list); }
    });
    if !ok { SHOP.lock().unwrap().loading = false; }
}

/// 商店里的先后：hot 时按安装次数，否则精选在前；一样的照清单原来的顺序
pub fn sort(v: &mut [&Entry], hot: bool) { if hot { v.sort_by_key(|e| std::cmp::Reverse(e.installs)); } else { v.sort_by_key(|e| e.best.unwrap_or(usize::MAX)); } }
/// 安装次数怎么写：上万的写成 1.2 万 / 12K
pub fn times(n: u64, zh: bool) -> String {
    let (unit, name) = if zh { (10_000, " 万") } else { (1_000, "K") };
    if n < unit { return n.to_string(); }
    let t = n * 10 / unit;
    if t < 1000 && t % 10 > 0 { format!("{}.{}{name}", t / 10, t % 10) } else { format!("{}{name}", t / 10) }
}
/// 第一次装好一个插件：把计数用的小文件下载一次，GitHub 会数下载了几次。不带任何别的内容。
/// 与插件从哪里下载无关；同一台电脑上每个插件只算一次。没连上的先记着（前面加 ?），下次打开插件页再试。id 是刚装好的，空的只补记
pub fn count(id: &str) {
    #[cfg(feature = "shot")]
    if std::env::var("DESKGLAZE_COUNT").is_err() { return; }
    let id = id.to_string();
    let _ = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || {
        static ONE: Mutex<()> = Mutex::new(());
        let _one = ONE.lock().unwrap();
        let f = crate::config::dir().join("store-meta").join("counted.txt");
        let (mut v, new) = tally(&std::fs::read_to_string(&f).unwrap_or_default(), &id);
        if new && dist::write(&f, v.join("\n").as_bytes()).is_err() { return; }
        let d = tmp_dir().join("count");
        let _ = std::fs::create_dir_all(&d);
        for l in &mut v {
            let Some(id) = l.strip_prefix('?').map(String::from) else { continue };
            // 一个连不上，别的也不用试了
            if grab(&[format!("https://github.com/{REPO}/releases/download/installs-v1/{id}.txt")], &d, 4096, 10, "*/*", |b| b == id.as_bytes()).is_err() { break; }
            *l = id;
        }
        let _ = dist::write(&f, v.join("\n").as_bytes());
        let _ = std::fs::remove_dir_all(&d);
    });
}
/// 有没有还没记上的
pub fn owed() -> bool { std::fs::read_to_string(crate::config::dir().join("store-meta").join("counted.txt")).is_ok_and(|s| s.contains('?')) }
/// 记下的插件，和 id 是不是新加进去的
fn tally(s: &str, id: &str) -> (Vec<String>, bool) {
    let mut v: Vec<String> = s.lines().map(str::trim).filter(|l| plain(l.trim_start_matches('?'))).map(String::from).collect();
    let new = plain(id) && !v.iter().any(|l| l.trim_start_matches('?') == id);
    if new { v.push(format!("?{id}")); }
    (v, new)
}

/// 安装或更新一个插件。src 是下载源序号，own 是自定义加速地址；tally：第一次装好后计一次数
pub fn install(ui: isize, id: &str, src: usize, own: &str, tally: bool) {
    let (e, tag) = {
        let mut s = SHOP.lock().unwrap();
        if s.busy.is_some() { return; }
        let Some(e) = s.list.iter().find(|e| e.id == id && !e.too_new()).cloned() else { return };
        if s.look { return; }
        // 有风险的要点两次；第二次点的必须还是同一份
        if catalog::doubt(&e) && s.ask != catalog::key(&e) { s.ask = catalog::key(&e); return; }
        s.ask.clear();
        (s.busy, s.err, s.oops) = (Some(id.into()), String::new(), String::new());
        (e, s.tag.clone())
    };
    let own = own.to_string();
    let mut e = e;
    let first = tally && e.have == Have::No;
    let ok = go(ui, move || {
        let r = if e.pick.is_some() { catalog::install(&e, src, &own) } else { put(&e, |f| load(&urls(src, &own, &tag, &format!("plugins/{}/{}", e.id, f.name)), &tmp_dir(), f.size, |b| b.len() == f.size && sha(b) == f.sha).map(|x| x.0)) };
        if first && r.is_ok() { count(&e.id); }
        let mut s = SHOP.lock().unwrap();
        s.busy = None;
        if let Err(x) = r { s.err = t!("store.err.install", e.name, x); s.oops = s.err.clone(); }
        let h = check(&mut e);
        if h == Have::Same { s.banned.retain(|b| b.0 != e.id); }
        TURN.fetch_add(1, SeqCst);
        if let Some(x) = s.list.iter_mut().find(|x| x.id == e.id) { x.have = h; }
    });
    if !ok { SHOP.lock().unwrap().busy = None; }
}
/// 全部文件齐了才换上；原来的移到 plugins-old
fn put(e: &Entry, get: impl Fn(&File) -> Result<Vec<u8>, String>) -> Result<(), String> {
    let new = tmp_dir().join(&e.id);
    let io = |x: std::io::Error| t!("store.err.write", x);
    let _ = std::fs::remove_dir_all(&new);
    std::fs::create_dir_all(&new).map_err(io)?;
    for f in &e.files { std::fs::write(new.join(&f.name), get(f)?).map_err(io)?; }
    let dst = crate::plugin::user_dir().join(&e.id);
    std::fs::create_dir_all(crate::plugin::user_dir()).map_err(io)?;
    let old = if dst.exists() { Some(aside(&e.id).map_err(io)?) } else { None };
    if let Err(x) = std::fs::rename(&new, &dst) {
        if let Some(o) = old { let _ = std::fs::rename(o, &dst); }
        return Err(io(x));
    }
    Ok(())
}
/// 移到 plugins-old，不直接删除：里面可能有主人自己改过的东西
fn aside(id: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(old_dir())?;
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let to = old_dir().join(format!("{id}-{t}"));
    std::fs::rename(crate::plugin::user_dir().join(id), &to)?;
    Ok(to)
}
pub fn remove(id: &str) -> bool { !id.is_empty() && !id.contains(['/', '\\', ':']) && id != ".." && id != "." && aside(id).is_ok() && {
    catalog::forget(id);
    let mut s = SHOP.lock().unwrap();
    TURN.fetch_add(1, SeqCst);
    s.banned.retain(|b| b.0 != id);
    if let Some(e) = s.list.iter_mut().find(|e| e.id == id) { e.have = Have::No; }
    true
} }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn order_and_times() {
        let one = |id: &str| format!("[{id}]\nfile=plugin.ini|{}|1\n", "a".repeat(64));
        let mut l = parse(&format!("ref=v1\n{}{}{}{}", one("aa"), one("bb"), one("cc"), one("dd"))).unwrap().list;
        (l[1].installs, l[3].installs, l[3].best, l[2].best) = (5, 90, Some(0), Some(1));
        let ids = |hot| { let mut v: Vec<&Entry> = l.iter().collect(); sort(&mut v, hot); v.iter().map(|e| e.id.as_str()).collect::<Vec<_>>().join(" ") };
        assert_eq!((ids(false).as_str(), ids(true).as_str()), ("dd cc aa bb", "dd bb aa cc"));
        assert_eq!([(9999, true), (10_000, true), (12_345, true), (1_234_567, true), (999, false), (1500, false)].map(|(n, zh)| times(n, zh)), ["9999", "1 万", "1.2 万", "123 万", "999", "1.5K"]);
    }
    #[test]
    fn line_endings() {
        let f = std::env::temp_dir().join(format!("deskglaze-eol-{}", std::process::id()));
        let ok = |b: &[u8], want: &[u8]| { std::fs::write(&f, b).unwrap(); fits(&f, &sha(want)) };
        assert!(ok(b"a\r\nb\r\n", b"a\nb\n") && ok(b"a\nb", b"a\nb") && ok(b"a\r\n", b"a\r\n"));
        assert!(!ok(b"a\r\nc", b"a\nb") && !ok(b"a\rb", b"ab") && !ok(b"a\nb", b"a\r\nb"));
        let _ = std::fs::remove_file(&f);
        assert!(!fits(&f, &sha(b"")));
    }
    #[test]
    fn counting() {
        let v = |s: &str, id: &str| { let (v, new) = tally(s, id); (v.join(" "), new) };
        assert_eq!((v("", "aa"), v("aa\n?bb", "aa"), v("aa\n?bb\n", "bb"), v("aa", "")), (("?aa".into(), true), ("aa ?bb".into(), false), ("aa ?bb".into(), false), ("aa".into(), false)));
        assert_eq!(v("a/b\n\n?..", "x\"y"), (String::new(), false));
    }
    #[test]
    fn newer_and_page() {
        let s = format!("ref=v1\n[ab]\nversion=1.2.0\nfile=plugin.ini|{}|1\n", "a".repeat(64));
        let mut e = parse(&s).unwrap().list.remove(0);
        let mut is = |h: Have, mine: &str| { e.have = h; e.newer(mine) };
        assert!(is(Have::Differs, "") && is(Have::Edited, "1.1.9"));
        assert!(is(Have::Edited, "1.2.0") && is(Have::Edited, "") && !is(Have::Edited, "1.3.0") && !is(Have::Same, "1.0.0") && !is(Have::Newer, "1.0.0") && !is(Have::No, ""));
        // 主人改过的：版本号更高才算
        (e.have, e.touched) = (Have::Edited, true);
        assert!(e.newer("1.1.0") && !e.newer("1.2.0") && !e.newer(""));
        e.have = Have::Differs;
        e.old = true;
        assert!(!e.newer("1.0.0"));
        assert_eq!(e.page(), format!("https://github.com/{REPO}/tree/main/plugins/ab"));
    }
    #[test]
    fn find() {
        let h = "a".repeat(64);
        let x = parse(&format!("ref=v\n[todo]\nname=待办清单\ndesc=记事\ntag=效率\nfile=plugin.ini|{h}|5\n[b]\nname=B\ntag=没见过\nfile=plugin.ini|{h}|5\n")).unwrap().list;
        let s = Shop::default();
        let ids = |p: &str, f: &str| x.iter().filter(|e| s.fits(e, p, f)).map(|e| e.id.as_str()).collect::<Vec<_>>();
        assert_eq!((ids("", ""), ids(HAVE, ""), ids("效率", ""), ids("没见过", "")), (vec!["todo", "b"], vec![], vec!["todo"], vec!["b"]));
        assert_eq!((ids("", " TODO 记事 "), ids("", "效率"), ids("", "待办 没有")), (vec!["todo"], vec!["todo"], vec![]));
    }
    #[test]
    fn kinds() {
        let f = format!("file=plugin.ini|{}|5\n", "a".repeat(64));
        // 清单开头列出的分类：先后、译名都听它的
        let x = parse(&format!("ref=v\ntag=游戏\ntag.en=Games\ntag=其他\ntag=系统\ntag.en=PC\n\n[a]\ntag=游戏\n{f}[b]\ntag=新的\n{f}[c]\n{f}")).unwrap();
        let s = Shop { kinds: x.kinds, ..Default::default() };
        let used: Vec<&str> = x.list.iter().map(|e| e.kind.as_str()).collect();
        let v = s.kinds(&used);
        assert_eq!(v.iter().map(|k| k.0.as_str()).collect::<Vec<_>>(), ["游戏", "系统", "音乐", "时间", "效率", "生活", "主题", "新的", "其他"]);
        assert_eq!(v.iter().filter(|k| k.2 > 0).map(|k| (k.0.as_str(), k.2)).collect::<Vec<_>>(), [("游戏", 1), ("新的", 1), ("其他", 1)]);
        assert_eq!((s.label_in("en", "游戏"), s.label_in("en", "系统"), s.label_in("zh", "游戏"), s.label_in("en", "新的")), ("Games".into(), "PC".into(), "游戏".into(), "新的".into()));
        // 旧清单没有列：用自带的先后，插件写的新分类照样有
        let t = Shop { list: x.list.clone(), ..Default::default() };
        assert_eq!((t.kind_of("a", "系统"), t.kind_of("没有", "系统"), t.kind_of("没有", "")), (x.list[0].kind.clone(), "系统".into(), OTHER.into()));
        let v = Shop::default().kinds(&["新的", "音乐"]);
        assert_eq!(v.iter().filter(|k| k.2 > 0).map(|k| k.0.as_str()).collect::<Vec<_>>(), ["音乐", "新的"]);
        assert_eq!((kind(" :have "), kind(""), kind("一二三四五六七八九十一二三四")), ("have".into(), "其他".into(), "一二三四五六七八九十一二".into()));
    }
    #[test]
    fn top() {
        let p = |s: &str| parse(&format!("ref=v\n{s}[a]\nname=甲\ntop=a\nfile=plugin.ini|{}|5\n", "a".repeat(64))).map(|x| x.top);
        // 只认清单开头那一行：插件自己写的不算
        assert_eq!((p("top=a\n"), p("")), (Some("a".into()), Some(String::new())));
    }
    #[test]
    fn meta() {
        let p = |s: &str| parse(&format!("ref=v\n[a]\n{s}file=plugin.ini|{}|5\n", "a".repeat(64))).unwrap().list.remove(0);
        let (a, b) = (p("version=1.2\napi=9999\npermissions=net,run,x\n"), p(""));
        assert_eq!((a.version.as_str(), a.too_new(), a.perms.join(",")), ("1.2", true, "net,run".into()));
        assert!(b.version.is_empty() && !b.too_new() && b.perms.is_empty());
    }
    #[test]
    fn large() {
        let h = "a".repeat(64);
        let v = parse(&format!("ref=v\n[a]\nfile=plugin.ini|{h}|5\nfile=b.png|{h}|15000000\n[b]\nfile=plugin.ini|{h}|5\nfile=b.png|{h}|99000000\n[c]\nicon=icon.png|{h}|99000000\nfile=plugin.ini|{h}|5\n")).unwrap().list;
        assert_eq!(v.iter().map(|e| (e.id.as_str(), e.icon.is_some())).collect::<Vec<_>>(), [("a", false), ("c", false)]);
    }
    #[test]
    fn hostile() {
        let h = "a".repeat(64);
        let one = |id: &str, f: &str| parse(&format!("ref=v1\ntime=7\n[{id}]\nnew=x\nfile={f}|{h}|5\n"));
        assert_eq!(one("ok", "plugin.ini").map(|x| (x.time, x.list[0].files[0].size)), Some((7, 5)));
        assert!(one("..", "plugin.ini").is_none() && one("a/b", "plugin.ini").is_none() && one("ok", "..\\plugin.ini").is_none() && one("ok", "a.ps1").is_none());
        assert!(parse("<html>404</html>").is_none() && parse("").is_none());
        assert!(custom("http://a.example.com").is_none() && custom("https://a.com/\" -o x").is_none() && custom("").is_none());
        assert_eq!(custom(" https://a.example.com/gh ").as_deref(), Some("https://a.example.com/gh/"));
        assert!(!remove("..") && !remove("") && !remove("a/b") && !remove("c:"));
    }
    #[test]
    fn sources() {
        assert_eq!(sha(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        for i in 0..SOURCES.len() { let v = urls(i, "", "v1", "a/plugin.ini"); assert!(v.len() >= 2 && v.iter().all(|u| u.starts_with("https://") && u.ends_with("a/plugin.ini")), "{i}"); }
        assert_eq!(urls(3, "", "v1", "p")[0], format!("https://gh-proxy.com/https://raw.githubusercontent.com/{REPO}/v1/p"));
        assert_eq!(urls(5, "https://x.example.org", "v1", "p")[0], format!("https://x.example.org/https://raw.githubusercontent.com/{REPO}/v1/p"));
    }

    #[test]
    fn languages() {
        let s = &format!("ref=v\n[a]\nname=待办\nname.en=To-do\nname.fr=x\ndesc=记事\ntag=效率\nfile=plugin.ini|{}|5\n", "0".repeat(64));
        let p = |c: &str| { let x = parse_in(c, s).unwrap().list.remove(0); (x.name, x.desc, x.kind) };
        assert_eq!((p("zh"), p("en")), (("待办".into(), "记事".into(), "效率".into()), ("To-do".into(), "记事".into(), "效率".into())));
        // 没见过的分类照原样留着，没写的归到「其他」
        let k = |t: &str| parse(&s.replace("tag=效率", t)).unwrap().list.remove(0).kind;
        assert_eq!((k("tag=主题"), k("tag=没有"), k("tag=")), ("主题".into(), "没有".into(), "其他".into()));
    }
}
