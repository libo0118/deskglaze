//! 签名清单：主程序更新和插件商店共用的取得、验签、缓存。协议见插件仓库的 docs/protocol.md。
//!
//! 修改时务必保持：
//! - 先对原始字节验签，再解析；公钥只来自编译进来的 release.conf
//! - 见过的最大序号单独记着，更小的一律不要；验签不过就是不能用，不会退回到不验签的装法
//! - 从哪里下载不影响信不信：大小和 SHA-256 都以清单为准
use serde::de::DeserializeOwned;
use serde::Deserialize;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, OnceLock};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Role { App, Store }
struct Rule { name: &'static str, schema: u32, max: usize, days: u64, repo: &'static str, file: &'static str, dir: &'static str }
impl Role {
    fn rule(self) -> Rule {
        match self {
            Role::App => Rule { name: "app", schema: 1, max: 256 << 10, days: 90, repo: "perfree/deskglaze", file: "app-v1.json", dir: "update-meta" },
            Role::Store => Rule { name: "store", schema: 2, max: 8 << 20, days: 14, repo: "perfree/deskglaze-plugins", file: "index-v2.json", dir: "store-meta" },
        }
    }
    /// 本地存清单和序号的地方，与旧缓存分开
    pub fn dir(self) -> PathBuf { crate::config::dir().join(self.rule().dir) }
}
/// 清单的内层数据
pub trait Doc: DeserializeOwned + Clone + Send + 'static {
    const ROLE: Role;
    /// 签名对了，内容也要讲得通
    fn check(&self) -> bool;
}

// ---------- 配置 ----------

type Keys = Vec<(String, [u8; 32])>;
#[derive(Default)]
struct Conf { app_cnb: String, store_cnb: String, app: Keys, store: Keys }
fn bytes(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 || !s.bytes().all(|c| c.is_ascii_hexdigit()) { return None; }
    let mut o = [0; 32];
    for (i, b) in o.iter_mut().enumerate() { *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?; }
    Some(o)
}
/// 有一行写错就整个不要
fn read_conf(s: &str) -> Option<Conf> {
    let mut c = Conf::default();
    for (k, v) in s.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(|l| l.split_once('=').unwrap_or((l, ""))) {
        let path = || (v.is_empty() || v.contains('/') && v.split('/').all(crate::store::plain)).then(|| v.to_string());
        let key = || { let (id, h) = v.split_once(':')?; kid(id).then_some(())?; Some((id.to_string(), bytes(h)?)) };
        match k { "app_cnb" => c.app_cnb = path()?, "store_cnb" => c.store_cnb = path()?, "app_key" => c.app.push(key()?), "store_key" => c.store.push(key()?), _ => return None }
    }
    Some(c)
}
fn conf() -> &'static Conf {
    static C: OnceLock<Conf> = OnceLock::new();
    C.get_or_init(|| {
        #[cfg(feature = "shot")]
        if let Some(s) = fixtures().and_then(|d| std::fs::read_to_string(d.join("release.conf")).ok()) { return read_conf(&s).expect("测试配置"); }
        read_conf(include_str!("../release.conf")).unwrap_or_default()
    })
}
fn cnb(r: Role) -> &'static str { match r { Role::App => &conf().app_cnb, Role::Store => &conf().store_cnb } }
fn keys(r: Role) -> &'static Keys { match r { Role::App => &conf().app, Role::Store => &conf().store } }
/// 配好了才走签名清单，否则一切照旧
pub fn on(r: Role) -> bool { !cnb(r).is_empty() && !keys(r).is_empty() }
/// CNB 上的发布页，给人看的
pub fn page(r: Role) -> String { format!("https://cnb.cool/{}/-/releases", cnb(r)) }
/// CNB 上某个发布附件的地址
pub fn mirror(r: Role, tag: &str, name: &str) -> String { format!("https://cnb.cool/{}/-/releases/download/{tag}/{name}", cnb(r)) }

