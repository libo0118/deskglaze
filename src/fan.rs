//! 从 Dock 上展开：分组里的应用、固定的文件夹里的文件。
//! 不多时像扇子一样沿弧线排开，多了或 Dock 在两侧时排成格子。
use crate::app::*;
use crate::dock::{flat, Item, K};
use crate::gfx::*;
use crate::popup::*;
use crate::SURF_CLASS;
use std::time::Instant;

/// 扇形最多几个
const FAN: usize = 9;
/// 格子最多列出几个文件
const MOST: usize = 24;
const IC: f32 = 48.0;
const STEP: f32 = 58.0;
/// 展开用多久（毫秒）
const OPEN: f32 = 240.0;

#[derive(Clone, Debug)]
pub struct Leaf { name: String, /** 图标缓存键、来源、窗口 */ key: String, from: String, win: isize, act: Act, busy: bool }
#[derive(Clone, Debug)]
pub struct Fan { leaves: Vec<Leaf>, grid: bool, born: Option<Instant> }

/// 按住了展开的分组里的一个。拖开一点才算拖，图标浮在鼠标上，拖进 Dock 才落进去
pub struct Pull { pub key: String, from: (f32, f32), pub on: bool, ghost: Option<Surface> }
impl Pull { pub fn new(key: String, from: (f32, f32)) -> Pull { Pull { key, from, on: false, ghost: None } } }
/// 浮着的图标的窗口多大
const FLOAT: f32 = 64.0;

/// 沿弧线第 i 个（从下往上数）往右偏多少
fn lean(i: usize) -> f32 { (i * i) as f32 * 1.5 }
fn ease(t: f32) -> f32 { 1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3) }
/// 格子的列数：尽量方正，最多六列
fn cols(n: usize) -> usize { ((n as f32).sqrt().ceil() as usize).clamp(1, 6) }

/// 文件夹里的内容：文件夹在前、新的在前；末尾是打开文件夹本身
fn files(dir: &str, name: &str, room: usize) -> Vec<Leaf> {
    let (v, n) = crate::dock::listing(dir);
    let few = v.len().min(room);
    let leaf = |name: String, p: String| Leaf { name, key: format!("fan:{p}"), from: p.clone(), win: 0, act: Act::Launch(p, String::new()), busy: false };
    let mut o: Vec<Leaf> = v.into_iter().take(few).map(|(_, name, p)| leaf(name, p)).collect();
    o.push(leaf(if n > few { t!("dock.folder.more", n - few) } else if n == 0 { format!("{name} · {}", t!("dock.folder.empty")) } else { t!("dock.folder.open").into() }, dir.into()));
    o
}

