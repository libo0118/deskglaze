//! 灵动岛：顶部中央的黑色胶囊，同时承载多个「活动」——倒计时、秒表、应用进度、正在播放、插件内容、文件中转站。
//! 主活动在胶囊里，其余缩成右侧的小圆点；音量、充电、耳机、断网等短暂提示；鼠标停留展开，滚轮切换。
//! 没有内容时窗口隐藏，没有动画时不重绘；不开对应功能就不检测。
use crate::app::*;
use crate::gfx::*;
use crate::panel::{El, Tag};
use crate::plugin::{Line, Place};
use crate::popup::Act;
use crate::*;
use std::time::Instant;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;

/// 展开后页签那一行的高度
const HEAD: f32 = 40.0;
/// 一行歌词的高度
const LINE: f32 = 24.0;
/// 插件页里标题下面最多多高，再多的到插件自己的面板里看
const TALL: f32 = 164.0;
/// 插件声明了 bare（不要标题、画布也上岛）时最多多高；屏幕矮的话还会再收
const TALL_BARE: f32 = 340.0;
/// 收起时画布的逻辑高度：胶囊的高矮随外观变，画布总在正中间，放不下就等比缩小
const THIN: f32 = 26.0;
/// 歌词换句滑动的秒数
pub const SLIDE: f64 = 0.42;
const GREEN: u32 = 0x30D158;
const ORANGE: u32 = 0xFF9F0A;
const RED: u32 = 0xFF453A;

/// 岛上的操作
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Do { Media(u8), Timer(u32), Add(u32), Pause, Stop, Watch, WatchStop, Page(A), Focus(isize), File(usize), CopyFiles, ClearFiles, Clip(usize), ClearClips, Go, /** 固定展开 */ Keep, Prefs, /** 切到播放器窗口 */ Player, Seek, Mute, Quick(u8), /** 插件页里的按钮，见 Island::acts */ El(usize), /** 打开插件自己的面板 */ Panel(usize) }

/// 短暂提示
#[derive(Clone)]
pub enum Flash { Volume(f32, bool), Power(u8, bool), /** 图标 颜色 标题 小字 点击 */ Msg(u32, u32, String, String, Option<Act>) }

/// 一个活动，展开后也是一页
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum A { Timer, Watch, Job(usize), Music(usize), Plug(usize), Privacy, Shelf, Clips, /** 最近的通知 */ Notes, Tools }

#[derive(Clone, PartialEq, Debug)]
struct Job { win: isize, name: String, pct: f32, state: u32 }

/// 与窗口无关的状态：换材质、换缩放重建窗口时不丢
#[derive(Default)]
pub struct Isle {
    /// 倒计时：(结束时刻, 总秒数, 暂停时剩余秒数)
    timer: Option<(Instant, f32, Option<f32>)>,
    /// 秒表：(已累计秒数, 本段起点)
    watch: Option<(f32, Option<Instant>)>,
    jobs: Vec<Job>,
    pub shelf: Vec<String>,
    /// 最近复制的文字，只在内存里，退出即消失
    pub clips: Vec<String>,
    /// 正在使用麦克风 / 摄像头的应用
    mic: Option<String>,
    cam: Option<String>,
    /// 主人选中的那一页；空则自动选最要紧的
    page: Option<A>,
    /// 固定展开，鼠标离开也不收起
    pub keep: bool,
    low: bool,
    caps: Option<bool>,
    out: String,
    beat: u8,
    /// 平常显示的两格：(种类, 文字, 数值)
    rest: Vec<(u32, String, f32)>,
    /// 通知页：(折行时的宽度, 每条和折好的正文)。只在看着这一页时更新
    notes: (f32, Vec<(notify::Note, Vec<String>)>),
}
impl Isle {
    fn left(&self) -> Option<f32> { self.timer.map(|t| t.2.unwrap_or_else(|| t.0.saturating_duration_since(Instant::now()).as_secs_f32())) }
    fn passed(&self) -> Option<f32> { self.watch.map(|w| w.0 + w.1.map(|t| t.elapsed().as_secs_f32()).unwrap_or(0.0)) }
    fn running(&self) -> bool { self.timer.is_some_and(|t| t.2.is_none()) || self.watch.is_some_and(|w| w.1.is_some()) }
}

pub struct Island {
    pub surf: Surface,
    /// 当前与目标尺寸；动画期间固定的画布
    cur: (f32, f32),
    to: (f32, f32),
    canvas: (f32, f32),
    pub open: bool,
    pub mouse: Option<(f32, f32)>,
    pub hits: Vec<(R, Do)>,
    /// 插件页里能点的元素：(插件, 动作)，和 hits 一起更新
    pub acts: Vec<(String, Act)>,
    pub flash: Option<(Flash, Instant)>,
    cover: Option<(u64, Option<ID2D1Bitmap>)>,
    last: Instant,
    /// 尺寸变化的速度（弹簧）与是否回弹
    vel: (f32, f32),
    pub springy: bool,
    /// 展开内容的尺寸：收起途中仍按它排版
    full: (f32, f32),
    /// 音乐条的位置（窗口内逻辑坐标）；live 时由单独的小图层绘制，岛本身不用跟着每帧重画
    pub eq: Option<R>,
    /// 正在拖动进度条：0..1
    pub drag: Option<f32>,
    pub live: bool,
    /// 音乐条的颜色：随岛是黑底还是融入顶栏而变
    pub beat_c: C,
    /// 按下鼠标的位置和按在什么上面：移开几像素就把文件拖出去
    grab: Option<(i32, i32, Do)>,
}

impl Island {
    pub fn new(scale: f32) -> windows::core::Result<Island> {
        let surf = Surface::bare(SURF_CLASS, false, scale)?;
        unsafe {
            DragAcceptFiles(surf.hwnd, true);
            for m in [WM_DROPFILES, 0x49] { let _ = ChangeWindowMessageFilterEx(surf.hwnd, m, MSGFLT_ALLOW, None); }
        }
        Ok(Island { surf, cur: (0.0, 0.0), to: (0.0, 0.0), canvas: (0.0, 0.0), open: false, mouse: None, hits: vec![], acts: vec![], flash: None, cover: None, last: Instant::now(), vel: (0.0, 0.0), springy: true, full: (0.0, 0.0), eq: None, drag: None, live: false, beat_c: rgba(0xFFFFFF, 1.0), grab: None })
    }
    pub fn moving(&self) -> bool { self.cur != self.to }
    /// 画布重建后封面要重新读
    pub fn forget_cover(&mut self) { self.cover = None; }
    pub fn visible(&self) -> bool { self.to.0 > 0.0 }
    /// 正要变成的大小
    pub fn size(&self) -> (f32, f32) { self.to }
    fn step(&mut self) {
        let dt = self.last.elapsed().as_secs_f32().min(0.04);
        self.last = Instant::now();
        // 展开时轻轻回弹，收起时干脆利落
        let z = if self.springy && self.to.1 >= self.cur.1 { 0.76 } else { 1.0 };
        let sp = fx::SPEED.load(std::sync::atomic::Ordering::Relaxed) as f32 / 100.0;
        spring(&mut self.cur.0, &mut self.vel.0, self.to.0, dt * sp, z);
        spring(&mut self.cur.1, &mut self.vel.1, self.to.1, dt * sp, z);
    }
}

/// 自检：动画每一帧的绘制毫秒数
#[cfg(feature = "shot")]
pub static FRAMES: std::sync::Mutex<Vec<f32>> = std::sync::Mutex::new(Vec::new());
/// 弹簧：z 小于 1 时略微冲过头再回来
fn spring(x: &mut f32, v: &mut f32, to: f32, dt: f32, z: f32) {
    const W: f32 = 19.0;
    // 小步积分，掉帧时也不会发散
    let n = (dt / 0.004).ceil().max(1.0);
    for _ in 0..n as i32 { *v += (W * W * (to - *x) - 2.0 * z * W * *v) * dt / n; *x += *v * dt / n; }
    if (to - *x).abs() < 0.5 && v.abs() < 12.0 { (*x, *v) = (to, 0.0); }
    *x = x.max(0.0);
}

/// 跳动的音柱：从低音到高音，高度来自正在播放的声音
pub fn bars(g: &Gfx, r: R, v: &[f32; crate::beat::N], c: C) {
    let w = 2.6;
    let gap = (r.w - w * v.len() as f32) / (v.len() - 1) as f32;
    for (i, k) in v.iter().enumerate() {
        let h = (r.h * k).max(w);
        g.fill(R::new(r.x + i as f32 * (w + gap), r.y + (r.h - h) / 2.0, w, h), w / 2.0, c);
    }
}

/// 与 bars 相同的样子，直接写进像素；r 是物理像素，s 是缩放
pub fn bars_px(px: &mut [u8], (w, h): (i32, i32), r: R, s: f32, v: &[f32; crate::beat::N], c: C) {
    let bw = 2.6 * s;
    let gap = (r.w - bw * v.len() as f32) / (v.len() - 1) as f32;
    let (rad, mid) = (bw / 2.0, r.y + r.h / 2.0);
    for (i, k) in v.iter().enumerate() {
        let (x0, half) = (r.x + i as f32 * (bw + gap), (r.h * k).max(bw) / 2.0);
        for x in (x0.floor() as i32 - 1).max(0)..(x0 + bw).ceil().min(w as f32 - 1.0) as i32 + 1 {
            for y in ((mid - half).floor() as i32 - 1).max(0)..((mid + half).ceil() as i32 + 1).min(h) {
                // 到胶囊中轴的距离 → 边缘抗锯齿
                let dy = ((y as f32 + 0.5 - mid).abs() - (half - rad)).max(0.0);
                let a = (rad - (x as f32 + 0.5 - x0 - rad).hypot(dy) + 0.5).clamp(0.0, 1.0) * c.a;
                if a <= 0.0 || x >= w { continue; }
                let p = &mut px[((y * w + x) * 4) as usize..][..4];
                for (p, c) in p.iter_mut().zip([c.b, c.g, c.r, 1.0]) { *p = (*p).max((c * a * 255.0) as u8); }
            }
        }
    }
}

/// 关掉「平常也显示」后留在屏幕上沿的细线：(宽, 高)
const LINE_BOX: (f32, f32) = (120.0, 6.0);
/// 平常显示的一格里，图标占的宽度
fn lead_w(k: u32) -> f32 { if k == 6 { 32.0 } else { 21.0 } }
/// 通知页：文字从图标右边多远开始；一条多高，没有正文的也留出图标的高度
const NOTE_X: f32 = 40.0;
fn note_h(body: &[String]) -> f32 { 30.0 + body.len().max(1) as f32 * 17.0 }
fn mix(a: C, b: C, t: f32) -> C { let f = |a: f32, b: f32| a + (b - a) * t; C { r: f(a.r, b.r), g: f(a.g, b.g), b: f(a.b, b.b), a: f(a.a, b.a) } }

fn ease(x: f32) -> f32 { let x = x.clamp(0.0, 1.0); 1.0 - (1.0 - x).powi(3) }
/// 今天前后 d 天是几号
fn day_near(n: &windows::Win32::Foundation::SYSTEMTIME, d: i32) -> i32 {
    let len = |y: i32, m: i32| match m { 4 | 6 | 9 | 11 => 30, 2 => if y % 4 == 0 && y % 100 != 0 || y % 400 == 0 { 29 } else { 28 }, _ => 31 };
    let (y, m, v) = (n.wYear as i32, n.wMonth as i32, n.wDay as i32 + d);
    if v < 1 { v + if m == 1 { 31 } else { len(y, m - 1) } } else if v > len(y, m) { v - len(y, m) } else { v }
}
/// 65 → 1:05，3700 → 1:01:40
fn hms(s: f32) -> String { let s = s.max(0.0) as u64; if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) } }
fn base_name(p: &str) -> String { p.trim_end_matches('\\').rsplit('\\').next().unwrap_or(p).to_string() }

/// 正在使用某项隐私能力的应用（Windows 自己的使用记录：开始过、还没结束）。
/// 使用记录在注册表里：挂一个变化通知，没变过就沿用上次的结果，不必每次都把整棵子树读一遍
fn using(cap: &str) -> Option<String> {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
    use windows::Win32::System::Registry::*;
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
    struct Watch { cap: String, key: HKEY, ev: HANDLE, last: Option<String> }
    thread_local! { static WATCH: std::cell::RefCell<Vec<Watch>> = const { std::cell::RefCell::new(Vec::new()) }; }
    let arm = |k: HKEY, e: HANDLE| unsafe { RegNotifyChangeKeyValue(k, true, REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET, Some(e), true).is_ok() };
    WATCH.with(|w| {
        let mut w = w.borrow_mut();
        if let Some(i) = w.iter().position(|u| u.cap == cap) {
            if unsafe { WaitForSingleObject(w[i].ev, 0) } != WAIT_OBJECT_0 { return w[i].last.clone(); }
            // 先重新挂上再读，读的途中又变也不会漏
            if arm(w[i].key, w[i].ev) { w[i].last = using_scan(cap); return w[i].last.clone(); }
            let u = w.remove(i);
            unsafe { let _ = RegCloseKey(u.key); let _ = CloseHandle(u.ev); }
            return using_scan(cap);
        }
        unsafe {
            let mut k = HKEY::default();
            let path = format!("Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\{cap}");
            if RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(&path), None, KEY_READ | KEY_NOTIFY, &mut k).is_ok() {
                match CreateEventW(None, false, false, None) {
                    Ok(e) if arm(k, e) => { let last = using_scan(cap); w.push(Watch { cap: cap.into(), key: k, ev: e, last: last.clone() }); return last; }
                    Ok(e) => { let _ = CloseHandle(e); let _ = RegCloseKey(k); }
                    Err(_) => { let _ = RegCloseKey(k); }
                }
            }
        }
        // 监听不了：照旧每次都读
        using_scan(cap)
    })
}
fn using_scan(cap: &str) -> Option<String> {
    use windows::core::{HSTRING, PCWSTR, PWSTR};
    use windows::Win32::System::Registry::*;
    let root = format!("Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\{cap}");
    for (path, plain) in [(root.clone(), false), (format!("{root}\\NonPackaged"), true)] {
        unsafe {
            let mut k = HKEY::default();
            if RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(&path), None, KEY_READ, &mut k).is_err() { continue; }
            let mut hit = None;
            for i in 0..400 {
                let (mut b, mut n) = ([0u16; 300], 300u32);
                if RegEnumKeyExW(k, i, Some(PWSTR(b.as_mut_ptr())), &mut n, None, None, None, None).is_err() { break; }
                let get = |v: PCWSTR| { let (mut x, mut c) = (0u64, 8u32); RegGetValueW(k, PCWSTR(b.as_ptr()), v, RRF_RT_REG_QWORD, None, Some(&mut x as *mut _ as _), Some(&mut c)).is_ok().then_some(x) };
                if get(windows::core::w!("LastUsedTimeStart")).is_some_and(|x| x > 0) && get(windows::core::w!("LastUsedTimeStop")) == Some(0) {
                    let s = String::from_utf16_lossy(&b[..n as usize]);
                    hit = Some(if plain { tasks::display_name(&s.replace('#', "\\")).unwrap_or_else(|| s.rsplit('#').next().unwrap_or("").trim_end_matches(".exe").into()) } else { s.split('_').next().unwrap_or("").rsplit('.').next().unwrap_or("").into() });
                    break;
                }
            }
            let _ = RegCloseKey(k);
            if hit.is_some() { return hit; }
        }
    }
    None
}

