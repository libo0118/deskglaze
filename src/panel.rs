//! 插件自定义面板：插件用一行一个元素描述内容，这里负责排版和绘制。
//! 「元素 文字 | 选项=值 …」，相邻的元素自动组成一张卡片，title 和 gap 把卡片分开。
use crate::app::*;
use crate::gfx::*;
use crate::popup::*;

/// 一个面板最多的元素数
pub const MAX: usize = 200;
const PAD: f32 = 12.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tag { Title, Big, Text, Row, Bar, Chart, Button, Cell, Image, Input, Line, Gap }

#[derive(Clone, Debug, PartialEq)]
pub struct El {
    pub tag: Tag, pub text: String, pub right: String, pub sub: String, /** 0..100，可含变量 */ pub value: String,
    pub icon: u32, /** 自绘的天气图标：(天气代码, 白天) */ pub wx: Option<(u32, bool)>, pub color: Option<u32>,
    pub open: String, pub args: String, pub act: String, /** 勾选状态 */ pub on: Option<bool>, pub dim: bool, pub bold: bool, pub fit: bool,
    pub size: f32, pub cols: usize, pub data: Vec<f32>, pub labels: Vec<String>,
}

fn clean(s: &str, n: usize) -> String { s.trim().chars().filter(|c| !c.is_control()).take(n).collect() }
/// 图片只能写文件名：先找插件的数据目录，再找插件文件夹
fn name_ok(s: &str) -> bool { !s.is_empty() && !s.starts_with('.') && !s.contains(['/', '\\', ':']) && crate::tasks::is_image(s) }

pub fn el(s: &str) -> Option<El> {
    let s = s.trim();
    let (k, r) = s.split_once(char::is_whitespace).unwrap_or((s, ""));
    let tag = match k {
        "title" => Tag::Title, "big" => Tag::Big, "text" => Tag::Text, "row" => Tag::Row, "bar" => Tag::Bar, "chart" => Tag::Chart, "button" => Tag::Button,
        "cell" => Tag::Cell, "image" => Tag::Image, "input" => Tag::Input, "line" => Tag::Line, "gap" => Tag::Gap, _ => return None,
    };
    let mut e = El { tag, text: clean(r, 300), right: String::new(), sub: String::new(), value: String::new(), icon: 0, wx: None, color: None, open: String::new(), args: String::new(), act: String::new(), on: None, dim: false, bold: false, fit: false, size: 0.0, cols: 0, data: vec![], labels: vec![] };
    let plain = e.clone();
    // 只认最后一个竖线：写在前面的外部文字不会被当成选项
    let Some((t, o)) = r.rsplit_once('|') else { return Some(e) };
    let Some(v) = crate::plugin::opts(o).filter(|v| !v.is_empty()) else { return Some(e) };
    e.text = clean(t, 300);
    for (k, v) in v {
        match k.as_str() {
            "right" => e.right = clean(v, 60),
            "sub" => e.sub = clean(v, 80),
            "value" => e.value = clean(v, 24),
            "icon" => match v.strip_prefix('w') {
                Some(w) => { let n = w.strip_suffix('n'); e.wx = n.unwrap_or(w).parse().ok().map(|c| (c, n.is_none())); }
                None => e.icon = crate::plugin::hex(v).unwrap_or(0),
            },
            "color" => e.color = crate::plugin::hex(v),
            "open" => e.open = v.into(),
            "args" => e.args = v.into(),
            "act" => e.act = clean(v, 100),
            "refresh" => e.act = "refresh".into(),
            "check" => e.on = Some(v != "0"),
            "dim" => e.dim = true,
            "bold" => e.bold = true,
            "fit" => e.fit = true,
            "size" => e.size = v.parse().ok().filter(|n: &f32| n.is_finite()).unwrap_or(0.0),
            "cols" => e.cols = v.parse::<usize>().unwrap_or(0).min(8),
            "data" => e.data = v.split(',').filter_map(|x| x.trim().parse::<f32>().ok()).filter(|x| x.is_finite()).take(60).collect(),
            "labels" => e.labels = v.split(',').map(|x| clean(x, 12)).take(60).collect(),
            // 写错的选项原样显示出来，方便作者发现
            _ => return Some(plain),
        }
    }
    Some(e)
}
/// 一段文字 → 元素；不认识的行跳过，以后新增的元素不影响旧版本
pub fn parse<'a>(l: impl Iterator<Item = &'a str>) -> Vec<El> { l.filter_map(el).take(MAX).collect() }

