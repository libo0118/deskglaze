//! 顶栏
use crate::app::App;
use crate::dock::K;
use crate::gfx::*;
use crate::glide::{rubber, Carry};
use crate::popup::*;
use crate::tasks;
use crate::*;
use std::cell::RefCell;
use std::collections::HashMap;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;

#[derive(Clone, Debug, PartialEq)]
pub enum Hit { Logo, User, App, File, Edit, View, Window, Help, AppMenu(usize), Native(usize), Tray(isize, u32), More, Ime, Desk, Status, Control, Clock, Bell, Plug(usize), Gap, Start, /** Dock 条目的键 */ Task(String), /** 单个窗口 */ Win(isize) }

/// 正按着的任务按钮、插件或托盘图标：松开才算点击，移动超过几像素算拖动
pub struct Hold { hit: Hit, b: u8, x: f32, pub on: bool }

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum TrayFrom { Bar, Pop }

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum TrayDrop {
    /// 顶栏托盘区：(插入下标, 插入线逻辑 x)
    Bar(usize, f32),
    /// 拖到「更多」按钮或拖离顶栏，松手收进「更多」
    Collapse,
    /// 溢出面板网格的插入下标
    Pop(usize),
    None,
}

/// 正在按住或拖动的托盘图标
pub struct TrayDrag {
    pub hwnd: isize,
    pub uid: u32,
    pic: Option<ID2D1Bitmap>,
    pub from: TrayFrom,
    pub cap: HWND,
    pub start: (i32, i32),
    pub on: bool,
    pub drop: TrayDrop,
    pub ghost: Option<Surface>,
    badge: u8,
    pub opened: bool,
    pub over_more: bool,
}

/// 系统状态，所有屏的顶栏共用
pub struct Status { pub net: sys::Net, pub battery: Option<(u8, bool)>, pub desks: (usize, usize), pub vol: Option<(f32, bool)>, pub ime: String,
    /// 当前输入法、它的图标和名字、此刻该画的图标和名字（没有图标才写名字，都空：只显示中英文）
    pub tip: Option<sys::Tip>, /** 上次问的时候：前台窗口、最后一次键鼠操作、时间 */ pub tip_at: Option<(isize, u32, std::time::Instant)>, pub tip_file: (String, String), pub ime_pic: String, pub ime_name: String }
impl Default for Status { fn default() -> Status { Status { net: sys::Net::Off, battery: None, desks: (1, 0), vol: None, ime: String::new(), tip: None, tip_at: None, tip_file: Default::default(), ime_pic: String::new(), ime_name: String::new() } } }

/// 底板多高（逻辑坐标）。窗口高度和给它留的位置是取整后的像素，贴边时底板要铺满这个高度，
/// 不然 125%、175% 缩放下会和最大化的窗口差出一条缝，透出壁纸
fn plate_h(h: f32, gap: f32, px: i32, s: f32) -> f32 { if gap == 0.0 { px as f32 / s } else { h } }

/// 顶栏自动隐藏的目标值：1.0 收起，0.0 展开
pub fn bar_hide_to(bar_on: bool, autohide: bool, hide_when: u8, blocked: bool, mouse: bool, busy: bool) -> f32 {
    if bar_on && autohide && (hide_when == 0 || blocked) && !mouse && !busy { 1.0 } else { 0.0 }
}

pub struct Bar {
    pub surf: Surface,
    pub sensor: Surface,
    pub hits: Vec<(R, Hit)>,
    pub hover: Option<Hit>,
    /// 音乐动画的位置
    pub eq: Option<R>,
    /// 不确定进度里来回走的那一段
    pub sweep: tray::Sweep,
    /// 前台窗口最大化时的变色方式与颜色
    pub over: Option<(u8, u32)>,
    /// 这块屏上最大化着的窗口，不管是不是在前台；0 没有，或者没开「后面有最大化的窗口时也算」
    pub back: isize,
    /// 实际文字颜色：0 跟随主题 1 浅色 2 深色
    pub ink: u8,
    minute: u16,
    pub hold: Option<Hold>,
    /// 正在拖动排序，或松手后还没停稳
    pub carry: Option<Carry>,
    /// 鼠标正停在哪个托盘图标上
    pub on_tray: Option<(isize, u32)>,
    /// 顶栏有自己的底色，不是只有文字浮在壁纸上
    pub plate: bool,
    /// 自动隐藏时鼠标是否正在顶栏/边缘感应区上
    pub mouse: bool,
    /// 自动隐藏进度：0.0 完全显示，1.0 完全收起
    pub hide: f32,
    /// 下一帧需要重画顶栏（例如隐藏/唤出状态刚变化）
    pub dirty: bool,
    /// 有窗口最大化或挡在顶栏位置上
    pub blocked: bool,
    /// 顶栏底板的物理像素水平范围 (left, right)
    pub span: (i32, i32),
    last: std::time::Instant,
    pub tray: RefCell<HashMap<u64, Option<ID2D1Bitmap>>>,
    pub tray_mono: RefCell<HashMap<(u64, u32), Option<ID2D1Bitmap>>>,
}

impl Bar {
    pub fn new(g: &Gfx, scale: f32) -> windows::core::Result<Bar> {
        let (surf, sensor) = (Surface::new(g, SURF_CLASS, false, scale)?, Surface::bare(SURF_CLASS, false, scale)?);
        for s in [&surf, &sensor] { crate::drop::watch(s.hwnd, false); }
        Ok(Bar {
            surf, sensor, hits: vec![], hover: None, eq: None, sweep: Default::default(), over: None, back: 0, ink: 0, minute: 99, hold: None, carry: None, on_tray: None, plate: false, mouse: false, hide: 0.0, dirty: false, blocked: false, span: (0, 0), last: std::time::Instant::now(), tray: Default::default(), tray_mono: Default::default(),
        })
    }
    pub fn minute_changed(&mut self) -> bool {
        let m = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() }.wMinute;
        std::mem::replace(&mut self.minute, m) != m
    }
    /// 自动隐藏，已经完全收起
    pub fn hidden(&self) -> bool { self.hide > 0.98 }
    pub fn hide_to(&self, c: &crate::config::Opts, busy: bool) -> f32 {
        bar_hide_to(c.bar_on(), c.bar_autohide, c.bar_hide_when, self.blocked, self.mouse, busy)
    }
    pub fn moving(&self, c: &crate::config::Opts, busy: bool) -> bool {
        self.hide != self.hide_to(c, busy) || self.carry.as_ref().is_some_and(|c| c.moving())
    }
    pub fn step(&mut self, c: &crate::config::Opts, busy: bool) {
        let dt = self.last.elapsed().as_secs_f32().min(0.05);
        self.last = std::time::Instant::now();
        let to = self.hide_to(c, busy);
        let t = 0.07 / c.speed;
        let n = self.hide + (to - self.hide) * (1.0 - (-dt / t).exp());
        self.hide = if !c.slide_fx || (n - to).abs() < 0.004 { to } else { n };
        self.dirty = false;
    }
    pub fn rect(&self, h: &Hit) -> R { self.hits.iter().find(|x| x.1 == *h).map(|x| x.0).unwrap_or_default() }
    pub fn cursor_over(&self) -> bool {
        if !crate::dock::live_cursor() || !self.surf.shown.get() { return false; }
        let p = crate::dock::cursor_pt();
        let s = &self.surf;
        let (l, r) = if self.span.1 > self.span.0 { self.span } else { (s.x, s.x + s.w) };
        p.0 >= l && p.0 < r && p.1 >= s.y && p.1 < s.y + s.h
    }
}

pub const WEEK: [&str; 7] = ["week.0", "week.1", "week.2", "week.3", "week.4", "week.5", "week.6"];

/// 传统 Win32 程序的菜单栏：(序号, 文字)
pub fn native_menu(h: isize) -> Vec<(usize, String)> {
    unsafe {
        let m = GetMenu(tasks::hw(h));
        let n = GetMenuItemCount(Some(m));
        if m.0.is_null() || !(1..=14).contains(&n) { return vec![]; }
        (0..n).filter_map(|i| {
            let mut b = [0u16; 64];
            let k = GetMenuStringW(m, i as u32, Some(&mut b), MF_BYPOSITION);
            let s = clean(&String::from_utf16_lossy(&b[..k.max(0) as usize]));
            (!s.is_empty() && !GetSubMenu(m, i).0.is_null()).then_some((i as usize, s))
        }).collect()
    }
}

/// 去掉 & 加速键标记及「(F)」后缀
pub fn clean(s: &str) -> String {
    let mut t = s.split('\t').next().unwrap_or("").to_string();
    if let Some(p) = t.find("(&") {
        if let Some(e) = t[p..].find(')') { t.replace_range(p..p + e + 1, ""); }
    }
    t.replace("&&", "\u{1}").replace('&', "").replace('\u{1}', "&").trim().to_string()
}

pub fn wifi_glyph(n: sys::Net) -> u32 { match n { sys::Net::Off => 0xEB55, sys::Net::Wifi => 0xE701, sys::Net::Wired => 0xE839 } }
pub fn vol_glyph(v: Option<(f32, bool)>) -> u32 {
    match v {
        None | Some((_, true)) => 0xE74F,
        Some((v, _)) if v <= 0.005 => 0xE992,
        Some((v, _)) if v < 0.34 => 0xE993,
        Some((v, _)) if v < 0.67 => 0xE994,
        _ => 0xE995,
    }
}

/// 拖动时认出某一块
fn name(h: &Hit) -> String { format!("{h:?}") }

/// 顶栏上的一小块：宽度、点击目标、画法
struct Piece { w: f32, hit: Hit, d: D }
enum D { Logo, User, Start, Task(usize), Win(usize, isize), Line, Clock(String, String), Text(String, bool, Al), Status, Control, Desks, Tray(usize), More, Plug(usize), Bell(usize), Ime, Gap, Slot }

/// 第 from 个拖到左边在 x 处时该排第几；rs 是各项从左到右的位置。
/// 它的前沿过了谁的中点就越过谁。各项有宽有窄，所以按「把它抽走、后面的往前补齐」来比：结果只取决于 x，不会来回跳
fn slot(rs: &[R], from: usize, x: f32) -> usize {
    rs.iter().enumerate().filter(|(i, r)| *i != from && x > r.x + r.w / 2.0 - if *i > from { rs[from].w } else { 0.0 }).count()
}

/// 岛的两侧各有 half 宽：一侧放不下时，先把插件挪到另一侧，再收起应用菜单的末几项，最后压短插件的文字。
/// 托盘、时钟等留在原位，不拆散
fn balance(l: &mut Vec<Piece>, r: &mut Vec<Piece>, half: f32) {
    let sum = |v: &[Piece]| v.iter().map(|p| p.w).sum::<f32>();
    let plug = |p: &Piece| matches!(p.hit, Hit::Plug(_));
    let movable = |p: &Piece| plug(p) || matches!(p.d, D::Slot);
    let menu = |p: &Piece| matches!(p.hit, Hit::Native(_) | Hit::AppMenu(_) | Hit::File | Hit::Edit | Hit::View | Hit::Window | Hit::Help);
    if sum(r) > half {
        // 菜单可以让位，算空间时不计
        let mut room = half - l.iter().filter(|p| !menu(p)).map(|p| p.w).sum::<f32>();
        let mut i = 0;
        while i < r.len() && sum(r) > half {
            if movable(&r[i]) && r[i].w <= room { room -= r[i].w; l.push(r.remove(i)); } else { i += 1; }
        }
    } else {
        for i in (0..l.len()).rev() {
            if sum(l) <= half { break; }
            if movable(&l[i]) && sum(r) + l[i].w <= half { r.insert(0, l.remove(i)); }
        }
    }
    while sum(l) > half { let Some(i) = l.iter().rposition(menu) else { break }; l.remove(i); }
    for v in [l, r] {
        const MIN: f32 = 72.0;
        let (over, slack) = (sum(v) - half, v.iter().filter(|p| plug(p)).map(|p| (p.w - MIN).max(0.0)).sum::<f32>());
        if over <= 0.0 || slack <= 0.0 { continue; }
        // 多压半个像素，免得舍入后仍差一点
        let k = ((over + 0.5) / slack).min(1.0);
        for p in v.iter_mut().filter(|p| plug(p)) { p.w -= (p.w - MIN).max(0.0) * k; }
    }
}

/// 三个区域各自的起点与放得下的块。右侧优先，中间其次，左侧用剩余空间；返回 [(起点, 起始下标, 结束下标); 3]
/// isle：中间是给灵动岛留的空位，岛不会动，所以空位必须在正中，右侧不能越过它
fn arrange(w: [&[f32]; 3], x0: f32, x1: f32, isle: bool) -> [(f32, usize, usize); 3] {
    let total = x1 - x0;
    // 右侧放不下时从最左边的块开始舍弃
    let most = if isle { (total - w[1].iter().sum::<f32>()).max(0.0) / 2.0 } else { total * 0.75 };
    let (mut rs, mut rw) = (w[2].len(), 0.0);
    while rs > 0 && rw + w[2][rs - 1] <= most { rs -= 1; rw += w[2][rs]; }
    let r0 = x1 - rw;
    let (mut ce, mut cw) = (0, 0.0);
    while ce < w[1].len() && cw + w[1][ce] <= r0 - x0 { cw += w[1][ce]; ce += 1; }
    // 中间区域尽量居中，被右侧挤到时左移
    let c0 = (x0 + (total - cw) / 2.0).min(r0 - cw).max(x0);
    let limit = if ce > 0 { c0 } else { r0 };
    let (mut le, mut lw) = (0, 0.0);
    while le < w[0].len() && x0 + lw + w[0][le] <= limit { lw += w[0][le]; le += 1; }
    [(x0, 0, le), (c0, 0, ce), (r0, rs, w[2].len())]
}

/// 叠成两行时的字号：两行都要放进顶栏
fn small(f: f32, bh: f32) -> f32 { (f - 3.0).min(bh / 2.0 - 3.5).max(8.0) }
/// 上方右角留给最大化窗口的标题栏按钮。所有坐标都用虚拟桌面的物理像素。
fn bar_sensor_at(a: RECT, screen: RECT, low: bool, scale: f32) -> (i32, i32, i32, i32) {
    let end = if low { a.right } else { a.right.min(screen.right - (150.0 * scale).round() as i32) };
    let h = (4.0 * scale).round().clamp(3.0, 12.0) as i32;
    (a.left, if low { screen.bottom - h } else { screen.top }, (end - a.left).max(1), h)
}

