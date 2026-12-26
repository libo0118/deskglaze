//! 桌面布局预设：一键换成常见系统的排布。只动「东西放在哪里」，不动材质、颜色和固定的应用。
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
        (c.bar, c.bar_pos, c.bar_h, c.bar_w, c.bar_gap, c.bar_radius, c.bar_font, c.bar_icon, c.logo) = (true, 0, d.bar_h, 100.0, 0.0, 0.0, d.bar_font, d.bar_icon, 0);
        (c.dock, c.dock_pos, c.dock_w, c.dock_h, c.align, c.icon, c.gap, c.magnify, c.autohide, c.hide_when) = (true, 0, 0.0, 0.0, 1, d.icon, d.gap, true, false, 0);
        c.dock_float = false;
        (c.margin, c.radius, c.apps_button, c.show_running, c.task_names, c.apps_view, c.apps_icon) = (d.margin, d.radius, true, true, false, 0, d.apps_icon);
        zones(c, "logo,app,menu", "", RIGHT);
        (self.put)(c);
    }
    pub fn on(&self, c: &Config) -> bool { let mut n = c.clone(); self.put(&mut n); n == *c }

    /// 缩略图：按套用后的配置画
    pub fn sample(&self, g: &Gfx, b: R) {
        let mut c = Config { first_run: false, ..Default::default() };
        self.put(&mut c);
        for (i, k) in [0x26305E, 0x33497F, 0x4A6BA6, 0x6F94C6].into_iter().enumerate() {
            let d = i as f32 * b.h / 4.0;
            g.clip(Some(R::new(b.x, b.y + d, b.w, b.h - d)));
            g.fill(b, 10.0, rgba(k, 1.0));
            g.clip(None);
        }
        let plate = if g.dark { rgba(0x202024, 0.88) } else { rgba(0xF6F6F8, 0.90) };
        let ink = if g.dark { rgba(0xFFFFFF, 0.9) } else { rgba(0, 0.72) };
        const COL: [u32; 6] = [0x0A84FF, 0x30D158, 0xFF9F0A, 0xBF5AF2, 0xFF453A, 0x64D2FF];
        g.clip(Some(b));
        // 示意窗口
        let (l, r) = (if c.dock_pos == 1 { 26.0 } else { 14.0 }, if c.dock_pos == 2 { 26.0 } else { 14.0 });
        let win = R::new(b.x + l + 8.0, b.y + 18.0, b.w - l - r - 16.0, b.h - 48.0);
        g.fill(win, 4.0, rgba(0xFFFFFF, 0.30));
        g.fill(R::new(win.x, win.y, win.w, 7.0), 3.0, rgba(0xFFFFFF, 0.40));
        // 栏
        let h = (c.bar_h * 0.27).max(8.0);
        let y = if c.low() { b.y + b.h - h } else { b.y };
        g.clip(Some(R::new(b.x, y, b.w, h)));
        g.fill(b, 10.0, plate);
        g.clip(None);
        let z = |k: &Vec<u8>| k.iter().map(|m| match crate::config::mod_id(*m) { "tasks" => 5.0 * if c.task_names { 14.0 } else { h * 0.78 }, "start" => h * 0.9, "clock" => 13.0, "app" | "menu" => 11.0, _ => 5.0 }).sum::<f32>();
        for (k, v) in c.zones.iter().enumerate() {
            let mut x = match k { 0 => b.x + 7.0, 1 => b.x + (b.w - z(v)) / 2.0, _ => b.x + b.w - z(v) - 6.0 };
            for m in v {
                let mid = y + h / 2.0;
                match crate::config::mod_id(*m) {
                    "tasks" => for t in 0..5 {
                        let (w, q) = (if c.task_names { 14.0 } else { h * 0.78 }, h * 0.52);
                        g.fill(R::new(x + 1.0, mid - q / 2.0, q, q), q * 0.25, rgba(COL[t], 1.0));
                        if c.task_names { g.fill(R::new(x + q + 2.0, mid - 1.0, 13.0 - q - 2.0, 2.0), 1.0, ink); }
                        x += w;
                    },
                    "start" => { crate::bar::logo(g, c.logo, x + h * 0.38, mid, g.accent, h / 26.0); x += h * 0.9; }
                    "clock" => { g.fill(R::new(x, mid - 1.3, 11.0, 2.6), 1.3, ink); x += 13.0; }
                    "app" | "menu" => { g.fill(R::new(x, mid - 1.3, 9.0, 2.6), 1.3, ink); x += 11.0; }
                    _ => { g.circle(x + 1.6, mid, 1.5, ink); x += 5.0; }
                }
            }
        }
        // Dock
        if c.dock {
            let n = 6;
            let q = c.icon * 0.21;
            let (len, t) = (n as f32 * (q + 2.4) + 5.0, q + 5.0);
            let (span, top) = if c.dock_pos == 0 { (b.w, 0.0) } else { (b.h - h, h) };
            let len = len.max(span * c.dock_w / 100.0);
            let m = c.margin * 0.35;
            let d = match c.dock_pos { 0 => R::new(b.x + (b.w - len) / 2.0, b.y + b.h - t - m, len, t), 1 => R::new(b.x + m, b.y + top + (span - len) / 2.0, t, len), _ => R::new(b.x + b.w - t - m, b.y + top + (span - len) / 2.0, t, len) };
            let a = if c.autohide { 0.4 } else { 1.0 };
            g.fill(d, t * c.radius, C { a: plate.a * a, ..plate });
            for (i, k) in COL.into_iter().enumerate() {
                let o = 3.6 + i as f32 * (q + 2.4) + if c.align == 0 { 0.0 } else { (len - n as f32 * (q + 2.4) - 5.0) / 2.0 };
                let r = if c.dock_pos == 0 { R::new(d.x + o, d.y + 2.5, q, q) } else { R::new(d.x + 2.5, d.y + o, q, q) };
                g.fill(r, q * 0.25, rgba(k, a));
            }
        }
        g.clip(None);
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
