//! 托盘宿主 + ITaskbarList（进度 / 角标）接收端。
//! 应用总是把图标发给第一个 Shell_TrayWnd，我们排在前面抄录一份，再原样转发给 Explorer，
//! 因此本程序退出后所有图标仍在系统任务栏里。独立线程运行，界面卡顿不会拖慢其他应用。
use crate::plugin::SlotSpec;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::*;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use windows::core::{w, BOOL, GUID, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::DwmExtendFrameIntoClientArea;
use windows::Win32::Graphics::Gdi::{BeginPaint, CombineRgn, CreateRectRgn, CreateRectRgnIndirect, DeleteObject, EndPaint, FillRect, GetStockObject, InvalidateRect, SetWindowRgn, BLACK_BRUSH, HBRUSH, PAINTSTRUCT, RGN_OR};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::WindowsAndMessaging::*;

#[repr(C)]
#[derive(Clone, Copy)]
struct Nid32 {
    cb: u32, hwnd: u32, uid: u32, flags: u32, cbmsg: u32, hicon: u32, tip: [u16; 128], state: u32, state_mask: u32,
    info: [u16; 256], version: u32, info_title: [u16; 64], info_flags: u32, guid: GUID, balloon: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TrayData { sig: u32, msg: u32, nid: Nid32 }

/// 座位：同一程序开了几份（如两个微信）时，图标的程序、编号、提示文字都一样，只能按先后排号来区分
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Seat {
    /// 同一程序里的第几个，从 1 起
    pub n: u8,
    pub pid: u32,
    /// 进程的启动时间，和 pid 一起才认得准是哪个进程
    pub start: u64,
    /// 新排号的时间；对号入座的没有
    pub born: Option<Instant>,
}

/// 排过号、还没重新登记的图标。本程序或 Explorer 重启后，各应用重新登记的先后不定，靠它坐回原位
#[derive(Clone, Debug, PartialEq)]
struct Kept { key: String, uid: u32, guid: Option<GUID>, seat: Seat }
static KEPT: Mutex<Vec<Kept>> = Mutex::new(Vec::new());
/// 座位有变化，等界面线程存盘
static SEATED: AtomicBool = AtomicBool::new(false);
/// 这么短的时间里先后登记的，算是同时
const BURST: Duration = Duration::from_secs(10);

#[derive(Clone, Default)]
pub struct Icon {
    pub hwnd: isize,
    pub uid: u32,
    pub guid: Option<GUID>,
    pub cbmsg: u32,
    pub version: u32,
    pub tip: String,
    pub hidden: bool,
    /// 主人在 Windows 设置里选择了「始终显示」
    pub promoted: bool,
    pub px: Option<(u32, Vec<u8>)>,
    /// 图像版本号，0 表示还没有收到过图像
    pub rev: u64,
    pub exe: String,
    pub aumid: String,
    pub rect: RECT,
    /// 图像被应用清空了（闪烁时的「灭」）
    pub blank: bool,
    /// 最近一次「灭」的时间和连续次数
    pub blink: Option<(Instant, u32)>,
    pub seat: Seat,
    /// 登记的时间；对账时补上的占位图标没有
    pub since: Option<Instant>,
    pub wont: Wont,
}

/// 应用平时用哪张图：图标包只替换平时的那张。来消息、换状态时应用会换图，那时照它的显示
#[derive(Clone, Copy, Default, Debug)]
pub struct Wont { usual: u64, now: u64, at: Option<Instant> }
impl Wont {
    /// 一张图连着显示这么久，就算平时的了（比如登录前后不一样）
    const LONG: Duration = Duration::from_secs(600);
    fn long(&self, t: Instant) -> bool { self.at.is_some_and(|a| t.saturating_duration_since(a) >= Self::LONG) }
    /// 换成了这张图；0 是清空
    fn see(&mut self, pic: u64, t: Instant) {
        if pic == self.now && self.at.is_some() { return; }
        if self.now != 0 && self.long(t) { self.usual = self.now; }
        if self.usual == 0 { self.usual = pic; }
        (self.now, self.at) = (pic, Some(t));
    }
    pub fn plain(&self, t: Instant) -> bool { self.now != 0 && (self.now == self.usual || self.long(t)) }
}
fn print_of(p: &(u32, Vec<u8>)) -> u64 {
    use std::hash::{Hash, Hasher};
    if p.1.iter().all(|b| *b == 0) { return 0; }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    p.hash(&mut h);
    h.finish().max(1)
}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Task { pub progress: u32, pub state: u32, pub overlay: bool, /** 角标图是第几张，图在 PICS 里；0 是没有图 */ pub pic: u64 }

impl Task {
    /// 和之前比，要告诉界面什么。看不出变化就不用说：有的应用角标是动画，每秒要设几十次。
    /// real 是角标画应用给的图，这时换一帧也只补画角标，不重画整条 Dock
    fn news(self, was: Task, real: bool) -> Option<usize> {
        let face = |t: Task| (t.progress, t.state, t.overlay, real && t.pic != 0);
        if face(self) != face(was) { return Some(crate::NOTE_TASKS); }
        (real && self.pic != was.pic).then_some(crate::NOTE_BADGE)
    }
    /// 进度条画哪一段：(起点, 长度)，都是占全长的比例。min 是最短画多少
    pub fn span(&self, min: f32) -> (f32, f32) {
        // 只说在忙、没说做到哪了：一小段来回走。省电时停在中间
        if self.state == 1 { return if crate::sys::saver() { ((1.0 - SWEEP) / 2.0, SWEEP) } else { sweep(CLOCK.elapsed().as_secs_f32()) }; }
        (0.0, (self.progress as f32 / 65534.0).clamp(min, 1.0))
    }
    /// 应用给了具体进度。之前是「不确定」的就此变成普通进度，暂停、出错的保持不变
    fn value(&mut self, v: u32) { self.progress = v; if self.state < 2 { self.state = 2; } }
}
static CLOCK: LazyLock<Instant> = LazyLock::new(Instant::now);
const SWEEP: f32 = 0.36;
/// 来回走的那一段单独画在很小的浮层上：每帧重画整条 Dock 太费，还会让液态玻璃不停地重新取景
#[derive(Default)]
pub struct Sweep { surf: Option<(crate::gfx::Surface, bool)>, /** 各个进度条，所在窗口内的逻辑坐标 */ at: Vec<crate::gfx::R> }
impl Sweep {
    pub fn set(&mut self, at: Vec<crate::gfx::R>, from: (i32, i32), s: f32) { self.at = at; self.draw(from, s); }
    /// from 是所在窗口的左上角
    pub fn draw(&mut self, (ox, oy): (i32, i32), s: f32) {
        // 开关液态玻璃后要重建，新窗口才会登记为取景时要略过的
        let lens = crate::lens::on();
        if self.at.is_empty() || self.surf.as_ref().is_some_and(|q| q.1 != lens) { self.surf = None; }
        if self.at.is_empty() { return; }
        let edge = |f: fn(&crate::gfx::R) -> f32, pick: fn(f32, f32) -> f32| self.at.iter().map(|r| f(r) * s).reduce(pick).unwrap_or(0.0);
        let (x, y) = (edge(|r| r.x, f32::min).floor() as i32 - 1, edge(|r| r.y, f32::min).floor() as i32 - 1);
        let (w, h) = (edge(|r| r.x + r.w, f32::max).ceil() as i32 + 1 - x, edge(|r| r.y + r.h, f32::max).ceil() as i32 + 1 - y);
        if self.surf.is_none() { self.surf = crate::gfx::Surface::bare(crate::SURF_CLASS, false, s).ok().map(|q| { q.pass(); (q, lens) }); }
        let Some((q, _)) = &mut self.surf else { return };
        q.place(ox + x, oy + y, w, h);
        let (a, n) = sweep(CLOCK.elapsed().as_secs_f32());
        q.poke(|px, w, h| for r in &self.at { pill(px, (w, h), ((r.x + r.w * a) * s - x as f32, r.y * s - y as f32, r.w * n * s, r.h * s)); });
    }
    #[cfg(feature = "shot")]
    pub fn save(&self, f: &std::path::Path) { if let Some(q) = &self.surf { q.0.save(f); } }
}
/// 绿色的圆头短条，边缘抗锯齿；px 是预乘的 BGRA
fn pill(px: &mut [u8], (w, h): (i32, i32), (x, y, len, tall): (f32, f32, f32, f32)) {
    let rad = tall / 2.0;
    for j in (y.floor() as i32 - 1).max(0)..(y + tall + 1.0).ceil().min(h as f32) as i32 {
        for i in (x.floor() as i32 - 1).max(0)..(x + len + 1.0).ceil().min(w as f32) as i32 {
            let (cx, cy) = (i as f32 + 0.5, j as f32 + 0.5);
            let a = (rad - (cx - cx.clamp(x + rad, (x + len - rad).max(x + rad))).hypot(cy - y - rad) + 0.5).clamp(0.0, 1.0);
            let p = &mut px[((j * w + i) * 4) as usize..][..4];
            for (p, c) in p.iter_mut().zip([0x4Bu8, 0xD7, 0x32, 0xFF]) { *p = (*p).max((c as f32 * a) as u8); }
        }
    }
}
fn sweep(t: f32) -> (f32, f32) {
    // 一趟 1.1 秒，两头慢中间快
    let k = (t / 1.1) % 2.0;
    let k = if k > 1.0 { 2.0 - k } else { k };
    (k * k * (3.0 - 2.0 * k) * (1.0 - SWEEP), SWEEP)
}

pub static ICONS: LazyLock<Mutex<Vec<Icon>>> = LazyLock::new(Default::default);
pub static TASKS: LazyLock<Mutex<HashMap<isize, Task>>> = LazyLock::new(Default::default);
/// 应用给的角标图，预乘的 BGRA；换了图 rev 就变，at 是取下它的时间
pub struct Pic { pub rev: u64, pub size: u32, pub px: Vec<u8>, pub at: Instant }
pub static PICS: LazyLock<Mutex<HashMap<isize, Arc<Pic>>>> = LazyLock::new(Default::default);
/// 角标画应用给的图；关着时只画一个点
static BADGES: AtomicBool = AtomicBool::new(false);
static OWN: AtomicIsize = AtomicIsize::new(0);
static BAND: AtomicIsize = AtomicIsize::new(0);
static UI: AtomicIsize = AtomicIsize::new(0);
static REV: AtomicU64 = AtomicU64::new(1);
static DIRECT: AtomicUsize = AtomicUsize::new(0);
/// 剩余的快速复位次数：Explorer 切换状态后会短暂抢回第一位
static BOOST: AtomicUsize = AtomicUsize::new(0);
const WM_BOOST: u32 = WM_APP + 9;
const WM_RESYNC: u32 = WM_APP + 10;
const WM_SLOTS: u32 = WM_APP + 12;
/// 避开 timer 1（托盘收集/置顶）与 timer 2（WM_AUDIT 对账）
const SLOT_TIMER: usize = 3;
static SELF_CAST: Mutex<Option<Instant>> = Mutex::new(None);

/// 顶栏上报的托管插槽宿主区域（物理屏幕坐标）
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct SlotHost { pub bar: RECT, pub slot_right: i32, pub scale: f32, pub visible: bool }

/// 单个声明式插槽的运行状态
#[derive(Clone, Default, Debug, PartialEq)]
pub struct SlotItem { pub id: String, pub w: f32, pub found: bool, pub overlap: bool, pub capped: bool }

/// 所有激活插槽的汇总状态（供顶栏占位与设置页提示）
#[derive(Clone, Default, Debug, PartialEq)]
pub struct SlotState { pub total_w: f32, pub items: Vec<SlotItem>, pub overlap: bool, pub host_on: bool, pub shown: bool }

static SLOTS: Mutex<Vec<SlotSpec>> = Mutex::new(Vec::new());
static SLOT_HOST: Mutex<Option<SlotHost>> = Mutex::new(None);
static SLOT_BAR: AtomicIsize = AtomicIsize::new(0);
/// 正敞开整段区域等软件来找空位（slot_seek），这时代理窗口压在顶栏下面，不挡点击
static SLOT_OPEN: AtomicBool = AtomicBool::new(false);
/// 自己找位置的软件看到任务栏动了会先藏起来，重新量过才出现；这段时间里保持原样
const SEEK_WAIT: std::time::Duration = std::time::Duration::from_millis(4000);
static SLOT_STATE: Mutex<SlotState> = Mutex::new(SlotState { total_w: 0.0, items: Vec::new(), overlap: false, host_on: false, shown: false });

fn clear_slot_state() {
    let mut st = SLOT_STATE.lock().unwrap();
    if st.total_w != 0.0 || !st.items.is_empty() || st.host_on || st.overlap || st.shown {
        *st = SlotState::default();
        drop(st);
        tell_ui(crate::NOTE_SLOT);
    }
}

/// 更新已启用的声明式托盘子窗口插槽列表
pub fn set_slots(v: Vec<SlotSpec>) {
    let changed = {
        let mut s = SLOTS.lock().unwrap();
        if *s == v { false } else { *s = v; true }
    };
    if !changed { return; }
    // 新插槽清单的 max_w 上限变小时同步收紧暂存宽度，避免被 arrange() 持续丢弃
    {
        let s = SLOTS.lock().unwrap();
        if !s.is_empty() {
            let cap = s.iter().map(|x| x.max_w).sum::<f32>();
            let mut st = SLOT_STATE.lock().unwrap();
            if st.total_w > cap { st.total_w = cap; }
        }
    }
    let o = own();
    if o.0.is_null() {
        clear_slot_state();
        return;
    }
    unsafe { let _ = PostMessageW(Some(o), WM_SLOTS, WPARAM(0), LPARAM(0)); }
}

/// 顶栏重绘后上报插槽宿主矩形、右边缘和显隐状态
pub fn set_slot_host(h: Option<SlotHost>) {
    let changed = {
        let mut cur = SLOT_HOST.lock().unwrap();
        if *cur == h { false } else { *cur = h; true }
    };
    if !changed { return; }
    if !h.is_some_and(|x| x.visible) { SLOT_BAR.store(0, Ordering::Relaxed); }
    let o = own();
    if !o.0.is_null() && !SLOTS.lock().unwrap().is_empty() {
        unsafe { let _ = PostMessageW(Some(o), WM_SLOTS, WPARAM(0), LPARAM(0)); }
    }
}

/// 读取当前插槽汇总状态
pub fn slot_snap() -> SlotState { SLOT_STATE.lock().unwrap().clone() }

/// 判断目标窗口 o 是否已经位于 bar 上方（最多检查 64 层）
unsafe fn is_above(o: HWND, bar: HWND) -> bool {
    let mut p = GetWindow(bar, GW_HWNDPREV).ok();
    for _ in 0..64 {
        let Some(cur) = p else { return false };
        if cur == o { return true; }
        p = GetWindow(cur, GW_HWNDPREV).ok();
    }
    false
}

/// 确保托管插槽位于顶栏 bar 之上，且不盖过已打开的菜单 / 灵动岛 / 横幅；异步调用避免阻塞界面线程
pub fn raise_bar(bar: HWND) {
    SLOT_BAR.store(bar.0 as isize, Ordering::Relaxed);
    let o = own();
    if o.0.is_null() || bar.0.is_null() || DIRECT.load(Ordering::SeqCst) > 0 { return; }
    let has_slots = !SLOTS.lock().unwrap().is_empty();
    let vis = has_slots && SLOT_HOST.lock().unwrap().is_some_and(|h| h.visible);
    if !vis { return; }
    unsafe {
        if SLOT_OPEN.load(Ordering::Relaxed) {
            if is_above(o, bar) { let _ = SetWindowPos(o, Some(bar), 0, 0, 0, 0, KEEP | SWP_ASYNCWINDOWPOS); }
            return;
        }
        if is_above(o, bar) { return; }
        let after = GetWindow(bar, GW_HWNDPREV).ok().filter(|p| !p.0.is_null() && *p != o).unwrap_or(HWND_TOPMOST);
        let _ = SetWindowPos(o, Some(after), 0, 0, 0, 0, KEEP | SWP_ASYNCWINDOWPOS);
    }
}

#[derive(Clone, Copy, Default)]
struct SlotRt {
    tray_wnd: Option<HWND>,
    rebar: Option<HWND>,
    task_sw: Option<HWND>,
    task_list: Option<HWND>,
    /// 给 slot_seek 用的 1 像素按钮：有的软件要在任务栏里找到按钮，才认为它准备好了
    button: Option<HWND>,
    /// 上次看到 slot_seek 的窗口
    sought: Option<Instant>,
    timer_on: bool,
    fast_timer: bool,
    visible: bool,
    anchor: i32,
    bar_h: i32,
    classic: bool,
    last_pos: Option<(i32, i32, i32, i32)>,
    last_overlap: bool,
    reloc_until: Option<Instant>,
}
impl SlotRt {
    /// 我们自己建的子窗口
    fn own(&self) -> [isize; 5] { [self.tray_wnd, self.rebar, self.task_sw, self.task_list, self.button].map(|w| w.map_or(0, |x| x.0 as isize)) }
}
/// slot_seek 的可见区域。这类软件只在露出来的部分里找空位，两边还要留白：
/// 没出现时整段敞开，出现后在它两边各留 pad，否则它复查时会认为放不下
fn seek_rgn(shown: &[RECT], anchor: i32, h: i32, pad: i32) -> Vec<RECT> {
    if shown.is_empty() { return vec![RECT { left: 0, top: 0, right: anchor, bottom: h }]; }
    shown.iter().map(|r| RECT { left: (r.left - pad).max(0), top: 0, right: (r.right + pad).min(anchor), bottom: h }).collect()
}
thread_local! {
    static SLOT_RT: RefCell<SlotRt> = RefCell::new(SlotRt::default());
    static SLOT_RGN: RefCell<Vec<RECT>> = const { RefCell::new(Vec::new()) };
    static MANAGED_SLOTS: RefCell<Vec<isize>> = const { RefCell::new(Vec::new()) };
}

unsafe extern "system" fn dummy_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            let _ = FillRect(dc, &ps.rcPaint, HBRUSH(GetStockObject(BLACK_BRUSH).0));
            let _ = EndPaint(h, &ps);
            LRESULT(0)
        }
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        _ => DefWindowProcW(h, m, w, l),
    }
}

