//! 应用面板：筛选、分类、搜索、使用统计、图标缓存与绘制。
//! 名称、分类和图标存在 apps.cache，打开时直接读取，不必等子进程重新向 Shell 索取。
use crate::app::*;
use crate::config::*;
use crate::gfx::*;
use crate::popup::*;
use crate::tasks::Pixels;
use crate::*;
use std::collections::HashMap;
use std::sync::Mutex;
use windows::core::PWSTR;

pub const PREFIX: &str = "shell:AppsFolder\\";
use crate::lang::tr;
pub const KINDS: [&str; 9] = ["kind.ai", "kind.social", "kind.office", "kind.web", "kind.dev", "kind.media", "kind.games", "kind.system", "kind.other"];
/// 面板样式，与 apps_view 对应
pub const VIEWS: [&str; 7] = ["view.grid", "view.list", "view.full", "view.start", "view.columns", "view.compact", "view.search"];
const TINT: [u32; 9] = [0x7A5AF8, 0x30B94D, 0x0A84FF, 0x32ADE6, 0x5E5CE6, 0xFF375F, 0xFF9F0A, 0x8E8E93, 0x64748B];
const SIGN: [u32; 9] = [0xE99A, 0xE8BD, 0xE8A5, 0xE774, 0xE943, 0xE8B2, 0xE7FC, 0xE90F, 0xECAA];
const TABS: [&str; 5] = ["apps.tab.often", "apps.tab.all", "apps.tab.letter", "apps.tab.kind", "apps.tab.group"];

/// 分组的操作；第一个参数是分组名（New、To 是要放进去的目标，可以为空）
#[derive(Clone, Debug)]
pub enum Do { New(String), Rename(String), Menu(String), To(String), Put(String, String), Take(String, String), /** 在面板里勾选应用 */ Apps(String), /** 勾选完了 */ Done, /** 选文件（假）/ 文件夹（真） */ Pick(String, bool), Paste(String), Del(String) }
/// 选好的文件记在 PICKED 里时，键的前缀
pub const PICK: &str = "group>";
/// 正在给哪个分组勾选应用（page 以 * 开头，后面是分组名）
pub fn picking(p: &Popup) -> Option<&str> { p.page.as_deref()?.strip_prefix('*') }
/// 正在给分组起名
fn naming(p: &Popup) -> bool { p.page.is_some() && picking(p).is_none() }
/// 正在给分组起名时，搜索框里是名字，不拿去搜索
fn query(p: &Popup) -> &str { if naming(p) { "" } else { &p.query } }
/// 能放进分组的应用：(在 all 里的下标)，文件不算
fn choices(all: &[Item], q: &str, c: &Config, used: &Used) -> Vec<usize> {
    sections(all, q, 1, c, used, now()).into_iter().flat_map(|s| s.1).filter(|k| all[*k].target.starts_with(PREFIX)).collect()
}
const DAY: u64 = 864_000_000_000;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    pub name: String,
    pub target: String,
    /// 0 应用 1 系统管理工具、附属入口 2 卸载程序、文档、网址、文件夹 3 主人放进分组的文件
    pub tier: u8,
    /// KINDS 下标
    pub kind: u8,
    /// 名称的拼音首字母（英文、数字原样小写）
    pub py: String,
    /// 每个汉字的全拼，见 pinyin::read
    pub full: String,
}

impl Item {
    /// id 是 AppsFolder 里的标识，path / args 是快捷方式指向的目标
    pub fn new(name: &str, id: &str, path: &str, args: &str) -> Item {
        Item { name: name.into(), target: format!("{PREFIX}{id}"), tier: tier(name, id, path, args), kind: kind(name, id, path, args), py: initials(name), full: crate::pinyin::read(name) }
    }
    /// 分组里的文件或文件夹。只看路径，不访问磁盘：网络位置可能很慢
    fn file(path: &str) -> Item {
        let f = path.trim_end_matches('\\').rsplit('\\').next().filter(|f| !f.is_empty() && !f.ends_with(':')).unwrap_or(path);
        let name = f.rsplit_once('.').filter(|x| ["lnk", "url", "exe"].contains(&x.1.to_lowercase().as_str())).map_or(f, |x| x.0);
        Item { name: name.into(), target: path.into(), tier: 3, kind: 8, py: initials(name), full: crate::pinyin::read(name) }
    }
    pub fn pack(&self) -> [String; 3] { [self.name.clone(), self.target.clone(), format!("{}{}{}|{}", self.tier, self.kind, self.py, self.full)] }
    pub fn unpack(name: String, target: String, s: &str) -> Item {
        let d = |i: usize| s.as_bytes().get(i).map(|b| b.wrapping_sub(b'0')).filter(|b| *b < 10).unwrap_or(0);
        // 旧版缓存里没有全拼
        let (py, full) = s.get(2..).map(|s| s.split_once('|').unwrap_or((s, ""))).unwrap_or_default();
        Item { name, target, tier: d(0), kind: d(1).min(KINDS.len() as u8 - 1), py: py.into(), full: full.into() }
    }
    fn letter(&self) -> char { self.py.chars().next().filter(|c| c.is_ascii_lowercase()).map(|c| c.to_ascii_uppercase()).unwrap_or('#') }
}

/// 带参数、且与另一个入口指向同一程序的，是附属入口（如「听歌识曲」「关于 Java」）
pub fn demote(v: &mut [(Item, String, String)]) {
    let main: Vec<String> = v.iter().filter(|x| x.2.is_empty() && !x.1.is_empty()).map(|x| x.1.to_lowercase()).collect();
    for x in v.iter_mut() { if !x.2.is_empty() && x.0.tier == 0 && main.contains(&x.1.to_lowercase()) { x.0.tier = 1; } }
}

fn stem(p: &str) -> &str { let f = p.rsplit(['\\', '/']).next().unwrap_or(p); f.rsplit_once('.').map(|x| x.0).unwrap_or(f) }

fn tier(name: &str, id: &str, path: &str, args: &str) -> u8 {
    // 商店应用都有正规入口
    if id.contains('!') { return 0; }
    let (n, a) = (name.to_lowercase(), args.to_lowercase());
    let p = if path.is_empty() { id.to_lowercase() } else { path.to_lowercase() };
    if p.contains("://") { return 2; }
    // 回收站在 Dock 上已有
    if p.starts_with("::") { return if p.contains("645ff040") { 1 } else { 0 }; }
    if !p.contains('\\') { return 0; }
    let ext = p.rsplit('\\').next().and_then(|f| f.rsplit_once('.')).map(|x| x.1).unwrap_or("");
    // 不是程序：网址、帮助文档、文件夹
    if !["exe", "msc", "bat", "cmd", "com", "lnk", "ps1", "cpl", "jar", "scr", "pyw", "appref-ms"].contains(&ext) { return 2; }
    let s = stem(&p);
    if s.starts_with("unins") || s.contains("uninst") || n.starts_with("uninstall") || n.starts_with("卸载") { return 2; }
    if [".txt", ".chm", ".htm", "-m pydoc"].iter().any(|k| a.contains(k)) || (s == "explorer" && !a.is_empty()) { return 2; }
    // 与系统开始菜单一致：管理工具收在「Windows 工具」里，不单独列出
    if id == "Microsoft.Windows.AdministrativeTools" || ["taskmgr", "mstsc"].contains(&s) { return 0; }
    (p.contains(":\\windows\\") || ext == "bat" || ext == "cmd") as u8
}

/// 按顺序匹配，先中先得；英文词要求出现在单词开头
const RULES: [(u8, &[&str]); 11] = [
    (7, &["输入法"]),
    (0, &["chatgpt", "claude", "copilot", "豆包", "doubao", "kimi", "deepseek", "元宝", "通义", "千问", "文心", "智谱", "gemini", "ollama", "lm studio", "perplexity", "openai"]),
    (3, &["浏览器", "browser"]),
    (6, &["游戏", "game", "steam", "xbox", "模拟器", "solitaire", "wegame", "battle.net", "minecraft", "epic games", "ubisoft"]),
    (5, &["音乐", "music", "播放器", "player", "media", "视频", "video studio", "画图", "paint", "相机", "camera", "录音", "照片", "photo", "图片", "看图", "截图", "剪映", "clipchamp", "premiere", "illustrator", "after effects", "vlc", "spotify", "obs", "blender", "figma", "听歌", "audio", "nahimic", "anyvid", "bilibili", "哔哩", "爱奇艺", "优酷"]),
    (1, &["微信", "weixin", "wechat", "钉钉", "dingtalk", "飞书", "feishu", "lark", "teams", "slack", "discord", "telegram", "whatsapp", "skype", "zoom", "会议", "bizconf", "邮箱", "mail", "outlook", "手机连接", "qq", "tim"]),
    (4, &["visual studio", "vs 20", "vs code", "code", "cursor", "trae", "windsurf", "intellij", "idea", "pycharm", "webstorm", "goland", "clion", "rider", "phpstorm", "datagrip", "android studio", "antigravity", "git", "docker", "python", "anaconda", "node", "nvm", "navicat", "dbeaver", "mysql", "redis", "mongodb", "postman", "apifox", "mqttx", "终端", "terminal", "finalshell", "xshell", "xftp", "putty", "puttygen", "pageant", "psftp", "windterm", "hbuilder", "wsl", "sdk", "dev home", "developer", "debug", "java", "jumpserver", "notepad--", "notepad++", "sublime", "windows app cert", "堡垒机", "微信开发者"]),
    (3, &["chrome", "edge", "firefox", "夸克", "quark", "vpn", "openvpn", "easyconnect", "atrust", "todesk", "远程", "remote", "网盘", "迅雷", "thunder", "下载", "clash", "v2ray", "anydesk", "向日葵", "teamviewer", "连连控", "asklink", "云电脑", "猫猫云", "快速助手"]),
    (2, &["word", "excel", "powerpoint", "access", "onenote", "office", "wps", "pdf", "acrobat", "notion", "obsidian", "to do", "todo", "便笺", "sticky", "日历", "calendar", "记事本", "notepad", "onedrive", "power automate", "印象笔记", "有道", "滴答"]),
    (7, &["设置", "控制", "settings", "control panel", "file explorer", "calculator", "clock", "task manager", "windows security", "bandizip", "7-zip", "winrar", "crystaldisk", "清理", "备份", "amd", "nvidia", "intel", "windhawk", "资源管理器", "everything", "计算器", "时钟", "驱动", "安全中心", "运行"]),
    (8, &[]),
];

