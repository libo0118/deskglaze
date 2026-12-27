//! 资源监视：处理器（含每个核心）、内存、显卡、网络、磁盘、电池和占用最多的应用。
//! 只在面板打开时由一个后台线程每秒采样一次，关掉面板线程就退出，平时没有任何开销。
use crate::gfx::*;
use crate::popup::*;
use crate::*;
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use std::sync::Mutex;
use std::time::Instant;
use windows::Win32::System::Performance::*;
use windows::Win32::System::SystemInformation::*;

/// 曲线保留的秒数
const KEEP: usize = 60;

#[derive(Clone, Default)]
pub struct Proc { pub name: String, pub cpu: f32, pub mem: u64 }
#[derive(Clone, Default)]
pub struct Snap {
    pub cpu: VecDeque<f32>,
    pub cores: Vec<f32>,
    pub mem: VecDeque<f32>,
    pub used: u64,
    pub total: u64,
    /// 系统不提供显卡计数器时为空
    pub gpu: VecDeque<f32>,
    pub vram: u64,
    pub down: VecDeque<f64>,
    pub up: VecDeque<f64>,
    pub read: f64,
    pub write: f64,
    /// (盘符, 已用, 总量)
    pub disks: Vec<(char, u64, u64)>,
    pub procs: Vec<Proc>,
    pub count: usize,
}
pub static SNAP: Mutex<Option<Snap>> = Mutex::new(None);
/// 线程序号：加一即让旧线程退出；0 表示没有在采样
static GEN: AtomicU32 = AtomicU32::new(0);
/// 正在运行的采样：0 无 1 简要（控制中心）2 完整
static MODE: AtomicU32 = AtomicU32::new(0);

/// full 为假时只看处理器和内存，给控制中心用
pub fn start(ui: HWND, full: bool) {
    let want = if full { 2 } else { 1 };
    if MODE.swap(want, SeqCst) == want { return; }
    let gen = GEN.fetch_add(1, SeqCst) + 1;
    *SNAP.lock().unwrap() = None;
    let ui = ui.0 as isize;
    let _ = std::thread::Builder::new().stack_size(512 * 1024).spawn(move || {
        let mut s = Sampler::new(full);
        s.read();
        // 占用率要两次采样才算得出，第一次间隔短一点
        let mut ms = 250;
        loop {
            for _ in 0..ms / 50 { std::thread::sleep(std::time::Duration::from_millis(50)); if GEN.load(SeqCst) != gen { return; } }
            ms = 1000;
            s.read();
            if GEN.load(SeqCst) != gen { return; }
            *SNAP.lock().unwrap() = Some(s.out.clone());
            unsafe { let _ = PostMessageW(Some(HWND(ui as _)), WM_NOTE, WPARAM(NOTE_MON), LPARAM(0)); }
        }
    });
}
pub fn stop() { if MODE.swap(0, SeqCst) != 0 { GEN.fetch_add(1, SeqCst); *SNAP.lock().unwrap() = None; } }

#[link(name = "ntdll")]
unsafe extern "system" { fn NtQuerySystemInformation(class: i32, buf: *mut c_void, len: u32, need: *mut u32) -> i32; }

fn cpus() -> usize { unsafe { windows::Win32::System::Threading::GetActiveProcessorCount(0xFFFF) }.max(1) as usize }
/// 按 8 字节对齐的缓冲区，系统结构直接写在里面
fn query(class: i32, buf: &mut Vec<u64>) -> Option<usize> {
    // 核心占用（8）只接受正好 48 字节整数倍、且不超过实际核心数的长度
    let mut len = if class == 8 { cpus() * 48 } else { buf.len() * 8 };
    if buf.len() * 8 < len { buf.resize(len / 8, 0); }
    for _ in 0..4 {
        let mut need = 0;
        let r = unsafe { NtQuerySystemInformation(class, buf.as_mut_ptr() as _, len as u32, &mut need) };
        if r >= 0 && need as usize <= len { return Some(need as usize); }
        // 0xC0000004：放不下。进程数随时在变，多留一些
        if r < 0 && r as u32 != 0xC000_0004 { return None; }
        if class == 8 { len = need as usize; if buf.len() * 8 < len { buf.resize(len / 8, 0); } }
        else { buf.resize(need as usize / 8 + 8192, 0); len = buf.len() * 8; }
    }
    None
}

