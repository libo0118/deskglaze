//! macOS 26/27 (SF Symbols 风格) 顶栏与控制中心 Direct2D 矢量图标。
//! 所有图标均为纯矢量路径 + 圆角描边，任意 DPI 下边缘锐利，且自动跟随顶栏前景色黑白反色。
use crate::gfx::*;
use crate::sys::Net;
use windows::core::Interface;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows_numerics::Vector2;

fn make_path(g: &Gfx, build: impl FnOnce(&ID2D1GeometrySink)) -> Option<ID2D1Geometry> {
    unsafe {
        let p = g.d2d().CreatePathGeometry().ok()?;
        let s = p.Open().ok()?;
        build(&s);
        let _ = s.Close();
        p.cast().ok()
    }
}

fn fill_poly(g: &Gfx, pts: &[(f32, f32)], c: C) {
    if pts.len() < 3 { return; }
    if let Some(p) = make_path(g, |s| unsafe {
        s.BeginFigure(Vector2 { X: pts[0].0, Y: pts[0].1 }, D2D1_FIGURE_BEGIN_FILLED);
        for &(x, y) in &pts[1..] { s.AddLine(Vector2 { X: x, Y: y }); }
        s.EndFigure(D2D1_FIGURE_END_CLOSED);
    }) {
        g.path(&p, c);
    }
}

fn stroke_poly_round(g: &Gfx, pts: &[(f32, f32)], closed: bool, c: C, w: f32) {
    if pts.len() < 2 { return; }
    if let Some(p) = make_path(g, |s| unsafe {
        s.BeginFigure(Vector2 { X: pts[0].0, Y: pts[0].1 }, D2D1_FIGURE_BEGIN_HOLLOW);
        for &(x, y) in &pts[1..] { s.AddLine(Vector2 { X: x, Y: y }); }
        s.EndFigure(if closed { D2D1_FIGURE_END_CLOSED } else { D2D1_FIGURE_END_OPEN });
    }) {
        g.stroke_path_round(&p, c, w);
    }
}

/// 经典苹果标志（24x24 归一化路径映射到以 (cx, cy) 为中心、高度约为 size）
pub fn apple(g: &Gfx, cx: f32, cy: f32, size: f32, c: C) {
    if g.dry.get() { return; }
    let k = size / 24.0;
    let p = |x: f32, y: f32| Vector2 { X: cx + (x - 12.0) * k, Y: cy + (y - 12.3) * k };
    let path = make_path(g, |s| unsafe {
        // 右上斜叶
        s.BeginFigure(p(12.2, 6.2), D2D1_FIGURE_BEGIN_FILLED);
        s.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(12.1, 3.7), point2: p(13.9, 1.5), point3: p(16.6, 1.3) });
        s.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(16.8, 3.9), point2: p(14.8, 6.1), point3: p(12.2, 6.2) });
        s.EndFigure(D2D1_FIGURE_END_CLOSED);

        // 果身与右侧缺口
        s.BeginFigure(p(18.7, 13.0), D2D1_FIGURE_BEGIN_FILLED);
        s.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(18.7, 10.6), point2: p(20.6, 9.4), point3: p(20.7, 9.3) });
        s.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(19.6, 7.6), point2: p(17.8, 7.3), point3: p(17.1, 7.2) });
        s.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(15.6, 7.1), point2: p(14.0, 8.2), point3: p(13.2, 8.2) });
        s.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(12.4, 8.2), point2: p(11.1, 7.2), point3: p(9.7, 7.2) });
        s.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(7.9, 7.2), point2: p(6.1, 8.3), point3: p(5.1, 10.1) });
        s.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(3.1, 13.5), point2: p(4.6, 18.7), point3: p(6.5, 21.4) });
        s.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(7.4, 22.8), point2: p(8.6, 24.3), point3: p(10.1, 24.2) });
        s.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(11.5, 24.1), point2: p(12.1, 23.2), point3: p(13.7, 23.2) });
        s.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(15.3, 23.2), point2: p(15.8, 24.2), point3: p(17.3, 24.2) });
        s.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(18.9, 24.2), point2: p(19.9, 22.8), point3: p(20.8, 21.4) });
        s.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(21.9, 19.7), point2: p(22.4, 18.1), point3: p(22.4, 18.0) });
        s.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(22.3, 17.9), point2: p(18.7, 16.5), point3: p(18.7, 13.0) });
        s.EndFigure(D2D1_FIGURE_END_CLOSED);
    });
    if let Some(path) = path { g.path(&path, c); }
}