#[derive(Clone, Debug, PartialEq)]
struct SlotPlan {
    h_left: i32,
    h_top: i32,
    h_w: i32,
    h_h: i32,
    anchor: i32,
    rgn_rects: Vec<RECT>,
    relocating: bool,
    state: SlotState,
}

fn rect_intersects(a: RECT, b: RECT) -> bool {
    a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top
}
fn rect_inter(a: RECT, b: RECT) -> Option<RECT> {
    let r = RECT { left: a.left.max(b.left), top: a.top.max(b.top), right: a.right.min(b.right), bottom: a.bottom.min(b.bottom) };
    (r.right > r.left && r.bottom > r.top).then_some(r)
}

/// 计算代理 Shell_TrayWnd 窗口的位置、锚点、裁剪并集和顶栏占位宽度
fn plan_slots(specs: &[SlotSpec], host: SlotHost, cur_anchor: i32, matched: &[(usize, RECT)], was_relocating: bool) -> SlotPlan {
    let scale = host.scale.max(0.5);
    let bar_w = (host.bar.right - host.bar.left).max(2);
    let bar_h = (host.bar.bottom - host.bar.top).max(1);
    // 保留 +1px 给 TrayNotifyWnd，确保 h_w = anchor + 1 永远不超过 bar_w
    let max_anchor = (bar_w - 1).max(1);
    let sum_max_f = specs.iter().map(|s| s.max_w).sum::<f32>().max(40.0);
    let sum_max_px = ((sum_max_f * scale).round() as i32).min(max_anchor).max(1);
    let room_left = (host.slot_right - host.bar.left).clamp(1, max_anchor);
    let base = (960.0 * scale).round() as i32;
    // 右区/中区保持稳定锚点避免托盘增减导致抖动；左区严格受 room_left 约束，且需要扩宽时立即跟随 desired 避免首次测量锁死在极窄宽度
    let desired = max_anchor.min(sum_max_px.max(base)).min(room_left).max(1);
    let anchor = if cur_anchor >= desired && cur_anchor <= max_anchor && cur_anchor <= room_left && (cur_anchor - desired).abs() < (64.0 * scale).round() as i32 {
        cur_anchor
    } else {
        desired
    };

    let mut items: Vec<SlotItem> = specs.iter().map(|s| SlotItem { id: s.id.clone(), ..Default::default() }).collect();
    if !host.visible {
        return SlotPlan {
            h_left: host.bar.left,
            h_top: host.bar.top,
            h_w: anchor + 1,
            h_h: bar_h,
            anchor,
            rgn_rects: vec![],
            relocating: false,
            state: SlotState { total_w: 0.0, items, overlap: false, host_on: true, shown: false },
        };
    }

    let h_w = (anchor + 1).min(bar_w);
    let max_left = (host.bar.right - h_w).max(host.bar.left);
    // 锚点骤缩（如从右/中切换到左侧）后，子窗口可能尚未跟上新的 TrayNotifyWnd；
    // 过渡期内保留未裁剪宽度并暂隐裁剪区，避免触发「宽度骤降 -> slot_right 左移 -> 彻底消失」的负反馈塌缩
    if (cur_anchor > anchor || was_relocating) && matched.iter().any(|&(_, r)| r.right > anchor) {
        let (mut min_x, mut max_x) = (i32::MAX, i32::MIN);
        for (idx, item) in items.iter_mut().enumerate() {
            let (mut l, mut r) = (i32::MAX, i32::MIN);
            for &(i, rc) in matched {
                if i == idx && rc.right > rc.left && rc.bottom > rc.top { l = l.min(rc.left); r = r.max(rc.right); }
            }
            if r > l {
                let cap_px = (specs[idx].max_w * scale).round() as i32;
                item.found = true;
                item.capped = r - l > cap_px;
                item.w = (((r - l) as f32) / scale).min(specs[idx].max_w);
                min_x = min_x.min(l);
                max_x = max_x.max(r);
            }
        }
        let total_px = if max_x > min_x { (max_x - min_x).min(sum_max_px) } else { 0 };
        let total_w = (total_px as f32) / scale;
        return SlotPlan {
            h_left: (host.slot_right - anchor).clamp(host.bar.left, max_left),
            h_top: host.bar.top,
            h_w,
            h_h: bar_h,
            anchor,
            rgn_rects: vec![],
            relocating: true,
            state: SlotState { total_w, items, overlap: false, host_on: true, shown: total_w > 0.0 },
        };
    }

    // 可见裁剪矩形严格限制在共同宿主 [0..anchor] x [0..bar_h] 内
    let raw_clipped: Vec<(usize, RECT)> = matched.iter().filter_map(|&(idx, r)| {
        if idx >= specs.len() { return None; }
        let c = RECT { left: r.left.max(0), top: r.top.max(0), right: r.right.min(anchor), bottom: r.bottom.min(bar_h) };
        (c.right > c.left && c.bottom > c.top).then_some((idx, c))
    }).collect();

    // 测量宽度基于与宿主相交子窗口的原始水平跨度（仅受各自 slot_max 限制），
    // 防止左区首次测量因初始占位过窄而被裁剪反噬锁死
    let mut per_slot_clip_left = vec![0i32; specs.len()];
    let (mut meas_min_x, mut meas_max_x) = (i32::MAX, i32::MIN);
    for (idx, item) in items.iter_mut().enumerate() {
        let (mut l, mut r) = (i32::MAX, i32::MIN);
        let (mut vl, mut vr) = (i32::MAX, i32::MIN);
        for &(i, rc) in matched {
            if i != idx || rc.right <= rc.left || rc.bottom <= rc.top { continue; }
            let vc = RECT { left: rc.left.max(0), top: rc.top.max(0), right: rc.right.min(anchor), bottom: rc.bottom.min(bar_h) };
            if vc.right > vc.left && vc.bottom > vc.top {
                l = l.min(rc.left); r = r.max(rc.right);
                vl = vl.min(vc.left); vr = vr.max(vc.right);
            }
        }
        if r > l && vr > vl {
            let cap_px = (specs[idx].max_w * scale).round() as i32;
            let meas_kept = (r - l).min(cap_px.max(1));
            let meas_l = r - meas_kept;
            per_slot_clip_left[idx] = meas_l;
            item.found = true;
            item.capped = r - l > cap_px;
            item.w = (meas_kept as f32) / scale;
            meas_min_x = meas_min_x.min(meas_l);
            meas_max_x = meas_max_x.max(r);
        }
    }

    let clipped: Vec<(usize, RECT)> = raw_clipped.iter().filter_map(|&(idx, r)| {
        let rc = RECT { left: r.left.max(per_slot_clip_left[idx]), ..r };
        (rc.right > rc.left && rc.bottom > rc.top).then_some((idx, rc))
    }).collect();

    // 代理窗口必须始终落在显示器/顶栏边界内：越界哪怕 1px，部分任务栏监控会误判为自动隐藏并加上 WS_EX_TRANSPARENT 导致鼠标穿透
    let (h_left, total_w, rgn_rects) = if meas_max_x > meas_min_x {
        let total_px = (meas_max_x - meas_min_x).min(sum_max_px);
        let clip_left = meas_max_x - total_px;
        let vis_max_x = clipped.iter().map(|(_, r)| r.right).max().unwrap_or(anchor);
        let rects: Vec<RECT> = clipped.into_iter().filter_map(|(_, r)| {
            let rc = RECT { left: r.left.max(clip_left), ..r };
            (rc.right > rc.left && rc.bottom > rc.top).then_some(rc)
        }).collect();
        ((host.slot_right - vis_max_x).clamp(host.bar.left, max_left), (total_px as f32) / scale, rects)
    } else {
        ((host.slot_right - anchor).clamp(host.bar.left, max_left), 0.0, vec![])
    };

    // apply_rgn() 仅对共同宿主设置 rgn_rects 的并集，未逐子窗口裁剪；
    // 因此按原始宿主可见矩形在最终并集区域内的实际交集诊断重叠
    let mut overlap = false;
    for a in 0..raw_clipped.len() {
        for b in (a + 1)..raw_clipped.len() {
            if raw_clipped[a].0 == raw_clipped[b].0 { continue; }
            if let Some(inter) = rect_inter(raw_clipped[a].1, raw_clipped[b].1) {
                if rgn_rects.iter().any(|&rg| rect_intersects(inter, rg)) {
                    overlap = true;
                    items[raw_clipped[a].0].overlap = true;
                    items[raw_clipped[b].0].overlap = true;
                }
            }
        }
    }
    SlotPlan {
        h_left,
        h_top: host.bar.top,
        h_w,
        h_h: bar_h,
        anchor,
        rgn_rects,
        relocating: false,
        state: SlotState { total_w, items, overlap, host_on: true, shown: total_w > 0.0 },
    }
}

fn eq_ci(a: &str, b: &str) -> bool { a.eq_ignore_ascii_case(b) }

unsafe fn win_class(h: HWND) -> String {
    let mut b = [0u16; 257];
    let n = GetClassNameW(h, &mut b).max(0) as usize;
    String::from_utf16_lossy(&b[..n])
}

unsafe fn win_text(h: HWND) -> String {
    let mut cap = GetWindowTextLengthW(h).max(0) as usize + 2;
    if cap <= 2 { return String::new(); }
    loop {
        let mut b = vec![0u16; cap];
        let n = GetWindowTextW(h, &mut b).max(0) as usize;
        if n + 1 < cap || cap >= 8194 {
            return String::from_utf16_lossy(&b[..n]);
        }
        cap = (cap * 2).min(8194);
    }
}

struct ForeignCtx<'a> { skip: &'a [isize], found: bool }
unsafe extern "system" fn enum_foreign_child(h: HWND, lp: LPARAM) -> BOOL {
    let ctx = &mut *(lp.0 as *mut ForeignCtx);
    if !ctx.skip.contains(&(h.0 as isize)) {
        ctx.found = true;
        return false.into();
    }
    true.into()
}
unsafe fn has_foreign_child(parent: HWND, skip: &[isize]) -> bool {
    let mut ctx = ForeignCtx { skip, found: false };
    let _ = EnumChildWindows(Some(parent), Some(enum_foreign_child), LPARAM(&mut ctx as *mut _ as isize));
    ctx.found
}

struct EnumCtx<'a> {
    specs: &'a [SlotSpec],
    skip: [isize; 5],
    origin: POINT,
    out: Vec<(usize, RECT)>,
}

unsafe extern "system" fn enum_slot_child(h: HWND, lp: LPARAM) -> BOOL {
    let ctx = &mut *(lp.0 as *mut EnumCtx);
    let raw = h.0 as isize;
    if ctx.skip.contains(&raw) || !IsWindowVisible(h).as_bool() { return true.into(); }
    let cls = win_class(h);
    let mut matched = None;
    for (i, s) in ctx.specs.iter().enumerate() {
        if !eq_ci(&cls, &s.class) { continue; }
        if !s.title.is_empty() && !eq_ci(&win_text(h), &s.title) { continue; }
        matched = Some(i);
        break;
    }
    let Some(idx) = matched else { return true.into() };
    MANAGED_SLOTS.with(|m| {
        let mut v = m.borrow_mut();
        if !v.contains(&raw) { v.push(raw); }
    });
    let mut rc = RECT::default();
    if GetWindowRect(h, &mut rc).is_ok() && rc.right > rc.left && rc.bottom > rc.top {
        ctx.out.push((idx, RECT {
            left: rc.left - ctx.origin.x,
            top: rc.top - ctx.origin.y,
            right: rc.right - ctx.origin.x,
            bottom: rc.bottom - ctx.origin.y,
        }));
    }
    true.into()
}

unsafe fn apply_rgn(h: HWND, rects: &[RECT]) {
    let acc = if let Some((first, rest)) = rects.split_first() {
        let r = CreateRectRgnIndirect(first);
        if !r.is_invalid() {
            for rc in rest {
                let tmp = CreateRectRgnIndirect(rc);
                if !tmp.is_invalid() {
                    CombineRgn(Some(r), Some(r), Some(tmp), RGN_OR);
                    let _ = DeleteObject(tmp.into());
                }
            }
        }
        r
    } else {
        CreateRectRgn(0, 0, 0, 0)
    };
    if !acc.is_invalid() && SetWindowRgn(h, Some(acc), true) == 0 {
        let _ = DeleteObject(acc.into());
    }
}

unsafe fn retire_dummy(slot: &mut Option<HWND>, skip: &[isize], closing: bool) {
    let Some(wnd) = *slot else { return };
    if closing { return; }
    // 若外部进程把子窗口挂到了该容器下，避免递归销毁对方窗口，仅隐藏保留
    if has_foreign_child(wnd, skip) {
        let _ = ShowWindow(wnd, SW_HIDE);
    } else {
        let _ = DestroyWindow(wnd);
        *slot = None;
    }
}

unsafe fn restore_foreign_children(h: HWND, rt: &SlotRt, skip: &[isize]) {
    MANAGED_SLOTS.with(|m| m.borrow_mut().retain(|&x| IsWindow(Some(HWND(x as _))).as_bool()));
    if MANAGED_SLOTS.with(|m| m.borrow().is_empty()) { return; }
    let Some(ex) = crate::taskbar::explorer_tray() else { return };
    if ex == h { return; }
    struct CollectCtx<'a> { parent: HWND, skip: &'a [isize], out: Vec<HWND> }
    unsafe extern "system" fn collect_cb(ch: HWND, lp: LPARAM) -> BOOL {
        let ctx = &mut *(lp.0 as *mut CollectCtx);
        let raw = ch.0 as isize;
        let managed = MANAGED_SLOTS.with(|m| m.borrow().contains(&raw));
        if managed && !ctx.skip.contains(&raw) && GetParent(ch).ok() == Some(ctx.parent) {
            ctx.out.push(ch);
        }
        true.into()
    }
    let mut foreign = Vec::new();
    for p in [Some(h), rt.task_list, rt.task_sw, rt.rebar, rt.tray_wnd].into_iter().flatten() {
        let mut ctx = CollectCtx { parent: p, skip, out: Vec::new() };
        let _ = EnumChildWindows(Some(p), Some(collect_cb), LPARAM(&mut ctx as *mut _ as isize));
        foreign.extend(ctx.out);
    }
    for ch in foreign {
        // 先确认对方消息循环未挂起，避免退出或停用时阻塞托盘线程；仅在移交成功后从托管列表移除
        let alive = SendMessageTimeoutW(ch, WM_NULL, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG | SMTO_BLOCK, 50, None).0 != 0;
        if alive && SetParent(ch, Some(ex)).is_ok() {
            let raw = ch.0 as isize;
            MANAGED_SLOTS.with(|m| m.borrow_mut().retain(|&x| x != raw));
        }
    }
}

