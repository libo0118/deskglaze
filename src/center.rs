//! 通知中心与日历。通知中心没有整块底板：每条通知是一张独立的玻璃卡片，浮在屏幕右侧，同一应用的叠在一起。
use crate::app::*;
use crate::bar::WEEK;
use crate::lang::tr;
pub const WEEK_SHORT: [&str; 7] = ["week.short.0", "week.short.1", "week.short.2", "week.short.3", "week.short.4", "week.short.5", "week.short.6"];
pub const MONTHS: [&str; 12] = ["month.1", "month.2", "month.3", "month.4", "month.5", "month.6", "month.7", "month.8", "month.9", "month.10", "month.11", "month.12"];
use crate::gfx::*;
use crate::notify::Note;
use crate::popup::*;
use crate::*;

const W: f32 = 364.0;
const GAP: f32 = 10.0;

/// 归组键：没有标识的老程序按名称归组
pub fn group_key(n: &Note) -> &str { if n.aumid.is_empty() { &n.app } else { &n.aumid } }

/// 按应用归组，最近有动静的应用在前
fn groups(v: &[Note]) -> Vec<Vec<&Note>> {
    let mut o: Vec<Vec<&Note>> = vec![];
    for n in v {
        match o.iter_mut().find(|g| group_key(g[0]) == group_key(n)) { Some(g) => g.push(n), None => o.push(vec![n]) }
    }
    o
}

/// 按宽度折行，最多 max 行，放不下时最后一行交给绘图层加省略号
pub(crate) fn wrap(s: &str, max: usize, w: f32, width: impl Fn(&str) -> f32) -> Vec<String> {
    let mut o = vec![];
    for para in s.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let mut rest: Vec<char> = para.chars().take(600).collect();
        while !rest.is_empty() {
            if o.len() + 1 == max { o.push(rest.iter().collect()); return o; }
            // 二分找这一行能放下多少字
            let (mut lo, mut hi) = (1, rest.len());
            while lo < hi { let m = (lo + hi).div_ceil(2); if width(&rest[..m].iter().collect::<String>()) <= w { lo = m } else { hi = m - 1 } }
            // 英文尽量在空格处断开
            let cut = if lo < rest.len() { rest[..lo].iter().rposition(|c| *c == ' ').filter(|p| *p > lo / 2).map(|p| p + 1).unwrap_or(lo) } else { lo };
            o.push(rest.drain(..cut).collect::<String>().trim().to_string());
        }
    }
    o
}

impl App {
    fn lines(&self, g: &Gfx, n: &Note, max: usize, w: f32) -> Vec<String> {
        if let Some(v) = self.wraps.borrow().get(&(n.id, max)) { return v.clone(); }
        let v = wrap(&n.body, max, w, |s| g.width(s, 12.5, false));
        self.wraps.borrow_mut().insert((n.id, max), v.clone());
        v
    }