struct Pdh { q: PDH_HQUERY, gpu: Option<PDH_HCOUNTER>, vram: Option<PDH_HCOUNTER>, read: Option<PDH_HCOUNTER>, write: Option<PDH_HCOUNTER> }
impl Pdh {
    fn new() -> Option<Pdh> {
        unsafe {
            let mut q = PDH_HQUERY::default();
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut q) != 0 { return None; }
            let add = |p: PCWSTR| { let mut c = PDH_HCOUNTER::default(); (PdhAddEnglishCounterW(q, p, 0, &mut c) == 0).then_some(c) };
            Some(Pdh {
                gpu: add(w!("\\GPU Engine(*)\\Utilization Percentage")), vram: add(w!("\\GPU Adapter Memory(*)\\Dedicated Usage")),
                read: add(w!("\\PhysicalDisk(_Total)\\Disk Read Bytes/sec")), write: add(w!("\\PhysicalDisk(_Total)\\Disk Write Bytes/sec")), q,
            })
        }
    }
    /// 每个实例的 (名称, 数值)
    fn all(&self, c: Option<PDH_HCOUNTER>) -> Vec<(String, f64)> {
        let Some(c) = c else { return vec![] };
        unsafe {
            let (mut size, mut n) = (0u32, 0u32);
            let _ = PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut size, &mut n, None);
            if size == 0 { return vec![]; }
            let mut buf = vec![0u64; size as usize / 8 + 1];
            if PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut size, &mut n, Some(buf.as_mut_ptr() as _)) != 0 { return vec![]; }
            let v = std::slice::from_raw_parts(buf.as_ptr() as *const PDH_FMT_COUNTERVALUE_ITEM_W, n as usize);
            v.iter().filter(|i| i.FmtValue.CStatus <= 1).map(|i| (i.szName.to_string().unwrap_or_default(), i.FmtValue.Anonymous.doubleValue)).collect()
        }
    }
}
impl Drop for Pdh { fn drop(&mut self) { unsafe { PdhCloseQuery(self.q); } } }

struct Sampler {
    full: bool,
    out: Snap,
    buf: Vec<u64>,
    cores: Vec<(i64, i64)>,
    pids: HashMap<usize, i64>,
    at: Instant,
    net: Option<(u32, u64, u64)>,
    pdh: Option<Pdh>,
}

fn push<T>(q: &mut VecDeque<T>, v: T) { if q.len() >= KEEP { q.pop_front(); } q.push_back(v); }
/// 显卡占用按引擎类型（3D、视频解码……）分别求和，取最忙的一类，与任务管理器一致
fn busiest(v: &[(String, f64)]) -> f64 {
    let mut m: HashMap<&str, f64> = HashMap::new();
    for (n, x) in v { *m.entry(n.split("engtype_").nth(1).unwrap_or("")).or_default() += x; }
    m.into_values().fold(0.0, f64::max).min(100.0)
}

