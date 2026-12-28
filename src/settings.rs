//! 设置窗口：左侧分类、右侧分组卡片，每一行对应配置里的一个键，改完立即生效。
//! 与弹出面板不同，它是一个普通窗口：可拖动、调大小、最小化、最大化，点别处不会消失。
use crate::app::*;
use crate::config::*;
use crate::gfx::*;
use crate::glide::{hop, rubber};
use crate::plugin::Ctl;
use crate::popup::*;
use crate::*;
use windows::Win32::UI::Input::Ime::ImmAssociateContextEx;

/// 边栏宽度
const SIDE: f32 = 196.0;
/// 内容区左边缘
const CX: f32 = M + SIDE;
/// 标题行高度
const TOP: f32 = 52.0;
/// 没调过大小时的窗口大小、最小的大小；内容一行最宽多少，再宽就居中留白
const SIZE: (f32, f32) = (960.0, 720.0);
const LEAST: (f32, f32) = (716.0, 420.0);
const WIDE: f32 = 820.0;
/// 搜索框的输入焦点，与插件的键区分开
pub const FIND: &str = "#find";
use crate::lang::tr;
const TABS: [(&str, u32, u32); 12] = [("tab.style", 0xE790, 0xBF5AF2), ("Dock", 0xE90E, 0x0A84FF), ("tab.bar", 0xE7F4, 0x5E5CE6), ("set.apps", 0xE71D, 0xFF9F0A), ("tab.panels", 0xE737, 0x00A5A8), ("tab.icons", 0xEB9F, 0xFF375F), ("tab.control", 0xE9E9, 0x64748B), ("tab.notes", 0xEA8F, 0xFF453A), ("set.hotkeys", 0xE765, 0xAC8E68), ("tab.system", 0xE713, 0x8E8E93), ("tab.plugins", 0xEA86, 0x30B94D), ("tab.about", 0xE946, 0x3A7BD5)];
/// Act::Tab、Act::Goto 的编号：第几页 + 第几小节 × 100
pub const UPDATE: usize = 109;
const BUG: usize = 309;
pub const CONTROL: usize = 6;
pub const TRAY: usize = 402;
pub const APPS: usize = 3;
pub const PLUG: usize = 10;
pub const ABOUT: usize = 11;
const HOME: &str = "https://github.com/perfree/deskglaze";
use crate::people::AUTHOR;
/// 收款码，从 assets 里的原图裁出来的，只留二维码和一圈白边
const PAY_WECHAT: &[u8] = include_bytes!("../assets/pay-wechat.png");
const PAY_ALIPAY: &[u8] = include_bytes!("../assets/pay-alipay.png");
/// 收款码显示多大
const QR: f32 = 200.0;
const ACCENTS: [u32; 8] = [0x0A84FF, 0x5E5CE6, 0xBF5AF2, 0xFF375F, 0xFF453A, 0xFF9F0A, 0x30D158, 0x8E8E93];
const APP_KEYS: [(&str, &str); 5] = [("set.off", ""), ("set.hotkey.win", "win"), ("set.hotkey.alt", "alt+space"), ("Ctrl+`", "ctrl+`"), ("set.hotkey.ctrlalt", "ctrl+alt+space")];
pub const PLUG_KEYS: [(&str, &str); 9] = [("set.off", ""), ("set.hotkey.dctrl", "double+ctrl"), ("set.hotkey.dalt", "double+alt"), ("set.hotkey.dshift", "double+shift"), ("set.hotkey.alt", "alt+space"), ("set.hotkey.ctrlalt", "ctrl+alt+space"), ("Ctrl+Shift+Space", "ctrl+shift+space"), ("Ctrl+Alt+K", "ctrl+alt+k"), ("Ctrl+Shift+K", "ctrl+shift+k")];
pub fn hotkey_label(k: &str) -> String {
    if k.is_empty() { return tr("set.off").into(); }
    if let Some((label, _)) = PLUG_KEYS.iter().find(|(l, v)| *l == k || v.eq_ignore_ascii_case(k)) { return tr(label).into(); }
    match k.to_ascii_lowercase().as_str() {
        "win" => tr("set.hotkey.win").into(),
        "ctrl+`" => "Ctrl+`".into(),
        "double+win" => "Double Win".into(),
        _ => k.into(),
    }
}

/// bar 是顶栏的 (材质, 底色浓度)：1 毛玻璃 3 透明 4 纯色
struct Preset { name: &'static str, note: &'static str, style: u8, alpha: f32, blur: f32, radius: f32, margin: f32, bar: (u8, f32), tile: bool, /** 图标配色、顶栏胶囊 */ look: u8, pill: u8, /** 配色 */ pal: u8, /** 底板的画法 */ finish: u8, /** 新风格才有：顶栏的 (悬浮间距, 圆角) */ float: Option<(f32, f32)> }
/// 前 OLD 套的数值不要改：有人正用着。后面几套各有各的轮廓，不带配色
#[cfg(test)]
const OLD: usize = 15;
const fn fresh(name: &'static str, note: &'static str, (style, alpha): (u8, f32), radius: f32, bar: (u8, f32), float: (f32, f32), finish: u8) -> Preset {
    Preset { name, note, style, alpha, blur: 1.0, radius, margin: 0.0, bar, tile: true, look: 0, pill: 0, pal: 0, finish, float: Some(float) }
}
const PRESETS: [Preset; 23] = [
    Preset { name: "set.liquid", note: "macOS 27", style: LIQUID, alpha: 0.24, blur: 1.0, radius: 0.38, margin: 7.0, bar: (3, 0.0), tile: true, look: 0, pill: 0, pal: 0, finish: 0, float: None },
    Preset { name: "preset.clear_glass", note: "macOS 26", style: LIQUID, alpha: 0.06, blur: 0.55, radius: 0.42, margin: 7.0, bar: (3, 0.0), tile: true, look: 0, pill: 0, pal: 0, finish: 0, float: None },
    Preset { name: "set.frost", note: "macOS 11–15", style: FROST, alpha: 0.42, blur: 1.0, radius: 0.30, margin: 6.0, bar: (1, 0.35), tile: true, look: 0, pill: 0, pal: 0, finish: 0, float: None },
    Preset { name: "preset.classic", note: "OS X 10.10", style: FROST, alpha: 0.62, blur: 1.0, radius: 0.07, margin: 0.0, bar: (1, 0.80), tile: false, look: 0, pill: 0, pal: 0, finish: 0, float: None },
    Preset { name: "set.clear", note: "preset.clear.note", style: CLEAR, alpha: 0.0, blur: 0.0, radius: 0.3, margin: 6.0, bar: (3, 0.0), tile: true, look: 0, pill: 0, pal: 0, finish: 0, float: None },
    Preset { name: "set.solid", note: "preset.solid.note", style: SOLID, alpha: 1.0, blur: 0.0, radius: 0.3, margin: 6.0, bar: (4, 1.0), tile: true, look: 0, pill: 0, pal: 0, finish: 0, float: None },
    Preset { name: "preset.pill", note: "preset.pill.note", style: FROST, alpha: 0.50, blur: 1.0, radius: 0.50, margin: 9.0, bar: (3, 0.0), tile: true, look: 0, pill: 1, pal: 0, finish: 0, float: None },
    Preset { name: "preset.tint", note: "preset.tint.note", style: LIQUID, alpha: 0.14, blur: 1.0, radius: 0.40, margin: 7.0, bar: (3, 0.0), tile: true, look: 2, pill: 0, pal: 0, finish: 0, float: None },
    Preset { name: "set.mono", note: "preset.mono.note", style: FROST, alpha: 0.70, blur: 1.0, radius: 0.24, margin: 6.0, bar: (1, 0.70), tile: true, look: 1, pill: 0, pal: 0, finish: 0, float: None },
    Preset { name: "preset.nord", note: "preset.nord.note", style: FROST, alpha: 0.72, blur: 1.0, radius: 0.30, margin: 7.0, bar: (1, 0.72), tile: true, look: 0, pill: 0, pal: 1, finish: 0, float: None },
    Preset { name: "preset.mocha", note: "Catppuccin", style: SOLID, alpha: 1.0, blur: 0.0, radius: 0.36, margin: 8.0, bar: (4, 1.0), tile: true, look: 0, pill: 0, pal: 2, finish: 0, float: None },
    Preset { name: "preset.dracula", note: "Dracula", style: SOLID, alpha: 1.0, blur: 0.0, radius: 0.20, margin: 6.0, bar: (4, 1.0), tile: true, look: 0, pill: 0, pal: 3, finish: 0, float: None },
    Preset { name: "preset.tokyo", note: "preset.tokyo.note", style: FROST, alpha: 0.64, blur: 1.0, radius: 0.46, margin: 9.0, bar: (3, 0.0), tile: true, look: 0, pill: 1, pal: 5, finish: 0, float: None },
    Preset { name: "preset.sakura", note: "preset.sakura.note", style: LIQUID, alpha: 0.42, blur: 1.0, radius: 0.48, margin: 8.0, bar: (1, 0.50), tile: true, look: 0, pill: 0, pal: 10, finish: 0, float: None },
    Preset { name: "preset.midnight", note: "preset.midnight.note", style: SOLID, alpha: 1.0, blur: 0.0, radius: 0.28, margin: 5.0, bar: (4, 1.0), tile: true, look: 0, pill: 0, pal: 11, finish: 0, float: None },
    fresh("preset.isle", "preset.isle.note", (FROST, 0.62), 0.50, (1, 0.62), (6.0, 15.0), LIFT),
    Preset { pill: 2, ..fresh("preset.tiles", "preset.tiles.note", (SOLID, 0.92), 0.30, (3, 0.0), (3.0, 0.0), TILES) },
    fresh("preset.shelf", "preset.shelf.note", (LIQUID, 0.30), 0.18, (3, 0.0), (0.0, 0.0), STAND),
    fresh("preset.bold", "preset.bold.note", (SOLID, 1.0), 0.18, (4, 1.0), (6.0, 9.0), BOLD),
    fresh("preset.neon", "preset.neon.note", (SOLID, 0.94), 0.26, (4, 0.94), (6.0, 10.0), NEON),
    fresh("preset.blend", "preset.blend.note", (FROST, 0.50), 0.38, (1, 0.50), (0.0, 0.0), BLEND),
    fresh("preset.wire", "preset.wire.note", (FROST, 0.30), 0.0, (1, 0.30), (0.0, 0.0), WIRE),
    fresh("preset.flat", "preset.flat.note", (SOLID, 1.0), 0.0, (4, 1.0), (0.0, 0.0), FLAT),
];
impl Preset {
    /// 经典风格：顶栏始终贴边、满宽，与 macOS 一致。
    /// 新风格只管长相：配色、Dock 离屏幕边缘多远、顶栏多宽都不碰
    fn put(&self, o: &mut Opts) {
        o.finish = self.finish;
        if let Some((gap, rad)) = self.float {
            (o.style, o.alpha, o.blur, o.tile, o.icon_look, o.bar_pill) = (self.style, self.alpha, self.blur, self.tile, self.look, self.pill);
            // 贴着屏幕边的 Dock 保持直角
            o.radius = if o.margin > 0.0 { self.radius } else { 0.0 };
            ((o.bar_style, o.bar_alpha), o.bar_gap, o.bar_radius) = (self.bar, gap, rad);
            return;
        }
        (o.style, o.alpha, o.blur, o.radius, o.margin, o.tile) = (self.style, self.alpha, self.blur, self.radius, self.margin, self.tile);
        (o.icon_look, o.bar_pill) = (self.look, self.pill);
        if o.palette != self.pal { o.set_pal(self.pal); }
        ((o.bar_style, o.bar_alpha), o.bar_gap, o.bar_radius, o.bar_w) = (self.bar, 0.0, 0.0, 100.0);
    }
    /// 换布局会动 Dock 的边距，不算换了风格
    fn on(&self, o: &Opts) -> bool { let mut n = *o; self.put(&mut n); n.margin = o.margin; n == *o }
}
/// 正用着的风格原本的 Dock 圆角
pub fn style_radius(o: &Opts) -> Option<f32> { PRESETS.iter().find(|p| p.on(o)).map(|p| p.radius) }
/// 把风格会改的那些项从 a 换回来，别的不动
fn relook(o: &mut Opts, a: &Opts) {
    (o.style, o.alpha, o.blur, o.radius, o.margin, o.tile, o.icon_look, o.bar_pill, o.finish) = (a.style, a.alpha, a.blur, a.radius, a.margin, a.tile, a.icon_look, a.bar_pill, a.finish);
    (o.palette, o.accent, o.accent_auto) = (a.palette, a.accent, a.accent_auto);
    (o.bar_style, o.bar_alpha, o.bar_gap, o.bar_radius, o.bar_w) = (a.bar_style, a.bar_alpha, a.bar_gap, a.bar_radius, a.bar_w);
}

/// 风格、布局的卡片：小样多高、上下两张隔多远
const CARD_H: f32 = 104.0;
const CARD_STEP: f32 = 154.0;
/// 小样后面的壁纸：模糊过的那张和它铺在哪里，底板用它冒充毛玻璃
pub struct Back(Option<(windows::Win32::Graphics::Direct2D::ID2D1Bitmap, R)>);
impl Back {
    /// 在 r 里露出模糊的壁纸，op 是模糊的强弱
    pub fn frost(&self, g: &Gfx, r: R, rad: f32, op: f32) { if let Some((b, at)) = &self.0 { g.image_part(b, *at, r, rad, op); } }
}
pub type Pics = Vec<Option<windows::Win32::Graphics::Direct2D::ID2D1Bitmap>>;
/// 小样里的第 i 个图标：第一个是应用按钮，后面是 Dock 上的应用，不够就用设置图标补一个
pub fn card_icon(g: &Gfx, pics: &Pics, i: usize, q: R, op: f32) {
    match (i, i.checked_sub(1).and_then(|k| pics.get(k))) {
        (0, _) => crate::dock::apps_icon(g, q),
        (_, Some(Some(b))) => g.image(b, q, op),
        (_, None) if i == pics.len() + 1 => crate::dock::prefs_icon(g, q),
        _ => g.fill(q.inset(q.w * 0.06), q.w * 0.22, rgba(0x8E8E93, 0.55 * op)),
    }
}

/// 设置里的卡片、按钮：比面板的更实，加一圈细边，分组才看得清
fn plate(g: &Gfx, r: R, rad: f32) {
    g.fill(r, rad, if g.dark { rgba(0xFFFFFF, 0.07) } else { rgba(0xFFFFFF, 1.0) });
    g.stroke(r.inset(0.4), rad - 0.4, if g.dark { rgba(0xFFFFFF, 0.06) } else { rgba(0, 0.05) }, 0.8);
}
fn mix(a: C, b: C, k: f32) -> C { let f = |a: f32, b: f32| a + (b - a) * k; C { r: f(a.r, b.r), g: f(a.g, b.g), b: f(a.b, b.b), a: f(a.a, b.a) } }

/// 模块位置那块板：区域名字的宽度、一个模块的高度、之间的空隙
const BOARD_X: f32 = 64.0;
const CHIP: f32 = 28.0;
const GAP: f32 = 7.0;
const ZONES: [&str; 4] = ["set.zone.left", "set.zone.center", "set.zone.right", "set.zone.hide"];
fn mod_of(key: &str) -> Option<u8> { key.strip_prefix("#mod")?.parse().ok() }
pub fn mod_key(m: u8) -> String { format!("#mod{m}") }
fn mod_widths(g: &Gfx) -> Vec<f32> { (0..crate::config::mods_len() as u8).map(|m| (g.width(&crate::config::mod_name(m), 12.5, false).min(140.0) + 26.0).ceil()).collect() }

/// 各模块排在哪：一排放不下就折行
struct Board { /** (模块, 区, 位置) */ at: Vec<(u8, usize, R)>, rows: [R; 4], h: f32 }
impl Board {
    fn lists(zones: &[Vec<u8>; 3]) -> [Vec<u8>; 4] {
        let rest = (0..MODS.len() as u8).filter(|m| !zones.iter().any(|z| z.contains(m))).collect();
        [zones[0].clone(), zones[1].clone(), zones[2].clone(), rest]
    }
    /// 一个区里每个模块的 (左边, 第几行)
    fn flow(l: &[u8], ws: &[f32], w: f32) -> Vec<(f32, usize)> {
        let (mut x, mut n) = (0.0, 0);
        l.iter().map(|m| {
            let mw = ws[*m as usize];
            if x > 0.0 && x + mw > w { (x, n) = (0.0, n + 1); }
            let at = (x, n);
            x += mw + GAP;
            at
        }).collect()
    }
    fn lines(l: &[u8], ws: &[f32], w: f32) -> usize { Self::flow(l, ws, w).last().map_or(1, |a| a.1 + 1) }
    /// held：正拿着的模块。每排都按「它放在这里」留够高度，拖动时各排的位置才不会来回跳
    fn new(zones: &[Vec<u8>; 3], ws: &[f32], w: f32, held: Option<u8>) -> Board {
        let (l, mut at, mut y) = (Self::lists(zones), vec![], 0.0);
        let rows = std::array::from_fn(|z| {
            let n = match held {
                None => Self::lines(&l[z], ws, w),
                Some(m) => {
                    let v: Vec<u8> = l[z].iter().copied().filter(|x| *x != m).collect();
                    (0..=v.len()).map(|i| { let mut v = v.clone(); v.insert(i, m); Self::lines(&v, ws, w) }).max().unwrap_or(1)
                }
            };
            for (m, (x, k)) in l[z].iter().zip(Self::flow(&l[z], ws, w)) { at.push((*m, z, R::new(x, y + 9.0 + k as f32 * (CHIP + GAP), ws[*m as usize], CHIP))); }
            let r = R::new(0.0, y, w, 18.0 + n as f32 * (CHIP + GAP) - GAP);
            y += r.h;
            r
        });
        Board { at, rows, h: y }
    }
    /// 拿着的 m 左边缘、纵向中心在 p：该放进哪个区的第几个。只看其余模块的位置，与 m 现在排在哪无关，不会来回换
    fn drop(zones: &[Vec<u8>; 3], ws: &[f32], w: f32, m: u8, p: (f32, f32)) -> (usize, usize) {
        let b = Self::new(zones, ws, w, Some(m));
        let z = b.rows.iter().position(|r| p.1 < r.y + r.h).unwrap_or(3);
        let l: Vec<u8> = Self::lists(zones)[z].iter().copied().filter(|x| *x != m).collect();
        // 快到边上时仍算最后一行
        let last = ((b.rows[z].h - 18.0 + GAP) / (CHIP + GAP)).round() as usize - 1;
        let k = (((p.1 - b.rows[z].y - 9.0 + GAP / 2.0) / (CHIP + GAP)).floor().max(0.0) as usize).min(last);
        let n = l.iter().zip(Self::flow(&l, ws, w)).take_while(|(x, a)| a.1 < k || a.1 == k && a.0 + ws[**x as usize] / 2.0 < p.0).count();
        (z, n)
    }
}

/// 搜索到的一项设置：在哪一页、哪一小节，名称，说明和选项，所在位置的名字，在页面里的位置
#[derive(Clone, Debug)]
pub struct Found { tab: usize, sec: usize, pub name: String, more: String, path: Vec<String>, r: R }
impl Found {
    /// 位置名，连续重复的只写一次
    fn place(&self) -> String { let mut v: Vec<&str> = self.path.iter().map(String::as_str).filter(|s| !s.is_empty()).collect(); v.dedup(); v.join(" › ") }
    /// 每个词都要对上，越小越靠前：名称 0–2，说明和选项 3，所在的页和小节 4
    fn score(&self, words: &[String]) -> Option<u32> {
        thread_local! { static READ: std::cell::RefCell<std::collections::HashMap<String, String>> = Default::default(); }
        let hit = |t: &str, w: &str| READ.with(|m| {
            let mut m = m.borrow_mut();
            let r = m.entry(t.to_string()).or_insert_with(|| crate::pinyin::read(t));
            crate::pinyin::hit(t, r, w)
        });
        // 单个字母在说明里几乎总能找到，不算
        let long = |w: &str| w.chars().count() > 1 || !w.is_ascii();
        words.iter().map(|w| {
            if let Some(k) = hit(&self.name, w) { return Some(k as u32); }
            if long(w) && self.name.to_lowercase().contains(w) { return Some(2); }
            if long(w) && self.more.to_lowercase().contains(w) { return Some(3); }
            (long(w) && self.path.iter().any(|t| hit(t, w).is_some() || t.to_lowercase().contains(w))).then_some(4)
        }).sum()
    }
}

