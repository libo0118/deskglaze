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
}

/// 应用面板里的分组：名称，以及里面的应用标识、文件或文件夹路径
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Group { pub name: String, pub items: Vec<String> }
/// 分组名去掉配置文件里有特殊含义的字符，过长的截短
pub fn group_name(s: &str) -> String { s.replace(['|', '\n', '\r'], " ").trim().chars().take(24).collect::<String>().trim().into() }
#[derive(Clone, Debug, PartialEq)]
pub struct Hotkey { pub keys: String, pub target: String, pub args: String }

/// 顶栏模块：(标识, 显示名)
pub const MODS: [(&str, &str); 13] = [
    ("logo", "mod.logo"), ("app", "mod.app"), ("menu", "mod.menu"), ("plugins", "mod.plugins"), ("tray", "mod.tray"),
    ("desks", "mod.desks"), ("ime", "mod.ime"), ("status", "mod.status"), ("notif", "mod.notif"), ("clock", "mod.clock"),
    ("start", "mod.start"), ("tasks", "mod.tasks"), ("user", "mod.user"),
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
const CONTROL: &str = "wifi,bt,dark,net,battery,media,bright,sound,stats,shot,cast,night,power,sys";
fn ctls(v: &str) -> Vec<u8> {
    let mut o: Vec<u8> = vec![];
    for s in v.split(',') { if let Some(i) = CTLS.iter().position(|m| m.0 == s.trim()) { if !o.contains(&(i as u8)) { o.push(i as u8); } } }
    o
}

pub const FROST: u8 = 0;
pub const LIQUID: u8 = 1;
pub const CLEAR: u8 = 2;
pub const SOLID: u8 = 3;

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
        tile = true, magnify = true, autohide = false, hide_taskbar = true, tray_host = true, own_toasts = true, previews = true, update = true,
        apps_button = true, show_bin = true, apps_names = true, apps_tools = false, apps_junk = false, show_running = true, labels = true, bounce = true, genie = true, wobble = false, click_min = true, wheel = false,
        bar = true, st_battery = true, st_percent = false, st_net = true, st_volume = true, st_control = true, dnd = false, admin = true,
        dock = true, lens = false, task_names = false, dot_accent = false, accent_auto = false, bar_bold = false, dim = false, hover_box = false, apps_end = false, stack = true, wins_here = true, tray_notes = true, tray_drag = true, bar_autohide = false, lunar = true, mac_icons = true, tray_mono = false, tile_custom = false, dock_desk = true, hide_mute = true,
    }
    num {
        icon = 48.0, 28.0, 80.0; mag_scale = 1.6, 1.1, 2.2; gap = 6.0, 0.0, 24.0; radius = 0.30, 0.0, 0.5;
        dock_w = 0.0, 0.0, 100.0; dock_h = 0.0, 0.0, 40.0; margin = 6.0, 0.0, 40.0;
        alpha = 0.55, 0.0, 1.0; blur = 1.0, 0.0, 1.0; bar_alpha = 0.55, 0.0, 1.0;
        bar_h = 30.0, 24.0, 48.0; bar_w = 100.0, 40.0, 100.0; bar_gap = 0.0, 0.0, 20.0; bar_radius = 0.0, 0.0, 24.0;
        bar_font = 13.0, 11.0, 18.0; bar_icon = 15.0, 12.0, 22.0; tray_max = 8.0, 0.0, 16.0; toast_secs = 5.0, 2.0, 20.0;
        panel_alpha = 0.80, 0.0, 1.0; panel_radius = 0.0, 0.0, 32.0;
        apps_alpha = 0.80, 0.0, 1.0; apps_radius = 0.0, 0.0, 40.0; apps_w = 760.0, 480.0, 1600.0; apps_h = 540.0, 360.0, 1200.0; apps_icon = 52.0, 32.0, 80.0;
        edge = 1.0, 0.0, 1.6; shadow = 1.0, 0.0, 2.0; speed = 1.0, 0.5, 2.0;
    }
    pick {
        style = FROST, 4; bar_style = 0, 5; theme = 0, 4; bar_ink = 0, 3; bar_max = 0, 4; align = 1, 3; middle = 0, 3; logo = 0, 7; toast_pos = 0, 4;
        panel_style = 0, 5; apps_style = 0, 5; apps_view = 0, 7; apps_fx = 0, 4; apps_tab = 1, 5;
        bar_pos = 0, 2; dock_pos = 0, 3; hide_when = 0, 3; dot_style = 0, 6; icon_look = 0, 4; bar_pill = 0, 3; font = 0, 5;
        lang = 0, 3; palette = 0, 12; bar_user = 0, 3; bar_wheel = 0, 3; bar_dbl = 0, 4;
        hot_a = 0, 9; hot_b = 0, 9; hot_c = 0, 9; hot_d = 0, 9;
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
    /// 顶栏实际材质：(风格, 不透明度)
    pub fn bar_look(&self) -> (u8, f32) { if self.bar_style == 0 { (self.style, self.alpha) } else { (self.bar_style - 1, self.bar_alpha) } }
    /// 是否有任何地方用到系统模糊；都不用时不创建合成器，最省内存
    pub fn needs_glass(&self) -> bool { self.style != SOLID || self.bar_look().0 < CLEAR || [self.panel_style, self.apps_style].iter().any(|s| (1..=2).contains(s)) }
    /// 有没有任何地方用液态玻璃
    pub fn any_liquid(&self) -> bool { self.style == LIQUID || self.bar_look().0 == LIQUID || self.panel_style == LIQUID + 1 || self.apps_style == LIQUID + 1 }
    /// 正在处理的这块屏上有没有顶栏 / Dock
    pub fn bar_on(&self) -> bool { self.bar && !self.no_bar }
    pub fn dock_on(&self) -> bool { self.dock && !self.no_dock }
    /// 顶栏占用的总高度
    pub fn bar_total(&self) -> f32 { if self.bar_on() { self.bar_h + 2.0 * self.bar_gap } else { 0.0 } }
    /// 自动隐藏只在被窗口挡住时发生
    pub fn dodge(&self) -> bool { self.dock_on() && self.autohide && self.hide_when > 0 }
    /// 任务栏按窗口显示带标题的按钮
    pub fn listing(&self) -> bool { self.task_names }
    /// 顶栏放在屏幕底边（任务栏样式）
    pub fn low(&self) -> bool { self.bar_on() && self.bar_pos == 1 }
    /// 屏幕顶边 / 底边被顶栏占用的高度
    pub fn bar_top(&self) -> f32 { if self.low() { 0.0 } else { self.bar_total() } }
    pub fn bar_bot(&self) -> f32 { if self.low() { self.bar_total() } else { 0.0 } }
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
    /// 自定义图标：(应用标识或 #开头的内置图标, 图片文件)
    pub icons: Vec<(String, String)>,
    /// 各显示器：(标识, 显示顶栏, 显示 Dock)，只记关掉过的；以及托盘、灵动岛、通知放在哪块屏，空是跟随系统主屏
    pub screens: Vec<(String, bool, bool)>,
    pub home: String,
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
    if std::fs::metadata(&p).map(|m| m.len() > 256 * 1024).unwrap_or(false) {
        let _ = std::fs::remove_file(&p);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
        let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        let _ = writeln!(f, "{:02}-{:02} {:02}:{:02}:{:02} {s}", t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
    }
}



pub fn zone(v: &str) -> Vec<u8> { v.split(',').filter_map(|s| MODS.iter().position(|m| m.0 == s.trim())).map(|i| i as u8).collect() }

impl Default for Config {
    fn default() -> Config {
        Config {
            o: Opts { lunar: crate::lang::zh(), ..Opts::default() }, clock: t!("clock.1").into(), zones: [zone("logo,app,menu"), vec![], zone("plugins,tray,desks,ime,status,notif,clock")],
            hotkeys: vec![], plugins: vec![], sets: vec![], pins: vec![], hidden: vec![], kinds: vec![], groups: vec![], mutes: vec![], trays: vec![], tray_order: vec![], control: ctls(CONTROL), icons: vec![], screens: vec![], home: String::new(), win: (0.0, 0.0), first_run: true,
        }
    }
}

impl Config {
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
        let (mut secs, mut solid, mut styled, mut clock) = (false, false, false, false);
        for l in s.trim_start_matches('\u{feff}').lines() {
            let Some((k, v)) = l.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            if let Some(b) = c.flag(k) { *b = v == "1"; continue; }
            if let Some((x, lo, hi)) = c.num(k) {
                if let Some(n) = v.parse::<f32>().ok().filter(|n| n.is_finite()) { *x = n.clamp(lo, hi); }
                continue;
            }
            if let Some((x, n)) = c.pick(k) {
                styled |= k == "style";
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
                "set" => {
                    let mut p = v.splitn(3, '|');
                    if let (Some(a), Some(b), Some(x)) = (p.next(), p.next(), p.next()) { c.put(a, b, x.into()); }
                }
                "hotkey" => {
                    let mut p = v.splitn(3, '|').map(|s| s.trim().to_string());
                    if let (Some(keys), Some(target)) = (p.next(), p.next()) { c.hotkeys.push(Hotkey { keys, target, args: p.next().unwrap_or_default() }); }
                }
                "hide" => c.hidden.push(v.into()),
                "group" => { c.group_new(v); }
                "group_item" => if let Some((g, t)) = v.split_once('|') { c.group_put(g, t.trim()); },
                "mute" => c.mutes.push(v.into()),
                "tray" => if let Some((k, on)) = v.rsplit_once('|') { c.trays.push((k.into(), on.trim() == "1")); },
                "tray_order" => if !v.is_empty() && !c.tray_order.iter().any(|x| x == v) { c.tray_order.push(v.into()); },
                // 旧版本保存的清单里没有电池和资源占用，补上；之后按新键原样读
                "control" => {
                    c.control = ctls(v);
                    let row = |i: &u8| CTLS[*i as usize].3 == 1;
                    let id = |n: &str| ctls(n)[0];
                    let a = c.control.iter().position(row).unwrap_or(c.control.len());
                    c.control.insert(a, id("battery"));
                    if !c.control.contains(&id("stats")) { let b = c.control.iter().rposition(row).unwrap_or(a) + 1; c.control.insert(b, id("stats")); }
                }
                "control2" => c.control = ctls(v),
                "image" => if let Some((k, f)) = v.rsplit_once('|') { if !k.is_empty() && !f.is_empty() { c.set_image(k, f); } },
                "screen" => { let mut p = v.rsplitn(3, '|'); if let (Some(d), Some(b), Some(id)) = (p.next(), p.next(), p.next()) { c.screens.push((id.into(), b.trim() == "1", d.trim() == "1")); } }
                "home" => c.home = v.into(),
                "prefs_size" => if let Some((w, h)) = v.split_once('x') { if let (Ok(w), Ok(h)) = (w.trim().parse::<u16>(), h.trim().parse::<u16>()) { c.win = (w as f32, h as f32); } },
                "kind" => if let Some((t, k)) = v.rsplit_once('|') { if let Ok(k) = k.parse() { c.kinds.push((t.into(), k)); } },
                "pin" => {
                    let mut p = v.splitn(4, '|').map(|s| s.to_string());
                    if let (Some(name), Some(target)) = (p.next(), p.next()) {
                        c.pins.push(Pin { name, target, args: p.next().unwrap_or_default(), icon: p.next().unwrap_or_default() });
                    }
                }
                _ => {}
            }
        }
        if secs && !clock { c.set_secs(true); }
        c.localize();
        if solid && !styled { c.style = SOLID; c.alpha = 0.96; }
        // 同一模块只留第一次出现
        let mut seen = [false; MODS.len()];
        for z in &mut c.zones { z.retain(|m| !std::mem::replace(&mut seen[*m as usize], true)); }
        c
    }

    pub fn text(&self) -> String {
        let mut s = String::new();
        self.o.write(&mut s);
        let z = |v: &[u8]| v.iter().map(|i| MODS[*i as usize].0).collect::<Vec<_>>().join(",");
        s += &format!("clock={}\nbar_left={}\nbar_center={}\nbar_right={}\n", self.clock, z(&self.zones[0]), z(&self.zones[1]), z(&self.zones[2]));
        for h in &self.hotkeys { s += &format!("hotkey={}|{}|{}\n", h.keys, h.target, h.args); }
        for p in &self.plugins { s += &format!("plugin={p}\n"); }
        for (a, b, v) in &self.sets { s += &format!("set={a}|{b}|{v}\n"); }
        for t in &self.hidden { s += &format!("hide={t}\n"); }
        for (t, k) in &self.kinds { s += &format!("kind={t}|{k}\n"); }
        for g in &self.groups {
            s += &format!("group={}\n", g.name);
            for t in &g.items { s += &format!("group_item={}|{t}\n", g.name); }
        }
        for t in &self.mutes { s += &format!("mute={t}\n"); }
        for (k, on) in &self.trays { s += &format!("tray={k}|{}\n", *on as u8); }
        for k in &self.tray_order { s += &format!("tray_order={k}\n"); }
        s += &format!("control2={}\n", self.control.iter().map(|i| CTLS[*i as usize].0).collect::<Vec<_>>().join(","));
        for (k, f) in &self.icons { s += &format!("image={k}|{f}\n"); }
        for (id, b, d) in &self.screens { s += &format!("screen={id}|{}|{}\n", *b as u8, *d as u8); }
        if !self.home.is_empty() { s += &format!("home={}\n", self.home); }
        if self.win.0 > 0.0 { s += &format!("prefs_size={:.0}x{:.0}\n", self.win.0, self.win.1); }
        for p in &self.pins {
            let f = |s: &str| s.replace(['|', '\n', '\r'], " ");
            s += &format!("pin={}|{}", f(&p.name), p.target);
            if !p.args.is_empty() || !p.icon.is_empty() { s += &format!("|{}|{}", f(&p.args), p.icon); }
            s.push('\n');
        }
        s
    }

    pub fn save(&self) {
        // 先写临时文件再替换，断电也不会丢配置
        let (tmp, dst) = (dir().join("config.tmp"), dir().join("config.ini"));
        // 运行途中目录被删掉了：重建再写
        if std::fs::write(&tmp, self.text()).is_err() { let _ = std::fs::create_dir_all(dir()); if std::fs::write(&tmp, self.text()).is_err() { return; } }
        let _ = std::fs::rename(tmp, dst);
    }

    pub fn val(&self, id: &str, k: &str) -> Option<&str> { self.sets.iter().find(|s| s.0 == id && s.1 == k).map(|s| s.2.as_str()) }
    pub fn put(&mut self, id: &str, k: &str, v: String) {
        match self.sets.iter_mut().find(|s| s.0 == id && s.1 == k) { Some(s) => s.2 = v, None => self.sets.push((id.into(), k.into(), v)) }
    }
    pub fn has(&self, m: &str) -> bool { self.bar_on() && self.in_zones(m) }
    pub fn in_zones(&self, m: &str) -> bool { self.zones.iter().flatten().any(|i| MODS[*i as usize].0 == m) }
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
    pub fn shift(&mut self, m: u8, d: i32) {
        for z in &mut self.zones {
            if let Some(i) = z.iter().position(|x| *x == m) {
                let j = i as i32 + d;
                if j >= 0 && (j as usize) < z.len() { z.swap(i, j as usize); }
                return;
            }
        }
    }
    /// 启用的插件在 row 里前移 / 后移一位；row 是同在顶栏的插件，中间隔着的别处插件不动
    pub fn plug_shift(&mut self, id: &str, d: i32, row: &[String]) {
        let v: Vec<usize> = (0..self.plugins.len()).filter(|i| row.contains(&self.plugins[*i])).collect();
        let Some(k) = v.iter().position(|i| self.plugins[*i] == id) else { return };
        if let Some(j) = usize::try_from(k as i32 + d).ok().and_then(|j| v.get(j)) { self.plugins.swap(v[k], *j); }
    }
    /// 自定义图标；file 为空则恢复默认
    pub fn image(&self, k: &str) -> Option<&str> { self.icons.iter().find(|i| i.0 == k).map(|i| i.1.as_str()) }
    pub fn set_image(&mut self, k: &str, file: &str) {
        self.icons.retain(|i| i.0 != k);
        if !file.is_empty() { self.icons.push((k.into(), file.into())); }
    }
    /// 控制中心：开关一个模块；调整先后
    pub fn ctl_flip(&mut self, i: u8) { if self.control.contains(&i) { self.control.retain(|x| *x != i) } else {
        // 新加的排在同形状的最后，版面保持整齐
        let kind = |x: u8| CTLS[x as usize].3;
        let at = self.control.iter().rposition(|x| kind(*x) == kind(i)).map(|p| p + 1).unwrap_or(self.control.len());
        self.control.insert(at, i);
    } }
    pub fn ctl_on(&self, id: &str) -> bool { self.control.iter().any(|i| CTLS[*i as usize].0 == id) }
    pub fn ctl_reset(&mut self) { self.control = ctls(CONTROL); }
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
        if !n.is_empty() && !self.groups.iter().any(|g| g.name == n) { self.groups.push(Group { name: n, items: vec![] }); }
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
    pub fn apps_key(&self) -> &str { self.hotkeys.iter().find(|h| h.target == ":apps").map(|h| h.keys.as_str()).unwrap_or("") }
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
        c.shift(9, -1);
        assert_eq!(c.zones[0], [0, 1, 9, 2]);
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
        let row = ["a".to_string(), "b".into(), "c".into(), "off".into()];
        c.plug_shift("b", -1, &row);
        assert_eq!(c.plugins, ["b", "isle", "a", "c"]);
        c.plug_shift("b", -1, &row);
        c.plug_shift("c", 1, &row);
        c.plug_shift("off", 1, &row);
        assert_eq!(c.plugins, ["b", "isle", "a", "c"]);
        assert_eq!(Config::parse(&c.text()).plugins, c.plugins);
    }
    #[test]
    fn control_upgrade() {
        let ids = |c: &Config| c.control.iter().map(|i| CTLS[*i as usize].0).collect::<Vec<_>>().join(",");
        let c = Config::parse("control=wifi,sound,shot");
        assert_eq!(ids(&c), "wifi,battery,sound,stats,shot");
        // 升级后主人去掉电池，再次读取不会又加回来
        let mut c = c;
        c.ctl_flip(c.control[1]);
        assert_eq!(ids(&Config::parse(&c.text())), "wifi,sound,stats,shot");
    }
    #[test]
    fn groups() {
        let mut c = Config::parse("group=空的\ngroup_item=工作|D:\\a b.docx\ngroup_item=工作|D:\\a b.docx\ngroup_item=工作|shell:AppsFolder\\x!App\n");
        assert_eq!(c.groups.iter().map(|g| (&g.name[..], g.items.len())).collect::<Vec<_>>(), [("空的", 0), ("工作", 2)]);
        assert_eq!(Config::parse(&c.text()).groups, c.groups);
        assert!(!c.group_rename("空的", "工作") && !c.group_rename("空的", " | ") && c.group_rename("空的", "a|b"));
        c.group_take("工作", "D:\\a b.docx");
        assert_eq!((&c.groups[0].name[..], c.groups[1].items.len()), ("a b", 1));
        assert_eq!(Config::parse(&c.text()).groups, c.groups);
    }

    #[test]
    fn time() {
        let t = windows::Win32::Foundation::SYSTEMTIME { wYear: 2026, wMonth: 12, wDay: 5, wDayOfWeek: 6, wHour: 0, wMinute: 7, wSecond: 9, wMilliseconds: 0 };
        assert_eq!(fmt_time("yyyy-MM-dd ddd HH:mm:ss", &t), "2026-12-05 周六 00:07:09");
        assert_eq!(fmt_time("M月d日 tth:mm", &t), "12月5日 上午12:07");
        assert_eq!(fmt_time("ddd {lunar}  HH:mm", &t), "周六 十月廿七  00:07");
    }
}
