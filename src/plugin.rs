//! 插件：plugins\<标识>\plugin.ini。
//! 两种写法：① 只用内置变量，由本进程按需取值，不启动任何进程；
//! ② run=命令，定时运行后读取输出即结束，平时不占内存。
//! 每次运行都在作业对象中：限内存、限 CPU、低优先级、超时连同子进程一起结束；所有插件排队执行，同一时刻最多一个。
use crate::panel::El;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::core::{HSTRING, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Security::SECURITY_ATTRIBUTES;
use windows::Win32::Storage::FileSystem::ReadFile;
use windows::Win32::System::JobObjects::*;
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

/// 输出上限；也是管道缓冲大小，写得更多的插件会被当作超时
const OUT: usize = 64 * 1024;
const MENU: usize = 30;
/// 提供给脚本的能力版本（环境变量 DESKGLAZE_API）：2 起有 notify、wake 和 {left:…}
const API: &str = "2";
/// 两次 wake 至少隔这么久：写了过去的时间也不会一直跑
const WAKE_GAP: Duration = Duration::from_secs(5);
/// 每个插件十分钟内最多弹几条提醒
const SAYS: usize = 5;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line { pub text: String, pub icon: u32, pub mac_icon: String, pub color: Option<u32>, pub open: String, pub args: String, pub refresh: bool, pub sep: bool, /** 0..100 */ pub value: Option<u8> }

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub enum Place { #[default] Bar, Dock, Island, Clock }

/// 设置控件；plugin.ini 里写 set=键 | 名称 | 类型 参数…
#[derive(Clone, Debug, PartialEq)]
pub enum Ctl { Switch, Slider { lo: f32, hi: f32, step: f32, unit: String }, Choice(Vec<(String, String)>), Color, Text }
#[derive(Clone, Debug, PartialEq)]
pub struct Field { pub key: String, pub name: String, pub ctl: Ctl, pub def: String }

/// switch 1 ／ slider 最小 最大 步长 默认 单位 ／ choice 名称:值; 名称:值（首个为默认）／ color #0A84FF ／ text 默认内容
fn field(s: &str) -> Option<Field> {
    let mut p = s.splitn(3, '|').map(str::trim);
    let (key, name, spec) = (p.next()?, p.next()?, p.next()?);
    if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') { return None; }
    let (t, a) = spec.split_once(' ').map(|(t, a)| (t, a.trim())).unwrap_or((spec, ""));
    let (ctl, def) = match t {
        "switch" => (Ctl::Switch, if a == "1" { "1" } else { "0" }.to_string()),
        "slider" => {
            let v: Vec<&str> = a.split_whitespace().collect();
            let n = |i: usize| v.get(i).and_then(|x| x.parse::<f32>().ok()).filter(|x| x.is_finite());
            let (lo, hi, step, def) = (n(0)?, n(1)?, n(2)?, n(3)?);
            if hi <= lo || step <= 0.0 { return None; }
            (Ctl::Slider { lo, hi, step, unit: v.get(4..).unwrap_or(&[]).join(" ") }, format!("{}", def.clamp(lo, hi)))
        }
        "choice" => {
            let v: Vec<(String, String)> = a.split(';').map(|c| { let (n, v) = c.split_once(':').unwrap_or((c, c)); (n.trim().into(), v.trim().into()) }).filter(|c: &(String, String)| !c.0.is_empty()).take(8).collect();
            let d = v.first()?.1.clone();
            (Ctl::Choice(v), d)
        }
        "color" => (Ctl::Color, a.to_string()),
        "text" => (Ctl::Text, a.to_string()),
        _ => return None,
    };
    Some(Field { key: key.into(), name: name.chars().take(40).collect(), ctl, def })
}

const MUSIC: [&str; 6] = ["{music}", "{title}", "{artist}", "{lyric}", "{progress}", "{played}"];

/// 「文字 | icon=E9D9 color=#FF0000 open="…" args="…" refresh」；竖线后没有可识别的参数时整行都是文字
pub fn line(s: &str) -> Line {
    let s = s.trim();
    if s == "---" { return Line { sep: true, ..Default::default() }; }
    let clean = |t: &str| t.trim().chars().filter(|c| !c.is_control()).take(80).collect::<String>();
    let plain = || Line { text: clean(s), ..Default::default() };
    let Some((t, p)) = s.rsplit_once('|') else { return plain() };
    let Some(v) = opts(p).filter(|v| !v.is_empty()) else { return plain() };
    let mut l = Line { text: clean(t), ..Default::default() };
    for (k, v) in v {
        match k.as_str() {
            "icon" => if let Some(n) = v.strip_prefix("mac:") { l.mac_icon = n.trim().into(); l.icon = 0; } else { l.icon = hex(v).unwrap_or(0); l.mac_icon.clear(); },
            "color" => l.color = hex(v),
            "open" => l.open = v.into(),
            "args" => l.args = v.into(),
            "refresh" => l.refresh = true,
            "value" => l.value = v.parse::<f32>().ok().map(|v| v.clamp(0.0, 100.0) as u8),
            _ => return plain(),
        }
    }
    l
}
/// 「键=值 键="值" 键」；不是这种格式返回 None
pub fn opts(mut p: &str) -> Option<Vec<(String, &str)>> {
    let mut o = vec![];
    while !p.trim_start().is_empty() {
        p = p.trim_start();
        let k: String = p.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
        p = &p[k.len()..];
        if k.is_empty() { return None; }
        let mut v = "";
        if let Some(r) = p.strip_prefix('=') {
            let (q, r) = match r.strip_prefix('"') { Some(r) => ('"', r), None => (' ', r) };
            let e = r.find(q).unwrap_or(r.len());
            v = &r[..e];
            p = r.get(e + 1..).unwrap_or("");
        }
        o.push((k, v));
    }
    Some(o)
}
pub fn hex(s: &str) -> Option<u32> { u32::from_str_radix(s.trim_start_matches('#'), 16).ok().filter(|x| *x <= 0xFFFFFF) }

/// Unix 时间，毫秒
fn unix() -> u64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64) }
/// 到下一个整秒的毫秒数，多等一点保证已经过了
fn to_second(now: u64) -> u64 { 1005 - now % 1000 }
/// 代入 {left:截止}（剩余时间）和 {left:截止:总秒数}（剩余百分比），返回文字和最晚的截止时刻。
/// 脚本输出里只认这一种，其他花括号原样保留
fn left(s: &str, now: u64) -> (String, u64) {
    let (mut o, mut r, mut last) = (String::new(), s, 0);
    while let Some(i) = r.find("{left:") {
        o += &r[..i];
        r = &r[i..];
        let v = r.find('}').and_then(|e| {
            let (end, all) = match r[6..e].split_once(':') { Some((a, b)) => (a, Some(b.parse::<u64>().ok().filter(|b| *b > 0)?)), None => (&r[6..e], None) };
            Some((e, end.parse::<u64>().ok()?, all))
        });
        let Some((e, end, all)) = v else { o.push('{'); r = &r[1..]; continue };
        let n = end.saturating_sub(now);
        o += &match all {
            Some(all) => format!("{:.1}", (n as f64 * 100.0 / all as f64).min(100.0)),
            None if n >= 3600 => format!("{}:{:02}:{:02}", n / 3600, n / 60 % 60, n % 60),
            None => format!("{:02}:{:02}", n / 60, n % 60),
        };
        last = last.max(end);
        r = &r[e + 1..];
    }
    (o + r, last)
}
/// 十分钟内还没弹够就记一次并放行
fn may_say(v: &mut Vec<Instant>, now: Instant) -> bool {
    v.retain(|t| now.saturating_duration_since(*t) < Duration::from_secs(600));
    let ok = v.len() < SAYS;
    if ok { v.push(now); }
    ok
}

