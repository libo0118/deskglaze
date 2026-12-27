//! 面板的打开与关闭动画：原地淡入淡出，关得比开得快；只有通知横幅同时从屏幕边上滑进来。只改窗口的不透明度和位置，不重画内容。
//! 关闭时面板的窗口照旧马上销毁（焦点、点击都不用等动画），画面移交给一个鼠标穿透的窗口继续淡出。
use crate::gfx::Surface;
use std::cell::{Cell, RefCell};
use std::time::Instant;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::*;

/// 打开、关闭各用多少秒；滑多远（逻辑像素）
const IN: f32 = 0.16;
const OUT: f32 = 0.13;
pub const SLIDE: f32 = 14.0;

thread_local! {
    /// 开着时是快慢倍数，关掉时为 0
    static SPEED: Cell<f32> = const { Cell::new(0.0) };
    static GHOSTS: RefCell<Vec<Ghost>> = const { RefCell::new(Vec::new()) };
}
/// 每次打开、关闭面板前按设置更新
pub fn set(speed: f32) { SPEED.set(speed); }
pub fn on() -> bool { SPEED.get() > 0.0 }

/// 一个面板的进度：0 看不见，1 完全显示
pub struct Fade { t: f32, out: bool, last: Option<Instant>, /** 从哪边来（逻辑像素） */ pub from: (f32, f32) }
impl Fade {
    pub fn new() -> Fade { Fade { t: if on() { 0.0 } else { 1.0 }, out: false, last: None, from: (0.0, 0.0) } }
    pub fn moving(&self) -> bool { if self.out { self.t > 0.0 } else { self.t < 1.0 } }
    /// 完全收起了
    pub fn gone(&self) -> bool { self.out && self.t <= 0.0 }
    /// 重新出现；fresh：窗口已经藏起来了，从头开始
    pub fn enter(&mut self, fresh: bool) {
        // 关到一半又打开：两条曲线不一样，换算到同样的不透明度，不跳变
        if self.out { self.t = 1.0 - (1.0 - self.t * self.t).cbrt(); }
        self.out = false;
        self.last = None;
        if !on() { self.t = 1.0 } else if fresh { self.t = 0.0 }
    }
    /// 从现在的位置往回收
    pub fn leave(&mut self) {
        if !self.out { self.t = (1.0 - (1.0 - self.t).powi(3)).sqrt(); }
        self.out = true;
        self.last = None;
    }
    pub fn step(&mut self) {
        // 第一帧往往很慢（正在画内容），不能算进动画里，否则一上来就跳掉一截
        // 但也不能从零开始：那样点下去的头一帧什么都看不见，显得不跟手
        let dt = self.last.replace(Instant::now()).map_or(0.016, |t| t.elapsed().as_secs_f32().min(0.034));
        self.go(dt * SPEED.get().max(0.5));
    }
    fn go(&mut self, dt: f32) { self.t = (self.t + if self.out { -dt / OUT } else { dt / IN }).clamp(0.0, 1.0); }
    /// (不透明度, 偏移)，偏移按 scale 换成物理像素
    pub fn pose(&self, scale: f32) -> (f32, i32, i32) {
        let far = (1.0 - self.t).powi(3) * scale;
        // 打开：头一帧就看得见三成，两三帧过半，后面慢慢补满，点下去立刻有反应。关闭：一关就开始变淡
        let a = if self.out { self.t * self.t } else { 1.0 - (1.0 - self.t).powi(3) };
        (a, (self.from.0 * far).round() as i32, (self.from.1 * far).round() as i32)
    }
}

/// 面板里的窗口缩略图：由系统直接画，不跟随面板的不透明度，要单独设
pub struct Thumb { id: isize, src: HWND, at: DWM_THUMBNAIL_PROPERTIES }
impl Thumb {
    pub fn new(id: isize, src: HWND, at: DWM_THUMBNAIL_PROPERTIES) -> Thumb { Thumb { id, src, at } }
    pub fn fade(&self, a: f32) {
        let p = DWM_THUMBNAIL_PROPERTIES { dwFlags: DWM_TNP_OPACITY, opacity: (a * 255.0) as u8, ..Default::default() };
        unsafe { let _ = DwmUpdateThumbnailProperties(self.id, &p); }
    }
    fn onto(&self, h: HWND, a: f32) -> Option<Thumb> {
        unsafe {
            let id = DwmRegisterThumbnail(h, self.src).ok()?;
            let t = Thumb { id, src: self.src, at: self.at };
            DwmUpdateThumbnailProperties(id, &DWM_THUMBNAIL_PROPERTIES { opacity: (a * 255.0) as u8, ..self.at }).ok()?;
            Some(t)
        }
    }
}
impl Drop for Thumb { fn drop(&mut self) { unsafe { let _ = DwmUnregisterThumbnail(self.id); } } }

/// 已经关掉、还在淡出的面板。thumbs 排在前面：先注销缩略图，再销毁窗口
struct Ghost { thumbs: Vec<Thumb>, surf: Surface, fade: Fade }

/// 面板要销毁了：接过它的画面继续淡出
pub fn bury(surf: &mut Surface, thumbs: &[Thumb], mut fade: Fade) {
    if !on() || !surf.shown.get() || fade.gone() { return; }
    let Some(surf) = surf.ghost() else { return };
    let a = fade.pose(surf.scale).0;
    let thumbs = thumbs.iter().filter_map(|t| t.onto(surf.hwnd, a)).collect();
    fade.leave();
    GHOSTS.with(|g| g.borrow_mut().push(Ghost { surf, thumbs, fade }));
}
pub fn busy() -> bool { GHOSTS.with(|g| !g.borrow().is_empty()) }
pub fn tick() {
    // 销毁窗口会引来别的消息，放到借用结束之后
    let dead: Vec<Ghost> = GHOSTS.with(|g| {
        let mut g = g.borrow_mut();
        for x in g.iter_mut() {
            x.fade.step();
            let (a, dx, dy) = x.fade.pose(x.surf.scale);
            x.surf.pose(a, dx, dy);
            for t in &x.thumbs { t.fade(a); }
        }
        let (dead, live) = g.drain(..).partition(|x| x.fade.gone());
        *g = live;
        dead
    });
    drop(dead);
}
/// 退出前：不再留新的，正在淡出的马上收掉
pub fn stop() {
    set(0.0);
    let v = GHOSTS.with(|g| std::mem::take(&mut *g.borrow_mut()));
    drop(v);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn runs_in_and_back() {
        set(1.0);
        let mut f = Fade::new();
        f.from = (0.0, 10.0);
        assert_eq!(f.pose(2.0), (0.0, 0, 20));
        let mut last = f.pose(2.0);
        while f.moving() {
            f.go(0.016);
            let p = f.pose(2.0);
            assert!(p.0 >= last.0 && p.2 <= last.2);
            last = p;
        }
        assert_eq!(last, (1.0, 0, 0));
        // 打开到一半就关：从当前位置往回，不跳变
        let mut f = Fade::new();
        f.go(0.05);
        let half = f.pose(1.0);
        f.leave();
        assert!((f.pose(1.0).0 - half.0).abs() < 1e-4);
        while f.moving() { f.go(0.016); }
        assert!(f.gone() && f.pose(1.0).0 == 0.0);
        f.enter(true);
        assert!(f.moving());
        // 关掉动画：直接到位
        set(0.0);
        assert!(!Fade::new().moving());
        f.enter(true);
        assert!(!f.moving() && f.pose(1.0) == (1.0, 0, 0));
    }
}