/// 逐行排版；滚出可视区的部分不接收点击。
/// 卡片要先知道高度才能画底色：测量那一遍记下各组高度，正式绘制时取用
/// 装着的插件在商店里的情况，见 plug_tip
#[derive(Default)]
struct Tip { /** 作者 · 版本 */ meta: String, by: String, repo: String, /** 源代码的网页 */ page: String, /** 有更新时是「旧 → 新」 */ ver: String, /** 等着确认时，要确认的事 */ ask: String, /** 更新按钮 */ up: Option<(&'static str, Act)> }
struct Rows<'a> { g: &'a Gfx, hits: &'a mut Vec<(R, Act)>, m: (f32, f32), y: f32, top: f32, bot: f32, o: Opts, tall: &'a std::cell::RefCell<Vec<f32>>, gi: usize, from: Option<f32>, last: f32, glide: &'a crate::glide::Glide,
    /** 这一栏的左边缘和宽度，内容最上端 */ cx: f32, w: f32, y0: f32, /** 第几页、第几小节 */ tab: usize, sec: usize, /** 当前小标题 */ hd: String, /** 搜索时不画，只记下有哪些条目 */ log: Option<&'a std::cell::RefCell<Vec<Found>>>, /** 设置列表里拿着的一行 */ carry: Option<&'a crate::glide::Carry>, /** 插件页选的分类 */ plug: &'a str, /** 上一条说明写到哪 */ noted: f32, /** 正在输入的框 */ focus: Option<&'a str> }
impl Rows<'_> {
    fn x(&self) -> f32 { self.cx + 30.0 }
    /// 控件的左、右边缘
    fn l(&self) -> f32 { self.cx + 30.0 + ((self.w - 60.0) * 0.31).clamp(142.0, 220.0) }
    fn e(&self) -> f32 { self.cx + self.w - 30.0 }
    /// 记下一个条目，或者给刚跳到的那个打底光。高度在下一行开始时才知道
    fn seen_in(&mut self, r: R, t: &str, more: &str) {
        let y = r.y - self.y0;
        if let Some(l) = self.log {
            let mut path = vec![tr(TABS[self.tab].0).to_string()];
            path.push(self.hd.clone());
            l.borrow_mut().push(Found { tab: self.tab, sec: self.sec, name: t.trim().into(), more: more.into(), path, r: R { y, ..r } });
        } else if !self.g.dry.get() {
            if let Some((h, k)) = self.glide.glow(r.x, y) {
                let q = R { h, ..r };
                self.glide.mark(q.inset(-2.0));
                let a = self.g.accent;
                self.g.fill(q.inset(2.0), 10.0, C { a: 0.30 * k, ..a });
            }
        }
    }
    fn seen(&mut self, t: &str, more: &str) { self.seen_in(R::new(self.cx + 18.0, self.y, self.w - 36.0, 0.0), t, more) }
    /// 给刚记下的条目补上高度
    fn shut(&self) { if let Some(l) = self.log { if let Some(f) = l.borrow_mut().last_mut().filter(|f| f.r.h == 0.0 && (f.tab, f.sec) == (self.tab, self.sec)) { f.r.h = self.y - self.y0 - f.r.y; } } }
    /// 选项、说明里的字也能搜到
    fn more(&self, t: &str) { if let Some(l) = self.log { if let Some(f) = l.borrow_mut().last_mut().filter(|f| (f.tab, f.sec) == (self.tab, self.sec)) { f.more += " "; f.more += t; } } }
    fn over(&self, r: R) -> bool { r.has(self.m.0, self.m.1) && self.m.1 >= self.top && self.m.1 < self.bot }
    fn hit(&mut self, r: R, a: Act) {
        let (t, b) = (r.y.max(self.top), (r.y + r.h).min(self.bot));
        if b > t { self.hits.push((R::new(r.x, t, r.w, b - t), a)); }
    }
    /// 这一组里叫 t 的东西滑到 to；测量时直接就位
    fn go(&self, t: &str, part: &str, to: f32) -> f32 {
        if self.g.dry.get() { return to; }
        self.glide.at_in(&format!("{}{part}{t}", self.gi), to, R::new(self.cx, self.y - 1.0, self.w, 58.0))
    }
    /// 开始一行：需要时开新卡片，行间画细线
    fn row(&mut self) {
        if self.last == self.y { return; }
        self.shut();
        // 说明下面直接接着卡片时留出距离，看得出它说的是上面那一组
        if self.from.is_none() && self.noted == self.y { self.y += 6.0; }
        self.last = self.y;
        if self.from.is_some() { self.g.fill(R::new(self.x(), self.y - 0.5, self.e() - self.x(), 0.7), 0.0, self.g.line()); return; }
        self.from = Some(self.y);
        if !self.g.dry.get() { if let Some(h) = self.tall.borrow().get(self.gi) { plate(self.g, R::new(self.cx + 18.0, self.y, self.w - 36.0, *h), 12.0); } }
        self.gi += 1;
    }
    /// 结束当前卡片
    fn end(&mut self) {
        self.shut();
        let Some(f) = self.from.take() else { return };
        if self.g.dry.get() { self.tall.borrow_mut().push(self.y - f); }
        self.y += 8.0;
    }
    fn head(&mut self, t: &str) {
        self.end();
        self.hd = t.into();
        self.y += 6.0;
        self.g.text(t, R::new(self.cx + 26.0, self.y, 400.0, 20.0), 13.0, true, Al::L, self.g.fg());
        self.y += 26.0;
    }
    fn note(&mut self, t: &str) {
        self.end();
        self.more(t);
        self.g.text(t, R::new(self.cx + 26.0, self.y - 3.0, self.w - 52.0, 18.0), 11.0, false, Al::L, self.g.fg2());
        self.y += 20.0;
        self.noted = self.y;
    }
    fn label(&mut self, t: &str) { self.seen(t, ""); self.g.text(t, R::new(self.x(), self.y, self.l() - self.x(), 38.0), 13.0, false, Al::L, self.g.fg()); }
    fn switch(&mut self, t: &str, sub: &str, v: bool, a: Act) { self.switch_in(t, sub, self.w - 150.0, v, a) }
    /// sw：说明文字的宽度，右边还有按钮时窄一些
    fn switch_in(&mut self, t: &str, sub: &str, sw: f32, v: bool, a: Act) {
        self.row();
        self.seen(t, sub);
        let g = self.g;
        let h = if sub.is_empty() { 38.0 } else { 50.0 };
        g.text(t, R::new(self.x(), self.y + if sub.is_empty() { 0.0 } else { 7.0 }, self.w - 160.0, if sub.is_empty() { h } else { 20.0 }), 13.0, false, Al::L, g.fg());
        if !sub.is_empty() { g.text(sub, R::new(self.x(), self.y + 26.0, sw, 16.0), 11.0, false, Al::L, g.fg2()); }
        let b = R::new(self.e() - 40.0, self.y + h / 2.0 - 10.5, 40.0, 21.0);
        let k = self.go(t, "开关", v as u8 as f32);
        g.fill(b, 10.5, mix(g.track(), g.accent, k));
        g.knob(R::new(b.x + 2.0 + 13.0 * k, b.y + 2.0, 23.0, 17.0));
        self.hit(R::new(self.cx + 18.0, self.y, self.w - 36.0, h), a);
        self.y += h;
    }
    /// 单选的一行，选中的在右边打勾
    /// 一行只看的：左边名称，右边内容；a 有值时点了打开
    fn info(&mut self, t: &str, v: &str, a: Option<Act>) {
        self.row();
        self.seen(t, v);
        let g = self.g;
        let q = R::new(self.cx + 18.0, self.y, self.w - 36.0, 38.0);
        let link = a.is_some();
        if link && self.over(q) { g.fill(q.inset(3.0), 9.0, g.hover()); }
        let k = g.width(t, 13.0, false) + 16.0;
        g.text(t, R::new(self.x(), q.y, k, q.h), 13.0, false, Al::L, g.fg());
        g.text(v, R::new(self.x() + k, q.y, self.e() - self.x() - k - if link { 20.0 } else { 0.0 }, q.h), 12.5, false, Al::R, if link { g.accent } else { g.fg2() });
        if link { g.glyph(0xE8A7, R::new(self.e() - 14.0, q.y, 14.0, q.h), 11.0, g.accent); }
        if let Some(a) = a { self.hit(q, a); }
        self.y += q.h;
    }
    /// 显眼的小按钮；动作是 None 时正忙，画得淡
    fn pill(&mut self, q: R, t: &str, a: Act) {
        let g = self.g;
        let busy = matches!(a, Act::None);
        g.fill(q, q.h / 2.0, if busy { g.track() } else { g.accent });
        if !busy && self.over(q) { g.fill(q, q.h / 2.0, rgba(0xFFFFFF, 0.14)); }
        g.text(t, q, 12.0, true, Al::C, if busy { g.fg2() } else { rgba(0xFFFFFF, 1.0) });
        self.hit(q, a);
    }
    /// 商店卡片上的作者和版本，点了打开源代码
    fn maker(&mut self, q: R, t: &str, page: String) {
        let g = self.g;
        let n = g.width(t, 11.0, false).min(q.w - 15.0) + 1.0;
        let b = R::new(q.x, q.y, n + 14.0, q.h);
        let c = if self.over(b) { g.accent } else { g.fg2() };
        g.text(t, R { w: n, ..q }, 11.0, false, Al::L, c);
        g.glyph(0xE8A7, R::new(q.x + n + 3.0, q.y, 11.0, q.h), 9.0, c);
        self.hit(b, Act::Launch(page, String::new()));
    }
    fn radio(&mut self, t: &str, sub: &str, on: bool, a: Act) {
        self.row();
        self.seen(t, sub);
        let g = self.g;
        g.text(t, R::new(self.x(), self.y + 7.0, self.w - 120.0, 20.0), 13.0, false, Al::L, g.fg());
        g.text(sub, R::new(self.x(), self.y + 26.0, self.w - 120.0, 16.0), 11.0, false, Al::L, g.fg2());
        if on { g.glyph(0xE73E, R::new(self.e() - 28.0, self.y + 11.0, 28.0, 28.0), 14.0, g.accent); }
        self.hit(R::new(self.cx + 18.0, self.y, self.w - 36.0, 50.0), a);
        self.y += 50.0;
    }
    fn flip(&mut self, t: &str, k: &'static str) { let v = self.o.flag(k).is_some_and(|b| *b); self.switch(t, "", v, Act::Toggle(k)); }
    fn slide_at(&mut self, t: &str, v: f32, show: &str, a: Act) {
        self.row();
        let g = self.g;
        self.label(t);
        g.text(show, R::new(self.e() - 64.0, self.y, 64.0, 38.0), 12.0, false, Al::R, g.fg2());
        let mut h = vec![];
        slider(g, &mut h, self.l(), self.y + 6.0, self.e() - self.l() - 74.0, v, 0, a);
        for (r, a) in h { self.hit(r, a); }
        self.y += 38.0;
    }
    fn slide(&mut self, t: &str, k: &'static str, show: impl Fn(f32) -> String) {
        let Some((v, lo, hi)) = self.o.num(k) else { return };
        let v = *v;
        self.slide_at(t, (v - lo) / (hi - lo), &show(v), Act::Slide(k));
    }
    /// 右侧分段选择
    fn seg(&mut self, t: &str, x: f32, opts: &[&str], cur: Option<usize>, a: impl Fn(usize) -> Act) {
        self.row();
        let g = self.g;
        self.label(t);
        self.more(&opts.join(" "));
        let bg = R::new(x, self.y + 6.0, self.e() - x, 26.0);
        g.fill(bg, 13.0, g.track());
        // 按文字长短分配宽度，长选项不会被截断
        let tw: Vec<f32> = opts.iter().map(|s| g.width(s, 12.0, false) + 12.0).collect();
        let extra = (bg.w - tw.iter().sum::<f32>()) / opts.len() as f32;
        let mut x = bg.x;
        if let Some(c) = cur.filter(|c| *c < opts.len()) {
            let (px, pw) = (tw[..c].iter().sum::<f32>() + extra * c as f32, tw[c] + extra);
            g.knob(R::new(bg.x + self.go(t, "左", px), bg.y, self.go(t, "宽", pw), 26.0).inset(2.0));
        }
        for (i, s) in opts.iter().enumerate() {
            let r = R::new(x, bg.y, tw[i] + extra, 26.0);
            x += r.w;
            let on = cur == Some(i);
            if !on && self.over(r) { g.fill(r.inset(2.0), 11.0, g.hover()); }
            g.text(s, r, 12.0, on, Al::C, if on { g.on_knob() } else { g.fg() });
            self.hit(r, a(i));
        }
        self.y += 38.0;
    }
    fn pick(&mut self, t: &str, k: &'static str, opts: &[&str]) {
        let c = self.o.pick(k).map(|p| *p.0 as usize);
        self.seg(t, self.l(), opts, c, |i| Act::Pick(k, i as u8));
    }
    /// 选项很多时用下拉菜单选择
    fn dropdown(&mut self, t: &str, k: &'static str, opts: &'static [&'static str]) {
        let Some(v) = self.o.pick(k).map(|p| *p.0 as usize) else { return };
        self.row();
        let (g, n) = (self.g, opts.len());
        self.label(t);
        self.more(&opts.iter().map(|s| tr(s)).collect::<Vec<_>>().join(" "));
        let b = R::new(self.e() - 170.0, self.y + 6.0, 170.0, 26.0);
        g.fill(b, 13.0, g.track());
        if self.over(b) { g.fill(b, 13.0, g.hover()); }
        g.text(tr(opts[v.min(n - 1)]), R::new(b.x + 14.0, b.y, b.w - 38.0, b.h), 12.0, v != 0, Al::L, g.fg());
        g.glyph(0xE70D, R::new(b.x + b.w - 26.0, b.y, 20.0, b.h), 9.0, g.fg2());
        self.hit(b, Act::Drop(k, opts));
        self.y += 38.0;
    }
    /// 颜色圆点；None 是「自动」
    fn dots(&mut self, t: &str, cs: &[Option<u32>], cur: Option<u32>, a: impl Fn(Option<u32>) -> Act) {
        self.row();
        let g = self.g;
        self.label(t);
        let mut x = self.e() - cs.len() as f32 * 30.0;
        for c in cs {
            let q = R::new(x + 4.0, self.y + 6.0, 26.0, 26.0);
            g.circle(q.x + 13.0, q.y + 13.0, 9.0, c.map(|c| rgba(c, 1.0)).unwrap_or(g.track()));
            if c.is_none() { g.text("A", q, 11.0, true, Al::C, g.fg()); }
            if *c == cur { g.stroke(q.inset(1.0), 12.0, if let Some(c) = c { rgba(*c, 1.0) } else { g.fg2() }, 1.8); }
            self.hit(q, a(*c));
            x += 30.0;
        }
        self.y += 38.0;
    }
    /// 图标预览 + 更换 / 恢复
    fn icon(&mut self, name: &str, key: &str, set: bool, draw: impl Fn(&Gfx, R)) {
        self.row();
        self.seen(name, "");
        let g = self.g;
        if self.y < self.bot && self.y + 44.0 > self.top && !g.dry.get() { draw(g, R::new(self.x(), self.y + 6.0, 32.0, 32.0)); }
        g.text(name, R::new(self.x() + 44.0, self.y, self.w - 290.0, 44.0), 13.0, false, Al::L, g.fg());
        let fg = g.fg();
        self.btn(R::new(self.e() - 58.0, self.y + 9.0, 58.0, 26.0), t!("set.icon.change"), fg, Act::PickIcon(key.into()));
        if set { self.btn(R::new(self.e() - 122.0, self.y + 9.0, 58.0, 26.0), t!("set.icon.reset"), fg, Act::ClearIcon(key.into())); }
        self.y += 44.0;
    }
    fn btn(&mut self, r: R, t: &str, c: C, a: Act) {
        let g = self.g;
        let rad = (r.h * 0.3).min(9.0);
        plate(g, r, rad);
        if self.over(r) { g.fill(r, rad, g.hover()); }
        g.text(t, r, 12.5, false, Al::C, c);
        self.hit(r, a);
    }
    /// 一行等宽按钮
    fn btns(&mut self, v: Vec<(&str, C, Act)>) {
        self.end();
        if self.log.is_some() { for (t, ..) in &v { self.seen(t, ""); } } else { self.seen("", ""); }
        let n = v.len() as f32;
        let w = (self.w - 36.0 - (n - 1.0) * 8.0) / n;
        for (i, (t, c, a)) in v.into_iter().enumerate() { self.btn(R::new(self.cx + 18.0 + i as f32 * (w + 8.0), self.y, w, 30.0), t, c, a); }
        self.y += 40.0;
        if let Some(l) = self.log { for f in l.borrow_mut().iter_mut().rev().take(n as usize) { f.r.h = 30.0; } }
    }
    /// 几排格子里选一个：选项多、一条分段放不下时用。选中的用强调色填满，和鼠标指着的分得清
    fn tiles(&mut self, cols: usize, opts: &[String], cur: Option<usize>, a: impl Fn(usize) -> Act) {
        let g = self.g;
        let w = (self.w - 36.0 - 8.0 * (cols - 1) as f32) / cols as f32;
        for (i, t) in opts.iter().enumerate() {
            let q = R::new(self.cx + 18.0 + (i % cols) as f32 * (w + 8.0), self.y + (i / cols) as f32 * 38.0, w, 30.0);
            if cur == Some(i) {
                g.fill(q, 9.0, g.accent);
                g.text(t, q, 12.5, true, Al::C, rgba(0xFFFFFF, 1.0));
                self.hit(q, a(i));
            } else { self.btn(q, t, g.fg(), a(i)); }
        }
        self.y += opts.len().div_ceil(cols) as f32 * 38.0 + 6.0;
    }
    /// 筛选条：(标识, 名称, 几个)，放不下就换行。没有东西的分类不列出来
    fn chips(&mut self, v: &[(String, String, usize)], cur: &str, a: impl Fn(String) -> Act) {
        let g = self.g;
        let left = self.cx + 18.0;
        let mut x = left;
        for (k, t, n) in v {
            let on = k == cur;
            if *n == 0 && !on && !k.is_empty() && k != crate::store::HAVE { continue; }
            let t = format!("{t} {n}");
            let w = g.width(&t, 12.0, false) + 20.0;
            if x > left && x + w > self.cx + self.w - 18.0 { self.y += 32.0; x = left; }
            let q = R::new(x, self.y, w, 26.0);
            x += w + 6.0;
            g.fill(q, 13.0, if on { g.accent } else { g.track() });
            if !on && self.over(q) { g.fill(q, 13.0, g.hover()); }
            g.text(&t, q, 12.0, false, Al::C, if on { rgba(0xFFFFFF, 1.0) } else { g.fg() });
            self.hit(q, a(k.clone()));
        }
        self.y += 38.0;
    }
    /// 小样、色块外面的一圈：选中是强调色，指着是灰的。rad 是里面那块的圆角
    fn ring(&self, b: R, rad: f32, on: bool, q: R) {
        if on || self.over(q) { self.g.stroke(b.inset(-2.5), rad + 2.5, if on { self.g.accent } else { self.g.track() }, 2.4); }
    }
    /// 一行放几张卡片、每张多宽
    fn cells(&self, w: f32, lo: usize, hi: usize) -> (usize, f32) {
        let n = (((self.w - 24.0) / (w + 12.0)) as usize).clamp(lo, hi);
        (n, (self.w - 36.0 - 12.0 * (n - 1) as f32) / n as f32)
    }
    fn field(&mut self, t: &str, v: &str, on: bool, a: Act) {
        self.row();
        let g = self.g;
        self.label(t);
        let r = R::new(self.l(), self.y + 6.0, self.e() - self.l(), 26.0);
        g.fill(r, 7.0, g.track());
        if on { g.stroke(r.inset(0.5), 6.5, g.accent, 1.6); }
        // 太长时显示末尾，光标始终可见
        let mut s = v;
        while g.width(s, 12.5, false) > r.w - 20.0 { let mut c = s.chars(); c.next(); s = c.as_str(); }
        g.text(s, R::new(r.x + 9.0, r.y, r.w - 12.0, r.h), 12.5, false, Al::L, g.fg());
        if on { g.fill(R::new(r.x + 10.0 + g.width(s, 12.5, false), r.y + 5.0, 1.5, 16.0), 0.0, g.accent); }
        self.hit(r, a);
        self.y += 38.0;
    }
    fn field_combo(&mut self, t: &str, v: &str, placeholder: Option<&str>, on: bool, a: Act, drop_a: Act) {
        self.row();
        let g = self.g;
        self.label(t);
        let full = R::new(self.l(), self.y + 6.0, self.e() - self.l(), 26.0);
        let r = R::new(full.x, full.y, (full.w - 30.0).max(60.0), 26.0);
        let b = R::new(full.x + full.w - 26.0, full.y, 26.0, 26.0);
        g.fill(r, 7.0, g.track());
        if on { g.stroke(r.inset(0.5), 6.5, g.accent, 1.6); }
        let (show, ink) = if !on && v.is_empty() {
            (placeholder.unwrap_or(""), g.fg2())
        } else {
            (v, g.fg())
        };
        let mut s = show;
        while g.width(s, 12.5, false) > r.w - 20.0 {
            let mut c = s.chars();
            if on || !v.is_empty() { c.next(); s = c.as_str(); }
            else { c.next_back(); s = c.as_str(); }
        }
        g.text(s, R::new(r.x + 9.0, r.y, r.w - 12.0, r.h), 12.5, false, Al::L, ink);
        if on { g.fill(R::new(r.x + 10.0 + g.width(s, 12.5, false), r.y + 5.0, 1.5, 16.0), 0.0, g.accent); }
        g.fill(b, 7.0, g.track());
        if self.over(b) { g.fill(b, 7.0, g.hover()); }
        g.glyph(0xE70D, b, 9.5, g.fg2());
        self.hit(r, a);
        self.hit(b, drop_a);
        self.y += 38.0;
    }
}

/// 方案文件，就是一份完整的配置
fn slot(i: u8) -> std::path::PathBuf { dir().join(format!("slot{i}.ini")) }
thread_local! { static SLOT_AT: std::cell::Cell<[Option<(std::time::Instant, Option<std::time::SystemTime>)>; 4]> = const { std::cell::Cell::new([None; 4]) }; }
/// 方案文件的保存时间。设置页每次重画（鼠标划过、滚动的每一帧）都要显示它，一秒内不重复询问磁盘；保存后用 slot_touch 立刻作废
fn slot_time(i: u8) -> Option<std::time::SystemTime> {
    let mut v = SLOT_AT.get();
    if let Some((at, t)) = v[i as usize & 3] { if at.elapsed().as_millis() < 1000 { return t; } }
    let t = slot(i).metadata().and_then(|m| m.modified()).ok();
    v[i as usize & 3] = Some((std::time::Instant::now(), t));
    SLOT_AT.set(v);
    t
}
fn slot_touch() { SLOT_AT.set([None; 4]); }
fn px(v: f32) -> String { format!("{v:.0}") }
fn pc(v: f32) -> String { format!("{:.0}%", v * 100.0) }
fn auto_px(v: f32) -> String { if v == 0.0 { t!("set.auto").into() } else { px(v) } }

/// 鼠标在设置窗口的哪条边上：(窗口, 边)，决定光标形状
static EDGE: std::sync::Mutex<(isize, u8)> = std::sync::Mutex::new((0, 0));
pub fn cursor(h: isize) -> PCWSTR {
    let (w, e) = *EDGE.lock().unwrap();
    match if w == h { e } else { 0 } { 1 | 2 => IDC_SIZEWE, 4 | 8 => IDC_SIZENS, 5 | 10 => IDC_SIZENWSE, 6 | 9 => IDC_SIZENESW, _ => IDC_ARROW }
}
/// 鼠标移到了设置窗口的 a 上。WM_SETCURSOR 比鼠标移动先到，所以变了就当场换
pub fn edge(h: isize, a: Option<Act>) {
    let e = if let Some(Act::WinSize(e)) = a { e } else { 0 };
    let old = std::mem::replace(&mut *EDGE.lock().unwrap(), (h, e));
    if old.1 != e { unsafe { SetCursor(LoadCursorW(None, cursor(h)).ok()); } }
}

impl App {
    /// 最大化时左上角的位置，以及最多能有多大：让开顶栏和一直显示的 Dock
    fn prefs_room(&self) -> ((f32, f32), (f32, f32)) {
        let (c, s) = (&self.cfg, self.scale);
        let (sw, sh) = ((self.screen.right - self.screen.left) as f32 / s, (self.screen.bottom - self.screen.top) as f32 / s);
        let side = |p: u8| if c.dock_on() && c.dock_pos == p && !c.autohide { self.dock.reserve(c) } else { 0.0 };
        let (l, r) = (side(1), side(2));
        ((l + 8.0, c.bar_top() + 6.0), (sw - l - r - 16.0, sh - c.bar_top() - self.floor(true) - 12.0))
    }
    /// 设置窗口的大小：屏幕放不下就缩小
    fn prefs_size(&self, zoom: bool) -> (f32, f32) {
        let full = self.prefs_room().1;
        let full = (full.0.max(LEAST.0), full.1.max(320.0));
        if zoom { return full; }
        let (w, h) = if self.cfg.win.0 > 0.0 { self.cfg.win } else { SIZE };
        (w.clamp(LEAST.0, full.0), h.clamp(LEAST.1.min(full.1), full.1))
    }
    /// 内容那一栏的左边缘和宽度
    fn column(w: f32) -> (f32, f32) { let (all, w) = (w - SIDE, (w - SIDE).min(WIDE)); (CX + ((all - w) / 2.0).round(), w) }

    /// 一页分成哪几小节，没有就是不分
    fn secs(&self, tab: usize) -> Vec<&'static str> {
        match tab {
            0 => vec![t!("set.sec.styles"), t!("tab.layout"), t!("set.sec.colors"), t!("set.sec.edge"), t!("tab.icons")],
            1 if self.cfg.dock => vec![t!("set.dock.size"), t!("set.behavior"), t!("set.show")],
            2 if self.cfg.bar => vec![t!("set.sec.main"), t!("set.look"), t!("set.sec.items"), t!("set.time"), t!("set.sec.tray")],
            APPS => vec![t!("set.sec.main"), t!("set.sec.content")],
            5 => vec![t!("set.icons.builtin"), t!("set.icons.dock"), t!("set.icons.folder")],
            9 => {
                let mut v = vec![t!("set.sec.main"), t!("set.update"), t!("set.anim"), t!("bug.title")];
                if crate::view::displays().len() > 1 { v.push(t!("set.screens")); }
                v
            }
            _ => vec![],
        }
    }
    fn page(&self, r: &mut Rows) {
        match r.tab {
            0 => self.tab_style(r),
            1 => self.tab_dock(r),
            2 => self.tab_bar(r),
            APPS => self.tab_apps(r),
            4 => self.tab_panel(r),
            5 => self.tab_icons(r),
            CONTROL => self.tab_control(r),
            7 => self.tab_note(r),
            8 => self.tab_keys(r),
            9 => self.tab_sys(r),
            ABOUT => self.tab_about(r),
            _ => self.tab_plug(r),
        }
    }
    /// 所有设置项：把每一页不画地走一遍记下来，不用另外维护一份清单
    fn index(&self, zoom: bool) -> Vec<Found> {
        let (g, (cx, w)) = (&self.g, Self::column(self.prefs_size(zoom).0));
        let (log, tall, mut hits) = (std::cell::RefCell::new(Vec::<Found>::new()), Default::default(), vec![]);
        g.dry.set(true);
        for tab in 0..TABS.len() {
            let secs = self.secs(tab);
            for sec in 0..secs.len().max(1) {
                let n = log.borrow().len();
                let mut r = Rows { g, hits: &mut hits, m: (-1.0, -1.0), y: 0.0, top: 0.0, bot: 0.0, o: self.cfg.o, tall: &tall, gi: 0, from: None, last: f32::MIN, glide: &self.glide, cx, w, y0: 0.0, tab, sec, hd: String::new(), log: Some(&log), carry: None, plug: "", noted: f32::MIN, focus: None };
                self.page(&mut r);
                r.end();
                if let Some(t) = secs.get(sec) { for f in log.borrow_mut()[n..].iter_mut() { f.path.insert(1, t.to_string()); } }
            }
        }
        g.dry.set(false);
        log.into_inner()
    }
    /// 按搜索框里的字重新找一遍
    fn look(&mut self) {
        let Some((q, zoom)) = self.prefs_mut().map(|p| (p.find.to_lowercase(), p.zoom)) else { return };
        let words: Vec<String> = q.split_whitespace().map(String::from).collect();
        let mut v: Vec<(u32, Found)> = if words.is_empty() { vec![] } else { self.index(zoom).into_iter().filter_map(|f| Some((f.score(&words)?, f))).collect() };
        v.sort_by_key(|f| f.0);
        if let Some(p) = self.prefs_mut() { p.found = v.into_iter().map(|f| f.1).collect(); }
    }
    /// 打开第 i 个搜索结果：翻到那一页，滚到它那里，亮一下
    fn jump(&mut self, i: usize) {
        let Some((f, zoom)) = self.prefs_mut().and_then(|p| Some((p.found.get(i)?.clone(), p.zoom))) else { return };
        // 搜完以后窗口可能变过大小、设置可能改过，位置按现在的算
        let r = self.index(zoom).into_iter().find(|x| (x.tab, x.sec, &x.name, &x.path) == (f.tab, f.sec, &f.name, &f.path)).map_or(f.r, |x| x.r);
        if let Some(p) = self.prefs_mut() { (p.tab, p.sec, p.page, p.scroll, p.finding, p.sel) = (f.tab, f.sec, None, (r.y - 90.0).max(0.0), false, 0); p.plug.clear(); }
        self.glide.light(r);
        self.draw_pop();
    }
    /// 方向键选中的结果滚进视野
    pub fn find_show(&mut self) {
        let Some(zoom) = self.prefs_mut().map(|p| p.zoom) else { return };
        let vh = self.prefs_size(zoom).1 - TOP - 20.0;
        self.glide.wheel.set(None);
        if let Some(p) = self.prefs_mut() { let y = p.sel as f32 * 50.0; p.scroll = p.scroll.clamp((y + 50.0 - vh).max(0.0), y); }
        self.draw_pop();
    }
    /// 提交输入时窗口可能正换在 pop 里，也可能不在
    fn draw_prefs_now(&mut self) { if matches!(self.pop, Some(Popup { kind: Kind::Settings, .. })) { self.draw_pop() } else { self.draw_prefs() } }

    /// 拖标题栏移动，拖边和角调大小
    pub fn win_drag(&mut self, a: &Act) {
        let mut c = POINT::default();
        unsafe { let _ = GetCursorPos(&mut c); }
        let (s, o) = (self.scale, (self.screen.left, self.screen.top));
        let (small, ((_, top), most)) = (self.prefs_size(false), self.prefs_room());
        let Some(p) = &mut self.pop else { return };
        if let Act::WinSize(e) = a {
            let (b, dx, dy) = (p.base, (c.x - p.grab.0) as f32 / s, (c.y - p.grab.1) as f32 / s);
            let (w, h) = (b.w + if e & 1 != 0 { -dx } else if e & 2 != 0 { dx } else { 0.0 }, b.h + if e & 4 != 0 { -dy } else if e & 8 != 0 { dy } else { 0.0 });
            // 往上拉到顶栏为止，否则下边会跟着跑
            let high = if e & 4 != 0 { most.1.min(b.y + b.h - top + 6.0) } else { most.1 };
            let (w, h) = (w.min(most.0).max(LEAST.0).round(), h.min(high).max(LEAST.1.min(most.1)).round());
            let at = (if e & 1 != 0 { b.x + b.w - w } else { b.x }, if e & 4 != 0 { b.y + b.h - h } else { b.y });
            if self.cfg.win == (w, h) { return; }
            self.cfg.win = (w, h);
            p.at = At::Free(at.0, at.1);
            return self.draw_pop();
        }
        let (mut nx, mut ny) = (c.x - p.grab.0, c.y - p.grab.1);
        if (nx, ny) == (p.surf.x, p.surf.y) { return; }
        // 最大化时拖标题栏：先变回原来的大小，鼠标仍在标题栏上同样的比例处
        let back = p.zoom;
        if back {
            if (nx - p.surf.x).abs().max((ny - p.surf.y).abs()) < 5 { return; }
            p.zoom = false;
            p.grab.0 = ((p.grab.0 as f32 / p.surf.w as f32) * (small.0 + 2.0 * M) * s) as i32;
            (nx, ny) = (c.x - p.grab.0, c.y - p.grab.1);
        } else { p.surf.shift(nx, ny); }
        p.at = At::Free((nx - o.0) as f32 / s + M, (ny - o.1) as f32 / s + M);
        if back { self.draw_pop(); }
    }

    pub fn settings(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>) -> (f32, f32, f32) {
        let (ww, h) = self.prefs_size(p.zoom);
        let cw = ww - SIDE;
        let (cx, w) = Self::column(ww);
        let rad = self.pop_rad(&p.kind);
        // 内容区不透光：浅灰的底上放白卡片（深色时是近黑的底上放稍亮的卡片），颜色不受壁纸影响；边栏透出磨砂玻璃
        g.clip(Some(R::new(CX, M, cw, h)));
        let ground = if g.pal > 0 { g.base(1.0) } else if g.dark { rgba(0x1C1C1E, 1.0) } else { rgba(0xF2F2F7, 1.0) };
        g.fill(R::new(CX - 40.0, M, cw + 40.0, h), rad, ground);
        g.clip(None);
        g.fill(R::new(CX - 0.7, M + 1.0, 0.7, h - 2.0), 0.0, g.line());
        hits.push((R::new(M, M, ww, TOP), Act::WinMove));

        // 红黄绿按钮，鼠标靠近时显示符号
        let near = R::new(M + 10.0, M + 10.0, 70.0, 28.0).has(p.mouse.0, p.mouse.1);
        for (i, (c, k)) in [(0xFF5F57, 0xE711), (0xFEBC2E, 0xE738), (0x28C840, 0xE740)].into_iter().enumerate() {
            let (x, y) = (M + 25.0 + i as f32 * 20.0, M + 24.0);
            g.circle(x, y, 6.3, rgba(c, 1.0));
            g.stroke(R::new(x - 6.0, y - 6.0, 12.0, 12.0), 6.0, rgba(0, 0.14), 0.6);
            if near { g.glyph(k, R::new(x - 6.0, y - 6.0, 12.0, 12.0), 7.0, rgba(0, 0.62)); }
            hits.push((R::new(x - 10.0, y - 11.0, 20.0, 22.0), Act::Win(i as u8)));
        }

        // 搜索框
        let on = p.focus.as_deref() == Some(FIND);
        let q = R::new(M + 10.0, M + TOP - 4.0, SIDE - 20.0, 30.0);
        g.fill(q, 8.0, g.track());
        if on { g.stroke(q.inset(0.5), 7.5, g.accent, 1.5); } else if q.has(p.mouse.0, p.mouse.1) { g.fill(q, 8.0, g.hover()); }
        g.glyph(0xE721, R::new(q.x + 7.0, q.y, 20.0, q.h), 12.0, g.fg2());
        hits.push((q, Act::PlugFocus(FIND.into())));
        let t = R::new(q.x + 30.0, q.y, q.w - 54.0, q.h);
        if p.find.is_empty() { g.text(t!("set.find"), t, 12.5, false, Al::L, g.fg2()); }
        // 太长时显示末尾，光标始终可见
        let mut s = p.find.as_str();
        while g.width(s, 12.5, false) > t.w - 4.0 { let mut c = s.chars(); c.next(); s = c.as_str(); }
        g.text(s, t, 12.5, false, Al::L, g.fg());
        if on { g.fill(R::new(t.x + if s.is_empty() { -2.0 } else { g.width(s, 12.5, false) + 1.0 }, q.y + 7.0, 1.5, 16.0), 0.0, g.accent); }
        if !p.find.is_empty() {
            let x = R::new(q.x + q.w - 26.0, q.y + 4.0, 22.0, 22.0);
            if x.has(p.mouse.0, p.mouse.1) { g.fill(x, 11.0, g.hover()); }
            g.glyph(0xE711, x, 8.0, g.fg2());
            hits.push((x, Act::FindClear));
        }
        let find = p.finding && !p.find.trim().is_empty();

        // 窗口矮时每项收窄一点
        let ty = M + TOP + 36.0;
        let step = ((h - (ty - M) - 8.0) / TABS.len() as f32).min(34.0);
        for (i, (t, ic, c)) in TABS.into_iter().enumerate() {
            let t = tr(t);
            let r = R::new(M + 10.0, ty + i as f32 * step, SIDE - 20.0, step - 2.0);
            // 选中的底色在原地亮起来，上一项同时暗下去
            let want = if !find && p.tab == i { 1.0 } else { 0.0 };
            let on = if g.dry.get() { want } else { self.glide.at_in(&format!("#tab{i}"), want, r.inset(-1.0)) };
            if on > 0.0 { g.fill(r, 9.0, C { a: g.accent.a * on, ..g.accent }); }
            if (find || p.tab != i) && r.has(p.mouse.0, p.mouse.1) { g.fill(r, 9.0, g.hover()); }
            let k = (r.h - 5.0).min(21.0);
            let q = R::new(r.x + 8.0, r.y + (r.h - k) / 2.0, k, k);
            g.fill(q, 5.5, rgba(c, 1.0));
            g.fill(R::new(q.x, q.y, k, k * 0.48), 5.5, rgba(0xFFFFFF, 0.12));
            // 图标与强调色相近时也分得开
            if on > 0.0 { g.stroke(q.inset(-0.5), 6.0, rgba(0xFFFFFF, 0.55 * on), 1.0); }
            g.glyph(ic, q, k * 0.57, rgba(0xFFFFFF, 1.0));
            g.text(t, R::new(r.x + 38.0, r.y, r.w - 40.0, r.h), 13.0, false, Al::L, mix(g.fg(), rgba(0xFFFFFF, 1.0), on));
            hits.push((r, Act::Tab(i)));
        }

        // 标题；插件子页面多一个返回按钮
        let page = p.page.as_ref().filter(|_| !find).and_then(|id| self.plugins.list.iter().find(|x| x.id == *id));
        let store = !find && p.page.as_deref() == Some(crate::store::PAGE);
        let mut tx = cx + 24.0;
        if page.is_some() || store {
            let b = R::new(cx + 16.0, M + 11.0, 30.0, 28.0);
            g.fill(b, 14.0, g.track());
            if b.has(p.mouse.0, p.mouse.1) { g.fill(b, 14.0, g.hover()); }
            g.glyph(0xE76B, b, 11.0, g.fg());
            hits.push((b, Act::PlugPage(String::new())));
            tx = cx + 58.0;
        }
        g.text(if find { t!("set.find.title") } else { page.map(|x| x.name.as_str()).unwrap_or(if store { t!("set.store") } else { tr(TABS[p.tab].0) }) }, R::new(tx, M + 11.0, 380.0, 30.0), 17.0, true, Al::L, g.fg());

        // 插件页的几个动作放在标题右边，滚到哪都点得到；从右往左排
        if p.tab == PLUG && !find && !store && page.is_none() {
            let mut x = cx + w - 18.0;
            for (t, a) in [(t!("set.plugins.folder"), Act::PlugDir), (t!("set.reload"), Act::PlugReload)] {
                let bw = g.width(t, 12.5, false) + 26.0;
                let b = R::new(x - bw, M + 12.0, bw, 28.0);
                x -= bw + 8.0;
                plate(g, b, 8.4);
                if b.has(p.mouse.0, p.mouse.1) { g.fill(b, 8.4, g.hover()); }
                g.text(t, b, 12.5, false, Al::C, g.fg());
                hits.push((b, a));
            }
        }

        // 小节：标题下面的一排，不跟着滚
        let secs = if find || page.is_some() || store { vec![] } else { self.secs(p.tab) };
        let sec = p.sec.min(secs.len().saturating_sub(1));
        if !secs.is_empty() {
            let tw: Vec<f32> = secs.iter().map(|t| g.width(t, 12.5, true) + 12.0).collect();
            let sum = tw.iter().sum::<f32>();
            let pad = ((w - 36.0 - sum) / secs.len() as f32).clamp(0.0, 18.0);
            let bg = R::new(cx + 18.0, M + TOP - 4.0, sum + pad * secs.len() as f32, 30.0);
            g.fill(bg, 15.0, g.track());
            let left = |i: usize| tw[..i].iter().sum::<f32>() + pad * i as f32;
            let go = |k: &str, to: f32| if g.dry.get() { to } else { self.glide.at_in(&format!("#{}{k}", p.tab), to, bg.inset(-2.0)) };
            g.knob(R::new(bg.x + go("左", left(sec)), bg.y, go("宽", tw[sec] + pad), 30.0).inset(2.0));
            for (i, t) in secs.iter().enumerate() {
                let r = R::new(bg.x + left(i), bg.y, tw[i] + pad, 30.0);
                if i != sec && r.has(p.mouse.0, p.mouse.1) { g.fill(r.inset(2.0), 13.0, g.hover()); }
                g.text(t, r, 12.5, i == sec, Al::C, if i == sec { g.on_knob() } else { g.fg() });
                hits.push((r, Act::Sec(i)));
            }
        }

        let (top, bot) = (M + TOP + if secs.is_empty() { 0.0 } else { 34.0 }, M + h - 1.0);
        if g.dry.get() { self.tall.borrow_mut().clear(); }
        // 换页时新内容整页原地淡入
        let k = if g.dry.get() { 1.0 } else { self.glide.page(&if find { "搜索".into() } else { format!("{}/{sec}/{}", p.tab, p.page.as_deref().unwrap_or("")) }) };
        let view = R::new(CX, top, cw, bot - top);
        if !g.dry.get() && (self.glide.turning() || self.glide.wheel.get().is_some()) { self.glide.mark(R::new(CX, top - 2.0, cw, bot - top + 3.0)); }
        if k < 1.0 { g.sheer(view, k); }
        g.clip(Some(view));
        let y0 = top - p.scroll;
        let mut r = Rows { g, hits, m: p.mouse, y: y0, top, bot, o: self.cfg.o, tall: &self.tall, gi: 0, from: None, last: f32::MIN, glide: &self.glide, cx, w, y0, tab: p.tab, sec, hd: String::new(), log: None, carry: p.carry.as_ref(), plug: &p.plug, noted: f32::MIN, focus: p.focus.as_deref() };
        match page {
            Some(x) => self.page_plug(&mut r, x, p),
            _ if store => self.page_store(&mut r, p),
            _ if find => self.page_find(&mut r, p),
            _ => {
                // 小节里直接从卡片开始的，与上面留一点空
                if !secs.is_empty() { r.y += 6.0; }
                r.y0 = r.y;
                self.page(&mut r)
            }
        }
        r.end();
        let max = (r.y + p.scroll - bot + 14.0).max(0.0);
        g.clip(None);
        if k < 1.0 { g.unlayer(); }
        // 还有内容时在边缘淡出，不生硬地切断
        let solid = C { a: 1.0, ..ground };
        let more = ((max - p.scroll) / 24.0).clamp(0.0, 1.0);
        if more > 0.0 {
            // 与窗口同样的圆角，不从角上溢出去
            g.clip(Some(R::new(CX, bot - 26.0, cw, 27.0)));
            g.wash(R::new(CX - 40.0, bot - 52.0, cw + 39.0, 52.0), rad - 1.0, &[C { a: 0.0, ..solid }, C { a: 0.0, ..solid }, C { a: 0.85 * more, ..solid }]);
            g.clip(None);
        }
        let under = (p.scroll / 16.0).clamp(0.0, 1.0);
        if under > 0.0 { let l = g.line(); g.fill(R::new(CX, top - 0.7, cw, 0.7), 0.0, C { a: l.a * under, ..l }); }
        if max > 0.0 {
            let vh = bot - top;
            let k = vh / (vh + max);
            g.fill(R::new(CX + cw - 10.0, top + 2.0 + (vh * (1.0 - k) - 14.0).max(0.0) * p.scroll / max, 4.0, vh * k - 4.0), 2.0, g.track());
        }
        // 四边和四角：拖动调大小
        if !p.zoom {
            for (x, w, a) in [(M - 3.0, 8.0, 1u8), (M + 14.0, ww - 28.0, 0), (M + ww - 5.0, 8.0, 2)] {
                for (y, h, b) in [(M - 3.0, 8.0, 4u8), (M + 14.0, h - 28.0, 0), (M + h - 5.0, 8.0, 8)] {
                    let e = a | b;
                    // 角上放宽一些，好点中
                    let r = if a > 0 && b > 0 { R::new(if a == 1 { x } else { x - 6.0 }, if b == 4 { y } else { y - 6.0 }, 14.0, 14.0) } else { R::new(x, y, w, h) };
                    if e > 0 { hits.push((r, Act::WinSize(e))); }
                }
            }
        }
        (ww, h, max)
    }

    /// 搜索结果：每行一项，写明在哪一页
    fn page_find(&self, r: &mut Rows, p: &Popup) {
        let g = r.g;
        if p.found.is_empty() {
            g.text(&t!("set.find.none", p.find.trim()), R::new(r.cx + 18.0, r.y + 40.0, r.w - 36.0, 24.0), 13.0, false, Al::C, g.fg2());
            r.y += 100.0;
            return;
        }
        r.y += 2.0;
        for (i, f) in p.found.iter().enumerate() {
            r.row();
            let q = R::new(r.cx + 18.0, r.y, r.w - 36.0, 50.0);
            if q.y < r.bot && q.y + q.h > r.top {
                if i == p.sel { let a = g.accent; g.fill(q.inset(3.0), 9.0, C { a: 0.18, ..a }); }
                if r.over(q) { g.fill(q.inset(3.0), 9.0, g.hover()); }
                let (_, ic, c) = TABS[f.tab];
                let b = R::new(r.x(), q.y + 13.0, 24.0, 24.0);
                g.fill(b, 6.0, rgba(c, 1.0));
                g.glyph(ic, b, 13.0, rgba(0xFFFFFF, 1.0));
                g.text(&f.name, R::new(b.x + 36.0, q.y + 7.0, q.w - 90.0, 20.0), 13.0, false, Al::L, g.fg());
                g.text(&f.place(), R::new(b.x + 36.0, q.y + 26.0, q.w - 90.0, 16.0), 11.0, false, Al::L, g.fg2());
                g.glyph(0xE76C, R::new(r.e() - 12.0, q.y, 12.0, q.h), 9.0, g.fg2());
                r.hit(q, Act::Jump(i));
            }
            r.y += 50.0;
        }
    }

    fn tab_style(&self, r: &mut Rows) {
        let g = r.g;
        if r.sec == 0 {
            let (n, cw) = r.cells(160.0, 3, 5);
            for (i, p) in PRESETS.iter().enumerate() {
                self.card(r, (i, n, cw), (tr(p.name), tr(p.note)), p.on(&self.cfg.o), Act::Preset(i), |b, k| self.sample(g, b, p, k));
            }
            r.y += 4.0 + PRESETS.len().div_ceil(n) as f32 * CARD_STEP;
            if self.undo_look.is_some() { r.btns(vec![(t!("set.style.undo"), g.accent, Act::Preset(usize::MAX))]); }
            r.note(t!("set.style.note"));
            r.head(t!("set.slots"));
            for i in 1..=3u8 {
                let have = slot_time(i).map(|t| t.elapsed().map(|d| d.as_secs()).unwrap_or(0));
                r.row();
                r.seen(&t!("set.slot", i), "");
                g.text(&t!("set.slot", i), R::new(r.x(), r.y, 70.0, 38.0), 13.0, false, Al::L, g.fg());
                g.text(&match have { None => t!("set.slot.none").into(), Some(s) if s < 60 => t!("set.slot.now").into(), Some(s) => t!("set.slot.ago", crate::monitor::span(s)) }, R::new(r.x() + 74.0, r.y, 200.0, 38.0), 11.5, false, Al::L, g.fg2());
                let fg = g.fg();
                r.btn(R::new(r.e() - 64.0, r.y + 6.0, 64.0, 26.0), if have.is_some() { t!("set.slot.over") } else { t!("set.slot.save") }, fg, Act::Slot(i, true));
                if have.is_some() { let c = g.accent; r.btn(R::new(r.e() - 134.0, r.y + 6.0, 64.0, 26.0), t!("set.slot.use"), c, Act::Slot(i, false)); }
                r.y += 38.0;
            }
            if self.undo.is_some() { r.btns(vec![(t!("set.slot.undo"), g.accent, Act::Layout(usize::MAX))]); }
            r.note(t!("set.slot.note"));
            return;
        }
        if r.sec == 1 { return self.tab_layout(r); }
        if r.sec == 2 {
            r.head(t!("set.palette"));
            let sw = (r.w - 36.0 - 30.0) / 4.0;
            for (i, p) in crate::config::PALS.iter().enumerate() {
                let q = R::new(r.cx + 18.0 + (i % 4) as f32 * (sw + 10.0), r.y + (i / 4) as f32 * 44.0, sw, 36.0);
                let (bg, fg) = if g.dark { p.dark } else { p.light };
                r.seen_in(q, tr(p.name), "");
                g.fill(q, 10.0, rgba(bg, 1.0));
                g.stroke(q.inset(0.5), 9.5, g.line(), 1.0);
                g.circle(q.x + 16.0, q.y + 18.0, 5.5, rgba(p.accent, 1.0));
                g.text(tr(p.name), R::new(q.x + 28.0, q.y, sw - 32.0, 36.0), 12.0, true, Al::L, rgba(fg, 1.0));
                let on = self.cfg.palette as usize == i;
                r.ring(q, 10.0, on, q);
                r.hit(q, Act::Pick("palette", i as u8));
            }
            r.y += 3.0 * 44.0;
            r.head(t!("set.look"));
            r.pick(t!("set.mode"), "theme", &[t!("set.mode.auto"), t!("set.light"), t!("set.dark"), t!("set.mode.night")]);
            let cs: Vec<_> = std::iter::once(None).chain(ACCENTS.map(Some)).collect();
            r.dots(t!("set.accent"), &cs, (!self.cfg.accent_auto).then_some(self.cfg.accent), |c| Act::Accent(c.unwrap_or(u32::MAX)));
            r.note(t!("set.accent.note"));
            r.pick(t!("set.font"), "font", &[t!("set.font.system"), t!("set.font.yahei"), t!("set.font.dengxian"), t!("set.font.song"), t!("set.font.kai"), t!("set.font.pingfang")]);
            r.head(t!("set.ui"));
            r.slide(t!("set.ui.scale"), "ui_scale", pc);
            r.switch(t!("set.ui.follow"), t!("set.ui.follow.sub"), self.cfg.text_follow, Act::Toggle("text_follow"));
            r.note(t!("set.ui.note"));
            return;
        }
        if r.sec == 4 {
            r.flip(t!("set.tile"), "tile");
            r.pick(t!("set.icon.look"), "icon_look", &[t!("set.icon.original"), t!("set.mono"), t!("set.icon.accent"), t!("set.icon.soft")]);
            r.pick(t!("set.dot"), "dot_style", &[t!("set.dot.default"), t!("set.dot.dot"), t!("set.dot.dash"), t!("set.dot.bar"), t!("set.dot.square"), t!("set.none")]);
            r.flip(t!("set.dot.accent"), "dot_accent");
            r.switch(t!("set.dot.many"), t!("set.dot.many.sub"), self.cfg.dot_many, Act::Toggle("dot_many"));
            return;
        }
        r.head(t!("set.dock.material"));
        r.pick(t!("set.material"), "style", &[t!("set.frost"), t!("set.liquid"), t!("set.clear"), t!("set.solid")]);
        r.slide(t!("set.tint"), "alpha", pc);
        r.switch(t!("set.lens"), t!("set.lens.sub"), self.cfg.lens, Act::Toggle("lens"));
        if self.cfg.lens && !crate::lens::on() { r.note(if sys::win10() { t!("set.lens.old") } else { t!("set.lens.off") }); }
        if self.cfg.needs_glass() { r.slide(t!("set.blur"), "blur", pc); }
        if !sys::transparency() { r.note(t!("set.transparency")); }
        r.head(t!("set.edge"));
        r.dropdown(t!("set.finish"), "finish", &crate::config::FINISHES);
        r.slide(t!("set.border"), "edge", pc);
        r.slide(t!("set.shadow"), "shadow", pc);
        r.pick(t!("set.pills"), "bar_pill", &[t!("set.pills.off"), t!("set.pills.zone"), t!("set.pills.module")]);
    }

    fn tab_layout(&self, r: &mut Rows) {
        use crate::layout::LAYOUTS;
        let g = r.g;
        let (n, cw) = r.cells(160.0, 3, 5);
        for (i, p) in LAYOUTS.iter().enumerate() {
            self.card(r, (i, n, cw), (tr(p.name), tr(p.note)), p.on(&self.cfg), Act::Layout(i), |b, k| {
                let back = self.backdrop(g, b, k);
                p.sample(g, b, k, &back, &self.card_icons(self.cfg.icon_look, self.cfg.tile));
            });
        }
        r.y += LAYOUTS.len().div_ceil(n) as f32 * CARD_STEP + 6.0;
        if self.undo.is_some() { r.btns(vec![(t!("set.layout.undo"), g.accent, Act::Layout(usize::MAX))]); }
        r.note(t!("set.layout.note1"));
        r.note(t!("set.layout.note2"));
    }

    fn tab_icons(&self, r: &mut Rows) {
        let g = r.g;
        if r.sec == 0 {
            r.flip(t!("set.mac_icons"), "mac_icons");
            r.flip(t!("set.tile_custom"), "tile_custom");
            let bin = |t: &str| self.icons.get(t, t, 0, 96);
            let mac = self.cfg.mac_icons;
            let slots = [
                ("#prefs", t!("set.icons.prefs")),
                ("#apps", t!("set.icons.apps")),
                ("#bin", t!("set.icons.bin")),
                ("#bin1", t!("set.icons.bin1")),
                ("#logo", t!("set.icons.logo")),
                ("#control", t!("tab.control")),
                ("#bell", t!("set.icons.bell")),
                ("#wifi", t!("set.icons.wifi")),
                ("#wifi_off", t!("set.icons.wifi_off")),
                ("#wired", t!("set.icons.wired")),
                ("#vol_high", t!("set.icons.vol_high")),
                ("#vol_mid", t!("set.icons.vol_mid")),
                ("#vol_low", t!("set.icons.vol_low")),
                ("#vol_mute", t!("set.icons.vol_mute")),
                ("#more", t!("set.icons.more")),
            ];
            for (k, name) in slots {
                let set = self.cfg.image(k).is_some();
                let y = r.y;
                let bar_tpl = matches!(k, "#logo" | "#control" | "#bell" | "#wifi" | "#wifi_off" | "#wired" | "#vol_high" | "#vol_mid" | "#vol_low" | "#vol_mute" | "#more");
                r.icon(name, k, set, |g, q| {
                    let bm = if bar_tpl { self.builtin_tpl(k, g.fg()) } else { self.builtin(k) };
                    if let Some(b) = bm { return g.image(&b, q, 1.0); }
                    let fg = g.fg();
                    let ir = q.inset(6.0);
                    match k {
                        "#prefs" => crate::dock::prefs_icon(g, q),
                        "#apps" => crate::dock::apps_icon(g, q),
                        "#logo" => crate::bar::logo(g, self.cfg.logo, q.x + q.w / 2.0, q.y + q.h / 2.0, fg, 1.3),
                        "#control" if mac => crate::mac_icons::control(g, ir, fg),
                        "#control" => g.glyph(0xE9E9, q, 18.0, fg),
                        "#bell" if mac => crate::mac_icons::bell(g, ir, false, fg),
                        "#bell" => g.glyph(0xEA8F, q, 18.0, fg),
                        "#wifi" if mac => crate::mac_icons::wifi(g, ir, crate::sys::Net::Wifi, fg),
                        "#wifi" => g.glyph(crate::bar::wifi_glyph(crate::sys::Net::Wifi), q, 18.0, fg),
                        "#wifi_off" if mac => crate::mac_icons::wifi(g, ir, crate::sys::Net::Off, fg),
                        "#wifi_off" => g.glyph(crate::bar::wifi_glyph(crate::sys::Net::Off), q, 18.0, fg),
                        "#wired" if mac => crate::mac_icons::wifi(g, ir, crate::sys::Net::Wired, fg),
                        "#wired" => g.glyph(crate::bar::wifi_glyph(crate::sys::Net::Wired), q, 18.0, fg),
                        "#vol_high" if mac => crate::mac_icons::volume(g, ir, Some((1.0, false)), fg),
                        "#vol_high" => g.glyph(crate::bar::vol_glyph(Some((1.0, false))), q, 18.0, fg),
                        "#vol_mid" if mac => crate::mac_icons::volume(g, ir, Some((0.5, false)), fg),
                        "#vol_mid" => g.glyph(crate::bar::vol_glyph(Some((0.5, false))), q, 18.0, fg),
                        "#vol_low" if mac => crate::mac_icons::volume(g, ir, Some((0.2, false)), fg),
                        "#vol_low" => g.glyph(crate::bar::vol_glyph(Some((0.2, false))), q, 18.0, fg),
                        "#vol_mute" if mac => crate::mac_icons::volume(g, ir, Some((0.0, true)), fg),
                        "#vol_mute" => g.glyph(crate::bar::vol_glyph(Some((0.0, true))), q, 18.0, fg),
                        "#more" if mac => crate::mac_icons::more(g, ir, fg),
                        "#more" => g.glyph(0xE70D, q, 14.0, fg),
                        _ => if let Some(b) = bin(if k == "#bin" { "bin:0" } else { "bin:1" }) { g.image(&b, q, 1.0) },
                    }
                });
                debug_assert!(r.y > y);
            }
            return;
        }
        if r.sec == 1 {
            for it in crate::dock::flat(&self.dock.items).filter(|i| i.k == crate::dock::K::App) {
                r.icon(&it.name, &it.key, self.icon_own(it), |g, q| if let Some(b) = self.icons.get(&it.icon_key(), if it.icon.is_empty() { &it.target } else { &it.icon }, it.wins.first().copied().unwrap_or(0), 96) { g.image(&b, q, 1.0) });
            }
            r.note(t!("set.icons.note"));
            return;
        }
        let fg = g.fg();
        r.btns(vec![(t!("set.icons.folder.open"), fg, Act::IconDir), (t!("set.reload"), fg, Act::Reload), (t!("set.icons.reset"), rgba(0xFF3B30, 1.0), Act::IconReset)]);
        r.note(&t!("set.icons.found", self.pack.len()));
    }

    fn tab_control(&self, r: &mut Rows) {
        let g = r.g;
        for (kind, t) in [(0u8, t!("set.ctl.tiles")), (1, t!("set.ctl.rows")), (2, t!("set.ctl.buttons"))] {
            r.head(t);
            let l = self.cfg.ctl_line(kind);
            for (n, i) in l.iter().copied().enumerate() {
                let Some((_, name, ic, _)) = crate::config::ctl(i) else { continue };
                let on = self.cfg.control.contains(&i);
                let y = r.y;
                r.switch(&format!("        {name}"), "", on, Act::Ctl(i));
                g.glyph(ic, R::new(r.x(), y, 22.0, 38.0), 15.0, if on { g.fg() } else { g.fg2() });
                for (k, (c, d)) in [(0xE70E, -1), (0xE70D, 1)].into_iter().enumerate() {
                    if if d < 0 { n == 0 } else { n + 1 >= l.len() } { continue; }
                    let q = R::new(r.e() - 108.0 + k as f32 * 28.0, y + 6.0, 26.0, 26.0);
                    if r.over(q) { g.fill(q, 13.0, g.hover()); }
                    g.glyph(c, q, 10.0, g.fg2());
                    r.hit(q, Act::CtlMove(i, d));
                }
            }
        }
        r.btns(vec![(t!("set.reset"), g.fg(), Act::CtlReset)]);
        r.note(t!("set.ctl.note"));
    }

    /// 一张卡片：小样、名字、说明。指着它时整张浮起来，f 按进度 k（0..1）画小样
    fn card(&self, r: &mut Rows, (i, n, w): (usize, usize, f32), (name, note): (&str, &str), on: bool, a: Act, f: impl Fn(R, f32)) {
        let g = r.g;
        let q = R::new(r.cx + 18.0 + (i % n) as f32 * (w + 12.0), r.y + 4.0 + (i / n) as f32 * CARD_STEP, w, CARD_STEP - 10.0);
        let b = R::new(q.x, q.y, w, CARD_H);
        r.seen_in(q, name, note);
        if !g.dry.get() {
            let area = q.inset(-9.0);
            let k = self.glide.slow_in(&format!("卡片{i}"), r.over(q) as u8 as f32, 0.55, area);
            if !g.out(area, 0.0) {
                g.zoom((b.x + b.w / 2.0, b.y + b.h / 2.0), 1.0 + 0.035 * k, || {
                    // 浮起来的影子
                    if k > 0.01 { for d in 1..=6 { let d = d as f32 * 1.4; g.stroke(R::new(b.x - d, b.y - d + 2.0, b.w + 2.0 * d, b.h + 2.0 * d), 12.0 + d, rgba(0, 0.07 * k * (1.0 - d / 10.0)), 1.6); } }
                    if let Some(p) = g.round(b, 12.0) { g.layer(b, &p, 1.0); f(b, k); g.unlayer(); }
                    g.stroke(b.inset(0.4), 11.6, rgba(0, 0.14), 0.8);
                    if on { g.stroke(b.inset(-2.5), 14.5, g.accent, 2.4); } else if k > 0.01 { g.stroke(b.inset(-1.5), 13.5, C { a: 0.55 * k, ..g.accent }, 1.6); }
                });
                g.text(name, R::new(q.x, q.y + CARD_H + 5.0, w, 18.0), 12.5, on, Al::C, g.fg());
                g.text(note, R::new(q.x, q.y + CARD_H + 22.0, w, 16.0), 10.5, false, Al::C, g.fg2());
            }
        }
        r.hit(q, a);
    }
    /// 小样的桌面：主人自己的壁纸，指着时慢慢推近
    fn backdrop(&self, g: &Gfx, b: R, k: f32) -> Back {
        let Some((pic, fog)) = self.icons.card_wall(g) else {
            g.wash(b, 0.0, &[0x24406F, 0x4E7FB8, 0xB9D3EA].map(|c| rgba(c, 1.0)));
            return Back(None);
        };
        let z = unsafe { pic.GetSize() };
        let s = (b.w / z.width).max(b.h / z.height) * (1.0 + 0.07 * k);
        let (w, h) = (z.width * s, z.height * s);
        let at = R::new(b.x + (b.w - w) / 2.0, b.y + (b.h - h) / 2.0, w, h);
        g.image_part(&pic, at, b, 0.0, 1.0);
        Back(Some((fog, at)))
    }
    /// 小样里的应用图标：Dock 上的前几个，读不到图标的跳过
    fn card_icons(&self, look: u8, tile: bool) -> Pics {
        let a = self.g.accent;
        let c = |v: f32| (v * 255.0).round() as u32;
        let accent = c(a.r) << 16 | c(a.g) << 8 | c(a.b);
        crate::dock::flat(&self.dock.items).filter(|i| i.k == crate::dock::K::App).take(8)
            .map(|i| self.icons.card(look, tile, accent, &i.icon_key(), if i.icon.is_empty() { &i.target } else { &i.icon }, i.wins.first().copied().unwrap_or(0))).filter(|b| b.is_some()).take(5).collect()
    }

    /// 风格小样：主人的壁纸和应用，加上这套风格的顶栏和 Dock
    fn sample(&self, g: &Gfx, b: R, p: &Preset, k: f32) {
        let back = self.backdrop(g, b, k);
        let pics = self.card_icons(p.look, p.tile);
        // 经典风格自带配色；新的用正在用的配色
        let (bg, fg) = { let p = &crate::config::PALS[p.pal as usize]; if g.dark { p.dark } else { p.light } };
        let (was, ink) = (g.finish.replace(p.finish), g.ink.get());
        // 底板：玻璃的先露出模糊的壁纸
        let board = |r: R, rad: f32, s: u8, a: f32| {
            if s < CLEAR { back.frost(g, r, rad, p.blur); }
            // 借用「透明」的底色，正用着哪种材质都画得一样
            if p.float.is_some() { g.plate(r, rad, (if s == SOLID { SOLID } else { CLEAR }, a)); }
            else if s != CLEAR {
                for d in 1..=4 { let d = d as f32; g.stroke(R::new(r.x - d, r.y - d + 0.6, r.w + 2.0 * d, r.h + 2.0 * d), rad + d, rgba(0, 0.045 * (1.0 - d / 5.0)), 1.1); }
                g.fill(r, rad, rgba(bg, if s == SOLID { 1.0 } else { a }));
                if s == FROST { g.stroke(r.inset(0.4), rad, rgba(0xFFFFFF, if g.dark { 0.2 } else { 0.5 }), 0.7); }
            }
            if s == LIQUID { g.liquid(r, rad); }
        };
        // 顶栏
        let (gap, brad) = p.float.unwrap_or_default();
        let (m, h) = (gap * 0.75, 14.0);
        let bar = R::new(b.x + m, b.y + m, b.w - 2.0 * m, h);
        let (bs, ba) = (p.bar.0 - 1, p.bar.1);
        // 看得见壁纸的顶栏，文字按壁纸明暗挑颜色，与真的一样
        let see = bs != SOLID && ba <= 0.5;
        let lit = if see { crate::wall::get().is_none_or(|w| w.top <= 0.62) } else { g.dark };
        if see { g.ink.set(if lit { 1 } else { 2 }); }
        if bs != CLEAR {
            if gap > 0.0 { board(bar, brad.min(h / 2.0), bs, ba); } else {
                if bs < CLEAR { back.frost(g, bar, 0.0, p.blur); }
                let t = if p.float.is_none() && p.pal > 0 { rgba(bg, ba) } else if see { rgba(if lit { 0x1E1E20 } else { 0xF6F6F8 }, ba) } else if p.float.is_none() { rgba(bg, ba) } else { g.wear(bar, g.tint(SOLID, ba)) };
                g.fill(bar, 0.0, t);
                g.trim(bar, false, t.a);
            }
        }
        let c = if p.pill > 0 || see { if p.pill > 0 || lit { rgba(0xFFFFFF, 0.95) } else { rgba(0x101012, 0.9) } } else if p.float.is_none() { rgba(fg, 0.95) } else { g.fg() };
        let app = crate::dock::flat(&self.dock.items).find(|i| i.k == crate::dock::K::App).map(|i| i.name.as_str()).unwrap_or("DeskGlaze");
        let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        let (app, time) = (app.chars().take(8).collect::<String>(), format!("{:02}:{:02}", t.wHour, t.wMinute));
        let (aw, tw) = (g.width(&app, 7.0, true).ceil() + 1.0, g.width(&time, 7.0, false).ceil() + 1.0);
        let (l, e) = (bar.x + 7.0, bar.x + bar.w - 7.0);
        if p.pill > 0 {
            let pill = |x: f32, w: f32| g.fill(R::new(x, bar.y + 1.0, w, h - 2.0), h / 2.0 - 1.0, rgba(0x1E1E20, 0.55));
            if p.pill == 1 { pill(l - 4.0, 13.0 + aw + 6.0); pill(e - tw - 27.0, tw + 31.0); } else { pill(l - 4.0, 13.0); pill(l + 11.0, aw + 6.0); pill(e - tw - 28.0, 23.0); pill(e - tw - 3.0, tw + 6.0); }
        }
        let shift = if p.pill == 2 { 14.0 } else { 12.0 };
        crate::bar::logo(g, self.cfg.logo, l + 2.5, bar.y + h / 2.0, c, 0.42);
        g.text(&app, R::new(l + shift, bar.y, aw, h), 7.0, true, Al::L, c);
        g.text(&time, R::new(e - tw, bar.y, tw, h), 7.0, false, Al::R, c);
        for (i, ic) in [0xE701, 0xE767].into_iter().enumerate() { g.glyph(ic, R::new(e - tw - 25.0 + i as f32 * 10.0, bar.y, 9.0, h), 6.5, c); }
        g.ink.set(ink);
        // Dock
        let tiles = p.finish == TILES;
        let (n, s) = (if tiles { 5 } else { 6 }, 20.0);
        let step = if tiles { 31.0 } else { 24.0 };
        let w = n as f32 * step + if tiles { 0.0 } else { 7.0 };
        // 经典风格里贴着底边的那套
        let edge = p.float.is_none() && p.margin == 0.0;
        let d = R::new(b.x + (b.w - w) / 2.0, b.y + b.h - 31.0 - if edge { 0.0 } else { 7.0 }, w, 31.0);
        let face = if p.finish == STAND { R::new(d.x, d.y + 14.0, d.w, d.h - 14.0) } else { d };
        if !tiles { board(face, (d.h * p.radius).min(face.h / 2.0), p.style, p.alpha); }
        for i in 0..n {
            let x = d.x + (w - n as f32 * step) / 2.0 + i as f32 * step + (step - s) / 2.0;
            let up = 8.0 * hop(k, i);
            if tiles { board(R::new(x - 4.0, d.y - up * 0.6, s + 8.0, d.h), (s + 8.0) * p.radius, p.style, p.alpha); }
            card_icon(g, &pics, i, R::new(x, d.y + 4.0 - up, s, s), 1.0);
            // 开着的应用
            if i == 1 || i == 3 {
                let c = if matches!(p.finish, BOLD | NEON | FLAT | TILES) { g.accent } else if p.float.is_none() && p.style != CLEAR { rgba(fg, 0.9) } else if p.style == CLEAR { rgba(0xFFFFFF, 0.9) } else { g.fg() };
                let w = match p.finish { FLAT => 12.0, NEON => 6.0, _ => 2.0 };
                g.fill(R::new(x + (s - w) / 2.0, d.y + d.h - 4.2, w, 2.0), if p.finish == BOLD { 0.3 } else { 1.0 }, c);
            }
        }
        g.finish.set(was);
    }

    fn tab_dock(&self, r: &mut Rows) {
        if r.sec == 0 {
            r.flip(t!("set.dock.show"), "dock");
            if !self.cfg.dock { if !self.cfg.has("start") { r.note(t!("set.dock.none")); } return; }
            r.head(t!("set.dock.size"));
            r.pick(t!("set.place"), "dock_pos", &[t!("set.bottom"), t!("set.left.side"), t!("set.right.side")]);
            r.slide(t!("set.icon.size"), "icon", px);
            r.slide(t!("set.icon.gap"), "gap", px);
            r.slide(t!("set.dock.min"), "dock_w", |v| if v == 0.0 { t!("set.auto").into() } else { format!("{v:.0}%") });
            r.slide(t!("set.dock.extra"), "dock_h", px);
            r.slide(t!("set.dock.margin"), "margin", px);
            r.slide(t!("set.radius"), "radius", |v| pc(v * 2.0));
            if self.cfg.dock_pos == 0 { r.pick(t!("set.align"), "align", &[t!("set.align.left"), t!("set.align.center"), t!("set.align.right")]); } else { r.pick(t!("set.align"), "align", &[t!("set.align.top"), t!("set.align.center"), t!("set.align.bottom")]); }
            return;
        }
        if r.sec == 1 {
            r.flip(t!("set.magnify"), "magnify");
            if self.cfg.magnify { r.slide(t!("set.magnify.scale"), "mag_scale", |v| format!("{v:.2}x")); }
            r.flip(t!("set.dock.hide"), "autohide");
            if self.cfg.autohide {
                r.pick(t!("set.dock.hide.when"), "hide_when", &[t!("set.always"), t!("set.dock.hide.max"), t!("set.dock.hide.cover")]);
                r.slide(t!("set.dock.hide.wait"), "hide_wait", |v| t!("set.dock.hide.secs", format!("{v:.1}")));
                r.note(t!("set.dock.hide.note"));
            } else { r.switch(t!("set.dock.float"), t!("set.dock.float.sub"), self.cfg.dock_float, Act::Toggle("dock_float")); }
            r.flip(t!("set.previews"), "previews");
            if self.cfg.previews { r.switch(t!("set.glance"), t!("set.glance.sub"), self.cfg.glance, Act::Toggle("glance")); }
            r.flip(t!("set.labels"), "labels");
            if !self.cfg.magnify { r.flip(t!("set.hover"), "hover_box"); }
            r.flip(t!("set.bounce"), "bounce");
            r.switch(t!("set.stack"), t!("set.stack.sub"), self.cfg.stack, Act::Toggle("stack"));
            r.flip(t!("set.click_min"), "click_min");
            r.flip(t!("set.dock_desk"), "dock_desk");
            r.flip(t!("set.wheel"), "wheel");
            r.pick(t!("set.middle"), "middle", &[t!("set.middle.new"), t!("set.middle.close"), t!("set.none")]);
            return;
        }
        r.flip(t!("set.apps_button"), "apps_button");
        if self.cfg.apps_button { r.flip(t!("set.apps_end"), "apps_end"); }
        r.flip(t!("set.dim"), "dim");
        r.switch(t!("set.badges"), t!("set.badges.sub"), self.cfg.badges, Act::Toggle("badges"));
        r.flip(t!("set.running"), "show_running");
        r.switch(t!("set.desk.wins"), t!("set.desk.wins.sub"), self.cfg.desk_here, Act::Toggle("desk_here"));
        r.flip(t!("set.bin"), "show_bin");
        r.note(t!("set.dock.note"));
    }

    fn tab_bar(&self, r: &mut Rows) {
        if r.sec == 0 {
            r.flip(t!("set.bar.show"), "bar");
            if !self.cfg.bar { return; }
            r.pick(t!("set.place"), "bar_pos", &[t!("set.top"), t!("set.bar.bottom")]);
            r.flip(t!("set.bar.hide"), "bar_autohide");
            if self.cfg.bar_autohide {
                r.pick(t!("set.dock.hide.when"), "bar_hide_when", &[t!("set.always"), t!("set.dock.hide.max"), t!("set.dock.hide.cover")]);
                r.note(t!("set.bar.hide.note"));
                r.switch(t!("set.bar.sliver"), t!("set.bar.sliver.sub"), self.cfg.bar_sliver, Act::Toggle("bar_sliver"));
            }
            // 主屏不显示顶栏、只有别的屏有任务图标时也要能设置
            if self.shows("tasks") {
                r.flip(t!("set.task_names"), "task_names");
                // 平时在 Dock 页；Dock 关着时那一页只剩总开关，而任务图标也归它管，就放到这里
                if !self.cfg.dock { r.switch(t!("set.desk.wins"), t!("set.desk.wins.sub"), self.cfg.desk_here, Act::Toggle("desk_here")); }
                r.note(t!("set.tasks.note"));
            }
            r.head(t!("set.user"));
            r.switch(t!("set.user.show"), t!("set.user.sub"), self.cfg.zone_of(12) < 3, Act::Toggle("user"));
            if self.cfg.zone_of(12) < 3 { r.pick(t!("set.display"), "bar_user", &[t!("set.user.both"), t!("set.user.pic"), t!("set.user.name")]); }
            r.head(t!("set.actions"));
            r.pick(t!("set.scroll"), "bar_wheel", &[t!("set.scroll.volume"), t!("set.scroll.desks"), t!("set.none")]);
            r.pick(t!("set.double"), "bar_dbl", &[t!("set.none"), t!("set.double.zoom"), t!("set.apps"), t!("set.double.desktop")]);
            return;
        }
        if r.sec == 1 {
            r.head(t!("set.bar.color"));
            r.pick(t!("set.material"), "bar_style", &[t!("set.same.dock"), t!("set.frost"), t!("set.liquid.short"), t!("set.clear"), t!("set.solid")]);
            if self.cfg.bar_style != 0 { r.slide(t!("set.tint"), "bar_alpha", pc); }
            r.pick(t!("set.ink"), "bar_ink", &[t!("set.auto"), t!("set.light"), t!("set.dark")]);
            r.pick(t!("set.bar.max"), "bar_max", &[t!("set.bar.max.same"), t!("set.bar.max.darker"), t!("set.bar.max.window"), t!("set.black")]);
            if self.cfg.bar_max != 0 { r.switch(t!("set.bar.max.any"), t!("set.bar.max.any.sub"), self.cfg.bar_max_any, Act::Toggle("bar_max_any")); }
            r.note(t!("set.ink.note"));
            r.head(t!("set.shape"));
            r.flip(t!("set.bold"), "bar_bold");
            r.slide(t!("set.height"), "bar_h", px);
            r.slide(t!("set.width"), "bar_w", |v| format!("{v:.0}%"));
            r.slide(t!("set.float"), "bar_gap", px);
            r.slide(t!("set.radius"), "bar_radius", px);
            r.slide(t!("set.text.size"), "bar_font", px);
            r.slide(t!("set.icon.size"), "bar_icon", px);
            return;
        }
        if r.sec == 2 {
            r.head(t!("set.modules"));
            self.board(r);
            r.note(t!("set.modules.note"));
            return;
        }
        if r.sec == 3 {
            r.seen(t!("set.clock"), "");
            let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
            let base = self.cfg.clock.replace(":ss", "").replace(" {lunar}", "");
            let fs = crate::lang::CLOCKS.map(tr);
            r.tiles(3, &fs.map(|f| fmt_time(f, &t)), fs.iter().position(|f| base == *f), |i| Act::ClockFmt(fs[i]));
            r.shut();
            r.switch(t!("set.secs"), t!("set.secs.sub"), self.cfg.secs(), Act::Toggle("secs"));
            r.switch(t!("set.clock_lunar"), "", self.cfg.clock_lunar(), Act::Toggle("clock_lunar"));
            r.switch(t!("set.lunar"), t!("set.lunar.sub"), self.cfg.lunar, Act::Toggle("lunar"));
            r.flip(t!("set.week_sun"), "week_sun");
            r.note(t!("set.time.pills"));
            r.note(t!("set.time.note"));
            return;
        }
        r.head(t!("tab.icons"));
        r.pick(t!("set.logo"), "logo", &[t!("set.logo.window"), t!("set.logo.ring"), t!("set.logo.lines"), t!("set.logo.star"), t!("set.logo.dots"), t!("set.logo.circle"), t!("set.logo.apple")]);
        r.flip(t!("set.battery"), "st_battery");
        if self.cfg.st_battery { r.flip(t!("set.battery.percent"), "st_percent"); }
        r.flip(t!("set.net"), "st_net");
        r.flip(t!("set.volume"), "st_volume");
        if self.cfg.st_volume { r.flip(t!("set.hide_mute"), "hide_mute"); }
        r.flip(t!("tab.control"), "st_control");
        r.head(t!("set.tray"));
        r.flip(t!("set.tray.mono"), "tray_mono");
        r.switch(t!("set.tray.drag"), t!("set.tray.drag.sub"), self.cfg.tray_drag, Act::Toggle("tray_drag"));
        let ic = tray::snap(|_| true);
        let (show, rest) = self.cfg.tray_split(&ic);
        let mut all = [show.clone(), rest].concat();
        all.sort();
        for &n in &all {
            let i = &ic[n];
            let y = r.y;
            r.switch(&format!("        {}", tray::label(i, &ic)), "", show.contains(&n), Act::TrayKeep(self.cfg.tray_key(i, &ic), !show.contains(&n)));
            if let Some(b) = self.tray_pic(i) { r.g.image(&b, R::new(r.x(), y + 10.0, 18.0, 18.0), 1.0); }
        }
        r.slide(t!("set.tray.max"), "tray_max", px);
        if !self.cfg.trays.is_empty() || !self.cfg.tray_order.is_empty() { let fg = r.g.fg(); r.btns(vec![(t!("set.tray.reset"), fg, Act::TrayAuto)]); }
        r.note(t!("set.tray.note"));
        if all.iter().any(|&n| tray::twin(&ic[n], &ic)) { r.note(t!("set.tray.twin")); }
    }

    /// 模块位置：左、中、右、隐藏各一排，按住拖到哪就放哪，点一下出菜单
    fn board(&self, r: &mut Rows) {
        let g = r.g;
        r.row();
        let (x, y) = (r.x() + BOARD_X, r.y);
        let b = Board::new(&self.cfg.zones, &mod_widths(g), r.e() - x, r.carry.filter(|c| c.held()).and_then(|c| mod_of(&c.key)));
        let area = R::new(r.cx, y - 18.0, r.w, b.h + 36.0);
        for (z, (t, line)) in ZONES.into_iter().zip(&b.rows).enumerate() {
            let top = y + line.y;
            if z > 0 { g.fill(R::new(r.x(), top - 0.5, r.e() - r.x(), 0.7), 0.0, g.line()); }
            g.text(tr(t), R::new(r.x(), top + 9.0, BOARD_X - 8.0, CHIP), 13.0, false, Al::L, g.fg2());
            if b.at.iter().all(|a| a.1 != z) { g.text(t!("set.zone.empty"), R::new(x, top + 9.0, 300.0, CHIP), 12.0, false, Al::L, C { a: 0.6 * g.fg2().a, ..g.fg2() }); }
        }
        let held = r.carry.and_then(|c| Some((mod_of(&c.key)?, c)));
        // 拿着的最后画，压在别的上面
        for (m, _, q) in b.at.iter().filter(|a| held.is_none_or(|h| h.0 != a.0)).chain(b.at.iter().filter(|a| held.is_some_and(|h| h.0 == a.0))) {
            let name = &crate::config::mod_name(*m);
            let mut p = R { x: x + q.x, y: y + q.y, ..*q };
            r.seen_in(p, name, &ZONES.map(tr).join(" "));
            let mut up = 0.0;
            if !g.dry.get() {
                // 拿着的也要记下新位置，放下后才不会从老地方再滑一次
                let go = |k: &str, to: f32| self.glide.at_in(&format!("模块{k}{m}"), to, area);
                (p.x, p.y) = (x + go("横", q.x), y + go("竖", q.y));
                if let Some((_, c)) = held.filter(|h| h.0 == *m) {
                    let slot = R { x: x + q.x, y: y + q.y, ..*q };
                    c.see(y, R::new(x, y, r.e() - x, b.h));
                    let want = c.want(slot);
                    (p.x, p.y) = c.xy((rubber(want.0, x, r.e() - q.w), rubber(want.1, y, y + b.h - q.h)), (slot.x, slot.y));
                    up = c.lift();
                    self.glide.mark(area);
                }
            }
            let rad = CHIP / 2.0;
            g.fill(p, rad, g.track());
            g.lifted(p, rad, up);
            if up == 0.0 && r.carry.is_none() && r.over(p) { g.fill(p, rad, g.hover()); }
            g.text(name, p, 12.5, false, Al::C, if self.cfg.zone_of(*m) < 3 || up > 0.0 { g.fg() } else { g.fg2() });
            r.hit(p, Act::ModGrip(*m));
        }
        r.y = y + b.h;
    }
    /// 拖着模块：照它现在的位置，排到该去的地方
    pub fn mod_drag(&mut self, m: u8) {
        let Some(p) = &mut self.pop else { return };
        let (now, Some(c)) = (p.mouse, &mut p.carry) else { return };
        c.nudge(now);
        // 手抖几个像素算点击
        if p.base.w == 0.0 && (now.0 - p.base.x).abs().max((now.1 - p.base.y).abs()) < 4.0 { return; }
        p.base.w = 1.0;
        let Some((_, area)) = c.seat() else { return };
        let ws = mod_widths(&self.g);
        let b = Board::new(&self.cfg.zones, &ws, area.w, Some(m));
        let Some(q) = b.at.iter().find(|a| a.0 == m).map(|a| a.2) else { return };
        let to = c.want(R { x: area.x + q.x, y: area.y + q.y, ..q });
        let (z, n) = Board::drop(&self.cfg.zones, &ws, area.w, m, (to.0 - area.x, to.1 - area.y + CHIP / 2.0));
        let old = self.cfg.zones.clone();
        self.cfg.place_at(m, z, n);
        if old != self.cfg.zones { self.draw_bars(); }
    }
    fn mod_apply(&mut self) {
        let c = self.cfg.clone();
        self.apply(&c);
        // 时间、插件刚放上顶栏时要重新安排刷新
        self.timer(T_CLOCK, 10);
    }
    /// 松手。没拖动过就是点了一下：出菜单选位置
    pub fn mod_drop(&mut self, m: u8, x: i32, y: i32) {
        let Some(p) = &self.pop else { return };
        if p.base.w > 0.0 { return self.mod_apply(); }
        let at = At::Point((p.surf.x + x - self.screen.left) as f32 / self.scale, (p.surf.y + y - self.screen.top) as f32 / self.scale);
        let z = self.cfg.zone_of(m);
        let v = ZONES.iter().enumerate().map(|(k, t)| mi(tr(t), Act::Place(m, k)).check(k == z)).collect();
        self.draw_pop();
        // 设置窗口正换在 pop 里：先换回去，菜单按普通弹出菜单打开
        self.in_prefs(|a| a.open(Kind::Menu(v), at));
    }

    fn tab_panel(&self, r: &mut Rows) {
        r.head(t!("set.panels"));
        r.pick(t!("set.material"), "panel_style", &[t!("set.same.dock"), t!("set.frost"), t!("set.liquid.short"), t!("set.clear"), t!("set.solid")]);
        if self.cfg.panel_style != 0 { r.slide(t!("set.tint"), "panel_alpha", pc); }
        r.slide(t!("set.radius"), "panel_radius", auto_px);
        r.note(t!("set.panels.note"));
    }

    fn tab_apps(&self, r: &mut Rows) {
        if r.sec == 0 {
            r.head(t!("set.apps.open"));
            self.apps_key(r);
            r.head(t!("set.apps.view"));
            r.seen(t!("set.apps.view"), &crate::launcher::VIEWS.map(tr).join(" "));
            r.tiles(4, &crate::launcher::VIEWS.map(|v| tr(v).to_string()), Some(self.cfg.apps_view as usize), |i| Act::Pick("apps_view", i as u8));
            r.shut();
            r.note(t!("set.apps.switch"));
            if self.cfg.apps_view == 3 || !self.cfg.hotkey_of(":apps:3").is_empty() { r.pick(t!("set.apps.start"), "start_pins", &[t!("set.apps.start.dock"), t!("set.apps.start.menu")]); }
            r.pick(t!("set.material"), "apps_style", &[t!("set.same.panel"), t!("set.frost"), t!("set.liquid.short"), t!("set.clear"), t!("set.solid")]);
            if self.cfg.apps_style != 0 { r.slide(t!("set.tint"), "apps_alpha", pc); }
            if self.cfg.apps_view != 2 { r.dropdown(t!("set.apps.pos"), "apps_pos", &crate::launcher::POSITIONS); }
            if self.cfg.apps_view != 2 { r.slide(t!("set.radius"), "apps_radius", auto_px); }
            if matches!(self.cfg.apps_view, 0 | 1) {
                r.slide(t!("set.width"), "apps_w", px);
                r.slide(t!("set.height"), "apps_h", px);
            }
            if matches!(self.cfg.apps_view, 0 | 2) {
                r.slide(t!("set.icon.size"), "apps_icon", px);
                r.flip(t!("set.apps.names"), "apps_names");
            }
            return;
        }
        r.pick(t!("set.apps.fx"), "apps_fx", &[t!("set.fx.zoom"), t!("set.fx.lift"), t!("set.fx.bounce"), t!("set.fx.light")]);
        r.pick(t!("set.apps.tab"), "apps_tab", &[t!("apps.tab.often"), t!("apps.tab.all"), t!("apps.tab.letter"), t!("apps.tab.kind"), t!("apps.tab.group")]);
        r.pick(t!("set.apps.group_view"), "apps_group_view", &[t!("group.view.short.folder"), t!("group.view.short.list")]);
        if self.cfg.apps_group_view == 0 {
            r.slide(t!("set.icon.size"), "group_icon", px);
            r.slide(t!("set.icon.gap"), "group_gap", px);
            r.slide(t!("set.radius"), "group_radius", pc);
            r.slide(t!("set.group.alpha"), "group_alpha", pc);
            self.folder_preview(r);
        }
        r.flip(t!("set.apps.tools"), "apps_tools");
        r.flip(t!("set.apps.junk"), "apps_junk");
        if !self.cfg.hidden.is_empty() { let fg = r.g.fg(); r.btns(vec![(&t!("set.apps.unhide", self.cfg.hidden.len()), fg, Act::AppsUnhide)]); }
        r.note(t!("set.apps.note"));
    }

    /// 文件夹展开面板的实时效果预览：拖动图标大小、间距、圆角、背景透明度滑块时逐帧同步展示
    fn folder_preview(&self, r: &mut Rows) {
        r.row();
        r.seen(t!("set.group.preview"), "");
        let g = r.g;
        let top_y = r.y;
        let left = r.x();
        let width = r.e() - left;
        let box_h = 204.0;
        let total_h = box_h + 44.0;
        if !g.dry.get() && top_y < r.bot && top_y + total_h > r.top {
            let meta = format!("{:.0}px · {:.0}px · {:.0}% · {:.0}%", self.cfg.group_icon, self.cfg.group_gap, self.cfg.group_radius * 100.0, self.cfg.group_alpha * 100.0);
            g.text(t!("set.group.preview"), R::new(left, top_y + 6.0, 200.0, 22.0), 12.5, false, Al::L, g.fg2());
            g.text(&meta, R::new(left + 120.0, top_y + 6.0, width - 120.0, 22.0), 11.5, false, Al::R, g.fg2());

            let b = R::new(left, top_y + 32.0, width, box_h);
            // 柔和桌面背景底纹，方便直观看清背景透明度变化
            if g.dark {
                g.wash(b, 12.0, &[0x182548, 0x243A73, 0x3B4C86, 0x263159].map(|c| rgba(c, 1.0)));
            } else {
                g.wash(b, 12.0, &[0x7AAAF4, 0x9AC5F8, 0xC6DEF9, 0xE7C9EC].map(|c| rgba(c, 1.0)));
            }
            g.clip(Some(b));
            g.circle(b.x + b.w * 0.20, b.y + b.h * 0.28, 52.0, rgba(0xFF9EC4, if g.dark { 0.28 } else { 0.48 }));
            g.circle(b.x + b.w * 0.80, b.y + b.h * 0.72, 58.0, rgba(0x7FE3D6, if g.dark { 0.24 } else { 0.50 }));
            g.circle(b.x + b.w * 0.52, b.y + b.h * 0.88, 44.0, rgba(0xFFD68A, if g.dark { 0.22 } else { 0.44 }));

            // 按比例模拟 draw_folder_overlay 的真实展开面板效果
            let scale = 0.68f32;
            let fic = self.cfg.group_icon * scale;
            let gap = self.cfg.group_gap * scale;
            let ga = self.cfg.group_alpha;
            let crad = self.cfg.group_radius * 28.0 * scale;

            let samples: [(&str, u32, u32); 5] = [
                ("AI", 0xE99A, 0x7A5AF8),
                ("Chat", 0xE8BD, 0x30B94D),
                ("Web", 0xE774, 0x0A84FF),
                ("Code", 0xE943, 0x5E5CE6),
                ("Media", 0xE8B2, 0xFF375F),
            ];
            let show_names = self.cfg.apps_names;
            let cell_w = (fic + if show_names { 24.0 } else { 12.0 }).max(46.0);
            let cell_h = if show_names { fic + 28.0 } else { fic + 14.0 };
            let max_cw = (b.w - 32.0).max(200.0);
            let max_cols = (((max_cw - 28.0) + gap) / (cell_w + gap)).floor().clamp(2.0, 5.0) as usize;
            let fcols = samples.len().min(max_cols);
            let grid_w = fcols as f32 * cell_w + fcols.saturating_sub(1) as f32 * gap;
            let cw_card = (grid_w + 30.0).clamp(220.0f32.min(max_cw), max_cw);
            let rows_n = samples.len().div_ceil(fcols).min(2);
            let head_h = 34.0;
            let content_h = rows_n as f32 * cell_h + rows_n.saturating_sub(1) as f32 * gap + 14.0;
            let ch_card = (head_h + content_h + 10.0).clamp(112.0, b.h - 20.0);
            let card = R::new(b.x + (b.w - cw_card) / 2.0, b.y + (b.h - ch_card) / 2.0, cw_card, ch_card);

            if ga > 0.005 {
                let fill_c = if g.dark { rgba(0x28282E, ga * 0.94) } else { rgba(0xFFFFFF, ga * 0.94) };
                g.fill(card, crad, fill_c);
                let inner_c = if g.dark { rgba(0xFFFFFF, 0.14 * ga.max(0.25)) } else { rgba(0xFFFFFF, 0.65 * ga.max(0.25)) };
                let outer_c = if g.dark { rgba(0xFFFFFF, 0.10 * ga.max(0.25)) } else { rgba(0x000000, 0.06 * ga.max(0.25)) };
                g.stroke(card.inset(0.5), (crad - 0.5).max(0.0), inner_c, 0.8);
                g.stroke(card.inset(-0.4), crad + 0.4, outer_c, 0.7);
            }

            // 预览卡片顶栏
            let gname = self.cfg.groups.first().map(|x| x.name.as_str()).unwrap_or("AI");
            let tw = g.width(gname, 12.0, true).min(card.w * 0.45);
            g.text(gname, R::new(card.x + 14.0, card.y + 6.0, tw + 2.0, 22.0), 12.0, true, Al::L, g.fg());
            g.text("5", R::new(card.x + 14.0 + tw + 6.0, card.y + 7.0, 18.0, 20.0), 10.0, false, Al::L, g.fg2());
            for (idx, glyph) in [(0, 0xE711), (1, 0xE712), (2, 0xE8CB), (3, 0xE710)] {
                g.glyph(glyph, R::new(card.x + card.w - 28.0 - idx as f32 * 20.0, card.y + 8.0, 18.0, 18.0), 9.0, g.fg2());
            }
            g.fill(R::new(card.x + 12.0, card.y + head_h, card.w - 24.0, 0.6), 0.0, g.line());

            // 预览卡片内图标网格
            let body = R::new(card.x + 8.0, card.y + head_h + 4.0, card.w - 16.0, (card.h - head_h - 10.0).max(20.0));
            g.clip(Some(body));
            let gx0 = body.x + ((body.w - grid_w) / 2.0).max(0.0);
            let gy0 = body.y + 4.0;
            for (i, (label, glyph, tint)) in samples.iter().enumerate() {
                let rx = gx0 + (i % fcols) as f32 * (cell_w + gap);
                let ry = gy0 + (i / fcols) as f32 * (cell_h + gap);
                let iq = R::new(rx + (cell_w - fic) / 2.0, ry + 4.0, fic, fic);
                let irad = (fic * 0.24).min(14.0);
                g.fill(iq, irad, rgba(*tint, 1.0));
                g.fill(R::new(iq.x, iq.y, iq.w, iq.h * 0.48), irad, rgba(0xFFFFFF, 0.14));
                g.glyph(*glyph, iq, (fic * 0.46).max(11.0), rgba(0xFFFFFF, 1.0));
                if show_names {
                    g.text(label, R::new(rx + 2.0, ry + fic + 8.0, cell_w - 4.0, 16.0), 9.5, false, Al::C, g.fg());
                }
            }
            g.clip(None);
            g.clip(None);
            g.stroke(b.inset(0.5), 12.0, g.line(), 0.8);
        }
        r.y += total_h;
    }

    fn tab_note(&self, r: &mut Rows) {
        r.head(t!("set.banner"));
        r.flip(t!("set.toasts"), "own_toasts");
        r.flip(t!("set.dnd"), "dnd");
        r.pick(t!("set.position"), "toast_pos", &[t!("set.corner.rt"), t!("set.corner.ct"), t!("set.corner.lt"), t!("set.corner.rb")]);
        r.slide(t!("set.toast.secs"), "toast_secs", |v| t!("set.seconds", format!("{v:.0}")));
        if !notify::allowed() { r.note(t!("set.notes.allow")); }
        r.head(t!("set.chat"));
        r.switch(t!("set.chat.flash"), t!("set.chat.sub"), self.cfg.tray_notes, Act::Toggle("tray_notes"));
        r.note(t!("set.notes.note"));
    }

    /// 多显示器：每块屏各自开关顶栏、Dock
    fn sec_screens(&self, r: &mut Rows) {
        let all = crate::view::displays();
        if all.len() < 2 { return; }
        let c = &self.cfg;
        for (n, i) in all.iter().enumerate() {
            let (n, w, h) = (n + 1, i.rect.right - i.rect.left, i.rect.bottom - i.rect.top);
            let (top, dock) = if i.primary { (t!("set.screen.bar.main", n, w, h), t!("set.screen.dock.main", n, w, h)) } else { (t!("set.screen.bar", n, w, h), t!("set.screen.dock", n, w, h)) };
            let (b, d) = c.on_screen(&i.id);
            r.switch(&top, "", c.bar && b, Act::Screen(i.id.clone(), false));
            r.switch(&dock, "", c.dock && d, Act::Screen(i.id.clone(), true));
        }
        let names: Vec<String> = std::iter::once(t!("set.screen.main").to_string()).chain((1..=all.len()).map(|n| t!("set.screen.n", n))).collect();
        let cur = if c.home.is_empty() { Some(0) } else { all.iter().position(|i| i.id == c.home).map(|i| i + 1) };
        r.seg(t!("set.screen.home"), r.l(), &names.iter().map(String::as_str).collect::<Vec<_>>(), cur, |k| Act::Home(k.checked_sub(1).map(|k| all[k].id.clone()).unwrap_or_default()));
        r.switch(t!("set.screen.wins"), t!("set.screen.wins.sub"), c.wins_here, Act::Toggle("wins_here"));
        r.note(t!("set.screen.note"));
    }

    fn tab_sys(&self, r: &mut Rows) {
        match r.sec {
            1 => return self.sec_update(r),
            2 => return self.sec_anim(r),
            3 => return self.sec_bug(r),
            4 => return self.sec_screens(r),
            _ => {}
        }
        r.head(t!("set.lang"));
        let names: Vec<&str> = std::iter::once(t!("set.mode.auto")).chain(crate::lang::LANGS.iter().map(|l| l.1)).collect();
        r.seg(t!("set.lang.pick"), r.l(), &names, Some(self.cfg.lang as usize), |i| Act::Pick("lang", i as u8));
        r.head(t!("tab.system"));
        r.flip(t!("set.taskbar"), "hide_taskbar");
        r.flip(t!("set.tray.host"), "tray_host");
        r.switch(t!("set.admin"), t!("set.admin.sub"), self.cfg.admin, Act::Toggle("admin"));
        if self.cfg.admin && crate::admin::stale() {
            r.note(t!("set.admin.old"));
            let (fg, me) = (r.g.fg(), std::env::current_exe().unwrap_or_default().to_string_lossy().to_string());
            r.btns(vec![(t!("set.admin.update"), fg, Act::Launch(me, "--admin-update".into()))]);
        }
        if !self.cfg.admin && crate::admin::installed() {
            let (fg, me) = (r.g.fg(), std::env::current_exe().unwrap_or_default().to_string_lossy().to_string());
            r.btns(vec![(t!("set.admin.drop"), fg, Act::Launch(me, "--admin-remove".into()))]);
        }
        r.switch(t!("set.autostart"), "", crate::autostart::on(), Act::Toggle("autostart"));
        r.head(t!("set.config"));
        let (fg, red) = (r.g.fg(), rgba(0xFF3B30, 1.0));
        let ini = dir().join("config.ini").to_string_lossy().to_string();
        r.btns(vec![(t!("set.config.edit"), fg, Act::Launch("notepad.exe".into(), format!("\"{ini}\""))), (t!("set.reload"), fg, Act::Reload)]);
        r.btns(vec![(t!("set.backup.save"), fg, Act::Backup(true)), (t!("set.backup.load"), fg, Act::Backup(false))]);
        r.note(t!("set.backup.note"));
        r.note(t!("set.backup.care"));
        let last = crate::backup::LAST.lock().unwrap().clone();
        if !last.is_empty() { r.note(&last); }
        r.btns(vec![(t!("menu.quit"), red, Act::Quit)]);
        r.note(&t!("set.ram", crate::plugin::private_bytes() >> 20));
    }

    fn sec_anim(&self, r: &mut Rows) {
        r.switch(t!("set.panelfx"), t!("set.panelfx.sub"), self.cfg.panel_fx, Act::Toggle("panel_fx"));
        r.switch(t!("set.slide"), t!("set.slide.sub"), self.cfg.slide_fx, Act::Toggle("slide_fx"));
        r.switch(t!("set.genie"), t!("set.genie.sub"), self.cfg.genie, Act::Toggle("genie"));
        r.switch(t!("set.wobble"), t!("set.wobble.sub"), self.cfg.wobble, Act::Toggle("wobble"));
        r.slide(t!("set.speed"), "speed", |v| format!("{v:.1}x"));
        r.pick(t!("set.render"), "render", &[t!("set.render.auto"), t!("set.render.gpu"), t!("set.render.cpu"), t!("set.render.old")]);
        let now = match self.g.kind { crate::gfx::RENDER_GPU => t!("set.render.gpu"), crate::gfx::RENDER_CPU => t!("set.render.cpu"), _ => t!("set.render.old") };
        r.note(&t!("set.render.now", now));
    }

    /// 打开应用面板的快捷键：应用面板页和快捷键页都有
    fn apps_key(&self, r: &mut Rows) {
        let key = self.cfg.apps_key();
        r.seg(t!("set.hotkey.apps"), (r.l() - 32.0).max(r.x() + 110.0), &APP_KEYS.map(|k| tr(k.0)), APP_KEYS.iter().position(|k| k.1 == key), |i| Act::AppsKey(APP_KEYS[i].1));
        if !self.hot_bad.is_empty() { r.note(&t!("set.hotkey.bad", self.hot_bad.join(t!("set.sep")))); }
        if key != "win" { return; }
        r.note(t!("set.hotkey.win.note"));
        // 管理员窗口在前台时要靠助手
        if !crate::admin::useful() { return; }
        if !self.cfg.admin { r.note(t!("set.hotkey.win.admin")); } else if crate::admin::stale() {
            r.note(t!("set.hotkey.win.old"));
            let (fg, me) = (r.g.fg(), std::env::current_exe().unwrap_or_default().to_string_lossy().to_string());
            r.btns(vec![(t!("set.admin.update"), fg, Act::Launch(me, "--admin-update".into()))]);
        }
    }

    fn hotkey_row(&self, r: &mut Rows, t: &str, target: &str) {
        let cur = self.cfg.hotkey_of(target);
        let text = hotkey_label(cur);
        r.row();
        let g = r.g;
        r.label(t);
        let b = R::new(r.e() - 170.0, r.y + 6.0, 170.0, 26.0);
        g.fill(b, 13.0, g.track());
        if r.over(b) { g.fill(b, 13.0, g.hover()); }
        g.text(&text, R::new(b.x + 14.0, b.y, b.w - 38.0, b.h), 12.0, !cur.is_empty(), Al::L, g.fg());
        g.glyph(0xE70D, R::new(b.x + b.w - 26.0, b.y, 20.0, b.h), 9.0, g.fg2());
        r.hit(b, Act::HotkeyDrop(target.into()));
        r.y += 38.0;
        if !cur.is_empty() && self.hot_bad.iter().any(|k| k.eq_ignore_ascii_case(cur)) {
            r.note(&t!("set.hotkey.bad", cur));
        }
    }

    fn tab_keys(&self, r: &mut Rows) {
        r.head(t!("set.hotkeys"));
        // 搜索结果里只留应用面板页的那一个
        if r.log.is_none() { self.apps_key(r); }
        let plugs: Vec<(String, String)> = self.plugins.list.iter().filter(|p| p.on && p.panel == "custom").map(|p| (p.id.clone(), p.name.clone())).collect();
        if !plugs.is_empty() {
            r.head(t!("set.hotkey.plugins"));
            for (id, name) in &plugs {
                self.hotkey_row(r, name, &format!(":plugin:{id}"));
            }
            r.note(t!("set.hotkey.plugins.note"));
        }
        r.head(t!("set.hotkey.views"));
        for (i, v) in crate::launcher::VIEWS.iter().enumerate() { self.hotkey_row(r, tr(v), &format!(":apps:{i}")); }
        r.note(t!("set.hotkey.views.note"));
        let views = |t: &str| t.strip_prefix(":apps:").and_then(|x| x.parse::<usize>().ok()).is_some_and(|i| i < crate::launcher::VIEWS.len());
        let others: Vec<_> = self.cfg.hotkeys.iter().filter(|h| h.target != ":apps" && !views(&h.target) && !plugs.iter().any(|(id, _)| h.target == format!(":plugin:{id}"))).collect();
        if !others.is_empty() {
            r.head(t!("set.hotkey.custom"));
            for h in others {
                r.note(&format!("{} → {}", hotkey_label(&h.keys), h.target));
            }
        }
        r.note(t!("set.hotkey.note"));
        r.head(t!("set.hot"));
        for (t, k) in [(t!("set.hot.lt"), "hot_a"), (t!("set.hot.rt"), "hot_b"), (t!("set.hot.lb"), "hot_c"), (t!("set.hot.rb"), "hot_d")] { r.dropdown(t, k, &crate::app::CORNERS); }
        r.note(t!("set.hot.note"));
    }

    /// 反馈问题，见 feedback.rs
    fn sec_bug(&self, r: &mut Rows) {
        const LINE: f32 = 19.0;
        let g = r.g;
        let d = feedback::DRAFT.lock().unwrap();
        r.head(t!("bug.what"));
        r.seen(t!("bug.title"), t!("bug.hint"));
        let on = r.focus == Some(feedback::FOCUS);
        // 随内容变高，太长时只显示末尾，光标始终可见
        let lines: Vec<String> = d.text.split('\n').flat_map(|l| crate::panel::wrap(g, l, 13.0, r.w - 66.0, usize::MAX)).collect();
        let show = lines.len().clamp(5, 12);
        let q = R::new(r.cx + 18.0, r.y, r.w - 36.0, show as f32 * LINE + 20.0);
        plate(g, q, 12.0);
        if on { g.stroke(q.inset(0.5), 11.5, g.accent, 1.6); }
        let (x, y) = (q.x + 14.0, q.y + 10.0);
        if d.text.is_empty() { g.text(t!("bug.hint"), R::new(x, y, q.w - 28.0, LINE), 13.0, false, Al::L, g.fg2()); }
        let v = &lines[lines.len().saturating_sub(show)..];
        for (i, l) in v.iter().enumerate() { g.text(l, R::new(x, y + i as f32 * LINE, q.w - 20.0, LINE), 13.0, false, Al::L, g.fg()); }
        if on { g.fill(R::new(x + v.last().map_or(0.0, |l| g.width(l, 13.0, false)) + 1.0, y + (v.len().max(1) - 1) as f32 * LINE + 1.5, 1.5, 16.0), 0.0, g.accent); }
        r.hit(q, Act::PlugFocus(feedback::FOCUS.into()));
        r.y += q.h + 10.0;
        r.shut();
        r.switch(t!("bug.with_log"), t!("bug.with_log.sub"), d.log, Act::Bug(3));
        r.end();
        r.btns(vec![(t!("bug.open"), g.accent, Act::Bug(0)), (t!("bug.copy"), g.fg(), Act::Bug(1)), (t!("bug.view"), g.fg(), Act::Bug(2))]);
        r.note(if d.said.is_empty() { t!("bug.note") } else { tr(d.said) });
        // 搜索时不必去读日志和显卡
        if r.log.is_some() { return; }
        let mut list = |t: &str, v: &[String]| {
            r.head(t);
            r.row();
            r.y += 9.0;
            for l in v.iter().flat_map(|l| crate::panel::wrap(g, l, 11.5, r.w - 62.0, 3)) {
                g.text(&l, R::new(r.x(), r.y, r.w - 56.0, 17.0), 11.5, false, Al::L, g.fg2());
                r.y += 17.0;
            }
            r.y += 9.0;
        };
        list(t!("bug.about"), &feedback::about(&self.cfg));
        if d.log {
            let v = feedback::recent();
            if v.is_empty() { list(t!("bug.log"), &[t!("bug.log.none").to_string()]); } else { list(&t!("bug.log.last", v.len()), &v[v.len().saturating_sub(8)..]); }
        }
    }

    /// 在线更新，见 update.rs
    fn sec_update(&self, r: &mut Rows) {
        let u = crate::update::UP.lock().unwrap();
        let (state, btns, news) = u.view();
        let (fg, hot) = (r.g.fg(), r.g.accent);
        r.switch(t!("set.update.auto"), t!("set.update.sub"), self.cfg.update, Act::Toggle("update"));
        r.end();
        for t in &state { r.note(t); }
        r.btns(btns.iter().map(|b| (b.0.as_str(), if b.1 { hot } else { fg }, b.2.clone())).collect());
        let Some((tag, news)) = news else { return };
        r.head(t!("update.news"));
        if r.log.is_some() { return; }
        // 说明可能很长，折好的行留着，宽度、字体变了才重新折
        type Laid = (String, Vec<(crate::news::Kind, bool, String)>);
        thread_local!(static LAID: std::cell::RefCell<Laid> = Default::default());
        use crate::news::Kind::*;
        let w = r.w - 52.0;
        let key = format!("{tag} {} {w} {}", news.len(), r.g.width("更新 Notes 0", 12.5, false));
        LAID.with_borrow_mut(|c| {
            if c.0 != key {
                let v = news.iter().flat_map(|(k, t)| {
                    let (size, w) = match k { Head => (13.0, w * 0.94), Sub => (12.5, w * 0.94), Item => (12.5, w - 14.0), Text => (12.5, w) };
                    crate::panel::wrap(r.g, t, size, w, usize::MAX).into_iter().enumerate().map(|(i, l)| (*k, i == 0, l)).collect::<Vec<_>>()
                }).collect();
                *c = (key, v);
            }
            let x = r.cx + 26.0;
            for (i, (k, first, t)) in c.1.iter().enumerate() {
                let (size, bold, dx, gap) = match k { Head => (13.0, true, 0.0, 12.0), Sub => (12.5, true, 0.0, 6.0), Item => (12.5, false, 14.0, 2.0), Text => (12.5, false, 0.0, 4.0) };
                if *first && i > 0 { r.y += gap; }
                if *first && *k == Item { r.g.text("·", R::new(x + 2.0, r.y, 10.0, 19.0), size, true, Al::L, r.g.fg2()); }
                r.g.text(t, R::new(x + dx, r.y, w - dx, 19.0), size, bold, Al::L, if *k == Text { r.g.fg2() } else { fg });
                r.y += 19.0;
            }
        });
        r.y += 12.0;
    }

    /// 圆形头像；还没下载到时是名字的第一个字，底色按名字定
    fn face(&self, r: &Rows, q: R, name: &str, file: Option<&std::path::Path>) {
        let g = r.g;
        if g.dry.get() || q.y >= r.bot || q.y + q.h <= r.top { return; }
        if let Some(b) = file.and_then(|f| self.icons.pic(&f.to_string_lossy(), (q.w * self.scale).round() as i32)) { return g.image_round(&b, q, q.w / 2.0); }
        g.fill(q, q.w / 2.0, rgba(ACCENTS[name.bytes().fold(0usize, |a, b| a.wrapping_mul(31).wrapping_add(b as usize)) % (ACCENTS.len() - 1)], 1.0));
        g.text(&name.chars().take(1).collect::<String>().to_uppercase(), q, q.w * 0.44, true, Al::C, rgba(0xFFFFFF, 1.0));
    }

    /// 关于：项目、作者、贡献者、捐赠
    fn tab_about(&self, r: &mut Rows) {
        let g = r.g;
        let (white, web) = (rgba(0xFFFFFF, 1.0), |u: String| Act::Launch(u, String::new()));
        // 项目：底色与仓库横幅一致，深浅外观下都一样
        let about = crate::panel::wrap(g, t!("about.text"), 12.5, r.w - 80.0, usize::MAX);
        r.seen("DeskGlaze", t!("about.text"));
        let q = R::new(r.cx + 18.0, r.y, r.w - 36.0, 92.0 + about.len() as f32 * 20.0 + 12.0);
        g.wash(q, 14.0, &[rgba(0x2B1C66, 1.0), rgba(0x243A8F, 1.0), rgba(0x0D6E84, 1.0)]);
        let b = R::new(q.x + 22.0, q.y + 20.0, 52.0, 52.0);
        g.fill(b, 14.0, rgba(0xFFFFFF, 0.16));
        g.stroke(b.inset(0.4), 13.6, rgba(0xFFFFFF, 0.34), 0.8);
        crate::bar::logo(g, self.cfg.logo, b.x + 26.0, b.y + 26.0, white, 1.8);
        g.text(t!("about.name"), R::new(b.x + 68.0, b.y + 2.0, q.w - 110.0, 28.0), 20.0, true, Al::L, white);
        g.text(&t!("about.version", env!("CARGO_PKG_VERSION"), env!("CARGO_PKG_LICENSE")), R::new(b.x + 68.0, b.y + 30.0, q.w - 110.0, 18.0), 12.0, false, Al::L, rgba(0xFFFFFF, 0.78));
        for (i, l) in about.iter().enumerate() { g.text(l, R::new(q.x + 22.0, q.y + 88.0 + i as f32 * 20.0, q.w - 40.0, 20.0), 12.5, false, Al::L, rgba(0xFFFFFF, 0.92)); }
        r.y += q.h;
        r.shut();
        r.y += 10.0;
        let fg = g.fg();
        r.btns(vec![(t!("about.home"), g.accent, web(HOME.into())), (t!("set.update"), fg, Act::Tab(UPDATE)), (t!("bug.title"), fg, Act::Tab(BUG))]);

        // GitHub 没有一点就加星的网址，只能打开项目页，写明再点哪里
        let gold = rgba(0xFFB020, 1.0);
        let q = R::new(r.cx + 18.0, r.y, r.w - 36.0, 56.0);
        r.seen_in(q, t!("about.star"), "star github");
        g.fill(q, 12.0, C { a: if r.over(q) { 0.24 } else { 0.15 }, ..gold });
        g.stroke(q.inset(0.5), 11.5, C { a: 0.45, ..gold }, 1.0);
        g.glyph(0xE735, R::new(q.x + 14.0, q.y + 11.0, 34.0, 34.0), 21.0, gold);
        let t = t!("about.star.go");
        let bw = g.width(t, 12.5, true) + 32.0;
        let b = R::new(q.x + q.w - 14.0 - bw, q.y + 13.0, bw, 30.0);
        g.text(t!("about.star"), R::new(q.x + 58.0, q.y + 8.0, b.x - q.x - 68.0, 20.0), 13.5, true, Al::L, fg);
        g.text(t!("about.star.sub"), R::new(q.x + 58.0, q.y + 29.0, b.x - q.x - 68.0, 17.0), 11.5, false, Al::L, g.fg2());
        g.fill(b, 15.0, gold);
        g.text(t, b, 12.5, true, Al::C, rgba(0x3A2500, 1.0));
        r.hit(q, web(HOME.into()));
        r.y += q.h + 4.0;

        let (list, me, loading, failed) = crate::people::get(|p| (p.list.iter().map(|x| (x.clone(), p.face(x.id))).collect::<Vec<_>>(), p.author(), p.loading, p.failed));
        r.head(t!("about.author"));
        r.row();
        r.seen(AUTHOR, t!("about.author"));
        let q = R::new(r.cx + 18.0, r.y, r.w - 36.0, 54.0);
        if r.over(q) { g.fill(q.inset(3.0), 9.0, g.hover()); }
        let b = R::new(r.x(), q.y + 10.0, 34.0, 34.0);
        self.face(r, b, AUTHOR, me.as_deref());
        g.text(AUTHOR, R::new(b.x + 46.0, q.y + 8.0, q.w - 110.0, 20.0), 13.0, true, Al::L, fg);
        g.text(&format!("github.com/{AUTHOR}"), R::new(b.x + 46.0, q.y + 28.0, q.w - 110.0, 16.0), 11.0, false, Al::L, g.fg2());
        g.glyph(0xE76C, R::new(r.e() - 12.0, q.y, 12.0, q.h), 9.0, g.fg2());
        r.hit(q, web(format!("https://github.com/{AUTHOR}")));
        r.y += q.h;

        r.head(t!("about.people"));
        r.seen(t!("about.people"), &list.iter().map(|p| p.0.name.as_str()).collect::<Vec<_>>().join(" "));
        let (left, end) = (r.cx + 18.0, r.cx + r.w - 18.0);
        let mut x = left;
        for (p, f) in &list {
            let w = g.width(&p.name, 12.5, false) + 52.0;
            if x > left && x + w > end { (x, r.y) = (left, r.y + 44.0); }
            let q = R::new(x, r.y, w, 36.0);
            plate(g, q, 18.0);
            if r.over(q) { g.fill(q, 18.0, g.hover()); }
            self.face(r, R::new(q.x + 5.0, q.y + 5.0, 26.0, 26.0), &p.name, f.as_deref());
            g.text(&p.name, R::new(q.x + 38.0, q.y, w - 40.0, q.h), 12.5, false, Al::L, fg);
            r.hit(q, web(format!("https://github.com/{}", p.name)));
            x += w + 8.0;
        }
        r.y += 46.0;
        r.note(if loading { t!("about.people.loading") } else if failed { t!("about.people.failed") } else { t!("about.people.note") });

        r.head(t!("about.donate"));
        r.row();
        r.seen(t!("about.donate"), t!("about.donate.more"));
        let half = (r.e() - r.x()) / 2.0;
        // 二维码始终白底黑码，深色外观下也扫得出来
        for (i, (t, c, key, png)) in [(t!("about.wechat"), 0x07C160, "wechat", PAY_WECHAT), (t!("about.alipay"), 0x1677FF, "alipay", PAY_ALIPAY)].into_iter().enumerate() {
            let q = R::new((r.x() + half * (i as f32 + 0.5) - QR / 2.0).round(), r.y + 18.0, QR, QR);
            if !g.dry.get() && q.y < r.bot && q.y + q.h > r.top {
                g.fill(q.inset(-8.0), 12.0, white);
                g.stroke(q.inset(-8.0), 12.0, rgba(c, 1.0), 2.0);
                if let Some(b) = self.icons.art(g, key, png, (QR * self.scale).round() as i32) { g.image(&b, q, 1.0); }
            }
            g.text(t, R::new(q.x, q.y + QR + 14.0, QR, 22.0), 13.0, true, Al::C, fg);
        }
        r.y += QR + 62.0;
        r.note(t!("about.donate.note"));
    }

    fn tab_plug(&self, r: &mut Rows) {
        use crate::store::{HAVE, UP};
        // 插件每行的高度
        const LINE: f32 = 56.0;
        let g = r.g;
        // 按钮画在标题栏上，这里只让搜索找得到
        if r.log.is_some() { for t in [t!("set.plugins.folder"), t!("set.reload")] { r.seen(t, ""); r.shut(); } }
        r.y += 2.0;
        // 商店的入口放在最上面，写明里面有什么：只有一个按钮时容易看漏，不知道有它
        let left = crate::store::SHOP.lock().unwrap().list.iter().filter(|e| e.have == crate::store::Have::No).count();
        let sub = if left > 0 { t!("set.store.left", left) } else { t!("set.store.what").to_string() };
        let c = R::new(r.cx + 18.0, r.y, r.w - 36.0, 66.0);
        r.seen_in(c, t!("set.store"), &sub);
        g.fill(c, 12.0, C { a: if r.over(c) { 0.20 } else { 0.13 }, ..g.accent });
        g.stroke(c.inset(0.5), 11.5, C { a: 0.38, ..g.accent }, 1.0);
        let q = R::new(c.x + 14.0, c.y + 14.0, 38.0, 38.0);
        g.fill(q, 10.0, g.accent);
        g.glyph(0xE719, q, 19.0, rgba(0xFFFFFF, 1.0));
        let t = t!("set.store.go");
        let bw = g.width(t, 12.5, true) + 32.0;
        let b = R::new(c.x + c.w - 14.0 - bw, c.y + 18.0, bw, 30.0);
        let (x, w) = (q.x + 50.0, b.x - q.x - 60.0);
        g.text(t!("set.store"), R::new(x, c.y + 12.0, w, 22.0), 14.5, true, Al::L, g.fg());
        g.text(&sub, R::new(x, c.y + 35.0, w, 17.0), 11.5, false, Al::L, g.fg2());
        g.fill(b, 15.0, g.accent);
        g.text(t, b, 12.5, true, Al::C, rgba(0xFFFFFF, 1.0));
        r.hit(c, Act::PlugPage(crate::store::PAGE.into()));
        r.y += c.h + 12.0;
        for (id, why) in &crate::store::SHOP.lock().unwrap().banned { r.note(&t!("set.store.banned", self.plug_name(id), why)); }
        // 分类和商店的是同一套
        let (kind, kinds) = { let s = crate::store::SHOP.lock().unwrap(); let m: std::collections::HashMap<&str, String> = self.plugins.list.iter().map(|p| (p.id.as_str(), s.kind_of(&p.id, &p.tag))).collect(); let v = s.kinds(&m.values().map(String::as_str).collect::<Vec<_>>()); (m, v) };
        let tips: std::collections::HashMap<&str, Tip> = { let s = crate::store::SHOP.lock().unwrap(); self.plugins.list.iter().map(|p| (p.id.as_str(), self.plug_tip(&s, p))).collect() };
        let ups = tips.values().filter(|t| t.up.is_some()).count();
        let oops = crate::store::SHOP.lock().unwrap().oops.clone();
        if !oops.is_empty() { r.note(&oops); }
        // 选着的那一类可能随着最后一个插件卸载、更新完没有了
        let pick = if r.plug == HAVE || r.plug == UP && ups > 0 || kinds.iter().any(|k| k.0 == r.plug) { r.plug } else { "" };
        if !self.plugins.list.is_empty() {
            let on = self.plugins.list.iter().filter(|p| p.on).count();
            let v: Vec<_> = [(String::new(), t!("apps.tab.all").to_string(), self.plugins.list.len()), (HAVE.into(), t!("set.plugins.on").to_string(), on), (UP.into(), t!("set.plugins.up").to_string(), ups)].into_iter().chain(kinds).collect();
            r.chips(&v, pick, Act::PlugKind);
        }
        let mut none = true;
        for (w, t) in [(plugin::Place::Bar, if pick.is_empty() { t!("set.plugins.bar") } else { tr(TABS[2].0) }), (plugin::Place::Dock, "Dock"), (plugin::Place::Island, t!("set.plugins.island"))] {
            let v: Vec<_> = self.plugins.lineup(&self.cfg.plug_line(), w).into_iter().map(|i| &self.plugins.list[i]).filter(|p| match pick { "" => true, HAVE => p.on, UP => tips[p.id.as_str()].up.is_some(), k => kind[p.id.as_str()] == k }).collect();
            if v.is_empty() { continue; }
            none = false;
            r.head(t);
            let on = v.iter().filter(|p| p.on).count();
            g.text(&t!("set.plugins.count", on, v.len()), R::new(r.cx + r.w - 226.0, r.y - 26.0, 200.0, 20.0), 11.5, false, Al::R, g.fg2());
            let slots = v.iter().any(|p| p.is_slot() && p.on).then(crate::tray::slot_snap);
            // 底板和分隔线先画好，内容再盖上去：换了先后各行滑到新位置，拿着的跟着鼠标、最后画，压在别的上面
            let (top, len, name) = (r.y, v.len(), r.gi);
            for n in 0..len { r.y = top + n as f32 * LINE; r.row(); }
            let area = R::new(r.cx, top - 18.0, r.w, len as f32 * LINE + 36.0);
            let held = r.carry.and_then(|c| v.iter().position(|p| p.id == c.key).map(|i| (i, c)));
            for n in (0..len).filter(|n| held.is_none_or(|h| h.0 != *n)).chain(held.map(|h| h.0)) {
                let (p, own) = (v[n], n as f32 * LINE);
                r.y = top + own;
                if !g.dry.get() {
                    // 拿着的也要记下新位置，放下后才不会从老地方再滑一次
                    r.y = top + self.glide.at_in(&format!("{name}行{pick}{}", p.id), own, area);
                    if let Some((_, c)) = held.filter(|h| h.0 == n) {
                        let q = R::new(r.cx + 18.0, top + own, r.w - 36.0, LINE);
                        c.see(top, q);
                        r.y = c.xy((0.0, rubber(c.want(q).1, top, top + (len - 1) as f32 * LINE)), (0.0, q.y)).1;
                        g.lifted(R { y: r.y, ..q }, 10.0, c.lift());
                        self.glide.mark(area);
                    }
                }
                // 这一行的底板已经有了
                r.last = r.y;
                let slot_err = p.slot_err();
                let sub = if !slot_err.is_empty() {
                    slot_err
                } else if p.is_slot() && p.on {
                    let s = slots.as_ref().unwrap();
                    let mut text: String = if !self.cfg.tray_host {
                        t!("slot.need.tray").into()
                    } else if !self.cfg.bar_on() {
                        t!("slot.need.bar").into()
                    } else if !self.cfg.in_zones("plugins") && !self.plugins.list.iter().any(|q| q.on && q.is_slot() && self.cfg.alone(&q.id)) {
                        t!("slot.need.zone").into()
                    } else if !s.host_on {
                        t!("slot.host.wait").into()
                    } else if self.full || self.bar.hidden() {
                        t!("slot.hidden").into()
                    } else if let Some(it) = s.items.iter().find(|it| it.id == p.id && it.found) {
                        if !s.shown {
                            t!("slot.crowded").into()
                        } else {
                            let mut t = t!("slot.on", format!("{:.0}", it.w));
                            if it.capped { t += t!("slot.capped"); }
                            if it.overlap { t += t!("slot.overlap"); }
                            t
                        }
                    } else {
                        t!("slot.wait", p.slot_class)
                    };
                    if !p.err.is_empty() { text += &t!("slot.run.err", p.err); }
                    text
                } else if !p.err.is_empty() {
                    p.err.clone()
                } else if w == plugin::Place::Island && p.on && p.joins() && self.plugins.isle().is_none() {
                    t!("set.isle.need").into()
                } else {
                    p.desc.clone()
                };
                let q = R::new(r.e() - 80.0, r.y + 14.0, 28.0, 28.0);
                // 岛上活动的先后在灵动岛自己的设置页里排
                // 只看一类时看不到全部的先后，不能排
                let sort = w != plugin::Place::Island && len > 1 && pick.is_empty();
                let grip = R::new(r.cx + 18.0, r.y, 18.0, LINE);
                // 拖动点和上下箭头只在鼠标指着这一行时出现，平时列表干净
                let line = R::new(r.cx + 18.0, r.y, r.w - 36.0, LINE);
                let lit = match held { Some(h) => h.0 == n, None => r.over(line) };
                if lit && held.is_none() { g.fill(line.inset(3.0), 9.0, C { a: g.hover().a * 0.5, ..g.hover() }); }
                if sort && lit {
                    let hot = held.is_some() || r.over(grip);
                    for k in 0..6 { g.circle(grip.x + 8.0 + (k % 2) as f32 * 4.0, grip.y + 23.0 + (k / 2) as f32 * 5.0, 1.1, if hot { g.fg() } else { g.fg2() }); }
                }
                let tip = &tips[p.id.as_str()];
                let room = if sort { 146.0 } else { 90.0 };
                // 等着再点一次确认的：说明换成要确认什么
                let sub = if tip.ask.is_empty() { sub } else { tip.ask.clone() };
                let bw = tip.up.as_ref().map_or(0.0, |u| (g.width(u.0, 12.0, true) + 24.0).max(54.0));
                self.plug_row(r, p, if sub.is_empty() { t!("set.plugins.nodesc") } else { &sub }, &tip.meta, room + if bw > 0.0 { bw + 10.0 } else { 0.0 }, LINE);
                if let Some((t, act)) = &tip.up { r.pill(R::new(r.e() - room - bw, r.y - LINE + 15.0, bw, 26.0), t, act.clone()); }
                r.shut();
                if p.has_prefs() || p.alive() || p.dresses() || p.place == plugin::Place::Bar {
                    if r.over(q) { g.fill(q, 14.0, g.hover()); }
                    g.glyph(0xE713, q, 14.0, g.fg2());
                    r.hit(q, Act::PlugPage(p.id.clone()));
                }
                if !sort { continue; }
                r.hit(grip, Act::PlugGrip(p.id.clone()));
                for (k, (c, d)) in [(0xE70E, -1), (0xE70D, 1)].into_iter().enumerate() {
                    if if d < 0 { n == 0 } else { n + 1 >= len } { continue; }
                    let q = R { x: q.x - 60.0 + k as f32 * 28.0, ..q };
                    if r.over(q) { g.fill(q, 14.0, g.hover()); }
                    if lit { g.glyph(c, q, 10.0, g.fg2()); }
                    r.hit(q, Act::PlugShift(p.id.clone(), d));
                }
            }
            r.y = top + len as f32 * LINE;
        }
        if none && !self.plugins.list.is_empty() {
            g.text(if pick == HAVE { t!("set.plugins.noton") } else { t!("set.store.nokind") }, R::new(r.cx + 18.0, r.y + 30.0, r.w - 36.0, 24.0), 13.0, false, Al::C, g.fg2());
            r.y += 90.0;
        }
        if self.plugins.list.is_empty() {
            r.note(t!("set.plugins.none"));
            r.btns(vec![(t!("set.plugins.first"), g.accent, Act::PlugPage(crate::store::PAGE.into()))]);
        }
        r.note(t!("set.plugins.note"));
    }

    /// 装着的这个在商店里的情况；商店里没有的是空的
    fn plug_tip(&self, s: &crate::store::Shop, p: &plugin::Plugin) -> Tip {
        let Some(e) = s.list.iter().find(|e| e.id == p.id && e.have != crate::store::Have::No) else { return Tip { meta: p.version.clone(), ..Tip::default() } };
        let busy = s.busy.as_deref() == Some(e.id.as_str());
        let up = busy || !s.look && e.newer(&p.version);
        let asked = !busy && !s.ask.is_empty() && s.ask == crate::catalog::key(e);
        let ver = if up && !p.version.is_empty() && !e.version.is_empty() && p.version != e.version { format!("{} → {}", p.version, e.version) } else { p.version.clone() };
        let mut ask = vec![];
        if asked {
            if let Some(k) = e.pick.as_ref().filter(|k| !k.more.is_empty()) { let t = plugin::perm_text(&plugin::perms(&k.more.join(","))); ask.push(if t.is_empty() { t!("set.store.ask.more").to_string() } else { t!("set.store.ask.perm", t) }); }
            if e.have == crate::store::Have::Edited { ask.push(t!("set.store.ask.edited").into()); }
            if crate::catalog::risky(e) { ask.push(t!("set.store.ask.run").into()); }
        }
        Tip {
            meta: [e.by.as_str(), &ver].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · "),
            by: e.by.clone(), repo: e.repo().into(), page: e.page(), ver, ask: ask.join("；"),
            up: up.then(|| if busy { (t!("set.store.busy"), Act::None) } else { (if asked { t!("set.store.ask.go") } else { t!("store.update") }, Act::StoreGet(e.id.clone())) }),
        }
    }
    /// 插件列表的一行：图标、名称、作者和版本、说明、开关。room：右边留给按钮和开关的宽度
    fn plug_row(&self, r: &mut Rows, p: &plugin::Plugin, sub: &str, meta: &str, room: f32, h: f32) {
        let g = r.g;
        r.row();
        r.seen(&p.name, sub);
        // 没启用的淡一些，一眼看出哪些在用
        let k = r.go(&p.id, "开关", p.on as u8 as f32);
        let q = R::new(r.x() + 10.0, r.y + (h - 34.0) / 2.0, 34.0, 34.0);
        if !g.dry.get() && q.y < r.bot && q.y + q.h > r.top {
            let op = 0.5 + 0.5 * k;
            match self.icons.pic(&p.dir.join("icon.png").to_string_lossy(), (q.w * self.scale).round() as i32) {
                Some(b) => g.image_in(&b, q, 8.0, op),
                // 没带图片的：按名字定一个颜色，画它在顶栏上的图标或者名称的第一个字
                None => {
                    let c = ACCENTS[p.id.bytes().fold(0usize, |a, b| a.wrapping_mul(31).wrapping_add(b as usize)) % (ACCENTS.len() - 1)];
                    g.fill(q, 8.0, rgba(c, op));
                    let ink = rgba(0xFFFFFF, 0.6 + 0.4 * k);
                    if p.icon != 0 { g.glyph(p.icon, q, 17.0, ink); } else { g.text(&p.name.chars().take(1).collect::<String>(), q, 15.0, true, Al::C, ink); }
                }
            }
        }
        let x = q.x + q.w + 12.0;
        let w = r.e() - room - x;
        let tag = t!("set.store.script");
        // 会运行命令的标出来；具体命令在它自己的设置页里
        let tw = if p.run.is_empty() { 0.0 } else { g.width(tag, 10.0, false) + 12.0 };
        let nw = g.width(&p.name, 13.0, true).min(w - tw - 8.0) + 2.0;
        g.text(&p.name, R::new(x, r.y + 9.0, nw, 20.0), 13.0, true, Al::L, mix(g.fg2(), g.fg(), k));
        if tw > 0.0 {
            let t = R::new(x + nw + 6.0, r.y + 11.5, tw, 16.0);
            g.fill(t, 5.0, g.track());
            g.text(tag, t, 10.0, false, Al::C, g.fg2());
        }
        // 剩下的地方写得下才写作者和版本
        let mx = nw + 8.0 + if tw > 0.0 { tw + 6.0 } else { 0.0 };
        if g.width(meta, 11.0, false) <= w - mx { g.text(meta, R::new(x + mx, r.y + 10.0, w - mx + 2.0, 19.0), 11.0, false, Al::L, g.fg2()); }
        g.text(sub, R::new(x, r.y + 30.0, w, 16.0), 11.0, false, Al::L, if p.err.is_empty() { g.fg2() } else { rgba(0xFF453A, 1.0) });
        let b = R::new(r.e() - 40.0, r.y + h / 2.0 - 10.5, 40.0, 21.0);
        g.fill(b, 10.5, mix(g.track(), g.accent, k));
        g.knob(R::new(b.x + 2.0 + 13.0 * k, b.y + 2.0, 23.0, 17.0));
        r.hit(R::new(r.cx + 18.0, r.y, r.w - 36.0, h), Act::Plug(p.id.clone()));
        r.y += h;
    }

    /// 单个插件的设置：内容由它的 plugin.ini 中 set= 行声明
    fn page_plug(&self, r: &mut Rows, x: &plugin::Plugin, p: &Popup) {
        let g = r.g;
        r.y += 4.0;
        r.switch(t!("set.enable"), if x.desc.is_empty() { t!("set.plugins.nodesc") } else { &x.desc }, x.on, Act::Plug(x.id.clone()));
        r.end();
        let tip = self.plug_tip(&crate::store::SHOP.lock().unwrap(), x);
        if let Some((t, act)) = &tip.up {
            r.row();
            r.seen(t!("set.plugins.new"), &tip.ver);
            let bw = (g.width(t, 12.0, true) + 28.0).max(64.0);
            let w = r.e() - r.x() - bw - 16.0;
            g.text(t!("set.plugins.new"), R::new(r.x(), r.y + 7.0, w, 20.0), 13.0, true, Al::L, g.fg());
            g.text(if tip.ask.is_empty() { if tip.ver.is_empty() { t!("set.plugins.new.sub") } else { &tip.ver } } else { &tip.ask }, R::new(r.x(), r.y + 26.0, w, 16.0), 11.0, false, Al::L, g.fg2());
            r.pill(R::new(r.e() - bw, r.y + 11.0, bw, 28.0), t, act.clone());
            r.y += 50.0;
        }
        if !tip.by.is_empty() { r.info(t!("about.author"), &tip.by, None); }
        if !tip.repo.is_empty() { r.info(t!("set.plugins.repo"), &tip.repo, Some(Act::Launch(tip.page.clone(), String::new()))); }
        if !x.version.is_empty() { r.info(t!("set.plugins.ver"), &x.version, None); }
        r.end();
        let oops = crate::store::SHOP.lock().unwrap().oops.clone();
        if !oops.is_empty() { r.note(&oops); }
        for f in &x.fields {
            let v = self.cfg.val(&x.id, &f.key).unwrap_or(&f.def);
            let k = f.key.clone();
            match &f.ctl {
                Ctl::Switch => r.switch(&f.name, "", v == "1", Act::PlugSet(k, if v == "1" { "0" } else { "1" }.into())),
                Ctl::Slider { lo, hi, unit, .. } => {
                    let held = p.slid.filter(|_| matches!(&p.drag, Some((_, Act::PlugSlide(key))) if key == &k));
                    let n = held.unwrap_or_else(|| v.parse().unwrap_or(*lo));
                    let position = (n as f64 - *lo as f64) / (*hi as f64 - *lo as f64);
                    r.slide_at(&f.name, position as f32, &format!("{n} {unit}"), Act::PlugSlide(k));
                }
                Ctl::Choice(c) => r.seg(&f.name, r.l(), &c.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), c.iter().position(|c| c.1 == v), |i| Act::PlugSet(k.clone(), c[i].1.clone())),
                Ctl::Color => {
                    let cs: Vec<_> = std::iter::once(None).chain(ACCENTS.map(Some)).collect();
                    r.dots(&f.name, &cs, u32::from_str_radix(v.trim_start_matches('#'), 16).ok(), |c| Act::PlugSet(k.clone(), c.map(|c| format!("#{c:06X}")).unwrap_or_default()));
                }
                Ctl::Text => {
                    let focused = p.focus.as_ref() == Some(&k);
                    let cur = p.draft.as_deref().filter(|_| focused).unwrap_or(v);
                    if let Some(opts) = x.field_opts.get(&k).filter(|o| !o.is_empty()) {
                        let ph = opts.iter().find(|(_, val)| val.is_empty()).map(|(label, _)| label.as_str());
                        r.field_combo(&f.name, cur, ph, focused, Act::PlugFocus(k.clone()), Act::PlugFieldDrop(k));
                    } else {
                        r.field(&f.name, cur, focused, Act::PlugFocus(k));
                    }
                }
            }
        }
        r.end();
        if let Some(m) = (x.place == plugin::Place::Bar && !x.dresses()).then(|| crate::config::own(&x.id)).flatten() {
            let z = self.cfg.zone_of(m);
            r.seg(t!("set.plugins.where"), r.l(), &[t!("set.plugins.where.group"), t!("set.zone.left"), t!("set.zone.center"), t!("set.zone.right")], Some((z + 1) % 4), |i| Act::Place(m, (i + 3) % 4));
            r.end();
        }
        if x.panel == "custom" {
            self.hotkey_row(r, t!("set.hotkey.panel"), &format!(":plugin:{}", x.id));
            r.end();
        }
        if x.is_slot() && self.plugins.list.iter().filter(|q| q.on && q.is_slot()).count() > 1 {
            r.note(t!("slot.shared"));
        }
        if !x.replaces.is_empty() { r.note(&t!("set.plugins.replaces", x.replaces.iter().filter_map(|m| MODS.iter().find(|k| k.0 == m)).map(|k| tr(k.1)).collect::<Vec<_>>().join("、"))); }
        if !x.looks.is_empty() { r.note(t!("set.plugins.theme")); }
        if !x.art.none() { r.note(t!("set.plugins.icons")); }
        if x.fields.iter().any(|f| f.ctl == Ctl::Text) { r.note(t!("set.field.note")); }
        if x.isle_on && x.joins() { r.switch(t!("set.isle.allow"), if self.plugins.isle().is_some() { t!("set.isle.allow.sub") } else { t!("set.isle.need") }, x.isle_ok, Act::IsleAllow(x.id.clone())); r.end(); }
        else if x.joins() && self.plugins.isle().is_none() { r.note(t!("set.isle.need")); }
        if x.id == plugin::ISLE { self.isle_order(r); self.isle_hush(r); }
        if let Some(cur) = &x.nic {
            let set = |n: &str| Act::PlugSet(plugin::NIC.into(), n.into());
            let all = sys::NICS.lock().unwrap();
            r.head(t!("set.nic"));
            r.radio(t!("set.nic.auto"), t!("set.nic.auto.sub"), cur.is_empty(), set(""));
            for n in all.iter() { r.radio(&n.name, &if n.up { n.desc.clone() } else { t!("set.nic.off", n.desc) }, n.name == *cur, set(&n.name)); }
            // 选的那块不在了：仍然列出来，看得出现在选的是什么
            if !cur.is_empty() && !all.is_empty() && !all.iter().any(|n| n.name == *cur) { r.radio(cur, t!("set.nic.gone"), true, set(cur)); }
            r.end();
        }
        if !x.err.is_empty() { r.note(&x.err); }
        if x.too_new() && x.err.is_empty() { r.note(t!("set.plugins.old")); }
        if !x.perms.is_empty() { r.note(&t!("set.plugins.perms", plugin::perm_text(&x.perms))); } else if !x.js.is_empty() { r.note(t!("set.plugins.noperms")); }
        if x.search { r.note(t!("set.plugins.search")); }
        if !x.run.is_empty() { r.note(&t!("set.plugins.run", x.run)); r.note(t!("set.plugins.raw")); }
        let log = crate::plog::last(&x.id, 8);
        if !log.is_empty() { r.note(t!("set.plugins.log")); for l in &log { r.note(l); } }
        r.btns(vec![(t!("set.reset"), r.g.fg(), Act::PlugReset), (t!("set.plugins.folder"), r.g.fg(), Act::Launch(x.dir.to_string_lossy().into(), String::new())), (t!("set.uninstall"), rgba(0xFF453A, 1.0), Act::PlugDrop(x.id.clone()))]);
        r.note(t!("set.uninstall.note"));
    }

