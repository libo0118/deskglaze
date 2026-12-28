//! 配置：%APPDATA%\DeskGlaze\config.ini，简单的 key=value。
//! 标量设置集中在 Opts（Copy），动画每帧复制它不产生堆分配。
use std::path::PathBuf;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pin {
    pub name: String,
    pub target: String,
    pub args: String,
    /// 自定义图标文件（png / jpg / ico / exe），空则用应用自带图标
    pub icon: String,
    /// Dock 上的分组编号，相同的叠成一个；空的单独显示
    pub group: String,
}

/// 应用面板里的分组：名称、包含项以及是否折叠
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Group { pub name: String, pub items: Vec<String>, pub fold: bool }
/// 分组名去掉配置文件里有特殊含义的字符，过长的截短
pub fn group_name(s: &str) -> String { s.replace(['|', '\n', '\r'], " ").trim().chars().take(24).collect::<String>().trim().into() }
#[derive(Clone, Debug, PartialEq)]
pub struct Hotkey { pub keys: String, pub target: String, pub args: String }

/// 顶栏模块：(标识, 显示名)
pub const MODS: [(&str, &str); 14] = [
    ("logo", "mod.logo"), ("app", "mod.app"), ("menu", "mod.menu"), ("plugins", "mod.plugins"), ("tray", "mod.tray"),
    ("desks", "mod.desks"), ("ime", "mod.ime"), ("status", "mod.status"), ("notif", "mod.notif"), ("clock", "mod.clock"),
    ("start", "mod.start"), ("tasks", "mod.tasks"), ("user", "mod.user"), ("control", "mod.control"),
];

