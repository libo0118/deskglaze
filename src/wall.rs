//! 桌面壁纸采样：顶栏按壁纸明暗选择黑 / 白文字，Dock 的玻璃边缘折射壁纸。
//! 只在启动和更换壁纸时解码一次，之后只留底部一条半分辨率像素（约 1 MB）。
use std::collections::HashMap;
use std::sync::atomic::{AtomicIsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use windows::core::HSTRING;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub type Pic = (u32, u32, Vec<u8>);
pub struct Wall {
    /// 所在屏的左上角
    org: (i32, i32),
    /// 半分辨率像素（BGRX），只有屏幕底部 h 行
    w: i32,
    h: i32,
    /// 第一行对应的半分辨率纵坐标
    y0: i32,
    px: Vec<u8>,
    /// 整张壁纸的缩略图、模糊过的（BGRX）：(宽, 高, 像素)，设置里的小样用
    pub mini: Pic,
    pub fog: Pic,
    /// 顶栏区域的平均亮度 0..1
    pub top: f32,
    /// 屏幕底边同样高度的平均亮度
    pub bot: f32,
    /// 壁纸里最有代表性的鲜艳颜色，用作强调色
    pub tone: u32,
}
/// 按色相分 24 组，按鲜艳程度投票，取票数最多的一组的平均色，再调到适合做强调色的明暗
pub fn tone(px: &[u8]) -> u32 {
    let mut b = [[0.0f32; 4]; 24];
    for p in px.chunks_exact(4).step_by(37) {
        let c: [f32; 3] = [p[2] as f32 / 255.0, p[1] as f32 / 255.0, p[0] as f32 / 255.0];
        let (hi, lo) = (c.iter().copied().fold(0.0, f32::max), c.iter().copied().fold(1.0, f32::min));
        let d = hi - lo;
        if d < 0.12 { continue; }
        let h = if hi == c[0] { ((c[1] - c[2]) / d).rem_euclid(6.0) } else if hi == c[1] { (c[2] - c[0]) / d + 2.0 } else { (c[0] - c[1]) / d + 4.0 };
        let e = &mut b[(h * 4.0) as usize % 24];
        for i in 0..3 { e[i] += c[i] * d; }
        e[3] += d;
    }
    let m = b.iter().max_by(|a, b| a[3].total_cmp(&b[3])).unwrap();
    // 几乎没有颜色的壁纸：用默认的蓝色
    if m[3] < 1.0 { return 0x0A84FF; }
    let c: [f32; 3] = std::array::from_fn(|i| m[i] / m[3]);
    let (hi, lo) = (c.iter().copied().fold(0.0, f32::max), c.iter().copied().fold(1.0, f32::min));
    // 饱和度拉到 0.72、明度 0.92
    let q = |v: f32| ((((v - lo) / (hi - lo).max(0.001) * 0.72 + 0.28) * 0.92) * 255.0) as u32;
    q(c[0]) << 16 | q(c[1]) << 8 | q(c[2])
}
/// 每块屏一份，按显示器句柄存
static WALL: Mutex<Option<HashMap<isize, Arc<Wall>>>> = Mutex::new(None);
/// 界面线程正在画哪块屏
static CUR: AtomicIsize = AtomicIsize::new(0);
pub fn pick(mon: isize) { CUR.store(mon, Relaxed); }
pub fn get() -> Option<Arc<Wall>> { WALL.lock().unwrap().as_ref()?.get(&CUR.load(Relaxed)).cloned() }

pub fn lum(b: f32, g: f32, r: f32) -> f32 { b * 0.0722 + g * 0.7152 + r * 0.2126 }

impl Wall {
    /// 屏幕物理坐标（全桌面）处的颜色，双线性
    pub fn at(&self, x: f32, y: f32) -> [f32; 3] {
        let (x, y) = (x - self.org.0 as f32, y - self.org.1 as f32);
        let (x, y) = ((x / 2.0).clamp(0.0, self.w as f32 - 1.01), (y / 2.0 - self.y0 as f32).clamp(0.0, self.h as f32 - 1.01));
        let (i, j) = (x as i32, y as i32);
        let (u, v) = (x - i as f32, y - j as f32);
        let p = |i: i32, j: i32, c: usize| self.px[((j * self.w + i) * 4) as usize + c] as f32;
        std::array::from_fn(|c| (p(i, j, c) * (1.0 - u) + p(i + 1, j, c) * u) * (1.0 - v) + (p(i, j + 1, c) * (1.0 - u) + p(i + 1, j + 1, c) * u) * v)
    }
}

/// 玻璃边缘折射的几何，单位是物理像素；o 是位图左上角在屏幕上的位置
struct Edge { hw: f32, hh: f32, rad: f32, cx: f32, cy: f32, band: f32, s: f32, o: (f32, f32) }
impl Edge {
    /// 位图里 (x, y) 处的颜色（预乘 BGRA）；不在边缘那一圈里就是透明
    fn px(&self, w: &Wall, x: i32, y: i32) -> [u8; 4] {
        let (dx, dy) = (x as f32 + 0.5 - self.cx, y as f32 + 0.5 - self.cy);
        let (qx, qy) = (dx.abs() - self.hw + self.rad, dy.abs() - self.hh + self.rad);
        let len = qx.max(0.0).hypot(qy.max(0.0));
        let d = self.rad - len - qx.max(qy).min(0.0);
        if d <= -0.5 || d >= self.band { return [0; 4]; }
        let (nx, ny) = if qx > 0.0 && qy > 0.0 { (qx / len, qy / len) } else if qx > qy { (1.0, 0.0) } else { (0.0, 1.0) };
        let e = 1.0 - (d / self.band).clamp(0.0, 1.0);
        let m = 34.0 * self.s * e * e;
        let p = w.at(x as f32 + self.o.0 - nx * dx.signum() * m, y as f32 + self.o.1 - ny * dy.signum() * m);
        let l = lum(p[0], p[1], p[2]);
        let a = (d + 0.5).min(1.0) * e.powf(1.4) * 0.78;
        let c = |k: usize| (((l + (p[k] - l) * 1.45) * 1.05 + 10.0).clamp(0.0, 255.0) * a) as u8;
        [c(0), c(1), c(2), (255.0 * a) as u8]
    }
}

/// 玻璃边缘的折射。Dock 放大时底板每帧都在变宽变窄，但上下两边除去圆角的部分只跟屏幕位置有关：
/// 算过的列留着接着用，每帧只重算两端
#[derive(Default)]
pub struct Bend {
    /// 除了左右位置和宽度，其余都没变才能接着用
    key: [u32; 7],
    /// 留着的第一列在屏幕上的横坐标
    from: i32,
    /// 上下两条边，一行一条
    rows: Vec<Vec<u8>>,
}
impl Bend {
    /// r 是底板在窗口里的位置和大小，rad 圆角，都是物理像素；org 是窗口在屏幕上的位置。
    /// 返回的位图从 r 的左上角取整处开始，宽高各多出 1 像素
    pub fn draw(&mut self, w: &Arc<Wall>, r: [f32; 4], rad: f32, s: f32, org: (i32, i32)) -> Vec<u8> {
        let (x0, y0) = (r[0].floor(), r[1].floor());
        let (pw, ph) = (r[2].ceil() as i32 + 1, r[3].ceil() as i32 + 1);
        let (hw, hh) = (r[2] / 2.0, r[3] / 2.0);
        let (rad, band) = (rad.min(hh), (10.0 * s).min(hh));
        let (ox, oy) = (x0 as i32 + org.0, y0 as i32 + org.1);
        let g = Edge { hw, hh, rad, cx: r[0] - x0 + hw, cy: r[1] - y0 + hh, band, s, o: (ox as f32, oy as f32) };
        let (bi, ri) = (band.ceil() as i32 + 1, rad.ceil().max(band.ceil()) as i32 + 1);
        let mut o = vec![0u8; (pw * ph * 4) as usize];
        let at = |x: i32, y: i32| ((y * pw + x) * 4) as usize;
        // 上下两条边里不受圆角影响的列：[a, b)
        let (a, b) = (ri + 1, pw - ri - 1);
        let edge = |y: i32| y < bi || y >= ph - bi;
        if a < b { self.grow(w, &g, (0..ph).filter(|y| edge(*y)).collect(), (ox + a, ox + b)); }
        let mut rows = self.rows.iter();
        for y in 0..ph {
            // 左右各要重算多宽；中间一段没有折射，直接跳过
            let n = if edge(y) { a } else if y >= ri && y < ph - ri { bi } else { ri };
            for x in if n < pw - n { (0..n).chain(pw - n..pw) } else { (0..pw).chain(0..0) } { o[at(x, y)..][..4].copy_from_slice(&g.px(w, x, y)); }
            if a < b && edge(y) {
                let (Some(v), k) = (rows.next(), ((ox + a - self.from) * 4) as usize) else { break };
                let n = ((b - a) * 4) as usize;
                o[at(a, y)..][..n].copy_from_slice(&v[k..k + n]);
            }
        }
        o
    }
    /// 让留着的列盖住屏幕上的 [a, b)，只算缺的
    fn grow(&mut self, w: &Arc<Wall>, g: &Edge, ys: Vec<i32>, (a, b): (i32, i32)) {
        let p = Arc::as_ptr(w) as usize as u64;
        let key = [g.cy.to_bits(), g.hh.to_bits(), g.rad.to_bits(), g.s.to_bits(), g.o.1.to_bits(), p as u32, (p >> 32) as u32];
        let end = self.from + self.rows.first().map_or(0, |v| v.len() as i32 / 4);
        // 换了形状、壁纸，或者离得太远接不上：重来
        let fresh = self.key != key || self.rows.len() != ys.len() || a > end || b < self.from;
        if fresh { (self.key, self.from, self.rows) = (key, a, vec![vec![]; ys.len()]); }
        let end = if fresh { a } else { end };
        let ox = g.o.0 as i32;
        for (v, y) in self.rows.iter_mut().zip(ys) {
            let line = |a: i32, b: i32| (a..b).flat_map(move |x| g.px(w, x - ox, y));
            if a < self.from { v.splice(0..0, line(a, self.from)); }
            if b > end { v.extend(line(end, b)); }
        }
        self.from = self.from.min(a);
    }
}

/// 后台载入，完成后通知界面
pub fn load(ui: HWND, all: Vec<(isize, RECT, i32)>) {
    let ui = ui.0 as isize;
    let _ = std::thread::Builder::new().stack_size(512 * 1024).spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let own = if all.len() > 1 { each_path().unwrap_or_default() } else { vec![] };
        let m = all.into_iter().filter_map(|(mon, r, bar)| {
            let p = own.iter().find(|p| p.0 == r).map(|p| p.1.clone()).unwrap_or_else(path);
            read(&p, r.right - r.left, r.bottom - r.top, bar).map(|w| (mon, Arc::new(Wall { org: (r.left, r.top), ..w })))
        }).collect();
        *WALL.lock().unwrap() = Some(m);
        let _ = PostMessageW(Some(HWND(ui as _)), crate::WM_NOTE, WPARAM(crate::NOTE_WALL), LPARAM(0));
        CoUninitialize();
    });
}

