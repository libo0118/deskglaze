//! 在顶栏上滚动滚轮调音量时，鼠标旁边的小音量条。
//! 有灵动岛并且开着音量提示时由岛显示，这里只补岛不显示的情况。窗口不抢焦点、鼠标穿透，过一会儿自己消失。
use crate::app::{App, T_OSD};
use crate::gfx::{rgba, Al, Surface, R};

/// 多久后消失（毫秒）；每滚一下重新计时
const STAY: u32 = 1200;
/// 音量条的大小、四周留给影子的空隙、离顶栏多远（逻辑像素）
const SIZE: (f32, f32) = (216.0, 36.0);
const EDGE: f32 = 6.0;
const GAP: f32 = 6.0;

/// 窗口左上角（逻辑坐标，含四周空隙）。x 是鼠标位置；bar 是顶栏上、下各占多高，顶栏在底部时向上放
fn spot(x: f32, (sw, sh): (f32, f32), bar: (f32, f32), low: bool) -> (f32, f32) {
    let l = (x - SIZE.0 / 2.0).min(sw - SIZE.0 - GAP).max(GAP);
    let t = if low { sh - bar.1 - GAP - SIZE.1 } else { bar.0 + GAP };
    (l - EDGE, t - EDGE)
}

impl App {
    /// 滚轮调音量；岛不会显示的话自己显示
    pub fn wheel_volume(&mut self, d: i32) {
        let (Some(a), Some((v, _))) = (&self.audio, self.st.vol) else { return };
        a.set(v + d as f32 / 120.0 * 0.02);
        let Some(now) = a.get() else { return };
        if !self.home(|a| a.isle_volume()) { self.volume_osd(now); }
    }

    /// 在当前这块屏的顶栏旁边显示音量
    pub fn volume_osd(&mut self, (v, mute): (f32, bool)) {
        let s = self.scale;
        if self.osd.as_ref().is_none_or(|o| o.scale != s) {
            let Ok(o) = Surface::bare(crate::SURF_CLASS, false, s) else { return };
            o.pass();
            self.osd = Some(o);
        }
        let q = self.screen;
        let x = (crate::dock::cursor_pt().0 - q.left) as f32 / s;
        let (x, y) = spot(x, ((q.right - q.left) as f32 / s, (q.bottom - q.top) as f32 / s), (self.cfg.bar_top(), self.cfg.bar_bot()), self.cfg.low());
        let Some(o) = &mut self.osd else { return };
        let px = |v: f32| (v * s).round() as i32;
        o.place(q.left + px(x), q.top + px(y), px(SIZE.0 + 2.0 * EDGE), px(SIZE.1 + 2.0 * EDGE));
        o.draw(&self.g, |g| {
            let r = R::new(EDGE, EDGE, SIZE.0, SIZE.1);
            g.lifted(r, 10.0, 1.0);
            g.glyph(crate::bar::vol_glyph(Some((v, mute))), R::new(r.x + 10.0, r.y, 22.0, r.h), 14.0, g.fg());
            let b = R::new(r.x + 42.0, r.y + r.h / 2.0 - 3.0, r.w - 100.0, 6.0);
            g.fill(b, 3.0, g.track());
            let n = if mute || v <= 0.0 { 0.0 } else { (b.w * v).max(6.0) };
            if n > 0.0 { g.fill(R::new(b.x, b.y, n, b.h), 3.0, rgba(0x0A84FF, 1.0)); }
            let label = if mute { t!("island.mute").to_string() } else { format!("{:.0}%", v * 100.0) };
            g.text(&label, R::new(r.x + r.w - 54.0, r.y, 44.0, r.h), 12.0, true, Al::R, g.fg());
        });
        self.timer(T_OSD, STAY);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stays_on_screen_beside_the_bar() {
        let (screen, w) = ((1920.0, 1080.0), SIZE.0);
        assert_eq!(spot(960.0, screen, (30.0, 0.0), false), (960.0 - w / 2.0 - EDGE, 30.0 + GAP - EDGE));
        // 鼠标在两端时不伸出屏幕
        assert_eq!(spot(0.0, screen, (30.0, 0.0), false).0, GAP - EDGE);
        assert_eq!(spot(1919.0, screen, (30.0, 0.0), false).0 + EDGE + w, 1920.0 - GAP);
        // 顶栏在底部：放在它上面
        assert_eq!(spot(960.0, screen, (0.0, 40.0), true).1 + EDGE + SIZE.1, 1080.0 - 40.0 - GAP);
    }
}