/// macOS SF Symbols `wifi` / `wifi.slash` / `network`（有线）
pub fn wifi(g: &Gfx, r: R, net: Net, c: C) {
    if g.dry.get() { return; }
    let s = r.w.min(r.h).max(10.0);
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let sw = (s * 0.115).max(1.25);
    match net {
        Net::Wired => {
            let rad = s * 0.38;
            let sw = (s * 0.085).max(1.05);
            g.stroke(R::new(cx - rad, cy - rad, rad * 2.0, rad * 2.0), rad, c, sw);
            g.line_round(cx - rad + sw * 0.4, cy, cx + rad - sw * 0.4, cy, c, sw);
            // 经线：左右两条椭圆弧
            if let Some(p) = make_path(g, |sink| unsafe {
                let er = rad * 0.46;
                sink.BeginFigure(Vector2 { X: cx, Y: cy - rad }, D2D1_FIGURE_BEGIN_HOLLOW);
                sink.AddArc(&D2D1_ARC_SEGMENT {
                    point: Vector2 { X: cx, Y: cy + rad },
                    size: D2D_SIZE_F { width: er, height: rad },
                    rotationAngle: 0.0,
                    sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                    arcSize: D2D1_ARC_SIZE_SMALL,
                });
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
                sink.BeginFigure(Vector2 { X: cx, Y: cy - rad }, D2D1_FIGURE_BEGIN_HOLLOW);
                sink.AddArc(&D2D1_ARC_SEGMENT {
                    point: Vector2 { X: cx, Y: cy + rad },
                    size: D2D_SIZE_F { width: er, height: rad },
                    rotationAngle: 0.0,
                    sweepDirection: D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
                    arcSize: D2D1_ARC_SIZE_SMALL,
                });
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
            }) {
                g.stroke_path_round(&p, c, sw * 0.92);
            }
        }
        Net::Wifi | Net::Off => {
            let oy = cy + s * 0.29;
            let dim = if net == Net::Off { C { a: c.a * 0.34, ..c } } else { c };
            // 3 条同心圆角弧（-44°..+44° 相对正上方 -90°）
            for f in [0.27f32, 0.48, 0.69] {
                g.arc_round(cx, oy, s * f, -134.0, -46.0, dim, sw);
            }
            g.circle(cx, oy - s * 0.01, (s * 0.09).max(1.2), dim);
            if net == Net::Off {
                let d = s * 0.34;
                g.line_round(cx - d, cy - d, cx + d, cy + d, c, sw);
            }
        }
    }
}

/// macOS SF Symbols `speaker.wave.*` / `speaker.slash.fill`
pub fn volume(g: &Gfx, r: R, vol: Option<(f32, bool)>, c: C) {
    if g.dry.get() { return; }
    let s = r.w.min(r.h).max(10.0);
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let sw = (s * 0.105).max(1.15);
    let (level, muted) = match vol {
        None | Some((_, true)) => (0.0, true),
        Some((v, false)) => (v, false),
    };
    // 喇叭主体略偏左，给右侧声波留空间
    let ox = cx - s * 0.06;
    let body = [
        (ox - s * 0.34, cy - s * 0.13),
        (ox - s * 0.17, cy - s * 0.13),
        (ox + s * 0.02, cy - s * 0.30),
        (ox + s * 0.02, cy + s * 0.30),
        (ox - s * 0.17, cy + s * 0.13),
        (ox - s * 0.34, cy + s * 0.13),
    ];
    let body_c = if muted { C { a: c.a * 0.55, ..c } } else { c };
    fill_poly(g, &body, body_c);
    if muted {
        let d = s * 0.33;
        g.line_round(cx - d * 0.9, cy - d, cx + d, cy + d * 0.92, c, sw);
        return;
    }
    let waves = if level <= 0.005 { 0 } else if level < 0.34 { 1 } else if level < 0.67 { 2 } else { 3 };
    for i in 0..3 {
        let rad = s * (0.17 + i as f32 * 0.145);
        let col = if i < waves { c } else { C { a: c.a * 0.24, ..c } };
        g.arc_round(ox + s * 0.01, cy, rad, -38.0, 38.0, col, sw * 0.92);
    }
}

/// macOS 26/27 控制中心标志性双胶囊开关图标
pub fn control(g: &Gfx, r: R, c: C) {
    if g.dry.get() { return; }
    let s = r.w.min(r.h).max(10.0);
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let pw = s * 0.84;
    let ph = s * 0.34;
    let rad = ph / 2.0;
    let sw = (s * 0.082).max(1.0);
    let gap = s * 0.10;
    let x = cx - pw / 2.0;

    // 上排：描边胶囊 + 右侧实心圆点
    let top = R::new(x, cy - gap / 2.0 - ph, pw, ph);
    g.stroke(top.inset(sw / 2.0), rad - sw / 2.0, c, sw);
    g.circle(top.x + top.w - ph / 2.0, top.y + ph / 2.0, (ph * 0.32).max(1.2), c);

    // 下排：实心胶囊 + 左侧微亮圆点（模拟 macOS 开关对比）
    let bot = R::new(x, cy + gap / 2.0, pw, ph);
    g.fill(bot, rad, C { a: c.a * 0.26, ..c });
    g.stroke(bot.inset(sw / 2.0), rad - sw / 2.0, c, sw);
    g.circle(bot.x + ph / 2.0, bot.y + ph / 2.0, (ph * 0.38).max(1.4), c);
}

