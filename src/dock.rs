//! Dock：放大动画、运行指示、进度 / 角标、拖拽排序、自动隐藏
use crate::app::*;
use crate::bar::Hit;
use crate::config::{Opts, Pin, CLEAR};
use crate::gfx::*;
use crate::popup::*;
use crate::tasks;
use crate::*;
use std::collections::HashMap;
use std::time::Instant;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum K { Apps, App, Sep, Bin, Plug, Prefs }

#[derive(Clone, Debug)]
pub struct Item { pub k: K, pub key: String, pub name: String, pub target: String, pub args: String, pub icon: String, pub pinned: bool, pub wins: Vec<isize>, pub exe: String, pub aumid: String, pub tray: bool }
impl Item {
    /// 固定的本地文件夹（网络路径不查，免得卡住）
    pub fn folder(&self) -> bool { self.pinned && !self.target.starts_with("\\\\") && !self.target.is_empty() && is_dir(&self.target) }
    /// 图标缓存键：自定义图标换了文件就换键
    pub fn icon_key(&self) -> std::borrow::Cow<'_, str> { if self.icon.is_empty() { (&self.key).into() } else { format!("{}#{}", self.key, self.icon).into() } }
}

/// 是不是文件夹。Dock 动画的每一帧都会对每个图标问一遍，两秒内不重复询问磁盘
fn is_dir(p: &str) -> bool {
    thread_local! { static SEEN: std::cell::RefCell<std::collections::HashMap<String, (std::time::Instant, bool)>> = Default::default(); }
    SEEN.with(|s| {
        let mut s = s.borrow_mut();
        if let Some(v) = s.get(p).filter(|v| v.0.elapsed().as_millis() < 2000) { return v.1; }
        let d = std::path::Path::new(p).is_dir();
        if s.len() > 256 { s.clear(); }
        s.insert(p.into(), (std::time::Instant::now(), d));
        d
    })
}

pub const LAUNCH_GUARD_MS: u128 = 800;
pub const WAKE_GUARD_MS: u128 = 500;
pub const LAUNCH_FOCUS_MS: u128 = 6000;
/// 点击图标后，鼠标至少移动该物理像素并落到别处才解除悬停静默
pub const MUTE_MOVE_PX: i32 = 8;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum HoverAct { None, Arm, Switch, Leave, Cancel }

pub fn cursor_pt() -> (i32, i32) {
    let mut p = POINT::default();
    unsafe { let _ = GetCursorPos(&mut p); }
    (p.x, p.y)
}

fn live_cursor() -> bool {
    #[cfg(feature = "shot")]
    { crate::shot::SHOW.load(std::sync::atomic::Ordering::Relaxed) }
    #[cfg(not(feature = "shot"))]
    { true }
}

/// 点击图标后禁止原地自动重弹预览；只有真正离开区域，或实际移动足够距离并离开原图标才解除
pub fn should_clear_mute(
    mute: Option<(&str, (i32, i32))>,
    cur_key: Option<&str>,
    cur_pt: (i32, i32),
    on_surface: bool,
) -> bool {
    let Some((mkey, mpt)) = mute else { return false };
    if !on_surface { return true; }
    let dist = (cur_pt.0 - mpt.0).abs() + (cur_pt.1 - mpt.1).abs();
    dist >= MUTE_MOVE_PX && cur_key != Some(mkey)
}

/// 鼠标在 Dock 上移动时决定窗口预览的悬停动作
#[allow(clippy::too_many_arguments)]
pub fn hover_move_act(
    was: Option<usize>,
    now: Option<usize>,
    has_win: bool,
    previews: bool,
    preview_open: bool,
    preview_same: bool,
    other_pop: bool,
    armed: bool,
    muted: bool,
    just_unmuted: bool,
) -> HoverAct {
    if !previews || other_pop { return HoverAct::Cancel; }
    if muted {
        return if preview_open { HoverAct::Leave } else { HoverAct::Cancel };
    }
    if preview_open {
        if now.is_some() && has_win {
            return if preview_same { HoverAct::None } else { HoverAct::Switch };
        }
        return if now != was || just_unmuted { HoverAct::Leave } else { HoverAct::None };
    }
    if now.is_some() && has_win {
        if now != was || just_unmuted || !armed { HoverAct::Arm } else { HoverAct::None }
    } else {
        HoverAct::Cancel
    }
}