/// 每块屏各自的壁纸：(位置, 文件)
unsafe fn each_path() -> windows::core::Result<Vec<(RECT, String)>> {
    use windows::Win32::UI::Shell::{DesktopWallpaper, IDesktopWallpaper};
    let d: IDesktopWallpaper = CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL)?;
    let take = |p: windows::core::PWSTR| { let s = p.to_string().unwrap_or_default(); CoTaskMemFree(Some(p.0 as _)); s };
    let mut v = vec![];
    for i in 0..d.GetMonitorDevicePathCount()? {
        let id = HSTRING::from(take(d.GetMonitorDevicePathAt(i)?));
        // 记着但没接上的显示器取不到位置
        if let (Ok(r), Ok(p)) = (d.GetMonitorRECT(&id), d.GetWallpaper(&id)) { v.push((r, take(p))); }
    }
    Ok(v)
}

fn path() -> String {
    #[cfg(feature = "shot")]
    if let Ok(p) = std::env::var("DESKGLAZE_WALL") { return p; }
    let mut b = [0u16; 520];
    unsafe { let _ = SystemParametersInfoW(SPI_GETDESKWALLPAPER, b.len() as u32, Some(b.as_mut_ptr() as _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)); }
    String::from_utf16_lossy(&b[..b.iter().position(|c| *c == 0).unwrap_or(0)])
}