/// 输出 → (顶栏内容, 菜单, 面板, 提醒, 下次唤醒)。第一个「---」之前的首个非空行显示在顶栏，之后是菜单；「===」之后是面板，
/// 其中 notify、wake 两种行不显示，写了多行时以最后一行为准
fn parse_out(s: &str) -> (Line, Vec<Line>, Vec<El>, Option<El>, u64) {
    let mut it = s.lines();
    let head: Vec<&str> = it.by_ref().take_while(|l| l.trim() != "===").collect();
    let (mut say, mut wake, mut rest) = (None, 0, vec![]);
    for l in it {
        match l.trim().split_once(char::is_whitespace) {
            Some(("notify", t)) => say = crate::panel::el(&format!("title {t}")).filter(|e| !e.text.is_empty()),
            Some(("wake", t)) => wake = t.trim().parse().unwrap_or(0),
            _ => rest.push(l),
        }
    }
    let ui = crate::panel::parse(rest.into_iter());
    let (mut bar, mut menu, mut below) = (None, vec![], false);
    for l in head.into_iter().map(line) {
        if below { if menu.len() < MENU && (l.sep || !l.text.is_empty()) { menu.push(l); } }
        else if l.sep { below = true; }
        else if bar.is_none() && (!l.text.is_empty() || l.icon != 0) { bar = Some(l); }
    }
    (bar.unwrap_or_default(), menu, ui, say, wake)
}

#[derive(Clone, Default)]
pub struct Plugin {
    pub id: String,
    src: String,
    pub dir: PathBuf,
    pub fields: Vec<Field>,
    color: Option<u32>,
    /// 灵动岛打开了哪些功能：清单里的 flash_名称=1
    pub feats: Vec<String>,
    /// 清单里的 opt_名称=值
    pub opts: Vec<(String, String)>,
    pub name: String,
    pub desc: String,
    icon: u32,
    mac_icon: String,
    pub click: String,
    text: String,
    sub_t: String,
    value: String,
    /// 小字（Dock 小组件的第二行）
    pub sub: String,
    pub place: Place,
    pub anim: bool,
    pub cover: bool,
    online: bool,
    pub run: String,
    /// 点击时打开的面板：monitor 是内置的资源监视，custom 由插件自己描述
    pub panel: String,
    pub width: f32,
    /// 清单里 ui= 写的面板（含变量）、算好变量的、脚本输出的
    ui_t: Vec<El>,
    live: Vec<El>,
    ui: Vec<El>,
    /// 排队等着执行的面板动作：(动作, 输入框文字)
    acts: VecDeque<(String, String)>,
    acting: bool,
    ran: Option<Instant>,
    every: u32,
    timeout: u32,
    memory: u32,
    base: Vec<Line>,
    pub on: bool,
    pub bar: Line,
    menu: Vec<Line>,
    next: Option<Instant>,
    /// 含 {left:…} 的原文；没有倒计时就是空的。bar、ui 里放的是算好的
    raw: String,
    raw_ui: Vec<El>,
    /// 顶栏文字里的倒计时到什么时候
    until: u64,
    /// 脚本要求的下次运行时刻（Unix 秒），0 没有；上次因此运行的时间；这次是不是因此运行的
    wake: u64,
    woke: Option<Instant>,
    waking: bool,
    /// 提醒的图标，以及最近弹过的时间
    pub say_icon: u32,
    said: Vec<Instant>,
    busy: bool,
    warm: bool,
    fails: u32,
    pub err: String,
}

impl Plugin {
    fn parse(id: &str, dir: PathBuf, src: String, sets: &[(String, String, String)]) -> Plugin { Self::parse_in(crate::lang::code(), id, dir, src, sets) }
    fn parse_in(code: &str, id: &str, dir: PathBuf, src: String, sets: &[(String, String, String)]) -> Plugin {
        let mut p = Plugin { id: id.into(), name: id.into(), timeout: 10, memory: 128, width: 320.0, feats: vec!["volume".into(), "power".into(), "hist".into()], dir, ..Default::default() };
        let lines = || src.trim_start_matches('\u{feff}').lines().filter(|l| !l.starts_with('#')).filter_map(|l| l.split_once('=')).map(|(k, v)| (k.trim(), v.trim()));
        // name.en= 这样的行是某种语言的写法，有当前语言的就用它，其他语言的略过
        let mine = |k: &str| lines().any(|l| l.0.strip_suffix(code).and_then(|x| x.strip_suffix('.')) == Some(k));
        for (_, v) in lines().filter(|l| l.0 == "set") { if p.fields.len() < 32 { p.fields.extend(field(v)); } }
        // set.en 按键名替换同一项，没写的保持原样
        for (_, v) in lines().filter(|l| l.0.strip_prefix("set.") == Some(code)) { if let Some(f) = field(v) { if let Some(x) = p.fields.iter_mut().find(|x| x.key == f.key) { *x = f; } } }
        // {@键} 换成设置的值；去掉引号和控制字符，避免改变命令行或菜单的结构
        let vals: Vec<(String, String)> = p.fields.iter().map(|f| {
            let v = sets.iter().find(|s| s.0 == id && s.1 == f.key).map(|s| &s.2).unwrap_or(&f.def);
            (format!("{{@{}}}", f.key), v.chars().filter(|c| *c != '"' && !c.is_control()).collect())
        }).collect();
        for (k, v) in lines().filter(|l| l.0 != "set") {
            let k = match k.split_once('.') { Some(("set", _)) => continue, Some((k, c)) if c == code => k, Some(_) => continue, None if mine(k) => continue, None => k };
            let mut v = v.to_string();
            for (a, b) in &vals { if v.contains(a.as_str()) { v = v.replace(a.as_str(), b); } }
            let v = v.trim();
            let n = v.parse::<u32>().unwrap_or(0);
            match k {
                "name" => p.name = v.chars().take(40).collect(),
                "desc" => p.desc = v.into(),
                "icon" => if let Some(n) = v.strip_prefix("mac:") { p.mac_icon = n.trim().into(); p.icon = 0; } else { p.icon = hex(v).unwrap_or(0); p.mac_icon.clear(); },
                "click" => p.click = v.into(),
                "text" => p.text = v.into(),
                "sub" => p.sub_t = v.into(),
                "value" => p.value = v.into(),
                "color" => p.color = hex(v),
                _ if k.starts_with("flash_") => { let f = &k[6..]; p.feats.retain(|x| x != f); if v == "1" { p.feats.push(f.into()); } }
                _ if k.starts_with("opt_") => p.opts.push((k[4..].into(), v.into())),
                "anim" => p.anim = v == "bars" || v == "1",
                "cover" => p.cover = v == "1",
                "lyrics" => p.online = v == "online" || v == "1",
                "place" => p.place = match v { "dock" => Place::Dock, "island" => Place::Island, "clock" => Place::Clock, _ => Place::Bar },
                "run" => p.run = v.into(),
                "panel" => p.panel = v.into(),
                "width" => p.width = (n as f32).clamp(220.0, 520.0),
                "ui" => if p.ui_t.len() < crate::panel::MAX { p.ui_t.extend(crate::panel::el(v)) },
                "every" => p.every = v.strip_suffix('m').and_then(|m| m.trim().parse::<u32>().ok()).map(|m| m.saturating_mul(60)).unwrap_or(n),
                "timeout" => p.timeout = n.clamp(1, 60),
                "memory" => p.memory = n.clamp(16, 512),
                "menu" => { let l = line(v); if p.base.len() < MENU && (l.sep || !l.text.is_empty()) { p.base.push(l) } }
                _ => {}
            }
        }
        // 0 = 只运行一次；脚本最快 5 秒一次
        if p.every > 0 { p.every = p.every.clamp(if p.run.is_empty() { 1 } else { 5 }, 86400); }
        p.src = src;
        p
    }
    /// 内容来自正在播放的音乐：由媒体事件驱动，没有音乐时隐藏
    pub fn music(&self) -> bool { self.cover || self.anim || MUSIC.iter().any(|m| self.text.contains(m) || self.sub_t.contains(m) || self.value.contains(m)) }
    pub fn visible(&self) -> bool { self.on && (!self.bar.text.is_empty() || self.bar.icon != 0 || !self.bar.mac_icon.is_empty()) }
    pub fn menu(&self) -> Vec<Line> {
        let d = self.dir.to_string_lossy();
        self.menu.iter().chain(&self.base).map(|l| Line { open: l.open.replace("{dir}", &d), args: l.args.replace("{dir}", &d), ..l.clone() }).collect()
    }
    /// 面板内容：脚本输出的优先
    pub fn els(&self) -> &[El] { if self.ui.is_empty() { &self.live } else { &self.ui } }
    /// 正在等脚本返回面板内容
    pub fn waiting(&self) -> bool { self.acting || !self.acts.is_empty() || self.busy && self.els().is_empty() }
    fn task(&self, act: &str, text: &str) -> Task { Task { id: self.id.clone(), cmd: self.run.clone(), dir: self.dir.clone(), secs: self.timeout, mb: self.memory, act: act.into(), text: text.into() } }
    /// 重算顶栏文字里的剩余时间，返回是否变了
    fn count(&mut self, now: u64) -> bool {
        if self.raw.is_empty() { return false; }
        let (t, end) = left(&self.raw, now / 1000);
        self.until = end;
        let changed = t != self.bar.text;
        self.bar.text = t;
        changed
    }
    /// 重算脚本面板里的剩余时间，返回是否还有没到期的
    fn count_ui(&mut self, now: u64) -> bool {
        if self.raw_ui.is_empty() { return false; }
        let (now, mut end) = (now / 1000, 0);
        let mut f = |s: &str| { let (t, e) = left(s, now); end = end.max(e); t };
        self.ui = self.raw_ui.iter().map(|e| El { text: f(&e.text), right: f(&e.right), sub: f(&e.sub), value: f(&e.value), ..e.clone() }).collect();
        end > now
    }
    /// 离 wake 还有多少毫秒
    fn due(&self, now: u64) -> Option<u64> {
        let gap = self.woke.map_or(0, |t| WAKE_GAP.saturating_sub(t.elapsed()).as_millis() as u64);
        (self.wake > 0).then(|| self.wake.saturating_mul(1000).saturating_sub(now).max(gap))
    }
    fn next_act(&mut self, ui: isize) {
        if self.busy { return; }
        let Some((a, t)) = self.acts.pop_front() else { return };
        (self.busy, self.acting) = (true, true);
        enqueue(self.task(&a, &t), ui);
    }
    fn failed(&mut self, e: String, waking: bool) {
        self.fails += 1;
        self.err = e;
        // 连续失败三次就停下，避免坏插件反复消耗资源；约好的那次没跑成，隔几秒再试
        if self.fails >= 3 { (self.next, self.wake) = (None, 0); self.err = t!("plugin.err.paused", self.err); } else if waking { self.wake = 1; }
        if !self.visible() { self.raw.clear(); self.bar = Line { icon: 0xE7BA, color: Some(0xFF9F0A), ..Default::default() }; }
    }
    fn reset(&mut self) {
        self.ui.clear();
        self.raw_ui.clear();
        self.raw.clear();
        (self.until, self.wake) = (0, 0);
        self.acts.clear();
        self.ran = None;
        self.bar = Line::default();
        self.sub.clear();
        self.menu.clear();
        self.err.clear();
        self.fails = 0;
        self.warm = false;
        self.next = self.on.then(Instant::now);
    }
}