impl App {
    /// 按这块屏的实际像素取，小图标才清晰
    fn ime_icon(&self) -> Option<windows::Win32::Graphics::Direct2D::ID2D1Bitmap> {
        let (k, n) = self.ime_key()?;
        self.icons.get(&k, &self.st.ime_pic, 0, n)
    }
    fn ime_key(&self) -> Option<(String, i32)> {
        let f = &self.st.ime_pic;
        let n = ((self.cfg.bar_icon + 1.0) * self.scale).round() as i32;
        (!f.is_empty()).then(|| (format!("{}{n}:{f}", crate::app::TIP), n))
    }
    /// 画不出图标时的文字：前面加上输入法的名字，否则几个中文输入法都只有一个「中」。图标还在读的时候先不加，免得闪一下
    fn ime_text(&self) -> String {
        let st = &self.st;
        if st.ime_name.is_empty() || self.ime_key().is_some_and(|(k, _)| !self.icons.missing(&k)) { return st.ime.clone(); }
        format!("{} {}", st.ime_name, st.ime)
    }
    fn pieces(&self, m: &str, tray: &[tray::Icon]) -> Vec<Piece> {
        let (g, st, c) = (&self.g, &self.st, &self.cfg);
        let f = c.bar_font;
        let text = |s: String, bold: bool, max: f32, hit: Hit| { let bold = bold || c.bar_bold; Piece { w: g.width(&s, f, bold).min(max) + 21.0, hit, d: D::Text(s, bold, Al::L) } };
        match m {
            "logo" => vec![Piece { w: 36.0, hit: Hit::Logo, d: D::Logo }],
            "user" => {
                let n = if c.bar_user == 1 { 0.0 } else { g.width(&crate::user::get().0, f, c.bar_bold).min(160.0) + 2.0 };
                let p = if c.bar_user == 2 { 0.0 } else { (c.bar_h - 10.0).min(24.0) };
                vec![Piece { w: n + p + if n > 0.0 && p > 0.0 { 22.0 } else { 14.0 }, hit: Hit::User, d: D::User }]
            }
            "app" => vec![text(self.active().map(|a| self.name_of(a)).unwrap_or(t!("bar.desktop").into()), true, 260.0, Hit::App)],
            "menu" => {
                let exe = if let Some(a) = self.active() {
                    let v = native_menu(a.hwnd);
                    if !v.is_empty() { return v.into_iter().map(|(i, s)| text(s, false, 260.0, Hit::Native(i))).collect(); }
                    Some(a.exe.as_str())
                } else {
                    None
                };
                crate::appmenu::menu_bar(exe).into_iter().map(|m| {
                    let hit = match m.slot {
                        crate::appmenu::MenuSlot::App(i) => Hit::AppMenu(i),
                        crate::appmenu::MenuSlot::File => Hit::File,
                        crate::appmenu::MenuSlot::Edit => Hit::Edit,
                        crate::appmenu::MenuSlot::View => Hit::View,
                        crate::appmenu::MenuSlot::Window => Hit::Window,
                        crate::appmenu::MenuSlot::Help => Hit::Help,
                    };
                    text(m.title, false, 260.0, hit)
                }).collect()
            }
            "plugins" => {
                let mut v: Vec<Piece> = self.plugins.lineup(&c.plugins, crate::plugin::Place::Bar).into_iter().filter(|i| !self.stands(&self.plugins.list[*i])).flat_map(|i| self.plug_piece(i)).collect();
                if !self.away() && c.tray_host && self.plugins.has_slots() && self.slot_alone().is_none() {
                    let w = tray::slot_snap().total_w;
                    v.push(Piece { w, hit: Hit::Gap, d: D::Slot });
                }
                v
            }
            m if m.starts_with('@') => {
                let id = &m[1..];
                if !self.away() && c.tray_host && self.plugins.has_slots() && self.slot_alone() == Some(id) {
                    vec![Piece { w: tray::slot_snap().total_w, hit: Hit::Gap, d: D::Slot }]
                } else {
                    self.plugins.list.iter().position(|p| p.id == id).and_then(|i| self.plug_piece(i)).into_iter().collect()
                }
            }
            // 应用只能查到一个图标位置，托盘只放在主位
            "tray" if self.away() => vec![],
            "tray" => {
                let (show, rest) = c.tray_view(tray);
                let mut v: Vec<Piece> = show.into_iter().map(|k| { let i = &tray[k]; Piece { w: c.bar_icon + 12.0, hit: Hit::Tray(i.hwnd, i.uid), d: D::Tray(k) } }).collect();
                if !rest.is_empty() { v.insert(0, Piece { w: 24.0, hit: Hit::More, d: D::More }); }
                v
            }
            "desks" if st.desks.0 > 1 => vec![Piece { w: st.desks.0.min(9) as f32 * 11.0 + 12.0, hit: Hit::Desk, d: D::Desks }],
            "ime" if !st.ime.is_empty() && c.mac_icons => vec![Piece { w: g.width(&st.ime, (f - 3.0).clamp(9.0, 10.5), true).max(10.0) + 14.0, hit: Hit::Ime, d: D::Text(st.ime.clone(), true, Al::C) }],
            // 几个中文输入法都显示「中」，靠图标区分
            "ime" if !st.ime.is_empty() && self.ime_icon().is_some() => vec![Piece { w: c.bar_icon + 1.0 + 5.0 + g.width(&st.ime, f, c.bar_bold).max(14.0) + 16.0, hit: Hit::Ime, d: D::Ime }],
            "ime" if !st.ime.is_empty() => { let s = self.ime_text(); vec![Piece { w: g.width(&s, f, c.bar_bold).max(14.0) + 16.0, hit: Hit::Ime, d: D::Text(s, c.bar_bold, Al::C) }] }
            "status" => {
                let split_ctl = c.in_zones("control");
                let show_ctl = c.st_control && !split_ctl;
                let n = c.st_net as u8 as f32 + self.show_volume() as u8 as f32 + show_ctl as u8 as f32;
                let bat = st.battery.filter(|_| c.st_battery).map(|p| {
                    let bw = if c.mac_icons { 34.0 } else { 40.0 };
                    let pw = if c.st_percent {
                        let pf = if c.mac_icons { (f - 1.8).max(10.5) } else { f - 1.0 };
                        g.width(&format!("{}%", p.0), pf, false) + if c.mac_icons { 3.5 } else { 6.0 }
                    } else { 0.0 };
                    bw + pw
                }).unwrap_or(0.0);
                let hit = if split_ctl { Hit::Status } else { Hit::Control };
                if n + bat == 0.0 { vec![] } else { vec![Piece { w: n * (c.bar_icon + 11.0) + bat + 6.0, hit, d: D::Status }] }
            }
            "control" => {
                if c.st_control { vec![Piece { w: c.bar_icon + 13.0, hit: Hit::Control, d: D::Control }] } else { vec![] }
            }
            "notif" => vec![Piece { w: c.bar_icon + 13.0, hit: Hit::Bell, d: D::Bell(notify::LIST.lock().unwrap().len()) }],
            "start" => vec![Piece { w: c.bar_h + 2.0, hit: Hit::Start, d: D::Start }],
            // 按窗口列出：左边是固定的启动图标（位置不变），右边每个窗口一个等宽按钮
            "tasks" if c.listing() => {
                let q = (c.bar_h - 4.0).clamp(26.0, 38.0);
                let mut v: Vec<Piece> = self.dock.items.iter().enumerate().filter(|i| matches!(i.1.k, K::App | K::Group) && i.1.pinned).map(|(i, it)| Piece { w: q, hit: Hit::Task(it.key.clone()), d: D::Task(i) }).collect();
                let wins: Vec<(usize, isize)> = self.win_order.iter().filter_map(|h| self.dock.items.iter().position(|i| i.wins.contains(h)).map(|i| (i, *h))).collect();
                if wins.is_empty() { return v; }
                let room = (self.screen.right - self.screen.left) as f32 / self.scale * 0.58 - v.len() as f32 * q;
                if !v.is_empty() { v.push(Piece { w: 11.0, hit: Hit::Gap, d: D::Line }); }
                let w = (room / wins.len() as f32).clamp(c.bar_h, 168.0);
                v.extend(wins.into_iter().map(|(i, h)| Piece { w, hit: Hit::Win(h), d: D::Win(i, h) }));
                v
            }
            "tasks" => {
                let v: Vec<usize> = (0..self.dock.items.len()).filter(|&i| matches!(self.dock.items[i].k, K::App | K::Group)).collect();
                let room = (self.screen.right - self.screen.left) as f32 / self.scale * 0.5 / v.len().max(1) as f32;
                v.into_iter().map(|i| Piece { w: c.bar_h.min(room.max(26.0)), hit: Hit::Task(self.dock.items[i].key.clone()), d: D::Task(i) }).collect()
            }
            // 够高时分两行：时间在上，日期在下
            "clock" if c.bar_h >= 40.0 && c.clock.contains("  ") => {
                let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
                let (d, h) = c.clock.split_once("  ").unwrap();
                let (d, h) = (crate::config::fmt_time(d.trim(), &t), crate::config::fmt_time(h.trim(), &t));
                vec![Piece { w: g.width(&d, f - 1.0, false).max(g.width(&h, f - 1.0, false)) + 22.0, hit: Hit::Clock, d: D::Clock(h, d) }]
            }
            "clock" => {
                let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
                vec![text(crate::config::fmt_time(&c.clock, &t), false, 500.0, Hit::Clock)]
            }
            _ => vec![],
        }
    }

    fn show_volume(&self) -> bool {
        if !self.cfg.st_volume { return false; }
        if !self.cfg.hide_mute { return true; }
        !matches!(self.st.vol, None | Some((_, true))) && self.st.vol.is_some_and(|(v, _)| v > 0.001)
    }

    /// 插件在顶栏上的一块；没有内容时是 None
    fn plug_piece(&self, i: usize) -> Option<Piece> {
        let (g, c, p) = (&self.g, &self.cfg, &self.plugins.list[i]);
        if p.place != crate::plugin::Place::Bar || !p.visible() { return None; }
        if p.bar.box_w > 0.0 {
            return Some(Piece { w: (p.bar.box_w + 8.0).min(328.0), hit: Hit::Plug(i), d: D::Plug(i) });
        }
        let f = c.bar_font;
        let has_ic = p.bar.icon != 0 || !p.bar.mac_icon.is_empty();
        if has_ic && p.bar.text.is_empty() && !(p.anim && !self.away()) {
            return Some(Piece { w: c.bar_icon + 13.0, hit: Hit::Plug(i), d: D::Plug(i) });
        }
        let ic = if has_ic { c.bar_icon + 5.0 } else { 0.0 };
        // 叠成两行的按较长的一行算
        let wide = |t: &str| p.rows(t).map_or_else(|| g.width(t, f, false), |(a, b)| { let s = small(f, c.bar_h); g.width(a, s, false).max(g.width(b, s, false)) });
        // 留好了宽度的正好用那么宽；没有留的取整到 8，内容变化时相邻的不跟着抖
        let (now, room) = (wide(&p.bar.text), if p.wide.is_empty() { 0.0 } else { wide(&p.wide) });
        let tw = if p.bar.text.is_empty() { 0.0 } else if now <= room { room.ceil() } else { (now / 8.0).ceil() * 8.0 };
        Some(Piece { w: tw.min(320.0) + ic + 14.0 + if p.anim && !self.away() { 24.0 } else { 0.0 }, hit: Hit::Plug(i), d: D::Plug(i) })
    }
    /// 不跟着「插件」模块走的：单独放在顶栏某处，或者代替了某个内置模块
    fn stands(&self, p: &crate::plugin::Plugin) -> bool { self.cfg.alone(&p.id) || p.replaces.iter().any(|m| self.cfg.in_zones(m)) }
    /// 若有已启用的插槽插件单独放在顶栏某处（@id），由首个插槽承载共享的 D::Slot 占位
    fn slot_alone(&self) -> Option<&str> {
        self.plugins.list.iter().find(|p| p.on && p.is_slot() && self.cfg.alone(&p.id)).map(|p| p.id.as_str())
    }
    /// 代替内置模块 m 的插件；它没有内容时返回 None，照常显示内置的
    fn stand_in(&self, m: &str) -> Option<Piece> {
        let i = self.plugins.list.iter().position(|p| p.on && !self.cfg.alone(&p.id) && p.visible() && p.replaces.iter().find(|r| self.cfg.in_zones(r)).is_some_and(|r| r == m))?;
        self.plug_piece(i)
    }
    /// 有没有插件要在顶栏上显示
    pub fn shows_plugs(&self) -> bool {
        self.shows("plugins") || self.plugins.list.iter().any(|p| p.on && p.place == crate::plugin::Place::Bar && (self.shows(&format!("@{}", p.id)) || p.replaces.iter().any(|m| self.shows(m))))
    }

    /// 顶栏完全露出时占的屏幕区域（物理像素）
    pub fn bar_area(&self) -> RECT {
        let (s, q, c) = (self.scale, self.screen, &self.cfg);
        let sw = (q.right - q.left) as f32 / s;
        let pw = sw * c.bar_w / 100.0 - 2.0 * c.bar_gap;
        let l = q.left + (((sw - pw) / 2.0) * s).round() as i32;
        let r = l + (pw * s).round() as i32;
        let h = (c.bar_total() * s).round() as i32;
        if c.low() {
            RECT { left: l, right: r, top: q.bottom - h, bottom: q.bottom }
        } else {
            RECT { left: l, right: r, top: q.top, bottom: q.top + h }
        }
    }

    /// 仅在顶栏完全收起且启用自动隐藏时显示边缘感应条（按缩放适配厚度）
    pub fn sync_bar_sensor(&mut self) {
        if !self.full && self.cfg.bar_on() && self.cfg.bar_autohide && self.bar.hidden() {
            let a = self.bar_area();
            self.bar.span = (a.left, a.right);
            let q = bar_sensor_at(a, self.screen, self.cfg.low(), self.scale);
            if self.bar.sensor.show_sensor(&self.g, q) { self.sensor_shown(&self.bar.sensor); }
        } else if self.bar.sensor.shown.get() {
            self.bar.sensor.show(false);
        }
    }