fn read(path: &str, sw: i32, sh: i32, bar: i32) -> Option<Wall> {
    let (w, h) = (sw / 2, sh / 2);
    if w < 16 || h < 16 { return None; }
    let px = decode(path, w, h).unwrap_or_else(|| {
        // 纯色桌面
        let c = unsafe { GetSysColor(COLOR_BACKGROUND) };
        [(c >> 16) as u8, (c >> 8) as u8, c as u8, 255].repeat((w * h) as usize)
    });
    let rows = ((bar / 2).clamp(4, h) * w * 4) as usize;
    let avg = |b: &[u8]| (b.chunks_exact(4).map(|p| lum(p[0] as f32, p[1] as f32, p[2] as f32) as f64).sum::<f64>() / (rows / 4) as f64 / 255.0) as f32;
    let y0 = h - h / 4;
    let mini = shrink(&px, w, h, 480);
    let fog = fog(shrink(&mini.2, mini.0 as i32, mini.1 as i32, 120));
    Some(Wall { org: (0, 0), mini, fog, w, h: h - y0, y0, top: avg(&px[..rows]), bot: avg(&px[px.len() - rows..]), tone: tone(&px), px: px[(y0 * w * 4) as usize..].to_vec() })
}

/// 缩到不超过 to 宽，每格取平均
fn shrink(px: &[u8], w: i32, h: i32, to: i32) -> Pic {
    let (nw, nh) = if w <= to { (w, h) } else { (to, (h * to / w).max(1)) };
    let mut o = Vec::with_capacity((nw * nh * 4) as usize);
    for y in 0..nh {
        let (a, b) = (y * h / nh, ((y + 1) * h / nh).max(y * h / nh + 1));
        for x in 0..nw {
            let (l, r) = (x * w / nw, ((x + 1) * w / nw).max(x * w / nw + 1));
            let mut s = [0u32; 3];
            for j in a..b { for i in l..r { let p = &px[((j * w + i) * 4) as usize..]; for c in 0..3 { s[c] += p[c] as u32; } } }
            let n = ((b - a) * (r - l)) as u32;
            o.extend([(s[0] / n) as u8, (s[1] / n) as u8, (s[2] / n) as u8, 255]);
        }
    }
    (nw as u32, nh as u32, o)
}
/// 毛玻璃后面看到的样子：糊开，颜色更鲜一点，与系统里的一致
fn fog((w, h, mut px): Pic) -> Pic {
    let (iw, ih) = (w as i32, h as i32);
    for _ in 0..2 {
        for (dx, dy) in [(1, 0), (0, 1)] {
            let from = px.clone();
            for y in 0..ih { for x in 0..iw {
                let mut s = [0u32; 3];
                for d in -3..=3 { let p = &from[(((y + d * dy).clamp(0, ih - 1) * iw + (x + d * dx).clamp(0, iw - 1)) * 4) as usize..]; for c in 0..3 { s[c] += p[c] as u32; } }
                for c in 0..3 { px[((y * iw + x) * 4) as usize + c] = (s[c] / 7) as u8; }
            } }
        }
    }
    for p in px.chunks_exact_mut(4) {
        let l = lum(p[0] as f32, p[1] as f32, p[2] as f32);
        for c in &mut p[..3] { *c = (l + (*c as f32 - l) * 1.4).clamp(0.0, 255.0) as u8; }
    }
    (w, h, px)
}