// ---------- 内置变量 ----------

#[derive(Default)]
struct Sampler { cpu: Option<(u64, u64)>, load: u32, cpu_at: Option<Instant>, net: Option<(u32, u64, u64, Instant)>, rate: (f64, f64), as_hwnd: isize, as_probe: Option<Instant>, as_snap: Option<(Instant, Option<(String, String)>)> }

fn speed(b: f64) -> String {
    match b { b if b >= 1e6 => format!("{:.1}M/s", b / 1e6), b if b >= 1e3 => format!("{:.0}K/s", b / 1e3), _ => "0K/s".into() }
}

impl Sampler {
    fn cpu(&mut self) -> u32 {
        // 多个插件共用一次采样
        if self.cpu_at.is_some_and(|t| t.elapsed() < Duration::from_millis(900)) { return self.load; }
        let (mut i, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
        if unsafe { GetSystemTimes(Some(&mut i), Some(&mut k), Some(&mut u)) }.is_err() { return 0; }
        let n = |f: FILETIME| (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64;
        // 内核时间包含空闲时间
        let (idle, all) = (n(i), n(k) + n(u));
        if let Some((a, b)) = self.cpu { if all > b { self.load = (100 - (idle.saturating_sub(a) * 100 / (all - b)).min(100)) as u32; } }
        self.cpu = Some((idle, all));
        self.cpu_at = Some(Instant::now());
        self.load
    }
    fn net(&mut self) -> (f64, f64) {
        use windows::Win32::NetworkManagement::IpHelper::*;
        if self.net.is_some_and(|n| n.3.elapsed() < Duration::from_millis(900)) { return self.rate; }
        let mut idx = 0u32;
        let mut r = MIB_IF_ROW2::default();
        unsafe {
            if GetBestInterface(0x0808_0808, &mut idx) != 0 { return (0.0, 0.0); }
            r.InterfaceIndex = idx;
            if GetIfEntry2(&mut r).is_err() { return (0.0, 0.0); }
        }
        let now = (idx, r.InOctets, r.OutOctets, Instant::now());
        self.rate = match self.net {
            Some(o) if o.0 == idx => { let t = o.3.elapsed().as_secs_f64(); (now.1.saturating_sub(o.1) as f64 / t, now.2.saturating_sub(o.2) as f64 / t) }
            _ => (0.0, 0.0),
        };
        self.net = Some(now);
        self.rate
    }
    fn var(&mut self, k: &str) -> Option<String> {
        use windows::Win32::System::SystemInformation::*;
        let mem = || { let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() }; unsafe { let _ = GlobalMemoryStatusEx(&mut m); } m };
        let gb = |b: u64| format!("{:.1}", b as f64 / (1u64 << 30) as f64);
        Some(match k {
            "cpu" => self.cpu().to_string(),
            "mem" => mem().dwMemoryLoad.to_string(),
            "mem_used" => { let m = mem(); gb(m.ullTotalPhys - m.ullAvailPhys) }
            "mem_total" => gb(mem().ullTotalPhys),
            "down" => speed(self.net().0),
            "up" => speed(self.net().1),
            "battery" => crate::sys::battery().map(|b| b.0.to_string()).unwrap_or("-".into()),
            "disk_free" => {
                let mut f = 0u64;
                unsafe { let _ = windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(windows::core::w!("C:\\"), Some(&mut f), None, None); }
                gb(f)
            }
            "music" => crate::media::get(|n| n.name()).unwrap_or_default(),
            "title" => crate::media::get(|n| n.title.clone()).unwrap_or_default(),
            "artist" => crate::media::get(|n| n.artist.clone()).unwrap_or_default(),
            // 没有歌词（或前奏）时显示歌名
            "lyric" => crate::media::get(|n| n.lyric().0.map(String::from).unwrap_or_else(|| n.name())).unwrap_or_default(),
            "progress" => crate::media::get(|n| if n.dur > 0.0 { (n.position() * 100.0 / n.dur) as u32 } else { 0 }).unwrap_or(0).to_string(),
            "played" => crate::media::get(|n| crate::media::mmss(n.position())).unwrap_or_default(),
            _ if k.starts_with("time:") => crate::config::fmt_time(&k[5..], &unsafe { GetLocalTime() }),
            "agentspeed" => self.agentspeed().map(|(n, _)| format!("{n} tok/s")).unwrap_or_default(),
            "agentspeed_num" => self.agentspeed().map(|(n, _)| n).unwrap_or_default(),
            "agentspeed_tier" => self.agentspeed().map(|(_, t)| t).unwrap_or_default(),
            "agentspeed_live" => self.agentspeed().filter(|(n, _)| n != "0" && n != "0.0").map(|(n, _)| format!("{n} tok/s")).unwrap_or_default(),
            "uptime" => { let m = unsafe { GetTickCount64() } / 60_000; format!("{}h{:02}m", m / 60, m % 60) }
            // Dock 自己的私有内存（MB），方便主人监督
            "self" => (private_bytes() >> 20).to_string(),
            _ => return None,
        })
    }
    fn agentspeed(&mut self) -> Option<(String, String)> {
        if let Some((at, ref cached)) = self.as_snap {
            if at.elapsed() < Duration::from_millis(800) { return cached.clone(); }
        }
        use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetWindowTextW, IsWindow};
        let valid = |h: isize| -> bool {
            if h == 0 { return false; }
            unsafe {
                if !IsWindow(Some(HWND(h as _))).as_bool() { return false; }
                let mut cls = [0u16; 64];
                let n = GetClassNameW(HWND(h as _), &mut cls);
                n > 0 && String::from_utf16_lossy(&cls[..n as usize]) == "AgentSpeed.TaskbarWidget"
            }
        };
        if !valid(self.as_hwnd) {
            let can_probe = self.as_probe.is_none_or(|t| t.elapsed() >= Duration::from_secs(2));
            if can_probe {
                self.as_probe = Some(Instant::now());
                self.as_hwnd = find_agentspeed_hwnd();
            } else {
                self.as_hwnd = 0;
            }
        }
        let parsed = if self.as_hwnd != 0 {
            let mut buf = [0u16; 256];
            let n = unsafe { GetWindowTextW(HWND(self.as_hwnd as _), &mut buf) };
            if n > 0 { parse_agentspeed(&String::from_utf16_lossy(&buf[..n as usize])) } else { None }
        } else {
            None
        };
        self.as_snap = Some((Instant::now(), parsed.clone()));
        parsed
    }
    fn expand(&mut self, t: &str) -> String {
        // 大多数文字没有变量
        if !t.contains('{') { return t.into(); }
        let mut o = String::new();
        let mut r = t;
        while let Some(a) = r.find('{') {
            o += &r[..a];
            r = &r[a..];
            match r.find('}').and_then(|e| self.var(&r[1..e]).map(|v| (e, v))) {
                Some((e, v)) => { o += &v; r = &r[e + 1..]; }
                None => { o.push('{'); r = &r[1..]; }
            }
        }
        o + r
    }
}

