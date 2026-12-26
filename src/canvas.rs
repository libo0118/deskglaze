//! 插件面板里的画布：分号隔开的绘图指令，坐标是画布自己的逻辑坐标。
//! 内容来自插件，逐条校验：不认识的、数值不对的跳过，条数和数值都有上限。
use crate::gfx::*;

/// 一块画布最多的指令数、一条折线最多的点数
pub const MAX: usize = 500;
const POINTS: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ink { Rgb(u32), Fg, Fg2, Accent, Track }
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Side { L, C, R }
#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    Rect([f32; 5], Ink), Line([f32; 5], Ink), Circle([f32; 3], Ink), /** x y 半径 粗细 比例 */ Ring([f32; 5], Ink),
    Text([f32; 5], Side, Ink, String), Poly(f32, Ink, Vec<(f32, f32)>), Icon([f32; 3], u32, Ink),
    /** x y 宽 高 圆角 文件名 */ Img([f32; 5], String),
    /** x y 宽 高 列数 行数 第几格 文件名 [顺时针角度]：一张图里排好许多格，只画其中一格；宽写成负数是左右翻转 */ Sprite([f32; 7], String, f32),
}

fn ink(s: &str) -> Option<Ink> {
    Some(match s { "fg" => Ink::Fg, "fg2" => Ink::Fg2, "accent" => Ink::Accent, "track" => Ink::Track, _ => Ink::Rgb(crate::plugin::hex(s.strip_prefix('#').filter(|h| h.len() == 6)?)?) })
}
fn op(s: &str) -> Option<Op> {
    let mut r = s.trim();
    // 取下一个词；剩下的原样留着，text 的文字里可以有空格
    let mut word = || { let t = r.trim_start(); let e = t.find(char::is_whitespace).unwrap_or(t.len()); r = &t[e..]; (e > 0).then_some(&t[..e]) };
    fn num(s: Option<&str>) -> Option<f32> { s?.parse::<f32>().ok().filter(|n| n.is_finite()).map(|n| n.clamp(-4000.0, 4000.0)) }
    macro_rules! nums { ($n:expr) => {{ let mut a = [0f32; $n]; for x in &mut a { *x = num(word())?; } a }} }
    Some(match word()? {
        "rect" => Op::Rect(nums!(5), ink(word()?)?),
        "line" => Op::Line(nums!(5), ink(word()?)?),
        "circle" => Op::Circle(nums!(3), ink(word()?)?),
        "ring" => Op::Ring(nums!(5), ink(word()?)?),
        "text" => {
            let a = nums!(5);
            let side = match word()? { "l" => Side::L, "c" => Side::C, "r" => Side::R, _ => return None };
            let c = ink(word()?)?;
            let t: String = r.trim().chars().filter(|c| !c.is_control()).take(100).collect();
            if t.is_empty() { return None; }
            Op::Text(a, side, c, t)
        }
        "poly" => {
            let (w, c) = (num(word())?, ink(word()?)?);
            let mut v = vec![];
            while let (true, Some(x)) = (v.len() < POINTS, word()) { v.push((num(Some(x))?, num(word())?)); }
            if v.len() < 2 { return None; }
            Op::Poly(w, c, v)
        }
        "icon" => Op::Icon(nums!(3), crate::plugin::hex(word()?).filter(|c| (0xE000..=0xF8FF).contains(c))?, ink(word()?)?),
        "sprite" => {
            let a = nums!(7);
            let f = word().filter(|s| crate::panel::name_ok(s))?;
            if a[0..4].iter().any(|n| n.abs() > 4000.0) || a[2] == 0.0 || a[3] <= 0.0 || !(1.0..=64.0).contains(&a[4]) || !(1.0..=64.0).contains(&a[5]) || !(0.0..a[4].floor() * a[5].floor()).contains(&a[6]) { return None; }
            let deg = word().and_then(|s| s.parse::<f64>().ok()).filter(|n| n.is_finite()).map(|d| d.rem_euclid(360.0) as f32).unwrap_or(0.0);
            Op::Sprite(a, f.into(), deg)
        }
        "img" => {
            let a = nums!(5);
            let f = word().filter(|s| crate::panel::name_ok(s))?;
            Op::Img(a, f.into())
        }
        _ => return None,
    })
}
pub fn parse(s: &str) -> Vec<Op> { s.split(';').filter_map(op).take(MAX).collect() }