/// 自检：固定的来源和时间，目录里没有的一律当作连不上，绝不联网
#[cfg(feature = "shot")]
pub fn fixtures() -> Option<PathBuf> { std::env::var_os("DESKGLAZE_TEST_FIXTURES").map(PathBuf::from) }
pub fn now() -> u64 {
    #[cfg(feature = "shot")]
    if let Some(d) = fixtures() { return std::fs::read_to_string(d.join("now")).ok().and_then(|s| s.trim().parse().ok()).expect("测试时间"); }
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

// ---------- 验签 ----------

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Bad { /** 连不上 */ Net, /** 格式、签名、内容不对 */ Sign, /** 本机时间不对 */ Clock, /** 过期了 */ Late, /** 比见过的旧 */ Old, /** 同一个序号，内容不同 */ Clash }
impl Bad {
    pub fn text(self) -> &'static str { match self { Bad::Net | Bad::Old => t!("dist.err.net"), Bad::Sign => t!("dist.err.sign"), Bad::Clock => t!("dist.err.clock"), Bad::Late => t!("dist.err.late"), Bad::Clash => t!("dist.err.clash") } }
}
#[derive(Clone, Debug)]
pub struct Good<T> { pub doc: T, pub serial: u64, pub sha: String, /** 过期了：只能看，不能据此安装 */ pub late: bool }
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Outer { kid: String, payload: String, signature: String }
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Head { kind: String, schema: u32, channel: String, serial: u64, issued_at: u64, expires_at: u64 }
/// 见过的最大序号和它的内容摘要
type Mark = Option<(u64, String)>;

fn kid(s: &str) -> bool { (1..=32).contains(&s.len()) && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') }
/// 标准 Base64，必须带填充，不许有多余的字符
fn base64(s: &str) -> Option<Vec<u8>> {
    let n = s.len() / 4;
    if s.len() % 4 != 0 { return None; }
    let mut o = Vec::with_capacity(n * 3);
    for (i, c) in s.as_bytes().chunks_exact(4).enumerate() {
        let pad = c.iter().rev().take_while(|b| **b == b'=').count();
        if pad > 2 || pad > 0 && i + 1 != n { return None; }
        let mut v = 0u32;
        for b in &c[..4 - pad] { v = v << 6 | match b { b'A'..=b'Z' => b - b'A', b'a'..=b'z' => b - b'a' + 26, b'0'..=b'9' => b - b'0' + 52, b'+' => 62, b'/' => 63, _ => return None } as u32; }
        v <<= 6 * pad;
        // 填充掉的位必须是 0，否则同一份内容有几种写法
        if v & ((1 << (8 * pad)) - 1) != 0 { return None; }
        o.extend_from_slice(&v.to_be_bytes()[1..4 - pad]);
    }
    Some(o)
}

/// 验签并核对。过期的也返回（late），由调用者决定能不能用
fn open<T: Doc>(keys: &Keys, raw: &[u8], now: u64, seen: &Mark) -> Result<Good<T>, Bad> {
    let r = T::ROLE.rule();
    if raw.len() > r.max { return Err(Bad::Sign); }
    let o: Outer = serde_json::from_slice(raw).map_err(|_| Bad::Sign)?;
    let key = keys.iter().find(|k| kid(&o.kid) && k.0 == o.kid).and_then(|k| ed25519_dalek::VerifyingKey::from_bytes(&k.1).ok()).ok_or(Bad::Sign)?;
    let (body, sig) = (base64(&o.payload).ok_or(Bad::Sign)?, base64(&o.signature).and_then(|s| <[u8; 64]>::try_from(s).ok()).ok_or(Bad::Sign)?);
    let mut m = format!("DeskGlaze/1\n{}\n{}\n", r.name, o.kid).into_bytes();
    m.extend_from_slice(&body);
    key.verify_strict(&m, &ed25519_dalek::Signature::from_bytes(&sig)).map_err(|_| Bad::Sign)?;
    let h: Head = serde_json::from_slice(&body).map_err(|_| Bad::Sign)?;
    if h.kind != r.name || h.schema != r.schema || h.channel != "stable" || !(1..1 << 53).contains(&h.serial) { return Err(Bad::Sign); }
    if h.expires_at <= h.issued_at || h.expires_at - h.issued_at > r.days * 86400 { return Err(Bad::Sign); }
    if h.issued_at > now + 600 { return Err(Bad::Clock); }
    let doc: T = serde_json::from_slice(&body).map_err(|_| Bad::Sign)?;
    if !doc.check() { return Err(Bad::Sign); }
    let sha = crate::store::sha(&body);
    if let Some((n, s)) = seen { if h.serial < *n { return Err(Bad::Old); } if h.serial == *n && *s != sha { return Err(Bad::Clash); } }
    Ok(Good { doc, serial: h.serial, sha, late: h.expires_at <= now })
}

// ---------- 本地缓存 ----------

const KEPT: &str = "manifest.json";
const MARK: &str = "mark.txt";
/// 先写好再换上，中途断电也不会留下半个文件
pub fn write(p: &Path, b: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(d) = p.parent() { std::fs::create_dir_all(d)?; }
    let t = p.with_file_name(format!("{}.{}.tmp", p.file_name().unwrap_or_default().to_string_lossy(), unique()));
    let r = std::fs::File::create(&t).and_then(|mut f| { f.write_all(b)?; f.sync_all() }).and_then(|_| std::fs::rename(&t, p));
    if r.is_err() { let _ = std::fs::remove_file(&t); }
    r
}
fn unique() -> String {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    format!("{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
}
fn seen(d: &Path) -> Mark { let s = std::fs::read_to_string(d.join(MARK)).ok()?; let (n, h) = s.trim().split_once(' ')?; Some((n.parse().ok()?, h.into())) }
fn cached_in<T: Doc>(d: &Path, keys: &Keys, now: u64) -> Option<Good<T>> { open(keys, &std::fs::read(d.join(KEPT)).ok()?, now, &seen(d)).ok() }
/// 上次取得的清单，重新验过签
pub fn cached<T: Doc>() -> Option<Good<T>> { cached_in(&T::ROLE.dir(), keys(T::ROLE), now()) }
fn keep<T>(d: &Path, raw: &[u8], g: &Good<T>) -> std::io::Result<()> {
    write(&d.join(KEPT), raw)?;
    // 序号另外记：清单损坏或被删也不会接受更旧的
    write(&d.join(MARK), format!("{} {}\n", g.serial, g.sha).as_bytes())
}
/// 第一次用新格式之前留一份配置，只留一次
fn backup(d: &Path) {
    if std::fs::read_dir(d).into_iter().flatten().flatten().any(|f| f.file_name().to_string_lossy().starts_with("config-")) { return; }
    let Ok(b) = std::fs::read(crate::config::dir().join("config.ini")) else { return };
    let p = d.join(format!("config-{}-{}-{}.ini", env!("CARGO_PKG_VERSION"), now(), &crate::store::sha(&b)[..16]));
    if write(&p, &b).is_ok() && !std::fs::read(&p).is_ok_and(|x| x == b) { let _ = std::fs::remove_file(&p); }
}

// ---------- 从哪里取 ----------

/// 清单依次尝试的地址 (名字, 地址)。src 是主人选的下载源，自动时国内镜像在前
fn places(r: Role, src: usize, own: &str) -> Vec<(&'static str, String)> {
    let u = r.rule();
    let (repo, f) = (u.repo, u.file);
    let raw = format!("https://raw.githubusercontent.com/{repo}/dist-v1/{f}");
    let c = ("cnb", mirror(r, "channel-v1", f));
    let g = [("raw", raw.clone()), ("api", format!("https://api.github.com/repos/{repo}/contents/{f}?ref=dist-v1"))];
    let j = ("jsdelivr", format!("https://cdn.jsdelivr.net/gh/{repo}@dist-v1/{f}"));
    let m = crate::store::mirrors(src, own).into_iter().map(|m| ("proxy", format!("{m}{raw}")));
    match src {
        1 => g.into_iter().chain([c, j]).collect(),
        2 => std::iter::once(j).chain(g).chain([c]).collect(),
        3..=5 => m.chain(g).chain([c, j]).collect(),
        _ => std::iter::once(c).chain(g).chain([j]).chain(m).collect(),
    }
}
pub type Get = Arc<dyn Fn(&str, usize) -> Option<Vec<u8>> + Send + Sync>;

/// 依次问各个地址。前一个 1.5 秒还没回就同时问下一个；both：多问一个，取序号大的。整轮最多 20 秒
fn ask<T: Doc>(d: &Path, keys: &Keys, now: u64, places: Vec<(&'static str, String)>, both: bool, get: Get) -> Result<Good<T>, Bad> {
    let (tx, rx) = mpsc::channel();
    let (t, mut line, mut busy, mut best, mut why, mut good) = (Instant::now(), places.into_iter(), 0, None::<(Good<T>, Vec<u8>, &str)>, Bad::Net, 0);
    let (mark, mut stale) = (seen(d), false);
    let mut start = |busy: &mut usize| if let Some((who, url)) = line.next() {
        let (tx, get) = (tx.clone(), get.clone());
        if std::thread::Builder::new().stack_size(256 * 1024).spawn(move || { let _ = tx.send((who, get(&url, T::ROLE.rule().max))); }).is_ok() { *busy += 1; }
        true
    } else { false };
    start(&mut busy);
    if both { start(&mut busy); }
    let mut more = true;
    while busy > 0 && t.elapsed() < Duration::from_secs(20) {
        let Ok((who, raw)) = rx.recv_timeout(if more { Duration::from_millis(1500) } else { Duration::from_secs(20).saturating_sub(t.elapsed()) }) else {
            if !more { break; }
            more = start(&mut busy);
            continue;
        };
        busy -= 1;
        let r = raw.ok_or(Bad::Net).and_then(|b| open::<T>(keys, &b, now, &mark).and_then(|g| if g.late { Err(Bad::Late) } else { Ok((g, b)) }));
        match r {
            Ok((g, b)) => {
                good += 1;
                match &best { Some((o, ..)) if o.serial == g.serial && o.sha != g.sha => { crate::config::log("两个来源的清单序号相同、内容不同，都不采用"); return Err(Bad::Clash); } Some((o, ..)) if o.serial >= g.serial => {} _ => best = Some((g, b, who)) }
                if !both || good >= 2 { break; }
            }
            Err(e) => {
                if e != Bad::Net { crate::config::log(&format!("{} 清单来自 {who} 的不能用: {e:?}", T::ROLE.rule().name)); }
                stale |= e == Bad::Old;
                // 说最有用的那个原因：连不上的最不重要
                if why == Bad::Net { why = e; }
            }
        }
        if best.is_none() || busy == 0 && both { more = start(&mut busy); }
    }
    if let Some((g, b, who)) = best {
        if mark.as_ref().is_none_or(|m| m.0 < g.serial) || !d.join(KEPT).exists() { if let Err(e) = keep(d, &b, &g) { crate::config::log(&format!("清单存不下来: {e}")); } }
        let _ = write(&d.join("from.txt"), who.as_bytes());
        return Ok(g);
    }
    // 连得上的来源都比见过的旧：是它们还没同步，手头这份就是最新的
    if stale && why != Bad::Clash { if let Some(g) = cached_in::<T>(d, keys, now).filter(|g| !g.late) { return Ok(g); } }
    Err(why)
}

/// 取最新的清单。asked：主人自己点的，多问一个来源；自动时每天多问一次，免得某个来源一直停在旧版
pub fn latest<T: Doc>(src: usize, own: &str, asked: bool) -> Result<Good<T>, Bad> {
    let (d, now) = (T::ROLE.dir(), now());
    let _ = std::fs::create_dir_all(&d);
    backup(&d);
    let mut v = places(T::ROLE, src, own);
    // 自动时从上次成功的来源开始
    if src == 0 { if let Some(i) = std::fs::read_to_string(d.join("from.txt")).ok().and_then(|f| v.iter().position(|p| p.0 == f.trim())) { v[..=i].rotate_right(1); } }
    let probe = d.join("probe.txt");
    let due = std::fs::read_to_string(&probe).ok().and_then(|s| s.trim().parse::<u64>().ok()).is_none_or(|t| now.abs_diff(t) > 86400);
    // 选了 GitHub 的前两个地址是同一家，没有对照的意义，换成镜像
    if (asked || due) && v.len() > 2 { if let Some(i) = v.iter().position(|p| (p.0 == "cnb") != (v[0].0 == "cnb")) { v[1..=i].rotate_right(1); } }
    let own = own.to_string();
    let r = ask::<T>(&d, keys(T::ROLE), now, v, asked || due, Arc::new(move |u, max| pull(u, max, 8, "application/vnd.github.raw", &own).ok()));
    if r.is_ok() && (asked || due) { let _ = write(&probe, now.to_string().as_bytes()); }
    r
}

// ---------- 下载 ----------

fn host(u: &str) -> Option<&str> { let s = u.strip_prefix("https://")?; let h = &s[..s.find(['/', '?', '#']).unwrap_or(s.len())]; (!h.is_empty() && h.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))).then_some(h) }
/// 只和认得的主机打交道，每一跳都查；自己填的加速地址算认得
fn known(u: &str, own: &str) -> bool {
    const HOSTS: [&str; 9] = ["cnb.cool", "asset.cnb.cool", "github.com", "api.github.com", "raw.githubusercontent.com", "objects.githubusercontent.com", "release-assets.githubusercontent.com", "cdn.jsdelivr.net", "fastly.jsdelivr.net"];
    host(u).is_some_and(|h| HOSTS.contains(&h) || crate::store::mirrors(0, "").iter().filter_map(|m| host(m)).any(|m| m == h) || crate::store::custom(own).as_deref().and_then(host) == Some(h))
}
/// 响应头里最后一段的状态码和跳转地址（经代理时前面还有一段）
fn head(s: &str) -> Option<(u16, Option<String>)> {
    let mut o = None;
    for l in s.lines() {
        if l.starts_with("HTTP/") { o = Some((l.split_whitespace().nth(1)?.parse().ok()?, None)); } else if let (Some((k, v)), Some(o)) = (l.split_once(':'), &mut o) { if k.eq_ignore_ascii_case("location") { o.1 = Some(v.trim().to_string()); } }
    }
    o
}
/// 取一个地址。参数逐个传给系统自带的 curl，不经过命令行拼接；临时文件各用各的
pub fn pull(url: &str, max: usize, secs: u32, kind: &str, own: &str) -> Result<Vec<u8>, String> {
    #[cfg(feature = "shot")]
    if let Some(d) = fixtures() {
        let p = d.join(url.trim_start_matches("https://").split('?').next().unwrap_or_default());
        return std::fs::read(p).ok().filter(|b| b.len() <= max).ok_or_else(|| "测试数据里没有".into());
    }
    let d = crate::config::dir().join("net-tmp");
    std::fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    let n = unique();
    let (out, hdr) = (d.join(format!("{n}.bin")), d.join(format!("{n}.txt")));
    let (mut u, t) = (url.to_string(), Instant::now());
    let r = (|| {
        for _ in 0..5 {
            if !known(&u, own) { return Err(format!("不认得的主机 {}", host(&u).unwrap_or("?"))); }
            let left = (secs as u64).checked_sub(t.elapsed().as_secs()).filter(|s| *s > 0).ok_or("超时")?;
            for f in [&out, &hdr] { let _ = std::fs::remove_file(f); }
            let sys = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into())).join("System32\\curl.exe");
            let ok = std::process::Command::new(sys).args(["-q", "-g", "-s", "--proto", "=https", "--connect-timeout", "3", "--speed-limit", "4096", "--speed-time", "12", "--max-time", &left.to_string(), "--max-filesize", &max.to_string(), "-H", &format!("Accept: {kind}"), "-D"])
                .arg(&hdr).arg("-o").arg(&out).arg("--").arg(&u).creation_flags(0x0800_0000)
                .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().map_err(|e| e.to_string())?;
            let (code, to) = std::fs::read_to_string(&hdr).ok().and_then(|s| head(&s)).ok_or_else(|| format!("连不上（{}）", ok.code().unwrap_or(-1)))?;
            match (code, to) {
                (200, _) if !ok.success() => return Err(format!("没有下载完（{}）", ok.code().unwrap_or(-1))),
                (200, _) => return if std::fs::metadata(&out).is_ok_and(|m| m.len() <= max as u64) { std::fs::read(&out).map_err(|e| e.to_string()) } else { Err("太大".into()) },
                (301 | 302 | 303 | 307 | 308, Some(x)) => u = if x.starts_with('/') && !x.starts_with("//") { format!("https://{}{x}", host(&u).unwrap_or_default()) } else { x },
                _ => return Err(format!("返回 {code}")),
            }
        }
        Err("跳转太多".to_string())
    })();
    for f in [&out, &hdr] { let _ = std::fs::remove_file(f); }
    // 只记主机：路径和参数里可能有临时凭据
    if let Err(e) = &r { crate::config::log(&format!("下载 {} 失败: {e}，{} ms", host(url).unwrap_or("?"), t.elapsed().as_millis())); }
    r
}
/// 依次从各处下载，核对通过才算数
pub fn take(v: &[String], max: usize, secs: u32, own: &str, good: impl Fn(&[u8]) -> bool) -> Result<Vec<u8>, String> {
    let mut bad = false;
    for u in v { if let Ok(b) = pull(u, max, secs, "application/octet-stream", own) { if good(&b) { return Ok(b); } bad = true; } }
    Err(if bad { t!("store.err.sha") } else { t!("store.err.net") }.into())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::catalog::StoreDoc;
    use crate::update::AppDoc;
    use serde_json::{json, Value};

    /// 与插件仓库 tests/vectors.json 相同的一份
    pub fn vectors() -> Value { serde_json::from_str(include_str!("../tests/fixtures/vectors.json")).unwrap() }
    fn b64(b: &[u8]) -> String {
        const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        b.chunks(3).flat_map(|c| { let n = c.iter().fold(0u32, |n, x| n << 8 | *x as u32) << (8 * (3 - c.len())); (0..4).map(move |i| if i <= c.len() { A[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' }) }).collect()
    }
    /// serde_json 按字母排键，签的是原来的先后，所以样本里直接截取原文
    fn sample(r: &str) -> (Keys, Vec<u8>, Vec<u8>) {
        let v = vectors();
        let s = include_str!("../tests/fixtures/vectors.json");
        let at = s.find(&format!("\"{r}\": {{")).unwrap();
        let from = at + s[at..].find("\"payload\": ").unwrap() + 11;
        let mut body = String::new();
        let (mut deep, mut text, mut esc) = (0, false, false);
        for c in s[from..].chars() {
            if text || !c.is_whitespace() { body.push(c); }
            if text { if esc { esc = false } else if c == '\\' { esc = true } else if c == '"' { text = false } continue; }
            match c { '"' => text = true, '{' | '[' => deep += 1, '}' | ']' => { deep -= 1; if deep == 0 { break; } } _ => {} }
        }
        assert_eq!(crate::store::sha(body.as_bytes()), v[r]["payload_sha256"].as_str().unwrap());
        let keys = vec![(v[r]["kid"].as_str().unwrap().to_string(), bytes(v[r]["public_key_hex"].as_str().unwrap()).unwrap())];
        let raw = json!({ "kid": v[r]["kid"], "payload": b64(body.as_bytes()), "signature": v[r]["signature"] }).to_string().into_bytes();
        (keys, raw, body.into_bytes())
    }
    const NOW: u64 = 1798264900;
    fn seal(role: Role, k: &ed25519_dalek::SigningKey, body: &str) -> Vec<u8> {
        use ed25519_dalek::Signer;
        let s = k.sign(format!("DeskGlaze/1\n{}\nt\n{body}", role.rule().name).as_bytes());
        json!({ "kid": "t", "payload": b64(body.as_bytes()), "signature": b64(&s.to_bytes()) }).to_string().into_bytes()
    }
    fn mine() -> (Keys, ed25519_dalek::SigningKey) { let k = ed25519_dalek::SigningKey::from_bytes(&[7; 32]); (vec![("t".into(), k.verifying_key().to_bytes())], k) }
    /// 改过序号、时间的主程序清单
    fn app(f: impl Fn(&mut Value)) -> Vec<u8> { let mut v = vectors()["app"]["payload"].clone(); f(&mut v); seal(Role::App, &mine().1, &v.to_string()) }
    fn room(n: &str) -> PathBuf { let d = std::env::temp_dir().join(format!("deskglaze-dist-{n}-{}", unique())); std::fs::create_dir_all(&d).unwrap(); d }

    #[test]
    fn shared_vectors() {
        let ((ak, a, _), (sk, s, _)) = (sample("app"), sample("store"));
        assert_eq!(open::<AppDoc>(&ak, &a, NOW, &None).unwrap().serial, 1);
        let g = open::<StoreDoc>(&sk, &s, NOW, &None).unwrap();
        assert!(!g.late && g.doc.plugins.len() == 1);
        // 换角色、换编号、换公钥
        assert_eq!(open::<StoreDoc>(&ak, &a, NOW, &None).unwrap_err(), Bad::Sign);
        assert_eq!(open::<AppDoc>(&sk, &a, NOW, &None).unwrap_err(), Bad::Sign);
        assert_eq!(open::<AppDoc>(&vec![(ak[0].0.clone(), sk[0].1)], &a, NOW, &None).unwrap_err(), Bad::Sign);
        let t = String::from_utf8(a).unwrap();
        assert_eq!(open::<AppDoc>(&vec![("x".into(), ak[0].1)], t.replace("test-app", "x").as_bytes(), NOW, &None).unwrap_err(), Bad::Sign);
        assert_eq!(open::<AppDoc>(&ak, t.replace("{\"kid\"", "{\"a\":1,\"kid\"").as_bytes(), NOW, &None).unwrap_err(), Bad::Sign);
        // 正式程序不认测试用的密钥
        assert!(conf().app.iter().chain(&conf().store).all(|k| !k.0.starts_with("test") && k.1 != ak[0].1 && k.1 != sk[0].1));
    }
    #[test]
    fn any_byte_counts() {
        let (k, raw, body) = sample("app");
        let v: Value = serde_json::from_slice(&raw).unwrap();
        for i in (0..body.len()).step_by(7) {
            let mut b = body.clone();
            b[i] ^= 1;
            let x = json!({ "kid": v["kid"], "payload": b64(&b), "signature": v["signature"] }).to_string();
            assert_eq!(open::<AppDoc>(&k, x.as_bytes(), NOW, &None).unwrap_err(), Bad::Sign, "{i}");
        }
        for s in ["", "<html>", "{}", "[]"] { assert_eq!(open::<AppDoc>(&k, s.as_bytes(), NOW, &None).unwrap_err(), Bad::Sign); }
        assert_eq!(open::<AppDoc>(&k, &vec![b' '; (256 << 10) + 1], NOW, &None).unwrap_err(), Bad::Sign);
    }
    #[test]
    fn times_and_serials() {
        let k = mine().0;
        let go = |f: &dyn Fn(&mut Value), m: &Mark| open::<AppDoc>(&k, &app(f), NOW, m).map(|g| (g.serial, g.late));
        assert_eq!(go(&|_| {}, &None), Ok((1, false)));
        assert_eq!(go(&|v| { v["issuedAt"] = json!(NOW + 601); v["expiresAt"] = json!(NOW + 900); }, &None), Err(Bad::Clock));
        assert_eq!(go(&|v| { v["issuedAt"] = json!(NOW - 100); v["expiresAt"] = json!(NOW); }, &None), Ok((1, true)));
        assert_eq!(go(&|v| v["expiresAt"] = json!(1798264800u64 + 91 * 86400), &None), Err(Bad::Sign));
        for (key, x) in [("serial", json!(0)), ("serial", json!(1.5)), ("serial", json!(1u64 << 53)), ("kind", json!("store")), ("schema", json!(2)), ("channel", json!("beta"))] { assert_eq!(go(&|v| v[key] = x.clone(), &None), Err(Bad::Sign), "{key}"); }
        assert_eq!(go(&|_| {}, &Some((2, "x".into()))), Err(Bad::Old));
        assert_eq!(go(&|_| {}, &Some((1, "x".into()))), Err(Bad::Clash));
        assert_eq!(go(&|v| v["serial"] = json!(3), &Some((2, "x".into()))), Ok((3, false)));
        // 重复的字段：不同的程序可能取到不同的值
        let twice = vectors()["app"]["payload"].to_string().replacen('{', "{\"version\":\"9.9.9\",", 1);
        assert_eq!(open::<AppDoc>(&k, &seal(Role::App, &mine().1, &twice), NOW, &None).unwrap_err(), Bad::Sign);
    }
    #[test]
    fn base64_is_strict() {
        assert_eq!((base64("aGk="), base64("aGkh"), base64(""), base64("aA==")), (Some(b"hi".to_vec()), Some(b"hi!".to_vec()), Some(vec![]), Some(b"h".to_vec())));
        for s in ["aGk", "aGk=\n", "a===", "aGl=", "aB==", "aG=k", "aGk=aGk=", "aG-_"] { assert_eq!(base64(s), None, "{s}"); }
    }
    #[test]
    fn configuration() {
        let h = "ab".repeat(32);
        let c = read_conf(&format!("# x\napp_cnb=org/a\nstore_cnb=org/sub/b\napp_key=app-01:{h}\napp_key=app-02:{h}\n")).unwrap();
        assert_eq!((c.app.len(), c.app_cnb.as_str(), c.store.len()), (2, "org/a", 0));
        for s in ["app_cnb=x", "app_cnb=a/../b", "app_cnb=a/b c", "app_key=a:12", "what=1"] { assert!(read_conf(s).is_none(), "{s}"); }
        assert!(read_conf(include_str!("../release.conf")).is_some(), "release.conf 写错了");
    }

    type Said = Vec<(&'static str, Option<Vec<u8>>, u64)>;
    /// 各来源依次给出的内容和要等的毫秒数；返回结果和问了哪几个
    fn round(d: &Path, both: bool, v: Said) -> (Result<u64, Bad>, Vec<String>) {
        let hits = Arc::new(std::sync::Mutex::new(vec![]));
        let (h, p) = (hits.clone(), v.iter().map(|x| (x.0, x.0.to_string())).collect());
        let r = ask::<AppDoc>(d, &mine().0, NOW, p, both, Arc::new(move |u, _| { h.lock().unwrap().push(u.to_string()); let x = v.iter().find(|x| x.0 == u).unwrap(); std::thread::sleep(Duration::from_millis(x.2)); x.1.clone() }));
        let h = hits.lock().unwrap().clone();
        (r.map(|g| g.serial), h)
    }
    fn nth(n: u64) -> Option<Vec<u8>> { Some(app(|v| v["serial"] = json!(n))) }
    #[test]
    fn sources_take_turns() {
        let d = room("turns");
        // 好的来源在前：不碰后面的
        assert_eq!(round(&d, false, vec![("a", nth(5), 0), ("b", nth(6), 0)]), (Ok(5), vec!["a".into()]));
        assert_eq!(seen(&d).unwrap().0, 5);
        // 验证码页面、错签、连不上都换下一个
        assert_eq!(round(&d, false, vec![("a", Some(b"<html>".to_vec()), 0), ("b", None, 0), ("c", nth(6), 0)]).0, Ok(6));
        // 没同步的来源不算故障：问别的，都旧就用手头的
        assert_eq!(round(&d, false, vec![("a", nth(3), 0), ("b", nth(7), 0)]).0, Ok(7));
        assert_eq!(round(&d, false, vec![("a", nth(3), 0), ("b", None, 0)]).0, Ok(7));
        assert_eq!(seen(&d).unwrap().0, 7);
        // 对照两个来源，取新的
        assert_eq!(round(&d, true, vec![("a", nth(8), 0), ("b", nth(9), 50)]).0, Ok(9));
        // 全都不行：说清楚是连不上还是验不过，手头的不动
        assert_eq!(round(&d, false, vec![("a", None, 0)]).0, Err(Bad::Net));
        assert_eq!(round(&d, false, vec![("a", None, 0), ("b", Some(b"x".to_vec()), 0)]).0, Err(Bad::Sign));
        let g = cached_in::<AppDoc>(&d, &mine().0, NOW).unwrap();
        assert_eq!(g.serial, 9);
        std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn same_serial_must_match() {
        let d = room("clash");
        let other = || Some(app(|v| { v["serial"] = json!(5); v["notes"] = json!(["别的"]); }));
        assert_eq!(round(&d, true, vec![("a", nth(5), 0), ("b", other(), 30)]).0, Err(Bad::Clash));
        assert_eq!(round(&d, false, vec![("a", nth(5), 0)]).0, Ok(5));
        assert_eq!(round(&d, false, vec![("a", other(), 0)]).0, Err(Bad::Clash));
        std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn slow_source_does_not_block() {
        let d = room("slow");
        let t = Instant::now();
        assert_eq!(round(&d, false, vec![("a", nth(5), 6000), ("b", nth(6), 0)]).0, Ok(6));
        assert!(t.elapsed() < Duration::from_secs(4));
        std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn broken_cache_keeps_the_mark() {
        let d = room("broken");
        round(&d, false, vec![("a", nth(5), 0)]).0.unwrap();
        std::fs::write(d.join(KEPT), "{").unwrap();
        assert!(cached_in::<AppDoc>(&d, &mine().0, NOW).is_none());
        assert_eq!(round(&d, false, vec![("a", nth(4), 0)]).0, Err(Bad::Old));
        // 同一份重新取回来就好了
        std::fs::remove_file(d.join(KEPT)).unwrap();
        assert_eq!(round(&d, false, vec![("a", nth(5), 0)]).0, Ok(5));
        assert!(cached_in::<AppDoc>(&d, &mine().0, NOW).is_some());
        // 过期的还能看
        assert!(cached_in::<AppDoc>(&d, &mine().0, NOW + 90 * 86400).unwrap().late);
        std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn hosts_and_headers() {
        for u in ["https://cnb.cool/a", "https://asset.cnb.cool/x?y", "https://github.com", "https://gh-proxy.com/https://raw.githubusercontent.com/x"] { assert!(known(u, ""), "{u}"); }
        for u in ["http://cnb.cool/a", "https://cnb.cool.evil.com/a", "https://a@cnb.cool/", "https://evil.com/cnb.cool", "//cnb.cool", "https://cnb.cool:1/"] { assert!(!known(u, ""), "{u}"); }
        assert!(known("https://x.example.org/https://github.com/a", "https://x.example.org") && !known("https://x.example.org/a", ""));
        assert_eq!(head("HTTP/1.1 200 Connection established\r\n\r\nHTTP/1.1 302 Found\r\nLocation: https://asset.cnb.cool/a\r\n\r\n"), Some((302, Some("https://asset.cnb.cool/a".into()))));
        assert_eq!((head("HTTP/2 200 \r\nx: y\r\n"), head("")), (Some((200, None)), None));
    }
    #[test]
    fn order_of_places() {
        let first = |src: usize| places(Role::App, src, "https://x.example.org").iter().map(|p| p.0).collect::<Vec<_>>();
        assert_eq!((first(0)[0], first(1)[0], first(2)[0], first(3)[0], first(5)[0]), ("cnb", "raw", "jsdelivr", "proxy", "proxy"));
        // 哪种选法都有镜像和官方两条路；选了 GitHub 不经第三方加速站
        for i in 0..6 { let v = first(i); assert!(v.contains(&"cnb") && v.contains(&"raw"), "{i}"); }
        assert!(!first(1).contains(&"proxy"));
    }
    /// 实机：真的从 CNB 跳转下载（用别的公开项目的小文件）。cargo test dist::tests::live -- --ignored
    #[test]
    #[ignore]
    fn live() {
        let b = "https://cnb.cool/lcstp/WinShun/-/releases/download/plugin-library/";
        assert!(pull(&format!("{b}mirror-status.json"), 1 << 20, 10, "*/*", "").unwrap().starts_with(b"{"));
        assert!(pull(&format!("{b}nope.zip"), 1 << 20, 10, "*/*", "").unwrap_err().contains("404"));
        assert!(pull(&format!("{b}mirror-status.json"), 10, 10, "*/*", "").is_err());
    }
}