/// 通知铃铛 / 勿扰弯月（macOS SF Symbols `bell.fill` / `moon.fill`）
pub fn bell(g: &Gfx, r: R, dnd: bool, c: C) {
    if g.dry.get() { return; }
    let s = r.w.min(r.h).max(10.0);
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    if dnd {
        moon(g, cx, cy, s * 0.78, c);
        return;
    }
    let k = s / 20.0;
    let p = |x: f32, y: f32| Vector2 { X: cx + (x - 10.0) * k, Y: cy + (y - 10.0) * k };
    if let Some(path) = make_path(g, |sink| unsafe {
        sink.BeginFigure(p(10.0, 2.2), D2D1_FIGURE_BEGIN_FILLED);
        sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(13.4, 2.2), point2: p(15.2, 4.9), point3: p(15.2, 8.2) });
        sink.AddLine(p(15.2, 11.4));
        sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(15.2, 12.7), point2: p(16.1, 13.7), point3: p(16.8, 14.3) });
        sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(17.1, 14.6), point2: p(16.9, 15.1), point3: p(16.4, 15.1) });
        sink.AddLine(p(3.6, 15.1));
        sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(3.1, 15.1), point2: p(2.9, 14.6), point3: p(3.2, 14.3) });
        sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(3.9, 13.7), point2: p(4.8, 12.7), point3: p(4.8, 11.4) });
        sink.AddLine(p(4.8, 8.2));
        sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(4.8, 4.9), point2: p(6.6, 2.2), point3: p(10.0, 2.2) });
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
    }) {
        g.path(&path, c);
    }
    // 顶部小圆钮与底部铃舌
    g.circle(cx, cy - s * 0.40, (s * 0.065).max(0.8), c);
    g.arc_round(cx, cy + s * 0.28, s * 0.10, 15.0, 165.0, c, (s * 0.095).max(1.0));
}

pub fn moon(g: &Gfx, cx: f32, cy: f32, size: f32, c: C) {
    let k = size / 20.0;
    let p = |x: f32, y: f32| Vector2 { X: cx + (x - 10.0) * k, Y: cy + (y - 10.0) * k };
    if let Some(path) = make_path(g, |sink| unsafe {
        sink.BeginFigure(p(12.2, 2.4), D2D1_FIGURE_BEGIN_FILLED);
        sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(6.8, 2.6), point2: p(2.6, 7.0), point3: p(2.8, 12.4) });
        sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(3.0, 16.9), point2: p(6.9, 20.4), point3: p(11.6, 20.0) });
        sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(15.2, 19.7), point2: p(18.0, 17.3), point3: p(19.0, 14.2) });
        sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(14.5, 15.0), point2: p(10.0, 12.4), point3: p(9.7, 7.8) });
        sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(9.6, 5.7), point2: p(10.6, 3.8), point3: p(12.2, 2.4) });
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
    }) {
        g.path(&path, c);
    }
}

/// 闪电矢量路径
pub fn bolt(g: &Gfx, cx: f32, cy: f32, h: f32, c: C) {
    if g.dry.get() { return; }
    let k = h / 14.0;
    let pts = [
        (cx + 1.1 * k, cy - 6.6 * k),
        (cx - 4.0 * k, cy + 0.7 * k),
        (cx - 0.1 * k, cy + 0.7 * k),
        (cx - 1.3 * k, cy + 6.6 * k),
        (cx + 4.0 * k, cy - 0.8 * k),
        (cx + 0.1 * k, cy - 0.8 * k),
    ];
    fill_poly(g, &pts, c);
}

/// macOS 顶栏单色电池（仅低电量未充电时变红，充电闪电用对比镂空描边）
pub fn battery(g: &Gfx, x: f32, cy: f32, p: u8, ac: bool) {
    if g.dry.get() { return; }
    let fg = g.fg();
    let rim = C { a: fg.a * 0.48, ..fg };
    let r = R::new(x, cy - 6.0, 24.5, 12.0);
    g.stroke(r.inset(0.5), 3.4, rim, 1.1);
    g.fill(R::new(x + 25.4, cy - 2.0, 1.7, 4.0), 0.85, rim);
    let fill_w = (20.5 * (p.min(100) as f32 / 100.0)).max(if p > 0 { 2.0 } else { 0.0 });
    let fill_col = if !ac && p <= 20 { rgba(0xFF453A, 1.0) } else { fg };
    g.fill(R::new(x + 2.0, cy - 4.0, fill_w, 8.0), 1.8, fill_col);
    if ac {
        let bx = x + 12.25;
        let halo = if g.lit() { rgba(0x000000, 0.78) } else { rgba(0xFFFFFF, 0.88) };
        bolt(g, bx, cy, 11.4, halo);
        bolt(g, bx, cy, 9.2, fg);
    }
}

/// 托盘展开圆角小箭头 `⌄`
pub fn more(g: &Gfx, r: R, c: C) {
    if g.dry.get() { return; }
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let dx = 4.2;
    let dy = 2.3;
    stroke_poly_round(g, &[(cx - dx, cy - dy * 0.7), (cx, cy + dy), (cx + dx, cy - dy * 0.7)], false, c, 1.35);
}

/// macOS 输入法紧凑圆角边框键帽（高度对齐电池与 Wi-Fi）
pub fn ime_badge(g: &Gfx, s: &str, r: R, size: f32, c: C) {
    if g.dry.get() { return; }
    let fs = (size - 1.5).clamp(9.0, 10.5);
    let tw = g.width(s, fs, true);
    let bw = (tw + 6.5).max(16.0).min(r.w - 4.0);
    let bh = 13.5f32.min(r.h - 10.0);
    let q = R::new(r.x + (r.w - bw) / 2.0, r.y + (r.h - bh) / 2.0, bw, bh);
    g.stroke(q.inset(0.5), 3.0, C { a: c.a * 0.78, ..c }, 1.0);
    g.text(s, R::new(q.x, q.y - 0.3, q.w, q.h), fs, true, Al::C, c);
}