    pub fn notes(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>) -> (f32, f32, f32) {
        let (mx, my) = p.mouse;
        let dry = g.dry.get();
        let look = self.pop_look(&p.kind);
        let rad = self.pop_rad(&p.kind);
        self.cards.borrow_mut().clear();
        let sh = (self.screen.bottom - self.screen.top) as f32 / self.scale;
        let room = sh - self.cfg.bar_top() - self.floor(true) - 18.0;
        // 玻璃只铺到可视区内
        let mac = self.cfg.mac_icons;
        let card = |r: R, rad: f32, lo: f32, hi: f32| {
            if dry { return; }
            g.plate(r, rad, look);
            if mac && look.0 != crate::config::LIQUID {
                let rim = if g.dark { rgba(0xFFFFFF, 0.16) } else { rgba(0xFFFFFF, 0.72) };
                g.stroke(r.inset(0.5), (rad - 0.5).max(1.0), rim, 0.9);
            }
            let (t, b) = (r.y.max(lo), (r.y + r.h).min(hi));
            if b > t { self.cards.borrow_mut().push((R::new(r.x, t, r.w, b - t), rad.min((b - t) / 2.0))); }
        };
        let list = notify::LIST.lock().unwrap();

        // 标题条
        let head = R::new(M, M, W, 46.0);
        card(head, rad.min(23.0), 0.0, sh);
        g.text(t!("notes.title"), R::new(M + 18.0, M, 120.0, 46.0), 14.5, true, Al::L, g.fg());
        if !list.is_empty() { g.text(&t!("notes.count", list.len()), R::new(M + 22.0 + g.width(t!("notes.title"), 14.5, true), M + 1.0, 80.0, 46.0), 11.5, false, Al::L, g.fg2()); }
        let mut bx = M + W - 42.0;
        let mut btn = |ic: u32, tip: &str, on: bool, a: Act| {
            let r = R::new(bx, M + 7.0, 32.0, 32.0);
            if on { g.fill(r, 16.0, g.accent); } else if r.has(mx, my) { g.fill(r, 16.0, g.hover()); }
            g.glyph(ic, r, 14.0, if on { rgba(0xFFFFFF, 1.0) } else { g.fg() });
            if r.has(mx, my) { g.text(tip, R::new(M + 130.0, M, 104.0, 46.0), 11.0, false, Al::R, g.fg2()); }
            hits.push((r, a));
            bx -= 36.0;
        };
        btn(0xE713, t!("notes.settings"), false, Act::Launch("ms-settings:notifications".into(), String::new()));
        btn(0xE7ED, if self.cfg.dnd { t!("notes.dnd.off") } else { t!("notes.dnd") }, self.cfg.dnd, Act::Toggle("dnd"));
        if !list.is_empty() { btn(0xE74D, t!("notes.clear_all"), false, Act::NoteClear); }

        let top = M + 46.0 + GAP;
        let bot = M + room;
        let mut y = top - p.scroll;
        let x = M;
        // 投影要画到卡片外面，左右不裁
        g.clip(Some(R::new(0.0, top - 4.0, W + 2.0 * M, bot - top + 4.0)));
        let vis = |r: R| { let (t, b) = (r.y.max(top), (r.y + r.h).min(bot)); (b > t).then(|| R::new(r.x, t, r.w, b - t)) };
        let over = |r: R| vis(r).is_some_and(|r| r.has(mx, my));
        // macOS 15 环形电池小组件（本机 + 蓝牙 / 2.4G 外设电量，最多 4 格）
        if mac {
            let inf = crate::app::INFO.lock().unwrap().clone().unwrap_or_default();
            let mut devs: Vec<(String, u8, bool, crate::gear::Kind)> = Vec::new();
            if let Some((pct, ac)) = self.st.battery {
                devs.push((t!("notes.this_pc").into(), pct, ac, crate::gear::Kind::Auto));
            }
            for item in inf.gear.iter().take(4usize.saturating_sub(devs.len())) {
                devs.push((item.name.clone(), item.pct, item.charging, item.kind));
            }
            if !devs.is_empty() {
                let wh = 90.0;
                let wr = R::new(x, y, W, wh);
                if y + wh > top && y < bot {
                    card(wr, rad, top, bot);
                    if over(wr) { g.fill(wr, rad, g.hover()); }
                    let cols = 4usize;
                    let pad_x = 12.0;
                    let slot_w = (W - 2.0 * pad_x) / cols as f32;
                    for (i, (name, pct, chg, kind)) in devs.iter().enumerate() {
                        let cx = x + pad_x + i as f32 * slot_w + slot_w / 2.0;
                        let cy = y + 32.0;
                        let ring_c = if *pct <= 15 && !*chg {
                            rgba(0xFF453A, 1.0)
                        } else if *pct <= 25 && !*chg {
                            rgba(0xFF9F0A, 1.0)
                        } else {
                            rgba(0x30D158, 1.0)
                        };
                        g.ring(cx, cy, 20.0, 4.2, 1.0, g.track());
                        g.ring(cx, cy, 20.0, 4.2, (*pct as f32 / 100.0).clamp(0.02, 1.0), ring_c);
                        crate::mac_icons::gear_kind(g, *kind, R::new(cx - 10.0, cy - 10.0, 20.0, 20.0), g.fg());
                        if *chg {
                            // 右下角微小绿色闪电标识
                            let bx = cx + 14.0;
                            let by = cy + 12.0;
                            g.circle(bx, by, 6.5, rgba(0x30D158, 1.0));
                            crate::mac_icons::bolt(g, bx, by, 8.5, rgba(0xFFFFFF, 1.0));
                        }
                        g.text(&format!("{pct}%"), R::new(cx - slot_w / 2.0, y + 56.0, slot_w, 16.0), 11.5, true, Al::C, g.fg());
                        g.text(name, R::new(cx - slot_w / 2.0 + 2.0, y + 71.0, slot_w - 4.0, 15.0), 10.0, false, Al::C, g.fg2());
                    }
                    // 空白占位圆环（macOS Batteries Widget 经典 4 槽视觉平衡）
                    for i in devs.len()..cols {
                        let cx = x + pad_x + i as f32 * slot_w + slot_w / 2.0;
                        let cy = y + 32.0;
                        g.ring(cx, cy, 20.0, 4.2, 1.0, rgba(if g.dark { 0xFFFFFF } else { 0x000000 }, if g.dark { 0.08 } else { 0.05 }));
                    }
                    if let Some(q) = vis(wr) { hits.push((q, Act::BackControl)); }
                }
                y += wh + GAP;
            }
        }
        if !notify::allowed() {
            let r = R::new(x, y, W, 116.0);
            card(r, rad, top, bot);
            g.text(t!("notes.ask.title"), R::new(x + 18.0, y + 14.0, W - 36.0, 20.0), 13.5, true, Al::L, g.fg());
            g.text(t!("notes.ask.why"), R::new(x + 18.0, y + 36.0, W - 36.0, 18.0), 12.0, false, Al::L, g.fg2());
            g.text(t!("notes.ask.private"), R::new(x + 18.0, y + 53.0, W - 36.0, 18.0), 12.0, false, Al::L, g.fg2());
            let b = R::new(x + 18.0, y + 78.0, 96.0, 28.0);
            g.fill(b, 14.0, g.accent);
            g.text(t!("notes.ask.go"), b, 12.5, true, Al::C, rgba(0xFFFFFF, 1.0));
            hits.push((b, Act::NoteAsk));
            y += 116.0 + GAP;
        } else if list.is_empty() {
            let r = R::new(x, y, W, 84.0);
            card(r, rad, top, bot);
            g.glyph(0xEA8F, R::new(x, y + 12.0, W, 30.0), 20.0, g.fg2());
            g.text(t!("notes.empty"), R::new(x, y + 46.0, W, 20.0), 12.5, false, Al::C, g.fg2());
            y += 84.0 + GAP;
        }
        for v in groups(&list) {
            let key = group_key(v[0]).to_string();
            let open = v.len() > 1 && self.note_open.contains(&key);
            if open {
                g.text(&v[0].app, R::new(x + 14.0, y, W - 150.0, 28.0), 13.0, true, Al::L, g.fg());
                for (k, (t, a)) in [(t!("notes.clear"), Act::NoteDelMany(v.iter().map(|n| n.id).collect())), (t!("notes.collapse"), Act::NoteGroup(key.clone()))].into_iter().enumerate() {
                    let r = R::new(x + W - 60.0 - k as f32 * 62.0, y + 1.0, 56.0, 26.0);
                    card(r, 13.0, top, bot);
                    if over(r) { g.fill(r, 13.0, g.hover()); }
                    g.text(t, r, 12.0, false, Al::C, g.fg());
                    if let Some(q) = vis(r) { hits.push((q, a)); }
                }
                y += 28.0 + 8.0;
            }
            for (k, n) in v.iter().enumerate() {
                if k > 0 && !open { break; }
                let more = if open { 0 } else { v.len() - 1 };
                let body = self.lines(g, n, if more > 0 { 2 } else { 4 }, W - 82.0);
                let h = 48.0 + body.len() as f32 * 17.0 + if more > 0 { 20.0 } else { 0.0 } + if body.is_empty() { 8.0 } else { 6.0 };
                let r = R::new(x, y, W, h);
                let under = more.min(2) as f32;
                if y + h + 16.0 > top && y < bot {
                    // 叠在后面的卡片只露出下缘
                    for i in (1..=more.min(2)).rev() {
                        let (d, i) = (i as f32 * 12.0, i as f32);
                        let q = R::new(x + d, y + h - 24.0 + i * 7.0, W - 2.0 * d, 24.0);
                        g.clip(Some(R::new(0.0, y + h + (i - 1.0) * 7.0, W + 2.0 * M, 9.0)));
                        card(q, rad.min(12.0), top.max(y + h - 1.0), bot);
                        g.clip(None);
                    }
                    card(r, rad, top, bot);
                    let hv = over(r);
                    if hv { g.fill(r, rad, g.hover()); }
                    // 应用图标
                    let q = R::new(x + 14.0, y + 13.0, 38.0, 38.0);
                    if !dry {
                        match (self.icons.note(n.id), self.note_pic(n)) {
                            (Some((b, round)), _) => g.image_round(&b, q, if round { q.w / 2.0 } else { 9.0 }),
                            (_, Some(b)) => g.image(&b, q, 1.0),
                            _ if crate::update::own_note(n.id) => { g.fill(q, 9.0, g.accent); g.glyph(self.note_icon(n), q, 17.0, rgba(0xFFFFFF, 1.0)); }
                            _ => { g.fill(q, 9.0, g.track()); g.glyph(0xEA8F, q, 17.0, g.fg2()); }
                        }
                    }
                    let (tx, tw) = (x + 64.0, W - 82.0);
                    if let Some(q) = vis(r) { hits.push((q, if more > 0 { Act::NoteGroup(key.clone()) } else { Act::NoteOpen(n.id, n.aumid.clone()) })); }
                    g.text(&n.app, R::new(tx, y + 9.0, tw - 84.0, 16.0), 11.0, false, Al::L, g.fg2());
                    if hv && mac {
                        // macOS 15 标志性左上角圆形关闭徽章
                        let c = R::new(x + 6.0, y + 6.0, 20.0, 20.0);
                        let chov = c.has(mx, my);
                        let bg = if chov { rgba(0xFF453A, 1.0) } else if g.dark { rgba(0x3A3A3E, 0.94) } else { rgba(0xF5F5F7, 0.96) };
                        g.circle(c.x + 10.0, c.y + 10.0, 9.5, bg);
                        if !chov { g.stroke(c.inset(0.5), 9.5, if g.dark { rgba(0xFFFFFF, 0.22) } else { rgba(0x000000, 0.14) }, 0.8); }
                        crate::mac_icons::close_x(g, c, if chov { rgba(0xFFFFFF, 1.0) } else { g.fg() }, 1.4);
                        if let Some(q) = vis(c) { hits.push((q, if more > 0 { Act::NoteDelMany(v.iter().map(|n| n.id).collect()) } else { Act::NoteDel(n.id) })); }
                        g.text(&crate::popup::ago(n.time), R::new(x + W - 92.0, y + 9.0, 78.0, 16.0), 11.0, false, Al::R, g.fg2());
                    } else if hv {
                        let c = R::new(x + W - 34.0, y + 7.0, 22.0, 22.0);
                        g.fill(c, 11.0, if c.has(mx, my) { rgba(0xFF453A, 1.0) } else { g.track() });
                        g.glyph(0xE711, c, 8.5, if c.has(mx, my) { rgba(0xFFFFFF, 1.0) } else { g.fg() });
                        if let Some(q) = vis(c) { hits.push((q, if more > 0 { Act::NoteDelMany(v.iter().map(|n| n.id).collect()) } else { Act::NoteDel(n.id) })); }
                    } else { g.text(&ago(n.time), R::new(x + W - 100.0, y + 9.0, 84.0, 16.0), 11.0, false, Al::R, g.fg2()); }
                    g.text(&n.title, R::new(tx, y + 26.0, tw, 19.0), 13.0, true, Al::L, g.fg());
                    for (i, l) in body.iter().enumerate() { g.text(l, R::new(tx, y + 45.0 + i as f32 * 17.0, tw, 18.0), 12.5, false, Al::L, g.fg()); }
                    if more > 0 { g.text(&t!("notes.more", more), R::new(tx, y + h - 24.0, tw, 18.0), 11.0, false, Al::L, g.fg2()); }
                }
                y += h + under * 7.0 + GAP;
            }
        }
        g.clip(None);
        let used = y + p.scroll - GAP;
        let max = (used - bot).max(0.0);
        if max > 0.0 {
            let vh = bot - top;
            let k = vh / (vh + max);
            g.fill(R::new(M + W + 4.0, top + vh * (1.0 - k) * p.scroll / max, 4.0, vh * k), 2.0, g.fg2());
        }
        (W, used.min(bot) - M, max)
    }

