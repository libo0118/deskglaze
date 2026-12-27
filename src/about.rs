//! macOS 15 风格「关于本机」悬浮卡片
use crate::app::App;
use crate::gfx::*;
use crate::popup::*;
use std::sync::OnceLock;
use windows::core::{w, PCWSTR};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE};
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemInformation::{GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX};

#[derive(Clone, Debug)]
struct Specs {
    model: String,
    subtitle: String,
    cpu: String,
    gpu: String,
    ram: String,
    os: String,
}

fn reg_sz(k: PCWSTR, v: PCWSTR) -> String {
    let mut b = [0u16; 256];
    let mut n = size_of_val(&b) as u32;
    let ok = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, k, v, RRF_RT_REG_SZ, None, Some(b.as_mut_ptr() as _), Some(&mut n)) }.is_ok();
    if !ok || n < 2 { return String::new(); }
    let len = (n as usize / 2).min(b.len());
    String::from_utf16_lossy(&b[..len]).trim_end_matches('\0').trim().to_string()
}

fn reg_dw_lm(k: PCWSTR, v: PCWSTR) -> Option<u32> {
    let (mut x, mut n) = (0u32, 4u32);
    unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, k, v, RRF_RT_REG_DWORD, None, Some(&mut x as *mut _ as _), Some(&mut n)) }.is_ok().then_some(x)
}

fn is_placeholder(s: &str) -> bool {
    let t = s.trim().to_ascii_lowercase();
    t.is_empty()
        || t.contains("to be filled")
        || t.contains("default string")
        || t == "system product name"
        || t == "system manufacturer"
        || t == "none"
        || t == "n/a"
}

pub(crate) fn pick_model(family: &str, version: &str, product: &str, host: &str) -> String {
    let f = (!is_placeholder(family)).then_some(family.trim());
    let v = (!is_placeholder(version)).then_some(version.trim());
    let p = (!is_placeholder(product)).then_some(product.trim());
    // 笔记本（如 Lenovo）的 ProductName 常为短代号 "83LY"，Family/Version 才是可读机型名
    if let Some(p) = p {
        if p.len() <= 6 {
            if let Some(x) = f.or(v) { return x.to_string(); }
        }
        if let Some(x) = f.filter(|x| x.len() > p.len() + 2 && x.contains(' ')) { return x.to_string(); }
        return p.to_string();
    }
    f.or(v).map(str::to_string).unwrap_or_else(|| if host.is_empty() { "Windows PC".into() } else { host.to_string() })
}