/// 按各图标放大后的实际单元格宽度与上沿命中测试，消除放大间距死区和未放大图标上方的透明误命中
fn hit_at(rects: &[R], is_sep: impl Fn(usize) -> bool, plate_y: f32, icon: f32, gap: f32, x: f32, y: f32) -> Option<usize> {
    rects.iter().enumerate().position(|(i, r)| {
        if is_sep(i) || y < r.y.min(plate_y) { return false; }
        let pad = (gap / 2.0) * if icon > 0.0 { (r.w / icon).max(1.0) } else { 1.0 };
        x >= r.x - pad && x < r.x + r.w + pad
    })
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ClickKind { Launch, Wake, Min }

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ClickAct { Launch, TrayWake, Show, Cycle, Min, Ignore }

/// 决定点击 Dock 应用图标的动作：优先唤醒缩进托盘的实例，并吸收误双击引起的双开、刚唤起即最小化或刚最小化又弹开
pub fn decide_click(
    win_count: usize,
    active: bool,
    has_tray: bool,
    shift: bool,
    click_min: bool,
    prev: Option<(ClickKind, u128)>,
) -> ClickAct {
    if shift { return ClickAct::Launch; }
    let recent = |kind: ClickKind, limit: u128| prev.is_some_and(|(k, ms)| k == kind && ms < limit);
    if win_count == 0 {
        return if has_tray {
            if recent(ClickKind::Wake, WAKE_GUARD_MS) { ClickAct::Ignore } else { ClickAct::TrayWake }
        } else if recent(ClickKind::Launch, LAUNCH_GUARD_MS) {
            ClickAct::Ignore
        } else {
            ClickAct::Launch
        };
    }
    if active {
        if recent(ClickKind::Wake, WAKE_GUARD_MS) || recent(ClickKind::Launch, WAKE_GUARD_MS) {
            return ClickAct::Ignore;
        }
        if win_count == 1 {
            if click_min && !recent(ClickKind::Min, WAKE_GUARD_MS) { ClickAct::Min } else { ClickAct::Ignore }
        } else {
            ClickAct::Cycle
        }
    } else if recent(ClickKind::Wake, WAKE_GUARD_MS) || recent(ClickKind::Min, WAKE_GUARD_MS) {
        ClickAct::Ignore
    } else {
        ClickAct::Show
    }
}

/// 从 Dock 冷启动的应用冒出首个新窗口时，若仍压在后台且用户期间未切去别的应用，则主动拉到前台
pub fn should_focus_launched(
    pending_key: &str,
    launched_ms: u128,
    fg_at_launch: isize,
    cur_fg: isize,
    win_key: &str,
    win_hwnd: isize,
) -> bool {
    launched_ms < LAUNCH_FOCUS_MS
        && !pending_key.is_empty()
        && pending_key == win_key
        && win_hwnd != cur_fg
        && cur_fg == fg_at_launch
}

pub struct Drag { pub key: String, start: (f32, f32), pos: (f32, f32), on: bool }

pub struct Dock {
    pub surf: Surface,
    pub sensor: Surface,
    pub desk_l: Surface,
    pub desk_r: Surface,
    pub items: Vec<Item>,
    /// 运行中但按设置不显示的应用（顶栏仍要用到名称）
    pub others: Vec<Item>,
    /// 鼠标（逻辑坐标）；None 表示不在 Dock 上
    pub mouse: Option<(f32, f32)>,
    last_x: f32,
    amp: f32,
    hide: f32,
    pub dirty: bool,
    bounce: HashMap<String, Instant>,
    pub drag: Option<Drag>,
    rects: Vec<R>,
    pub plate: R,
    last: Instant,
    pub bin_full: bool,
    /// 实际显示的图标大小（条目过多时小于设置值）
    icon: f32,
    gap: f32,
    /// 悬停计时器是否在走
    pub armed: bool,
    /// 点击图标后的悬停静默：(应用键, 点击时的屏幕物理坐标)
    pub hover_mute: Option<(String, (i32, i32))>,
    cover: Option<(u64, Option<windows::Win32::Graphics::Direct2D::ID2D1Bitmap>)>,
    wheel: Instant,
    last_click: Option<(String, ClickKind, Instant)>,
    /// 有窗口挡在 Dock 的位置上
    pub blocked: bool,
    /// 0 底边 1 左 2 右。内部一律按「底边」计算，落笔和取鼠标坐标时再转
    pos: u8,
}

const PAD: f32 = 7.0;
const FOOT: f32 = 9.0;
const SEP: f32 = 13.0;

impl Dock {
    pub fn new(g: &Gfx, scale: f32) -> windows::core::Result<Dock> {
        let surf = Surface::new(g, SURF_CLASS, false, scale)?;
        unsafe {
            DragAcceptFiles(surf.hwnd, true);
            for m in [WM_DROPFILES, 0x49] { let _ = ChangeWindowMessageFilterEx(surf.hwnd, m, MSGFLT_ALLOW, None); }
        }
        Ok(Dock {
            surf, sensor: Surface::bare(SURF_CLASS, false, scale)?, desk_l: Surface::bare(SURF_CLASS, false, scale)?, desk_r: Surface::bare(SURF_CLASS, false, scale)?, items: vec![], others: vec![], mouse: None, last_x: 0.0, amp: 0.0, hide: 0.0, dirty: true,
            bounce: HashMap::new(), drag: None, rects: vec![], plate: R::default(), last: Instant::now(), bin_full: false, icon: 48.0, gap: 6.0, armed: false, hover_mute: None, cover: None, wheel: Instant::now(), last_click: None, blocked: false, pos: 0,
        })
    }
    pub fn hide_desk(&self) { for s in [&self.desk_l, &self.desk_r] { if s.shown.get() { s.show(false); } } }
    fn plate_h(c: &Opts) -> f32 { c.icon + PAD + FOOT + c.dock_h }
    /// 需要向系统申请保留的高度
    pub fn reserve(&self, c: &Opts) -> f32 { Self::plate_h(c) + c.margin + c.margin.min(6.0) }
    fn size(k: K, c: &Opts) -> f32 { if k == K::Sep { SEP } else { c.icon + c.gap } }
    fn base(&self, c: &Opts) -> f32 { self.items.iter().map(|i| Self::size(i.k, c)).sum::<f32>() }
    /// 静止时底板宽度：内容宽度与「最小宽度」设置取大者
    fn rest(base: f32, c: &Opts, sw: f32) -> f32 { (base + 2.0 * PAD).max(sw * c.dock_w / 100.0).min(sw) }

    /// 自动隐藏，已经完全收起
    pub fn hidden(&self) -> bool { self.hide > 0.98 }
    pub fn moving(&self, c: &Opts) -> bool {
        self.amp != self.amp_to(c) || self.hide != self.hide_to(c) || !self.bounce.is_empty()
    }
    fn amp_to(&self, c: &Opts) -> f32 { if c.magnify && self.mouse.is_some() && self.drag.as_ref().is_none_or(|d| !d.on) { 1.0 } else { 0.0 } }
    fn hide_to(&self, c: &Opts) -> f32 { if c.autohide && (c.hide_when == 0 || self.blocked) && self.mouse.is_none() && self.drag.is_none() { 1.0 } else { 0.0 } }

    pub fn step(&mut self, c: &Opts) {
        let dt = self.last.elapsed().as_secs_f32().min(0.05);
        self.last = Instant::now();
        let go = |v: f32, to: f32, t: f32| { let n = v + (to - v) * (1.0 - (-dt / t).exp()); if (n - to).abs() < 0.004 { to } else { n } };
        self.amp = go(self.amp, self.amp_to(c), 0.05 / c.speed);
        self.hide = go(self.hide, self.hide_to(c), 0.07 / c.speed);
        self.bounce.retain(|_, t| t.elapsed().as_secs_f32() < 1.8);
        self.dirty = true;
    }
    pub fn bounce(&mut self, k: &str) { self.bounce.insert(k.into(), Instant::now()); self.dirty = true; }

    pub fn at(&self, x: f32, y: f32) -> Option<usize> {
        hit_at(&self.rects, |i| self.items.get(i).is_none_or(|it| it.k == K::Sep), self.plate.y, self.icon, self.gap, x, y)
    }
    pub fn center(&self, i: usize) -> f32 { self.rects.get(i).map(|r| r.x + r.w / 2.0).unwrap_or(0.0) }
    pub fn top(&self) -> f32 { self.plate.y }
    pub fn cursor_over(&self) -> bool {
        let p = cursor_pt();
        let (w, h) = self.dim();
        let (x, y) = self.pt(p.0 - self.surf.x, p.1 - self.surf.y);
        let (lo, hi) = if self.plate.w > 0.0 { (self.plate.x, self.plate.x + self.plate.w) } else { (0.0, w) };
        x >= lo && x < hi && y >= self.plate.y.min(h - 8.0) && y <= h + 0.5
    }
    /// 光标当前实际落在哪个 Dock 图标上（兼容放大凸出底板顶部的图标）
    pub fn cursor_at(&self) -> Option<usize> {
        let p = cursor_pt();
        let (w, h) = self.dim();
        let (x, y) = self.pt(p.0 - self.surf.x, p.1 - self.surf.y);
        (x >= 0.0 && x < w && y >= 0.0 && y <= h + 0.5).then(|| self.at(x, y)).flatten()
    }
    /// (沿边长度, 厚度)，逻辑像素
    fn dim(&self) -> (f32, f32) { let (w, h) = (self.surf.w as f32 / self.surf.scale, self.surf.h as f32 / self.surf.scale); if self.pos == 0 { (w, h) } else { (h, w) } }
    /// 窗口内的物理坐标 → 内部坐标
    pub fn pt(&self, x: i32, y: i32) -> (f32, f32) { let (x, y) = self.surf.to_logical(x, y); match self.pos { 0 => (x, y), 1 => (y, self.dim().1 - x), _ => (y, x) } }
    /// 内部坐标的矩形 → 窗口内的逻辑坐标
    fn out(pos: u8, h: f32, r: R) -> R { match pos { 0 => r, 1 => R::new(h - r.y - r.h, r.x, r.h, r.w), _ => R::new(r.y, r.x, r.h, r.w) } }
}

/// 窗口是否真的压到区域上：窗口四周有几像素看不见的边框，擦边不算
pub fn meets(w: RECT, d: RECT) -> bool { w.left + 10 < d.right && w.right - 10 > d.left && w.top + 2 < d.bottom && w.bottom - 10 > d.top }

/// 鼠标附近按余弦放大；返回每项宽度倍率。纯函数，便于测试
pub fn magnify(sizes: &[f32], mx: f32, amp: f32, mag: f32, range: f32) -> (Vec<f32>, f32) {
    let mut x = 0.0;
    let mut out = Vec::with_capacity(sizes.len());
    let (mut mapped, mut acc) = (None, 0.0);
    for &s in sizes {
        let d = ((x + s / 2.0 - mx) / range).abs().min(1.0);
        let f = (d * std::f32::consts::FRAC_PI_2).cos().powi(2);
        let k = 1.0 + amp * (mag - 1.0) * f;
        if mapped.is_none() && mx < x + s { mapped = Some(acc + (mx - x).max(0.0) * k + (mx - x).min(0.0)); }
        out.push(k);
        acc += s * k;
        x += s;
    }
    // 使鼠标下的点保持不动
    let off = mx - mapped.unwrap_or(acc + (mx - x));
    (out, off)
}

/// 固定的文件夹里有什么：文件夹在前，其余最近改过的在前
fn folder_menu(dir: &str) -> Vec<crate::popup::Mi> {
    use std::os::windows::fs::MetadataExt;
    let mut v: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten().take(2000).filter_map(|e| { let m = e.metadata().ok()?; (m.file_attributes() & 6 == 0).then(|| (!m.is_dir(), std::cmp::Reverse(m.last_write_time()), e.file_name().to_string_lossy().to_string(), e.path())) }).collect();
    v.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    let n = v.len();
    let mut o: Vec<_> = v.into_iter().take(16).map(|(file, _, name, p)| {
        let short: String = if name.chars().count() > 34 { name.chars().take(33).chain(['…']).collect() } else { name };
        popup::mi(&short, Act::Launch(p.to_string_lossy().into(), String::new())).hint(if file { "" } else { "›" })
    }).collect();
    if n == 0 { o.push(popup::mi(t!("dock.folder.empty"), Act::None)); }
    o.push(popup::sep());
    o.push(popup::mi(&if n > 16 { t!("dock.folder.more", n - 16) } else { t!("dock.folder.open").into() }, Act::Launch(dir.into(), String::new())));
    o
}

/// 标题里的未读数，如「(12) 收件箱」
pub fn unread(t: &str) -> Option<String> {
    let r = t.strip_prefix('(').or_else(|| t.strip_prefix('（'))?;
    let n: String = r.chars().take_while(|c| c.is_ascii_digit()).collect();
    let rest = &r[n.len()..];
    let plus = rest.starts_with('+');
    let rest = rest.trim_start_matches('+');
    (!n.is_empty() && n.len() < 5 && n != "0" && (rest.starts_with(')') || rest.starts_with('）'))).then(|| if plus || n.len() > 2 { "99+".into() } else { n })
}

impl App {
    /// 固定项 + 运行中的窗口 → Dock 条目
    pub fn sync_dock(&mut self) {
        self.home(|a| a.listers = a.find_listers());
        if self.cfg.show_bin { tasks::bin_async(self.ctl); }
        let tray_live = tray::live_entries();
        self.each(|a| a.sync_one(&tray_live));
        // 释放已关闭应用的图标；各屏的 Dock 共用一份缓存，都用不到的才释放
        let live: Vec<String> = self.rest.iter().map(|v| &v.dock).chain([&self.dock]).flat_map(|d| d.items.iter().map(|i| i.icon_key().into_owned())).collect();
        let store = self.on_pop(|a| a.panel_id().is_some()) || self.home(|a| a.prefs_mut().is_some_and(|p| p.page.as_deref() == Some(crate::store::PAGE)));
        self.icons.retain(|k| k.starts_with("bin:") || store && k.starts_with(crate::app::PIC) || live.iter().any(|l| l == k));
    }
    /// 托盘图标增减时只同步固定项的后台托盘态，避免闪烁/提示更新引起整栏重排
    pub fn sync_tray_dock(&mut self) {
        let tray_live = tray::live_entries();
        self.each(|a| {
            let mut hit = false;
            for i in a.dock.items.iter_mut().filter(|i| i.k == K::App && i.pinned && i.wins.is_empty() && !i.folder()) {
                let matched = (!a.wins.iter().any(|w| w.key == i.key))
                    .then(|| tray_live.iter().find(|(e, am)| tray::matches_key(&i.key, e, am)))
                    .flatten();
                let on = matched.is_some();
                let exe = matched.map(|(e, _)| e.as_str()).unwrap_or("");
                if i.tray != on || i.exe != exe {
                    i.tray = on;
                    i.exe = exe.into();
                    i.aumid = matched.map(|(_, am)| am.clone()).unwrap_or_default();
                    if on { a.dock.bounce.remove(&i.key); }
                    hit = true;
                }
            }
            if hit {
                a.dock.dirty = true;
                if a.cfg.has("tasks") { a.draw_bar(); }
            }
        });
    }
    fn sync_one(&mut self, tray_live: &[(String, String)]) {
        let mut old = std::mem::take(&mut self.dock.items);
        old.append(&mut self.dock.others);
        let mk = |k, name: &str, key: &str| Item { k, key: key.into(), name: name.into(), target: String::new(), args: String::new(), icon: String::new(), pinned: true, wins: vec![], exe: String::new(), aumid: String::new(), tray: false };
        let mut v = vec![];
        if self.cfg.apps_button { v.push(mk(K::Apps, t!("dock.apps"), "#apps")); }
        for p in &self.cfg.pins {
            let key = old.iter().find(|i| i.k == K::App && i.target == p.target).map(|i| i.key.clone()).unwrap_or_else(|| tasks::target_key(&p.target));
            v.push(Item { target: p.target.clone(), args: p.args.clone(), icon: p.icon.clone(), ..mk(K::App, &p.name, &key) });
        }
        let mut running = vec![];
        for w in self.wins.iter().filter(|w| self.lists(w)) {
            let hit = v.iter_mut().chain(running.iter_mut()).find(|i: &&mut Item| i.k == K::App && i.key == w.key);
            match hit {
                Some(i) => { i.wins.push(w.hwnd); if i.exe.is_empty() { i.exe = w.exe.clone(); i.aumid = w.aumid.clone(); } }
                None => {
                    let target = if w.aumid.contains('!') { format!("shell:AppsFolder\\{}", w.aumid) } else { w.exe.clone() };
                    let name = old.iter().find(|i| i.key == w.key).map(|i| i.name.clone())
                        .or_else(|| if w.key.contains('|') { Some(w.title.clone()) } else { tasks::display_name(&target) })
                        .filter(|s| !s.is_empty()).unwrap_or_else(|| w.title.clone());
                    running.push(Item { k: K::App, key: w.key.clone(), name, target, args: String::new(), icon: String::new(), pinned: false, wins: vec![w.hwnd], exe: w.exe.clone(), aumid: w.aumid.clone(), tray: false });
                }
            }
        }
        // 固定项没有可见窗口、但缩在系统托盘里运行：保持运行态并回填 exe，以便唤醒与亮起未读红点
        for i in v.iter_mut().filter(|i| i.k == K::App && i.pinned && i.wins.is_empty() && !i.folder()) {
            if !self.wins.iter().any(|w| w.key == i.key) {
                if let Some((exe, aumid)) = tray_live.iter().find(|(e, a)| tray::matches_key(&i.key, e, a)) {
                    i.tray = true;
                    i.exe = exe.clone();
                    if i.aumid.is_empty() { i.aumid = aumid.clone(); }
                }
            }
        }
        // 新出现的应用排在后面，已有的保持顺序
        running.sort_by_key(|r| old.iter().position(|o| o.key == r.key).unwrap_or(usize::MAX));
        for r in v.iter().chain(running.iter()) { if (!r.wins.is_empty() || r.tray) && old.iter().any(|o| o.key == r.key && o.wins.is_empty() && !o.tray) { self.dock.bounce.remove(&r.key); } }
        // 任务栏按窗口列出时，每个窗口都要有归属
        if !self.cfg.show_running && !(self.cfg.listing() && self.cfg.has("tasks")) { self.dock.others = std::mem::take(&mut running); }
        if !running.is_empty() { if !v.is_empty() { v.push(mk(K::Sep, "", "#sep1")); } v.extend(running); }
        // 设置窗口打开或最小化时占一个位置，点它还原
        if !self.away() && self.prefs_mut().is_some() { v.push(mk(K::Prefs, t!("dock.settings"), "#prefs")); }
        let plugs: Vec<Item> = self.plugins.at(plugin::Place::Dock).map(|p| Item { target: p.id.clone(), ..mk(K::Plug, &p.name, &format!("#plug:{}", p.id)) }).collect();
        if !plugs.is_empty() { if !v.is_empty() { v.push(mk(K::Sep, "", "#sep3")); } v.extend(plugs); }
        if self.cfg.show_bin {
            if !v.is_empty() { v.push(mk(K::Sep, "", "#sep2")); }
            self.dock.bin_full = tasks::bin_cached();
            v.push(mk(K::Bin, t!("dock.bin"), "#bin"));
        }
        // 单独设过图标的；其次是图标文件夹里同名的图片
        for i in v.iter_mut().filter(|i| i.k == K::App && i.icon.is_empty()) {
            let exe = if i.exe.is_empty() { &i.target } else { &i.exe };
            let stem = std::path::Path::new(exe).file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
            if let Some(f) = self.cfg.image(&i.key).or_else(|| self.cfg.image(&i.target)).or_else(|| self.pack.get(&i.name.to_lowercase()).or_else(|| self.pack.get(&stem)).map(String::as_str)) { i.icon = f.into(); }
        }
        if self.cfg.apps_end && v.first().is_some_and(|i| i.k == K::Apps) { let a = v.remove(0); if v.first().is_some_and(|i| i.k == K::Sep) { v.remove(0); } v.push(a); }
        self.dock.items = v;
        self.layout_dock();
    }

    pub fn layout_dock(&mut self) {
        if self.cfg.has("tasks") { self.draw_bar(); }
        let mut c = self.cfg.o;
        self.dock.pos = c.dock_pos;
        if !c.dock_on() { self.dock.rects.clear(); self.dock.mouse = None; self.dock.dirty = true; return; }
        // 沿着哪条边、从哪里开始、有多长
        let (a0, sw) = self.dock_span();
        let extra = |c: &Opts| if c.magnify { (c.mag_scale - 1.0) * c.icon * 4.0 } else { 0.0 };
        let width = |c: &Opts, d: &Dock| (d.base(c) + extra(c) + 2.0 * PAD + 40.0).max(260.0);
        // 太多图标时自动缩小，避免超出屏幕
        while width(&c, &self.dock) > sw && c.icon > 24.0 { c.icon -= 2.0; }
        self.dock.icon = c.icon;
        self.dock.gap = c.gap;
        let c = &c;
        let rest = Dock::rest(self.dock.base(c), c, sw);
        let w = width(c, &self.dock).max(rest + 24.0);
        // 名称气泡在底边时占高度，在两侧时占宽度
        let tip = if c.dock_pos == 0 { 44.0 } else if c.labels { 250.0 } else { 20.0 };
        let h = c.icon * if c.magnify { c.mag_scale } else { 1.0 } + PAD + FOOT + c.dock_h + c.margin + tip;
        let s = self.scale;
        let (pw, ph, len) = ((w.min(sw) * s).round() as i32, (h * s).round() as i32, (sw * s).round() as i32);
        // 底板在窗口内居中；靠边对齐时窗口可以略微伸出屏幕
        let side = (((pw as f32 / s - rest) / 2.0 - c.margin.max(4.0)) * s) as i32;
        let a = (a0 * s).round() as i32 + match c.align { 0 => -side, 2 => len - pw + side, _ => (len - pw) / 2 };
        let q = self.screen;
        let low = q.bottom - (c.bar_bot() * s).round() as i32;
        let at = |t: i32| match c.dock_pos { 0 => (q.left + a, low - t, pw, t), 1 => (q.left, q.top + a, t, pw), _ => (q.right - t, q.top + a, t, pw) };
        let (x, y, w, h) = at(ph);
        self.dock.surf.place(x, y, w, h);
        if c.autohide {
            let (x, y, w, h) = at(3);
            self.dock.sensor.place(x, y, w, h);
            self.dock.sensor.draw(&self.g, |g| g.fill(R::new(0.0, 0.0, 9999.0, 9999.0), 0.0, rgba(0, 0.02)));
        } else if self.dock.sensor.shown.get() { self.dock.sensor.show(false); }
        self.dock.dirty = true;
    }

    /// Dock 完全露出时占的屏幕区域（物理像素）
    pub fn dock_area(&self) -> RECT {
        let (s, q, d) = (self.scale, self.screen, &self.dock);
        let t = (d.reserve(&self.cfg) * s) as i32;
        let (a, n) = ((d.plate.x * s) as i32, (d.plate.w * s) as i32);
        match self.cfg.dock_pos {
            0 => { let b = q.bottom - (self.cfg.bar_bot() * s) as i32; RECT { left: d.surf.x + a, right: d.surf.x + a + n, top: b - t, bottom: b } }
            p => { let (l, r) = if p == 1 { (q.left, q.left + t) } else { (q.right - t, q.right) }; RECT { left: l, right: r, top: d.surf.y + a, bottom: d.surf.y + a + n } }
        }
    }
    /// Dock 所在边的可用范围：(起点, 长度)
    fn dock_span(&self) -> (f32, f32) {
        let (w, h) = ((self.screen.right - self.screen.left) as f32 / self.scale, (self.screen.bottom - self.screen.top) as f32 / self.scale);
        if self.cfg.dock_pos == 0 { (0.0, w) } else { (self.cfg.bar_top(), h - self.cfg.bar_total()) }
    }

    pub fn draw_dock(&mut self) {
        self.dock.dirty = false;
        if self.full { return; }
        if !self.cfg.dock_on() {
            for s in [&self.dock.surf, &self.dock.sensor, &self.dock.desk_l, &self.dock.desk_r] { if s.shown.get() { s.show(false); } }
            return;
        }
        let mut c = self.cfg.o;
        c.icon = self.dock.icon;
        let s = self.scale;
        let (w, h) = self.dock.dim();
        let pos = c.dock_pos;
        let out = move |r: R| Dock::out(pos, h, r);
        let (a0, span) = self.dock_span();
        let from = (if pos == 0 { self.screen.left - self.dock.surf.x } else { self.screen.top - self.dock.surf.y }) as f32 / s + a0;
        let slide = self.dock.hide * (h + 4.0);
        let ph = Dock::plate_h(&c);
        let py = h - c.margin - ph + slide;
        let foot = FOOT + c.dock_h / 2.0;
        if let Some(m) = self.dock.mouse { self.dock.last_x = m.0; }
        let sizes: Vec<f32> = self.dock.items.iter().map(|i| Dock::size(i.k, &c)).collect();
        let base: f32 = sizes.iter().sum();
        let half = Dock::rest(base, &c, span) / 2.0;
        // 底板拉长后图标也跟着靠边，而不是总在中间
        let left = match c.align { 0 => w / 2.0 - half + PAD, 2 => w / 2.0 + half - PAD - base, _ => (w - base) / 2.0 };
        let mx = (self.dock.last_x - left).clamp(0.0, base);
        let (ks, off) = magnify(&sizes, mx, self.dock.amp, c.mag_scale, c.icon * 2.8);
        let total: f32 = sizes.iter().zip(&ks).map(|(s, k)| s * k).sum();
        // 放大时不超出屏幕左右边缘
        let (lo, hi) = (from + PAD + 2.0, from + span - PAD - 2.0);
        let mut x = (left + off).min(hi - total).max(lo);
        let x0 = x;
        let mut rects = vec![];
        for (i, k) in ks.iter().enumerate() {
            let cw = sizes[i] * k;
            if self.dock.items[i].k == K::Sep { rects.push(R::new(x, py, cw, ph)); } else {
                let sz = c.icon * k;
                rects.push(R::new(x + (cw - sz) / 2.0, py + ph - foot - sz, sz, sz));
            }
            x += cw;
        }
        let (pl, pr) = ((x0 - PAD).min(w / 2.0 - half), (x + PAD).max(w / 2.0 + half));
        let plate = R::new(pl, py, pr - pl, ph);
        self.dock.rects = rects.clone();
        self.dock.plate = plate;
        let rad = ph * c.radius;
        self.dock.surf.liquid.set(c.style == crate::config::LIQUID);
        self.dock.surf.glass((self.dock.hide < 0.98 && c.style < CLEAR).then_some(out(plate)), rad, c.blur);
        let hover = self.dock.mouse.and_then(|m| self.dock.at(m.0, m.1));
        // 鼠标先落进底板上方阴影区并停住时，放大动画会把图标顶到光标下面；此时补挂悬停计时
        if self.cfg.previews && !self.full && !self.dock.armed
            && self.dock.drag.is_none() && self.dock.hover_mute.is_none()
            && hover.is_some_and(|i| self.dock.items[i].k == K::App && !self.dock.items[i].wins.is_empty())
            && (!live_cursor() || (self.dock.cursor_at() == hover && unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) >= 0 && GetAsyncKeyState(VK_RBUTTON.0 as i32) >= 0 }))
        {
            let cur_key = hover.map(|i| self.dock.items[i].key.as_str());
            let preview_open = matches!(self.pop, Some(Popup { kind: Kind::Preview(_), .. }));
            let preview_same = matches!(&self.pop, Some(Popup { kind: Kind::Preview(k), .. }) if cur_key == Some(k.as_str()));
            let other_pop = self.pop.is_some() && !preview_open;
            if !other_pop && !preview_same {
                self.dock.armed = true;
                self.untimer(T_LEAVE);
                self.timer(T_HOVER, if preview_open { 60 } else { 420 });
            }
        }
        let menu_open = self.pop.is_some();
        let tk = tray::TASKS.lock().unwrap().clone();
        let icon_px = ((c.icon * if c.magnify { c.mag_scale } else { 1.0 }) * self.max_scale()).ceil().max(64.0) as i32;
        let imgs: Vec<_> = self.dock.items.iter().map(|i| match i.k {
            K::App => self.icons.get(&i.icon_key(), if i.icon.is_empty() { &i.target } else { &i.icon }, i.wins.first().copied().unwrap_or(0), icon_px),
            K::Bin => self.builtin(if self.dock.bin_full { "#bin1" } else { "#bin" }).or_else(|| { let t = if self.dock.bin_full { "bin:1" } else { "bin:0" }; self.icons.get(t, t, 0, icon_px) }),
            K::Apps => self.builtin("#apps"),
            K::Prefs => self.builtin("#prefs"),
            _ => None,
        }).collect();
        if self.plugins.at(plugin::Place::Dock).any(|p| p.cover) {
            let d = &mut self.dock;
            if media::get(|n| if d.cover.as_ref().map(|c| c.0) != Some(n.rev) { d.cover = Some((n.rev, n.cover.as_ref().and_then(|(k, px)| self.g.bitmap(*k, px)))); }).is_none() { d.cover = None; }
        } else { self.dock.cover = None; }
        let plugins = &self.plugins.list;
        let (ox, oy) = (self.dock.surf.x - self.screen.left, self.dock.surf.y - self.screen.top);
        let Dock { surf, items, bounce, drag, cover, .. } = &mut self.dock;
        let (wins, flash, fg_win) = (&self.wins, &self.flash, self.fg);
        surf.draw(&self.g, |g| {
            if slide > h { return; }
            // 只留了壁纸底部的像素，两侧的 Dock 不做壁纸折射
            if pos == 0 { g.origin.set(Some((ox, oy, s))); }
            g.plate(out(plate), rad, (c.style, c.alpha));
            g.origin.set(None);
            for (i, it) in items.iter().enumerate() {
                let mut r = rects[i];
                if it.k == K::Sep {
                    g.fill(out(R::new(r.x + r.w / 2.0 - 0.5, py + 9.0, 1.0, ph - 18.0)), 0.0, g.line());
                    continue;
                }
                if let Some(t) = bounce.get(&it.key) {
                    let t = t.elapsed().as_secs_f32();
                    r.y -= (t * std::f32::consts::PI / 0.6).sin().abs() * c.icon * 0.38 * (1.0 - t / 2.2);
                }
                let mut op = if c.dim && it.k == K::App && it.wins.is_empty() && !it.tray && !it.folder() { 0.5 } else { 1.0 };
                if c.hover_box && !c.magnify && hover == Some(i) { g.fill(out(r.inset(-3.0)), c.icon * 0.26, g.hover()); }
                if let Some(d) = drag.as_ref().filter(|d| d.on && d.key == it.key) {
                    r.x = d.pos.0 - r.w / 2.0;
                    r.y = (d.pos.1 - r.h / 2.0).max(0.0);
                    op = 0.75;
                }
                let cx = r.x + r.w / 2.0;
                let r = out(r);
                if let (K::Apps | K::Prefs, Some(b)) = (it.k, &imgs[i]) { g.image(b, r, op); }
                else if it.k == K::Apps { apps_icon(g, r); }
                else if it.k == K::Prefs { prefs_icon(g, r); }
                else if it.k == K::Plug { if let Some(p) = plugins.iter().find(|p| p.id == it.target) { widget(g, r, p, cover.as_ref().and_then(|c| c.1.as_ref())); } }
                else if let Some(b) = &imgs[i] { g.image(b, r, op); }
                else {
                    // 图标还在加载或缺失：首字占位
                    g.fill(r.inset(r.w * 0.098), r.w * 0.22, rgba(0x8E8E93, 0.9));
                    let ch: String = it.name.chars().take(1).collect();
                    g.text(&ch, r, r.h * 0.45, true, Al::C, rgba(0xFFFFFF, 1.0));
                }
                // 运行指示点；前台应用更醒目；托盘驻留（如关闭主窗口后的微信/飞书）也保留小圆点
                let tray_alive = it.k == K::App && it.wins.is_empty() && (it.tray || { let e = item_exe(it); !e.is_empty() && crate::tray::has_for_app(&e) });
                if !it.wins.is_empty() || it.k == K::Prefs || tray_alive {
                    let on = it.wins.contains(&fg_win);
                    let q = out(R::new(cx, py + ph - c.dock_h / 2.0 - 4.6, 0.0, 0.0));
                    crate::bar::mark(g, &c, if c.dot_style == 0 { 1 } else { c.dot_style }, (q.x, q.y), c.icon * 0.72, on, pos != 0, false);
                }
                // 进度条
                let p = it.wins.iter().filter_map(|h| tk.get(h)).find(|t| t.state != 0);
                if let Some(p) = p {
                    let b = R::new(r.x + r.w * 0.12, r.y + r.h * 0.80, r.w * 0.76, 5.0);
                    g.fill(b, 2.5, rgba(0, 0.55));
                    let f = if p.state == 1 { 1.0 } else { (p.progress as f32 / 65534.0).clamp(0.03, 1.0) };
                    let col = match p.state { 4 => rgba(0xFF453A, 1.0), 8 => rgba(0xFFD60A, 1.0), _ => rgba(0x32D74B, 1.0) };
                    g.fill(R::new(b.x + 1.0, b.y + 1.0, (b.w - 2.0) * f, 3.0), 1.5, col);
                }
                // 角标：标题未读数 > 应用设置的叠加图标 / 请求注意
                let n = it.wins.iter().filter_map(|h| wins.iter().find(|w| w.hwnd == *h)).find_map(|w| unread(&w.title));
                let dot = it.wins.iter().any(|h| flash.contains(h) || tk.get(h).is_some_and(|t| t.overlay)) || crate::notify::waiting(&it.exe);
                if n.is_some() || dot {
                    let bh = (r.h * 0.34).clamp(13.0, 22.0);
                    let t = n.unwrap_or_default();
                    let bw = if t.is_empty() { bh * 0.62 } else { (g.width(&t, bh * 0.66, true) + bh * 0.55).max(bh) };
                    let bh = if t.is_empty() { bw } else { bh };
                    let b = R::new(r.x + r.w - bw * 0.8, r.y - bh * 0.1, bw, bh);
                    g.fill(b, bh / 2.0, rgba(0xFF3B30, 1.0));
                    g.text(&t, b, bh * 0.66, true, Al::C, rgba(0xFFFFFF, 1.0));
                }
            }
            // 名称气泡
            let tip = match drag.as_ref().filter(|d| d.on) {
                Some(d) if d.pos.1 < py - 24.0 => items.iter().position(|i| i.key == d.key && i.pinned).map(|i| (i, t!("dock.remove").to_string())),
                Some(_) => None,
                None => hover.filter(|_| !menu_open && c.labels).map(|i| (i, items[i].name.clone())),
            };
            if let Some((i, t)) = tip {
                let tw = g.width(&t, 13.0, false).min(if pos == 0 { 300.0 } else { 200.0 });
                let cx = (rects[i].x + rects[i].w / 2.0).clamp(tw / 2.0 + 16.0, (w - tw / 2.0 - 16.0).max(tw / 2.0 + 16.0));
                let q = out(rects[i]);
                let b = match pos {
                    0 => R::new(cx - tw / 2.0 - 11.0, (rects[i].y - 36.0).max(2.0), tw + 22.0, 26.0),
                    1 => R::new(q.x + q.w + 14.0, q.y + q.h / 2.0 - 13.0, tw + 22.0, 26.0),
                    _ => R::new((q.x - 36.0 - tw).max(2.0), q.y + q.h / 2.0 - 13.0, tw + 22.0, 26.0),
                };
                let q = g.soft(8.0).min(13.0);
                g.fill(b, q, if g.dark { rgba(0x323235, 0.96) } else { rgba(0xFAFAFC, 0.96) });
                g.stroke(b.inset(0.5), q, if g.dark { rgba(0xFFFFFF, 0.20) } else { rgba(0, 0.10) }, 0.8);
                g.text(&t, R::new(b.x + 11.0, b.y, tw + 1.0, b.h), 13.0, false, Al::L, g.fg());
            }
        });
        self.sync_dock_desk();
    }

    /// 同步 Dock 两侧透明点击热区（单击切换显示桌面/返回，右键打开 Dock 菜单）
    pub fn sync_dock_desk(&mut self) {
        let c = &self.cfg;
        if self.full || !c.dock_on() || c.autohide || !c.dock_desk || self.dock.plate.w <= 0.0 {
            self.dock.hide_desk();
            return;
        }
        if self.dock.moving(c) { return; }
        let (s, q) = (self.scale, self.screen);
        let rects = match c.dock_pos {
            0 => {
                let low = q.bottom - (c.bar_bot() * s).round() as i32;
                let band_h = (self.dock.reserve(c) * s).round() as i32;
                let band_y = low - band_h;
                let dl = self.dock.surf.x + (self.dock.plate.x * s).floor() as i32;
                let dr = self.dock.surf.x + ((self.dock.plate.x + self.dock.plate.w) * s).ceil() as i32;
                [
                    (q.left, band_y, (dl - 6 - q.left).max(0), band_h),
                    (dr + 6, band_y, (q.right - (dr + 6)).max(0), band_h),
                ]
            }
            p => {
                let band_w = (self.dock.reserve(c) * s).round() as i32;
                let band_x = if p == 1 { q.left } else { q.right - band_w };
                let top_b = q.top + (c.bar_top() * s).round() as i32;
                let bot_b = q.bottom - (c.bar_bot() * s).round() as i32;
                let dt = self.dock.surf.y + (self.dock.plate.x * s).floor() as i32;
                let db = self.dock.surf.y + ((self.dock.plate.x + self.dock.plate.w) * s).ceil() as i32;
                [
                    (band_x, top_b, band_w, (dt - 6 - top_b).max(0)),
                    (band_x, db + 6, band_w, (bot_b - (db + 6)).max(0)),
                ]
            }
        };
        let mut raised = false;
        for (surf, (x, y, w, h)) in [(&mut self.dock.desk_l, rects[0]), (&mut self.dock.desk_r, rects[1])] {
            if w > 4 && h > 4 {
                if (surf.x, surf.y, surf.w, surf.h) != (x, y, w, h) || !surf.shown.get() {
                    surf.place(x, y, w, h);
                    surf.draw(&self.g, |g| g.fill(R::new(0.0, 0.0, 9999.0, 9999.0), 0.0, rgba(0, 0.006)));
                    raised = true;
                }
            } else if surf.shown.get() {
                surf.show(false);
            }
        }
        if raised { self.dock.surf.raise(); }
    }

    // ---------- 交互 ----------

    pub fn dock_move(&mut self, x: i32, y: i32) {
        let p = self.dock.pt(x, y);
        let was = self.dock.mouse.and_then(|m| self.dock.at(m.0, m.1));
        self.dock.mouse = Some(p);
        self.dock.dirty = true;
        if let Some(d) = &mut self.dock.drag {
            d.pos = p;
            if !d.on && ((d.start.0 - p.0).abs() + (d.start.1 - p.1).abs()) > 8.0 { d.on = true; self.close_pop(); }
            if self.dock.drag.as_ref().is_some_and(|d| d.on) { self.reorder(); return; }
        }
        let now = self.dock.at(p.0, p.1);
        let cur_pt = if live_cursor() { cursor_pt() } else { (self.dock.surf.x + x, self.dock.surf.y + y) };
        let cur_key = now.map(|i| self.dock.items[i].key.as_str());
        let unmuted = should_clear_mute(self.dock.hover_mute.as_ref().map(|(k, pt)| (k.as_str(), *pt)), cur_key, cur_pt, true);
        if unmuted { self.dock.hover_mute = None; }
        let has_win = now.is_some_and(|i| self.dock.items[i].k == K::App && !self.dock.items[i].wins.is_empty());
        let preview_open = matches!(self.pop, Some(Popup { kind: Kind::Preview(_), .. }));
        let preview_same = matches!(&self.pop, Some(Popup { kind: Kind::Preview(k), .. }) if cur_key == Some(k.as_str()));
        let other_pop = self.pop.is_some() && !preview_open;
        let muted = self.dock.hover_mute.is_some();
        match hover_move_act(was, now, has_win, self.cfg.previews, preview_open, preview_same, other_pop, self.dock.armed, muted, unmuted) {
            HoverAct::Arm => { self.dock.armed = true; self.untimer(T_LEAVE); self.timer(T_HOVER, 420); }
            HoverAct::Switch => { self.untimer(T_LEAVE); self.hover_preview(); }
            HoverAct::Leave => { self.dock.armed = false; self.untimer(T_HOVER); self.timer(T_LEAVE, 220); }
            HoverAct::Cancel => { self.dock.armed = false; self.untimer(T_HOVER); }
            HoverAct::None => {}
        }
    }

    pub fn hover_preview(&mut self) {
        if !self.cfg.previews || self.full || self.dock.drag.is_some() || self.bar.hold.is_some() || self.tray_drag.is_some() { return; }
        let live = live_cursor();
        if live && unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0 || GetAsyncKeyState(VK_RBUTTON.0 as i32) < 0 } { return; }
        if self.pop.as_ref().is_some_and(|p| !matches!(p.kind, Kind::Preview(_))) { return; }
        if live && matches!(self.bar.hover, Some(Hit::Task(_) | Hit::Win(_))) && !self.bar.cursor_over() {
            self.bar.hover = None;
            self.draw_bar();
        }
        let i = match &self.bar.hover {
            Some(h @ (Hit::Task(_) | Hit::Win(_))) => self.bar_item(h),
            _ => if live {
                let at = self.dock.cursor_at();
                if at.is_none() {
                    if !self.dock.cursor_over() {
                        self.dock.hover_mute = None;
                        if self.dock.mouse.is_some() { self.dock.mouse = None; self.dock.dirty = true; }
                    }
                    return;
                }
                at
            } else {
                self.dock.mouse.and_then(|m| self.dock.at(m.0, m.1))
            },
        };
        let Some(i) = i else { return };
        let it = &self.dock.items[i];
        if let Some((mkey, mpt)) = &self.dock.hover_mute {
            let dist = if live { let pt = cursor_pt(); (pt.0 - mpt.0).abs() + (pt.1 - mpt.1).abs() } else { MUTE_MOVE_PX };
            if it.key == *mkey || dist < MUTE_MOVE_PX { return; }
        }
        if it.k != K::App || it.wins.is_empty() { if self.pop.is_some() { self.close_pop(); } return; }
        if matches!(&self.pop, Some(Popup { kind: Kind::Preview(k), .. }) if *k == it.key) { return; }
        let at = self.above(i);
        self.open(Kind::Preview(it.key.clone()), at);
    }

    /// Dock 第 i 项上方的弹出位置（屏幕逻辑坐标）
    pub fn above(&self, i: usize) -> At {
        let s = self.scale;
        // 从任务栏上打开，或者没有 Dock
        let on_bar = matches!(self.bar.hover, Some(Hit::Task(_) | Hit::Win(_) | Hit::Start));
        if on_bar || !self.cfg.dock_on() {
            if self.dock.items[i].k == K::Apps { return self.start_at(); }
            let r = self.task_rect(i);
            return At::Mid(if r.w > 0.0 { r.x + r.w / 2.0 } else { (self.screen.right - self.screen.left) as f32 / s / 2.0 });
        }
        let off = 6.0 + self.dock.icon * if self.cfg.magnify { self.cfg.mag_scale } else { 1.0 } + PAD + FOOT + self.cfg.dock_h / 2.0 + self.cfg.margin;
        // 从底部 Dock 点「应用程序」打开时水平居中于屏幕和 Dock 正上方
        if self.dock.items[i].k == K::Apps && self.dock.pos == 0 {
            let sw = (self.screen.right - self.screen.left) as f32 / s;
            return At::Above(sw / 2.0, off + self.cfg.bar_bot());
        }
        self.along(self.dock.center(i), off)
    }
    /// Dock 上 x 处、离屏幕边缘 off 的弹出位置
    fn along(&self, x: f32, off: f32) -> At {
        let (dx, dy) = ((self.dock.surf.x - self.screen.left) as f32 / self.scale, (self.dock.surf.y - self.screen.top) as f32 / self.scale);
        match self.dock.pos { 0 => At::Above(dx + x, off + self.cfg.bar_bot()), p => At::Beside(dy + x, off, p == 2) }
    }

    fn reorder(&mut self) {
        let Some(d) = &self.dock.drag else { return };
        let Some(from) = self.dock.items.iter().position(|i| i.key == d.key) else { return };
        if self.dock.items[from].k != K::App || d.pos.1 < self.dock.top() - 30.0 { return; }
        // 只在同一区段内交换；未固定的应用拖进固定区即固定
        let to = self.dock.rects.iter().position(|r| d.pos.0 >= r.x && d.pos.0 < r.x + r.w);
        if let Some(to) = to { self.shift_item(from, to); }
    }
    /// 把一项挪到另一项的位置
    pub fn shift_item(&mut self, from: usize, to: usize) {
        if to == from || self.dock.items[to].k != K::App || self.dock.items[from].k != K::App { return; }
        let pin = self.dock.items[to].pinned;
        // 固定项不会因为划过「运行中」区域而被取消固定（向上拖出 Dock 才是移除）
        if self.dock.items[from].pinned && !pin { return; }
        let mut it = self.dock.items.remove(from);
        it.pinned = pin;
        self.dock.items.insert(to, it);
    }

    pub fn dock_down(&mut self, b: u8, x: i32, y: i32) {
        let p = self.dock.pt(x, y);
        let i = self.dock.at(p.0, p.1);
        self.untimer(T_HOVER);
        self.dock.armed = false;
        if let Some(i) = i {
            self.dock.hover_mute = Some((self.dock.items[i].key.clone(), cursor_pt()));
        }
        // 按下时面板就会收起；记住它属于谁，松开时不要又打开
        self.pressed = match &self.pop { Some(Popup { kind: Kind::Apps, .. }) => "#apps".into(), Some(Popup { kind: Kind::Menu(_) | Kind::Monitor | Kind::Panel(_), .. }) => self.pop_from.clone(), _ => String::new() };
        if !matches!(self.pop, Some(Popup { kind: Kind::Preview(_), .. })) || b == 1 { self.close_pop(); }
        if b == 0 {
            if let Some(i) = i {
                self.dock.drag = Some(Drag { key: self.dock.items[i].key.clone(), start: p, pos: p, on: false });
                unsafe { SetCapture(self.dock.surf.hwnd); }
            }
        }
    }

    pub fn dock_up(&mut self, b: u8, x: i32, y: i32) {
        unsafe { let _ = ReleaseCapture(); }
        let p = self.dock.pt(x, y);
        if let Some(d) = self.dock.drag.take() {
            if d.on {
                self.untimer(T_HOVER);
                self.dock.armed = false;
                self.dock.hover_mute = Some((d.key.clone(), cursor_pt()));
                if p.1 < self.dock.top() - 24.0 { self.cfg.pins.retain(|q| self.dock.items.iter().any(|i| i.key != d.key && i.target == q.target)); } else { self.save_pins(); }
                self.cfg.save();
                self.sync_dock();
                if !self.dock.plate.has(p.0, p.1) { self.dock.mouse = None; }
                return;
            }
        }
        let Some(i) = self.dock.at(p.0, p.1) else {
            // 空白处右键：Dock 自身的菜单
            if b == 1 && self.dock.plate.has(p.0, p.1) {
                let at = self.along(p.0, self.dock.reserve(&self.cfg));
                self.open(Kind::Menu(self.dock_self_menu()), at);
            }
            return;
        };
        self.untimer(T_HOVER);
        self.dock.armed = false;
        self.dock.hover_mute = Some((self.dock.items[i].key.clone(), cursor_pt()));
        match b {
            1 => { let m = self.dock_menu(i); let at = self.above(i); self.open(Kind::Menu(m), at); }
            2 => self.dock_middle(i),
            _ => self.dock_click(i),
        }
    }
    pub fn dock_middle(&mut self, i: usize) {
        let it = self.dock.items[i].clone();
        match self.cfg.middle {
            _ if it.k != K::App => {}
            0 => self.start_app(&it),
            1 => if let Some(h) = self.mru.iter().find(|h| it.wins.contains(h)).or(it.wins.first()) { self.win_close(*h) },
            _ => {}
        }
    }

    pub fn save_pins(&mut self) {
        self.cfg.pins = self.dock.items.iter().filter(|i| i.k == K::App && i.pinned && !i.target.is_empty()).map(|i| Pin { name: i.name.clone(), target: i.target.clone(), args: i.args.clone(), icon: i.icon.clone() }).collect();
    }

    /// 设置自定义图标；空字符串恢复默认。key 是 Dock 条目、应用面板的目标，或 # 开头的内置图标
    pub fn set_icon(&mut self, key: &str, file: String) {
        let old = self.cfg.clone();
        // Dock 与应用面板用不同的标识指同一个应用，一起改
        let mut keys = vec![key.to_string()];
        if !key.starts_with('#') {
            if key.starts_with(crate::launcher::PREFIX) { keys.push(tasks::target_key(key)); }
            let name = self.dock.items.iter().find(|i| keys.contains(&i.key)).map(|i| i.name.clone());
            if let Some(n) = name { keys.extend(APPS.lock().unwrap().iter().filter(|a| a.name == n).map(|a| a.target.clone())); }
            for p in self.cfg.pins.iter_mut() { if self.dock.items.iter().any(|i| i.target == p.target && keys.contains(&i.key)) { p.icon.clear(); } }
        }
        keys.sort();
        keys.dedup();
        for k in &keys { self.cfg.set_image(k, &file); }
        self.icons.forget(&file);
        self.apply(&old);
    }
    /// 内置图标（原图，不套圆角方块）
    pub fn builtin(&self, k: &str) -> Option<windows::Win32::Graphics::Direct2D::ID2D1Bitmap> { self.cfg.image(k).and_then(|f| self.icons.raw(f)) }
    /// 顶栏内置模板图标（单色 PNG 自动按前景色着色，彩色 PNG 保留原色）
    pub fn builtin_tpl(&self, k: &str, c: crate::gfx::C) -> Option<windows::Win32::Graphics::Direct2D::ID2D1Bitmap> { self.cfg.image(k).and_then(|f| self.icons.template(&self.g, f, c)) }
    /// 统一触发自定义动作：tray: / tray-right: / keys: / :clock / :notes
    pub fn trigger_custom_action(&mut self, spec: &str, rect: Option<RECT>) -> bool {
        let s = spec.trim();
        if s == ":clock" {
            let w = (self.screen.right - self.screen.left) as f32 / self.scale;
            let r = self.bar.rect(&Hit::Clock);
            let x = if r.w > 0.0 { r.x + r.w } else { w - 8.0 };
            self.toggle(Kind::Clock, At::BelowRight(x));
            return true;
        }
        if s == ":notes" {
            self.open_notes();
            return true;
        }
        if let Some(rest) = s.strip_prefix("keys:") {
            let (combo, fallback) = rest.split_once('|').unwrap_or((rest, ""));
            let fallback = fallback.trim();
            self.close_pop();
            if !fallback.is_empty() && !proc_running(fallback) {
                crate::tasks::launch(fallback, "");
                return true;
            }
            let vks = parse_key_combo(combo.trim());
            if !vks.is_empty() {
                crate::tasks::keys(&vks);
                return true;
            }
            if !fallback.is_empty() {
                crate::tasks::launch(fallback, "");
                return true;
            }
            return false;
        }
        let (btn, rest) = if let Some(r) = s.strip_prefix("tray-right:") { (1u8, r) }
            else if let Some(r) = s.strip_prefix("tray:") { (0u8, r) }
            else { return false };
        let (exe, fallback) = rest.split_once('|').unwrap_or((rest, ""));
        let exe = exe.trim();
        let fallback = fallback.trim();
        self.close_pop();
        if let Some((hw, uid)) = crate::tray::find_by_exe(exe, rect) {
            self.tray_click(hw, uid, btn);
            return true;
        }
        if !fallback.is_empty() {
            crate::tasks::launch(fallback, "");
            return true;
        }
        false
    }

    /// 滚轮在同一应用的窗口间切换
    pub fn dock_wheel(&mut self, d: i32) {
        if !self.cfg.wheel || self.dock.wheel.elapsed().as_millis() < 160 { return; }
        let Some(i) = self.dock.mouse.and_then(|m| self.dock.at(m.0, m.1)) else { return };
        let w = &self.dock.items[i].wins;
        if w.is_empty() { return; }
        let n = w.len();
        let to = match w.iter().position(|h| *h == self.fg) { Some(k) => (k + if d < 0 { 1 } else { n - 1 }) % n, None => 0 };
        self.dock.wheel = Instant::now();
        self.win_show(w[to]);
    }

    pub fn start_app(&mut self, it: &Item) {
        if self.cfg.bounce { self.dock.bounce(&it.key); }
        let k = it.key.clone();
        self.home(|a| a.pending_launch = Some((k, a.fg, Instant::now())));
        tasks::launch(&it.target, &it.args);
    }

    pub fn dock_click(&mut self, i: usize) {
        let it = self.dock.items[i].clone();
        match it.k {
            K::Apps | K::Plug if self.pressed == it.key => {}
            K::Apps => { let at = self.above(i); self.toggle(Kind::Apps, at); }
            K::Bin => { self.close_pop(); tasks::launch("shell:RecycleBinFolder", ""); }
            K::Sep => {}
            K::Prefs => { self.close_pop(); self.prefs_click(); }
            K::Plug if self.plugins.list.iter().any(|p| p.id == it.target && p.panel == "monitor") => { let at = self.above(i); self.open_monitor(at); self.pop_from = it.key; }
            K::Plug if self.plugins.list.iter().any(|p| p.id == it.target && p.panel == "custom") => { let at = self.above(i); self.open_panel(&it.target, at); self.pop_from = it.key; }
            K::Plug => { let (m, at) = (self.dock_menu(i), self.above(i)); self.toggle(Kind::Menu(m), at); self.pop_from = it.key; }
            K::App if self.cfg.stack && it.folder() => {
                if self.pressed == it.key { return; }
                let (m, at) = (folder_menu(&it.target), self.above(i));
                self.toggle(Kind::Menu(m), at);
                self.pop_from = it.key;
            }
            K::App => {
                self.close_pop();
                let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
                let tray_hit = (it.wins.is_empty() && !self.wins.iter().any(|w| w.key == it.key))
                    .then(|| {
                        tray::target_for(&it.key).or_else(|| {
                            let exe = item_exe(&it);
                            (!exe.is_empty()).then(|| crate::tray::find_all_for_app(&exe).into_iter().next().map(|(h, u, _)| (h, u))).flatten()
                        })
                    })
                    .flatten();
                let act = !it.wins.is_empty() && it.wins.contains(&self.fg) && !unsafe { IsIconic(tasks::hw(self.fg)) }.as_bool();
                let prev = self.dock.last_click.as_ref().filter(|(k, _, _)| *k == it.key).map(|(_, kind, t)| (*kind, t.elapsed().as_millis()));
                match decide_click(it.wins.len(), act, tray_hit.is_some(), shift, self.cfg.click_min, prev) {
                    ClickAct::Launch => {
                        if !shift { self.dock.last_click = Some((it.key.clone(), ClickKind::Launch, Instant::now())); }
                        self.start_app(&it);
                    }
                    ClickAct::TrayWake => if let Some((h, u)) = tray_hit {
                        self.dock.last_click = Some((it.key.clone(), ClickKind::Wake, Instant::now()));
                        self.tray_click(h, u, 0);
                    },
                    ClickAct::Min => {
                        self.dock.last_click = Some((it.key.clone(), ClickKind::Min, Instant::now()));
                        self.win_min(self.fg);
                    }
                    ClickAct::Cycle => {
                        // 已激活的多窗口应用连续点击直接轮切，不加延迟
                        self.dock.last_click = None;
                        let k = it.wins.iter().position(|h| *h == self.fg).unwrap_or(0);
                        self.win_show(it.wins[(k + 1) % it.wins.len()]);
                    }
                    ClickAct::Show => {
                        let h = self.mru.iter().find(|h| it.wins.contains(h)).or(it.wins.first()).copied();
                        if let Some(h) = h {
                            self.dock.last_click = Some((it.key.clone(), ClickKind::Wake, Instant::now()));
                            self.win_show(h);
                        }
                    }
                    ClickAct::Ignore => {}
                }
            }
        }
    }

    /// 从别处（标题栏按钮等）操作的窗口：用它所在屏上的图标，那里没有就找别的屏
    pub fn spot_out(&mut self, h: isize) -> crate::fx::Spot {
        let has = |d: &Dock| d.items.iter().any(|i| i.wins.contains(&h));
        let m = crate::view::mon_of(h);
        let i = self.home(|a| match a.rest.iter().position(|v| v.mon == m) {
            Some(i) if has(&a.rest[i].dock) => Some(i),
            _ if has(&a.dock) => None,
            _ => a.rest.iter().position(|v| has(&v.dock)),
        });
        self.at_view(i, |a| a.spot(h))
    }
    /// 从这块屏的 Dock、顶栏上操作的窗口
    pub fn spot_here(&mut self, h: isize) -> crate::fx::Spot { if self.dock.items.iter().any(|i| i.wins.contains(&h)) { self.spot(h) } else { self.spot_out(h) } }
    /// 窗口对应的 Dock 图标中心（屏幕物理像素）；没有图标时用 Dock 中间，Dock 隐藏时用屏幕底边
    fn spot(&self, h: isize) -> crate::fx::Spot {
        let s = self.scale;
        let i = self.dock.items.iter().position(|i| i.wins.contains(&h));
        if !self.cfg.dock_on() && !self.cfg.bar_on() { return crate::fx::Spot { x: (self.screen.left + self.screen.right) as f32 / 2.0, y: self.screen.bottom as f32, w: 30.0 * s }; }
        if !self.cfg.dock_on() {
            // 只有任务栏：收进任务图标；没放任务图标时收到栏的中间
            let b = &self.bar.surf;
            let r = Some(self.bar.rect(&Hit::Win(h))).filter(|r| r.w > 0.0).or(i.map(|i| self.task_rect(i))).unwrap_or_default();
            let x = if r.w > 0.0 { b.x as f32 + (r.x + r.w / 2.0) * s } else { b.x as f32 + b.w as f32 / 2.0 };
            let y = if self.cfg.low() { b.y as f32 + b.h as f32 / 2.0 } else { self.screen.bottom as f32 };
            return crate::fx::Spot { x, y, w: 30.0 * s };
        }
        let r = i.and_then(|i| self.dock.rects.get(i)).copied().unwrap_or(R::new(self.dock.plate.x + self.dock.plate.w / 2.0 - 20.0, self.dock.plate.y, 40.0, self.dock.plate.h));
        let q = Dock::out(self.dock.pos, self.dock.dim().1, r);
        let y = if self.dock.hide > 0.5 && self.dock.pos == 0 { self.screen.bottom as f32 } else { self.dock.surf.y as f32 + (q.y + q.h / 2.0) * s };
        crate::fx::Spot { x: self.dock.surf.x as f32 + (q.x + q.w / 2.0) * s, y, w: r.w * s * 0.8 }
    }

    pub fn dock_drop(&mut self, files: Vec<String>, x: i32, y: i32) {
        let x = self.dock.pt(x, y).0;
        let g = self.dock.gap / 2.0;
        let i = self.dock.rects.iter().position(|r| x >= r.x - g && x < r.x + r.w + g);
        self.dock.mouse = None;
        self.dock.dirty = true;
        let it = i.map(|i| self.dock.items[i].clone());
        match it {
            Some(it) if it.k == K::Bin => tasks::recycle(&files, self.ctl),
            Some(it) if it.k == K::App && !files.iter().all(|f| is_app(f)) && !it.target.starts_with("shell:") => {
                for f in &files { tasks::launch(&it.target, &format!("\"{f}\"")); }
            }
            _ => {
                for f in files.iter().filter(|f| can_pin(f)) {
                    if self.cfg.pins.iter().any(|p| p.target == *f) { continue; }
                    let p = std::path::Path::new(f);
                    let name = if p.is_dir() { p.file_name() } else { p.file_stem() }.map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| f.clone());
                    self.cfg.pins.push(Pin { name, target: f.clone(), ..Default::default() });
                }
                self.cfg.save();
                self.sync_dock();
            }
        }
    }
}