fn word(t: &str, k: &str) -> bool {
    let en = k.as_bytes()[0].is_ascii_alphanumeric();
    t.match_indices(k).any(|(i, _)| !en || !t[..i].ends_with(|c: char| c.is_ascii_alphabetic()))
}

fn kind(name: &str, id: &str, path: &str, args: &str) -> u8 {
    let p = path.to_lowercase();
    let win = p.contains(":\\windows\\");
    if win && args.is_empty() { return 7; }
    if p.contains("\\steamapps\\") { return 6; }
    let t = format!("{} {} {}", name.to_lowercase(), stem(&id.to_lowercase()), stem(&p));
    let id_word = id.rsplit('\\').next().unwrap_or(id).to_lowercase();
    if let Some(r) = RULES.iter().find(|r| r.1.iter().any(|k| word(&t, k) || (!id_word.starts_with("microsoft") && word(&id_word, k)))) { return r.0; }
    if win || id.starts_with("Microsoft.Windows") || id.starts_with("MicrosoftWindows") || (id.starts_with("Microsoft") && id.contains('!')) { 7 } else { 8 }
}

/// 汉字的拼音首字母：借系统的拼音排序，与每个字母的第一个字比较
fn initial(c: char) -> Option<char> {
    if c.is_ascii_alphanumeric() { return Some(c.to_ascii_lowercase()); }
    if !('\u{4e00}'..='\u{9fff}').contains(&c) { return None; }
    const FIRST: [(char, char); 23] = [
        ('阿', 'a'), ('八', 'b'), ('嚓', 'c'), ('哒', 'd'), ('妸', 'e'), ('发', 'f'), ('旮', 'g'), ('哈', 'h'), ('讥', 'j'), ('咔', 'k'), ('垃', 'l'), ('妈', 'm'),
        ('拿', 'n'), ('哦', 'o'), ('啪', 'p'), ('期', 'q'), ('然', 'r'), ('撒', 's'), ('塌', 't'), ('挖', 'w'), ('昔', 'x'), ('压', 'y'), ('匝', 'z'),
    ];
    use windows::Win32::Globalization::*;
    let less = |b: char| { let (x, y) = ([c as u16], [b as u16]); unsafe { CompareStringEx(w!("zh-CN"), COMPARE_STRING_FLAGS(0), &x, &y, None, None, None) == CSTR_LESS_THAN } };
    let n = FIRST.partition_point(|f| !less(f.0));
    Some(FIRST[n.max(1) - 1].1)
}
fn initials(s: &str) -> String { s.chars().filter_map(initial).collect() }

// ---------- 使用统计 ----------

/// 应用标识（小写） → (次数, 上次使用的 FILETIME)
pub type Used = HashMap<String, (u32, u64)>;

/// 一个格子的悬浮程度，弹簧驱动：0 平常，1 完全抬起
pub struct Lift { at: (i32, i32), name: String, pub x: f32, v: f32, pub hot: bool }
impl Lift {
    pub fn moving(&self) -> bool { let to = self.hot as u8 as f32; (self.x - to).abs() > 0.004 || self.v.abs() > 0.05 }
    pub fn step(&mut self, dt: f32, bouncy: bool) {
        // 弹跳只在抬起时来回晃，放下时干脆
        let (w, z) = match (self.hot, bouncy) { (true, true) => (20.0, 0.28), (true, false) => (24.0, 0.62), _ => (20.0, 1.0) };
        let to = self.hot as u8 as f32;
        for _ in 0..4 {
            self.v += (w * w * (to - self.x) - 2.0 * z * w * self.v) * dt / 4.0;
            self.x += self.v * dt / 4.0;
        }
        if !self.moving() { (self.x, self.v) = (to, 0.0); }
    }
}

fn now() -> u64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64 / 100 + 116_444_736_000_000_000).unwrap_or(0) }
fn id_of(target: &str) -> String { target.strip_prefix(PREFIX).unwrap_or(target).to_lowercase() }
fn rot13(s: &str) -> String {
    s.chars().map(|c| match c { 'a'..='z' => ((c as u8 - b'a' + 13) % 26 + b'a') as char, 'A'..='Z' => ((c as u8 - b'A' + 13) % 26 + b'A') as char, _ => c }).collect()
}
fn parse_used(s: &str) -> Used {
    s.lines().filter_map(|l| { let mut p = l.splitn(3, '|'); Some((p.next()?.parse().ok()?, p.next()?.parse().ok()?, p.next()?.to_string())) }).map(|(n, t, k)| (k, (n, t))).collect()
}
fn used_file() -> std::path::PathBuf { dir().join("usage.txt") }

/// 从面板启动的记在本程序里，再合并 Windows 自己的启动统计。只在本机读取，不外传
pub fn used() -> Used {
    use windows::Win32::System::Registry::*;
    let mut m = parse_used(&std::fs::read_to_string(used_file()).unwrap_or_default());
    unsafe {
        let mut k = HKEY::default();
        let p = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\UserAssist\\{CEBFF5CD-ACE2-4F4F-9178-9926F41749EA}\\Count");
        if RegOpenKeyExW(HKEY_CURRENT_USER, p, None, KEY_READ, &mut k).is_err() { return m; }
        for i in 0..5000 {
            let (mut name, mut n, mut d, mut c) = ([0u16; 1024], 1024u32, [0u8; 72], 72u32);
            let e = RegEnumValueW(k, i, Some(PWSTR(name.as_mut_ptr())), &mut n, None, None, Some(d.as_mut_ptr()), Some(&mut c));
            if e == ERROR_NO_MORE_ITEMS { break; }
            if e.is_err() || c != 72 { continue; }
            let count = u32::from_le_bytes([d[4], d[5], d[6], d[7]]);
            let last = u64::from_le_bytes(std::array::from_fn(|i| d[60 + i]));
            if count == 0 || last == 0 { continue; }
            let u = m.entry(rot13(&String::from_utf16_lossy(&name[..n as usize])).to_lowercase()).or_default();
            *u = (u.0.saturating_add(count), u.1.max(last));
        }
        let _ = RegCloseKey(k);
    }
    m
}
pub fn record(target: &str) {
    let mut m = parse_used(&std::fs::read_to_string(used_file()).unwrap_or_default());
    let u = m.entry(id_of(target)).or_default();
    *u = (u.0 + 1, now());
    let s: String = m.iter().map(|(k, (n, t))| format!("{n}|{t}|{k}\n")).collect();
    let _ = std::fs::write(used_file(), s);
}

// ---------- 分组 ----------

/// 搜索：名称、全拼、拼音首字母。正好是整个名称的排最前，其次是开头匹配的
fn rank(i: &Item, q: &str) -> Option<u8> {
    let n = i.name.to_lowercase();
    let p = crate::pinyin::hit(&i.name, &i.full, q);
    if n == q || p == Some(0) { Some(0) } else if n.starts_with(q) { Some(1) } else if p == Some(1) || i.py.starts_with(q) { Some(2) } else if n.contains(q) { Some(3) } else if p.is_some() || q.len() > 1 && i.py.contains(q) { Some(4) } else { None }
}

/// 要显示的内容：(标题, 应用下标)；标题为空则不画
pub fn sections(all: &[Item], q: &str, tab: u8, c: &Config, used: &Used, now: u64) -> Vec<(String, Vec<usize>)> {
    let q = q.trim().to_lowercase();
    let find = !q.is_empty();
    // 系统管理工具平时不列出，但能搜到
    let ok = |i: &Item| (i.tier == 0 || i.tier == 1 && (c.apps_tools || find) || i.tier == 2 && c.apps_junk || i.tier == 3 && find) && !c.hidden.contains(&i.target);
    if find {
        let mut v: Vec<(u8, u8, usize)> = all.iter().enumerate().filter(|x| ok(x.1)).filter_map(|(k, i)| rank(i, &q).map(|r| (r, i.tier, k))).collect();
        v.sort();
        return if v.is_empty() { vec![] } else { vec![(String::new(), v.into_iter().map(|x| x.2).collect())] };
    }
    // 空的分组也列出来，才好往里放东西
    if tab == 4 { return c.groups.iter().map(|g| (g.name.clone(), g.items.iter().filter_map(|t| all.iter().position(|i| i.target == *t)).collect())).collect(); }
    let list: Vec<usize> = (0..all.len()).filter(|&k| ok(&all[k])).collect();
    let mut out: Vec<(String, Vec<usize>)> = match tab {
        0 => {
            // 用过的管理工具也算常用
            let mut v: Vec<(usize, (u32, u64))> = all.iter().enumerate().filter(|(_, i)| i.tier < 2 && !c.hidden.contains(&i.target)).filter_map(|(k, i)| used.get(&id_of(&i.target)).map(|u| (k, *u))).collect();
            v.sort_by_key(|x| std::cmp::Reverse(x.1 .1));
            let recent = v.iter().take(7).map(|x| x.0).collect();
            // 越久没用，次数的分量越轻
            let score = |u: (u32, u64)| u.0 as f64 / (1.0 + now.saturating_sub(u.1) as f64 / (7 * DAY) as f64);
            v.sort_by(|a, b| score(b.1).total_cmp(&score(a.1)));
            vec![(t!("apps.recent").into(), recent), (t!("apps.often").into(), v.iter().take(21).map(|x| x.0).collect())]
        }
        2 => {
            let mut m: std::collections::BTreeMap<char, Vec<usize>> = Default::default();
            // # 排在最后
            for k in list { let l = all[k].letter(); m.entry(if l == '#' { '~' } else { l }).or_default().push(k); }
            m.into_iter().map(|(l, v)| (if l == '~' { '#' } else { l }.to_string(), v)).collect()
        }
        3 => {
            let mut m = vec![vec![]; KINDS.len()];
            for k in list { m[c.kind_of(&all[k].target).unwrap_or(all[k].kind).min(KINDS.len() as u8 - 1) as usize].push(k); }
            m.into_iter().enumerate().map(|(i, v)| (tr(KINDS[i]).to_string(), v)).collect()
        }
        _ => vec![(String::new(), list)],
    };
    out.retain(|s| !s.1.is_empty());
    out
}