unsafe fn clear_slots_rt(h: HWND, closing: bool) {
    let mut rt = SLOT_RT.with(|c| *c.borrow());
    let skip = rt.own();
    if rt.timer_on {
        let _ = KillTimer(Some(h), SLOT_TIMER);
        rt.timer_on = false;
        rt.fast_timer = false;
    }
    restore_foreign_children(h, &rt, &skip);
    retire_dummy(&mut rt.task_list, &skip, closing);
    retire_dummy(&mut rt.task_sw, &skip, closing);
    retire_dummy(&mut rt.rebar, &skip, closing);
    retire_dummy(&mut rt.tray_wnd, &skip, closing);
    retire_dummy(&mut rt.button, &skip, closing);
    rt.sought = None;
    SLOT_OPEN.store(false, Ordering::Relaxed);
    if !closing {
        if rt.visible {
            let _ = ShowWindow(h, SW_HIDE);
            rt.visible = false;
        }
        let had_rgn = SLOT_RGN.with(|r| !r.borrow().is_empty());
        if had_rgn || rt.last_pos.is_some() {
            let _ = SetWindowRgn(h, None, false);
            SLOT_RGN.with(|r| r.borrow_mut().clear());
            rt.last_pos = None;
        }
        if let Some(ex) = crate::taskbar::explorer_tray() {
            let mut r = RECT::default();
            if GetWindowRect(ex, &mut r).is_ok() {
                let _ = SetWindowPos(h, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
    }
    rt.anchor = 0;
    rt.bar_h = 0;
    rt.classic = false;
    rt.last_overlap = false;
    rt.reloc_until = None;
    SLOT_RT.with(|c| *c.borrow_mut() = rt);
}

unsafe fn ensure_bounds(h: HWND, rt: &mut SlotRt, anchor: i32, bar_h: i32, classic: bool, seek: bool) {
    static REG_TRAY: std::sync::Once = std::sync::Once::new();
    static REG_CLASSIC: std::sync::Once = std::sync::Once::new();
    let hi: HINSTANCE = GetModuleHandleW(None).unwrap().into();
    let ex_s = WS_EX_NOPARENTNOTIFY | WS_EX_TRANSPARENT;
    let st = WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS;
    let size_changed = rt.anchor != anchor || rt.bar_h != bar_h || rt.classic != classic;

    if rt.tray_wnd.is_none() {
        REG_TRAY.call_once(|| {
            let _ = RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(dummy_proc), hInstance: hi, lpszClassName: w!("TrayNotifyWnd"), ..Default::default() });
        });
        rt.tray_wnd = CreateWindowExW(ex_s, w!("TrayNotifyWnd"), PCWSTR::null(), st, anchor, 0, 1, bar_h, Some(h), None, Some(hi), None).ok();
        if let Some(tw) = rt.tray_wnd { let _ = SetWindowPos(tw, Some(HWND_BOTTOM), 0, 0, 0, 0, KEEP); }
    } else if size_changed {
        if let Some(tw) = rt.tray_wnd {
            let _ = ShowWindow(tw, SW_SHOWNOACTIVATE);
            let _ = SetWindowPos(tw, None, anchor, 0, 1, bar_h, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    if seek {
        if rt.button.is_none() {
            // 和 TrayNotifyWnd 重叠，永远在可见区域外面
            rt.button = CreateWindowExW(ex_s, w!("Button"), PCWSTR::null(), st, anchor, 0, 1, bar_h, Some(h), None, Some(hi), None).ok();
        } else if size_changed {
            if let Some(b) = rt.button { let _ = SetWindowPos(b, None, anchor, 0, 1, bar_h, SWP_NOZORDER | SWP_NOACTIVATE); }
        }
    } else if rt.button.is_some() {
        let skip = rt.own();
        retire_dummy(&mut rt.button, &skip, false);
    }

    if classic {
        if rt.rebar.is_none() {
            REG_CLASSIC.call_once(|| {
                let _ = RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(dummy_proc), hInstance: hi, lpszClassName: w!("ReBarWindow32"), ..Default::default() });
                let _ = RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(dummy_proc), hInstance: hi, lpszClassName: w!("MSTaskSwWClass"), ..Default::default() });
                let _ = RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(dummy_proc), hInstance: hi, lpszClassName: w!("MSTaskListWClass"), ..Default::default() });
            });
            let rb = CreateWindowExW(ex_s, w!("ReBarWindow32"), PCWSTR::null(), st, 0, 0, anchor, bar_h, Some(h), None, Some(hi), None).ok();
            let sw = rb.and_then(|rb| CreateWindowExW(ex_s, w!("MSTaskSwWClass"), PCWSTR::null(), st, 0, 0, anchor, bar_h, Some(rb), None, Some(hi), None).ok());
            let tl = sw.and_then(|sw| CreateWindowExW(ex_s, w!("MSTaskListWClass"), PCWSTR::null(), st, 0, 0, anchor, bar_h, Some(sw), None, Some(hi), None).ok());
            if let Some(rb) = rb { let _ = SetWindowPos(rb, Some(HWND_BOTTOM), 0, 0, 0, 0, KEEP); }
            (rt.rebar, rt.task_sw, rt.task_list) = (rb, sw, tl);
        } else if size_changed {
            // 仅在宿主锚点或顶栏高度真正变化时才重设经典边界，避免干扰第三方工具已做的收窄
            for wnd in [rt.rebar, rt.task_sw, rt.task_list].into_iter().flatten() {
                let _ = ShowWindow(wnd, SW_SHOWNOACTIVATE);
                let _ = SetWindowPos(wnd, None, 0, 0, anchor, bar_h, SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
    } else if rt.rebar.is_some() || rt.task_sw.is_some() || rt.task_list.is_some() {
        let skip = rt.own();
        retire_dummy(&mut rt.task_list, &skip, false);
        retire_dummy(&mut rt.task_sw, &skip, false);
        retire_dummy(&mut rt.rebar, &skip, false);
    }
    rt.anchor = anchor;
    rt.bar_h = bar_h;
    rt.classic = classic;
}

unsafe fn sync_slots(h: HWND) {
    let specs = SLOTS.lock().unwrap().clone();
    let host = *SLOT_HOST.lock().unwrap();
    let mut rt = SLOT_RT.with(|c| *c.borrow());
    let mut notify = false;

    if specs.is_empty() {
        clear_slots_rt(h, false);
        let mut st = SLOT_STATE.lock().unwrap();
        let empty = SlotState { host_on: true, ..Default::default() };
        if *st != empty { *st = empty; notify = true; }
        drop(st);
        if notify { tell_ui(crate::NOTE_SLOT); }
        return;
    }

    // 顶栏隐藏 / 未上报 / 空间不足暂隐时：仅隐藏宿主并停掉定时器，保留锚点、边界尺寸与上次宽度（防止 arrange() 截断引起死循环抖动）
    let Some(host) = host.filter(|x| x.visible) else {
        if rt.timer_on {
            let _ = KillTimer(Some(h), SLOT_TIMER);
            rt.timer_on = false;
            rt.fast_timer = false;
        }
        if rt.visible {
            let _ = ShowWindow(h, SW_HIDE);
            rt.visible = false;
        }
        rt.reloc_until = None;
        SLOT_RT.with(|c| *c.borrow_mut() = rt);
        let mut st = SLOT_STATE.lock().unwrap();
        if st.shown || !st.host_on {
            st.shown = false;
            st.host_on = true;
            notify = true;
        }
        drop(st);
        if notify { tell_ui(crate::NOTE_SLOT); }
        return;
    };

    if !rt.timer_on {
        SetTimer(Some(h), SLOT_TIMER, 250, None);
        rt.timer_on = true;
        rt.fast_timer = false;
    }
    let classic = specs.iter().any(|s| s.classic != Some(false));
    let mut cur_r = RECT::default();
    let _ = GetWindowRect(h, &mut cur_r);
    let skip = rt.own();
    let mut ctx = EnumCtx { specs: &specs, skip, origin: POINT { x: cur_r.left, y: cur_r.top }, out: vec![] };
    let _ = EnumChildWindows(Some(h), Some(enum_slot_child), LPARAM(&mut ctx as *mut _ as isize));

    let seek = specs.iter().any(|s| s.seek);
    let seen = ctx.out.iter().any(|&(i, _)| specs[i].seek);
    if seen { rt.sought = Some(Instant::now()); }
    if seek && !seen && rt.sought.is_some_and(|t| t.elapsed() < SEEK_WAIT) {
        SLOT_RT.with(|c| *c.borrow_mut() = rt);
        return;
    }
    // 别的插槽正显示着就不能压到顶栏下面，等它们不在了再敞开
    let open = seek && ctx.out.is_empty();

    let was_relocating = rt.reloc_until.is_some_and(|t| Instant::now() < t);
    let mut plan = plan_slots(&specs, host, rt.anchor, &ctx.out, was_relocating);
    if open || (seen && !plan.rgn_rects.is_empty()) {
        plan.rgn_rects = seek_rgn(&plan.rgn_rects, plan.anchor, plan.h_h, (6.0 * host.scale).ceil() as i32);
    }
    if plan.relocating {
        if !was_relocating {
            rt.reloc_until = Some(Instant::now() + Duration::from_millis(1200));
        }
        if !rt.fast_timer {
            SetTimer(Some(h), SLOT_TIMER, 60, None);
            rt.fast_timer = true;
        }
    } else {
        rt.reloc_until = None;
        if rt.fast_timer {
            SetTimer(Some(h), SLOT_TIMER, 250, None);
            rt.fast_timer = false;
        }
    }
    let pos = (plan.h_left, plan.h_top, plan.h_w, plan.h_h);
    if rt.last_pos != Some(pos) {
        let resized = rt.last_pos.is_none_or(|p| (p.2, p.3) != (pos.2, pos.3));
        let _ = SetWindowPos(h, None, pos.0, pos.1, pos.2, pos.3, SWP_NOZORDER | SWP_NOACTIVATE);
        if resized { let _ = InvalidateRect(Some(h), None, false); }
        rt.last_pos = Some(pos);
    }
    ensure_bounds(h, &mut rt, plan.anchor, plan.h_h, classic, seek);
    let rgn_changed = SLOT_RGN.with(|r| {
        let mut cur = r.borrow_mut();
        if *cur == plan.rgn_rects { false } else { *cur = plan.rgn_rects; true }
    });
    if rgn_changed {
        SLOT_RGN.with(|r| apply_rgn(h, &r.borrow()));
    }
    let bar = HWND(SLOT_BAR.load(Ordering::Relaxed) as _);
    if SLOT_OPEN.swap(open, Ordering::Relaxed) != open && rt.visible && !bar.0.is_null() { raise_bar(bar); }
    if !rt.visible {
        if !rgn_changed {
            SLOT_RGN.with(|r| apply_rgn(h, &r.borrow()));
        }
        let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        if DIRECT.load(Ordering::SeqCst) == 0 {
            let after = unsafe {
                if open && !bar.0.is_null() { bar } else if !bar.0.is_null() { GetWindow(bar, GW_HWNDPREV).ok().filter(|p| !p.0.is_null() && *p != h).unwrap_or(HWND_TOPMOST) } else { HWND_TOPMOST }
            };
            let _ = SetWindowPos(h, Some(after), 0, 0, 0, 0, KEEP);
        }
        rt.visible = true;
    }
    let overlap_now = plan.state.overlap;
    let should_log = overlap_now && !rt.last_overlap;
    rt.last_overlap = overlap_now;
    SLOT_RT.with(|c| *c.borrow_mut() = rt);
    if should_log {
        crate::config::log("插件插槽：检测到多个托盘子窗口矩形重叠，请检查各工具的停靠位置");
    }
    let mut st = SLOT_STATE.lock().unwrap();
    if *st != plan.state { *st = plan.state; notify = true; }
    drop(st);
    if notify { tell_ui(crate::NOTE_SLOT); }
}

/// 图标列表的副本，绘制时用；known 为真的图标不带像素
pub fn snap(known: impl Fn(u64) -> bool) -> Vec<Icon> {
    ICONS.lock().unwrap().iter().map(|i| Icon {
        hwnd: i.hwnd, uid: i.uid, guid: i.guid, cbmsg: i.cbmsg, version: i.version, tip: i.tip.clone(), hidden: i.hidden, promoted: i.promoted,
        px: if known(i.rev) { None } else { i.px.clone() }, rev: i.rev, exe: i.exe.clone(), aumid: i.aumid.clone(), rect: i.rect, blank: i.blank, blink: i.blink, seat: i.seat, since: i.since, wont: i.wont,
    }).collect()
}
/// 托盘图标是否对应某个 Dock 固定项（按完整 exe 路径或打包应用 AUMID 精确匹配，排除浏览器 PWA）
pub fn matches_key(key: &str, exe: &str, aumid: &str) -> bool {
    if key.is_empty() || key.contains('|') { return false; }
    (!exe.is_empty() && exe.eq_ignore_ascii_case(key))
        || (aumid.contains('!') && aumid.eq_ignore_ascii_case(key))
}
fn active_icon(i: &Icon, alive: bool) -> bool {
    alive
        && !i.exe.is_empty()
        && i.rev != 0
        && (!i.hidden || i.blink.is_some_and(|(t, _)| t.elapsed().as_secs() < 5))
        && !i.exe.to_ascii_lowercase().ends_with("\\explorer.exe")
}
fn active(i: &Icon) -> bool {
    active_icon(i, unsafe { IsWindow(Some(HWND(i.hwnd as _))) }.as_bool())
}
/// 当前存活的托盘图标 (exe, aumid)，供 Dock 同步缩进托盘的应用状态
pub fn live_entries() -> Vec<(String, String)> {
    ICONS.lock().unwrap().iter().filter(|i| active(i)).map(|i| (i.exe.clone(), i.aumid.clone())).collect()
}
/// 查找可单击唤醒的托盘图标 (hwnd, uid)；缺少回调消息的图标不返回，让调用方退回正常启动
pub fn target_for(key: &str) -> Option<(isize, u32)> {
    ICONS.lock().unwrap().iter()
        .find(|i| active(i) && i.cbmsg != 0 && matches_key(key, &i.exe, &i.aumid))
        .map(|i| (i.hwnd, i.uid))
}
/// 从后台/通知回退路径单击唤醒指定托盘图标（左键按下 + 抬起）
pub fn wake(hwnd: isize, uid: u32) -> bool {
    let icon = ICONS.lock().unwrap().iter().find(|i| i.hwnd == hwnd && i.uid == uid && i.cbmsg != 0).cloned();
    let Some(icon) = icon else { return false };
    let mut p = POINT::default();
    unsafe { let _ = GetCursorPos(&mut p); }
    click(&icon, 0, Phase::Down, p.x, p.y);
    click(&icon, 0, Phase::Up, p.x, p.y);
    true
}
/// 写回绘制后的位置
pub fn set_rects(v: &[Icon]) {
    for i in ICONS.lock().unwrap().iter_mut() {
        if let Some(n) = v.iter().find(|n| (n.hwnd, n.uid, n.guid) == (i.hwnd, i.uid, i.guid)) { i.rect = n.rect; }
    }
}
/// 按程序名（如 agentspeed.exe）查找托盘图标，可选临时覆盖其屏幕坐标以引导原生弹窗贴近插件
pub fn find_by_exe(exe: &str, rect: Option<RECT>) -> Option<(isize, u32)> {
    let mut l = ICONS.lock().unwrap();
    let i = l.iter_mut().find(|i| i.key().eq_ignore_ascii_case(exe))?;
    if let Some(r) = rect { i.rect = r; }
    Some((i.hwnd, i.uid))
}
/// 查找某个应用在托盘中的全部可见驻留图标（支持微信/飞书多开），按 seat.n 排序返回 (hwnd, uid, label)
pub fn find_all_for_app(exe_or_target: &str) -> Vec<(isize, u32, String)> {
    let base = exe_or_target.rsplit(['\\', '/']).next().unwrap_or("").trim();
    if exe_or_target.trim().is_empty() && base.is_empty() { return vec![]; }
    let l = ICONS.lock().unwrap();
    let mut hits: Vec<&Icon> = l.iter().filter(|i| {
        !i.hidden && (
            (!i.exe.is_empty() && i.exe.eq_ignore_ascii_case(exe_or_target))
            || (!base.is_empty() && i.key().eq_ignore_ascii_case(base))
        )
    }).collect();
    hits.sort_by_key(|i| (i.seat.n, i.seat.start));
    let multi = hits.len() > 1;
    hits.into_iter().map(|i| {
        let lbl = if multi { format!("{}（{}）", i.name(), i.seat.n.max(1)) } else { i.name() };
        (i.hwnd, i.uid, lbl)
    }).collect()
}
pub fn has_for_app(exe_or_target: &str) -> bool {
    let base = exe_or_target.rsplit(['\\', '/']).next().unwrap_or("").trim();
    if exe_or_target.trim().is_empty() && base.is_empty() { return false; }
    let l = ICONS.lock().unwrap();
    l.iter().any(|i| {
        !i.hidden && (
            (!i.exe.is_empty() && i.exe.eq_ignore_ascii_case(exe_or_target))
            || (!base.is_empty() && i.key().eq_ignore_ascii_case(base))
        )
    })
}

/// Explorer 没有回应时暂停转发。所有应用的托盘调用都排队经过这里，逐条等它超时会让整个桌面卡住
struct Gate { until: Option<Instant>, missed: bool }
static GATE: Mutex<Gate> = Mutex::new(Gate { until: None, missed: false });
const WAIT: u32 = 500;
const PAUSE: Duration = Duration::from_secs(5);
impl Gate {
    fn open(&mut self, now: Instant) -> bool {
        let ok = self.until.is_none_or(|t| now >= t);
        self.missed |= !ok;
        ok
    }
    /// 返回 true 表示刚恢复且漏发过消息，需要请应用重新登记图标
    fn done(&mut self, ok: bool, now: Instant) -> bool {
        if !ok { (self.until, self.missed) = (Some(now + PAUSE), true); return false; }
        self.until = None;
        std::mem::take(&mut self.missed)
    }
}

fn own() -> HWND { HWND(OWN.load(Ordering::SeqCst) as _) }
fn created() -> u32 { static M: std::sync::OnceLock<u32> = std::sync::OnceLock::new(); *M.get_or_init(|| unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) }) }
/// 界面上看得见的内容的摘要：图标的个数、顺序、图像、提示、显隐。应用反复发来一模一样的「更新」时用它判断不必重画
fn face() -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for i in ICONS.lock().unwrap().iter() { (i.hwnd, i.uid, i.rev, i.hidden, i.blank, i.promoted, &i.tip, &i.exe).hash(&mut h); }
    h.finish()
}
fn tell_ui(what: usize) {
    unsafe { let _ = PostMessageW(Some(HWND(UI.load(Ordering::Relaxed) as _)), crate::WM_NOTE, WPARAM(what), LPARAM(0)); }
}

const KEEP: SET_WINDOW_POS_FLAGS = SET_WINDOW_POS_FLAGS(SWP_NOMOVE.0 | SWP_NOSIZE.0 | SWP_NOACTIVATE.0);

/// 临时让位，使 f 中的 AppBar 调用直达 Explorer（转发的 ABM_SETPOS 不生效）
pub fn direct<R>(f: impl FnOnce() -> R) -> R {
    let o = own();
    if o.0.is_null() { return f(); }
    DIRECT.fetch_add(1, Ordering::SeqCst);
    unsafe {
        let _ = SetWindowPos(o, Some(HWND_NOTOPMOST), 0, 0, 0, 0, KEEP);
        let _ = SetWindowPos(o, Some(HWND_BOTTOM), 0, 0, 0, 0, KEEP);
    }
    let r = f();
    if DIRECT.fetch_sub(1, Ordering::SeqCst) == 1 {
        raise();
        let bar = HWND(SLOT_BAR.load(Ordering::Relaxed) as _);
        if !bar.0.is_null() { raise_bar(bar); }
        unsafe { let _ = PostMessageW(Some(o), WM_BOOST, WPARAM(0), LPARAM(0)); }
    }
    r
}

fn raise() {
    let o = own();
    if o.0.is_null() || DIRECT.load(Ordering::SeqCst) > 0 { return; }
    unsafe {
        if FindWindowW(w!("Shell_TrayWnd"), None).unwrap_or_default() != o {
            let _ = SetWindowPos(o, Some(HWND_TOPMOST), 0, 0, 0, 0, KEEP);
            // 第一位被占走过：这期间应用发的消息我们没看到，稍后和 Explorer 对一遍
            audit_soon(1200);
        }
    }
}

