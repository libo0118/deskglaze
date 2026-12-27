//! 桌面布局预设：一键换成常见系统的排布。只动「东西放在哪里」，不动材质、颜色、圆角和固定的应用。
use crate::config::*;
use crate::gfx::*;

pub struct Layout { pub name: &'static str, pub note: &'static str, put: fn(&mut Config) }

const RIGHT: &str = "plugins,tray,desks,ime,status,notif,clock";
const RIGHT_NO_CLOCK: &str = "plugins,tray,desks,ime,status,notif";

fn zones(c: &mut Config, l: &str, m: &str, r: &str) { c.zones = [zone(l), zone(m), zone(r)]; }
/// 底部任务栏，不要 Dock
fn taskbar(c: &mut Config, h: f32, view: u8) {
    (c.bar_pos, c.dock, c.bar_h, c.apps_view) = (1, false, h, view);
    c.bar_icon = 16.0;
}

pub const LAYOUTS: [Layout; 12] = [
    Layout { name: "macOS", note: "layout.macos.note", put: |_| {} },
    Layout { name: "Windows 11", note: "layout.win11.note", put: |c| { taskbar(c, 48.0, 3); zones(c, "", "start,tasks", "plugins,tray,ime,status,clock,notif"); } },
    Layout { name: "Windows 10", note: "layout.win10.note", put: |c| { taskbar(c, 40.0, 4); zones(c, "start,tasks", "", "plugins,tray,ime,status,clock,notif"); } },
    Layout { name: "layout.classic", note: "layout.classic.note", put: |c| { taskbar(c, 38.0, 5); c.task_names = true; zones(c, "start,tasks", "", "plugins,tray,ime,status,clock"); } },
    Layout { name: "Ubuntu", note: "layout.ubuntu.note", put: |c| {
        zones(c, "logo,app", "clock", RIGHT_NO_CLOCK);
        (c.dock_pos, c.dock_w, c.margin, c.radius, c.align, c.magnify, c.icon, c.apps_view, c.logo) = (1, 100.0, 0.0, 0.0, 0, false, 44.0, 2, 5);
    } },
    Layout { name: "GNOME", note: "layout.gnome.note", put: |c| {
        zones(c, "logo,desks", "clock", "plugins,tray,ime,status,notif");
        (c.autohide, c.magnify, c.icon, c.margin, c.apps_view, c.logo) = (true, false, 56.0, 10.0, 2, 4);
    } },
    Layout { name: "ChromeOS", note: "layout.chrome.note", put: |c| { taskbar(c, 48.0, 0); c.logo = 5; zones(c, "start", "tasks", "plugins,tray,ime,notif,status,clock"); } },
    Layout { name: "elementary", note: "layout.elementary.note", put: |c| {
        zones(c, "start,app", "clock", RIGHT_NO_CLOCK);
        (c.apps_button, c.margin, c.icon, c.magnify, c.apps_view, c.logo) = (false, 4.0, 44.0, false, 4, 4);
    } },
    Layout { name: "Linux Mint", note: "layout.mint.note", put: |c| { taskbar(c, 40.0, 4); c.logo = 3; zones(c, "start,tasks", "", RIGHT); } },
    Layout { name: "layout.right", note: "layout.right.note", put: |c| { (c.dock_pos, c.icon) = (2, 44.0); } },
    Layout { name: "layout.touch", note: "layout.touch.note", put: |c| {
        zones(c, "logo,app", "clock", "tray,ime,status,notif");
        (c.icon, c.gap, c.margin, c.magnify, c.bar_h, c.bar_font, c.bar_icon, c.apps_view, c.apps_icon) = (64.0, 14.0, 10.0, false, 38.0, 14.0, 18.0, 2, 72.0);
    } },
    Layout { name: "layout.compact", note: "layout.compact.note", put: |c| { taskbar(c, 30.0, 5); c.bar_icon = 14.0; zones(c, "start,tasks", "", RIGHT); } },
];