/// 自检：整张图片，尺寸同屏幕
#[cfg(feature = "shot")]
pub fn picture(w: i32, h: i32) -> Option<Vec<u8>> { decode(&path(), w, h) }

/// 按「填充」方式缩放裁剪到 w × h
fn decode(path: &str, w: i32, h: i32) -> Option<Vec<u8>> {
    if path.is_empty() { return None; }
    unsafe {
        let f: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let s = f.CreateDecoderFromFilename(&HSTRING::from(path), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand).ok()?.GetFrame(0).ok()?;
        let (mut iw, mut ih) = (0u32, 0u32);
        s.GetSize(&mut iw, &mut ih).ok()?;
        if iw == 0 || ih == 0 { return None; }
        let k = (w as f32 / iw as f32).max(h as f32 / ih as f32);
        let (tw, th) = (((iw as f32 * k).ceil() as i32).max(w), ((ih as f32 * k).ceil() as i32).max(h));
        if tw > 16384 || th > 16384 { return None; }
        let z = f.CreateBitmapScaler().ok()?;
        z.Initialize(&s, tw as u32, th as u32, WICBitmapInterpolationModeFant).ok()?;
        let c = f.CreateFormatConverter().ok()?;
        c.Initialize(&z, &GUID_WICPixelFormat32bppBGR, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom).ok()?;
        let mut v = vec![0u8; (w * h * 4) as usize];
        c.CopyPixels(&WICRect { X: (tw - w) / 2, Y: (th - h) / 2, Width: w, Height: h }, w as u32 * 4, &mut v).ok()?;
        Some(v)
    }
}