/// 媒体会话或名单里的 app 是不是这个程序：打包应用报 AUMID，桌面应用多半报 exe 名
fn same_app(app: &str, exe: &str, aumid: &str) -> bool {
    let base = |s: &str| s.rsplit(['\\', '/']).next().unwrap_or("").to_lowercase();
    !app.is_empty() && (app.eq_ignore_ascii_case(aumid) || base(app) == base(exe))
}
/// 不上岛的应用，存成「应用?显示名/应用?显示名」，这两个符号都不会出现在文件名里
pub fn hush_list(s: &str) -> Vec<(&str, &str)> { s.split('/').filter_map(|x| x.split_once('?')).filter(|x| !x.0.is_empty()).collect() }
/// 名单里没有就加上，有就去掉
pub fn hush_flip(s: &str, app: &str, name: &str) -> String {
    let clean = |s: &str| s.chars().filter(|c| !c.is_control() && !matches!(c, '/' | '?')).collect::<String>();
    let (app, name) = (clean(app), clean(name));
    let mut v = hush_list(s);
    let n = v.len();
    v.retain(|x| !x.0.eq_ignore_ascii_case(&app));
    if v.len() == n && !app.is_empty() { v.push((&app, &name)); }
    v.iter().map(|x| format!("{}?{}", x.0, x.1)).collect::<Vec<_>>().join("/")
}

impl App {
    /// 正在播放的内容能不能上岛：视频默认不上，主人还可以单独去掉某个应用
    pub fn isle_hears(&self) -> bool {
        let set = |k| self.cfg.val(plugin::ISLE, k).unwrap_or("");
        media::get(|n| (!n.video || set(plugin::ISLE_VIDEO) == "1") && !hush_list(set(plugin::ISLE_NOPLAY)).iter().any(|x| x.0.eq_ignore_ascii_case(&n.app))).unwrap_or(true)
    }
    /// 岛上有正在播放的内容
    fn isle_plays(&self) -> bool { media::playing() && self.isle_hears() }
    /// 这个窗口的任务栏进度不上岛：主人去掉的，或者它是正在用的播放器，报的是播放进度。浏览器报的只会是下载
    fn job_hushed(&self, w: &tasks::Win, player: &str) -> bool {
        same_app(player, &w.exe, &w.aumid) && !crate::dock::is_browser(&w.exe)
            || hush_list(self.cfg.val(plugin::ISLE, plugin::ISLE_NOJOB).unwrap_or("")).iter().any(|x| same_app(x.0, &w.exe, &w.aumid))
    }
    /// 岛的功能和外观只听官方的灵动岛插件：别的插件不能改，也不会把主人关掉的又打开
    fn feat(&self, k: &str) -> bool { self.plugins.isle().is_some_and(|p| p.feats.iter().any(|f| f == k)) }

    /// 当前的活动，重要的在前；末尾总有一个工具页
    fn acts(&self) -> Vec<A> {
        let s = &self.isle;
        let mut v = vec![];
        if s.timer.is_some() { v.push(A::Timer); }
        v.extend((0..s.jobs.len()).map(A::Job));
        if s.watch.is_some() { v.push(A::Watch); }
        // 音乐和插件按主人排的先后；暂停的音乐让位，不要紧的插件排最后
        let (mut paused, mut low) = (None, vec![]);
        for id in self.plugins.isle_line() {
            let music = id == plugin::ISLE_MUSIC;
            let Some(i) = self.plugins.list.iter().position(|p| p.id == if music { plugin::ISLE } else { id }) else { continue };
            let p = &self.plugins.list[i];
            if music {
                if p.place != Place::Island || !p.visible() || !self.isle_hears() { continue; }
                if media::playing() { v.push(A::Music(i)); } else { paused = Some(A::Music(i)); }
            } else {
                match p.on_isle() { Some(plugin::Level::Passive) => low.push(A::Plug(i)), Some(_) => v.push(A::Plug(i)), None => {} }
            }
        }
        v.extend(paused);
        if s.mic.is_some() || s.cam.is_some() { v.push(A::Privacy); }
        if !s.shelf.is_empty() { v.push(A::Shelf); }
        v.extend(low);
        v.push(A::Tools);
        v
    }
    /// 清单里 opt_名称= 的值
    fn isle_opt(&self, k: &str) -> u32 { self.plugins.isle().and_then(|p| p.opts.iter().find(|o| o.0 == k)).and_then(|o| o.1.parse().ok()).unwrap_or(0) }
    /// 展开后的页签；没有活动时也能翻到文件、剪贴板和最近的通知
    fn pages(&self) -> Vec<A> {
        let v = self.acts();
        let mut o = vec![A::Tools];
        o.extend(v.iter().copied().filter(|a| matches!(a, A::Music(_))));
        o.extend(v.iter().copied().filter(|a| !matches!(a, A::Music(_) | A::Tools | A::Shelf) && !matches!(a, A::Job(k) if *k > 0)));
        // 页签放不下时少列几个插件
        let most = ((self.isle_w() - 90.0) / 36.0) as usize - 3;
        while o.len() > most { let Some(k) = o.iter().rposition(|a| matches!(a, A::Plug(_))) else { break }; o.remove(k); }
        o.push(A::Shelf);
        if self.feat("hist") { o.push(A::Clips); }
        o.push(A::Notes);
        o
    }
    /// 只当小圆点的插件
    fn minor(&self, a: A) -> bool { matches!(a, A::Plug(k) if self.plugins.list.get(k).is_none_or(|p| p.on_isle() == Some(plugin::Level::Passive))) }
    /// 只有暂停的音乐、不要紧的插件，没有别的活动：收起时回到平常的样子，它们缩成小圆点
    fn resting(&self) -> bool { !self.isle_plays() && self.acts().iter().all(|a| matches!(a, A::Music(_) | A::Tools) || self.minor(*a)) }
    /// 没有活动，又关掉了「平常也显示」：收起时只留一条细线
    fn isle_quiet(&self) -> bool { !self.feat("idle") && self.island.as_ref().is_some_and(|i| i.flash.is_none()) && self.resting() }
    fn isle_line(&self) -> bool { self.isle_quiet() && !self.island.as_ref().is_some_and(|i| i.open) }
    /// 平常显示的内容。1 时钟 2 日期 3 天气 4 处理器 5 内存 6 电量
    fn isle_rest(&self) -> Vec<(u32, String, f32)> {
        // 不显示就不取，天气也不联网
        if !self.feat("idle") { return vec![]; }
        let n = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        let v = [self.isle_opt("left"), self.isle_opt("right")];
        let load = if v.iter().any(|k| matches!(k, 4 | 5)) { plugin::load() } else { (0, 0) };
        v.into_iter().filter_map(|k| Some(match k {
            1 => (k, crate::config::fmt_time("HH:mm", &n), (n.wHour as f32 % 12.0) * 60.0 + n.wMinute as f32),
            2 => (k, crate::config::fmt_time(t!("date.weekday"), &n), n.wDay as f32),
            3 => {
                let city = self.plugins.isle().and_then(|p| p.opts.iter().find(|o| o.0 == "city")).map(|o| o.1.clone()).unwrap_or_default();
                match crate::weather::get(&city) {
                    Some(w) => (k, format!("{}° {}", w.temp, crate::weather::name(w.code)), w.code as f32 * 2.0 + w.day as u8 as f32),
                    None => (k, if city.trim().is_empty() { t!("island.city").into() } else { t!("island.weather.wait").into() }, 4.0),
                }
            }
            4 => (k, format!("CPU {}%", load.0), load.0 as f32),
            5 => (k, t!("island.memory", load.1), load.1 as f32),
            6 => { let (p, ac) = self.st.battery?; (k, format!("{p}%"), p as f32 + if ac { 1000.0 } else { 0.0 }) }
            _ => return None,
        })).collect()
    }
    /// 能翻的页：展开时是全部页签，收起时只有正在进行的活动
    fn turn(&self) -> Vec<A> {
        if self.island.as_ref().is_some_and(|i| i.open) { return self.pages(); }
        let mut v = self.acts();
        if v.len() > 1 && !self.resting() { v.pop(); }
        v
    }
    /// (主活动, 旁边的小圆点)
    fn stage(&self) -> (A, Vec<A>) {
        let (v, all) = (self.turn(), self.acts());
        if !self.island.as_ref().is_some_and(|i| i.open) && self.resting() {
            // 点了某个插件的小圆点：先看它
            let k = self.isle.page.filter(|a| matches!(a, A::Plug(_)) && all.contains(a)).unwrap_or(A::Tools);
            return (k, all.into_iter().filter(|a| *a != k && *a != A::Tools).take(2).collect());
        }
        let want = self.isle.page.or(all.first().copied()).map(|a| if matches!(a, A::Job(_)) && !v.contains(&a) { A::Job(0) } else { a });
        let k = want.filter(|a| v.contains(a)).unwrap_or(v[0]);
        (k, all.into_iter().filter(|a| *a != k && *a != A::Tools).take(2).collect())
    }
    fn isle_h(&self) -> f32 { if self.cfg.bar_on() && !self.cfg.low() { if self.notch() { self.cfg.bar_gap + self.cfg.bar_h } else { (self.cfg.bar_h - 2.0).max(26.0) } } else { 32.0 } }
    /// 贴住屏幕上沿的刘海；否则是悬浮的胶囊
    fn notch(&self) -> bool { self.isle_opt("shape") == 0 }
    /// 收起时的 (宽, 高)；没有内容返回 None
    fn island_compact(&self) -> Option<(f32, f32)> {
        let i = self.island.as_ref()?;
        let h = self.isle_h();
        let bold = self.cfg.bar_bold;
        let tw = |s: &str, step: f32| (self.g.width(s, 12.5, bold) / step).ceil() * step;
        match &i.flash {
            Some((Flash::Msg(_, _, t, s, _), _)) => return Some((64.0 + ((self.g.width(t, 12.5, true) / 8.0).ceil() * 8.0).max(self.g.width(s, 11.5, false)).clamp(90.0, 300.0), if s.is_empty() { h } else { h.max(46.0) })),
            Some(_) => return Some((232.0, h)),
            None => {}
        }
        if self.isle_line() { return Some(LINE_BOX); }
        let (a, _) = self.stage();
        let w = match a {
            A::Tools | A::Clips | A::Notes => if self.isle.rest.is_empty() { 80.0 } else { self.isle.rest.iter().map(|s| lead_w(s.0) + tw(&s.1, 6.0)).sum::<f32>() + (self.isle.rest.len() - 1) as f32 * 16.0 + 24.0 },
            A::Timer => h + tw(&hms(self.isle.left().unwrap_or(0.0)), 12.0) + 14.0,
            A::Watch => h + tw(&hms(self.isle.passed().unwrap_or(0.0)), 12.0) + 14.0,
            A::Job(k) => h + tw(&self.isle.jobs[k].name, 12.0).min(150.0) + 56.0,
            A::Shelf => h + tw(&t!("island.files", self.isle.shelf.len()), 8.0) + 14.0,
            A::Privacy => h + tw(self.isle.cam.as_ref().or(self.isle.mic.as_ref()).map(String::as_str).unwrap_or(""), 12.0).min(160.0) + 16.0,
            A::Music(k) | A::Plug(k) => {
                let p = &self.plugins.list[k];
                if !p.isle_draw().is_empty() {
                    p.isle_w()
                } else {
                    let b = p.isle_bar();
                    let lead = if p.cover || b.icon != 0 || b.value.is_some() { h } else { 14.0 };
                    // 宽度取整，歌词换行时不频繁抖动
                    lead + tw(&b.text, 24.0).clamp(24.0, 300.0) + if p.anim { 34.0 } else { 14.0 }
                }
            }
        };
        Some((w, h))
    }
    /// 顶栏要让出的宽度
    pub fn island_gap(&self) -> f32 {
        if self.away() || self.cfg.low() || self.isle_quiet() || !self.island.as_ref().is_some_and(|i| i.visible()) { return 0.0; }
        let n = if self.island.as_ref().is_some_and(|i| i.flash.is_some()) { 0 } else { self.stage().1.len() };
        self.island_compact().map(|c| c.0 + if self.notch() { 28.0 } else { 16.0 } + n as f32 * 2.0 * (self.isle_h() + 6.0)).unwrap_or(0.0)
    }
    /// 展开后的宽度
    fn isle_w(&self) -> f32 { [520.0, 600.0, 440.0][self.isle_opt("size").min(2) as usize] }
    /// 展开后的高度
    fn isle_open_h(&self, a: A) -> f32 {
        let s = &self.isle;
        HEAD + match a {
            A::Music(_) => (self.isle_opt("lines") as f32 * LINE).max(74.0) + 34.0,
            A::Timer | A::Watch => 62.0,
            A::Job(_) => 8.0 + s.jobs.len().min(5) as f32 * 42.0,
            A::Shelf => if s.shelf.is_empty() { 92.0 } else { 46.0 + s.shelf.len().min(12).div_ceil(6) as f32 * 78.0 },
            A::Clips => if s.clips.is_empty() { 64.0 } else { 44.0 + s.clips.len().min(6).div_ceil(2) as f32 * 30.0 },
            A::Notes => if s.notes.1.is_empty() { 64.0 } else { 8.0 + s.notes.1.iter().map(|n| note_h(&n.1)).sum::<f32>() },
            A::Plug(k) => {
                let (els, h) = self.isle_els(k);
                (if self.plugins.list[k].isle_bare() && !els.is_empty() { 14.0 } else { 62.0 }) + h
            }
            A::Privacy => 12.0 + (s.mic.is_some() as u8 + s.cam.is_some() as u8).max(1) as f32 * 36.0,
            A::Tools => 128.0,
        }
    }

