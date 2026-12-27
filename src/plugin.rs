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
pub const MENU: usize = 30;
/// 提供给插件的能力版本（环境变量 DESKGLAZE_API）：2 起有 notify、wake 和 {left:…}，3 起有灵动岛，4 起有 JS 插件和菜单里的 act，5 起画布能画图片、灵动岛能放画布（draw、w、bare），有 desk.layer 和 space 事件，6 起能换应用图标（icons、icon_app、icon_sys），7 起有 ipc 权限（通用 WM_COPYDATA 与本地命名管道）、实时输入/居中面板/副动作/下拉菜单、顶栏输入框胶囊与双击修饰键热键、选行预览（sel_act、preview_act、esc_act）、只写管道、desk.hints 下拉建议、图层插件之间的 desk.peers 和 desk.send
const API: &str = "7";
/// 插件要的能力版本比这个程序的高
pub fn above(api: u32) -> bool { API.parse::<u32>().is_ok_and(|n| api > n) }
/// 权限声明「net, run」；不认识的略过
pub fn perms(s: &str) -> Vec<String> { let mut v: Vec<String> = vec![]; for p in s.split(',').map(str::trim) { if ["net", "run", "window", "media", "layer", "layout", "ipc"].contains(&p) && !v.iter().any(|x| x == p) { v.push(p.into()); } } v }
/// 权限的白话说法
pub fn perm_text(v: &[String]) -> String { v.iter().map(|p| match p.as_str() { "net" => t!("perm.net"), "run" => t!("perm.run"), "media" => t!("perm.media"), "layer" => t!("perm.layer"), "layout" => t!("perm.layout"), "ipc" => t!("perm.ipc"), _ => t!("perm.window") }).collect::<Vec<_>>().join(" · ") }
/// 版本号只留能显示的一小段
pub fn ver(s: &str) -> String { s.trim().trim_start_matches('v').chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+')).take(16).collect() }
/// 两次 wake 至少隔这么久：写了过去的时间也不会一直跑
const WAKE_GAP: Duration = Duration::from_secs(5);
/// 每个插件十分钟内最多弹几条提醒
const SAYS: usize = 5;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line { pub text: String, pub icon: u32, pub mac_icon: String, pub color: Option<u32>, pub open: String, pub args: String, /** 点了交给脚本的动作 */ pub act: String, pub refresh: bool, pub sep: bool, /** 0..100 */ pub value: Option<u8>, /** 大于 0 时在顶栏显示为圆角输入框胶囊样式（逻辑宽度） */ pub box_w: f32 }

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub enum Place { #[default] Bar, Dock, Island }

/// 官方的灵动岛插件：岛的外观和内置功能只听它的，没启用它就没有岛
pub const ISLE: &str = "island";
/// 「允许显示在灵动岛」和「活动的先后」存成这两个键；带冒号，不会和插件自己声明的设置重名
pub const ISLE_ON: &str = ":isle";
pub const ISLE_ORDER: &str = ":order";
/// 官方灵动岛的设置：哪些应用的播放、进度不上岛（见 hush_list），视频要不要上岛
pub const ISLE_NOPLAY: &str = ":noplay";
pub const ISLE_NOJOB: &str = ":nojob";
pub const ISLE_VIDEO: &str = ":video";
/// 先后里代表正在播放的音乐
pub const ISLE_MUSIC: &str = ":music";
/// 活动有多要紧：只当小圆点、可以占住胶囊、出现时短暂弹出
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub enum Level { Passive, #[default] Active, Urgent }
/// 灵动岛上的一个活动，变量已经算好
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Show { pub line: Line, pub sub: String, pub level: Level, pub w: f32, pub draw: Vec<crate::canvas::Op>, pub bare: bool }
/// 没有文字也没有画布就是不上岛
fn show(e: &El, icon: u32, mut f: impl FnMut(&str) -> String) -> Option<Show> {
    let mut f = |s: &str| f(s).chars().filter(|c| !c.is_control()).take(80).collect::<String>().trim().to_string();
    let value = f(&e.value).trim_end_matches('%').parse::<f32>().ok().filter(|v| v.is_finite()).map(|v| v.clamp(0.0, 100.0) as u8);
    let line = Line { text: f(&e.text), icon: if e.icon != 0 { e.icon } else { icon }, color: e.color, value, ..Default::default() };
    let sub = f(&e.sub);
    (!line.text.is_empty() || !e.draw.is_empty()).then_some(Show { line, sub, level: e.level, w: e.w, draw: e.draw.clone(), bare: e.bare })
}
/// 声明式外部窗口插槽类型；当前支持托管挂载到 Shell_TrayWnd 代理下的子窗口
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub enum SlotKind { #[default] None, TrayChild }

/// 交给托盘宿主线程的插槽声明
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SlotSpec {
    pub id: String,
    pub class: String,
    pub title: String,
    /// None = auto（默认开启经典边界以支持多插槽共存与托盘侧停靠）；Some(false) = 原生模式
    pub classic: Option<bool>,
    /// 单个插槽在顶栏预留的最大逻辑宽度（像素）
    pub max_w: f32, /** 软件自己找空位，见 tray::seek_rgn */ pub seek: bool,
}

/// 设置控件；plugin.ini 里写 set=键 | 名称 | 类型 参数…
#[derive(Clone, Debug, PartialEq)]
pub enum Ctl { Switch, Slider { lo: f32, hi: f32, step: f32, unit: String }, Choice(Vec<(String, String)>), Color, Text }
#[derive(Clone, Debug, PartialEq)]
pub struct Field { pub key: String, pub name: String, pub ctl: Ctl, pub def: String, writable: bool }
/// 用更宽的中间值，避免有限的上下界相减或乘 100 后溢出。细步长不能舍入到分位。
pub fn snap(lo: f32, hi: f32, step: f32, value: f64) -> f32 {
    let (a, b, d) = (lo as f64, hi as f64, step as f64);
    let steps = (value.clamp(a, b) - a) / d;
    // 常规范围保持原有 f32 的半步取整语义（例如 0.25 / 0.1）。
    let ticks = if steps < 8_388_608.0 { (steps as f32).round() as f64 } else { steps.round() };
    let n = (a + ticks * d).clamp(a, b);
    let cents = |x: f32| (x * 100.0).round() / 100.0 == x;
    let n = if cents(lo) && cents(step) { (n * 100.0).round() / 100.0 } else { n };
    (n as f32).clamp(lo, hi) + 0.0
}
impl Field {
    /// 按控件类型校验并规范化设置值
    pub fn check(&self, v: &str) -> Option<String> {
        Some(match &self.ctl {
            Ctl::Switch => match v.trim() { "1" | "true" => "1", "0" | "false" => "0", _ => return None }.into(),
            Ctl::Slider { lo, hi, step, .. } => {
                let n = v.trim().parse::<f32>().ok().filter(|n| n.is_finite())?;
                snap(*lo, *hi, *step, n as f64).to_string()
            }
            Ctl::Choice(c) => c.iter().find(|x| x.1 == v).map(|x| x.1.clone())?,
            Ctl::Color => {
                let s = v.trim();
                if s.is_empty() { String::new() }
                else if s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit()) { format!("#{}", s[1..].to_ascii_uppercase()) }
                else { return None }
            }
            Ctl::Text => v.chars().filter(|c| !c.is_control()).take(300).collect(),
        })
    }
}
pub fn write_key(k: &str) -> bool {
    !k.is_empty() && k.len() <= 64 && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}
pub fn check_write(fields: &[Field], k: &str, v: &str) -> Option<String> {
    if !write_key(k) { return None; }
    let f = fields.iter().find(|f| f.writable && f.key == k)?;
    if !matches!(f.ctl, Ctl::Text) && v.chars().count() > 300 { return None; }
    f.check(v)
}

/// switch 1 ／ slider 最小 最大 步长 默认 单位 ／ choice 名称:值; 名称:值（首个为默认）／ color #0A84FF ／ text 默认内容
pub(crate) fn field(s: &str) -> Option<Field> {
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
    Some(Field { key: key.into(), name: name.chars().take(40).collect(), ctl, def, writable: true })
}

/// 只展开清单原文中的引用。设置内容不能再次引用别的字段，导致级联替换。
fn expand_fields(mut s: &str, vals: &[(String, String)]) -> String {
    let mut out = String::new();
    while let Some(i) = s.find("{@") {
        out += &s[..i];
        s = &s[i..];
        if let Some((key, value)) = vals.iter().find(|(key, _)| s.starts_with(key)) {
            out += value;
            s = &s[key.len()..];
        } else {
            out += "{@";
            s = &s[2..];
        }
    }
    out + s
}

/// 选网卡的设置存成这个键
pub const NIC: &str = "nic";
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
            "act" => l.act = v.chars().filter(|c| !c.is_control()).take(100).collect(),
            "refresh" => l.refresh = true,
            "value" => l.value = v.parse::<f32>().ok().map(|v| v.clamp(0.0, 100.0) as u8),
            "box" => l.box_w = if v.is_empty() { 160.0 } else { v.parse::<f32>().ok().filter(|n| n.is_finite() && *n > 0.0).map_or(0.0, |n| n.clamp(60.0, 320.0)) },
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
        let k: String = p.chars().take_while(|c| c.is_ascii_alphabetic() || *c == '_').collect();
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

/// 「===」之后的 control 行：控制中心里显示的内容，写法同 island
fn ctl_out(s: &str) -> Option<El> { s.lines().skip_while(|l| l.trim() != "===").filter_map(|l| l.trim().strip_prefix("control ")).last().and_then(crate::panel::isle) }
/// 输出 → (顶栏内容, 菜单, 面板, 提醒, 下次唤醒, 灵动岛)。第一个「---」之前的首个非空行显示在顶栏，之后是菜单；「===」之后是面板，
/// 其中 notify、wake、island 三种行不在面板里显示，写了多行时以最后一行为准
fn parse_out(s: &str) -> (Line, Vec<Line>, Vec<El>, Option<El>, u64, Option<El>) {
    let mut it = s.lines();
    let head: Vec<&str> = it.by_ref().take_while(|l| l.trim() != "===").collect();
    let (mut say, mut wake, mut isle, mut rest) = (None, 0, None, vec![]);
    for l in it {
        match l.trim().split_once(char::is_whitespace) {
            Some(("notify", t)) => say = crate::panel::el(&format!("title {t}")).filter(|e| !e.text.is_empty()),
            Some(("wake", t)) => wake = t.trim().parse().unwrap_or(0),
            Some(("island", t)) => isle = crate::panel::isle(t),
            Some(("control", _)) => {}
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
    (bar.unwrap_or_default(), menu, ui, say, wake, isle)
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
    /// 分类，和商店里的一样
    pub tag: String,
    pub version: String,
    /// 至少需要的能力版本，没写是 0
    pub api: u32,
    /// 声明的权限：net、run、window
    pub perms: Vec<String>,
    /// 常驻脚本的文件名
    pub js: String,
    /// 清单里 control= 写的，在控制中心里的形状；以及脚本给的内容
    pub shape: Option<u8>,
    pub ctl: Option<El>,
    /// 代替顶栏上的哪些内置模块；没有内容时原来的照常显示
    pub replaces: Vec<String>,
    /// 清单里 look_名称= 写的外观
    pub looks: Vec<(String, String)>,
    /// 要换的应用图标，见 iconset.rs
    pub art: crate::iconset::Decl,
    /// 往应用面板的搜索里加结果（见 seek.rs），以及只管哪个前缀
    pub search: bool,
    pub search_key: String,
    pub icon: u32,
    pub mac_icon: String,
    pub click: String,
    text: String,
    sub_t: String,
    value: String,
    /// 小字（Dock 小组件的第二行）
    pub sub: String,
    pub place: Place,
    pub slot: SlotKind,
    slot_bad: bool,
    pub slot_class: String,
    pub slot_title: String,
    pub slot_classic: Option<bool>,
    pub slot_max: f32,
    /// 软件会自己在任务栏里找空位
    pub slot_seek: bool,
    pub anim: bool,
    /// 顶栏上把两个空格隔开的两段叠成两行小字
    pub stack: bool,
    pub cover: bool,
    online: bool,
    pub run: String,
    /// 点击时打开的面板：monitor 是内置的资源监视，custom 由插件自己描述
    pub panel: String,
    /// 自定义面板是否居中上方悬浮显示（Spotlight 样式）
    pub panel_float: bool,
    pub width: f32,
    /// 清单里 ui= 写的面板（含变量）、算好变量的、脚本输出的
    ui_t: Vec<El>,
    live: Vec<El>,
    ui: Vec<El>,
    /// 脚本每给一次面板就加一
    pub ui_rev: u32,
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
    /// 脚本没有显式指定图标时，清单的 icon= 会随设置变化。
    bar_icon_from_manifest: bool,
    /// 数字都到最长时的文字，顶栏按它留宽度，数字跳动时旁边的图标不会跟着动
    pub wide: String,
    /// 下载、上传最近有多长
    nets: [Room; 2],
    menu: Vec<Line>,
    next: Option<Instant>,
    /// 含 {left:…} 的原文；没有倒计时就是空的。bar、ui 里放的是算好的
    raw: String,
    raw_ui: Vec<El>,
    /// 顶栏文字里的倒计时到什么时候
    until: u64,
    /// 清单里写了 island=：除了原来的位置，还能上灵动岛；主人有没有允许
    pub isle_on: bool,
    pub isle_ok: bool,
    /// 上次告诉它的布局
    space: String,
    /// 清单里写的、含 {left:…} 的、算好的活动，以及倒计时到什么时候
    isle_t: Option<El>,
    raw_isle: Option<El>,
    isle: Option<Show>,
    isle_until: u64,
    /// 上次弹出过的内容，一直不变就不再弹；只有画布的活动文字是空的，和没弹过不是一回事
    popped: Option<String>,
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
    /// 看哪块网卡的网速，空是正在上网的那块；没用到 {down} {up} 的插件是 None
    pub nic: Option<String>,
    /// 文本设置项的动态下拉建议（不持久化）
    pub field_opts: std::collections::HashMap<String, Vec<(String, String)>>,
}

impl Plugin {
    fn parse(id: &str, dir: PathBuf, src: String, sets: &[(String, String, String)]) -> Plugin { Self::parse_in(crate::lang::code(), id, dir, src, sets) }
    fn parse_in(code: &str, id: &str, dir: PathBuf, src: String, sets: &[(String, String, String)]) -> Plugin {
        let mut p = Plugin { id: id.into(), name: id.into(), timeout: 10, memory: 128, width: 320.0, slot_max: 600.0, feats: vec!["volume".into(), "power".into(), "hist".into()], dir, ..Default::default() };
        let lines = || src.trim_start_matches('\u{feff}').lines().filter(|l| !l.starts_with('#')).filter_map(|l| l.split_once('=')).map(|(k, v)| (k.trim(), v.trim()));
        // name.en= 这样的行是某种语言的写法，有当前语言的就用它，其他语言的略过
        let mine = |k: &str| lines().any(|l| l.0.strip_suffix(code).and_then(|x| x.strip_suffix('.')) == Some(k));
        for f in lines().filter(|l| l.0 == "set").filter_map(|l| field(l.1)) {
            if p.fields.len() == 32 { break; }
            if !p.fields.iter().any(|x| x.key == f.key) { p.fields.push(f); }
        }
        // set.en 按键名替换同一项，没写的保持原样
        for (_, v) in lines().filter(|l| l.0.strip_prefix("set.") == Some(code)) { if let Some(f) = field(v) { if let Some(x) = p.fields.iter_mut().find(|x| x.key == f.key) { *x = f; } } }
        // def=键:默认值，允许 choice 按强弱自然排序而不必把默认项放第一个；旧版主程序会自动忽略
        for (_, v) in lines().filter(|l| l.0 == "def") {
            if let Some((k, val)) = v.split_once(':') {
                if let Some(f) = p.fields.iter_mut().find(|f| f.key == k.trim()) {
                    if let Some(canon) = f.check(val.trim()) { f.def = canon; }
                }
            }
        }
        // {@键} 换成设置的值；去掉引号和控制字符，避免改变命令行或菜单的结构
        let vals: Vec<(String, String)> = p.fields.iter().map(|f| {
            let v = sets.iter().find(|s| s.0 == id && s.1 == f.key).map(|s| &s.2).unwrap_or(&f.def);
            (format!("{{@{}}}", f.key), v.chars().filter(|c| *c != '"' && !c.is_control()).collect())
        }).collect();
        for (k, v) in lines().filter(|l| !matches!(l.0, "set" | "def")) {
            let k = match k.split_once('.') { Some(("set", _)) => continue, Some((k, c)) if c == code => k, Some(_) => continue, None if mine(k) => continue, None => k };
            let v = expand_fields(v, &vals);
            let v = v.trim();
            let n = v.parse::<u32>().unwrap_or(0);
            if p.art.read(k, v) { continue; }
            match k {
                "name" => p.name = v.chars().take(40).collect(),
                "desc" => p.desc = v.into(),
                "tag" => p.tag = v.into(),
                "version" => p.version = ver(v),
                "api" => p.api = n,
                "permissions" => p.perms = perms(v),
                // 只能是插件文件夹里的文件
                "js" => if v.ends_with(".js") && !v.starts_with('.') && !v.contains(['/', '\\', ':']) { p.js = v.into() },
                "control" => p.shape = match v { "tile" => Some(0), "row" => Some(1), "button" => Some(2), _ => None },
                // 系统菜单和「插件」本身不能被代替，免得找不到设置
                "replaces" => p.replaces = v.split(',').map(str::trim).filter(|m| !matches!(*m, "logo" | "plugins") && crate::config::MODS.iter().any(|x| x.0 == *m)).map(String::from).collect(),
                _ if k.starts_with("look_") => if crate::config::look_ok(&k[5..], v) { p.looks.push((k[5..].into(), v.into())); },
                "search" => p.search = v == "1",
                "search_key" => p.search_key = v.to_lowercase().split_whitespace().next().unwrap_or("").chars().take(16).collect(),
                "icon" => if let Some(n) = v.strip_prefix("mac:") { p.mac_icon = n.trim().into(); p.icon = 0; } else { p.icon = hex(v).unwrap_or(0); p.mac_icon.clear(); },
                "click" => p.click = v.into(),
                "text" => p.text = v.into(),
                "sub" => p.sub_t = v.into(),
                "value" => p.value = v.into(),
                "color" => p.color = hex(v),
                _ if k.starts_with("flash_") => { let f = &k[6..]; p.feats.retain(|x| x != f); if v == "1" { p.feats.push(f.into()); } }
                _ if k.starts_with("opt_") => p.opts.push((k[4..].into(), v.into())),
                "anim" => p.anim = v == "bars" || v == "1",
                "stack" => p.stack = v == "1",
                "cover" => p.cover = v == "1",
                "lyrics" => p.online = v == "online" || v == "1",
                "place" => p.place = match v { "dock" => Place::Dock, "island" => Place::Island, _ => Place::Bar },
                // 1 是由脚本决定，其他是活动的内容
                "island" => { p.isle_on = !matches!(v, "" | "0"); p.isle_t = if matches!(v, "" | "0" | "1") { None } else { crate::panel::isle(v) }; }
                "slot" => match v {
                    "tray_child" => { p.slot = SlotKind::TrayChild; p.slot_bad = false; }
                    _ => { p.slot = SlotKind::None; p.slot_bad = true; }
                },
                "slot_class" => p.slot_class = v.chars().filter(|c| !c.is_control()).take(256).collect(),
                "slot_title" => p.slot_title = v.chars().filter(|c| !c.is_control()).take(256).collect(),
                "slot_classic" => p.slot_classic = match v { "1" | "true" => Some(true), "0" | "false" => Some(false), _ => None },
                "slot_seek" => p.slot_seek = matches!(v, "1" | "true"),
                "slot_max" => if let Ok(x) = v.parse::<f32>() { if x.is_finite() { p.slot_max = x.clamp(40.0, 1200.0); } },
                "run" => p.run = v.into(),
                "menu" if p.base.len() < MENU => {
                    let l = line(v);
                    if l.sep || !l.text.is_empty() { p.base.push(l); }
                }
                "ui" if p.ui_t.len() < crate::panel::MAX => if let Some(e) = crate::panel::el(v) { p.ui_t.push(e); },
                "panel" => p.panel = v.into(),
                "panel_float" => p.panel_float = matches!(v, "center" | "spot"),
                "width" => p.width = (n as f32).clamp(220.0, 760.0),
                "every" => p.every = v.strip_suffix('m').and_then(|m| m.trim().parse::<u32>().ok()).map(|m| m.saturating_mul(60)).unwrap_or(n),
                "timeout" => p.timeout = n.clamp(1, 60),
                "memory" => p.memory = n.clamp(16, 512),
                _ => {}
            }
        }
        // 读完权限再限制脚本回写，所有语言的声明都要看。默认值和主人在设置里填的值照常展开。
        let run = p.may("run");
        for (_, v) in lines().filter(|(k, _)| match k.split('.').next() {
            Some("permissions" | "js" | "run" | "replaces" | "api" | "lyrics" | "cover" | "anim" | "place" | "text") => true,
            Some("menu" | "ui") => !run,
            _ => false,
        }) {
            for (f, (token, _)) in p.fields.iter_mut().zip(&vals) {
                if v.contains(token) { f.writable = false; }
            }
        }
        // 自己带了颜色的，不跟随配色方案和壁纸
        let has = |p: &Plugin, k: &str| p.looks.iter().any(|l| l.0 == k);
        if (has(&p, "dark") || has(&p, "light")) && !has(&p, "palette") { p.looks.push(("palette".into(), "0".into())); }
        if has(&p, "accent") && !has(&p, "accent_auto") { p.looks.push(("accent_auto".into(), "0".into())); }
        p.isle_ok = !sets.iter().any(|s| s.0 == id && s.1 == ISLE_ON && s.2 == "0");
        // 用到网速的都能选网卡，清单里不用写；自己声明了同名设置的不管
        let network = |v: &str| v.contains("{down}") || v.contains("{up}");
        if (lines().any(|(k, v)| k != "def" && network(v)) || p.fields.iter().any(|f| network(&f.def))) && !p.fields.iter().any(|f| f.key == NIC) {
            p.nic = Some(sets.iter().find(|s| s.0 == id && s.1 == NIC).map(|s| s.2.clone()).unwrap_or_default());
        }
        // 0 = 只运行一次；脚本最快 5 秒一次
        if p.every > 0 { p.every = p.every.clamp(if p.run.is_empty() { 1 } else { 5 }, 86400); }
        // 两种都写了听 JS 的：以前的版本不认识 js=，会用 run=
        if !p.js.is_empty() { p.run.clear(); } else { p.search = false; }
        if p.slot == SlotKind::TrayChild {
            p.place = Place::Bar;
            if !p.run.is_empty() && p.every > 0 {
                #[cfg(not(test))]
                crate::config::log(&format!("插件 {id}: 声明式插槽仅支持一次性 run=（every=0），已忽略定时周期"));
                p.every = 0;
            }
        }
        p.err = p.slot_err();
        p.ui_t = crate::panel::tidy(std::mem::take(&mut p.ui_t));
        p.src = src;
        p
    }
    /// 插槽配置本身是否有错误（用于与一次性 run= 的运行时错误区分开）
    pub fn slot_err(&self) -> String {
        if self.slot_bad { t!("slot.bad").into() }
        else if self.slot == SlotKind::TrayChild && self.slot_class.is_empty() { t!("slot.no.class").into() }
        else { String::new() }
    }
    /// 是否为声明式托盘子窗口插槽插件
    pub fn is_slot(&self) -> bool { self.slot == SlotKind::TrayChild }
    /// 是否为有效的可托管插槽声明
    pub fn slot_spec(&self) -> Option<SlotSpec> {
        (self.on && self.slot == SlotKind::TrayChild && !self.slot_class.is_empty()).then(|| SlotSpec {
            id: self.id.clone(), class: self.slot_class.clone(), title: self.slot_title.clone(), classic: self.slot_classic, max_w: self.slot_max, seek: self.slot_seek,
        })
    }
    /// 声明式插槽是否配置了有效的一次性启动命令
    pub fn slot_run(&self) -> bool {
        self.slot == SlotKind::TrayChild && !self.slot_bad && !self.slot_class.is_empty() && !self.run.is_empty()
    }
    /// 当前运行条件下是否允许被调度（插槽插件要求顶栏与托盘接管同时开启）
    fn runnable(&self, bar: bool, tray: bool, isle: bool) -> bool {
        if self.slot_bad { return false; }
        if self.is_slot() { bar && tray && self.slot_run() } else { self.wanted(bar, isle) }
    }
    /// 设置现在的值：改过的，或者默认值
    fn vals(&self, sets: &[(String, String, String)]) -> Vec<(String, String)> {
        self.fields.iter().map(|f| (f.key.clone(), sets.iter().find(|s| s.0 == self.id && s.1 == f.key).map_or(&f.def, |s| &s.2).clone())).collect()
    }
    fn load_msg(&self, sets: &[(String, String, String)]) -> String {
        use crate::live::{object, quote};
        let v = self.vals(sets);
        format!("\"dir\":{},\"file\":{},\"data\":{},\"sets\":{},\"lang\":{},\"perms\":[{}],\"api\":{API}", quote(&self.dir.to_string_lossy()), quote(&self.js), quote(&data_dir(&self.id).to_string_lossy()),
            object(v.iter().map(|(a, b)| (a.as_str(), b.as_str()))), quote(crate::lang::code()), self.perms.iter().map(|p| quote(p)).collect::<Vec<_>>().join(","))
    }
    /// JS 插件改设置时不重新载入：清单重新读，正在显示的东西接着用
    fn keep(&mut self, o: &mut Plugin) {
        macro_rules! same { ($($k:ident)*) => { $(std::mem::swap(&mut self.$k, &mut o.$k);)* } }
        same!(on bar bar_icon_from_manifest sub menu ctl ui ui_rev raw raw_ui until isle raw_isle isle_until popped space said say_icon err fails next field_opts);
        if self.bar_icon_from_manifest { self.bar.icon = self.icon; }
    }
    fn may(&self, p: &str) -> bool { self.perms.iter().any(|x| x == p) }
    fn may_open(&self, t: &str) -> bool {
        crate::live::may_open(&self.perms, t) && t.strip_prefix(":settings:").is_none_or(|id| id == self.id || self.may("run"))
    }
    /// 有没有自己的程序：定时运行的脚本，或者 JS
    pub fn alive(&self) -> bool { !self.run.is_empty() || !self.js.is_empty() }
    /// 内容来自正在播放的音乐：由媒体事件驱动，没有音乐时隐藏
    pub fn music(&self) -> bool { !self.is_slot() && !self.slot_bad && (self.cover || self.anim || self.js.is_empty() && MUSIC.iter().any(|m| self.text.contains(m) || self.sub_t.contains(m) || self.value.contains(m))) }
    /// 有没有可以调整的设置
    pub fn has_prefs(&self) -> bool { !self.fields.is_empty() || self.nic.is_some() || self.isle_on }
    /// 校验脚本回写的设置项：只认 plugin.ini 中声明过的字段，并按控件类型规范化
    pub fn check_set(&self, k: &str, v: &str) -> Option<String> {
        check_write(&self.fields, k, v)
    }
    fn queue_set(&self, out: &mut Vec<(String, String, String)>, k: String, v: &str) {
        let Some(v) = self.check_set(&k, v) else { return };
        if let Some(old) = out.iter_mut().find(|x| x.0 == self.id && x.1 == k) { old.2 = v; }
        else if out.len() < crate::live::QUEUE { out.push((self.id.clone(), k, v)); }
    }
    /// 这个程序太旧，满足不了它
    pub fn too_new(&self) -> bool { above(self.api) }
    /// 要叠成两行的上下两段；只有一段时是 None，照常一行
    pub fn rows<'a>(&self, t: &'a str) -> Option<(&'a str, &'a str)> { t.split_once("  ").filter(|_| self.stack).map(|(a, b)| (a.trim(), b.trim())).filter(|r| !r.0.is_empty() && !r.1.is_empty()) }
    pub fn visible(&self) -> bool { self.on && !self.is_slot() && (!self.bar.text.is_empty() || self.bar.icon != 0 || !self.bar.mac_icon.is_empty()) && !self.plain() }
    /// 只是一套主题：没有程序、文字和面板，不占地方
    fn plain(&self) -> bool { self.dresses() && !self.alive() && self.text.is_empty() && self.panel.is_empty() && (self.err.is_empty() || !self.art.none()) }
    /// 会改外观或图标
    pub fn dresses(&self) -> bool { !self.looks.is_empty() || !self.art.none() }
    /// 会上灵动岛的插件（不管现在有没有内容）；官方的灵动岛是岛本身，不算
    pub fn joins(&self) -> bool { self.id != ISLE && (self.place == Place::Island || self.isle_on) }
    /// 现在在岛上的话，有多要紧。没写 island 的老写法只当小圆点，不占住胶囊
    pub fn on_isle(&self) -> Option<Level> {
        if !self.on || !self.joins() || !self.isle_ok { return None; }
        self.isle.as_ref().map(|i| i.level).or((self.place == Place::Island && self.visible()).then_some(Level::Passive))
    }
    /// 岛上显示的内容；官方的灵动岛就是正在播放的那一行
    pub fn isle_bar(&self) -> &Line { self.isle.as_ref().map_or(&self.bar, |i| &i.line) }
    pub fn isle_draw(&self) -> &[crate::canvas::Op] { self.isle.as_ref().map_or(&[], |i| &i.draw) }
    /// 收起时画布的宽度
    pub fn isle_w(&self) -> f32 { self.isle.as_ref().map(|i| i.w).filter(|w| *w > 0.0).map_or(140.0, |w| w.clamp(40.0, 360.0)) }
    pub fn isle_bare(&self) -> bool { self.isle.as_ref().is_some_and(|i| i.bare) }
    /// 标题和提醒里的文字；只有画布的活动用插件名
    pub fn isle_text(&self) -> &str { Some(self.isle_bar().text.as_str()).filter(|t| !t.is_empty()).unwrap_or(&self.name) }
    pub fn isle_sub(&self) -> &str { self.isle.as_ref().map(|i| i.sub.as_str()).filter(|s| !s.is_empty()).unwrap_or(if self.sub.is_empty() { &self.name } else { &self.sub }) }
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
    /// 重算灵动岛活动里的剩余时间，返回是否变了
    fn count_isle(&mut self, now: u64) -> bool {
        let Some(e) = &self.raw_isle else { return false };
        let (now, mut end) = (now / 1000, 0);
        let v = show(e, self.icon, |s| { let (t, x) = left(s, now); end = end.max(x); t });
        self.isle_until = end;
        let changed = v != self.isle;
        self.isle = v;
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
    /// 有地方显示才运行：顶栏有「插件」模块，或者能上灵动岛
    fn wanted(&self, bar: bool, isle: bool) -> bool { bar || self.search || self.may("layer") || self.shape.is_some() || self.place != Place::Bar || isle && self.joins() && self.isle_ok }
    /// 离 wake 还有多少毫秒
    fn due(&self, now: u64) -> Option<u64> {
        let gap = self.woke.map_or(0, |t| WAKE_GAP.saturating_sub(t.elapsed()).as_millis() as u64);
        (self.wake > 0).then(|| self.wake.saturating_mul(1000).saturating_sub(now).max(gap))
    }
    /// 换上顶栏内容；含 {left:…} 的留着原文
    fn put_bar(&mut self, mut b: Line, now: u64) {
        self.raw = if b.text.contains("{left:") { b.text.clone() } else { String::new() };
        self.bar_icon_from_manifest = b.icon == 0 && b.mac_icon.is_empty() && !b.text.is_empty();
        if self.bar_icon_from_manifest { b.icon = self.icon; b.mac_icon = self.mac_icon.clone(); }
        (self.bar, self.until) = (b, 0);
        self.count(now);
    }
    fn put_ui(&mut self, u: Vec<El>, now: u64) {
        self.raw_ui = if u.iter().any(|e| [&e.text, &e.right, &e.sub, &e.value].iter().any(|t| t.contains("{left:"))) { u.clone() } else { vec![] };
        self.ui = u;
        self.ui_rev = self.ui_rev.wrapping_add(1);
        self.count_ui(now);
    }
    /// 上岛或下岛，返回要不要弹一下；isle 是有没有启用灵动岛
    fn put_isle(&mut self, live: Option<El>, isle: bool, now: u64) -> bool {
        let live = live.filter(|_| self.joins());
        (self.isle, self.isle_until) = (live.as_ref().and_then(|e| show(e, self.icon, |t| t.into())), 0);
        self.raw_isle = live.clone().filter(|e| [&e.text, &e.sub, &e.value].iter().any(|t| t.contains("{left:")));
        self.count_isle(now);
        // 要紧的弹一下：内容没变不重复，和 notify 合在一起限次数
        match live.filter(|e| e.level == Level::Urgent) {
            Some(e) => if isle && self.isle_ok && self.isle.is_some() && self.popped.as_ref() != Some(&e.text) && may_say(&mut self.said, Instant::now()) { self.popped = Some(e.text); return true; },
            None => self.popped = None,
        }
        false
    }
    /// 一条提醒；十分钟内弹得太多就不弹
    fn note(&mut self, title: String, body: String, icon: u32) -> Option<crate::notify::Note> {
        if title.is_empty() || !may_say(&mut self.said, Instant::now()) { return None; }
        self.say_icon = if icon != 0 { icon } else { self.icon };
        Some(crate::notify::Note { id: crate::notify::PLUG, app: t!("plugin.from", self.name), aumid: self.id.clone(), title: title.chars().take(80).collect(), body, time: 0 })
    }
    /// 换上 JS 插件给的界面，返回灵动岛要不要弹
    fn put(&mut self, o: crate::live::Out, isle: bool) -> bool {
        let now = unix();
        let ok = |t: &str| self.may_open(t);
        let (menu, ui) = (
            o.menu.map(|v| v.into_iter().map(|l| if ok(&l.open) { l } else { Line { open: String::new(), ..l } }).collect()),
            o.ui.map(|v| v.into_iter().map(|mut e| {
                if !ok(&e.open) { e.open.clear(); }
                if !ok(&e.aux_open) { e.aux_open.clear(); }
                e
            }).collect()),
        );
        if let Some(b) = o.bar { let b = if ok(&b.open) { b } else { Line { open: String::new(), ..b } }; self.put_bar(b, now); }
        if let Some(s) = o.sub { self.sub = s; }
        if let Some(m) = menu { self.menu = m; }
        if let Some(c) = o.ctl { self.ctl = c; }
        if let Some(u) = ui { self.put_ui(u, now); }
        o.isle.is_some_and(|i| self.put_isle(i, isle, now))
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
        if self.fails >= 3 { (self.next, self.wake, self.isle, self.raw_isle) = (None, 0, None, None); self.err = t!("plugin.err.paused", self.err); } else if waking { self.wake = 1; }
        if !self.visible() { self.raw.clear(); self.bar = Line { icon: 0xE7BA, color: Some(0xFF9F0A), ..Default::default() }; }
    }
    fn reset(&mut self) {
        self.ui.clear();
        self.raw_ui.clear();
        self.raw.clear();
        (self.until, self.wake, self.isle_until) = (0, 0, 0);
        (self.isle, self.raw_isle, self.ctl) = (None, None, None);
        self.popped = None;
        self.space.clear();
        self.acts.clear();
        self.ran = None;
        self.bar = Line::default();
        self.bar_icon_from_manifest = false;
        self.sub.clear();
        self.menu.clear();
        self.field_opts.clear();
        self.err = self.slot_err();
        self.fails = 0;
        self.warm = false;
        self.next = (self.on && !self.slot_bad && (!self.is_slot() || self.slot_run())).then(Instant::now);
    }
}

// ---------- 内置变量 ----------

#[derive(Default)]
struct Sampler { cpu: Option<(u64, u64)>, load: u32, cpu_at: Option<Instant>, nets: Vec<Flow>, as_hwnd: isize, as_probe: Option<Instant>, as_snap: Option<(Instant, Option<(String, String)>)> }
/// 一块网卡上次的采样：(标识, 收到, 发出) 和算出的速度
struct Flow { nic: String, last: (u64, u64, u64), at: Instant, rate: (f64, f64) }

/// 网速留多宽：按最近实际的长短，不按最大的留，免得右边空一大截。变长立刻加宽，半分钟都用不到才收窄
#[derive(Clone, Default)]
struct Room { now: usize, next: usize, at: Option<Instant> }
impl Room {
    const KINDS: [&str; 5] = ["88K/s", "888K/s", "8.8M/s", "88.8M/s", "888M/s"];
    fn fit(&mut self, b: f64, t: Instant) -> &'static str {
        let k = match b { b if b >= 99.95e6 => 4, b if b >= 9.95e6 => 3, b if b >= 999.5e3 => 2, b if b >= 99.5e3 => 1, _ => 0 };
        if k >= self.now { *self = Room { now: k, next: 0, at: Some(t) }; } else {
            self.next = self.next.max(k);
            if self.at.is_none_or(|a| t.duration_since(a) >= Duration::from_secs(30)) { *self = Room { now: self.next, next: 0, at: Some(t) }; }
        }
        Self::KINDS[self.now]
    }
}
fn speed(b: f64) -> String {
    // 满 100M 不要小数，免得又变长
    match b { b if b >= 99.95e6 => format!("{:.0}M/s", b / 1e6), b if b >= 999.5e3 => format!("{:.1}M/s", b / 1e6), b if b >= 1e3 => format!("{:.0}K/s", b / 1e3), _ => "0K/s".into() }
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
    /// 网卡的 (下载, 上传) 速度；看同一块网卡的插件共用一次采样
    fn net(&mut self, nic: &str) -> (f64, f64) {
        let i = self.nets.iter().position(|n| n.nic == nic);
        if let Some(n) = i.map(|i| &self.nets[i]).filter(|n| n.at.elapsed() < Duration::from_millis(900)) { return n.rate; }
        let Some(last) = crate::sys::octets(nic) else { return (0.0, 0.0) };
        let rate = match i.map(|i| self.nets.swap_remove(i)) {
            Some(o) if o.last.0 == last.0 => { let t = o.at.elapsed().as_secs_f64(); (last.1.saturating_sub(o.last.1) as f64 / t, last.2.saturating_sub(o.last.2) as f64 / t) }
            _ => (0.0, 0.0),
        };
        self.nets.push(Flow { nic: nic.into(), last, at: Instant::now(), rate });
        rate
    }
    /// nic：网速看哪块网卡，见 Plugin::nic
    fn var(&mut self, k: &str, nic: &str) -> Option<String> {
        use windows::Win32::System::SystemInformation::*;
        let mem = || { let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() }; unsafe { let _ = GlobalMemoryStatusEx(&mut m); } m };
        let gb = |b: u64| format!("{:.1}", b as f64 / (1u64 << 30) as f64);
        Some(match k {
            "cpu" => self.cpu().to_string(),
            "mem" => mem().dwMemoryLoad.to_string(),
            "mem_used" => { let m = mem(); gb(m.ullTotalPhys - m.ullAvailPhys) }
            "mem_total" => gb(mem().ullTotalPhys),
            "down" => speed(self.net(nic).0),
            "up" => speed(self.net(nic).1),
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
    /// 把会跳动的数字换成最长的样子；没有这样的数字就是空的
    fn widest(t: &str, net: [&str; 2], total: impl FnOnce() -> String) -> String {
        let long = [("{cpu}", "100"), ("{mem}", "100"), ("{battery}", "100"), ("{down}", net[0]), ("{up}", net[1])];
        if !t.contains("{mem_used}") && !long.iter().any(|v| t.contains(v.0)) { return String::new(); }
        let o = long.iter().fold(t.to_string(), |s, v| s.replace(v.0, v.1));
        if o.contains("{mem_used}") { o.replace("{mem_used}", &total()) } else { o }
    }
    fn expand(&mut self, t: &str, nic: &str) -> String {
        // 大多数文字没有变量
        if !t.contains('{') { return t.into(); }
        let mut o = String::new();
        let mut r = t;
        while let Some(a) = r.find('{') {
            o += &r[..a];
            r = &r[a..];
            match r.find('}').and_then(|e| self.var(&r[1..e], nic).map(|v| (e, v))) {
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
/// running：几个线程在跑；slow：其中几个在跑定时的任务
struct Queue { q: VecDeque<Task>, running: usize, slow: usize }
static QUEUE: Mutex<Queue> = Mutex::new(Queue { q: VecDeque::new(), running: 0, slow: 0 });
/// 同时最多跑几个脚本。定时的最多占两个，留一个给主人点的：别的插件再慢，点了也马上有反应
const LANES: usize = 3;
impl Queue {
    fn take(&mut self) -> Option<Task> {
        let i = self.q.iter().position(|t| !t.act.is_empty() || self.slow + 1 < LANES)?;
        let t = self.q.remove(i)?;
        self.slow += t.act.is_empty() as usize;
        Some(t)
    }
}
static DONE: Mutex<Vec<(String, Result<String, String>)>> = Mutex::new(Vec::new());

/// 排队；线程按需临时开，没活就退出。同一个插件不会同时跑两份（见 Plugin::busy）
fn enqueue(t: Task, ui: isize) {
    let mut q = QUEUE.lock().unwrap();
    // 主人正等着结果的排在前面
    if t.act.is_empty() { q.q.push_back(t) } else { q.q.push_front(t) }
    if q.running >= LANES { return; }
    q.running += std::thread::Builder::new().stack_size(256 * 1024).spawn(move || loop {
        let t = { let mut q = QUEUE.lock().unwrap(); match q.take() { Some(t) => t, None => { q.running -= 1; return; } } };
        let d = data_dir(&t.id);
        let _ = std::fs::create_dir_all(&d);
        // 动作和输入的文字放在环境变量里，不拼进命令行
        let r = exec_env(&t.cmd, &t.dir, t.secs, t.mb, &[("DESKGLAZE_LANG", crate::lang::code()), ("DESKGLAZE_API", API), ("DESKGLAZE_ACTION", &t.act), ("DESKGLAZE_TEXT", &t.text), ("DESKGLAZE_DATA", &d.to_string_lossy())]);
        if t.act.is_empty() { QUEUE.lock().unwrap().slow -= 1; }
        DONE.lock().unwrap().push((t.id, r));
        unsafe { let _ = PostMessageW(Some(HWND(ui as _)), crate::WM_NOTE, WPARAM(crate::NOTE_PLUGIN), LPARAM(0)); }
    }).is_ok() as usize;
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
        let s = decode(&ready(r.0));
        if code != 0 { return Err(t!("plugin.err.exit", code as i32, s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or(t!("plugin.err.silent")).chars().take(80).collect::<String>())); }
        Ok(s)
    }
}

/// 管道里已经有的内容。进程都结束了，写的都在里面；不等对方关闭：
/// 同一时刻启动的别的子进程（JS 宿主、取图标的）可能带走了写入端，等下去就永远卡住
fn ready(r: HANDLE) -> Vec<u8> {
    let (mut out, mut b) = (vec![], [0u8; 4096]);
    while out.len() < OUT {
        let (mut has, mut n) = (0u32, 0u32);
        if unsafe { windows::Win32::System::Pipes::PeekNamedPipe(r, None, 0, None, Some(&mut has), None) }.is_err() || has == 0 { break; }
        if unsafe { ReadFile(r, Some(&mut b), Some(&mut n), None) }.is_err() || n == 0 { break; }
        out.extend_from_slice(&b[..n as usize]);
    }
    out
}

/// UTF-8 优先，否则按系统控制台代码页（中文系统为 GBK）
pub fn decode(b: &[u8]) -> String {
    let b = b.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(b);
    if let Ok(s) = std::str::from_utf8(b) { return s.into(); }
    from_cp(b, system_cp())
}
/// 压缩包里的文件名：资源管理器压的，中文名可能是 GBK
pub fn zip_name(b: &[u8]) -> Option<String> { Some(decode(b)) }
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
    (s.cpu(), s.var("mem", "").and_then(|m| m.parse().ok()).unwrap_or(0))
}

// ---------- 宿主 ----------

pub fn user_dir() -> PathBuf { crate::config::dir().join("plugins") }
/// 插件自己存数据的地方，更新和卸载插件都不会动它
pub fn data_dir(id: &str) -> PathBuf { crate::config::dir().join("plugins-data").join(id) }

#[derive(Default)]
pub struct Host { pub list: Vec<Plugin>, pub live: crate::live::Link, /** 插件要打开的东西 */ pub opens: Vec<(String, String)>, /** 脚本回写的设置：(插件, 键, 规范值) */ pub sets_out: Vec<(String, String, String)>, /** 仅影响设置页的下拉建议变化 */ pub hints_dirty: bool, pub seek: crate::seek::Seek, s: Sampler, sets: Vec<(String, String, String)>, /** 等着弹的提醒，每个插件只留最新一条 */ says: Vec<crate::notify::Note>, /** 等着在灵动岛上弹出的插件 */ pub pops: Vec<String>, /** 图层要改的 */ pub puts: Vec<(String, crate::layer::Put)>, /** 刚重新载入的 */ pub born: Vec<String> }

impl Host {
    /// 启用着的官方灵动岛
    pub fn isle(&self) -> Option<&Plugin> { self.list.iter().find(|p| p.on && p.id == ISLE && p.place == Place::Island) }
    /// 岛上活动的先后，音乐是 ISLE_MUSIC。没排过的按标识接在后面，音乐默认最前
    pub fn isle_line(&self) -> Vec<&str> {
        let all: Vec<&str> = std::iter::once(ISLE_MUSIC).chain(self.list.iter().filter(|p| p.joins()).map(|p| p.id.as_str())).collect();
        let own = self.sets.iter().find(|s| s.0 == ISLE && s.1 == ISLE_ORDER).map_or("", |s| s.2.as_str());
        let mut v: Vec<&str> = vec![];
        for x in own.split(',').filter(|x| all.contains(x)).chain(all.iter().copied()) { if !v.contains(&x) { v.push(x); } }
        v
    }
    /// 扫描插件目录。清单没变的保留运行状态；force 时全部重新运行
    pub fn load(&mut self, c: &crate::config::Config, force: bool) {
        self.sets = c.sets.clone();
        let mut old = std::mem::take(&mut self.list);
        for e in std::fs::read_dir(user_dir()).into_iter().flatten().flatten() {
            let id = e.file_name().to_string_lossy().to_string();
            let Ok(src) = std::fs::read_to_string(e.path().join("plugin.ini")) else { continue };
            let kept = old.iter().position(|p| p.id == id && p.src == src && (!force || p.js.is_empty())).map(|i| old.swap_remove(i));
            self.list.push(kept.unwrap_or_else(|| Plugin::parse(&id, e.path(), src, &c.sets)));
        }
        for p in old {
            self.live.forget_sets(&p.id);
            self.sets_out.retain(|s| s.0 != p.id);
        }
        self.list.sort_by(|a, b| a.id.cmp(&b.id));
        self.sync(&c.plugins, force);
    }
    /// 设置变了：只重新载入受影响的插件
    pub fn set(&mut self, sets: &[(String, String, String)]) -> bool {
        if self.sets == sets { return false; }
        let mut layout = false;
        let of = |v: &[(String, String, String)], id: &str| v.iter().filter(|s| s.0 == id).cloned().collect::<Vec<_>>();
        for p in &mut self.list {
            if of(sets, &p.id) == of(&self.sets, &p.id) { continue; }
            let mut n = Plugin::parse(&p.id, p.dir.clone(), std::mem::take(&mut p.src), sets);
            layout |= n.looks != p.looks || n.art != p.art || n.shape != p.shape || n.place != p.place || n.replaces != p.replaces
                || n.name != p.name || n.icon != p.icon || n.isle_on != p.isle_on;
            if self.live.has(&p.id) {
                if n.fields != p.fields {
                    self.live.set_fields(&n.id, &n.fields);
                    self.sets_out.retain(|(id, k, v)| id != &n.id || n.check_set(k, v).is_some());
                }
                n.keep(p);
                n.field_opts.retain(|k, _| n.fields.iter().any(|f| f.key == *k && f.ctl == Ctl::Text));
                let v = n.vals(sets);
                self.live.event(&n.id, "set", &crate::live::object(v.iter().map(|(a, b)| (a.as_str(), b.as_str()))));
                *p = n;
                continue;
            }
            (n.on, n.busy) = (p.on, p.busy);
            n.reset();
            *p = n;
        }
        self.sets = sets.to_vec();
        layout
    }
    pub fn sync(&mut self, on: &[String], force: bool) {
        for p in &mut self.list {
            let want = on.contains(&p.id);
            if want != p.on || force {
                self.live.forget_sets(&p.id);
                self.sets_out.retain(|s| s.0 != p.id);
                p.on = want;
                p.reset();
            }
        }
    }
    pub fn reset_sets(&mut self, id: &str) {
        self.sets_out.retain(|s| s.0 != id);
        if let Some(p) = self.list.iter().find(|p| p.id == id) { self.live.reset(id, &p.fields); }
    }
    /// 每个插件最多 32 个声明字段，收件队列已按实例、键合并并限制总数。
    pub fn writeback(&mut self, c: &mut crate::config::Config, editing: impl Fn(&str, &str) -> bool) -> bool {
        let mut dirty = false;
        for (id, k, v) in self.sets_out.drain(..) {
            if editing(&id, &k) { continue; }
            let Some(p) = self.list.iter().find(|p| p.on && p.id == id && !p.js.is_empty()) else { continue };
            let Some(f) = p.fields.iter().find(|f| f.key == k) else { continue };
            if c.val(&id, &k).unwrap_or(&f.def) == v { continue; }
            c.put(&id, &k, v);
            dirty = true;
        }
        dirty
    }
    /// 启用的插件要的外观，照启用的先后
    pub fn looks(&self, on: &[String]) -> Vec<crate::config::Look> {
        on.iter().filter_map(|id| self.list.iter().find(|p| p.id == *id && !p.too_new())).flat_map(|p| p.looks.iter().map(|(k, v)| (p.id.clone(), k.clone(), v.clone()))).collect()
    }
    /// 启用的图标插件，照启用的先后
    pub fn arts(&self, on: &[String]) -> Vec<crate::iconset::Spec> {
        on.iter().filter_map(|id| self.list.iter().find(|p| p.id == *id && !p.too_new() && !p.art.none())).map(|p| crate::iconset::Spec { id: p.id.clone(), dir: p.dir.clone(), decl: p.art.clone() }).collect()
    }
    /// 登记名称和形状；返回启用着的、要放进控制中心的
    pub fn enlist(&self, on: &[String]) -> Vec<String> {
        for p in &self.list { crate::config::own_as(&p.id, &p.name, p.icon, p.shape.filter(|_| on.contains(&p.id))); }
        on.iter().filter(|id| self.list.iter().any(|p| p.id == **id && p.shape.is_some())).cloned().collect()
    }
    pub fn at(&self, w: Place) -> impl Iterator<Item = &Plugin> { self.list.iter().filter(move |p| p.on && p.place == w) }
    /// 与 id 同在一处（顶栏、Dock）的插件
    pub fn row(&self, id: &str) -> Vec<String> {
        let w = self.list.iter().find(|p| p.id == id).map(|p| p.place);
        self.list.iter().filter(|p| Some(p.place) == w).map(|p| p.id.clone()).collect()
    }
    /// 放在 w 处的插件的先后：启用的按配置里的顺序，其余按标识排在后面
    pub fn lineup(&self, order: &[String], w: Place) -> Vec<usize> {
        let mut v: Vec<usize> = (0..self.list.len()).filter(|i| self.list[*i].place == w).collect();
        v.sort_by_key(|i| order.iter().position(|o| *o == self.list[*i].id).unwrap_or(usize::MAX));
        v
    }
    /// 当前所有启用的有效托盘子窗口插槽声明（按插件 ID 排序）
    pub fn slots(&self) -> Vec<SlotSpec> { self.list.iter().filter_map(Plugin::slot_spec).collect() }
    /// 是否存在任意启用的有效托盘子窗口插槽（无分配）
    pub fn has_slots(&self) -> bool { self.list.iter().any(|p| p.on && p.slot == SlotKind::TrayChild && !p.slot_class.is_empty()) }
    /// (需要媒体信息, 需要歌词, 允许联网查歌词)
    pub fn media_needs(&self) -> (bool, bool, bool) {
        let v = || self.list.iter().filter(|p| p.on && p.music());
        let js = self.list.iter().any(|p| p.on && !p.js.is_empty() && p.perms.iter().any(|x| x == "media"));
        (js || v().next().is_some(), v().any(|p| p.text.contains("{lyric}") || p.place == Place::Island), v().any(|p| p.online))
    }
    /// 换歌、暂停、拖动进度时立即更新相关插件
    pub fn media_changed(&mut self) {
        for p in self.list.iter_mut().filter(|p| p.on && p.music()) { p.next = Some(Instant::now()); }
        if !self.list.iter().any(|p| self.live.has(&p.id)) { return; }
        let (t, a) = crate::media::get(|n| (n.title.clone(), n.artist.clone())).unwrap_or_default();
        self.tell("media", Some("media"), &format!("{{\"title\":{},\"artist\":{},\"playing\":{}}}", crate::live::quote(&t), crate::live::quote(&a), crate::media::playing()));
    }
    /// 把一件事告诉所有 JS 插件；要权限的只告诉有权限的
    fn tell(&mut self, name: &str, perm: Option<&str>, data: &str) {
        for p in self.list.iter().filter(|p| p.on && perm.is_none_or(|x| p.perms.iter().any(|y| y == x))) { self.live.event(&p.id, name, data); }
    }
    pub fn theme(&mut self, dark: bool) {
        if std::mem::replace(&mut self.live.dark, dark) != dark { self.tell("theme", None, &format!("{{\"dark\":{dark}}}")); }
    }
    /// 有没有插件想知道当前窗口；没有就不去查标题
    pub fn wants_window(&self) -> bool { self.list.iter().any(|p| p.on && p.perms.iter().any(|x| x == "window") && self.live.has(&p.id)) }
    pub fn window(&mut self, title: &str, exe: &str) { self.tell("window", Some("window"), &crate::live::object([("title", title), ("exe", exe)])); }
    /// 有没有插件要用图层、要知道窗口在哪
    pub fn layered(&self) -> bool { self.list.iter().any(|p| p.on && !p.js.is_empty() && p.may("layer")) }
    pub fn wants_layout(&self) -> bool { self.list.iter().any(|p| p.on && p.may("layer") && p.may("layout")) }
    /// 布局变了告诉用图层的插件；窗口的位置只告诉有 layout 权限的
    pub fn space(&mut self, now: &str, wins: &str) {
        for p in self.list.iter_mut().filter(|p| p.on && p.may("layer")) {
            if !self.live.has(&p.id) { continue; }
            let s = if p.may("layout") { format!("{{{now},\"windows\":[{wins}]}}") } else { format!("{{{now}}}") };
            if s != p.space { self.live.event(&p.id, "space", &s); p.space = s; }
        }
    }
    pub fn layer_event(&mut self, id: &str, data: &str) { self.live.event(id, "layer", data); }
    /// 面板关上了
    pub fn hide(&mut self, id: &str) { self.live.event(id, "hide", "{}"); }
    pub fn refresh(&mut self, id: &str) {
        if let Some(p) = self.list.iter_mut().find(|p| p.id == id && p.on && !p.slot_bad && (!p.is_slot() || p.slot_run())) { p.fails = 0; p.next = Some(Instant::now()); }
    }
    /// 面板打开了：内容超过一分钟没更新就重新运行
    pub fn show(&mut self, id: &str) {
        self.live.event(id, "show", "{}");
        if let Some(p) = self.list.iter_mut().find(|p| p.id == id && p.on && !p.slot_bad && !p.is_slot() && !p.run.is_empty() && !p.busy) {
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
        let nic = p.nic.as_deref().unwrap_or("");
        // 先解析再代入：歌名之类的外部文字不会变成选项
        p.live = p.ui_t.iter().map(|e| El { text: s.expand(&e.text, nic), right: s.expand(&e.right, nic), sub: s.expand(&e.sub, nic), value: s.expand(&e.value, nic), open: e.open.replace("{dir}", &d), args: e.args.replace("{dir}", &d), aux_open: e.aux_open.replace("{dir}", &d), aux_args: e.aux_args.replace("{dir}", &d), ..e.clone() }).collect();
        p.ui_t.iter().any(|e| [&e.text, &e.right, &e.sub, &e.value].iter().any(|t| t.contains('{'))).then_some(1000)
    }
    /// 能边拖边告诉插件（JS 插件）；脚本插件每次都要新开进程，只在松手时说
    pub fn quick(&self, id: &str) -> bool { self.live.has(id) }
    /// 滑块松手：先停在这里，等插件给出新内容
    pub fn slid(&mut self, id: &str, act: &str, v: f32) {
        let Some(p) = self.list.iter_mut().find(|p| p.id == id) else { return };
        for e in p.ui.iter_mut().chain(&mut p.raw_ui).chain(&mut p.live).filter(|e| e.tag == crate::panel::Tag::Slider && e.act == act) { e.slid(v); }
    }
    /// 面板里点了按钮或按了回车：带着动作重新运行脚本
    pub fn act(&mut self, ui: HWND, id: &str, act: &str, text: &str) {
        if self.live.has(id) { return self.live.event(id, "act", &crate::live::object([("act", act), ("text", text)])); }
        let Some(p) = self.list.iter_mut().find(|p| p.id == id && p.on && !p.slot_bad && !p.is_slot() && !p.run.is_empty()) else { return };
        p.fails = 0;
        if p.acts.len() < 8 { p.acts.push_back((act.into(), text.chars().filter(|c| !c.is_control()).take(200).collect())); }
        p.next_act(ui.0 as isize);
    }
    /// 面板里的实时输入框变化（不清空文字）
    pub fn live_input(&mut self, id: &str, act: &str, text: &str) {
        if self.live.has(id) { self.live.event(id, "input", &crate::live::object([("act", act), ("text", text)])); }
    }
    /// 执行到期的插件，返回 [顶栏, Dock, 灵动岛] 的内容是否变化
    pub fn tick(&mut self, ui: HWND, saver: bool, bar: bool, tray: bool) -> [bool; 3] {
        // 相近的到期时间合并处理，减少唤醒
        let (due, now) = (Instant::now() + Duration::from_millis(250), unix());
        let mut changed = [false; 3];
        let isle = self.isle().is_some();
        let keep: Vec<&str> = self.list.iter().filter(|p| p.on && !p.js.is_empty() && !p.too_new() && p.runnable(bar, tray, isle)).map(|p| p.id.as_str()).collect();
        self.live.keep(&keep);
        // 顶栏没放「插件」模块时，顶栏类插件不运行；还要上灵动岛的照常；插槽插件仅在顶栏与托盘接管同时开启时执行一次性 run=
        for p in self.list.iter_mut().filter(|p| p.on && p.runnable(bar, tray, isle)) {
            // 脚本自己约的时间不能提前，也不受省电模式影响；正忙着就等这次的输出，它会给出新的时间
            let wake = !p.busy && p.due(now) == Some(0);
            let timed = p.next.is_some_and(|t| t <= due);
            // 程序太旧：说明原因，不去运行它
            if p.too_new() { p.next = None; p.err = t!("set.plugins.old").into(); continue; }
            // JS 插件自己管时间，这里只负责载入：启用、刷新、文件变了、子进程重启之后
            if !p.js.is_empty() {
                if !timed && self.live.has(&p.id) { continue; }
                // 停用过再启用的还没安排；失败停下的等主人刷新
                if p.fails >= 3 || !timed && p.next.is_some() { continue; }
                // 重新载入从头开始：子进程只发变了的部分，旧内容留着会对不上
                if self.live.has(&p.id) { p.reset(); (changed[p.place as usize], changed[2]) = (true, true); }
                p.next = None;
                p.space.clear();
                self.born.push(p.id.clone());
                if let Err(e) = self.live.load(ui.0 as isize, &p.id, &p.load_msg(&self.sets), &p.fields) { p.fails = 3; p.err = e; changed[p.place as usize] = true; }
                continue;
            }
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
                let (music, nic) = (p.music(), p.nic.as_deref().unwrap_or(""));
                let (mut b, mut sub) = (Line::default(), String::new());
                if !music || crate::media::get(|_| ()).is_some() {
                    // 变量内容（歌名、歌词）是外部文字，不按参数语法解析
                    let txt: String = self.s.expand(&p.text, nic).chars().filter(|c| !c.is_control()).take(80).collect();
                    let hide_icon = p.text.contains("{agentspeed") && txt.trim().is_empty();
                    b = Line {
                        text: txt,
                        icon: if hide_icon { 0 } else { p.icon },
                        mac_icon: if hide_icon { String::new() } else { p.mac_icon.clone() },
                        color: p.color,
                        ..Default::default()
                    };
                    let r = if p.text.contains("{down}") || p.text.contains("{up}") { self.s.net(nic) } else { (0.0, 0.0) };
                    let t = Instant::now();
                    let net = [p.nets[0].fit(r.0, t), p.nets[1].fit(r.1, t)];
                    let w = Sampler::widest(&p.text, net, || self.s.var("mem_total", "").unwrap_or_default());
                    let w = if w.is_empty() { w } else { self.s.expand(&w, nic) };
                    if w != p.wide { p.wide = w; changed[p.place as usize] = true; }
                    if !p.value.is_empty() { b.value = self.s.expand(&p.value, nic).parse::<f32>().ok().map(|v| v.clamp(0.0, 100.0) as u8); }
                    sub = self.s.expand(&p.sub_t, nic);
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
                let live = p.isle_t.as_ref().and_then(|e| show(e, p.icon, |t| self.s.expand(t, nic)));
                if live != p.isle { p.isle = live; changed[2] = true; }
            } else {
                (p.busy, p.waking) = (true, wake);
                if wake { (p.wake, p.woke) = (0, Some(Instant::now())); }
                enqueue(p.task(if wake { "wake" } else { "" }, ""), ui.0 as isize);
            }
        }
        changed
    }
    /// 有没有插件在显示倒计时
    pub fn counting(&self) -> bool { self.list.iter().any(|p| p.on && (!p.raw.is_empty() || p.raw_isle.is_some())) }
    /// 更新看得见的倒计时；seen 和返回值都是 [顶栏, Dock, 灵动岛]
    pub fn count(&mut self, seen: [bool; 3]) -> [bool; 3] {
        let slot = |pl: Place| match pl { Place::Dock => 1, Place::Island => 2, _ => 0 };
        let (now, mut changed) = (unix(), [false; 3]);
        for p in self.list.iter_mut().filter(|p| p.on) {
            let sl = slot(p.place);
            if seen[sl] { changed[sl] |= p.count(now); }
            if seen[2] && p.isle_ok { changed[2] |= p.count_isle(now); }
        }
        changed
    }
    /// 距离下次到期的毫秒数：定时运行、脚本约的时间、看得见的倒计时走下一秒
    pub fn wait(&self, bar: bool, tray: bool, seen: [bool; 3]) -> Option<u32> {
        let slot = |pl: Place| match pl { Place::Dock => 1, Place::Island => 2, _ => 0 };
        let (now, isle) = (unix(), self.isle().is_some());
        self.list.iter().filter(|p| p.on && p.runnable(bar, tray, isle)).flat_map(|p| [
            p.next.map(|t| t.saturating_duration_since(Instant::now()).as_millis() as u64),
            // 运行完会重新安排
            p.due(now).filter(|_| !p.busy),
            (seen[slot(p.place)] && p.until > now / 1000).then(|| to_second(now)),
            (seen[2] && p.isle_ok && p.isle_until > now / 1000).then(|| to_second(now)),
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
        let isle = self.isle().is_some();
        for (id, r) in DONE.lock().unwrap().drain(..) {
            let Some(p) = self.list.iter_mut().find(|p| p.id == id) else { continue };
            (p.busy, p.acting) = (false, false);
            let waking = std::mem::take(&mut p.waking);
            if !p.on { continue; }
            if p.is_slot() {
                p.ran = Some(Instant::now());
                let prev = std::mem::replace(&mut p.err, String::new());
                match r {
                    Ok(_) => { p.fails = 0; }
                    Err(e) => {
                        p.err = e;
                        #[cfg(not(test))]
                        crate::config::log(&format!("插件 {id}: {}", p.err));
                    }
                }
                if p.err != prev { changed = true; }
                continue;
            }
            changed = true;
            match r {
                Ok(s) => {
                    let (b, m, u, say, wake, live) = parse_out(&s);
                    // 每次都以这次的输出为准：没写 wake 就是不用再唤醒，没写 island 就是下岛
                    p.ctl = ctl_out(&s);
                    (p.menu, p.fails, p.wake, p.ran) = (m, 0, wake, Some(Instant::now()));
                    let now = unix();
                    p.put_bar(b, now);
                    p.put_ui(u, now);
                    if p.put_isle(live, isle, now) { self.pops.push(p.id.clone()); }
                    p.err.clear();
                    if let Some(n) = say.and_then(|e| p.note(e.text, e.sub, e.icon)) {
                        self.says.retain(|n| n.aumid != p.id);
                        self.says.push(n);
                    }
                }
                Err(e) => {
                    p.failed(e, waking);
                    crate::config::log(&format!("插件 {id}: {}", p.err));
                }
            }
            p.next_act(ui.0 as isize);
        }
        use crate::live::What;
        for m in self.live.take() {
            let Some((at, p)) = self.list.iter_mut().enumerate().find(|(_, p)| p.id == m.id && p.on && !p.js.is_empty()) else { continue };
            // 搜索结果只影响应用面板，不用重画别处
            changed |= !matches!(m.what, What::Found(..) | What::Layer(..) | What::Set(..) | What::Hints(..));
            match m.what {
                What::Found(n, l) => if p.search { self.seek.put(n, at, p, l.into_iter().filter(|f| crate::live::may_open(&p.perms, &f.open)).collect()); },
                What::Out(o) => { p.err.clear(); if p.put(*o, isle) { self.pops.push(p.id.clone()); } }
                What::Layer(l) => if p.may("layer") { self.puts.push((p.id.clone(), l)); },
                What::Note(t, s, i) => if let Some(n) = p.note(t, s, i) { self.says.retain(|n| n.aumid != p.id); self.says.push(n); },
                What::Open(t, a) => if p.may_open(&t) && self.opens.len() < 4 { self.opens.push((t, a)); },
                What::Set(_, k, v) => p.queue_set(&mut self.sets_out, k, &v),
                What::Hints(_, k, items) => {
                    if p.fields.iter().any(|f| f.key == k && f.ctl == Ctl::Text) {
                        let same = if items.is_empty() {
                            !p.field_opts.contains_key(&k)
                        } else {
                            p.field_opts.get(&k) == Some(&items)
                        };
                        if !same {
                            if items.is_empty() { p.field_opts.remove(&k); } else { p.field_opts.insert(k, items); }
                            self.hints_dirty = true;
                        }
                    }
                }
                What::Log(l, t) => crate::plog::add(&p.id, if matches!(l.as_str(), "warn" | "error") { &l } else { "info" }, &t),
                What::Err(e) => {
                    crate::config::log(&format!("插件 {}: {e}", p.id));
                    crate::plog::add(&p.id, "error", &e);
                    // 列表里只有一行的位置，调用栈在日志里看
                    p.err = e.split_whitespace().collect::<Vec<_>>().join(" ");
                    if !p.visible() { p.bar = Line { icon: 0xE7BA, color: Some(0xFF9F0A), ..Default::default() }; }
                }
                // 重新载入；反复出问题时 Link 会拒绝启动
                What::Dead => p.next = Some(Instant::now()),
            }
        }
        changed
    }
}

#[cfg(test)]
pub(crate) fn test_plugin(id: &str, src: &str) -> Plugin {
    Plugin { on: true, ..Plugin::parse(id, PathBuf::new(), src.into(), &[]) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn net_room_follows_recent_speed() {
        let (mut r, t) = (Room::default(), Instant::now());
        let s = |n| t + Duration::from_secs(n);
        assert_eq!((r.fit(2e3, s(0)), r.fit(120e3, s(1)), r.fit(12e6, s(2))), ("88K/s", "888K/s", "88.8M/s"));
        // 降下来先不收，半分钟内最大的才是新的宽度
        assert_eq!((r.fit(3e3, s(3)), r.fit(2e6, s(20)), r.fit(3e3, s(31))), ("88.8M/s", "88.8M/s", "88.8M/s"));
        assert_eq!((r.fit(3e3, s(32)), r.fit(3e3, s(61)), r.fit(3e3, s(62))), ("8.8M/s", "8.8M/s", "88K/s"));
        // 显示的不会比留的长
        for b in [0.0, 9e3, 99.4e3, 99.6e3, 999.4e3, 999.6e3, 9.94e6, 9.96e6, 99.94e6, 99.96e6, 999e6] { let w = Room::default().fit(b, t); assert!(speed(b).len() <= w.len(), "{} {w}", speed(b)); }
    }
    #[test]
    fn two_rows() {
        let src = "text={@show}\nstack={@two}\nset=show | 显示 | choice 都要:↓{down}  ↑{up}; 仅下载:↓{down}\nset=two | 两行 | switch 1";
        let p = |v: &str| Plugin::parse("a", PathBuf::new(), src.into(), &[("a".into(), "two".into(), v.into())]);
        assert_eq!(p("1").rows("↓1K/s  ↑2K/s"), Some(("↓1K/s", "↑2K/s")));
        // 只有一段、没有打开时还是一行
        for t in ["", "↓1K/s", "a b", "  a"] { assert_eq!(p("1").rows(t), None, "{t}"); }
        assert_eq!(p("0").rows("↓1K/s  ↑2K/s"), None);
    }
    #[test]
    fn numbers_keep_their_width() {
        let w = |t: &str| Sampler::widest(t, ["88.8M/s"; 2], || "31.9".into());
        assert_eq!(w("↓{down}  ↑{up}"), "↓88.8M/s  ↑88.8M/s");
        assert_eq!(w("CPU {cpu}% {mem_used}/{mem_total}G"), "CPU 100% 31.9/{mem_total}G");
        // 歌名、时间、固定文字不预留
        for t in ["", "你好", "{title}", "{time:HH:mm}"] { assert_eq!(w(t), ""); }
        // 任何网速都不比预留的长
        for b in [0.0, 999.0, 1e3, 999.4e3, 999.6e3, 1e6, 99.94e6, 99.96e6, 125e6, 999e6] { assert!(speed(b).len() <= "88.8M/s".len(), "{}", speed(b)); }
        assert_eq!((speed(1.25e6), speed(112e6), speed(20e3)), ("1.2M/s".into(), "112M/s".into(), "20K/s".into()));
    }

    #[test]
    fn lineup() {
        let p = |id: &str, place| Plugin { id: id.into(), place, ..Default::default() };
        let h = Host { list: vec![p("a", Place::Bar), p("b", Place::Bar), p("c", Place::Dock), p("d", Place::Bar)], ..Default::default() };
        let on = ["d".into(), "c".into(), "b".into()];
        assert_eq!((h.lineup(&on, Place::Bar), h.lineup(&on, Place::Dock)), (vec![3, 1, 0], vec![2]));
        assert_eq!((h.row("b"), h.row("c"), h.row("没有").len()), (vec!["a".to_string(), "b".into(), "d".into()], vec!["c".to_string()], 0));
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
        let (b, _, u, say, wake, _) = parse_out("notify 顶栏\n===\nnotify 甲\ntext a\nwake 5\nnotify 专注 | 完成 | sub=\"休息 5 分钟\" icon=E916\nwake 1766650000\n");
        assert_eq!((b.text.as_str(), u.len(), wake), ("notify 顶栏", 1, 1766650000));
        let e = say.unwrap();
        assert_eq!((e.text.as_str(), e.sub.as_str(), e.icon), ("专注 | 完成", "休息 5 分钟", 0xE916));
        // 写错的不算；元素再多也不会漏掉后面的
        let (.., say, wake, _) = parse_out("a\n===\nnotify \nwake 明天\nwake");
        assert!(say.is_none() && wake == 0);
        assert_eq!(parse_out(&format!("a\n===\n{}wake 7", "text a\n".repeat(300))).4, 7);
    }
    /// 慢的定时任务占不满，主人点的总有位置
    #[test]
    fn slots() {
        let p = Plugin::parse("t", PathBuf::new(), "control=tile\nreplaces=clock, logo,plugins,没有\nlook_bar_h=40\nlook_admin=0\nlook_dark=101010,FFFFFF\nlook_accent=#FF0000".into(), &[]);
        assert_eq!((p.shape, p.replaces.clone()), (Some(0), vec!["clock".to_string()]));
        assert_eq!(p.looks.iter().map(|l| l.0.as_str()).collect::<Vec<_>>(), ["bar_h", "dark", "accent", "palette", "accent_auto"]);
        let c = ctl_out("1\n===\ntitle x\ncontrol 24° | value=40 icon=E706").unwrap();
        assert_eq!((c.text.as_str(), c.pct(), c.icon), ("24°", Some(40.0), 0xE706));
        assert!(ctl_out("control 不在面板部分").is_none() && parse_out("1\n===\ncontrol a").2.is_empty());
    }
    #[test]
    fn lanes() {
        let t = |id: &str, act: &str| Task { id: id.into(), cmd: String::new(), dir: PathBuf::new(), secs: 1, mb: 16, act: act.into(), text: String::new() };
        let mut q = Queue { q: [t("a", ""), t("b", ""), t("c", ""), t("d", "点")].into(), running: 0, slow: 0 };
        let ids: Vec<String> = std::iter::from_fn(|| q.take()).map(|t| t.id).collect();
        assert_eq!((ids.join(","), q.q.len()), ("a,b,d".into(), 1));
        q.slow -= 1;
        assert_eq!(q.take().unwrap().id, "c");
    }
    #[test]
    fn js_out() {
        let out = |s: &str| match crate::live::parse(s).unwrap().what { crate::live::What::Out(o) => *o, _ => panic!() };
        let mut p = Plugin { on: true, ..Plugin::parse("j", PathBuf::new(), "name=甲\nicon=E916\njs=main.js\nrun=old.exe\nisland=1\npermissions=net, 没有\nset=n | 数 | text 5".into(), &[]) };
        assert!(p.run.is_empty() && p.alive() && p.perms == ["net"]);
        assert!(p.load_msg(&[("j".into(), "n".into(), "a\"b".into())]).contains(r#""sets":{"n":"a\"b"}"#));
        assert!(p.put(out(r#"{"t":"out","id":"j","bar":{"text":"{left:5}"},"ui":[{"tag":"row","text":"a","open":"calc.exe"},{"tag":"row","text":"b","open":":settings"}],"island":{"text":"到点","level":"urgent"}}"#), true));
        // 没有 run 权限：打开程序的那一行点了没反应
        assert_eq!((p.bar.text.as_str(), p.bar.icon, p.els()[0].open.as_str(), p.els()[1].open.as_str(), p.on_isle()), ("00:00", 0xE916, "", ":settings", Some(Level::Urgent)));
        // 只改一部分，别的不动；改设置后也接着用
        p.put(out(r#"{"t":"out","id":"j","island":null}"#), true);
        let mut n = Plugin::parse("j", PathBuf::new(), "name=乙\njs=main.js".into(), &[]);
        n.keep(&mut p);
        assert!(n.on_isle().is_none() && n.els().len() == 2 && n.bar.text == "00:00" && n.name == "乙" && n.on);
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
        assert_eq!(h.wait(true, true, all), None);
        // 倒计时看得见才每秒醒；不改动别的变量
        let end = unix() / 1000 + 100;
        feed(&mut h, &format!("{{left:{end}}} {{cpu}}\n===\nbar a | value={{left:{end}:200}}\nwake {end}"));
        assert!(h.list[0].bar.text.starts_with("01:") && h.list[0].bar.text.ends_with(" {cpu}"), "{}", h.list[0].bar.text);
        assert!(h.list[0].els()[0].value.parse::<f32>().is_ok_and(|v| (49.0..=50.0).contains(&v)));
        assert!(h.counting() && h.wait(true, true, all).unwrap() <= 1005 && h.view("wakes").unwrap() <= 1005);
        assert!((98_000..=100_000).contains(&h.wait(true, true, none).unwrap()) && h.wait(false, true, all).is_none());
        // 没到时间不运行；每次输出都会换掉上次约的
        assert_eq!((h.tick(HWND::default(), false, true, true), h.list[0].busy), ([false; 3], false));
        feed(&mut h, &format!("{{left:{}}}\n===\ntext a", end - 200));
        assert_eq!((h.list[0].bar.text.clone(), h.wait(true, true, all), h.view("wakes")), ("00:00".into(), None, None));
        // 过去的时间：先立即补一次，之后至少隔 5 秒。忙的时候不催
        feed(&mut h, "a\n===\nwake 5");
        assert_eq!(h.wait(true, true, all), Some(20));
        h.list[0].busy = true;
        assert_eq!(h.wait(true, true, all), None);
        h.list[0].busy = false;
        (h.list[0].wake, h.list[0].woke) = (0, Some(Instant::now()));
        feed(&mut h, "a\n===\nwake 5");
        assert!((4000..=5000).contains(&h.wait(true, true, all).unwrap()));
        h.tick(HWND::default(), false, true, true);
        assert!(!h.list[0].busy);
        // 约好的那次失败了会再试，连续三次停下
        for n in 1..=3 {
            h.list[0].failed("坏".into(), true);
            assert_eq!(h.wait(true, true, all).is_some(), n < 3);
        }
        // 提醒：只留最新一条，标明来自插件；停用后作废，约的时间也取消
        feed(&mut h, "a\n===\nnotify 甲");
        feed(&mut h, "a\n===\nnotify 乙\nwake 99999999999");
        let n = h.say().unwrap();
        assert!(n.title == "乙" && n.app.contains('甲') && n.plug() == Some("wakes") && h.say().is_none() && h.list[0].say_icon == 0xE916);
        feed(&mut h, "a\n===\nnotify 丙\nwake 99999999999");
        assert_eq!(h.wait(true, true, all), Some(86_400_000));
        h.sync(&[], false);
        assert!(h.say().is_none() && h.wait(true, true, all).is_none());
        // 灵动岛：没写 island 就下岛；倒计时只在岛看得见时走
        let mut h = Host::default();
        h.list.push(Plugin { on: true, ..Plugin::parse("wakes", "C:\\p".into(), "name=甲\nrun=no-such-program-x\nicon=E916\nisland=1".into(), &[]) });
        h.list.push(Plugin { on: true, ..Plugin::parse(ISLE, "C:\\p".into(), "place=island\ntext={title}".into(), &[]) });
        let end = unix() / 1000 + 100;
        feed(&mut h, &format!("a\n===\nisland 专注 {{left:{end}}} | value={{left:{end}:200}} sub=第一个"));
        let p = &h.list[0];
        assert!(p.isle_bar().text.starts_with("专注 01:") && p.isle_bar().icon == 0xE916 && p.isle_bar().value.is_some_and(|v| v == 49 || v == 50) && p.isle_sub() == "第一个");
        assert_eq!((p.on_isle(), p.bar.text.as_str()), (Some(Level::Active), "a"));
        assert!(h.counting() && h.wait(true, true, all).unwrap() <= 1005 && h.wait(true, true, none).is_none() && h.pops.is_empty());
        // 顶栏没有「插件」模块也照常
        assert!(h.wait(false, true, all).is_some());
        feed(&mut h, "a\n===\ntext b");
        assert_eq!((h.list[0].on_isle(), h.counting()), (None, false));
        // 要紧的弹一下，内容不变不重复；离开后再来可以再弹，但次数有限
        for (s, n) in [("甲", 1), ("甲", 1), ("乙", 2)] { feed(&mut h, &format!("a\n===\nisland {s} | level=urgent")); assert_eq!(h.pops.len(), n); }
        feed(&mut h, "a");
        feed(&mut h, "a\n===\nisland 乙 | level=urgent");
        assert_eq!(h.pops.len(), 3);
        for i in 0..9 { feed(&mut h, &format!("a\n===\nisland {i} | level=urgent")); }
        assert_eq!(h.pops.len(), SAYS);
        // 主人不让它上岛
        feed(&mut h, &format!("a\n===\nisland {{left:{end}}}"));
        h.list[0].isle_ok = false;
        assert!(h.list[0].on_isle().is_none() && h.wait(true, true, all).is_none());
    }
    #[test]
    fn isles() {
        let e = parse_out("a\n===\nisland 甲 | 乙 | level=passive value=140 color=#30D158\nrow x").5.unwrap();
        let s = show(&e, 0xE916, |t| t.into()).unwrap();
        assert_eq!((s.line.text.as_str(), s.line.value, s.line.color, s.line.icon, s.level), ("甲 | 乙", Some(100), Some(0x30D158), 0xE916, Level::Passive));
        // 只写名字、文字是空的都不算；面板里没有这个元素，别的元素也不认 level
        assert!(parse_out("a\n===\nisland").5.is_none() && show(&parse_out("a\n===\nisland  | icon=E916").5.unwrap(), 0, |t| t.into()).is_none());
        assert!(crate::panel::el("island 甲").is_none() && crate::panel::el("row 甲 | level=active").unwrap().text.contains("level"));
        // 不用脚本也行：内容直接写在清单里
        let p = |id: &str, src: &str, sets: &[(String, String, String)]| Plugin { on: true, ..Plugin::parse(id, PathBuf::new(), src.into(), sets) };
        let mut h = Host { list: vec![p("a", "text=x\nisland={self} MB | level=passive\nplace=dock", &[])], ..Default::default() };
        h.list[0].next = Some(Instant::now());
        assert!(h.tick(HWND::default(), false, false, true)[2] && h.list[0].isle_bar().text.ends_with(" MB") && h.list[0].on_isle() == Some(Level::Passive));
        // 老写法只当小圆点；官方的灵动岛自己不算
        let old = Plugin { bar: line("甲"), ..p("b", "place=island\ntext=甲", &[]) };
        assert_eq!((old.on_isle(), old.isle_sub()), (Some(Level::Passive), "b"));
        assert!(!p("b", "island=1", &[("b".into(), ISLE_ON.into(), "0".into())]).isle_ok && !p("c", "island=0", &[]).joins() && !p(ISLE, "place=island", &[]).joins());
    }
    /// 岛的外观和功能只听官方的，别的插件写了也没用
    #[test]
    fn isle_host() {
        let p = |id: &str, src: &str| Plugin { on: true, ..Plugin::parse(id, PathBuf::new(), src.into(), &[]) };
        let mut h = Host { list: vec![p("a", "place=island\nflash_hist=1\nopt_shape=1"), p("b", "island=1"), p("c", "text=x")], ..Default::default() };
        assert!(h.isle().is_none());
        h.list.push(p(ISLE, "place=island\nflash_hist=0"));
        assert!(h.isle().is_some_and(|p| !p.feats.iter().any(|f| f == "hist") && p.opts.is_empty()));
        assert_eq!(h.isle_line(), [ISLE_MUSIC, "a", "b"]);
        h.sets = vec![(ISLE.into(), ISLE_ORDER.into(), "b,没有,:music,b".into())];
        assert_eq!(h.isle_line(), ["b", ISLE_MUSIC, "a"]);
    }
    #[test]
    fn manifest() {
        let p = Plugin::parse("x", "C:\\p".into(), "\u{feff}name=名\nrun=a.exe\nevery=1\nmemory=9999\nmenu=目录 | open=\"{dir}\\z\"\n#text=no".into(), &[]);
        assert_eq!((p.name.as_str(), p.every, p.memory, p.menu()[0].open.as_str()), ("名", 5, 512, "C:\\p\\z"));
    }
    #[test]
    fn meta() {
        let p = |s: &str| Plugin::parse("x", PathBuf::new(), s.into(), &[]);
        let a = p("version= v1.2.0\napi=3\npermissions=net, 坏的 ,window,net\njs=main.js");
        assert_eq!((a.version.as_str(), a.api, a.perms.join(","), a.js.as_str(), a.too_new()), ("1.2.0", 3, "net,window".into(), "main.js", false));
        assert!(p("api=9999").too_new() && !p("name=旧的").too_new());
        // 只能是自己文件夹里的脚本
        for s in ["..\\a.js", "a/b.js", "C:a.js", ".js", "a.exe"] { assert_eq!(p(&format!("js={s}")).js, "", "{s}"); }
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
        let t = s.expand("{mem}% {nope} {self} {", "");
        assert!(t.contains("% {nope} ") && t.ends_with(" {") && !t.starts_with('{'), "{t}");
    }
    #[test]
    fn nic() {
        let p = |src: &str, sets: &[(String, String, String)]| Plugin::parse("n", PathBuf::new(), src.into(), sets).nic;
        let on = [("n".to_string(), "nic".to_string(), "以太网 2".to_string()), ("x".into(), "nic".into(), "WLAN".into())];
        // 已发布的插件不用改：变量写在选项里也算
        let src = "set=show | 显示 | choice 全部:↓{down} ↑{up}; 仅下载:↓{down}\ntext={@show}";
        assert_eq!((p(src, &[]), p(src, &on)), (Some(String::new()), Some("以太网 2".into())));
        assert_eq!((p("text={cpu}%", &on), p("#text={up}", &on), p("set=nic | 名称 | text\ntext={up}", &on)), (None, None, None));
        // 各看各的网卡，互不影响；不存在的网卡是 0
        let mut s = Sampler::default();
        let mut feed = |nic: &str, down: f64| s.nets.push(Flow { nic: nic.into(), last: (1, 0, 0), at: Instant::now(), rate: (down, 0.0) });
        feed("", 5e3);
        feed("甲", 2e6);
        assert_eq!((s.expand("{down}", ""), s.expand("{down}", "甲"), s.expand("{down} {up}", "没有这块网卡")), ("5K/s".into(), "2.0M/s".into(), "0K/s 0K/s".into()));
    }
    #[test]
    fn panel_vars() {
        let mut h = Host::default();
        h.list.push(Plugin::parse("x", "C:\\p".into(), "panel=custom\nwidth=9999\nui=title 占用 | right={self}\nui=row 目录 | open=\"{dir}\\a\"".into(), &[]));
        assert_eq!((h.view("x"), h.view("没有")), (Some(1000), None));
        let p = &h.list[0];
        assert!(p.els()[0].right.parse::<u32>().is_ok(), "{:?}", p.els());
        assert_eq!((p.els()[1].open.as_str(), p.width), ("C:\\p\\a", 760.0));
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
    /// 写入端还被别的进程拿着也不会卡住
    #[test]
    fn pipe_held_open() {
        let (mut r, mut w) = (HANDLE::default(), HANDLE::default());
        unsafe { CreatePipe(&mut r, &mut w, None, OUT as u32).unwrap(); }
        let (r, w) = (Own(r), Own(w));
        assert!(ready(r.0).is_empty());
        let t = vec![b'x'; 10_000];
        unsafe { windows::Win32::Storage::FileSystem::WriteFile(w.0, Some(&t), None, None).unwrap(); }
        assert_eq!(ready(r.0), t);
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
    fn agentspeed_and_clock_replaces_manifest() {
        assert_eq!(parse_agentspeed("Agent Speed: 每秒 420 个 token，赛车"), Some(("420".into(), "赛车".into())));
        assert_eq!(parse_agentspeed("Agent Speed: 每秒 1.5K 个 token，火箭"), Some(("1.5K".into(), "火箭".into())));
        assert_eq!(parse_agentspeed("Agent Speed: 每秒 0 个 token"), Some(("0".into(), "".into())));
        assert_eq!(parse_agentspeed("Agent Speed: 空闲"), Some(("0".into(), "".into())));
        assert_eq!(parse_agentspeed("Agent Speed: 156 tok/s"), Some(("156".into(), "".into())));
        assert_eq!(parse_agentspeed(""), None);
        let p = Plugin::parse("agent-speed", "C:\\p".into(), "name=AS\nicon=mac:gauge\nclick=tray:agentspeed.exe\ntext={agentspeed}\nevery=1".into(), &[]);
        assert_eq!((p.mac_icon.as_str(), p.click.as_str(), p.every), ("gauge", "tray:agentspeed.exe", 1));
        let c = Plugin::parse("youxiao-calendar", "C:\\p".into(), "name=YX\nreplaces=clock\nclick=keys:ctrl+alt+x".into(), &[]);
        assert_eq!(c.replaces, vec!["clock".to_string()]);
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
    #[test]
    fn slot_manifest() {
        let mut p = Plugin::parse_in("zh", "a", "C:\\p".into(), "name=M\nslot=tray_child\nslot_class=FooMonitor\nslot_title=Foo\nslot_classic=0\nslot_seek=1\nslot_max=9999\nevery=1".into(), &[]);
        assert!(p.is_slot() && p.err.is_empty() && p.slot_classic == Some(false) && p.slot_seek && p.slot_max == 1200.0);
        assert!(p.slot_spec().is_none());
        p.on = true;
        p.reset();
        assert!(p.next.is_none() && !p.visible());
        let mut bad = Plugin::parse_in("zh", "b", "C:\\p".into(), "slot=tray_child".into(), &[]);
        assert!(bad.is_slot() && !bad.err.is_empty());
        bad.on = true;
        bad.reset();
        assert!(bad.slot_spec().is_none() && !bad.err.is_empty());
        let unknown = Plugin::parse_in("zh", "u", "C:\\p".into(), "slot=bogus\nplace=dock\nrun=cmd.exe".into(), &[]);
        assert!(!unknown.is_slot() && !unknown.err.is_empty() && !unknown.runnable(true, true, true));
        let docked = Plugin::parse_in("zh", "d", "C:\\p".into(), "slot=tray_child\nslot_class=D\nplace=dock\nrun=cmd.exe\nevery=10\ncover=1".into(), &[]);
        assert!(docked.place == Place::Bar && docked.slot_run() && docked.every == 0 && docked.err.is_empty() && !docked.music());
        assert!(docked.runnable(true, true, true) && !docked.runnable(false, true, true) && !docked.runnable(true, false, true));
        let mut mh = Host::default();
        mh.list = vec![docked.clone()];
        mh.sync(&["d".into()], false);
        assert!(!mh.media_needs().0);
        mh.list[0].next = None;
        mh.media_changed();
        assert!(mh.list[0].next.is_none());
        let mut h = Host::default();
        h.list = vec![p, bad, Plugin::parse_in("zh", "c", "C:\\p".into(), "slot=tray_child\nslot_class=BarMonitor\nslot_max=10".into(), &[])];
        h.sync(&["a".into(), "b".into(), "c".into()], false);
        assert!(h.has_slots());
        let slots = h.slots();
        assert_eq!(slots.len(), 2);
        assert_eq!((slots[0].id.as_str(), slots[0].class.as_str(), slots[0].title.as_str(), slots[0].classic), ("a", "FooMonitor", "Foo", Some(false)));
        assert_eq!((slots[1].id.as_str(), slots[1].max_w, slots[1].classic), ("c", 40.0, None));
        assert!(h.wait(true, true, [true; 3]).is_none());
    }
    #[test]
    fn writeback_limit_is_not_shared_by_the_first_two_plugins() {
        let src = (0..32).map(|i| format!("set=k{i} | {i} | switch 0\n")).collect::<String>();
        let mut out = vec![];
        for id in 0..10 {
            let p = Plugin::parse(&id.to_string(), PathBuf::new(), src.clone(), &[]);
            for i in 0..32 { p.queue_set(&mut out, format!("k{i}"), "true"); }
            p.queue_set(&mut out, "k0".into(), "false");
            p.queue_set(&mut out, "k0".into(), "invalid");
        }
        assert_eq!(out.len(), crate::live::QUEUE);
        assert_eq!(out[32], ("1".into(), "k0".into(), "0".into()));
        assert_eq!(out.last().unwrap().2, "1");
    }

    #[test]
    fn writeback_is_scoped_to_the_edited_key() {
        let mut h = Host::default();
        let mut c = crate::config::Config::default();
        let src = "js=main.js\npermissions=run\nset=text | 文 | text abc\nset=n | 数 | slider 1 5 1 2\nset=sw | 开关 | switch 0\nmenu={@text}";
        for id in ["a", "b"] {
            h.list.push(Plugin { on: true, ..Plugin::parse(id, PathBuf::new(), src.into(), &[]) });
        }
        let write = |id: &str, k: &str, v: &str| (id.into(), k.into(), v.into());
        h.sets_out = vec![write("a", "text", "late"), write("a", "n", "3"), write("a", "sw", "1"), write("b", "text", "new")];
        assert!(h.writeback(&mut c, |id, k| id == "a" && matches!(k, "text" | "n")));
        assert_eq!(c.sets, [write("a", "sw", "1"), write("b", "text", "new")]);
        h.set(&c.sets);
        assert_eq!(h.list[1].menu()[0].text, "new");
        h.sets_out = vec![write("a", "n", "2"), write("b", "text", "new")];
        assert!(!h.writeback(&mut c, |_, _| false));
        assert_eq!(c.val("a", "n"), None);
        h.sets_out = vec![write("a", "sw", "0"), write("b", "text", "abc")];
        h.reset_sets("a");
        assert!(h.writeback(&mut c, |_, _| false));
        assert_eq!((c.val("a", "sw"), c.val("b", "text")), (Some("1"), Some("abc")));
        h.sets_out.push(write("b", "text", "old"));
        h.sync(&["a".into()], false);
        assert!(!h.writeback(&mut c, |_, _| false));
    }

    #[test]
    fn defaults_templates_and_write_permissions() {
        let src = "def= clock : {time:HH:mm} \ndef=missing:{down}\nset.en=clock | Time | choice Seconds:{time:ss}; Minutes:{time:HH:mm}\nset=clock | 时间 | choice 秒:{time:ss}; 分:{time:HH:mm}\ntext={@clock}\nmenu={@clock}\nset=key | 入口 | text main\njs={@key}.js\nset=perm | 权限 | text net\npermissions.en={@perm}\nset=other | 说明 | text hello\nset=other | 重复 | switch 1";
        for code in ["zh", "en"] {
            let parse = |sets: &[_]| Plugin::parse_in(code, "a", PathBuf::new(), src.into(), sets);
            let p = parse(&[]);
            assert_eq!(p.fields.len(), 4);
            assert_eq!(p.vals(&[])[0].1, "{time:HH:mm}");
            assert_eq!((p.text.as_str(), p.menu()[0].text.as_str()), ("{time:HH:mm}", "{time:HH:mm}"));
            assert!(p.nic.is_none());
            assert!(p.check_set("key", "other").is_none() && p.check_set("perm", "run").is_none());
            let sets = [("a".into(), "clock".into(), "{time:ss}".into())];
            let q = parse(&sets);
            assert_eq!((q.text.as_str(), q.vals(&sets)[0].1.as_str()), ("{time:ss}", "{time:ss}"));
        }
        let p = Plugin::parse("a", PathBuf::new(), "set=a | a | text {@b}{@b}\nset=b | b | text x\ntext={@a} {@b} {@missing}".into(), &[]);
        assert_eq!(p.text, "{@b}{@b} x {@missing}");
    }

    #[test]
    fn action_defaults_and_user_settings() {
        let src = "js=main.js\nset=target | 目标 | text calc.exe\nmenu=打开 | open={@target}\nui=row 打开 | open={@target}";
        let parse = |sets: &[_]| Plugin::parse("a", PathBuf::new(), src.into(), sets);
        let saved = [("a".into(), "target".into(), "notepad.exe".into())];
        for (p, target) in [(parse(&[]), "calc.exe"), (parse(&saved), "notepad.exe")] {
            assert_eq!((p.base[0].open.as_str(), p.ui_t[0].open.as_str()), (target, target));
            assert_eq!(p.check_set("target", "powershell.exe"), None);
        }
    }

    #[test]
    fn writeback_respects_other_locales() {
        for key in ["permissions", "js", "run", "replaces", "api", "lyrics", "cover", "anim", "place", "text", "menu", "ui"] {
            let src = format!("js=main.js\nset=v | 值 | text x\n{key}.en={{@v}}");
            let parse = |s| Plugin::parse_in("zh", "a", PathBuf::new(), s, &[]);
            assert_eq!(parse(src.clone()).check_set("v", "1"), None, "{key}");
            let p = parse(format!("{src}\npermissions=run"));
            assert_eq!(p.check_set("v", "1").is_some(), matches!(key, "menu" | "ui"), "{key}");
        }
    }

    #[test]
    fn online_lyrics_require_user_setting() {
        let src = "js=main.js\nset=mode | 歌词 | choice 关:0; 在线:online\nlyrics={@mode}\ncover=1\ntext={lyric}";
        let mut h = Host::default();
        h.list.push(Plugin { on: true, ..Plugin::parse("a", PathBuf::new(), src.into(), &[]) });
        assert_eq!(h.list[0].check_set("mode", "online"), None);
        assert_eq!(h.media_needs(), (true, true, false));
        h.set(&[("a".into(), "mode".into(), "online".into())]);
        assert_eq!(h.media_needs(), (true, true, true));
        assert_eq!(h.list[0].check_set("mode", "0"), None);
    }

    #[test]
    fn script_opens_own_settings() {
        let mut p = Plugin::parse("a", PathBuf::new(), "js=main.js".into(), &[]);
        assert!(p.may_open(":settings:a") && !p.may_open(":settings:other"));
        assert!(p.may_open("https://example.com") && !p.may_open("calc.exe"));
        p.perms.push("run".into());
        assert!(p.may_open(":settings:other"));
    }

    #[test]
    fn icon_plugins() {
        let src = "name=图标\napi=6\nset=z | 样式 | text a.zip\nicons={@z}\nicon_app=chrome.exe | c.png\nicon_sys=bell | b.png\n";
        let p = |id: &str, s: &str, sets: &[(String, String, String)]| Plugin::parse(id, PathBuf::new(), s.into(), sets);
        let mut h = Host { list: vec![p("i", src, &[]), p("new", "api=99\nicons=a.zip", &[]), p("x", "text=a", &[])], ..Default::default() };
        let on: Vec<String> = ["x", "new", "i"].map(String::from).to_vec();
        let v = h.arts(&on);
        assert_eq!((v.len(), v[0].id.as_str(), v[0].decl.zip.as_str(), v[0].decl.apps.len(), v[0].decl.sys.len()), (1, "i", "a.zip", 1, 1));
        assert!(h.arts(&[]).is_empty() && h.list[0].plain() && !h.list[2].plain());
        // 设置里换了另一包，要重新准备
        assert!(h.set(&[("i".into(), "z".into(), "b.zip".into())]) && h.arts(&on)[0].decl.zip == "b.zip");
        // 有问题也不在顶栏上占地方
        h.list[0].err = "坏的".into();
        assert!(h.list[0].plain());
    }
    #[test]
    fn writeback_actions_and_bar_icon() {
        let src = "menu={@label}\nmenu={@label} | open=original.exe\nui=row Open | open={@target}\njs=main.js\nicon={@ic}\nset=label | Label | text A\nset=target | Target | text :settings\nset=ic | Icon | text E916";
        let sets = [("a".into(), "label".into(), "B | open=other.exe".into()), ("a".into(), "target".into(), "other.exe".into()), ("a".into(), "ic".into(), "E917".into())];
        let mut p = Plugin::parse("a", PathBuf::new(), src.into(), &[]);
        let mut q = Plugin::parse("a", PathBuf::new(), src.into(), &sets);
        assert_eq!((q.base[0].open.as_str(), q.ui_t[0].open.as_str()), ("other.exe", "other.exe"));
        assert_eq!(q.base[1].open, "original.exe");
        assert_eq!(q.check_set("label", "B | open=other.exe"), None);
        assert_eq!(q.check_set("target", "other.exe"), None);
        let allowed = Plugin::parse("a", PathBuf::new(), format!("{src}\npermissions=run"), &sets);
        assert_eq!(allowed.check_set("label", "B").as_deref(), Some("B"));
        assert_eq!(allowed.check_set("target", "other.exe").as_deref(), Some("other.exe"));
        p.put_bar(line("script"), 0);
        q.keep(&mut p);
        assert_eq!((q.bar.text.as_str(), q.bar.icon), ("script", 0xE917));
        q.put_bar(line("override | icon=E917"), 0);
        p.keep(&mut q);
        assert_eq!(p.bar.icon, 0xE917);
    }

    #[test]
    fn slider_precision_and_bounds() {
        assert_eq!(snap(0.0, 1.0, 0.1, 0.25), 0.3);
        assert_eq!(snap(0.001, 0.004, 0.001, 0.003), 0.003);
        assert!(snap(-f32::MAX, f32::MAX, 1.0, f32::MAX as f64).is_finite());
        assert_eq!(snap(0.001, 0.004, 0.001, -1.0), 0.001);
    }

    #[test]
    fn check_set_validates_fields() {
        let s = "name=测\nset=sw | 开关 | switch 1\nset=num | 数 | slider 1 5 0.5 2\nset=ch | 选 | choice 自由:free; 顶栏:bar\nset=col | 色 | color #0A84FF\nset=txt | 文 | text\n";
        let p = Plugin::parse_in("zh", "a", PathBuf::new(), s.into(), &[]);
        assert_eq!(p.check_set("sw", "1").as_deref(), Some("1"));
        assert_eq!(p.check_set("sw", "false").as_deref(), Some("0"));
        assert_eq!(p.check_set("sw", "yes"), None);
        assert_eq!(p.check_set("num", "3.4").as_deref(), Some("3.5"));
        assert_eq!(p.check_set("num", "99").as_deref(), Some("5"));
        assert_eq!(p.check_set("num", "NaN"), None);
        assert_eq!(p.check_set("ch", "bar").as_deref(), Some("bar"));
        assert_eq!(p.check_set("ch", "other"), None);
        assert_eq!(p.check_set("col", "#0a84ff").as_deref(), Some("#0A84FF"));
        assert_eq!(p.check_set("col", "").as_deref(), Some(""));
        assert_eq!(p.check_set("col", "red"), None);
        assert_eq!(p.check_set("txt", "a\nb\tc").as_deref(), Some("abc"));
        assert_eq!(p.check_set(":isle", "0"), None);
        assert_eq!(p.check_set("unknown", "1"), None);
        // def= 可在自然排序下指定非首项默认，且非法值会被忽略
        let s2 = "name=测\nset=p | 手感 | choice Q弹:bouncy; 标准:normal; 柔和:soft; 基础:off\nset.en=p | Feel | choice Bouncy:bouncy; Std:normal; Soft:soft; Basic:off\ndef=p:soft\ndef=p:invalid\n";
        let zh = Plugin::parse_in("zh", "a", PathBuf::new(), s2.into(), &[]);
        let en = Plugin::parse_in("en", "a", PathBuf::new(), s2.into(), &[]);
        assert_eq!((zh.fields[0].def.as_str(), en.fields[0].def.as_str()), ("soft", "soft"));
    }

    #[test]
    fn field_opts_keep_and_prune() {
        let s = "js=main.js\nset=cmd | 命令 | text\nset=sw | 开关 | switch 0\n";
        let mut p = Plugin::parse_in("zh", "a", PathBuf::new(), s.into(), &[]);
        p.field_opts.insert("cmd".into(), vec![("Auto".into(), String::new())]);
        let mut n = Plugin::parse_in("zh", "a", PathBuf::new(), s.into(), &[]);
        n.keep(&mut p);
        assert_eq!(n.field_opts.get("cmd").map(Vec::len), Some(1));
        let mut narrowed = Plugin::parse_in("zh", "a", PathBuf::new(), "js=main.js\nset=sw | 开关 | switch 0\n".into(), &[]);
        narrowed.keep(&mut n);
        narrowed.field_opts.retain(|k, _| narrowed.fields.iter().any(|f| f.key == *k && f.ctl == Ctl::Text));
        assert!(narrowed.field_opts.is_empty());
        n.field_opts.insert("cmd".into(), vec![("Auto".into(), String::new())]);
        n.reset();
        assert!(n.field_opts.is_empty());
    }
}