/// 控制中心的模块：(标识, 显示名, 图标, 形状)。形状：0 方块（一行两个）1 整行 2 小按钮（一行五个）
pub const CTLS: [(&str, &str, u32, u8); 30] = [
    ("wifi", "ctl.wifi", 0xE701, 0), ("bt", "ctl.bt", 0xE702, 0), ("dark", "ctl.dark", 0xE708, 0), ("net", "ctl.net", 0xE968, 0),
    ("dnd", "ctl.dnd", 0xE7ED, 0), ("hide", "ctl.hide", 0xE90E, 0), ("genie", "ctl.genie", 0xE81E, 0), ("lens", "ctl.lens", 0xEB42, 0),
    ("media", "ctl.media", 0xE8D6, 1), ("bright", "ctl.bright", 0xE706, 1), ("sound", "ctl.sound", 0xE767, 1), ("stats", "ctl.stats", 0xE9D9, 1),
    ("shot", "ctl.shot", 0xE7C5, 2), ("cast", "ctl.cast", 0xEBC6, 2), ("night", "ctl.night", 0xF08C, 2), ("power", "ctl.power", 0xE945, 2), ("sys", "ctl.sys", 0xE713, 2),
    ("lock", "ctl.lock", 0xE72E, 2), ("sleep", "ctl.sleep", 0xE708, 2), ("record", "ctl.record", 0xE714, 2), ("clip", "ctl.clip", 0xE77F, 2), ("calc", "ctl.calc", 0xE8EF, 2),
    ("task", "ctl.task", 0xE9F5, 2), ("desk", "ctl.desk", 0xE7F4, 2), ("term", "ctl.term", 0xE756, 2), ("files", "ctl.files", 0xE8B7, 2), ("emoji", "ctl.emoji", 0xE76E, 2), ("shut", "ctl.shut", 0xE7E8, 2),
    ("battery", "ctl.battery", 0xE83F, 1), ("monitor", "ctl.monitor", 0xE9D9, 2),
];
/// 插件也能当模块用，写成「@插件标识」；下标从 OWN 开始，按第一次见到的先后分配，只在这次运行里有效
pub const OWN: u8 = 64;
struct Own { id: &'static str, name: String, icon: u32, /** 在控制中心里的形状，没有或没启用是 None */ shape: Option<u8> }
static OWNS: std::sync::Mutex<Vec<Own>> = std::sync::Mutex::new(Vec::new());
pub fn own(id: &str) -> Option<u8> {
    if id.is_empty() || id.contains([',', '|', '=']) || id.chars().any(char::is_control) { return None; }
    let mut v = OWNS.lock().unwrap();
    let i = v.iter().position(|o| &o.id[1..] == id).or_else(|| (v.len() < 190).then(|| {
        v.push(Own { id: Box::leak(format!("@{id}").into_boxed_str()), name: id.into(), icon: 0, shape: None });
        v.len() - 1
    }))?;
    Some(OWN + i as u8)
}
/// 登记插件的名称、图标、在控制中心里的形状
pub fn own_as(id: &str, name: &str, icon: u32, shape: Option<u8>) {
    let Some(i) = own(id) else { return };
    let o = &mut OWNS.lock().unwrap()[(i - OWN) as usize];
    (o.name, o.icon, o.shape) = (name.into(), icon, shape);
}
fn owned<T>(i: u8, f: impl FnOnce(&Own) -> T) -> Option<T> { OWNS.lock().unwrap().get(i.checked_sub(OWN)? as usize).map(f) }
/// 一共有多少个下标，给按下标排的表用
pub fn mods_len() -> usize { OWN as usize + OWNS.lock().unwrap().len() }
/// 顶栏模块的标识、显示名
pub fn mod_id(i: u8) -> &'static str { MODS.get(i as usize).map(|m| m.0).or_else(|| owned(i, |o| o.id)).unwrap_or("") }
pub fn mod_name(i: u8) -> String { MODS.get(i as usize).map(|m| crate::lang::tr(m.1).to_string()).or_else(|| owned(i, |o| o.name.clone())).unwrap_or_default() }
/// 控制中心的模块：(标识, 显示名, 图标, 形状)；插件没启用时是 None
pub fn ctl(i: u8) -> Option<(&'static str, String, u32, u8)> {
    if let Some(c) = CTLS.get(i as usize) { return Some((c.0, crate::lang::tr(c.1).to_string(), c.2, c.3)); }
    owned(i, |o| o.shape.map(|s| (o.id, o.name.clone(), if o.icon == 0 { 0xEA86 } else { o.icon }, s)))?
}
fn shape(i: u8) -> Option<u8> { CTLS.get(i as usize).map(|c| c.3).or_else(|| owned(i, |o| o.shape)?) }
fn ctl_id(i: u8) -> &'static str { CTLS.get(i as usize).map(|c| c.0).or_else(|| owned(i, |o| o.id)).unwrap_or("") }
fn find(s: &str, base: impl Fn(&str) -> Option<usize>) -> Option<u8> { let s = s.trim(); match s.strip_prefix('@') { Some(id) => own(id), None => base(s).map(|i| i as u8) } }

/// 主题插件能改的外观选项（清单里写 look_名称=值）。只有长相，碰不到系统行为和隐私相关的开关
const LOOKS: [&str; 53] = [
    "style", "alpha", "blur", "bar_style", "bar_alpha", "panel_style", "panel_alpha", "panel_radius", "apps_style", "apps_alpha", "apps_radius", "apps_icon", "edge", "shadow", "speed",
    "icon", "mag_scale", "magnify", "gap", "radius", "margin", "align", "dock_w", "dock_h", "dot_style", "dot_accent", "icon_look", "tile", "labels", "hover_box", "dim",
    "bar_h", "bar_w", "bar_gap", "bar_radius", "bar_font", "bar_icon", "bar_pill", "bar_ink", "bar_bold", "font", "logo", "theme", "palette", "accent", "accent_auto", "bounce", "genie", "wobble", "apps_view", "apps_fx", "middle", "finish",
];
/// 主人自己改过的外观项记在这个设置里：那几项不再听主题的
const LOOK_OWN: &str = "#look";
/// 主题里的 (底色, 文字)：「1E1E2E,CDD6F4」
pub fn duo(s: &str) -> Option<(u32, u32)> { let h = |x: &str| { let x = x.trim().trim_start_matches('#'); (x.len() == 6).then(|| u32::from_str_radix(x, 16).ok())? }; let (a, b) = s.split_once(',')?; Some((h(a)?, h(b)?)) }
/// 一项外观：(来自哪个插件, 选项, 值)
pub type Look = (String, String, String);
pub fn look_ok(k: &str, v: &str) -> bool { match k { "dark" | "light" => duo(v).is_some(), k => LOOKS.contains(&k) && Opts::default().put_str(k, v) } }

const CONTROL: &str = "wifi,bt,dark,net,battery,media,bright,sound,stats,shot,cast,night,power,sys";
fn ctls(v: &str) -> Vec<u8> {
    let mut o: Vec<u8> = vec![];
    for s in v.split(',') { if let Some(i) = find(s, |s| CTLS.iter().position(|m| m.0 == s)) { if !o.contains(&i) { o.push(i); } } }
    o
}

pub const FROST: u8 = 0;
pub const LIQUID: u8 = 1;
pub const CLEAR: u8 = 2;
pub const SOLID: u8 = 3;

/// 底板的画法（finish），与材质无关。编号存在配置和主题里，只能往后加；0 是一直以来的样子
pub const BOLD: u8 = 1;
pub const NEON: u8 = 2;
pub const BLEND: u8 = 3;
pub const WIRE: u8 = 4;
pub const LIFT: u8 = 5;
/// Dock 没有整块底板，每个图标一块
pub const TILES: u8 = 6;
/// Dock 的底板只有下半截，图标立在上面
pub const STAND: u8 = 7;
pub const FLAT: u8 = 8;
pub const FINISHES: [&str; 9] = ["finish.none", "finish.bold", "finish.neon", "finish.blend", "finish.wire", "finish.lift", "finish.tiles", "finish.shelf", "finish.flat"];

macro_rules! opts {
    (flag { $($b:ident = $bd:expr,)* } num { $($n:ident = $nd:expr, $lo:expr, $hi:expr;)* } pick { $($p:ident = $pd:expr, $pm:expr;)* }) => {
        #[derive(Clone, Copy, Debug, PartialEq)]
        pub struct Opts { $(pub $b: bool,)* $(pub $n: f32,)* $(pub $p: u8,)* pub accent: u32, /** 正在处理的这块屏不显示顶栏 / Dock，不存盘（见 view.rs） */ pub no_bar: bool, pub no_dock: bool }
        impl Default for Opts {
            fn default() -> Opts { Opts { $($b: $bd,)* $($n: $nd,)* $($p: $pd,)* accent: 0x0A84FF, no_bar: false, no_dock: false } }
        }
        impl Opts {
            pub fn flag(&mut self, k: &str) -> Option<&mut bool> { match k { $(stringify!($b) => Some(&mut self.$b),)* _ => None } }
            /// (值, 最小, 最大)
            pub fn num(&mut self, k: &str) -> Option<(&mut f32, f32, f32)> { match k { $(stringify!($n) => Some((&mut self.$n, $lo, $hi)),)* _ => None } }
            /// (值, 选项个数)
            pub fn pick(&mut self, k: &str) -> Option<(&mut u8, u8)> { match k { $(stringify!($p) => Some((&mut self.$p, $pm)),)* _ => None } }
            fn write(&self, s: &mut String) {
                $(*s += &format!("{}={}\n", stringify!($b), self.$b as u8);)*
                $(*s += &format!("{}={}\n", stringify!($n), self.$n);)*
                $(*s += &format!("{}={}\n", stringify!($p), self.$p);)*
                *s += &format!("accent={:06X}\n", self.accent);
            }
        }
    };
}

opts! {
    flag {
        tile = true, magnify = true, autohide = false, hide_taskbar = true, tray_host = true, own_toasts = true, previews = true, glance = true, update = true,
        apps_button = true, show_bin = true, apps_names = true, apps_tools = false, apps_junk = false, show_running = true, desk_here = false, labels = true, bounce = true, genie = true, panel_fx = true, wobble = false, click_min = true, wheel = false,
        bar = true, st_battery = true, st_percent = false, st_net = true, st_volume = true, st_control = true, dnd = false, admin = true,
        dock = true, lens = false, task_names = false, dot_accent = false, accent_auto = false, bar_bold = false, dim = false, hover_box = false, apps_end = false, stack = true, wins_here = true, tray_notes = true, tray_drag = false, bar_autohide = false, bar_sliver = false, lunar = true, badges = false,
        slide_fx = true, dock_float = false, text_follow = false, week_sun = false, bar_max_any = false, dot_many = true, mac_icons = true, tray_mono = false, tile_custom = false, dock_desk = true, hide_mute = true,
    }
    num {
        icon = 48.0, 28.0, 80.0; mag_scale = 1.6, 1.1, 2.2; gap = 6.0, 0.0, 24.0; radius = 0.30, 0.0, 0.5;
        hide_wait = 0.4, 0.0, 3.0; dock_w = 0.0, 0.0, 100.0; dock_h = 0.0, 0.0, 40.0; margin = 6.0, 0.0, 40.0;
        alpha = 0.55, 0.0, 1.0; blur = 1.0, 0.0, 1.0; bar_alpha = 0.55, 0.0, 1.0;
        bar_h = 30.0, 24.0, 48.0; bar_w = 100.0, 40.0, 100.0; bar_gap = 0.0, 0.0, 20.0; bar_radius = 0.0, 0.0, 24.0;
        bar_font = 13.0, 11.0, 18.0; bar_icon = 15.0, 12.0, 22.0; tray_max = 8.0, 0.0, 16.0; toast_secs = 5.0, 2.0, 20.0;
        panel_alpha = 0.80, 0.0, 1.0; panel_radius = 0.0, 0.0, 32.0;
        apps_alpha = 0.80, 0.0, 1.0; apps_radius = 0.0, 0.0, 40.0; apps_w = 760.0, 480.0, 1600.0; apps_h = 540.0, 360.0, 1200.0; apps_icon = 52.0, 32.0, 80.0;
        group_icon = 48.0, 32.0, 80.0; group_gap = 12.0, 0.0, 36.0; group_radius = 0.45, 0.0, 1.0; group_alpha = 0.82, 0.0, 1.0;
        edge = 1.0, 0.0, 1.6; shadow = 1.0, 0.0, 2.0; speed = 1.0, 0.5, 2.0; ui_scale = 1.0, 0.75, 1.5;
    }
    pick {
        style = FROST, 4; bar_style = 0, 5; theme = 0, 4; bar_ink = 0, 3; bar_max = 0, 4; align = 1, 3; middle = 0, 3; logo = 0, 7; toast_pos = 0, 4;
        panel_style = 0, 5; apps_style = 0, 5; apps_view = 0, 7; apps_pos = 0, 10; apps_fx = 0, 4; apps_tab = 1, 5; apps_sort = 0, 4; apps_group_view = 0, 2; start_pins = 0, 2;
        bar_pos = 0, 2; dock_pos = 0, 3; hide_when = 0, 3; bar_hide_when = 0, 3; dot_style = 0, 6; icon_look = 0, 4; bar_pill = 0, 3; font = 0, 6;
        lang = 0, 3; palette = 0, 12; bar_user = 0, 3; bar_wheel = 0, 3; bar_dbl = 0, 4;
        hot_a = 0, 9; hot_b = 0, 9; hot_c = 0, 9; hot_d = 0, 9;
        render = 0, 4; finish = 0, 9;
    }
}

/// 一套配色：深色、浅色模式各自的 (底色, 文字)，以及强调色
pub struct Pal { pub name: &'static str, pub dark: (u32, u32), pub light: (u32, u32), pub accent: u32 }
const fn pal(name: &'static str, dark: (u32, u32), light: (u32, u32), accent: u32) -> Pal { Pal { name, dark, light, accent } }
pub const PALS: [Pal; 12] = [
    pal("pal.default", (0x1E1E20, 0xFFFFFF), (0xF6F6F8, 0x101012), 0x0A84FF),
    pal("Nord", (0x2E3440, 0xECEFF4), (0xECEFF4, 0x2E3440), 0x5E81AC),
    pal("Catppuccin", (0x1E1E2E, 0xCDD6F4), (0xEFF1F5, 0x4C4F69), 0x8839EF),
    pal("Dracula", (0x282A36, 0xF8F8F2), (0xF8F8F2, 0x282A36), 0xBD93F9),
    pal("Gruvbox", (0x282828, 0xEBDBB2), (0xFBF1C7, 0x3C3836), 0xD65D0E),
    pal("Tokyo Night", (0x1A1B26, 0xC0CAF5), (0xE1E2E7, 0x343B58), 0x7AA2F7),
    pal("Rosé Pine", (0x191724, 0xE0DEF4), (0xFAF4ED, 0x575279), 0xEB6F92),
    pal("Everforest", (0x2D353B, 0xD3C6AA), (0xFDF6E3, 0x5C6A72), 0x8DA101),
    pal("Solarized", (0x002B36, 0xEEE8D5), (0xFDF6E3, 0x586E75), 0x268BD2),
    pal("One Dark", (0x282C34, 0xD7DAE0), (0xFAFAFA, 0x383A42), 0x4078F2),
    pal("pal.sakura", (0x3A2A33, 0xFBE9F0), (0xFFF0F5, 0x5A3A48), 0xF472A0),
    pal("pal.midnight", (0x000000, 0xF2F2F7), (0xFFFFFF, 0x101012), 0x5E5CE6),
];

impl Opts {
    /// 一个选项的值写成文字
    fn text_of(&mut self, k: &str) -> Option<String> {
        if k == "accent" { return Some(format!("{:06X}", self.accent)); }
        if let Some(b) = self.flag(k) { return Some((*b as u8).to_string()); }
        if let Some(n) = self.num(k) { return Some(n.0.to_string()); }
        self.pick(k).map(|p| p.0.to_string())
    }
    /// 反过来；超出范围的夹回去，不像样的不改，返回 false
    fn put_str(&mut self, k: &str, v: &str) -> bool {
        let v = v.trim();
        if k == "accent" { let Some(x) = u32::from_str_radix(v.trim_start_matches('#'), 16).ok().filter(|x| *x <= 0xFFFFFF) else { return false }; self.accent = x; return true; }
        if let Some(b) = self.flag(k) { if !matches!(v, "0" | "1") { return false; } *b = v == "1"; return true; }
        if let Some((x, lo, hi)) = self.num(k) { let Some(n) = v.parse::<f32>().ok().filter(|n| n.is_finite()) else { return false }; *x = n.clamp(lo, hi); return true; }
        if let Some((x, n)) = self.pick(k) { let Some(i) = v.parse::<u8>().ok().filter(|i| *i < n) else { return false }; *x = i; return true; }
        false
    }
    /// 换配色，强调色一起换；回到默认时，主人自己挑过的强调色保留
    pub fn set_pal(&mut self, i: u8) {
        let old = &PALS[self.palette as usize];
        if i > 0 { (self.accent, self.accent_auto) = (PALS[i as usize].accent, false); } else if self.accent == old.accent { self.accent = PALS[0].accent; }
        self.palette = i;
    }
    /// 按主题设置决定是否深色
    pub fn dark(&self) -> bool {
        match self.theme {
            1 => false,
            2 => true,
            3 => { let h = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() }.wHour; !(7..19).contains(&h) }
            _ => crate::sys::dark(),
        }
    }
    /// Dock 上默认的运行指示跟着底板的画法走；主人指定过的听主人的
    pub fn dot(&self) -> u8 { match (self.dot_style, self.finish) { (0, BOLD) => 4, (0, NEON) => 2, (0, FLAT) => 3, (0, _) => 1, (k, _) => k } }
    /// 顶栏实际材质：(风格, 不透明度)
    pub fn bar_look(&self) -> (u8, f32) { if self.bar_style == 0 { (self.style, self.alpha) } else { (self.bar_style - 1, self.bar_alpha) } }
    /// 是否有任何地方用到系统模糊；都不用时不创建合成器，最省内存
    pub fn needs_glass(&self) -> bool { self.style != SOLID || self.bar_look().0 < CLEAR || [self.panel_style, self.apps_style].iter().any(|s| (1..=2).contains(s)) }
    /// 有没有任何地方用液态玻璃
    pub fn any_liquid(&self) -> bool { self.style == LIQUID || self.bar_look().0 == LIQUID || self.panel_style == LIQUID + 1 || self.apps_style == LIQUID + 1 }
    /// 正在处理的这块屏上有没有顶栏 / Dock
    pub fn bar_on(&self) -> bool { self.bar && !self.no_bar }
    pub fn dock_on(&self) -> bool { self.dock && !self.no_dock }
    /// Dock 要向系统预留位置；自动隐藏和悬浮时不留，窗口最大化能占满屏幕
    pub fn dock_room(&self) -> bool { self.dock_on() && !self.autohide && !self.dock_float }
    /// 顶栏占用的总高度
    pub fn bar_total(&self) -> f32 { if self.bar_on() { self.bar_h + 2.0 * self.bar_gap } else { 0.0 } }
    /// 自动隐藏只在被窗口挡住时发生
    pub fn dodge(&self) -> bool { self.dock_on() && self.autohide && self.hide_when > 0 }
    /// 顶栏自动隐藏只在被窗口挡住或最大化时发生
    pub fn bar_dodge(&self) -> bool { self.bar_on() && self.bar_autohide && self.bar_hide_when > 0 }
    /// 任务栏按窗口显示带标题的按钮
    pub fn listing(&self) -> bool { self.task_names }
    /// 顶栏放在屏幕底边（任务栏样式）
    pub fn low(&self) -> bool { self.bar_on() && self.bar_pos == 1 }
    /// 屏幕顶边 / 底边被顶栏占用的高度
    pub fn bar_top(&self) -> f32 { if self.low() { 0.0 } else { self.bar_total() } }
    pub fn bar_bot(&self) -> f32 { if self.low() { self.bar_total() } else { 0.0 } }
    /// 顶部占位是否随最大化或全屏状态变化。
    pub fn dynamic_top(&self) -> bool { self.bar_on() && !self.low() && self.bar_autohide && self.bar_hide_when == 1 }
    /// 最大化时才收起的顶栏，平时给桌面图标留位。临时唤出不挤压最大化窗口。
    pub fn top_reserve(&self, blocked: bool) -> f32 {
        if !self.bar_autohide || (self.dynamic_top() && !blocked) { self.bar_top() } else { 0.0 }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub o: Opts,
    /// 时间格式，见 fmt_time
    pub clock: String,
    /// 顶栏左 / 中 / 右各放哪些模块（MODS 下标），没列出的隐藏
    pub zones: [Vec<u8>; 3],
    pub hotkeys: Vec<Hotkey>,
    /// 已启用的插件
    pub plugins: Vec<String>,
    /// 设置列表里插件的先后，没启用的也在内：开关时不换位置。启用的以 plugins 为准，见 line
    pub plug_order: Vec<String>,
    /// 插件设置：(插件, 键, 值)，只存改过的
    pub sets: Vec<(String, String, String)>,
    pub pins: Vec<Pin>,
    /// 应用面板里不显示的应用、改过的分类
    pub hidden: Vec<String>,
    pub kinds: Vec<(String, u8)>,
    /// 应用面板里自己建的分组
    pub groups: Vec<Group>,
    /// 不弹横幅的应用
    pub mutes: Vec<String>,
    /// 托盘图标：(程序，或「程序:第几个」单独指定其中一个, 常驻显示 / 收进「更多」)
    pub trays: Vec<(String, bool)>,
    /// 托盘图标自定义顺序（键见 Config::tray_key）
    pub tray_order: Vec<String>,
    /// 控制中心显示哪些模块、什么顺序（CTLS 下标）
    pub control: Vec<u8>,
    /// 设置列表里这些模块的先后，没显示的也在内
    pub ctl_order: Vec<u8>,
    /// 自定义图标：(应用标识或 #开头的内置图标, 图片文件)
    pub icons: Vec<(String, String)>,
    /// 各显示器：(标识, 显示顶栏, 显示 Dock)，只记关掉过的；以及托盘、灵动岛、通知放在哪块屏，空是跟随系统主屏
    pub screens: Vec<(String, bool, bool)>,
    pub home: String,
    /// 主题插件盖住的选项：(插件, 选项, 主人自己的值, 主题的值)。不存盘，存盘时写主人自己的
    pub over: Vec<(String, String, String, String)>,
    /// 主题插件的配色：深色、浅色各自的 (底色, 文字)
    pub tones: Option<[(u32, u32); 2]>,
    /// 设置窗口的大小，没调过是 0
    pub win: (f32, f32),
    pub first_run: bool,
}
impl std::ops::Deref for Config { type Target = Opts; fn deref(&self) -> &Opts { &self.o } }
impl std::ops::DerefMut for Config { fn deref_mut(&mut self) -> &mut Opts { &mut self.o } }

/// 配置目录。只在第一次调用时建目录：几乎所有读写状态文件的地方都先经过这里
pub fn dir() -> PathBuf {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let p = PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("DeskGlaze");
        let _ = std::fs::create_dir_all(&p);
        p
    }).clone()
}

pub fn log(s: &str) {
    use std::io::Write;
    let p = dir().join("log.txt");
    // 写满了留一份旧的，反馈问题时两份都看
    if std::fs::metadata(&p).map(|m| m.len() > 256 * 1024).unwrap_or(false) { let _ = std::fs::rename(&p, dir().join("log.old.txt")); }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
        let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        let _ = writeln!(f, "{:02}-{:02} {:02}:{:02}:{:02} {s}", t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
    }
}



pub fn zone(v: &str) -> Vec<u8> { v.split(',').filter_map(|s| find(s, |s| MODS.iter().position(|m| m.0 == s))).collect() }

/// 列表里的先后：记着的顺序在前，没记过的启用项、其余的依次接上；启用的之间总是照 on 的先后
fn line<T: Clone + PartialEq>(order: &[T], on: &[T], all: &[T]) -> Vec<T> {
    let mut v: Vec<T> = vec![];
    for x in order.iter().chain(on).chain(all) { if !v.contains(x) { v.push(x.clone()); } }
    let mut next = on.iter();
    for x in &mut v { if on.contains(x) { if let Some(n) = next.next() { *x = n.clone(); } } }
    v
}

impl Default for Config {
    fn default() -> Config {
        Config {
            o: Opts { lunar: crate::lang::zh(), ..Opts::default() }, clock: t!("clock.1").into(), zones: [zone("logo,app,menu"), vec![], zone("plugins,tray,desks,ime,status,notif,clock")],
            hotkeys: vec![], plugins: vec![], plug_order: vec![], sets: vec![], pins: vec![], hidden: vec![], kinds: vec![], groups: vec![], mutes: vec![], trays: vec![], tray_order: vec![], control: ctls(CONTROL), ctl_order: vec![], icons: vec![], screens: vec![], home: String::new(), over: vec![], tones: None, win: (0.0, 0.0), first_run: true,
        }
    }
}

impl Config {
    pub fn view_bar_opts(&self, id: &str) -> Opts {
        Opts { no_bar: !self.on_screen(id).0, ..self.o }
    }
    pub fn load() -> Self {
        // 先定语言：没写在文件里的默认值（时间格式、农历）跟着语言走
        let s = std::fs::read_to_string(dir().join("config.ini"));
        crate::lang::set(s.as_deref().map_or(0, Self::lang_in));
        match s { Ok(s) => Self::parse(&s), Err(_) => Config::default() }
    }
    fn lang_in(s: &str) -> u8 { s.lines().find_map(|l| l.trim().strip_prefix("lang=")).and_then(|v| v.trim().parse().ok()).filter(|n| *n as usize <= crate::lang::LANGS.len()).unwrap_or(0) }
    /// 只取语言设置，给用完就退出的子进程用
    pub fn pick_lang() -> u8 { std::fs::read_to_string(dir().join("config.ini")).map_or(0, |s| Self::lang_in(&s)) }
    /// 时间格式若是别的语言的预设，换成当前语言对应的那个
    pub fn localize(&mut self) {
        let base = self.clock.replace(":ss", "").replace(" {lunar}", "");
        let Some(f) = crate::lang::clock(&base) else { return };
        let (s, l) = (self.secs(), self.clock_lunar());
        self.clock = f.into();
        self.set_secs(s);
        self.set_clock_lunar(l);
    }