fn is_app(f: &str) -> bool { let l = f.to_lowercase(); l.ends_with(".lnk") || l.ends_with(".exe") }
/// 除应用外，文件夹和网址快捷方式也能固定
pub fn can_pin(f: &str) -> bool { is_app(f) || f.to_lowercase().ends_with(".url") || std::path::Path::new(f).is_dir() }

/// Dock 小组件：封面 / 环形进度 / 图标加文字 / 大字加小字
fn widget(g: &Gfx, r: R, p: &plugin::Plugin, cover: Option<&windows::Win32::Graphics::Direct2D::ID2D1Bitmap>) {
    let q = r.inset(r.w * 0.05);
    let rad = q.w * 0.23;
    if p.cover {
        if let Some(b) = cover { g.image_round(b, q, rad); return g.stroke(q.inset(0.5), rad, rgba(0xFFFFFF, 0.25), 1.0); }
    }
    g.fill(q, rad, rgba(0x1C1C1E, 0.94));
    g.stroke(q.inset(0.5), rad, rgba(0xFFFFFF, 0.16), 1.0);
    let white = rgba(0xFFFFFF, 1.0);
    let c = p.bar.color.map(|c| rgba(c, 1.0)).unwrap_or(g.accent);
    let (t, cx, cy) = (&p.bar.text, q.x + q.w / 2.0, q.y + q.h / 2.0);
    // 文字按宽度缩小，保证放得下
    let fit = |s: &str, size: f32, w: f32| { let tw = g.width(s, 20.0, true) * size / 20.0; if tw > w { size * w / tw } else { size } };
    if let Some(v) = p.bar.value {
        let c = if p.bar.color.is_none() && v >= 85 { rgba(0xFF453A, 1.0) } else { c };
        let (rr, w) = (q.w * 0.37, q.w * 0.085);
        g.ring(cx, cy, rr, w, 1.0, rgba(0x3A3A3C, 1.0));
        g.ring(cx, cy, rr, w, v as f32 / 100.0, c);
        g.text(t, q, fit(t, q.h * 0.25, q.w * 0.56), true, Al::C, white);
    } else if !p.sub.is_empty() {
        g.text(&p.sub, R::new(q.x, q.y + q.h * 0.10, q.w, q.h * 0.30), fit(&p.sub, q.h * 0.20, q.w * 0.88), true, Al::C, c);
        g.text(t, R::new(q.x, q.y + q.h * 0.38, q.w, q.h * 0.46), fit(t, q.h * 0.36, q.w * 0.88), true, Al::C, white);
    } else {
        let ic = if p.bar.icon != 0 { p.bar.icon } else if p.cover { 0xE8D6 } else { 0xEA86 };
        if t.is_empty() { return g.glyph(ic, q, q.h * 0.44, white); }
        g.glyph(ic, R::new(q.x, q.y + q.h * 0.10, q.w, q.h * 0.42), q.h * 0.30, c);
        g.text(t, R::new(q.x, q.y + q.h * 0.52, q.w, q.h * 0.36), fit(t, q.h * 0.23, q.w * 0.86), true, Al::C, white);
    }
}