fn broadcast() {
    *SELF_CAST.lock().unwrap() = Some(Instant::now());
    unsafe { let _ = SendNotifyMessageW(HWND_BROADCAST, created(), WPARAM(0), LPARAM(0)); }
}
/// 位置稳定后再把没登记完整的逐个请一遍
static AGAIN: AtomicBool = AtomicBool::new(false);
/// 排队等着请的：每个程序的窗口
static LINE: Mutex<Vec<Vec<isize>>> = Mutex::new(Vec::new());
/// 请所有应用登记图标：马上一起请一次，让图标尽快出现；等位置稳定了再逐个请，补上漏掉的。
/// 应用增删图标时 Explorer 会把自动隐藏的任务栏弹出来一下，占走第一位，这期间应用发的消息直接到了它那里：
/// 漏掉登记就没有图标，漏掉协议版本点了就没反应。一起请的时候，飞书、Teams 这类先删再加的会连累别的应用，
/// 所以补漏时一次只请一个
fn gather(h: HWND) {
    AGAIN.store(true, Ordering::Relaxed);
    unsafe { let _ = PostMessageW(Some(h), WM_BOOST, WPARAM(0), LPARAM(0)); }
    broadcast();
}
/// 这个进程的图标是否都登记完整了：知道点击发给谁，也声明过协议版本。有些应用本来就不声明，多请一次没有坏处
fn whole(l: &[Icon], pid: u32) -> bool {
    let mut v = l.iter().filter(|i| i.seat.pid == pid).peekable();
    v.peek().is_some() && v.all(|i| i.cbmsg != 0 && i.version >= 3)
}
/// 把窗口按进程归到一起，去掉自己和已经登记完整的
fn line_up(wins: &[(u32, isize)], me: u32, l: &[Icon]) -> Vec<Vec<isize>> {
    let mut v: Vec<(u32, Vec<isize>)> = vec![];
    for &(p, h) in wins.iter().filter(|w| w.0 != me) { match v.iter_mut().find(|x| x.0 == p) { Some(x) => x.1.push(h), None => v.push((p, vec![h])) } }
    v.into_iter().filter(|x| !whole(l, x.0)).map(|x| x.1).collect()
}
/// 所有请得到的窗口：(进程, 窗口)。除了顶层窗口还有「仅消息窗口」：有的应用用它收托盘消息，
/// 广播和 EnumWindows 都到不了那里，不单独找出来，本程序一重启它的图标就没了
fn askable() -> Vec<(u32, isize)> {
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> windows::core::BOOL { (*(l.0 as *mut Vec<(u32, isize)>)).push((crate::taskbar::pid_of(h), h.0 as isize)); true.into() }
    let mut v = vec![];
    unsafe { let _ = EnumWindows(Some(each), LPARAM(&mut v as *mut Vec<(u32, isize)> as isize)); }
    let mut last = None;
    // 枚举途中窗口可能变化，限制次数以免兜圈
    for _ in 0..4096 {
        let Ok(h) = (unsafe { FindWindowExW(Some(HWND_MESSAGE), last, None, None) }) else { break };
        if h.0.is_null() { break; }
        v.push((crate::taskbar::pid_of(h), h.0 as isize));
        last = Some(h);
    }
    v
}
/// 单独请一个应用重新登记。同一个窗口短时间内只请一次，免得它每次都只来「更新」时没完没了
fn ask(h: isize) {
    static LAST: Mutex<Option<(isize, Instant)>> = Mutex::new(None);
    {
        let mut l = LAST.lock().unwrap();
        if l.is_some_and(|(w, t)| w == h && t.elapsed() < BURST) { return; }
        *l = Some((h, Instant::now()));
    }
    unsafe { let _ = SendNotifyMessageW(HWND(h as _), created(), WPARAM(0), LPARAM(0)); }
}

pub fn start(ui: HWND) {
    UI.store(ui.0 as isize, Ordering::Relaxed);
    if !own().0.is_null() { return; }
    std::thread::Builder::new().stack_size(256 * 1024).spawn(|| unsafe { host() }).ok();
}

unsafe fn host() {
    let Some(ex) = crate::taskbar::explorer_tray() else { return };
    load_seats();
    let hi: HINSTANCE = GetModuleHandleW(None).unwrap().into();
    RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(tray_proc), hInstance: hi, lpszClassName: w!("Shell_TrayWnd"), ..Default::default() });
    RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(band_proc), hInstance: hi, lpszClassName: w!("DeskGlazeBand"), ..Default::default() });
    let mut r = RECT::default();
    let _ = GetWindowRect(ex, &mut r);
    let Ok(h) = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE, w!("Shell_TrayWnd"), PCWSTR::null(), WS_POPUP | WS_CLIPCHILDREN,
        r.left, r.top, r.right - r.left, r.bottom - r.top, None, None, Some(hi), None) else { return };
    // 将代理宿主的客户区扩展为透明 DWM 帧（无模糊）并在 WM_PAINT 清零为 alpha=0，
    // 防止缩放/移动后未绘制的 GDI 重定向表面在 WS_EX_LAYERED 子窗口背后露出白/黑条带
    let glass = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
    let _ = DwmExtendFrameIntoClientArea(h, &glass);
    if let Ok(b) = CreateWindowExW(WINDOW_EX_STYLE(0), w!("DeskGlazeBand"), PCWSTR::null(), WS_POPUP, 0, 0, 0, 0, None, None, Some(hi), None) {
        for m in WM_USER..WM_USER + 100 { let _ = ChangeWindowMessageFilterEx(b, m, MSGFLT_ALLOW, None); }
        BAND.store(b.0 as isize, Ordering::SeqCst);
        // ITaskbarList 通过托盘窗口上的这个属性找到接收者
        let _ = SetPropW(h, w!("TaskbandHWND"), Some(HANDLE(b.0)));
    }
    let _ = ChangeWindowMessageFilterEx(h, WM_COPYDATA, MSGFLT_ALLOW, None);
    OWN.store(h.0 as isize, Ordering::SeqCst);
    raise();
    if !SLOTS.lock().unwrap().is_empty() { sync_slots(h); }
    let hook = SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, None, Some(on_shift), 0, 0, WINEVENT_OUTOFCONTEXT);
    watch_bar();
    gather(h);
    let mut m = MSG::default();
    while GetMessageW(&mut m, None, 0, 0).as_bool() { DispatchMessageW(&m); }
    for k in [hook.0 as isize, BAR_HOOK.swap(0, Ordering::SeqCst)] { let _ = UnhookWinEvent(HWINEVENTHOOK(k as _)); }
}

static BAR_HOOK: AtomicIsize = AtomicIsize::new(0);
/// Explorer 把任务栏弹出来的那一刻占走第一位，同时必有一个「显示」事件：听着它，马上夺回，不必等定时器。
/// 只听任务栏那个线程；Explorer 重启后线程换了，要重新挂上
unsafe fn watch_bar() {
    let Some(b) = crate::taskbar::explorer_tray() else { return };
    let mut pid = 0;
    let tid = GetWindowThreadProcessId(b, Some(&mut pid));
    let k = SetWinEventHook(EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW, None, Some(on_shift), pid, tid, WINEVENT_OUTOFCONTEXT);
    let old = BAR_HOOK.swap(k.0 as isize, Ordering::SeqCst);
    if old != 0 { let _ = UnhookWinEvent(HWINEVENTHOOK(old as _)); }
}

pub fn stop() {
    let o = own();
    if !o.0.is_null() {
        unsafe {
            let ok = SendMessageTimeoutW(o, WM_CLOSE, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, 1000, None).0 != 0;
            if !ok && IsWindow(Some(o)).as_bool() {
                crate::config::log("托盘宿主停止超时");
            }
        }
        ICONS.lock().unwrap().clear();
        TASKS.lock().unwrap().clear();
        PICS.lock().unwrap().clear();
    }
    SLOT_BAR.store(0, Ordering::Relaxed);
    clear_slot_state();
}

/// 前台窗口换了，或者任务栏弹出来了：第一位可能被占走
unsafe extern "system" fn on_shift(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) { raise() }

fn wstr(s: &[u16]) -> String {
    let n = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..n]).trim().to_string()
}

/// Windows「任务栏角溢出」设置：HKCU\Control Panel\NotifyIconSettings\*\IsPromoted
fn promoted(exe: &str, uid: u32) -> bool {
    use windows::core::PWSTR;
    use windows::Win32::System::Registry::*;
    if exe.is_empty() { return false; }
    let exe = exe.to_lowercase();
    let mut root = HKEY::default();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, w!("Control Panel\\NotifyIconSettings"), None, KEY_READ, &mut root) }.is_err() { return false; }
    let mut hit = false;
    for i in 0..2000 {
        let mut name = [0u16; 64];
        let mut n = name.len() as u32;
        if unsafe { RegEnumKeyExW(root, i, Some(PWSTR(name.as_mut_ptr())), &mut n, None, None, None, None) }.is_err() { break; }
        let k = PCWSTR(name.as_ptr());
        let mut path = [0u16; 520];
        let mut c = size_of_val(&path) as u32;
        if unsafe { RegGetValueW(root, k, w!("ExecutablePath"), RRF_RT_REG_SZ, None, Some(path.as_mut_ptr() as _), Some(&mut c)) }.is_err() { continue; }
        if !same_exe(&wstr(&path).to_lowercase(), &exe) { continue; }
        let dw = |v: PCWSTR| {
            let (mut x, mut c) = (0u32, 4u32);
            unsafe { RegGetValueW(root, k, v, RRF_RT_REG_DWORD, None, Some(&mut x as *mut _ as _), Some(&mut c)) }.is_ok().then_some(x)
        };
        if dw(w!("IsPromoted")) != Some(1) { continue; }
        // 同一程序有多个图标时按编号区分；编号每次启动都变的程序没有精确项，退回按程序匹配
        hit = true;
        if dw(w!("UID")) == Some(uid) { break; }
    }
    unsafe { let _ = RegCloseKey(root); }
    hit
}
/// 系统可能把路径记成 {已知文件夹GUID}\相对路径（均已小写）
fn same_exe(saved: &str, exe: &str) -> bool {
    match saved.strip_prefix('{').and_then(|s| s.split_once('}')) { Some((_, rest)) => rest.len() > 1 && exe.ends_with(rest), None => saved == exe }
}

impl Kept {
    fn of(i: &Icon) -> Kept { Kept { key: i.key(), uid: i.uid, guid: i.guid, seat: i.seat } }
    /// 是不是同一个进程的同一个图标
    fn fits(&self, i: &Icon) -> bool { self.key == i.key() && (self.uid, self.guid, self.seat.pid, self.seat.start) == (i.uid, i.guid, i.seat.pid, i.seat.start) }
}
fn seats_file() -> std::path::PathBuf { crate::config::dir().join("tray.state") }
/// 每行：程序|图标编号|GUID|pid|启动时间|座位号。只有一个图标的程序不用记
fn seats_text(v: &[Kept]) -> String {
    v.iter().filter(|k| k.seat.n > 1 || v.iter().filter(|x| x.key == k.key).count() > 1)
        .map(|k| format!("{}|{}|{}|{}|{}|{}\n", k.key, k.uid, k.guid.map_or(0, |g| g.to_u128()), k.seat.pid, k.seat.start, k.seat.n)).collect()
}
fn seats_from(s: &str) -> Vec<Kept> {
    s.lines().filter_map(|l| {
        let mut p = l.split('|');
        let key = p.next()?.to_string();
        let mut num = || p.next()?.trim().parse::<u128>().ok();
        let (uid, guid, pid, start, n) = (num()? as u32, num()?, num()? as u32, num()? as u64, num()? as u8);
        (n > 0).then(|| Kept { key, uid, guid: (guid != 0).then(|| GUID::from_u128(guid)), seat: Seat { n, pid, start, born: None } })
    }).collect()
}
/// 读回上次的座位，在应用重新登记之前
pub fn load_seats() { *KEPT.lock().unwrap() = seats_from(&std::fs::read_to_string(seats_file()).unwrap_or_default()); }
/// 座位有变化就存盘。写文件可能会卡，不能放在托盘线程，由界面线程调用
pub fn save_seats() {
    if !SEATED.swap(false, Ordering::Relaxed) { return; }
    let mut v: Vec<Kept> = ICONS.lock().unwrap().iter().map(Kept::of).collect();
    v.extend(KEPT.lock().unwrap().iter().cloned());
    let (t, f) = (seats_text(&v), seats_file());
    if std::fs::read_to_string(&f).unwrap_or_default() != t { let _ = std::fs::write(f, t); }
}
/// 新图标入座，返回它在列表里的位置。认得的坐回原位，不认得的补最小的空号，已经坐下的不动；
/// 只有几乎同时登记的几个例外：它们到来的先后是偶然的，按程序启动的先后排
fn sit(l: &mut Vec<Icon>, mut x: Icon, kept: &mut Vec<Kept>, now: Instant) -> usize {
    let key = x.key();
    if let Some(k) = kept.iter().position(|k| k.fits(&x)) { x.seat.n = kept.remove(k).seat.n; } else {
        let used: Vec<u8> = l.iter().filter(|i| i.key() == key).map(|i| i.seat.n).chain(kept.iter().filter(|k| k.key == key).map(|k| k.seat.n)).collect();
        let free = (1..u8::MAX).find(|n| !used.contains(n)).unwrap_or(u8::MAX);
        x.seat.born = Some(now);
        let mut late: Vec<&mut Icon> = l.iter_mut().filter(|i| i.key() == key && i.seat.start > x.seat.start && i.seat.born.is_some_and(|t| now.duration_since(t) < BURST)).collect();
        late.sort_by_key(|i| i.seat.start);
        let mut n: Vec<u8> = late.iter().map(|i| i.seat.n).chain([free]).collect();
        n.sort();
        x.seat.n = n[0];
        for (i, n) in late.into_iter().zip(&n[1..]) { i.seat.n = *n; }
    }
    // 同一程序的几个按座位号排先后，谁重启过都不会颠倒
    let at = l.iter().position(|i| i.key() == key && i.seat.n > x.seat.n).unwrap_or(l.len());
    l.insert(at, x);
    at
}
/// 这个程序是不是有几个图标
pub fn twin(i: &Icon, all: &[Icon]) -> bool { let k = i.key(); all.iter().filter(|x| crate::bar::shown(x) && x.key() == k).count() > 1 }
/// 显示用的名字；同一程序有几个图标时带上编号，好分清是哪一个
pub fn label(i: &Icon, all: &[Icon]) -> String { if twin(i, all) { format!("{}（{}）", i.name(), i.seat.n) } else { i.name() } }

impl Icon {
    /// 应用给了一张图
    pub fn show(&mut self, p: (u32, Vec<u8>)) {
        if self.px.as_ref() == Some(&p) { return; }
        self.wont.see(print_of(&p), Instant::now());
        self.px = Some(p);
        self.rev = REV.fetch_add(1, Ordering::Relaxed);
    }
    /// 记住主人的选择用：程序文件名；读不到程序路径时用图标编号
    pub fn key(&self) -> String { match self.exe.rsplit('\\').next() { Some(n) if !n.is_empty() => n.to_lowercase(), _ => format!("#{}", self.uid) } }
    /// 单独指定这一个图标用的键。文件名里不会有冒号，不会和别的程序混淆
    pub fn own(&self) -> String { format!("{}:{}", self.key(), self.seat.n) }
    pub fn name(&self) -> String {
        let t = self.tip.lines().next().unwrap_or("").trim();
        if t.is_empty() { let k = self.exe.rsplit('\\').next().unwrap_or(""); if k.is_empty() { t!("tray.unnamed").into() } else { k.trim_end_matches(".exe").trim_end_matches(".EXE").into() } } else { t.into() }
    }
}
/// 分成直接显示的和收进「更多」的：主人指定过的照办，其余自动
pub fn split(want: &[Option<bool>], promoted: &[bool], max: usize) -> (Vec<usize>, Vec<usize>) {
    let left: Vec<usize> = (0..want.len()).filter(|&i| want[i] != Some(false)).collect();
    let (v, _) = pick(&left.iter().map(|&i| want[i] == Some(true) || promoted[i]).collect::<Vec<_>>(), max);
    let show: Vec<usize> = v.into_iter().map(|k| left[k]).collect();
    let rest = (0..want.len()).filter(|i| !show.contains(i)).collect();
    (show, rest)
}

/// 决定哪些图标直接显示：超出上限时「始终显示」的优先，其余收进「更多」。返回 (按原顺序的下标, 是否有溢出)
pub fn pick(promoted: &[bool], max: usize) -> (Vec<usize>, bool) {
    if promoted.len() <= max { return ((0..promoted.len()).collect(), false); }
    let mut room = max.saturating_sub(1).saturating_sub(promoted.iter().filter(|p| **p).count());
    let v: Vec<usize> = (0..promoted.len()).filter(|&i| promoted[i] || { let ok = room > 0; room = room.saturating_sub(1); ok }).collect();
    let more = v.len() < promoted.len();
    (v, more)
}

/// 顶栏在屏幕上的位置和贴着的边，应用问「任务栏在哪」时用它回答；没有顶栏时为空
pub static BAR: Mutex<Option<(RECT, u32)>> = Mutex::new(None);

/// 图标开始闪烁的程序，由界面线程取走
pub static ALERT: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// 又「灭」了一次。短时间内连着两次才算闪烁，一轮闪烁只报一次
fn blink(b: &mut Option<(Instant, u32)>, now: Instant) -> bool {
    let n = match *b { Some((t, n)) if now.duration_since(t) < Duration::from_secs(3) => n + 1, _ => 1 };
    *b = Some((now, n));
    n == 2
}