impl El {
    fn pct(&self) -> Option<f32> { self.value.trim_end_matches('%').parse::<f32>().ok().filter(|v| v.is_finite()).map(|v| v.clamp(0.0, 100.0)) }
    fn live(&self) -> bool { !self.act.is_empty() || !self.open.is_empty() }
    fn click(&self) -> Option<Act> {
        let media = [":prev", ":playpause", ":next"].iter().position(|m| *m == self.open);
        if let Some(c) = media { Some(Act::Media(c as u8)) } else if !self.act.is_empty() { Some(Act::Ui(self.act.clone())) } else if !self.open.is_empty() { Some(Act::Launch(self.open.clone(), self.args.clone())) } else { None }
    }
}

/// 排版结果：每个元素的位置，和各张卡片的位置（y 从 0 开始）
struct Lay { at: Vec<(usize, R)>, cards: Vec<R>, h: f32 }
fn lay(v: &[El], x0: f32, cw: f32, lines: impl Fn(&El, f32) -> usize) -> Lay {
    let (mut at, mut cards, mut y) = (vec![], vec![], 0.0f32);
    let (x, w) = (x0 + PAD, cw - 2.0 * PAD);
    let mut top: Option<f32> = None;
    let close = |top: &mut Option<f32>, y: &mut f32, cards: &mut Vec<R>| if let Some(t) = top.take() { *y += 8.0; cards.push(R::new(x0, t, cw, *y - t)); *y += 8.0; };
    let mut i = 0;
    while i < v.len() {
        let e = &v[i];
        match e.tag {
            Tag::Title => { close(&mut top, &mut y, &mut cards); at.push((i, R::new(x0 + 4.0, y, cw - 8.0, 24.0))); y += 30.0; i += 1; continue; }
            Tag::Gap => { close(&mut top, &mut y, &mut cards); i += 1; continue; }
            _ => {}
        }
        if top.is_none() { top = Some(y); y += 8.0; }
        // 相邻的按钮、格子并排
        let run = v[i..].iter().take_while(|x| x.tag == e.tag).count();
        match e.tag {
            Tag::Button => {
                for (r, c) in v[i..i + run].chunks(4).enumerate() {
                    let bw = (w - 8.0 * (c.len() - 1) as f32) / c.len() as f32;
                    for k in 0..c.len() { at.push((i + r * 4 + k, R::new(x + k as f32 * (bw + 8.0), y + 3.0, bw, 28.0))); }
                    y += 34.0;
                }
                i += run;
                continue;
            }
            Tag::Cell => {
                let s = &v[i..i + run];
                let n = if e.cols > 0 { e.cols } else { run.min(6) };
                let h = cell_h(s);
                for (k, _) in s.iter().enumerate() { at.push((i + k, R::new(x + (k % n) as f32 * w / n as f32, y + (k / n) as f32 * h, w / n as f32, h))); }
                y += run.div_ceil(n) as f32 * h;
                i += run;
                continue;
            }
            _ => {}
        }
        let h = match e.tag {
            Tag::Big => 50.0,
            Tag::Text => lines(e, w) as f32 * (text_size(e) + 6.0) + 2.0,
            Tag::Row => if e.sub.is_empty() { 30.0 } else { 42.0 },
            Tag::Bar => 32.0,
            Tag::Chart => {
                let head = if e.text.is_empty() && e.right.is_empty() { 0.0 } else { 22.0 };
                let body = if e.size > 0.0 { e.size.clamp(20.0, 200.0) } else { 52.0 };
                head + body + if e.labels.is_empty() { 4.0 } else { 20.0 }
            }
            Tag::Image => 4.0 + if e.size > 0.0 { e.size.clamp(20.0, 400.0) } else { 140.0 },
            Tag::Input => 36.0,
            _ => 9.0,
        };
        at.push((i, R::new(x, y, w, h)));
        y += h;
        i += 1;
    }
    close(&mut top, &mut y, &mut cards);
    Lay { at, cards, h: (y - 8.0).max(0.0) }
}
fn text_size(e: &El) -> f32 { if e.size > 0.0 { e.size.clamp(9.0, 40.0) } else { 12.5 } }
fn cell_h(s: &[El]) -> f32 {
    let any = |f: &dyn Fn(&El) -> bool, h: f32| if s.iter().any(f) { h } else { 0.0 };
    let ring = any(&|e| e.pct().is_some(), 50.0);
    let h = ring + any(&|e| !e.text.is_empty(), 17.0) + any(&|e| e.icon != 0 || e.wx.is_some(), 26.0) + any(&|e| !e.right.is_empty(), 19.0) + any(&|e| !e.sub.is_empty(), 14.0);
    h + 10.0
}