/// DeskGlaze 的标志：渐变底上一块玻璃和三个圆角图标，与系统的灰色齿轮区分开
/// 解析 Dock 条目对应的真实 exe 路径（优先 it.exe，其次 .lnk 目标，其次非 shell: 的 target）
pub fn item_exe(it: &Item) -> String {
    if !it.exe.is_empty() { return it.exe.clone(); }
    if it.target.to_lowercase().ends_with(".lnk") {
        if let Some((exe, _)) = crate::tasks::resolve_link(&it.target) {
            if !exe.is_empty() { return exe; }
        }
    }
    if !it.target.is_empty() && !it.target.starts_with("shell:") { return it.target.clone(); }
    String::new()
}

fn proc_running(path_or_name: &str) -> bool {
    let want = path_or_name.rsplit(['\\', '/']).next().unwrap_or(path_or_name).trim().to_lowercase();
    if want.is_empty() { return false; }
    unsafe {
        let mut pids = [0u32; 2048];
        let mut bytes = 0u32;
        if windows::Win32::System::ProcessStatus::EnumProcesses(pids.as_mut_ptr(), size_of_val(&pids) as u32, &mut bytes).is_err() { return false; }
        let n = (bytes as usize / size_of::<u32>()).min(pids.len());
        for &pid in &pids[..n] {
            if pid == 0 { continue; }
            if let Some(exe) = crate::tasks::exe_of(pid) {
                let base = exe.rsplit(['\\', '/']).next().unwrap_or("").to_lowercase();
                if base == want { return true; }
            }
        }
        false
    }
}