/// 查找 AgentSpeed 隐藏任务栏子窗口（类名为 AgentSpeed.TaskbarWidget）
fn find_agentspeed_hwnd() -> isize {
    use windows::core::w;
    use windows::Win32::UI::WindowsAndMessaging::{EnumChildWindows, EnumWindows, FindWindowExW, GetClassNameW};
    unsafe {
        if let Some(ex) = crate::taskbar::explorer_tray() {
            if let Ok(h) = FindWindowExW(Some(ex), None, w!("AgentSpeed.TaskbarWidget"), None) {
                if !h.0.is_null() { return h.0 as isize; }
            }
        }
        unsafe extern "system" fn cb_child(h: HWND, lp: LPARAM) -> windows::core::BOOL {
            let mut cls = [0u16; 64];
            let n = GetClassNameW(h, &mut cls);
            if n > 0 && String::from_utf16_lossy(&cls[..n as usize]) == "AgentSpeed.TaskbarWidget" {
                *(lp.0 as *mut isize) = h.0 as isize;
                return false.into();
            }
            true.into()
        }
        unsafe extern "system" fn cb_top(h: HWND, lp: LPARAM) -> windows::core::BOOL {
            let mut cls = [0u16; 64];
            let n = GetClassNameW(h, &mut cls);
            if n > 0 && String::from_utf16_lossy(&cls[..n as usize]) == "AgentSpeed.TaskbarWidget" {
                *(lp.0 as *mut isize) = h.0 as isize;
                return false.into();
            }
            let _ = EnumChildWindows(Some(h), Some(cb_child), lp);
            (*(lp.0 as *const isize) == 0).into()
        }
        let mut found: isize = 0;
        let _ = EnumWindows(Some(cb_top), LPARAM(&mut found as *mut _ as isize));
        found
    }
}

/// 解析 AgentSpeed 标题：支持中英文速率与空闲文案，返回 (数值字符串, 等级文案)
pub fn parse_agentspeed(title: &str) -> Option<(String, String)> {
    let t = title.trim();
    if t.is_empty() { return None; }
    let body = t.split_once(':').or_else(|| t.split_once('：')).map(|x| x.1.trim()).unwrap_or(t);
    let low = body.to_lowercase();
    if low == "idle" || body == "空闲" || body.contains("未运行") {
        return Some(("0".into(), String::new()));
    }
    let chars: Vec<char> = body.chars().collect();
    let mut i = 0;
    while i < chars.len() && !chars[i].is_ascii_digit() { i += 1; }
    if i >= chars.len() { return None; }
    let mut j = i;
    while j < chars.len() && (chars[j].is_ascii_digit() || chars[j] == '.' || chars[j] == ',') { j += 1; }
    let mut num: String = chars[i..j].iter().filter(|c| **c != ',').collect();
    if j < chars.len() && matches!(chars[j], 'K' | 'k' | 'M' | 'm' | 'B' | 'b') {
        num.push(chars[j].to_ascii_uppercase());
    }
    let tier = body.split(['，', ',']).nth(1).map(|s| s.trim().to_string()).unwrap_or_default();
    Some((num, tier))
}

pub fn private_bytes() -> usize {
    use windows::Win32::System::ProcessStatus::*;
    let mut m = PROCESS_MEMORY_COUNTERS_EX::default();
    unsafe { let _ = GetProcessMemoryInfo(GetCurrentProcess(), &mut m as *mut _ as _, size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32); }
    m.PrivateUsage
}

// ---------- 运行 ----------

struct Task { id: String, cmd: String, dir: PathBuf, secs: u32, mb: u32, act: String, text: String }
struct Queue { q: VecDeque<Task>, running: bool }
static QUEUE: Mutex<Queue> = Mutex::new(Queue { q: VecDeque::new(), running: false });
static DONE: Mutex<Vec<(String, Result<String, String>)>> = Mutex::new(Vec::new());

/// 排队；没有工作线程时临时开一个，做完即退出
fn enqueue(t: Task, ui: isize) {
    let mut q = QUEUE.lock().unwrap();
    // 主人正等着结果的排在前面
    if t.act.is_empty() { q.q.push_back(t) } else { q.q.push_front(t) }
    if q.running { return; }
    q.running = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || loop {
        let t = { let mut q = QUEUE.lock().unwrap(); match q.q.pop_front() { Some(t) => t, None => { q.running = false; return; } } };
        let d = data_dir(&t.id);
        let _ = std::fs::create_dir_all(&d);
        // 动作和输入的文字放在环境变量里，不拼进命令行
        let r = exec_env(&t.cmd, &t.dir, t.secs, t.mb, &[("DESKGLAZE_LANG", crate::lang::code()), ("DESKGLAZE_API", API), ("DESKGLAZE_ACTION", &t.act), ("DESKGLAZE_TEXT", &t.text), ("DESKGLAZE_DATA", &d.to_string_lossy())]);
        DONE.lock().unwrap().push((t.id, r));
        unsafe { let _ = PostMessageW(Some(HWND(ui as _)), crate::WM_NOTE, WPARAM(crate::NOTE_PLUGIN), LPARAM(0)); }
    }).is_ok();
}

struct Own(HANDLE);
impl Drop for Own { fn drop(&mut self) { unsafe { let _ = CloseHandle(self.0); } } }