    /// 灵动岛的设置页：哪些活动能上岛、谁在前
    fn isle_order(&self, r: &mut Rows) {
        let g = r.g;
        // 没装能上岛的插件就没什么可排
        let v = self.plugins.isle_line();
        if v.len() < 2 { return; }
        r.head(t!("set.isle.order"));
        for (n, id) in v.iter().enumerate() {
            let y = r.y;
            match self.plugins.list.iter().find(|p| p.id == *id) {
                Some(p) => {
                    let sub = if !p.on { t!("set.isle.off") } else if p.desc.is_empty() { t!("set.plugins.nodesc") } else { &p.desc };
                    // 只能待在岛上的插件，关掉它就是停用
                    let (on, act) = if p.isle_on { (p.isle_ok, Act::IsleAllow(p.id.clone())) } else { (p.on, Act::Plug(p.id.clone())) };
                    r.switch_in(&p.name, sub, r.w - 176.0, on, act);
                }
                None => {
                    r.row();
                    r.seen(t!("set.isle.music"), t!("set.isle.music.sub"));
                    g.text(t!("set.isle.music"), R::new(r.x(), y + 7.0, r.w - 176.0, 20.0), 13.0, false, Al::L, g.fg());
                    g.text(t!("set.isle.music.sub"), R::new(r.x(), y + 26.0, r.w - 176.0, 16.0), 11.0, false, Al::L, g.fg2());
                    r.y = y + 50.0;
                }
            }
            r.shut();
            for (k, (c, d)) in [(0xE70E, -1), (0xE70D, 1)].into_iter().enumerate() {
                if if d < 0 { n == 0 } else { n + 1 == v.len() } { continue; }
                let q = R::new(r.e() - 106.0 + k as f32 * 28.0, y + 11.0, 28.0, 28.0);
                if r.over(q) { g.fill(q, 14.0, g.hover()); }
                g.glyph(c, q, 10.0, g.fg2());
                r.hit(q, Act::IsleShift(id.to_string(), d));
            }
        }
        r.end();
        r.note(t!("set.isle.order.note"));
    }