impl App {
    pub fn open_fan(&mut self, it: &Item, at: At) {
        let side = !matches!(at, At::Above(..));
        let leaves: Vec<Leaf> = if it.k == K::Group {
            it.kids.iter().map(|k| Leaf { name: k.name.clone(), key: k.icon_key().into_owned(), from: if k.icon.is_empty() { k.target.clone() } else { k.icon.clone() }, win: k.wins.first().copied().unwrap_or(0), act: Act::Kid(k.key.clone()), busy: !k.wins.is_empty() || k.tray }).collect()
        } else { files(&it.target, &it.name, MOST) };
        let grid = side || leaves.len() > FAN;
        let live = self.fx_ok();
        self.toggle(Kind::Fan(Fan { leaves, grid, born: live.then(Instant::now) }), at);
        self.home(|a| a.fanning = live);
    }
    /// 展开的动画走一帧；返回还要不要继续
    pub fn fan_tick(&mut self) -> bool {
        let Some(Popup { kind: Kind::Fan(f), .. }) = &mut self.pop else { return false };
        let on = f.born.is_some_and(|b| b.elapsed().as_secs_f32() * 1000.0 < OPEN);
        if !on { f.born = None; }
        self.draw_pop();
        let Some((h, x, y)) = self.pop.as_ref().filter(|p| p.pull.as_ref().is_some_and(|q| q.on)).map(|p| (p.surf.hwnd.0 as isize, p.surf.x, p.surf.y)) else { return on };
        // 系统漏给了松手的消息也放得下
        if crate::dock::live_cursor() && !crate::dock::button_down() {
            let c = crate::dock::cursor_pt();
            self.on_up(h, 0, c.0 - x, c.1 - y);
            return false;
        }
        true
    }
    /// 拖着一个，鼠标到了面板里的 (x, y)
    pub fn pull_move(&mut self, x: i32, y: i32) {
        let Some(p) = self.pop.as_mut() else { return };
        let (m, sx, sy) = (p.surf.to_logical(x, y), p.surf.x + x, p.surf.y + y);
        let Some(mut q) = p.pull.take() else { return };
        if !q.on {
            if (m.0 - q.from.0).hypot(m.1 - q.from.1) < 8.0 { p.pull = Some(q); return; }
            q.on = true;
            self.fanning = true;
        }
        let d = self.dock.pt(sx - self.dock.surf.x, sy - self.dock.surf.y);
        if self.dock.plate.inset(-10.0).has(d.0, d.1) { return self.fan_pull(&q.key); }
        let s = self.scale;
        let half = (FLOAT / 2.0 * s).round() as i32;
        let (gx, gy) = (sx - half, sy - half);
        if let Some(g) = q.ghost.as_mut().filter(|g| g.shown.get()) { g.shift(gx, gy); } else if let Ok(mut g) = Surface::bare(SURF_CLASS, false, s) {
            g.pass();
            g.place(gx, gy, half * 2, half * 2);
            let r = R::new((FLOAT - IC) / 2.0, (FLOAT - IC) / 2.0, IC, IC).inset(-2.0);
            let it = flat(&self.dock.items).find(|i| i.key == q.key);
            let px = ((IC * 1.15 * self.max_scale()).ceil() as i32).max(64);
            let pic = it.and_then(|i| self.icons.get(&i.icon_key(), if i.icon.is_empty() { &i.target } else { &i.icon }, i.wins.first().copied().unwrap_or(0), px));
            g.draw(&self.g, |g| match &pic { Some(b) => g.image(b, r, 0.92), None => g.fill(r.inset(4.0), r.w * 0.22, rgba(0x8E8E93, 0.8)) });
            g.raise();
            q.ghost = Some(g);
        }
        if let Some(p) = self.pop.as_mut() { p.pull = Some(q); }
    }
    /// 没拖到 Dock 上就松手：放回展开的面板里算没拖过，放到别处就移出分组
    pub fn pull_drop(&mut self, key: &str, x: i32, y: i32) {
        let Some(p) = &self.pop else { return };
        let m = p.surf.to_logical(x, y);
        let (w, h) = (p.surf.w as f32 / p.surf.scale, p.surf.h as f32 / p.surf.scale);
        if R::new(0.0, 0.0, w, h).inset(M * 0.5).has(m.0, m.1) { return self.draw_pop(); }
        self.close_pop();
        self.ungroup(key);
    }
    /// 不画底板：扇形是一个个分开的
    pub fn fan_loose(k: &Kind) -> bool { matches!(k, Kind::Fan(f) if !f.grid) }
    pub fn fan(&self, g: &Gfx, p: &Popup, f: &Fan, hits: &mut Vec<(R, Act)>) -> (f32, f32, f32) {
        let (mx, my) = p.mouse;
        let n = f.leaves.len();
        let t = ease(f.born.map_or(1.0, |b| b.elapsed().as_secs_f32() * 1000.0 / OPEN));
        let px = ((IC * 1.15 * self.max_scale()).ceil() as i32).max(64);
        let pic = |l: &Leaf, r: R| match (!g.dry.get()).then(|| self.icons.get(&l.key, &l.from, l.win, px)).flatten() {
            Some(b) => g.image(&b, r, if p.pull.as_ref().is_some_and(|q| q.on && matches!(&l.act, Act::Kid(k) if *k == q.key)) { 0.25 } else { t.max(0.2) }),
            None => g.fill(r.inset(4.0), r.w * 0.22, rgba(0x8E8E93, 0.6 * t)),
        };
        // 拿走的那个原处只留一点影子
        let lifted = |l: &Leaf| p.pull.as_ref().is_some_and(|q| q.on && matches!(&l.act, Act::Kid(k) if *k == q.key));
        let hot = |r: R| if r.has(mx, my) { r.inset(-r.w * 0.06) } else { r };
        if f.grid {
            let (c, cw, ch, pad) = (cols(n), 88.0, 90.0, 12.0);
            for (i, l) in f.leaves.iter().enumerate() {
                let r = R::new(M + pad + (i % c) as f32 * cw, M + pad + (i / c) as f32 * ch, cw, ch);
                if r.has(mx, my) { g.fill(r.inset(2.0), g.soft(10.0), g.hover()); }
                pic(l, R::new(r.x + (cw - IC) / 2.0, r.y + 8.0, IC, IC));
                g.text(&l.name, R::new(r.x + 5.0, r.y + 60.0, cw - 10.0, 18.0), 11.5, false, Al::C, g.fg());
                if l.busy { g.circle(r.x + cw / 2.0, r.y + ch - 7.0, 1.8, g.fg2()); }
                hits.push((r, l.act.clone()));
            }
            return (c as f32 * cw + 2.0 * pad, n.div_ceil(c) as f32 * ch + 2.0 * pad, 0.0);
        }
        // 名字在图标左边；整个面板以最下面那个图标为中心，正好在 Dock 图标上方
        let wide = f.leaves.iter().map(|l| g.width(&l.name, 12.5, false)).fold(40.0f32, f32::max).min(200.0) + 20.0;
        let half = (IC / 2.0 + 10.0 + wide).max(IC / 2.0 + lean(n.saturating_sub(1)) + 6.0);
        let (w, h) = (half * 2.0, n as f32 * STEP + 6.0);
        for (i, l) in f.leaves.iter().enumerate() {
            let r = R::new(M + half - IC / 2.0 + lean(i) * t, M + h - 6.0 - IC - i as f32 * STEP * t, IC, IC);
            let tw = g.width(&l.name, 12.5, false).min(200.0);
            let b = R::new(r.x - 10.0 - tw - 20.0, r.y + (IC - 25.0) / 2.0, tw + 20.0, 25.0);
            // 名字和图标之间也算，移过去不会断
            let all = R::new(b.x, r.y - 3.0, r.x + r.w - b.x, STEP - 4.0);
            let on = all.has(mx, my) && !lifted(l);
            let mut c = if on { g.accent } else if g.dark { rgba(0x323235, 0.96) } else { rgba(0xFAFAFC, 0.96) };
            c.a *= t;
            g.fill(b, g.soft(8.0).min(12.5), c);
            let mut c = if on { rgba(0xFFFFFF, 1.0) } else { g.fg() };
            c.a *= t;
            g.text(&l.name, R::new(b.x + 10.0, b.y, tw + 1.0, b.h), 12.5, false, Al::L, c);
            pic(l, if on { hot(R { x: r.x, ..r }).inset(-1.5) } else { r });
            if l.busy { g.circle(r.x + r.w + 5.0, r.y + r.h / 2.0, 2.0, g.fg2()); }
            hits.push((all, l.act.clone()));
        }
        (w, h, 0.0)
    }
    /// 展开的应用上点右键
    pub fn kid_menu(&mut self, key: &str, x: i32, y: i32) {
        let Some(it) = flat(&self.dock.items).find(|i| i.key == key).cloned() else { return };
        let m = self.item_menu(&it);
        self.open_sub(m, x, y);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shapes() {
        assert_eq!([1, 2, 4, 5, 9, 10, 25, 36, 60].map(cols), [1, 2, 2, 3, 3, 4, 5, 6, 6]);
        assert!(lean(0) == 0.0 && (1..FAN).all(|i| lean(i) > lean(i - 1)));
        assert!(ease(0.0) == 0.0 && ease(1.0) == 1.0 && ease(2.0) == 1.0);
    }
    #[test]
    fn lists_folder() {
        let d = std::env::temp_dir().join(format!("deskglaze-fan-{}", std::process::id()));
        std::fs::create_dir_all(d.join("子文件夹")).unwrap();
        for i in 0..5 { std::fs::write(d.join(format!("{i}.txt")), "x").unwrap(); }
        let v = files(&d.to_string_lossy(), "夹", 4);
        // 文件夹在前；放不下的归到最后一项，点它打开文件夹
        assert!(v.len() == 5 && v[0].name == "子文件夹" && matches!(&v[4].act, Act::Launch(p, _) if *p == d.to_string_lossy()));
        let _ = std::fs::remove_dir_all(&d);
    }
}