impl App {
    pub fn open_panel(&mut self, id: &str, at: At) {
        // 倒计时先走到现在，第一帧就是对的
        self.plugins.view(id);
        self.toggle(Kind::Panel(id.into()), at);
        if self.panel_id().is_none() { return; }
        self.plugins.show(id);
        self.plug_tick();
        self.panel_tick();
    }
    pub fn panel_id(&self) -> Option<String> { match &self.pop { Some(Popup { kind: Kind::Panel(id), .. }) => Some(id.clone()), _ => None } }
    /// 内容变了或到时间了：重算变量并重绘；没有变量就不留定时器
    pub fn panel_tick(&mut self) {
        let Some(id) = self.panel_id() else { return self.untimer(T_PANEL) };
        if !self.plugins.list.iter().any(|p| p.id == id && p.on) { self.untimer(T_PANEL); return self.close_pop(); }
        match self.plugins.view(&id) { Some(ms) => self.timer(T_PANEL, ms), None => self.untimer(T_PANEL) }
        self.draw_pop();
        // 有输入框才加载输入法
        let typing = self.panel_input().is_some();
        if let Some(p) = self.pop.as_mut().filter(|p| typing && p.focus.is_none()) {
            p.focus = Some("ime".into());
            unsafe { let _ = windows::Win32::UI::Input::Ime::ImmAssociateContextEx(p.surf.hwnd, Default::default(), windows::Win32::UI::Input::Ime::IACE_DEFAULT); }
        }
        self.apps_focus();
    }
    /// 输入框回车时执行的动作
    pub fn panel_input(&self) -> Option<String> {
        let id = self.panel_id()?;
        self.plugins.list.iter().find(|p| p.id == id)?.els().iter().find(|e| e.tag == Tag::Input).map(|e| e.act.clone())
    }
    pub fn panel_act(&mut self, act: &str) {
        let Some(id) = self.panel_id() else { return };
        let sent = self.panel_input().is_some_and(|a| a == act);
        let Some(p) = &mut self.pop else { return };
        let t = if sent { std::mem::take(&mut p.query) } else { p.query.clone() };
        self.plugins.act(self.ctl, &id, act, t.trim());
        self.draw_pop();
    }

