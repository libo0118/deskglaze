//! 签名的商店目录：选哪个版本、从哪里下载、怎么换上、断电后怎么接着来。取得和验签见 dist.rs，界面见 store.rs。
//!
//! 修改时务必保持：
//! - 只装目录里写着的字节：压缩包和每个文件的 SHA-256 都要对
//! - 先记下要做什么再动插件文件夹；原来的只移走，不删除
//! - 收据只说明「这是商店装的」；对不上的都当作主人自己的，不擅自覆盖
use crate::dist::{self, Role};
use crate::plugin;
use crate::store::{self, Entry, File, Have};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

const BIG: usize = 24 << 20;
/// 一个插件解压后总共最多多少；单个文件不另外限制
const TOTAL: usize = 20 << 20;
const PERMS: [&str; 7] = ["net", "run", "window", "media", "layer", "layout", "ipc"];
const CAPS: [&str; 9] = ["js", "run", "external-open", "control", "replaces", "search", "theme", "slot", "icons"];

#[derive(Clone, Debug, Deserialize)]
pub struct StoreDoc { top: Option<String>, /** 精选，按先后 */ #[serde(default)] featured: Vec<String>, /** 安装次数 */ #[serde(default)] installs: BTreeMap<String, u64>, categories: Vec<Category>, pub plugins: Vec<Item>, revoked: Vec<Revoked> }
#[derive(Clone, Debug, Deserialize)]
struct Category { name: String, en: String }
#[derive(Clone, Debug, Deserialize)]
pub struct Item { id: String, category: String, author: String, name: BTreeMap<String, String>, desc: BTreeMap<String, String>, releases: Vec<Release> }
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Release { version: Option<String>, source: Source, api: u32, min_app: Option<String>, permissions: Vec<String>, capabilities: Vec<String>, package: Asset, files: Vec<Asset>, icon: Option<Asset>, preview: Option<Asset> }
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Source { /** 老插件：插件仓库里固定的提交 */ Legacy { repo: String, #[serde(rename = "ref")] at: String }, /** 作者自己仓库的发布 */ GithubRelease { repo: String, tag: String } }
#[derive(Clone, Debug, Deserialize)]
struct Asset { name: String, size: usize, sha256: String }
#[derive(Clone, Debug, Deserialize)]
struct Revoked { id: String, scope: String, sha256: Option<String>, reason: String }

fn hex(s: &str, n: usize) -> bool { s.len() == n && s.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) }
fn named(s: &str) -> bool { (2..=32).contains(&s.len()) && !s.starts_with('-') && s.bytes().all(|c| matches!(c, b'a'..=b'z' | b'0'..=b'9' | b'-')) }
impl Asset {
    fn ok(&self, max: usize) -> bool { store::plain(&self.name) && self.size <= max && hex(&self.sha256, 64) }
    fn file(&self) -> File { File { name: self.name.clone(), sha: self.sha256.clone(), size: self.size } }
}
fn picture(a: &Option<Asset>) -> Option<File> { a.as_ref().filter(|a| a.ok(1 << 20) && [".png", ".jpg"].iter().any(|x| a.name.ends_with(x))).map(Asset::file) }

impl dist::Doc for StoreDoc {
    const ROLE: Role = Role::Store;
    fn check(&self) -> bool {
        let mut ids = HashSet::new();
        !self.plugins.is_empty() && self.plugins.iter().all(|p| named(&p.id) && ids.insert(&p.id))
            && self.revoked.iter().all(|r| named(&r.id) && match r.scope.as_str() { "package" => r.sha256.as_ref().is_some_and(|s| hex(s, 64)), "all" => r.sha256.is_none(), _ => false })
    }
}
impl Release {
    /// 写法有问题的不能装，别的插件不受影响
    fn ok(&self, id: &str) -> bool {
        let from = match &self.source {
            Source::Legacy { repo, at } => repo == store::REPO && hex(at, 40),
            Source::GithubRelease { repo, tag } => repo.split_once('/').is_some_and(|(a, b)| store::plain(a) && store::plain(b)) && self.version.as_ref().is_some_and(|v| *tag == format!("v{v}") && crate::update::ver(v).is_some() && self.package.name == format!("{id}-{v}.zip")),
        };
        let mut names = HashSet::new();
        // 包名里有 40 位的提交号，比普通文件名长
        let pack = self.package.name.strip_suffix(".zip").is_some_and(|n| n.len() <= 120 && n.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.'))) && self.package.size <= BIG && hex(&self.package.sha256, 64);
        from && pack && (1..=20).contains(&self.files.len()) && self.files.iter().try_fold(0usize, |a, f| a.checked_add(f.size)).is_some_and(|n| n <= TOTAL) && self.files.iter().all(|f| f.ok(TOTAL) && names.insert(f.name.to_ascii_lowercase())) && names.contains("plugin.ini")
    }
    /// 这个程序能用
    fn fits(&self) -> bool { !plugin::above(self.api) && self.min_app.as_ref().is_none_or(|v| crate::update::ver(v).is_some_and(|v| v <= crate::update::mine())) && self.permissions.iter().all(|p| PERMS.contains(&p.as_str())) && self.capabilities.iter().all(|p| CAPS.contains(&p.as_str())) }
}

/// 选中的那个版本
#[derive(Clone, Debug, PartialEq)]
pub struct Pick { pub source: Source, pub pack: File, pub caps: Vec<String>, /** 比装着的那个多要的权限和能力 */ pub more: Vec<String> }
impl Pick {
    pub fn repo(&self) -> &str { match &self.source { Source::Legacy { repo, .. } | Source::GithubRelease { repo, .. } => repo } }
    fn mirror(&self, id: &str, name: &str) -> String {
        dist::mirror(Role::Store, &match &self.source { Source::Legacy { at, .. } => format!("legacy-{id}-{at}"), Source::GithubRelease { tag, .. } => format!("p-{id}-{tag}") }, name)
    }
    /// 一个附件依次尝试的地址。自动时国内镜像在前，主人选了别的就放最后。老插件的压缩包只有镜像上有
    pub fn links(&self, id: &str, name: &str, src: usize, own: &str) -> Vec<String> {
        let mut v = match &self.source {
            Source::Legacy { .. } if name == self.pack.name => vec![],
            Source::Legacy { at, .. } => store::urls(src, own, at, &format!("plugins/{id}/{name}")),
            Source::GithubRelease { repo, tag } => {
                let g = format!("https://github.com/{repo}/releases/download/{tag}/{name}");
                let mut v: Vec<String> = store::mirrors(src, own).iter().map(|m| format!("{m}{g}")).collect();
                v.insert(if src >= 3 { 1.min(v.len()) } else { 0 }, g);
                v
            }
        };
        v.insert(if src == 0 { 0 } else { v.len() }, self.mirror(id, name));
        v
    }
}
/// 能运行别的程序，等于什么都能做
pub fn risky(e: &Entry) -> bool { e.run || e.perms.iter().any(|p| p == "run") || e.pick.as_ref().is_some_and(|p| p.caps.iter().any(|c| c == "external-open")) }
/// 主人确认的是哪一份：插件、包、权限有一样变了就要重新确认
pub fn key(e: &Entry) -> String { format!("{} {} {:?} {:?} {:?}", e.id, e.pick.as_ref().map_or("", |p| &p.pack.sha), e.perms, e.pick.as_ref().map(|p| &p.caps), e.have) }
/// 点了安装还要再确认一次：会运行程序、多要了权限、会盖掉主人改过的
pub fn doubt(e: &Entry) -> bool { e.pick.as_ref().is_some_and(|p| risky(e) || e.have == Have::Edited || !p.more.is_empty()) }

impl StoreDoc {
    fn bad(&self, id: &str, pack: &str) -> Option<&Revoked> { self.revoked.iter().find(|r| r.id == id && r.sha256.as_ref().is_none_or(|s| s == pack)) }
    /// 变成商店里的一条条
    pub fn list(&self, code: &str) -> Vec<Entry> {
        self.plugins.iter().filter_map(|p| {
            let good = |r: &&Release| r.ok(&p.id) && self.bad(&p.id, &r.package.sha256).is_none();
            // 照发布时排的先后，第一个能用的；都不能用就列出最新的，说明要更新程序
            let r = p.releases.iter().filter(good).find(|r| r.fits()).or_else(|| p.releases.iter().find(good))?;
            let say = |m: &BTreeMap<String, String>, n: usize| m.get(code).or(m.get("zh")).map(|s| s.chars().filter(|c| !c.is_control()).take(n).collect()).unwrap_or_else(|| p.id.clone());
            Some(Entry {
                id: p.id.clone(), name: say(&p.name, 24), desc: say(&p.desc, 100), by: p.author.chars().take(24).collect(), kind: store::kind(&p.category),
                run: r.capabilities.iter().any(|c| c == "run"), version: plugin::ver(r.version.as_deref().unwrap_or("")), api: r.api, old: !r.fits(),
                best: self.featured.iter().position(|x| *x == p.id), installs: self.installs.get(&p.id).copied().unwrap_or(0), touched: false, perms: plugin::perms(&r.permissions.join(",")), files: r.files.iter().map(Asset::file).collect(), icon: picture(&r.icon), preview: picture(&r.preview), have: Have::No,
                pick: Some(Pick { source: r.source.clone(), pack: r.package.file(), caps: r.capabilities.clone(), more: vec![] }),
            })
        }).collect()
    }
    pub fn top(&self) -> String { self.top.clone().unwrap_or_default() }
    pub fn kinds(&self) -> Vec<store::Kind> { self.categories.iter().map(|c| store::Kind::new(&c.name, &c.en)).collect() }
    /// 装着的里面被撤销的 (插件, 原因)。要有收据、文件也对得上，不冤枉主人自己写的同名插件
    pub fn banned(&self, root: &Path) -> Vec<(String, String)> {
        self.revoked.iter().filter_map(|r| {
            let x = receipt(root, &r.id)?;
            (r.sha256.as_ref().is_none_or(|s| *s == x.package) && x.intact(root)).then(|| (r.id.clone(), r.reason.chars().filter(|c| !c.is_control()).collect()))
        }).collect()
    }
    /// 目录里还有没有这一份，没有被撤销
    fn offers(&self, e: &Entry, p: &Pick) -> bool { self.bad(&e.id, &p.pack.sha).is_none() && self.plugins.iter().any(|x| x.id == e.id && x.releases.iter().any(|r| r.package.sha256 == p.pack.sha)) }
}

// ---------- 收据 ----------

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Receipt { id: String, version: String, repo: String, package: String, files: BTreeMap<String, String>, permissions: Vec<String>, capabilities: Vec<String>, /** 换下来的那个在 plugins-old 里的名字 */ backup: Option<String>, at: u64 }
fn meta(root: &Path) -> PathBuf { root.join("store-meta") }
fn slip(root: &Path, id: &str) -> PathBuf { meta(root).join("installed").join(format!("{id}.json")) }
fn home(root: &Path, id: &str) -> PathBuf { root.join("plugins").join(id) }
fn receipt(root: &Path, id: &str) -> Option<Receipt> { serde_json::from_slice::<Receipt>(&std::fs::read(slip(root, id)).ok()?).ok().filter(|r| r.id == id && r.files.keys().all(|n| store::plain(n))) }
/// 卸载后收据也不要了
pub fn forget(id: &str) { let _ = std::fs::remove_file(slip(&crate::config::dir(), id)); }
impl Receipt {
    fn new(e: &Entry, p: &Pick, backup: Option<String>) -> Receipt {
        Receipt { id: e.id.clone(), version: e.version.clone(), repo: p.repo().into(), package: p.pack.sha.clone(), files: e.files.iter().map(|f| (f.name.clone(), f.sha.clone())).collect(), permissions: e.perms.clone(), capabilities: p.caps.clone(), backup, at: dist::now() }
    }
    /// 装好以后没有动过
    fn intact(&self, root: &Path) -> bool { let d = home(root, &self.id); self.files.iter().all(|(n, s)| store::fits(&d.join(n), s)) }
}
/// 装着的与选中的版本是什么关系；同时算出多要了哪些权限
pub fn compare(root: &Path, e: &mut Entry) -> Have {
    let d = home(root, &e.id);
    e.touched = false;
    if let Some(p) = &mut e.pick { p.more.clear(); }
    if !d.join("plugin.ini").is_file() { return Have::No; }
    if e.files.iter().all(|f| store::fits(&d.join(&f.name), &f.sha)) { return Have::Same; }
    let slip = receipt(root, &e.id);
    // 有收据却对不上：装好以后主人改过。没有收据的多半是有收据以前装的旧版，说不准
    let known = slip.is_some();
    let Some(r) = slip.filter(|r| r.intact(root)) else { e.touched = known; return Have::Edited };
    if let Some(p) = &mut e.pick { p.more = e.perms.iter().filter(|x| !r.permissions.contains(x)).chain(p.caps.iter().filter(|x| *x != "js" && !r.capabilities.contains(x))).cloned().collect(); }
    let v = crate::update::ver;
    // 目录退回到旧版本时不跟着降级；被撤销的由调用者放行
    if v(&r.version).is_some_and(|a| v(&e.version).is_some_and(|b| a > b)) { return Have::Newer; }
    // 多出来的文件可能是主人放的，换之前要问
    if std::fs::read_dir(&d).into_iter().flatten().flatten().any(|f| !r.files.contains_key(&*f.file_name().to_string_lossy())) { Have::Edited } else { Have::Differs }
}
/// 以前装的、与目录一字不差：补一张收据，以后更新时就认得
pub fn claim(root: &Path, e: &Entry) {
    if let Some(p) = e.pick.as_ref().filter(|p| e.have == Have::Same && receipt(root, &e.id).is_none_or(|r| r.package != p.pack.sha)) { let _ = save(root, &Receipt::new(e, p, None)); }
}
fn save(root: &Path, r: &Receipt) -> std::io::Result<()> { dist::write(&slip(root, &r.id), &serde_json::to_vec_pretty(r)?) }

// ---------- 安装 ----------

/// 下载并换上。原来有的移到 plugins-old
pub fn install(e: &Entry, src: usize, own: &str) -> Result<(), String> {
    let p = e.pick.as_ref().ok_or(t!("store.err.stale"))?;
    // 界面上的可能是很久以前的：以重新验过签的为准
    let g = dist::cached::<StoreDoc>().filter(|g| !g.late).ok_or(dist::Bad::Late.text())?;
    if !g.doc.offers(e, p) { return Err(t!("store.err.stale").into()); }
    let files = fetch(e, p, src, own)?;
    if !honest(e, p, &files) { return Err(t!("store.err.sha").into()); }
    place(&crate::config::dir(), Receipt::new(e, p, None), &files)
}
type Files = Vec<(String, Vec<u8>)>;
fn fetch(e: &Entry, p: &Pick, src: usize, own: &str) -> Result<Files, String> {
    let secs = |n: usize| 7 + (n >> 15) as u32;
    let whole = || {
        let f = &p.pack;
        let b = dist::take(&p.links(&e.id, &f.name, src, own), f.size, secs(f.size), own, |b| b.len() == f.size && store::sha(b) == f.sha)?;
        open(&b, &e.files).ok_or_else(|| t!("store.err.sha").to_string())
    };
    // 老插件在官方仓库里是散着的，一个个取，凑齐了和压缩包里的一样
    let loose = || e.files.iter().map(|f| Ok((f.name.clone(), dist::take(&store::urls(src, own, match &p.source { Source::Legacy { at, .. } => at, _ => "" }, &format!("plugins/{}/{}", e.id, f.name)), f.size, secs(f.size), own, |b| b.len() == f.size && store::sha(b) == f.sha)?))).collect::<Result<Files, String>>();
    match p.source { Source::Legacy { .. } if src == 0 => whole().or_else(|_| loose()), Source::Legacy { .. } => loose().or_else(|_| whole()), _ => whole() }
}
/// 解开压缩包：没有文件夹，和清单里列的一一对应
fn open(z: &[u8], want: &[File]) -> Option<Files> {
    let v = crate::update::members(z, TOTAL)?;
    (v.len() == want.len() && want.iter().all(|f| v.iter().filter(|x| x.0 == f.name).count() == 1 && v.iter().any(|x| x.0 == f.name && x.1.len() == f.size && store::sha(&x.1) == f.sha))).then_some(v)
}
/// plugin.ini 要的不能比目录里写的多
fn honest(e: &Entry, p: &Pick, files: &Files) -> bool {
    let Some(s) = files.iter().find(|f| f.0 == "plugin.ini").and_then(|f| std::str::from_utf8(&f.1).ok()) else { return false };
    s.trim_start_matches('\u{feff}').lines().filter(|l| !l.starts_with('#')).filter_map(|l| l.split_once('=')).all(|(k, v)| {
        let (k, v) = (k.trim().split('.').next().unwrap_or(""), v.trim());
        let has = |c: &str| v.is_empty() || p.caps.iter().any(|x| x == c);
        match k { "api" => v.parse::<u32>().is_ok_and(|n| n <= e.api), "permissions" => plugin::perms(v).iter().all(|x| e.perms.contains(x)), "run" => has("run"), "js" => has("js"), _ => true }
    })
}

/// 正在换的插件：换到哪一步断的，看文件夹就知道
#[derive(Serialize, Deserialize)]
struct Job { stage: String, receipt: Receipt }
fn jobs(root: &Path) -> PathBuf { meta(root).join("jobs") }
/// 指向别处的文件夹（联接、符号链接），往里写会跑到外面去
fn linked(p: &Path) -> bool { use std::os::windows::fs::MetadataExt; std::fs::symlink_metadata(p).is_ok_and(|m| m.file_attributes() & 0x400 != 0) }
/// 插件的脚本可能正在运行，占着文件夹：等它一会儿
fn mv(a: &Path, b: &Path) -> std::io::Result<()> {
    for _ in 0..20 { if std::fs::rename(a, b).is_ok() { return Ok(()); } std::thread::sleep(Duration::from_millis(if cfg!(test) { 5 } else { 250 })); }
    std::fs::rename(a, b)
}
fn place(root: &Path, mut r: Receipt, files: &Files) -> Result<(), String> {
    use std::io::Write;
    let io = |x: std::io::Error| t!("store.err.write", x);
    let (dst, tmp) = (home(root, &r.id), root.join("plugins-tmp"));
    if linked(&dst) || linked(&tmp) { return Err(t!("store.err.link").into()); }
    let nano = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let name = format!("{}-{nano}", r.id);
    let (stage, old) = (tmp.join(&name), root.join("plugins-old").join(&name));
    let put = || {
        std::fs::create_dir_all(&stage)?;
        for (n, b) in files { let mut f = std::fs::File::create(stage.join(n))?; f.write_all(b)?; f.sync_all()?; }
        for d in ["plugins", "plugins-old"] { std::fs::create_dir_all(root.join(d))?; }
        Ok(())
    };
    let clean = |x| { let _ = std::fs::remove_dir_all(&stage); io(x) };
    put().map_err(clean)?;
    let had = dst.exists();
    r.backup = had.then(|| name.clone());
    let job = jobs(root).join(format!("{}.json", r.id));
    dist::write(&job, &serde_json::to_vec(&Job { stage: name, receipt: r.clone() }).map_err(|e| e.to_string())?).map_err(clean)?;
    let done = (|| {
        if had { mv(&dst, &old)?; }
        if let Err(x) = mv(&stage, &dst) { if had { mv(&old, &dst)?; } return Err(x); }
        Ok(())
    })();
    // 连换回去都没成的，留着记录，下次启动时再接着恢复
    if let Err(x) = done {
        if had && !dst.exists() { return Err(io(x)); }
        let _ = std::fs::remove_file(&job);
        return Err(clean(x));
    }
    // 收据没写成的也留着记录，下次启动时补上
    save(root, &r).map_err(io)?;
    let _ = std::fs::remove_file(&job);
    Ok(())
}
/// 上次换到一半就断了的：换好了的补上收据，没换好的放回原来的。要在扫描插件之前
pub fn recover(root: &Path) {
    for f in std::fs::read_dir(jobs(root)).into_iter().flatten().flatten() {
        let j = std::fs::read(f.path()).ok().and_then(|b| serde_json::from_slice::<Job>(&b).ok()).filter(|j| store::plain(&j.receipt.id) && Path::new(&j.stage).components().count() == 1 && j.stage.starts_with(&j.receipt.id) && j.receipt.backup.as_ref().is_none_or(|b| *b == j.stage));
        if let Some(Job { stage, receipt: r }) = j {
            let (dst, tmp, old) = (home(root, &r.id), root.join("plugins-tmp").join(&stage), root.join("plugins-old").join(&stage));
            if dst.exists() && !tmp.exists() && r.intact(root) { let _ = save(root, &r); } else if !dst.exists() && r.backup.is_some() && old.exists() && mv(&old, &dst).is_err() { continue; }
            let _ = std::fs::remove_dir_all(tmp);
            crate::config::log(&format!("接着处理上次没装完的插件 {}", r.id));
        }
        let _ = std::fs::remove_file(f.path());
    }
}

// ---------- 恢复上一版 ----------

/// 换回更新前的那个；第一次装的就移走。现在这个也移到 plugins-old，什么都不删
fn back(root: &Path, id: &str) -> Result<(), String> {
    let r = receipt(root, id).ok_or(t!("restore.none"))?;
    let (dst, old) = (home(root, id), root.join("plugins-old"));
    let from = r.backup.as_ref().filter(|b| store::plain(b)).map(|b| old.join(b));
    if from.as_ref().is_some_and(|f| !f.exists()) { return Err(t!("restore.lost").into()); }
    let io = |x: std::io::Error| t!("store.err.write", x);
    let aside = old.join(format!("{id}-back-{}", dist::now()));
    if dst.exists() { mv(&dst, &aside).map_err(io)?; }
    if let Some(f) = from { if let Err(x) = mv(&f, &dst) { let _ = mv(&aside, &dst); return Err(io(x)); } }
    std::fs::remove_file(slip(root, id)).map_err(io)
}
/// --restore-plugin 插件：不联网，先列出会改动哪些文件，主人确认了才做
pub fn restore(id: Option<&str>) {
    use windows::core::{w, HSTRING};
    use windows::Win32::UI::WindowsAndMessaging::*;
    let root = crate::config::dir();
    let say = |s: &str, k| unsafe { MessageBoxW(None, &HSTRING::from(s.replace('\u{3000}', "\n\n")), w!("DeskGlaze"), k) };
    let Some(r) = id.filter(|i| named(i)).and_then(|i| receipt(&root, i)) else {
        let v: Vec<String> = std::fs::read_dir(meta(&root).join("installed")).into_iter().flatten().flatten().filter_map(|f| f.path().file_stem().map(|s| s.to_string_lossy().into_owned())).collect();
        say(&t!("restore.which", if v.is_empty() { t!("restore.nothing").to_string() } else { v.join("\n") }), MB_OK);
        return;
    };
    let now = files_in(&home(&root, &r.id));
    let was = r.backup.as_ref().map(|b| files_in(&root.join("plugins-old").join(b))).unwrap_or_default();
    let mut v: Vec<String> = now.iter().filter(|(n, s)| was.get(*n) != Some(s)).map(|(n, _)| format!("{} {n}", if was.contains_key(n) { "*" } else { "-" })).chain(was.keys().filter(|n| !now.contains_key(*n)).map(|n| format!("+ {n}"))).collect();
    if v.len() > 20 { v.truncate(20); v.push("…".into()); }
    if say(&(if r.backup.is_some() { t!("restore.ask", r.id, v.join("\n")) } else { t!("restore.drop", r.id, v.join("\n")) }), MB_OKCANCEL | MB_DEFBUTTON2 | MB_ICONQUESTION) != IDOK { return; }
    match back(&root, &r.id) { Ok(()) => say(t!("restore.done"), MB_OK), Err(e) => say(&e, MB_ICONWARNING) };
}
fn files_in(d: &Path) -> BTreeMap<String, String> { std::fs::read_dir(d).into_iter().flatten().flatten().map(|f| (f.file_name().to_string_lossy().into_owned(), std::fs::read(f.path()).map(|b| store::sha(&b)).unwrap_or_default())).collect() }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dist::Doc;
    use serde_json::{json, Value};

    fn doc(f: impl Fn(&mut Value)) -> StoreDoc { let mut v = crate::dist::tests::vectors()["store"]["payload"].clone(); f(&mut v); serde_json::from_value(v).unwrap() }
    fn room(n: &str) -> PathBuf { let d = std::env::temp_dir().join(format!("deskglaze-catalog-{n}-{}", std::process::id())); let _ = std::fs::remove_dir_all(&d); std::fs::create_dir_all(&d).unwrap(); d }
    fn file(n: &str, s: &str) -> (String, Vec<u8>) { (n.into(), s.as_bytes().to_vec()) }
    /// 一个作者发布的插件
    fn entry(ver: &str, files: &Files) -> Entry {
        let h = "c".repeat(40);
        let d = doc(|v| {
            let mut r = v["plugins"][0]["releases"][0].clone();
            r["version"] = json!(ver);
            r["source"] = json!({ "type": "github-release", "repo": "a/b", "repositoryId": 1, "ownerId": 1, "tag": format!("v{ver}"), "commit": h });
            r["package"] = json!({ "name": format!("js-clock-{ver}.zip"), "size": 9, "sha256": store::sha(ver.as_bytes()) });
            r["files"] = files.iter().map(|(n, b)| json!({ "name": n, "size": b.len(), "sha256": store::sha(b) })).collect();
            v["plugins"][0]["releases"] = json!([r]);
        });
        d.list("zh").remove(0)
    }
    fn put(root: &Path, e: &Entry, f: &Files) -> Result<(), String> { place(root, Receipt::new(e, e.pick.as_ref().unwrap(), None), f) }
    fn have(root: &Path, e: &mut Entry) -> Have { e.have = compare(root, e); e.have }
    fn body(root: &Path, n: &str) -> String { std::fs::read_to_string(home(root, "js-clock").join(n)).unwrap_or_default() }
    fn olds(root: &Path) -> usize { std::fs::read_dir(root.join("plugins-old")).map(|d| d.count()).unwrap_or(0) }

    #[test]
    fn listing() {
        let e = doc(|_| {}).list("en").remove(0);
        assert_eq!((e.id.as_str(), e.name.as_str(), e.kind.as_str(), e.version.as_str(), e.too_new(), e.run), ("js-clock", "Focus clock", "效率", "1.0.0", false, false));
        assert_eq!((e.files.len(), e.icon.is_some(), e.pick.as_ref().unwrap().repo()), (2, true, "perfree/deskglaze-plugins"));
        assert_eq!(doc(|_| {}).list("fr")[0].name, "番茄时钟");
        // 精选和安装次数是后加的，没有也照常
        assert_eq!((e.best, e.installs), (None, 0));
        let e = doc(|v| { v["featured"] = json!(["x", "js-clock"]); v["installs"] = json!({ "js-clock": 42 }); }).list("zh").remove(0);
        assert_eq!((e.best, e.installs), (Some(1), 42));
    }
    #[test]
    fn choosing() {
        let with = |f: &dyn Fn(&mut Value)| doc(|v| { let mut r = v["plugins"][0]["releases"][0].clone(); r["package"]["sha256"] = json!("b".repeat(64)); f(&mut r); let old = v["plugins"][0]["releases"][0].clone(); v["plugins"][0]["releases"] = json!([r, old]); });
        let picked = |d: &StoreDoc| d.list("zh").first().map(|e| (e.pick.as_ref().unwrap().pack.sha.starts_with("bbb"), e.too_new()));
        assert_eq!(picked(&with(&|_| {})), Some((true, false)));
        // 新版本这个程序用不了：退到能用的那个；认不得的权限、能力也一样
        assert_eq!(picked(&with(&|r| r["api"] = json!(99))), Some((false, false)));
        assert_eq!(picked(&with(&|r| r["minApp"] = json!("99.0.0"))), Some((false, false)));
        assert_eq!(picked(&with(&|r| r["permissions"] = json!(["root"]))), Some((false, false)));
        assert_eq!(picked(&with(&|r| r["capabilities"] = json!(["fly"]))), Some((false, false)));
        // 单个文件不限大小，只看总共多少
        let sized = |n: usize| picked(&with(&|r| r["files"][0]["size"] = json!(n)));
        assert_eq!((sized(15 << 20), sized(TOTAL + 1), sized(usize::MAX)), (Some((true, false)), Some((false, false)), Some((false, false))));
        // 写法不对的版本
        for (k, x) in [("files", json!([])), ("package", json!({ "name": "../x.zip", "size": 1, "sha256": "b".repeat(64) }))] { assert_eq!(picked(&with(&|r| r[k] = x.clone())), Some((false, false)), "{k}"); }
        for n in ["..\\x.js", "a/b.js", "", "PLUGIN.INI"] { assert_eq!(picked(&with(&|r| r["files"][0]["name"] = json!(n))), Some((false, false)), "{n}"); }
        assert_eq!(picked(&with(&|r| r["source"] = json!({ "type": "github-release", "repo": "a/b", "tag": "v9.9.9" }))), Some((false, false)));
        // 只有太新的：列出来，但装不了
        assert_eq!(picked(&doc(|v| v["plugins"][0]["releases"][0]["minApp"] = json!("99.0.0"))), Some((false, true)));
    }
    #[test]
    fn revoking() {
        let ban = |scope: &str, sha: Value| doc(|v| v["revoked"] = json!([{ "id": "js-clock", "scope": scope, "sha256": sha, "reason": "有问题" }]));
        let pack = doc(|_| {}).list("zh")[0].pick.clone().unwrap().pack.sha;
        assert!(ban("package", json!(pack)).list("zh").is_empty() && ban("all", Value::Null).list("zh").is_empty());
        assert_eq!(ban("package", json!("d".repeat(64))).list("zh").len(), 1);
        // 撤销写错、插件重复的，整份不要
        assert!(ban("all", Value::Null).check() && !ban("all", json!(pack)).check() && !ban("package", Value::Null).check() && !ban("some", Value::Null).check());
        assert!(!doc(|v| { let p = v["plugins"][0].clone(); v["plugins"] = json!([p, p]); }).check() && !doc(|v| v["plugins"] = json!([])).check());
        let e = doc(|_| {}).list("zh").remove(0);
        assert!(doc(|_| {}).offers(&e, e.pick.as_ref().unwrap()) && !ban("all", Value::Null).offers(&e, e.pick.as_ref().unwrap()));
    }
    #[test]
    fn banned_needs_a_receipt() {
        let (root, f) = (room("banned"), vec![file("plugin.ini", "name=a")]);
        let e = entry("1.0.0", &f);
        let d = doc(|v| v["revoked"] = json!([{ "id": "js-clock", "scope": "all", "sha256": null, "reason": "x" }]));
        std::fs::create_dir_all(home(&root, "js-clock")).unwrap();
        std::fs::write(home(&root, "js-clock").join("plugin.ini"), "name=a").unwrap();
        assert!(d.banned(&root).is_empty(), "自己写的同名插件");
        put(&root, &e, &f).unwrap();
        assert_eq!(d.banned(&root).len(), 1);
        std::fs::write(home(&root, "js-clock").join("plugin.ini"), "name=b").unwrap();
        assert!(d.banned(&root).is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn sources_order() {
        let e = entry("1.0.0", &vec![file("plugin.ini", "a")]);
        let p = e.pick.unwrap();
        let g = "https://github.com/a/b/releases/download/v1.0.0/x.zip";
        let v = p.links("js-clock", "x.zip", 0, "");
        assert!(v[0].ends_with("/-/releases/download/p-js-clock-v1.0.0/x.zip") && v[1] == g, "{v:?}");
        let v = p.links("js-clock", "x.zip", 1, "");
        assert!(v.len() == 2 && v[0] == g, "选了 GitHub 不经加速站");
        assert!(p.links("js-clock", "x.zip", 3, "")[0].starts_with("https://gh-proxy.com/https://github.com/"));
        // 老插件的压缩包只有镜像上有，图片两边都有
        let p = doc(|_| {}).list("zh").remove(0).pick.unwrap();
        assert_eq!((p.links("js-clock", &p.pack.name, 1, "").len(), p.links("js-clock", "icon.png", 1, "").len()), (1, 3));
    }
    #[test]
    fn install_update_restore() {
        let root = room("flow");
        let (a, b) = (vec![file("plugin.ini", "name=a"), file("main.js", "1")], vec![file("plugin.ini", "name=a"), file("main.js", "2")]);
        let (mut e1, mut e2) = (entry("1.0.0", &a), entry("1.1.0", &b));
        assert_eq!(have(&root, &mut e1), Have::No);
        put(&root, &e1, &a).unwrap();
        assert_eq!((have(&root, &mut e1), have(&root, &mut e2), olds(&root)), (Have::Same, Have::Differs, 0));
        put(&root, &e2, &b).unwrap();
        // 目录退回旧版本时不降级
        assert_eq!((have(&root, &mut e2), have(&root, &mut e1), body(&root, "main.js"), olds(&root)), (Have::Same, Have::Newer, "2".into(), 1));
        assert!(std::fs::read_dir(jobs(&root)).unwrap().next().is_none() && std::fs::read_dir(root.join("plugins-tmp")).unwrap().next().is_none());
        // 主人改过的、多放了文件的要先问
        std::fs::write(home(&root, "js-clock").join("mine.txt"), "x").unwrap();
        let mut e3 = entry("1.2.0", &a);
        assert_eq!(have(&root, &mut e3), Have::Edited);
        assert!(doubt(&e3));
        put(&root, &e3, &a).unwrap();
        // 换回来，主人的文件还在
        back(&root, "js-clock").unwrap();
        assert_eq!((body(&root, "main.js"), body(&root, "mine.txt")), ("2".into(), "x".into()));
        assert!(back(&root, "js-clock").is_err() && have(&root, &mut e3) == Have::Edited);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn claiming() {
        let (root, a) = (room("claim"), vec![file("plugin.ini", "name=a")]);
        let mut e = entry("1.0.0", &a);
        std::fs::create_dir_all(home(&root, "js-clock")).unwrap();
        std::fs::write(home(&root, "js-clock").join("plugin.ini"), "name=a").unwrap();
        have(&root, &mut e);
        claim(&root, &e);
        assert_eq!(have(&root, &mut entry("1.1.0", &vec![file("plugin.ini", "name=b")])), Have::Differs);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn more_permissions_ask_again() {
        let (root, a, b) = (room("perms"), vec![file("plugin.ini", "a")], vec![file("plugin.ini", "b")]);
        put(&root, &entry("1.0.0", &a), &a).unwrap();
        let mut e = entry("1.1.0", &b);
        have(&root, &mut e);
        assert!(!doubt(&e));
        let was = key(&e);
        e.perms.push("net".into());
        have(&root, &mut e);
        assert!(doubt(&e) && e.pick.as_ref().unwrap().more == ["net"] && key(&e) != was);
        std::fs::remove_dir_all(root).unwrap();
    }
    /// 在每一步停电，重新启动后不是旧的就是新的
    #[test]
    fn power_cut() {
        let (a, b) = (vec![file("plugin.ini", "a")], vec![file("plugin.ini", "b")]);
        for (step, want) in [(0, "a"), (1, "a"), (2, "b")] {
            let root = room(&format!("cut{step}"));
            put(&root, &entry("1.0.0", &a), &a).unwrap();
            let e = entry("1.1.0", &b);
            let (n, dst) = ("js-clock-1".to_string(), home(&root, "js-clock"));
            let (stage, old) = (root.join("plugins-tmp").join(&n), root.join("plugins-old").join(&n));
            std::fs::create_dir_all(&stage).unwrap();
            std::fs::write(stage.join("plugin.ini"), "b").unwrap();
            let r = Receipt::new(&e, e.pick.as_ref().unwrap(), Some(n.clone()));
            dist::write(&jobs(&root).join("js-clock.json"), &serde_json::to_vec(&Job { stage: n, receipt: r }).unwrap()).unwrap();
            if step > 0 { std::fs::rename(&dst, &old).unwrap(); }
            if step > 1 { std::fs::rename(&stage, &dst).unwrap(); }
            recover(&root);
            recover(&root);
            assert_eq!(body(&root, "plugin.ini"), want, "{step}");
            assert_eq!(receipt(&root, "js-clock").unwrap().version, if want == "b" { "1.1.0" } else { "1.0.0" });
            assert!(!stage.exists() && std::fs::read_dir(jobs(&root)).unwrap().next().is_none());
            std::fs::remove_dir_all(root).unwrap();
        }
        // 记录本身坏了、或者指到别处：不照做
        let root = room("cut-bad");
        put(&root, &entry("1.0.0", &a), &a).unwrap();
        for s in ["{", r#"{"stage":"js-clock/../../x","receipt":{"id":"js-clock","version":"","repo":"","package":"","files":{},"permissions":[],"capabilities":[],"backup":null,"at":0}}"#] {
            dist::write(&jobs(&root).join("js-clock.json"), s.as_bytes()).unwrap();
            recover(&root);
            assert_eq!(body(&root, "plugin.ini"), "a");
        }
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn busy_folder_changes_nothing() {
        use std::os::windows::fs::OpenOptionsExt;
        let (root, a, b) = (room("busy"), vec![file("plugin.ini", "a")], vec![file("plugin.ini", "b")]);
        put(&root, &entry("1.0.0", &a), &a).unwrap();
        let hold = std::fs::OpenOptions::new().read(true).share_mode(1).open(home(&root, "js-clock").join("plugin.ini")).unwrap();
        assert!(put(&root, &entry("1.1.0", &b), &b).is_err());
        drop(hold);
        assert_eq!((body(&root, "plugin.ini"), receipt(&root, "js-clock").unwrap().version, olds(&root)), ("a".into(), "1.0.0".into(), 0));
        assert!(std::fs::read_dir(jobs(&root)).unwrap().next().is_none());
        put(&root, &entry("1.1.0", &b), &b).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn package_matches_the_list() {
        let f = vec![file("main.js", "1"), file("plugin.ini", "name=a")];
        let e = entry("1.0.0", &f);
        let zip = |v: &Files| crate::update::stored(&v.iter().map(|(n, b)| (n.as_str(), &b[..])).collect::<Vec<_>>());
        assert_eq!(open(&zip(&f), &e.files).map(|v| v.len()), Some(2));
        for v in [vec![f[0].clone()], vec![f[0].clone(), f[1].clone(), file("x.js", "")], vec![f[0].clone(), f[0].clone()], vec![f[0].clone(), file("plugin.ini", "name=b")], vec![f[0].clone(), file("a/plugin.ini", "name=a")]] { assert!(open(&zip(&v), &e.files).is_none()); }
    }
    #[test]
    fn ini_is_honest() {
        let ok = |s: &str| { let f = vec![file("plugin.ini", s)]; let mut e = entry("1.0.0", &f); e.api = 4; honest(&e, e.pick.as_ref().unwrap(), &f) };
        assert!(ok("name=a\napi=4\njs=main.js\n") && ok("run=\n"));
        for s in ["api=5", "permissions=net", "run=x.ps1", "run.en=x.ps1", "permissions.zh = run", "api=x"] { assert!(!ok(s), "{s}"); }
    }
}