    pub fn clock(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>) -> (f32, f32, f32) {
        let (mx, my) = p.mouse;
        let w = 330.0;
        let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        let k = t.wYear as i32 * 12 + t.wMonth as i32 - 1 + p.month;
        let (yr, mo) = (k.div_euclid(12), k.rem_euclid(12) + 1);
        let x0 = M + 18.0;
        let mut y = M + 16.0;
        // 今天
        g.text(&crate::config::fmt_time(t!("date.day"), &t), R::new(x0, y, 200.0, 30.0), 22.0, true, Al::L, g.fg());
        let lunar = self.cfg.lunar;
        let sub = if lunar { crate::config::fmt_time(" · {lunar}", &t) } else { String::new() };
        g.text(&(t!("date.year", t.wYear, tr(WEEK[t.wDayOfWeek as usize % 7])) + &sub), R::new(x0, y + 30.0, 200.0, 18.0), 12.0, false, Al::L, g.fg2());
        g.text(&crate::config::fmt_time("HH:mm", &t), R::new(M + w - 138.0, y, 120.0, 30.0), 22.0, false, Al::R, g.fg2());
        y += 58.0;
        g.fill(R::new(x0, y, w - 36.0, 1.0), 0.0, g.line());
        y += 10.0;
        g.text(&t!("date.month", yr, mo, tr(MONTHS[(mo as usize + 11) % 12])), R::new(x0, y, 160.0, 24.0), 14.0, true, Al::L, g.fg());
        for (i, (c, d)) in [(0xE76B, -1), (0xE76C, 1)].into_iter().enumerate() {
            let b = R::new(M + w - 74.0 + i as f32 * 30.0, y, 26.0, 24.0);
            if b.has(mx, my) { g.fill(b, 7.0, g.hover()); }
            g.glyph(c, b, 11.0, g.fg());
            hits.push((b, Act::Month(d)));
        }
        if p.month != 0 {
            let b = R::new(M + w - 122.0, y, 44.0, 24.0);
            if b.has(mx, my) { g.fill(b, 7.0, g.hover()); }
            g.text(t!("date.today"), b, 12.0, false, Al::C, g.accent);
            hits.push((b, Act::Month(-p.month)));
        }
        y += 32.0;
        let cw = (w - 36.0) / 7.0;
        let ws = week_start(self.cfg.week_sun);
        for i in 0..7 { g.text(tr(WEEK_SHORT[(i + ws) % 7]), R::new(x0 + i as f32 * cw, y, cw, 20.0), 11.0, true, Al::C, g.fg2()); }
        y += 22.0;
        let first = week_col(weekday(yr, mo, 1), ws);
        let n = days(yr, mo);
        let prev = { let k = k - 1; days(k.div_euclid(12), k.rem_euclid(12) + 1) };
        // 固定六行，翻月时面板高度不跳动
        let rh = if lunar { 40.0 } else { 30.0 };
        for c in 0..42 {
            let d = c - first + 1;
            let r = R::new(x0 + (c % 7) as f32 * cw, y + (c / 7) as f32 * rh, cw, rh - 2.0);
            let today = p.month == 0 && d == t.wDay as i32;
            if today { g.circle(r.x + cw / 2.0, r.y + r.h / 2.0, r.h / 2.0, rgba(0xFF3B30, 1.0)); }
            // 鼠标指着的那一天；登记一下这一格，鼠标换了格子才会重画
            hits.push((r, Act::None));
            if !today && r.has(mx, my) { g.fill(R::new(r.x + (cw - r.h) / 2.0, r.y, r.h, r.h), r.h / 2.0, g.hover()); }
            let (s, col) = if d < 1 { (prev + d, C { a: 0.25, ..g.fg() }) } else if d > n { (d - n, C { a: 0.25, ..g.fg() }) }
                else { (d, if today { rgba(0xFFFFFF, 1.0) } else if matches!((c as usize + ws) % 7, 0 | 6) { g.fg2() } else { g.fg() }) };
            if !lunar { g.text(&s.to_string(), r, 13.0, today, Al::C, col); continue; }
            g.text(&s.to_string(), R::new(r.x, r.y + 3.0, r.w, 18.0), 13.0, today, Al::C, col);
            // 前后两个月的格子按各自的年月换算
            let k = k + if d < 1 { -1 } else if d > n { 1 } else { 0 };
            let (t, fest) = crate::lunar::cell(k.div_euclid(12), k.rem_euclid(12) + 1, s);
            let c = if today { col } else if fest { C { a: col.a, ..g.accent } } else { C { a: col.a * 0.6, ..col } };
            g.text(&t, R::new(r.x, r.y + 20.0, r.w, 13.0), 9.5, false, Al::C, c);
        }
        (w, y + 6.0 * rh + 8.0 - M, 0.0)
    }
}