    pub fn draw_bar(&mut self) {
        // 不显示时没有东西可滑，留着会一直以为还在动
        if self.full || !self.cfg.bar_on() || self.bar.hidden() { self.bar.carry = None; self.bar.sweep.set(vec![], (0, 0), 1.0); }
        if self.full {
            if self.bar.sensor.shown.get() { self.bar.sensor.show(false); }
            if !self.away() { tray::set_slot_host(Some(tray::SlotHost { visible: false, ..Default::default() })); }
            return;
        }
        if !self.cfg.bar_on() {
            for s in [&self.bar.surf, &self.bar.sensor] { if s.shown.get() { s.show(false); } }
            if !self.away() {
                *tray::BAR.lock().unwrap() = None;
                *tray::MORE.lock().unwrap() = None;
                tray::set_slot_host(Some(tray::SlotHost { visible: false, ..Default::default() }));
            }
            self.bar.hits.clear();
            self.bar.eq = None;
            return;
        }
        // 收起时保留各模块的位置：快捷键打开的面板仍要对准它们
        if self.bar.hidden() {
            self.bar.hover = None;
            self.bar.surf.glass(None, 0.0, 0.0);
            if self.bar.surf.shown.get() { self.bar.surf.show(false); }
            self.sync_bar_sensor();
            if !self.away() { tray::set_slot_host(Some(tray::SlotHost { visible: false, ..Default::default() })); }
            return;
        }
        let appearing = !self.bar.surf.shown.get();
        if self.bar.sensor.shown.get() { self.bar.sensor.show(false); }
        let c = self.cfg.o;
        let s = self.scale;
        let (sw, h) = ((self.screen.right - self.screen.left) as f32 / s, c.bar_total());
        let top = if c.low() { self.screen.bottom - (h * s).round() as i32 } else { self.screen.top };
        self.bar.surf.place(self.screen.left, top, self.screen.right - self.screen.left, (h * s).round() as i32);
        let a = self.bar_area();
        self.bar.span = (a.left, a.right);
        // 不贴边或不满宽时是悬浮条
        let pw = sw * c.bar_w / 100.0 - 2.0 * c.bar_gap;
        let slide = if c.low() { self.bar.hide * (h + 2.0) } else { -self.bar.hide * (h + 2.0) };
        let plate = R::new((sw - pw) / 2.0, c.bar_gap + slide, pw, plate_h(c.bar_h, c.bar_gap, self.bar.surf.h, s));
        let float = c.bar_gap > 0.0 || c.bar_w < 100.0;
        let rad = c.bar_radius.min(c.bar_h / 2.0);
        let mut look = c.bar_look();
        // 液态玻璃的顶栏与 macOS 一样只有壁纸和文字，没有底板
        if c.bar_style == 0 && look.0 == crate::config::LIQUID && !float { look = (crate::config::CLEAR, 0.0); }
        let over = self.bar.over;
        if over.is_some_and(|o| o.0 == 1) { look = (crate::config::FROST, 0.82); }
        let solid = match over { Some((2, k)) => Some(k), Some((3, _)) => Some(0), _ => None };
        let was = (self.bar.plate, self.bar.ink);
        self.bar.plate = solid.is_some() || look.0 != crate::config::CLEAR || look.1 > 0.25;
        let see = look.0 != crate::config::SOLID && look.1 <= 0.5;
        self.bar.ink = match (c.bar_ink, solid) {
            (0, Some(k)) => if crate::wall::lum((k & 255) as f32, (k >> 8 & 255) as f32, (k >> 16) as f32) > 150.0 { 2 } else { 1 },
            (0, None) if see => crate::wall::get().map(|w| if (if c.low() { w.bot } else { w.top }) > 0.62 { 2 } else { 1 }).unwrap_or(0),
            (k, _) => k,
        };
        self.bar.surf.liquid.set(look.0 == crate::config::LIQUID);
        self.bar.surf.glass((look.0 < crate::config::CLEAR && solid.is_none()).then_some(plate), rad, c.blur);

        self.g.ink.set(self.bar.ink);
        let fg_now = self.g.fg();
        let fg_key = (((fg_now.a * 255.0) as u32) << 24) | (((fg_now.r * 255.0) as u32) << 16) | (((fg_now.g * 255.0) as u32) << 8) | ((fg_now.b * 255.0) as u32);
        // 只在取快照时占锁：绘制可能被显示系统拖住（如睡眠唤醒），占着锁会堵死托盘线程，进而卡住所有应用
        // bar.tray 始终按 rev 存彩色位图，供托盘溢出面板与设置页共用；单色位图独立存 bar.tray_mono
        let mut tray = tray::snap(|rev| {
            let have_color = self.bar.tray.borrow().contains_key(&rev);
            have_color && (!c.tray_mono || self.bar.tray_mono.borrow().contains_key(&(rev, fg_key)))
        });
        {
            let mut m = self.bar.tray.borrow_mut();
            m.retain(|r, _| tray.iter().any(|i| i.rev == *r));
            let mut mm = self.bar.tray_mono.borrow_mut();
            mm.retain(|(r, _), _| tray.iter().any(|i| i.rev == *r));
            for i in tray.iter() {
                if let Some((n, px)) = &i.px {
                    m.entry(i.rev).or_insert_with(|| self.g.bitmap(*n, px));
                    if c.tray_mono {
                        mm.entry((i.rev, fg_key)).or_insert_with(|| self.g.bitmap(*n, &crate::tile::mono_tray(px, fg_now)));
                    }
                }
            }
        }
        let mut zones: [Vec<Piece>; 3] = std::array::from_fn(|z| self.cfg.zones[z].iter().flat_map(|m| { let m = crate::config::mod_id(*m); self.stand_in(m).map(|p| vec![p]).unwrap_or_else(|| self.pieces(m, &tray)) }).collect());
        let pad = 8.0 + rad * 0.3;
        // 灵动岛占据正中，原本居中的模块移到右侧最前面
        let gap = self.island_gap();
        if gap > 0.0 {
            let mid = std::mem::replace(&mut zones[1], vec![Piece { w: gap, hit: Hit::Gap, d: D::Gap }]);
            zones[2].splice(0..0, mid);
            let [l, _, r] = &mut zones;
            balance(l, r, (plate.w - 2.0 * pad - gap) / 2.0);
        }
        let net_slot = match self.st.net { sys::Net::Off => "#wifi_off", sys::Net::Wifi => "#wifi", sys::Net::Wired => "#wired" };
        let vol_slot = match self.st.vol {
            None | Some((_, true)) => "#vol_mute",
            Some((v, _)) if v < 0.34 => "#vol_low",
            Some((v, _)) if v < 0.67 => "#vol_mid",
            _ => "#vol_high",
        };
        let p_logo = self.builtin_tpl("#logo", fg_now);
        let p_apps = self.builtin("#apps");
        let p_ctrl = self.builtin_tpl("#control", fg_now);
        let p_bell = self.builtin_tpl("#bell", fg_now);
        let p_net = self.builtin_tpl(net_slot, fg_now);
        let p_vol = self.builtin_tpl(vol_slot, fg_now);
        let p_more = self.builtin_tpl("#more", fg_now);
        let tk = tray::TASKS.lock().unwrap().clone();
        let mut eq = None;
        let mut slot_right: Option<i32> = None;
        let away = self.away();
        let show_vol = self.show_volume();
        let split_ctl = self.cfg.in_zones("control");
        let ws: [Vec<f32>; 3] = std::array::from_fn(|z| zones[z].iter().map(|p| p.w).collect());
        let pos = arrange([&ws[0], &ws[1], &ws[2]], plate.x + pad, plate.x + plate.w - pad, gap > 0.0);
        for i in &mut tray { i.rect = RECT::default(); }

        let mut hits: Vec<(R, Hit)> = vec![];
        // 单独放的不参加拖动排序
        let alone: Vec<usize> = (0..self.plugins.list.len()).filter(|i| self.stands(&self.plugins.list[*i])).collect();
        let (b, st, g, plugins) = (&self.bar, &self.st, &self.g, &self.plugins.list);
        let drag = (!away).then(|| self.tray_drag.as_ref().filter(|d| d.on)).flatten();
        let drag_bar_idx = drag.filter(|d| d.from == TrayFrom::Bar).and_then(|d| {
            zones.iter().flatten().filter_map(|p| match p.hit { Hit::Tray(hw, u) => Some((hw, u)), _ => None }).position(|k| k == (d.hwnd, d.uid))
        });
        let (f, y, bh) = (c.bar_font, plate.y, plate.h);
        let mid = y + bh / 2.0;
        g.ink.set(b.ink);
        let (apart, mut runs) = (self.busy && b.carry.is_none() && b.hide == 0.0, vec![]);
        b.surf.draw(g, |g| {
            if let Some(k) = solid { g.fill(plate, rad, rgba(k, 1.0)); }
            else if float || rad > 0.0 { g.plate(plate, rad, look); } else {
                // 底色跟着文字走：深色壁纸上是深底白字，不会发灰
                let t = g.wear(plate, g.tint(look.0, look.1));
                g.fill(plate, 0.0, match b.ink { _ if g.pal > 0 && look.0 != crate::config::CLEAR => t, 1 if see => rgba(0x1E1E20, t.a), 2 if see => rgba(0xF6F6F8, t.a), _ => t });
                if look.0 == crate::config::CLEAR { g.fade(plate, if g.lit() { rgba(0, 0.20) } else { rgba(0xFFFFFF, 0.22) }, c.low()); }
                else { g.trim(plate, c.low(), t.a); }
            }
            let fg = g.fg();
            // 分组胶囊：每个区域一块，或每个模块一块
            let pill = |x: f32, w: f32| if w > 4.0 { g.fill(R::new(x, y + 2.0, w, bh - 4.0), (bh - 4.0) / 2.0, if g.lit() { rgba(0x1E1E20, 0.46) } else { rgba(0xFFFFFF, 0.58) }); };
            // 每一块：(内容, 自己的位置, 现在画在哪)
            let mut row: Vec<(&Piece, f32, f32)> = vec![];
            for (z, &(mut x, from, to)) in pos.iter().enumerate() { for p in &zones[z][from..to] { row.push((p, x, x)); x += p.w; } }
            // 点击范围延伸到屏幕边缘；拖动时也按各自的位置算
            hits = row.iter().filter(|p| !matches!(p.0.d, D::Gap | D::Line | D::Slot)).map(|p| (R::new(p.1, 0.0, p.0.w, h), p.0.hit.clone())).collect();
            // 拖动排序：拿着的跟着鼠标，同类的滑过去让位
            let mut held = None;
            if let Some(k) = &b.carry {
                let kind = |i: usize| std::mem::discriminant(&row[i].0.hit);
                held = row.iter().position(|p| name(&p.0.hit) == k.key);
                let same: Vec<usize> = (0..row.len()).filter(|i| held.is_some_and(|h| kind(*i) == kind(h)) && !matches!(row[*i].0.hit, Hit::Plug(p) if alone.contains(&p))).collect();
                for &i in &same {
                    let (p, x, _) = row[i];
                    row[i].2 = if held == Some(i) {
                        let (a, z) = (row[same[0]], row[same[same.len() - 1]]);
                        k.xy((rubber(k.want(R::new(x, 0.0, p.w, h)).0, a.1, z.1 + z.0.w - p.w), 0.0), (x, 0.0)).0
                    } else { x + k.off(&name(&p.hit), x) };
                }
            }
            let mut n = 0;
            for &(x, from, to) in &pos {
                let v = &row[n..n + to - from];
                n += to - from;
                let solo = |p: &Piece| matches!(p.d, D::Gap | D::Line | D::Win(..) | D::Slot) || matches!(p.d, D::Plug(i) if self.plugins.list.get(i).is_some_and(|q| q.bar.box_w > 0.0));
                if c.bar_pill == 1 && !v.is_empty() && !v.iter().any(|p| matches!(p.0.d, D::Gap)) { pill(x, v.iter().map(|p| p.0.w).sum()); }
                if c.bar_pill == 2 {
                    // 连着的任务图标、托盘图标算一块
                    let kind = |p: &Piece| match p.d { D::Task(_) => 1, D::Tray(_) => 2, _ => 0 };
                    let mut k = 0;
                    while k < v.len() {
                        let (p, own, now) = v[k];
                        let mut n = 1;
                        while kind(p) != 0 && k + n < v.len() && kind(v[k + n].0) == kind(p) { n += 1; }
                        let w: f32 = v[k..k + n].iter().map(|p| p.0.w).sum();
                        if !solo(p) { pill(if kind(p) == 0 { now } else { own } + 1.5, w - 3.0); }
                        k += n;
                    }
                }
            }
            // 分两遍：拿着的最后画，压在别的上面
            for last in [false, true] {
                for &(p, _, x) in row.iter().enumerate().filter(|r| (Some(r.0) == held) == last).map(|r| r.1) {
                    let r = R::new(x, y, p.w, bh);
                    if let D::Line = p.d { g.fill(R::new(x + 5.0, y + bh * 0.24, 1.0, bh * 0.52), 0.0, g.line()); continue; }
                    if b.hover.as_ref() == Some(&p.hit) { g.fill(R::new(r.x, y + 3.0, r.w, bh - 6.0), 5.0f32.max(rad - 3.0), g.hover()); }
                    if let Some(k) = b.carry.as_ref().filter(|_| last) { g.lifted(R::new(x + 1.0, y + 2.5, p.w - 2.0, bh - 5.0), if c.bar_pill == 2 { bh / 2.0 - 2.5 } else { 6.0f32.max(rad - 2.5) }, k.lift()); }
                    match &p.d {
                        D::Slot => { slot_right = Some(self.screen.left + ((x + p.w) * s).round() as i32); continue; }
                        D::Gap | D::Line => continue,
                        D::Logo => match &p_logo { Some(b) => { let n = bh.min(22.0) - 2.0; g.image(b, R::new(x + 18.0 - n / 2.0, mid - n / 2.0, n, n), 1.0) } None => logo(g, c.logo, x + 18.0, mid, fg, 1.0) },
                        D::User => {
                            let (name, pic) = crate::user::get();
                            let mut x = x + 7.0;
                            if c.bar_user != 2 {
                                let n = (bh - 10.0).min(24.0);
                                let q = R::new(x, mid - n / 2.0, n, n);
                                match Some(pic).filter(|p| !p.is_empty()).and_then(|p| self.icons.custom(p)) {
                                    Some(b) => g.image_round(&b, q, n / 2.0),
                                    None => { g.fill(q, n / 2.0, g.track()); g.glyph(0xE77B, q, n * 0.56, fg); }
                                }
                                x += n + 7.0;
                            }
                            if c.bar_user != 1 { g.text(name, R::new(x, y, r.x + p.w - 4.0 - x, bh), f, c.bar_bold, Al::L, fg); }
                        }
                        D::Start => {
                            let n = (bh - 16.0).clamp(16.0, 30.0);
                            match &p_apps { Some(b) => g.image(b, R::new(x + (p.w - n) / 2.0, mid - n / 2.0, n, n), 1.0), None => logo(g, c.logo, x + p.w / 2.0, mid, g.accent, n / 15.0) }
                        }
                        D::Clock(a, d) => for (i, s) in [a, d].into_iter().enumerate() { g.text(s, R::new(x, mid - 17.0 + i as f32 * 17.0, p.w - 11.0, 17.0), f - 1.0, false, Al::R, fg); },
                        D::Task(i) => {
                            let it = &self.dock.items[*i];
                            // 按窗口列出时，这里只是启动图标，状态由窗口按钮表示
                            let list = c.listing();
                            let on = !list && it.wins.contains(&self.fg);
                            let q = R::new(x + 1.5, y + 3.0, p.w - 3.0, bh - 6.0);
                            if !list && it.wins.iter().any(|h| self.flash.contains(h)) { g.fill(q, 6.0, rgba(0xFF9F0A, 0.45)); } else if on { g.fill(q, 6.0, g.track()); }
                            let n = (bh - 16.0).clamp(16.0, if list { 22.0 } else { 30.0 });
                            let ir = R::new(x + (p.w - n) / 2.0, mid - n / 2.0 - if bh > 34.0 && !list { 1.0 } else { 0.0 }, n, n);
                            if it.k == K::Group { crate::dock::tile(g, ir.inset(-1.0), &self.minis(it, 64), 1.0); }
                            else { match self.icons.get(&it.icon_key(), if it.icon.is_empty() { &it.target } else { &it.icon }, it.wins.first().copied().unwrap_or(0), 64) {
                                Some(b) => g.image(&b, ir, 1.0),
                                None => g.fill(ir.inset(1.0), n * 0.22, g.track()),
                            } }
                            if list { continue; }
                            let state = it.wins.iter().filter_map(|h| tk.get(h)).find(|t| t.state != 0);
                            if let Some(t) = state { gauge(g, q, t, apart.then_some(&mut runs)); }
                            else if !it.wins.is_empty() { mark(g, &c, if c.dot_style == 0 { 2 } else { c.dot_style }, (x + p.w / 2.0, y + bh - 3.4), p.w - 14.0, on, false, true, it.wins.len()); }
                        }
                        D::Win(i, hw) => {
                            let it = self.dock.items[*i].of(*hw);
                            let on = *hw == self.fg;
                            let q = R::new(x + 1.5, y + 3.0, p.w - 3.0, bh - 6.0);
                            g.fill(q, 6.0, if self.flash.contains(hw) { rgba(0xFF9F0A, 0.45) } else if on { g.track() } else { g.card() });
                            let n = (bh - 16.0).clamp(14.0, 20.0);
                            let wide = p.w > n + 40.0;
                            let ir = R::new(if wide { x + 9.0 } else { x + (p.w - n) / 2.0 }, mid - n / 2.0, n, n);
                            match self.icons.get(&it.icon_key(), if it.icon.is_empty() { &it.target } else { &it.icon }, *hw, 64) {
                                Some(b) => g.image(&b, ir, 1.0),
                                None => g.fill(ir.inset(1.0), n * 0.22, g.track()),
                            }
                            if wide { g.text(self.wins.iter().find(|w| w.hwnd == *hw).map(|w| w.title.as_str()).unwrap_or(&it.name), R::new(ir.x + n + 7.0, y, p.w - n - 25.0, bh), f - 0.5, false, Al::L, fg); }
                            if let Some(t) = tk.get(hw).filter(|t| t.state != 0) { gauge(g, q, t, apart.then_some(&mut runs)); }
                            else if on { mark(g, &c, if c.dot_style == 0 { 3 } else { c.dot_style }, (x + p.w / 2.0, y + bh - 3.4), p.w - 14.0, true, false, true, 1); }
                        }
                        D::Ime => {
                            let n = c.bar_icon + 1.0;
                            if let Some(b) = self.ime_icon() { g.image(&b, R::new(x + 8.0, mid - n / 2.0, n, n), 1.0); }
                            g.text(&st.ime, R::new(x + 8.0 + n + 5.0, y, p.w - n - 21.0, bh), f, c.bar_bold, Al::C, fg);
                        }
                        D::Text(s, bold, Al::C) => if p.hit == Hit::Ime && c.mac_icons { crate::mac_icons::ime_badge(g, s, r, f - 1.5, fg) } else { g.text(s, r, f, *bold, Al::C, fg) },
                        D::Text(s, bold, _) => g.text(s, R::new(x + 10.0, y, p.w - 19.0, bh), f, *bold, Al::L, fg),
                        D::More => {
                            if drag.is_some_and(|d| d.drop == TrayDrop::Collapse || d.over_more) {
                                let q = R::new(r.x + 1.0, y + 3.0, r.w - 2.0, bh - 6.0);
                                g.fill(q, 6.0, C { a: 0.22, ..g.accent });
                                g.stroke(q.inset(0.5), 6.0, g.accent, 1.2);
                            }
                            if let Some(bm) = &p_more {
                                let n = (c.bar_icon - 1.0).max(12.0);
                                g.image(bm, R::new(x + (p.w - n) / 2.0, mid - n / 2.0, n, n), 1.0);
                            } else if c.mac_icons {
                                crate::mac_icons::more(g, r, fg);
                            } else {
                                g.glyph(0xE70D, r, 10.0, fg);
                            }
                        }
                        D::Desks => for i in 0..st.desks.0.min(9) {
                            let on = i == st.desks.1;
                            g.circle(x + 11.5 + i as f32 * 11.0, mid, if on { 3.6 } else { 2.6 }, if on { fg } else { g.fg2() });
                        },
                        D::Tray(i) => {
                            let ic = &mut tray[*i];
                            let n = if c.tray_mono { c.bar_icon + 2.0 } else { c.bar_icon + 1.0 };
                            let op = if drag.is_some_and(|d| (d.hwnd, d.uid) == (ic.hwnd, ic.uid)) { 0.35 } else { 1.0 };
                            let ir = R::new(x + (p.w - n) / 2.0, mid - n / 2.0, n, n);
                            let mono = if c.tray_mono { b.tray_mono.borrow().get(&(ic.rev, fg_key)).and_then(|o| o.clone()) } else { None };
                            if let Some(bm) = mono.or_else(|| self.tray_pic(ic)) { g.image(&bm, ir, op); }
                            let (l, t) = (self.screen.left, b.surf.y);
                            ic.rect = RECT { left: l + (x * s) as i32, top: t + (c.bar_gap * s) as i32, right: l + ((x + p.w) * s) as i32, bottom: t + ((c.bar_gap + bh) * s) as i32 };
                        }
                        D::Plug(i) => {
                            let l = &plugins[*i].bar;
                            if l.box_w > 0.0 {
                                let box_r = R::new(x + 2.0, y + 4.0, p.w - 4.0, bh - 8.0);
                                let rad_b = (box_r.h / 2.0).min(10.0);
                                g.fill(box_r, rad_b, g.card());
                                g.stroke(box_r.inset(0.4), (rad_b - 0.4).max(0.0), g.line(), 0.9);
                                if b.hover.as_ref() == Some(&p.hit) { g.fill(box_r, rad_b, g.hover()); }
                                let col = l.color.map(|k| rgba(k, 1.0)).unwrap_or_else(|| g.fg2());
                                let mut tx = box_r.x + 10.0;
                                if l.icon != 0 { g.glyph(l.icon, R::new(tx, box_r.y, c.bar_icon, box_r.h), (c.bar_icon - 1.5).max(10.0), col); tx += c.bar_icon + 6.0; }
                                g.text(&l.text, R::new(tx, box_r.y, (box_r.x + box_r.w - 10.0 - tx).max(0.0), box_r.h), (f - 0.5).max(10.0), false, Al::L, col);
                                continue;
                            }
                            let col = l.color.map(|k| rgba(k, 1.0)).unwrap_or(fg);
                            let icon_only = l.text.is_empty() && !(plugins[*i].anim && !away);
                            let mut x = if icon_only { x + (p.w - c.bar_icon) / 2.0 } else { x + 7.0 };
                            if !l.mac_icon.is_empty() {
                                if !crate::mac_icons::draw_named(g, &l.mac_icon, R::new(x, mid - c.bar_icon / 2.0, c.bar_icon, c.bar_icon), col) && l.icon != 0 {
                                    g.glyph(l.icon, R::new(x, y, c.bar_icon, bh), c.bar_icon - 1.0, col);
                                }
                                x += c.bar_icon + 5.0;
                            } else if l.icon != 0 {
                                g.glyph(l.icon, R::new(x, y, c.bar_icon, bh), c.bar_icon - 1.0, col);
                                x += c.bar_icon + 5.0;
                            }
                            let tw = r.x + p.w - 6.0 - x - if plugins[*i].anim && !away { 24.0 } else { 0.0 };
                            if let Some((a, b)) = plugins[*i].rows(&l.text) {
                                let s = small(f, bh);
                                let h = s + 2.5;
                                g.text(a, R::new(x, mid - h, tw, h), s, false, Al::L, col);
                                g.text(b, R::new(x, mid, tw, h), s, false, Al::L, col);
                            } else { g.text(&l.text, R::new(x, y, tw, bh), f, false, Al::L, col); }
                            if plugins[*i].anim && !away && eq.is_none() { eq = Some(R::new(r.x + p.w - 26.0, c.bar_gap, 20.0, bh)); }
                        }
                        D::Bell(n) => {
                            let ir = R::new(x + (p.w - c.bar_icon) / 2.0, mid - c.bar_icon / 2.0, c.bar_icon, c.bar_icon);
                            match &p_bell {
                                Some(b) => g.image(b, ir, if c.dnd { 0.45 } else { 1.0 }),
                                None if c.mac_icons => crate::mac_icons::bell(g, ir, c.dnd, fg),
                                None => g.glyph(if c.dnd { 0xE7ED } else { 0xEA8F }, r, c.bar_icon, fg),
                            }
                            if *n > 0 && !c.dnd { g.circle(x + p.w / 2.0 + c.bar_icon * 0.32, mid - c.bar_icon * 0.30, 3.2, rgba(0xFF3B30, 1.0)); }
                        }
                        D::Status => {
                            let mut k = x + 3.0;
                            if let Some((p, ac)) = st.battery.filter(|_| c.st_battery) {
                                if c.st_percent {
                                    let t = format!("{p}%");
                                    let pf = if c.mac_icons { (f - 1.8).max(10.5) } else { f - 1.0 };
                                    let w = g.width(&t, pf, false);
                                    let pad = if c.mac_icons { 3.0 } else { 4.0 };
                                    g.text(&t, R::new(k + pad, y, w + 1.0, bh), pf, false, Al::L, fg);
                                    k += w + if c.mac_icons { 3.5 } else { 6.0 };
                                }
                                if c.mac_icons {
                                    crate::mac_icons::battery(g, k + 3.0, mid, p, ac);
                                    k += 34.0;
                                } else {
                                    battery(g, k + 6.0, mid, p, ac);
                                    k += 40.0;
                                }
                            }
                            let slot_w = c.bar_icon + 11.0;
                            if c.st_net {
                                let ir = R::new(k + 5.5, mid - c.bar_icon / 2.0, c.bar_icon, c.bar_icon);
                                match &p_net {
                                    Some(b) => g.image(b, ir, 1.0),
                                    None if c.mac_icons => crate::mac_icons::wifi(g, ir, st.net, fg),
                                    None => g.glyph(wifi_glyph(st.net), R::new(k, y, slot_w, bh), c.bar_icon, fg),
                                }
                                k += slot_w;
                            }
                            if show_vol {
                                let ir = R::new(k + 5.5, mid - c.bar_icon / 2.0, c.bar_icon, c.bar_icon);
                                match &p_vol {
                                    Some(b) => g.image(b, ir, 1.0),
                                    None if c.mac_icons => crate::mac_icons::volume(g, ir, st.vol, fg),
                                    None => g.glyph(vol_glyph(st.vol), R::new(k, y, slot_w, bh), c.bar_icon, fg),
                                }
                                k += slot_w;
                            }
                            if c.st_control && !split_ctl {
                                let ir = R::new(k + 5.5, mid - c.bar_icon / 2.0, c.bar_icon, c.bar_icon);
                                match &p_ctrl {
                                    Some(b) => g.image(b, ir, 1.0),
                                    None if c.mac_icons => crate::mac_icons::control(g, ir, fg),
                                    None => g.glyph(0xE9E9, R::new(k, y, slot_w, bh), c.bar_icon, fg),
                                }
                            }
                        }
                        D::Control => {
                            let ir = R::new(x + (p.w - c.bar_icon) / 2.0, mid - c.bar_icon / 2.0, c.bar_icon, c.bar_icon);
                            match &p_ctrl {
                                Some(b) => g.image(b, ir, 1.0),
                                None if c.mac_icons => crate::mac_icons::control(g, ir, fg),
                                None => g.glyph(0xE9E9, r, c.bar_icon, fg),
                            }
                        }
                    }
                }
            }
            if let Some(d) = drag {
                if let TrayDrop::Bar(idx, lx) = d.drop {
                    if d.from == TrayFrom::Pop || drag_bar_idx != Some(idx) {
                        g.fill(R::new(lx - 1.5, y + 4.0, 3.0, bh - 8.0), 1.5, g.accent);
                    }
                }
            }
        });
        g.ink.set(0);
        if !away {
            tray::set_rects(&tray);
            // 收起来的图标，应用问位置时答这个按钮
            let (l, t) = (self.screen.left, self.bar.surf.y);
            *tray::MORE.lock().unwrap() = hits.iter().find(|h| h.1 == Hit::More).map(|(r, _)| RECT { left: l + (r.x * s) as i32, top: t + (r.y * s) as i32, right: l + ((r.x + r.w) * s) as i32, bottom: t + ((r.y + r.h) * s) as i32 });
            *tray::BAR.lock().unwrap() = Some((RECT { left: self.screen.left, top, right: self.screen.right, bottom: top + (h * s).round() as i32 }, if c.low() { 3 } else { 1 }));
            let has_slots = c.tray_host && self.plugins.has_slots();
            let bar_rc = RECT {
                left: self.screen.left + (plate.x * s).round() as i32,
                top: self.bar.surf.y + (plate.y * s).round() as i32,
                right: self.screen.left + ((plate.x + plate.w) * s).round() as i32,
                bottom: self.bar.surf.y + ((plate.y + plate.h) * s).round() as i32,
            };
            let host = match (slot_right, has_slots) {
                (Some(sr), true) => tray::SlotHost { bar: bar_rc, slot_right: sr, scale: s, visible: true },
                _ => tray::SlotHost { visible: false, ..Default::default() },
            };
            tray::set_slot_host(Some(host));
            if host.visible { tray::raise_bar(self.bar.surf.hwnd); }
        }
        // 完全收起时 surf 不可见。首次绘制的 show(true) 会提顶，随后再恢复插件和各屏弹层。
        if appearing && self.bar.surf.shown.get() { self.raise_view_chrome(&self.bar.surf); }
        self.bar.hits = hits;
        if self.bar.carry.as_ref().is_some_and(|c| c.drawn()) { self.bar.carry = None; }
        if !away && was != (self.bar.plate, self.bar.ink) && self.island.is_some() { self.island_draw(); }
        // 动画层跟着内容移动；出现或消失时才需要重新安排
        let from = (self.bar.surf.x, self.bar.surf.y);
        self.bar.sweep.set(runs, from, self.scale);
        if !away && self.bar.eq != eq { self.bar.eq = eq; self.anim(); }
    }