// ---------- 缓存 ----------

/// 名称与图标的磁盘缓存；面板打开期间整块留在内存，关闭即释放
pub struct Cache { blob: Vec<u8>, map: HashMap<String, (u32, usize, usize)>, pub old: bool }
const MAGIC: &[u8; 4] = b"DGA2";
static SAVING: Mutex<()> = Mutex::new(());
fn cache_file() -> std::path::PathBuf { dir().join("apps.cache") }

fn put(o: &mut Vec<u8>, b: &[u8]) { o.extend((b.len() as u32).to_le_bytes()); o.extend(b); }
struct Cur<'a>(&'a [u8], usize);
impl Cur<'_> {
    fn take(&mut self, n: usize) -> Option<(usize, usize)> { let e = self.1.checked_add(n).filter(|e| *e <= self.0.len())?; Some((std::mem::replace(&mut self.1, e), e)) }
    fn num(&mut self) -> Option<u32> { let (a, b) = self.take(4)?; Some(u32::from_le_bytes(self.0[a..b].try_into().ok()?)) }
    fn text(&mut self) -> Option<String> { let n = self.num()?; let (a, b) = self.take(n as usize)?; String::from_utf8(self.0[a..b].to_vec()).ok() }
}

impl Cache {
    fn parse(blob: Vec<u8>, tile: bool) -> Option<(Vec<Item>, Cache)> {
        let mut c = Cur(&blob, 5);
        // 图标底板样式变了，整份作废
        if blob.get(..4)? != MAGIC || *blob.get(4)? != tile as u8 { return None; }
        let mut v = vec![];
        for _ in 0..c.num()? { let (n, t, s) = (c.text()?, c.text()?, c.text()?); v.push(Item::unpack(n, t, &s)); }
        let mut map = HashMap::new();
        for _ in 0..c.num()? {
            let (k, n) = (c.text()?, c.num()?);
            let (a, b) = c.take((n as usize).checked_mul(n as usize)?.checked_mul(4)?)?;
            map.insert(k, (n, a, b));
        }
        Some((v, Cache { blob, map, old: false }))
    }
    pub fn load(tile: bool) -> Option<(Vec<Item>, Cache)> {
        let f = cache_file();
        let mut r = Self::parse(std::fs::read(&f).ok()?, tile)?;
        // 每隔几天在后台重取一遍，跟上应用更新后的新图标
        r.1.old = std::fs::metadata(&f).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|d| d.as_secs() > 3 * 86400);
        Some(r)
    }
    pub fn get(&self, k: &str) -> Option<(u32, &[u8])> { self.map.get(k).map(|&(n, a, b)| (n, &self.blob[a..b])) }

    fn pack(tile: bool, items: &[Item], old: Option<&Cache>, fresh: &HashMap<String, Option<Pixels>>) -> Vec<u8> {
        let mut o = MAGIC.to_vec();
        o.push(tile as u8);
        o.extend((items.len() as u32).to_le_bytes());
        for i in items { for s in i.pack() { put(&mut o, s.as_bytes()); } }
        let v: Vec<(&str, u32, &[u8])> = items.iter().filter_map(|i| match fresh.get(&i.target) {
            Some(Some((n, p))) => Some((&i.target[..], *n, &p[..])),
            // 没取到的不写入，下次打开再试
            Some(None) => None,
            None => old.and_then(|c| c.get(&i.target)).map(|(n, p)| (&i.target[..], n, p)),
        }).collect();
        o.extend((v.len() as u32).to_le_bytes());
        for (k, n, p) in v { put(&mut o, k.as_bytes()); o.extend(n.to_le_bytes()); o.extend(p); }
        o
    }
    /// 在后台线程写盘
    pub fn save(tile: bool, items: Vec<Item>, old: Option<Cache>, fresh: Vec<(String, Option<Pixels>)>) {
        let _ = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || {
            let _g = SAVING.lock();
            let b = Self::pack(tile, &items, old.as_ref(), &fresh.into_iter().collect());
            let tmp = dir().join("apps.tmp");
            if std::fs::write(&tmp, b).is_ok() { let _ = std::fs::rename(tmp, cache_file()); }
        });
    }
}

/// 按面积平均缩小到边长 n；Shell 常常给出 256 像素的大图
pub fn shrink((s, px): Pixels, n: u32) -> Pixels {
    if s <= n { return (s, px); }
    let k = s as f32 / n as f32;
    let mut o = vec![0u8; (n * n * 4) as usize];
    let span = |i: u32| { let (a, b) = (i as f32 * k, (i + 1) as f32 * k); (a as u32..(b.ceil() as u32).min(s)).map(move |j| (j, (b.min(j as f32 + 1.0) - a.max(j as f32)).max(0.0))) };
    for y in 0..n {
        for x in 0..n {
            let (mut c, mut w) = ([0.0f32; 4], 0.0f32);
            for (j, wy) in span(y) { for (i, wx) in span(x) {
                let p = ((j * s + i) * 4) as usize;
                for q in 0..4 { c[q] += px[p + q] as f32 * wx * wy; }
                w += wx * wy;
            } }
            let d = ((y * n + x) * 4) as usize;
            for q in 0..4 { o[d + q] = (c[q] / w + 0.5) as u8; }
        }
    }
    (n, o)
}

// ---------- 界面 ----------

impl App {
    /// 全部应用，加上分组里的文件
    pub fn apps_all(&self) -> Vec<Item> {
        let mut v = APPS.lock().unwrap().clone();
        let mut e = self.extra.borrow_mut();
        if e.0 != self.cfg.groups {
            let mut f: Vec<&String> = self.cfg.groups.iter().flat_map(|g| &g.items).filter(|t| !t.starts_with(PREFIX)).collect();
            f.sort();
            f.dedup();
            *e = (self.cfg.groups.clone(), f.into_iter().map(|t| Item::file(t)).collect());
        }
        v.extend(e.1.iter().cloned());
        v
    }
    /// 当前要显示的分组
    fn shelves(&self, all: &[Item], q: &str) -> Vec<(String, Vec<usize>)> { sections(all, q, self.cfg.apps_tab, &self.cfg, &self.used, now()) }
    /// 回车启动的那一个
    pub fn apps_first(&self, q: &str) -> Option<String> {
        let all = self.apps_all();
        self.shelves(&all, q).first().and_then(|s| s.1.first()).map(|i| all[*i].target.clone())
    }

    /// 让键盘输入落到搜索框，输入法候选窗口跟着光标
    pub fn apps_focus(&self) {
        let Some(p) = self.pop.as_ref().filter(|p| matches!(p.kind, Kind::Apps | Kind::Panel(_))) else { return };
        use windows::Win32::UI::Input::Ime::*;
        let (x, y) = self.caret.get();
        let pt = POINT { x: (x * self.scale) as i32, y: (y * self.scale) as i32 };
        unsafe {
            let c = ImmGetContext(p.surf.hwnd);
            if c.0.is_null() { return; }
            let _ = ImmSetCompositionWindow(c, &COMPOSITIONFORM { dwStyle: CFS_POINT, ptCurrentPos: pt, ..Default::default() });
            let _ = ImmSetCandidateWindow(c, &CANDIDATEFORM { dwStyle: CFS_CANDIDATEPOS, ptCurrentPos: POINT { y: pt.y + (24.0 * self.scale) as i32, ..pt }, ..Default::default() });
            let _ = ImmReleaseContext(p.surf.hwnd, c);
        }
    }