    pub fn parse(s: &str) -> Self {
        let mut c = Config { first_run: false, ..Default::default() };
        let (mut secs, mut solid, mut styled, mut clock, mut bar_hide_when) = (false, false, false, false, false);
        for l in s.trim_start_matches('\u{feff}').lines() {
            let Some((k, raw_v)) = l.split_once('=') else { continue };
            let (k, v) = (k.trim(), raw_v.trim());
            if let Some(b) = c.flag(k) { *b = v == "1"; continue; }
            if let Some((x, lo, hi)) = c.num(k) {
                if let Some(n) = v.parse::<f32>().ok().filter(|n| n.is_finite()) { *x = n.clamp(lo, hi); }
                continue;
            }
            if let Some((x, n)) = c.pick(k) {
                styled |= k == "style";
                bar_hide_when |= k == "bar_hide_when";
                if let Some(i) = v.parse::<u8>().ok().filter(|i| *i < n) { *x = i; }
                continue;
            }
            match k {
                "accent" => if let Ok(x) = u32::from_str_radix(v.trim_start_matches('#'), 16) { c.accent = x & 0xFFFFFF; },
                "clock" if !v.is_empty() => { clock = true; c.clock = v.into(); }
                "bar_left" => c.zones[0] = zone(v),
                "bar_center" => c.zones[1] = zone(v),
                "bar_right" => c.zones[2] = zone(v),
                // 旧版本的两个开关
                "seconds" => secs = v == "1",
                "glass" => solid = v == "0",
                "plugin" => if !c.plugins.iter().any(|p| p == v) { c.plugins.push(v.into()) },
                "plugin_order" => if !v.is_empty() && !c.plug_order.iter().any(|p| p == v) { c.plug_order.push(v.into()) },
                "set" => {
                    let mut p = raw_v.trim_start().splitn(3, '|');
                    if let (Some(a), Some(b), Some(x)) = (p.next(), p.next(), p.next()) { c.put(a.trim(), b.trim(), x.into()); }
                }
                "hotkey" => {
                    let mut p = v.splitn(3, '|').map(|s| s.trim().to_string());
                    if let (Some(keys), Some(target)) = (p.next(), p.next()) { c.hotkeys.push(Hotkey { keys, target, args: p.next().unwrap_or_default() }); }
                }
                "hide" => c.hidden.push(v.into()),
                "group" => { c.group_new(v); }
                "group_fold" => { c.group_new(v); c.group_fold(v, true); }
                "group_item" => if let Some((g, t)) = v.split_once('|') { c.group_put(g, t.trim()); },
                "mute" => c.mutes.push(v.into()),
                "tray" => if let Some((k, on)) = v.rsplit_once('|') { c.trays.push((k.into(), on.trim() == "1")); },
                "tray_order" => if !v.is_empty() && !c.tray_order.iter().any(|x| x == v) { c.tray_order.push(v.into()); },
                // 旧版本保存的清单里没有电池和资源占用，补上；之后按新键原样读
                "control" => {
                    c.control = ctls(v);
                    let row = |i: &u8| CTLS.get(*i as usize).is_some_and(|c| c.3 == 1);
                    let id = |n: &str| ctls(n)[0];
                    let a = c.control.iter().position(row).unwrap_or(c.control.len());
                    c.control.insert(a, id("battery"));
                    if !c.control.contains(&id("stats")) { let b = c.control.iter().rposition(row).unwrap_or(a) + 1; c.control.insert(b, id("stats")); }
                }
                "control2" => c.control = ctls(v),
                "control_order" => c.ctl_order = ctls(v),
                "image" => if let Some((k, f)) = v.rsplit_once('|') { if !k.is_empty() && !f.is_empty() { c.set_image(k, f); } },
                "screen" => { let mut p = v.rsplitn(3, '|'); if let (Some(d), Some(b), Some(id)) = (p.next(), p.next(), p.next()) { c.screens.push((id.into(), b.trim() == "1", d.trim() == "1")); } }
                "home" => c.home = v.into(),
                "prefs_size" => if let Some((w, h)) = v.split_once('x') { if let (Ok(w), Ok(h)) = (w.trim().parse::<u16>(), h.trim().parse::<u16>()) { c.win = (w as f32, h as f32); } },
                "kind" => if let Some((t, k)) = v.rsplit_once('|') { if let Ok(k) = k.parse() { c.kinds.push((t.into(), k)); } },
                "pin" => {
                    let mut p = v.splitn(5, '|').map(|s| s.to_string());
                    if let (Some(name), Some(target)) = (p.next(), p.next()) {
                        c.pins.push(Pin { name, target, args: p.next().unwrap_or_default(), icon: p.next().unwrap_or_default(), group: p.next().unwrap_or_default().trim().into() });
                    }
                }
                _ => {}
            }
        }
        if secs && !clock { c.set_secs(true); }
        // 旧版本的自动隐藏顶栏只在窗口最大化时收起，升级后保持原行为
        if c.bar_autohide && !bar_hide_when { c.bar_hide_when = 1; }
        c.localize();
        if solid && !styled { c.style = SOLID; c.alpha = 0.96; }
        // 同一模块只留第一次出现
        let mut seen = [false; 256];
        for z in &mut c.zones { z.retain(|m| !std::mem::replace(&mut seen[*m as usize], true)); }
        c
    }

