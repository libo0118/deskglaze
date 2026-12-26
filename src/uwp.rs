//! Windows 10 的商店应用图标。那里的 Shell 给它们垫一块主题色底板、图形缩得很小；
//! 应用包里另有不垫底的原图，直接取来用。Windows 11 的 Shell 给的就是原图，用不到这里。
use crate::tasks::Pixels;
use std::path::Path;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::PropertiesSystem::PSGetPropertyKeyFromName;
use windows::Win32::UI::Shell::{IShellItem2, SHCreateItemFromParsingName};

/// 单色图形在品牌色底板中的占比
const LOGO: f32 = 0.6;

/// None 时照旧用 Shell 给的
pub fn icon(target: &str, size: i32) -> Option<Pixels> {
    if !target.starts_with(crate::launcher::PREFIX) || !target.contains('!') || !crate::sys::win10() { return None; }
    let (dir, logo, back) = unsafe {
        let it: IShellItem2 = SHCreateItemFromParsingName(&HSTRING::from(target), None).ok()?;
        let key = |n: PCWSTR| { let mut k = PROPERTYKEY::default(); PSGetPropertyKeyFromName(n, &mut k).ok().map(|_| k) };
        let text = |n: PCWSTR| { let p = it.GetString(&key(n)?).ok()?; let s = p.to_string().ok(); CoTaskMemFree(Some(p.0 as _)); s };
        (text(w!("System.AppUserModel.PackageInstallPath"))?, text(w!("System.Tile.SmallLogoPath"))?, key(w!("System.Tile.Background")).and_then(|k| it.GetUInt32(&k).ok()))
    };
    let full = Path::new(&dir).join(logo);
    let stem = full.file_stem()?.to_str()?.to_lowercase();
    // 有的应用只在「高对比度黑」里放了不垫底的，那也是白色单色图形，一样能用
    let p = [full.parent()?.to_path_buf(), full.parent()?.join("contrast-black")].iter().find_map(|d| {
        let names: Vec<String> = std::fs::read_dir(d).ok()?.flatten().filter_map(|f| f.file_name().into_string().ok()).collect();
        crate::tasks::image_icon(d.join(pick(&stem, &names)?).to_str()?, size)
    })?;
    if !white(&p) { return Some(p); }
    // 白色单色图形：应用有自己的品牌色就垫上；没有的，系统会报成主题色，换成中性的深色，免得满屏都是一个颜色
    let back = back.filter(|b| Some(b & 0xFF_FFFF) != crate::sys::accent_menu().map(|a| a & 0xFF_FFFF)).unwrap_or(0xFF3C_3A38);
    Some(plate(&p, [(back >> 16) as u8, (back >> 8) as u8, back as u8]))
}

/// 同一张图的各种变体里挑一张：不垫底、不是高对比度、不是给浅色背景准备的单色版；彩色的优先，其次尺寸大的
fn pick<'a>(stem: &str, names: &'a [String]) -> Option<&'a str> {
    names.iter().filter_map(|n| {
        let l = n.to_lowercase();
        let q = l.strip_prefix(stem)?.strip_prefix('.')?;
        let color = q.contains("colorfulunplated");
        if !q.ends_with(".png") || !q.contains("unplated") || q.contains("contrast") || q.contains("theme-light") || q.contains("lightunplated") && !color { return None; }
        let num = |k: &str| q.split_once(k).and_then(|(_, r)| r.split(|c: char| !c.is_ascii_digit()).next()?.parse::<u32>().ok());
        // 只标了缩放比例的，原始尺寸是 44
        let size = num("targetsize-").or(num("scale-").map(|s| s * 44 / 100)).unwrap_or(44);
        (size >= 40).then_some(((color, size), n.as_str()))
    }).max_by_key(|x| x.0).map(|x| x.1)
}