    /// 应用图标：自定义的优先，还没读好时先用原来的
    fn app_icon(&self, g: &Gfx, a: &Item, q: R) {
        let own = self.cfg.image(&a.target).or_else(|| self.pack.get(&a.name.to_lowercase()).map(String::as_str)).and_then(|f| self.icons.custom(f));
        if let Some(b) = own { return g.image(&b, q, 1.0); }
        match self.icons.app(g, &a.target) {
            AppIcon::Ready(b) => g.image(&b, q, 1.0),
            // 还没到：只留一块淡淡的底，不拿字母顶替
            AppIcon::Wait => g.fill(q.inset(q.w * 0.05), q.w * 0.22, g.card()),
            // 应用没有自己的图标：按分类给一个
            AppIcon::Missing => {
                let k = self.cfg.kind_of(&a.target).unwrap_or(a.kind).min(8) as usize;
                let r = q.inset(q.w * 0.05);
                g.fill(r, r.w * 0.23, rgba(TINT[k], 1.0));
                g.fill(R::new(r.x, r.y, r.w, r.h * 0.5), r.w * 0.23, rgba(0xFFFFFF, 0.13));
                g.glyph(SIGN[k], q, q.w * 0.48, rgba(0xFFFFFF, 1.0));
            }
        }
    }
    /// 画悬浮底色，返回图标此刻的位置
    fn app_lift(&self, g: &Gfx, name: &str, r: R, q: R, rad: f32, hot: bool) -> R {
        let fx = self.cfg.apps_fx;
        if fx == 3 { if hot { g.fill(r.inset(3.0), rad, g.hover()); } return q; }
        let at = (r.x as i32, r.y as i32);
        let mut v = self.lift.borrow_mut();
        let i = v.iter().position(|l| l.at == at && l.name == name);
        let k = match i {
            Some(i) => { v[i].hot = hot; v[i].x }
            // 省电模式下不做动画，直接到位
            None if hot => { let x = crate::sys::saver() as u8 as f32; v.push(Lift { at, name: name.into(), x, v: 0.0, hot }); x }
            None => return q,
        };
        let h = g.hover();
        g.fill(r.inset(3.0), rad, crate::gfx::C { a: h.a * k.clamp(0.0, 1.0), ..h });
        let (s, up) = match fx { 1 => (1.04, 6.0), 2 => (1.10, 7.0), _ => (1.17, 0.0) };
        let w = q.w * (1.0 + (s - 1.0) * k);
        R::new(q.x + (q.w - w) / 2.0, q.y + (q.h - w) / 2.0 - up * k, w, w)
    }
    /// 一个应用格子；rows 为真时图标在左、名称在右。只登记可视区 (上, 下) 内的部分
    #[allow(clippy::too_many_arguments)]
    fn app_cell(&self, g: &Gfx, hits: &mut Vec<(R, Act)>, a: &Item, r: R, rows: bool, ic: f32, hot: bool, (top, bot): (f32, f32)) {
        if g.dry.get() || r.y + r.h < top || r.y > bot { return; }
        let q = if rows { R::new(r.x + 10.0, r.y + (r.h - ic) / 2.0, ic, ic) } else { R::new(r.x + (r.w - ic) / 2.0, r.y + 11.0, ic, ic) };
        self.app_icon(g, a, self.app_lift(g, &a.target, r, q, if rows { 9.0 } else { 14.0 }, hot));
        if rows { g.text(&a.name, R::new(r.x + ic + 20.0, r.y, r.w - ic - 28.0, r.h), 12.5, false, Al::L, g.fg()); }
        else if r.h > ic + 30.0 { g.text(&a.name, R::new(r.x + 6.0, r.y + ic + 16.0, r.w - 12.0, 20.0), 11.5, false, Al::C, g.fg()); }
        let t = r.y.max(top);
        hits.push((R::new(r.x, t, r.w, (r.y + r.h).min(bot) - t), Act::App(a.target.clone())));
    }
    fn app_search(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>, s: R, big: bool) {
        let (mx, my) = p.mouse;
        let f = if big { 18.0 } else { 13.0 };
        if !big {
            let rad = g.soft(11.0).min(s.h / 2.0);
            g.fill(s, rad, g.track());
            let rim = if g.now_style_is_liquid() { C { a: 0.42, ..g.accent } } else { g.accent };
            g.stroke(s.inset(0.5), rad, rim, 1.1);
        }
        let naming = naming(p);
        g.glyph(if naming { 0xE8B7 } else { 0xE721 }, R::new(s.x + 6.0, s.y, f * 2.0, s.h), f, g.fg2());
        hits.push((s, Act::AppsFocus));
        let lead = 10.0 + f * 2.0;
        // 太长时显示末尾，光标始终可见
        let mut q = &p.query[..];
        while g.width(q, f, false) > s.w - lead - 40.0 { let mut c = q.chars(); c.next(); q = c.as_str(); }
        let cx = s.x + lead + if q.is_empty() { 0.0 } else { g.width(q, f, false) + 1.0 };
        if q.is_empty() { g.text(if naming { t!("group.name") } else { t!("apps.search") }, R::new(s.x + lead + 3.0, s.y, s.w - lead - 8.0, s.h), f, false, Al::L, g.fg2()); }
        else {
            g.text(q, R::new(s.x + lead, s.y, s.w - lead - 30.0, s.h), f, false, Al::L, g.fg());
            let b = R::new(s.x + s.w - 30.0, s.y + s.h / 2.0 - 12.0, 24.0, 24.0);
            if b.has(mx, my) { g.fill(b, 12.0, g.hover()); }
            g.glyph(0xE711, b, 9.0, g.fg2());
            hits.push((b, Act::AppsClear));
        }
        g.fill(R::new(cx, s.y + s.h / 2.0 - f * 0.62, 1.5, f * 1.24), 0.0, g.accent);
        self.caret.set((cx, s.y + 8.0));
    }
    /// 分组标题右边的「＋」：打开这个分组的菜单
    fn group_plus(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>, name: &str, r: R, (top, bot): (f32, f32)) {
        if r.y < top || r.y + r.h > bot { return; }
        if r.has(p.mouse.0, p.mouse.1) { g.fill(r, r.h / 2.0, g.hover()); }
        g.glyph(0xE710, r, 11.0, g.fg());
        hits.push((r, Act::Group(Do::Menu(name.into()))));
    }
    /// 「新建分组」按钮
    fn group_add(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>, r: R, (top, bot): (f32, f32)) {
        if r.y < top || r.y + r.h > bot { return; }
        g.fill(r, r.h / 2.0, g.track());
        if r.has(p.mouse.0, p.mouse.1) { g.fill(r, r.h / 2.0, g.hover()); }
        g.text(&format!("＋ {}", t!("group.new")), r, 12.0, false, Al::C, g.fg());
        hits.push((r, Act::Group(Do::New(String::new()))));
    }
    /// 切换面板样式的按钮
    fn app_switch(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>, r: R) {
        g.fill(r, g.soft(11.0).min(r.h / 2.0), g.track());
        if r.has(p.mouse.0, p.mouse.1) { g.fill(r, g.soft(11.0).min(r.h / 2.0), g.hover()); }
        g.glyph(0xF0E2, r, 14.0, g.fg());
        hits.push((r, Act::AppsViews));
    }
    /// 底部一行：用户名、设置、电源
    fn app_foot(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>, r: R) {
        g.fill(R::new(r.x, r.y, r.w, 0.8), 0.0, g.line());
        let c = r.y + r.h / 2.0;
        g.circle(r.x + 34.0, c, 14.0, g.accent);
        g.glyph(0xE77B, R::new(r.x + 20.0, c - 14.0, 28.0, 28.0), 13.0, rgba(0xFFFFFF, 1.0));
        g.text(&std::env::var("USERNAME").unwrap_or_default(), R::new(r.x + 58.0, r.y, r.w - 240.0, r.h), 12.5, false, Al::L, g.fg());
        let ask = |t: &str, a| Act::Confirm(t.into(), Box::new(a));
        for (i, (ic, a)) in [(0xE7E8, ask(t!("ask.shutdown"), Act::Shut("/s"))), (0xE777, ask(t!("ask.restart"), Act::Shut("/r"))), (0xE72E, Act::Lock), (0xE713, Act::Settings)].into_iter().enumerate() {
            let b = R::new(r.x + r.w - 48.0 - i as f32 * 38.0, c - 16.0, 32.0, 32.0);
            if b.has(p.mouse.0, p.mouse.1) { g.fill(b, 16.0, g.hover()); }
            g.glyph(ic, b, 14.0, g.fg());
            hits.push((b, a));
        }
    }

    pub fn apps(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>) -> (f32, f32, f32) {
        // 这一遍没画到的格子（翻页、滚走了）自动放下
        if !g.dry.get() { self.lift.borrow_mut().iter_mut().for_each(|l| l.hot = false); }
        if let Some(n) = picking(p) { return self.apps_pick(g, p, hits, n); }
        match self.cfg.apps_view { 2 => self.apps_launchpad(g, p, hits), 3 => self.apps_start(g, p, hits), 4 => self.apps_split(g, p, hits), 6 => self.apps_spot(g, p, hits), _ => self.apps_plain(g, p, hits) }
    }
    fn app_room(&self) -> (f32, f32) {
        let (sw, sh) = ((self.screen.right - self.screen.left) as f32 / self.scale, (self.screen.bottom - self.screen.top) as f32 / self.scale);
        (sw - 24.0, (sh - self.cfg.bar_top() - self.floor(false) - 48.0).max(300.0))
    }

    /// 按回车时勾选的那一个：搜索结果里的第一个
    pub fn pick_first(&self, q: &str) -> Option<String> {
        let all = self.apps_all();
        choices(&all, q, &self.cfg, &self.used).first().map(|k| all[*k].target.clone())
    }
    /// 给分组勾选应用：点一下放进去，再点一下移出来，各种面板样式共用
    fn apps_pick(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>, name: &str) -> (f32, f32, f32) {
        let (mx, my) = p.mouse;
        let room = self.app_room();
        let full = self.cfg.apps_view == 2;
        let (w, h) = if full { ((self.screen.right - self.screen.left) as f32 / self.scale - 2.0 * M, (self.screen.bottom - self.screen.top) as f32 / self.scale - 2.0 * M) } else { (match self.cfg.apps_view { 3 => 640.0, 5 => 340.0, 6 => 620.0, _ => 760.0f32 }.min(room.0), 560.0f32.min(room.1)) };
        let pad = if full { (w * 0.12).max(24.0) } else { 20.0 };
        let (x0, iw, y0) = (M + pad, w - 2.0 * pad, M + if full { (h * 0.06).max(self.cfg.bar_top()) } else { 16.0 });
        self.app_search(g, p, hits, R::new(x0, y0, iw - 84.0, 34.0), false);
        let b = R::new(x0 + iw - 74.0, y0 + 1.0, 74.0, 32.0);
        g.fill(b, 16.0, g.accent);
        if b.has(mx, my) { g.fill(b, 16.0, g.hover()); }
        g.text(t!("tray.done"), b, 12.5, true, Al::C, rgba(0xFFFFFF, 1.0));
        hits.push((b, Act::Group(Do::Done)));
        g.text(&t!("group.choose", name), R::new(x0 + 6.0, y0 + 40.0, iw - 12.0, 28.0), 13.0, true, Al::L, g.fg());
        let (top, bot) = (y0 + 72.0, M + h - 8.0 - if full { self.floor(false) } else { 0.0 });
        let all = self.apps_all();
        let ids = choices(&all, &p.query, &self.cfg, &self.used);
        if ids.is_empty() { g.text(if all.is_empty() { t!("apps.loading") } else { t!("apps.none") }, R::new(x0, top, iw, 80.0), 13.0, false, Al::C, g.fg2()); }
        let cols = (iw / 104.0).floor().max(1.0) as usize;
        let (cw, ch) = (iw / cols as f32, 94.0);
        let own = self.cfg.groups.iter().find(|x| x.name == name).map(|x| &x.items[..]).unwrap_or(&[]);
        g.clip(Some(R::new(M, top, w, bot - top)));
        for (i, k) in ids.iter().enumerate() {
            let r = R::new(x0 + (i % cols) as f32 * cw, top - p.scroll + (i / cols) as f32 * ch, cw, ch);
            let (a, n) = (&all[*k], hits.len());
            let on = own.contains(&a.target);
            self.app_cell(g, hits, a, r, false, 46.0, (my >= top && my < bot && r.has(mx, my)) || (i == 0 && !p.query.is_empty()), (top, bot));
            // 看不见的格子没有登记
            let Some(hit) = hits.get_mut(n) else { continue };
            hit.1 = Act::Group(if on { Do::Take(name.into(), a.target.clone()) } else { Do::Put(name.into(), a.target.clone()) });
            if on {
                let (cx, cy) = (r.x + cw / 2.0 + 21.0, r.y + 15.0);
                g.circle(cx, cy, 10.0, rgba(0xFFFFFF, 1.0));
                g.circle(cx, cy, 8.5, g.accent);
                g.glyph(0xE73E, R::new(cx - 8.0, cy - 8.0, 16.0, 16.0), 9.0, rgba(0xFFFFFF, 1.0));
            }
        }
        g.clip(None);
        let max = (ids.len().div_ceil(cols) as f32 * ch - (bot - top)).max(0.0);
        scrollbar(g, M + w - 9.0, top, bot, p.scroll, max);
        (w, h, max)
    }