    pub fn text(&self) -> String {
        let mut s = String::new();
        // 主题盖住的写主人自己的值：停用主题、卸载程序都能恢复原样
        let mut o = self.o;
        for (_, k, mine, theirs) in &self.over { if o.text_of(k).as_ref() == Some(theirs) { o.put_str(k, mine); } }
        o.write(&mut s);
        let z = |v: &[u8]| v.iter().map(|i| mod_id(*i)).collect::<Vec<_>>().join(",");
        s += &format!("clock={}\nbar_left={}\nbar_center={}\nbar_right={}\n", self.clock, z(&self.zones[0]), z(&self.zones[1]), z(&self.zones[2]));
        for h in &self.hotkeys { s += &format!("hotkey={}|{}|{}\n", h.keys, h.target, h.args); }
        for p in &self.plugins { s += &format!("plugin={p}\n"); }
        for p in &self.plug_order { s += &format!("plugin_order={p}\n"); }
        for (a, b, v) in &self.sets { s += &format!("set={a}|{b}|{v}\n"); }
        for t in &self.hidden { s += &format!("hide={t}\n"); }
        for (t, k) in &self.kinds { s += &format!("kind={t}|{k}\n"); }
        for g in &self.groups {
            s += &format!("group={}\n", g.name);
            if g.fold { s += &format!("group_fold={}\n", g.name); }
            for t in &g.items { s += &format!("group_item={}|{t}\n", g.name); }
        }
        for t in &self.mutes { s += &format!("mute={t}\n"); }
        for (k, on) in &self.trays { s += &format!("tray={k}|{}\n", *on as u8); }
        for k in &self.tray_order { s += &format!("tray_order={k}\n"); }
        let ids = |v: &[u8]| v.iter().map(|i| ctl_id(*i)).collect::<Vec<_>>().join(",");
        s += &format!("control2={}\n", ids(&self.control));
        if !self.ctl_order.is_empty() { s += &format!("control_order={}\n", ids(&self.ctl_order)); }
        for (k, f) in &self.icons { s += &format!("image={k}|{f}\n"); }
        for (id, b, d) in &self.screens { s += &format!("screen={id}|{}|{}\n", *b as u8, *d as u8); }
        if !self.home.is_empty() { s += &format!("home={}\n", self.home); }
        if self.win.0 > 0.0 { s += &format!("prefs_size={:.0}x{:.0}\n", self.win.0, self.win.1); }
        for p in &self.pins {
            let f = |s: &str| s.replace(['|', '\n', '\r'], " ");
            s += &format!("pin={}|{}", f(&p.name), p.target);
            if !p.args.is_empty() || !p.icon.is_empty() || !p.group.is_empty() { s += &format!("|{}|{}", f(&p.args), p.icon); }
            if !p.group.is_empty() { s += &format!("|{}", f(&p.group)); }
            s.push('\n');
        }
        s
    }

    pub fn save(&self) -> bool {
        // 先写临时文件再替换，断电也不会丢配置
        let (tmp, dst) = (dir().join("config.tmp"), dir().join("config.ini"));
        // 运行途中目录被删掉了：重建再写
        if std::fs::write(&tmp, self.text()).is_err() {
            let _ = std::fs::create_dir_all(dir());
            if std::fs::write(&tmp, self.text()).is_err() { return false; }
        }
        std::fs::rename(tmp, dst).is_ok()
    }