/// 屏幕上一行像素的代表色（按亮度取中位数，避开文字和图标）
pub fn row(x: i32, y: i32, w: i32) -> Option<u32> {
    if w < 32 { return None; }
    unsafe {
        let sd = GetDC(None);
        let md = CreateCompatibleDC(Some(sd));
        let b = CreateCompatibleBitmap(sd, w, 1);
        let old = SelectObject(md, b.into());
        let ok = BitBlt(md, 0, 0, w, 1, Some(sd), x, y, SRCCOPY).is_ok();
        SelectObject(md, old);
        // 一行就有整个屏幕那么宽，不能用给图标准备的限制
        let px = crate::gfx::dib_any(b, 16384).filter(|_| ok).map(|d| d.2);
        let _ = DeleteObject(b.into());
        let _ = DeleteDC(md);
        ReleaseDC(None, sd);
        let px = px?;
        let mut v: Vec<(u32, u32)> = px.chunks_exact(4).step_by(7).map(|p| ((lum(p[0] as f32, p[1] as f32, p[2] as f32) * 16.0) as u32, (p[2] as u32) << 16 | (p[1] as u32) << 8 | p[0] as u32)).collect();
        let m = v.len() / 2;
        Some(v.select_nth_unstable(m).1.1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accent() {
        // 大片灰色里有一块暗橙：取橙色并提亮
        let mut px = [90u8, 90, 90, 255].repeat(20000);
        px.extend([20u8, 70, 140, 255].repeat(6000));
        let t = tone(&px);
        assert!(t >> 16 > 220 && (t >> 8 & 255) > (t & 255), "{t:06X}");
        assert_eq!(tone(&[90u8, 90, 90, 255].repeat(20000)), 0x0A84FF);
    }
    /// 每个像素都从头算的折射，用来核对 Bend
    fn slow(w: &Wall, r: [f32; 4], rad: f32, s: f32, org: (i32, i32)) -> Vec<u8> {
        let (x0, y0) = (r[0].floor(), r[1].floor());
        let (pw, ph) = (r[2].ceil() as i32 + 1, r[3].ceil() as i32 + 1);
        let key = [x0 as i32 + org.0, y0 as i32 + org.1];
        let (hw, hh, rad) = (r[2] / 2.0, r[3] / 2.0, rad.min(r[3] / 2.0));
        let (cx, cy) = (r[0] - x0 + hw, r[1] - y0 + hh);
        let band = (10.0 * s).min(hh);
        let (bi, ri) = (band.ceil() as i32 + 1, rad.ceil().max(band.ceil()) as i32 + 1);
        let mut o = vec![0u8; (pw * ph * 4) as usize];
        for y in 0..ph {
            let mid = y >= bi && y < ph - bi;
            let skip = if !mid { pw } else if y >= ri && y < ph - ri { bi } else { ri };
            let mut x = 0;
            while x < pw {
                if x == skip && pw - skip > x { x = pw - skip; }
                let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
                let (qx, qy) = (dx.abs() - hw + rad, dy.abs() - hh + rad);
                let len = qx.max(0.0).hypot(qy.max(0.0));
                let d = rad - len - qx.max(qy).min(0.0);
                if d > -0.5 && d < band {
                    let (nx, ny) = if qx > 0.0 && qy > 0.0 { (qx / len, qy / len) } else if qx > qy { (1.0, 0.0) } else { (0.0, 1.0) };
                    let e = 1.0 - (d / band).clamp(0.0, 1.0);
                    let m = 34.0 * s * e * e;
                    let p = w.at(x as f32 + key[0] as f32 - nx * dx.signum() * m, y as f32 + key[1] as f32 - ny * dy.signum() * m);
                    let l = lum(p[0], p[1], p[2]);
                    let a = (d + 0.5).min(1.0) * e.powf(1.4) * 0.78;
                    let i = ((y * pw + x) * 4) as usize;
                    for k in 0..3 { o[i + k] = ((l + (p[k] - l) * 1.45) * 1.05 + 10.0).clamp(0.0, 255.0).mul_add(a, 0.0) as u8; }
                    o[i + 3] = (255.0 * a) as u8;
                }
                x += 1;
            }
        }
        o
    }
    #[test]
    fn bend_matches_full_redraw() {
        let wall = |k: i32| Arc::new(Wall { mini: Default::default(), fog: Default::default(), org: (-1920, 0), w: 1920, h: 200, y0: 880, px: (0..1920 * 200 * 4).map(|i: i32| (i.wrapping_mul(k) >> 7) as u8).collect(), top: 0.0, bot: 0.0, tone: 0 });
        let (w, w2) = (wall(7919), wall(104729));
        let mut b = Bend::default();
        let mut same = |w: &Arc<Wall>, r: [f32; 4], rad: f32, s: f32, org: (i32, i32)| {
            assert!(b.draw(w, r, rad, s, org) == slow(w, r, rad, s, org), "{r:?} rad={rad} s={s}");
            (b.from, b.rows.first().map_or(0, |v| v.len() / 4))
        };
        let org = (-1500, 1850);
        // 放大时的样子：左右两边各动各的，带小数，先变宽再变窄
        let mut n = (0, 0);
        for i in 0..24 {
            let k = (i as f32 / 23.0 * std::f32::consts::PI).sin();
            n = same(&w, [300.0 - 83.7 * k, 120.4, 900.0 + 171.3 * k, 141.2], 42.4, 2.0, org);
        }
        // 变窄以后，最宽时算过的列还留着
        assert!(n.1 > 950, "{n:?}");
        // 整个移走、换壁纸、换高度、换圆角、换缩放、自动隐藏往下滑、窗口挪了，都不能用旧的
        same(&w, [1600.3, 120.4, 300.0, 141.2], 42.4, 2.0, org);
        same(&w2, [1600.3, 120.4, 300.0, 141.2], 42.4, 2.0, org);
        same(&w2, [1600.3, 120.4, 300.0, 120.0], 42.4, 2.0, org);
        same(&w2, [1600.3, 120.4, 300.0, 120.0], 10.0, 2.0, org);
        same(&w2, [1600.3, 120.4, 300.0, 120.0], 10.0, 1.5, org);
        for y in [121.0, 133.7, 190.2] { same(&w2, [1600.3, y, 300.0, 120.0], 10.0, 1.5, org); }
        same(&w2, [1600.3, 190.2, 300.0, 120.0], 10.0, 1.5, (org.0 + 7, org.1 - 3));
        // 很小、很扁、圆角占满：没有中间那段也要对
        for (rw, rh, rad) in [(20.0, 20.0, 10.0), (90.0, 140.0, 70.0), (141.0, 140.0, 99.0), (400.0, 16.0, 8.0), (87.5, 140.0, 42.0), (91.0, 60.0, 0.0)] { same(&w2, [10.6, 5.3, rw, rh], rad, 2.0, org); }
    }
}