    /// 聚焦搜索：只有一个搜索框，输入后向下展开结果；没输入时给出最近使用
    fn apps_spot(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>) -> (f32, f32, f32) {
        let w = 620.0f32.min(self.app_room().0);
        self.app_search(g, p, hits, R::new(M + 8.0, M, w - 62.0, 58.0), true);
        self.app_switch(g, p, hits, R::new(M + w - 46.0, M + 13.0, 32.0, 32.0));
        let all = self.apps_all();
        let v = sections(&all, query(p), 0, &self.cfg, &self.used, now());
        let ids: Vec<usize> = v.first().map(|s| s.1.iter().copied().take(if query(p).is_empty() { 4 } else { 8 }).collect()).unwrap_or_default();
        if ids.is_empty() && query(p).is_empty() { return (w, 58.0, 0.0); }
        g.fill(R::new(M, M + 58.0, w, 0.8), 0.0, g.line());
        let mut y = M + 66.0;
        if ids.is_empty() { g.text(t!("apps.none"), R::new(M, y, w, 40.0), 13.0, false, Al::C, g.fg2()); y += 40.0; }
        for (i, k) in ids.iter().enumerate() {
            let r = R::new(M + 8.0, y, w - 16.0, 46.0);
            let a = &all[*k];
            self.app_cell(g, hits, a, r, true, 32.0, r.has(p.mouse.0, p.mouse.1) || (i == 0 && !query(p).is_empty()), (0.0, 9999.0));
            g.text(tr(KINDS[self.cfg.kind_of(&a.target).unwrap_or(a.kind).min(8) as usize]), R::new(r.x, y, r.w - 16.0, 46.0), 11.5, false, Al::R, g.fg2());
            y += 46.0;
        }
        (w, y + 8.0 - M, 0.0)
    }

    /// 开始菜单：已固定 + 推荐，或全部应用
    fn apps_start(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>) -> (f32, f32, f32) {
        let (mw, mh) = self.app_room();
        let (w, h) = (640.0f32.min(mw), 690.0f32.min(mh));
        let (mx, my) = p.mouse;
        let (x0, iw) = (M + 28.0, w - 56.0);
        self.app_search(g, p, hits, R::new(x0, M + 22.0, iw - 42.0, 34.0), false);
        self.app_switch(g, p, hits, R::new(x0 + iw - 34.0, M + 22.0, 34.0, 34.0));
        let foot = R::new(M, M + h - 56.0, w, 56.0);
        self.app_foot(g, p, hits, foot);
        let (top, bot) = (M + 68.0, foot.y - 4.0);
        let all = self.apps_all();
        let has = my >= top && my < bot;
        let mut y = top - p.scroll;
        g.clip(Some(R::new(M, top, w, bot - top)));
        let list = |ids: &[usize], y: &mut f32, cols: usize, rows: bool, ch: f32, first: bool, hits: &mut Vec<(R, Act)>| {
            let cw = iw / cols as f32;
            for (i, k) in ids.iter().enumerate() {
                let r = R::new(x0 + (i % cols) as f32 * cw, *y + (i / cols) as f32 * ch, cw, ch);
                self.app_cell(g, hits, &all[*k], r, rows, if rows { 30.0 } else { 40.0 }, (has && r.has(mx, my)) || (first && i == 0), (top, bot));
            }
            *y += ids.len().div_ceil(cols) as f32 * ch;
        };
        let title = |y: &mut f32, t: &str, link: Option<(&str, usize)>, hits: &mut Vec<(R, Act)>| {
            g.text(t, R::new(x0 + 6.0, *y, 300.0, 34.0), 13.5, true, Al::L, g.fg());
            if let Some((l, i)) = link {
                let b = R::new(x0 + iw - 92.0, *y + 4.0, 88.0, 26.0);
                g.fill(b, 13.0, g.track());
                if b.has(mx, my) { g.fill(b, 13.0, g.hover()); }
                g.text(l, b, 12.0, false, Al::C, g.fg());
                if b.y > top - 20.0 { hits.push((b, Act::Tab(i))); }
            }
            *y += 38.0;
        };
        if !query(p).is_empty() {
            let v = sections(&all, query(p), 1, &self.cfg, &self.used, now());
            title(&mut y, if v.is_empty() { t!("apps.none") } else { t!("apps.results") }, None, hits);
            for s in &v { list(&s.1, &mut y, 2, true, 46.0, true, hits); }
        } else if p.tab == 1 {
            title(&mut y, t!("apps.all"), Some((t!("apps.back"), 0)), hits);
            for (t, ids) in sections(&all, "", 2, &self.cfg, &self.used, now()) {
                g.text(&t, R::new(x0 + 12.0, y, 100.0, 26.0), 12.5, true, Al::L, g.fg2());
                y += 26.0;
                list(&ids, &mut y, 2, true, 42.0, false, hits);
            }
        } else {
            title(&mut y, t!("apps.pinned"), Some((t!("apps.all.go"), 1)), hits);
            // Dock 上固定的应用，直接用 Dock 已加载的图标
            let pins: Vec<_> = self.dock.items.iter().filter(|i| i.k == crate::dock::K::App && i.pinned).collect();
            let cw = iw / 6.0;
            for (i, it) in pins.iter().enumerate() {
                let r = R::new(x0 + (i % 6) as f32 * cw, y + (i / 6) as f32 * 88.0, cw, 88.0);
                if g.dry.get() || r.y + r.h < top || r.y > bot { continue; }
                let q = self.app_lift(g, &it.target, r, R::new(r.x + (cw - 40.0) / 2.0, r.y + 11.0, 40.0, 40.0), 14.0, has && r.has(mx, my));
                match self.icons.get(&it.icon_key(), if it.icon.is_empty() { &it.target } else { &it.icon }, 0, 96) { Some(b) => g.image(&b, q, 1.0), None => g.fill(q.inset(2.0), 9.0, g.card()) }
                g.text(&it.name, R::new(r.x + 4.0, r.y + 56.0, cw - 8.0, 20.0), 11.5, false, Al::C, g.fg());
                let t = r.y.max(top);
                let vis = R::new(r.x, t, r.w, (r.y + r.h).min(bot) - t);
                hits.push((vis, if it.args.is_empty() { Act::App(it.target.clone()) } else { Act::Launch(it.target.clone(), it.args.clone()) }));
            }
            y += pins.len().div_ceil(6) as f32 * 88.0;
            if pins.is_empty() { g.text(t!("apps.pin.hint"), R::new(x0, y, iw, 40.0), 12.5, false, Al::C, g.fg2()); y += 44.0; }
            y += 8.0;
            for (t, ids) in sections(&all, "", 4, &self.cfg, &self.used, now()) {
                self.group_plus(g, p, hits, &t, R::new(x0 + iw - 32.0, y + 5.0, 24.0, 24.0), (top, bot));
                title(&mut y, &t, None, hits);
                if ids.is_empty() { g.text(t!("group.empty"), R::new(x0 + 6.0, y, iw - 12.0, 30.0), 12.0, false, Al::L, g.fg2()); y += 34.0; }
                list(&ids, &mut y, 6, false, 88.0, false, hits);
                y += 6.0;
            }
            let v = sections(&all, "", 0, &self.cfg, &self.used, now());
            for (s, n) in v.iter().zip([6, 8]) {
                title(&mut y, &s.0, None, hits);
                list(&s.1[..s.1.len().min(n)], &mut y, 2, true, 46.0, false, hits);
                y += 6.0;
            }
            self.group_add(g, p, hits, R::new(x0 + (iw - 120.0) / 2.0, y + 4.0, 120.0, 28.0), (top, bot));
            y += 40.0;
        }
        g.clip(None);
        let max = (y + p.scroll - bot).max(0.0);
        scrollbar(g, M + w - 9.0, top, bot, p.scroll, max);
        (w, h, max)
    }

