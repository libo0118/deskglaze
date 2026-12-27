//! 设置窗口的过渡：开关、选中项滑到新位置，换页淡入，滚轮平滑。
//! 界面每次都整页重画，画的时候来问「现在该在哪」；都停稳后不再逐帧重画。
//! 拖动排序（Carry）也用它：旁边的滑过去让位，松手后滑进空位。
use crate::gfx::R;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::Instant;

/// 一次过渡的秒数
const SLIDE: f32 = 0.20;
const PAGE: f32 = 0.16;
const FLASH: f32 = 1.6;

struct Go { from: f32, to: f32, at: Instant, live: bool, /** 走完要几秒 */ len: f32 }
#[derive(Default)]
pub struct Glide {
    v: RefCell<HashMap<String, Go>>,
    /// 当前页，换页的时刻
    page: RefCell<String>,
    turn: Cell<Option<Instant>>,
    /// 滚动的目的地
    pub wheel: Cell<Option<f32>>,
    beat: Cell<Option<Instant>>,
    /// 从搜索结果跳过来的那一项，亮一会儿再暗下去
    flash: Cell<Option<(R, Instant)>>,
    /// 这一帧里还在动的地方，下一帧只重画这些
    spot: Cell<Option<R>>,
    /// 正要画的这一帧只画哪里
    pub part: Cell<Option<R>>,
}

fn ease(k: f32) -> f32 { 1.0 - (1.0 - k.clamp(0.0, 1.0)).powi(3) }
fn speed() -> f32 { crate::fx::SPEED.load(std::sync::atomic::Ordering::Relaxed).clamp(50, 200) as f32 / 100.0 }

impl Glide {
    /// 名为 key 的东西该在 to，现在画在哪。头一次见到直接就位
    pub fn at(&self, key: &str, to: f32) -> f32 { self.at_time(key, to, SLIDE, Instant::now()) }
    fn at_time(&self, key: &str, to: f32, len: f32, now: Instant) -> f32 {
        let mut m = self.v.borrow_mut();
        let Some(g) = m.get_mut(key) else { m.insert(key.into(), Go { from: to, to, at: now, live: false, len }); return to };
        let here = |g: &Go| if g.live { g.from + (g.to - g.from) * ease((now - g.at).as_secs_f32() * speed() / g.len) } else { g.to };
        // 途中又改了主意：从现在的位置接着走
        if g.to != to { *g = Go { from: here(g), to, at: now, live: true, len }; }
        if g.live && (now - g.at).as_secs_f32() * speed() >= g.len { g.live = false; }
        here(g)
    }
    /// 忘掉名字以 key 开头的，下次直接就位
    pub fn forget(&self, key: &str) { self.v.borrow_mut().retain(|k, _| !k.starts_with(key)); }
    /// 直接放到 x，之后从这里出发
    fn put(&self, key: &str, x: f32) { self.v.borrow_mut().insert(key.into(), Go { from: x, to: x, at: Instant::now(), live: false, len: SLIDE }); }
    /// 同 at，并记下它占的地方
    pub fn at_in(&self, key: &str, to: f32, r: R) -> f32 { self.slow_in(key, to, SLIDE, r) }
    /// 同上，走 len 秒
    pub fn slow_in(&self, key: &str, to: f32, len: f32, r: R) -> f32 {
        let x = self.at_time(key, to, len, Instant::now());
        if self.v.borrow().get(key).is_some_and(|g| g.live) { self.mark(r); }
        x
    }
    pub fn mark(&self, r: R) {
        self.spot.set(Some(match self.spot.get() {
            Some(o) => { let (x, y) = (o.x.min(r.x), o.y.min(r.y)); R::new(x, y, (o.x + o.w).max(r.x + r.w) - x, (o.y + o.h).max(r.y + r.h) - y) }
            None => r,
        }));
    }
    /// 都停稳了，不再只重画那一块
    pub fn unmark(&self) { self.spot.set(None); }
    /// 开始新的一帧，取走上一帧记下的地方；没有记下就整个重画
    pub fn frame(&self) { self.part.set(self.spot.take()); }
    /// 告知正在画哪一页；换了页就忘掉旧页上的位置，开始淡入。返回淡入进度
    pub fn page(&self, id: &str) -> f32 {
        let mut p = self.page.borrow_mut();
        if *p != id {
            self.v.borrow_mut().retain(|k, _| k.starts_with('#'));
            self.wheel.set(None);
            // 刚打开窗口时不淡入
            self.turn.set(if p.is_empty() { None } else { Some(Instant::now()) });
            *p = id.into();
        }
        let Some(t) = self.turn.get() else { return 1.0 };
        let k = t.elapsed().as_secs_f32() * speed() / PAGE;
        if k >= 1.0 { self.turn.set(None); }
        // 整页原地淡入，不挪位置；点下去的那一帧就看得见新内容，不从全透明开始
        0.35 + 0.65 * ease(k)
    }
    /// 换页的过渡还在进行
    pub fn turning(&self) -> bool { self.turn.get().is_some() }
    pub fn light(&self, r: R) { self.flash.set(Some((r, Instant::now()))); }
    /// 页面里这个位置的条目要不要打底光：(高度, 亮度)。多留一小会儿，确保最后一帧擦干净
    pub fn glow(&self, x: f32, y: f32) -> Option<(f32, f32)> {
        let (r, t) = self.flash.get()?;
        let k = t.elapsed().as_secs_f32() / FLASH;
        if k > 1.2 { self.flash.set(None); return None; }
        ((r.x - x).abs() < 0.6 && (r.y - y).abs() < 0.6).then(|| (r.h, 1.0 - k.min(1.0).powi(3)))
    }
    /// 还要不要逐帧重画。滚出去、没再画到的不会一直拖着
    pub fn moving(&self) -> bool {
        self.wheel.get().is_some() || self.flash.get().is_some_and(|f| f.1.elapsed().as_secs_f32() < FLASH * 1.3) || self.turn.get().is_some_and(|t| t.elapsed().as_secs_f32() < 0.6) || self.v.borrow().values().any(|g| g.live && g.at.elapsed().as_secs_f32() < 0.6)
    }
    /// 往目的地滚一帧，返回新的位置
    pub fn roll(&self, now: f32, max: f32) -> f32 {
        let Some(to) = self.wheel.get().map(|t| t.clamp(0.0, max)) else { self.beat.set(None); return now };
        let dt = self.beat.replace(Some(Instant::now())).map_or(0.008, |t| t.elapsed().as_secs_f32().min(0.05));
        let x = now + (to - now) * (1.0 - (-dt / 0.055).exp());
        if (to - x).abs() < 0.4 { self.wheel.set(None); self.beat.set(None); return to; }
        x
    }
}