    pub fn bar_hit(&self, x: i32, y: i32) -> Option<Hit> {
        let (x, y) = self.bar.surf.to_logical(x, y);
        self.bar.hits.iter().find(|h| h.0.has(x, y)).map(|h| h.1.clone())
    }

    /// 任务按钮对应的 Dock 条目
    pub fn bar_item(&self, h: &Hit) -> Option<usize> {
        match h { Hit::Task(k) => self.dock.items.iter().position(|i| i.key == *k), Hit::Win(w) => self.dock.items.iter().position(|i| i.wins.contains(w)), _ => None }
    }
    /// 条目在栏上的位置：鼠标正指着它的某个窗口按钮时用那个按钮
    pub fn task_rect(&self, i: usize) -> R {
        if let Some(h) = self.bar.hover.as_ref().filter(|h| self.bar_item(h) == Some(i)) { return self.bar.rect(h); }
        self.bar.rect(&Hit::Task(self.dock.items[i].key.clone()))
    }

    pub fn bar_down(&mut self, b: u8, x: i32, y: i32, dbl: bool) {
        let hit = self.bar_hit(x, y);
        if b == 0 && !dbl && self.cfg.tray_drag && !self.away() {
            if let Some(Hit::Tray(hw, u)) = hit {
                if !matches!(self.pop, Some(Popup { kind: Kind::Tray, .. })) { self.close_pop(); }
                self.tray_drag_start(hw, u, TrayFrom::Bar, self.bar.surf.hwnd, self.bar.surf.x + x, self.bar.surf.y + y);
                return;
            }
        }
        // 插件只有左键能拖，右键照旧按下就出菜单
        if let Some(h @ (Hit::Task(_) | Hit::Win(_) | Hit::Tray(..) | Hit::Plug(_))) = hit.filter(|h| b == 0 || !matches!(h, Hit::Plug(_))) {
            if matches!(h, Hit::Task(_) | Hit::Win(_)) {
                if self.pop.is_some() { self.take_front(); }
                self.untimer(crate::app::T_HOVER);
                self.dock.armed = false;
                self.dock.hover_mute = self.bar_item(&h).map(|i| (self.dock.items[i].key.clone(), crate::dock::cursor_pt()));
            }
            self.bar.hold = Some(Hold { hit: h.clone(), b, x: self.bar.surf.to_logical(x, y).0, on: false });
            unsafe { SetCapture(self.bar.surf.hwnd); }
            if let Hit::Tray(hw, u) = h {
                self.close_pop();
                self.tray_send(hw, u, b, if dbl { tray::Phase::Dbl } else { tray::Phase::Down });
            }
            return;
        }
        self.bar_click(if dbl { 3 } else { b }, x, y);
    }
    pub fn bar_up(&mut self, b: u8, x: i32, y: i32) {
        let Some(d) = self.bar.hold.take() else { return };
        if !self.bar.cursor_over() { self.bar.mouse = false; }
        self.bar.dirty = true;
        unsafe { let _ = ReleaseCapture(); }
        if d.on {
            if let Some(c) = &mut self.bar.carry { c.release(); }
            if matches!(d.hit, Hit::Task(_)) { self.save_pins(); self.cfg.save(); self.sync_dock(); }
            if matches!(d.hit, Hit::Plug(_)) { self.cfg.save(); self.home(|a| a.draw_prefs()); }
            self.bar.hover = self.bar_hit(x, y);
            return self.draw_bar();
        }
        // 移到别处再松开：取消
        if d.b != b || self.bar_hit(x, y).as_ref() != Some(&d.hit) { return; }
        if let Hit::Tray(hw, u) = d.hit { self.tray_send(hw, u, b, tray::Phase::Up); } else { self.bar_click(b, x, y); }
    }
    /// 拖到一半鼠标被抢走（弹出了系统对话框、锁屏）：就地放下，不会一直粘在鼠标上
    pub fn bar_lost(&mut self) { if self.bar.hold.as_ref().is_some_and(|d| d.on) { self.bar_up(0, -1, -1); } }
    /// 按住任务按钮或插件拖动：越过哪个就排到哪里。返回是否正在按住
    pub fn bar_drag(&mut self, x: i32, y: i32) -> bool {
        let lx = self.bar.surf.to_logical(x, y).0;
        // 单独放的插件在设置里换位置，这里只能点
        let fixed = matches!(self.bar.hold.as_ref().map(|d| &d.hit), Some(Hit::Plug(i)) if self.plugins.list.get(*i).is_some_and(|p| self.stands(p)));
        let Some(d) = &mut self.bar.hold else { return false };
        if fixed || d.b != 0 || matches!(d.hit, Hit::Tray(..)) { return true; }
        if !d.on {
            if (lx - d.x).abs() <= 8.0 { return true; }
            d.on = true;
            let hit = d.hit.clone();
            self.untimer(crate::app::T_HOVER);
            self.close_pop();
            self.bar.carry = Some(Carry::new(&name(&hit), (lx, 0.0)));
            self.bar.hover = Some(hit);
            // 先按原来的先后画一次，记下各自从哪里出发
            self.draw_bar();
        }
        let alone: Vec<usize> = (0..self.plugins.list.len()).filter(|i| self.stands(&self.plugins.list[*i])).collect();
        let (Some(hit), Some(c)) = (self.bar.hold.as_ref().map(|d| d.hit.clone()), &mut self.bar.carry) else { return true };
        c.nudge((lx, 0.0));
        // 只在同类之间排
        let (rs, hs): (Vec<R>, Vec<Hit>) = self.bar.hits.iter().filter(|h| std::mem::discriminant(&h.1) == std::mem::discriminant(&hit) && !matches!(h.1, Hit::Plug(i) if alone.contains(&i))).cloned().unzip();
        let Some(from) = hs.iter().position(|h| *h == hit) else { return true };
        let to = slot(&rs, from, c.want(rs[from]).0);
        if to == from { return true; }
        match (&hit, &hs[to]) {
            (a @ Hit::Task(_), b @ Hit::Task(_)) => if let (Some(i), Some(j)) = (self.bar_item(a), self.bar_item(b)) {
                self.shift_item(i, j);
                // 固定的和没固定的不能混排，这时没有换成
                if self.bar_item(a) != Some(i) { self.dock.dirty = true; self.draw_bar(); }
            },
            (Hit::Win(a), Hit::Win(b)) => {
                let at = |h: &isize| self.win_order.iter().position(|x| x == h);
                if let (Some(i), Some(j)) = (at(a), at(b)) { let h = self.win_order.remove(i); self.win_order.insert(j, h); self.draw_bars(); }
            }
            (Hit::Plug(a), Hit::Plug(b)) => {
                // 拖动途中插件可能被重新载入，序号不一定还有效
                let id = |k: &usize| self.plugins.list.get(*k).map(|p| p.id.clone());
                if let (Some(a), Some(b)) = (id(a), id(b)) { self.plug_move(&a, &b); self.draw_bars(); }
            }
            _ => {}
        }
        true
    }
    /// 把启用的插件排到同一处的另一个插件那里；拖动时连续调用，松手后才保存
    pub fn plug_move(&mut self, id: &str, to: &str) { self.cfg.plug_move(id, to, &self.plugins.row(id)); }