/// 收下图标消息；返回我们这里是否办成了
fn record(d: &TrayData) -> bool {
    let n = &d.nid;
    let hwnd = n.hwnd as i32 as isize;
    let guid = (n.flags & 0x20 != 0).then_some(n.guid);
    let uid = n.uid;
    let same = move |i: &Icon| match guid { Some(g) => i.guid == Some(g), None => i.hwnd == hwnd && i.uid == uid };
    // 查进程和注册表较慢，不能占着锁
    let fresh = d.msg < 2 && !ICONS.lock().unwrap().iter().any(same);
    let mut new = Icon { hwnd, uid, guid, ..Default::default() };
    if fresh {
        let pid = crate::taskbar::pid_of(HWND(hwnd as _));
        new.exe = crate::tasks::exe_of(pid).unwrap_or_default();
        new.aumid = crate::tasks::process_aumid(pid).unwrap_or_default();
        new.promoted = promoted(&new.exe, uid);
        (new.seat.pid, new.seat.start) = (pid, crate::tasks::start_of(pid));
        new.since = Some(Instant::now());
        // 已经退出的程序不再占座
        KEPT.lock().unwrap().retain(|k| k.seat.start != 0 && crate::tasks::start_of(k.seat.pid) == k.seat.start);
    }
    let live = |i: &Icon| unsafe { IsWindow(Some(HWND(i.hwnd as _))) }.as_bool();
    let mut l = ICONS.lock().unwrap();
    match d.msg {
        0 | 1 => {
            let k = match l.iter().position(same) {
                Some(k) => k,
                None => {
                    // 按 NIF_GUID 更新但未带有效窗口句柄且此前未登记：不要插入无效空句柄项
                    if hwnd == 0 { return false; }
                    // 没打招呼就退出的先清掉，座位才空得出来
                    l.retain(live);
                    SEATED.store(true, Ordering::Relaxed);
                    sit(&mut l, new, &mut KEPT.lock().unwrap(), Instant::now())
                }
            };
            let i = &mut l[k];
            // H.NotifyIcon / WinUI 3 等基于 NIF_GUID 的应用在 NIM_MODIFY 时常传 hWnd = 0，不能覆盖已登记的有效句柄
            if hwnd != 0 { i.hwnd = hwnd; }
            if let Some(g) = guid { i.guid = Some(g); }
            let lit = !i.hidden && !i.blank;
            if n.flags & 1 != 0 { i.cbmsg = n.cbmsg; }
            if n.flags & 2 != 0 {
                // 必须立即拷贝像素，应用返回后可能销毁句柄
                // 图标句柄为空是要求清空：微信这类应用靠「有图、没图」来回切换来闪烁
                let px = if n.hicon == 0 { (i.rev != 0).then(|| (16, vec![0; 16 * 16 * 4])) } else { crate::gfx::hicon_pixels(HICON(n.hicon as i32 as isize as _)) };
                if let Some(p) = px {
                    i.blank = p.1.iter().all(|b| *b == 0);
                    i.show(p);
                }
            }
            if n.flags & 4 != 0 { i.tip = wstr(&n.tip); }
            if n.flags & 8 != 0 && n.state_mask & 1 != 0 { i.hidden = n.state & 1 != 0; }
            if lit && i.rev != 0 && (i.hidden || i.blank) && blink(&mut i.blink, Instant::now()) { ALERT.lock().unwrap().push(i.exe.clone()); }
        }
        2 => l.retain(|i| !same(i)),
        4 => match l.iter_mut().find(|i| same(i)) { Some(i) => i.version = n.version, None => return false },
        _ => return false,
    }
    l.retain(live);
    drop(l);
    // 没登记过却来「更新」：它登记时我们没收到，图标画得出来，点击却不知道发给谁
    if fresh && d.msg == 1 && hwnd != 0 { ask(hwnd); }
    // 重新登记时 Explorer 里已经有这个图标，会回答「失败」；照搬的话应用就不再声明协议版本，
    // 我们会按旧协议发消息，微信、飞书这类只认新协议的应用便收不到右键；
    // 已登记图标的 NIM_MODIFY（如 H.NotifyIcon 在创建后按 GUID 取消 NIS_HIDDEN）同样应报告成功
    matches!(d.msg, 0 | 4) || (d.msg == 1 && !fresh)
}

/// 自检用：替某个窗口登记图标，和真的收到它的消息一样处理
#[cfg(feature = "shot")]
pub fn enlist(hwnd: isize, tip: &str) {
    let mut d: TrayData = unsafe { std::mem::zeroed() };
    (d.nid.hwnd, d.nid.flags, d.nid.hicon) = (hwnd as u32, 2 | 4, unsafe { LoadIconW(None, IDI_APPLICATION) }.map_or(0, |i| i.0 as isize as u32));
    for (a, b) in d.nid.tip.iter_mut().zip(tip.encode_utf16()) { *a = b; }
    record(&d);
}

unsafe fn forward(to: Option<HWND>, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let Some(to) = to else { return LRESULT(0) };
    if m != WM_COPYDATA && !InSendMessage().as_bool() {
        let _ = PostMessageW(Some(to), m, w, l);
        return LRESULT(0);
    }
    if !GATE.lock().unwrap().open(Instant::now()) { return LRESULT(0); }
    let mut r = 0usize;
    // 等待期间会重入本窗口过程，不能占着 GATE
    let ok = SendMessageTimeoutW(to, m, w, l, SMTO_ABORTIFHUNG, WAIT, Some(&mut r)).0 != 0;
    // 目标窗口已不存在（Explorer 重启）不算没回应
    let ok = ok || !IsWindow(Some(to)).as_bool();
    if GATE.lock().unwrap().done(ok, Instant::now()) { let _ = PostMessageW(Some(own()), WM_RESYNC, WPARAM(0), LPARAM(0)); }
    LRESULT(r as isize)
}

/// Shell_NotifyIconGetRect 分两次问：第一次要左上角，第二次要宽和高（不是右下角）
fn corner(r: RECT, what: u32) -> isize {
    let (x, y) = if what == 1 { (r.left, r.top) } else { (r.right - r.left, r.bottom - r.top) };
    ((x & 0xFFFF) | (y << 16)) as isize
}
/// 应用问任务栏位置（ABM_GETTASKBARPOS）：Explorer 答的是已隐藏的那条，改成我们的顶栏。
/// 结果放在调用方给的共享内存里：前 40 字节是 APPBARDATA，边在 12，矩形在 16
unsafe fn place_bar(b: &[u8]) {
    let u = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
    if u(40) != windows::Win32::UI::Shell::ABM_GETTASKBARPOS { return; }
    let Some((r, edge)) = *BAR.lock().unwrap() else { return };
    let p = windows::Win32::UI::Shell::SHLockShared(HANDLE((u(48) as u64 | (u(52) as u64) << 32) as _), u(56)) as *mut u8;
    if p.is_null() { return; }
    (p.add(12) as *mut u32).write_unaligned(edge);
    (p.add(16) as *mut RECT).write_unaligned(r);
    let _ = windows::Win32::UI::Shell::SHUnlockShared(p as _);
}

unsafe extern "system" fn tray_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_COPYDATA if l.0 != 0 => {
            let c = &*(l.0 as *const COPYDATASTRUCT);
            let (mut noted, mut fine) = (false, false);
            if c.dwData == 1 && c.cbData >= 32 && !c.lpData.is_null() {
                let mut d: TrayData = std::mem::zeroed();
                let n = (c.cbData as usize).min(size_of::<TrayData>());
                std::ptr::copy_nonoverlapping(c.lpData as *const u8, &mut d as *mut _ as *mut u8, n);
                if d.sig == 0x3475_3423 {
                    let was = face();
                    fine = record(&d);
                    // 有要保存的座位、要提醒的闪烁，或者看得见的内容变了，才叫界面重画
                    if SEATED.load(Ordering::Relaxed) || !ALERT.lock().unwrap().is_empty() || face() != was { tell_ui(crate::NOTE_TRAY); }
                    noted = true;
                }
            } else if c.dwData == 3 && c.cbData >= 40 && !c.lpData.is_null() {
                // Shell_NotifyIconGetRect：回答我们画的位置，应用的弹窗才会出现在顶栏旁
                let b = std::slice::from_raw_parts(c.lpData as *const u8, c.cbData as usize);
                let u = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
                let (what, hw, uid) = (u(4), u(16) as i32 as isize, u(20));
                let id = GUID { data1: u(24), data2: u(28) as u16, data3: (u(28) >> 16) as u16, data4: b[32..40].try_into().unwrap() };
                let same = |i: &&Icon| if id != GUID::zeroed() { i.guid == Some(id) } else { i.hwnd == hw && i.uid == uid };
                let known = ICONS.lock().unwrap().iter().find(same).map(|i| ((i.hwnd, i.uid), i.rect));
                // 我们不认得的图标才问 Explorer：它答的是藏起来的任务栏上的位置，在屏幕外面
                if let Some(r) = known.and_then(|(k, r)| place(spot(k), r, *MORE.lock().unwrap())) { return LRESULT(corner(r, what)); }
            }
            let r = forward(crate::taskbar::explorer_tray(), m, w, l);
            // 转发时任务栏可能弹了出来，而等它回话期间听不到事件。应用收到回复就会接着发下一条，先回到第一位再答复
            if noted { raise(); }
            if c.dwData == 0 && c.cbData == 64 && !c.lpData.is_null() { place_bar(std::slice::from_raw_parts(c.lpData as *const u8, 64)); }
            // Explorer 没回应时我们已经收下图标，报告成功，免得应用反复重试
            if noted && r.0 == 0 && (fine || GATE.lock().unwrap().until.is_some()) { LRESULT(1) } else { r }
        }
        WM_RESYNC => {
            let due = SELF_CAST.lock().unwrap().is_none_or(|t| t.elapsed().as_secs() >= 30);
            if due { broadcast(); }
            LRESULT(0)
        }
        WM_BOOST => {
            BOOST.store(50, Ordering::Relaxed);
            SetTimer(Some(h), 1, 60, None);
            LRESULT(0)
        }
        WM_AUDIT => { SetTimer(Some(h), 2, w.0 as u32, None); LRESULT(0) }
        WM_TIMER if w.0 == 2 => {
            let wait = AUDIT_NEXT.lock().unwrap().map_or(0, |t| t.saturating_duration_since(Instant::now()).as_millis() as u32);
            if wait > 0 { SetTimer(Some(h), 2, wait, None); return LRESULT(0); }
            let _ = KillTimer(Some(h), 2);
            AUDIT_DUE.store(false, Ordering::SeqCst);
            if !AUDITING.swap(true, Ordering::SeqCst) {
                // 要查进程、读注册表、逐个问 Explorer，不能占着托盘线程
                let ok = std::thread::Builder::new().stack_size(512 * 1024).spawn(|| { audit(); AUDITING.store(false, Ordering::SeqCst); }).is_ok();
                if !ok { AUDITING.store(false, Ordering::SeqCst); }
            }
            LRESULT(0)
        }
        WM_SLOTS => { sync_slots(h); LRESULT(0) }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            let _ = FillRect(dc, &ps.rcPaint, HBRUSH(GetStockObject(BLACK_BRUSH).0));
            let _ = EndPaint(h, &ps);
            LRESULT(0)
        }
        WM_TIMER if w.0 == SLOT_TIMER => { sync_slots(h); LRESULT(0) }
        WM_TIMER => {
            raise();
            let b = BOOST.load(Ordering::Relaxed);
            if b > 0 {
                BOOST.store(b - 1, Ordering::Relaxed);
                if b == 1 && AGAIN.swap(false, Ordering::Relaxed) {
                    let v = line_up(&askable(), std::process::id(), &ICONS.lock().unwrap());
                    // 都请过之后再对账：不理会「任务栏重建」的应用请多少遍也不来，只能照 Explorer 那份补上
                    audit_soon(3000 + 60 * v.len() as u32);
                    *LINE.lock().unwrap() = v;
                }
            } else {
                // 每拍请一个，等它登记完再请下一个；都请过了就放慢
                let next = LINE.lock().unwrap().pop();
                match next {
                    Some(v) => for x in v { let _ = SendNotifyMessageW(HWND(x as _), created(), WPARAM(0), LPARAM(0)); },
                    None => { SetTimer(Some(h), 1, 2500, None); }
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            clear_slots_rt(h, true);
            let _ = RemovePropW(h, w!("TaskbandHWND"));
            let _ = DestroyWindow(HWND(BAND.swap(0, Ordering::SeqCst) as _));
            let _ = DestroyWindow(h);
            LRESULT(0)
        }
        WM_DESTROY => { OWN.store(0, Ordering::SeqCst); PostQuitMessage(0); LRESULT(0) }
        _ if m == created() => {
            let mine = SELF_CAST.lock().unwrap().is_some_and(|t| t.elapsed().as_millis() < 3000);
            if !mine {
                // Explorer 重启了：重新占位并重新收集，座位给它们留着
                let old = std::mem::take(&mut *ICONS.lock().unwrap());
                KEPT.lock().unwrap().extend(old.iter().map(Kept::of));
                raise();
                watch_bar();
                gather(h);
                tell_ui(crate::NOTE_EXPLORER);
            }
            LRESULT(0)
        }
        WM_COMMAND => forward(crate::taskbar::explorer_tray(), m, w, l),
        _ if (WM_USER..0x8000).contains(&m) => forward(crate::taskbar::explorer_tray(), m, w, l),
        _ => DefWindowProcW(h, m, w, l),
    }
}

/// 收下窗口的角标图，返回它是第几张，0 是没有。
/// 消息里的图标是系统为这一次临时复制的，发完就销毁，必须当场取；句柄每次都不同，认不出是不是同一张，只能比像素
fn grab(h: isize, icon: isize) -> u64 {
    if icon == 0 { PICS.lock().unwrap().remove(&h); return 0; }
    let old = PICS.lock().unwrap().get(&h).cloned();
    // 只画点时用不上图，不跟着动画逐帧取，一秒最多取一次；很少换的角标这样也都留下了，打开开关马上就有
    if !BADGES.load(Ordering::Relaxed) && old.as_ref().is_some_and(|p| p.at.elapsed() < Duration::from_secs(1)) { return 0; }
    let Some((size, px)) = crate::gfx::hicon_pixels(HICON(icon as _)) else { return 0 };
    let rev = match old { Some(p) if p.px == px => p.rev, _ => REV.fetch_add(1, Ordering::Relaxed) };
    PICS.lock().unwrap().insert(h, Arc::new(Pic { rev, size, px, at: Instant::now() }));
    rev
}
/// 开关「角标画应用给的图」。关着时没取的图事后补不回来，刚打开时告诉应用「任务栏按钮建好了」，它会再设一遍
pub fn badges(on: bool) {
    if BADGES.swap(on, Ordering::Relaxed) || !on { return; }
    let m = unsafe { RegisterWindowMessageW(w!("TaskbarButtonCreated")) };
    let late: Vec<isize> = TASKS.lock().unwrap().iter().filter(|(_, t)| t.overlay && t.pic == 0).map(|(h, _)| *h).collect();
    for h in late { unsafe { let _ = SendNotifyMessageW(HWND(h as _), m, WPARAM(0), LPARAM(0)); } }
}
/// 收下一条进度 / 角标消息，what 是 WM_USER 之后的编号；返回要告诉界面什么
pub fn heed(h: isize, what: u32, v: isize) -> Option<usize> {
    if !matches!(what, 64 | 65 | 79) { return None; }
    // 取图较慢，不能占着锁
    let pic = if what == 79 { grab(h, v) } else { 0 };
    let mut all = TASKS.lock().unwrap();
    let t = all.entry(h).or_default();
    let was = *t;
    match what { 64 => t.value(v as u32), 65 => t.state = v as u32, _ => (t.overlay, t.pic) = (v != 0, pic) }
    let news = t.news(was, BADGES.load(Ordering::Relaxed));
    if all.len() > 64 {
        let live = |k: &isize| unsafe { IsWindow(Some(HWND(*k as _))) }.as_bool();
        all.retain(|k, _| live(k));
        PICS.lock().unwrap().retain(|k, _| live(k));
    }
    news
}

unsafe extern "system" fn band_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if !(WM_USER..0x8000).contains(&m) { return DefWindowProcW(h, m, w, l); }
    if let Some(n) = heed(w.0 as isize, m - WM_USER, l.0) { tell_ui(n); }
    let ex = crate::taskbar::explorer_tray().map(|t| HWND(GetPropW(t, w!("TaskbandHWND")).0)).filter(|b| !b.0.is_null() && b.0 != h.0);
    forward(ex, m, w, l)
}

/// 「更多」面板里各图标的位置：(面板窗口, [(图标, 相对面板左上角的像素矩形)])。面板关着时窗口不可见，自然不作数
pub static SPOTS: Mutex<(isize, Vec<((isize, u32), RECT)>)> = Mutex::new((0, Vec::new()));
/// 「更多」按钮在屏幕上的位置；没有收起来的图标时为空
pub static MORE: Mutex<Option<RECT>> = Mutex::new(None);
/// 图标此刻在「更多」面板里的屏幕位置
fn spot(k: (isize, u32)) -> Option<RECT> {
    let (pop, r) = { let s = SPOTS.lock().unwrap(); (s.0, s.1.iter().find(|x| x.0 == k)?.1) };
    let (h, mut w) = (HWND(pop as _), RECT::default());
    unsafe { if !IsWindowVisible(h).as_bool() || GetWindowRect(h, &mut w).is_err() { return None; } }
    Some(RECT { left: w.left + r.left, top: w.top + r.top, right: w.left + r.right, bottom: w.top + r.bottom })
}
/// 应用问图标在哪：面板开着就答面板里的位置，其次是顶栏上的，收起来的答「更多」按钮
fn place(spot: Option<RECT>, bar: RECT, more: Option<RECT>) -> Option<RECT> {
    spot.or((bar.right > 0).then_some(bar)).or(more)
}