/// macOS SF Symbols `gauge` 速率仪表盘（用于 AgentSpeed tok/s 插件）
pub fn gauge(g: &Gfx, r: R, c: C) {
    if g.dry.get() { return; }
    let s = r.w.min(r.h).max(10.0);
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0 + s * 0.05);
    let rad = s * 0.39;
    let sw = (s * 0.105).max(1.2);
    // 240° 圆角外弧（左下 150° → 上 → 右下 390°）
    g.arc_round(cx, cy, rad, 150.0, 390.0, c, sw);
    // 指针指向右上方
    let ang = (-36.0f32).to_radians();
    g.line_round(cx, cy, cx + rad * 0.68 * ang.cos(), cy + rad * 0.68 * ang.sin(), c, sw * 0.92);
    g.circle(cx, cy, (s * 0.10).max(1.2), c);
}

fn sparkle(g: &Gfx, cx: f32, cy: f32, size: f32, c: C) {
    let r = size * 0.42;
    let k = r * 0.24;
    if let Some(p) = make_path(g, |s| unsafe {
        s.BeginFigure(Vector2 { X: cx, Y: cy - r }, D2D1_FIGURE_BEGIN_FILLED);
        s.AddBezier(&D2D1_BEZIER_SEGMENT { point1: Vector2 { X: cx + k * 0.4, Y: cy - k }, point2: Vector2 { X: cx + k, Y: cy - k * 0.4 }, point3: Vector2 { X: cx + r, Y: cy } });
        s.AddBezier(&D2D1_BEZIER_SEGMENT { point1: Vector2 { X: cx + k, Y: cy + k * 0.4 }, point2: Vector2 { X: cx + k * 0.4, Y: cy + k }, point3: Vector2 { X: cx, Y: cy + r } });
        s.AddBezier(&D2D1_BEZIER_SEGMENT { point1: Vector2 { X: cx - k * 0.4, Y: cy + k }, point2: Vector2 { X: cx - k, Y: cy + k * 0.4 }, point3: Vector2 { X: cx - r, Y: cy } });
        s.AddBezier(&D2D1_BEZIER_SEGMENT { point1: Vector2 { X: cx - k, Y: cy - k * 0.4 }, point2: Vector2 { X: cx - k * 0.4, Y: cy - k }, point3: Vector2 { X: cx, Y: cy - r } });
        s.EndFigure(D2D1_FIGURE_END_CLOSED);
    }) { g.path(&p, c); }
}

fn bluetooth(g: &Gfx, r: R, c: C) {
    let s = r.w.min(r.h).max(10.0);
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let sw = (s * 0.088).max(1.1);
    let (h, w) = (s * 0.36, s * 0.22);
    stroke_poly_round(g, &[
        (cx - w, cy - h * 0.42),
        (cx + w, cy + h * 0.44),
        (cx, cy + h),
        (cx, cy - h),
        (cx + w, cy - h * 0.44),
        (cx - w, cy + h * 0.42),
    ], false, c, sw);
}

pub fn sun(g: &Gfx, r: R, c: C) {
    let s = r.w.min(r.h).max(10.0);
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let sw = (s * 0.085).max(1.0);
    g.circle(cx, cy, s * 0.19, c);
    for i in 0..8 {
        let a = i as f32 * std::f32::consts::FRAC_PI_4;
        g.line_round(cx + s * 0.29 * a.cos(), cy + s * 0.29 * a.sin(), cx + s * 0.41 * a.cos(), cy + s * 0.41 * a.sin(), c, sw);
    }
}

fn power_sym(g: &Gfx, r: R, c: C) {
    let s = r.w.min(r.h).max(10.0);
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let sw = (s * 0.092).max(1.1);
    g.arc_round(cx, cy + s * 0.03, s * 0.31, -55.0, 235.0, c, sw);
    g.line_round(cx, cy - s * 0.36, cx, cy - s * 0.02, c, sw);
}

pub fn lock_sym(g: &Gfx, r: R, c: C) {
    let s = r.w.min(r.h).max(10.0);
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let sw = (s * 0.09).max(1.1);
    g.arc_round(cx, cy - s * 0.08, s * 0.18, 180.0, 360.0, c, sw);
    g.fill(R::new(cx - s * 0.29, cy - s * 0.04, s * 0.58, s * 0.42), s * 0.10, c);
}

fn pulse(g: &Gfx, r: R, c: C) {
    let s = r.w.min(r.h).max(10.0);
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let sw = (s * 0.09).max(1.1);
    stroke_poly_round(g, &[
        (cx - s * 0.42, cy + s * 0.04),
        (cx - s * 0.20, cy + s * 0.04),
        (cx - s * 0.08, cy - s * 0.28),
        (cx + s * 0.06, cy + s * 0.30),
        (cx + s * 0.18, cy - s * 0.04),
        (cx + s * 0.42, cy - s * 0.04),
    ], false, c, sw);
}

fn terminal_sym(g: &Gfx, r: R, c: C) {
    let s = r.w.min(r.h).max(10.0);
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let sw = (s * 0.082).max(1.0);
    g.stroke(R::new(cx - s * 0.40, cy - s * 0.30, s * 0.80, s * 0.60), s * 0.12, c, sw);
    stroke_poly_round(g, &[
        (cx - s * 0.22, cy - s * 0.11),
        (cx - s * 0.07, cy),
        (cx - s * 0.22, cy + s * 0.11),
    ], false, c, sw);
    g.line_round(cx + s * 0.02, cy + s * 0.11, cx + s * 0.21, cy + s * 0.11, c, sw);
}