/// 在受限作业中运行命令并取得输出
pub fn exec(cmd: &str, dir: &Path, secs: u32, mb: u32) -> Result<String, String> { exec_env(cmd, dir, secs, mb, &[]) }
fn exec_env(cmd: &str, dir: &Path, secs: u32, mb: u32, vars: &[(&str, &str)]) -> Result<String, String> {
    use std::os::windows::ffi::OsStrExt;
    let mut env: Vec<u16> = vec![];
    for (k, v) in std::env::vars_os().filter(|(k, _)| !vars.iter().any(|x| k.eq_ignore_ascii_case(x.0))) { env.extend(k.encode_wide().chain([61]).chain(v.encode_wide()).chain([0])); }
    for (k, v) in vars { env.extend(format!("{k}={}", v.replace('\0', "")).encode_utf16().chain([0])); }
    env.push(0);
    let e = |what: &'static str| move |e: windows::core::Error| format!("{what}: {}", e.message());
    unsafe {
        let job = Own(CreateJobObjectW(None, None).map_err(e(t!("plugin.err.job")))?);
        let mut lim = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        lim.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_JOB_MEMORY | JOB_OBJECT_LIMIT_ACTIVE_PROCESS | JOB_OBJECT_LIMIT_PRIORITY_CLASS;
        lim.BasicLimitInformation.ActiveProcessLimit = 8;
        lim.BasicLimitInformation.PriorityClass = BELOW_NORMAL_PRIORITY_CLASS.0;
        lim.JobMemoryLimit = (mb as usize) << 20;
        SetInformationJobObject(job.0, JobObjectExtendedLimitInformation, &lim as *const _ as _, size_of_val(&lim) as u32).map_err(e(t!("plugin.err.limit")))?;
        // 最多用整机 CPU 的 25%（单位 1/10000）
        let mut rate = JOBOBJECT_CPU_RATE_CONTROL_INFORMATION { ControlFlags: JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP, ..Default::default() };
        rate.Anonymous.CpuRate = 2500;
        let _ = SetInformationJobObject(job.0, JobObjectCpuRateControlInformation, &rate as *const _ as _, size_of_val(&rate) as u32);

        let sa = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, bInheritHandle: true.into(), ..Default::default() };
        let (mut r, mut w) = (HANDLE::default(), HANDLE::default());
        CreatePipe(&mut r, &mut w, Some(&sa), OUT as u32).map_err(e(t!("plugin.err.pipe")))?;
        let (r, w) = (Own(r), Own(w));
        let _ = SetHandleInformation(r.0, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0));

        // 只继承输出管道这一个句柄；进程一创建就在作业里，没有逃逸窗口
        let mut n = 0usize;
        let _ = InitializeProcThreadAttributeList(None, 2, None, &mut n);
        let mut buf = vec![0usize; n.div_ceil(size_of::<usize>())];
        let al = LPPROC_THREAD_ATTRIBUTE_LIST(buf.as_mut_ptr() as _);
        InitializeProcThreadAttributeList(Some(al), 2, None, &mut n).map_err(e(t!("plugin.err.attr")))?;
        let (hs, js) = ([w.0], [job.0]);
        let set = UpdateProcThreadAttribute(al, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize, Some(hs.as_ptr() as _), size_of_val(&hs), None, None)
            .and_then(|_| UpdateProcThreadAttribute(al, 0, PROC_THREAD_ATTRIBUTE_JOB_LIST as usize, Some(js.as_ptr() as _), size_of_val(&js), None, None));
        let mut si = STARTUPINFOEXW { lpAttributeList: al, ..Default::default() };
        si.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        si.StartupInfo.hStdOutput = w.0;
        si.StartupInfo.hStdError = w.0;
        let mut pi = PROCESS_INFORMATION::default();
        let mut c: Vec<u16> = cmd.replace("{dir}", &dir.to_string_lossy()).encode_utf16().chain([0]).collect();
        let made = set.and_then(|_| CreateProcessW(None, Some(PWSTR(c.as_mut_ptr())), None, None, true, CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT, Some(env.as_ptr() as _),
            &HSTRING::from(dir.as_os_str()), &si as *const _ as *const STARTUPINFOW, &mut pi));
        DeleteProcThreadAttributeList(al);
        drop(w);
        made.map_err(e(t!("plugin.err.start")))?;
        let (p, _t) = (Own(pi.hProcess), Own(pi.hThread));
        let late = WaitForSingleObject(p.0, secs * 1000) != WAIT_OBJECT_0;
        let mut code = 0u32;
        let _ = GetExitCodeProcess(p.0, &mut code);
        // 残留的子进程一并结束，管道随之关闭，下面的读取不会卡住
        let _ = TerminateJobObject(job.0, 1);
        if late { return Err(t!("plugin.err.late", secs)); }
        let (mut out, mut b) = (vec![], [0u8; 4096]);
        while out.len() < OUT {
            let mut n = 0u32;
            if ReadFile(r.0, Some(&mut b), Some(&mut n), None).is_err() || n == 0 { break; }
            out.extend_from_slice(&b[..n as usize]);
        }
        let s = decode(&out);
        if code != 0 { return Err(t!("plugin.err.exit", code as i32, s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or(t!("plugin.err.silent")).chars().take(80).collect::<String>())); }
        Ok(s)
    }
}

/// UTF-8 优先，否则按系统控制台代码页（中文系统为 GBK）
fn decode(b: &[u8]) -> String {
    let b = b.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(b);
    if let Ok(s) = std::str::from_utf8(b) { return s.into(); }
    from_cp(b, system_cp())
}
/// 系统控制台代码页，中文系统是 936
fn system_cp() -> u32 {
    use windows::Win32::Globalization::*;
    unsafe {
        // 本进程清单声明了 UTF-8，GetOEMCP 不代表系统的真实代码页
        let mut cp = [0u16; 8];
        let n = GetLocaleInfoEx(windows::core::w!("!x-sys-default-locale"), LOCALE_IDEFAULTCODEPAGE, Some(&mut cp));
        String::from_utf16_lossy(&cp[..(n - 1).max(0) as usize]).parse().unwrap_or(936)
    }
}
fn from_cp(b: &[u8], cp: u32) -> String {
    use windows::Win32::Globalization::*;
    unsafe {
        let n = MultiByteToWideChar(cp, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), b, None);
        let mut w = vec![0u16; n.max(0) as usize];
        MultiByteToWideChar(cp, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), b, Some(&mut w));
        String::from_utf16_lossy(&w)
    }
}

/// 处理器、内存占用（%），给控制中心用
pub fn load() -> (u32, u32) {
    static S: Mutex<Option<Sampler>> = Mutex::new(None);
    let mut s = S.lock().unwrap();
    let s = s.get_or_insert_with(Default::default);
    (s.cpu(), s.var("mem").and_then(|m| m.parse().ok()).unwrap_or(0))
}

// ---------- 宿主 ----------

pub fn user_dir() -> PathBuf { crate::config::dir().join("plugins") }
/// 插件自己存数据的地方，更新和卸载插件都不会动它
pub fn data_dir(id: &str) -> PathBuf { crate::config::dir().join("plugins-data").join(id) }

#[derive(Default)]
pub struct Host { pub list: Vec<Plugin>, s: Sampler, sets: Vec<(String, String, String)>, /** 等着弹的提醒，每个插件只留最新一条 */ says: Vec<crate::notify::Note> }