pub fn parse_key_combo(combo: &str) -> Vec<VIRTUAL_KEY> {
    let mut out = vec![];
    for part in combo.split('+').map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()) {
        let vk = match part.as_str() {
            "ctrl" | "control" => Some(VK_CONTROL),
            "alt" | "menu" => Some(VK_MENU),
            "shift" => Some(VK_SHIFT),
            "win" | "super" => Some(VK_LWIN),
            "space" => Some(VK_SPACE),
            "enter" | "return" => Some(VK_RETURN),
            "esc" | "escape" => Some(VK_ESCAPE),
            "tab" => Some(VK_TAB),
            s if s.len() == 1 && s.as_bytes()[0].is_ascii_alphanumeric() => Some(VIRTUAL_KEY(s.as_bytes()[0].to_ascii_uppercase() as u16)),
            s if s.starts_with('f') => s[1..].parse::<u16>().ok().filter(|n| (1..=12).contains(n)).map(|n| VIRTUAL_KEY(VK_F1.0 + n - 1)),
            _ => None,
        };
        if let Some(v) = vk { out.push(v); }
    }
    out
}

pub fn prefs_icon(g: &Gfx, r: R) {
    let q = r.inset(r.w * 0.098);
    let rad = q.w * 0.23;
    let n = 14;
    let mix = |t: f32| { let f = |a: f32, b: f32| a + (b - a) * t; C { r: f(0.27, 0.49), g: f(0.75, 0.30), b: f(0.98, 0.96), a: 1.0 } };
    // 逐条画出上下渐变，每条都是完整圆角方块的一段
    for i in 0..n {
        let h = q.h / n as f32;
        g.clip(Some(R::new(q.x, q.y + h * i as f32, q.w, h + 0.5)));
        g.fill(q, rad, mix(i as f32 / (n - 1) as f32));
        g.clip(None);
    }
    let u = q.w / 100.0;
    let p = R::new(q.x + 14.0 * u, q.y + 47.0 * u, 72.0 * u, 34.0 * u);
    g.fill(p, 11.0 * u, rgba(0xFFFFFF, 0.36));
    g.stroke(p.inset(0.4), 11.0 * u, rgba(0xFFFFFF, 0.85), (1.6 * u).max(0.6));
    for i in 0..3 { g.fill(R::new(p.x + (7.0 + i as f32 * 20.5) * u, p.y + 8.0 * u, 17.0 * u, 17.0 * u), 5.0 * u, rgba(0xFFFFFF, 1.0)); }
    g.fill(R::new(q.x + 14.0 * u, q.y + 20.0 * u, 72.0 * u, 11.0 * u), 5.5 * u, rgba(0xFFFFFF, 0.55));
}