fn folder_sym(g: &Gfx, r: R, c: C) {
    let s = r.w.min(r.h).max(10.0);
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let sw = (s * 0.085).max(1.0);
    let pts = [
        (cx - s * 0.38, cy - s * 0.24),
        (cx - s * 0.10, cy - s * 0.24),
        (cx - s * 0.01, cy - s * 0.13),
        (cx + s * 0.38, cy - s * 0.13),
        (cx + s * 0.38, cy + s * 0.27),
        (cx - s * 0.38, cy + s * 0.27),
    ];
    stroke_poly_round(g, &pts, true, c, sw);
}

fn camera_sym(g: &Gfx, r: R, c: C) {
    let s = r.w.min(r.h).max(10.0);
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let sw = (s * 0.082).max(1.0);
    g.stroke(R::new(cx - s * 0.38, cy - s * 0.20, s * 0.76, s * 0.48), s * 0.10, c, sw);
    g.stroke(R::new(cx - s * 0.14, cy - s * 0.09, s * 0.28, s * 0.28), s * 0.14, c, sw);
    g.fill(R::new(cx - s * 0.12, cy - s * 0.29, s * 0.24, s * 0.10), s * 0.04, c);
}

fn cpu_sym(g: &Gfx, r: R, c: C) {
    let s = r.w.min(r.h).max(10.0);
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let sw = (s * 0.082).max(1.0);
    g.stroke(R::new(cx - s * 0.27, cy - s * 0.27, s * 0.54, s * 0.54), s * 0.10, c, sw);
    g.fill(R::new(cx - s * 0.12, cy - s * 0.12, s * 0.24, s * 0.24), s * 0.04, c);
    for d in [-0.14f32, 0.14] {
        g.line_round(cx + d * s, cy - s * 0.40, cx + d * s, cy - s * 0.29, c, sw);
        g.line_round(cx + d * s, cy + s * 0.29, cx + d * s, cy + s * 0.40, c, sw);
        g.line_round(cx - s * 0.40, cy + d * s, cx - s * 0.29, cy + d * s, c, sw);
        g.line_round(cx + s * 0.29, cy + d * s, cx + s * 0.40, cy + d * s, c, sw);
    }
}

fn globe_sym(g: &Gfx, r: R, c: C) {
    let s = r.w.min(r.h).max(10.0);
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let rad = s * 0.39;
    let sw = (s * 0.078).max(1.0);
    g.stroke(R::new(cx - rad, cy - rad, rad * 2.0, rad * 2.0), rad, c, sw);
    g.stroke(R::new(cx - rad * 0.48, cy - rad, rad * 0.96, rad * 2.0), rad * 0.48, c, sw * 0.9);
    g.line_round(cx - rad * 0.94, cy, cx + rad * 0.94, cy, c, sw * 0.9);
}

fn gear_sym(g: &Gfx, r: R, c: C) {
    let s = r.w.min(r.h).max(10.0);
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let sw = (s * 0.088).max(1.1);
    let ro = s * 0.28;
    let ri = s * 0.13;
    g.stroke(R::new(cx - ro, cy - ro, ro * 2.0, ro * 2.0), ro, c, sw);
    g.stroke(R::new(cx - ri, cy - ri, ri * 2.0, ri * 2.0), ri, c, sw * 0.85);
    for i in 0..8 {
        let a = i as f32 * std::f32::consts::FRAC_PI_4;
        g.line_round(cx + s * 0.30 * a.cos(), cy + s * 0.30 * a.sin(), cx + s * 0.41 * a.cos(), cy + s * 0.41 * a.sin(), c, sw * 1.15);
    }
}

fn task_sym(g: &Gfx, r: R, c: C) {
    let s = r.w.min(r.h).max(10.0);
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let sw = (s * 0.082).max(1.0);
    g.stroke(R::new(cx - s * 0.39, cy - s * 0.31, s * 0.78, s * 0.62), s * 0.13, c, sw);
    for dy in [-0.12f32, 0.02, 0.16] {
        let y = cy + dy * s;
        g.circle(cx - s * 0.21, y, (s * 0.045).max(0.9), c);
        g.line_round(cx - s * 0.08, y, cx + s * 0.22, y, c, sw * 0.95);
    }
}

fn desk_sym(g: &Gfx, r: R, c: C) {
    let s = r.w.min(r.h).max(10.0);
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let sw = (s * 0.082).max(1.0);
    g.stroke(R::new(cx - s * 0.40, cy - s * 0.29, s * 0.80, s * 0.58), s * 0.11, c, sw);
    g.line_round(cx - s * 0.38, cy - s * 0.12, cx + s * 0.38, cy - s * 0.12, c, sw * 0.85);
}

fn record_sym(g: &Gfx, r: R, c: C) {
    let s = r.w.min(r.h).max(10.0);
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let sw = (s * 0.085).max(1.0);
    let ro = s * 0.36;
    g.stroke(R::new(cx - ro, cy - ro, ro * 2.0, ro * 2.0), ro, c, sw);
    g.circle(cx, cy, s * 0.18, c);
}

fn cast_sym(g: &Gfx, r: R, c: C) {
    let s = r.w.min(r.h).max(10.0);
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let sw = (s * 0.082).max(1.0);
    g.stroke(R::new(cx - s * 0.38, cy - s * 0.30, s * 0.76, s * 0.48), s * 0.10, c, sw);
    fill_poly(g, &[(cx, cy + s * 0.14), (cx - s * 0.20, cy + s * 0.36), (cx + s * 0.20, cy + s * 0.36)], c);
}

