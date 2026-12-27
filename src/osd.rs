//! 音量 / 亮度调节提示：
//! 开启 mac_icons 时采用 macOS 15/27 居中偏下圆角玻璃方块 HUD（自动跟随毛玻璃 / 液态玻璃折射管线）；
//! 关闭 mac_icons 时保持原版顶栏滚轮小音量条。窗口不抢焦点、鼠标穿透，过一会儿自动消失。
use crate::app::{App, T_OSD};
use crate::gfx::{rgba, Al, Surface, R};

/// 多久后消失（毫秒）；每次按键或滚动重新计时
const STAY: u32 = 1350;
/// 原版顶栏小条尺寸与边距
const SIZE: (f32, f32) = (216.0, 36.0);
const EDGE: f32 = 6.0;
const GAP: f32 = 6.0;

/// macOS 居中玻璃方块 HUD 尺寸与外阴影边距
const MAC_BOX: f32 = 168.0;
const MAC_EDGE: f32 = 16.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Osd {
    Volume(f32, bool),
    Bright(f32),
}

/// 原版窗口左上角（逻辑坐标，含四周空隙）
fn spot(x: f32, (sw, sh): (f32, f32), bar: (f32, f32), low: bool) -> (f32, f32) {
    let l = (x - SIZE.0 / 2.0).min(sw - SIZE.0 - GAP).max(GAP);
    let t = if low { sh - bar.1 - GAP - SIZE.1 } else { bar.0 + GAP };
    (l - EDGE, t - EDGE)
}

/// macOS 15/27 居中偏下方块 HUD 左上角（逻辑坐标，含四周投影边距），确保高于 Dock
fn mac_spot((sw, sh): (f32, f32), floor: f32) -> (f32, f32) {
    let x = ((sw - MAC_BOX) / 2.0).max(8.0);
    let y = (sh * 0.74 - MAC_BOX / 2.0).min(sh - floor - MAC_BOX - 28.0).max(48.0);
    (x - MAC_EDGE, y - MAC_EDGE)
}

impl App {
    /// 滚轮调音量；岛不会显示的话自己显示
    pub fn wheel_volume(&mut self, d: i32) {
        let (Some(a), Some((v, _))) = (&self.audio, self.st.vol) else { return };
        a.set(v + d as f32 / 120.0 * 0.02);
        let Some(now) = a.get() else { return };
        if !self.home(|a| a.isle_volume()) { self.volume_osd(now); }
    }

    /// 显示音量提示
    pub fn volume_osd(&mut self, (v, mute): (f32, bool)) {
        self.show_osd(Osd::Volume(v, mute));
    }

    /// 显示亮度提示
    pub fn bright_osd(&mut self, v: f32) {
        self.show_osd(Osd::Bright(v));
    }