    pub fn panel(&self, g: &Gfx, p: &Popup, id: &str, hits: &mut Vec<(R, Act)>) -> (f32, f32, f32) {
        let Some(q) = self.plugins.list.iter().find(|p| p.id == id) else { return (280.0, 60.0, 0.0) };
        let v = q.els();
        let w = q.width;
        let (x0, cw) = (M + 10.0, w - 20.0);
        let (fg, fg2) = (g.fg(), g.fg2());
        if v.is_empty() {
            let (t, c) = if !q.err.is_empty() { (q.err.as_str(), rgba(0xFF9F0A, 1.0)) } else if q.waiting() { (t!("panel.loading"), fg2) } else { (t!("panel.empty"), fg2) };
            g.text(&q.name, R::new(x0 + 6.0, M + 10.0, cw - 12.0, 22.0), 14.0, true, Al::L, fg);
            let l = wrap(g, t, 12.0, cw - 12.0, 4);
            for (i, t) in l.iter().enumerate() { g.text(t, R::new(x0 + 6.0, M + 36.0 + i as f32 * 18.0, cw - 8.0, 18.0), 12.0, false, Al::L, c); }
            return (w, 48.0 + l.len() as f32 * 18.0, 0.0);
        }
        let l = lay(v, x0, cw, |e, w| wrap(g, &e.text, text_size(e), w, 12).len());
        let note = if q.err.is_empty() { 0.0 } else { 20.0 };
        let full = l.h + 20.0 + note;
        let sh = (self.screen.bottom - self.screen.top) as f32 / self.scale;
        let h = full.min((sh * 0.74).round());
        let max = full - h;
        let view = R::new(M, M + 1.0, w, h - 2.0);
        let dy = M + 10.0 - p.scroll.clamp(0.0, max);
        let shift = |r: R| R { y: r.y + dy, ..r };
        let seen = |r: R| r.y + r.h > view.y && r.y < view.y + view.h;
        let over = |r: R| view.has(p.mouse.0, p.mouse.1) && r.has(p.mouse.0, p.mouse.1);
        g.clip(Some(view));
        for r in &l.cards { let r = shift(*r); if seen(r) { g.fill(r, g.soft(12.0), g.card()); } }
        let mut typed = false;
        for (i, r) in &l.at {
            let (e, r) = (&v[*i], shift(*r));
            if !seen(r) { continue; }
            let ink = e.color.map(|c| rgba(c, 1.0)).unwrap_or(if e.dim { fg2 } else { fg });
            let tone = e.color.map(|c| rgba(c, 1.0)).unwrap_or(g.accent);
            let icon = |q: R, size: f32, c: C| match e.wx { Some((code, day)) => crate::weather::icon(g, q, &crate::weather::Now { temp: 0, code, day }, if g.lit() { rgba(0xF2F4F8, 1.0) } else { rgba(0x8E98A8, 1.0) }), None if e.icon != 0 => g.glyph(e.icon, q, size, c), _ => {} };
            let has = e.icon != 0 || e.wx.is_some();
            let mut hit = r;
            if e.live() && over(r) && matches!(e.tag, Tag::Row | Tag::Big | Tag::Bar | Tag::Image) { hit = R::new(r.x - 6.0, r.y, r.w + 12.0, r.h); g.fill(hit, 7.0, g.hover()); }
            match e.tag {
                Tag::Title => {
                    let k = if has { icon(R::new(r.x, r.y + 3.0, 18.0, 18.0), 14.0, tone); 24.0 } else { 0.0 };
                    let rw = if e.right.is_empty() { 0.0 } else { g.width(&e.right, 11.5, false).min(r.w * 0.6) + 10.0 };
                    g.text(&e.text, R::new(r.x + k, r.y, r.w - k - rw, r.h), 14.0, true, Al::L, ink);
                    if e.live() && over(r) { g.fill(R::new(r.x + r.w - rw - 2.0, r.y + 1.0, rw + 6.0, 22.0), 11.0, g.hover()); }
                    g.text(&e.right, R::new(r.x + r.w - rw, r.y, rw, r.h), 11.5, false, Al::R, fg2);
                }
                Tag::Big => {
                    let k = if has { icon(R::new(r.x, r.y + 5.0, 40.0, 40.0), 32.0, tone); 50.0 } else { 0.0 };
                    let tw = g.width(&e.text, 30.0, true) + 2.0;
                    g.text(&e.text, R::new(r.x + k, r.y, r.w - k, r.h), 30.0, true, Al::L, ink);
                    g.text(&e.sub, R::new(r.x + k + tw + 8.0, r.y + 18.0, (r.w - k - tw - 8.0).max(0.0), 22.0), 12.5, false, Al::L, fg2);
                    g.text(&e.right, R::new(r.x + r.w * 0.45, r.y + 4.0, r.w * 0.55, 18.0), 12.0, false, Al::R, fg2);
                }
                Tag::Text => {
                    let n = text_size(e);
                    for (k, t) in wrap(g, &e.text, n, r.w, 12).iter().enumerate() { g.text(t, R::new(r.x, r.y + 1.0 + k as f32 * (n + 6.0), r.w + 4.0, n + 6.0), n, e.bold, Al::L, ink); }
                }
                Tag::Row => {
                    let mut k = 0.0;
                    if let Some(on) = e.on {
                        let (cx, cy) = (r.x + 9.0, r.y + r.h / 2.0);
                        if on { g.circle(cx, cy, 8.5, tone); g.glyph(0xE73E, R::new(cx - 9.0, cy - 9.0, 18.0, 18.0), 9.5, rgba(0xFFFFFF, 1.0)); } else { g.stroke(R::new(cx - 8.0, cy - 8.0, 16.0, 16.0), 8.0, fg2, 1.3); }
                        k = 28.0;
                    }
                    if has { icon(R::new(r.x + k, r.y + r.h / 2.0 - 10.0, 20.0, 20.0), 14.0, if e.color.is_some() { ink } else { fg }); k += 28.0; }
                    let rw = if e.right.is_empty() { 0.0 } else { g.width(&e.right, 12.0, false).min(r.w * 0.6) + 8.0 };
                    let th = if e.sub.is_empty() { r.h } else { 22.0 };
                    let ty = if e.sub.is_empty() { r.y } else { r.y + 3.0 };
                    g.text(&e.text, R::new(r.x + k, ty, r.w - k - rw, th), 12.5, e.bold, Al::L, ink);
                    g.text(&e.sub, R::new(r.x + k, r.y + 22.0, r.w - k - rw, 16.0), 11.0, false, Al::L, fg2);
                    g.text(&e.right, R::new(r.x + r.w - rw, r.y, rw, r.h), 12.0, false, Al::R, fg2);
                }
                Tag::Bar => {
                    g.text(&e.text, R::new(r.x, r.y + 2.0, r.w * 0.6, 18.0), 12.0, false, Al::L, if e.dim { fg2 } else { fg });
                    let pc = e.pct().unwrap_or(0.0);
                    g.text(&if e.right.is_empty() { format!("{pc:.0}%") } else { e.right.clone() }, R::new(r.x + r.w * 0.4, r.y + 2.0, r.w * 0.6, 18.0), 11.5, false, Al::R, fg2);
                    let q = R::new(r.x, r.y + 22.0, r.w, 5.0);
                    g.fill(q, 2.5, g.track());
                    if pc > 0.0 { g.fill(R { w: (q.w * pc / 100.0).max(5.0), ..q }, 2.5, tone); }
                }
                Tag::Chart => {
                    let mut y = r.y;
                    if !(e.text.is_empty() && e.right.is_empty()) {
                        g.text(&e.text, R::new(r.x, y + 1.0, r.w * 0.6, 18.0), 12.0, false, Al::L, fg2);
                        g.text(&e.right, R::new(r.x + r.w * 0.4, y + 1.0, r.w * 0.6, 18.0), 12.0, false, Al::R, fg);
                        y += 22.0;
                    }
                    let low = if e.labels.is_empty() { 4.0 } else { 20.0 };
                    let ph = r.y + r.h - low - y;
                    let (lo, hi) = e.data.iter().fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
                    // 默认从 0 画起；有负数或写了 fit 时按最小到最大缩放
                    let base = if e.fit || lo < 0.0 { lo - (hi - lo).max(1.0) * 0.18 } else { 0.0 };
                    let span = (hi - base).max(1e-6);
                    let n = e.data.len().max(1) as f32;
                    let step = r.w / n;
                    let bw = (step * 0.62).clamp(1.0, 18.0);
                    for (k, d) in e.data.iter().enumerate() {
                        let bh = (ph * (d - base) / span).max(2.0);
                        let cx = r.x + (k as f32 + 0.5) * step;
                        let q = R::new(cx - bw / 2.0, y + ph - bh, bw, bh);
                        g.fill(q, (bw / 2.0).min(4.0).min(bh / 2.0), tone);
                    }
                    let ln = e.labels.len().max(1) as f32;
                    for (k, t) in e.labels.iter().enumerate() { g.text(t, R::new(r.x + k as f32 * r.w / ln - 6.0, y + ph + 2.0, r.w / ln + 12.0, 15.0), 10.0, false, Al::C, fg2); }
                }
                Tag::Button => {
                    let main = e.on == Some(true);
                    g.fill(r, 14.0, if main { tone } else { g.track() });
                    if over(r) { g.fill(r, 14.0, g.hover()); }
                    let c = if main { rgba(0xFFFFFF, 1.0) } else { ink };
                    let tw = g.width(&e.text, 12.0, false).min(r.w - 12.0);
                    let k = if has { 20.0 } else { 0.0 };
                    let x = r.x + (r.w - tw - if e.text.is_empty() { k - 4.0 } else { k }) / 2.0;
                    icon(R::new(x, r.y + 6.0, 16.0, 16.0), 12.0, c);
                    g.text(&e.text, R::new(x + k, r.y, tw + 3.0, r.h), 12.0, false, Al::L, c);
                }
                Tag::Cell => {
                    let on = e.on == Some(true);
                    let q = R::new(r.x + 2.0, r.y + 1.0, r.w - 4.0, r.h - 2.0);
                    if on { g.fill(q, 9.0, tone); } else if e.live() && over(r) { g.fill(q, 9.0, g.hover()); }
                    let (c, c2) = if on { (rgba(0xFFFFFF, 1.0), rgba(0xFFFFFF, 0.82)) } else { (ink, fg2) };
                    let mut y = r.y + 5.0;
                    let mut put = |t: &str, h: f32, n: f32, b: bool, c: C| { if !t.is_empty() { g.text(t, R::new(r.x, y, r.w, h), n, b, Al::C, c); y += h; } };
                    if let Some(v) = e.pct() {
                        g.ring(r.x + r.w / 2.0, r.y + 28.0, 20.0, 5.0, 1.0, g.track());
                        if v > 0.0 { g.ring(r.x + r.w / 2.0, r.y + 28.0, 20.0, 5.0, v / 100.0, tone); }
                        g.text(&format!("{v:.0}"), R::new(r.x, r.y + 18.0, r.w, 20.0), 12.5, true, Al::C, fg);
                        put(" ", 50.0, 10.0, false, c);
                    }
                    put(&e.text, 17.0, 12.0, e.bold, c);
                    if has { let q = R::new(r.x + r.w / 2.0 - 11.0, y + 2.0, 22.0, 22.0); icon(q, 17.0, c); y += 26.0; }
                    let mut put = |t: &str, h: f32, n: f32, b: bool, c: C| { if !t.is_empty() { g.text(t, R::new(r.x, y, r.w, h), n, b, Al::C, c); y += h; } };
                    put(&e.right, 19.0, 13.0, true, c);
                    put(&e.sub, 14.0, 10.0, false, c2);
                }
                Tag::Image => {
                    let q = R { h: r.h - 4.0, ..r };
                    let f = Some(&e.text).filter(|t| name_ok(t)).and_then(|t| [crate::plugin::data_dir(id), q_dir(self, id)].into_iter().map(|d| d.join(t)).find(|f| f.is_file()));
                    match f.and_then(|f| self.icons.pic(&f.to_string_lossy(), (r.w * self.scale) as i32)) { Some(b) => g.image_wide(&b, q, 8.0), None => g.fill(q, 8.0, g.track()) }
                }
                Tag::Input if !typed => {
                    typed = true;
                    let q = R::new(r.x, r.y + 3.0, r.w, 30.0);
                    g.fill(q, 9.0, g.track());
                    let tw = g.width(&p.query, 12.5, false);
                    let room = q.w - 24.0;
                    // 太长时显示末尾
                    let mut t = &p.query[..];
                    if tw > room { for (k, _) in p.query.char_indices() { t = &p.query[k..]; if g.width(t, 12.5, false) <= room { break; } } }
                    if t.is_empty() { g.text(&e.text, R::new(q.x + 15.0, q.y, room, q.h), 12.5, false, Al::L, fg2); }
                    g.text(t, R::new(q.x + 10.0, q.y, room + 6.0, q.h), 12.5, false, Al::L, fg);
                    let cx = q.x + 10.0 + if t.is_empty() { 0.0 } else { tw.min(room) + 1.0 };
                    g.fill(R::new(cx, q.y + 7.0, 1.5, 16.0), 0.0, g.accent);
                    self.caret.set((cx, q.y + 6.0));
                }
                Tag::Line => g.fill(R::new(r.x, r.y + 4.0, r.w, 1.0), 0.0, g.line()),
                Tag::Input | Tag::Gap => {}
            }
            if let Some(a) = e.click().filter(|_| e.tag != Tag::Input) {
                let (a0, a1) = (hit.y.max(view.y), (hit.y + hit.h).min(view.y + view.h));
                hits.push((R { y: a0, h: a1 - a0, ..hit }, a));
            }
        }
        if note > 0.0 { g.text(&q.err, R::new(x0 + 4.0, dy + l.h + 6.0, cw - 8.0, 18.0), 11.0, false, Al::L, rgba(0xFF9F0A, 1.0)); }
        g.clip(None);
        // 动作执行中：顶边一条细线
        if q.waiting() { g.fill(R::new(M + w / 2.0 - 18.0, M + 4.0, 36.0, 2.5), 1.2, g.accent); }
        if max > 0.0 { let k = h * h / full; g.fill(R::new(M + w - 5.0, M + 6.0 + (h - 12.0 - k) * p.scroll / max, 3.0, k), 1.5, g.hover()); }
        (w, h, max)
    }
}
fn q_dir(a: &App, id: &str) -> std::path::PathBuf { a.plugins.list.iter().find(|p| p.id == id).map(|p| p.dir.clone()).unwrap_or_default() }