    /// btn：0 左 1 右 2 中 3 双击
    pub fn bar_click(&mut self, btn: u8, x: i32, y: i32) {
        let Some(h) = self.bar_hit(x, y) else {
            self.close_pop();
            if btn == 3 {
                match self.cfg.bar_dbl {
                    1 => { let f = self.front(); if f != 0 { tasks::zoom(f); } }
                    2 => { let w = (self.screen.right - self.screen.left) as f32 / self.scale; self.open(Kind::Apps, At::Mid(w / 2.0)); }
                    3 => tasks::system(":desktop"),
                    _ => {}
                }
                return;
            }
            // 空白处右键：顶栏菜单
            if btn == 1 { let p = self.bar.surf.to_logical(x, y).0; let m = self.bar_self_menu(); self.open(Kind::Menu(m), At::Below(p)); }
            return;
        };
        let r = self.bar.rect(&h);
        if let Hit::Task(_) | Hit::Win(_) = &h {
            let Some(i) = self.bar_item(&h) else { return };
            self.untimer(crate::app::T_HOVER);
            self.dock.armed = false;
            self.dock.hover_mute = Some((self.dock.items[i].key.clone(), crate::dock::cursor_pt()));
            if let (Hit::Win(w), 0 | 3) = (&h, btn) {
                let w = *w;
                self.step_out();
                self.close_pop();
                if w == self.fg && !unsafe { IsIconic(tasks::hw(w)) }.as_bool() { if self.cfg.click_min { self.win_min(w); } } else { self.win_show(w); }
                return;
            }
            if let (Hit::Win(w), 2, 1) = (&h, btn, self.cfg.middle) { return self.win_close(*w); }
            return match btn { 1 => { let m = match &h { Hit::Win(w) => self.item_menu(self.dock.items[i].of(*w)), _ => self.dock_menu(i) }; self.open(Kind::Menu(m), At::Mid(r.x + r.w / 2.0)) } 2 => self.dock_middle(i), _ => self.dock_click(i) };
        }
        if btn == 1 && h == Hit::Start { let m = self.system_menu(); return self.toggle(Kind::Menu(m), At::Below(r.x)); }
        if btn == 1 && h == Hit::Clock { return self.open_notes(); }
        if btn == 1 && h == Hit::More {
            let mut m = vec![mi(t!("bar.tray.drag"), Act::Toggle("tray_drag")).check(self.cfg.tray_drag)];
            if !self.cfg.trays.is_empty() || !self.cfg.tray_order.is_empty() { m.push(mi(t!("bar.tray.reset"), Act::TrayAuto)); }
            m.push(mi(t!("bar.tray.settings"), Act::Goto(crate::settings::TRAY)));
            return self.toggle(Kind::Menu(m), At::BelowRight(r.x + r.w + 60.0));
        }
        if btn == 1 && matches!(h, Hit::Status | Hit::Control) {
            let f = |t: &str, k: &'static str, on: bool| mi(t, Act::Toggle(k)).check(on);
            let c = &self.cfg;
            let m = vec![f(t!("bar.show.battery"), "st_battery", c.st_battery), f(t!("bar.show.percent"), "st_percent", c.st_percent), f(t!("bar.show.net"), "st_net", c.st_net), f(t!("bar.show.volume"), "st_volume", c.st_volume), f(t!("bar.show.hide_mute"), "hide_mute", c.hide_mute), mi(t!("bar.show.control"), Act::Goto(crate::settings::CONTROL)), mi(t!("menu.settings"), Act::Settings)];
            return self.toggle(Kind::Menu(m), At::Below(r.x));
        }
        match h {
            Hit::Start => { let at = self.start_at(); self.toggle(Kind::Apps, at) }
            Hit::Logo => self.toggle(Kind::Menu(self.system_menu()), At::Below(r.x)),
            Hit::User => self.toggle(Kind::Menu(self.user_menu()), At::Below(r.x)),
            Hit::App => self.toggle(Kind::Menu(self.app_menu()), At::Below(r.x)),
            Hit::File => self.toggle(Kind::Menu(self.file_menu()), At::Below(r.x)),
            Hit::Edit => self.toggle(Kind::Menu(edit_menu()), At::Below(r.x)),
            Hit::View => self.toggle(Kind::Menu(self.view_menu()), At::Below(r.x)),
            Hit::Window => self.toggle(Kind::Menu(self.window_menu()), At::Below(r.x)),
            Hit::Help => self.toggle(Kind::Menu(self.help_menu()), At::Below(r.x)),
            Hit::AppMenu(i) => { let m = crate::appmenu::items(self, self.active().map(|a| a.exe.as_str()), i); self.toggle(Kind::Menu(m), At::Below(r.x)) }
            Hit::Native(i) => { let m = self.native_popup(i); self.toggle(Kind::Menu(m), At::Below(r.x)) }
            Hit::More => self.toggle(Kind::Tray, At::BelowRight(r.x + r.w + 60.0)),
            Hit::Ime => { self.close_pop(); tasks::keys(&[VK_LWIN, VK_SPACE]); }
            Hit::Desk => { self.close_pop(); tasks::keys(&[VK_LWIN, VK_TAB]); }
            Hit::Status | Hit::Control => self.open_control(At::BelowRight(r.x + r.w)),
            Hit::Clock => self.toggle(Kind::Clock, At::BelowRight(r.x + r.w)),
            Hit::Bell => self.open_notes(),
            Hit::Plug(i) if btn != 1 && self.plugins.list.get(i).is_some_and(|p| !p.click.is_empty()) => {
                let click = self.plugins.list[i].click.clone();
                let s = self.scale;
                let sr = RECT {
                    left: self.screen.left + (r.x * s) as i32,
                    top: self.bar.surf.y,
                    right: self.screen.left + ((r.x + r.w) * s) as i32,
                    bottom: self.bar.surf.y + self.bar.surf.h,
                };
                if !self.trigger_custom_action(&click, Some(sr)) {
                    self.close_pop();
                    tasks::launch(click.strip_prefix("open:").unwrap_or(&click).trim(), "");
                }
            }
            Hit::Plug(i) if btn != 1 && self.plugins.list.get(i).is_some_and(|p| p.panel == "monitor") => self.open_monitor(At::BelowRight(r.x + r.w)),
            Hit::Plug(i) if btn != 1 && self.plugins.list.get(i).is_some_and(|p| p.panel == "custom") => {
                let (id, at) = (self.plugins.list[i].id.clone(), if self.plugins.list[i].panel_float { At::Spot } else { At::Mid(r.x + r.w / 2.0) });
                self.open_panel(&id, at)
            }
            // 新写法里点一下可以直接做事；以前的插件照旧出菜单
            Hit::Plug(i) if btn != 1 && self.plugins.list.get(i).is_some_and(|p| (!p.js.is_empty() || !p.replaces.is_empty()) && !(p.bar.act.is_empty() && p.bar.open.is_empty())) => {
                let p = &self.plugins.list[i];
                let (id, l) = (p.id.clone(), p.bar.clone());
                self.close_pop();
                if l.act.is_empty() { self.command(&l.open, &l.args) } else { self.plugins.act(self.ctl, &id, &l.act, "") }
            }
            Hit::Plug(i) => { let m = self.plugin_menu(i); self.toggle(Kind::Menu(m), At::Below(r.x)) }
            Hit::Tray(..) | Hit::Gap | Hit::Task(_) | Hit::Win(_) => {}
        }
    }