/// 整张动作图要多大的：取整到 2 的幂，忽大忽小时不会每帧重新读一份
fn sheet([_, _, w, h, c, r, _]: &[f32; 7], k: f32) -> i32 { (((w.abs() * c.floor()).max(h * r.floor()) * k).ceil().clamp(64.0, 2048.0) as u32).next_power_of_two() as i32 }
fn photo([_, _, w, h, _]: &[f32; 5], k: f32) -> i32 { (w.max(*h) * k).ceil().clamp(8.0, 512.0) as i32 }
/// 画这些指令要用到的图片：(文件名, 大小)
pub fn pics(v: &[Op], k: f32, scale: f32) -> impl Iterator<Item = (&str, i32)> {
    v.iter().filter_map(move |o| match o { Op::Img(a, f) if a[2] > 0.0 && a[3] > 0.0 => Some((f.as_str(), photo(a, k * scale))), Op::Sprite(a, f, _) => Some((f.as_str(), sheet(a, k * scale))), _ => None })
}
/// 画在 r 里，k 是逻辑坐标到界面坐标的倍数
pub fn draw(g: &Gfx, r: R, k: f32, scale: f32, v: &[Op], mut pic: impl FnMut(&str, i32) -> Option<windows::Win32::Graphics::Direct2D::ID2D1Bitmap>) {
    if g.dry.get() { return; }
    let c = |i: Ink| match i { Ink::Rgb(x) => rgba(x, 1.0), Ink::Fg => g.fg(), Ink::Fg2 => g.fg2(), Ink::Accent => g.accent, Ink::Track => g.track() };
    let (x, y) = (|v: f32| r.x + v * k, |v: f32| r.y + v * k);
    // 字号取整到半档，动画里不会攒下一堆字体
    let size = |n: f32| ((n * k).clamp(4.0, 120.0) * 2.0).round() / 2.0;
    let thick = |n: f32| (n * k).clamp(0.3, 100.0);
    g.clip(Some(r));
    for o in v {
        match o {
            Op::Rect([a, b, w, h, rad], i) => g.fill(R::new(x(*a), y(*b), w * k, h * k), (rad * k).clamp(0.0, (w.min(*h) * k / 2.0).max(0.0)), c(*i)),
            Op::Line([a, b, a2, b2, w], i) => g.poly(&[(x(*a), y(*b)), (x(*a2), y(*b2))], c(*i), thick(*w)),
            Op::Circle([a, b, n], i) => if *n > 0.0 { g.circle(x(*a), y(*b), n * k, c(*i)) },
            Op::Ring([a, b, n, w, p], i) => if *n > 0.0 && *p > 0.0 { g.arc((x(*a), y(*b)), n * k, *p, c(*i), thick(*w)) },
            Op::Text([a, b, w, h, n], s, i, t) => g.text(t, R::new(x(*a), y(*b), (w * k).max(1.0), (h * k).max(1.0)), size(*n), false, match s { Side::L => Al::L, Side::C => Al::C, Side::R => Al::R }, c(*i)),
            Op::Poly(w, i, p) => g.poly(&p.iter().map(|p| (x(p.0), y(p.1))).collect::<Vec<_>>(), c(*i), thick(*w)),
            Op::Icon([a, b, n], q, i) => { let n = size(*n); g.glyph(*q, R::new(x(*a) - n * 0.2, y(*b) - n * 0.2, n * 1.4, n * 1.4), n, c(*i)) }
            Op::Sprite(q, f, deg) => if let Some(bm) = pic(f, sheet(q, k * scale)) {
                let [a, b, w, h, cols, rows, n] = *q;
                g.sprite(&bm, R::new(x(a), y(b), w.abs() * k, h * k), (cols as u32, rows as u32, n as u32), w < 0.0, *deg);
            },
            Op::Img([a, b, w, h, rad], f) => if *w > 0.0 && *h > 0.0 {
                if let Some(bm) = pic(f, photo(&[*a, *b, *w, *h, *rad], k * scale)) {
                    let q = R::new(x(*a), y(*b), w * k, h * k);
                    let rd = (rad * k).clamp(0.0, (q.w.min(q.h) / 2.0).max(0.0));
                    if rd > 0.0 { g.image_round(&bm, q, rd); } else { g.image(&bm, q, 1.0); }
                }
            }
        }
    }
    g.clip(None);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ops() {
        assert_eq!(parse("rect 0 0 10 10 4 #FF0000; circle 5 5 2 fg"), [Op::Rect([0.0, 0.0, 10.0, 10.0, 4.0], Ink::Rgb(0xFF0000)), Op::Circle([5.0, 5.0, 2.0], Ink::Fg)]);
        assert_eq!(parse("text 0 1 50 20 12 c accent 你好 世界"), [Op::Text([0.0, 1.0, 50.0, 20.0, 12.0], Side::C, Ink::Accent, "你好 世界".into())]);
        assert_eq!(parse("poly 2 track 0 0 5 5 9 1"), [Op::Poly(2.0, Ink::Track, vec![(0.0, 0.0), (5.0, 5.0), (9.0, 1.0)])]);
        assert_eq!(parse("icon 1 2 16 E916 fg2"), [Op::Icon([1.0, 2.0, 16.0], 0xE916, Ink::Fg2)]);
        assert_eq!(parse("img 1 2 20 20 4 logo.png; img 1 2 20 20 4 ../bad.png"), [Op::Img([1.0, 2.0, 20.0, 20.0, 4.0], "logo.png".into())]);
        assert_eq!(
            parse("sprite 0 1 -20 10 4 2 7 a.png; sprite 0 1 20 10 4 2 7 a.png 90; sprite 0 1 20 10 4 2 7 a.png 4320; sprite 0 1 20 10 4 2 7 a.png 4410; sprite 0 1 20 10 4 2 7 a.png -90; sprite 0 1 20 10 4 2 7 a.png NaN; sprite 0 1 20 10 4 2 8 a.png; sprite 0 1 20 10 0 2 0 a.png"),
            [
                Op::Sprite([0.0, 1.0, -20.0, 10.0, 4.0, 2.0, 7.0], "a.png".into(), 0.0),
                Op::Sprite([0.0, 1.0, 20.0, 10.0, 4.0, 2.0, 7.0], "a.png".into(), 90.0),
                Op::Sprite([0.0, 1.0, 20.0, 10.0, 4.0, 2.0, 7.0], "a.png".into(), 0.0),
                Op::Sprite([0.0, 1.0, 20.0, 10.0, 4.0, 2.0, 7.0], "a.png".into(), 90.0),
                Op::Sprite([0.0, 1.0, 20.0, 10.0, 4.0, 2.0, 7.0], "a.png".into(), 270.0),
                Op::Sprite([0.0, 1.0, 20.0, 10.0, 4.0, 2.0, 7.0], "a.png".into(), 0.0),
            ]
        );
        // 累计旋转很多圈后，先转 f32 再取余会丢掉当前角度。
        assert_eq!(parse("sprite 0 0 -20 10 4 2 7 a.png 36000000090"), parse("sprite 0 0 -20 10 4 2 7 a.png 90"));
        assert_eq!(pics(&parse("sprite 0 0 20 10 4 2 7 a.png; rect 0 0 1 1 1 fg; img 0 0 30 20 0 b.png"), 1.0, 1.5).collect::<Vec<_>>(), [("a.png", 128), ("b.png", 45)]);
        // 写错的那条跳过，不影响别的
        assert_eq!(parse("; blob 1; rect 1 2 3; circle NaN 1 1 fg; circle inf 1 1 fg; circle 1 1 1 red; circle 1 1 1 #12; poly 1 fg 1 1 2; poly 1 fg 1 1; text 0 0 1 1 9 l fg ; line 0 0 1 1 1 fg").len(), 1);
        assert_eq!(parse("circle 9e9 -9e9 1 fg"), [Op::Circle([4000.0, -4000.0, 1.0], Ink::Fg)]);
        assert_eq!(parse(&"circle 1 1 1 fg;".repeat(900)).len(), MAX);
        let long = format!("poly 1 fg{}", " 1 2".repeat(900));
        assert!(matches!(&parse(&long)[..], [Op::Poly(_, _, v)] if v.len() == POINTS));
    }
}