// ---------- 和 Explorer 对账 ----------
// 第一位偶尔会被 Explorer 占走几十毫秒（有窗口关闭时），这期间应用登记的图标只有它收到；
// 比我们先启动、又不理会「任务栏重建」的应用也只有它知道。它有哪些图标问不出来，
// 但可以拿着 (窗口, 编号) 问它「这个图标在哪」，答得出就是有。编号从它记在注册表里的历史图标来。
const WM_AUDIT: u32 = WM_APP + 11;
static AUDIT_DUE: AtomicBool = AtomicBool::new(false);
static AUDITING: AtomicBool = AtomicBool::new(false);
/// 最早什么时候可以再对一次
static AUDIT_NEXT: Mutex<Option<Instant>> = Mutex::new(None);
/// 为补协议版本单独请过的进程：(pid, 启动时间)，每个只请一次
static NUDGED: Mutex<Vec<(u32, u64)>> = Mutex::new(Vec::new());
/// Explorer 有、我们没有、已经请应用重新登记的图标，和请的时间
#[allow(clippy::type_complexity)]
static OWED: Mutex<Vec<((isize, u32, Option<GUID>), Instant)>> = Mutex::new(Vec::new());

/// 过 ms 毫秒对一次账；已经约好的不重复约
fn audit_soon(ms: u32) {
    let o = own();
    if o.0.is_null() || AUDIT_DUE.swap(true, Ordering::SeqCst) { return; }
    unsafe { if PostMessageW(Some(o), WM_AUDIT, WPARAM(ms as usize), LPARAM(0)).is_err() { AUDIT_DUE.store(false, Ordering::SeqCst); } }
}

/// Explorer 在注册表里记的一个历史图标
struct Past { name: Vec<u16>, exe: String, uid: Option<u32>, guid: Option<GUID>, tip: String }
fn past_icons() -> Vec<Past> {
    use windows::core::PWSTR;
    use windows::Win32::System::Registry::*;
    let mut root = HKEY::default();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, w!("Control Panel\\NotifyIconSettings"), None, KEY_READ, &mut root) }.is_err() { return vec![]; }
    let mut v = vec![];
    for i in 0..2000 {
        let mut name = [0u16; 64];
        let mut n = name.len() as u32;
        if unsafe { RegEnumKeyExW(root, i, Some(PWSTR(name.as_mut_ptr())), &mut n, None, None, None, None) }.is_err() { break; }
        let k = PCWSTR(name.as_ptr());
        let text = |val: PCWSTR| {
            let mut b = [0u16; 520];
            let mut c = size_of_val(&b) as u32;
            unsafe { RegGetValueW(root, k, val, RRF_RT_REG_SZ, None, Some(b.as_mut_ptr() as _), Some(&mut c)) }.is_ok().then(|| wstr(&b))
        };
        let Some(exe) = text(w!("ExecutablePath")).map(|e| e.to_lowercase()).filter(|e| !e.is_empty() && !e.ends_with("\\explorer.exe")) else { continue };
        let (mut x, mut c) = (0u32, 4u32);
        let uid = unsafe { RegGetValueW(root, k, w!("UID"), RRF_RT_REG_DWORD, None, Some(&mut x as *mut _ as _), Some(&mut c)) }.is_ok().then_some(x);
        let guid = text(w!("IconGuid")).and_then(|g| { let g: Vec<u16> = g.encode_utf16().chain([0]).collect(); unsafe { windows::Win32::System::Com::CLSIDFromString(PCWSTR(g.as_ptr())) }.ok() });
        if uid.is_none() && guid.is_none() { continue; }
        v.push(Past { name: name.to_vec(), exe, uid, guid, tip: text(w!("InitialTooltip")).unwrap_or_default() });
    }
    unsafe { let _ = RegCloseKey(root); }
    v
}
/// 图标当时的样子，PNG
fn past_image(p: &Past) -> Option<Vec<u8>> {
    use windows::Win32::System::Registry::*;
    let path: Vec<u16> = "Control Panel\\NotifyIconSettings\\".encode_utf16().chain(p.name.iter().copied().take_while(|c| *c != 0)).chain([0]).collect();
    let mut n = 0u32;
    unsafe {
        RegGetValueW(HKEY_CURRENT_USER, PCWSTR(path.as_ptr()), w!("IconSnapshot"), RRF_RT_REG_BINARY, None, None, Some(&mut n)).ok().ok()?;
        if n == 0 || n > 1 << 20 { return None; }
        let mut b = vec![0u8; n as usize];
        RegGetValueW(HKEY_CURRENT_USER, PCWSTR(path.as_ptr()), w!("IconSnapshot"), RRF_RT_REG_BINARY, None, Some(b.as_mut_ptr() as _), Some(&mut n)).ok().ok()?;
        b.truncate(n as usize);
        Some(b)
    }
}
/// Shell_NotifyIconGetRect 发给任务栏的那句话：问图标多大（问位置是 1）。有这个图标才答得出大小
fn ask_size(hwnd: isize, uid: u32, guid: Option<GUID>) -> [u8; 40] {
    let mut b = [0u8; 40];
    let (hwnd, uid) = if guid.is_some() { (0, 0) } else { (hwnd as u32, uid) };
    for (at, v) in [(0, 0x3475_3423u32), (4, 2), (8, 32), (16, hwnd), (20, uid)] { b[at..at + 4].copy_from_slice(&v.to_le_bytes()); }
    if let Some(g) = guid {
        b[24..28].copy_from_slice(&g.data1.to_le_bytes());
        b[28..30].copy_from_slice(&g.data2.to_le_bytes());
        b[30..32].copy_from_slice(&g.data3.to_le_bytes());
        b[32..40].copy_from_slice(&g.data4);
    }
    b
}
/// 问 Explorer 有没有这个图标；它没回应时返回 None。直接问它，不经过我们的托盘窗口：
/// 一连串地问会让托盘线程顾不上别的，被占走的第一位迟迟夺不回来
fn in_explorer(ex: HWND, hwnd: isize, uid: u32, guid: Option<GUID>) -> Option<bool> {
    let b = ask_size(hwnd, uid, guid);
    let c = COPYDATASTRUCT { dwData: 3, cbData: b.len() as u32, lpData: b.as_ptr() as _ };
    let mut r = 0usize;
    let ok = unsafe { SendMessageTimeoutW(ex, WM_COPYDATA, WPARAM(0), LPARAM(&c as *const _ as isize), SMTO_ABORTIFHUNG, 300, Some(&mut r)) }.0 != 0;
    ok.then_some(r != 0)
}
/// 每个进程最多查这么多个窗口
const PROBE: usize = 48;
/// 历史图标里哪些是这个程序的
fn past_of<'a>(past: &'a [Past], exe: &str) -> Vec<&'a Past> { let exe = exe.to_lowercase(); past.iter().filter(|p| same_exe(&p.exe, &exe)).collect() }
/// 该怎么处置一个 Explorer 有、我们没有的图标：还没请过就请，请过一阵子还不来就照着补一个
#[derive(PartialEq, Debug)]
enum Owe { Ask, Wait, Adopt }
fn owe(asked: Option<Duration>) -> Owe {
    match asked { None => Owe::Ask, Some(t) if t < Duration::from_millis(1500) => Owe::Wait, _ => Owe::Adopt }
}

fn audit() {
    let send = |h: isize| unsafe { let _ = SendNotifyMessageW(HWND(h as _), created(), WPARAM(0), LPARAM(0)); };
    let mut again = false;
    // 登记时正赶上被占位的：图标和回调都收到了，跟着的那句「协议版本」可能漏了，点右键就没反应或者菜单跑偏。
    // 本来就不声明版本的应用也在这里面，多请一次没有坏处，但每个进程只请一次：有的应用一请就删了重加
    let fresh: Vec<(isize, u32, u64)> = ICONS.lock().unwrap().iter()
        .filter(|i| i.cbmsg != 0 && i.version < 3 && i.since.is_some_and(|t| t.elapsed() < Duration::from_secs(30)))
        .map(|i| (i.hwnd, i.seat.pid, i.seat.start)).collect();
    for (h, pid, start) in fresh {
        {
            let mut n = NUDGED.lock().unwrap();
            if n.contains(&(pid, start)) { continue; }
            if n.len() > 256 { n.clear(); }
            n.push((pid, start));
        }
        send(h);
    }
    let past = past_icons();
    if let Some(ex) = crate::taskbar::explorer_tray().filter(|_| !past.is_empty()) {
        // Explorer 没回应就不再问了，下次再对
        let hung = std::cell::Cell::new(false);
        let known = |h: isize, uid: u32, guid: Option<GUID>| ICONS.lock().unwrap().iter().any(|i| match guid { Some(g) => i.guid == Some(g), None => i.hwnd == h && i.uid == uid });
        OWED.lock().unwrap().retain(|(k, t)| t.elapsed() < Duration::from_secs(600) && !known(k.0, k.1, k.2));
        let (me, shell) = (std::process::id(), crate::taskbar::pid_of(ex));
        let mut groups: Vec<(u32, Vec<isize>)> = vec![];
        for (p, h) in askable() {
            if p == 0 || p == me || p == shell { continue; }
            match groups.iter_mut().find(|x| x.0 == p) { Some(x) => x.1.push(h), None => groups.push((p, vec![h])) }
        }
        let mut com = false;
        for (pid, wins) in groups {
            let Some(exe) = crate::tasks::exe_of(pid) else { continue };
            // 图标编号每次启动都变的程序，历史图标会攒下很多个；每个进程问到这么多次为止
            let budget = std::cell::Cell::new(1024u32);
            let in_explorer = |h: isize, uid: u32, g: Option<GUID>| !hung.get() && budget.get() > 0 && {
                budget.set(budget.get() - 1);
                in_explorer(ex, h, uid, g).unwrap_or_else(|| { hung.set(true); false })
            };
            for p in past_of(&past, &exe) {
                // 按 GUID 登记的问不出是哪个窗口的，记在这个进程的第一个窗口上
                let at = match p.guid {
                    Some(g) => (!known(0, 0, Some(g)) && in_explorer(0, 0, Some(g))).then_some(wins[0]),
                    None => { let uid = p.uid.unwrap_or(0); wins.iter().take(PROBE).copied().find(|&h| !known(h, uid, None) && in_explorer(h, uid, None)) }
                };
                let Some(h) = at else { continue };
                let key = (if p.guid.is_some() { 0 } else { h }, p.uid.filter(|_| p.guid.is_none()).unwrap_or(0), p.guid);
                let asked = OWED.lock().unwrap().iter().find(|x| x.0 == key).map(|x| x.1.elapsed());
                match owe(asked) {
                    Owe::Adopt => {
                        if !com { com = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED) }.is_ok(); }
                        adopt(h, pid, &exe, p);
                    }
                    w => {
                        if w == Owe::Ask { OWED.lock().unwrap().push((key, Instant::now())); }
                        // 同一个程序开了几份时，不知道是哪一份登记的，都请一遍
                        if p.guid.is_some() { for &x in wins.iter().take(PROBE) { send(x); } } else { send(h); }
                        again = true;
                    }
                }
            }
        }
        if com { unsafe { windows::Win32::System::Com::CoUninitialize(); } }
    }
    // 请过的等它们登记完再看一眼；没事就歇久一点，免得被占位很频繁时一直在查
    *AUDIT_NEXT.lock().unwrap() = Some(Instant::now() + Duration::from_secs(if again { 2 } else { 10 }));
    if again { audit_soon(2500); }
}