    /// 插件页标题下面的内容：取插件面板里岛上放得下的几种元素。画布只在插件声明了 bare 时才要，否则会把原来显示的几行挤掉。返回 (元素和位置, 高度)
    fn isle_els(&self, k: usize) -> (Vec<(El, R)>, f32) {
        let Some(p) = self.plugins.list.get(k) else { return (vec![], 0.0) };
        let bare = p.isle_bare();
        let v: Vec<El> = p.els().iter().filter(|e| matches!(e.tag, Tag::Row | Tag::Bar | Tag::Button | Tag::Cell) || bare && e.tag == Tag::Canvas).take(24).cloned().collect();
        let cap = if bare { TALL_BARE.min((self.screen.bottom - self.screen.top) as f32 / self.scale - HEAD - 14.0 - 24.0) } else { TALL };
        let l = panel::lay(&v, -panel::PAD, self.isle_w() - 36.0 + 2.0 * panel::PAD, |_, _| 1);
        let v: Vec<(El, R)> = l.at.into_iter().filter(|(_, r)| r.y + r.h <= cap).map(|(i, r)| (v[i].clone(), r)).collect();
        let h = v.iter().map(|(_, r)| r.y + r.h).fold(0.0, f32::max);
        (v, if h > 0.0 { h + 4.0 } else { 0.0 })
    }
    /// 岛上正在用的图片，清理缓存时要留着
    pub fn isle_pics(&self) -> Vec<String> {
        let Some(i) = &self.island else { return vec![] };
        let open = i.open || i.moving();
        self.plugins.list.iter().filter(|p| p.on_isle().is_some()).flat_map(|p| {
            let page = p.els().iter().filter(move |e| open && p.isle_bare() && e.tag == Tag::Canvas).flat_map(|e| &e.draw);
            p.isle_draw().iter().chain(page).filter_map(|o| match o { crate::canvas::Op::Img(_, f) => panel::pic_file(&p.id, &p.dir, f), _ => None })
        }).map(|f| f.to_string_lossy().into_owned()).collect()
    }
    /// 图片读好后岛要不要补画：展开着，或者收起时的画布里有图片
    pub fn isle_pic_due(&self) -> bool {
        self.island.as_ref().is_some_and(|i| i.open || i.visible() && matches!(self.stage().0, A::Plug(k) | A::Music(k) if self.plugins.list[k].isle_draw().iter().any(|o| matches!(o, crate::canvas::Op::Img(..)))))
    }
    /// 正展开着看的插件：它面板里的变量要跟着更新
    pub fn isle_plug(&self) -> Option<String> {
        if !self.island.as_ref().is_some_and(|i| i.open && i.flash.is_none()) { return None; }
        match self.stage().0 { A::Plug(k) => self.plugins.list.get(k).map(|p| p.id.clone()), _ => None }
    }
    /// 展开或翻到了某个插件：内容太旧就重新运行，和打开它的面板一样
    fn isle_show(&mut self) {
        let Some(id) = self.isle_plug() else { return };
        self.plugins.show(&id);
        self.plug_tick();
        self.island_update();
    }
    /// 要紧的插件活动弹一下；勿扰、全屏、正展开着看时不打断
    pub fn isle_pops(&mut self) {
        for id in std::mem::take(&mut self.plugins.pops) {
            if self.cfg.dnd || self.full || self.island.as_ref().is_none_or(|i| i.open) { continue; }
            let Some(p) = self.plugins.list.iter().find(|p| p.id == id && p.on_isle().is_some()) else { continue };
            let b = p.isle_bar();
            let f = Flash::Msg(if b.icon != 0 { b.icon } else { 0xEA86 }, b.color.unwrap_or(0x0A84FF), p.isle_text().into(), Some(p.isle_sub()).filter(|s| *s != p.isle_text()).unwrap_or("").into(), Some(Act::PlugOpen(id)));
            self.island_flash(f);
        }
    }