    /// 从开始按钮打开应用面板的位置：按钮靠左时贴着它，否则在屏幕中间
    pub fn start_at(&self) -> At {
        let w = (self.screen.right - self.screen.left) as f32 / self.scale;
        let r = self.bar.rect(&Hit::Start);
        if r.w <= 0.0 { return At::Mid(w / 2.0); }
        if r.x < w * 0.22 { At::Below(r.x.max(8.0)) } else { At::Mid(w / 2.0) }
    }

    /// 从托盘面板里点：鼠标已经松开，按下和松开一起补上
    pub fn tray_click(&mut self, hw: isize, uid: u32, btn: u8) {
        self.tray_send(hw, uid, btn, tray::Phase::Down);
        self.tray_send(hw, uid, btn, tray::Phase::Up);
    }
    /// 鼠标在顶栏上移动或离开（None）：把悬停转告托盘应用
    pub fn tray_hover(&mut self, h: Option<&Hit>) {
        let now = match h { Some(Hit::Tray(a, b)) => Some((*a, *b)), _ => None };
        let was = std::mem::replace(&mut self.bar.on_tray, now);
        if now.is_none() && was.is_none() { return; }
        if now != was {
            self.untimer(crate::app::T_TIP);
            if let Some(k) = was { self.tray_tell(k, tray::Hover::Leave); }
            if now.is_some() { self.timer(crate::app::T_TIP, 400); }
        }
        if let Some(k) = now { self.tray_tell(k, tray::Hover::Move); }
    }
    pub fn tray_tell(&self, k: (isize, u32), what: tray::Hover) {
        let i = tray::ICONS.lock().unwrap().iter().find(|i| (i.hwnd, i.uid) == k).cloned();
        let mut p = POINT::default();
        unsafe { let _ = GetCursorPos(&mut p); }
        if let Some(i) = i { tray::hover(&i, what, p.x, p.y); }
    }
    fn tray_send(&mut self, hw: isize, uid: u32, btn: u8, ph: tray::Phase) {
        if btn == 1 { self.tray_at = Some(std::time::Instant::now()); crate::fx::hush(); }
        let i = tray::ICONS.lock().unwrap().iter().find(|i| i.hwnd == hw && i.uid == uid).cloned();
        let mut p = POINT::default();
        unsafe { let _ = GetCursorPos(&mut p); }
        let Some(i) = i else { return };
        if i.cbmsg != 0 && btn == 0 && !matches!(ph, tray::Phase::Up) && self.genie_ok() && !crate::fx::prep_hwnd(hw) {
            if let Some(w) = crate::fx::visible_main(hw) {
                let now = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() };
                if !self.no_fx.contains(&w) && crate::fx::allow_tray_press(w, now) {
                    let was_fg = w == self.fg || unsafe { GetForegroundWindow() } == tasks::hw(w);
                    let s = self.spot_out(w);
                    let _ = crate::fx::send(crate::fx::Cmd::TrayHide(w, s, was_fg));
                }
            }
        }
        // 点托盘图标时，系统任务栏自己会成为前台窗口，随后主人点哪里前台都会变。不少应用的菜单（ToDesk 这类自绘、
        // 不抢前台的弹窗）就靠「前台变了」来收起。顶栏点了不激活，前台还是原来那个应用，主人再点它时前台没变，菜单就一直挂着。
        // 所以和任务栏一样先成为前台；面板里点的不用，面板本来就是前台
        if !matches!(ph, tray::Phase::Up) && !cfg!(feature = "shot") {
            unsafe {
                if crate::taskbar::pid_of(GetForegroundWindow()) != std::process::id() { let _ = SetForegroundWindow(self.ctl); }
            }
        }
        // 不知道点击发给谁：应用只在第一次登记时说明，我们启动得比它晚、请它重新登记又不理会，就无从得知。
        // 左键改成直接打开它：有窗口就切过去，没有就再启动一次（这类常驻程序再启动多半是把自己的窗口叫出来）
        if i.cbmsg == 0 {
            if !matches!(ph, tray::Phase::Up) { return; }
            if i.exe.to_lowercase().ends_with("\\securityhealthsystray.exe") {
                if btn < 2 { tasks::launch("windowsdefender:", ""); }
            } else if btn == 0 && !i.exe.is_empty() {
                match self.wins.iter().find(|w| w.exe.eq_ignore_ascii_case(&i.exe)).map(|w| w.hwnd) {
                    Some(h) => self.win_show(h),
                    None if i.aumid.contains('!') => tasks::launch(&format!("shell:AppsFolder\\{}", i.aumid), ""),
                    // 有的托盘程序只管图标，界面是另一个程序，再启动它没有用，还可能被它的自我保护拒绝（火绒就是）
                    None => tasks::open_tray_app(i.exe.clone()),
                }
            }
            return;
        }
        tray::click(&i, btn, ph, p.x, p.y);
    }

    pub fn tray_drag_start(&mut self, hwnd: isize, uid: u32, from: TrayFrom, cap: HWND, sx: i32, sy: i32) {
        let ic = tray::snap(|_| true);
        let Some(icon) = ic.iter().find(|i| (i.hwnd, i.uid) == (hwnd, uid)) else { return };
        self.tray_drag = Some(TrayDrag {
            hwnd, uid, pic: self.tray_pic(icon), from, cap, start: (sx, sy),
            on: false, drop: TrayDrop::None, ghost: None, badge: 255, opened: false, over_more: false,
        });
        unsafe { SetCapture(cap); }
    }

    fn tray_drag_screen(&self, h: isize, x: i32, y: i32) -> Option<(i32, i32)> {
        if h == self.bar.surf.hwnd.0 as isize { Some((self.bar.surf.x + x, self.bar.surf.y + y)) }
        else { self.pop.as_ref().filter(|p| p.surf.hwnd.0 as isize == h).map(|p| (p.surf.x + x, p.surf.y + y)) }
    }

    fn tray_drop_at(&self, d: &TrayDrag, sx: i32, sy: i32) -> (TrayDrop, bool) {
        let s = self.scale;
        if let Some(p) = self.pop.as_ref().filter(|p| matches!(p.kind, Kind::Tray) && p.tab == 0) {
            let (px, py) = ((sx - p.surf.x) as f32 / s, (sy - p.surf.y) as f32 / s);
            let (pw, ph) = (p.surf.w as f32 / s - 2.0 * M, p.surf.h as f32 / s - 2.0 * M);
            let ic = tray::snap(|_| true);
            let (_, rest) = self.cfg.tray_view(&ic);
            let peers = rest.iter().filter(|&&i| (ic[i].hwnd, ic[i].uid) != (d.hwnd, d.uid)).count();
            if let Some(idx) = tray_drop_pop(px, py, pw, ph, peers, d.from == TrayFrom::Bar) {
                return (TrayDrop::Pop(idx), false);
            }
        }
        let (bx, by) = ((sx - self.bar.surf.x) as f32 / s, (sy - self.bar.surf.y) as f32 / s);
        let (bh, low) = (self.cfg.bar_total(), self.cfg.low());
        let more = self.bar.hits.iter().find(|h| h.1 == Hit::More).map(|h| h.0);
        let trays: Vec<(R, isize, u32)> = self.bar.hits.iter().filter_map(|(r, h)| match *h { Hit::Tray(hw, u) => Some((*r, hw, u)), _ => None }).collect();
        let in_y = if low { by >= -18.0 && by <= bh + 10.0 } else { by >= -10.0 && by <= bh + 18.0 };
        let over_more = in_y && d.from == TrayFrom::Bar && more.is_some_and(|m| bx >= m.x - 6.0 && bx <= m.x + m.w + 4.0);
        (tray_drop_bar(bx, by, bh, low, d.from, (d.hwnd, d.uid), more, &trays), over_more)
    }

    fn tray_drag_ghost(&mut self, sx: i32, sy: i32) {
        let s = self.scale;
        let (gw, gh) = ((104.0 * s).round() as i32, (62.0 * s).round() as i32);
        let (gx, gy) = (sx - (52.0 * s).round() as i32, sy - (20.0 * s).round() as i32);
        let Some(d) = &mut self.tray_drag else { return };
        let badge: u8 = match (d.from, d.drop) {
            (TrayFrom::Bar, TrayDrop::Collapse | TrayDrop::Pop(_)) => 2,
            (TrayFrom::Pop, TrayDrop::Bar(..)) => 3,
            (_, TrayDrop::Bar(..) | TrayDrop::Pop(_)) => 1,
            _ => 0,
        };
        if d.ghost.is_none() {
            d.ghost = Surface::bare(SURF_CLASS, false, s).ok().inspect(|surf| surf.pass());
        }
        let Some(ghost) = d.ghost.as_mut() else { return };
        if d.badge == badge && ghost.shown.get() {
            ghost.shift(gx, gy);
            return;
        }
        d.badge = badge;
        let pic = d.pic.clone();
        let ic_size = (self.cfg.bar_icon + 3.0).clamp(16.0, 22.0);
        ghost.place(gx, gy, gw, gh);
        ghost.draw(&self.g, |g| {
            let tile = R::new(36.0, 4.0, 32.0, 32.0);
            let bg = if g.dark { rgba(0x323235, 0.94) } else { rgba(0xFAFAFC, 0.96) };
            let bd = if badge > 0 { g.accent } else if g.dark { rgba(0xFFFFFF, 0.24) } else { rgba(0, 0.14) };
            g.fill(tile, 9.0, bg);
            g.stroke(tile.inset(0.6), 9.0, bd, if badge > 0 { 1.5 } else { 0.9 });
            if let Some(bm) = &pic {
                g.image(bm, R::new(52.0 - ic_size / 2.0, 20.0 - ic_size / 2.0, ic_size, ic_size), 1.0);
            }
            let tag = match badge { 2 => Some(t!("bar.tray.stow")), 3 => Some(t!("bar.tray.keep")), _ => None };
            if let Some(t) = tag {
                let tw = g.width(t, 10.5, false) + 14.0;
                let pill = R::new(52.0 - tw / 2.0, 40.0, tw, 18.0);
                g.fill(pill, 9.0, g.accent);
                g.text(t, pill, 10.5, false, Al::C, rgba(0xFFFFFF, 1.0));
            }
        });
        ghost.raise();
    }

    pub fn tray_drag_move(&mut self, h: isize, x: i32, y: i32) -> bool {
        if self.tray_drag.as_ref().is_none_or(|d| d.cap.0 as isize != h) { return false; }
        let Some((sx, sy)) = self.tray_drag_screen(h, x, y) else { return true };
        let mut started = false;
        if let Some(d) = &mut self.tray_drag {
            if !d.on {
                if ((sx - d.start.0).abs() + (sy - d.start.1).abs()) as f32 <= 7.0 * self.scale { return true; }
                d.on = true;
                started = true;
            }
        }
        if started {
            self.bar.hover = None;
            self.tray_hover(None);
            self.untimer(crate::app::T_TIP);
            self.untimer(crate::app::T_HOVER);
        }
        let (drop, over_more) = {
            let d = self.tray_drag.as_ref().unwrap();
            self.tray_drop_at(d, sx, sy)
        };
        let (changed, was_more) = {
            let d = self.tray_drag.as_mut().unwrap();
            let c = d.drop != drop || d.over_more != over_more;
            let wm = d.over_more;
            (d.drop, d.over_more) = (drop, over_more);
            (c, wm)
        };
        if over_more && !matches!(self.pop, Some(Popup { kind: Kind::Tray, .. })) {
            if !was_more { self.timer(crate::app::T_TRAY_OPEN, 220); }
        } else if was_more {
            self.untimer(crate::app::T_TRAY_OPEN);
        }
        self.tray_drag_ghost(sx, sy);
        if started || changed {
            self.draw_bar();
            if matches!(self.pop, Some(Popup { kind: Kind::Tray, .. })) { self.draw_pop(); }
            if let Some(g) = self.tray_drag.as_ref().and_then(|d| d.ghost.as_ref()) { g.raise(); }
        }
        true
    }

    pub fn tray_drag_open_pop(&mut self) {
        let ok = self.tray_drag.as_ref().is_some_and(|d| d.on && d.from == TrayFrom::Bar && d.over_more)
            && !matches!(self.pop, Some(Popup { kind: Kind::Tray, .. }));
        if !ok { return; }
        let r = self.bar.rect(&Hit::More);
        if r.w <= 0.0 { return; }
        if let Some(d) = &mut self.tray_drag { d.opened = true; }
        self.open(Kind::Tray, At::BelowRight(r.x + r.w + 60.0));
        if let Some(g) = self.tray_drag.as_ref().and_then(|d| d.ghost.as_ref()) { g.raise(); }
    }

    pub fn tray_drag_up(&mut self, h: isize, b: u8, x: i32, y: i32) -> bool {
        if self.tray_drag.as_ref().is_none_or(|d| d.cap.0 as isize != h) { return false; }
        if b != 0 { return true; }
        let pt = self.tray_drag_screen(h, x, y);
        let Some(d) = self.tray_drag.take() else { return false };
        if !self.bar.cursor_over() { self.bar.mouse = false; }
        self.bar.dirty = true;
        self.untimer(crate::app::T_TRAY_OPEN);
        unsafe { let _ = ReleaseCapture(); }
        if !d.on {
            let same = match d.from {
                TrayFrom::Bar => self.bar_hit(x, y) == Some(Hit::Tray(d.hwnd, d.uid)),
                TrayFrom::Pop => self.pop.as_mut().is_some_and(|p| {
                    p.mouse = p.surf.to_logical(x, y);
                    p.hit_act().is_some_and(|a| matches!(a, Act::Tray(hw, u) if (hw, u) == (d.hwnd, d.uid)))
                }),
            };
            if same { self.close_pop(); self.tray_click(d.hwnd, d.uid, 0); }
            self.draw_bar();
            return true;
        }
        let drop = pt.map(|(sx, sy)| self.tray_drop_at(&d, sx, sy).0).unwrap_or(d.drop);
        let ic = tray::snap(|_| true);
        if let Some(live) = ic.iter().find(|i| (i.hwnd, i.uid) == (d.hwnd, d.uid)) {
            let key = self.cfg.tray_key(live, &ic);
            let (bar_vis, pop_vis) = self.cfg.tray_view(&ic);
            let peers = |v: &[usize]| -> Vec<String> {
                v.iter().filter(|&&i| (ic[i].hwnd, ic[i].uid) != (d.hwnd, d.uid)).map(|&i| self.cfg.tray_key(&ic[i], &ic)).collect()
            };
            match drop {
                TrayDrop::Bar(idx, _) => {
                    let p = peers(&bar_vis);
                    if d.from == TrayFrom::Pop { self.cfg.set_tray_keep(&key, true); }
                    self.cfg.move_tray(&key, &p, idx);
                    self.cfg.save();
                }
                TrayDrop::Pop(idx) => {
                    let p = peers(&pop_vis);
                    if d.from == TrayFrom::Bar { self.cfg.set_tray_keep(&key, false); }
                    self.cfg.move_tray(&key, &p, idx);
                    self.cfg.save();
                }
                TrayDrop::Collapse if d.from == TrayFrom::Bar => {
                    let p = peers(&pop_vis);
                    self.cfg.set_tray_keep(&key, false);
                    self.cfg.move_tray(&key, &p, p.len());
                    self.cfg.save();
                }
                _ => {}
            }
        }
        let (_, rest_after) = self.cfg.tray_view(&ic);
        if d.opened || (rest_after.is_empty() && matches!(self.pop, Some(Popup { kind: Kind::Tray, tab: 0, .. }))) {
            self.close_pop();
        }
        self.draw_bars();
        if matches!(self.pop, Some(Popup { kind: Kind::Tray, .. })) { self.draw_pop(); }
        self.draw_prefs();
        true
    }

    pub fn tray_drag_cancel(&mut self) {
        let Some(d) = self.tray_drag.take() else { return };
        if !self.bar.cursor_over() { self.bar.mouse = false; }
        self.bar.dirty = true;
        self.untimer(crate::app::T_TRAY_OPEN);
        unsafe { if GetCapture() == d.cap { let _ = ReleaseCapture(); } }
        if d.opened { self.close_pop(); }
        self.draw_bar();
        if matches!(self.pop, Some(Popup { kind: Kind::Tray, .. })) { self.draw_pop(); }
    }
}