/// 几乎全是白色
fn white((_, px): &Pixels) -> bool {
    let (mut all, mut hit) = (0u32, 0u32);
    for p in px.chunks_exact(4).filter(|p| p[3] > 128) {
        all += 1;
        if p[..3].iter().all(|c| *c as u32 * 100 >= p[3] as u32 * 92) { hit += 1; }
    }
    all > 0 && hit * 100 >= all * 97
}

/// 把图形居中放到纯色方块上；color 是 BGR，像素是预乘的
fn plate((n, px): &Pixels, color: [u8; 3]) -> Pixels {
    let n = *n as usize;
    let (mut l, mut t, mut r, mut b) = (n, n, 0, 0);
    for (i, p) in px.chunks_exact(4).enumerate() { if p[3] > 20 { let (x, y) = (i % n, i / n); l = l.min(x); t = t.min(y); r = r.max(x + 1); b = b.max(y + 1); } }
    let (bw, bh) = (r.saturating_sub(l), b.saturating_sub(t));
    let m = ((bw.max(bh) as f32 / LOGO) as usize).max(1);
    let mut o = [color[0], color[1], color[2], 255].repeat(m * m);
    let (ox, oy) = ((m - bw) / 2, (m - bh) / 2);
    for y in 0..bh {
        for x in 0..bw {
            let (s, d) = (((t + y) * n + l + x) * 4, ((oy + y) * m + ox + x) * 4);
            let k = 255 - px[s + 3] as u32;
            for c in 0..3 { o[d + c] = (px[s + c] as u32 + color[c] as u32 * k / 255).min(255) as u8; }
        }
    }
    (m as u32, o)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn variants() {
        let go = |v: &[&str]| { let v: Vec<String> = v.iter().map(|s| s.to_string()).collect(); pick("applist", &v).map(str::to_string) };
        // 取大的；不要垫底的、给浅色背景的、高对比度的、别的图
        assert_eq!(go(&["AppList.scale-400.png", "AppList.targetsize-256.png", "AppList.targetsize-48_altform-unplated.png", "AppList.targetsize-96_altform-unplated.png",
            "AppList.targetsize-256_altform-lightunplated.png", "AppList.targetsize-256_altform-unplated_contrast-black.png", "AppListBig.targetsize-256_altform-unplated.png"]).as_deref(), Some("AppList.targetsize-96_altform-unplated.png"));
        // 彩色的优先
        assert_eq!(go(&["AppList.targetsize-256_altform-unplated.png", "AppList.targetsize-96_altform-lightunplated_devicefamily-colorfulunplated.png"]).as_deref(), Some("AppList.targetsize-96_altform-lightunplated_devicefamily-colorfulunplated.png"));
        // 限定词的先后不定；只有缩放比例
        assert_eq!(go(&["AppList.altform-unplated_targetsize-64.png"]).as_deref(), Some("AppList.altform-unplated_targetsize-64.png"));
        assert_eq!(go(&["AppList.scale-200_altform-unplated.png"]).as_deref(), Some("AppList.scale-200_altform-unplated.png"));
        // 太小的不如用系统给的
        assert_eq!(go(&["AppList.targetsize-24_altform-unplated.png", "AppList.png"]), None);
    }
    #[test]
    fn plates() {
        let mk = |c: [u8; 4]| -> Pixels { (20, (0..400).flat_map(|i| if (4..16).contains(&(i % 20)) && (4..16).contains(&(i / 20)) { c } else { [0; 4] }).collect()) };
        assert!(white(&mk([255; 4])) && white(&mk([200; 4])) && !white(&mk([255, 0, 0, 255])) && !white(&mk([0; 4])));
        let (n, o) = plate(&mk([255; 4]), [16, 124, 16]);
        assert_eq!((n, o.len()), (20, 1600));
        assert_eq!((&o[..4], &o[(10 * 20 + 10) * 4..][..4]), (&[16, 124, 16, 255][..], &[255u8; 4][..]));
    }
}
