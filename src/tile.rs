//! 图标底板：像 macOS 那样把形状各异的图标统一成圆角方块。
//! 每个图标只在载入时处理一次，之后就是普通位图，绘制时没有额外开销。
use crate::tasks::Pixels;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

pub static ON: AtomicBool = AtomicBool::new(false);
pub static CUSTOM: AtomicBool = AtomicBool::new(false);
/// 图标配色：高 8 位是方式（0 原色 1 黑白 2 染色 3 淡雅），低 24 位是染色用的颜色
pub static LOOK: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// 上传显示前处理；缓存里存的始终是原色，换配色不用重新提取图标
pub fn tone(px: &[u8]) -> std::borrow::Cow<'_, [u8]> { tone_as(px, LOOK.load(Relaxed)) }
/// 按指定的配色处理，k 同 LOOK
pub fn tone_as(px: &[u8], k: u32) -> std::borrow::Cow<'_, [u8]> {
    if k >> 24 == 0 { return px.into(); }
    let t = [(k & 255) as f32, (k >> 8 & 255) as f32, (k >> 16 & 255) as f32];
    let mut o = px.to_vec();
    for p in o.chunks_exact_mut(4).filter(|p| p[3] > 0) {
        let a = p[3] as f32;
        // 像素是预乘的，亮度以自身不透明度为满格
        let l = (p[0] as f32 * 0.0722 + p[1] as f32 * 0.7152 + p[2] as f32 * 0.2126).min(a);
        for c in 0..3 {
            p[c] = match k >> 24 {
                1 => l,
                // 暗处是压暗的强调色，亮处趋近白色
                2 => { let v = l / a; a * if v < 0.5 { t[c] / 255.0 * (0.35 + v * 1.3) } else { let m = (v - 0.5) * 2.0; t[c] / 255.0 * (1.0 - m) + m } }
                _ => (p[c] as f32 * 0.45 + l * 0.55) * 0.9 + a * 0.1,
            }.clamp(0.0, a) as u8;
        }
    }
    o.into()
}

/// 判定图片是否为单色模板图标（用于顶栏自动黑白反色，彩色图标保持原色）
pub fn is_monochrome(px: &[u8]) -> bool {
    let (mut total, mut neutral) = (0u32, 0u32);
    for p in px.chunks_exact(4) {
        let a = p[3] as u32;
        if a <= 32 { continue; }
        total += 1;
        // 像素是预乘 BGRA，反预乘得到真实 RGB 通道
        let b = (p[0] as u32 * 255 / a).min(255);
        let g = (p[1] as u32 * 255 / a).min(255);
        let r = (p[2] as u32 * 255 / a).min(255);
        let hi = r.max(g).max(b);
        let lo = r.min(g).min(b);
        if hi - lo <= 28 { neutral += 1; }
    }
    total > 0 && neutral * 100 >= total * 92
}

/// 按目标前景色对单色模板图标着色（保留原始 alpha 轮廓）
pub fn tint_template(px: &[u8], c: crate::gfx::C) -> Vec<u8> {
    let mut o = vec![0u8; px.len()];
    for (dst, src) in o.chunks_exact_mut(4).zip(px.chunks_exact(4)) {
        let a = src[3] as f32 * c.a.clamp(0.0, 1.0);
        dst[0] = (c.b.clamp(0.0, 1.0) * a).clamp(0.0, a) as u8;
        dst[1] = (c.g.clamp(0.0, 1.0) * a).clamp(0.0, a) as u8;
        dst[2] = (c.r.clamp(0.0, 1.0) * a).clamp(0.0, a) as u8;
        dst[3] = a.clamp(0.0, 255.0) as u8;
    }
    o
}

