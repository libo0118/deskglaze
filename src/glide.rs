//! 设置窗口的过渡：开关、选中项滑到新位置，换页淡入，滚轮平滑。
//! 界面每次都整页重画，画的时候来问「现在该在哪」；都停稳后不再逐帧重画。
use crate::gfx::R;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::Instant;

/// 一次过渡的秒数
const SLIDE: f32 = 0.20;
const PAGE: f32 = 0.18;
const FLASH: f32 = 1.6;

struct Go { from: f32, to: f32, at: Instant, live: bool }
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
    pub fn at(&self, key: &str, to: f32) -> f32 { self.at_time(key, to, Instant::now()) }
    fn at_time(&self, key: &str, to: f32, now: Instant) -> f32 {
        let mut m = self.v.borrow_mut();
        let Some(g) = m.get_mut(key) else { m.insert(key.into(), Go { from: to, to, at: now, live: false }); return to };
        let here = |g: &Go| if g.live { g.from + (g.to - g.from) * ease((now - g.at).as_secs_f32() * speed() / SLIDE) } else { g.to };
        // 途中又改了主意：从现在的位置接着走
        if g.to != to { *g = Go { from: here(g), to, at: now, live: true }; }
        let x = here(g);
        if g.live && (now - g.at).as_secs_f32() * speed() >= SLIDE { g.live = false; }
        x
    }
    /// 同 at，并记下它占的地方
    pub fn at_in(&self, key: &str, to: f32, r: R) -> f32 {
        let x = self.at(key, to);
        if self.v.borrow().get(key).is_some_and(|g| g.live) { self.mark(r); }
        x
    }
    pub fn mark(&self, r: R) {
        self.spot.set(Some(match self.spot.get() {
            Some(o) => { let (x, y) = (o.x.min(r.x), o.y.min(r.y)); R::new(x, y, (o.x + o.w).max(r.x + r.w) - x, (o.y + o.h).max(r.y + r.h) - y) }
            None => r,
        }));
    }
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
        ease(k)
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[test]
    fn slides_and_rests() {
        let (g, t) = (Glide::default(), Instant::now());
        let at = |to: f32, ms: u64| g.at_time("a", to, t + Duration::from_millis(ms));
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
        assert!(g.page("1") < 0.2 && g.moving() && g.wheel.get().is_none());
        assert_eq!(g.at("a", 1.0), 1.0);
        g.wheel.set(Some(500.0));
        let (mut x, mut n) = (0.0, 0);
        while g.wheel.get().is_some() { x = g.roll(x, 100.0); std::thread::sleep(Duration::from_millis(4)); n += 1; assert!(n < 500); }
        assert_eq!(x, 100.0);
    }
}