    /// 分栏：左侧分类，右侧应用
    fn apps_split(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>) -> (f32, f32, f32) {
        let (mw, mh) = self.app_room();
        let (w, h, side) = (760.0f32.min(mw), 560.0f32.min(mh), 172.0);
        let (mx, my) = p.mouse;
        let all = self.apps_all();
        // 分类：常用、全部、自己的分组、各类型
        let mut cats: Vec<(String, u32, u32, Vec<usize>)> = vec![];
        let freq = sections(&all, "", 0, &self.cfg, &self.used, now());
        if let Some(s) = freq.last() { cats.push((t!("apps.tab.often").into(), 0xE735, 0xFF9F0A, s.1.clone())); }
        cats.extend(sections(&all, "", 1, &self.cfg, &self.used, now()).into_iter().map(|s| (t!("apps.tab.all").to_string(), 0xE71D, 0x8E8E93, s.1)));
        let own = cats.len();
        cats.extend(sections(&all, "", 4, &self.cfg, &self.used, now()).into_iter().map(|s| (s.0, 0xE8B7, 0x0A84FF, s.1)));
        let own = own..cats.len();
        for (t, ids) in sections(&all, "", 3, &self.cfg, &self.used, now()) { let k = KINDS.iter().position(|x| tr(x) == t).unwrap_or(8); cats.push((t, SIGN[k], TINT[k], ids)); }
        let sel = p.tab.min(cats.len().saturating_sub(1));
        let foot = R::new(M, M + h - 52.0, w, 52.0);
        // 分类多了就排得紧一些，最后留一行放「新建分组」
        let lh = ((foot.y - M - 18.0) / (cats.len() + 1) as f32).clamp(26.0, 36.0);
        let last = foot.y - lh;
        self.group_add(g, p, hits, R::new(M + 14.0, (M + 16.0 + cats.len() as f32 * lh).min(last), side - 22.0, lh - 4.0), (M, foot.y));
        for (i, c) in cats.iter().enumerate() {
            let r = R::new(M + 10.0, M + 14.0 + i as f32 * lh, side - 14.0, lh - 2.0);
            if r.y + r.h > last { break; }
            let on = i == sel && query(p).is_empty();
            if on { g.fill(r, 9.0, g.accent); } else if r.has(mx, my) { g.fill(r, 9.0, g.hover()); }
            let q = R::new(r.x + 8.0, r.y + (r.h - 22.0) / 2.0, 22.0, 22.0);
            g.fill(q, 6.0, rgba(c.2, 1.0));
            g.glyph(c.1, q, 12.0, rgba(0xFFFFFF, 1.0));
            let ink = if on { rgba(0xFFFFFF, 1.0) } else { g.fg() };
            g.text(&c.0, R::new(r.x + 38.0, r.y, r.w - 66.0, r.h), 12.5, on, Al::L, ink);
            hits.push((r, Act::Tab(i)));
            if own.contains(&i) {
                let b = R::new(r.x + r.w - 28.0, r.y + (r.h - 22.0) / 2.0, 22.0, 22.0);
                if b.has(mx, my) { g.fill(b, 11.0, g.hover()); }
                g.glyph(0xE710, b, 10.0, ink);
                hits.push((b, Act::Group(Do::Menu(c.0.clone()))));
            } else { g.text(&c.3.len().to_string(), R::new(r.x, r.y, r.w - 10.0, r.h), 11.0, false, Al::R, if on { ink } else { g.fg2() }); }
        }
        g.fill(R::new(M + side + 2.0, M + 14.0, 0.8, h - 80.0), 0.0, g.line());
        let (x0, iw) = (M + side + 14.0, w - side - 30.0);
        self.app_search(g, p, hits, R::new(x0, M + 14.0, iw - 42.0, 34.0), false);
        self.app_switch(g, p, hits, R::new(x0 + iw - 34.0, M + 14.0, 34.0, 34.0));
        self.app_foot(g, p, hits, foot);
        let (top, bot) = (M + 58.0, foot.y - 4.0);
        let found: Vec<usize> = if query(p).is_empty() { vec![] } else { sections(&all, query(p), 1, &self.cfg, &self.used, now()).into_iter().flat_map(|s| s.1).collect() };
        let ids = if query(p).is_empty() { cats.get(sel).map(|c| &c.3[..]).unwrap_or(&[]) } else { &found };
        if ids.is_empty() { g.text(if own.contains(&sel) && query(p).is_empty() { t!("group.empty") } else if all.is_empty() { t!("apps.loading") } else { t!("apps.none") }, R::new(x0, top, iw, 80.0), 13.0, false, Al::C, g.fg2()); }
        let cols = (iw / 104.0).floor().max(1.0) as usize;
        let (cw, ch) = (iw / cols as f32, 94.0);
        g.clip(Some(R::new(M, top, w, bot - top)));
        for (i, k) in ids.iter().enumerate() {
            let r = R::new(x0 + (i % cols) as f32 * cw, top - p.scroll + (i / cols) as f32 * ch, cw, ch);
            self.app_cell(g, hits, &all[*k], r, false, 46.0, (my >= top && my < bot && r.has(mx, my)) || (i == 0 && !query(p).is_empty()), (top, bot));
        }
        g.clip(None);
        let max = (ids.len().div_ceil(cols) as f32 * ch - (bot - top)).max(0.0);
        scrollbar(g, M + w - 9.0, top, bot, p.scroll, max);
        (w, h, max)
    }

    /// macOS 15 启动台（Launchpad）：全屏模糊深色磨砂 + 顶部居中极简搜索框 + 7列大图标分页 + 底部圆点指示器
    fn apps_launchpad(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>) -> (f32, f32, f32) {
        let (mx, my) = p.mouse;
        let c = self.cfg.o;
        let (sw, sh) = ((self.screen.right - self.screen.left) as f32 / self.scale, (self.screen.bottom - self.screen.top) as f32 / self.scale);
        // 点空白处关闭启动台
        hits.push((R::new(0.0, 0.0, sw, sh), Act::Keys(vec![])));

        // 顶部居中极简透明磨砂搜索框
        let sb_w = 264.0f32.min(sw * 0.45);
        let sb_h = 30.0;
        let s = R::new((sw - sb_w) / 2.0, (sh * 0.052).max(c.bar_top() + 18.0), sb_w, sb_h);
        g.fill(s, 7.0, rgba(0xFFFFFF, 0.14));
        g.stroke(s.inset(0.5), 7.0, rgba(0xFFFFFF, if p.query.is_empty() { 0.28 } else { 0.48 }), 1.0);
        hits.push((s, Act::AppsFocus));
        let f = 13.0;
        if p.query.is_empty() {
            let ph = "搜索";
            let pw = g.width(ph, f, false);
            let total = 18.0 + pw;
            let sx = s.x + (s.w - total) / 2.0;
            g.glyph(0xE721, R::new(sx, s.y, 16.0, s.h), 12.0, rgba(0xFFFFFF, 0.72));
            g.text(ph, R::new(sx + 18.0, s.y, pw + 2.0, s.h), f, false, Al::L, rgba(0xFFFFFF, 0.72));
            self.caret.set((sx + 18.0, s.y + 7.0));
        } else {
            g.glyph(0xE721, R::new(s.x + 8.0, s.y, 18.0, s.h), 12.0, rgba(0xFFFFFF, 0.78));
            let lead = 30.0;
            let mut q = &p.query[..];
            while g.width(q, f, false) > s.w - lead - 30.0 {
                let mut ch = q.chars();
                ch.next();
                q = ch.as_str();
            }
            let qw = g.width(q, f, false);
            g.text(q, R::new(s.x + lead, s.y, s.w - lead - 28.0, s.h), f, false, Al::L, rgba(0xFFFFFF, 0.96));
            let cx = s.x + lead + qw + 1.0;
            g.fill(R::new(cx, s.y + 7.0, 1.4, s.h - 14.0), 0.0, rgba(0xFFFFFF, 0.90));
            self.caret.set((cx, s.y + 7.0));
            let clr = R::new(s.x + s.w - 25.0, s.y + (s.h - 18.0) / 2.0, 18.0, 18.0);
            g.circle(clr.x + 9.0, clr.y + 9.0, 7.5, rgba(0xFFFFFF, if clr.has(mx, my) { 0.36 } else { 0.22 }));
            g.glyph(0xE711, clr, 8.0, rgba(0xFFFFFF, 0.95));
            hits.push((clr, Act::AppsClear));
        }

        // 右上角低调切换样式按钮
        let sw_btn = R::new(sw - (sw * 0.055).max(24.0) - 28.0, s.y + 1.0, 28.0, 28.0);
        g.fill(sw_btn, 7.0, rgba(0xFFFFFF, if sw_btn.has(mx, my) { 0.22 } else { 0.08 }));
        g.glyph(0xF0E2, sw_btn, 13.0, rgba(0xFFFFFF, if sw_btn.has(mx, my) { 0.95 } else { 0.65 }));
        hits.push((sw_btn, Act::AppsViews));

        // 扁平应用列表（全部应用 / 搜索过滤）
        let all = APPS.lock().unwrap();
        let secs = sections(&all, &p.query, 1, &self.cfg, &self.used, now());
        let ids: Vec<usize> = secs.into_iter().flat_map(|(_, v)| v).collect();

        let pad_x = (sw * 0.115).max(68.0);
        let gw = (sw - 2.0 * pad_x).max(320.0);
        let top = s.y + s.h + (sh * 0.042).max(26.0);
        let bot = sh - self.floor(false) - 56.0;
        let vh = (bot - top).max(200.0);

        if ids.is_empty() {
            let msg = if all.is_empty() { "正在载入…" } else if !p.query.is_empty() { "没有找到应用" } else { "没有应用" };
            g.text(msg, R::new(0.0, top, sw, vh * 0.6), 14.0, false, Al::C, rgba(0xFFFFFF, 0.72));
            return (sw - 2.0 * M, sh - 2.0 * M, 0.0);
        }

        let cols: usize = if gw >= 960.0 { 7 } else if gw >= 680.0 { 6 } else { 5 };
        let ic = c.apps_icon.clamp(68.0, 88.0).max(74.0);
        let max_rows = (vh / (ic + 56.0)).floor().clamp(3.0, 5.0) as usize;
        let per_page = (cols * max_rows).max(1);
        let pages = ids.len().div_ceil(per_page).max(1);
        let page = if !p.query.is_empty() { 0 } else { p.tab.min(pages - 1) };
        let start = (page * per_page).min(ids.len());
        let end = (start + per_page).min(ids.len());
        let slice = &ids[start..end];

        let cw = gw / cols as f32;
        let ch = (vh / max_rows as f32).min(ic + 78.0);

        for (i, &idx) in slice.iter().enumerate() {
            let a = &all[idx];
            let r = R::new(pad_x + (i % cols) as f32 * cw, top + (i / cols) as f32 * ch, cw, ch);
            let hot = my >= top && my < bot && r.has(mx, my);
            let first_hit = i == 0 && !p.query.is_empty();
            let q = R::new(r.x + (r.w - ic) / 2.0, r.y + 8.0, ic, ic);

            // macOS 启动台无丑陋灰框，仅在搜索首项给柔和半透明高光，悬停时图标轻盈微放大
            if first_hit {
                g.fill(r.inset(6.0), 16.0, rgba(0xFFFFFF, 0.14));
            }
            let iq = if g.dry.get() {
                q
            } else {
                let at = (r.x as i32, r.y as i32);
                let mut v = self.lift.borrow_mut();
                let k = match v.iter().position(|l| l.at == at && l.name == a.target) {
                    Some(j) => { v[j].hot = hot; v[j].x }
                    None if hot => { let x = crate::sys::saver() as u8 as f32; v.push(Lift { at, name: a.target.clone(), x, v: 0.0, hot }); x }
                    None => 0.0,
                };
                let w = q.w * (1.0 + 0.07 * k);
                R::new(q.x + (q.w - w) / 2.0, q.y + (q.h - w) / 2.0 - 2.0 * k, w, w)
            };
            self.app_icon(g, a, iq);

            if c.apps_names {
                let lr = R::new(r.x + 6.0, q.y + ic + 10.0, r.w - 12.0, 22.0);
                // 柔和深色投影保证任意壁纸上纯白名称都锐利可读
                g.text(&a.name, R::new(lr.x, lr.y + 1.0, lr.w, lr.h), 12.5, false, Al::C, rgba(0x000000, 0.55));
                g.text(&a.name, lr, 12.5, false, Al::C, rgba(0xFFFFFF, 0.96));
            }
            hits.push((r, Act::App(a.target.clone())));
        }

        // 底部居中 macOS 分页圆点（点圆点直达，滚轮/左右方向键翻页）
        if p.query.is_empty() && pages >= 1 {
            let dot_y = bot + 22.0;
            let gap = 18.0;
            let dx0 = (sw - (pages as f32 - 1.0) * gap) / 2.0;
            for k in 0..pages {
                let cx = dx0 + k as f32 * gap;
                let on = k == page;
                let hr = R::new(cx - 9.0, dot_y - 10.0, 18.0, 20.0);
                let col = if on {
                    rgba(0xFFFFFF, 0.96)
                } else if hr.has(mx, my) {
                    rgba(0xFFFFFF, 0.68)
                } else {
                    rgba(0xFFFFFF, 0.34)
                };
                g.circle(cx, dot_y, if on { 4.2 } else { 3.5 }, col);
                hits.push((hr, Act::Tab(k)));
            }
        }

        (sw - 2.0 * M, sh - 2.0 * M, (pages.saturating_sub(1)) as f32)
    }