/// 应用请不动：照 Explorer 记下的样子补一个图标。画得出来，但不知道点击发给谁（见 bar.rs 的 tray_send）；
/// 应用以后再来更新时会把缺的补上
fn adopt(hwnd: isize, pid: u32, exe: &str, p: &Past) {
    let px = past_image(p).and_then(|b| crate::tasks::image_bytes(&b, 32)).or_else(|| crate::tasks::shell_icon(exe, 32));
    let Some(px) = px else { return };
    let uid = p.uid.filter(|_| p.guid.is_none()).unwrap_or(0);
    let mut wont = Wont::default();
    wont.see(print_of(&px), Instant::now());
    let x = Icon {
        wont,
        hwnd, uid, guid: p.guid, tip: p.tip.clone(), promoted: promoted(exe, uid), px: Some(px), rev: REV.fetch_add(1, Ordering::Relaxed),
        exe: exe.to_string(), aumid: crate::tasks::process_aumid(pid).unwrap_or_default(), seat: Seat { pid, start: crate::tasks::start_of(pid), ..Default::default() }, ..Default::default()
    };
    {
        let mut l = ICONS.lock().unwrap();
        // 查的这会儿它自己来登记了
        if l.iter().any(|i| match x.guid { Some(g) => i.guid == Some(g), None => i.hwnd == hwnd && i.uid == uid }) { return; }
        SEATED.store(true, Ordering::Relaxed);
        sit(&mut l, x, &mut KEPT.lock().unwrap(), Instant::now());
    }
    tell_ui(crate::NOTE_TRAY);
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Phase { Down, Up, Dbl }
const NIN_SELECT: u32 = WM_USER;
/// 一次动作对应的消息。按下和松开必须跟着真实鼠标分开发：
/// 提前发「松开」，应用的菜单会在按键还没抬起时弹出，随后真正的松开又把它关掉
fn msgs(btn: u8, p: Phase, version: u32) -> Vec<u32> {
    let mut v = match (btn, p) {
        (1, Phase::Up) => vec![WM_RBUTTONUP, WM_CONTEXTMENU],
        (1, _) => vec![WM_MOUSEMOVE, WM_RBUTTONDOWN],
        (2, Phase::Up) => vec![WM_MBUTTONUP],
        (2, _) => vec![WM_MOUSEMOVE, WM_MBUTTONDOWN],
        (_, Phase::Up) => vec![WM_LBUTTONUP, NIN_SELECT],
        (_, Phase::Dbl) => vec![WM_LBUTTONDBLCLK],
        _ => vec![WM_MOUSEMOVE, WM_LBUTTONDOWN],
    };
    if version < 3 { v.retain(|m| *m != WM_CONTEXTMENU && *m != NIN_SELECT); }
    v
}
/// 把点击交给应用，协议与系统任务栏一致。btn：0 左键 1 右键 2 中键
pub fn click(i: &Icon, btn: u8, p: Phase, x: i32, y: i32) {
    unsafe { let _ = AllowSetForegroundWindow(crate::taskbar::pid_of(HWND(i.hwnd as _))); }
    tell(i, &msgs(btn, p, i.version), x, y);
}
/// 鼠标在图标上：移动、停留、离开。新消息浮窗靠它弹出和收起
pub fn hover(i: &Icon, k: Hover, x: i32, y: i32) {
    match k {
        Hover::Move => tell(i, &[WM_MOUSEMOVE], x, y),
        Hover::Stay if i.version >= 4 => tell(i, &[WM_USER + 6], x, y),
        Hover::Leave if i.version >= 4 => tell(i, &[WM_USER + 7], x, y),
        _ => {}
    }
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hover { Move, Stay, Leave }
fn tell(i: &Icon, v: &[u32], x: i32, y: i32) {
    if i.cbmsg == 0 { return; }
    unsafe {
        let h = HWND(i.hwnd as _);
        for &m in v {
            let (w, l) = if i.version >= 4 {
                ((x as u16 as usize) | ((y as u16 as usize) << 16), (m as usize | ((i.uid as usize & 0xFFFF) << 16)) as isize)
            } else {
                (i.uid as usize, m as isize)
            };
            let _ = PostMessageW(Some(h), i.cbmsg, WPARAM(w), LPARAM(l));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 用到全局图标表的测试不能同时跑
    static ONE: Mutex<()> = Mutex::new(());
    #[test]
    fn gate() {
        let (t, s) = (Instant::now(), Duration::from_secs(1));
        let mut g = Gate { until: None, missed: false };
        assert!(g.open(t) && !g.done(true, t));
        assert!(!g.done(false, t));
        // 暂停期内直接放弃，不再逐条等待
        assert!(!g.open(t + s) && !g.open(t + PAUSE - s));
        // 到期后放行一条试探，成功则要求重新登记，且只要求一次
        assert!(g.open(t + PAUSE) && g.done(true, t + PAUSE));
        assert!(g.open(t + PAUSE) && !g.done(true, t + PAUSE));
    }
    #[test]
    fn blinking() {
        let _one = ONE.lock().unwrap();
        // 像微信那样在「有图」和「空」之间来回换
        let hw = unsafe { GetDesktopWindow() }.0 as isize;
        let on = unsafe { LoadIconW(None, IDI_APPLICATION) }.unwrap().0 as isize as u32;
        let send = |hicon: u32| {
            let mut d: TrayData = unsafe { std::mem::zeroed() };
            (d.msg, d.nid.hwnd, d.nid.uid, d.nid.flags, d.nid.hicon) = (1, hw as u32, 77, 2, hicon);
            record(&d);
            ICONS.lock().unwrap().iter().find(|i| i.uid == 77).map(|i| (i.blank, i.rev)).unwrap()
        };
        // 还没给过图像就发空的，不算
        assert_eq!(send(0), (false, 0));
        let a = send(on);
        assert!(!a.0 && a.1 > 0);
        let b = send(0);
        assert!(b.0 && b.1 > a.1 && ALERT.lock().unwrap().is_empty());
        assert!(!send(on).0 && send(0).0);
        assert_eq!(ALERT.lock().unwrap().len(), 1);
        // 继续闪不重复报
        send(on); send(0);
        assert_eq!(ALERT.lock().unwrap().len(), 1);
        // 隔很久才变一次的不是闪烁
        let (t, mut s) = (Instant::now(), None);
        assert!(!blink(&mut s, t) && !blink(&mut s, t + Duration::from_secs(9)) && blink(&mut s, t + Duration::from_secs(10)));
        ICONS.lock().unwrap().retain(|i| i.uid != 77);
    }
    #[test]
    fn guid_modify_with_zero_hwnd_preserves_icon() {
        let _one = ONE.lock().unwrap();
        let hw = unsafe { GetDesktopWindow() }.0 as isize;
        let on = unsafe { LoadIconW(None, IDI_APPLICATION) }.unwrap().0 as isize as u32;
        let g = GUID::from_u128(0xD503A734_5245_C6B1_00F6_849B08A6CC23);
        ICONS.lock().unwrap().retain(|i| i.guid != Some(g));

        // 1. NIM_ADD with NIF_GUID + NIS_HIDDEN (H.NotifyIcon TryCreate)
        let mut add: TrayData = unsafe { std::mem::zeroed() };
        add.msg = 0;
        add.nid.hwnd = hw as u32;
        add.nid.flags = 1 | 2 | 8 | 0x20;
        add.nid.cbmsg = 0x400;
        add.nid.hicon = on;
        add.nid.state = 1;
        add.nid.state_mask = 1;
        add.nid.guid = g;
        assert!(record(&add));

        // 2. NIM_SETVERSION with NIF_GUID + hWnd=0
        let mut ver: TrayData = unsafe { std::mem::zeroed() };
        ver.msg = 4;
        ver.nid.hwnd = 0;
        ver.nid.flags = 0x20;
        ver.nid.version = 4;
        ver.nid.guid = g;
        assert!(record(&ver));

        // 3. NIM_MODIFY with NIF_GUID + hWnd=0 + state=0 (unhide)
        let mut show: TrayData = unsafe { std::mem::zeroed() };
        show.msg = 1;
        show.nid.hwnd = 0;
        show.nid.flags = 8 | 0x20;
        show.nid.state = 0;
        show.nid.state_mask = 1;
        show.nid.guid = g;
        assert!(record(&show));

        let got = ICONS.lock().unwrap().iter().find(|i| i.guid == Some(g)).map(|i| (i.hwnd, i.version, i.hidden, i.rev > 0));
        assert_eq!(got, Some((hw, 4, false, true)));
        ICONS.lock().unwrap().retain(|i| i.guid != Some(g));
    }
    #[test]
    fn usual_picture() {
        let t = Instant::now();
        let at = |s: u64| t + Duration::from_secs(s);
        let mut w = Wont::default();
        assert!(!w.plain(t));
        w.see(1, t);
        assert!(w.plain(t));
        // 闪头像、闪空白：照应用的显示，换回来又是平时的
        for (k, p) in [(1, 2), (2, 0), (3, 2), (4, 0)] { w.see(p, at(k)); assert!(!w.plain(at(k)), "{p}"); }
        w.see(1, at(5));
        assert!(w.plain(at(5)));
        // 换了一张一直用着的，成了新的平时；空白再久也不算
        w.see(3, at(10));
        assert!(!w.plain(at(609)) && w.plain(at(610)));
        w.see(0, at(700));
        assert!(!w.plain(at(9000)));
        w.see(3, at(9001));
        assert!(w.plain(at(9001)));
        w.see(1, at(9002));
        assert!(!w.plain(at(9002)));
        assert_eq!(print_of(&(1, vec![0; 4])), 0);
        assert_ne!(print_of(&(1, vec![1; 4])), print_of(&(1, vec![2; 4])));
    }
    #[test]
    fn asks_one_by_one() {
        let icon = |pid: u32, cbmsg: u32, version: u32| Icon { cbmsg, version, seat: Seat { pid, ..Default::default() }, ..Default::default() };
        // 1 登记完整；2 漏了协议版本（微信）；3 漏了回调；4 两个图标里有一个不全；5 整个图标都没收到（飞书）；9 是自己
        let l = [icon(1, 0x8385, 4), icon(2, 0x8385, 0), icon(3, 0, 4), icon(4, 0x400, 3), icon(4, 0x400, 0)];
        assert_eq!((1..=5).map(|p| whole(&l, p)).collect::<Vec<_>>(), [true, false, false, false, false]);
        let wins = [(1, 10), (2, 20), (9, 90), (5, 50), (2, 21), (3, 30), (4, 40), (5, 51)];
        // 同一个程序的几个窗口一起请，不同程序分开请
        assert_eq!(line_up(&wins, 9, &l), [vec![20, 21], vec![50, 51], vec![30], vec![40]]);
        assert!(line_up(&[(1, 10), (9, 90)], 9, &l).is_empty());
        // 自己建一个窗口，要列得出来
        // 仅消息窗口也要列得出来，有的应用用它收托盘消息
        for to in [None, Some(HWND_MESSAGE)] {
            let h = unsafe { CreateWindowExW(Default::default(), w!("STATIC"), PCWSTR::null(), WS_POPUP, 0, 0, 0, 0, to, None, None, None) }.unwrap();
            assert!(askable().contains(&(std::process::id(), h.0 as isize)));
            unsafe { let _ = DestroyWindow(h); }
        }
    }
    #[test]
    fn badge_news() {
        let icon = |id| unsafe { LoadIconW(None, id) }.unwrap().0 as isize;
        let (a, b) = (icon(IDI_WARNING), icon(IDI_ERROR));
        // 和认这条消息的应用一样：听说任务栏按钮重建了，就把现在的角标再设一遍
        static NOW: AtomicIsize = AtomicIsize::new(0);
        unsafe extern "system" fn app(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            if m == RegisterWindowMessageW(w!("TaskbarButtonCreated")) { heed(h.0 as isize, 79, NOW.load(Ordering::SeqCst)); }
            DefWindowProcW(h, m, w, l)
        }
        let win = unsafe {
            let hi: HINSTANCE = GetModuleHandleW(None).unwrap().into();
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(app), hInstance: hi, lpszClassName: w!("DeskGlazeTestBadge"), ..Default::default() });
            CreateWindowExW(Default::default(), w!("DeskGlazeTestBadge"), PCWSTR::null(), WS_POPUP, 0, 0, 0, 0, None, None, Some(hi), None)
        }.unwrap();
        let h = win.0 as isize;
        let set = |v: isize| { NOW.store(v, Ordering::SeqCst); heed(h, 79, v) };
        let pic = || (TASKS.lock().unwrap()[&h].pic, PICS.lock().unwrap().get(&h).map_or(0, |p| p.rev));
        let (all, only) = (Some(crate::NOTE_TASKS), Some(crate::NOTE_BADGE));
        // 只画点：有没有角标变了才说，动画换多少帧都不吭声
        badges(false);
        assert_eq!([a, b, a, b, 0, 0, a].map(set), [all, None, None, None, all, None, all]);
        // 隔很久才来的那张留着；紧接着又换的没取，不能拿旧图冒充，打开开关时请应用再设一遍
        let (now, kept) = pic();
        assert!(now != 0 && now == kept);
        set(b);
        assert_eq!(pic(), (0, kept));
        badges(true);
        assert!(pic().0 > kept && pic().0 == pic().1);
        // 画应用的图：换帧只补画角标；同一张反复设置不算换，哪怕句柄不同
        let copy = unsafe { CopyIcon(HICON(b as _)) }.unwrap();
        assert_eq!([b, a, a, b, copy.0 as isize].map(set), [None, only, None, only, None]);
        // 取不到图就退回画点，再取到又变回来
        unsafe { let _ = DestroyIcon(copy); }
        assert_eq!([copy.0 as isize, a, 0].map(set), [all, all, all]);
        assert_eq!(pic(), (0, 0));
        // 进度也一样，没变就不说；不认识的消息不理会
        assert_eq!([(64, 500), (64, 500), (65, 4), (65, 4), (65, 0), (70, 1)].map(|(k, v)| heed(h, k, v)), [all, None, all, None, all, None]);
        badges(false);
        unsafe { let _ = DestroyWindow(win); }
        TASKS.lock().unwrap().remove(&h);
    }
    #[test]
    fn missed_add() {
        let _one = ONE.lock().unwrap();
        // 应用登记时 Explorer 恰好占着第一位，我们只收到后来的「更新」：图标画得出来，点击却不知道发给谁
        fn send(h: HWND, msg: u32, flags: u32) {
            let mut d: TrayData = unsafe { std::mem::zeroed() };
            (d.msg, d.nid.hwnd, d.nid.uid, d.nid.flags, d.nid.cbmsg) = (msg, h.0 as isize as u32, 78, flags, if flags & 1 != 0 { 0x8385 } else { 0 });
            d.nid.hicon = unsafe { LoadIconW(None, IDI_APPLICATION) }.unwrap().0 as isize as u32;
            record(&d);
        }
        static ASKED: AtomicUsize = AtomicUsize::new(0);
        // 和微信一样：听说任务栏重建了就重新登记
        unsafe extern "system" fn app(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            if m == created() { ASKED.fetch_add(1, Ordering::SeqCst); send(h, 0, 3); }
            DefWindowProcW(h, m, w, l)
        }
        let h = unsafe {
            let hi: HINSTANCE = GetModuleHandleW(None).unwrap().into();
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(app), hInstance: hi, lpszClassName: w!("DeskGlazeTestApp"), ..Default::default() });
            CreateWindowExW(Default::default(), w!("DeskGlazeTestApp"), PCWSTR::null(), WS_POPUP, 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(hi), None)
        }.unwrap();
        let now = || (ICONS.lock().unwrap().iter().find(|i| i.uid == 78).map(|i| i.cbmsg), ASKED.load(Ordering::SeqCst));
        send(h, 1, 2);
        assert_eq!(now(), (Some(0x8385), 1));
        // 补齐之后不再问；短时间里又只来「更新」的，也不反复打扰
        send(h, 1, 2);
        send(h, 2, 0);
        send(h, 1, 2);
        assert_eq!(now(), (Some(0), 1));
        unsafe { let _ = DestroyWindow(h); }
        ICONS.lock().unwrap().retain(|i| i.uid != 78);
    }
    #[test]
    fn clicks() {
        // 旧协议的应用（如微信）靠 RBUTTONUP 弹菜单，按下时绝不能提前收到
        assert!(!msgs(1, Phase::Down, 0).contains(&WM_RBUTTONUP));
        assert_eq!(msgs(1, Phase::Up, 0), [WM_RBUTTONUP]);
        assert_eq!(msgs(1, Phase::Up, 4), [WM_RBUTTONUP, WM_CONTEXTMENU]);
        assert_eq!(msgs(0, Phase::Up, 4), [WM_LBUTTONUP, NIN_SELECT]);
        assert_eq!(msgs(0, Phase::Dbl, 4), [WM_LBUTTONDBLCLK]);
    }
    #[test]
    fn answers_where_the_icon_is() {
        let r = |x: i32| RECT { left: x, top: 0, right: x + 30, bottom: 30 };
        // 面板开着答面板里的；否则答顶栏上的；收起来的答「更多」按钮；都没有才去问 Explorer
        assert_eq!(place(Some(r(5)), r(100), Some(r(200))), Some(r(5)));
        assert_eq!(place(None, r(100), Some(r(200))), Some(r(100)));
        assert_eq!(place(None, RECT::default(), Some(r(200))), Some(r(200)));
        assert_eq!(place(None, RECT::default(), None), None);
        // 面板窗口不在了，记着的位置不作数
        *SPOTS.lock().unwrap() = (0, vec![((7, 1), r(5))]);
        assert_eq!(spot((7, 1)), None);
        SPOTS.lock().unwrap().1.clear();
    }
    #[test]
    fn reconciles_with_explorer() {
        // 没请过先请；刚请过等一等；请过一阵子还没来，照 Explorer 的补上
        assert_eq!(owe(None), Owe::Ask);
        assert_eq!(owe(Some(Duration::from_millis(300))), Owe::Wait);
        assert_eq!(owe(Some(Duration::from_secs(3))), Owe::Adopt);
        let p = |exe: &str, uid| Past { name: vec![], exe: exe.into(), uid, guid: None, tip: String::new() };
        let past = [p("d:\\soft\\todesk\\todesk.exe", Some(0)), p("{6d809377-6af0-444b-8957-a3773f02200e}\\a\\b.exe", Some(3)), p("c:\\x\\b.exe", None)];
        assert_eq!(past_of(&past, "D:\\soft\\ToDesk\\ToDesk.exe").len(), 1);
        assert_eq!(past_of(&past, "C:\\Program Files\\a\\b.exe")[0].uid, Some(3));
        assert!(past_of(&past, "C:\\other.exe").is_empty());
        // 和系统自己发的一字不差（实机抓的）
        let hex = |b: [u8; 40]| b.iter().map(|x| format!("{x:02X}")).collect::<String>();
        assert_eq!(hex(ask_size(0x12345678, 0xABCD, None)), "23347534020000002000000000000000785634 12CDAB000000000000000000000000000000000000".replace(' ', ""));
        assert_eq!(hex(ask_size(9, 9, Some(GUID::from_u128(0x11111111_2222_3333_4444_555555555555)))), "2334753402000000200000000000000000000000000000001111111122223333 4444555555555555".replace(' ', ""));
    }
    #[test]
    fn icon_rect() {
        let r = RECT { left: 1861, top: 0, right: 1895, bottom: 37 };
        assert_eq!((corner(r, 1), corner(r, 2)), (1861, 34 | 37 << 16));
    }
    #[test]
    fn overflow() {
        assert_eq!(pick(&[false; 8], 8), ((0..8).collect(), false));
        // 第 9 个图标最后才来，但主人设为始终显示：必须可见
        let mut p = [false; 9];
        p[8] = true;
        assert_eq!(pick(&p, 8), (vec![0, 1, 2, 3, 4, 5, 8], true));
        assert_eq!(pick(&[true; 10], 8), ((0..10).collect(), false));
        assert_eq!(pick(&[false, true], 0), (vec![1], true));
        // 主人指定的优先：常驻的不受上限影响，收起的即使 Windows 里设为始终显示也收起
        let (y, n) = (Some(true), Some(false));
        assert_eq!(split(&[None, n, y, None], &[false, true, false, false], 8), (vec![0, 2, 3], vec![1]));
        assert_eq!(split(&[y; 5], &[false; 5], 3), ((0..5).collect(), vec![]));
        assert_eq!(split(&[None, None, None, y], &[false; 4], 3), (vec![0, 3], vec![1, 2]));
    }
    #[test]
    fn cached_icon_stays_shown() {
        let _one = ONE.lock().unwrap();
        let icon = |uid, rev, px| Icon { hwnd: 1, uid, px, rev, exe: "c:\\a.exe".into(), ..Default::default() };
        *ICONS.lock().unwrap() = vec![icon(1, 7, Some((1, vec![0; 4]))), icon(2, 0, None)];
        // 位图已缓存时快照不带像素，图标仍要显示；从没收到过图像的不显示
        let v = snap(|_| true);
        assert!(v[0].px.is_none() && crate::bar::shown(&v[0]));
        assert!(!crate::bar::shown(&v[1]));
    }
    /// 开着的几个微信，除了进程没有任何区别
    fn wx(pid: u32, start: u64) -> Icon { Icon { hwnd: pid as isize, rev: 1, tip: "微信".into(), exe: "D:\\Weixin\\Weixin.exe".into(), seat: Seat { pid, start, ..Default::default() }, ..Default::default() } }
    fn seats(l: &[Icon]) -> Vec<(u32, u8)> { l.iter().map(|i| (i.seat.pid, i.seat.n)).collect() }
    #[test]
    fn seating() {
        let (t, mut l, mut k) = (Instant::now(), vec![], vec![]);
        // 本程序刚启动，后开的微信先来登记：仍按启动先后排
        for x in [wx(20, 200), wx(30, 300), wx(10, 100)] { sit(&mut l, x, &mut k, t); }
        assert_eq!(seats(&l), [(10, 1), (20, 2), (30, 3)]);
        // 第一个重启：补回 1 号，另外两个不动
        let t = t + Duration::from_secs(60);
        l.remove(0);
        sit(&mut l, wx(40, 400), &mut k, t);
        assert_eq!(seats(&l), [(40, 1), (20, 2), (30, 3)]);
        // 早就开着、很晚才登记的，不能把坐好的挤走
        sit(&mut l, wx(5, 50), &mut k, t + BURST);
        assert_eq!(seats(&l), [(40, 1), (20, 2), (30, 3), (5, 4)]);
        // 别的程序各排各的
        let at = sit(&mut l, Icon { exe: "c:\\qq.exe".into(), ..wx(50, 500) }, &mut k, t);
        assert_eq!((at, l[at].seat.n), (4, 1));
    }
    #[test]
    fn seats_survive_restart() {
        let (t, mut l, mut k) = (Instant::now(), vec![], vec![]);
        for x in [wx(40, 400), Icon { exe: "c:\\qq.exe".into(), ..wx(50, 500) }] { sit(&mut l, x, &mut k, t); }
        sit(&mut l, Icon { guid: Some(GUID::from_u128(7)), ..wx(60, 600) }, &mut k, t);
        // 40 号进程比 20 号晚启动，却坐在 1 号：第一个微信重启过
        sit(&mut l, wx(20, 200), &mut k, t + BURST);
        assert_eq!(seats(&l), [(40, 1), (50, 1), (60, 2), (20, 3)]);
        let text = seats_text(&l.iter().map(Kept::of).collect::<Vec<_>>());
        assert_eq!(text, "weixin.exe|0|0|40|400|1\nweixin.exe|0|7|60|600|2\nweixin.exe|0|0|20|200|3\n");
        // 存下再读回，不管谁先登记都坐回原位；座位有人占着时，新来的往后排
        let (mut k, mut l) = (seats_from(&text), vec![]);
        assert_eq!(k.len(), 3);
        for x in [wx(70, 700), wx(20, 200), Icon { guid: Some(GUID::from_u128(7)), ..wx(60, 600) }, wx(40, 400)] { sit(&mut l, x, &mut k, t); }
        assert_eq!(seats(&l), [(40, 1), (60, 2), (20, 3), (70, 4)]);
        assert!(k.is_empty() && seats_from("坏的\nweixin.exe|0|0|1|2\na|0|0|1|2|0\n").is_empty());
    }
    #[test]
    fn one_out_one_in() {
        let (t, mut l, mut k) = (Instant::now(), vec![], vec![]);
        sit(&mut l, wx(10, 100), &mut k, t);
        // 只有一个时记程序名，名字也不带编号
        let mut c = crate::config::Config::default();
        assert_eq!((label(&l[0], &l), c.tray_key(&l[0], &l)), ("微信".into(), "weixin.exe".into()));
        sit(&mut l, wx(20, 200), &mut k, t);
        // 以前按程序收起的：两个都收起
        c.trays = vec![("weixin.exe".into(), false)];
        assert_eq!(c.tray_split(&l), (vec![], vec![0, 1]));
        // 单独把第一个放出来，第二个不受影响
        assert_eq!((label(&l[0], &l), label(&l[1], &l)), ("微信（1）".into(), "微信（2）".into()));
        c.trays.push((c.tray_key(&l[0], &l), true));
        assert_eq!((c.tray_split(&l), c.trays[1].0.as_str()), ((vec![0], vec![1]), "weixin.exe:1"));
        // 第二个退出后再改第一个，改的仍是它自己的那条
        l.pop();
        assert_eq!(c.tray_key(&l[0], &l), "weixin.exe:1");
    }
    #[test]
    fn saved_path() {
        assert!(same_exe("{6d809377-6af0-444b-8957-a3773f02200e}\\a\\b.exe", "c:\\program files\\a\\b.exe"));
        assert!(!same_exe("c:\\x\\b.exe", "c:\\y\\b.exe"));
    }
    #[test]
    fn dock_tray_matching() {
        // Win32 桌面应用按完整 exe 路径大小写不敏感匹配
        assert!(matches_key("d:\\apps\\tencent\\weixin\\weixin.exe", "D:\\apps\\Tencent\\Weixin\\Weixin.exe", ""));
        assert!(!matches_key("d:\\apps\\tencent\\qq\\qq.exe", "D:\\apps\\Tencent\\Weixin\\Weixin.exe", ""));
        // 打包应用按 AUMID 匹配，浏览器 PWA（含 |）不能误匹配浏览器主托盘
        assert!(matches_key("vendor.app_123!app", "C:\\Program Files\\WindowsApps\\app.exe", "Vendor.App_123!App"));
        assert!(!matches_key("c:\\chrome.exe|_crx_abc", "C:\\chrome.exe", ""));
        assert!(!matches_key("", "C:\\a.exe", ""));

        let base = Icon { rev: 1, exe: "D:\\apps\\Tencent\\QQ\\QQ.exe".into(), ..Default::default() };
        assert!(active_icon(&base, true));
        assert!(!active_icon(&base, false));
        // 永久隐藏或未收到图像或 explorer 不算活跃托盘应用
        assert!(!active_icon(&Icon { hidden: true, ..base.clone() }, true));
        assert!(!active_icon(&Icon { rev: 0, ..base.clone() }, true));
        assert!(!active_icon(&Icon { exe: "C:\\Windows\\explorer.exe".into(), ..base.clone() }, true));
        // 闪烁期间短暂隐藏仍视为活跃
        assert!(active_icon(&Icon { hidden: true, blink: Some((Instant::now(), 1)), ..base }, true));
    }
    fn spec(id: &str, max_w: f32) -> SlotSpec {
        SlotSpec { id: id.into(), class: id.into(), title: String::new(), classic: None, max_w, seek: false }
    }
    #[test]
    fn slot_layout_single() {
        let host = SlotHost { bar: RECT { left: 0, top: 0, right: 1920, bottom: 30 }, slot_right: 1580, scale: 1.0, visible: true };
        let specs = [spec("monitor_a", 600.0)];
        let r = RECT { left: 740, top: 0, right: 956, bottom: 30 };
        let p = plan_slots(&specs, host, 0, &[(0, r)], false);
        assert_eq!((p.anchor, p.h_left, p.h_w, p.h_h), (960, 1580 - 956, 961, 30));
        assert_eq!((p.state.total_w, p.state.overlap, p.state.shown, p.state.items[0].found, p.state.items[0].w), (216.0, false, true, true, 216.0));
        assert_eq!(p.rgn_rects, vec![r]);
        // 托盘增减导致 slot_right 左移时，anchor 保持稳定不抖动
        let p2 = plan_slots(&specs, SlotHost { slot_right: 1552, ..host }, p.anchor, &[(0, r)], false);
        assert_eq!((p2.anchor, p2.h_left), (960, 1552 - 956));
    }
    /// 软件按「两边留白 gap、放在最左或最右的空位」来找位置，敞开和收窄之后算出来的位置要一样
    #[test]
    fn seek_settles() {
        for (scale, anchor, w) in [(1.0f32, 960, 220), (1.25, 911, 300), (2.0, 1800, 480)] {
            let (gap, pad) = ((4.0 * scale) as i32, (6.0 * scale).ceil() as i32);
            let place = |r: RECT, right: bool| {
                let (l, e) = (r.left + gap, (r.right - gap).min(anchor - gap));
                (e - l >= w).then(|| { let x = if right { e - w } else { l }; RECT { left: x, top: 2, right: x + w, bottom: 28 } })
            };
            for right in [false, true] {
                let mut child = place(seek_rgn(&[], anchor, 30, pad)[0], right).unwrap();
                for _ in 0..5 {
                    let next = place(seek_rgn(&[child], anchor, 30, pad)[0], right).unwrap();
                    assert_eq!(next, child, "{scale} {right}");
                    child = next;
                }
            }
        }
    }
    #[test]
    fn slot_layout_multi_disjoint() {
        let host = SlotHost { bar: RECT { left: 0, top: 0, right: 1920, bottom: 32 }, slot_right: 1600, scale: 1.0, visible: true };
        let specs = [spec("a", 600.0), spec("b", 400.0)];
        let ra = RECT { left: 656, top: 0, right: 872, bottom: 32 };
        let rb = RECT { left: 876, top: 0, right: 996, bottom: 32 };
        let p = plan_slots(&specs, host, 1000, &[(0, ra), (1, rb)], false);
        assert_eq!(p.anchor, 1000);
        assert_eq!((p.state.total_w, p.state.overlap), (340.0, false));
        assert_eq!((p.state.items[0].w, p.state.items[1].w), (216.0, 120.0));
        assert_eq!(p.rgn_rects, vec![ra, rb]);
    }
    #[test]
    fn slot_layout_multi_overlap() {
        let host = SlotHost { bar: RECT { left: 0, top: 0, right: 1920, bottom: 30 }, slot_right: 1600, scale: 1.0, visible: true };
        let specs = [spec("a", 600.0), spec("b", 600.0)];
        let ra = RECT { left: 900, top: 0, right: 1100, bottom: 30 };
        let rb = RECT { left: 1000, top: 0, right: 1180, bottom: 30 };
        let p = plan_slots(&specs, host, 1200, &[(0, ra), (1, rb)], false);
        assert!(p.state.overlap && p.state.items[0].overlap && p.state.items[1].overlap);
        assert_eq!(p.state.total_w, 280.0);
        assert_eq!(p.rgn_rects, vec![ra, rb]);
        // 共同宿主并集裁剪下，即使 slot_max 把 A 裁剪到 [760,800]，B 的 [600,700] 区域仍会露出 A 的内容，必须告警
        let leak = plan_slots(
            &[spec("a", 40.0), spec("b", 600.0)],
            host,
            1200,
            &[(0, RECT { left: 500, top: 0, right: 800, bottom: 30 }), (1, RECT { left: 600, top: 0, right: 700, bottom: 30 })],
            false,
        );
        assert!(leak.state.overlap && leak.state.items[0].overlap && leak.state.items[1].overlap);
        assert_eq!(leak.rgn_rects, vec![RECT { left: 760, top: 0, right: 800, bottom: 30 }, RECT { left: 600, top: 0, right: 700, bottom: 30 }]);
    }
    /// 左侧第一项从零宽开始：窗口贴着锚点左侧，顶栏按量到的宽度留位，几轮后要完整放开并停住
    #[test]
    fn slot_left_grows() {
        let specs = [spec("a", 400.0), spec("b", 400.0)];
        for wide in [vec![50], vec![100], vec![300], vec![60, 100]] {
            let (mut w, mut anchor, mut last) = (0, 0, None);
            for _ in 0..8 {
                let host = SlotHost { bar: RECT { left: 0, top: 0, right: 1920, bottom: 30 }, slot_right: 8 + w, scale: 1.0, visible: true };
                let mut x = anchor;
                let at: Vec<_> = wide.iter().enumerate().map(|(i, n)| { x -= n; (i, RECT { left: x, top: 0, right: x + n, bottom: 30 }) }).collect();
                let p = plan_slots(&specs[..wide.len()], host, anchor, &at, false);
                (w, anchor) = (p.state.total_w as i32, p.anchor);
                last = Some(p);
            }
            let (p, all) = (last.unwrap(), wide.iter().sum::<i32>());
            assert_eq!((w, p.rgn_rects.iter().map(|r| r.right - r.left).sum::<i32>()), (all, all), "{wide:?}");
            assert!(p.h_left >= 0 && p.state.items.iter().all(|i| i.found && !i.capped && !i.overlap));
        }
    }
    /// 限宽切不掉的部分落在别的插槽里，要如实报告重叠
    #[test]
    fn slot_overlap_behind_cap() {
        let host = SlotHost { bar: RECT { left: 0, top: 0, right: 1920, bottom: 30 }, slot_right: 1580, scale: 1.0, visible: true };
        let at = |l, r| RECT { left: l, top: 0, right: r, bottom: 30 };
        assert!(plan_slots(&[spec("a", 40.0), spec("b", 600.0)], host, 960, &[(0, at(500, 800)), (1, at(600, 700))], false).state.overlap);
        assert!(!plan_slots(&[spec("a", 40.0), spec("b", 600.0)], host, 960, &[(0, at(500, 800)), (1, at(800, 900))], false).state.overlap);
    }
    #[test]
    fn slot_anchor_clamp_and_hidden() {
        let specs = [spec("a", 400.0)];
        let host = SlotHost { bar: RECT { left: 0, top: 0, right: 1920, bottom: 30 }, slot_right: 260, scale: 1.0, visible: true };
        let p = plan_slots(&specs, host, 0, &[], false);
        // 左区收敛至 room_left，不越出顶栏且不压住左侧已有模块
        assert_eq!((p.anchor, p.h_left, p.state.total_w), (260, 0, 0.0));
        // room_left 小幅收窄（小于 64px 滞回阈值）时也必须立即收缩锚点，防止右侧超出 slot_right
        let shrunk = plan_slots(&specs, SlotHost { slot_right: 230, ..host }, 260, &[], false);
        assert_eq!(shrunk.anchor, 230);
        // 锚点骤缩且子窗口尚未搬迁完成时，保留未裁剪宽度并暂隐裁剪区，避免负反馈塌缩消失
        let reloc = plan_slots(&[spec("a", 400.0)], SlotHost { slot_right: 600, ..host }, 960, &[(0, RECT { left: 610, top: 0, right: 950, bottom: 30 })], false);
        assert!(reloc.relocating && reloc.rgn_rects.is_empty() && reloc.state.shown);
        assert_eq!((reloc.anchor, reloc.state.total_w), (600, 340.0));
        // 200% DPI / 窄顶栏下 anchor == bar_w - 1，保证 h_left + h_w <= bar.right
        let narrow = plan_slots(&[spec("a", 1000.0)], SlotHost { bar: RECT { left: 0, top: 0, right: 800, bottom: 30 }, slot_right: 800, scale: 1.0, visible: true }, 0, &[], false);
        assert!(narrow.h_w <= 800 && narrow.h_left + narrow.h_w <= 800);
        // 极窄左侧插槽（< 200px）也不得因 min_floor 越出占位右边界，且首次测量需保留原始宽度并在后续扩宽时绕过滞回
        let tiny_left = plan_slots(&specs, SlotHost { slot_right: 108, ..host }, 0, &[(0, RECT { left: 100, top: 0, right: 200, bottom: 30 })], false);
        assert_eq!(tiny_left.anchor, 108);
        assert_eq!(tiny_left.state.total_w, 100.0);
        assert_eq!(tiny_left.rgn_rects, vec![RECT { left: 100, top: 0, right: 108, bottom: 30 }]);
        let first_8 = plan_slots(&specs, SlotHost { slot_right: 8, ..host }, 0, &[(0, RECT { left: 0, top: 0, right: 100, bottom: 30 })], false);
        assert_eq!((first_8.anchor, first_8.state.total_w), (8, 100.0));
        assert_eq!(first_8.rgn_rects, vec![RECT { left: 0, top: 0, right: 8, bottom: 30 }]);
        let grow_16 = plan_slots(&specs, SlotHost { slot_right: 16, ..host }, first_8.anchor, &[(0, RECT { left: 0, top: 0, right: 100, bottom: 30 })], false);
        assert_eq!(grow_16.anchor, 16);
        let right_aligned_8 = plan_slots(&specs, SlotHost { slot_right: 8, ..host }, 0, &[(0, RECT { left: -92, top: 0, right: 8, bottom: 30 })], false);
        assert_eq!((right_aligned_8.anchor, right_aligned_8.state.total_w), (8, 100.0));
        assert_eq!(right_aligned_8.rgn_rects, vec![RECT { left: 0, top: 0, right: 8, bottom: 30 }]);
        // 多插槽并存时，即使总跨度未超 sum(slot_max)，也要按各自的 slot_max 单独裁剪
        let per_cap = plan_slots(
            &[spec("a", 40.0), spec("b", 600.0)],
            SlotHost { bar: RECT { left: 0, top: 0, right: 1920, bottom: 30 }, slot_right: 1580, scale: 1.0, visible: true },
            960,
            &[(0, RECT { left: 500, top: 0, right: 800, bottom: 30 }), (1, RECT { left: 800, top: 0, right: 900, bottom: 30 })],
            false,
        );
        assert_eq!((per_cap.state.items[0].w, per_cap.state.items[0].capped, per_cap.state.items[1].w, per_cap.state.total_w), (40.0, true, 100.0, 140.0));
        assert_eq!(per_cap.rgn_rects, vec![RECT { left: 760, top: 0, right: 800, bottom: 30 }, RECT { left: 800, top: 0, right: 900, bottom: 30 }]);
        // 超出 slot_max 时裁剪矩形同步收窄，不溢出覆盖其他顶栏模块
        let capped = plan_slots(&[spec("a", 200.0)], SlotHost { bar: RECT { left: 0, top: 0, right: 1920, bottom: 30 }, slot_right: 1580, scale: 1.0, visible: true }, 960, &[(0, RECT { left: 300, top: 0, right: 900, bottom: 30 })], false);
        assert_eq!((capped.state.total_w, capped.state.items[0].capped, capped.rgn_rects), (200.0, true, vec![RECT { left: 700, top: 0, right: 900, bottom: 30 }]));
        // 右侧贴边时也不能越过 bar.right
        let edge = plan_slots(&specs, SlotHost { slot_right: 1920, ..host }, 0, &[(0, RECT { left: 740, top: 0, right: 956, bottom: 30 })], false);
        assert!(edge.h_left >= 0 && edge.h_left + edge.h_w <= 1920);
        let hidden = plan_slots(&specs, SlotHost { visible: false, ..host }, p.anchor, &[(0, RECT { left: 100, top: 0, right: 300, bottom: 30 })], false);
        assert!(hidden.rgn_rects.is_empty() && !hidden.state.shown && hidden.state.host_on);
    }
}