pub fn apps_icon(g: &Gfx, r: R) {
    let q = r.inset(r.w * 0.098);
    g.fill(q, q.w * 0.23, rgba(0xDADDE3, 1.0));
    g.fill(R::new(q.x, q.y, q.w, q.h * 0.5), q.w * 0.23, rgba(0xF1F3F6, 0.7));
    let c = [0xFF5F57, 0xFEBC2E, 0x28C840, 0x0A84FF, 0xBF5AF2, 0xFF9F0A, 0x64D2FF, 0xFF375F, 0x30D158];
    let u = q.w / 13.0;
    for (i, c) in c.iter().enumerate() {
        let (a, b) = ((i % 3) as f32, (i / 3) as f32);
        g.fill(R::new(q.x + u * (2.0 + a * 3.25), q.y + u * (2.0 + b * 3.25), u * 2.5, u * 2.5), u * 0.7, rgba(*c, 1.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overlap() {
        let r = |a, b, c, d| RECT { left: a, top: b, right: c, bottom: d };
        let d = r(900, 1500, 1500, 1600);
        assert!(meets(r(-8, -8, 2568, 1608), d) && meets(r(1000, 800, 1400, 1530), d));
        // 并排在旁边、在上方、只有隐形边框擦到的都不算
        assert!(!meets(r(0, 800, 908, 1600), d) && !meets(r(1000, 100, 1400, 1501), d));
    }
    #[test]
    fn magnify_keeps_point_under_mouse() {
        let s = [54.0; 8];
        for mx in [0.0, 27.0, 100.0, 216.0, 431.0] {
            let (k, off) = magnify(&s, mx, 1.0, 1.6, 134.0);
            // 将鼠标下的基准点映射回放大后坐标，应当不变
            let (mut x, mut a, mut hit) = (0.0, off, None);
            for (i, z) in s.iter().enumerate() {
                if mx >= x && mx < x + z { hit = Some(a + (mx - x) * k[i]); }
                x += z;
                a += z * k[i];
            }
            assert!((hit.unwrap() - mx).abs() < 0.01, "{mx}");
        }
        let (k, off) = magnify(&s, 100.0, 0.0, 1.6, 134.0);
        assert!(k.iter().all(|k| *k == 1.0) && off.abs() < 0.001);
    }
    #[test]
    fn titles() {
        assert_eq!(unread("(12) 收件箱").as_deref(), Some("12"));
        assert_eq!(unread("(99+) Chat").as_deref(), Some("99+"));
        assert_eq!(unread("(草稿) a"), None);
        assert_eq!(unread("报告 (2)"), None);
    }
    #[test]
    fn dock_click_tray_and_double_click_guard() {
        // 缩进托盘的后台应用：优先唤醒托盘，Shift 仍可强制新开
        assert_eq!(decide_click(0, false, true, false, true, None), ClickAct::TrayWake);
        assert_eq!(decide_click(0, false, true, true, true, Some((ClickKind::Wake, 100))), ClickAct::Launch);
        // 双击托盘应用：窗口还没出来前忽略第 2 下，防止反复切换显示/隐藏；窗口已秒开则不立刻最小化
        assert_eq!(decide_click(0, false, true, false, true, Some((ClickKind::Wake, 200))), ClickAct::Ignore);
        assert_eq!(decide_click(1, true, true, false, true, Some((ClickKind::Wake, 200))), ClickAct::Ignore);
        assert_eq!(decide_click(0, false, true, false, true, Some((ClickKind::Wake, WAKE_GUARD_MS))), ClickAct::TrayWake);

        // 未运行应用：双击防重入，超时后允许再次启动
        assert_eq!(decide_click(0, false, false, false, true, None), ClickAct::Launch);
        assert_eq!(decide_click(0, false, false, false, true, Some((ClickKind::Launch, 250))), ClickAct::Ignore);
        assert_eq!(decide_click(0, false, false, false, true, Some((ClickKind::Launch, LAUNCH_GUARD_MS))), ClickAct::Launch);
        // 启动极快的应用双击第 2 下时已成前台：不立刻最小化
        assert_eq!(decide_click(1, true, false, false, true, Some((ClickKind::Launch, 250))), ClickAct::Ignore);

        // 后台单窗口：第 1 下唤起，第 2 下在双击间隔内不最小化；超过间隔再点正常最小化
        assert_eq!(decide_click(1, false, false, false, true, None), ClickAct::Show);
        assert_eq!(decide_click(1, true, false, false, true, Some((ClickKind::Wake, 180))), ClickAct::Ignore);
        assert_eq!(decide_click(1, false, false, false, true, Some((ClickKind::Wake, 180))), ClickAct::Ignore);
        assert_eq!(decide_click(1, true, false, false, true, Some((ClickKind::Wake, WAKE_GUARD_MS))), ClickAct::Min);

        // 前台单窗口双击：第 1 下最小化后，500ms 内无论动画中还是已最小化都吸收第 2 下，超过间隔再点正常还原
        assert_eq!(decide_click(1, true, false, false, true, Some((ClickKind::Min, 150))), ClickAct::Ignore);
        assert_eq!(decide_click(1, false, false, false, true, Some((ClickKind::Min, 250))), ClickAct::Ignore);
        assert_eq!(decide_click(1, false, false, false, true, Some((ClickKind::Min, WAKE_GUARD_MS))), ClickAct::Show);
        assert_eq!(decide_click(1, true, false, false, false, None), ClickAct::Ignore);

        // 多窗口应用：刚从后台双击唤起时留在最近窗口；已激活时连续点击畅通轮切
        assert_eq!(decide_click(3, true, false, false, true, Some((ClickKind::Wake, 180))), ClickAct::Ignore);
        assert_eq!(decide_click(3, true, false, false, true, None), ClickAct::Cycle);

        // 冷启动补拉前台：超时前、窗口压在后台且用户未切换别的应用时拉起
        assert!(should_focus_launched("weixin.exe", 1200, 10, 10, "weixin.exe", 20));
        assert!(!should_focus_launched("weixin.exe", 1200, 10, 20, "weixin.exe", 20));
        assert!(!should_focus_launched("weixin.exe", 1200, 10, 30, "weixin.exe", 20));
        assert!(!should_focus_launched("weixin.exe", LAUNCH_FOCUS_MS, 10, 10, "weixin.exe", 20));
        assert!(!should_focus_launched("weixin.exe", 1200, 10, 10, "qq.exe", 20));
    }
    #[test]
    fn hover_preview_blocks_repop_after_click_until_moved() {
        let mute = Some(("chrome.exe", (1200, 1410)));
        assert!(!should_clear_mute(mute, Some("chrome.exe"), (1200, 1410), true));
        assert!(!should_clear_mute(mute, Some("chrome.exe"), (1225, 1408), true));
        assert!(!should_clear_mute(mute, Some("explorer.exe"), (1203, 1412), true));
        assert!(should_clear_mute(mute, Some("explorer.exe"), (1240, 1410), true));
        assert!(should_clear_mute(mute, None, (1200, 1390), true));
        assert!(should_clear_mute(mute, None, (1200, 1300), false));

        // 点击静默中：即使未武装也不允许重弹
        assert_eq!(hover_move_act(None, Some(1), true, true, false, false, false, false, true, false), HoverAct::Cancel);
        assert_eq!(hover_move_act(Some(1), Some(1), true, true, false, false, false, false, true, false), HoverAct::Cancel);
        assert_eq!(hover_move_act(Some(1), Some(1), true, true, true, true, false, false, true, false), HoverAct::Leave);
        // 离开被点击图标解除静默后立即重新计时
        assert_eq!(hover_move_act(Some(2), Some(2), true, true, false, false, false, false, false, true), HoverAct::Arm);
        // 关键回归：鼠标先落阴影区被放大图标包住导致 was==now 但尚未 armed 时，必须启动计时；已 armed 时微动不重置
        assert_eq!(hover_move_act(Some(1), Some(1), true, true, false, false, false, false, false, false), HoverAct::Arm);
        assert_eq!(hover_move_act(Some(1), Some(1), true, true, false, false, false, true, false, false), HoverAct::None);
        assert_eq!(hover_move_act(None, Some(1), true, true, false, false, false, false, false, false), HoverAct::Arm);
        assert_eq!(hover_move_act(Some(1), Some(2), true, true, false, false, false, true, false, false), HoverAct::Arm);
        assert_eq!(hover_move_act(None, Some(1), false, true, false, false, false, false, false, false), HoverAct::Cancel);
        assert_eq!(hover_move_act(Some(1), None, false, true, false, false, false, true, false, false), HoverAct::Cancel);
        // 预览已打开时：仍在同一应用不动作，换到别的运行中应用（哪怕 was==now）立刻切换，划到无窗口项只触发一次 Leave
        assert_eq!(hover_move_act(Some(1), Some(1), true, true, true, true, false, false, false, false), HoverAct::None);
        assert_eq!(hover_move_act(Some(2), Some(2), true, true, true, false, false, false, false, false), HoverAct::Switch);
        assert_eq!(hover_move_act(Some(1), Some(2), true, true, true, false, false, false, false, false), HoverAct::Switch);
        assert_eq!(hover_move_act(Some(1), None, false, true, true, false, false, false, false, false), HoverAct::Leave);
        assert_eq!(hover_move_act(Some(3), Some(3), false, true, true, false, false, false, false, false), HoverAct::None);
        assert_eq!(hover_move_act(None, Some(1), true, true, false, false, true, false, false, false), HoverAct::Cancel);
        assert_eq!(hover_move_act(None, Some(1), true, false, false, false, false, false, false, false), HoverAct::Cancel);

        // 放大后图标间缩放缝隙无死区，且未放大图标上方透明区不误命中
        let icon = 48.0;
        let gap = 6.0;
        let k = 1.6;
        let cw = (icon + gap) * k; // 86.4
        let sz = icon * k;         // 76.8
        let pad = (cw - sz) / 2.0; // 4.8
        let rects = [
            R::new(100.0 + pad, 51.0, sz, sz),               // 放大图标 0
            R::new(100.0 + cw + pad, 51.0, sz, sz),          // 放大图标 1
            R::new(100.0 + 2.0 * cw, 73.0, 13.0, 64.0),      // 分隔线 2
            R::new(100.0 + 2.0 * cw + 16.0, 80.0, 48.0, 48.0), // 未放大图标 3
        ];
        let sep = [false, false, true, false];
        let is_sep = |i: usize| sep.get(i).copied().unwrap_or(true);
        // 落在图标 0 与图标 1 正中间的放大缝隙（旧版按 3.0 算这里返回 None）
        assert_eq!(hit_at(&rects, is_sep, 73.0, icon, gap, 100.0 + cw - 0.5, 90.0), Some(0));
        assert_eq!(hit_at(&rects, is_sep, 73.0, icon, gap, 100.0 + cw + 0.5, 90.0), Some(1));
        // 分隔线不命中
        assert_eq!(hit_at(&rects, is_sep, 73.0, icon, gap, 100.0 + 2.0 * cw + 6.0, 90.0), None);
        // 放大图标顶部凸出底板的部分可命中，但未放大图标上方透明区（y=60 < plate_y=73）不误命中
        assert_eq!(hit_at(&rects, is_sep, 73.0, icon, gap, 140.0, 60.0), Some(0));
        assert_eq!(hit_at(&rects, is_sep, 73.0, icon, gap, 100.0 + 2.0 * cw + 30.0, 60.0), None);
        assert_eq!(hit_at(&rects, is_sep, 73.0, icon, gap, 100.0 + 2.0 * cw + 30.0, 85.0), Some(3));
    }
}