impl Sampler {
    fn new(full: bool) -> Sampler { Sampler { full, out: Default::default(), buf: vec![0; 8192], cores: vec![], pids: HashMap::new(), at: Instant::now(), net: None, pdh: if full { Pdh::new() } else { None } } }
    fn read(&mut self) {
        let dt = self.at.elapsed().as_secs_f64().max(0.001);
        self.at = Instant::now();
        self.cpu();
        unsafe {
            let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
            let _ = GlobalMemoryStatusEx(&mut m);
            (self.out.total, self.out.used) = (m.ullTotalPhys, m.ullTotalPhys - m.ullAvailPhys);
            push(&mut self.out.mem, m.dwMemoryLoad as f32);
        }
        if !self.full { return; }
        self.net(dt);
        self.disks();
        self.procs(dt);
        if let Some(p) = &self.pdh {
            if unsafe { PdhCollectQueryData(p.q) } == 0 {
                let sum = |v: Vec<(String, f64)>| v.iter().map(|x| x.1).sum::<f64>();
                let g = p.all(p.gpu);
                if !g.is_empty() { push(&mut self.out.gpu, busiest(&g) as f32); }
                self.out.vram = sum(p.all(p.vram)) as u64;
                (self.out.read, self.out.write) = (sum(p.all(p.read)), sum(p.all(p.write)));
            }
        }
    }
    fn cpu(&mut self) {
        // SystemProcessorPerformanceInformation：每核 48 字节，依次是空闲、内核（含空闲）、用户时间
        let Some(n) = query(8, &mut self.buf) else { return };
        let now: Vec<(i64, i64)> = self.buf[..n / 48 * 6].chunks_exact(6).map(|c| (c[0] as i64, c[1] as i64 + c[2] as i64)).collect();
        if now.len() == self.cores.len() {
            let v: Vec<f32> = now.iter().zip(&self.cores).map(|(a, b)| { let all = a.1 - b.1; if all <= 0 { 0.0 } else { (100.0 - (a.0 - b.0) as f32 * 100.0 / all as f32).clamp(0.0, 100.0) } }).collect();
            push(&mut self.out.cpu, v.iter().sum::<f32>() / v.len().max(1) as f32);
            self.out.cores = v;
        }
        self.cores = now;
    }
    fn net(&mut self, dt: f64) {
        use windows::Win32::NetworkManagement::IpHelper::*;
        let (mut idx, mut r) = (0u32, MIB_IF_ROW2::default());
        let ok = unsafe { GetBestInterface(0x0808_0808, &mut idx) == 0 && { r.InterfaceIndex = idx; GetIfEntry2(&mut r).is_ok() } };
        let now = ok.then_some((idx, r.InOctets, r.OutOctets));
        let v = match (self.net, now) { (Some(a), Some(b)) if a.0 == b.0 => (b.1.saturating_sub(a.1) as f64 / dt, b.2.saturating_sub(a.2) as f64 / dt), _ => (0.0, 0.0) };
        push(&mut self.out.down, v.0);
        push(&mut self.out.up, v.1);
        self.net = now;
    }
    fn disks(&mut self) {
        use windows::Win32::Storage::FileSystem::*;
        self.out.disks.clear();
        let m = unsafe { GetLogicalDrives() };
        for i in (0..26u8).filter(|i| m >> i & 1 != 0) {
            let c = (b'A' + i) as char;
            let p = windows::core::HSTRING::from(format!("{c}:\\"));
            // 只看本地硬盘：网络盘掉线时会卡很久。3 = DRIVE_FIXED
            if unsafe { GetDriveTypeW(&p) } != 3 { continue; }
            let (mut free, mut all) = (0u64, 0u64);
            if unsafe { GetDiskFreeSpaceExW(&p, None, Some(&mut all), Some(&mut free)) }.is_ok() && all > 0 { self.out.disks.push((c, all - free, all)); }
        }
    }
    fn procs(&mut self, dt: f64) {
        // SystemProcessInformation：变长记录首尾相接
        let Some(len) = query(5, &mut self.buf) else { return };
        let base = self.buf.as_ptr() as *const u8;
        let (mut at, mut pids, mut by) = (0usize, HashMap::new(), HashMap::<String, (f32, u64)>::new());
        let cores = self.cores.len().max(1) as f64;
        while at + 184 <= len {
            let g = |o: usize| unsafe { (base.add(at + o) as *const u64).read_unaligned() };
            let next = g(0) as u32 as usize;
            let (mem, time, pid) = (g(8), (g(40) + g(48)) as i64, g(80) as usize);
            let (n, p) = (g(56) as u16 as usize / 2, g(64) as *const u16);
            if pid != 0 {
                let name = if p.is_null() || n == 0 { "System".to_string() } else { String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, n) }) };
                let name = name.strip_suffix(".exe").map(String::from).unwrap_or(name);
                let used = self.pids.get(&pid).map(|o| (time - o).max(0)).unwrap_or(0);
                let e = by.entry(name).or_default();
                e.0 += (used as f64 / 1e7 / dt / cores * 100.0) as f32;
                e.1 += mem;
                pids.insert(pid, time);
            }
            if next == 0 { break; }
            at += next;
        }
        self.pids = pids;
        self.out.count = self.pids.len();
        self.out.procs = by.into_iter().map(|(name, (cpu, mem))| Proc { name, cpu: cpu.min(100.0), mem }).collect();
    }
}