/// 日历第一列是星期几（0 = 周日）
pub fn week_start(sun: bool) -> usize { if sun { 0 } else { 1 } }
/// 星期 d（0 = 周日）排在第几列
pub fn week_col(d: i32, start: usize) -> i32 { (d + 7 - start as i32) % 7 }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn week_columns() {
        // 2026-12-27 是周日：周一开头时在最后一列，周日开头时在第一列
        let d = weekday(2026, 12, 27);
        assert_eq!((week_col(d, week_start(false)), week_col(d, week_start(true))), (6, 0));
        // 周一开头和原来的算法一致
        for d in 0..7 { assert_eq!((week_col(d, 1), week_col(d, 0)), ((d + 6) % 7, d)); }
    }
    fn n(id: u32, app: &str, aumid: &str) -> Note { Note { id, app: app.into(), aumid: aumid.into(), title: String::new(), body: String::new(), time: -(id as i64) } }
    #[test]
    fn grouping() {
        let v = [n(1, "微信", "wx"), n(2, "邮件", "mail"), n(3, "微信", "wx"), n(4, "老程序", ""), n(5, "另一个", "")];
        let ids: Vec<Vec<u32>> = groups(&v).iter().map(|g| g.iter().map(|n| n.id).collect()).collect();
        assert_eq!(ids, [vec![1, 3], vec![2], vec![4], vec![5]]);
    }
    #[test]
    fn wrapping() {
        let w = |s: &str, max, n: usize| wrap(s, max, n as f32, |s| s.chars().count() as f32);
        assert_eq!(w("一二三四五", 4, 2), ["一二", "三四", "五"]);
        // 最后一行保留全部剩余文字
        assert_eq!(w("一二三四五", 2, 2), ["一二", "三四五"]);
        assert_eq!(w("hello big world", 4, 11), ["hello big", "world"]);
        assert_eq!(w("甲\n\n乙", 4, 9), ["甲", "乙"]);
        assert!(w("", 4, 9).is_empty());
        // 宽度小于一个字也不会死循环
        assert_eq!(w("一二", 4, 0), ["一", "二"]);
    }
}