    /// 统一渲染 OSD（mac_icons 开启时用居中玻璃方块 HUD，原生接入毛玻璃 / 液态玻璃折射）
    pub fn show_osd(&mut self, kind: Osd) {
        let s = self.scale;
        let q = self.screen;
        let (sw, sh) = ((q.right - q.left) as f32 / s, (q.bottom - q.top) as f32 / s);
        let px = |v: f32| (v * s).round() as i32;

        if self.cfg.mac_icons {
            let look = if self.cfg.panel_style > 0 { (self.cfg.panel_style - 1, self.cfg.panel_alpha) } else { self.g.panel() };
            let liquid = look.0 == crate::config::LIQUID;
            let want_lens = liquid && crate::lens::on();
            let rebuild = self.osd.as_ref().is_none_or(|o| o.scale != s || o.refracts() != want_lens);
            if rebuild {
                let Ok(o) = Surface::new(&self.g, crate::SURF_CLASS, false, s) else { return };
                o.pass();
                self.osd = Some(o);
            }
            let floor = self.floor(true);
            let (x, y) = mac_spot((sw, sh), floor);
            let Some(o) = &mut self.osd else { return };
            let full = MAC_BOX + 2.0 * MAC_EDGE;
            let r = R::new(MAC_EDGE, MAC_EDGE, MAC_BOX, MAC_BOX);
            let rad = if liquid { 28.0 } else { 22.0 };
            o.liquid.set(liquid);
            o.place(q.left + px(x), q.top + px(y), px(full), px(full));
            let (blur, op) = (look.0 < crate::config::CLEAR, if liquid { self.g.blur.max(0.75) } else { 1.0 });
            o.glass(blur.then_some(r), rad, op);
            o.draw(&self.g, |g| {
                g.look.set(look.0);
                // 与控制中心/通知中心共用 plate()：macOS 15 为磨砂玻璃，macOS 27 自动接入液态折射与镜面高光边
                let was_fin = g.finish.get();
                g.finish.set(0);
                g.plate(r, rad, look);
                g.finish.set(was_fin);
                let fg = g.fg();
                let ir = R::new(r.x + (r.w - 68.0) / 2.0, r.y + 34.0, 68.0, 68.0);
                let fill_ratio = match kind {
                    Osd::Volume(v, mute) => {
                        crate::mac_icons::volume(g, ir, Some((v, mute)), fg);
                        if mute { 0.0 } else { v.clamp(0.0, 1.0) }
                    }
                    Osd::Bright(v) => {
                        crate::mac_icons::sun(g, ir, fg);
                        v.clamp(0.0, 1.0)
                    }
                };

                // 经典 macOS 16 格水平刻度条（含平滑小数格）
                let segs = 16usize;
                let gap = 1.6;
                let bar_w = r.w - 36.0;
                let bar_h = 7.0;
                let bx = r.x + 18.0;
                let by = r.y + r.h - 28.0;
                g.fill(R::new(bx - 2.0, by - 2.0, bar_w + 4.0, bar_h + 4.0), 3.0, rgba(0x000000, if g.dark { 0.24 } else { 0.10 }));
                let sw_seg = (bar_w - gap * (segs - 1) as f32) / segs as f32;
                let active = fill_ratio * segs as f32;
                let empty_c = if g.dark { rgba(0xFFFFFF, 0.16) } else { rgba(0x000000, 0.14) };
                for i in 0..segs {
                    let sx = bx + i as f32 * (sw_seg + gap);
                    let sr = R::new(sx, by, sw_seg, bar_h);
                    g.fill(sr, 1.4, empty_c);
                    let f = (active - i as f32).clamp(0.0, 1.0);
                    if f > 0.02 {
                        g.fill(R::new(sx, by, (sw_seg * f).max(1.5), bar_h), 1.4, fg);
                    }
                }
                g.look.set(255);
            });
            self.timer(T_OSD, STAY);
            return;
        }

        // 原版顶栏小条模式
        if self.osd.as_ref().is_none_or(|o| o.scale != s) {
            let Ok(o) = Surface::bare(crate::SURF_CLASS, false, s) else { return };
            o.pass();
            self.osd = Some(o);
        }
        let (v, mute) = match kind { Osd::Volume(v, m) => (v, m), Osd::Bright(v) => (v, false) };
        let cx = (crate::dock::cursor_pt().0 - q.left) as f32 / s;
        let (x, y) = spot(cx, (sw, sh), (self.cfg.bar_top(), self.cfg.bar_bot()), self.cfg.low());
        let Some(o) = &mut self.osd else { return };
        o.place(q.left + px(x), q.top + px(y), px(SIZE.0 + 2.0 * EDGE), px(SIZE.1 + 2.0 * EDGE));
        o.draw(&self.g, |g| {
            let r = R::new(EDGE, EDGE, SIZE.0, SIZE.1);
            g.lifted(r, 10.0, 1.0);
            let glyph = match kind {
                Osd::Volume(..) => crate::bar::vol_glyph(Some((v, mute))),
                Osd::Bright(_) => 0xE706,
            };
            g.glyph(glyph, R::new(r.x + 10.0, r.y, 22.0, r.h), 14.0, g.fg());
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
        assert_eq!(spot(0.0, screen, (30.0, 0.0), false).0, GAP - EDGE);
        assert_eq!(spot(1919.0, screen, (30.0, 0.0), false).0 + EDGE + w, 1920.0 - GAP);
        assert_eq!(spot(960.0, screen, (0.0, 40.0), true).1 + EDGE + SIZE.1, 1080.0 - 40.0 - GAP);
    }

    #[test]
    fn mac_hud_centered_above_dock() {
        let (x, y) = mac_spot((2194.0, 1234.0), 80.0);
        assert!((x + MAC_EDGE + MAC_BOX / 2.0 - 1097.0).abs() < 0.5);
        assert!(y + MAC_EDGE + MAC_BOX <= 1234.0 - 80.0 - 20.0);
    }
}