/// 按宽度折行，最多 max 行，放不下时末尾加省略号
pub fn wrap(g: &Gfx, s: &str, size: f32, w: f32, max: usize) -> Vec<String> { fold(s, w, max, |t| g.width(t, size, false)) }
fn fold(s: &str, w: f32, max: usize, width: impl Fn(&str) -> f32) -> Vec<String> {
    // 英文单词、数字、网址这类连着写的字；中日韩文字可以在任意处断开
    let word = |c: char| !c.is_whitespace() && (c as u32) < 0x2E80;
    let mut v = vec![String::new()];
    for c in s.trim_end().chars() {
        let n = v.len();
        let l = v.last_mut().unwrap();
        if n > 1 && l.is_empty() && c.is_whitespace() { continue; }
        l.push(c);
        if width(l) <= w { continue; }
        l.pop();
        if n == max { l.pop(); l.truncate(l.trim_end().len()); l.push('…'); break; }
        if c.is_whitespace() { v.push(String::new()); continue; }
        // 单词没写完、标点不放在行首：把前面连着的一起带到下一行；整行就是一个长单词时只能从中间断
        let mark = "，。、；：！？）」』”’…》,.;:!?)".contains(c);
        let mut k = if word(c) || mark { l.len() - l.trim_end_matches(word).len() } else { 0 };
        if k == l.len() { k = 0; }
        if k == 0 && mark && l.chars().count() > 1 { k = l.chars().last().map_or(0, char::len_utf8); }
        let mut next = l.split_off(l.len() - k);
        l.truncate(l.trim_end().len());
        next.push(c);
        v.push(next);
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn folding() {
        let f = |s: &str, w: usize, max| fold(s, w as f32, max, |t| t.chars().count() as f32);
        assert_eq!(f("it is just text", 8, 9), ["it is", "just", "text"]);
        assert_eq!(f("one two ", 3, 9), ["one", "two"]);
        assert_eq!(f("打开 just 看看", 5, 9), ["打开", "just", "看看"]);
        assert_eq!(f("一二abc，三", 5, 9), ["一二", "abc，三"]);
        // 中文照旧随处断开，标点不在行首
        assert_eq!(f("一二三四，五", 4, 9), ["一二三", "四，五"]);
        // 比一行还长的单词从中间断，一个字都放不下也不会死循环
        assert_eq!(f("abcdefgh", 3, 9), ["abc", "def", "gh"]);
        assert_eq!(f("一二", 0, 9), ["", "一", "二"]);
        assert_eq!(f("one two three", 5, 2), ["one", "two…"]);
        assert_eq!(f("", 5, 2), [""]);
    }
    #[test]
    fn elements() {
        let e = el("row 买菜 | right=\"明天\" check=1 act=toggle:3 color=#FF0000").unwrap();
        assert_eq!((e.tag, e.text.as_str(), e.right.as_str(), e.on, e.act.as_str(), e.color), (Tag::Row, "买菜", "明天", Some(true), "toggle:3", Some(0xFF0000)));
        assert_eq!(el("row x | check=0").unwrap().on, Some(false));
        // 外部文字里的竖线不会变成选项
        let e = el("row 坏 | open=calc.exe | act=a").unwrap();
        assert_eq!((e.text.as_str(), e.open.as_str(), e.act.as_str()), ("坏 | open=calc.exe", "", "a"));
        assert_eq!(el("text a | b").unwrap().text, "a | b");
        let e = el("cell 周一 | icon=w63n").unwrap();
        assert_eq!((e.wx, e.icon), (Some((63, false)), 0));
        assert_eq!(el("chart | data=1,x,-2,NaN,3.5").unwrap().data, vec![1.0, -2.0, 3.5]);
        assert!(el("slider 以后才有").is_none() && el("").is_none());
        assert_eq!(parse("text a\n".repeat(500).lines()).len(), MAX);
    }
    #[test]
    fn images() { assert!(name_ok("a.png") && !name_ok("..\\a.png") && !name_ok("\\\\host\\a.png") && !name_ok("C:a.png") && !name_ok("a.exe")); }
    #[test]
    fn layout() {
        let v = parse("title 标题\nbutton a\nbutton b\ngap\ncell 1 | cols=7\ncell 2\ncell 3\ncell 4\ncell 5\ncell 6\ncell 7\ncell 8\ngap\ngap".lines());
        let l = lay(&v, 10.0, 300.0, |_, _| 1);
        assert_eq!((l.at.len(), l.cards.len()), (11, 2));
        // 按钮并排，第 8 个格子换行，都在卡片内
        assert!(l.at[1].1.y == l.at[2].1.y && l.at[10].1.y > l.at[9].1.y && l.at[10].1.x == l.at[3].1.x);
        assert!(l.at[3..].iter().all(|a| { let c = l.cards[1]; a.1.y >= c.y && a.1.y + a.1.h <= c.y + c.h && a.1.x >= c.x && a.1.x + a.1.w <= c.x + c.w + 0.01 }));
        assert_eq!(lay(&[], 0.0, 100.0, |_, _| 1).h, 0.0);
    }
}