    /// 按启用的插件创建 / 销毁：没有官方的灵动岛插件就没有岛，别的插件不能单独撑起来
    pub fn island_sync(&mut self) {
        if self.away() { return self.home(|a| a.island_sync()); }
        let want = self.plugins.isle().is_some();
        if want != self.island.is_some() { self.island = if want { Island::new(self.scale).ok() } else { None }; }
        // 复制链接时提示：只在打开时监听剪贴板
        thread_local! { static CLIP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
        let clip = want && (self.feat("clip") || self.feat("hist"));
        if !self.feat("hist") { self.isle.clips.clear(); }
        if CLIP.replace(clip) != clip { unsafe { use windows::Win32::System::DataExchange::*; let _ = if clip { AddClipboardFormatListener(self.ctl) } else { RemoveClipboardFormatListener(self.ctl) }; } }
        if !want { notify::forget_all(); self.isle.notes = Default::default(); }
        if !self.feat("mic") { (self.isle.mic, self.isle.cam) = (None, None); }
        self.isle_progress();
        self.isle.rest = if want { self.isle_rest() } else { vec![] };
        self.island_update();
    }

    /// 内容变化后重新计算目标尺寸并重绘
    pub fn island_update(&mut self) {
        if self.away() { return self.home(|a| a.island_update()); }
        self.isle_notes_load();
        let c = self.island_compact();
        let was = self.island_gap();
        let (bw, big, springy) = (self.isle_w(), self.isle_open_h(self.stage().0), self.feat("bounce"));
        let Some(i) = &mut self.island else { return };
        let going = i.moving();
        i.springy = springy;
        if i.open && i.flash.is_none() && c.is_some() { i.full = (bw, big); }
        i.to = match c { Some(_) if i.open && i.flash.is_none() => (bw, big), Some(c) => c, None => (0.0, 0.0) };
        if c.is_none() { i.open = false; }
        // 首次出现从中间一点展开
        if i.cur.0 == 0.0 && i.to.0 > 0.0 { i.cur = (i.to.1, i.to.1); }
        // 给回弹留一点余量
        let room = |a: f32, b: f32| a.max(b) + (a - b).abs() * 0.08 + 2.0;
        i.canvas = (room(i.cur.0, i.to.0), room(i.cur.1, i.to.1));
        // 正在动的时候只是换了内容：计时接着走，否则这一段时间就凭空丢了，看着像顿了一下
        if !going { i.last = Instant::now(); }
        // 还在动的话这一帧马上由 island_tick 画，不必先画一遍
        if !i.moving() { self.island_draw(); }
        if self.island_gap() != was { self.draw_bar(); }
    }
    /// 现在调音量，岛会不会显示；条件和 island_flash 里的一致，只在主位上调用
    pub fn isle_volume(&self) -> bool { !self.full && self.feat("volume") && self.island.as_ref().is_some_and(|i| !i.open) }
    pub fn island_flash(&mut self, f: Flash) {
        if self.away() { return self.home(|a| a.island_flash(f)); }
        let on = match &f { Flash::Volume(..) => self.feat("volume"), Flash::Power(..) => self.feat("power"), _ => true };
        let secs = match &f { Flash::Msg(_, _, _, s, go) => if go.is_some() || !s.is_empty() { self.cfg.toast_secs } else { 2.6 }, _ => 1.6 };
        let Some(i) = &mut self.island else { return };
        // 正展开着用时，调音量不打断
        if self.full || !on || i.open && matches!(f, Flash::Volume(..)) { return; }
        i.flash = Some((f, Instant::now()));
        i.open = false;
        self.timer(T_FLASH, (secs * 1000.0) as u32);
        self.island_update();
        self.draw_bar();
    }
    pub fn say(&mut self, ic: u32, c: u32, t: &str, s: &str) { self.island_flash(Flash::Msg(ic, c, t.into(), s.into(), None)); }
    pub fn island_tick(&mut self) {
        #[cfg(feature = "shot")]
        let t = Instant::now();
        if let Some(i) = &mut self.island { i.step(); }
        self.island_draw();
        #[cfg(feature = "shot")]
        FRAMES.lock().unwrap().push(t.elapsed().as_secs_f32() * 1000.0);
    }

    // ---------- 事件来源 ----------

    /// 倒计时、秒表每半秒走一次；都停了就不再计时
    pub fn isle_beat(&mut self) {
        if self.isle.timer.is_some_and(|t| t.2.is_none()) && self.isle.left().is_some_and(|l| l <= 0.0) {
            let total = self.isle.timer.take().map(|t| t.1).unwrap_or(0.0);
            unsafe { let _ = windows::Win32::System::Diagnostics::Debug::MessageBeep(MB_ICONEXCLAMATION); }
            self.say(0xE916, ORANGE, t!("island.timer.end"), &t!("island.timer.done", (total / 60.0).round().max(1.0)));
        }
        if self.isle.running() { self.timer(T_BEAT, 500); } else { self.untimer(T_BEAT); }
        if self.island.as_ref().is_some_and(|i| i.flash.is_none()) { self.island_update(); }
    }
    /// 每秒一次的轻量检查
    pub fn isle_second(&mut self) {
        if self.island.is_none() || self.full { return; }
        if self.feat("lock") {
            let on = unsafe { GetKeyState(VK_CAPITAL.0 as i32) } & 1 != 0;
            if self.isle.caps.replace(on).is_some_and(|o| o != on) { self.say(0xE84B, if on { GREEN } else { 0xFFFFFF }, if on { t!("island.caps.on") } else { t!("island.caps.off") }, ""); }
        }
        self.isle.beat = (self.isle.beat + 1) % 3;
        // 整分钟时立刻更新时间，其余三秒一次
        if self.isle.beat == 0 || unsafe { windows::Win32::System::SystemInformation::GetLocalTime() }.wSecond == 0 {
            let r = self.isle_rest();
            if r != self.isle.rest { self.isle.rest = r; if self.stage().0 == A::Tools { self.island_update(); } }
        }
        if self.isle.beat == 0 {
            if self.feat("mic") {
                let n = (using("microphone"), using("webcam"));
                if n != (self.isle.mic.clone(), self.isle.cam.clone()) { (self.isle.mic, self.isle.cam) = n; self.island_update(); self.draw_bar(); }
            }
            self.isle_battery();
        }
    }
    pub fn isle_battery(&mut self) {
        let Some((p, ac)) = self.st.battery else { return };
        if ac || p > 25 { self.isle.low = false; }
        else if p <= 20 && !self.isle.low && self.feat("low") { self.isle.low = true; self.say(0xE850, RED, t!("island.battery.low"), &t!("island.battery.left", p)); }
    }
    pub fn isle_net(&mut self, n: sys::Net) {
        if !self.feat("net") { return; }
        match n { sys::Net::Off => self.say(0xEB55, RED, t!("island.net.off"), ""), sys::Net::Wifi => self.say(0xE701, GREEN, t!("island.net.wifi"), ""), sys::Net::Wired => self.say(0xE839, GREEN, t!("island.net.wired"), "") }
    }
    /// 换了输出设备：插上耳机、连上蓝牙音箱等
    pub fn isle_output(&mut self) {
        let n = self.audio.as_ref().and_then(|a| a.outputs().into_iter().find(|o| o.2)).map(|o| o.1).unwrap_or_default();
        let old = std::mem::replace(&mut self.isle.out, n.clone());
        if !old.is_empty() && !n.is_empty() && old != n && self.feat("device") { self.say(0xE7F6, 0x64D2FF, &n, t!("island.output")); }
    }
    pub fn isle_dnd(&mut self) { if self.feat("dnd") { let on = self.cfg.dnd; self.say(0xE7ED, 0xBF5AF2, if on { t!("island.dnd.on") } else { t!("island.dnd.off") }, ""); } }
    /// 复制了网址：点一下打开
    pub fn isle_clip(&mut self) {
        if self.feat("hist") {
            if let Some(t) = tasks::clip_note() {
                self.isle.clips.retain(|c| *c != t);
                self.isle.clips.insert(0, t);
                self.isle.clips.truncate(20);
                if self.island.as_ref().is_some_and(|i| i.open) { self.island_update(); }
            }
        }
        if !self.feat("clip") { return; }
        let t = tasks::clip_text();
        if !(t.starts_with("https://") || t.starts_with("http://")) || t.contains(char::is_whitespace) || t.len() > 2000 { return; }
        let host = t.split('/').nth(2).unwrap_or("").to_string();
        self.island_flash(Flash::Msg(0xE71B, 0x0A84FF, t!("island.link").into(), host, Some(Act::Launch(t, String::new()))));
    }
    /// 应用在任务栏上报告的进度（下载、复制、安装、转码……）
    pub fn isle_progress(&mut self) {
        let mut v = vec![];
        let player = media::get(|n| n.app.clone()).unwrap_or_default();
        if self.island.is_some() && self.feat("jobs") {
            let t = tray::TASKS.lock().unwrap();
            for w in &self.wins { if let Some(k) = t.get(&w.hwnd).filter(|k| k.state != 0 && !self.job_hushed(w, &player)) { v.push(Job { win: w.hwnd, name: self.name_of(w), pct: if k.state == 1 { -1.0 } else { (k.progress as f32 / 65534.0).clamp(0.0, 1.0) }, state: k.state }); } }
        }
        if v == self.isle.jobs { return; }
        let old = std::mem::replace(&mut self.isle.jobs, v);
        // 走到接近末尾后消失，视为完成；刚被去掉的不算
        if let Some(j) = old.iter().find(|o| o.pct > 0.9 && !self.wins.iter().any(|w| w.hwnd == o.win && self.job_hushed(w, &player)) && !self.isle.jobs.iter().any(|n| n.win == o.win)) {
            let (n, w) = (j.name.clone(), j.win);
            self.island_flash(Flash::Msg(0xE73E, GREEN, n, t!("island.job.done").into(), Some(Act::Activate(w))));
        } else { self.island_update(); }
        self.draw_bar();
    }
    pub fn isle_drop(&mut self, files: Vec<String>) {
        for f in files { if !self.isle.shelf.contains(&f) && self.isle.shelf.len() < 50 { self.isle.shelf.push(f); } }
        self.isle.page = Some(A::Shelf);
        // 放下后展开给主人看一眼，鼠标不在上面会自己收起
        if let Some(i) = &mut self.island { i.open = true; }
        self.timer(T_ISLE, 2200);
        self.island_update();
        self.draw_bar();
    }
    /// 正展开着看通知页
    fn isle_reads(&self) -> bool { self.island.as_ref().is_some_and(|i| i.open && i.flash.is_none()) && self.stage().0 == A::Notes }
    fn isle_notes_load(&mut self) {
        if !self.isle_reads() { return; }
        let v = notify::recent(|n| self.cfg.mutes.iter().any(|m| m == crate::center::group_key(n)));
        let w = self.isle_w() - 36.0 - NOTE_X;
        if self.isle.notes.0 == w && self.isle.notes.1.iter().map(|n| &n.0).eq(&v) { return; }
        let v = v.into_iter().map(|n| { let b = crate::center::wrap(&n.body, 2, w, |s| self.g.width(s, 12.0, false)); (n, b) }).collect();
        self.isle.notes = (w, v);
    }
    /// 来了新通知，或者有的被清掉了
    pub fn isle_notes_changed(&mut self) {
        if self.away() { return self.home(|a| a.isle_notes_changed()); }
        if self.isle_reads() { self.island_update(); }
    }
    pub fn feat_note(&self) -> bool { self.feat("note") }
    /// 通知并入灵动岛；返回是否已处理
    pub fn isle_note(&mut self, n: &notify::Note) -> bool {
        if self.island.is_none() || !self.feat("note") { return false; }
        let body = n.body.lines().next().unwrap_or("").to_string();
        self.island_flash(Flash::Msg(self.note_icon(n), 0x0A84FF, t!("island.note", n.app, n.title), if body.is_empty() { t!("island.note.open").into() } else { body }, Some(n.act())));
        true
    }

    pub fn isle_do(&mut self, d: Do) {
        let s = &mut self.isle;
        let sec = std::time::Duration::from_secs_f32;
        match d {
            Do::Media(k) => return self.run(Act::Media(k)),
            Do::Timer(n) => { s.timer = Some((Instant::now() + sec(n as f32), n as f32, None)); s.page = Some(A::Timer); }
            Do::Add(n) => if let Some(t) = &mut s.timer { t.1 += n as f32; match &mut t.2 { Some(l) => *l += n as f32, None => t.0 += sec(n as f32) } },
            Do::Pause => { let l = s.left(); if let Some(t) = &mut s.timer { t.2 = match t.2 { Some(l) => { t.0 = Instant::now() + sec(l); None } None => l }; } }
            Do::Stop => s.timer = None,
            Do::Watch => { let p = s.passed(); s.watch = Some(match s.watch { None => (0.0, Some(Instant::now())), Some((_, Some(_))) => (p.unwrap_or(0.0), None), Some((a, None)) => (a, Some(Instant::now())) }); }
            Do::WatchStop => s.watch = None,
            Do::Page(a) => { s.page = Some(a); self.isle_show(); }
            Do::El(n) => {
                match self.island.as_ref().and_then(|i| i.acts.get(n).cloned()) {
                    // 面板里的动作：带着它重新运行脚本，岛不收起
                    Some((id, Act::Ui(x))) => { self.plugins.act(self.ctl, &id, &x, ""); self.island_draw(); }
                    // 画布要知道点在哪里，见 isle_at
                    Some((_, Act::UiAt(..))) => {}
                    // 点了一条通知：岛先收起，不挡着要打开的窗口
                    Some((id, a)) if id.is_empty() => {
                        if let Some(i) = &mut self.island { (i.open, i.mouse) = (false, None); }
                        self.isle.page = None;
                        self.island_update();
                        self.anim();
                        self.run(a);
                    }
                    Some((_, a)) => self.run(a),
                    None => {}
                }
                return;
            }
            Do::Panel(k) => {
                let Some(id) = self.plugins.list.get(k).map(|p| p.id.clone()) else { return };
                if let Some(i) = &mut self.island { (i.open, i.mouse) = (false, None); }
                self.island_update();
                self.anim();
                return self.run(Act::PlugOpen(id));
            }
            Do::Keep => s.keep ^= true,
            Do::Prefs => {
                // 正看着某个插件时打开它的设置，否则是岛的设置
                let own = self.isle_plug().filter(|id| self.plugins.list.iter().any(|p| p.id == *id && p.has_prefs()));
                let id = own.or(self.plugins.isle().map(|p| p.id.clone()));
                if let Some(id) = id { self.run(Act::PlugPage(id)); }
                return;
            }
            Do::Player => return self.isle_player(),
            Do::Seek => return,
            Do::Mute => return self.run(Act::Mute),
            Do::Quick(k) => {
                self.run(match k { 0 => Act::Toggle("dnd"), 1 => Act::Mute, 2 => Act::Dark, 3 => Act::Launch(":shot".into(), String::new()), 4 => Act::Lock, _ => Act::Monitor });
                return self.island_draw();
            }
            Do::Focus(h) => { self.win_show(h); return; }
            Do::File(i) => { if let Some(f) = s.shelf.get(i) { tasks::launch(f, ""); } return; }
            Do::CopyFiles => { tasks::copy_files(&s.shelf); let n = s.shelf.len(); return self.say(0xE8C8, GREEN, &t!("island.files.copied", n), ""); }
            Do::ClearFiles => { s.shelf.clear(); self.icons.drop_shelf(&[]); }
            Do::Clip(i) => { if let Some(t) = s.clips.get(i) { tasks::copy_text(t); return self.say(0xE8C8, GREEN, t!("island.copied"), ""); } return; }
            Do::ClearClips => s.clips.clear(),
            Do::Go => {
                let a = self.island.as_mut().and_then(|i| i.flash.take()).and_then(|f| match f.0 { Flash::Msg(_, _, _, _, a) => a, _ => None });
                self.island_update();
                if let Some(a) = a { self.run(a); }
                return;
            }
        }
        if d == Do::Watch { self.isle.page = Some(A::Watch); }
        self.isle_beat();
        self.draw_bar();
    }

    /// 切到正在播放的应用；它收在托盘里时重新打开
    fn isle_player(&mut self) {
        let Some(app) = media::get(|n| n.app.to_lowercase()).filter(|a| !a.is_empty()) else { return };
        if let Some(h) = self.wins.iter().find(|w| w.aumid.to_lowercase() == app || w.exe.to_lowercase().ends_with(&app)).map(|w| w.hwnd) { return self.win_show(h); }
        if app.contains('!') { return tasks::launch(&format!("shell:AppsFolder\\{app}"), ""); }
        let it = crate::dock::flat(&self.dock.items).find(|i| i.key.to_lowercase().ends_with(&app) || i.target.to_lowercase().ends_with(&app)).cloned();
        if let Some(it) = it { self.start_app(&it); }
    }

    /// 自检：([主活动, 小圆点…], 音乐条之外的页签, 能点的元素)
    #[cfg(feature = "shot")]
    pub fn isle_now(&self) -> (Vec<A>, Vec<A>, Vec<(String, Act)>) {
        let (a, b) = self.stage();
        (std::iter::once(a).chain(b).collect(), self.pages(), self.island.as_ref().map(|i| i.acts.clone()).unwrap_or_default())
    }
    #[cfg(feature = "shot")]
    pub fn isle_page(&mut self, n: usize) {
        let v = self.pages();
        let Some(a) = v.get(n).copied() else { return };
        self.isle_do(Do::Page(a));
        if let Some(i) = &self.island { crate::config::log(&format!("岛第 {n}/{} 页 {a:?} 目标 {:?} 点击区 {}", v.len(), i.to, i.hits.len())); }
    }

    // ---------- 绘制 ----------

    pub fn island_draw(&mut self) {
        if self.away() { return self.home(|a| a.island_draw()); }
        let full = self.full;
        let level = self.level;
        let t = self.born.elapsed().as_secs_f32();
        let compact = self.island_compact();
        let vol = self.accent_fg();
        let (line, quiet) = (self.isle_line(), self.isle_quiet());
        let (act, rest) = self.stage();
        let rest = if line { vec![] } else { rest };
        let (pages, hh, style, rows) = (self.pages(), self.isle_h(), self.isle_opt("look"), self.isle_opt("lines") as usize);
        let (dnd, muted, dark, bat, bar_bold) = (self.cfg.dnd, self.st.vol.is_some_and(|v| v.1), self.g.dark, self.st.battery, self.cfg.bar_bold);
        // 文件图标：读好之前先画通用图标
        let pics: Vec<_> = if matches!(act, A::Shelf) && self.island.as_ref().is_some_and(|i| i.open) { self.isle.shelf.iter().rev().take(12).map(|f| self.icons.get(&format!("{}{f}", crate::app::SHELF), f, 0, 64)).collect() } else { vec![] };
        // 通知的图标：先用它自带的头像，再用应用图标
        let faces: Vec<_> = if act == A::Notes && self.island.as_ref().is_some_and(|i| i.open || i.moving()) {
            self.isle.notes.1.iter().map(|(n, _)| {
                let t = notify::target(&n.aumid);
                let b = self.icons.note(n.id).or_else(|| if n.aumid.is_empty() || n.plug().is_some() { None } else { self.icons.get(&t, &t, 0, 64).map(|b| (b, false)) });
                (b, self.note_icon(n))
            }).collect()
        } else { vec![] };
        let els = match act { A::Plug(k) if self.island.as_ref().is_some_and(|i| i.open || i.moving()) => self.isle_els(k).0, _ => vec![] };
        let (g, s, st, plugins, icons) = (&self.g, self.scale, &self.isle, &self.plugins.list, &self.icons);
        let (notch, blend, hid, tall) = (self.notch(), self.isle_opt("blend"), self.bar.hidden(), self.slot_tall());
        let Some(i) = &mut self.island else { return };
        if full || i.cur.0 < 1.0 || (!i.visible() && !i.moving()) {
            if i.surf.shown.get() { i.surf.show(false); }
            return;
        }
        // 动画途中画布大小固定，避免每帧重建位图；稳定后缩到刚好
        let bub = if i.flash.is_none() && !i.open { rest.len() as f32 * (hh + 6.0) } else { 0.0 };
        let (cw, ch) = if i.moving() { i.canvas } else { i.cur };
        let top_bar = self.cfg.bar_on() && !self.cfg.low();
        if line && !i.moving() {
            // 窗口就是感应区：比线大一圈，鼠标靠近就算；没有顶栏时矮一些，少挡下面窗口的标题栏
            let (zw, zh) = (cw * 2.0, if top_bar { (self.cfg.bar_gap + self.cfg.bar_h * 0.45).clamp(8.0, 20.0) } else { 8.0 });
            let (pw, ph) = ((zw * s).round() as i32, (zh * s).round() as i32);
            i.surf.place(self.screen.left + (self.screen.right - self.screen.left - pw) / 2, self.screen.top, pw, ph.max(tall));
            g.ink.set(self.bar.ink);
            let ink = g.fg();
            g.ink.set(0);
            // 在顶栏上用顶栏的文字颜色，深浅底都看得清；压在壁纸或窗口上时（没有顶栏、顶栏悬浮）用白线加深色描边
            let on_bar = top_bar && self.cfg.bar_gap < 1.0;
            let mut c = POINT::default();
            unsafe { let _ = GetCursorPos(&mut c); }
            let q = &i.surf;
            if !(c.x >= q.x && c.x < q.x + q.w && c.y >= q.y && c.y < q.y + ph) { i.mouse = None; }
            let hot = i.mouse.is_some();
            i.surf.draw(g, |g| {
                // 全透明的地方鼠标会穿过去，铺一层看不出来的底才能感应
                g.fill(R::new(0.0, 0.0, zw, zh), 0.0, rgba(if g.lit() { 0 } else { 0xFFFFFF }, 0.01));
                let q = R::new((zw - cw) / 2.0 + 10.0, 2.0, cw - 20.0, 2.4);
                if on_bar { g.fill(q, 1.2, C { a: if hot { 0.75 } else { 0.38 }, ..ink }); } else { g.fill(q.inset(-0.8), 2.0, rgba(0, 0.28)); g.fill(q, 1.2, rgba(0xFFFFFF, if hot { 0.9 } else { 0.6 })); }
            });
            (i.hits, i.eq) = (vec![], None);
            if !i.surf.shown.get() { i.surf.show(true); }
            return;
        }
        // 四周留给两肩和投影
        const SIDE: f32 = 24.0;
        let top = self.cfg.bar_on() && !self.cfg.low();
        let y = if notch { 0.0 } else if top { self.cfg.bar_gap + (self.cfg.bar_h - compact.map(|_| hh).unwrap_or(28.0)) / 2.0 } else { 6.0 };
        // 悬浮的胶囊：窗口仍从屏幕上沿开始，上面那条空隙也归岛管
        let off = if notch { 0 } else { (y * s).round() as i32 - (2.0 * s) as i32 };
        let lead = off.max(0) as f32 / s;
        let (w, h) = (cw + 2.0 * (SIDE + bub), ch + 18.0 + lead);
        let (pw, ph) = ((w * s).round() as i32, (h * s).round() as i32);
        i.surf.place(self.screen.left + (self.screen.right - self.screen.left - pw) / 2, self.screen.top + off.min(0), pw, ph.max(tall));
        let r = R::new((w - i.cur.0) / 2.0, if notch { 0.0 } else { 2.0 + lead }, i.cur.0, i.cur.1);
        // 展开了多少：0 收起，1 完全展开
        let p = if i.full.1 > hh { ((i.cur.1 - hh) / (i.full.1 - hh)).clamp(0.0, 1.0) } else { 0.0 };
        let rad = if notch { (r.h * 0.42).min(13.0 + 15.0 * p) } else { (r.h / 2.0).min(30.0) };
        let mut neck = 7.0 + 9.0 * p;
        // 播放器关了：封面不再留着
        if media::get(|n| if i.cover.as_ref().map(|c| c.0) != Some(n.rev) { i.cover = Some((n.rev, n.cover.as_ref().and_then(|(k, px)| g.bitmap(*k, px)))); }).is_none() { i.cover = None; }
        let cover = i.cover.as_ref().and_then(|c| c.1.as_ref());
        let (white, dim, faint) = (rgba(0xFFFFFF, 1.0), rgba(0xFFFFFF, 0.6), rgba(0xFFFFFF, 0.18));
        let tone = media::get(|n| n.tone).filter(|t| *t != 0 && matches!(act, A::Music(_)));
        // 外观：纯黑、半透明、跟着封面变色
        let base = match style {
            1 => rgba(0x16161A, 0.74),
            2 => tone.map(|t| { let c = rgba(t, 0.97); C { r: c.r * 0.30 + 0.02, g: c.g * 0.30 + 0.02, b: c.b * 0.30 + 0.02, a: 0.97 } }).unwrap_or(rgba(0, 0.97)),
            _ => rgba(0, 0.97),
        };
        // 顶栏有底色时，收起的岛是嵌在顶栏里的同色小胶囊，展开时渐变成深色面板
        // 顶栏收起后没有东西可融，字色又是照顶栏挑的，留着会在深色窗口上看不清
        let soft = top && !hid && match blend { 1 => false, 2 => true, _ => self.bar.plate } ;
        let dk = if i.flash.is_some() { 1.0 } else { (p / 0.22).min(1.0) };
        g.ink.set(self.bar.ink);
        let (ink, ink2, groove, lit) = (g.fg(), g.fg2(), g.track(), g.lit());
        g.ink.set(0);
        let base = if soft { mix(groove, base, dk) } else { base };
        let soft = soft && dk < 0.5;
        let (white, dim, faint) = if soft { (ink, ink2, groove) } else { (white, dim, faint) };
        let vol = if soft && !lit { g.accent } else { vol };
        i.beat_c = vol;
        let or = rgba(ORANGE, 1.0);
        let mouse = i.mouse;
        let mut hits: Vec<(R, Do)> = vec![];
        let mut acts: Vec<(String, Act)> = vec![];
        let eq = std::cell::Cell::new(None);
        let live = i.live && !i.moving();
        let drag = i.drag;
        let beats = |g: &Gfx, q: R| { eq.set(Some(q)); if !live { bars(g, q, &level, vol); } };
        let art = |g: &Gfx, q: R, rad: f32| match cover { Some(b) => g.image_round(b, q, rad), None => { g.fill(q, rad, rgba(0x3A3A3C, 1.0)); g.glyph(0xE8D6, q, q.w * 0.5, dim); } };
        let ring = |g: &Gfx, q: R, v: f32, c: C| {
            let (x, y, k) = (q.x + q.w / 2.0, q.y + q.h / 2.0, q.w / 2.0 - 2.0);
            g.ring(x, y, k, 2.8, 1.0, faint);
            // 不确定进度时转圈
            if v < 0.0 { let a = t * 4.0; g.circle(x + k * a.sin(), y - k * a.cos(), 2.4, c); } else { g.ring(x, y, k, 2.8, v, c); }
        };
        let tint = |j: &Job| rgba(match j.state { 4 => RED, 8 => 0xFFD60A, _ => GREEN }, 1.0);
        let share = |v: Option<f32>| st.timer.map(|t| (v.unwrap_or(0.0) / t.1.max(1.0)).clamp(0.0, 1.0)).unwrap_or(0.0);
        // 活动的小图标：胶囊左端、旁边的小圆点共用
        let badge = |g: &Gfx, a: A, q: R| match a {
            A::Timer => { ring(g, q, share(st.left()), rgba(ORANGE, 1.0)); }
            A::Watch => g.glyph(0xE916, q, q.w * 0.66, rgba(ORANGE, 1.0)),
            A::Job(k) => ring(g, q, st.jobs[k].pct, tint(&st.jobs[k])),
            A::Shelf => g.glyph(0xE8B7, q, q.w * 0.64, rgba(0x64D2FF, 1.0)),
            A::Privacy => g.glyph(if st.cam.is_some() { 0xE714 } else { 0xE720 }, q, q.w * 0.62, rgba(if st.cam.is_some() { GREEN } else { ORANGE }, 1.0)),
            A::Tools | A::Clips | A::Notes => g.glyph(0xE823, q, q.w * 0.6, dim),
            A::Music(k) | A::Plug(k) => {
                let (p, b) = (&plugins[k], plugins[k].isle_bar());
                let c = b.color.map(|c| rgba(c, 1.0));
                if let Some(v) = b.value { ring(g, q, v as f32 / 100.0, c.unwrap_or(vol)); }
                else if p.cover || b.icon == 0 && matches!(a, A::Music(_)) { art(g, q, q.w * 0.26); }
                else { g.glyph(if b.icon != 0 { b.icon } else { 0xEA86 }, q, q.w * 0.64, c.unwrap_or(white)); }
            }
        };
        let flash = i.flash.as_ref().map(|f| &f.0);
        // 两套内容此消彼长：先淡出收起时的，再淡入展开后的
        let big = flash.is_none() && p > 0.28 && (i.open || i.moving());
        let show = if !i.moving() { 1.0 } else if big { ease((p - 0.28) / 0.6) } else if quiet { 0.0 } else if i.open { 1.0 - p / 0.26 } else { 1.0 - (i.cur.1 - i.to.1).max(0.0) / 34.0 }.clamp(0.0, 1.0);
        // 嵌在顶栏里：上下各留一点，不贴屏幕边
        let r = if soft && notch && !big { let e = (1.0 - dk) * 3.0; let f = (r.h / hh).min(1.0); R::new(r.x, r.y + (self.cfg.bar_gap * (1.0 - dk) + e) * f, r.w, r.h - (self.cfg.bar_gap * (1.0 - dk) + 2.0 * e) * f) } else { r };
        if soft { neck = 0.0; }
        let capsule = soft && dk < 0.05;
        let shape = r;
        // 展开的内容始终按最终大小排版，形状长到哪里就露出哪里
        let r = if big { R::new((w - i.full.0) / 2.0, r.y - (1.0 - show) * 10.0, i.full.0, i.full.1) } else { r };
        i.surf.draw(g, |g| {
            let rad = if capsule { r.h / 2.0 } else { rad };
            let notch = notch && !capsule;
            // 鼠标顶到屏幕上沿时落在岛上方的空隙里：全透明的地方鼠标会穿过去，铺一层看不出来的底接住
            let catch = |q: R| if q.y > 0.0 { g.fill(R::new(q.x, 0.0, q.w, q.y + q.h / 2.0), 0.0, rgba(if lit { 0 } else { 0xFFFFFF }, 0.01)) };
            catch(shape);
            let Some(path) = (if notch { g.notch(shape, neck, rad, false) } else { g.round(shape, rad) }) else { return };
            if let Some(o) = if notch { g.notch(shape, neck, rad, true) } else { Some(path.clone()) } {
                // 投影随展开加深。岛本身就是深色的，浓淡、宽窄与面板的投影相当就够，也跟着「阴影」设置走
                if p > 0.02 { for k in (1..=6).rev() { g.line_path(&o, rgba(0, 0.018 * p * g.shadow), k as f32 * 3.0); } }
                g.path(&path, base);
                if !soft { g.line_path(&o, rgba(0xFFFFFF, if notch { 0.09 } else { 0.12 }), 1.0); }
            }
            // 其他活动
            if bub > 0.0 && !i.moving() {
                let hh = if notch { hh - 6.0 } else if capsule { r.h } else { hh };
                for (k, a) in rest.iter().enumerate() {
                    let q = R::new(r.x + r.w + if notch { 12.0 } else { 6.0 } + k as f32 * (hh + 6.0), if notch { 3.0 } else { r.y }, hh, hh);
                    catch(q);
                    g.fill(q, hh / 2.0, base);
                    if !soft { g.stroke(q.inset(0.5), hh / 2.0 - 0.5, rgba(0xFFFFFF, 0.12), 1.0); }
                    badge(g, *a, q.inset(hh * 0.2));
                    hits.push((R::new(q.x, 0.0, q.w, q.y + q.h), Do::Page(*a)));
                }
            }
            let fade = show < 1.0 || i.moving();
            if fade { g.layer(shape, &path, show); } else { g.clip(Some(shape)); }
            let btn = |g: &Gfx, hits: &mut Vec<(R, Do)>, q: R, t: &str, c: C, d: Do| {
                g.fill(q, q.h / 2.0, C { a: 0.22, ..c });
                if mouse.is_some_and(|m| q.has(m.0, m.1)) { g.fill(q, q.h / 2.0, faint); }
                g.text(t, q, 12.0, true, Al::C, c);
                hits.push((q, d));
            };
            let x = r.x + 18.0;
            if let Some(f) = flash {
                match f {
                    Flash::Msg(ic, c, t, sub, go) => {
                        let q = R::new(r.x + 8.0, r.y + (r.h - 28.0) / 2.0, 28.0, 28.0);
                        g.fill(q, 14.0, rgba(*c, 0.24));
                        g.glyph(*ic, q, 14.0, rgba(*c, 1.0));
                        let tw = r.w - 58.0;
                        if sub.is_empty() { g.text(t, R::new(r.x + 44.0, r.y, tw, r.h), 12.5, true, Al::L, white); }
                        else {
                            g.text(t, R::new(r.x + 44.0, r.y + r.h / 2.0 - 18.0, tw, 18.0), 12.5, true, Al::L, white);
                            g.text(sub, R::new(r.x + 44.0, r.y + r.h / 2.0, tw, 17.0), 11.5, false, Al::L, dim);
                        }
                        if go.is_some() { hits.push((r, Do::Go)); }
                    }
                    _ => {
                        let (ic, v, label, c) = match f {
                            Flash::Volume(v, m) => (bar::vol_glyph(Some((*v, *m))), if *m { 0.0 } else { *v }, if *m { t!("island.mute").into() } else { format!("{:.0}%", v * 100.0) }, white),
                            Flash::Power(p, ac) => (if *ac { 0xE945 } else { 0xE83F }, *p as f32 / 100.0, format!("{p}%"), if *ac { rgba(GREEN, 1.0) } else { white }),
                            _ => return,
                        };
                        g.glyph(ic, R::new(r.x + 8.0, r.y, 24.0, r.h), 14.0, c);
                        let b = R::new(r.x + 40.0, r.y + r.h / 2.0 - 3.0, r.w - 92.0, 6.0);
                        g.fill(b, 3.0, rgba(0xFFFFFF, 0.22));
                        g.fill(R::new(b.x, b.y, (b.w * v).max(if v > 0.0 { 6.0 } else { 0.0 }), 6.0), 3.0, c);
                        g.text(&label, R::new(r.x + r.w - 48.0, r.y, 38.0, r.h), 12.0, true, Al::R, white);
                    }
                }
            } else if big {
                let (iw, y0) = (r.w - 36.0, r.y + HEAD);
                let blue = rgba(0x64D2FF, 1.0);
                let over = |q: R| mouse.is_some_and(|m| q.has(m.0, m.1));
                // 页签
                for (k, a) in pages.iter().enumerate() {
                    let q = R::new(r.x + 14.0 + k as f32 * 36.0, r.y + 6.0, 32.0, 28.0);
                    let on = *a == act;
                    if on { g.fill(q, 14.0, rgba(0xFFFFFF, 0.20)); } else if over(q) { g.fill(q, 14.0, rgba(0xFFFFFF, 0.10)); }
                    let ic = match a { A::Tools => 0xE80F, A::Music(_) => 0xE8D6, A::Timer => 0xE916, A::Watch => 0xEC92, A::Job(_) => 0xE896, A::Privacy => 0xE720, A::Shelf => 0xE8B7, A::Clips => 0xE77F, A::Notes => 0xEA8F, A::Plug(i) => match plugins[*i].isle_bar().icon { 0 => 0xEA86, c => c } };
                    g.glyph(ic, q, 14.0, if on { white } else { dim });
                    // 正在进行的活动点一个小点
                    if !on && matches!(a, A::Timer | A::Watch | A::Job(_) | A::Privacy) || matches!(a, A::Shelf) && !on && !st.shelf.is_empty() { g.circle(q.x + 25.0, q.y + 6.0, 2.4, or); }
                    hits.push((q, Do::Page(*a)));
                }
                let mut ex = r.x + r.w - 14.0;
                // 没有标题可点的插件页，打开面板的按钮放在这里
                let own = match act { A::Plug(k) if plugins[k].isle_bare() && !els.is_empty() && !plugins[k].panel.is_empty() => Some((0xE8A7, Do::Panel(k), false)), _ => None };
                for (ic, d, on) in [(0xE713, Do::Prefs, false), (if st.keep { 0xE77A } else { 0xE718 }, Do::Keep, st.keep)].into_iter().chain(own) {
                    ex -= 30.0;
                    let q = R::new(ex, r.y + 6.0, 28.0, 28.0);
                    if over(q) || on { g.fill(q, 14.0, faint); }
                    g.glyph(ic, q, 12.5, if on { or } else { dim });
                    hits.push((q, d));
                }
                if let Some((p, ac)) = bat.filter(|_| pages.len() < 7) { g.text(&format!("{p}%"), R::new(ex - 50.0, r.y + 6.0, 44.0, 28.0), 11.5, true, Al::R, if ac { rgba(GREEN, 1.0) } else if p <= 20 { rgba(RED, 1.0) } else { dim }); }
                match act {
                    A::Music(_) => { media::get(|n| {
                        let body = (rows as f32 * LINE).max(74.0);
                        let top = y0 + (body - 74.0) / 2.0;
                        let c = R::new(x, top, 74.0, 74.0);
                        // 封面后面的柔光
                        if let Some(t) = tone { g.glow(&path, (c.x + 37.0, c.y + 37.0), 240.0, rgba(t, 0.42)); }
                        art(g, c, 15.0);
                        if over(c) { g.fill(c, 15.0, rgba(0, 0.42)); g.glyph(0xE8A7, c, 20.0, white); }
                        hits.push((c, Do::Player));
                        let ix = x + 88.0;
                        let info = if rows == 0 { iw - 88.0 } else { ((iw - 88.0) * 0.46).clamp(140.0, 230.0) };
                        g.text(&n.title, R::new(ix, top - 1.0, info - 32.0, 22.0), 14.5, true, Al::L, white);
                        g.text(&n.artist, R::new(ix, top + 20.0, info - 32.0, 18.0), 12.0, false, Al::L, dim);
                        beats(g, R::new(ix + info - 26.0, top + 3.0, 22.0, 18.0));
                        for (k, (ic, d, size)) in [(0xE892, Do::Media(0), 15.0), (if n.playing { 0xE769 } else { 0xE768 }, Do::Media(1), 19.0), (0xE893, Do::Media(2), 15.0), (if muted { 0xE74F } else { 0xE767 }, Do::Mute, 14.0)].into_iter().enumerate() {
                            let q = R::new(ix - 9.0 + k as f32 * 38.0, top + 41.0, 36.0, 36.0);
                            if over(q) { g.fill(q, 18.0, faint); }
                            g.glyph(ic, q, size, if k == 3 { dim } else { white });
                            hits.push((q, d));
                        }
                        // 拖动进度时歌词也跟着预览
                        let pos = drag.map(|k| k as f64 * n.dur).unwrap_or(n.position());
                        if rows > 0 {
                            let (v, cur) = n.lines_at(pos);
                            let lx = ix + info + 12.0;
                            let area = R::new(lx, y0 + (body - rows as f32 * LINE) / 2.0, r.x + r.w - 18.0 - lx, rows as f32 * LINE);
                            if v.is_empty() { g.text(t!("island.lyrics.none"), area, 12.5, false, Al::C, rgba(0xFFFFFF, 0.42)); }
                            else {
                                // 换句时整体向上滑一行
                                let cur = cur.map(|c| c as i32).unwrap_or(-1);
                                let e = if cur >= 0 { ease(((pos + 0.15 - v[cur as usize].0) / SLIDE) as f32) } else { 1.0 };
                                let half = rows as i32 / 2;
                                g.clip(Some(area));
                                for j in -half - 1..=half + 1 {
                                    let Some(l) = usize::try_from(cur + j).ok().and_then(|i| v.get(i)) else { continue };
                                    let q = R::new(area.x, area.y + ((j + half) as f32 + 1.0 - e) * LINE, area.w, LINE);
                                    let far = 0.50 - 0.13 * (j.abs() - 1).max(0) as f32;
                                    let c = if j == 0 { C { a: 0.5 + 0.5 * e, ..vol } } else { rgba(0xFFFFFF, far.max(0.12)) };
                                    g.text(&l.1, q, if j == 0 { 14.5 } else { 12.5 }, j == 0, Al::C, c);
                                }
                                g.clip(None);
                            }
                        }
                        let y = y0 + body + 8.0;
                        let b = R::new(x + 42.0, y + 6.0, iw - 84.0, 5.0);
                        let fat = n.seek && (drag.is_some() || over(b.inset(-7.0)));
                        let b = if fat { R::new(b.x, b.y - 1.0, b.w, 7.0) } else { b };
                        g.fill(b, b.h / 2.0, rgba(0xFFFFFF, 0.22));
                        if n.dur > 0.0 {
                            g.fill(R::new(b.x, b.y, (b.w * (pos / n.dur) as f32).max(b.h), b.h), b.h / 2.0, white);
                            if fat { let kx = b.x + b.w * (pos / n.dur) as f32; g.fill(R::new(kx - 6.5, b.y + b.h / 2.0 - 6.5, 13.0, 13.0), 6.5, white); }
                            g.text(&media::mmss(pos), R::new(x, y, 38.0, 17.0), 10.5, false, Al::L, dim);
                            g.text(&media::mmss(n.dur), R::new(r.x + r.w - 56.0, y, 38.0, 17.0), 10.5, false, Al::R, dim);
                            if n.seek { hits.push((R::new(b.x, b.y - 7.0, b.w, b.h + 14.0), Do::Seek)); }
                        }
                    }); }
                    A::Timer | A::Watch => {
                        let timer = act == A::Timer;
                        let q = R::new(x, y0 + 2.0, 46.0, 46.0);
                        if timer { ring(g, q, share(st.left()), or); }
                        g.glyph(if timer { 0xE916 } else { 0xEC92 }, q, if timer { 16.0 } else { 26.0 }, or);
                        g.text(&hms(if timer { st.left().unwrap_or(0.0).ceil() } else { st.passed().unwrap_or(0.0) }), R::new(x + 60.0, y0 - 2.0, 130.0, 34.0), 27.0, true, Al::L, white);
                        g.text(&if timer { t!("island.timer.of", hms(st.timer.map(|t| t.1).unwrap_or(0.0))) } else { t!("island.watch").into() }, R::new(x + 60.0, y0 + 31.0, 130.0, 18.0), 11.5, false, Al::L, dim);
                        let run = if timer { st.timer.is_some_and(|t| t.2.is_none()) } else { st.watch.is_some_and(|w| w.1.is_some()) };
                        let go = if run { t!("island.pause") } else { t!("island.resume") };
                        let v = if timer { vec![(go, or, Do::Pause), (t!("island.add1"), white, Do::Add(60)), (t!("island.add5"), white, Do::Add(300)), (t!("island.cancel"), rgba(RED, 1.0), Do::Stop)] } else { vec![(go, or, Do::Watch), (t!("island.stop"), rgba(RED, 1.0), Do::WatchStop)] };
                        let left = x + 196.0;
                        let w = (r.x + r.w - 18.0 - left - (v.len() - 1) as f32 * 7.0) / v.len() as f32;
                        for (k, (t, c, d)) in v.into_iter().enumerate() { btn(g, &mut hits, R::new(left + k as f32 * (w + 7.0), y0 + 9.0, w, 32.0), t, c, d); }
                    }
                    A::Job(_) => for (k, j) in st.jobs.iter().take(5).enumerate() {
                        let q = R::new(r.x + 10.0, y0 + k as f32 * 42.0, r.w - 20.0, 38.0);
                        if over(q) { g.fill(q, 12.0, rgba(0xFFFFFF, 0.10)); }
                        ring(g, R::new(q.x + 8.0, q.y + 6.0, 26.0, 26.0), j.pct, tint(j));
                        g.text(&j.name, R::new(q.x + 44.0, q.y, q.w - 130.0, 38.0), 13.0, true, Al::L, white);
                        g.text(&match j.state { 4 => t!("island.job.error").to_string(), 8 => t!("island.job.paused").into(), 1 => t!("island.job.busy").into(), _ => format!("{:.0}%", j.pct * 100.0) }, R::new(q.x + q.w - 90.0, q.y, 80.0, 38.0), 12.5, true, Al::R, tint(j));
                        hits.push((q, Do::Focus(j.win)));
                    },
                    A::Shelf if st.shelf.is_empty() => {
                        let q = R::new(x, y0, iw, 76.0);
                        g.fill(q, 14.0, rgba(0xFFFFFF, 0.06));
                        g.stroke(q.inset(0.5), 13.5, rgba(0xFFFFFF, 0.16), 1.0);
                        g.glyph(0xE8B7, R::new(q.x, q.y + 12.0, q.w, 28.0), 20.0, blue);
                        g.text(t!("island.shelf.hint"), R::new(q.x, q.y + 44.0, q.w, 20.0), 12.0, false, Al::C, dim);
                    }
                    A::Shelf => {
                        let w = iw / 6.0;
                        let n = st.shelf.len();
                        for (k, f) in st.shelf.iter().rev().take(12).enumerate() {
                            let q = R::new(x + (k % 6) as f32 * w, y0 + (k / 6) as f32 * 78.0, w, 74.0);
                            if over(q) { g.fill(q, 12.0, rgba(0xFFFFFF, 0.12)); }
                            let p = R::new(q.x + w / 2.0 - 21.0, q.y + 6.0, 42.0, 42.0);
                            match pics.get(k).and_then(|b| b.as_ref()) { Some(b) => g.image(b, p, 1.0), None => g.glyph(0xE8A5, p, 26.0, blue) }
                            g.text(&base_name(f), R::new(q.x + 4.0, q.y + 51.0, w - 8.0, 18.0), 11.0, false, Al::C, white);
                            hits.push((q, Do::File(n - 1 - k)));
                        }
                        let y = y0 + n.min(12).div_ceil(6) as f32 * 78.0 + 2.0;
                        let bw = (iw - 10.0) / 2.0;
                        btn(g, &mut hits, R::new(x, y, bw, 30.0), &t!("island.shelf.copy", n), blue, Do::CopyFiles);
                        btn(g, &mut hits, R::new(x + bw + 10.0, y, bw, 30.0), t!("island.shelf.clear"), rgba(RED, 1.0), Do::ClearFiles);
                    }
                    A::Clips => {
                        if st.clips.is_empty() { g.text(t!("island.clips.empty"), R::new(x, y0 + 8.0, iw, 24.0), 12.5, false, Al::C, dim); }
                        let cw = (r.w - 28.0) / 2.0;
                        for (k, s) in st.clips.iter().take(6).enumerate() {
                            let q = R::new(r.x + 12.0 + (k % 2) as f32 * (cw + 4.0), y0 + (k / 2) as f32 * 30.0, cw, 28.0);
                            g.fill(q, 9.0, rgba(0xFFFFFF, if over(q) { 0.16 } else { 0.06 }));
                            g.text(&format!("{}", k + 1), R::new(q.x + 4.0, q.y, 20.0, 28.0), 11.0, true, Al::C, rgba(0xFFFFFF, 0.4));
                            let s: String = s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(80).collect();
                            g.text(&s, R::new(q.x + 28.0, q.y, q.w - 60.0, 28.0), 12.5, false, Al::L, white);
                            if over(q) { g.glyph(0xE8C8, R::new(q.x + q.w - 30.0, q.y, 28.0, 28.0), 12.0, blue); }
                            hits.push((q, Do::Clip(k)));
                        }
                        if !st.clips.is_empty() { btn(g, &mut hits, R::new(r.x + r.w / 2.0 - 60.0, y0 + st.clips.len().min(6).div_ceil(2) as f32 * 30.0 + 4.0, 120.0, 28.0), t!("island.clips.clear"), rgba(RED, 1.0), Do::ClearClips); }
                    }
                    A::Notes if st.notes.1.is_empty() => {
                        // 没有权限时读不到通知，点一下去授权
                        let ok = notify::allowed();
                        let q = R::new(x, y0 + 8.0, iw, 28.0);
                        if !ok && over(q) { g.fill(q, 9.0, rgba(0xFFFFFF, 0.10)); }
                        g.text(if ok { t!("island.notes.empty") } else { t!("island.notes.ask") }, q, 12.5, false, Al::C, if ok { dim } else { blue });
                        if !ok { hits.push((q, Do::El(acts.len()))); acts.push((String::new(), Act::NoteAsk)); }
                    }
                    A::Notes => {
                        let mut y = y0;
                        for (k, (n, body)) in st.notes.1.iter().enumerate() {
                            let q = R::new(r.x + 10.0, y, r.w - 20.0, note_h(body) - 2.0);
                            if over(q) { g.fill(q, 12.0, rgba(0xFFFFFF, 0.10)); }
                            let f = R::new(x, y + 7.0, 28.0, 28.0);
                            match faces.get(k) {
                                Some((Some((b, round)), _)) => g.image_round(b, f, if *round { 14.0 } else { 7.0 }),
                                p => { g.fill(f, 14.0, rgba(0x0A84FF, 0.24)); g.glyph(p.map_or(0xEA8F, |p| p.1), f, 14.0, rgba(0x0A84FF, 1.0)); }
                            }
                            let (tx, tw, ty) = (x + NOTE_X, iw - NOTE_X, if body.is_empty() { y + 11.5 } else { y + 4.0 });
                            g.text(&t!("island.note", n.app, n.title), R::new(tx, ty, tw - 78.0, 19.0), 12.5, true, Al::L, white);
                            g.text(&crate::popup::ago(n.time), R::new(tx + tw - 74.0, ty, 74.0, 19.0), 11.0, false, Al::R, dim);
                            for (i, l) in body.iter().enumerate() { g.text(l, R::new(tx, y + 23.0 + i as f32 * 17.0, tw, 17.0), 12.0, false, Al::L, dim); }
                            hits.push((q, Do::El(acts.len())));
                            acts.push((String::new(), n.act()));
                            y += note_h(body);
                        }
                    }
                    A::Privacy => for (k, (ic, c, n, t)) in [(0xE714, GREEN, &st.cam, t!("island.cam")), (0xE720, ORANGE, &st.mic, t!("island.mic"))].into_iter().filter(|x| x.2.is_some()).enumerate() {
                        let y = y0 + k as f32 * 36.0;
                        g.glyph(ic, R::new(x, y, 30.0, 34.0), 17.0, rgba(c, 1.0));
                        g.text(&format!("{} {t}", n.as_deref().unwrap_or("")), R::new(x + 42.0, y, iw - 42.0, 34.0), 13.0, true, Al::L, white);
                    },
                    A::Plug(k) => {
                        let p = &plugins[k];
                        let top_off = if p.isle_bare() && !els.is_empty() {
                            2.0
                        } else {
                            // 有自己面板的，点标题打开
                            let head = R::new(x - 6.0, y0 - 2.0, iw + 12.0, 50.0);
                            let more = if p.panel.is_empty() { 0.0 } else { 24.0 };
                            if more > 0.0 {
                                if over(head) { g.fill(head, 12.0, rgba(0xFFFFFF, 0.10)); }
                                g.glyph(0xE76C, R::new(x + iw - 20.0, y0 + 13.0, 20.0, 20.0), 11.0, dim);
                                hits.push((head, Do::Panel(k)));
                            }
                            badge(g, act, R::new(x, y0 + 2.0, 42.0, 42.0));
                            // 圆环中间放得下图标
                            if let Line { value: Some(_), icon: 1.., .. } = p.isle_bar() { g.glyph(p.isle_bar().icon, R::new(x, y0 + 2.0, 42.0, 42.0), 16.0, white); }
                            g.text(p.isle_text(), R::new(x + 56.0, y0, iw - 56.0 - more, 26.0), 15.0, true, Al::L, white);
                            g.text(p.isle_sub(), R::new(x + 56.0, y0 + 26.0, iw - 56.0 - more, 18.0), 12.0, false, Al::L, dim);
                            48.0
                        };
                        // 动作执行中：顶边一条细线，和面板一样
                        if p.waiting() { g.fill(R::new(r.x + r.w / 2.0 - 18.0, y0 - 4.0, 36.0, 2.5), 1.2, vol); }
                        for (e, q) in &els {
                            let q = R::new(x + q.x, y0 + top_off + q.y, q.w, q.h);
                            if e.tag == Tag::Canvas {
                                // 岛有三种宽度，画布按原大小居中，放不下才缩小：高度是定死的，放大会被裁掉
                                let ck = if e.w > 0.0 { (q.w / e.w).min(1.0) } else { 1.0 };
                                let cw = if e.w > 0.0 { e.w * ck } else { q.w };
                                let cq = R::new(q.x + (q.w - cw) / 2.0, q.y, cw, q.h - 4.0);
                                g.ink.set(1);
                                crate::canvas::draw(g, cq, ck, s, &e.draw, |f, sz| crate::panel::pic_file(&p.id, &p.dir, f).and_then(|path| icons.pic(&path.to_string_lossy(), sz)));
                                g.ink.set(0);
                                if !e.act.is_empty() { hits.push((cq, Do::El(acts.len()))); acts.push((p.id.clone(), Act::UiAt(e.act.clone(), cq, ck))); }
                            } else {
                                element(g, e, q, over(q), white, dim, faint, vol);
                                if let Some(a) = e.click() { hits.push((q, Do::El(acts.len()))); acts.push((p.id.clone(), a)); }
                            }
                        }
                    }
                    A::Tools => {
                        let n = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
                        g.text(&crate::config::fmt_time("HH:mm", &n), R::new(x, y0 - 4.0, 120.0, 40.0), 31.0, true, Al::L, white);
                        g.text(&crate::config::fmt_time(t!("date.weekday"), &n), R::new(x, y0 + 34.0, 130.0, 18.0), 12.0, false, Al::L, dim);
                        // 本周：今天高亮
                        let (dw, wx) = (((iw - 140.0) / 7.0).min(36.0), r.x + r.w - 18.0);
                        let ws = crate::center::week_start(self.cfg.week_sun);
                        let today = crate::center::week_col(n.wDayOfWeek as i32, ws);
                        for k in 0..7 {
                            let q = R::new(wx - (7 - k) as f32 * dw, y0, dw, 50.0);
                            let on = k == today;
                            if on { g.fill(R::new(q.x + (dw - 27.0) / 2.0, q.y + 20.0, 27.0, 27.0), 13.5, vol); }
                            g.text(crate::lang::tr(crate::center::WEEK_SHORT[(k as usize + ws) % 7]), R::new(q.x, q.y, dw, 18.0), 10.5, false, Al::C, if matches!((k as usize + ws) % 7, 0 | 6) { rgba(0xFFFFFF, 0.4) } else { dim });
                            g.text(&day_near(&n, k - today).to_string(), R::new(q.x, q.y + 20.0, dw, 27.0), 12.5, on, Al::C, if on { rgba(0, 0.9) } else { white });
                        }
                        // 快捷开关
                        let fit = iw > 440.0;
                        let w = 43.0;
                        for (k, (ic, t, on)) in [(0xE7ED, t!("island.quick.dnd"), dnd), (if muted { 0xE74F } else { 0xE767 }, t!("island.mute"), muted), (0xE708, t!("island.quick.dark"), dark), (0xE7C5, t!("island.quick.shot"), false), (0xE72E, t!("island.quick.lock"), false), (0xE9D9, t!("island.quick.monitor"), false)].into_iter().enumerate() {
                            let q = R::new(x + k as f32 * w, y0 + 60.0, 38.0, 38.0);
                            g.fill(q, 19.0, if on { vol } else { rgba(0xFFFFFF, if over(q) { 0.24 } else { 0.12 }) });
                            g.glyph(ic, q, 15.5, if on { rgba(0, 0.88) } else { white });
                            g.text(t, R::new(q.x - 8.0, q.y + 39.0, 54.0, 16.0), 10.5, false, Al::C, dim);
                            hits.push((q, Do::Quick(k as u8)));
                        }
                        // 倒计时
                        let v = if fit { vec![(t!("island.min5"), Do::Timer(300)), (t!("island.min10"), Do::Timer(600)), (t!("island.min25"), Do::Timer(1500)), (t!("island.min45"), Do::Timer(2700)), (t!("island.quick.watch"), Do::Watch)] } else { vec![(t!("island.min5"), Do::Timer(300)), (t!("island.min25"), Do::Timer(1500)), (t!("island.quick.watch"), Do::Watch)] };
                        let left = x + 6.0 * w + 8.0;
                        let bw = (r.x + r.w - 18.0 - left - (v.len() - 1) as f32 * 5.0) / v.len() as f32;
                        g.text(t!("island.timer"), R::new(left, y0 + 99.0, r.x + r.w - 18.0 - left, 16.0), 10.5, false, Al::C, dim);
                        let last = v.len() - 1;
                        for (k, (t, d)) in v.into_iter().enumerate() { btn(g, &mut hits, R::new(left + k as f32 * (bw + 5.0), y0 + 64.0, bw, 30.0), t, if k == last { white } else { or }, d); }
                    }
                }
            } else {
                let q = R::new(r.x + r.h * 0.18, r.y + r.h * 0.18, r.h * 0.64, r.h * 0.64);
                let tx = r.x + r.h;
                let line = |g: &Gfx, s: &str, c: C, x: f32, e: f32| g.text(s, R::new(x, r.y, e - x, r.h), 12.5, bar_bold, Al::L, c);
                let e = r.x + r.w - 10.0;
                match act {
                    A::Tools | A::Clips | A::Notes if !st.rest.is_empty() => {
                        let mut x = r.x + 12.0;
                        for (n, (k, t, v)) in st.rest.iter().enumerate() {
                            if n > 0 { g.fill(R::new(x - 8.5, r.y + r.h * 0.3, 1.0, r.h * 0.4), 0.0, faint); }
                            let (cx, cy) = (x + 7.5, r.y + r.h / 2.0);
                            match k {
                                1 => {
                                    // 小表盘，指针跟着时间走
                                    g.ring(cx, cy, 6.8, 1.5, 1.0, white);
                                    for (a, len) in [(v / 720.0, 3), (v % 60.0 / 60.0, 5)] { let a = a * std::f32::consts::TAU; for d in 0..=len * 2 { let d = d as f32 * 0.5; g.circle(cx + d * a.sin(), cy - d * a.cos(), 0.75, white); } }
                                }
                                2 => {
                                    let q = R::new(cx - 7.5, cy - 7.5, 15.0, 15.0);
                                    g.fill(q, 3.8, rgba(0xFFFFFF, 0.96));
                                    g.clip(Some(R::new(q.x, q.y, q.w, 4.4)));
                                    g.fill(q, 3.8, rgba(0xFF453A, 1.0));
                                    g.clip(None);
                                    g.text(&format!("{v:.0}"), R::new(q.x - 2.0, q.y + 3.6, q.w + 4.0, 11.4), 9.0, true, Al::C, rgba(0x1C1C1E, 1.0));
                                }
                                3 => crate::weather::icon(g, R::new(cx - 8.0, cy - 8.0, 16.0, 16.0), &crate::weather::Now { temp: 0, code: *v as u32 / 2, day: *v as u32 % 2 == 1 }, if soft { white } else { rgba(0xE4E8F0, 1.0) }),
                                4 | 5 => ring(g, R::new(cx - 8.0, cy - 8.0, 16.0, 16.0), v / 100.0, rgba(if *v < 60.0 { GREEN } else if *v < 85.0 { ORANGE } else { RED }, 1.0)),
                                _ => crate::bar::battery(g, x, cy, (*v % 1000.0) as u8, *v >= 1000.0),
                            }
                            let lead = lead_w(*k);
                            let w = (g.width(t, 12.5, bar_bold) / 6.0).ceil() * 6.0;
                            g.text(t, R::new(x + lead, r.y, w + 2.0, r.h), 12.5, bar_bold, Al::L, white);
                            x += lead + w + 16.0;
                        }
                    }
                    A::Tools | A::Clips | A::Notes => { let n = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() }; g.text(&crate::config::fmt_time("HH:mm", &n), r, 12.5, bar_bold, Al::C, white); }
                    A::Timer => { badge(g, act, q); line(g, &hms(st.left().unwrap_or(0.0).ceil()), or, tx, e); }
                    A::Watch => { badge(g, act, q); line(g, &hms(st.passed().unwrap_or(0.0)), or, tx, e); }
                    A::Job(k) => { badge(g, act, q); line(g, &st.jobs[k].name, white, tx, e - 42.0); if st.jobs[k].pct >= 0.0 { g.text(&format!("{:.0}%", st.jobs[k].pct * 100.0), R::new(e - 42.0, r.y, 40.0, r.h), 12.0, true, Al::R, tint(&st.jobs[k])); } }
                    A::Shelf => { badge(g, act, q); line(g, &t!("island.files", st.shelf.len()), white, tx, e); }
                    A::Privacy => { badge(g, act, q); line(g, st.cam.as_ref().or(st.mic.as_ref()).map(String::as_str).unwrap_or(""), white, tx, e); }
                    A::Music(k) | A::Plug(k) => {
                        let p = &plugins[k];
                        if !p.isle_draw().is_empty() {
                            let iw = p.isle_w();
                            let ck = (r.w / iw).min(r.h / THIN).clamp(0.01, 1.0);
                            let dw = iw * ck;
                            let cr = R::new(r.x + (r.w - dw) / 2.0, r.y + (r.h - THIN * ck) / 2.0, dw, THIN * ck);
                            g.ink.set(if soft && !lit { 2 } else { 1 });
                            // 伸缩途中图片按最终大小取，不必每帧重新读一份
                            crate::canvas::draw(g, cr, ck, s / ck, p.isle_draw(), |f, sz| crate::panel::pic_file(&p.id, &p.dir, f).and_then(|path| icons.pic(&path.to_string_lossy(), sz)));
                            g.ink.set(0);
                        } else {
                            let b = p.isle_bar();
                            let (text, lead) = (&b.text, p.cover || b.icon != 0 || b.value.is_some());
                            if lead { badge(g, act, q); }
                            // 歌词换句时从下面滑上来
                            let k = media::get(|n| { let (v, c) = n.lines(); c.and_then(|c| v.get(c)).filter(|l| l.1 == *text).map(|l| ease(((n.position() + 0.15 - l.0) / 0.3) as f32)) }).flatten().unwrap_or(1.0);
                            let (a, b) = (if lead { tx } else { r.x + 14.0 }, if p.anim { r.x + r.w - 38.0 } else { e });
                            g.text(text, R::new(a, r.y + (1.0 - k) * 9.0, b - a, r.h), 12.5, bar_bold, Al::L, C { a: 0.25 + 0.75 * k, ..white });
                            if p.anim { beats(g, R::new(r.x + r.w - 32.0, r.y + r.h * 0.22, 20.0, r.h * 0.56)); }
                        }
                    }
                }
            }
            if fade { g.unlayer(); } else { g.clip(None); }
        });
        (i.hits, i.acts) = (hits, acts);
        if i.moving() { eq.set(None); }
        i.eq = eq.get();
    }
    /// 黑底上的强调色：太暗时提亮
    pub fn accent_fg(&self) -> C {
        let a = self.g.accent;
        C { r: a.r * 0.8 + 0.2, g: a.g * 0.8 + 0.2, b: a.b * 0.8 + 0.2, a: 1.0 }
    }