pub(crate) fn clean_cpu(raw: &str) -> String {
    let s = raw
        .replace("(R)", "")
        .replace("(TM)", "")
        .replace("(tm)", "")
        .replace(" CPU", "")
        .replace(" Processor", "");
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn fmt_os(product: &str, disp: &str, build_str: &str, ubr: Option<u32>) -> String {
    let build = build_str.trim().parse::<u32>().unwrap_or(0);
    let mut name = if product.is_empty() {
        if build >= 22000 { "Windows 11".to_string() } else { "Windows 10".to_string() }
    } else if build >= 22000 && product.contains("Windows 10") {
        product.replace("Windows 10", "Windows 11")
    } else {
        product.trim().to_string()
    };
    if !disp.trim().is_empty() && !name.contains(disp.trim()) {
        name.push(' ');
        name.push_str(disp.trim());
    }
    if build > 0 {
        if let Some(u) = ubr { name.push_str(&format!(" ({build}.{u})")); }
        else { name.push_str(&format!(" ({build})")); }
    }
    name
}

fn query_gpu() -> String {
    unsafe {
        let Ok(fac) = CreateDXGIFactory1::<IDXGIFactory1>() else { return String::new() };
        let mut best: Option<(usize, String)> = None;
        for i in 0..8 {
            let Ok(ad) = fac.EnumAdapters1(i) else { break };
            let Ok(d) = ad.GetDesc1() else { continue };
            if (d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 { continue; }
            let n = d.Description.iter().position(|&c| c == 0).unwrap_or(d.Description.len());
            let name = String::from_utf16_lossy(&d.Description[..n]).trim().to_string();
            if name.is_empty() || name.contains("Basic Render") { continue; }
            let vram = d.DedicatedVideoMemory;
            if best.as_ref().is_none_or(|(bv, _)| vram > *bv) { best = Some((vram, name)); }
        }
        best.map(|(_, s)| s).unwrap_or_default()
    }
}

fn query_ram() -> String {
    let mut ms = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    if unsafe { GlobalMemoryStatusEx(&mut ms) }.is_ok() && ms.ullTotalPhys > 0 {
        let gb = (ms.ullTotalPhys as f64 / (1024.0 * 1024.0 * 1024.0)).round() as u64;
        return format!("{gb} GB");
    }
    String::new()
}

fn specs() -> &'static Specs {
    static CACHE: OnceLock<Specs> = OnceLock::new();
    CACHE.get_or_init(|| {
        let bios = w!("HARDWARE\\DESCRIPTION\\System\\BIOS");
        let mfr = reg_sz(bios, w!("SystemManufacturer"));
        let prod = reg_sz(bios, w!("SystemProductName"));
        let fam = reg_sz(bios, w!("SystemFamily"));
        let ver = reg_sz(bios, w!("SystemVersion"));
        let host = std::env::var("COMPUTERNAME").unwrap_or_default();
        let model = pick_model(&fam, &ver, &prod, &host);
        let subtitle = match (!is_placeholder(&mfr), !host.is_empty() && !host.eq_ignore_ascii_case(&model)) {
            (true, true) => format!("{mfr} · {host}"),
            (true, false) => mfr,
            (false, true) => host,
            (false, false) => String::new(),
        };
        let cpu = clean_cpu(&reg_sz(w!("HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0"), w!("ProcessorNameString")));
        let gpu = query_gpu();
        let ram = query_ram();
        let cv = w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion");
        let os = fmt_os(
            &reg_sz(cv, w!("ProductName")),
            &reg_sz(cv, w!("DisplayVersion")),
            &reg_sz(cv, w!("CurrentBuildNumber")),
            reg_dw_lm(cv, w!("UBR")),
        );
        Specs { model, subtitle, cpu, gpu, ram, os }
    })
}

pub(crate) fn fmt_uptime(secs: u64) -> String {
    let d = secs / 86400;
    let h = (secs % 86400) / 3600;
    let m = (secs % 3600) / 60;
    if d > 0 { t!("about.up.days", d, h) }
    else if h > 0 { t!("about.up.hours", h, m) }
    else { t!("about.up.mins", m.max(1)) }
}

impl App {
    pub fn about(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>) -> (f32, f32, f32) {
        let (mx, my) = p.mouse;
        let sp = specs();
        let w = 356.0;
        let x0 = M;
        let mut y = M;

        // 左上角经典 macOS 红色关闭圆点
        let close = R::new(x0 + 14.0, y + 14.0, 14.0, 14.0);
        let chov = close.has(mx, my);
        g.circle(close.x + 7.0, close.y + 7.0, 6.0, rgba(0xFF5F57, if chov { 1.0 } else { 0.92 }));
        if chov {
            let ic = rgba(0x4D0000, 0.85);
            g.line_round(close.x + 4.4, close.y + 4.4, close.x + 9.6, close.y + 9.6, ic, 1.3);
            g.line_round(close.x + 9.6, close.y + 4.4, close.x + 4.4, close.y + 9.6, ic, 1.3);
        }
        hits.push((close.inset(-4.0), Act::Keys(vec![])));

        // 顶部居中 MacBook 矢量插画
        y += 28.0;
        crate::mac_icons::mac_device(g, R::new(x0 + (w - 116.0) / 2.0, y, 116.0, 74.0), g.dark);
        y += 86.0;

        // 设备名与副标题
        g.text(&sp.model, R::new(x0 + 18.0, y, w - 36.0, 26.0), 19.0, true, Al::C, g.fg());
        y += 26.0;
        if !sp.subtitle.is_empty() {
            g.text(&sp.subtitle, R::new(x0 + 18.0, y, w - 36.0, 18.0), 12.0, false, Al::C, g.fg2());
            y += 20.0;
        }
        y += 10.0;

        // 细分割线
        g.fill(R::new(x0 + 22.0, y, w - 44.0, 1.0), 0.0, g.line());
        y += 12.0;

        // macOS 经典双列配置表（左列右对齐暗字，右列左对齐正文字）
        let sw = (self.screen.right - self.screen.left).max(0);
        let sh = (self.screen.bottom - self.screen.top).max(0);
        let pct = (self.scale * 100.0).round() as u32;
        let display = format!("{sw} × {sh} ({pct}%)");
        let uptime = fmt_uptime(unsafe { GetTickCount64() } / 1000);
        let rows: [(&str, &str); 6] = [
            (t!("about.cpu"), &sp.cpu),
            (t!("about.gpu"), &sp.gpu),
            (t!("about.ram"), &sp.ram),
            (t!("about.display"), &display),
            (t!("about.os"), &sp.os),
            (t!("about.uptime"), &uptime),
        ];
        let lw = 62.0;
        let rx = x0 + 20.0 + lw + 12.0;
        let rw = w - 20.0 - lw - 12.0 - 20.0;
        for (k, v) in rows {
            if v.is_empty() { continue; }
            g.text(k, R::new(x0 + 20.0, y, lw, 22.0), 12.0, true, Al::R, g.fg2());
            g.text(v, R::new(rx, y, rw, 22.0), 12.0, false, Al::L, g.fg());
            y += 24.0;
        }
        y += 14.0;

        // 底部双胶囊按钮：更多信息… / 复制配置
        let bw = (w - 44.0 - 10.0) / 2.0;
        let b1 = R::new(x0 + 22.0, y, bw, 30.0);
        let b2 = R::new(b1.x + bw + 10.0, y, bw, 30.0);
        let pill = |r: R, label: &str, active: bool| {
            let hov = r.has(mx, my);
            let bg = if active { g.accent } else if hov { g.hover() } else { g.track() };
            g.fill(r, 15.0, bg);
            if !active { g.stroke(r.inset(0.5), 14.5, g.line(), 0.8); }
            g.text(label, r, 12.5, active, Al::C, if active { rgba(0xFFFFFF, 1.0) } else { g.fg() });
        };
        pill(b1, t!("about.more"), false);
        hits.push((b1, Act::Launch("ms-settings:about".into(), String::new())));

        let copied = p.tab == 1;
        pill(b2, if copied { t!("about.copied") } else { t!("about.copy") }, copied);
        let summary = format!(
            "{}\n{}: {}\n{}: {}\n{}: {}\n{}: {}\n{}: {}\n{}: {}",
            sp.model, t!("about.cpu"), sp.cpu, t!("about.gpu"), sp.gpu, t!("about.ram"), sp.ram,
            t!("about.display"), display, t!("about.os"), sp.os, t!("about.uptime"), uptime
        );
        hits.push((b2, Act::AboutCopy(summary)));
        y += 40.0;

        // 底部版本号小字
        g.text(&format!("DeskGlaze {}", env!("CARGO_PKG_VERSION")), R::new(x0 + 18.0, y, w - 36.0, 16.0), 10.5, false, Al::C, g.fg2());
        y += 24.0;

        (w, y - M, 0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_cpu_strips_trademarks() {
        assert_eq!(clean_cpu("Intel(R) Core(TM) i7-14650HX  CPU"), "Intel Core i7-14650HX");
    }

    #[test]
    fn pick_model_prefers_family_over_short_sku() {
        assert_eq!(pick_model("Legion Y7000 IRX10", "Legion Y7000 IRX10", "83LY", "HOST"), "Legion Y7000 IRX10");
        assert_eq!(pick_model("Default string", "", "MacBook Pro", "HOST"), "MacBook Pro");
    }

    #[test]
    fn fmt_os_upgrades_win10_name_on_win11_build() {
        assert_eq!(fmt_os("Windows 10 Pro", "26H2", "26300", Some(9818)), "Windows 11 Pro 26H2 (26300.9818)");
        assert_eq!(fmt_os("Windows 10 Pro", "22H2", "19045", Some(5000)), "Windows 10 Pro 22H2 (19045.5000)");
    }
}