    pub fn val(&self, id: &str, k: &str) -> Option<&str> { self.sets.iter().find(|s| s.0 == id && s.1 == k).map(|s| s.2.as_str()) }
    pub fn put(&mut self, id: &str, k: &str, v: String) {
        match self.sets.iter_mut().find(|s| s.0 == id && s.1 == k) { Some(s) => s.2 = v, None => self.sets.push((id.into(), k.into(), v)) }
    }
    pub fn has(&self, m: &str) -> bool { self.bar_on() && self.in_zones(m) }
    pub fn in_zones(&self, m: &str) -> bool { self.zones.iter().flatten().any(|i| mod_id(*i) == m) }
    /// 单独放在顶栏某处的插件，不再跟着「插件」模块
    pub fn alone(&self, id: &str) -> bool { self.zones.iter().flatten().any(|i| *i >= OWN && mod_id(*i).strip_prefix('@') == Some(id)) }
    /// 卸载的插件从顶栏、控制中心拿掉
    pub fn forget(&mut self, id: &str) {
        let Some(i) = own(id) else { return };
        for z in self.zones.iter_mut().chain([&mut self.control, &mut self.ctl_order]) { z.retain(|x| *x != i); }
    }
    /// 第一次见到的控制中心插件直接显示，排在同形状的最后；主人关掉过的（在 ctl_order 里）不动
    pub fn adopt(&mut self, ids: &[String]) {
        // 先挑出来再加：加的时候会把现有的全部记进 ctl_order，边挑边加后面的就成了「关掉过的」
        let new: Vec<u8> = ids.iter().filter_map(|id| own(id)).filter(|i| shape(*i).is_some() && !self.control.contains(i) && !self.ctl_order.contains(i)).collect();
        for i in new { self.ctl_flip(i); }
        if !ids.is_empty() { self.ctl_keep(); }
    }
    /// 换上主题插件的外观，v 是现在启用的全部（同一项以先写的为准）；先恢复原样再换，可以反复调用
    pub fn dress(&mut self, v: Vec<Look>) {
        for (id, k, mine, theirs) in std::mem::take(&mut self.over) {
            if self.o.text_of(&k) == Some(theirs) { self.o.put_str(&k, &mine); }
            // 主人在设置里改了这一项：以后听主人的
            else if v.iter().any(|x| x.0 == id) {
                let old = self.val(&id, LOOK_OWN).unwrap_or("").to_string();
                if !old.split(',').any(|x| x == k) { self.put(&id, LOOK_OWN, if old.is_empty() { k } else { format!("{old},{k}") }); }
            }
        }
        // 停用以后忘掉，再启用时又是完整的主题
        self.sets.retain(|s| s.1 != LOOK_OWN || v.iter().any(|x| x.0 == s.0));
        self.tones = None;
        let mut tones = [PALS[0].dark, PALS[0].light];
        for (id, k, t) in v {
            if self.val(&id, LOOK_OWN).is_some_and(|o| o.split(',').any(|x| x == k || x == "palette" && matches!(k.as_str(), "dark" | "light"))) { continue; }
            if let ("dark" | "light", Some(d)) = (k.as_str(), duo(&t)) { tones[(k == "light") as usize] = d; self.tones = Some(tones); continue; }
            if self.over.iter().any(|x| x.1 == k) { continue; }
            let Some(mine) = self.o.text_of(&k) else { continue };
            if !self.o.put_str(&k, &t) { continue; }
            let theirs = self.o.text_of(&k).unwrap_or_default();
            self.over.push((id, k, mine, theirs));
        }
    }
    /// 有没有主题插件正盖着外观
    pub fn dressed(&self) -> bool { !self.over.is_empty() || self.tones.is_some() }
    /// 模块所在区域：0 左 1 中 2 右 3 隐藏
    pub fn zone_of(&self, m: u8) -> usize { self.zones.iter().position(|z| z.contains(&m)).unwrap_or(3) }
    pub fn place(&mut self, m: u8, to: usize) {
        if self.zone_of(m) == to { return; }
        for z in &mut self.zones { z.retain(|x| *x != m); }
        if let Some(z) = self.zones.get_mut(to) { z.push(m); }
    }
    /// 左上角的当前用户：打开时放在系统菜单后面
    pub fn flip_user(&mut self) {
        let id = |k: &str| MODS.iter().position(|m| m.0 == k).unwrap() as u8;
        let (u, logo) = (id("user"), id("logo"));
        if self.zone_of(u) < 3 { self.place(u, 3); } else { let at = self.zones[0].iter().position(|m| *m == logo).map(|i| i + 1).unwrap_or(0); self.zones[0].insert(at, u); }
    }
    /// 拖到 to 区的第 at 个（不算它自己）；3 是隐藏
    pub fn place_at(&mut self, m: u8, to: usize, at: usize) {
        for z in &mut self.zones { z.retain(|x| *x != m); }
        if let Some(z) = self.zones.get_mut(to) { z.insert(at.min(z.len()), m); }
    }
    /// 设置列表里插件的先后；没记过的由 Host::lineup 按标识排在后面
    pub fn plug_line(&self) -> Vec<String> { line(&self.plug_order, &self.plugins, &[]) }
    /// 开关一个插件，它在列表里的位置不变；all 是装着的全部插件
    pub fn plug_flip(&mut self, id: &str, all: &[String]) {
        self.plug_order = line(&self.plug_order, &self.plugins, all);
        let on = self.plugins.iter().any(|p| p == id);
        if !self.plug_order.iter().any(|p| p == id) { self.plug_order.push(id.into()); }
        let v = self.plug_order.iter().filter(|p| if *p == id { !on } else { self.plugins.contains(p) }).cloned().collect();
        self.plugins = v;
    }
    /// 插件在 row 里前移 / 后移一位；row 是同在一处的插件（含没启用的），中间隔着的别处插件不动
    pub fn plug_shift(&mut self, id: &str, d: i32, row: &[String]) {
        let v: Vec<String> = line(&self.plug_order, &self.plugins, row).into_iter().filter(|p| row.contains(p)).collect();
        let to = v.iter().position(|p| p == id).and_then(|k| usize::try_from(k as i32 + d).ok()).and_then(|j| v.get(j));
        if let Some(to) = to { self.plug_move(id, to, row); }
    }
    /// 插件排到 to 的位置，中间的依次让开；row 同上
    pub fn plug_move(&mut self, id: &str, to: &str, row: &[String]) {
        let mut l = line(&self.plug_order, &self.plugins, row);
        let v: Vec<usize> = (0..l.len()).filter(|i| row.contains(&l[*i])).collect();
        let at = |x: &str| v.iter().position(|i| l[*i] == x);
        let (Some(mut a), Some(b)) = (at(id), at(to)) else { return };
        while a != b { let n = if b > a { a + 1 } else { a - 1 }; l.swap(v[a], v[n]); a = n; }
        self.plugins = l.iter().filter(|p| self.plugins.contains(p)).cloned().collect();
        self.plug_order = l;
    }
    /// 自定义图标；file 为空则恢复默认
    pub fn image(&self, k: &str) -> Option<&str> { self.icons.iter().find(|i| i.0 == k).map(|i| i.1.as_str()) }
    pub fn set_image(&mut self, k: &str, file: &str) {
        self.icons.retain(|i| i.0 != k);
        if !file.is_empty() { self.icons.push((k.into(), file.into())); }
    }
    /// 控制中心里形状为 kind 的模块在设置列表里的先后，没显示的也在内
    pub fn ctl_line(&self, kind: u8) -> Vec<u8> {
        let of = |v: &[u8]| v.iter().copied().filter(|i| shape(*i) == Some(kind)).collect::<Vec<_>>();
        line(&of(&self.ctl_order), &of(&self.control), &of(&(0..CTLS.len() as u8).chain(OWN..mods_len() as u8).collect::<Vec<_>>()))
    }
    fn ctl_keep(&mut self) { self.ctl_order = (0..3).flat_map(|k| self.ctl_line(k)).collect(); }
    /// 开关一个模块，它在列表里的位置不变
    pub fn ctl_flip(&mut self, i: u8) {
        self.ctl_keep();
        if self.control.contains(&i) { return self.control.retain(|x| *x != i); }
        // 挨着列表里前面那个已显示的，没有就在后面那个之前：同形状的总在一起，版面整齐
        let Some(k) = shape(i) else { return };
        let l = self.ctl_line(k);
        let k = l.iter().position(|x| *x == i).unwrap_or(l.len());
        let at = |x: &u8| self.control.iter().position(|y| y == x);
        let to = l[..k].iter().rev().find_map(at).map(|p| p + 1).or_else(|| l[k..].iter().find_map(at)).unwrap_or(self.control.len());
        self.control.insert(to, i);
    }
    /// 在同形状的里面前移 / 后移一位
    pub fn ctl_shift(&mut self, i: u8, d: i32) {
        self.ctl_keep();
        let Some(k) = shape(i) else { return };
        let mut l = self.ctl_line(k);
        let Some(k) = l.iter().position(|x| *x == i) else { return };
        let Some(j) = usize::try_from(k as i32 + d).ok().filter(|j| *j < l.len()) else { return };
        let other = l[j];
        l.swap(k, j);
        let at = |c: &Config, x: u8| c.control.iter().position(|y| *y == x);
        if let (Some(a), Some(b)) = (at(self, i), at(self, other)) { self.control.swap(a, b); }
        let (a, b) = (self.ctl_order.iter().position(|x| *x == i), self.ctl_order.iter().position(|x| *x == other));
        if let (Some(a), Some(b)) = (a, b) { self.ctl_order.swap(a, b); }
    }
    pub fn ctl_on(&self, id: &str) -> bool { self.control.iter().any(|i| ctl_id(*i) == id) }
    pub fn ctl_reset(&mut self) { self.control = ctls(CONTROL); self.ctl_order.clear(); }
    /// 时间里带不带农历：跟在日期后面（两个空格之前），没有日期就放最后
    pub fn clock_lunar(&self) -> bool { self.clock.contains("{lunar}") }
    pub fn set_clock_lunar(&mut self, on: bool) {
        self.clock = self.clock.replace(" {lunar}", "").replace("{lunar}", "");
        if !on { return; }
        self.clock = if self.clock.contains("  ") { self.clock.replacen("  ", " {lunar}  ", 1) } else { format!("{} {{lunar}}", self.clock) };
    }
    pub fn secs(&self) -> bool { self.clock.contains("ss") }
    pub fn set_secs(&mut self, on: bool) {
        self.clock = self.clock.replace(":ss", "");
        if on { self.clock = self.clock.replacen("mm", "mm:ss", 1); }
    }
    /// 建一个分组；已有同名的就用原来那个
    pub fn group_new(&mut self, name: &str) {
        let n = group_name(name);
        if !n.is_empty() && !self.groups.iter().any(|g| g.name == n) { self.groups.push(Group { name: n, items: vec![], fold: false }); }
    }
    /// 设置或切换分组折叠状态
    pub fn group_fold(&mut self, name: &str, fold: bool) {
        let n = group_name(name);
        if let Some(g) = self.groups.iter_mut().find(|g| g.name == n) { g.fold = fold; }
    }
    pub fn group_toggle_fold(&mut self, name: &str) -> bool {
        let Some(g) = self.groups.iter_mut().find(|g| g.name == name) else { return false };
        g.fold = !g.fold;
        true
    }
    pub fn group_fold_all(&mut self, fold: bool) -> bool {
        let mut changed = false;
        for g in &mut self.groups { if g.fold != fold { g.fold = fold; changed = true; } }
        changed
    }
    /// 将分组移动到第 to_idx 位（0-based）
    pub fn group_move(&mut self, name: &str, to_idx: usize) -> bool {
        let Some(from) = self.groups.iter().position(|g| g.name == name) else { return false };
        let to = to_idx.min(self.groups.len().saturating_sub(1));
        if from == to { return false; }
        let g = self.groups.remove(from);
        self.groups.insert(to, g);
        true
    }
    /// 分组上下移动一格
    pub fn group_shift(&mut self, name: &str, delta: i32) -> bool {
        let Some(from) = self.groups.iter().position(|g| g.name == name) else { return false };
        let to = (from as isize + delta as isize).clamp(0, self.groups.len().saturating_sub(1) as isize) as usize;
        self.group_move(name, to)
    }
    /// 将 target 按可见同伴顺序 peers（不含 target）排到目标分组的第 to_idx 位；允许跨分组移动并保留隐藏/离线项相对位置
    pub fn group_transfer_item(&mut self, from: &str, to: &str, target: &str, peers: &[String], to_idx: Option<usize>) -> bool {
        if target.is_empty() { return false; }
        let Some(fi) = self.groups.iter().position(|g| g.name == from) else { return false };
        let Some(ti) = self.groups.iter().position(|g| g.name == to) else { return false };
        if !self.groups[fi].items.iter().any(|x| x == target) { return false; }
        let old = self.groups.clone();
        self.groups[fi].items.retain(|x| x != target);
        if fi != ti { self.groups[ti].items.retain(|x| x != target); }
        let dst = &mut self.groups[ti].items;
        let at = match to_idx {
            None => dst.len(),
            Some(idx) => match idx.min(peers.len()).checked_sub(1) {
                None => peers.first().and_then(|p| dst.iter().position(|x| x == p)).unwrap_or(0),
                Some(prev) => peers.get(prev).and_then(|p| dst.iter().position(|x| x == p)).map(|i| i + 1).unwrap_or(dst.len()),
            },
        };
        dst.insert(at, target.into());
        self.groups != old
    }
    /// 改名；名字空着或与别的分组重复时不改
    pub fn group_rename(&mut self, old: &str, name: &str) -> bool {
        let n = group_name(name);
        if n.is_empty() || n != old && self.groups.iter().any(|g| g.name == n) { return false; }
        if let Some(g) = self.groups.iter_mut().find(|g| g.name == old) { g.name = n; }
        true
    }
    /// 放进分组。只记路径，不移动文件
    pub fn group_put(&mut self, name: &str, t: &str) {
        if t.is_empty() { return; }
        self.group_new(name);
        let n = group_name(name);
        if let Some(g) = self.groups.iter_mut().find(|g| g.name == n) { if !g.items.iter().any(|x| x == t) { g.items.push(t.into()); } }
    }
    pub fn group_take(&mut self, name: &str, t: &str) { if let Some(g) = self.groups.iter_mut().find(|g| g.name == name) { g.items.retain(|x| x != t); } }
    pub fn kind_of(&self, t: &str) -> Option<u8> { self.kinds.iter().find(|k| k.0 == t).map(|k| k.1) }
    pub fn apps_key(&self) -> &str { self.hotkey_of(":apps") }
    pub fn hotkey_of(&self, target: &str) -> &str { self.hotkeys.iter().find(|h| h.target == target).map(|h| h.keys.as_str()).unwrap_or("") }
    pub fn set_hotkey(&mut self, target: &str, keys: &str) {
        self.hotkeys.retain(|h| h.target != target);
        let k = keys.trim();
        if !k.is_empty() { self.hotkeys.push(Hotkey { keys: k.into(), target: target.into(), args: String::new() }); }
    }
    /// 记下某个托盘图标常驻或收起
    pub fn set_tray_keep(&mut self, k: &str, on: bool) {
        self.trays.retain(|t| t.0 != k);
        self.trays.push((k.into(), on));
    }
    /// 把 key 排到同组同伴（不含 key 的当前视觉顺序）的第 idx 个位置，保留未运行程序的相对顺序
    pub fn move_tray(&mut self, key: &str, peers: &[String], idx: usize) {
        self.tray_order.retain(|k| k != key);
        for p in peers {
            if self.tray_order.iter().any(|k| k == p) { continue; }
            // 多开图标插在旧程序名之前，之后再开新实例才不会插到前面
            if let Some(at) = p.split_once(':').and_then(|(b, _)| self.tray_order.iter().position(|k| k == b)) {
                self.tray_order.insert(at, p.clone());
            } else {
                self.tray_order.push(p.clone());
            }
        }
        let idx = idx.min(peers.len());
        let at = if idx == 0 {
            peers.first().and_then(|p| self.tray_order.iter().position(|k| k == p)).unwrap_or(self.tray_order.len())
        } else {
            peers.get(idx - 1).and_then(|p| self.tray_order.iter().position(|k| k == p)).map(|i| i + 1).unwrap_or(self.tray_order.len())
        };
        self.tray_order.insert(at, key.into());
    }
}

/// yyyy yy MMM(月份名) MM M dd d ddd(周几) HH H hh h mm ss tt(上午/下午) {lunar}(农历)，其余字符原样输出
pub fn fmt_time(f: &str, t: &windows::Win32::Foundation::SYSTEMTIME) -> String {
    let mut o = String::new();
    let mut it = f.chars().peekable();
    while let Some(c) = it.next() {
        if !"yMdHhmst".contains(c) { o.push(c); continue; }
        let mut n = 1;
        while it.peek() == Some(&c) && n < 4 { it.next(); n += 1; }
        let h12 = (t.wHour + 11) % 12 + 1;
        let v = match c {
            'y' if n >= 4 => t.wYear, 'y' => t.wYear % 100, 'H' => t.wHour, 'h' => h12, 'm' => t.wMinute, 's' => t.wSecond,
            'M' if n >= 3 => { o += crate::lang::tr(crate::center::MONTHS[(t.wMonth as usize + 11) % 12]); continue; }
            'd' if n >= 3 => { o += crate::lang::tr(crate::bar::WEEK[t.wDayOfWeek as usize % 7]); continue; }
            'M' => t.wMonth, 'd' => t.wDay,
            _ => { o += if t.wHour < 12 { t!("time.am") } else { t!("time.pm") }; continue; }
        };
        if n >= 2 { o += &format!("{v:02}"); } else { o += &v.to_string(); }
    }
    if o.contains("{lunar}") { o = o.replace("{lunar}", &crate::lunar::of(t.wYear as i32, t.wMonth as i32, t.wDay as i32).map(|l| l.text()).unwrap_or_default()); }
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn old_config() {
        let c = Config::parse("icon=28\nmagnify=1\nglass=1\nseconds=1\npin=文件资源管理器|C:\\Windows\\explorer.exe\n");
        assert_eq!((c.icon, c.style, c.clock.as_str()), (28.0, FROST, "M月d日 ddd  HH:mm:ss"));
        assert_eq!(c.pins[0].target, "C:\\Windows\\explorer.exe");
        assert_eq!(Config::parse("glass=0").style, SOLID);
    }
    #[test]
    fn set_keeps_spaces() {
        let mut c = Config::parse("set= a | label |  文字 | x  \r\n");
        assert_eq!(c.val("a", "label"), Some("  文字 | x  "));
        c.put("a", "blank", "   ".into());
        assert_eq!(Config::parse(&c.text()).sets, c.sets);
    }
    #[test]
    fn roundtrip() {
        let mut c = Config::parse("style=1\naccent=#FF0000\nicon=nan\nbar_right=tray\nbar_center=clock,nope,clock\nplugin=a\nplugin=a\nhide=x!y\nkind=x!y|3\nmute=m\ntray=a|b.exe|1\ntray=c.exe:2|0\ntray=bad\ntray_drag=1\ntray_order=c.exe:2\ntray_order=a|b.exe\ntray_order=c.exe:2\nhotkey=alt+space|:apps\npin=a|b|--x|c.png\ntheme=9");
        assert_eq!((c.icon, c.theme, c.accent, c.plugins.len(), c.tray_drag), (48.0, 0, 0xFF0000, 1, true));
        assert_eq!((c.zone_of(9), c.zone_of(4), c.zone_of(5)), (1, 2, 3));
        assert_eq!(c.trays, [("a|b.exe".to_string(), true), ("c.exe:2".to_string(), false)]);
        assert_eq!(c.tray_order, ["c.exe:2".to_string(), "a|b.exe".to_string()]);
        assert_eq!(Config::parse(&c.text()).trays, c.trays);
        assert_eq!(Config::parse(&c.text()).tray_order, c.tray_order);
        assert_eq!((c.kind_of("x!y"), c.hidden[0].as_str(), c.mutes[0].as_str()), (Some(3), "x!y", "m"));
        assert_eq!(Config::parse(&c.text()), c);
        let mut k = c.clone();
        k.ctl_flip(4);
        assert_eq!(k.control[4], 4);
        k.control.swap(3, 4);
        k.set_image("#bin", "C:\\a|b.png");
        k.set_image("x!y", "D:\\图.png");
        k.icons.remove(0);
        assert_eq!((k.control[3], k.image("x!y"), Config::parse(&k.text()) == k), (4, Some("D:\\图.png"), true));
        c.place(9, 0);
        c.place_at(9, 0, 2);
        assert_eq!(c.zones[0], [0, 1, 9, 2]);
        c.place_at(9, 1, 7);
        assert_eq!((c.zone_of(9), &c.zones[0][..]), (1, &[0, 1, 2][..]));
        c.place(9, 3);
        assert!(!c.has("clock"));
        c.set_secs(true);
        assert!(c.secs());
        c.set_secs(false);
        assert_eq!(c.clock, t!("clock.1"));
        c.set_clock_lunar(true);
        c.set_secs(true);
        assert_eq!(c.clock, "M月d日 ddd {lunar}  HH:mm:ss");
        c.set_secs(false);
        c.set_clock_lunar(false);
        assert_eq!(c.clock, t!("clock.1"));
    }
    #[test]
    fn plugin_order() {
        let mut c = Config::parse("plugin=a\nplugin=isle\nplugin=b\nplugin=c");
        let row = ["a".to_string(), "b".into(), "c".into()];
        c.plug_shift("b", -1, &row);
        assert_eq!(c.plugins, ["b", "isle", "a", "c"]);
        c.plug_shift("b", -1, &row);
        c.plug_shift("c", 1, &row);
        c.plug_shift("off", 1, &row);
        assert_eq!(c.plugins, ["b", "isle", "a", "c"]);
        assert_eq!(Config::parse(&c.text()).plugins, c.plugins);
        // 拖动：一次越过几个，别处的 isle 不动
        c.plug_move("c", "b", &row);
        assert_eq!(c.plugins, ["c", "isle", "b", "a"]);
        c.plug_move("c", "a", &row);
        assert_eq!(c.plugins, ["b", "isle", "a", "c"]);
        for (a, b) in [("a", "a"), ("a", "isle"), ("off", "a")] { c.plug_move(a, b, &row); }
        assert_eq!(c.plugins, ["b", "isle", "a", "c"]);
    }
    /// 开关时列表里的位置不变，没启用的也能排
    #[test]
    fn stay() {
        let mut c = Config::parse("plugin=b\nplugin=isle\nplugin=a");
        let all = ["a", "b", "c", "d", "isle"].map(String::from);
        let row = ["a", "b", "c", "d"].map(String::from);
        c.plug_flip("d", &all);
        assert_eq!((c.plug_line().join(","), c.plugins.join(",")), ("b,isle,a,c,d".into(), "b,isle,a,d".into()));
        c.plug_flip("b", &all);
        assert_eq!((c.plug_line().join(","), c.plugins.join(",")), ("b,isle,a,c,d".into(), "isle,a,d".into()));
        c.plug_flip("b", &all);
        assert_eq!(c.plugins, ["b", "isle", "a", "d"]);
        // 没启用的 c 拖到最前；d 前移越过 a
        c.plug_move("c", "b", &row);
        c.plug_shift("d", -1, &row);
        assert_eq!((c.plug_line().join(","), c.plugins.join(",")), ("c,isle,b,d,a".into(), "isle,b,d,a".into()));
        assert_eq!(Config::parse(&c.text()), c);
        // 手改过配置文件：启用的以 plugin= 的先后为准，没启用的留在原处
        c.plugins = ["a", "b", "isle"].map(String::from).to_vec();
        assert_eq!(c.plug_line().join(","), "c,a,b,d,isle");
        // 控制中心
        let mut c = Config::parse("");
        let (was, on) = (c.ctl_line(2), c.control.clone());
        let last = *was.last().unwrap();
        c.ctl_flip(last);
        c.ctl_flip(was[1]);
        assert_eq!(c.ctl_line(2), was);
        c.ctl_flip(was[1]);
        c.ctl_flip(last);
        assert_eq!((c.ctl_line(2), &c.control), (was.clone(), &on));
        c.ctl_shift(was[1], -1);
        assert_eq!((c.ctl_line(2)[..2].to_vec(), Config::parse(&c.text()) == c), (vec![was[1], was[0]], true));
        // 整类都关掉再打开，也回到原处
        let tiles = c.ctl_line(0);
        for i in &tiles { if c.control.contains(i) { c.ctl_flip(*i); } }
        c.ctl_flip(tiles[2]);
        c.ctl_flip(tiles[0]);
        assert_eq!(c.ctl_line(0), tiles);
    }
    #[test]
    fn control_upgrade() {
        let ids = |c: &Config| c.control.iter().map(|i| ctl_id(*i)).collect::<Vec<_>>().join(",");
        let c = Config::parse("control=wifi,sound,shot");
        assert_eq!(ids(&c), "wifi,battery,sound,stats,shot");
        // 升级后主人去掉电池，再次读取不会又加回来
        let mut c = c;
        c.ctl_flip(c.control[1]);
        assert_eq!(ids(&Config::parse(&c.text())), "wifi,sound,stats,shot");
    }
    #[test]
    fn groups() {
        let mut c = Config::parse("group=空的\ngroup_fold=空的\ngroup_item=工作|D:\\a b.docx\ngroup_item=工作|D:\\a b.docx\ngroup_item=工作|shell:AppsFolder\\x!App\n");
        assert_eq!(c.groups.iter().map(|g| (&g.name[..], g.items.len(), g.fold)).collect::<Vec<_>>(), [("空的", 0, true), ("工作", 2, false)]);
        assert_eq!(Config::parse(&c.text()).groups, c.groups);
        assert!(!c.group_rename("空的", "工作") && !c.group_rename("空的", " | ") && c.group_rename("空的", "a|b"));
        c.group_take("工作", "D:\\a b.docx");
        assert_eq!((&c.groups[0].name[..], c.groups[1].items.len()), ("a b", 1));
        assert_eq!(Config::parse(&c.text()).groups, c.groups);

        // 分组折叠与排序
        assert!(c.group_toggle_fold("a b") && !c.groups[0].fold);
        assert!(c.group_fold_all(true) && c.groups.iter().all(|g| g.fold));
        assert!(c.group_move("工作", 0));
        assert_eq!(c.groups.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["工作", "a b"]);
        assert!(!c.group_shift("工作", -1) && c.group_shift("工作", 1));
        assert_eq!(c.groups.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["a b", "工作"]);

        // 组内排序（保留隐藏/离线项相对位置）与跨组移动去重
        c.group_put("工作", "hidden_missing");
        c.group_put("工作", "b");
        c.group_put("工作", "c");
        // 当前工作组：[x!App, hidden_missing, b, c]，可见项（不含 x!App）为 [b, c]
        assert!(c.group_transfer_item("工作", "工作", "shell:AppsFolder\\x!App", &["b".into(), "c".into()], Some(1)));
        assert_eq!(c.groups[1].items, ["hidden_missing", "b", "shell:AppsFolder\\x!App", "c"]);
        // 移到「a b」开头（已有重复项也会去重）
        c.group_put("a b", "d");
        c.group_put("a b", "c");
        assert!(c.group_transfer_item("工作", "a b", "c", &["d".into()], Some(0)));
        assert_eq!(c.groups[0].items, ["c", "d"]);
        assert_eq!(c.groups[1].items, ["hidden_missing", "b", "shell:AppsFolder\\x!App"]);
        // 两分组仅含同一目标项时（排除自身后 peers 为空、to_idx > 0），截断后不得下溢
        c.groups = vec![
            Group { name: "G1".into(), items: vec!["only".into()], fold: false },
            Group { name: "G2".into(), items: vec!["only".into()], fold: false },
        ];
        assert!(c.group_transfer_item("G1", "G2", "only", &[], Some(1)));
        assert!(c.groups[0].items.is_empty());
        assert_eq!(c.groups[1].items, ["only"]);
        assert_eq!(Config::parse(&c.text()).groups, c.groups);

        // 分组显示样式与文件夹外观参数往返
        assert_eq!(c.apps_group_view, 0);
        c.apps_group_view = 1;
        c.group_icon = 56.0;
        c.group_gap = 16.0;
        c.group_radius = 0.6;
        c.group_alpha = 0.5;
        let parsed = Config::parse(&c.text());
        assert_eq!((parsed.apps_group_view, parsed.group_icon, parsed.group_gap, parsed.group_radius, parsed.group_alpha), (1, 56.0, 16.0, 0.6, 0.5));
        assert_eq!(Config::parse("apps_group_view=9").apps_group_view, 0);
    }

    #[test]
    fn plugin_mods() {
        // 插件放在顶栏里能存能读，内置的不受影响
        let c = Config::parse("bar_left=logo,@测试一,app\nbar_right=clock,@测试一,没有的\ncontrol2=wifi,@测试二,media\n");
        assert_eq!((c.zones[0].len(), c.zones[2].len(), c.alone("测试一"), c.alone("测试二")), (3, 1, true, false));
        let t = c.text();
        assert!(t.contains("bar_left=logo,@测试一,app\n") && t.contains("control2=wifi,@测试二,media\n"));
        assert_eq!(Config::parse(&t).zones, c.zones);
        assert!(own("a,b").is_none() && own("").is_none() && own("a=b").is_none());
    }
    #[test]
    fn plugin_ctl() {
        let mut c = Config::parse("control2=wifi,media\n");
        own_as("测试三", "三", 0, Some(0));
        let i = own("测试三").unwrap();
        // 第一次见到就显示，排在同形状后面；关掉以后不再自己出来
        // 一次来几个也都要出现
        own_as("测试四", "四", 0, Some(2));
        own_as("测试五", "五", 0, Some(1));
        let mut d = c.clone();
        d.adopt(&["测试三".into(), "测试四".into(), "测试五".into()]);
        assert_eq!(d.control.iter().map(|i| ctl_id(*i)).collect::<Vec<_>>(), ["wifi", "@测试三", "media", "@测试五", "@测试四"]);
        own_as("测试四", "四", 0, None);
        own_as("测试五", "五", 0, None);
        c.adopt(&["测试三".into()]);
        assert_eq!(c.control.iter().map(|i| ctl_id(*i)).collect::<Vec<_>>(), ["wifi", "@测试三", "media"]);
        c.ctl_flip(i);
        c.adopt(&["测试三".into()]);
        assert!(!c.control.contains(&i) && !Config::parse(&c.text()).control.contains(&i));
        c.ctl_flip(i);
        c.forget("测试三");
        assert!(!c.control.contains(&i));
    }
    #[test]
    fn dressing() {
        let v = |x: &[(&str, &str)]| x.iter().map(|(k, t)| ("主题".to_string(), k.to_string(), t.to_string())).collect::<Vec<_>>();
        let mut c = Config::default();
        c.bar_h = 32.0;
        let plain = c.text();
        let t = v(&[("bar_h", "40"), ("style", "3"), ("accent", "#FF0000"), ("dark", "102030,FFFFFF"), ("palette", "0")]);
        c.dress(t.clone());
        assert_eq!((c.bar_h, c.style, c.accent, c.tones.unwrap()[0]), (40.0, 3, 0xFF0000, (0x102030, 0xFFFFFF)));
        // 存盘的还是主人自己的；反复换不会把主题的当成主人的
        c.dress(t.clone());
        assert_eq!(c.text(), plain);
        // 主人改了其中一项：听主人的，其余照旧
        c.bar_h = 26.0;
        c.dress(t.clone());
        c.dress(t.clone());
        assert_eq!((c.bar_h, c.style), (26.0, 3));
        assert!(c.text().contains("bar_h=26\n"));
        // 停用后恢复，再启用又是完整的主题
        c.dress(vec![]);
        assert!(!c.dressed() && (c.style, c.accent, c.bar_h) == (0, 0x0A84FF, 26.0) && c.sets.is_empty());
        c.dress(t);
        assert_eq!(c.bar_h, 40.0);
        // 只有外观能改
        assert!(LOOKS.iter().all(|k| Opts::default().text_of(k).is_some()));
        assert!(!look_ok("admin", "1") && !look_ok("hide_taskbar", "0") && !look_ok("style", "9") && !look_ok("dark", "red,blue") && look_ok("light", "#FFFFFF, #000000"));
    }
    #[test]
    fn time() {
        let t = windows::Win32::Foundation::SYSTEMTIME { wYear: 2026, wMonth: 12, wDay: 5, wDayOfWeek: 6, wHour: 0, wMinute: 7, wSecond: 9, wMilliseconds: 0 };
        assert_eq!(fmt_time("yyyy-MM-dd ddd HH:mm:ss", &t), "2026-12-05 周六 00:07:09");
        assert_eq!(fmt_time("M月d日 tth:mm", &t), "12月5日 上午12:07");
        assert_eq!(fmt_time("ddd {lunar}  HH:mm", &t), "周六 十月廿七  00:07");
    }

    #[test]
    fn top_reserve_follows_maximized_windows() {
        // 旧配置没有隐藏时机，默认在窗口最大化时收起。顶栏透明也要避开图标。
        let mut c = Config::parse("bar_autohide=1\nbar_alpha=0\nbar_h=30");
        assert_eq!(c.top_reserve(false), 30.0);
        assert_eq!(c.top_reserve(true), 0.0);
        c.bar_gap = 2.0;
        assert_eq!(c.top_reserve(false), 34.0);
        c.no_bar = true;
        assert_eq!(c.top_reserve(false), 0.0);
        c.no_bar = false;
        c.bar_pos = 1;
        assert_eq!(c.top_reserve(false), 0.0);
    }

    #[test]
    fn dynamic_top_follows_each_screen_when_reenabled() {
        let mut c = Config::parse("bar=1\nbar_autohide=1\nbar_hide_when=1");
        let screens = ["a".to_string(), "b".to_string()];
        c.flip_screen("b", false, &screens);
        assert!(c.view_bar_opts("a").dynamic_top());
        assert!(!c.view_bar_opts("b").dynamic_top());
        c.no_bar = true; // 当前屏的标志不能代替另一块屏的开关。
        c.flip_screen("b", false, &screens);
        assert!(c.view_bar_opts("b").dynamic_top());
        c.bar = false;
        assert!(!c.view_bar_opts("b").dynamic_top());
        c.bar = true;
        assert!(c.view_bar_opts("b").dynamic_top());
        c.bar_pos = 1;
        assert!(!c.view_bar_opts("b").dynamic_top());
    }

    #[test]
    fn other_top_bar_modes_keep_their_reservation() {
        let mut c = Config::default();
        for blocked in [false, true] {
            c.bar_autohide = false;
            assert!(!c.dynamic_top());
            assert_eq!(c.top_reserve(blocked), c.bar_total());
            c.bar_autohide = true;
            for mode in [0, 2] {
                c.bar_hide_when = mode;
                assert!(!c.dynamic_top());
                assert_eq!(c.top_reserve(blocked), 0.0);
            }
        }
    }

    #[test]
    fn bar_hide_when_and_dodge() {
        let mut c = Config::default();
        assert_eq!(c.bar_hide_when, 0);
        assert!(!c.bar_dodge());
        c.bar_autohide = true;
        assert!(!c.bar_dodge());
        c.bar_hide_when = 1;
        assert!(c.bar_dodge());
        assert_eq!(Config::parse(&c.text()).bar_hide_when, 1);
        c.bar_hide_when = 2;
        assert!(c.bar_dodge());
        assert_eq!(Config::parse(&c.text()).bar_hide_when, 2);
        c.no_bar = true;
        assert!(!c.bar_dodge());
        c.no_bar = false;
        c.bar = false;
        assert!(!c.bar_dodge());

        // Legacy configs with bar_autohide=1 and no bar_hide_when preserve maximize-only hiding
        let legacy = Config::parse("bar_autohide=1");
        assert!(legacy.bar_autohide && legacy.bar_hide_when == 1 && legacy.bar_dodge());
        let explicit = Config::parse("bar_autohide=1\nbar_hide_when=0");
        assert!(explicit.bar_autohide && explicit.bar_hide_when == 0 && !explicit.bar_dodge());
    }
}

#[cfg(test)]
mod group_tests {
    use super::*;
    #[test]
    fn dock_room() {
        let mut c = Config::default();
        assert!(c.dock_room() && c.slide_fx && !c.text_follow && c.ui_scale == 1.0);
        c.dock_float = true;
        assert!(!c.dock_room() && c.dock_on());
        // 自动隐藏优先，本来就不占位置
        (c.autohide, c.dock_float) = (true, false);
        assert!(!c.dock_room());
        (c.slide_fx, c.dock_float, c.text_follow, c.ui_scale) = (false, true, true, 1.25);
        let d = Config::parse(&c.text());
        assert!(!d.slide_fx && d.dock_float && d.text_follow && d.ui_scale == 1.25);
        assert_eq!(Config::parse("ui_scale=9").ui_scale, 1.5);
    }
    #[test]
    fn pin_groups_round_trip() {
        let old = "pin=甲|C:\\a.exe\npin=乙|C:\\b.exe|-x|C:\\i.png\n";
        let c = Config::parse(old);
        // 旧配置原样读写，不多出东西
        assert!(c.pins.iter().all(|p| p.group.is_empty()) && c.text().contains(old));
        let c = Config::parse("pin=甲|C:\\a.exe|||1\npin=乙|C:\\b.exe|-x|C:\\i.png|1\n");
        assert_eq!(c.pins.iter().map(|p| p.group.as_str()).collect::<Vec<_>>(), ["1", "1"]);
        assert!(c.pins[0].args.is_empty() && c.pins[0].icon.is_empty() && c.pins[1].icon == "C:\\i.png");
        assert_eq!(Config::parse(&c.text()).pins, c.pins);
    }
}