    // ---------- 鼠标 ----------

    pub fn island_down(&mut self, b: u8, x: i32, y: i32) {
        let Some(i) = &mut self.island else { return };
        let m = i.surf.to_logical(x, y);
        if let Some((q, _)) = i.hits.iter().rfind(|h| h.0.has(m.0, m.1)).filter(|h| b == 0 && h.1 == Do::Seek) {
            i.drag = Some(((m.0 - q.x) / q.w).clamp(0.0, 1.0));
            unsafe { SetCapture(i.surf.hwnd); }
            self.island_draw();
            return;
        }
        i.grab = i.hits.iter().rfind(|h| h.0.has(m.0, m.1)).filter(|h| b == 0 && matches!(h.1, Do::File(_) | Do::CopyFiles)).map(|h| (x, y, h.1));
    }
    pub fn island_move(&mut self, x: i32, y: i32) {
        let Some(i) = &mut self.island else { return };
        if i.drag.is_some() {
            let m = i.surf.to_logical(x, y);
            i.mouse = Some(m);
            if let Some((q, _)) = i.hits.iter().find(|h| h.1 == Do::Seek) { i.drag = Some(((m.0 - q.x) / q.w).clamp(0.0, 1.0)); }
            self.island_draw();
            return;
        }
        // 按住文件拖出去：交给系统的拖放，可以放进文件夹、聊天窗口、网页
        if let Some((gx, gy, d)) = i.grab {
            if (x - gx).abs() + (y - gy).abs() > 8 {
                i.grab = None;
                let v: Vec<String> = match d { Do::File(k) => self.isle.shelf.get(k).cloned().into_iter().collect(), _ => self.isle.shelf.clone() };
                if tasks::drag_files(&v) { self.isle.shelf.retain(|f| !v.contains(f) || std::path::Path::new(f).exists()); self.icons.drop_shelf(&self.isle.shelf); }
                self.timer(T_ISLE, 450);
                self.island_update();
            }
            return;
        }
        let m = i.surf.to_logical(x, y);
        let key = |i: &Island, m: Option<(f32, f32)>| m.and_then(|m| i.hits.iter().rfind(|h| h.0.has(m.0, m.1)).map(|h| h.1));
        let (was, first) = (key(i, i.mouse), i.mouse.is_none());
        i.mouse = Some(m);
        let redraw = key(i, i.mouse) != was;
        let line = first && self.isle_line();
        if first { self.timer(T_ISLE, if self.island.as_ref().is_some_and(|i| i.open) { 10 } else if line { 40 } else { 220 }); }
        if redraw || line { self.island_draw(); }
    }
    pub fn island_leave(&mut self) {
        if let Some(i) = &mut self.island { if i.drag.is_some() { return; } i.mouse = None; }
        self.timer(T_ISLE, 450);
        if self.isle_line() { self.island_draw(); }
    }
    /// 停留 → 展开；离开 → 收起
    pub fn island_settle(&mut self) {
        let (line, press) = (self.isle_line(), self.isle_opt("press") == 1);
        let Some(i) = &mut self.island else { return };
        // 尺寸变化时系统会误报离开，以光标实际位置为准
        let mut p = POINT::default();
        unsafe { let _ = GetCursorPos(&mut p); }
        let s = &i.surf;
        // 固定展开；或者设成点击才展开
        if i.open && (self.isle.keep || i.drag.is_some()) { return; }
        let click = press && !i.open && !line;
        if click { return; }
        let over = i.mouse.is_some() || (i.open && p.x >= s.x && p.x < s.x + s.w && p.y >= s.y && p.y < s.y + s.h);
        // 停在小圆点上：等点击，不展开主活动
        let dot = !i.open && i.flash.is_none() && i.mouse.is_some_and(|m| i.hits.iter().any(|h| h.0.has(m.0, m.1) && matches!(h.1, Do::Page(_))));
        if over != i.open && !dot && i.flash.is_none() {
            i.open = over;
            // 收起后回到最要紧的活动，不停在工具页
            if !over && self.isle.page.is_some_and(|a| matches!(a, A::Tools | A::Clips | A::Notes | A::Shelf) || self.minor(a)) { self.isle.page = None; }
            self.island_update();
            self.anim();
            self.isle_show();
        }
        if over && self.island.as_ref().is_some_and(|i| i.mouse.is_none()) { self.timer(T_ISLE, 450); }
    }
    /// 滚轮切换活动
    pub fn island_wheel(&mut self, d: i32) {
        let v = self.turn();
        let k = v.iter().position(|a| *a == self.stage().0).unwrap_or(0);
        self.isle_do(Do::Page(v[if d < 0 { (k + 1) % v.len() } else { (k + v.len() - 1) % v.len() }]));
    }
    pub fn is_isle(&self, h: isize) -> bool { self.island.as_ref().is_some_and(|i| i.surf.hwnd.0 as isize == h) }
    pub fn island_up(&mut self, b: u8, x: i32, y: i32) {
        let Some(i) = &mut self.island else { return };
        i.grab = None;
        if let Some(k) = i.drag.take() {
            unsafe { let _ = ReleaseCapture(); }
            media::seek(k as f64);
            self.island_draw();
            self.timer(T_ISLE, 450);
            return;
        }
        let m = i.surf.to_logical(x, y);
        let hit = i.hits.iter().rfind(|h| h.0.has(m.0, m.1)).map(|h| h.1);
        match (b, hit) {
            // 点一下胶囊立即展开；中键播放 / 暂停
            (0, None) if !i.open => { i.open = true; i.flash = None; self.island_update(); self.anim(); self.isle_show(); self.timer(T_ISLE, 600); }
            (2, _) => self.isle_do(Do::Media(1)),
            (0, Some(Do::El(n))) if self.isle_at(n, m) => {}
            (0, Some(d)) => self.isle_do(d),
            // 右键插件的活动或小圆点是那个插件的菜单，其他地方是岛的
            (1, d) => {
                let Some(m) = self.isle_menu(match d { Some(Do::Page(a)) => a, _ => self.stage().0 }) else { return };
                let w = (self.screen.right - self.screen.left) as f32 / self.scale;
                // 顶栏在底部时菜单也要出现在岛的下面
                let at = if self.cfg.low() { popup::At::Point(w / 2.0 - 100.0, 44.0) } else { popup::At::Below(w / 2.0 - 100.0) };
                self.toggle(popup::Kind::Menu(m), at);
            }
            _ => {}
        }
    }
    /// 点了岛上的画布：告诉插件点在画布的哪里。第 n 个元素不是画布时返回 false
    fn isle_at(&mut self, n: usize, m: (f32, f32)) -> bool {
        let Some((id, Act::UiAt(x, r, k))) = self.island.as_ref().and_then(|i| i.acts.get(n).cloned()) else { return false };
        self.plugins.act(self.ctl, &id, &x, &format!("{:.0},{:.0}", (m.0 - r.x) / k, (m.1 - r.y) / k));
        self.island_draw();
        true
    }
    pub fn isle_menu(&self, a: A) -> Option<Vec<popup::Mi>> {
        if let A::Plug(k) = a {
            let mut m = self.plugin_menu(k);
            let p = self.plugins.list.get(k).filter(|p| p.place != Place::Island)?;
            m.push(popup::mi(t!("island.leave"), Act::IsleAllow(p.id.clone())));
            return Some(m);
        }
        let k = self.plugins.list.iter().position(|p| p.on && p.id == plugin::ISLE)?;
        // 正在看的播放、进度：可以让这个应用以后不上岛
        let hush = match a {
            A::Music(_) => media::get(|n| n.app.clone()).filter(|a| !a.is_empty()).map(|app| {
                let name: String = self.wins.iter().find(|w| same_app(&app, &w.exe, &w.aumid)).map(|w| self.name_of(w)).unwrap_or_else(|| app.split(['!', '_']).next().unwrap_or("").trim_end_matches(".exe").into());
                (t!("island.hush.play", name), Act::IsleHush(false, app, name))
            }),
            A::Job(k) => self.isle.jobs.get(k).and_then(|j| self.wins.iter().find(|w| w.hwnd == j.win).map(|w| {
                let app = w.exe.rsplit(['\\', '/']).next().unwrap_or("").to_string();
                (t!("island.hush.job", j.name), Act::IsleHush(true, app, j.name.clone()))
            })),
            _ => None,
        };
        let mut m = vec![popup::mi(t!("island.timer5"), Act::Isle(Do::Timer(300))), popup::mi(t!("island.timer25"), Act::Isle(Do::Timer(1500))), popup::mi(t!("island.watch"), Act::Isle(Do::Watch)), popup::sep()];
        if let Some((t, act)) = hush { m.extend([popup::mi(&t, act), popup::sep()]); }
        m.extend(self.plugin_menu(k));
        Some(m)
    }
}