fn clip_sym(g: &Gfx, r: R, c: C) {
    let s = r.w.min(r.h).max(10.0);
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let sw = (s * 0.082).max(1.0);
    g.stroke(R::new(cx - s * 0.29, cy - s * 0.28, s * 0.58, s * 0.66), s * 0.10, c, sw);
    g.fill(R::new(cx - s * 0.14, cy - s * 0.36, s * 0.28, s * 0.13), s * 0.05, c);
}

fn calc_sym(g: &Gfx, r: R, c: C) {
    let s = r.w.min(r.h).max(10.0);
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let sw = (s * 0.082).max(1.0);
    g.stroke(R::new(cx - s * 0.30, cy - s * 0.36, s * 0.60, s * 0.72), s * 0.10, c, sw);
    g.fill(R::new(cx - s * 0.18, cy - s * 0.24, s * 0.36, s * 0.13), s * 0.03, c);
    for row in 0..2 {
        for col in 0..3 {
            let x = cx - s * 0.14 + col as f32 * s * 0.14;
            let y = cy + s * 0.03 + row as f32 * s * 0.15;
            g.circle(x, y, (s * 0.045).max(0.9), c);
        }
    }
}

/// 「关于本机」顶部居中 MacBook 矢量插画（圆角黑边屏幕 + Sequoia 蓝青渐变壁纸 + 金属底座）
pub fn mac_device(g: &Gfx, r: R, dark: bool) {
    if g.dry.get() { return; }
    let screen_w = r.w * 0.78;
    let screen_h = r.h * 0.80;
    let sx = r.x + (r.w - screen_w) / 2.0;
    let sy = r.y + 1.0;
    let outer = R::new(sx, sy, screen_w, screen_h);
    // 轻微底部投影
    g.fill(R::new(r.x + 6.0, sy + screen_h + 4.5, r.w - 12.0, 5.0), 2.5, rgba(0x000000, if dark { 0.36 } else { 0.14 }));
    // 金属外框 + 黑色屏幕边框
    g.fill(outer, 7.0, if dark { rgba(0x525258, 1.0) } else { rgba(0xB8BCC4, 1.0) });
    let bezel = outer.inset(1.2);
    g.fill(bezel, 5.8, rgba(0x111216, 1.0));
    // 屏幕内部 macOS 15 蓝紫青渐变壁纸
    let lcd = bezel.inset(3.2);
    g.wash(lcd, 3.0, &[rgba(0x1B4FD8, 1.0), rgba(0x2886E5, 1.0), rgba(0x3EC8C8, 1.0)]);
    // 屏幕柔光高光带
    g.fill(R::new(lcd.x + lcd.w * 0.12, lcd.y + lcd.h * 0.14, lcd.w * 0.76, lcd.h * 0.44), lcd.h * 0.22, rgba(0xFFFFFF, 0.14));
    g.circle(lcd.x + lcd.w * 0.74, lcd.y + lcd.h * 0.68, lcd.h * 0.26, rgba(0x7C4DFF, 0.28));
    // 顶部微刘海 / 摄像头圆点
    let nw = 14.0;
    g.fill(R::new(sx + (screen_w - nw) / 2.0, bezel.y, nw, 4.0), 1.5, rgba(0x111216, 1.0));
    g.circle(sx + screen_w / 2.0, bezel.y + 2.0, 0.9, rgba(0x4A5568, 0.9));
    // 底部纤薄铝合金机身 + 居中开合凹槽
    let base = R::new(r.x + 2.0, sy + screen_h - 0.5, r.w - 4.0, 6.2);
    let base_cols = if dark { [rgba(0x8E929B, 1.0), rgba(0x5A5E66, 1.0)] } else { [rgba(0xE8EBF0, 1.0), rgba(0xB8BDC6, 1.0)] };
    g.wash(base, 2.8, &base_cols);
    g.stroke(base.inset(0.4), 2.4, rgba(0xFFFFFF, if dark { 0.22 } else { 0.65 }), 0.7);
    let lip = R::new(r.x + (r.w - 18.0) / 2.0, base.y, 18.0, 2.3);
    g.fill(lip, 1.1, if dark { rgba(0x383B42, 0.85) } else { rgba(0x9AA0AA, 0.75) });
}


/// Wi-Fi 分级信号扇弧（1..=4 格），用于控制中心 Wi-Fi 二级列表
pub fn wifi_bars(g: &Gfx, r: R, bars: u8, c: C) {
    if g.dry.get() { return; }
    let s = r.w.min(r.h);
    let cx = r.x + r.w / 2.0;
    let cy = r.y + r.h / 2.0 + s * 0.30;
    let sw = (s * 0.115).clamp(1.25, 2.2);
    let dim = C { a: c.a * 0.28, ..c };
    let lvl = bars.clamp(1, 4);
    g.circle(cx, cy, (s * 0.088).max(1.1), c);
    g.arc_round(cx, cy, s * 0.25, -135.0, -45.0, if lvl >= 2 { c } else { dim }, sw);
    g.arc_round(cx, cy, s * 0.44, -135.0, -45.0, if lvl >= 3 { c } else { dim }, sw);
    g.arc_round(cx, cy, s * 0.63, -135.0, -45.0, if lvl >= 4 { c } else { dim }, sw);
}