pub fn size(b: u64) -> String { let g = b as f64 / (1u64 << 30) as f64; if g >= 100.0 { format!("{g:.0} GB") } else if g >= 1.0 { format!("{g:.1} GB") } else { format!("{:.0} MB", b as f64 / (1u64 << 20) as f64) } }
pub fn rate(b: f64) -> String { if b >= 1e6 { format!("{:.1} MB/s", b / 1e6) } else { format!("{:.0} KB/s", b / 1e3) } }
/// 秒 → 「3 小时 20 分」
pub fn span(s: u64) -> String { let m = s / 60; if m >= 1440 { t!("span.days", m / 1440, m / 60 % 24) } else if m >= 60 { t!("span.hours", m / 60, m % 60) } else { t!("span.minutes", m.max(1)) } }

/// 一条随时间变化的曲线，用等宽细柱画，右端是现在；v 为 0..1
fn curve(g: &Gfx, r: R, v: impl DoubleEndedIterator<Item = f32>, c: C) {
    let w = r.w / KEEP as f32;
    for (i, x) in v.rev().enumerate() {
        let h = (r.h * x.clamp(0.0, 1.0)).max(1.0);
        g.fill(R::new(r.x + r.w - (i + 1) as f32 * w, r.y + r.h - h, w * 0.72, h), 0.8, c);
    }
}

impl app::App {
    pub fn open_monitor(&mut self, at: At) {
        self.toggle(Kind::Monitor, at);
        if matches!(self.pop, Some(Popup { kind: Kind::Monitor, .. })) { start(self.ctl, true); }
    }
    /// 采样到了：面板还开着就重绘，否则停止采样
    pub fn mon_tick(&mut self) { self.on_pop(|a| a.mon_draw()) }
    fn mon_draw(&mut self) {
        match self.pop.as_ref().map(|p| p.kind.id()) { Some(10) => self.draw_pop(), Some(2) if self.cfg.ctl_on("stats") => self.draw_pop(), _ => stop() }
    }