impl Layout {
    pub fn put(&self, c: &mut Config) {
        // 先回到同一起点，切换来回结果一致
        let d = Opts::default();
        // 圆角归风格管；只有从贴边直角的布局换出来时，才恢复成风格原本的
        if c.margin == 0.0 && c.radius == 0.0 { c.radius = crate::settings::style_radius(c).unwrap_or(d.radius); }
        (c.bar, c.bar_pos, c.bar_h, c.bar_w, c.bar_font, c.bar_icon, c.logo) = (true, 0, d.bar_h, 100.0, d.bar_font, d.bar_icon, 0);
        (c.dock, c.dock_pos, c.dock_w, c.dock_h, c.align, c.icon, c.gap, c.magnify, c.autohide, c.hide_when) = (true, 0, 0.0, 0.0, 1, d.icon, d.gap, true, false, 0);
        c.dock_float = false;
        (c.margin, c.apps_button, c.show_running, c.task_names, c.apps_view, c.apps_icon) = (d.margin, true, true, false, 0, d.apps_icon);
        zones(c, "logo,app,menu", "", RIGHT);
        (self.put)(c);
    }
    pub fn on(&self, c: &Config) -> bool {
        let mut n = c.clone();
        self.put(&mut n);
        // 经典风格会把边距改动几个像素，不算换了布局
        if n.margin > 0.0 && c.margin > 0.0 { n.margin = c.margin; }
        n == *c
    }