/// 精致 SF 风格圆头左箭头（子面板返回按钮）
pub fn chevron_left(g: &Gfx, r: R, c: C) {
    if g.dry.get() { return; }
    let s = r.w.min(r.h);
    let cx = r.x + r.w / 2.0;
    let cy = r.y + r.h / 2.0;
    let sw = (s * 0.13).clamp(1.4, 2.2);
    stroke_poly_round(g, &[
        (cx + s * 0.14, cy - s * 0.28),
        (cx - s * 0.16, cy),
        (cx + s * 0.14, cy + s * 0.28),
    ], false, c, sw);
}

/// 精致矢量关闭叉号（用于通知横幅与通知中心悬浮圆形关闭按钮）
pub fn close_x(g: &Gfx, r: R, c: C, w: f32) {
    if g.dry.get() { return; }
    let s = r.w.min(r.h) * 0.26;
    let cx = r.x + r.w / 2.0;
    let cy = r.y + r.h / 2.0;
    g.line_round(cx - s, cy - s, cx + s, cy + s, c, w);
    g.line_round(cx + s, cy - s, cx - s, cy + s, c, w);
}

/// 通知中心「电池环形小组件」专用设备小图标（本机/鼠标/耳机/键盘/手柄）
pub fn gear_kind(g: &Gfx, kind: crate::gear::Kind, r: R, c: C) {
    if g.dry.get() { return; }
    let s = r.w.min(r.h);
    let cx = r.x + r.w / 2.0;
    let cy = r.y + r.h / 2.0;
    let sw = (s * 0.10).clamp(1.2, 1.8);
    match kind {
        crate::gear::Kind::Auto => {
            // 笔记本电脑简笔轮廓
            let w = s * 0.68;
            let h = s * 0.46;
            g.stroke(R::new(cx - w / 2.0, cy - h / 2.0 - s * 0.05, w, h), (s * 0.08).max(1.5), c, sw);
            g.line_round(cx - w * 0.62, cy + h / 2.0 + s * 0.08, cx + w * 0.62, cy + h / 2.0 + s * 0.08, c, sw * 1.15);
        }
        crate::gear::Kind::Mouse => {
            let w = s * 0.44;
            let h = s * 0.68;
            g.stroke(R::new(cx - w / 2.0, cy - h / 2.0, w, h), w / 2.0, c, sw);
            g.line_round(cx, cy - h * 0.26, cx, cy - h * 0.04, c, sw);
        }
        crate::gear::Kind::Headset => {
            g.arc_round(cx, cy + s * 0.04, s * 0.30, -180.0, 0.0, c, sw);
            let ew = s * 0.15;
            let eh = s * 0.28;
            g.fill(R::new(cx - s * 0.36, cy + s * 0.02, ew, eh), ew / 2.0, c);
            g.fill(R::new(cx + s * 0.36 - ew, cy + s * 0.02, ew, eh), ew / 2.0, c);
        }
        crate::gear::Kind::Keyboard => {
            let w = s * 0.72;
            let h = s * 0.44;
            g.stroke(R::new(cx - w / 2.0, cy - h / 2.0, w, h), (s * 0.09).max(1.5), c, sw);
            for i in -1..=1 {
                g.circle(cx + i as f32 * s * 0.16, cy - s * 0.06, (s * 0.04).max(0.8), c);
            }
            g.line_round(cx - s * 0.16, cy + s * 0.09, cx + s * 0.16, cy + s * 0.09, c, sw);
        }
        crate::gear::Kind::Gamepad => {
            let w = s * 0.72;
            let h = s * 0.46;
            g.stroke(R::new(cx - w / 2.0, cy - h / 2.0, w, h), h / 2.0, c, sw);
            g.line_round(cx - s * 0.18, cy, cx - s * 0.08, cy, c, sw);
            g.line_round(cx - s * 0.13, cy - s * 0.05, cx - s * 0.13, cy + s * 0.05, c, sw);
            g.circle(cx + s * 0.13, cy - s * 0.04, (s * 0.045).max(0.9), c);
            g.circle(cx + s * 0.20, cy + s * 0.04, (s * 0.045).max(0.9), c);
        }
    }
}