#[cfg(test)]
mod task_tests {
    use super::*;

    #[test]
    fn unknown_progress_moves_inside_the_track() {
        let v: Vec<f32> = (0..300).map(|i| { let (a, n) = sweep(i as f32 / 60.0); assert!(a >= 0.0 && a + n <= 1.0001); a }).collect();
        assert!(v.iter().any(|a| *a < 0.01) && v.iter().any(|a| *a > 1.0 - SWEEP - 0.01));
        // 来回走，不会突然跳回开头
        assert!(v.windows(2).all(|w| (w[0] - w[1]).abs() < 0.05));
        let t = |state, progress| Task { state, progress, ..Default::default() }.span(0.03);
        assert!(t(1, 0).1 < 0.5 && t(1, 65534).1 < 0.5);
        assert_eq!((t(2, 0), t(2, 32767), t(4, 65534)), ((0.0, 0.03), (0.0, 0.5), (0.0, 1.0)));
    }

    #[test]
    fn pill_stays_in_its_place() {
        let mut px = vec![0u8; 40 * 8 * 4];
        pill(&mut px, (40, 8), (10.0, 2.0, 12.0, 4.0));
        let a = |x: usize, y: usize| px[(y * 40 + x) * 4 + 3];
        assert_eq!((a(16, 3), a(8, 3), a(23, 3), a(16, 0), a(16, 7)), (255, 0, 0, 0, 0));
        assert!(a(10, 2) < 255);
        // 超出范围也不越界
        pill(&mut px, (40, 8), (-5.0, -3.0, 90.0, 30.0));
    }

    #[test]
    fn a_real_value_ends_the_unknown_state() {
        for (from, to) in [(0, 2), (1, 2), (2, 2), (4, 4), (8, 8)] {
            let mut t = Task { state: from, ..Default::default() };
            t.value(100);
            assert_eq!((t.state, t.progress), (to, 100));
        }
    }
}