/// 顶栏及拖离顶栏时的托盘落点计算（逻辑坐标）
pub fn tray_drop_bar(bx: f32, by: f32, bh: f32, low: bool, from: TrayFrom, dragged: (isize, u32), more: Option<R>, trays: &[(R, isize, u32)]) -> TrayDrop {
    let in_y = if low { by >= -18.0 && by <= bh + 10.0 } else { by >= -10.0 && by <= bh + 18.0 };
    if in_y {
        if from == TrayFrom::Bar && more.is_some_and(|m| bx >= m.x - 6.0 && bx <= m.x + m.w + 4.0) {
            return TrayDrop::Collapse;
        }
        if !trays.is_empty() {
            let left = more.map(|m| m.x + m.w).unwrap_or(trays[0].0.x - 18.0);
            let right = trays.last().unwrap().0.x + trays.last().unwrap().0.w + 18.0;
            if bx >= left && bx <= right {
                let peers: Vec<R> = trays.iter().filter(|t| (t.1, t.2) != dragged).map(|t| t.0).collect();
                if peers.is_empty() { return TrayDrop::Bar(0, trays[0].0.x); }
                let idx = peers.iter().filter(|r| bx >= r.x + r.w / 2.0).count();
                let lx = if idx == 0 { peers[0].x } else { peers[idx - 1].x + peers[idx - 1].w };
                return TrayDrop::Bar(idx, lx);
            }
        } else if from == TrayFrom::Pop {
            if let Some(m) = more {
                if bx >= m.x - 16.0 && bx <= m.x + m.w + 64.0 { return TrayDrop::Bar(0, m.x + m.w); }
            }
        }
    }
    if from == TrayFrom::Bar {
        let pull = if low { -by } else { by - bh };
        if pull >= 26.0 { return TrayDrop::Collapse; }
    }
    TrayDrop::None
}

/// 溢出面板网格内的落点下标；在面板外返回 None
pub fn tray_drop_pop(px: f32, py: f32, pw: f32, ph: f32, peers: usize, insert: bool) -> Option<usize> {
    let m = crate::popup::M;
    if px < m || px > m + pw || py < m || py > m + ph { return None; }
    let shift = if insert { 21.0 } else { 0.0 };
    let max_col = if insert { 6.0 } else { 5.0 };
    let col = ((px - (m + 10.0) + shift) / 42.0).floor().clamp(0.0, max_col) as usize;
    let row = ((py - (m + 10.0)) / 42.0).floor().max(0.0) as usize;
    Some((row * 6 + col).min(peers))
}

/// explorer 自己的音量 / 网络图标由控制中心代替
/// 用 rev 判断有没有图：快照会省去已缓存图标的像素，px 为空不代表没有图
impl crate::config::Config {
    /// (直接显示的, 收进「更多」的)，都是 tray 里的下标
    pub fn tray_split(&self, tray: &[tray::Icon]) -> (Vec<usize>, Vec<usize>) {
        let vis: Vec<usize> = (0..tray.len()).filter(|&i| shown(&tray[i])).collect();
        // 单独指定过这个图标的照办，否则按整个程序的
        let set = |k: String| self.trays.iter().find(|t| t.0 == k).map(|t| t.1);
        let want: Vec<_> = vis.iter().map(|&i| set(tray[i].own()).or_else(|| set(tray[i].key()))).collect();
        let (a, b) = tray::split(&want, &vis.iter().map(|&i| tray[i].promoted).collect::<Vec<_>>(), self.tray_max as usize);
        (a.into_iter().map(|k| vis[k]).collect(), b.into_iter().map(|k| vis[k]).collect())
    }
    /// (顶栏从左到右显示的, 溢出面板里从前往后显示的)，按自定义顺序排好
    pub fn tray_view(&self, tray: &[tray::Icon]) -> (Vec<usize>, Vec<usize>) {
        let (mut show, mut rest) = self.tray_split(tray);
        show.reverse();
        if !self.tray_order.is_empty() {
            let rank = |i: usize| {
                let ic = &tray[i];
                let own = ic.own();
                self.tray_order.iter().position(|k| *k == own)
                    .or_else(|| self.tray_order.iter().position(|k| *k == ic.key()))
                    .unwrap_or(usize::MAX)
            };
            show.sort_by_key(|&i| rank(i));
            rest.sort_by_key(|&i| rank(i));
        }
        (show, rest)
    }
    /// 改这个图标时记在哪个键下：程序有几个图标、或者单独指定过它，就只改它；否则记程序名
    pub fn tray_key(&self, i: &tray::Icon, all: &[tray::Icon]) -> String {
        let own = i.own();
        if tray::twin(i, all) || self.trays.iter().any(|t| t.0 == own) || self.tray_order.iter().any(|k| *k == own) { own } else { i.key() }
    }
}
pub fn shown(i: &tray::Icon) -> bool { !i.hidden && i.rev != 0 &&!i.exe.to_lowercase().ends_with("\\explorer.exe") }

/// 任务按钮底部的进度条
fn gauge(g: &Gfx, q: R, t: &tray::Task, apart: Option<&mut Vec<R>>) {
    let (at, k) = t.span(0.04);
    let b = R::new(q.x + 5.0, q.y + q.h - 2.0, q.w - 10.0, 2.6);
    g.fill(b, 1.3, g.track());
    if let Some(v) = apart.filter(|_| t.state == 1) { return v.push(b); }
    g.fill(R { x: b.x + b.w * at, w: b.w * k, ..b }, 1.3, match t.state { 4 => rgba(0xFF453A, 1.0), 8 => rgba(0xFFD60A, 1.0), _ => rgba(0x32D74B, 1.0) });
}
/// 运行指示。style：1 圆点 2 短线 3 长条 4 方块 5 无；wide 是长条的长度，side 为真时竖着画
/// 几个点的中心相对正中的偏移：最多三个，只有圆点和方块才分开画
fn spread(style: u8, wins: usize, many: bool) -> Vec<f32> {
    let n = if many && matches!(style, 1 | 4) { wins.clamp(1, 3) } else { 1 };
    (0..n).map(|i| (i as f32 - (n - 1) as f32 / 2.0) * 7.0).collect()
}
/// 运行指示。wins 是窗口个数
#[allow(clippy::too_many_arguments)]
pub fn mark(g: &Gfx, o: &crate::config::Opts, style: u8, (x, y): (f32, f32), wide: f32, on: bool, side: bool, bar: bool, wins: usize) {
    for d in spread(style, wins, o.dot_many) { mark_one(g, o, style, if side { (x, y + d) } else { (x + d, y) }, wide, on, side, bar); }
}
#[allow(clippy::too_many_arguments)]
fn mark_one(g: &Gfx, o: &crate::config::Opts, style: u8, (x, y): (f32, f32), wide: f32, on: bool, side: bool, bar: bool) {
    use crate::config::{BOLD, FLAT, NEON, TILES};
    // 这几种底板带着强调色，指示也用强调色才搭；主人自己选过样式的照旧
    let own = !bar && o.dot_style == 0 && matches!(o.finish, BOLD | NEON | FLAT | TILES);
    let c = match (on, own || o.dot_accent || (bar && o.dot_style == 0)) { (true, true) => g.accent, (false, _) if own => C { a: 0.6, ..g.accent }, (true, false) => g.fg(), _ => g.fg2() };
    let (w, h) = match style {
        1 => { let k = if on { 2.2 } else { 1.9 }; return g.circle(x, y, k, c); }
        2 => (if on { 15.0 } else { 6.0 }, 2.6),
        3 => (if on { wide } else { wide * 0.55 }, 2.6),
        4 => (if on { 5.0 } else { 4.0 }, if on { 5.0 } else { 4.0 }),
        _ => return,
    };
    let (w, h) = if side { (h, w) } else { (w, h) };
    g.fill(R::new(x - w / 2.0, y - h / 2.0, w, h), if style == 4 { 1.0 } else { 1.3 }, c);
}

/// 自绘标志：四格圆角方块
pub fn logo(g: &Gfx, kind: u8, cx: f32, cy: f32, c: C, k: f32) {
    match kind {
        1 => { g.stroke(R::new(cx - 6.0 * k, cy - 6.0 * k, 12.0 * k, 12.0 * k), 6.0 * k, c, 2.2 * k); return g.circle(cx, cy, 2.2 * k, c); }
        2 => { for i in 0..3 { g.fill(R::new(cx - 7.0 * k, cy + (i as f32 * 4.8 - 5.6) * k, 14.0 * k, 1.8 * k), 0.9 * k, c); } return; }
        3 => return g.glyph(0xE735, R::new(cx - 10.0 * k, cy - 10.0 * k, 20.0 * k, 20.0 * k), 15.0 * k, c),
        4 => { for i in 0..9 { g.circle(cx + ((i % 3) as f32 - 1.0) * 5.4 * k, cy + ((i / 3) as f32 - 1.0) * 5.4 * k, 1.7 * k, c); } return; }
        5 => { g.stroke(R::new(cx - 6.6 * k, cy - 6.6 * k, 13.2 * k, 13.2 * k), 6.6 * k, c, 1.7 * k); return; }
        6 => return crate::mac_icons::apple(g, cx, cy, 15.0 * k, c),
        _ => {}
    }
    for (i, j) in [(-1.0, -1.0), (0.0, -1.0), (-1.0, 0.0), (0.0, 0.0)] {
        g.fill(R::new(cx + (i * 7.0 + 0.4) * k, cy + (j * 7.0 + 0.4) * k, 6.0 * k, 6.0 * k), 1.8 * k, c);
    }
}

pub fn battery(g: &Gfx, x: f32, cy: f32, p: u8, ac: bool) {
    let r = R::new(x, cy - 6.0, 24.0, 12.0);
    g.stroke(r, 3.5, g.fg2(), 1.0);
    g.fill(R::new(x + 25.2, cy - 2.0, 1.8, 4.0), 0.9, g.fg2());
    let c = if ac { rgba(0x30D158, 1.0) } else if p <= 20 { rgba(0xFF453A, 1.0) } else { g.fg() };
    g.fill(R::new(x + 2.0, cy - 4.0, 20.0 * p as f32 / 100.0, 8.0), 2.0, c);
    if ac { g.glyph(0xE945, r, 9.0, g.fg()); }
}