    /// 灵动岛的设置页：视频要不要上岛，哪些应用的播放、进度不上岛
    fn isle_hush(&self, r: &mut Rows) {
        let val = |k| self.cfg.val(plugin::ISLE, k).unwrap_or("");
        r.head(t!("set.isle.hush"));
        let on = val(plugin::ISLE_VIDEO) == "1";
        r.switch(t!("set.isle.video"), t!("set.isle.video.sub"), on, Act::PlugSet(plugin::ISLE_VIDEO.into(), if on { "0" } else { "1" }.into()));
        for (job, k, sub) in [(false, plugin::ISLE_NOPLAY, t!("set.isle.hush.play")), (true, plugin::ISLE_NOJOB, t!("set.isle.hush.job"))] {
            for (app, name) in crate::island::hush_list(val(k)) { r.switch(name, sub, false, Act::IsleHush(job, app.into(), name.into())); }
        }
        r.end();
        r.note(t!("set.isle.hush.note"));
    }

    /// 插件商店：清单、下载源
    fn page_store(&self, r: &mut Rows, p: &Popup) {
        use crate::store::{self, Have};
        let g = r.g;
        let s = store::SHOP.lock().unwrap();
        r.y += 4.0;
        let src = self.store_src();
        r.seg(t!("set.source"), r.l() - 70.0, &store::SOURCES.map(tr), Some(src), |i| Act::PlugSet("source".into(), i.to_string()));
        if src == 5 { r.field(t!("set.source.url"), self.cfg.val(store::PAGE, "url").unwrap_or(""), p.focus.as_deref() == Some("url"), Act::PlugFocus("url".into())); }
        r.note(match src {
            1 => t!("set.source.github"),
            3 => t!("set.source.m1"),
            4 => t!("set.source.m2"),
            5 => t!("set.source.own"),
            2 => t!("set.source.cdn"),
            _ if crate::dist::on(crate::dist::Role::Store) => t!("set.source.auto.cn"),
            _ => t!("set.source.auto"),
        });
        for (id, why) in &s.banned { r.note(&t!("set.store.banned", self.plug_name(id), why)); }
        if s.look && !s.loading && s.err.is_empty() { r.note(t!("set.store.look")); }
        if !s.err.is_empty() { r.note(&s.err); }
        if s.late && !s.loading && s.err.is_empty() { r.note(t!("set.store.late")); }
        if s.list.is_empty() { r.note(if s.loading { t!("set.store.loading") } else if s.err.is_empty() { t!("set.store.empty") } else { "" }); }
        r.end();
        let hot = self.cfg.val(store::PAGE, "sort") == Some("hot");
        // 搜索框和分类。选着的那一类可能随着清单更新没有了
        let kinds = s.kinds(&s.list.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>());
        let pick = if p.shop == store::HAVE || p.shop == store::BEST && s.list.iter().any(|e| e.best.is_some()) || kinds.iter().any(|k| k.0 == p.shop) { p.shop.as_str() } else { "" };
        if !s.list.is_empty() {
            let on = p.focus.as_deref() == Some("find");
            let mut q = R::new(r.cx + 18.0, r.y + 2.0, r.w - 36.0, 32.0);
            {
                let v = [t!("set.store.sort.best"), t!("set.store.sort.hot")];
                let w = v.iter().map(|t| g.width(t, 12.5, true)).fold(0.0, f32::max) + 26.0;
                let b = R::new(q.x + q.w - w * 2.0, q.y, w * 2.0, q.h);
                q.w -= b.w + 10.0;
                g.fill(b, 16.0, g.track());
                g.knob(R::new(b.x + r.go("商店", "排序", if hot { w } else { 0.0 }), b.y, w, b.h).inset(2.0));
                for (i, t) in v.into_iter().enumerate() {
                    let c = R::new(b.x + i as f32 * w, b.y, w, b.h);
                    let on = (i == 1) == hot;
                    g.text(t, c, 12.5, on, Al::C, if on { g.on_knob() } else { g.fg() });
                    r.hit(c, Act::PlugSet("sort".into(), if i == 1 { "hot" } else { "" }.into()));
                }
            }
            g.fill(q, 16.0, g.card());
            if on { g.stroke(q.inset(0.5), 15.5, g.accent, 1.5); } else if r.over(q) { g.fill(q, 16.0, g.hover()); }
            g.glyph(0xE721, R::new(q.x + 10.0, q.y, 20.0, q.h), 13.0, g.fg2());
            let t = R::new(q.x + 38.0, q.y, q.w - 80.0, q.h);
            if p.query.is_empty() { g.text(t!("set.store.search"), t, 12.5, false, Al::L, g.fg2()); }
            g.text(&p.query, t, 12.5, false, Al::L, g.fg());
            if on { g.fill(R::new(t.x + if p.query.is_empty() { -2.0 } else { g.width(&p.query, 12.5, false).min(t.w) + 1.0 }, q.y + 8.0, 1.5, 16.0), 0.0, g.accent); }
            r.hit(q, Act::PlugFocus("find".into()));
            if !p.query.is_empty() {
                let x = R::new(q.x + q.w - 32.0, q.y + 4.0, 24.0, 24.0);
                if r.over(x) { g.fill(x, 12.0, g.hover()); }
                g.glyph(0xE711, x, 9.0, g.fg2());
                r.hit(x, Act::StoreClear);
            }
            r.y += 42.0;
            let v: Vec<_> = [(String::new(), t!("apps.tab.all").to_string(), s.list.len()), (store::BEST.into(), t!("set.store.best").to_string(), s.list.iter().filter(|e| e.best.is_some()).count()), (store::HAVE.into(), t!("set.store.installed").to_string(), s.list.iter().filter(|e| e.have != Have::No).count())].into_iter().chain(kinds).collect();
            r.chips(&v, pick, Act::StoreTab);
        }
        // 推荐的插件单独放在最上面；搜索、选分类时和别的一样
        let top = s.list.iter().find(|e| pick.is_empty() && p.query.trim().is_empty() && e.id == s.top);
        let mut found: Vec<&store::Entry> = s.list.iter().filter(|e| s.fits(e, pick, &p.query) && !top.is_some_and(|t| t.id == e.id)).collect();
        store::sort(&mut found, hot);
        if found.is_empty() && top.is_none() && !s.list.is_empty() {
            let t = if !p.query.trim().is_empty() { t!("set.store.nomatch") } else if pick == store::HAVE { t!("set.store.noinstalled") } else { t!("set.store.nokind") };
            g.text(t, R::new(r.cx + 18.0, r.y + 30.0, r.w - 36.0, 24.0), 13.0, false, Al::C, g.fg2());
            r.y += 90.0;
        }
        let (cols, cw) = r.cells(230.0, 2, 3);
        let (ph, ch) = (118.0, 210.0);
        let px = |n: f32| (n * self.scale).round() as i32;
        // 系统关了动画就不闪
        let calm = !self.fx_ok();
        // 图片：(位图, 淡入到几分, 还在加载)
        let load = |id: &str, f: &Option<store::File>, n: f32| -> (Option<_>, f32, bool) {
            let Some(f) = f else { return (None, 1.0, false) };
            let b = if s.pics.contains(&f.sha) { self.icons.pic(&store::pic(f).to_string_lossy(), px(n)) } else if !store::want(&s, self.ctl.0 as isize, id, f, src, self.cfg.val(store::PAGE, "url").unwrap_or("")) { return (None, 1.0, false) } else { None };
            let mut seen = self.seen.borrow_mut();
            if b.is_none() { seen.remove(&f.sha); return (None, 0.0, true); }
            let k = if calm { 1.0 } else { (seen.entry(f.sha.clone()).or_insert_with(std::time::Instant::now).elapsed().as_secs_f32() / 0.28).min(1.0) };
            (b, 1.0 - (1.0 - k).powi(3), k < 1.0)
        };
        // 插件没带预览图，或者没下载到：深色底上放它的图标，不像是图片坏了
        let cover = |e: &store::Entry, q: R, rad: f32| {
            g.fill(q, rad, rgba(0x232845, 1.0));
            g.wash(q, rad, &[rgba(0x5661A8, 0.75), rgba(0x5661A8, 0.0)]);
            let n = (q.h * 0.46).round();
            let k = R::new(q.x + (q.w - n) / 2.0, q.y + (q.h - n) / 2.0, n, n);
            match load(&e.id, &e.icon, n) { (Some(b), k1, _) => g.image_in(&b, k, 0.0, k1), _ => g.glyph(0xEA86, k, n * 0.6, rgba(0xFFFFFF, 0.6)) }
        };
        // 作者和版本
        let by = |e: &store::Entry| { let n = if e.by.is_empty() { t!("set.store.noauthor") } else { &e.by }; if e.version.is_empty() { n.to_string() } else { format!("{n} · {}", e.version) } };
        // 没装过或要更新，但这个程序太旧
        let stuck = |e: &store::Entry| e.too_new() && !matches!(e.have, Have::Same | Have::Newer);
        // 点过一次、等着确认的：把要紧的都写出来
        let asked = |e: &store::Entry| !s.ask.is_empty() && s.ask == crate::catalog::key(e);
        let quiz = |e: &store::Entry, q: R, rad: f32| {
            g.fill(q, rad, rgba(0x14161F, 0.95));
            let p = e.pick.as_ref();
            let mut v = vec![(by(e), true), (p.map_or("", |p| p.repo()).to_string(), false)];
            if crate::catalog::risky(e) { v.push((t!("set.store.ask.run").into(), true)); }
            if let Some(p) = p.filter(|p| !p.more.is_empty()) { let t = plugin::perm_text(&plugin::perms(&p.more.join(","))); v.push((if t.is_empty() { t!("set.store.ask.more").into() } else { t!("set.store.ask.perm", t) }, true)); }
            if e.have == Have::Edited { v.push((t!("set.store.ask.edited").into(), true)); }
            let mut y = q.y + 7.0;
            for (t, hot) in v { for l in crate::panel::wrap(g, &t, 11.0, q.w - 20.0, 2) { if y + 15.0 > q.y + q.h { return; } g.text(&l, R::new(q.x + 10.0, y, q.w - 14.0, 15.0), 11.0, false, Al::L, rgba(0xFFFFFF, if hot { 0.95 } else { 0.65 })); y += 15.0; } y += 2.0; }
        };
        // 会运行脚本的什么都能做，不必再列权限
        let may = |e: &store::Entry| if e.run { t!("set.store.script").to_string() } else { plugin::perm_text(&e.perms) };
        // 按钮：(文字, 是否显眼, 动作)
        let deed = |e: &store::Entry| match e.have {
            _ if s.busy.as_deref() == Some(e.id.as_str()) => (t!("set.store.busy"), false, Act::None),
            Have::No | Have::Differs | Have::Edited if s.look => (t!("set.store.get"), false, Act::None),
            _ if asked(e) => (t!("set.store.ask.go"), true, Act::StoreGet(e.id.clone())),
            Have::No => (t!("set.store.get"), true, Act::StoreGet(e.id.clone())),
            _ if e.newer(self.plugins.list.iter().find(|x| x.id == e.id).map_or("", |x| &x.version)) => (t!("store.update"), true, Act::StoreGet(e.id.clone())),
            _ if self.plugins.list.iter().any(|x| x.id == e.id && x.on) => (t!("set.store.prefs"), false, Act::PlugPage(e.id.clone())),
            _ => (t!("set.enable"), false, Act::Plug(e.id.clone())),
        };
        if let Some(e) = top {
            // 左边预览图，右边名称、说明和按钮
            let c = R::new(r.cx + 18.0, r.y, r.w - 36.0, 164.0);
            let iw = (c.w * 0.5).min(c.h * 2.0);
            r.y += c.h + 12.0;
            if c.y <= r.bot && c.y + c.h >= r.top {
                let (shot_b, shot_k, m1) = load(&e.id, &e.preview, c.h * 2.0);
                let (icon_b, icon_k, m2) = load(&e.id, &e.icon, 40.0);
                if (m1 || m2) && !calm { self.shimmer.set(true); }
                let wave = ((self.born.elapsed().as_secs_f32() / 1.3).fract() * 1.25).min(1.0);
                let hold = |q: R, rad: f32, busy: bool| if busy && !calm { g.shine(q, rad, wave) } else { g.fill(q, rad, g.track()) };
                plate(g, c, 14.0);
                let shot = R::new(c.x, c.y, iw, c.h);
                if shot_k < 1.0 { hold(shot, 14.0, m1); }
                match &shot_b { Some(b) => g.image_fill(b, shot, 14.0, shot_k), None if !m1 => cover(e, shot, 14.0), _ => {} }
                if asked(e) { quiz(e, shot, 14.0); }
                g.stroke(c.inset(0.75), 13.5, C { a: 0.55, ..g.accent }, 1.5);
                let (x, w) = (shot.x + shot.w + 16.0, c.w - iw - 32.0);
                let tag = t!("set.store.top");
                let q = R::new(x, c.y + 14.0, g.width(tag, 10.5, true) + 16.0, 19.0);
                g.fill(q, 9.5, C { a: 0.18, ..g.accent });
                g.text(tag, q, 10.5, true, Al::C, g.accent);
                let q = R::new(x, c.y + 42.0, 40.0, 40.0);
                if icon_b.is_none() && m2 { hold(q, 9.0, true); }
                match &icon_b { Some(b) => g.image_in(b, q, 0.0, icon_k), None if m2 => {} None => { g.fill(q, 9.0, g.track()); g.text(&e.name.chars().take(1).collect::<String>(), q, 17.0, true, Al::C, g.fg2()); } }
                g.text(&e.name, R::new(x + 50.0, q.y, w - 50.0, 22.0), 16.0, true, Al::L, g.fg());
                r.maker(R::new(x + 50.0, q.y + 22.0, w - 50.0, 16.0), &[by(e), t!("set.store.times", store::times(e.installs, crate::lang::code() == "zh")), may(e)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · "), e.page());
                for (n, l) in crate::panel::wrap(g, &e.desc, 11.5, w, 2).iter().enumerate() { g.text(l, R::new(x, c.y + 87.0 + n as f32 * 16.0, w + 4.0, 16.0), 11.5, false, Al::L, g.fg2()); }
                let (t, main, act) = deed(e);
                let bt = R::new(x, c.y + c.h - 40.0, w.min(110.0), 28.0);
                if stuck(e) { g.text(t!("set.store.old"), R { w, ..bt }, 12.0, true, Al::L, rgba(0xFF9F0A, 1.0)); } else if main {
                    g.fill(bt, 14.0, g.accent);
                    if r.over(bt) { g.fill(bt, 14.0, rgba(0xFFFFFF, 0.14)); }
                    g.text(t, bt, 12.5, true, Al::C, rgba(0xFFFFFF, 1.0));
                    r.hit(bt, act);
                } else { r.btn(bt, t, if matches!(act, Act::None) { g.fg2() } else { g.fg() }, act); }
            }
        }
        for (i, e) in found.iter().enumerate() {
            let c = R::new(r.cx + 18.0 + (i % cols) as f32 * (cw + 12.0), r.y + (i / cols) as f32 * (ch + 12.0), cw, ch);
            // 懒加载：只取看得见的和紧挨着的一排，其余的滚动到了再说
            if c.y > r.bot + ch || c.y + c.h < r.top - ch { continue; }
            let (shot_b, shot_k, m1) = load(&e.id, &e.preview, cw);
            let (icon_b, icon_k, m2) = load(&e.id, &e.icon, 34.0);
            if c.y > r.bot || c.y + c.h < r.top { continue; }
            if (m1 || m2) && !calm { self.shimmer.set(true); }
            let (t, main, act) = deed(e);
            plate(g, c, 12.0);
            let shot = R::new(c.x, c.y, c.w, ph);
            // 流光从左上往右下依次扫过
            let wave = ((self.born.elapsed().as_secs_f32() / 1.3 + 1.0 - (i % cols + i / cols) as f32 * 0.09).fract() * 1.25).min(1.0);
            let hold = |q: R, rad: f32, busy: bool| if busy && !calm { g.shine(q, rad, wave) } else { g.fill(q, rad, g.track()) };
            if shot_k < 1.0 { hold(shot, 12.0, m1); }
            match &shot_b { Some(b) => g.image_in(b, shot, 12.0, shot_k), None if !m1 => cover(e, shot, 12.0), _ => {} }
            if asked(e) { quiz(e, shot, 12.0); }
            let tag = if asked(e) { String::new() } else { may(e) };
            if !asked(e) {
                if e.best.is_some() {
                    let t = t!("set.store.best");
                    let q = R::new(c.x + 8.0, c.y + 8.0, g.width(t, 10.5, true) + 16.0, 20.0);
                    g.fill(q, 10.0, rgba(0xFFB020, 1.0));
                    g.text(t, q, 10.5, true, Al::C, rgba(0x3A2500, 1.0));
                }
                {
                    let t = t!("set.store.times", store::times(e.installs, crate::lang::code() == "zh"));
                    let w = g.width(&t, 10.5, false) + 16.0;
                    let q = R::new(c.x + 8.0, c.y + ph - 28.0, w, 20.0);
                    g.fill(q, 10.0, rgba(0, 0.55));
                    g.text(&t, q, 10.5, false, Al::C, rgba(0xFFFFFF, 0.95));
                }
            }
            if !tag.is_empty() {
                let w = (g.width(&tag, 10.5, false) + 16.0).min(c.w - 16.0 - if e.best.is_some() { g.width(t!("set.store.best"), 10.5, true) + 22.0 } else { 0.0 });
                let q = R::new(c.x + c.w - 8.0 - w, c.y + 8.0, w, 20.0);
                g.fill(q, 10.0, rgba(0, 0.55));
                g.text(&tag, q, 10.5, false, Al::C, rgba(0xFFFFFF, 0.95));
            }
            let q = R::new(c.x + 10.0, c.y + ph + 10.0, 34.0, 34.0);
            if icon_b.is_none() && m2 { hold(q, 8.0, true); }
            match &icon_b { Some(b) => g.image_in(b, q, 0.0, icon_k), None if m2 => {} None => { g.fill(q, 8.0, g.track()); g.text(&e.name.chars().take(1).collect::<String>(), q, 15.0, true, Al::C, g.fg2()); } }
            g.text(&e.name, R::new(q.x + 42.0, q.y, cw - 126.0, 19.0), 13.0, true, Al::L, g.fg());
            r.maker(R::new(q.x + 42.0, q.y + 18.0, cw - 126.0, 15.0), &by(e), e.page());
            let bt = R::new(c.x + c.w - 66.0, q.y + 4.0, 56.0, 26.0);
            // 按钮的位置写不下这句，放在说明的第二行
            let stuck = stuck(e);
            if stuck { g.text(t!("set.store.old"), R::new(c.x + 11.0, q.y + 56.0, cw - 18.0, 15.0), 11.0, true, Al::L, rgba(0xFF9F0A, 1.0)); } else if main {
                g.fill(bt, 13.0, g.accent);
                if r.over(bt) { g.fill(bt, 13.0, rgba(0xFFFFFF, 0.14)); }
                g.text(t, bt, 12.5, true, Al::C, rgba(0xFFFFFF, 1.0));
                r.hit(bt, act);
            } else { r.btn(bt, t, if matches!(act, Act::None) { g.fg2() } else { g.fg() }, act); }
            for (n, l) in crate::panel::wrap(g, &e.desc, 11.0, cw - 22.0, if stuck { 1 } else { 2 }).iter().enumerate() { g.text(l, R::new(c.x + 11.0, q.y + 41.0 + n as f32 * 15.0, cw - 18.0, 15.0), 11.0, false, Al::L, g.fg2()); }
        }
        r.y += found.len().div_ceil(cols) as f32 * (ch + 12.0);
        r.end();
        r.btns(vec![(if s.loading { t!("set.store.refreshing") } else { t!("set.store.refresh") }, g.fg(), Act::StoreList), (t!("set.store.submit"), g.fg(), Act::Launch(store::HOME.into(), String::new()))]);
        let on = self.store_tally();
        r.switch(t!("set.store.count"), t!("set.store.count.sub"), on, Act::PlugSet("count".into(), if on { "0" } else { "1" }.into()));
        r.end();
        r.note(t!("set.store.note1"));
        r.note(t!("set.store.note2"));
    }
    pub fn store_list(&self, force: bool, gap: u64) { crate::store::refresh(self.ctl.0 as isize, force, gap, self.store_src(), self.cfg.val(crate::store::PAGE, "url").unwrap_or("")); }
    /// 设置窗口重新露面时，要是正停在商店页，也自动取一次新的
    pub fn store_seen(&mut self, gap: u64) {
        if self.prefs_mut().is_some_and(|p| !p.min && p.page.as_deref() == Some(crate::store::PAGE)) { self.store_list(false, gap); }
    }
    /// 停在关于页时，取一次最新的贡献者
    fn people_seen(&mut self) { if self.prefs_mut().is_some_and(|p| !p.min && p.tab == ABOUT) { crate::people::refresh(self.ctl.0 as isize); } }
    fn plug_name<'a>(&'a self, id: &'a str) -> &'a str { self.plugins.list.iter().find(|p| p.id == id).map_or(id, |p| &p.name) }
    /// 装插件时计不计数，默认计
    fn store_tally(&self) -> bool { self.cfg.val(crate::store::PAGE, "count") != Some("0") }
    pub fn store_src(&self) -> usize { self.cfg.val(crate::store::PAGE, "source").and_then(|v| v.parse().ok()).filter(|n| *n < crate::store::SOURCES.len()).unwrap_or(0) }
    /// 插件文件有增减：重新扫描并刷新各处
    pub fn plug_reload(&mut self, force: bool) {
        let c = self.cfg.clone();
        self.plugins.load(&c, force);
        // 主题、控制中心里的插件可能增减了
        if self.cfg.dressed() || self.plugins.list.iter().any(|p| p.on && (p.shape.is_some() || !p.looks.is_empty())) { self.apply(&c); }
        if self.arts_sync() { self.arts_draw(); }
        self.sync_dock();
        self.plug_sync();
        self.draw_bars();
    }

    // ---------- 窗口 ----------

    /// 在设置窗口的上下文中执行：弹出面板的代码都围绕 self.pop，临时把设置窗口换进去
    pub fn in_prefs(&mut self, f: impl FnOnce(&mut Self)) {
        std::mem::swap(&mut self.pop, &mut self.prefs);
        f(self);
        std::mem::swap(&mut self.pop, &mut self.prefs);
    }
    /// 设置窗口里有东西在动，要逐帧重画
    pub fn prefs_moving(&self) -> bool { self.glide.moving() || self.prefs.as_ref().is_some_and(|p| p.carry.as_ref().is_some_and(|c| c.moving())) }
    pub fn is_prefs(&self, h: isize) -> bool { self.prefs.as_ref().is_some_and(|p| p.surf.hwnd.0 as isize == h) }
    pub fn prefs_mut(&mut self) -> Option<&mut Popup> { if matches!(self.pop, Some(Popup { kind: Kind::Settings, .. })) { self.pop.as_mut() } else { self.prefs.as_mut().filter(|p| matches!(p.kind, Kind::Settings)) } }

    /// 打开、还原或切到前台
    pub fn open_prefs(&mut self) {
        // 设置窗口只在主位的屏上
        if self.away() { return self.home(|a| a.open_prefs()); }
        self.pop_fx();
        if self.prefs.is_none() {
            let Ok(s) = self.prefs_surf() else { return };
            // 上次关掉时停在哪一页不算数：新开的窗口直接就位，否则整页一边淡入一边跟着窗口滑进来，每帧都要重画
            self.glide = Default::default();
            self.prefs = Some(Popup::new(Kind::Settings, s, At::Center));
        }
        let hid = self.prefs.as_ref().is_some_and(|p| p.min || !p.surf.shown.get());
        if let Some(p) = &mut self.prefs { p.min = false; let new = !p.surf.shown.get(); p.fade.enter(new); }
        if hid { self.store_seen(5); self.people_seen(); }
        self.draw_prefs();
        if let Some(p) = &self.prefs {
            p.surf.raise();
            #[cfg(not(feature = "shot"))]
            unsafe { let _ = SetForegroundWindow(p.surf.hwnd); }
        }
        self.sync_dock();
    }
    /// 切页或失焦时结束输入和拖动，普通按压也不能留到下一页。
    pub fn finish_prefs(&mut self) {
        self.commit();
        let Some(p) = self.prefs_mut() else { return };
        p.prefs_pressed = false;
        let Some((_, a)) = p.drag.take() else { return };
        let moved = std::mem::take(&mut p.base).w > 0.0;
        p.carry = None;
        unsafe { if GetCapture() == p.surf.hwnd { let _ = ReleaseCapture(); } }
        match a {
            Act::ModGrip(_) if moved => self.mod_apply(),
            Act::PlugSlide(k) => self.plug_slid(&k),
            Act::Slide(_) | Act::PlugGrip(_) => { let c = self.cfg.clone(); self.apply(&c); }
            Act::WinSize(_) => { self.save_cfg(); }
            _ => {}
        }
    }
    fn load_prefs_plugins(&mut self) {
        // load 会覆盖插件的设置快照，先让运行中的插件收到 set。
        self.finish_prefs();
        self.plugins.load(&self.cfg, false);
    }
    /// 打开设置并直达某个插件的详细设置页（如 `:settings:capybara`）
    pub fn open_plugin_settings(&mut self, id: &str) { self.open_plugin_settings_in(id, false); }
    pub fn open_plugin_settings_from_script(&mut self, id: &str) { self.open_plugin_settings_in(id, true); }
    fn open_plugin_settings_in(&mut self, id: &str, from_script: bool) {
        if self.away() { return self.home(|a| a.open_plugin_settings_in(id, from_script)); }
        if from_script && self.prefs.as_ref().is_some_and(Popup::prefs_busy) { return; }
        if id.is_empty() { if !from_script { self.open_prefs(); } return; }
        // 全部禁用时可能还没读清单。先确认插件存在，免得无效跳转也提交草稿。
        let loaded = self.plugins.list.iter().any(|x| x.id == id);
        if !loaded && !id.contains(['/', '\\', ':']) && id != "." && id != ".." && plugin::user_dir().join(id).join("plugin.ini").is_file() {
            if from_script { self.plugins.load(&self.cfg, false); } else { self.load_prefs_plugins(); }
        }
        let Some(nic) = self.plugins.list.iter().find(|x| x.id == id).map(|x| x.nic.is_some()) else {
            if !from_script { self.open_prefs(); }
            return;
        };
        if loaded && !from_script { self.finish_prefs(); }
        self.glide.wheel.set(None);
        self.open_prefs();
        if nic { sys::nics_async(self.ctl); }
        if let Some(p) = self.prefs_mut() {
            (p.tab, p.sec, p.scroll, p.page) = (PLUG, 0, 0.0, Some(id.into()));
            p.query.clear();
            p.unfind();
        }
        self.draw_prefs();
    }
    fn prefs_surf(&self) -> windows::core::Result<Surface> {
        let s = Surface::plain(&self.g, SURF_CLASS, self.scale)?;
        s.normal();
        unsafe { let _ = ImmAssociateContextEx(s.hwnd, Default::default(), 0); }
        Ok(s)
    }
    /// 毛玻璃开关变化后换一个新的窗口表面
    pub fn prefs_rebuild(&mut self) {
        if self.prefs_mut().is_none() { return; }
        let Ok(s) = self.prefs_surf() else { return };
        if let Some(p) = self.prefs_mut() { p.surf = s; }
    }
    /// Dock 上的设置图标：前台时最小化，否则打开
    pub fn prefs_click(&mut self) {
        if self.away() { return self.home(|a| a.prefs_click()); }
        self.pop_fx();
        let front = unsafe { GetForegroundWindow() };
        match &mut self.prefs {
            Some(p) if !p.min && p.surf.hwnd == front && self.cfg.click_min => { p.minimize(); self.dock.dirty = true; }
            _ => self.open_prefs(),
        }
    }
    fn win(&mut self, k: u8) {
        self.commit();
        self.pop_fx();
        let at = self.prefs_room().0;
        let Some(p) = &mut self.pop else { return };
        match k {
            0 => { self.pop = None; self.sync_dock(); }
            1 => { p.minimize(); self.dock.dirty = true; }
            _ => {
                p.zoom ^= true;
                if p.zoom { p.back = p.at; p.at = At::Free(at.0, at.1); } else { p.at = p.back; }
                self.draw_pop();
            }
        }
    }
    /// 文字输入结束，保存并让插件用上新值
    pub fn commit(&mut self) {
        let Some(p) = self.prefs_mut() else { return };
        let Some(k) = p.focus.take() else { return };
        unsafe { let _ = ImmAssociateContextEx(p.surf.hwnd, Default::default(), 0); }
        // 搜索不改设置，只收起光标
        if k == FIND || k == feedback::FOCUS { return self.draw_prefs_now(); }
        if let (Some(id), Some(v)) = (p.page.clone(), p.draft.take()) {
            self.cfg.put(&id, &k, v);
        }
        let c = self.cfg.clone();
        self.apply(&c);
    }
    /// 编辑当前文本框
    pub fn edit(&mut self, f: impl FnOnce(&mut String)) {
        let Some(p) = self.prefs_mut() else { return };
        if p.focus.as_deref() == Some(FIND) {
            f(&mut p.find);
            p.find = p.find.chars().filter(|c| !c.is_control()).take(40).collect();
            (p.finding, p.scroll, p.sel) = (true, 0.0, 0);
            self.glide.wheel.set(None);
            self.look();
            return self.draw_pop();
        }
        if p.focus.as_deref() == Some(feedback::FOCUS) {
            let mut d = feedback::DRAFT.lock().unwrap();
            f(&mut d.text);
            d.text = d.text.chars().filter(|c| *c == '\n' || !c.is_control()).take(feedback::MOST).collect();
            d.said = "";
            drop(d);
            return self.draw_pop();
        }
        let (Some(id), Some(k)) = (p.page.clone(), p.focus.clone()) else { return };
        // 搜索词不存进配置
        if id == crate::store::PAGE && k == "find" {
            f(&mut p.query);
            p.query = p.query.chars().filter(|c| !c.is_control()).take(40).collect();
            p.scroll = 0.0;
            self.glide.wheel.set(None);
            return self.draw_pop();
        }
        let mut v = p.draft.take().unwrap_or_else(|| {
            self.cfg.val(&id, &k).or_else(|| self.plugins.list.iter().find(|x| x.id == id)
                .and_then(|x| x.fields.iter().find(|f| f.key == k)).map(|f| f.def.as_str())).unwrap_or_default().into()
        });
        f(&mut v);
        let v = v.chars().filter(|c| !c.is_control()).take(300).collect();
        if id == crate::store::PAGE { self.cfg.put(&id, &k, v); }
        else if let Some(p) = self.prefs_mut() { p.draft = Some(v); }
        self.draw_pop();
    }
    /// 拖动插件滑块：只改数值，松手后插件才重新载入
    pub fn plug_slide(&mut self, k: &str, v: f32) {
        let Some(id) = self.prefs_mut().and_then(|p| p.page.clone()) else { return };
        let Some(Ctl::Slider { lo, hi, step, .. }) = self.plugins.list.iter().find(|x| x.id == id).and_then(|x| x.fields.iter().find(|f| f.key == k)).map(|f| f.ctl.clone()) else { return };
        let n = plugin::snap(lo, hi, step, lo as f64 + v as f64 * (hi as f64 - lo as f64));
        if let Some(p) = self.prefs_mut() { p.slid = Some(n); }
    }
    pub fn plug_slid(&mut self, k: &str) {
        let Some(p) = self.prefs_mut() else { return };
        let (Some(id), Some(n)) = (p.page.clone(), p.slid.take()) else { return };
        let old = self.cfg.clone();
        self.cfg.put(&id, k, n.to_string());
        self.apply(&old);
    }

    // ---------- 修改 ----------

    pub fn flip(&mut self, k: &str) {
        let old = self.cfg.clone();
        match k {
            "dnd" => { self.cfg.dnd ^= true; self.isle_dnd(); }
            "autostart" => crate::autostart::set(!crate::autostart::on()),
            "user" => self.cfg.flip_user(),
            "clock_lunar" => { let v = !self.cfg.clock_lunar(); self.cfg.set_clock_lunar(v); }
            "secs" => { let v = !self.cfg.secs(); self.cfg.set_secs(v); }
            _ => if let Some(b) = self.cfg.flag(k) { *b ^= true },
        }
        self.apply(&old);
    }

    pub fn setting(&mut self, a: Act) {
        self.glide.wheel.set(None);
        let old = self.cfg.clone();
        let page = self.prefs_mut().and_then(|p| p.page.clone()).unwrap_or_default();
        match a {
            Act::Win(k) => return self.win(k),
            Act::Tab(i) => {
                let (i, sec) = ((i % 100).min(TABS.len() - 1), i / 100);
                if i == PLUG {
                    crate::store::scan(self.ctl.0 as isize);
                    self.load_prefs_plugins();
                    // 更新按钮就在这一页，清单不能太旧；关了检查更新的不联网
                    if self.cfg.update { self.store_list(false, 600); }
                    if self.store_tally() && crate::store::owed() { crate::store::count(""); }
                }
                // 换到别的页：小节的滑块直接就位，不从上次停的地方滑过来
                if self.prefs_mut().is_some_and(|p| p.tab != i) { self.glide.forget(&format!("#{i}")); }
                if let Some(p) = self.prefs_mut() { (p.tab, p.sec, p.scroll, p.page) = (i, sec, 0.0, None); p.unfind(); }
                self.people_seen();
                return self.draw_pop();
            }
            Act::Sec(i) => { if let Some(p) = self.prefs_mut() { (p.sec, p.scroll) = (i, 0.0); } return self.draw_pop(); }
            Act::FindClear => { if let Some(p) = self.prefs_mut() { p.unfind(); p.scroll = 0.0; } return self.draw_pop(); }
            Act::Jump(i) => return self.jump(i),
            Act::PlugPage(id) => {
                crate::store::scan(self.ctl.0 as isize);
                if id == crate::store::PAGE { self.store_list(false, 5); }
                self.load_prefs_plugins();
                if self.plugins.list.iter().any(|p| p.id == id && p.nic.is_some()) { sys::nics_async(self.ctl); }
                if let Some(p) = self.prefs_mut() { (p.tab, p.sec, p.scroll, p.page) = (PLUG, 0, 0.0, Some(id).filter(|s| !s.is_empty())); p.query.clear(); p.unfind(); }
                return self.draw_pop();
            }
            Act::PlugFocus(k) => {
                if self.prefs_mut().is_some_and(|p| p.focus.as_deref() != Some(k.as_str())) { self.commit(); }
                if let Some(p) = self.prefs_mut() {
                    if k == FIND { (p.finding, p.sel) = (true, 0); if !p.find.is_empty() { p.scroll = 0.0; } }
                    p.focus = Some(k);
                    unsafe { let _ = ImmAssociateContextEx(p.surf.hwnd, Default::default(), windows::Win32::UI::Input::Ime::IACE_DEFAULT); }
                }
                return self.draw_pop();
            }
            Act::PlugSet(k, v) => {
                if let Some(p) = self.prefs_mut() {
                    if p.focus.as_deref() == Some(k.as_str()) {
                        p.focus = None;
                        p.draft = None;
                        unsafe { let _ = ImmAssociateContextEx(p.surf.hwnd, Default::default(), 0); }
                    }
                }
                self.cfg.put(&page, &k, v);
            }
            Act::PlugReset => {
                self.plugins.reset_sets(&page);
                self.cfg.sets.retain(|s| s.0 != page);
            }
            Act::Reload => return self.reload(),
            Act::PlugReload => { self.plug_reload(true); return self.draw_pop(); }
            Act::StoreTab(i) => { if let Some(p) = self.prefs_mut() { (p.shop, p.scroll) = (i, 0.0); } return self.draw_pop(); }
            Act::PlugKind(k) => { if let Some(p) = self.prefs_mut() { (p.plug, p.scroll) = (k, 0.0); } return self.draw_pop(); }
            Act::StoreClear => { if let Some(p) = self.prefs_mut() { p.query.clear(); p.scroll = 0.0; } return self.draw_pop(); }
            Act::StoreList => { self.store_list(true, 0); return self.draw_pop(); }
            Act::StoreGet(id) => {
                let own = self.cfg.val(crate::store::PAGE, "url").unwrap_or("").to_string();
                crate::store::install(self.ctl.0 as isize, &id, self.store_src(), &own, self.store_tally());
                return self.draw_pop();
            }
            // 设置值留着，重新装回来还能用
            Act::PlugDrop(id) => {
                if !crate::store::remove(&id) { return; }
                self.cfg.plugins.retain(|p| *p != id);
                self.cfg.forget(&id);
                if let Some(p) = self.prefs_mut() { (p.scroll, p.page) = (0.0, None); }
                self.plug_reload(false);
            }
            Act::Pick(k, i) => {
                if k == "palette" { self.cfg.set_pal(i); } else if let Some((v, _)) = self.cfg.pick(k) { *v = i; }
                // 换材质时给一个合适的起始浓度，之后可再细调
                let a = |s: u8| match s { LIQUID => 0.24, CLEAR => 0.0, SOLID => 1.0, _ => 0.42 };
                if k == "style" { self.cfg.alpha = a(i); self.cfg.blur = 1.0; }
                let b = |s: u8| match s { LIQUID => 0.70, CLEAR => 0.45, SOLID => 1.0, _ => 0.80 };
                if k == "panel_style" && i > 0 { self.cfg.panel_alpha = b(i - 1); }
                if k == "apps_view" { if let Some(p) = self.prefs.as_mut().filter(|p| matches!(p.kind, Kind::Apps)) { (p.tab, p.scroll) = (0, 0.0); p.folder = None; p.folder_scroll = 0.0; p.folder_max = 0.0; } }
                if k == "apps_group_view" && i != 0 {
                    if let Some(p) = self.prefs.as_mut().filter(|p| matches!(p.kind, Kind::Apps)) { p.folder = None; p.folder_scroll = 0.0; p.folder_max = 0.0; }
                    for v in &mut self.rest { if let Some(p) = v.pop.as_mut().filter(|p| matches!(p.kind, Kind::Apps)) { p.folder = None; p.folder_scroll = 0.0; p.folder_max = 0.0; } }
                }
                if k == "apps_style" && i > 0 { self.cfg.apps_alpha = b(i - 1); }
                if k == "bar_style" && i > 0 { self.cfg.bar_alpha = a(i - 1); }
            }
            Act::Ctl(i) => self.cfg.ctl_flip(i),
            Act::CtlMove(i, d) => self.cfg.ctl_shift(i, d),
            Act::Screen(id, dock) => { let all: Vec<String> = crate::view::displays().into_iter().map(|i| i.id).collect(); self.cfg.flip_screen(&id, dock, &all); }
            Act::Home(id) => self.cfg.home = id,
            Act::CtlReset => self.cfg.ctl_reset(),
            Act::Layout(usize::MAX) => if let Some(u) = self.undo.take() { self.cfg = u; self.cfg.win = old.win; },
            Act::Layout(i) => { self.undo_look = None; if self.undo.is_none() { self.undo = Some(old.clone()); } crate::layout::LAYOUTS[i.min(crate::layout::LAYOUTS.len() - 1)].put(&mut self.cfg); }
            Act::IconReset => { self.cfg.icons.clear(); self.cfg.pins.iter_mut().for_each(|p| p.icon.clear()); }
            Act::AppsUnhide => self.cfg.hidden.clear(),
            Act::Accent(u32::MAX) => self.cfg.accent_auto = true,
            Act::Accent(c) => (self.cfg.accent, self.cfg.accent_auto) = (c, false),
            Act::Slot(i, true) => { let _ = std::fs::write(slot(i), self.cfg.text()); slot_touch(); return self.draw_pop(); }
            Act::Slot(i, false) => {
                let Ok(s) = std::fs::read_to_string(slot(i)) else { return };
                self.undo_look = None;
                if self.undo.is_none() { self.undo = Some(old.clone()); }
                self.cfg = Config::parse(&s);
                // 显示器的安排跟着电脑走，不跟方案走
                (self.cfg.screens, self.cfg.home) = (old.screens.clone(), old.home.clone());
                // 语言也不跟方案走
                self.cfg.lang = old.lang;
                // 分组是主人自己整理的内容，换方案时留着
                self.cfg.groups = old.groups.clone();
                self.cfg.win = old.win;
            }
            Act::Preset(usize::MAX) => if let Some(u) = self.undo_look.take() { relook(&mut self.cfg.o, &u); },
            Act::Preset(i) => { if self.undo_look.is_none() { self.undo_look = Some(old.o); } PRESETS[i.min(PRESETS.len() - 1)].put(&mut self.cfg.o) }
            Act::ClockFmt(f) => { let (s, l) = (self.cfg.secs(), self.cfg.clock_lunar()); self.cfg.clock = f.into(); self.cfg.set_secs(s); self.cfg.set_clock_lunar(l); }
            Act::AppsKey(k) => {
                self.cfg.hotkeys.retain(|h| h.target != ":apps");
                if !k.is_empty() { self.cfg.hotkeys.push(Hotkey { keys: k.into(), target: ":apps".into(), args: String::new() }); }
            }
            Act::HotkeySet(target, k) => self.cfg.set_hotkey(&target, &k),
            Act::Place(m, z) => {
                let is_slot = self.plugins.list.iter().any(|p| p.is_slot() && config::own(&p.id) == Some(m));
                if is_slot && z == 2 && self.cfg.zone_of(m) != 2 {
                    let tray_id = MODS.iter().position(|x| x.0 == "tray").map(|i| i as u8);
                    let at = tray_id.and_then(|t| self.cfg.zones[2].iter().position(|x| *x == t)).unwrap_or(0);
                    self.cfg.place_at(m, 2, at);
                } else {
                    self.cfg.place(m, z);
                }
            }
            Act::PlugShift(id, d) => {
                let row = self.plugins.row(&id);
                self.cfg.plug_shift(&id, d, &row);
            }
            Act::IsleAllow(id) => { let on = self.cfg.val(&id, plugin::ISLE_ON) != Some("0"); self.cfg.put(&id, plugin::ISLE_ON, if on { "0" } else { "1" }.into()); }
            Act::IsleHush(job, app, name) => {
                let k = if job { plugin::ISLE_NOJOB } else { plugin::ISLE_NOPLAY };
                let v = crate::island::hush_flip(self.cfg.val(plugin::ISLE, k).unwrap_or(""), &app, &name);
                self.cfg.put(plugin::ISLE, k, v);
                self.apply(&old);
                return self.home(|a| { a.isle_progress(); a.island_update(); a.anim(); });
            }
            Act::IsleShift(id, d) => {
                let mut v: Vec<String> = self.plugins.isle_line().into_iter().map(String::from).collect();
                let Some(a) = v.iter().position(|x| *x == id) else { return };
                let Some(b) = a.checked_add_signed(d as isize).filter(|b| *b < v.len()) else { return };
                v.swap(a, b);
                self.cfg.put(plugin::ISLE, plugin::ISLE_ORDER, v.join(","));
            }
            Act::Plug(id) => {
                // 被撤销的可以停用，不能再启用
                if !self.plugins.list.iter().any(|p| p.id == id && p.on) && crate::store::SHOP.lock().unwrap().banned.iter().any(|b| b.0 == id) { return self.draw_pop(); }
                let mut all: Vec<String> = self.plugins.list.iter().map(|p| p.id.clone()).collect();
                // 与列表里没记过的排法一致
                all.sort();
                self.cfg.plug_flip(&id, &all);
            }
            _ => return,
        }
        self.apply(&old);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn finding() {
        crate::lang::set(1);
        let f = |name: &str, more: &str, path: &[&str]| Found { tab: 0, sec: 0, name: name.into(), more: more.into(), path: path.iter().map(|s| s.to_string()).collect(), r: R::new(0.0, 0.0, 0.0, 0.0) };
        let s = |f: &Found, q: &str| f.score(&q.split_whitespace().map(|w| w.to_lowercase()).collect::<Vec<_>>());
        let bin = f("回收站", "", &["Dock", "显示内容"]);
        assert_eq!((s(&bin, "回收站"), s(&bin, "dock"), s(&bin, "win")), (Some(0), Some(4), None));
        assert!(s(&bin, "hsz").is_some() && s(&bin, "huishou").is_some());
        // 几个词都要对上；选项里的字也算
        let rad = f("圆角", "", &["顶栏", "外形"]);
        assert!(s(&rad, "顶栏 圆角").is_some() && s(&rad, "dock 圆角").is_none());
        assert_eq!(s(&f("打开应用列表", "关闭 Win 键", &["应用面板"]), "win"), Some(3));
        assert_eq!(bin.place(), "Dock › 显示内容");
        assert_eq!(f("a", "", &["图标", "图标", ""]).place(), "图标");
    }
    #[test]
    fn board() {
        let ws = [42.0; crate::config::MODS.len()];
        let z = [vec![0, 1, 2], vec![], vec![3, 4, 5]];
        let b = Board::new(&z, &ws, 400.0, None);
        assert_eq!((b.at.len(), b.rows.iter().filter(|r| r.h == 46.0).count()), (crate::config::MODS.len(), 4));
        // 窄到放不下就折行，不超出右边
        let n = Board::new(&z, &ws, 120.0, None);
        assert!(n.h > b.h && n.at.iter().all(|a| a.2.x + a.2.w <= 120.0));
        let at = |m: u8, x: f32, row: usize| Board::drop(&z, &ws, 400.0, m, (x, 23.0 + 46.0 * row as f32));
        // 原地不动；往右越过一个；到空着的中间；到右边最前、最后；隐藏
        assert_eq!((at(0, 0.0, 0), at(0, 40.0, 0), at(0, 200.0, 1)), ((0, 0), (0, 1), (1, 0)));
        assert_eq!((at(0, -5.0, 2), at(0, 390.0, 2), at(0, 0.0, 3).0, at(0, 0.0, 9).0), ((2, 0), (2, 3), 3, 3));
        // 直着往下拖，到换排之前不会先跳到本排末尾
        assert!((0..46).all(|y| Board::drop(&z, &ws, 400.0, 0, (0.0, y as f32)) == (0, 0)));
        // 放下以后同一个位置再算一遍，结果不变
        for w in [120.0, 200.0, 400.0] { for m in 0..13u8 { for y in (0..400).step_by(7) { for x in (0..400).step_by(9) {
            let mut c = Config { zones: z.clone(), ..Config::default() };
            let p = (x as f32, y as f32);
            let a = Board::drop(&c.zones, &ws, w, m, p);
            c.place_at(m, a.0, a.1);
            assert_eq!(Board::drop(&c.zones, &ws, w, m, p), a);
        } } } }
    }
    #[test]
    fn palettes() {
        let mut o = Opts::default();
        o.set_pal(3);
        assert_eq!((o.palette, o.accent), (3, crate::config::PALS[3].accent));
        o.set_pal(0);
        assert_eq!(o, Opts::default());
        // 自己挑过的强调色，回到默认配色时保留
        o.set_pal(4);
        o.accent = 0x123456;
        o.set_pal(0);
        assert_eq!((o.palette, o.accent), (0, 0x123456));
        // 文字与底色要有足够对比
        let lum = |c: u32| { let f = |v: u32| { let v = (v & 255) as f32 / 255.0; if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) } }; 0.2126 * f(c >> 16) + 0.7152 * f(c >> 8) + 0.0722 * f(c) };
        for p in &crate::config::PALS { for (b, t) in [p.dark, p.light] { let (b, t) = (lum(b), lum(t)); let k = (b.max(t) + 0.05) / (b.min(t) + 0.05); assert!(k > 4.4, "{} {k:.1}", p.name); } }
    }
    #[test]
    fn user_place() {
        let mut c = Config::default();
        let left = c.zones[0].clone();
        c.flip_user();
        assert_eq!(c.zones[0][..2], [0, 12]);
        assert_eq!(Config::parse(&c.text()).zones, c.zones);
        c.flip_user();
        assert_eq!(c.zones[0], left);
    }
    #[test]
    fn presets() {
        for (i, p) in PRESETS.iter().enumerate() {
            // 之前调成悬浮的顶栏，换经典风格后必须回到贴边满宽
            let was = Opts { bar_gap: 9.0, bar_w: 60.0, bar_radius: 12.0, palette: 3, margin: 11.0, ..Default::default() };
            let mut o = was;
            p.put(&mut o);
            if i >= OLD { assert_eq!((o.bar_w, o.palette, o.margin, o.accent), (60.0, 3, 11.0, was.accent), "{}", p.name); }
            else { assert_eq!((o.bar_gap, o.bar_w, o.bar_radius, o.finish), (0.0, 100.0, 0.0, 0), "{}", p.name); }
            assert_eq!(PRESETS.iter().position(|q| q.on(&o)), Some(i));
            // 换来换去再撤销，一项不差
            for q in &PRESETS { q.put(&mut o); }
            relook(&mut o, &was);
            assert_eq!(o, was);
        }
    }
    /// 经典风格写进配置的数值不能变：老用户要能点回原来的样子
    #[test]
    fn classics_frozen() {
        let v: Vec<String> = PRESETS[..OLD].iter().map(|p| format!("{} {} {} {} {} {} {:?} {} {} {} {}", p.name, p.style, p.alpha, p.blur, p.radius, p.margin, p.bar, p.tile as u8, p.look, p.pill, p.pal)).collect();
        assert_eq!(v, [
            "set.liquid 1 0.24 1 0.38 7 (3, 0.0) 1 0 0 0",
            "preset.clear_glass 1 0.06 0.55 0.42 7 (3, 0.0) 1 0 0 0",
            "set.frost 0 0.42 1 0.3 6 (1, 0.35) 1 0 0 0",
            "preset.classic 0 0.62 1 0.07 0 (1, 0.8) 0 0 0 0",
            "set.clear 2 0 0 0.3 6 (3, 0.0) 1 0 0 0",
            "set.solid 3 1 0 0.3 6 (4, 1.0) 1 0 0 0",
            "preset.pill 0 0.5 1 0.5 9 (3, 0.0) 1 0 1 0",
            "preset.tint 1 0.14 1 0.4 7 (3, 0.0) 1 2 0 0",
            "set.mono 0 0.7 1 0.24 6 (1, 0.7) 1 1 0 0",
            "preset.nord 0 0.72 1 0.3 7 (1, 0.72) 1 0 0 1",
            "preset.mocha 3 1 0 0.36 8 (4, 1.0) 1 0 0 2",
            "preset.dracula 3 1 0 0.2 6 (4, 1.0) 1 0 0 3",
            "preset.tokyo 0 0.64 1 0.46 9 (3, 0.0) 1 0 1 5",
            "preset.sakura 1 0.42 1 0.48 8 (1, 0.5) 1 0 0 10",
            "preset.midnight 3 1 0 0.28 5 (4, 1.0) 1 0 0 11",
        ]);
    }
    /// 风格和布局各管各的：谁先谁后结果都一样，也都还认得自己
    #[test]
    fn style_and_layout() {
        use crate::layout::LAYOUTS;
        for (i, p) in PRESETS.iter().enumerate().skip(OLD) {
            for l in &LAYOUTS {
                let (mut a, mut b) = (Config::default(), Config::default());
                l.put(&mut a); p.put(&mut a.o);
                p.put(&mut b.o); l.put(&mut b);
                assert_eq!(a, b, "{} {}", p.name, l.name);
                assert!(p.on(&a.o) && l.on(&a), "{} {}", p.name, l.name);
                // 绕一圈贴边的布局再回来，圆角还在
                LAYOUTS[4].put(&mut a);
                assert_eq!((a.margin, a.radius), (0.0, 0.0));
                LAYOUTS[0].put(&mut a);
                assert_eq!((PRESETS.iter().position(|q| q.on(&a.o)), a.radius), (Some(i), p.radius), "{} {}", p.name, l.name);
            }
        }
        // 自己调过的圆角、悬浮的顶栏，换布局时留着
        let mut c = Config::default();
        (c.radius, c.bar_gap, c.bar_radius) = (0.44, 7.0, 13.0);
        LAYOUTS[1].put(&mut c);
        assert_eq!((c.radius, c.bar_gap, c.bar_radius), (0.44, 7.0, 13.0));
    }
}