/// 一排图标依次跳一下：整个过程走到 k（0..1）时，第 i 个跳起来多高（0..1），两头都是 0
pub fn hop(k: f32, i: usize) -> f32 { ((k * 1.7 - i as f32 * 0.12).clamp(0.0, 1.0) * std::f32::consts::PI).sin().max(0.0) }

/// 拖过头时越拉越紧，最多露出 14 像素
pub fn rubber(x: f32, lo: f32, hi: f32) -> f32 {
    let c = x.clamp(lo, hi.max(lo));
    c + (x - c) * 14.0 / ((x - c).abs() + 14.0)
}

/// 拖动排序的过渡，顶栏、Dock、设置列表共用：拿着的一直跟着鼠标，旁边的滑过去让位，松手后它自己滑进空位。
/// 拖动开始时建，都停稳后丢掉：平时位置变了（数字变宽、开了新窗口）照旧直接就位
pub struct Carry {
    /// 拿着的是谁
    pub key: String,
    mouse: (f32, f32),
    /// 抓着它的哪一点，占宽高的几成：Dock 的图标拿起来会缩小，抓着的还是那一点
    grab: Cell<Option<(f32, f32)>>,
    held: bool,
    /// 拿着时画在哪里，松手后从这里出发
    last: Cell<Option<(f32, f32)>>,
    dirty: Cell<bool>,
    /// 设置列表里：(这一组的上边, 它自己的位置)
    line: Cell<Option<(f32, R)>>,
    go: Glide,
}
impl Carry {
    pub fn new(key: &str, mouse: (f32, f32)) -> Carry {
        let c = Carry { key: key.into(), mouse, grab: Default::default(), held: true, last: Default::default(), dirty: Cell::new(true), line: Default::default(), go: Default::default() };
        c.go.at("#lift", 0.0);
        c
    }
    /// 鼠标动了，等下一帧再画：一帧里动几次也只画一次
    pub fn nudge(&mut self, mouse: (f32, f32)) { self.mouse = mouse; self.dirty.set(true); }
    pub fn release(&mut self) { self.held = false; self.dirty.set(true); }
    /// 从别处拿来的：抓着正中间，不按它原来的位置算
    pub fn center(self) -> Carry { self.grab.set(Some((0.5, 0.5))); self }
    /// 照鼠标的位置，它的左上角该在哪；q 是它自己的位置
    pub fn want(&self, q: R) -> (f32, f32) {
        let g = self.grab.get().unwrap_or(((self.mouse.0 - q.x) / q.w, (self.mouse.1 - q.y) / q.h));
        self.grab.set(Some(g));
        (self.mouse.0 - g.0 * q.w, self.mouse.1 - g.1 * q.h)
    }
    /// 拿着的画在哪：拿着时就在 want，松手后从那里滑进自己的位置 slot
    pub fn xy(&self, want: (f32, f32), slot: (f32, f32)) -> (f32, f32) {
        if self.held { self.last.set(Some(want)); return want; }
        // 记的是还差多少：Dock 放大时位置本身也在动
        if let Some((x, y)) = self.last.take() { self.go.put("#x", x - slot.0); self.go.put("#y", y - slot.1); }
        (slot.0 + self.go.at("#x", 0.0), slot.1 + self.go.at("#y", 0.0))
    }
    /// 竖排的列表：这一组从 top 开始，它自己的位置是 q
    pub fn see(&self, top: f32, q: R) { self.line.set(Some((top, q))); }
    /// see 记下的位置
    pub fn seat(&self) -> Option<(f32, R)> { self.line.get() }
    pub fn held(&self) -> bool { self.held }
    /// 照鼠标的位置，它该排第几行；还没画过时不知道
    pub fn nth(&self) -> Option<usize> { let (top, q) = self.line.get()?; Some(((self.want(q).1 - top) / q.h).round().max(0.0) as usize) }
    /// 名为 key 的该在 to，现在画的地方离那里多远
    pub fn off(&self, key: &str, to: f32) -> f32 { self.go.at(key, to) - to }
    /// 拿起来的程度，0..1
    pub fn lift(&self) -> f32 { self.go.at("#lift", self.held as u8 as f32) }
    pub fn moving(&self) -> bool { self.dirty.get() || self.go.moving() }
    /// 画完了一帧。返回是否都停稳了，可以丢掉
    pub fn drawn(&self) -> bool { self.dirty.set(false); !self.held && !self.go.moving() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[test]
    fn slides_and_rests() {
        let (g, t) = (Glide::default(), Instant::now());
        let at = |to: f32, ms: u64| g.at_time("a", to, SLIDE, t + Duration::from_millis(ms));
        assert_eq!(at(0.0, 0), 0.0);
        assert!(!g.moving());
        assert_eq!(at(1.0, 10), 0.0);
        assert!(g.moving());
        let mid = at(1.0, 60);
        assert!(mid > 0.3 && mid < 0.95);
        // 中途反悔，从原地折回，不跳
        assert!((at(0.0, 60) - mid).abs() < 0.001);
        assert!(at(0.0, 120) < mid);
        assert_eq!(at(0.0, 900), 0.0);
        assert!(!g.moving());
    }
    #[test]
    fn hops_in_turn() {
        for i in 0..6 { assert!(hop(0.0, i) < 0.001 && hop(1.0, i) < 0.001, "{i}"); }
        assert!(hop(0.2, 0) > hop(0.2, 1) && hop(0.2, 1) > hop(0.2, 3));
        assert!((hop(0.5 / 1.7, 0) - 1.0).abs() < 0.001);
    }
    #[test]
    fn forgets() {
        let g = Glide::default();
        for k in ["#3左", "#3宽", "#tab3"] { g.at(k, 5.0); }
        g.forget("#3");
        assert_eq!((g.at("#3左", 0.0), g.at("#3宽", 1.0), g.at("#tab3", 0.0)), (0.0, 1.0, 5.0));
    }
    #[test]
    fn carries_and_settles() {
        // 不真的等，把记下的时刻往前拨，结果与机器快慢无关
        let nap = |c: &Carry, ms| for g in c.go.v.borrow_mut().values_mut() { g.at -= Duration::from_millis(ms); };
        let q = R::new(100.0, 0.0, 50.0, 30.0);
        let mut c = Carry::new("a", (110.0, 6.0));
        // 从抓着的那一点跟起，不跳；缩小了抓的还是那一点
        assert_eq!((c.want(q), c.off("b", 150.0), c.lift()), ((100.0, 0.0), 0.0, 0.0));
        c.nudge((170.0, 6.0));
        assert_eq!((c.want(q), c.want(R { w: 25.0, ..q })), ((160.0, 0.0), (165.0, 0.0)));
        // 拿着的一步不落地跟着；b 让位时从原地出发
        assert_eq!((c.xy((160.0, 0.0), (150.0, 0.0)), c.off("b", 100.0)), ((160.0, 0.0), 50.0));
        nap(&c, 60);
        let mid = c.off("b", 100.0);
        assert!(mid > 1.0 && mid < 45.0 && c.lift() > 0.2, "{mid}");
        // 半路又改了主意，从眼下的地方折回
        assert!((c.off("b", 150.0) - (mid - 50.0)).abs() < 8.0);
        nap(&c, 230);
        assert_eq!((c.off("b", 150.0), c.lift()), (0.0, 1.0));
        // 拿着不动时不必逐帧画，也还不能丢
        assert!(!c.drawn() && !c.moving());
        c.release();
        assert!(c.moving());
        assert_eq!((c.xy((160.0, 0.0), (150.0, 0.0)), c.lift()), ((160.0, 0.0), 1.0));
        assert!(!c.drawn() && c.moving());
        nap(&c, 60);
        // 途中位置本身挪了，跟着一起挪
        let (x, _) = c.xy((0.0, 0.0), (350.0, 0.0));
        assert!(x > 350.0 && x < 359.0, "{x}");
        nap(&c, 230);
        assert_eq!((c.xy((0.0, 0.0), (350.0, 0.0)), c.lift()), ((350.0, 0.0), 0.0));
        assert!(c.drawn() && !c.moving());
    }
    #[test]
    fn carries_in_a_list() {
        // 一组从 200 开始、每行 50：抓着第 1 行的中间，过了半行才换
        let mut c = Carry::new("a", (10.0, 225.0));
        assert_eq!(c.nth(), None);
        let q = R::new(0.0, 200.0, 100.0, 50.0);
        c.see(200.0, q);
        let mut at = |y: f32| { c.nudge((10.0, y)); c.nth().unwrap() };
        assert_eq!((at(225.0), at(249.0), at(251.0), at(330.0), at(-90.0)), (0, 0, 1, 2, 0));
    }
    #[test]
    fn rubber_band() {
        assert_eq!((rubber(5.0, 0.0, 10.0), rubber(0.0, 0.0, 10.0), rubber(3.0, 8.0, 2.0)), (5.0, 0.0, 8.0 - 5.0 * 14.0 / 19.0));
        let (a, b) = (rubber(30.0, 0.0, 10.0), rubber(500.0, 0.0, 10.0));
        assert!(a > 10.0 && b > a && b < 24.0 && rubber(-500.0, 0.0, 10.0) > -14.0);
    }
    #[test]
    fn redraws_only_what_moves() {
        let (g, r) = (Glide::default(), |y: f32| R::new(10.0, y, 100.0, 20.0));
        g.at_in("a", 0.0, r(0.0));
        g.at_in("b", 0.0, r(50.0));
        g.frame();
        assert!(g.part.get().is_none());
        g.at_in("a", 1.0, r(0.0));
        g.at_in("b", 0.0, r(50.0));
        g.frame();
        let p = g.part.get().unwrap();
        assert_eq!((p.y, p.h), (0.0, 20.0));
        g.at_in("a", 1.0, r(0.0));
        g.at_in("b", 1.0, r(50.0));
        g.frame();
        let p = g.part.get().unwrap();
        assert_eq!((p.x, p.y, p.w, p.h), (10.0, 0.0, 100.0, 70.0));
    }
    #[test]
    fn pages_and_wheel() {
        let g = Glide::default();
        assert_eq!(g.page("0"), 1.0);
        g.at("a", 0.0);
        g.wheel.set(Some(50.0));
        // 换页后旧页上的位置作废，也不再往旧目标滚
        // 新页头一帧就看得见三四成
        let k = g.page("1");
        assert!((0.35..0.6).contains(&k) && g.turning() && g.moving() && g.wheel.get().is_none());
        assert_eq!(g.at("a", 1.0), 1.0);
        g.wheel.set(Some(500.0));
        let (mut x, mut n) = (0.0, 0);
        while g.wheel.get().is_some() { x = g.roll(x, 100.0); std::thread::sleep(Duration::from_millis(4)); n += 1; assert!(n < 500); }
        assert_eq!(x, 100.0);
    }
}