/// macOS 15 Dock 悬停带小尖角的无缝毛玻璃气泡（单路径描边，胶囊与三角尖角无接缝）
/// pos: 0=底部Dock(尖角朝下), 1=左侧Dock(尖角朝左), 2=右侧Dock(尖角朝右)
pub fn tooltip_bubble(g: &Gfx, b: R, rad: f32, pos: u8, arrow_at: f32, dark: bool) {
    if g.dry.get() { return; }
    let liq = g.now_style_is_liquid();
    let r = if liq { b.h / 2.0 } else { rad }.min(b.w / 2.0).min(b.h / 2.0).max(4.0);
    let ah = 5.5f32;
    let aw = 5.5f32;
    let build = |off_y: f32| -> Option<ID2D1Geometry> {
        let x0 = b.x;
        let y0 = b.y + off_y;
        let x1 = b.x + b.w;
        let y1 = b.y + b.h + off_y;
        make_path(g, |s| unsafe {
            let arc = |x: f32, y: f32| D2D1_ARC_SEGMENT {
                point: Vector2 { X: x, Y: y },
                size: D2D_SIZE_F { width: r, height: r },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: D2D1_ARC_SIZE_SMALL,
            };
            s.BeginFigure(Vector2 { X: x0 + r, Y: y0 }, D2D1_FIGURE_BEGIN_FILLED);
            // 顶边 -> 右上角
            s.AddLine(Vector2 { X: x1 - r, Y: y0 });
            s.AddArc(&arc(x1, y0 + r));
            // 右边（若右侧 Dock 则插入朝右尖角）
            if pos == 2 {
                let ay = arrow_at.clamp(y0 + r + aw, y1 - r - aw);
                s.AddLine(Vector2 { X: x1, Y: ay - aw });
                s.AddLine(Vector2 { X: x1 + ah, Y: ay });
                s.AddLine(Vector2 { X: x1, Y: ay + aw });
            }
            s.AddLine(Vector2 { X: x1, Y: y1 - r });
            s.AddArc(&arc(x1 - r, y1));
            // 底边（底部 Dock 插入朝下尖角）
            if pos == 0 {
                let ax = arrow_at.clamp(x0 + r + aw, x1 - r - aw);
                s.AddLine(Vector2 { X: ax + aw, Y: y1 });
                s.AddLine(Vector2 { X: ax, Y: y1 + ah });
                s.AddLine(Vector2 { X: ax - aw, Y: y1 });
            }
            s.AddLine(Vector2 { X: x0 + r, Y: y1 });
            s.AddArc(&arc(x0, y1 - r));
            // 左边（若左侧 Dock 则插入朝左尖角）
            if pos == 1 {
                let ay = arrow_at.clamp(y0 + r + aw, y1 - r - aw);
                s.AddLine(Vector2 { X: x0, Y: ay + aw });
                s.AddLine(Vector2 { X: x0 - ah, Y: ay });
                s.AddLine(Vector2 { X: x0, Y: ay - aw });
            }
            s.AddLine(Vector2 { X: x0, Y: y0 + r });
            s.AddArc(&arc(x0 + r, y0));
            s.EndFigure(D2D1_FIGURE_END_CLOSED);
        })
    };
    if let Some(sh) = build(1.4) {
        g.path(&sh, rgba(0x000000, if dark { 0.34 } else { 0.12 }));
    }
    if let Some(p) = build(0.0) {
        let fill = if liq {
            if dark { rgba(0x28282E, 0.84) } else { rgba(0xF8F8FC, 0.88) }
        } else if dark {
            rgba(0x2C2C30, 0.94)
        } else {
            rgba(0xF6F6F9, 0.95)
        };
        let rim = if liq {
            if dark { rgba(0xFFFFFF, 0.34) } else { rgba(0xFFFFFF, 0.88) }
        } else if dark {
            rgba(0xFFFFFF, 0.22)
        } else {
            rgba(0x000000, 0.11)
        };
        g.path(&p, fill);
        g.line_path(&p, rim, if liq { 1.0 } else { 0.85 });
    }
}

/// 供插件 `icon=mac:<name>` 使用
pub fn draw_named(g: &Gfx, name: &str, r: R, c: C) -> bool {
    if g.dry.get() { return true; }
    let (cx, cy, s) = (r.x + r.w / 2.0, r.y + r.h / 2.0, r.w.min(r.h));
    match name {
        "gauge" => gauge(g, r, c),
        "apple" => apple(g, cx, cy, s * 0.88, c),
        "wifi" => wifi(g, r, Net::Wifi, c),
        "volume" => volume(g, r, Some((1.0, false)), c),
        "control" => control(g, r, c),
        "bell" => bell(g, r, false, c),
        "moon" => moon(g, cx, cy, s * 0.80, c),
        "bolt" => bolt(g, cx, cy, s * 0.82, c),
        "cpu" => cpu_sym(g, r, c),
        "pulse" => pulse(g, r, c),
        "sparkle" => sparkle(g, cx, cy, s, c),
        "task" => task_sym(g, r, c),
        _ => return false,
    }
    true
}

/// 供控制中心与设置页使用的 macOS 26/27 图标；未命中返回 false 回退字形
pub fn draw_ctl(g: &Gfx, id: &str, r: R, c: C) -> bool {
    if g.dry.get() { return false; }
    let (cx, cy, s) = (r.x + r.w / 2.0, r.y + r.h / 2.0, r.w.min(r.h));
    match id {
        "wifi" => wifi(g, r, Net::Wifi, c),
        "net" => globe_sym(g, r, c),
        "bt" => bluetooth(g, r, c),
        "dark" | "dnd" | "sleep" => moon(g, cx, cy, s * 0.72, c),
        "bright" | "night" => sun(g, r, c),
        "sound" => volume(g, r, Some((0.8, false)), c),
        "battery" => battery(g, cx - 14.0, cy, 80, false),
        "stats" => pulse(g, r, c),
        "monitor" => gauge(g, r, c),
        "shot" => camera_sym(g, r, c),
        "lock" => lock_sym(g, r, c),
        "power" | "shut" => power_sym(g, r, c),
        "sys" => gear_sym(g, r, c),
        "task" => task_sym(g, r, c),
        "desk" => desk_sym(g, r, c),
        "record" => record_sym(g, r, c),
        "cast" => cast_sym(g, r, c),
        "clip" => clip_sym(g, r, c),
        "calc" => calc_sym(g, r, c),
        "term" => terminal_sym(g, r, c),
        "files" => folder_sym(g, r, c),
        "cpu" => cpu_sym(g, r, c),
        _ => return false,
    }
    true
}