    pub fn monitor(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>) -> (f32, f32, f32) {
        let snap = SNAP.lock().unwrap().clone().unwrap_or_default();
        let s = &snap;
        let mac = self.cfg.mac_icons;
        let w = 404.0;
        let (x0, cw) = (M + 12.0, w - 24.0);
        let (fg, fg2) = (g.fg(), g.fg2());
        let over = |r: R| r.has(p.mouse.0, p.mouse.1);
        let last = |q: &VecDeque<f32>| q.back().copied().unwrap_or(0.0);
        // 占用很高时变红
        let tone = |v: f32| if v >= 90.0 { rgba(0xFF453A, 1.0) } else { g.accent };
        let draw_box = |r: R, rad: f32| {
            if mac { crate::popup::mac_card(g, r, g.soft(rad)); } else { g.fill(r, g.soft(rad), g.card()); }
        };
        if mac {
            let b = R::new(x0 - 2.0, M + 8.0, 28.0, 28.0);
            g.fill(b, 14.0, if over(b) { g.hover() } else { g.track() });
            crate::mac_icons::chevron_left(g, b.inset(4.0), fg);
            hits.push((b, Act::BackControl));
            g.text(t!("monitor.title"), R::new(x0 + 32.0, M + 10.0, 150.0, 24.0), 14.0, true, Al::L, fg);
        } else {
            g.text(t!("monitor.title"), R::new(x0 + 4.0, M + 10.0, 160.0, 24.0), 14.0, true, Al::L, fg);
        }
        g.text(&t!("monitor.uptime", span(unsafe { GetTickCount64() } / 1000)), R::new(x0 + 180.0, M + 10.0, cw - 184.0, 24.0), 11.5, false, Al::R, fg2);
        let mut y = M + 44.0;
        let half = (cw - 8.0) / 2.0;
        let card = |r: R, t: &str, v: &str, sub: &str| {
            draw_box(r, 14.0);
            g.text(t, R::new(r.x + 12.0, r.y + 7.0, 80.0, 18.0), 12.0, true, Al::L, fg2);
            g.text(v, R::new(r.x + 70.0, r.y + 5.0, r.w - 82.0, 22.0), 15.0, true, Al::R, fg);
            g.text(sub, R::new(r.x + 12.0, r.y + r.h - 23.0, r.w - 24.0, 17.0), 11.0, false, Al::L, fg2);
        };
        let at = |i: usize, y: f32| R::new(x0 + (i % 2) as f32 * (half + 8.0), y + (i / 2) as f32 * 100.0, half, 92.0);
        let plot = |r: R| R::new(r.x + 12.0, r.y + 31.0, r.w - 24.0, 36.0);
        let r = at(0, y);
        card(r, t!("monitor.cpu"), &format!("{:.0}%", last(&s.cpu)), &t!("monitor.cpu.sub", s.cores.len(), s.count));
        curve(g, plot(r), s.cpu.iter().map(|v| v / 100.0), tone(last(&s.cpu)));
        let r = at(1, y);
        card(r, t!("monitor.memory"), &format!("{:.0}%", last(&s.mem)), &t!("monitor.memory.sub", size(s.used), size(s.total)));
        curve(g, plot(r), s.mem.iter().map(|v| v / 100.0), tone(last(&s.mem)));
        let r = at(2, y);
        if s.gpu.is_empty() { card(r, t!("monitor.gpu"), "—", if s.count == 0 { t!("monitor.reading") } else { t!("monitor.gpu.none") }); } else {
            card(r, t!("monitor.gpu"), &format!("{:.0}%", last(&s.gpu)), &t!("monitor.gpu.sub", size(s.vram)));
            curve(g, plot(r), s.gpu.iter().map(|v| v / 100.0), tone(last(&s.gpu)));
        }
        let r = at(3, y);
        let (d, u) = (s.down.back().copied().unwrap_or(0.0), s.up.back().copied().unwrap_or(0.0));
        card(r, t!("monitor.net"), &rate(d), &t!("monitor.net.sub", rate(d), rate(u)));
        // 网速没有上限：以这段时间的最高值为满格，至少 100 KB/s
        let top = s.down.iter().copied().fold(1e5, f64::max);
        curve(g, plot(r), s.down.iter().map(|v| (v / top) as f32), g.accent);
        y += 200.0;
        // 各核心
        if !s.cores.is_empty() {
            let r = R::new(x0, y, cw, 46.0);
            draw_box(r, 14.0);
            g.text(t!("monitor.cores"), R::new(r.x + 12.0, y, 40.0, 46.0), 12.0, true, Al::L, fg2);
            let (bx, bw) = (r.x + 54.0, (cw - 66.0) / s.cores.len() as f32);
            for (i, v) in s.cores.iter().enumerate() {
                let q = R::new(bx + i as f32 * bw + bw * 0.14, y + 9.0, bw * 0.72, 28.0);
                g.fill(q, 2.0f32.min(q.w / 2.0), g.track());
                let h = q.h * v / 100.0;
                g.fill(R::new(q.x, q.y + q.h - h, q.w, h), 2.0f32.min(q.w / 2.0), tone(*v));
            }
            y += 54.0;
        }
        // 磁盘
        if !s.disks.is_empty() {
            let n = s.disks.len().min(6);
            let h = 32.0 + n.div_ceil(2) as f32 * 30.0;
            let r = R::new(x0, y, cw, h);
            draw_box(r, 14.0);
            g.text(t!("monitor.disk"), R::new(r.x + 12.0, y + 6.0, 60.0, 18.0), 12.0, true, Al::L, fg2);
            g.text(&t!("monitor.disk.sub", rate(s.read), rate(s.write)), R::new(r.x + 80.0, y + 6.0, cw - 92.0, 18.0), 11.5, false, Al::R, fg);
            for (i, (c, used, all)) in s.disks.iter().take(n).enumerate() {
                let q = R::new(r.x + 12.0 + (i % 2) as f32 * ((cw - 24.0) / 2.0 + 6.0), y + 28.0 + (i / 2) as f32 * 30.0, (cw - 36.0) / 2.0, 26.0);
                let k = *used as f32 / *all as f32;
                g.text(&t!("monitor.drive", c), R::new(q.x, q.y, 36.0, 17.0), 11.5, false, Al::L, fg);
                g.text(&t!("monitor.free", size(all - used)), R::new(q.x + 36.0, q.y, q.w - 36.0, 17.0), 11.0, false, Al::R, fg2);
                g.fill(R::new(q.x, q.y + 19.0, q.w, 4.0), 2.0, g.track());
                g.fill(R::new(q.x, q.y + 19.0, q.w * k, 4.0), 2.0, tone(k * 100.0));
            }
            y += h + 8.0;
        }
        let b = self.battery_card(g, R::new(x0, y, cw, 0.0));
        if b > 0.0 { y += b; }
        // 占用最多的应用
        let list = R::new(x0, y, cw, 34.0 + 6.0 * 24.0 + 4.0);
        draw_box(list, 14.0);
        g.text(t!("monitor.top"), R::new(list.x + 12.0, y + 7.0, 100.0, 20.0), 12.0, true, Al::L, fg2);
        for (i, t) in [t!("monitor.cpu"), t!("monitor.memory")].into_iter().enumerate() {
            let q = R::new(list.x + cw - 156.0 + i as f32 * 74.0, y + 6.0, 70.0, 22.0);
            if p.tab == i { g.fill(q, 11.0, g.accent); } else if over(q) { g.fill(q, 11.0, g.hover()); }
            g.text(t, q, 11.5, p.tab == i, Al::C, if p.tab == i { rgba(0xFFFFFF, 1.0) } else { fg });
            hits.push((q, Act::Tab(i)));
        }
        let mut v: Vec<&Proc> = s.procs.iter().collect();
        if p.tab == 0 { v.sort_by(|a, b| b.cpu.total_cmp(&a.cpu).then(b.mem.cmp(&a.mem))); } else { v.sort_by(|a, b| b.mem.cmp(&a.mem)); }
        for (i, q) in v.into_iter().take(6).enumerate() {
            let r = R::new(list.x + 12.0, y + 34.0 + i as f32 * 24.0, cw - 24.0, 24.0);
            g.text(&q.name, R { w: r.w - 160.0, ..r }, 12.5, false, Al::L, fg);
            g.text(&format!("{:.1}%", q.cpu), R::new(r.x + r.w - 150.0, r.y, 64.0, 24.0), 12.0, p.tab == 0, Al::R, if p.tab == 0 { fg } else { fg2 });
            g.text(&size(q.mem), R::new(r.x + r.w - 82.0, r.y, 82.0, 24.0), 12.0, p.tab == 1, Al::R, if p.tab == 1 { fg } else { fg2 });
        }
        y += list.h + 8.0;
        for (i, (t, e)) in [(t!("monitor.taskmgr"), "taskmgr.exe"), (t!("monitor.resmon"), "resmon.exe")].into_iter().enumerate() {
            let q = R::new(x0 + i as f32 * (half + 8.0), y, half, 30.0);
            draw_box(q, 15.0);
            if over(q) { g.fill(q, 15.0, g.hover()); }
            g.text(t, q, 12.0, false, Al::C, fg);
            hits.push((q, Act::Launch(e.into(), String::new())));
        }
        (w, y + 42.0 - M, 0.0)
    }