    /// 缩略图：按套用后的配置画，壁纸已经铺好。k 是指着它的进度
    pub fn sample(&self, g: &Gfx, b: R, k: f32, back: &crate::settings::Back, pics: &crate::settings::Pics) {
        use crate::{glide::hop, settings::card_icon};
        let mut c = Config { first_run: false, ..Default::default() };
        self.put(&mut c);
        let plate = if g.dark { rgba(0x1E1E22, 0.66) } else { rgba(0xF6F6F8, 0.70) };
        let ink = if g.dark { rgba(0xFFFFFF, 0.92) } else { rgba(0, 0.74) };
        let h = (c.bar_h * 0.32).max(10.0);
        // 示意窗口：标题栏三个圆点，左边一条侧栏，右边几行字
        let (l, r) = (if c.dock_pos == 1 { 34.0 } else { 26.0 }, if c.dock_pos == 2 { 34.0 } else { 26.0 });
        let (t, d) = (if c.low() { 10.0 } else { h + 8.0 }, if c.low() { h + 10.0 } else if c.dock && c.dock_pos == 0 && !c.autohide { 34.0 } else { 14.0 });
        let win = R::new(b.x + l, b.y + t, b.w - l - r, b.h - t - d);
        let (paper, line) = if g.dark { (rgba(0x2A2A2E, 0.96), rgba(0xFFFFFF, 0.16)) } else { (rgba(0xFFFFFF, 0.96), rgba(0, 0.12)) };
        for i in 1..=5 { let i = i as f32 * 1.3; g.stroke(R::new(win.x - i, win.y - i + 1.5, win.w + 2.0 * i, win.h + 2.0 * i), 5.0 + i, rgba(0, 0.05 * (1.0 - i / 8.0)), 1.5); }
        g.fill(win, 5.0, paper);
        let side = win.w * 0.27;
        g.fill(R::new(win.x + 3.0, win.y + 10.0, side - 3.0, win.h - 13.0), 3.0, C { a: line.a * 0.5, ..line });
        for (i, k) in [0xFF5F57, 0xFEBC2E, 0x28C840].into_iter().enumerate() { g.circle(win.x + 6.0 + i as f32 * 5.0, win.y + 5.0, 1.6, rgba(k, 1.0)); }
        for i in 0..((win.h - 15.0) / 7.0) as usize {
            let y = win.y + 14.0 + i as f32 * 7.0;
            g.fill(R::new(win.x + 7.0, y, side - 11.0 - (i % 2) as f32 * 5.0, 2.4), 1.2, if i == 0 { g.accent } else { line });
            g.fill(R::new(win.x + side + 6.0, y, (win.w - side - 14.0) * [0.62, 1.0, 0.86, 0.94, 0.5][i % 5], 2.4), 1.2, line);
        }
        // 栏
        let y = if c.low() { b.y + b.h - h } else { b.y };
        let bar = R::new(b.x, y, b.w, h);
        back.frost(g, bar, 0.0, 1.0);
        g.fill(bar, 0.0, plate);
        g.fill(R::new(b.x, if c.low() { y } else { y + h - 0.6 }, b.w, 0.6), 0.0, g.line());
        let task = h * 0.92;
        let z = |k: &Vec<u8>| k.iter().map(|m| match crate::config::mod_id(*m) { "tasks" => 5.0 * if c.task_names { 22.0 } else { task }, "start" => h, "clock" => 15.0, "app" | "menu" => 12.0, _ => 5.5 }).sum::<f32>();
        for (n, v) in c.zones.iter().enumerate() {
            let mut x = match n { 0 => b.x + 7.0, 1 => b.x + (b.w - z(v)) / 2.0, _ => b.x + b.w - z(v) - 6.0 };
            for m in v {
                let mid = y + h / 2.0;
                match crate::config::mod_id(*m) {
                    "tasks" => for t in 0..5 {
                        let (w, q) = (if c.task_names { 22.0 } else { task }, h * 0.74);
                        card_icon(g, pics, t + 1, R::new(x + 1.0, mid - q / 2.0 - h * 0.3 * hop(k, t), q, q), 1.0);
                        if c.task_names { g.fill(R::new(x + q + 2.5, mid - 1.0, 21.0 - q - 5.0, 2.0), 1.0, ink); }
                        x += w;
                    },
                    "start" => { crate::bar::logo(g, c.logo, x + h * 0.42, mid, g.accent, h / 24.0); x += h; }
                    "logo" => { crate::bar::logo(g, c.logo, x + 1.5, mid, ink, 0.36); x += 5.5; }
                    "clock" => { g.fill(R::new(x, mid - 1.3, 13.0, 2.6), 1.3, ink); x += 15.0; }
                    "app" | "menu" => { g.fill(R::new(x + 1.0, mid - 1.3, 9.0, 2.6), 1.3, ink); x += 12.0; }
                    _ => { g.circle(x + 1.6, mid, 1.4, ink); x += 5.5; }
                }
            }
        }
        // Dock
        if c.dock {
            let n = 6;
            let q = c.icon * 0.27;
            let (step, t) = (q + 2.6, q + 5.6);
            let (span, top) = if c.dock_pos == 0 { (b.w, 0.0) } else { (b.h - h, h) };
            let n = n.min(((span - 6.0) / step) as usize);
            let len = (n as f32 * step + 4.0).max(span * c.dock_w / 100.0);
            // 会自动隐藏的平时只露一条边，指着时滑出来
            let m = c.margin * 0.5 - if c.autohide { (t - 3.0) * (1.0 - k) } else { 0.0 };
            let d = match c.dock_pos { 0 => R::new(b.x + (b.w - len) / 2.0, b.y + b.h - t - m, len, t), 1 => R::new(b.x + m, b.y + top + (span - len) / 2.0, t, len), _ => R::new(b.x + b.w - t - m, b.y + top + (span - len) / 2.0, t, len) };
            let rad = t * c.radius;
            back.frost(g, d, rad, 1.0);
            g.fill(d, rad, plate);
            g.stroke(d.inset(0.4), rad, rgba(0xFFFFFF, if g.dark { 0.18 } else { 0.5 }), 0.7);
            for i in 0..n {
                let o = 3.3 + i as f32 * step + if c.align == 0 { 0.0 } else { (len - n as f32 * step - 4.0) / 2.0 };
                let up = if c.autohide { 0.0 } else { q * 0.35 * hop(k, i) };
                let r = match c.dock_pos { 0 => R::new(d.x + o, d.y + 2.8 - up, q, q), 1 => R::new(d.x + 2.8 + up, d.y + o, q, q), _ => R::new(d.x + 2.8 - up, d.y + o, q, q) };
                card_icon(g, pics, i, r, 1.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn layouts() {
        let mut c = Config::parse("style=1\nalpha=0.05\npin=a|b\nicon=28\ndock_pos=2\ntask_names=1");
        for (i, l) in LAYOUTS.iter().enumerate() {
            l.put(&mut c);
            // 每种布局互不相同，且来回切换后只认得自己
            assert_eq!(LAYOUTS.iter().position(|x| x.on(&c)), Some(i), "{}", l.name);
            assert_eq!((c.style, c.alpha, c.pins.len()), (1, 0.05, 1));
            // 总有办法打开应用面板
            assert!(c.has("start") || (c.dock && c.apps_button), "{}", l.name);
            assert!(c.has("clock"), "{}", l.name);
            assert_eq!(Config::parse(&c.text()), c);
        }
    }
}