impl Host {
    /// 扫描插件目录。清单没变的保留运行状态；force 时全部重新运行
    pub fn load(&mut self, c: &crate::config::Config, force: bool) {
        self.sets = c.sets.clone();
        let mut old = std::mem::take(&mut self.list);
        for e in std::fs::read_dir(user_dir()).into_iter().flatten().flatten() {
            let id = e.file_name().to_string_lossy().to_string();
            let Ok(src) = std::fs::read_to_string(e.path().join("plugin.ini")) else { continue };
            let kept = old.iter().position(|p| p.id == id && p.src == src).map(|i| old.swap_remove(i));
            self.list.push(kept.unwrap_or_else(|| Plugin::parse(&id, e.path(), src, &c.sets)));
        }
        self.list.sort_by(|a, b| a.id.cmp(&b.id));
        self.sync(&c.plugins, force);
    }
    /// 设置变了：只重新载入受影响的插件
    pub fn set(&mut self, sets: &[(String, String, String)]) {
        if self.sets == sets { return; }
        let of = |v: &[(String, String, String)], id: &str| v.iter().filter(|s| s.0 == id).cloned().collect::<Vec<_>>();
        for p in &mut self.list {
            if of(sets, &p.id) == of(&self.sets, &p.id) { continue; }
            let mut n = Plugin::parse(&p.id, p.dir.clone(), std::mem::take(&mut p.src), sets);
            (n.on, n.busy) = (p.on, p.busy);
            n.reset();
            *p = n;
        }
        self.sets = sets.to_vec();
    }
    pub fn sync(&mut self, on: &[String], force: bool) {
        for p in &mut self.list {
            let want = on.contains(&p.id);
            if want != p.on || force { p.on = want; p.reset(); }
        }
    }
    pub fn at(&self, w: Place) -> impl Iterator<Item = &Plugin> { self.list.iter().filter(move |p| p.on && p.place == w) }
    /// 顶栏插件的先后：启用的按配置里的顺序，其余按标识排在后面
    pub fn lineup(&self, order: &[String]) -> Vec<usize> {
        let mut v: Vec<usize> = (0..self.list.len()).filter(|i| self.list[*i].place == Place::Bar).collect();
        v.sort_by_key(|i| order.iter().position(|o| *o == self.list[*i].id).unwrap_or(usize::MAX));
        v
    }
    /// (需要媒体信息, 需要歌词, 允许联网查歌词)
    pub fn media_needs(&self) -> (bool, bool, bool) {
        let v = || self.list.iter().filter(|p| p.on && p.music());
        (v().next().is_some(), v().any(|p| p.text.contains("{lyric}") || p.place == Place::Island), v().any(|p| p.online))
    }
    /// 换歌、暂停、拖动进度时立即更新相关插件
    pub fn media_changed(&mut self) {
        for p in self.list.iter_mut().filter(|p| p.on && p.music()) { p.next = Some(Instant::now()); }
    }
    pub fn refresh(&mut self, id: &str) {
        if let Some(p) = self.list.iter_mut().find(|p| p.id == id && p.on) { p.fails = 0; p.next = Some(Instant::now()); }
    }
    /// 面板打开了：内容超过一分钟没更新就重新运行
    pub fn show(&mut self, id: &str) {
        if let Some(p) = self.list.iter_mut().find(|p| p.id == id && p.on && !p.run.is_empty() && !p.busy) {
            if p.ran.is_none_or(|t| t.elapsed() > Duration::from_secs(60)) { p.fails = 0; p.next = Some(Instant::now()); }
        }
    }
    /// 算出面板里的变量，返回多少毫秒后要再算一次
    pub fn view(&mut self, id: &str) -> Option<u32> {
        let p = self.list.iter_mut().find(|p| p.id == id)?;
        let now = unix();
        if !p.ui.is_empty() { return p.count_ui(now).then(|| to_second(now) as u32); }
        if p.ui_t.is_empty() { return None; }
        let (d, s) = (p.dir.to_string_lossy().to_string(), &mut self.s);
        // 先解析再代入：歌名之类的外部文字不会变成选项
        p.live = p.ui_t.iter().map(|e| El { text: s.expand(&e.text), right: s.expand(&e.right), sub: s.expand(&e.sub), value: s.expand(&e.value), open: e.open.replace("{dir}", &d), args: e.args.replace("{dir}", &d), ..e.clone() }).collect();
        p.ui_t.iter().any(|e| [&e.text, &e.right, &e.sub, &e.value].iter().any(|t| t.contains('{'))).then_some(1000)
    }
    /// 面板里点了按钮或按了回车：带着动作重新运行脚本
    pub fn act(&mut self, ui: HWND, id: &str, act: &str, text: &str) {
        let Some(p) = self.list.iter_mut().find(|p| p.id == id && p.on && !p.run.is_empty()) else { return };
        p.fails = 0;
        if p.acts.len() < 8 { p.acts.push_back((act.into(), text.chars().filter(|c| !c.is_control()).take(200).collect())); }
        p.next_act(ui.0 as isize);
    }
    /// 执行到期的插件，返回 [顶栏, Dock, 灵动岛] 的内容是否变化
    pub fn tick(&mut self, ui: HWND, saver: bool, bar: bool) -> [bool; 3] {
        // 相近的到期时间合并处理，减少唤醒
        let (due, now) = (Instant::now() + Duration::from_millis(250), unix());
        let mut changed = [false; 3];
        // 顶栏没放「插件」模块时，顶栏类插件不运行
        for p in self.list.iter_mut().filter(|p| p.on && (bar || !matches!(p.place, Place::Bar | Place::Clock))) {
            // 脚本自己约的时间不能提前，也不受省电模式影响；正忙着就等这次的输出，它会给出新的时间
            let wake = !p.busy && p.due(now) == Some(0);
            let timed = p.next.is_some_and(|t| t <= due);
            if !timed && !wake { continue; }
            // 上一次还没结束：稍后再来，不丢掉这次刷新
            if p.busy { p.next = Some(Instant::now() + Duration::from_secs(1)); continue; }
            // 省电模式下降低频率；速率类变量第一次没有数据，一秒后补一次
            let mut every = p.every * if saver { 4 } else { 1 };
            if !p.warm && p.run.is_empty() && p.every > 0 { every = 1; }
            if timed {
                p.warm = true;
                p.next = (every > 0).then(|| Instant::now() + Duration::from_secs(every as u64));
            }
            if p.run.is_empty() {
                let music = p.music();
                let (mut b, mut sub) = (Line::default(), String::new());
                if !music || crate::media::get(|_| ()).is_some() {
                    // 变量内容（歌名、歌词）是外部文字，不按参数语法解析
                    let txt: String = self.s.expand(&p.text).chars().filter(|c| !c.is_control()).take(80).collect();
                    let hide_icon = p.text.contains("{agentspeed") && txt.trim().is_empty();
                    b = Line {
                        text: txt,
                        icon: if hide_icon { 0 } else { p.icon },
                        mac_icon: if hide_icon { String::new() } else { p.mac_icon.clone() },
                        color: p.color,
                        ..Default::default()
                    };
                    if !p.value.is_empty() { b.value = self.s.expand(&p.value).parse::<f32>().ok().map(|v| v.clamp(0.0, 100.0) as u8); }
                    sub = self.s.expand(&p.sub_t);
                }
                if music {
                    // 暂停时无事可做；播放时在下一句歌词的时刻醒来
                    if !crate::media::playing() { p.next = None; }
                    else if p.text.contains("{lyric}") {
                        if let Some(s) = crate::media::get(|n| n.lyric().1).flatten() {
                            let t = Instant::now() + Duration::from_secs_f64(s.clamp(0.05, 3600.0));
                            p.next = Some(p.next.map_or(t, |n| n.min(t)));
                        }
                    }
                }
                if b != p.bar || sub != p.sub { (p.bar, p.sub) = (b, sub); changed[match p.place { Place::Dock => 1, Place::Island => 2, _ => 0 }] = true; }
            } else {
                (p.busy, p.waking) = (true, wake);
                if wake { (p.wake, p.woke) = (0, Some(Instant::now())); }
                enqueue(p.task(if wake { "wake" } else { "" }, ""), ui.0 as isize);
            }
        }
        changed
    }
    /// 有没有插件在显示倒计时
    pub fn counting(&self) -> bool { self.list.iter().any(|p| p.on && !p.raw.is_empty()) }
    /// 更新看得见的倒计时；seen 和返回值都是 [顶栏, Dock, 灵动岛]
    pub fn count(&mut self, seen: [bool; 3]) -> [bool; 3] {
        let slot = |pl: Place| match pl { Place::Dock => 1, Place::Island => 2, _ => 0 };
        let (now, mut changed) = (unix(), [false; 3]);
        for p in self.list.iter_mut().filter(|p| p.on && seen[slot(p.place)]) { changed[slot(p.place)] |= p.count(now); }
        changed
    }
    /// 距离下次到期的毫秒数：定时运行、脚本约的时间、看得见的倒计时走下一秒
    pub fn wait(&self, bar: bool, seen: [bool; 3]) -> Option<u32> {
        let slot = |pl: Place| match pl { Place::Dock => 1, Place::Island => 2, _ => 0 };
        let now = unix();
        self.list.iter().filter(|p| p.on && (bar || !matches!(p.place, Place::Bar | Place::Clock))).flat_map(|p| [
            p.next.map(|t| t.saturating_duration_since(Instant::now()).as_millis() as u64),
            // 运行完会重新安排
            p.due(now).filter(|_| !p.busy),
            (seen[slot(p.place)] && p.until > now / 1000).then(|| to_second(now)),
        ]).flatten().min().map(|t| t.clamp(20, 86_400_000) as u32)
    }
    /// 取一条等着弹的提醒；停用了的插件的作废
    pub fn say(&mut self) -> Option<crate::notify::Note> {
        let list = &self.list;
        self.says.retain(|n| list.iter().any(|p| p.on && p.id == n.aumid));
        (!self.says.is_empty()).then(|| self.says.remove(0))
    }
    pub fn hush(&mut self) { self.says.clear(); }
    pub fn drain(&mut self, ui: HWND) -> bool {
        let mut changed = false;
        for (id, r) in DONE.lock().unwrap().drain(..) {
            let Some(p) = self.list.iter_mut().find(|p| p.id == id) else { continue };
            (p.busy, p.acting) = (false, false);
            let waking = std::mem::take(&mut p.waking);
            if !p.on { continue; }
            changed = true;
            match r {
                Ok(s) => {
                    let (mut b, m, u, say, wake) = parse_out(&s);
                    let has = |t: &str| t.contains("{left:");
                    p.raw_ui = if u.iter().any(|e| [&e.text, &e.right, &e.sub, &e.value].iter().any(|t| has(t))) { u.clone() } else { vec![] };
                    p.raw = if has(&b.text) { b.text.clone() } else { String::new() };
                    (p.ui, p.ran) = (u, Some(Instant::now()));
                    if b.icon == 0 && b.mac_icon.is_empty() && !b.text.is_empty() { b.icon = p.icon; b.mac_icon = p.mac_icon.clone(); }
                    // 每次都以这次的输出为准：没写 wake 就是不用再唤醒
                    (p.bar, p.menu, p.fails, p.wake, p.until) = (b, m, 0, wake, 0);
                    let now = unix();
                    p.count(now);
                    p.count_ui(now);
                    p.err.clear();
                    if let Some(e) = say.filter(|_| may_say(&mut p.said, Instant::now())) {
                        p.say_icon = if e.icon != 0 { e.icon } else { p.icon };
                        self.says.retain(|n| n.aumid != p.id);
                        self.says.push(crate::notify::Note { id: crate::notify::PLUG, app: t!("plugin.from", p.name), aumid: p.id.clone(), title: e.text.chars().take(80).collect(), body: e.sub, time: 0 });
                    }
                }
                Err(e) => {
                    p.failed(e, waking);
                    crate::config::log(&format!("插件 {id}: {}", p.err));
                }
            }
            p.next_act(ui.0 as isize);
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lineup() {
        let p = |id: &str, place| Plugin { id: id.into(), place, ..Default::default() };
        let h = Host { list: vec![p("a", Place::Bar), p("b", Place::Bar), p("c", Place::Dock), p("d", Place::Bar)], ..Default::default() };
        assert_eq!(h.lineup(&["d".into(), "c".into(), "b".into()]), [3, 1, 0]);
    }
    #[test]
    fn lines() {
        let l = line("打开 | open=\"C:\\a b\\c.exe\" args=\"-x 1\" color=#FF0000");
        assert_eq!((l.text.as_str(), l.open.as_str(), l.args.as_str(), l.color), ("打开", "C:\\a b\\c.exe", "-x 1", Some(0xFF0000)));
        assert_eq!(line("a | b").text, "a | b");
        assert_eq!(line("a |").text, "a |");
        assert!(line(" x | refresh").refresh && line("---").sep);
        assert_eq!(line("| icon=E9D9").icon, 0xE9D9);
        let (b, m, u, ..) = parse_out("\n主 | color=00FF00\n忽略\n---\n甲\n---\n乙 | open=x\n===\ntitle 面板\n---\nrow 丙 | act=a\n");
        assert_eq!((b.text.as_str(), m.len(), m[2].open.as_str(), u.len(), u[1].act.as_str()), ("主", 3, "x", 2, "a"));
        assert!(parse_out("a\n---\nb").2.is_empty());
    }
    #[test]
    fn countdown() {
        let t = |s: &str, now| left(s, now).0;
        assert_eq!((t("剩 {left:1500} 分", 0), t("{left:5}", 0), t("{left:3600}", 0), t("{left:90061}", 0)), ("剩 25:00 分".into(), "00:05".into(), "1:00:00".into(), "25:01:01".into()));
        // 到点、过了都是 00:00
        assert_eq!((left("{left:100}", 100), t("{left:100}", 999)), (("00:00".into(), 100), "00:00".into()));
        assert_eq!((t("{left:100:200}", 50), t("{left:100:200}", 100), t("{left:900:200}", 0)), ("25.0".into(), "0.0".into(), "100.0".into()));
        assert_eq!(left("{left:9}/{left:20}", 0), ("00:09/00:20".into(), 20));
        // 其他变量、写错的都原样留着
        for s in ["{cpu} {title}", "{left:}", "{left:x}", "{left:-5}", "{left:5:0}", "{left:5", "{left:{left:x}", "}{"] { assert_eq!(left(s, 0), (s.to_string(), 0)); }
        assert_eq!(t("{left:{left:60}", 0), "{left:01:00");
        assert_eq!((to_second(5000), to_second(5999)), (1005, 6));
    }
    #[test]
    fn extras() {
        let (b, _, u, say, wake) = parse_out("notify 顶栏\n===\nnotify 甲\ntext a\nwake 5\nnotify 专注 | 完成 | sub=\"休息 5 分钟\" icon=E916\nwake 1766650000\n");
        assert_eq!((b.text.as_str(), u.len(), wake), ("notify 顶栏", 1, 1766650000));
        let e = say.unwrap();
        assert_eq!((e.text.as_str(), e.sub.as_str(), e.icon), ("专注 | 完成", "休息 5 分钟", 0xE916));
        // 写错的不算；元素再多也不会漏掉后面的
        let (.., say, wake) = parse_out("a\n===\nnotify \nwake 明天\nwake");
        assert!(say.is_none() && wake == 0);
        assert_eq!(parse_out(&format!("a\n===\n{}wake 7", "text a\n".repeat(300))).4, 7);
    }
    #[test]
    fn says() {
        let (t, mut v) = (Instant::now(), vec![]);
        assert_eq!((0..9).filter(|i| may_say(&mut v, t + Duration::from_secs(*i))).count(), SAYS);
        assert!(!may_say(&mut v, t + Duration::from_secs(599)) && may_say(&mut v, t + Duration::from_secs(601)));
    }
    /// 不真的运行：把结果塞进 DONE 再取出来
    fn feed(h: &mut Host, s: &str) {
        DONE.lock().unwrap().push((h.list[0].id.clone(), Ok(s.into())));
        h.list[0].busy = true;
        assert!(h.drain(HWND::default()));
    }
    #[test]
    fn wakes() {
        // DONE 是共用的，这几步放在一个测试里
        let mut h = Host::default();
        h.list.push(Plugin { on: true, ..Plugin::parse("wakes", "C:\\p".into(), "name=甲\nrun=no-such-program-x\nicon=E916".into(), &[]) });
        let (none, all) = ([false; 3], [true; 3]);
        assert_eq!(h.wait(true, all), None);
        // 倒计时看得见才每秒醒；不改动别的变量
        let end = unix() / 1000 + 100;
        feed(&mut h, &format!("{{left:{end}}} {{cpu}}\n===\nbar a | value={{left:{end}:200}}\nwake {end}"));
        assert!(h.list[0].bar.text.starts_with("01:") && h.list[0].bar.text.ends_with(" {cpu}"), "{}", h.list[0].bar.text);
        assert!(h.list[0].els()[0].value.parse::<f32>().is_ok_and(|v| (49.0..=50.0).contains(&v)));
        assert!(h.counting() && h.wait(true, all).unwrap() <= 1005 && h.view("wakes").unwrap() <= 1005);
        assert!((98_000..=100_000).contains(&h.wait(true, none).unwrap()) && h.wait(false, all).is_none());
        // 没到时间不运行；每次输出都会换掉上次约的
        assert_eq!((h.tick(HWND::default(), false, true), h.list[0].busy), ([false; 3], false));
        feed(&mut h, &format!("{{left:{}}}\n===\ntext a", end - 200));
        assert_eq!((h.list[0].bar.text.clone(), h.wait(true, all), h.view("wakes")), ("00:00".into(), None, None));
        // 过去的时间：先立即补一次，之后至少隔 5 秒。忙的时候不催
        feed(&mut h, "a\n===\nwake 5");
        assert_eq!(h.wait(true, all), Some(20));
        h.list[0].busy = true;
        assert_eq!(h.wait(true, all), None);
        h.list[0].busy = false;
        (h.list[0].wake, h.list[0].woke) = (0, Some(Instant::now()));
        feed(&mut h, "a\n===\nwake 5");
        assert!((4000..=5000).contains(&h.wait(true, all).unwrap()));
        h.tick(HWND::default(), false, true);
        assert!(!h.list[0].busy);
        // 约好的那次失败了会再试，连续三次停下
        for n in 1..=3 {
            h.list[0].failed("坏".into(), true);
            assert_eq!(h.wait(true, all).is_some(), n < 3);
        }
        // 提醒：只留最新一条，标明来自插件；停用后作废，约的时间也取消
        feed(&mut h, "a\n===\nnotify 甲");
        feed(&mut h, "a\n===\nnotify 乙\nwake 99999999999");
        let n = h.say().unwrap();
        assert!(n.title == "乙" && n.app.contains('甲') && n.plug() == Some("wakes") && h.say().is_none() && h.list[0].say_icon == 0xE916);
        feed(&mut h, "a\n===\nnotify 丙\nwake 99999999999");
        assert_eq!(h.wait(true, all), Some(86_400_000));
        h.sync(&[], false);
        assert!(h.say().is_none() && h.wait(true, all).is_none());
    }
    #[test]
    fn manifest() {
        let p = Plugin::parse("x", "C:\\p".into(), "\u{feff}name=名\nrun=a.exe\nevery=1\nmemory=9999\nmenu=目录 | open=\"{dir}\\z\"\n#text=no".into(), &[]);
        assert_eq!((p.name.as_str(), p.every, p.memory, p.menu()[0].open.as_str()), ("名", 5, 512, "C:\\p\\z"));
    }
    #[test]
    fn fields() {
        let src = "set=a | 显示 | choice 全部:{cpu}% {mem}%; 处理器:{cpu}%\nset=m | 间隔 | slider 1 60 1 5 分钟\nset=n | 名称 | text\nset=bad | x\nset=s | 开 | switch 1\ntext={@a}\nevery={@m}m\nmenu={@n} | open=\"{@n}\"\nanim={@s}";
        let p = Plugin::parse("x", "C:\\p".into(), src.into(), &[]);
        assert_eq!((p.fields.len(), p.text.as_str(), p.every, p.base.len(), p.anim), (4, "{cpu}% {mem}%", 300, 0, true));
        let set = |k: &str, v: &str| ("x".to_string(), k.to_string(), v.to_string());
        let p = Plugin::parse("x", "C:\\p".into(), src.into(), &[set("a", "{cpu}%"), set("m", "20"), set("n", "a\" b"), set("s", "0")]);
        assert_eq!((p.text.as_str(), p.every, p.anim), ("{cpu}%", 1200, false));
        // 引号被去掉，不能逃出参数
        assert_eq!((p.base[0].text.as_str(), p.base[0].open.as_str()), ("a b", "a b"));
        assert!(field("k | n | slider 5 1 1 1").is_none() && field("坏 | n | text").is_none());
    }
    #[test]
    fn vars() {
        let mut s = Sampler::default();
        let t = s.expand("{mem}% {nope} {self} {");
        assert!(t.contains("% {nope} ") && t.ends_with(" {") && !t.starts_with('{'), "{t}");
    }
    #[test]
    fn panel_vars() {
        let mut h = Host::default();
        h.list.push(Plugin::parse("x", "C:\\p".into(), "panel=custom\nwidth=9999\nui=title 占用 | right={self}\nui=row 目录 | open=\"{dir}\\a\"".into(), &[]));
        assert_eq!((h.view("x"), h.view("没有")), (Some(1000), None));
        let p = &h.list[0];
        assert!(p.els()[0].right.parse::<u32>().is_ok(), "{:?}", p.els());
        assert_eq!((p.els()[1].open.as_str(), p.width), ("C:\\p\\a", 520.0));
    }
    #[test]
    fn exec_vars() {
        // 输入的文字原样到达，不会被当成命令
        let t = "a\" & echo 坏 | %PATH%";
        let o = exec_env("powershell -NoProfile -Command \"[Console]::OutputEncoding=[Text.Encoding]::UTF8; $env:DESKGLAZE_TEXT; $env:SystemRoot\"", &std::env::temp_dir(), 30, 256, &[("DESKGLAZE_TEXT", t)]).unwrap();
        let v: Vec<&str> = o.lines().collect();
        assert!(v[0] == t && v[1].to_lowercase().contains("windows"), "{v:?}");
    }
    #[test]
    fn exec_ok() {
        let d = std::env::temp_dir();
        // 英文系统的控制台显示不了中文
        let t = if system_cp() == 936 { "你好" } else { "hello" };
        assert_eq!(exec(&format!("cmd /c echo {t}& cd"), &d, 10, 64).unwrap().lines().next(), Some(t));
        assert!(exec("cmd /c echo oops& exit 3", &d, 10, 64).unwrap_err().contains("退出码 3：oops"));
        assert!(exec("no-such-program-x", &d, 10, 64).unwrap_err().contains("无法启动"));
    }
    #[test]
    fn exec_timeout_kills_tree() {
        let t = Instant::now();
        assert!(exec("cmd /c ping -n 30 127.0.0.1", &std::env::temp_dir(), 1, 64).unwrap_err().contains("超过 1 秒"));
        assert!(t.elapsed() < Duration::from_secs(5));
    }
    #[test]
    fn exec_memory_limit() {
        // 申请 200 MB：在 96 MB 限额内必须失败，放宽后成功
        let c = "powershell -NoProfile -Command \"$ErrorActionPreference='Stop'; $a = New-Object byte[] 200MB; 'got it'\"";
        let r = exec(c, &std::env::temp_dir(), 30, 96);
        assert!(!matches!(&r, Ok(s) if s.contains("got it")), "{r:?}");
        assert!(exec(c, &std::env::temp_dir(), 30, 512).unwrap().contains("got it"));
    }
    #[test]
    fn gbk() { assert_eq!(from_cp(&[0xC4, 0xE3, 0xBA, 0xC3], 936), "你好"); }
    #[test]
    fn agentspeed_parse_and_manifest() {
        assert_eq!(parse_agentspeed("Agent Speed: 每秒 420 个 token，赛车"), Some(("420".into(), "赛车".into())));
        assert_eq!(parse_agentspeed("Agent Speed: 每秒 1.5K 个 token，火箭"), Some(("1.5K".into(), "火箭".into())));
        assert_eq!(parse_agentspeed("Agent Speed: 每秒 0 个 token"), Some(("0".into(), "".into())));
        assert_eq!(parse_agentspeed("Agent Speed: 空闲"), Some(("0".into(), "".into())));
        assert_eq!(parse_agentspeed("Agent Speed: 156 tok/s"), Some(("156".into(), "".into())));
        assert_eq!(parse_agentspeed("Agent Speed: 156 tokens/s, Car"), Some(("156".into(), "Car".into())));
        assert_eq!(parse_agentspeed("Agent Speed: Idle"), Some(("0".into(), "".into())));
        assert_eq!(parse_agentspeed(""), None);
        let p = Plugin::parse("agent-speed", "C:\\p".into(), "name=AS\nicon=mac:gauge\nclick=tray:agentspeed.exe\ntext={agentspeed}\nevery=1".into(), &[]);
        assert_eq!(p.mac_icon, "gauge");
        assert_eq!(p.click, "tray:agentspeed.exe");
        assert_eq!(p.every, 1);
        let c = Plugin::parse("youxiao-calendar", "C:\\p".into(), "name=YX\nplace=clock\nclick=keys:ctrl+alt+x".into(), &[]);
        assert_eq!(c.place, Place::Clock);
        assert_eq!(c.click, "keys:ctrl+alt+x");
    }

    #[test]
    fn languages() {
        let s = "name=网速\nname.en=Speed\ndesc=说明\nmenu=甲 | open=a\nmenu=乙 | open=b\nmenu.en=One | open=a\nset=n | 显示 | choice 甲:{down}; 乙:{up}\nset=k | 间隔 | slider 1 9 1 2 秒\nset.en=n | Show | choice A:{down}; B:{up}\ntext={@n}\ntext.fr=x\n";
        let p = |c: &str| Plugin::parse_in(c, "a", PathBuf::new(), s.into(), &[("a".into(), "n".into(), "{up}".into())]);
        let (z, e, f) = (p("zh"), p("en"), p("fr"));
        assert_eq!((z.name.as_str(), z.base.len(), z.fields[0].name.as_str()), ("网速", 2, "显示"));
        assert_eq!((e.name.as_str(), e.desc.as_str(), e.base.len(), e.base[0].text.as_str()), ("Speed", "说明", 1, "One"));
        assert_eq!((e.fields.len(), e.fields[0].name.as_str(), e.fields[1].name.as_str()), (2, "Show", "间隔"));
        assert_eq!((z.text.as_str(), e.text.as_str(), f.text.as_str(), f.name.as_str()), ("{up}", "{up}", "x", "网速"));
    }
}