    /// 网格、列表、全屏、紧凑列表
    fn apps_plain(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>) -> (f32, f32, f32) {
        let (mx, my) = p.mouse;
        let mut c = self.cfg.o;
        let slim = c.apps_view == 5;
        if slim { (c.apps_w, c.apps_h) = (340.0, 620.0); }
        let (sw, sh) = ((self.screen.right - self.screen.left) as f32 / self.scale, (self.screen.bottom - self.screen.top) as f32 / self.scale);
        let (full, rows) = (c.apps_view == 2, c.apps_view == 1 || slim);
        let room = self.app_room();
        let (w, h) = if full { (sw - 2.0 * M, sh - 2.0 * M) } else { (c.apps_w.min(room.0), c.apps_h.min(room.1)) };
        // 全屏时点空白处关闭
        if full { hits.push((R::new(0.0, 0.0, sw, sh), Act::Keys(vec![]))); }
        let pad = if full { (w * 0.12).max(24.0) } else { 20.0 };
        let (x0, iw) = (M + pad, w - 2.0 * pad);
        let y0 = M + if full { (h * 0.06).max(c.bar_top()) } else { 16.0 };

        // 搜索框与分类；窄面板分两行
        let tw = 320.0f32.min(iw);
        let wide = iw >= 600.0;
        let s = if full { R::new(M + w / 2.0 - 190.0, y0, 340.0, 34.0) } else { R::new(x0, y0, if wide { iw - tw - 58.0 } else { iw - 42.0 }, 34.0) };
        let t = if full { R::new(M + (w - tw) / 2.0, y0 + 48.0, tw, 30.0) } else if wide { R::new(x0 + iw - tw, y0 + 2.0, tw, 30.0) } else { R::new(x0 + (iw - tw) / 2.0, y0 + 44.0, tw, 30.0) };
        self.app_search(g, p, hits, s, false);
        self.app_switch(g, p, hits, R::new(s.x + s.w + 8.0, y0, 34.0, 34.0));

        g.fill(t, 15.0, g.track());
        for (i, n) in TABS.map(tr).into_iter().enumerate() {
            let r = R::new(t.x + i as f32 * tw / 5.0, t.y, tw / 5.0, 30.0);
            let on = query(p).is_empty() && c.apps_tab == i as u8;
            if on { g.knob(r.inset(2.0)); } else if r.has(mx, my) { g.fill(r.inset(2.0), 13.0, g.hover()); }
            g.text(n, r, 12.5, on, Al::C, if on { g.on_knob() } else { g.fg() });
            hits.push((r, Act::AppsTab(i as u8)));
        }

        let top = if wide && !full { s.y + 46.0 } else { t.y + 42.0 };
        let vh = M + h - top - if full { self.floor(false) } else { 8.0 };
        let all = self.apps_all();
        let v = self.shelves(&all, query(p));
        if v.is_empty() {
            let m = if c.apps_tab == 4 && query(p).is_empty() { t!("group.none") } else if all.is_empty() { t!("apps.loading") } else if !query(p).is_empty() { t!("apps.none") } else if c.apps_tab == 0 { t!("apps.unused") } else { t!("apps.empty") };
            g.text(m, R::new(M, top, w, 100.0), 13.0, false, Al::C, g.fg2());
        }
        // 字母分类时右侧留出索引条
        let strip = c.apps_tab == 2 && query(p).is_empty() && v.len() > 1;
        let gw = iw - if strip { 20.0 } else { 0.0 };
        let ic = if rows { 30.0 } else { c.apps_icon };
        let cols = if rows { gw / 220.0 } else { gw / (ic + if c.apps_names { 48.0 } else { 26.0 }) }.floor().max(1.0) as usize;
        let cw = gw / cols as f32;
        let ch = if rows { 44.0 } else if c.apps_names { ic + 52.0 } else { ic + 24.0 };
        let has = R::new(M, top, w, vh).has(mx, my);
        let mut y = top - p.scroll;
        let mut jump = vec![];
        let own = c.apps_tab == 4 && query(p).is_empty();
        g.clip(Some(R::new(M, top, w, vh)));
        for (k, (title, ids)) in v.iter().enumerate() {
            jump.push((title.clone(), y + p.scroll - top));
            if !title.is_empty() {
                if y + 30.0 > top && y < top + vh {
                    g.text(title, R::new(x0 + 6.0, y, 200.0, 30.0), 13.0, true, Al::L, g.fg());
                    let tx = x0 + 16.0 + g.width(title, 13.0, true);
                    g.fill(R::new(tx, y + 15.0, x0 + gw - 6.0 - tx - if own { 30.0 } else { 0.0 }, 0.8), 0.0, g.line());
                    if own { self.group_plus(g, p, hits, title, R::new(x0 + gw - 30.0, y + 3.0, 24.0, 24.0), (top, top + vh)); }
                }
                y += 30.0;
            }
            if own && ids.is_empty() { g.text(t!("group.empty"), R::new(x0 + 6.0, y, gw - 12.0, 30.0), 12.0, false, Al::L, g.fg2()); y += 34.0; }
            for (i, a) in ids.iter().map(|i| &all[*i]).enumerate() {
                let r = R::new(x0 + (i % cols) as f32 * cw, y + (i / cols) as f32 * ch, cw, ch);
                // 搜索时高亮第一个，回车即打开
                self.app_cell(g, hits, a, r, rows, ic, (has && r.has(mx, my)) || (k == 0 && i == 0 && !query(p).is_empty()), (top, top + vh));
            }
            y += ids.len().div_ceil(cols) as f32 * ch + if title.is_empty() { 0.0 } else { 6.0 };
        }
        if own {
            if v.is_empty() { y += 76.0; }
            self.group_add(g, p, hits, R::new(x0 + (gw - 120.0) / 2.0, y + 6.0, 120.0, 28.0), (top, top + vh));
            y += 42.0;
        }
        g.clip(None);
        let max = (y + p.scroll - top - vh).max(0.0);
        if strip {
            let lh = ((vh - 8.0) / jump.len() as f32).min(17.0);
            let y1 = top + (vh - lh * jump.len() as f32) / 2.0;
            for (i, (l, at)) in jump.iter().enumerate() {
                let r = R::new(x0 + iw - 16.0, y1 + i as f32 * lh, 20.0, lh);
                let on = r.has(mx, my);
                if on { g.circle(r.x + 10.0, r.y + lh / 2.0, 8.5, g.accent); }
                g.text(l, r, 10.5, true, Al::C, if on { rgba(0xFFFFFF, 1.0) } else { g.fg2() });
                hits.push((r, Act::AppsJump(at.min(max))));
            }
        }
        scrollbar(g, M + w - 8.0, top, top + vh, p.scroll, max);
        (w, h, max)
    }
}

fn scrollbar(g: &Gfx, x: f32, top: f32, bot: f32, at: f32, max: f32) {
    if max <= 0.0 { return; }
    let vh = bot - top;
    let k = vh / (vh + max);
    g.fill(R::new(x, top + (vh * (1.0 - k)) * at / max, 4.0, vh * k - 6.0), 2.0, g.fg2());
}

#[cfg(test)]
mod tests {
    use super::*;
    fn it(n: &str, id: &str, p: &str, a: &str) -> Item { Item::new(n, id, p, a) }