#[cfg(test)]
mod tests {
    #[test]
    fn one_dot_per_window() {
        use super::spread;
        assert_eq!((spread(1, 0, true), spread(1, 1, true), spread(1, 2, true)), (vec![0.0], vec![0.0], vec![-3.5, 3.5]));
        // 最多三个；短线、长条和关掉时只有一个
        assert_eq!((spread(4, 3, true), spread(1, 9, true)), (vec![-7.0, 0.0, 7.0], vec![-7.0, 0.0, 7.0]));
        assert_eq!((spread(2, 5, true), spread(3, 5, true), spread(1, 5, false)), (vec![0.0], vec![0.0], vec![0.0]));
    }
    use super::{arrange, balance, slot, Hit, Piece, D, tray_drop_bar, tray_drop_pop, TrayDrop, TrayFrom};
    use crate::gfx::R;
    #[test]
    fn sensor_reserves_only_the_top_right_corner() {
        let screen = super::RECT { left: -1920, top: -240, right: 0, bottom: 840 };
        assert_eq!(super::bar_sensor_at(screen, screen, false, 1.25), (-1920, -240, 1732, 5));
        assert_eq!(super::bar_sensor_at(screen, screen, true, 1.25), (-1920, 835, 1920, 5));
        let a = super::RECT { left: -1500, right: -400, ..screen };
        assert_eq!(super::bar_sensor_at(a, screen, false, 2.0), (-1500, -240, 1100, 8));
    }
    #[test]
    fn drag_slots() {
        // 按给定宽度从 100 起排开，把 id 的左边依次拖到 xs，记下 (到哪里时, 换成的先后)
        let run = |ws: &[f32], id: usize, xs: &mut dyn Iterator<Item = i32>| {
            let mut v: Vec<usize> = (0..ws.len()).collect();
            let mut seen = vec![];
            for x in xs {
                let mut l = 100.0;
                let rs: Vec<R> = v.iter().map(|k| { let r = R::new(l, 0.0, ws[*k], 30.0); l += ws[*k]; r }).collect();
                let from = v.iter().position(|k| *k == id).unwrap();
                let to = slot(&rs, from, x as f32);
                if to != from { let k = v.remove(from); v.insert(to, k); seen.push((x, v.clone())); }
            }
            seen
        };
        // 窄的越过宽的：前沿过了中点就换，只换一次，不来回跳；往回拖在同一处换回来
        let ws = [40.0, 200.0, 60.0];
        assert_eq!(run(&ws, 0, &mut (100..600)), [(201, vec![1, 0, 2]), (331, vec![1, 2, 0])]);
        assert_eq!(run(&ws, 0, &mut (100..600).chain((0..600).rev())), [(201, vec![1, 0, 2]), (331, vec![1, 2, 0]), (330, vec![1, 0, 2]), (200, vec![0, 1, 2])]);
        // 宽的越过窄的：盖住窄的一半就换，不用整个拖过去
        assert_eq!(run(&ws, 1, &mut (140..600)), [(171, vec![0, 2, 1])]);
        assert_eq!(run(&ws, 1, &mut (0..140).rev()), [(120, vec![1, 0, 2])]);
        // 一下甩到头也能到位；停在自己的位置上不变
        assert_eq!(run(&ws, 0, &mut [900, 900].into_iter()), [(900, vec![1, 2, 0])]);
        assert!(run(&ws, 1, &mut [140, 121, 170].into_iter()).is_empty());
        assert!(run(&[50.0], 0, &mut [0, 900].into_iter()).is_empty());
    }
    #[test]
    fn zones() {
        // 正常：左贴左、中居中、右贴右
        let p = arrange([&[50.0, 50.0], &[100.0], &[30.0, 70.0]], 0.0, 1000.0, false);
        assert_eq!(p, [(0.0, 0, 2), (450.0, 0, 1), (900.0, 0, 2)]);
        // 左侧太长：截断，不与中间重叠
        assert_eq!(arrange([&[200.0; 9], &[100.0], &[]], 0.0, 1000.0, false)[0].2, 2);
        // 右侧太长：舍弃最左边的块
        assert_eq!(arrange([&[], &[], &[400.0, 400.0, 300.0]], 0.0, 1000.0, false)[2], (300.0, 1, 3));
        // 有灵动岛：空位始终在正中，右侧放不下的舍弃，左侧也不越过
        assert_eq!(arrange([&[200.0; 9], &[200.0], &[100.0; 6]], 0.0, 1000.0, true), [(0.0, 0, 2), (400.0, 0, 1), (600.0, 2, 6)]);
    }
    #[test]
    fn beside_island() {
        let p = |w: f32, hit: Hit| Piece { w, hit, d: D::Gap };
        let run = |mut l: Vec<Piece>, mut r: Vec<Piece>| {
            balance(&mut l, &mut r, 400.0);
            [l, r].map(|v| v.into_iter().map(|p| (p.w.round() as i32, p.hit)).collect::<Vec<_>>())
        };
        // 放得下：原样
        assert!(run(vec![p(50.0, Hit::Logo)], vec![p(100.0, Hit::Plug(0)), p(80.0, Hit::Clock)]) == [vec![(50, Hit::Logo)], vec![(100, Hit::Plug(0)), (80, Hit::Clock)]]);
        // 右侧放不下：只挪插件，够了就停；托盘和时钟不动
        assert!(run(vec![p(50.0, Hit::Logo)], vec![p(200.0, Hit::More), p(80.0, Hit::Clock), p(100.0, Hit::Plug(0)), p(100.0, Hit::Plug(1))])
            == [vec![(50, Hit::Logo), (100, Hit::Plug(0))], vec![(200, Hit::More), (80, Hit::Clock), (100, Hit::Plug(1))]]);
        // 左侧菜单太长：给挪过来的插件让位
        assert!(run(vec![p(50.0, Hit::Logo), p(150.0, Hit::Native(0)), p(150.0, Hit::Native(1))], vec![p(100.0, Hit::Plug(0)), p(350.0, Hit::Clock)])
            == [vec![(50, Hit::Logo), (150, Hit::Native(0)), (100, Hit::Plug(0))], vec![(350, Hit::Clock)]]);
        // 插件放在左侧时反过来挪
        assert!(run(vec![p(350.0, Hit::App), p(100.0, Hit::Plug(0))], vec![p(100.0, Hit::Clock)]) == [vec![(350, Hit::App)], vec![(100, Hit::Plug(0)), (100, Hit::Clock)]]);
        // 两边都满：压短文字，一个也不少
        let v = run(vec![p(350.0, Hit::App)], vec![p(200.0, Hit::Clock), p(200.0, Hit::Plug(0)), p(100.0, Hit::Plug(1))]);
        assert_eq!((v[0].len(), v[1].len()), (1, 3));
        assert!(v[1].iter().map(|p| p.0).sum::<i32>() <= 400);
        // 声明式插槽：右侧放不下时可挪到左侧，但不被文字压缩逻辑压窄
        let mut l = vec![p(80.0, Hit::Logo)];
        let mut r = vec![Piece { w: 260.0, hit: Hit::Gap, d: D::Slot }, p(220.0, Hit::Clock)];
        balance(&mut l, &mut r, 400.0);
        assert_eq!(l.iter().map(|p| (p.w.round() as i32, matches!(p.d, D::Slot))).collect::<Vec<_>>(), vec![(80, false), (260, true)]);
        assert_eq!(r.iter().map(|p| p.w.round() as i32).collect::<Vec<_>>(), vec![220]);
        let mut l = vec![p(250.0, Hit::App)];
        let mut r = vec![Piece { w: 240.0, hit: Hit::Gap, d: D::Slot }, p(220.0, Hit::Clock)];
        balance(&mut l, &mut r, 400.0);
        assert_eq!(r[0].w.round() as i32, 240);
    }
    #[test]
    fn menu_text() {
        assert_eq!(super::clean("文件(&F)"), "文件");
        assert_eq!(super::clean("&Open...\tCtrl+O"), "Open...");
        assert_eq!(super::clean("A && B"), "A & B");
    }
    #[test]
    fn tray_order_and_view() {
        let mk = |uid: u32, exe: &str, n: u8| crate::tray::Icon {
            hwnd: uid as isize, uid, rev: 1, exe: format!("C:\\{exe}"), seat: crate::tray::Seat { n, ..Default::default() }, ..Default::default()
        };
        let ic = vec![mk(1, "a.exe", 1), mk(2, "b.exe", 1), mk(3, "c.exe", 1), mk(4, "d.exe", 1)];
        let mut c = crate::config::Config::default();
        // 默认未排序时，顶栏保持逆序（新图标靠左）
        assert_eq!(c.tray_view(&ic), (vec![3, 2, 1, 0], vec![]));
        // 顶栏把最右的 a.exe 拖到最左（下标 0）
        c.move_tray("a.exe", &["d.exe".into(), "c.exe".into(), "b.exe".into()], 0);
        assert_eq!(c.tray_view(&ic), (vec![0, 3, 2, 1], vec![]));
        // 把 c.exe 和 b.exe 收进「更多」，再在溢出面板内把 b 排到 c 前面
        c.set_tray_keep("c.exe", false);
        c.set_tray_keep("b.exe", false);
        assert_eq!(c.tray_view(&ic), (vec![0, 3], vec![2, 1]));
        c.move_tray("b.exe", &["c.exe".into()], 0);
        assert_eq!(c.tray_view(&ic), (vec![0, 3], vec![1, 2]));
        // 同一程序多开：旧顺序里的 weixin.exe 拆成 :1 / :2 后，再新开 :3 排在它们后面
        c.tray_order = vec!["a.exe".into(), "weixin.exe".into(), "d.exe".into()];
        c.move_tray("weixin.exe:2", &["a.exe".into(), "weixin.exe:1".into(), "d.exe".into()], 1);
        let tw = vec![mk(1, "a.exe", 1), mk(2, "weixin.exe", 1), mk(3, "weixin.exe", 2), mk(4, "weixin.exe", 3), mk(5, "d.exe", 1)];
        assert_eq!(c.tray_view(&tw).0, vec![0, 2, 1, 3, 4]);
    }
    #[test]
    fn tray_drop_zones() {
        let more = Some(R::new(100.0, 0.0, 24.0, 30.0));
        let trays = vec![
            (R::new(124.0, 0.0, 28.0, 30.0), 1, 1),
            (R::new(152.0, 0.0, 28.0, 30.0), 2, 2),
            (R::new(180.0, 0.0, 28.0, 30.0), 3, 3),
        ];
        // 顶栏内把第 1 个拖到最右、拖到「更多」按钮、向下拖出顶栏收起
        assert_eq!(tray_drop_bar(205.0, 15.0, 30.0, false, TrayFrom::Bar, (1, 1), more, &trays), TrayDrop::Bar(2, 208.0));
        assert_eq!(tray_drop_bar(112.0, 15.0, 30.0, false, TrayFrom::Bar, (1, 1), more, &trays), TrayDrop::Collapse);
        assert_eq!(tray_drop_bar(160.0, 62.0, 30.0, false, TrayFrom::Bar, (1, 1), None, &trays), TrayDrop::Collapse);
        // 底部任务栏模式：向上拖出收起
        assert_eq!(tray_drop_bar(160.0, -30.0, 30.0, true, TrayFrom::Bar, (1, 1), None, &trays), TrayDrop::Collapse);
        // 从溢出面板拖到顶栏中间；顶栏为空时拖到「更多」旁边也能常驻
        assert_eq!(tray_drop_bar(145.0, 15.0, 30.0, false, TrayFrom::Pop, (9, 9), more, &trays), TrayDrop::Bar(1, 152.0));
        assert_eq!(tray_drop_bar(130.0, 15.0, 30.0, false, TrayFrom::Pop, (9, 9), more, &[]), TrayDrop::Bar(0, 124.0));
        // 溢出面板内排序、跨栏插入（含满 6 格末尾）、面板外取消
        let m = crate::popup::M;
        assert_eq!(tray_drop_pop(m - 2.0, m + 20.0, 270.0, 92.0, 3, false), None);
        assert_eq!(tray_drop_pop(m + 60.0, m + 25.0, 270.0, 92.0, 3, false), Some(1));
        assert_eq!(tray_drop_pop(m + 250.0, m + 25.0, 270.0, 92.0, 6, true), Some(6));
    }

    #[test]
    fn plate_fills_window() {
        use super::plate_h;
        for s in [1.0f32, 1.25, 1.5, 1.75, 2.0, 2.25] {
            for h in 24..=48 {
                let px = (h as f32 * s).round() as i32;
                assert_eq!(crate::gfx::snap(plate_h(h as f32, 0.0, px, s) * s), px as f32, "{h} {s}");
            }
        }
        // 悬浮的条四周本来就空着，高度不变
        assert_eq!(plate_h(30.0, 6.0, 53, 1.25), 30.0);
    }

    #[test]
    fn bar_autohide_target() {
        use super::bar_hide_to;
        // Off when bar is disabled or autohide is disabled
        assert_eq!(bar_hide_to(false, true, 0, true, false, false), 0.0);
        assert_eq!(bar_hide_to(true, false, 0, true, false, false), 0.0);

        // Always mode (0): hides when idle, shows on hover or while busy
        assert_eq!(bar_hide_to(true, true, 0, false, false, false), 1.0);
        assert_eq!(bar_hide_to(true, true, 0, true, false, false), 1.0);
        assert_eq!(bar_hide_to(true, true, 0, false, true, false), 0.0);
        assert_eq!(bar_hide_to(true, true, 0, false, false, true), 0.0);

        // Maximized (1) and Covered (2) modes: stays visible when unblocked,
        // hides when blocked, reveals on hover or while busy
        for mode in [1, 2] {
            assert_eq!(bar_hide_to(true, true, mode, false, false, false), 0.0);
            assert_eq!(bar_hide_to(true, true, mode, true, false, false), 1.0);
            assert_eq!(bar_hide_to(true, true, mode, true, true, false), 0.0);
            assert_eq!(bar_hide_to(true, true, mode, true, false, true), 0.0);
        }
    }
}