    /// 电池卡片：电量、充放电状态、剩余时间、功率。没有电池返回 0
    pub fn battery_card(&self, g: &Gfx, r: R) -> f32 {
        let Some(b) = sys::battery_info() else { return 0.0 };
        let r = R { h: 56.0, ..r };
        if self.cfg.mac_icons { crate::popup::mac_card(g, r, g.soft(14.0)); } else { g.fill(r, g.soft(14.0), g.card()); }
        let c = if b.pct <= 20 && !b.ac { rgba(0xFF453A, 1.0) } else if b.ac { rgba(0x30D158, 1.0) } else { g.accent };
        g.ring(r.x + 28.0, r.y + 28.0, 15.0, 4.0, 1.0, g.track());
        g.ring(r.x + 28.0, r.y + 28.0, 15.0, 4.0, b.pct as f32 / 100.0, c);
        g.glyph(if b.ac { 0xE945 } else { 0xE83F }, R::new(r.x + 13.0, r.y + 13.0, 30.0, 30.0), 11.0, g.fg());
        g.text(&t!("monitor.battery", b.pct), R::new(r.x + 54.0, r.y + 10.0, 150.0, 18.0), 12.5, true, Al::L, g.fg());
        g.text(&b.note(), R::new(r.x + 54.0, r.y + 29.0, r.w - 130.0, 17.0), 11.5, false, Al::L, g.fg2());
        if b.watt >= 0.1 { g.text(&format!("{:.1} W", b.watt), R::new(r.x + r.w - 76.0, r.y, 64.0, 56.0), 12.0, false, Al::R, g.fg2()); }
        64.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn samples() {
        let mut s = Sampler::new(true);
        s.read();
        std::thread::sleep(std::time::Duration::from_millis(300));
        s.read();
        let o = &s.out;
        assert!(o.cores.len() == std::thread::available_parallelism().unwrap().get() && (0.0..=100.0).contains(o.cpu.back().unwrap()));
        assert!(o.used > 0 && o.used < o.total && !o.disks.is_empty());
        // 自己这个进程一定在列表里，内存数值要对得上
        let me = std::env::current_exe().unwrap().file_stem().unwrap().to_string_lossy().to_string();
        let p = o.procs.iter().find(|p| p.name == me).unwrap();
        assert!(p.mem > 100 << 10 && p.mem < 2 << 30, "{}", p.mem);
        assert!(o.count > 20 && o.procs.iter().map(|p| p.mem).sum::<u64>() < o.total * 2);
    }
    #[test]
    fn texts() {
        assert_eq!((span(59), span(12_000), span(90_000)), ("1 分钟".into(), "3 小时 20 分".into(), "1 天 1 小时".into()));
        assert_eq!((size(3 << 29), size(5 << 20), rate(2.5e6)), ("1.5 GB".into(), "5 MB".into(), "2.5 MB/s".into()));
        let v = [("pid_1_engtype_3D".to_string(), 30.0), ("pid_2_engtype_3D".into(), 25.0), ("pid_1_engtype_VideoDecode".into(), 40.0)];
        assert_eq!(busiest(&v), 55.0);
    }
}