    #[test]
    fn lift() {
        for (bouncy, over) in [(false, 1.03..1.15), (true, 1.25..1.55)] {
            let mut l = Lift { at: (0, 0), name: String::new(), x: 0.0, v: 0.0, hot: true };
            let (mut top, mut n) = (0f32, 0);
            while l.moving() && n < 200 { l.step(1.0 / 60.0, bouncy); top = top.max(l.x); n += 1; }
            assert!(over.contains(&top) && n < 80 && l.x == 1.0, "{bouncy} 最高 {top} 帧数 {n}");
            l.hot = false;
            n = 0;
            while l.moving() { l.step(1.0 / 60.0, bouncy); assert!(l.x > -0.01); n += 1; }
            assert!(n < 40 && l.x == 0.0);
        }
    }
    #[test]
    fn tiers() {
        let t = |n: &str, id: &str, p: &str, a: &str| it(n, id, p, a).tier;
        // 正常应用
        assert_eq!(t("微信", "D:\\soft\\Weixin\\Weixin.exe", "D:\\soft\\Weixin\\Weixin.exe", ""), 0);
        assert_eq!(t("Google Chrome", "Chrome", "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe", "--source-shortcut-location=start-menu"), 0);
        assert_eq!(t("获取帮助", "Microsoft.GetHelp_8wekyb3d8bbwe!App", "", ""), 0);
        assert_eq!(t("文件资源管理器", "Microsoft.Windows.Explorer", "::{52205FD8-5DFB-447D-801A-D0B52F2E83E1}", ""), 0);
        assert_eq!(t("任务管理器", "Microsoft.AutoGenerated.{5E8F}", "C:\\Windows\\system32\\taskmgr.exe", "/7"), 0);
        // 管理工具
        assert_eq!(t("服务", "{1AC1}\\services.msc", "C:\\Windows\\system32\\services.msc", ""), 1);
        assert_eq!(t("Delete ALL TAP virtual ethernet adapters", "{6D80}\\deltapall.bat", "C:\\Program Files\\TAP-Windows\\bin\\deltapall.bat", ""), 1);
        // 杂项
        for (n, p, a) in [
            ("Uninstall", "D:\\soft\\dbeaver\\Uninstall.exe", ""), ("Uninstall nvm", "D:\\soft\\nvm\\unins000.exe", ""), ("卸载 腾讯会议", "D:\\soft\\WeMeetUninstall.exe", ""),
            ("FinalShell网站", "http://www.hostbuf.com/", ""), ("Website", "D:\\soft\\AnyVid\\AnyVid.url", ""), ("PuTTY Manual", "C:\\PuTTY\\putty.chm", ""),
            ("OpenVPN log file directory", "C:\\Program Files\\OpenVPN\\log", ""), ("Python 3.8 Manuals", "C:\\Windows\\hh.exe", "D:\\soft\\python389.chm"),
            ("Windows Software Development Kit", "C:\\Windows\\explorer.exe", "\"C:\\Program Files (x86)\\Windows Kits\\10\\\""),
        ] { assert_eq!(t(n, "x\\y", p, a), 2, "{n}"); }
        // 附属入口
        let mk = |n: &str, a: &str| (it(n, n, "D:\\QQMusic.exe", a), "D:\\QQMusic.exe".to_string(), a.to_string());
        let mut v = [mk("QQ音乐", ""), mk("听歌识曲", "-songrecognition")];
        demote(&mut v);
        assert_eq!((v[0].0.tier, v[1].0.tier), (0, 1));
    }

    #[test]
    fn kinds() {
        for (n, id, p, k) in [
            ("ChatGPT", "OpenAI.Codex_2p2!App", "", 0), ("豆包", "Doubao.ChatApp", "D:\\Doubao.exe", 0), ("微信", "D:\\Weixin.exe", "D:\\Weixin.exe", 1), ("微信输入法", "x", "C:\\wetype_update.exe", 7),
            ("QQ音乐", "D:\\QQMusic.exe", "D:\\QQMusic.exe", 5), ("Word", "Microsoft.Office.WINWORD.EXE.15", "C:\\WINWORD.EXE", 2), ("Google Chrome", "Chrome", "C:\\chrome.exe", 3),
            ("OpenVPN GUI", "{6D80}\\openvpn-gui.exe", "C:\\openvpn-gui.exe", 3), ("PyCharm 2026.3.2", "D:\\pycharm64.exe", "D:\\pycharm64.exe", 4), ("Steam", "D:\\Steam.exe", "D:\\Steam.exe", 6),
            ("Microsoft Store", "Microsoft.WindowsStore_8wekyb3d8bbwe!App", "", 7), ("空间归档", "top.ehre.qzonearchive", "D:\\qzonearchive.exe", 8),
        ] { assert_eq!(KINDS[it(n, id, p, "").kind as usize], KINDS[k], "{n}"); }
    }

    #[test]
    fn pinyin() {
        for (s, p) in [("微信", "wx"), ("钉钉", "dd"), ("飞书", "fs"), ("计算器", "jsq"), ("青椒云电脑", "qjydn"), ("夸克", "kk"), ("QQ音乐", "qqyl"), ("阿里", "al"), ("座", "z"), ("Git Bash", "gitbash")] { assert_eq!(initials(s), p, "{s}"); }
        assert_eq!((it("微信", "a", "", "").letter(), it("7-Zip", "a", "", "").letter()), ('W', '#'));
    }

    #[test]
    fn views() {
        let all = [it("Chrome", "Chrome", "", ""), it("服务", "s\\a", "C:\\Windows\\services.msc", ""), it("微信", "wx", "", ""), it("卸载", "u\\a", "D:\\uninst.exe", ""), it("Word", "word", "", "")];
        let mut c = Config::default();
        let mut used = Used::new();
        used.insert("wx".into(), (50, 100 * DAY));
        used.insert("chrome".into(), (3, 200 * DAY));
        let s = |c: &Config, q: &str, tab: u8| sections(&all, q, tab, c, &used, 200 * DAY);
        assert_eq!(s(&c, "", 1), [(String::new(), vec![0, 2, 4])]);
        // 最近使用按时间，经常使用按次数与新近程度
        assert_eq!(s(&c, "", 0), [("最近使用".into(), vec![0, 2]), ("经常使用".into(), vec![2, 0])]);
        assert_eq!(s(&c, "", 2), [("C".into(), vec![0]), ("W".into(), vec![2, 4])]);
        assert_eq!(s(&c, "wx", 1)[0].1, [2]);
        assert_eq!(s(&c, "w", 1)[0].1, [4, 2]);
        assert_eq!((s(&c, "weixin", 1), s(&c, "微信", 1)), (s(&c, "wx", 1), s(&c, "wx", 1)));
        // 旧版缓存没有全拼，首字母仍能用
        let old = Item::unpack("微信".into(), "x".into(), "01wx");
        assert_eq!((rank(&old, "wx"), rank(&old, "weixin")), (Some(2), None));
        // 管理工具能搜到，卸载程序搜不到
        assert_eq!(s(&c, "服务", 1)[0].1, [1]);
        assert!(s(&c, "卸载", 1).is_empty());
        c.hidden.push(all[0].target.clone());
        c.kinds.push((all[4].target.clone(), 6));
        assert_eq!(s(&c, "", 3), [("社交沟通".into(), vec![2]), ("游戏".into(), vec![4])]);
        // 分组：空的也列出；文件只在分组和搜索里出现
        c.group_new("空");
        c.group_put("工作", "D:\\报告 2026.docx");
        c.group_put("工作", &all[2].target);
        let mut more = all.to_vec();
        more.push(Item::file("D:\\报告 2026.docx"));
        let g = |q: &str, tab: u8| sections(&more, q, tab, &c, &used, 200 * DAY);
        assert_eq!(g("", 4), [("空".into(), vec![]), ("工作".into(), vec![5, 2])]);
        // 勾选应用时不混进文件
        assert_eq!((choices(&more, "", &c, &used), choices(&more, "baogao", &c, &used), choices(&more, "wx", &c, &used)), (vec![2, 4], vec![], vec![2]));
        assert_eq!((g("baogao", 1), g("", 1)), (vec![(String::new(), vec![5])], vec![(String::new(), vec![2, 4])]));
        (c.apps_tools, c.apps_junk) = (true, true);
        assert_eq!(s(&c, "", 1)[0].1, [1, 2, 3, 4]);
    }

    #[test]
    fn files() {
        for (p, n) in [("D:\\a\\报告.docx", "报告.docx"), ("C:\\x\\微信.LNK", "微信"), ("D:\\", "D:\\"), ("D:\\项目\\", "项目"), ("\\\\nas\\共享", "共享")] { assert_eq!(Item::file(p).name, n); }
    }

    #[test]
    fn cache() {
        let v = vec![it("微信", "wx", "", ""), it("无图标", "none", "", ""), it("新装", "new", "", "")];
        let fresh = HashMap::from([(v[0].target.clone(), Some((2u32, vec![7u8; 16]))), (v[1].target.clone(), None)]);
        let b = Cache::pack(true, &v, None, &fresh);
        let (w, c) = Cache::parse(b.clone(), true).unwrap();
        assert_eq!(w, v);
        assert_eq!(c.get(&v[0].target), Some((2, &[7u8; 16][..])));
        // 没取到图标的不缓存，下次重试
        assert!(c.get(&v[1].target).is_none() && c.get(&v[2].target).is_none());
        // 卸载的应用从缓存中去掉，其余沿用旧图标
        let (_, d) = Cache::parse(Cache::pack(true, &v[..1], Some(&c), &HashMap::new()), true).unwrap();
        assert!(d.get(&v[0].target).is_some());
        let (_, d) = Cache::parse(Cache::pack(true, &v[1..], Some(&c), &HashMap::new()), true).unwrap();
        assert!(d.get(&v[0].target).is_none());
        // 样式不符或文件残缺都当作没有缓存
        assert!(Cache::parse(b.clone(), false).is_none());
        assert!(Cache::parse(b[..b.len() - 1].to_vec(), true).is_none());
        assert!(Cache::parse(vec![], true).is_none());
    }

    #[test]
    fn scale() {
        assert_eq!(shrink((4, vec![200; 64]), 2), (2, vec![200; 16]));
        assert_eq!(shrink((2, vec![9; 16]), 5).0, 2);
        assert!(shrink((256, vec![100; 256 * 256 * 4]), 97).1.iter().all(|b| *b == 100));
    }
    #[test]
    fn usage() {
        assert_eq!(rot13("Puebzr"), "Chrome");
        assert_eq!(parse_used("3|99|a|b\nbad\n"), HashMap::from([("a|b".to_string(), (3, 99))]));
    }
}