/// 插件页里的一个元素：和面板里的意思一样，画成岛上的黑底配色
#[allow(clippy::too_many_arguments)]
fn element(g: &Gfx, e: &El, r: R, hot: bool, white: C, dim: C, faint: C, vol: C) {
    let tone = e.color.map_or(vol, |c| rgba(c, 1.0));
    let ink = e.color.map_or(if e.dim { dim } else { white }, |c| rgba(c, 1.0));
    let has = e.icon != 0 || e.wx.is_some();
    let icon = |q: R, size: f32, c: C| match e.wx { Some((code, day)) => crate::weather::icon(g, q, &crate::weather::Now { temp: 0, code, day }, rgba(0xE4E8F0, 1.0)), None if e.icon != 0 => g.glyph(e.icon, q, size, c), _ => {} };
    let hot = hot && e.live();
    // 主按钮、选中的格子是亮底，上面用黑字
    let dark = rgba(0, 0.88);
    match e.tag {
        Tag::Row => {
            if hot { g.fill(R::new(r.x - 6.0, r.y, r.w + 12.0, r.h), 8.0, rgba(0xFFFFFF, 0.10)); }
            let mut x = r.x;
            if let Some(on) = e.on {
                let (cx, cy) = (x + 9.0, r.y + r.h / 2.0);
                if on { g.circle(cx, cy, 8.5, tone); g.glyph(0xE73E, R::new(cx - 9.0, cy - 9.0, 18.0, 18.0), 9.5, dark); } else { g.stroke(R::new(cx - 8.0, cy - 8.0, 16.0, 16.0), 8.0, dim, 1.3); }
                x += 28.0;
            }
            if has { icon(R::new(x, r.y + r.h / 2.0 - 10.0, 20.0, 20.0), 14.0, ink); x += 28.0; }
            let rw = if e.right.is_empty() { 0.0 } else { g.width(&e.right, 12.0, false).min(r.w * 0.6) + 8.0 };
            let (y, h) = if e.sub.is_empty() { (r.y, r.h) } else { (r.y + 3.0, 22.0) };
            let w = r.x + r.w - rw - x;
            g.text(&e.text, R::new(x, y, w, h), 12.5, e.bold, Al::L, ink);
            g.text(&e.sub, R::new(x, r.y + 22.0, w, 16.0), 11.0, false, Al::L, dim);
            g.text(&e.right, R::new(r.x + r.w - rw, r.y, rw, r.h), 12.0, false, Al::R, dim);
        }
        Tag::Bar => {
            let v = e.pct().unwrap_or(0.0);
            g.text(&e.text, R::new(r.x, r.y + 2.0, r.w * 0.6, 18.0), 12.0, false, Al::L, if e.dim { dim } else { white });
            g.text(&if e.right.is_empty() { format!("{v:.0}%") } else { e.right.clone() }, R::new(r.x + r.w * 0.4, r.y + 2.0, r.w * 0.6, 18.0), 11.5, false, Al::R, dim);
            let q = R::new(r.x, r.y + 22.0, r.w, 5.0);
            g.fill(q, 2.5, faint);
            if v > 0.0 { g.fill(R { w: (q.w * v / 100.0).max(5.0), ..q }, 2.5, tone); }
        }
        Tag::Button => {
            let main = e.on == Some(true);
            g.fill(r, r.h / 2.0, if main { tone } else { rgba(0xFFFFFF, 0.14) });
            if hot { g.fill(r, r.h / 2.0, rgba(0xFFFFFF, 0.12)); }
            let c = if main { dark } else { ink };
            let k = if !has { 0.0 } else if e.text.is_empty() { 16.0 } else { 20.0 };
            let tw = g.width(&e.text, 12.0, true).min(r.w - 12.0 - k);
            let x = r.x + (r.w - tw - k) / 2.0;
            icon(R::new(x, r.y + (r.h - 16.0) / 2.0, 16.0, 16.0), 12.0, c);
            g.text(&e.text, R::new(x + k, r.y, tw + 3.0, r.h), 12.0, true, Al::L, c);
        }
        Tag::Cell => {
            let on = e.on == Some(true);
            let q = R::new(r.x + 2.0, r.y + 1.0, r.w - 4.0, r.h - 2.0);
            if on { g.fill(q, 9.0, tone); } else if hot { g.fill(q, 9.0, rgba(0xFFFFFF, 0.10)); }
            let (c, c2) = if on { (dark, rgba(0, 0.6)) } else { (ink, dim) };
            let mut y = r.y + 5.0;
            if let Some(v) = e.pct() {
                let x = r.x + r.w / 2.0;
                g.ring(x, r.y + 28.0, 20.0, 5.0, 1.0, faint);
                if v > 0.0 { g.ring(x, r.y + 28.0, 20.0, 5.0, v / 100.0, tone); }
                g.text(&format!("{v:.0}"), R::new(r.x, r.y + 18.0, r.w, 20.0), 12.5, true, Al::C, white);
                y += 50.0;
            }
            for (t, h, n, b, c) in [(&e.text, 17.0, 12.0, e.bold, c2), (&e.right, 19.0, 13.0, true, c), (&e.sub, 14.0, 10.0, false, c2)] {
                if !t.is_empty() { g.text(t, R::new(r.x, y, r.w, h), n, b, Al::C, c); y += h; }
                // 图标在文字和数值之间
                if has && std::ptr::eq(t, &e.text) { icon(R::new(r.x + r.w / 2.0 - 11.0, y + 2.0, 22.0, 22.0), 17.0, c); y += 26.0; }
            }
        }
        _ => {}
    }
}