/// 托盘图标 macOS 风格单色化（模拟 NSImage.isTemplate）：
/// 统一用顶栏前景色 `c` 着色，仅靠 alpha 表达图形与底色层次，深浅顶栏都不会出现纯黑/发灰方块。
pub fn mono_tray(px: &[u8], c: crate::gfx::C) -> Vec<u8> {
    let n = (px.len() / 4).max(1);
    let side = (n as f32).sqrt().round().max(1.0) as usize;
    let ca = c.a.clamp(0.0, 1.0);
    let (cr, cg, cb) = (c.r.clamp(0.0, 1.0), c.g.clamp(0.0, 1.0), c.b.clamp(0.0, 1.0));
    let unpre = |p: &[u8]| -> (f32, f32, f32) {
        let a = p[3] as f32;
        if a <= 0.0 { return (0.0, 0.0, 0.0); }
        let k = 255.0 / a;
        ((p[2] as f32 * k).clamp(0.0, 255.0), (p[1] as f32 * k).clamp(0.0, 255.0), (p[0] as f32 * k).clamp(0.0, 255.0))
    };

    let (mut opaque, mut min_x, mut min_y, mut max_x, mut max_y) = (0usize, side, side, 0usize, 0usize);
    for (idx, p) in px.chunks_exact(4).enumerate() {
        if p[3] >= 128 {
            opaque += 1;
            let (x, y) = (idx % side, idx / side);
            if x < min_x { min_x = x; }
            if y < min_y { min_y = y; }
            if x > max_x { max_x = x; }
            if y > max_y { max_y = y; }
        }
    }

    let mut o = vec![0u8; px.len()];
    let write = |dst: &mut [u8], out_a: f32| {
        let a = out_a.clamp(0.0, 1.0);
        let a_u8 = (a * 255.0).round().clamp(0.0, 255.0) as u8;
        dst[0] = (cb * a * 255.0).round().clamp(0.0, a_u8 as f32) as u8;
        dst[1] = (cg * a * 255.0).round().clamp(0.0, a_u8 as f32) as u8;
        dst[2] = (cr * a * 255.0).round().clamp(0.0, a_u8 as f32) as u8;
        dst[3] = a_u8;
    };

    if opaque == 0 { return o; }

    if opaque * 100 > n * 58 && side >= 4 && max_x >= min_x && max_y >= min_y {
        // Case A：实心底板/徽章类图标（微信、Argus、rustyfiles、飞书等）
        // 用外圈 2px 带宽的颜色众数桶识别真实底色，避免飞书等圆形阴影边偏色
        let mut buckets = std::collections::HashMap::<(u8, u8, u8), (usize, f32, f32, f32)>::new();
        for (idx, p) in px.chunks_exact(4).enumerate() {
            if p[3] < 128 { continue; }
            let (x, y) = (idx % side, idx / side);
            if x <= min_x + 2 || x + 2 >= max_x || y <= min_y + 2 || y + 2 >= max_y {
                let (r, g, b) = unpre(p);
                let key = ((r as u8) >> 3, (g as u8) >> 3, (b as u8) >> 3);
                let e = buckets.entry(key).or_insert((0, 0.0, 0.0, 0.0));
                e.0 += 1; e.1 += r; e.2 += g; e.3 += b;
            }
        }
        let (er, eg, eb) = buckets.into_values()
            .max_by_key(|v| v.0)
            .map(|(cnt, r, g, b)| (r / cnt as f32, g / cnt as f32, b / cnt as f32))
            .unwrap_or((128.0, 128.0, 128.0));
        let dist = |p: &[u8]| -> f32 {
            let (r, g, b) = unpre(p);
            let (dr, dg, db) = ((r - er) / 255.0, (g - eg) / 255.0, (b - eb) / 255.0);
            (0.299 * dr * dr + 0.587 * dg * dg + 0.114 * db * db).sqrt()
        };
        let is_opaque = |x: isize, y: isize| -> bool {
            if x < 0 || y < 0 || x >= side as isize || y >= side as isize { return false; }
            px[(y as usize * side + x as usize) * 4 + 3] >= 128
        };
        let mut max_d = 0.0f32;
        for p in px.chunks_exact(4) {
            if p[3] >= 128 { max_d = max_d.max(dist(p)); }
        }
        for (idx, (dst, src)) in o.chunks_exact_mut(4).zip(px.chunks_exact(4)).enumerate() {
            if src[3] == 0 { continue; }
            let (x, y) = (idx % side, idx / side);
            let d = dist(src);
            let rim = x == min_x || x == max_x || y == min_y || y == max_y
                || !is_opaque(x as isize - 1, y as isize)
                || !is_opaque(x as isize + 1, y as isize)
                || !is_opaque(x as isize, y as isize - 1)
                || !is_opaque(x as isize, y as isize + 1);
            let k = if max_d > 0.16 {
                if rim && d < 0.34 {
                    0.0
                } else {
                    let u = ((d - 0.14) / (max_d - 0.14).max(0.22)).clamp(0.0, 1.0);
                    u * u * (3.0 - 2.0 * u)
                }
            } else {
                0.85
            };
            write(dst, (src[3] as f32 / 255.0) * k * ca);
        }
    } else {
        // Case B：透明底自由图形（AgentSpeed、火绒、Win顺等）
        let mut colored_or_dark = 0usize;
        for p in px.chunks_exact(4) {
            if p[3] < 128 { continue; }
            let (r, g, b) = unpre(p);
            let hi = r.max(g).max(b);
            let lo = r.min(g).min(b);
            let sat = if hi > 0.0 { (hi - lo) / hi } else { 0.0 };
            let lum = (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255.0;
            if sat > 0.25 || lum < 0.70 { colored_or_dark += 1; }
        }
        let has_colored_body = colored_or_dark * 100 >= opaque * 25;
        for (dst, src) in o.chunks_exact_mut(4).zip(px.chunks_exact(4)) {
            if src[3] == 0 { continue; }
            let k = if has_colored_body {
                let (r, g, b) = unpre(src);
                let hi = r.max(g).max(b);
                let lo = r.min(g).min(b);
                let sat = if hi > 0.0 { (hi - lo) / hi } else { 0.0 };
                let lum = (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255.0;
                if lum > 0.90 && sat < 0.14 { 0.20 } else { 0.94 }
            } else {
                0.94
            };
            write(dst, (src[3] as f32 / 255.0) * k * ca);
        }
    }
    // 剥离底板后自动裁边并等比放大至画布 88%，与 macOS Wi-Fi/控制中心视觉等大
    if side >= 8 {
        let (mut gl, mut gt, mut gr, mut gb) = (side, side, 0usize, 0usize);
        let mut any = false;
        for (idx, p) in o.chunks_exact(4).enumerate() {
            if p[3] >= 48 {
                let (x, y) = (idx % side, idx / side);
                if x < gl { gl = x; }
                if y < gt { gt = y; }
                if x > gr { gr = x; }
                if y > gb { gb = y; }
                any = true;
            }
        }
        if any && gr >= gl && gb >= gt {
            let gw = (gr - gl + 1) as f32;
            let gh = (gb - gt + 1) as f32;
            let gmax = gw.max(gh);
            if gmax >= 4.0 && gmax < (side as f32) * 0.82 {
                let target = (side as f32) * 0.88;
                let scale = target / gmax;
                let scx = gl as f32 + gw / 2.0;
                let scy = gt as f32 + gh / 2.0;
                let dcx = side as f32 / 2.0;
                let mut scaled = vec![0u8; o.len()];
                let sample = |x: isize, y: isize| -> [f32; 4] {
                    if x < 0 || y < 0 || x >= side as isize || y >= side as isize { return [0.0; 4]; }
                    let i = (y as usize * side + x as usize) * 4;
                    [o[i] as f32, o[i + 1] as f32, o[i + 2] as f32, o[i + 3] as f32]
                };
                for y in 0..side {
                    for x in 0..side {
                        let sx = scx + (x as f32 + 0.5 - dcx) / scale - 0.5;
                        let sy = scy + (y as f32 + 0.5 - dcx) / scale - 0.5;
                        let ix = sx.floor() as isize;
                        let iy = sy.floor() as isize;
                        let fx = sx - ix as f32;
                        let fy = sy - iy as f32;
                        let p00 = sample(ix, iy);
                        let p10 = sample(ix + 1, iy);
                        let p01 = sample(ix, iy + 1);
                        let p11 = sample(ix + 1, iy + 1);
                        let mut ch = [0u8; 4];
                        for c_idx in 0..4 {
                            let top = p00[c_idx] * (1.0 - fx) + p10[c_idx] * fx;
                            let bot = p01[c_idx] * (1.0 - fx) + p11[c_idx] * fx;
                            ch[c_idx] = (top * (1.0 - fy) + bot * fy).round().clamp(0.0, 255.0) as u8;
                        }
                        let a = ch[3];
                        let i = (y * side + x) * 4;
                        scaled[i] = ch[0].min(a);
                        scaled[i + 1] = ch[1].min(a);
                        scaled[i + 2] = ch[2].min(a);
                        scaled[i + 3] = a;
                    }
                }
                return scaled;
            }
        }
    }
    o
}

/// 底板四周留白占比（对齐 Apple macOS HIG 图标网格 100/1024，与 macOS 原版及 App Store 图标严格等大）
const PAD: f32 = 100.0 / 1024.0;
/// 图形在底板中的占比
const LOGO: f32 = 0.74;

pub fn apply(p: Pixels) -> Pixels { apply_as(p, ON.load(Relaxed)) }
pub fn apply_as(p: Pixels, on: bool) -> Pixels { if on { tile(&p).unwrap_or(p) } else { p } }

/// 超椭圆的「半径」：1 在边线上
fn sup(u: f32, v: f32) -> f32 { (u.abs().powi(5) + v.abs().powi(5)).powf(0.2) }
fn cover(u: f32, v: f32, r: f32) -> f32 { ((1.0 - sup(u, v)) * r + 0.5).clamp(0.0, 1.0) }

fn tile((n, px): &Pixels) -> Option<Pixels> {
    let n = *n as i32;
    let at = |x: i32, y: i32| -> [f32; 4] {
        if x < 0 || y < 0 || x >= n || y >= n { return [0.0; 4]; }
        let i = ((y * n + x) * 4) as usize;
        std::array::from_fn(|c| px[i + c] as f32)
    };
    // 有内容的范围
    let (mut l, mut t, mut r, mut b) = (n, n, -1, -1);
    for y in 0..n { for x in 0..n { if at(x, y)[3] > 40.0 { l = l.min(x); r = r.max(x); t = t.min(y); b = b.max(y); } } }
    if r - l < 4 || b - t < 4 { return None; }
    let (cx, cy) = ((l + r + 1) as f32 / 2.0, (t + b + 1) as f32 / 2.0);
    let (bw, bh) = ((r - l + 1) as f32, (b - t + 1) as f32);
    let size = bw.max(bh);
    // 本身就是（圆角）方块：超椭圆范围内几乎全不透明
    let (mut inside, mut solid) = (0, 0);
    let (mut lum, mut sum) = (0.0f32, 0.0f32);
    let mut edge = [0.0f32; 4];
    for y in t..=b {
        for x in l..=r {
            let f = sup((x as f32 + 0.5 - cx) / (size / 2.0), (y as f32 + 0.5 - cy) / (size / 2.0));
            let p = at(x, y);
            lum += p[0] * 0.07 + p[1] * 0.72 + p[2] * 0.21;
            sum += p[3];
            if f < 0.94 { inside += 1; if p[3] > 235.0 { solid += 1; } }
            if (0.86..0.96).contains(&f) && p[3] > 235.0 { for c in 0..4 { edge[c] += p[c]; } }
        }
    }
    let full = bw.min(bh) / size > 0.93 && solid as f32 > inside as f32 * 0.975;
    let half = n as f32 * (0.5 - PAD);
    let mid = n as f32 / 2.0;
    // 目标像素 → 源像素的比例；方块图标略微放大，盖住它自己的圆角
    let k = if full { size / (2.0 * half) * 0.97 } else { size / (2.0 * half * LOGO) };
    let light = lum / sum.max(1.0) > 0.86;
    let own: [f32; 3] = std::array::from_fn(|c| edge[c] * 255.0 / edge[3].max(1.0));
    let m = (k.ceil() as i32).clamp(1, 4);
    let bevel = n as f32 * 0.018;
    let mut o = vec![0u8; px.len()];
    for y in 0..n {
        for x in 0..n {
            let (dx, dy) = (x as f32 + 0.5 - mid, y as f32 + 0.5 - mid);
            let a = cover(dx / half, dy / half, half);
            if a <= 0.0 { continue; }
            let v = (dy / half + 1.0) / 2.0;
            // 底色：方块图标用自己的边缘色，其余用白色（浅色图标用深色）
            let base = if full { own } else if light { [58.0 - 18.0 * v, 54.0 - 18.0 * v, 52.0 - 18.0 * v] } else { [255.0 - 14.0 * v, 255.0 - 16.0 * v, 255.0 - 17.0 * v] };
            // 缩小时按覆盖面积取平均，避免锯齿
            let mut s = [0.0f32; 4];
            for j in 0..m {
                for i in 0..m {
                    let f = |i: i32, c: f32, d: f32| c + d * k + ((i as f32 + 0.5) / m as f32 - 0.5) * k - 0.5;
                    let (fx, fy) = (f(i, cx, dx), f(j, cy, dy));
                    let (u, w) = (fx - fx.floor(), fy - fy.floor());
                    let (ix, iy) = (fx.floor() as i32, fy.floor() as i32);
                    let (p, q, g, h) = (at(ix, iy), at(ix + 1, iy), at(ix, iy + 1), at(ix + 1, iy + 1));
                    for c in 0..4 { s[c] += ((p[c] * (1.0 - u) + q[c] * u) * (1.0 - w) + (g[c] * (1.0 - u) + h[c] * u) * w) / (m * m) as f32; }
                }
            }
            // 顶部一线高光、底部一线暗边，让底板有厚度
            let near = cover(dx / half, (dy + bevel) / half, half) - cover(dx / half, (dy - bevel) / half, half);
            let i = ((y * n + x) * 4) as usize;
            for c in 0..3 {
                let mut q = s[c] + base[c] * (1.0 - s[3] / 255.0);
                q += if near > 0.0 { -q * near * 0.10 } else { (255.0 - q) * -near * 0.35 };
                o[i + c] = (q.clamp(0.0, 255.0) * a) as u8;
            }
            o[i + 3] = (255.0 * a) as u8;
        }
    }
    Some((n as u32, o))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn make(f: impl Fn(f32, f32) -> bool) -> Pixels { (64, (0..64 * 64).flat_map(|i| if f((i % 64) as f32 - 31.5, (i / 64) as f32 - 31.5) { [0, 0, 255, 255] } else { [0; 4] }).collect()) }
    fn at(p: &Pixels, x: usize, y: usize) -> [u8; 4] { p.1[(y * 64 + x) * 4..][..4].try_into().unwrap() }
    #[test]
    fn tones() {
        // 半透明红、不透明白：任何配色都不能超过自身不透明度（预乘），白色染色后仍是白
        let px = [0, 0, 128, 128, 255, 255, 255, 255, 0, 0, 0, 0];
        for k in 1..4u32 {
            LOOK.store(k << 24 | 0x0A84FF, Relaxed);
            let o = tone(&px).into_owned();
            assert!(o.chunks(4).all(|p| p[..3].iter().all(|c| *c <= p[3])), "{k} {o:?}");
            assert_eq!((o[3], o[7], &o[8..]), (128, 255, &[0u8; 4][..]));
            assert!(o[4] > 250);
            if k == 1 { assert!(o[0] == o[1] && o[1] == o[2]); }
        }
        LOOK.store(0, Relaxed);
        assert_eq!(&*tone(&px), &px);
    }
    #[test]
    fn shapes() {
        // 圆形图标放上白色底板；中心仍是原色，四角透明
        let p = tile(&make(|x, y| x * x + y * y < 900.0)).unwrap();
        assert_eq!(at(&p, 32, 32), [0, 0, 255, 255]);
        assert!(at(&p, 32, 9).iter().all(|c| *c > 220), "{:?}", at(&p, 32, 9));
        assert_eq!(at(&p, 1, 1), [0; 4]);
        // 方块图标铺满底板，不加白边
        let p = tile(&make(|x, y| x.abs() < 28.0 && y.abs() < 28.0)).unwrap();
        let e = at(&p, 32, 8);
        assert!(e[2] > 200 && e[0] < 60, "{e:?}");
        assert_eq!(at(&p, 2, 2), [0; 4]);
        // 空图标不处理
        assert!(tile(&make(|_, _| false)).is_none());
        // 即使源像素存在 rgb > a，底板输出也必须保持合法预乘（rgb <= a）
        let bad = (64, (0..64 * 64).flat_map(|i| { let (x, y) = ((i % 64) as f32 - 31.5, (i / 64) as f32 - 31.5); if x * x + y * y < 400.0 { [255, 200, 150, 80] } else { [0; 4] } }).collect());
        let p = tile(&bad).unwrap();
        assert!(p.1.chunks_exact(4).all(|px| px[..3].iter().all(|c| *c <= px[3])));
    }
    #[test]
    fn template_helpers() {
        let white = [255u8, 255, 255, 255, 128, 128, 128, 128, 0, 0, 0, 0];
        assert!(is_monochrome(&white));
        let red = [0u8, 0, 255, 255, 0, 0, 255, 255];
        assert!(!is_monochrome(&red));
        let black = crate::gfx::C { r: 0.0, g: 0.0, b: 0.0, a: 1.0 };
        let tinted = tint_template(&white, black);
        assert_eq!(&tinted[0..4], &[0, 0, 0, 255]);
        assert_eq!(&tinted[4..8], &[0, 0, 0, 128]);
        assert_eq!(&tinted[8..12], &[0, 0, 0, 0]);
        // 16x16 绿色徽章 + 白色中心符号：深/浅顶栏下均应为底色低 alpha、符号高 alpha，且保持预乘
        let mut badge = vec![0u8; 16 * 16 * 4];
        for y in 0..16 {
            for x in 0..16 {
                let i = (y * 16 + x) * 4;
                if (5..11).contains(&x) && (5..11).contains(&y) {
                    badge[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
                } else {
                    badge[i..i + 4].copy_from_slice(&[90, 200, 7, 255]);
                }
            }
        }
        for fg in [
            crate::gfx::C { r: 1.0, g: 1.0, b: 1.0, a: 1.0 },
            crate::gfx::C { r: 0.0, g: 0.0, b: 0.0, a: 1.0 },
        ] {
            let mono = mono_tray(&badge, fg);
            let outer_a = mono[3];
            let inner_a = mono[(8 * 16 + 8) * 4 + 3];
            let scaled_a = mono[(8 * 16 + 3) * 4 + 3];
            assert!(outer_a < 32, "outer_a={outer_a}");
            assert!(inner_a > 210, "inner_a={inner_a}");
            assert!(scaled_a > 180, "scaled_a={scaled_a}");
            assert!(mono.chunks_exact(4).all(|p| p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3]));
        }
    }
}