/// 自检：布置各种活动
#[cfg(feature = "shot")]
pub fn stage_for(a: &mut App, k: &str) {
    a.isle = Isle::default();
    match k {
        "timer" => a.isle_do(Do::Timer(1500)),
        "watch" => a.isle_do(Do::Watch),
        "jobs" => a.isle.jobs = vec![Job { win: 0, name: "示例浏览器".into(), pct: 0.64, state: 2 }, Job { win: 0, name: "示例安装程序".into(), pct: 0.3, state: 8 }],
        "shelf" => a.isle.shelf = vec!["C:\\示例\\报告.docx".into(), "C:\\示例\\照片.png".into()],
        "mic" => (a.isle.mic, a.isle.cam) = (Some("示例会议".into()), Some("示例会议".into())),
        "msg" => a.say(0xE7F6, 0x64D2FF, "示例蓝牙耳机", "声音已切换到此设备"),
        "all" => { a.isle_do(Do::Timer(300)); a.isle.jobs = vec![Job { win: 0, name: "示例浏览器".into(), pct: 0.64, state: 2 }]; a.isle.shelf = vec!["C:\\示例\\报告.docx".into()]; }
        _ => {}
    }
    a.island_update();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn springs() {
        for (z, lo, hi) in [(0.72, 1.0, 1.08), (1.0, 0.99, 1.005)] {
            // 正常帧率和严重掉帧都要停得下来
            for dt in [1.0 / 60.0, 0.04] {
                let (mut x, mut v, mut top, mut n) = (0.0f32, 0.0f32, 0.0f32, 0);
                while x != 100.0 { spring(&mut x, &mut v, 100.0, dt, z); top = top.max(x / 100.0); n += 1; assert!(n < 200); }
                assert!((lo..hi).contains(&top), "{z} {top}");
            }
        }
    }
    #[test]
    fn week() {
        let d = |y, m, d| windows::Win32::Foundation::SYSTEMTIME { wYear: y, wMonth: m, wDay: d, ..Default::default() };
        assert_eq!((day_near(&d(2026, 12, 30), 3), day_near(&d(2026, 1, 2), -3), day_near(&d(2028, 3, 1), -1), day_near(&d(2026, 3, 1), -1)), (2, 30, 29, 28));
    }
    #[test]
    fn clock() {
        assert_eq!((hms(65.2), hms(3700.0), hms(-1.0)), ("1:05".into(), "1:01:40".into(), "0:00".into()));
        assert_eq!(base_name("C:\\a\\b.txt"), "b.txt");
        let mut s = Isle { timer: Some((Instant::now() + std::time::Duration::from_secs(60), 60.0, None)), ..Default::default() };
        assert!(s.running() && s.left().unwrap() > 59.0);
        s.timer.as_mut().unwrap().2 = Some(12.0);
        assert!(!s.running() && s.left() == Some(12.0));
    }
}

#[cfg(test)]
mod hush_tests {
    use super::*;
    #[test]
    fn matches_players() {
        let qq = r"C:\Program Files\QQMusic\QQMusic.exe";
        assert!(same_app("QQMusic.exe", qq, "") && same_app("qqmusic.EXE", qq, "x"));
        assert!(same_app("Chrome", r"C:\a\chrome.exe", "Chrome"));
        assert!(!same_app("", "", "") && !same_app("Music.exe", qq, ""));
    }
    #[test]
    fn flips_the_list() {
        let a = hush_flip("", "Chrome", "谷歌/浏览器?");
        assert_eq!(hush_list(&a), [("Chrome", "谷歌浏览器")]);
        let b = hush_flip(&a, "mpv.exe", "mpv");
        assert_eq!(hush_list(&b).len(), 2);
        assert_eq!(hush_flip(&b, "chrome", ""), "mpv.exe?mpv");
        assert_eq!((hush_flip(&a, "Chrome", "x"), hush_flip("", "", "x")), (String::new(), String::new()));
    }
}
