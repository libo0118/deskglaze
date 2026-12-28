//! 弹出面板：菜单、控制中心、日历与通知、应用列表、托盘溢出、窗口预览、设置、通知横幅。
//! 立即模式：每次绘制时登记可点击区域，点击后执行对应 Act。
use crate::app::*;
use crate::bar::{clean, vol_glyph, wifi_glyph, Hit};
use crate::config::Pin;
use crate::dock::{flat, K};
use crate::gfx::*;
use crate::jump::Jump;
use crate::notify::Note;
use crate::tasks;
use crate::*;
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Dwm::*;

pub const M: f32 = 12.0;
thread_local! { static SPACE_ATE: std::cell::Cell<Option<isize>> = const { std::cell::Cell::new(None) }; }
pub(crate) fn clear_space_ate() { SPACE_ATE.with(|b| b.set(None)); }

/// 控制中心里占整行的插件：写了 value 的是滑块，其余是一张可以点的卡片；返回占用高度
fn plug_card(g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>, q: &crate::plugin::Plugin, (name, ic, a): (&str, u32, &Act), r: R) -> f32 {
    let e = q.ctl.as_ref();
    if let Some(v) = e.and_then(|e| e.pct()) {
        g.fill(R { h: 62.0, ..r }, g.soft(14.0), g.card());
        g.text(name, R::new(r.x + 14.0, r.y + 6.0, r.w * 0.6, 18.0), 12.0, true, Al::L, g.fg());
        g.text(&e.unwrap().text, R::new(r.x + r.w * 0.5, r.y + 6.0, r.w * 0.5 - 14.0, 18.0), 11.5, false, Al::R, g.fg2());
        slider(g, hits, r.x + 12.0, r.y + 28.0, r.w - 24.0, v / 100.0, ic, Act::CtlSlide(q.id.clone()));
        return 70.0;
    }
    let r = R { h: 52.0, ..r };
    g.fill(r, g.soft(14.0), g.card());
    if r.has(p.mouse.0, p.mouse.1) { g.fill(r, g.soft(14.0), g.hover()); }
    let on = e.is_some_and(|e| e.on == Some(true));
    g.circle(r.x + 26.0, r.y + 26.0, 15.0, if on { g.accent } else { g.hover() });
    g.glyph(ic, R::new(r.x + 11.0, r.y + 11.0, 30.0, 30.0), 14.0, if on { rgba(0xFFFFFF, 1.0) } else { g.fg() });
    let (t, sub) = e.map_or((q.bar.text.as_str(), q.sub.as_str()), |e| (&e.text, &e.sub));
    g.text(name, R::new(r.x + 49.0, r.y + 8.0, r.w * 0.55, 18.0), 12.5, true, Al::L, g.fg());
    g.text(sub, R::new(r.x + 49.0, r.y + 26.0, r.w * 0.55, 16.0), 11.0, false, Al::L, g.fg2());
    g.text(t, R::new(r.x + r.w * 0.6, r.y, r.w * 0.4 - 14.0, r.h), 12.5, false, Al::R, g.fg());
    hits.push((r, a.clone()));
    60.0
}
/// macOS 15 控制中心内层卡片：柔和投影 + 洁净半透白/暗玻璃填充 + 1px 高光细描边
fn tile_act(id: &str) -> Act {
    let win = |k: &[VIRTUAL_KEY]| Act::Keys(std::iter::once(VK_LWIN).chain(k.iter().copied()).collect());
    match id {
        "shot" => l(":shot"), "record" => l(":record"), "cast" => l(":cast"), "clip" => win(&[VK_V]), "desk" => l(":desktop"), "emoji" => win(&[VK_OEM_PERIOD]),
        "night" => l("ms-settings:nightlight"), "power" => l("ms-settings:powersleep"), "calc" => l("calc.exe"), "task" => l("taskmgr.exe"), "term" => l(tasks::terminal()), "files" => l("explorer.exe"),
        "monitor" => Act::Monitor, "lock" => Act::Lock, "sleep" => Act::Sleep, "shut" => Act::Confirm(t!("ask.shutdown").into(), Box::new(Act::Shut("/s"))), _ => l("ms-settings:"),
    }
}

pub fn mac_card(g: &Gfx, r: R, rad: f32) {
    let rad = rad.min(r.h / 2.0).min(r.w / 2.0).max(1.0);
    let thin = matches!(match g.look.get() { 255 => g.style, k => k }, crate::config::LIQUID | crate::config::CLEAR);
    g.fill(R::new(r.x, r.y + 0.8, r.w, r.h), rad, rgba(0x000000, if g.dark { 0.20 } else { 0.055 }));
    let fill = if g.dark { rgba(0xFFFFFF, if thin { 0.14 } else { 0.11 }) } else { rgba(0xFFFFFF, if thin { 0.46 } else { 0.64 }) };
    let rim = if g.dark {
        rgba(0xFFFFFF, if thin { 0.24 } else { 0.17 })
    } else {
        rgba(0xFFFFFF, if thin { 0.62 } else { 0.78 })
    };
    g.fill(r, rad, fill);
    g.stroke(r.inset(0.5), (rad - 0.5).max(1.0), rim, 1.0);
}

/// macOS 15 粗胶囊内嵌图标滑块（24px 高全白填充 + 左侧内嵌太阳/喇叭 + 右端圆润微阴影滑钮）
pub fn mac_slider(g: &Gfx, hits: &mut Vec<(R, Act)>, x: f32, y: f32, w: f32, v: f32, kind: &str, vol: Option<(f32, bool)>, a: Act) {
    let h = 24.0;
    let rad = h / 2.0;
    let r = R::new(x, y, w, h);
    let track_fill = if g.dark { rgba(0xFFFFFF, 0.14) } else { rgba(0x000000, 0.085) };
    let track_rim = if g.dark { rgba(0xFFFFFF, 0.09) } else { rgba(0x000000, 0.07) };
    g.fill(r, rad, track_fill);
    g.stroke(r.inset(0.5), rad - 0.5, track_rim, 0.8);

    let v = v.clamp(0.0, 1.0);
    let fill_w = h + (w - h).max(0.0) * v;
    let filled = R::new(x, y, fill_w, h);
    g.fill(R::new(filled.x, filled.y + 0.6, filled.w, filled.h), rad, rgba(0x000000, 0.07));
    g.fill(filled, rad, rgba(0xFFFFFF, 0.96));
    g.stroke(filled.inset(0.4), rad - 0.4, rgba(0x000000, 0.06), 0.7);

    // 右端柔和圆形滑钮层次（模拟 macOS 胶囊滑块端头微投影）
    let cx = x + fill_w - rad;
    let cy = y + rad;
    g.circle(cx, cy + 0.5, rad - 0.8, rgba(0x000000, 0.10));
    g.circle(cx, cy, rad - 1.3, rgba(0xFFFFFF, 1.0));
    g.stroke(R::new(cx - (rad - 1.3), cy - (rad - 1.3), (rad - 1.3) * 2.0, (rad - 1.3) * 2.0), rad - 1.3, rgba(0x000000, 0.07), 0.65);

    // 图标直接嵌在胶囊左端白底内
    let ir = R::new(x + 5.5, y + 5.5, 13.0, 13.0);
    let ic = rgba(0x3A3A3C, 0.88);
    if kind == "sound" {
        crate::mac_icons::volume(g, ir, vol, ic);
    } else {
        crate::mac_icons::draw_ctl(g, kind, ir, ic);
    }
    hits.push((r, a));
}

pub fn slider(g: &Gfx, hits: &mut Vec<(R, Act)>, x: f32, y: f32, w: f32, v: f32, icon: u32, a: Act) {
    // 细轨道 + 胶囊滑块；icon 为 0 时不画左侧图标
    let lead = if icon == 0 { 0.0 } else { 28.0 };
    if icon != 0 { g.glyph(icon, R::new(x, y, 22.0, 26.0), 14.0, g.fg()); }
    let r = R::new(x + lead, y, w - lead, 26.0);
    let k = (r.w - 26.0) * v.clamp(0.0, 1.0);
    let t = R::new(r.x, y + 10.5, r.w, 5.0);
    g.fill(t, 2.5, g.track());
    // 在最左边时不露出一截
    if k > 0.5 { g.fill(R::new(t.x, t.y, k + 13.0, 5.0), 2.5, g.accent); }
    g.knob(R::new(r.x + k + 1.0, y + 5.0, 24.0, 16.0));
    hits.push((r, a));
}

#[derive(Clone, Debug)]
pub enum Act {
    None, Launch(String, String), Keys(Vec<VIRTUAL_KEY>), Activate(isize), CloseWin(isize), CloseAll(Vec<isize>), /** 结束任务：(名称, 进程) */ End(String, Vec<crate::end::Proc>), Min(isize), Zoom(isize), MinAll(Vec<isize>),
    Pin(String), Unpin(String), /** 分组里的一个应用 */ Kid(String), /** 解散分组，或把一个移出来 */ Ungroup(String), Cmd(isize, u32), Sub(isize, isize, i32), Confirm(String, Box<Act>), Lock, Sleep, Hibernate, Shut(&'static str), Settings, Quit,
    EmptyBin, Vol, Mute, Bright, Wifi, Bt, /** 无线局域网面板 */ Wlan(crate::wifi::Do), Dark, Output(String), Media(u8), NoteOpen(u32, String), NoteDel(u32), NoteDelMany(Vec<u32>), NoteGroup(String), NoteMute(String), NoteClear, NoteAsk, Month(i32),
    App(String), PinApp(String, String), AppsTab(u8), /** 切换「选择常驻图标」 */ TrayEdit, /** 托盘图标常驻 / 收起，键见 Config::tray_key */ TrayKeep(String, bool), /** 恢复自动 */ TrayAuto, /** 应用面板的分组 */ Group(crate::launcher::Do), AppsJump(f32), AppsFocus, AppsClear, AppsHide(String), AppsUnhide, KindMenu(String), SetKind(String, u8), Toggle(&'static str), Slide(&'static str), Tray(isize, u32),
    Tab(usize), Pick(&'static str, u8), Drop(&'static str, &'static [&'static str]), Accent(u32), Preset(usize), ClockFmt(&'static str), AppsKey(&'static str), HotkeyDrop(String), HotkeySet(String, String), PlugFieldDrop(String), Place(u8, usize), /** 按住顶栏模块拖动 */ ModGrip(u8),
    Plug(String), PlugRun(String), /** 插件菜单里交给脚本的动作 */ PlugAct(String, String), /** 复制文字 */ Copy(String), /** 点了控制中心里的插件 */ PlugCtl(String), /** 拖它的滑块 */ CtlSlide(String), PlugReload, PlugDir, /** 导出（真）/ 导入（假）全部设置，见 backup.rs */ Backup(bool), PickIcon(String), ClearIcon(String), Reload,
    /// 设置窗口：0 关闭 1 最小化 2 最大化；拖边调大小（1 左 2 右 4 上 8 下）；小节；搜索结果
    Win(u8), WinMove, WinSize(u8), Sec(usize), Jump(usize), FindClear, /** 在线更新：0 检查 1 下载 2 安装 */ Update(u8), /** 反馈问题，见 feedback.rs */ Bug(u8),
    /// 打开设置的某一页；控制中心模块开关、排序、恢复；应用面板样式；倒计时等灵动岛操作
    Goto(usize), Ctl(u8), CtlMove(u8, i32), CtlReset, Monitor, BackControl, About, AboutCopy(String), Spotlight, EditMenus, /** 方案：(第几个, 是否保存) */ Slot(u8, bool), AppsView(u8), AppsViews, AppsSort(u8), AppsSortMenu, Layout(usize), IconDir, IconReset, Isle(crate::island::Do),
    /** 面板里的动作 */ Ui(String), /** 开关、分段：(动作, 新的值) */ UiSet(String, String), /** 紧凑下拉选项菜单：(动作, 选项, 当前值) */ UiDrop(String, Vec<String>, String), /** 滑块 */ UiSlide(String), /** 画布：(动作, 位置, 倍数) */ UiAt(String, R, f32), /** 点了插件的提醒 */ PlugOpen(String), /** 插件前移 / 后移 */ PlugShift(String, i32), /** 按住拖动，给插件排序 */ PlugGrip(String), /** 允许 / 不许上灵动岛 */ IsleAllow(String), /** 这个应用的播放 / 进度不上灵动岛，再点一次恢复：(是进度, 应用, 显示名) */ IsleHush(bool, String, String), /** 岛上的活动前移 / 后移 */ IsleShift(String, i32), PlugPage(String), PlugSet(String, String), PlugSlide(String), PlugFocus(String), PlugReset, StoreGet(String), StoreList, /** 商店里选分类 */ StoreTab(String), /** 插件页只看哪一类 */ PlugKind(String), StoreClear, PlugDrop(String),
    /** 某块屏上的顶栏（假）/ Dock（真） */ Screen(String, bool), /** 托盘、灵动岛、通知放在哪块屏 */ Home(String),
}

#[derive(Clone, Debug)]
pub struct Mi { text: String, hint: String, act: Act, check: bool, on: bool, kind: u8 }
pub fn mi(t: &str, a: Act) -> Mi { Mi { text: t.into(), hint: String::new(), act: a, check: false, on: true, kind: 0 } }
pub fn sep() -> Mi { Mi { kind: 1, ..mi("", Act::None) } }
fn head(t: &str) -> Mi { Mi { kind: 2, on: false, ..mi(t, Act::None) } }
impl Mi {
    pub fn hint(mut self, h: &str) -> Mi { self.hint = h.into(); self }
    pub fn check(mut self, c: bool) -> Mi { self.check = c; self }
}

#[derive(Clone, Debug)]
pub enum Kind { Menu(Vec<Mi>), Control, Tray, Clock, Notes, Apps, Settings, Preview(String), Toast(Note), Monitor, About, Wifi, /** 插件自己的面板 */ Panel(String), /** 从 Dock 上展开的分组、文件夹 */ Fan(crate::fan::Fan) }
impl Kind {
    /// 不用打字的面板不抢焦点，见 quiet.rs
    pub fn quiet(&self) -> bool { matches!(self, Kind::Control | Kind::Clock | Kind::Notes | Kind::Monitor | Kind::About) }
    pub fn id(&self) -> u32 {
        match self { Kind::Menu(_) => 1, Kind::Control => 2, Kind::Tray => 3, Kind::Clock => 4, Kind::Apps => 5, Kind::Settings => 6, Kind::Preview(_) => 7, Kind::Toast(_) => 8, Kind::Panel(s) => 100 + s.bytes().fold(7u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32)) % 1_000_000, Kind::Notes => 9, Kind::Monitor => 10, Kind::Wifi => 11, Kind::Fan(_) => 12, Kind::About => 13 }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum At { Below(f32), BelowRight(f32), /** 以 x 为中心，贴着顶栏 */ Mid(f32), /** 左右两侧的 Dock 旁边：(纵向中心, 离边距离, 右侧) */ Beside(f32, f32, bool), Above(f32, f32), Center, /** 屏幕中上方（Spotlight 式悬浮） */ Spot, /** 通知位置：0 右上 1 中上 2 左上 3 右下 */ Corner(u8), /** 左上角 */ Free(f32, f32), /** 鼠标处，放不下时翻到另一侧 */ Point(f32, f32), /** 级联在父菜单某一行旁边：(父底板左, 父底板右, 该行顶) */ Side(f32, f32, f32) }

/// 子菜单展开后，鼠标在别的行上停留多久（毫秒）才收起或切换
const MENU_STAY: u32 = 320;

/// 计算级联二级菜单在屏幕逻辑坐标中的左上角（含阴影边距 M）：优先展开在右侧，空间不足自动翻到左侧，底边不越屏
pub fn cascade_pos(pl: f32, pr: f32, py: f32, w: f32, h: f32, sw: f32, sh: f32) -> (f32, f32) {
    let gap = 4.0;
    let rx = if pr + gap + w <= sw - 6.0 {
        pr + gap - M
    } else if pl - gap - w >= 6.0 {
        pl - gap - w - M
    } else {
        (sw - w - 6.0 - M).max(6.0 - M)
    };
    let ry = (py - 5.0).min((sh - h - 6.0).max(6.0)) - M;
    (rx, ry)
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum MenuAct { Keep, Done, Refocus, Close }

/// 溢出面板里右键托盘图标后，跟踪应用菜单的生命周期
#[derive(Clone, Copy, Debug)]
pub struct TrayMenu { pub pid: u32, pub at: Instant, pub seen: bool }

/// 根据当前前台窗口与系统菜单状态决定托盘溢出面板该保持、还焦点还是收起
pub fn tray_menu_step(seen: bool, elapsed_ms: u128, in_menu: bool, fg_is_pop: bool, fg_same_pid: bool, fg_visible: bool, fg_popup_menu: bool) -> (bool, MenuAct) {
    if in_menu || (fg_same_pid && fg_popup_menu) {
        return (true, MenuAct::Keep);
    }
    if fg_is_pop {
        return if seen || elapsed_ms >= 500 { (seen, MenuAct::Done) } else { (false, MenuAct::Keep) };
    }
    if fg_same_pid {
        if fg_visible { return (seen, MenuAct::Close); }
        return if !seen && elapsed_ms < 500 { (false, MenuAct::Keep) } else { (seen, MenuAct::Refocus) };
    }
    (seen, MenuAct::Close)
}

const PREV_OUT: f32 = 5.0;
const PREV_GAP: f32 = 4.0;
const PREV_PAD: f32 = 4.0;
const PREV_HEAD: f32 = 24.0;
const PREV_TH: f32 = 124.0;
const PREV_TW_MIN: f32 = 132.0;
const PREV_TW_MAX: f32 = 224.0;
const PREV_TH_MIN: f32 = 96.0;

/// 按窗口宽高比计算单张预览卡缩略图区域尺寸，消除固定宽卡导致的左右/上下大白边
pub fn preview_slot(aspect: Option<f32>) -> (f32, f32) {
    match aspect.filter(|a| a.is_finite() && *a > 0.1 && *a < 10.0) {
        Some(a) => {
            let w = (PREV_TH * a).clamp(PREV_TW_MIN, PREV_TW_MAX);
            let h = if PREV_TH * a > PREV_TW_MAX { (PREV_TW_MAX / a).clamp(PREV_TH_MIN, PREV_TH) } else { PREV_TH };
            (w.round(), h.round())
        }
        None => (184.0, 112.0),
    }
}

/// DWM 缩略图源尺寸是否有效；最小化窗口有时只剩极小标题栏占位，此时退回「已最小化」提示
pub fn valid_thumb_size(cx: i32, cy: i32, iconic: bool) -> bool {
    cx > 0 && cy > 0 && (!iconic || cx > 200 || cy > 48)
}

/// 设置窗口只认在当前页按下的左键，切页或失焦后松手不算点击。
fn accept_up(kind: &Kind, b: u8, pressed: &mut bool, dragging: bool) -> bool {
    if !matches!(kind, Kind::Settings) { return true; }
    if b != 0 { return !dragging; }
    std::mem::take(pressed)
}

/// 点通知切到应用后短暂忽略该程序的任务栏/托盘闪烁（毫秒），避免激活过渡期误弹「有新消息」
const NOTE_OPEN_GRACE_MS: u128 = 3000;
/// 同一应用刚发过真实系统通知后的闪烁去重窗口（100ns FILETIME 单位：15 秒）
const SYS_NOTE_DEDUP_FT: i64 = 15 * 10_000_000;
/// 闪烁代记合并等待时长（毫秒）：给同毫秒到达的系统通知或应用自绘弹窗留出落定时间，消除双弹窗与竞态误弹
const ALERT_DEFER_MS: u128 = 220;

fn is_pwa_aumid(aumid: &str) -> bool { aumid.contains("_crx_") || aumid.contains("-pwa") }

fn recently_opened(log: &[(String, Instant)], exe: &str, now: Instant) -> bool {
    !exe.is_empty() && log.iter().any(|(e, t)| e.eq_ignore_ascii_case(exe) && now.saturating_duration_since(*t).as_millis() < NOTE_OPEN_GRACE_MS)
}

fn is_recent_system_note(n: &Note, now_ft: i64) -> bool {
    n.is_system() && n.time > 0 && now_ft.saturating_sub(n.time) <= SYS_NOTE_DEDUP_FT
}

/// 同应用开着多个窗口时，用窗口标题中除去应用名后的有效片段与通知标题/正文做通用子串匹配（返回最长匹配字符数）
fn title_match_score(win_title: &str, app: &str, note_title: &str, note_body: &str) -> usize {
    let hay = format!("{}\n{}", note_title.to_lowercase(), note_body.to_lowercase());
    if hay.trim().is_empty() { return 0; }
    let app_low = app.trim().to_lowercase();
    let wt_low = win_title.to_lowercase();
    let mut best = 0usize;
    for seg in win_title.split(" - ").flat_map(|s| s.split(" — ")).flat_map(|s| s.split(" | ")) {
        let s = seg.trim().to_lowercase();
        let chars = s.chars().count();
        if chars < 2 || (!app_low.is_empty() && s == app_low) { continue; }
        if hay.contains(&s) { best = best.max(chars); }
    }
    let nt = note_title.trim().to_lowercase();
    if nt.chars().count() >= 2 && (app_low.is_empty() || nt != app_low) && wt_low.contains(&nt) {
        best = best.max(nt.chars().count());
    }
    best
}

/// 为通知选出最合适的已运行窗口：先按精确 AUMID 匹配（UWP/MSIX/PWA/Chrome），
/// 再按桌面程序 exe 匹配；同应用多窗口时优先正在闪烁的，其次标题与通知内容最贴合的，最后按最近使用（MRU）
fn pick_note_window(wins: &[tasks::Win], flash: &std::collections::HashSet<isize>, mru: &[isize], aumid: &str, exe: Option<&str>, note_hint: Option<(&str, &str, &str)>) -> Option<isize> {
    let mut cand: Vec<isize> = if !aumid.is_empty() && !aumid.contains(":\\") {
        wins.iter().filter(|w| !w.aumid.is_empty() && w.aumid.eq_ignore_ascii_case(aumid)).map(|w| w.hwnd).collect()
    } else {
        vec![]
    };
    if cand.is_empty() && !is_pwa_aumid(aumid) {
        if let Some(exe) = exe.filter(|e| !e.is_empty()) {
            if !aumid.is_empty() && !aumid.contains(":\\") {
                cand = wins.iter().filter(|w| w.exe.eq_ignore_ascii_case(exe) && (w.aumid.is_empty() || w.aumid.eq_ignore_ascii_case(aumid))).map(|w| w.hwnd).collect();
            } else {
                cand = wins.iter().filter(|w| w.exe.eq_ignore_ascii_case(exe) && !is_pwa_aumid(&w.aumid)).map(|w| w.hwnd).collect();
            }
            if cand.is_empty() {
                cand = wins.iter().filter(|w| w.exe.eq_ignore_ascii_case(exe)).map(|w| w.hwnd).collect();
            }
        }
    }
    if cand.is_empty() { return None; }
    let flashing: Vec<isize> = cand.iter().copied().filter(|h| flash.contains(h)).collect();
    let pool = if !flashing.is_empty() { flashing } else { cand };
    let pool = if pool.len() > 1 {
        if let Some((app, title, body)) = note_hint {
            let scored: Vec<(isize, usize)> = pool.iter().map(|&h| {
                let sc = wins.iter().find(|w| w.hwnd == h).map_or(0, |w| title_match_score(&w.title, app, title, body));
                (h, sc)
            }).collect();
            let top = scored.iter().map(|x| x.1).max().unwrap_or(0);
            if top > 0 { scored.into_iter().filter(|x| x.1 == top).map(|x| x.0).collect() } else { pool }
        } else { pool }
    } else { pool };
    mru.iter().find(|h| pool.contains(h)).copied().or_else(|| pool.first().copied())
}

pub struct Popup {
    pub kind: Kind,
    pub surf: Surface,
    pub at: At,
    pub hits: Vec<(R, Act)>,
    pub mouse: (f32, f32),
    pub scroll: f32,
    pub tab: usize,
    pub max: f32,
    pub query: String,
    pub month: i32,
    pub prefs_pressed: bool,
    pub drag: Option<(R, Act)>,
    /// 插件的滑块：现在拖到哪；上次告诉插件的时间和值
    pub slid: Option<f32>, pub sent: Option<(std::time::Instant, String)>,
    /// 设置列表里正在拖动排序，或松手后还没停稳
    pub carry: Option<crate::glide::Carry>,
    /// 应用面板分组拖拽状态
    pub apps_drag: Option<crate::launcher::AppsDrag>,
    /// Esc 取消拖拽后，吞掉对应的一次左键抬起，避免误触发点击
    pub apps_drag_cancel: bool,
    /// 正拖着应用面板的滚动条：抓在滑块的哪里
    pub grip: Option<f32>,
    /// Win11 文件夹分组模式下当前展开的分组浮层及其滚动偏移与上限
    pub folder: Option<String>,
    pub folder_scroll: f32,
    pub folder_max: f32,
    /// 应用面板悬停提示气泡状态
    pub tip_key: String,
    pub tip_ready: bool,
    /// 应用面板输入框全选状态（重命名预填 / Ctrl+A）
    pub sel_all: bool,
    /// 菜单级联展开的二级子菜单及其在父菜单中对应的行矩形
    pub child: Option<Box<Popup>>,
    pub child_at: Option<R>,
    /// 正按原大小看着的窗口；鼠标停着、还没到时间的
    glance: Option<crate::glance::Glance>,
    glancing: isize,
    /// 按住了展开的分组里的一个：(哪个, 从哪里)，拖开就拖回 Dock 上
    pub pull: Option<crate::fan::Pull>,
    thumbs: Vec<crate::fade::Thumb>,
    pub fade: crate::fade::Fade,
    pub sel: usize,
    /// 以下只有设置窗口使用：插件子页面、正在输入的键、最小化、最大化、拖动起点、最大化前的位置
    pub page: Option<String>,
    /// Wi-Fi 面板：密码显示出来
    pub pick: usize,
    /// 商店、插件页选中的分类，见 Shop::fits
    pub shop: String,
    pub plug: String,
    pub focus: Option<String>,
    /// 插件文本框的草稿。别的插件保存时不能一起写出去。
    pub draft: Option<String>,
    pub min: bool,
    pub zoom: bool,
    pub grab: (i32, i32),
    pub back: At,
    /// 第几小节；搜索词、找到的、是否正在看搜索结果；开始调大小时的位置和大小
    pub sec: usize,
    pub find: String,
    pub found: Vec<crate::settings::Found>,
    pub finding: bool,
    pub base: R,
    /// 从设置窗口里打开的：关闭时焦点还给它（App::fg 只记别的应用的窗口）
    from: isize,
    /// 用方向键选行时鼠标在哪；重画后系统会补发移动消息，位置没变的不算
    skip_move: Option<(i32, i32)>,
}
impl Drop for Popup {
    fn drop(&mut self) { if matches!(self.kind, Kind::Wifi) { crate::wifi::stop(); }
        if !self.min { crate::fade::bury(&mut self.surf, &self.thumbs, std::mem::replace(&mut self.fade, crate::fade::Fade::new())); }
    }
}
impl Popup {
    pub fn prefs_busy(&self) -> bool { self.draft.is_some() || self.focus.is_some() || self.drag.is_some() || self.prefs_pressed }
    pub fn editing_set(&self, id: &str, key: &str) -> bool {
        self.page.as_deref() == Some(id) && (self.draft.is_some() && self.focus.as_deref() == Some(key)
            || matches!(&self.drag, Some((_, Act::PlugSlide(k))) if k == key))
    }
    pub fn new(kind: Kind, surf: Surface, at: At) -> Popup {
        Popup { kind, surf, at, hits: vec![], mouse: (-1.0, -1.0), scroll: 0.0, tab: 0, max: 0.0, glance: None, glancing: 0, pull: None, query: String::new(), month: 0, prefs_pressed: false, drag: None, slid: None, sent: None, carry: None, apps_drag: None, apps_drag_cancel: false, grip: None, folder: None, folder_scroll: 0.0, folder_max: 0.0, tip_key: String::new(), tip_ready: false, sel_all: false, child: None, child_at: None, thumbs: vec![], fade: crate::fade::Fade::new(), sel: 0, page: None, pick: 0, shop: String::new(), plug: String::new(), focus: None, draft: None, min: false, zoom: false, grab: (0, 0), back: at, sec: 0, find: String::new(), found: vec![], finding: false, base: R::new(0.0, 0.0, 0.0, 0.0), from: 0, skip_move: None }
    }
    /// 打开、关闭动画还没走完（含级联子菜单）
    pub fn fading(&self) -> bool { self.fade.moving() || self.child.as_deref().is_some_and(|c| c.fading()) }
    pub fn fade_step(&mut self) {
        if let Some(c) = &mut self.child { c.fade_step(); }
        if !self.fade.moving() { return; }
        self.fade.step();
        let (a, dx, dy) = self.fade.pose(self.surf.scale);
        self.surf.pose(a, dx, dy);
        for t in &self.thumbs { t.fade(a); }
        if self.fade.gone() { self.surf.show(false); }
    }
    /// 设置窗口最小化：淡出后才真的藏起来
    pub fn minimize(&mut self) {
        self.min = true;
        if crate::fade::on() { self.fade.leave(); } else { self.surf.show(false); }
    }
    /// 检查窗口句柄是否属于当前菜单或其任意深度的级联子菜单
    pub fn has_hwnd(&self, h: isize) -> bool {
        self.surf.hwnd.0 as isize == h || self.child.as_deref().is_some_and(|c| c.has_hwnd(h))
    }
    /// 检查窗口句柄是否属于当前菜单的任意深度后代级联子菜单
    pub fn has_child_hwnd(&self, h: isize) -> bool {
        self.child.as_deref().is_some_and(|c| c.has_hwnd(h))
    }
    /// 返回整条级联链最深一层子菜单的句柄
    pub fn deepest_hwnd(&self) -> isize {
        let mut cur = self;
        while let Some(c) = cur.child.as_deref() { cur = c; }
        cur.surf.hwnd.0 as isize
    }
    /// 返回最深一层子菜单的直接父菜单句柄（无子菜单时返回 None）
    pub fn deepest_parent_hwnd(&self) -> Option<isize> {
        let mut cur = self;
        let mut parent = None;
        while let Some(c) = cur.child.as_deref() {
            parent = Some(cur.surf.hwnd.0 as isize);
            cur = c;
        }
        parent
    }
    /// 从根菜单沿 child 链剥离到指定后代句柄，返回 (祖先栈, 目标菜单)；未命中时原样保留 root
    pub fn take_descendant(root: &mut Option<Popup>, h: isize) -> Option<(Vec<Popup>, Popup)> {
        let mut cur = root.take()?;
        let mut stack: Vec<Popup> = Vec::new();
        loop {
            let Some(child) = cur.child.take() else {
                while let Some(mut p) = stack.pop() { p.child = Some(Box::new(cur)); cur = p; }
                *root = Some(cur);
                return None;
            };
            stack.push(cur);
            if child.surf.hwnd.0 as isize == h { return Some((stack, *child)); }
            cur = *child;
        }
    }
    /// 把目标菜单装回祖先链，恢复完整级联菜单树
    pub fn restore_chain(mut stack: Vec<Popup>, mut leaf: Popup) -> Popup {
        while let Some(mut p) = stack.pop() {
            p.child = Some(Box::new(leaf));
            leaf = p;
        }
        leaf
    }
    #[cfg(feature = "shot")]
    pub fn apps_at(&self, k: usize) -> (f32, f32) { self.hits.iter().filter(|h| matches!(h.1, Act::App(_))).nth(k).map(|h| (h.0.x + h.0.w / 2.0, h.0.y + h.0.h / 2.0)).unwrap_or((-1.0, -1.0)) }
    #[cfg(feature = "shot")]
    pub fn find(&self, f: &dyn Fn(&Act) -> bool) -> Option<R> { self.hits.iter().find(|h| f(&h.1)).map(|h| h.0) }
    pub fn under_cursor(&self) -> bool {
        let mut p = POINT::default();
        unsafe { let _ = GetCursorPos(&mut p); }
        let s = &self.surf;
        // 向下多留一点，允许从预览移回 Dock
        p.x >= s.x && p.x < s.x + s.w && p.y >= s.y && p.y < s.y + s.h + 12
    }
    fn hit(&self) -> Option<usize> { self.hits.iter().rposition(|h| h.0.has(self.mouse.0, self.mouse.1)) }
    pub fn unfind(&mut self) { self.find.clear(); self.found.clear(); self.finding = false; self.sel = 0; }
    pub fn hit_act(&self) -> Option<Act> { self.hit().map(|i| self.hits[i].1.clone()) }
}

pub fn edit_menu() -> Vec<Mi> {
    let c = |t: &str, k: VIRTUAL_KEY, h: &str| mi(t, Act::Keys(vec![VK_CONTROL, k])).hint(h);
    vec![
        c(t!("menu.undo"), VK_Z, "Ctrl+Z"), c(t!("menu.redo"), VK_Y, "Ctrl+Y"), sep(), c(t!("menu.cut"), VK_X, "Ctrl+X"), c(t!("menu.copy"), VK_C, "Ctrl+C"), c(t!("menu.paste"), VK_V, "Ctrl+V"),
        c(t!("menu.select_all"), VK_A, "Ctrl+A"), sep(), c(t!("menu.find"), VK_F, "Ctrl+F"), mi(t!("menu.clipboard"), Act::Keys(vec![VK_LWIN, VK_V])).hint("Win+V"),
        mi(t!("menu.emoji"), Act::Keys(vec![VK_LWIN, VK_OEM_PERIOD])).hint("Win+."),
    ]
}

fn l(t: &str) -> Act { Act::Launch(t.into(), String::new()) }
fn wifi_label(name: &str, fits: impl Fn(&str) -> bool) -> String {
    let mut s = name.to_owned();
    if fits(&s) { return s; }
    while s.pop().is_some() {
        s.push('…');
        if fits(&s) { return s; }
        s.pop();
    }
    String::new()
}

/// 电脑能休眠时，在「睡眠」后面加上「休眠」
fn with_hibernate(mut v: Vec<Mi>, can: bool) -> Vec<Mi> {
    if let Some(i) = v.iter().position(|m| matches!(m.act, Act::Sleep)).filter(|_| can) { v.insert(i + 1, mi(t!("menu.hibernate"), Act::Hibernate)); }
    v
}

fn shorten(s: &str, n: usize) -> String { if s.chars().count() > n { s.chars().take(n - 1).chain(['…']).collect() } else { s.into() } }

impl App {
    pub fn system_menu(&self) -> Vec<Mi> {
        with_hibernate(vec![
            mi(t!("menu.about"), Act::About), sep(), mi(t!("menu.system"), l("ms-settings:")), mi(t!("menu.store"), l("ms-windows-store:")), mi(t!("menu.settings"), Act::Settings), sep(),
            mi(t!("monitor.taskmgr"), l("taskmgr.exe")).hint("Ctrl+Shift+Esc"), mi(t!("menu.run"), Act::Keys(vec![VK_LWIN, VK_R])).hint("Win+R"), mi(t!("menu.terminal"), l(tasks::terminal())), sep(),
            mi(t!("menu.sleep"), Act::Sleep), mi(t!("menu.restart"), Act::Confirm(t!("ask.restart").into(), Box::new(Act::Shut("/r")))), mi(t!("menu.shutdown"), Act::Confirm(t!("ask.shutdown").into(), Box::new(Act::Shut("/s")))), sep(),
            mi(t!("menu.lock"), Act::Lock).hint("Win+L"), mi(t!("menu.signout"), Act::Confirm(t!("ask.signout").into(), Box::new(Act::Shut("/l")))), sep(),
            mi(t!("menu.quit"), Act::Quit),
        ], sys::can_hibernate())
    }
    pub fn user_menu(&self) -> Vec<Mi> {
        with_hibernate(vec![
            head(&crate::user::get().0), mi(t!("menu.account"), l("ms-settings:yourinfo")), mi(t!("menu.signin"), l("ms-settings:signinoptions")), sep(),
            mi(t!("menu.lock"), Act::Lock).hint("Win+L"), mi(t!("menu.sleep"), Act::Sleep), mi(t!("menu.signout"), Act::Confirm(t!("ask.signout").into(), Box::new(Act::Shut("/l")))), sep(),
            mi(t!("menu.restart"), Act::Confirm(t!("ask.restart").into(), Box::new(Act::Shut("/r")))), mi(t!("menu.shutdown"), Act::Confirm(t!("ask.shutdown").into(), Box::new(Act::Shut("/s")))),
        ], sys::can_hibernate())
    }
    pub fn app_menu(&self) -> Vec<Mi> {
        let Some(w) = self.active() else { return vec![mi(t!("menu.explorer"), l("explorer.exe")), mi(t!("menu.display"), l("ms-settings:display")), mi(t!("menu.personalize"), l("ms-settings:personalization"))] };
        let mine: Vec<isize> = self.wins.iter().filter(|x| x.key == w.key).map(|x| x.hwnd).collect();
        let others: Vec<isize> = self.wins.iter().filter(|x| x.key != w.key).map(|x| x.hwnd).collect();
        let n = self.name_of(w);
        let mut v = vec![mi(t!("menu.window.new"), l(&self.launch_target(w)))];
        if !w.exe.is_empty() && !w.aumid.contains('!') { v.push(mi(t!("menu.reveal"), Act::Launch("explorer.exe".into(), format!("/select,\"{}\"", w.exe)))); }
        v.extend([sep(), mi(&t!("menu.hide.app", shorten(&n, 20)), Act::MinAll(mine.clone())), mi(t!("menu.hide.others"), Act::MinAll(others)), sep(), mi(&t!("menu.quit.app", shorten(&n, 20)), Act::CloseAll(mine)).hint("Alt+F4")]);
        v
    }
    fn launch_target(&self, w: &tasks::Win) -> String { flat(&self.dock.items).find(|i| i.key == w.key).map(|i| i.target.clone()).unwrap_or(w.exe.clone()) }

    pub fn window_menu(&self) -> Vec<Mi> {
        let f = self.front();
        let mut v = vec![
            mi(t!("menu.minimize"), Act::Min(f)), mi(t!("menu.zoom"), Act::Zoom(f)), sep(), mi(t!("menu.left"), Act::Keys(vec![VK_LWIN, VK_LEFT])).hint("Win+←"), mi(t!("menu.right"), Act::Keys(vec![VK_LWIN, VK_RIGHT])).hint("Win+→"),
            sep(), mi(t!("menu.taskview"), Act::Keys(vec![VK_LWIN, VK_TAB])).hint("Win+Tab"), mi(t!("menu.desktop"), l(":desktop")).hint("Win+D"),
            mi(t!("menu.desk.new"), Act::Keys(vec![VK_LWIN, VK_CONTROL, VK_D])),
        ];
        // 贴靠布局是 Windows 11 才有的
        if !crate::sys::win10() { v.insert(5, mi(t!("menu.snap"), Act::Keys(vec![VK_LWIN, VK_Z])).hint("Win+Z")); }
        if let Some(w) = self.active() {
            v.push(sep());
            for x in self.wins.iter().filter(|x| x.key == w.key).take(12) { v.push(mi(&shorten(&x.title, 36), Act::Activate(x.hwnd)).check(x.hwnd == f)); }
        }
        v
    }

    pub fn file_menu(&self) -> Vec<Mi> {
        let c = |t: &str, k: VIRTUAL_KEY, h: &str| mi(t, Act::Keys(vec![VK_CONTROL, k])).hint(h);
        let Some(w) = self.active() else {
            return vec![
                mi(t!("menu.explorer"), l("explorer.exe")).hint("Win+E"),
                mi(t!("menu.downloads"), Act::Launch("explorer.exe".into(), "shell:Downloads".into())),
                mi(t!("menu.documents"), Act::Launch("explorer.exe".into(), "shell:Personal".into())),
                sep(),
                mi(t!("menu.terminal"), l(tasks::terminal())),
                mi(t!("menu.run"), Act::Keys(vec![VK_LWIN, VK_R])).hint("Win+R"),
            ];
        };
        let mut v = vec![
            c(t!("menu.window.new"), VK_N, "Ctrl+N"),
            c(t!("menu.tab.new"), VK_T, "Ctrl+T"),
            c(t!("menu.open_file"), VK_O, "Ctrl+O"),
            sep(),
            c(t!("menu.save"), VK_S, "Ctrl+S"),
            c(t!("menu.print"), VK_P, "Ctrl+P"),
            sep(),
            c(t!("menu.tab.close"), VK_W, "Ctrl+W"),
            mi(t!("menu.window.close"), Act::CloseWin(w.hwnd)).hint("Alt+F4"),
        ];
        if !w.exe.is_empty() && !w.aumid.contains('!') {
            v.push(sep());
            v.push(mi(t!("menu.reveal"), Act::Launch("explorer.exe".into(), format!("/select,\"{}\"", w.exe))));
        }
        v
    }

    pub fn view_menu(&self) -> Vec<Mi> {
        let c = |t: &str, k: VIRTUAL_KEY, h: &str| mi(t, Act::Keys(vec![VK_CONTROL, k])).hint(h);
        vec![
            c(t!("menu.zoom_in"), VK_OEM_PLUS, "Ctrl++"),
            c(t!("menu.zoom_out"), VK_OEM_MINUS, "Ctrl+-"),
            c(t!("menu.zoom_reset"), VK_0, "Ctrl+0"),
            sep(),
            mi(t!("menu.reload"), Act::Keys(vec![VK_F5])).hint("F5"),
            mi(t!("menu.fullscreen"), Act::Keys(vec![VK_F11])).hint("F11"),
            sep(),
            mi(t!("menu.dark"), Act::Dark).check(self.g.dark),
            mi(t!("menu.dock.hide"), Act::Toggle("autohide")).check(self.cfg.autohide),
            mi(t!("menu.bar.hide"), Act::Toggle("bar_autohide")).check(self.cfg.bar_autohide),
        ]
    }

    pub fn help_menu(&self) -> Vec<Mi> {
        vec![
            mi(t!("menu.spotlight"), Act::Spotlight),
            sep(),
            mi(t!("menu.monitor"), Act::Monitor),
            mi(t!("monitor.taskmgr"), l("taskmgr.exe")).hint("Ctrl+Shift+Esc"),
            mi(t!("menu.system"), l("ms-settings:")),
            sep(),
            mi(t!("menu.menus_ini"), Act::EditMenus),
            mi(t!("menu.settings"), Act::Settings),
            mi(t!("menu.about"), Act::About),
        ]
    }

    pub fn dock_menu(&self, i: usize) -> Vec<Mi> { self.item_menu(&self.dock.items[i]) }
    pub fn item_menu(&self, it: &crate::dock::Item) -> Vec<Mi> {
        match it.k {
            K::Group => {
                let mut v = vec![head(&shorten(&it.name, 40))];
                v.extend(it.kids.iter().map(|k| mi(&shorten(&k.name, 38), Act::Kid(k.key.clone())).check(k.wins.contains(&self.fg))));
                v.extend([sep(), mi(t!("menu.ungroup"), Act::Ungroup(it.key.clone())), mi(t!("menu.unpin"), Act::Unpin(it.key.clone()))]);
                if !it.wins.is_empty() { v.extend([sep(), mi(t!("menu.hide"), Act::MinAll(it.wins.clone())), mi(t!("menu.exit"), Act::CloseAll(it.wins.clone()))]); }
                v
            }
            K::Bin => vec![mi(t!("menu.open"), l("shell:RecycleBinFolder")), sep(), Mi { on: self.dock.bin_full, ..mi(t!("menu.bin.empty"), Act::EmptyBin) }],
            K::Apps | K::Sep | K::Prefs => self.dock_self_menu(),
            K::Plug => self.plugins.list.iter().position(|p| p.id == it.target).map(|i| self.plugin_menu(i)).unwrap_or_default(),
            K::App => {
                let mut v = vec![];
                for h in it.wins.iter().take(10) {
                    if let Some(w) = self.wins.iter().find(|w| w.hwnd == *h) { v.push(mi(&shorten(&w.title, 38), Act::Activate(*h)).check(*h == self.fg)); }
                }
                if !v.is_empty() { v.push(sep()); }
                let (exe, id) = if it.exe.is_empty() && it.target.to_lowercase().ends_with(".lnk") { tasks::resolve_link(&it.target).unwrap_or_default() }
                    else if it.exe.is_empty() && !it.target.starts_with("shell:") { (it.target.clone(), String::new()) }
                    else { (it.exe.clone(), if it.aumid.is_empty() { it.target.strip_prefix("shell:AppsFolder\\").unwrap_or("").into() } else { it.aumid.clone() }) };
                let (rec, tk) = jump::lists(&exe, &id);
                let trays = if !exe.is_empty() { crate::tray::find_all_for_app(&exe) } else { vec![] };
                if it.wins.is_empty() && !trays.is_empty() {
                    if trays.len() == 1 {
                        v.push(mi("显示主窗口", Act::Tray(trays[0].0, trays[0].1)));
                    } else {
                        for (hw, uid, lbl) in &trays {
                            v.push(mi(&shorten(&format!("显示 {lbl}"), 38), Act::Tray(*hw, *uid)));
                        }
                    }
                    v.push(sep());
                }
                let mut push = |t: &str, js: Vec<Jump>| if !js.is_empty() {
                    v.push(head(t));
                    v.extend(js.into_iter().map(|j| mi(&shorten(&j.title, 38), Act::Launch(j.target, j.args))));
                    v.push(sep());
                };
                push(t!("menu.recent"), rec);
                push(t!("menu.tasks"), tk);
                if it.can_open() {
                    // 若已有托盘实例（如关闭主窗口后的微信/飞书），上面已列出唤醒项，这里提供「新建窗口」以支持多开
                    v.push(mi(if it.wins.is_empty() && trays.is_empty() { t!("menu.open") } else { t!("menu.window.new") }, Act::Launch(it.target.clone(), it.args.clone())));
                    v.push(if it.pinned { mi(t!("menu.unpin"), Act::Unpin(it.key.clone())) } else { mi(t!("menu.pin"), Act::Pin(it.key.clone())) });
                }
                if !it.group.is_empty() { v.push(mi(t!("menu.eject"), Act::Ungroup(it.key.clone()))); }
                v.push(mi(t!("menu.icon"), Act::PickIcon(it.key.clone())));
                if self.icon_own(it) { v.push(mi(t!("menu.icon.reset"), Act::ClearIcon(it.key.clone()))); }
                if !exe.is_empty() && !id.contains('!') { v.push(mi(t!("menu.reveal"), Act::Launch("explorer.exe".into(), format!("/select,\"{exe}\"")))); }
                if !it.wins.is_empty() { v.extend([sep(), mi(t!("menu.hide"), Act::MinAll(it.wins.clone())), mi(t!("menu.exit"), Act::CloseAll(it.wins.clone()))]); }
                let who = crate::end::targets(&it.wins);
                if !who.is_empty() { v.push(mi(t!("menu.end"), Act::Confirm(t!("menu.end.ask", shorten(&it.name, 20)), Box::new(Act::End(it.name.clone(), who))))); }
                v
            }
        }
    }

    /// Dock 自身（空白处、应用程序按钮）的右键菜单
    pub fn dock_self_menu(&self) -> Vec<Mi> { dock_menu_items(&self.cfg, &self.id, !self.rest.is_empty()) }
    /// 顶栏空白处的右键菜单：自动隐藏优先作用于顶栏，并与 Dock 开关明确区分
    pub fn bar_self_menu(&self) -> Vec<Mi> { bar_menu_items(&self.cfg, &self.id, !self.rest.is_empty()) }
    pub fn plugin_menu(&self, i: usize) -> Vec<Mi> {
        let Some(p) = self.plugins.list.get(i) else { return vec![] };
        let mut v = vec![head(&p.name)];
        if !p.err.is_empty() { v.push(Mi { kind: 3, on: false, ..mi(&shorten(&p.err, 60), Act::None) }); }
        for l in p.menu() {
            let t = shorten(&l.text, 60);
            let media = [":prev", ":playpause", ":next"].iter().position(|m| *m == l.open);
            v.push(if l.sep { sep() } else if let Some(c) = media { mi(&t, Act::Media(c as u8)) } else if !l.open.is_empty() { mi(&t, Act::Launch(l.open, l.args)) } else if !l.act.is_empty() { mi(&t, Act::PlugAct(p.id.clone(), l.act)) } else if l.refresh { mi(&t, Act::PlugRun(p.id.clone())) } else { Mi { kind: 3, on: false, ..mi(&t, Act::None) } });
        }
        v.push(sep());
        if p.has_prefs() { v.push(mi(t!("menu.plugin.settings"), Act::PlugPage(p.id.clone()))); }
        if p.alive() { v.push(mi(t!("menu.plugin.refresh"), Act::PlugRun(p.id.clone()))); }
        v.push(mi(t!("menu.plugin.off"), Act::Plug(p.id.clone())));
        v
    }

    /// 读取传统程序菜单栏中某一项的内容
    pub fn native_popup(&self, i: usize) -> Vec<Mi> {
        let f = self.front();
        let sub = unsafe { GetSubMenu(GetMenu(tasks::hw(f)), i as i32) };
        self.read_menu(f, sub, i as i32)
    }
    fn read_menu(&self, hw: isize, m: HMENU, idx: i32) -> Vec<Mi> {
        let mut v = vec![];
        if m.0.is_null() { return v; }
        unsafe {
            // 让程序先更新勾选 / 可用状态
            SendMessageTimeoutW(tasks::hw(hw), WM_INITMENUPOPUP, WPARAM(m.0 as usize), LPARAM(idx as isize), SMTO_ABORTIFHUNG, 300, None);
            for i in 0..GetMenuItemCount(Some(m)).min(40) {
                let mut b = [0u16; 160];
                let n = GetMenuStringW(m, i as u32, Some(&mut b), MF_BYPOSITION);
                let st = GetMenuState(m, i as u32, MF_BYPOSITION);
                let raw = String::from_utf16_lossy(&b[..n.max(0) as usize]);
                let sm = GetSubMenu(m, i);
                if !sm.0.is_null() {
                    v.push(mi(&clean(&raw), Act::Sub(hw, sm.0 as isize, i)).hint("›"));
                } else if st & MF_SEPARATOR.0 != 0 || raw.is_empty() {
                    if v.last().is_some_and(|l: &Mi| l.kind != 1) { v.push(sep()); }
                } else {
                    let mut x = mi(&clean(&raw), Act::Cmd(hw, GetMenuItemID(m, i))).hint(raw.split('\t').nth(1).unwrap_or("")).check(st & MF_CHECKED.0 != 0);
                    x.on = st & (MF_GRAYED.0 | MF_DISABLED.0) == 0;
                    v.push(x);
                }
            }
        }
        v
    }

    // ---------- 打开 / 关闭 ----------

    pub fn toggle(&mut self, k: Kind, at: At) {
        if let Some(p) = &self.pop {
            if p.kind.id() == k.id() && p.at == at { self.close_pop(); return; }
        }
        if self.closed_at.take().is_some_and(|(i, t)| i == k.id() && t.elapsed() < Duration::from_millis(120)) { return; }
        self.open(k, at);
    }

    pub fn open(&mut self, kind: Kind, at: At) {
        self.pop_from.clear();
        self.pop_fx();
        if matches!(kind, Kind::Settings) { return self.open_prefs(); }
        if !matches!(kind, Kind::Toast(_)) { self.close_others(); }
        // 从一个面板直接换到另一个时，沿用前一个记下的
        let front = unsafe { GetForegroundWindow() }.0 as isize;
        let from = if self.is_prefs(front) { front } else { self.pop.as_ref().map_or(0, |p| p.from) };
        // 横幅与面板互不影响
        if !matches!(kind, Kind::Toast(_)) {
            if matches!(self.pop, Some(Popup { kind: Kind::Apps, .. })) { self.icons.apps_close(); }
            if matches!(self.pop, Some(Popup { kind: Kind::Panel(_), .. })) {
                self.panel_forget();
            }
            self.cancel_menu_sub();
            self.pop = None;
            self.sub = None;
        }
        if matches!(&kind, Kind::Menu(v) if v.is_empty()) { return; }
        let passive = matches!(kind, Kind::Preview(_) | Kind::Toast(_));
        if matches!(kind, Kind::Apps) {
            self.apps_as = self.apps_next.take();
            self.start_refresh();
            self.icons.apps_open(self.ctl, false);
            self.used = crate::launcher::used();
        }
        let quiet = kind.quiet();
        let Ok(surf) = Surface::new(&self.g, SURF_CLASS, !passive && !quiet, self.scale) else { return };
        let h = surf.hwnd;
        // 只有应用搜索需要打字；其余面板不加载输入法，省下约 10-20 MB
        if !matches!(kind, Kind::Apps) { unsafe { let _ = windows::Win32::UI::Input::Ime::ImmAssociateContextEx(h, Default::default(), 0); } }
        let toast = matches!(kind, Kind::Toast(_));
        let mut p = Popup::new(kind, surf, at);
        p.from = from;
        // 玻璃的第一帧画好前先用系统模糊，画好后收到通知再换上。控制中心的高度会随设备信息改变，每次都等
        if matches!(p.kind, Kind::Control) { p.surf.defer_lens(crate::NOTE_INFO, false); } else { p.surf.defer_lens(crate::NOTE_GLASS, true); }
        if toast { self.toast = Some(p); self.draw_toast(); return; }
        if let Kind::Preview(k) = &p.kind { let k = k.clone(); self.remember_shots(Some(&k)); }
        self.pop = Some(p);
        self.draw_pop();
        if quiet { crate::quiet::watch(true, self.ctl); }
        else if !passive && !cfg!(feature = "shot") && self.tray_drag.is_none() { unsafe { let _ = SetForegroundWindow(h); let _ = SetFocus(Some(h)); } }
        if matches!(self.pop, Some(Popup { kind: Kind::Apps, .. })) && self.apps_as.unwrap_or(self.cfg.apps_view) == 2 && self.cfg.dock_on() { self.dock.surf.raise(); }
        self.apps_focus();
        self.dock.dirty = true;
    }

    pub fn close_pop(&mut self) { self.close_pop_ex(true); }
    fn close_pop_ex(&mut self, restore_fg: bool) {
        self.tray_menu = None;
        self.untimer(T_TRAY_MENU);
        self.untimer(T_APPS_TIP);
        self.cancel_menu_sub();
        self.pop_fx();
        let Some(p) = self.pop.take() else { return };
        if p.kind.quiet() { crate::quiet::watch(false, self.ctl); }
        if p.apps_drag.is_some() { unsafe { let _ = ReleaseCapture(); } }
        // 面板用过的内存过几秒还给系统（见 T_TRIM）
        self.timer(T_TRIM, 5000);
        if matches!(p.kind, Kind::Control | Kind::Monitor) { crate::monitor::stop(); }
        let (apps, front) = (matches!(p.kind, Kind::Apps), unsafe { GetForegroundWindow() } == p.surf.hwnd);
        if let Kind::Panel(id) = &p.kind { self.plugins.hide(id); self.untimer(T_PANEL); self.panel_forget(); let isle = self.live_pics(); self.icons.drop_pics(self.prefs.is_some(), &isle); }
        // 焦点还给原来的应用
        // 菜单里的操作针对这块屏最前面的窗口，焦点也还给它
        let to = if matches!(p.kind, Kind::Menu(_)) && self.front() != 0 { self.front() } else if self.is_prefs(p.from) && unsafe { IsWindowVisible(tasks::hw(p.from)) }.as_bool() { p.from } else { self.fg };
        if restore_fg && front && to != 0 && !cfg!(feature = "shot") { unsafe { let _ = SetForegroundWindow(tasks::hw(to)); } }
        // 正在处理右键菜单时 sub 里换进来的是面板，不能动
        if !matches!(p.kind, Kind::Menu(_)) { self.sub = None; self.note_open.clear(); }
        drop(p);
        if apps && !matches!(self.sub, Some(Popup { kind: Kind::Apps, .. })) {
            *self.apps_geo.borrow_mut() = Default::default();
            self.icons.apps_close();
            self.seek_close();
            self.sync_dock();
        }
        if !self.bar.cursor_over() { self.bar.mouse = false; }
        self.bar.dirty = true;
        self.dock.dirty = true;
    }

    pub fn open_control(&mut self, at: At) {
        self.info_async();
        self.toggle(Kind::Control, at);
        // 打开期间占用率每秒更新
        if self.cfg.ctl_on("stats") && matches!(self.pop, Some(Popup { kind: Kind::Control, .. })) { crate::monitor::start(self.ctl, false); }
    }
    pub fn open_by_code(&mut self, k: usize) {
        let w = (self.screen.right - self.screen.left) as f32 / self.scale;
        // 对应模块没显示时靠屏幕右侧弹出
        let rt = |r: R| At::BelowRight(if r.w > 0.0 { r.x + r.w } else { w - 8.0 });
        match k {
            1 => { let a = rt(self.bar.rect(&Hit::Control)); self.open_control(a) }
            2 => { let a = rt(self.bar.rect(&Hit::Clock)); self.toggle(Kind::Clock, a) }
            3 => {
                let a = match self.dock.items.iter().position(|i| i.k == K::Apps).filter(|_| self.cfg.dock_on()) { Some(i) => self.above(i), None if self.bar.rect(&Hit::Start).w > 0.0 => self.start_at(), None => At::Above(w / 2.0, self.floor(false) + 6.0) };
                self.toggle(Kind::Apps, a)
            }
            4 => self.toggle(Kind::Settings, At::Center),
            10 => self.open_monitor(At::BelowRight(w - 8.0)),
            11 => self.toggle(Kind::About, At::Center),
            12 => self.wifi_do(&crate::wifi::Do::Open),
            13 => self.volume_osd((0.68, false)),
            14 => self.bright_osd(0.75),
            5 => self.toggle(Kind::Tray, At::BelowRight(w - 300.0)),
            6 => { let m = self.system_menu(); self.toggle(Kind::Menu(m), At::Below(8.0)) }
            7 | 8 => {
                let Some(i) = self.dock.items.iter().position(|i| i.k == K::App && !i.wins.is_empty()) else { return };
                let a = self.above(i);
                let kind = if k == 7 { Kind::Menu(self.dock_menu(i)) } else { Kind::Preview(self.dock.items[i].key.clone()) };
                self.toggle(kind, a);
            }
            9 => self.open_notes(),
            99 => self.dump(),
            // 开发版测试钩子：锁屏时指定「前台窗口」
            _ if cfg!(debug_assertions) && k > 1000 => { self.fg = k as isize; self.draw_bars(); }
            100 => self.on_pop(|a| if matches!(a.pop, Some(Popup { kind: Kind::Control, .. })) { a.info_async() }),
            _ => {}
        }
    }

    /// 诊断信息（--open dump），只写到本机配置目录
    fn dump(&mut self) {
        let s = self.scale;
        let mut o = format!("fg={} full={} net={:?} allowed={} notes={}\n", self.fg, self.full, self.st.net, notify::allowed(), notify::LIST.lock().unwrap().len());
        for (r, h) in &self.bar.hits { o += &format!("bar {} {} {h:?}\n", ((r.x + r.w / 2.0) * s) as i32, (self.cfg.bar_total() * s / 2.0) as i32); }
        for (i, it) in self.dock.items.iter().enumerate() {
            o += &format!("dock {} {} {} wins={:?} pinned={}\n", self.dock.surf.x + (self.dock.center(i) * s) as i32, self.screen.bottom - (32.0 * s) as i32, it.name, it.wins, it.pinned);
        }
        if let Some(p) = &self.pop { for (r, a) in &p.hits { o += &format!("pop {} {} {a:?}\n", p.surf.x + ((r.x + r.w / 2.0) * s) as i32, p.surf.y + ((r.y + r.h / 2.0) * s) as i32); } }
        o += &format!("tasks {:?}\n", tray::TASKS.lock().unwrap());
        for i in tray::ICONS.lock().unwrap().iter() { o += &format!("tray {} seat={} pid={} hwnd={} uid={} cb={:#x} v={} hidden={} blank={} px={}\n", i.exe, i.seat.n, i.seat.pid, i.hwnd, i.uid, i.cbmsg, i.version, i.hidden, i.blank, i.px.is_some()); }
        self.each(|a| {
            let live: Vec<_> = a.dock.items.iter().filter(|i| !i.wins.is_empty()).map(|i| (i.name.clone(), i.wins.len())).collect();
            o += &format!("screen {} {:?} x{} bar={} dock={} full={} work={:?} wins={live:?}\n", a.id, a.screen, a.scale, a.cfg.bar_on(), a.cfg.dock_on(), a.full, crate::view::work_of(a.mon));
        });
        let _ = std::fs::write(config::dir().join("dump.txt"), o);
    }

    /// 解析通知对应的桌面程序路径：优先直接取路径或 AppsFolder 目标，其次从已匹配窗口/托盘反查（排除 UWP 宿主）
    fn note_exe(&self, aumid: &str) -> Option<String> {
        if let Some(e) = tasks::aumid_exe(aumid) { return Some(e); }
        if aumid.is_empty() { return None; }
        let real_exe = |e: &str| (!e.is_empty() && !e.to_ascii_lowercase().ends_with("\\applicationframehost.exe")).then(|| e.to_string());
        self.wins.iter().find(|w| w.aumid.eq_ignore_ascii_case(aumid)).and_then(|w| real_exe(&w.exe))
            .or_else(|| tray::ICONS.lock().unwrap().iter().find(|i| i.aumid.eq_ignore_ascii_case(aumid)).and_then(|i| real_exe(&i.exe)))
    }
    fn note_matches_exe(&self, n: &Note, exe: &str) -> bool {
        if exe.is_empty() || n.aumid.is_empty() || n.plug().is_some() { return false; }
        if n.aumid.eq_ignore_ascii_case(exe) { return true; }
        self.note_exe(&n.aumid).is_some_and(|e| e.eq_ignore_ascii_case(exe))
    }
    fn remember_note_open(&mut self, exe: &str) {
        if exe.is_empty() { return; }
        let now = Instant::now();
        self.note_opened.retain(|(e, t)| !e.eq_ignore_ascii_case(exe) && now.saturating_duration_since(*t).as_millis() < NOTE_OPEN_GRACE_MS);
        self.note_opened.push((exe.to_ascii_lowercase(), now));
    }
    fn is_fg_exe(&self, exe: &str) -> bool {
        if self.wins.iter().any(|w| w.hwnd == self.fg && w.exe.eq_ignore_ascii_case(exe)) { return true; }
        if cfg!(feature = "shot") { return false; }
        let f = unsafe { GetForegroundWindow() };
        if f.0.is_null() { return false; }
        let fh = f.0 as isize;
        if self.wins.iter().any(|w| w.hwnd == fh && w.exe.eq_ignore_ascii_case(exe)) { return true; }
        let pid = taskbar::pid_of(f);
        pid != 0 && pid != std::process::id() && tasks::exe_of(pid).is_some_and(|e| e.eq_ignore_ascii_case(exe))
    }
    /// 同一应用正显示着或刚收到过真实系统通知，则不必再用「有新消息」重复提醒
    fn has_recent_sys_note(&self, exe: &str) -> bool {
        if matches!(&self.toast, Some(Popup { kind: Kind::Toast(n), .. }) if n.is_system() && self.note_matches_exe(n, exe)) {
            return true;
        }
        let fresh: Vec<Note> = notify::FRESH.lock().unwrap().iter().filter(|n| n.is_system()).cloned().collect();
        if fresh.iter().any(|n| self.note_matches_exe(n, exe)) { return true; }
        let now_ft = notify::now_filetime();
        let recent: Vec<Note> = notify::LIST.lock().unwrap().iter().filter(|n| is_recent_system_note(n, now_ft)).cloned().collect();
        recent.iter().any(|n| self.note_matches_exe(n, exe))
    }
    /// 该应用此刻是否在屏幕上挂着自己的贴边浮动消息弹窗（QQ、微信、飞书、Telegram 等自绘通知卡）
    pub fn has_own_popup(&self, exe: &str) -> bool {
        let exclude: Vec<isize> = self.wins.iter().map(|w| w.hwnd).collect();
        tasks::has_floating_popup(exe, &exclude)
    }
    /// 真实系统通知到达时，清掉同一应用代记的「有新消息」（含正在显示的通用横幅与待落定队列），避免重复提醒或双卡片
    pub fn dedup_local_notes(&mut self) {
        let fresh_sys: Vec<String> = notify::FRESH.lock().unwrap().iter().filter(|n| n.is_system()).map(|n| n.aumid.clone()).collect();
        if fresh_sys.is_empty() { return; }
        let mut seen_aumids: Vec<String> = vec![];
        for aumid in fresh_sys {
            if seen_aumids.iter().any(|a| a.eq_ignore_ascii_case(&aumid)) { continue; }
            seen_aumids.push(aumid.clone());
            let Some(exe) = self.note_exe(&aumid) else { continue };
            self.pending_alerts.retain(|(e, _)| !e.eq_ignore_ascii_case(&exe));
            notify::seen(&exe);
            if matches!(&self.toast, Some(Popup { kind: Kind::Toast(n), .. }) if n.is_local() && n.aumid.eq_ignore_ascii_case(&exe)) {
                self.toast = None;
                self.untimer(T_TOAST);
            }
        }
    }
    /// 点击通知：有协议链接走链接；有 launch 参数交给应用激活器直达对应页面；
    /// 否则优先切到该应用已运行的窗口或唤醒托盘图标，避免后台单实例应用冷启动二次拉起失败触发任务栏闪烁
    fn open_note(&mut self, id: u32, m: String) {
        self.leave = self.sub.is_some();
        let note_info = notify::LIST.lock().unwrap().iter().find(|n| n.id == id).map(|n| (n.app.clone(), n.title.clone(), n.body.clone()));
        let go = notify::open_action_now(id);
        let pwa = is_pwa_aumid(&m);
        let exe = self.note_exe(&m);
        let hint = note_info.as_ref().map(|(a, t, b)| (a.as_str(), t.as_str(), b.as_str()));
        // 先选窗再清 flash，多窗口应用可以优先切到正在闪烁或标题最匹配的那一扇
        let win_hit = pick_note_window(&self.wins, &self.flash, &self.mru, &m, exe.as_deref(), hint);
        let tray_hit = (!pwa).then(|| {
            exe.as_deref().and_then(tray::target_for).or_else(|| tray::target_for(&m))
        }).flatten();
        let exe_cmp = (!pwa).then_some(exe.as_deref()).flatten().map(str::to_string);
        let m_cmp = m.clone();
        let same_app = |n: &Note| {
            if n.aumid.is_empty() || n.plug().is_some() { return false; }
            if !m_cmp.is_empty() && n.aumid.eq_ignore_ascii_case(&m_cmp) { return true; }
            if is_pwa_aumid(&n.aumid) { return false; }
            exe_cmp.as_deref().is_some_and(|e| n.aumid.eq_ignore_ascii_case(e) || tasks::aumid_exe(&n.aumid).is_some_and(|ne| ne.eq_ignore_ascii_case(e)))
        };
        // 人已经过去了：这个应用（含系统通知与闪烁代记）排着队的、正显示着的横幅和红点一起收掉
        notify::opened_match(same_app);
        if let Some(e) = &exe {
            self.pending_alerts.retain(|(p, _)| !p.eq_ignore_ascii_case(e));
            if !pwa { notify::seen(e); }
            self.remember_note_open(e);
        }
        if matches!(&self.toast, Some(Popup { kind: Kind::Toast(n), .. }) if same_app(n)) {
            self.toast = None;
            self.untimer(T_TOAST);
        }
        self.flash.retain(|h| {
            !self.wins.iter().any(|w| {
                w.hwnd == *h
                    && ((!m.is_empty() && !m.contains(":\\") && w.aumid.eq_ignore_ascii_case(&m))
                        || (!pwa && exe.as_deref().is_some_and(|e| w.exe.eq_ignore_ascii_case(e) && !is_pwa_aumid(&w.aumid))))
            })
        });
        match go {
            Some(notify::Open::Protocol(u)) => {
                notify::dismiss_ui(id);
                return notify::follow(id, u, m, win_hit, tray_hit);
            }
            Some(notify::Open::Launch(args)) if !m.is_empty() => {
                notify::dismiss_ui(id);
                return notify::activate_launch(id, m, args, win_hit, tray_hit);
            }
            Some(notify::Open::Tag(tag)) if !m.is_empty() && (win_hit.is_some() || tray_hit.is_some()) => {
                notify::dismiss_ui(id);
                return notify::activate_tag(id, m, tag, exe, win_hit, tray_hit);
            }
            _ => {}
        }
        notify::send(notify::Cmd::Remove(id));
        if m.is_empty() { return; }
        if let Some(h) = win_hit { return self.win_show(h); }
        match tray_hit {
            Some((h, u)) => self.tray_click(h, u, 0),
            None => tasks::launch(&notify::target(&m), ""),
        }
    }
    /// 应用用闪烁提醒有新消息：短暂合并去抖后落定，给同刻到达的系统通知或应用自绘弹窗留出时间
    pub fn alert(&mut self, exe: &str) {
        if !self.cfg.tray_notes || exe.is_empty() || self.is_fg_exe(exe) { return; }
        if recently_opened(&self.note_opened, exe, Instant::now()) || self.has_recent_sys_note(exe) { return; }
        if cfg!(feature = "shot") { return self.commit_alert(exe); }
        if !self.pending_alerts.iter().any(|(e, _)| e.eq_ignore_ascii_case(exe)) {
            self.pending_alerts.push((exe.to_string(), Instant::now()));
        }
        notify::poll();
        let wait = self.pending_alerts.iter().map(|(_, t)| ALERT_DEFER_MS.saturating_sub(t.elapsed().as_millis())).min().unwrap_or(ALERT_DEFER_MS);
        self.timer(T_ALERT, (wait as u32).max(16));
    }
    pub fn flush_alerts(&mut self) {
        let now = Instant::now();
        let mut ready = vec![];
        let mut keep = vec![];
        for (exe, at) in std::mem::take(&mut self.pending_alerts) {
            if now.saturating_duration_since(at).as_millis() >= ALERT_DEFER_MS { ready.push(exe); } else { keep.push((exe, at)); }
        }
        self.pending_alerts = keep;
        if let Some(wait) = self.pending_alerts.iter().map(|(_, t)| ALERT_DEFER_MS.saturating_sub(now.saturating_duration_since(*t).as_millis())).min() {
            self.timer(T_ALERT, (wait as u32).max(16));
        } else {
            self.untimer(T_ALERT);
        }
        for exe in ready { self.commit_alert(&exe); }
    }
    fn commit_alert(&mut self, exe: &str) {
        if !self.cfg.tray_notes || exe.is_empty() || self.is_fg_exe(exe) { return; }
        if recently_opened(&self.note_opened, exe, Instant::now()) || self.has_recent_sys_note(exe) { return; }
        let banner = !self.has_own_popup(exe);
        let name = self.wins.iter().find(|w| w.exe.eq_ignore_ascii_case(exe)).map(|w| self.name_of(w))
            .or_else(|| tray::ICONS.lock().unwrap().iter().find(|i| i.exe.eq_ignore_ascii_case(exe)).map(|i| i.name()))
            .unwrap_or_else(|| std::path::Path::new(exe).file_stem().unwrap_or_default().to_string_lossy().into());
        notify::local(&name, exe, banner);
    }

    // ---------- 横幅 ----------

    pub fn next_toast(&mut self) {
        if self.away() { return self.home(|a| a.next_toast()); }
        if self.toast.is_some() || self.island.as_ref().is_some_and(|i| i.flash.is_some()) && self.feat_note() { return; }
        // 插件的提醒单独排队，与「用 Dock 样式显示通知」无关。勿扰时不弹；全屏时留着，退出后再弹
        if self.cfg.dnd { self.plugins.hush(); }
        if let Some(n) = (!self.full).then(|| self.plugins.say()).flatten() { return self.show_note(n); }
        let n = { let mut f = notify::FRESH.lock().unwrap(); if f.is_empty() { None } else { Some(f.remove(0)) } };
        let Some(n) = n else { return };
        if self.cfg.mutes.iter().any(|m| m == crate::center::group_key(&n)) { return self.next_toast(); }
        if n.is_local() && self.has_own_popup(&n.aumid) { return self.next_toast(); }
        if !self.cfg.own_toasts || self.cfg.dnd || self.full { notify::FRESH.lock().unwrap().clear(); return; }
        self.show_note(n);
    }
    fn show_note(&mut self, n: Note) {
        // 弹过的留给灵动岛的通知页回看，不管是弹在岛上还是横幅
        if self.island.is_some() { notify::remember(&n); }
        if self.isle_note(&n) { return; }
        self.open(Kind::Toast(n), At::Corner(self.cfg.toast_pos));
        self.timer(T_TOAST, (self.cfg.toast_secs * 1000.0) as u32);
    }
    /// 没有应用图标时画的符号
    pub fn note_icon(&self, n: &Note) -> u32 { n.plug().and_then(|id| self.plugins.list.iter().find(|p| p.id == id)).map(|p| p.say_icon).filter(|c| *c != 0).unwrap_or(if crate::update::own_note(n.id) { 0xE896 } else { 0xEA8F }) }
    pub fn draw_toast(&mut self) {
        if self.away() { return self.home(|a| a.draw_toast()); }
        let Some(mut p) = self.toast.take() else { return };
        self.render(&mut p);
        self.toast = Some(p);
    }
    pub fn draw_pop(&mut self) {
        self.seek_watch();
        let Some(mut p) = self.pop.take() else { return };
        self.render(&mut p);
        self.pop = Some(p);
        self.shimmer_tick();
    }

    pub fn draw_prefs(&mut self) {
        let Some(mut p) = self.prefs.take() else { return };
        self.render(&mut p);
        self.prefs = Some(p);
        self.shimmer_tick();
    }
    /// 商店里有图片正在加载或淡入时每秒 30 帧，都好了就停
    fn shimmer_tick(&mut self) { if self.shimmer.take() { self.timer(T_SHOP, 33); } if self.loading.take() { self.timer(T_LOAD, 33); } }
    /// 九宫格应用面板的可用逻辑边界 (left, top, right, bottom)，扣除常显的侧边/底部 Dock 与顶栏
    pub(crate) fn apps_bounds(&self) -> (f32, f32, f32, f32) {
        let (sw, sh) = ((self.screen.right - self.screen.left) as f32 / self.scale, (self.screen.bottom - self.screen.top) as f32 / self.scale);
        let gap = 6.0;
        let c = &self.cfg;
        let side = |pos: u8| if c.dock_on() && c.dock_pos == pos && !c.autohide { self.dock.reserve(c) } else { 0.0 };
        let (l, r) = (side(1) + gap, sw - side(2) - gap);
        let t = c.top_reserve(self.bar.blocked) + gap;
        let b = sh - self.floor(true) - gap;
        (l, t, r, b)
    }
    /// 圆角：没有指定时，液态玻璃更圆；设置是普通窗口
    pub fn pop_rad(&self, k: &Kind) -> f32 {
        let soft = self.pop_look(k).0 == crate::config::LIQUID;
        let own = self.cfg.panel_radius;
        match k {
            Kind::Apps if self.apps_as.unwrap_or(self.cfg.apps_view) == 2 => 0.0,
            Kind::Apps if self.cfg.apps_radius > 0.0 => self.cfg.apps_radius,
            Kind::Apps if soft => 28.0,
            Kind::Settings => if soft { 18.0 } else { 11.0 },
            Kind::Menu(_) if own > 0.0 => own.min(14.0),
            Kind::Preview(_) if own > 0.0 => own.min(16.0),
            _ if own > 0.0 => own,
            Kind::Menu(_) => if soft { 13.0 } else { 9.0 },
            Kind::Preview(_) => if soft { 14.0 } else { 11.0 },
            Kind::Notes => if soft { 22.0 } else { 16.0 },
            Kind::About => if soft { 22.0 } else { 18.0 },
            _ => if soft { 24.0 } else { 16.0 },
        }
    }
    /// 面板材质：(风格, 底色浓度)。应用面板可以单独设置，否则跟随面板，面板再跟随 Dock
    pub fn pop_look(&self, k: &Kind) -> (u8, f32) {
        let c = &self.cfg;
        match k {
            Kind::Apps if c.apps_style > 0 => (c.apps_style - 1, c.apps_alpha),
            // 设置窗口字多、开得久：不用实时折射的玻璃，边栏是磨砂的，而且浓一些，什么壁纸上都看得清
            Kind::Settings => match self.g.panel() {
                (crate::config::LIQUID | crate::config::FROST, a) => (crate::config::FROST, a.max(if self.g.dark { 0.66 } else { 0.72 })),
                x => x,
            },
            _ if c.panel_style > 0 => (c.panel_style - 1, c.panel_alpha),
            _ => self.g.panel(),
        }
    }
    pub fn open_notes(&mut self) {
        notify::send(notify::Cmd::Sync);
        if self.cfg.mac_icons { self.info_async(); }
        let w = (self.screen.right - self.screen.left) as f32 / self.scale;
        self.toggle(Kind::Notes, At::BelowRight(w - 8.0));
    }
    /// 是否点在设置窗口的标题区
    pub fn on_title(&self, x: i32, y: i32) -> bool {
        self.pop.as_ref().filter(|p| matches!(p.kind, Kind::Settings)).is_some_and(|p| { let m = p.surf.to_logical(x, y); p.hits.iter().rfind(|h| h.0.has(m.0, m.1)).is_some_and(|h| matches!(h.1, Act::WinMove)) })
    }

    fn render(&self, p: &mut Popup) {
        if p.min { return; }
        let mut hits = vec![];
        let mut thumbs = vec![];
        let kind = self.pop_look(&p.kind).0;
        self.g.look.set(kind);
        p.surf.liquid.set(kind == crate::config::LIQUID);
        self.g.dry.set(true);
        #[cfg(feature = "shot")] let lap = std::time::Instant::now();
        let (w, h, max) = self.content(&self.g, p, &mut hits, &mut thumbs);
        #[cfg(feature = "shot")] crate::shot::lap(0, lap);
        self.g.dry.set(false);
        if self.apps_folder_active(p) {
            p.folder_max = max;
            p.folder_scroll = p.folder_scroll.clamp(0.0, max);
        } else {
            p.max = max;
            p.scroll = p.scroll.clamp(0.0, max);
        }
        let s = self.scale;
        let (sw, sh) = ((self.screen.right - self.screen.left) as f32 / s, (self.screen.bottom - self.screen.top) as f32 / s);
        let (fw, fh) = (w + 2.0 * M, h + 2.0 * M);
        let top = self.cfg.bar_top();
        // 顶栏在底部时向上弹出
        let hang = |d: f32| if self.cfg.low() { sh - self.cfg.bar_bot() - d - h - M } else { top + d - M };
        // 全屏的应用面板铺满屏幕
        let full = matches!(p.kind, Kind::Apps) && self.apps_as.unwrap_or(self.cfg.apps_view) == 2;
        let spot = matches!(p.kind, Kind::Apps) && self.view() == 6;
        let apps_pos = if matches!(p.kind, Kind::Apps) && !full { self.cfg.apps_pos } else { 0 };
        let apps_box = (apps_pos > 0).then(|| self.apps_bounds());
        let (x, y) = if let Some((l, t, r, b)) = apps_box {
            let idx = apps_pos - 1;
            let vx = match idx % 3 { 0 => l, 1 => (l + r - w) / 2.0, _ => r - w };
            let vy = match idx / 3 { 0 => t, 1 => (t + b - h) / 2.0, _ => b - h };
            (vx - M, vy - M)
        } else {
            match if full { At::Center } else { p.at } {
                _ if spot => ((sw - fw) / 2.0, sh * 0.20),
                At::Below(x) => (x - M, hang(4.0)),
                At::BelowRight(x) => (x - w - M, hang(6.0)),
                At::Mid(x) => (x - fw / 2.0, hang(6.0)),
                At::Beside(y, d, right) => (if right { sw - d - fw + M } else { d - M }, (y - fh / 2.0).min(sh - fh + M - 6.0)),
                At::Corner(0) => (sw - w - 4.0 - M, top + 6.0 - M),
                At::Corner(1) => ((sw - fw) / 2.0, top + 6.0 - M),
                At::Corner(2) => (4.0 - M, top + 6.0 - M),
                At::Corner(_) => (sw - w - 4.0 - M, sh - self.floor(true) - fh + M - 4.0),
                At::Above(cx, b) => (cx - fw / 2.0, sh - b - fh + M),
                // 至少留一截标题栏在屏幕内
                At::Free(x, y) => (x - M, y - M),
                At::Point(x, y) => (if x + w > sw - 6.0 { x - w - M } else { x - M }, if y + h > sh - 6.0 { (y - h - M).max(6.0 - M) } else { y - M }),
                At::Side(pl, pr, py) => cascade_pos(pl, pr, py, w, h, sw, sh),
                At::Center => ((sw - fw) / 2.0, (sh - fh) / 2.0),
                At::Spot => ((sw - fw) / 2.0, (sh * 0.18).round() - M),
            }
        };
        let (x, y) = if let Some((l, t, r, b)) = apps_box {
            (x.clamp(l - M, (r - w - M).max(l - M)), y.clamp(t - M, (b - h - M).max(t - M)))
        } else if matches!(p.at, At::Free(..)) {
            (x.clamp(90.0 - fw, sw - 90.0), y.clamp(top - M, sh - 60.0))
        } else {
            (x.clamp(-M + 6.0, (sw - fw + M - 6.0).max(-M + 6.0)), y.max(0.0))
        };
        let (x, y) = if full { (0.0, 0.0) } else { (x, y) };
        let was = (p.surf.w, p.surf.h);
        // 面板、菜单、设置都在原地淡入淡出；只有通知横幅从屏幕边上滑进来。
        // 实时折射的玻璃也不滑：每滑一步玻璃都要跟着重画，实测掉帧多出一半
        let (ux, uy) = match p.at {
            _ if !matches!(p.kind, Kind::Toast(_)) || p.surf.refracts() => (0.0, 0.0),
            At::Corner(1) => (0.0, -1.0),
            At::Corner(2) => (-1.0, 0.0),
            _ => (1.0, 0.0),
        };
        p.fade.from = (ux * crate::fade::SLIDE, uy * crate::fade::SLIDE);
        p.surf.fx.set(p.fade.pose(s));
        p.surf.place(self.screen.left + (x * s).round() as i32, self.screen.top + (y * s).round() as i32, (fw * s).round() as i32, (fh * s).round() as i32);
        // 大小变了是一张新的空画布，必须整个画
        let part = self.glide.part.get().filter(|_| matches!(p.kind, Kind::Settings) && was == (p.surf.w, p.surf.h));
        let rad = self.pop_rad(&p.kind);
        let plate = if full { R::new(0.0, 0.0, fw, fh) } else { R::new(M, M, w, h) };
        let mut look = self.pop_look(&p.kind);
        // 铺满时没有边缘，液态玻璃的亮边和折射没有意义
        if full && look.0 == crate::config::LIQUID { look.0 = crate::config::FROST; p.surf.liquid.set(false); }
        let (blur, op) = (look.0 < crate::config::CLEAR, if look.0 == crate::config::LIQUID { self.g.blur.max(0.75) } else { 1.0 });
        // 通知中心由一张张分离的卡片组成，没有整块底板
        let loose = matches!(p.kind, Kind::Notes);
        let bare = App::fan_loose(&p.kind);
        if !loose { p.surf.glass((blur && !bare).then_some(plate), rad, op); }
        hits.clear();
        thumbs.clear();
        p.surf.draw_in(&self.g, 255, part, |g| {
            #[cfg(feature = "shot")] let lap = std::time::Instant::now();
            if full {
                // macOS 15 启动台：透出模糊壁纸的深色磨砂全屏遮罩 + 纯白高对比文字
                g.fill(plate, 0.0, rgba(0x0A0E1A, 0.46));
                #[cfg(feature = "shot")] { g.flush(); crate::shot::lap(6, lap); }
                g.ink.set(1);
                self.content(g, p, &mut hits, &mut thumbs);
                g.ink.set(0);
            } else {
                if !loose && !bare {
                    // 设置是普通窗口，边栏后面不画花样
                    let was = g.finish.get();
                    if matches!(p.kind, Kind::Settings) { g.finish.set(0); }
                    g.plate(plate, rad, look);
                    g.finish.set(was);
                }
                #[cfg(feature = "shot")] { g.flush(); crate::shot::lap(6, lap); }
                self.content(g, p, &mut hits, &mut thumbs);
            }
        });
        if full && self.cfg.dock_on() { self.dock.surf.raise(); }
        if loose { let c = self.cards.borrow(); p.surf.glass_cards(if blur { &c } else { &[] }, op); }
        self.g.look.set(255);
        p.hits = hits;
        if p.carry.as_ref().is_some_and(|c| c.drawn()) { p.carry = None; self.glide.unmark(); }
        p.thumbs.clear();
        for (src, r, iconic) in thumbs {
            unsafe {
                let Ok(t) = DwmRegisterThumbnail(p.surf.hwnd, tasks::hw(src)) else { continue };
                let sz = DwmQueryThumbnailSourceSize(t).unwrap_or_default();
                if valid_thumb_size(sz.cx, sz.cy, iconic) {
                    let k = (r.w / sz.cx as f32).min(r.h / sz.cy as f32);
                    let (tw, th) = (sz.cx as f32 * k, sz.cy as f32 * k);
                    let (tx, ty) = (r.x + (r.w - tw) / 2.0, r.y + (r.h - th) / 2.0);
                    let at = DWM_THUMBNAIL_PROPERTIES {
                        dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY,
                        rcDestination: RECT {
                            left: (tx * s).round() as i32,
                            top: (ty * s).round() as i32,
                            right: ((tx + tw) * s).round() as i32,
                            bottom: ((ty + th) * s).round() as i32,
                        },
                        opacity: (p.surf.fx.get().0 * 255.0) as u8, fVisible: true.into(), ..Default::default()
                    };
                    if DwmUpdateThumbnailProperties(t, &at).is_ok() {
                        p.thumbs.push(crate::fade::Thumb::new(t, tasks::hw(src), at));
                        continue;
                    }
                }
                let _ = DwmUnregisterThumbnail(t);
            }
        }
    }

    // ---------- 内容 ----------

    /// 返回 (宽, 高, 最大滚动)
    fn content(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>, thumbs: &mut Vec<(isize, R, bool)>) -> (f32, f32, f32) {
        let (mx, my) = p.mouse;
        let (fg, fg2) = (g.fg(), g.fg2());
        let white = rgba(0xFFFFFF, 1.0);
        match &p.kind {
            Kind::Menu(v) => {
                let w = v.iter().map(|i| g.width(&i.text, 13.0, false) + if i.hint.is_empty() { 0.0 } else { g.width(&i.hint, 12.0, false) + 28.0 }).fold(150.0f32, f32::max).min(420.0) + 48.0;
                let mut y = M + 5.0;
                for (k, i) in v.iter().enumerate() {
                    if i.kind == 1 {
                        g.fill(R::new(M + 12.0, y + 4.5, w - 24.0, 1.0), 0.0, g.line());
                        y += 10.0;
                        continue;
                    }
                    let r = R::new(M + 5.0, y, w - 10.0, 25.0);
                    if i.kind == 2 {
                        g.text(&i.text, R::new(r.x + 9.0, y, r.w - 18.0, 25.0), 11.5, true, Al::L, fg2);
                    } else {
                        let on = i.on && (r.has(mx, my) || p.sel == k + 1 || (p.child.is_some() && p.child_at == Some(r)));
                        if on { g.fill(r, g.soft(6.0), g.accent); }
                        let c = if on { white } else if i.on || i.kind == 3 { fg } else { rgba(if g.dark { 0xFFFFFF } else { 0 }, 0.30) };
                        if i.check { g.glyph(0xE73E, R::new(r.x + 3.0, y, 16.0, 25.0), 11.0, c); }
                        g.text(&i.text, R::new(r.x + 21.0, y, r.w - 28.0, 25.0), 13.0, false, Al::L, c);
                        g.text(&i.hint, R::new(r.x + 21.0, y, r.w - 32.0, 25.0), 12.0, false, Al::R, if on { white } else { fg2 });
                        if i.on { hits.push((r, i.act.clone())); }
                    }
                    y += 25.0;
                }
                (w, y + 5.0 - M, 0.0)
            }
            Kind::Control => self.control(g, p, hits),
            Kind::Clock => self.clock(g, p, hits),
            Kind::Monitor => self.monitor(g, p, hits),
            Kind::About => self.about(g, p, hits),
            Kind::Wifi => self.wifi(g, p, hits),
            Kind::Panel(id) => self.panel(g, p, id, hits),
            Kind::Fan(f) => self.fan(g, p, f, hits),
            Kind::Notes => self.notes(g, p, hits),
            Kind::Apps => self.apps(g, p, hits),
            Kind::Settings => self.settings(g, p, hits),
            Kind::Tray => {
                // 平时只放收起来的图标；编辑时列出全部，点一下切换是否常驻
                let pop_fg = g.fg();
                let pop_fg_key = (((pop_fg.a * 255.0) as u32) << 24) | (((pop_fg.r * 255.0) as u32) << 16) | (((pop_fg.g * 255.0) as u32) << 8) | ((pop_fg.b * 255.0) as u32);
                let ic = tray::snap(|rev| !self.cfg.tray_mono || self.bar.tray_mono.borrow().contains_key(&(rev, pop_fg_key)));
                if self.cfg.tray_mono {
                    let mut mm = self.bar.tray_mono.borrow_mut();
                    for i in &ic {
                        if let Some((sz, px)) = &i.px {
                            mm.entry((i.rev, pop_fg_key)).or_insert_with(|| g.bitmap(*sz, &crate::tile::mono_tray(px, pop_fg)));
                        }
                    }
                }
                let (show, rest) = self.cfg.tray_view(&ic);
                let edit = p.tab == 1;
                let v: Vec<usize> = if edit { let mut v = [show.clone(), rest].concat(); v.sort(); v } else { rest };
                let drag = (!edit).then(|| self.tray_drag.as_ref().filter(|d| d.on)).flatten();
                let cell = |k: usize| R::new(M + 10.0 + (k % 6) as f32 * 42.0, M + 10.0 + (k / 6) as f32 * 42.0, 40.0, 40.0);
                let mut tip = if edit {
                    t!("tray.pick").to_string()
                } else if let Some(d) = drag {
                    match (d.from, d.drop) {
                        (crate::bar::TrayFrom::Bar, crate::bar::TrayDrop::Pop(_) | crate::bar::TrayDrop::Collapse) => t!("tray.drop.stow"),
                        (crate::bar::TrayFrom::Pop, crate::bar::TrayDrop::Bar(..)) => t!("tray.drop.keep"),
                        (_, crate::bar::TrayDrop::Pop(_) | crate::bar::TrayDrop::Bar(..)) => t!("tray.drop.move"),
                        _ => t!("tray.drop.hint"),
                    }.into()
                } else if v.is_empty() {
                    t!("tray.none").into()
                } else if self.cfg.tray_drag {
                    t!("tray.hint").into()
                } else {
                    t!("tray.title").into()
                };
                for (k, &n) in v.iter().enumerate() {
                    let (r, i) = (cell(k), &ic[n]);
                    let on = show.contains(&n);
                    let dim = drag.is_some_and(|d| (d.hwnd, d.uid) == (i.hwnd, i.uid));
                    if drag.is_none() && r.has(mx, my) { g.fill(r, 9.0, g.hover()); tip = tray::label(i, &ic); }
                    let mono = if self.cfg.tray_mono { self.bar.tray_mono.borrow().get(&(i.rev, pop_fg_key)).and_then(|o| o.clone()) } else { None };
                    if let Some(b) = mono.or_else(|| self.tray_pic(i)) {
                        let n = (self.cfg.bar_icon + 1.0).clamp(16.0, 20.0);
                        g.image(&b, R::new(r.x + (r.w - n) / 2.0, r.y + (r.h - n) / 2.0, n, n), if dim { 0.35 } else if edit && !on { 0.45 } else { 1.0 });
                    }
                    if edit && on { let q = R::new(r.x + 25.0, r.y + 25.0, 13.0, 13.0); g.fill(q, 6.5, g.accent); g.glyph(0xE73E, q, 8.0, rgba(0xFFFFFF, 1.0)); }
                    hits.push((r, if edit { Act::TrayKeep(self.cfg.tray_key(i, &ic), !on) } else { Act::Tray(i.hwnd, i.uid) }));
                }
                // 应用弹菜单、浮窗前会问图标在哪：记下面板里的位置，否则它拿到的是藏起来的系统任务栏，菜单会跑到屏幕另一头
                let s = self.scale;
                *tray::SPOTS.lock().unwrap() = (p.surf.hwnd.0 as isize, if edit { vec![] } else {
                    v.iter().enumerate().map(|(k, &n)| { let r = cell(k); ((ic[n].hwnd, ic[n].uid), RECT { left: (r.x * s) as i32, top: (r.y * s) as i32, right: ((r.x + r.w) * s) as i32, bottom: ((r.y + r.h) * s) as i32 }) }).collect()
                });
                if let Some(d) = drag {
                    if let crate::bar::TrayDrop::Pop(idx) = d.drop {
                        let src = (d.from == crate::bar::TrayFrom::Pop).then(|| v.iter().position(|&n| (ic[n].hwnd, ic[n].uid) == (d.hwnd, d.uid))).flatten();
                        if src != Some(idx) {
                            if v.is_empty() {
                                g.stroke(cell(0).inset(1.0), 9.0, g.accent, 1.6);
                            } else if d.from == crate::bar::TrayFrom::Pop {
                                let c = cell(idx.min(v.len() - 1));
                                let x = if src.is_some_and(|s| idx > s) { c.x + c.w - 1.5 } else { c.x - 1.5 };
                                g.fill(R::new(x, c.y + 5.0, 3.0, 30.0), 1.5, g.accent);
                            } else if idx < v.len() {
                                let c = cell(idx);
                                g.fill(R::new(c.x - 1.5, c.y + 5.0, 3.0, 30.0), 1.5, g.accent);
                            } else {
                                let c = cell(v.len() - 1);
                                g.fill(R::new(c.x + c.w - 1.5, c.y + 5.0, 3.0, 30.0), 1.5, g.accent);
                            }
                        }
                    }
                }
                let h = 14.0 + v.len().max(1).div_ceil(6) as f32 * 42.0;
                let w = 18.0 + 6.0 * 42.0;
                g.text(&tip, R::new(M + 14.0, M + h, w - 100.0, 26.0), 11.5, false, Al::L, fg2);
                let b = R::new(M + w - 82.0, M + h, 72.0, 26.0);
                g.fill(b, 13.0, if b.has(mx, my) { g.hover() } else { g.track() });
                g.text(if edit { t!("tray.done") } else { t!("tray.edit") }, b, 11.5, false, Al::C, g.fg());
                hits.push((b, Act::TrayEdit));
                (w, h + 36.0, 0.0)
            }
            Kind::Preview(key) => {
                enum PrevSrc { Shot(f32, f32), LiveDwm, ColdMinDwm }
                let v: Vec<_> = self.wins.iter().filter(|w| w.key == *key && !w.away).take(6).collect();
                let mut cards = Vec::with_capacity(v.len());
                for w in &v {
                    let iconic = unsafe { IsIconic(tasks::hw(w.hwnd)) }.as_bool();
                    let (src, aspect) = if !iconic {
                        (PrevSrc::LiveDwm, tasks::window_aspect(w.hwnd, false))
                    } else if let Some((pw, ph)) = tasks::shot_size(w.hwnd) {
                        (PrevSrc::Shot(pw as f32, ph as f32), Some(pw as f32 / ph as f32))
                    } else {
                        (PrevSrc::ColdMinDwm, tasks::window_aspect(w.hwnd, true))
                    };
                    let (tw, th) = preview_slot(aspect);
                    cards.push((w, src, aspect, tw, th));
                }
                let row_th = if cards.is_empty() { 112.0 } else { cards.iter().map(|c| c.4).fold(PREV_TH_MIN, f32::max) };
                let ch = PREV_HEAD + row_th + PREV_PAD;
                let liquid = self.pop_look(&p.kind).0 == crate::config::LIQUID;
                let (rad_card, rad_img) = if liquid { (9.0, 6.0) } else { (7.0, 5.0) };
                let edge = if g.dark { rgba(0xFFFFFF, 0.14) } else { rgba(0, 0.10) };
                let app_icon = (!g.dry.get()).then(|| {
                    flat(&self.dock.items).chain(&self.dock.others).find(|i| i.key == *key).and_then(|it| {
                        let target = if it.icon.is_empty() { &it.target } else { &it.icon };
                        self.icons.get(&it.icon_key(), target, it.wins.first().copied().unwrap_or(0), 64)
                    })
                }).flatten();
                let mut x = M + PREV_OUT;
                for (k, (w, src, aspect, tw, _)) in cards.into_iter().enumerate() {
                    if k > 0 { x += PREV_GAP; }
                    let cw = tw + 2.0 * PREV_PAD;
                    let r = R::new(x, M + PREV_OUT, cw, ch);
                    let hv = r.has(mx, my);
                    if hv { g.fill(r, rad_card, g.hover()); }
                    g.text(&w.title, R::new(r.x + 6.0, r.y + 1.0, cw - 32.0, 22.0), 12.0, false, Al::L, fg);
                    hits.push((r, Act::Activate(w.hwnd)));
                    let c = R::new(r.x + cw - 23.0, r.y + 2.0, 20.0, 20.0);
                    if hv {
                        g.circle(c.x + 10.0, c.y + 10.0, 8.5, if c.has(mx, my) { rgba(0xFF5F57, 1.0) } else { g.hover() });
                        g.glyph(0xE711, c, 8.0, if c.has(mx, my) { white } else { fg });
                    }
                    hits.push((c, Act::CloseWin(w.hwnd)));
                    let t = R::new(r.x + PREV_PAD, r.y + PREV_HEAD, tw, row_th);
                    let draw_fallback = |slot: R| {
                        g.fill(slot, rad_img, g.card());
                        g.stroke(slot.inset(0.4), rad_img, edge, 0.8);
                        if let Some(ic) = &app_icon {
                            let sz = 32.0;
                            g.image(ic, R::new(slot.x + (slot.w - sz) / 2.0, slot.y + (slot.h - sz - 20.0) / 2.0, sz, sz), 0.92);
                            g.text(t!("preview.minimized"), R::new(slot.x + 4.0, slot.y + (slot.h + sz - 12.0) / 2.0, slot.w - 8.0, 18.0), 11.5, false, Al::C, fg2);
                        } else {
                            g.text(t!("preview.minimized"), slot, 12.0, false, Al::C, fg2);
                        }
                    };
                    match src {
                        PrevSrc::Shot(pw, ph) => {
                            let scale = (t.w / pw).min(t.h / ph);
                            let (iw, ih) = (pw * scale, ph * scale);
                            let img = R::new(t.x + (t.w - iw) / 2.0, t.y + (t.h - ih) / 2.0, iw, ih);
                            if !g.dry.get() {
                                if let Some(b) = tasks::shot(w.hwnd, |pw, ph, px| g.bitmap_wh(pw, ph, px)).flatten() {
                                    g.image_round(&b, img, rad_img);
                                    g.stroke(img.inset(0.4), rad_img, edge, 0.8);
                                } else {
                                    draw_fallback(t);
                                }
                            }
                        }
                        PrevSrc::LiveDwm => {
                            if !g.dry.get() {
                                if let Some(a) = aspect.filter(|a| a.is_finite() && *a > 0.1 && *a < 10.0) {
                                    let scale = (t.w / a).min(t.h);
                                    let (iw, ih) = (a * scale, scale);
                                    let img = R::new(t.x + (t.w - iw) / 2.0, t.y + (t.h - ih) / 2.0, iw, ih);
                                    g.stroke(img.inset(-0.5), 1.5, edge, 0.8);
                                }
                            }
                            thumbs.push((w.hwnd, t, false));
                        }
                        PrevSrc::ColdMinDwm => {
                            // 尚无缓存帧的冷启动最小化窗口：底层铺图标+提示（与 DWM 目标矩形严格同框），顶层挂 DWM 缩略图；
                            // DWM 有实时纹理时完整盖住底层，被系统回收画不出像素时也不露空白洞
                            let slot = match aspect.filter(|a| a.is_finite() && *a > 0.1 && *a < 10.0) {
                                Some(a) => {
                                    let scale = (t.w / a).min(t.h);
                                    let (iw, ih) = (a * scale, scale);
                                    R::new(t.x + (t.w - iw) / 2.0, t.y + (t.h - ih) / 2.0, iw, ih)
                                }
                                None => t,
                            };
                            draw_fallback(slot);
                            thumbs.push((w.hwnd, t, true));
                        }
                    }
                    x += cw;
                }
                let total_w = if v.is_empty() { 184.0 + 2.0 * (PREV_PAD + PREV_OUT) } else { x - M + PREV_OUT };
                (total_w, ch + 2.0 * PREV_OUT, 0.0)
            }
            Kind::Toast(n) => {
                let r = R::new(M, M, 344.0, 76.0);
                let mac = self.cfg.mac_icons;
                if mac && self.pop_look(&p.kind).0 != crate::config::LIQUID {
                    let rad = self.pop_rad(&p.kind);
                    let rim = if g.dark { rgba(0xFFFFFF, 0.18) } else { rgba(0xFFFFFF, 0.78) };
                    g.stroke(r.inset(0.5), (rad - 0.5).max(1.0), rim, 1.0);
                }
                hits.push((r, n.act()));
                let q = R::new(M + 14.0, M + 18.0, 40.0, 40.0);
                match (self.icons.note(n.id), if n.plug().is_some() { None } else { self.note_pic(n) }) {
                    (Some((b, round)), _) => g.image_round(&b, q, if round { q.w / 2.0 } else { 10.0 }),
                    (_, Some(b)) => g.image(&b, q, 1.0),
                    _ => { g.fill(q, 10.0, g.accent); g.glyph(self.note_icon(n), q, 19.0, white); }
                }
                g.text(&n.app, R::new(M + 66.0, M + 10.0, 210.0, 16.0), 11.0, false, Al::L, fg2);
                if mac { g.text(t!("notes.now"), R::new(M + 280.0, M + 10.0, 50.0, 16.0), 11.0, false, Al::R, fg2); }
                g.text(&n.title, R::new(M + 66.0, M + 26.0, 262.0, 20.0), 13.0, true, Al::L, fg);
                g.text(&n.body.replace(['\n', '\r'], " "), R::new(M + 66.0, M + 45.0, 262.0, 20.0), 12.5, false, Al::L, fg);
                if r.has(mx, my) {
                    if mac {
                        let c = R::new(M + 5.0, M + 5.0, 20.0, 20.0);
                        let chov = c.has(mx, my);
                        let bg = if chov { rgba(0xFF453A, 1.0) } else if g.dark { rgba(0x3A3A3E, 0.95) } else { rgba(0xF5F5F7, 0.96) };
                        g.circle(c.x + 10.0, c.y + 10.0, 9.5, bg);
                        if !chov { g.stroke(c.inset(0.5), 9.5, if g.dark { rgba(0xFFFFFF, 0.24) } else { rgba(0x000000, 0.14) }, 0.8); }
                        crate::mac_icons::close_x(g, c, if chov { white } else { fg }, 1.4);
                        hits.push((c, if n.plug().is_some() { Act::None } else { Act::NoteDel(n.id) }));
                    } else {
                        let c = R::new(M + 314.0, M + 6.0, 20.0, 20.0);
                        g.glyph(0xE711, c, 9.0, fg2);
                        hits.push((c, if n.plug().is_some() { Act::None } else { Act::NoteDel(n.id) }));
                    }
                }
                (344.0, 76.0, 0.0)
            }
        }
    }

    /// 控制中心：开启 mac_icons 时采用 macOS 15 Sequoia Bento 布局与粗胶囊滑块；否则保持原版
    fn control(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>) -> (f32, f32, f32) {
        if self.cfg.mac_icons { return self.control_mac(g, p, hits); }
        let (mx, my) = p.mouse;
        let w = 330.0;
        let (x0, cw) = (M + 12.0, w - 24.0);
        let inf = app::INFO.lock().unwrap().clone().unwrap_or_default();
        let st = |b: Option<bool>| match b { None => t!("state.none"), Some(true) => t!("state.on"), Some(false) => t!("state.off") };
        let oo = |b: bool| st(Some(b)).to_string();
        let net = match self.st.net { sys::Net::Off => t!("state.net.off"), sys::Net::Wifi => t!("state.net.on"), sys::Net::Wired => t!("state.net.wired") };
        let mut y = M + 12.0;
        // 当前行：形状、已放几个
        let (mut kind, mut n) = (9u8, 0usize);
        let row = |k: u8| match k { 0 => (2, 60.0), 2 => (5, 60.0), _ => (1, 0.0) };
        let flush = |y: &mut f32, kind: u8, n: usize| { let (per, h) = row(kind); *y += n.div_ceil(per) as f32 * h; };
        for &c in &self.cfg.control {
            let Some((id, name, ic, k)) = crate::config::ctl(c) else { continue };
            let name = name.as_str();
            let plug = id.strip_prefix('@').and_then(|id| self.plugins.list.iter().find(|p| p.id == id));
            let own = plug.map(|p| {
                let ic = p.ctl.as_ref().map(|c| c.icon).filter(|i| *i != 0).unwrap_or(ic);
                let open = p.panel == "custom" && p.ctl.as_ref().is_none_or(|c| c.act.is_empty() && c.on.is_none());
                (p, ic, if open { Act::Launch(format!(":plugin:{}", p.id), String::new()) } else { Act::PlugCtl(p.id.clone()) })
            });
            if k != kind { if kind != 9 { flush(&mut y, kind, n); } (kind, n) = (k, 0); }
            match k {
                0 => {
                    let r = R::new(x0 + (n % 2) as f32 * (cw / 2.0 + 4.0), y + (n / 2) as f32 * 60.0, cw / 2.0 - 4.0, 52.0);
                    n += 1;
                    let label_w = r.w - if id == "wifi" { 70.0 } else { 54.0 };
                    let (s, ic, on, a): (String, u32, bool, Act) = if let Some((p, ic, a)) = &own { (p.ctl.as_ref().map_or(&p.bar.text, |c| &c.text).clone(), *ic, p.ctl.as_ref().is_some_and(|c| c.on == Some(true)), a.clone()) } else { match id {
                        "wifi" => {
                            let on = inf.wifi == Some(true);
                            let label = inf.ssid.as_deref().unwrap_or_else(|| if on { net } else { st(inf.wifi) });
                            let text = wifi_label(label, |v| g.width(v, 11.0, false) <= label_w);
                            (text, if inf.wifi.is_some() { ic } else { wifi_glyph(self.st.net) }, on, Act::Wifi)
                        }
                        "bt" => (st(inf.bt).into(), ic, inf.bt == Some(true), Act::Bt),
                        "dark" => (oo(sys::dark()), ic, sys::dark(), Act::Dark),
                        "dnd" => (oo(self.cfg.dnd), ic, self.cfg.dnd, Act::Toggle("dnd")),
                        "hide" => (oo(self.cfg.autohide), ic, self.cfg.autohide, Act::Toggle("autohide")),
                        "genie" => (oo(self.cfg.genie), ic, self.cfg.genie, Act::Toggle("genie")),
                        "lens" => (oo(self.cfg.lens), ic, self.cfg.lens, Act::Toggle("lens")),
                        _ => (net.into(), ic, false, l("ms-availablenetworks:")),
                    } };
                    let more = match id { _ if own.is_some() => own.as_ref().filter(|o| o.0.panel == "custom" && matches!(o.2, Act::PlugCtl(_))).map(|o| Act::Launch(format!(":plugin:{}", o.0.id), String::new())), "wifi" if inf.wifi.is_some() => Some(Act::Wlan(crate::wifi::Do::Open)), "wifi" => Some(l("ms-availablenetworks:")), "bt" => Some(l("ms-settings:bluetooth")), _ => None };
                    let dot = R::new(r.x + 7.0, r.y + 7.0, 38.0, 38.0);
                    let at = more.is_some() && dot.has(mx, my);
                    g.fill(r, g.soft(14.0), g.card());
                    if r.has(mx, my) && !at { g.fill(r, g.soft(14.0), g.hover()); }
                    if at { g.circle(r.x + 26.0, r.y + 26.0, 18.5, g.hover()); }
                    if more.is_some() { g.glyph(0xE76C, R::new(r.x + r.w - 18.0, r.y, 12.0, r.h), 8.0, g.fg2()); }
                    g.circle(r.x + 26.0, r.y + 26.0, 15.0, if on { g.accent } else { g.hover() });
                    let ic_c = if on { rgba(0xFFFFFF, 1.0) } else { g.fg() };
                    g.glyph(ic, R::new(r.x + 11.0, r.y + 11.0, 30.0, 30.0), 14.0, ic_c);
                    g.text(name, R::new(r.x + 49.0, r.y + 8.0, r.w - 54.0, 18.0), 12.5, true, Al::L, g.fg());
                    g.text(&s, R::new(r.x + 49.0, r.y + 26.0, label_w, 16.0), 11.0, false, Al::L, g.fg2());
                    match more { Some(m) => { hits.push((r, m)); hits.push((dot, a)); } None => hits.push((r, a)) }
                }
                2 => {
                    let bw = (cw - 32.0) / 5.0;
                    let b = R::new(x0 + (n % 5) as f32 * (bw + 8.0), y + (n / 5) as f32 * 60.0, bw, 52.0);
                    n += 1;
                    let ic = own.as_ref().map_or(ic, |o| o.1);
                    let a = own.as_ref().map_or_else(|| tile_act(id), |o| o.2.clone());
                    g.fill(b, g.soft(13.0), g.card());
                    if b.has(mx, my) { g.fill(b, g.soft(13.0), g.hover()); }
                    g.glyph(ic, R::new(b.x, b.y + 5.0, bw, 26.0), 16.0, g.fg());
                    g.text(name, R::new(b.x, b.y + 31.0, bw, 16.0), 10.5, false, Al::C, g.fg2());
                    hits.push((b, a));
                }
                _ => y += match &own { Some((q, ic, a)) => plug_card(g, p, hits, q, (name, *ic, a), R::new(x0, y, cw, 0.0)), None => self.control_row(g, p, hits, id, &inf, R::new(x0, y, cw, 0.0)) },
            }
        }
        if kind != 9 { flush(&mut y, kind, n); }
        if self.cfg.control.is_empty() { g.text(t!("control.empty"), R::new(x0, y, cw, 40.0), 12.5, false, Al::C, g.fg2()); y += 44.0; }
        let e = R::new(M + w / 2.0 - 44.0, y - 2.0, 88.0, 24.0);
        if e.has(mx, my) { g.fill(e, 12.0, g.hover()); }
        g.text(t!("control.edit"), e, 11.5, false, Al::C, g.fg2());
        hits.push((e, Act::Goto(crate::settings::CONTROL)));
        (w, y + 30.0 - M, 0.0)
    }

    /// macOS 15 Sequoia 风格控制中心：严格 4 列等宽网格（71px × 4 + 8px × 3 = 308px）
    fn control_mac(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>) -> (f32, f32, f32) {
        let (mx, my) = p.mouse;
        let w = 332.0;
        let (x0, cw, gap) = (M + 12.0, w - 24.0, 8.0);
        let half_w = (cw - gap) / 2.0; // 150.0
        let inf = app::INFO.lock().unwrap().clone().unwrap_or_default();
        let st = |b: Option<bool>| match b { None => t!("state.none"), Some(true) => t!("state.on"), Some(false) => t!("state.off") };
        let oo = |b: bool| st(Some(b)).to_string();
        let net = match self.st.net { sys::Net::Off => t!("state.net.off"), sys::Net::Wifi => t!("state.net.on"), sys::Net::Wired => t!("state.net.wired") };

        let items: Vec<(&'static str, String, u32, u8)> = self.cfg.control.iter().filter_map(|&c| crate::config::ctl(c)).collect();
        let mut used = vec![false; items.len()];
        let mut y = M + 12.0;
        let off_circle = if g.dark { rgba(0xFFFFFF, 0.14) } else { rgba(0x000000, 0.08) };
        let rad = g.soft(14.0);

        let resolve_toggle = |id: &'static str, ic: u32, label_w: f32| -> (String, u32, bool, Act, Option<Act>) {
            let plug = id.strip_prefix('@').and_then(|pid| self.plugins.list.iter().find(|pl| pl.id == pid));
            if let Some(pl) = plug {
                let pic = pl.ctl.as_ref().map(|c| c.icon).filter(|i| *i != 0).unwrap_or(ic);
                let open = pl.panel == "custom" && pl.ctl.as_ref().is_none_or(|c| c.act.is_empty() && c.on.is_none());
                let act = if open { Act::Launch(format!(":plugin:{}", pl.id), String::new()) } else { Act::PlugCtl(pl.id.clone()) };
                let more = (pl.panel == "custom" && matches!(act, Act::PlugCtl(_))).then(|| Act::Launch(format!(":plugin:{}", pl.id), String::new()));
                let txt = pl.ctl.as_ref().map_or(&pl.bar.text, |c| &c.text).clone();
                let on = pl.ctl.as_ref().is_some_and(|c| c.on == Some(true));
                return (txt, pic, on, act, more);
            }
            let (s, g_ic, on, a) = match id {
                "wifi" => {
                    let on = inf.wifi == Some(true);
                    let label = inf.ssid.as_deref().unwrap_or_else(|| if on { net } else { st(inf.wifi) });
                    let text = wifi_label(label, |v| g.width(v, 10.5, false) <= label_w);
                    (text, if inf.wifi.is_some() { ic } else { wifi_glyph(self.st.net) }, on, Act::Wifi)
                }
                "bt" => (st(inf.bt).into(), ic, inf.bt == Some(true), Act::Bt),
                "dark" => (oo(sys::dark()), ic, sys::dark(), Act::Dark),
                "dnd" => (oo(self.cfg.dnd), ic, self.cfg.dnd, Act::Toggle("dnd")),
                "hide" => (oo(self.cfg.autohide), ic, self.cfg.autohide, Act::Toggle("autohide")),
                "genie" => (oo(self.cfg.genie), ic, self.cfg.genie, Act::Toggle("genie")),
                "lens" => (oo(self.cfg.lens), ic, self.cfg.lens, Act::Toggle("lens")),
                _ => (net.into(), ic, matches!(self.st.net, sys::Net::Wifi | sys::Net::Wired), l("ms-availablenetworks:")),
            };
            let more = match id {
                "wifi" if inf.wifi.is_some() => Some(Act::Wlan(crate::wifi::Do::Open)),
                "wifi" => Some(l("ms-availablenetworks:")),
                "bt" => Some(l("ms-settings:bluetooth")),
                _ => None,
            };
            (s, g_ic, on, a, more)
        };

        let draw_square_tile = |hits: &mut Vec<(R, Act)>, b: R, id: &'static str, name: &str, ic: u32| {
            let plug = id.strip_prefix('@').and_then(|pid| self.plugins.list.iter().find(|pl| pl.id == pid));
            let (ic, a) = if let Some(pl) = plug {
                let pic = pl.ctl.as_ref().map(|c| c.icon).filter(|i| *i != 0).unwrap_or(ic);
                let open = pl.panel == "custom" && pl.ctl.as_ref().is_none_or(|c| c.act.is_empty() && c.on.is_none());
                (pic, if open { Act::Launch(format!(":plugin:{}", pl.id), String::new()) } else { Act::PlugCtl(pl.id.clone()) })
            } else {
                (ic, tile_act(id))
            };
            mac_card(g, b, rad);
            if b.has(mx, my) { g.fill(b, rad, g.hover()); }
            let ir = R::new(b.x + (b.w - 19.0) / 2.0, b.y + (b.h - 36.0) / 2.0, 19.0, 19.0);
            let drawn = plug.is_some_and(|pl| !pl.bar.mac_icon.is_empty() && crate::mac_icons::draw_named(g, &pl.bar.mac_icon, ir, g.fg()))
                || crate::mac_icons::draw_ctl(g, id, ir, g.fg());
            if !drawn {
                g.glyph(ic, R::new(b.x, ir.y - 2.0, b.w, 23.0), 16.0, g.fg());
            }
            g.text(name, R::new(b.x + 2.0, ir.y + 23.0, b.w - 4.0, 15.0), 10.5, false, Al::C, g.fg2());
            hits.push((b, a));
        };

        // 1. 顶部 Bento 区：当开头有 >= 3 个开关模块时，左侧竖叠连接大卡（最多 3 项），右侧配宽卡 + 2 个小方格
        let lead_k0: Vec<usize> = items.iter().take_while(|x| x.3 == 0).enumerate().map(|(i, _)| i).collect();
        if lead_k0.len() >= 3 {
            let mut left_idx: Vec<usize> = lead_k0.iter().copied().filter(|&i| matches!(items[i].0, "wifi" | "bt" | "net")).take(3).collect();
            if left_idx.len() < 2 {
                left_idx = lead_k0.iter().copied().take(lead_k0.len().min(3).min(lead_k0.len() - 1)).collect();
            }
            let right_k0: Vec<usize> = lead_k0.iter().copied().filter(|i| !left_idx.contains(i)).collect();
            for &i in &left_idx { used[i] = true; }

            let bento_h = if left_idx.len() == 3 { 138.0 } else { 96.0 };
            let left_r = R::new(x0, y, half_w, bento_h);
            mac_card(g, left_r, rad);
            let row_h = (bento_h - 12.0) / left_idx.len() as f32;
            for (k, &idx) in left_idx.iter().enumerate() {
                let (id, ref name, ic, _) = items[idx];
                let rr = R::new(left_r.x + 5.0, left_r.y + 6.0 + k as f32 * row_h, left_r.w - 10.0, row_h);
                let dot = R::new(rr.x + 3.0, rr.y + (row_h - 32.0) / 2.0, 32.0, 32.0);
                let label_w = rr.w - if id == "wifi" || id == "bt" { 54.0 } else { 44.0 };
                let (s, g_ic, on, a, more) = resolve_toggle(id, ic, label_w);
                let at = more.is_some() && dot.has(mx, my);
                if rr.has(mx, my) && !at { g.fill(rr, 10.0, g.hover()); }
                let (cx, cy) = (dot.x + 16.0, dot.y + 16.0);
                if at { g.circle(cx, cy, 16.5, g.hover()); }
                g.circle(cx, cy, 13.5, if on { g.accent } else { off_circle });
                let ic_c = if on { rgba(0xFFFFFF, 1.0) } else { g.fg() };
                let ir = R::new(cx - 7.0, cy - 7.0, 14.0, 14.0);
                if !crate::mac_icons::draw_ctl(g, id, ir, ic_c) {
                    g.glyph(g_ic, R::new(cx - 13.0, cy - 13.0, 26.0, 26.0), 13.0, ic_c);
                }
                g.text(name, R::new(rr.x + 40.0, rr.y + row_h / 2.0 - 15.5, label_w, 16.0), 12.0, true, Al::L, g.fg());
                g.text(&s, R::new(rr.x + 40.0, rr.y + row_h / 2.0 + 0.5, label_w, 14.0), 10.5, false, Al::L, g.fg2());
                if more.is_some() { g.glyph(0xE76C, R::new(rr.x + rr.w - 13.0, rr.y, 11.0, row_h), 8.0, g.fg2()); }
                match more { Some(m) => { hits.push((rr, m)); hits.push((dot, a)); } None => hits.push((rr, a)) }
            }

            // 右半区：与左卡同高（138px = 65 + 8 + 65，或 96px）
            let rx = x0 + half_w + gap;
            if left_idx.len() == 3 {
                // 上半格：宽开关卡（如深色模式）
                if let Some(&r0) = right_k0.first() {
                    used[r0] = true;
                    let (id, ref name, ic, _) = items[r0];
                    let r = R::new(rx, y, half_w, 65.0);
                    let dot = R::new(r.x + 9.0, r.y + 14.5, 36.0, 36.0);
                    let label_w = r.w - 56.0;
                    let (s, g_ic, on, a, more) = resolve_toggle(id, ic, label_w);
                    let at = more.is_some() && dot.has(mx, my);
                    mac_card(g, r, rad);
                    if r.has(mx, my) && !at { g.fill(r, rad, g.hover()); }
                    let (cx, cy) = (r.x + 27.0, r.y + 32.5);
                    if at { g.circle(cx, cy, 17.5, g.hover()); }
                    g.circle(cx, cy, 14.5, if on { g.accent } else { off_circle });
                    let ic_c = if on { rgba(0xFFFFFF, 1.0) } else { g.fg() };
                    let ir = R::new(cx - 7.5, cy - 7.5, 15.0, 15.0);
                    if !crate::mac_icons::draw_ctl(g, id, ir, ic_c) {
                        g.glyph(g_ic, R::new(cx - 14.0, cy - 14.0, 28.0, 28.0), 14.0, ic_c);
                    }
                    g.text(name, R::new(r.x + 50.0, r.y + 15.0, label_w, 18.0), 12.5, true, Al::L, g.fg());
                    g.text(&s, R::new(r.x + 50.0, r.y + 34.0, label_w, 16.0), 11.0, false, Al::L, g.fg2());
                    if more.is_some() { g.glyph(0xE76C, R::new(r.x + r.w - 16.0, r.y, 12.0, r.h), 8.0, g.fg2()); }
                    match more { Some(m) => { hits.push((r, m)); hits.push((dot, a)); } None => hits.push((r, a)) }
                }
                // 下半格：两个 71×65 正方格（优先放多余的 k==0 开关，否则顺借底部快捷磁贴避免孤儿行）
                let y2 = y + 65.0 + gap;
                let sq_w = (half_w - gap) / 2.0; // 71.0
                let mut sq_slots: Vec<(usize, bool)> = right_k0.iter().skip(1).take(2).map(|&i| (i, true)).collect();
                if sq_slots.len() < 2 {
                    let need = 2 - sq_slots.len();
                    for (idx, item) in items.iter().enumerate() {
                        if !used[idx] && item.3 == 2 {
                            sq_slots.push((idx, false));
                            if sq_slots.len() == 2 || sq_slots.len() >= need + right_k0.len().saturating_sub(1) {
                                if sq_slots.len() == 2 { break; }
                            }
                        }
                    }
                }
                for (k, &(idx, is_k0)) in sq_slots.iter().enumerate() {
                    used[idx] = true;
                    let (id, ref name, ic, _) = items[idx];
                    let b = R::new(rx + k as f32 * (sq_w + gap), y2, if sq_slots.len() == 1 { half_w } else { sq_w }, 65.0);
                    if is_k0 {
                        let (_, g_ic, on, a, _) = resolve_toggle(id, ic, b.w - 8.0);
                        mac_card(g, b, rad);
                        if b.has(mx, my) { g.fill(b, rad, g.hover()); }
                        let (cx, cy) = (b.x + b.w / 2.0, b.y + 24.0);
                        g.circle(cx, cy, 13.5, if on { g.accent } else { off_circle });
                        let ic_c = if on { rgba(0xFFFFFF, 1.0) } else { g.fg() };
                        if !crate::mac_icons::draw_ctl(g, id, R::new(cx - 7.0, cy - 7.0, 14.0, 14.0), ic_c) {
                            g.glyph(g_ic, R::new(cx - 12.0, cy - 12.0, 24.0, 24.0), 13.0, ic_c);
                        }
                        g.text(name, R::new(b.x + 2.0, b.y + 43.0, b.w - 4.0, 15.0), 10.5, false, Al::C, g.fg2());
                        hits.push((b, a));
                    } else {
                        draw_square_tile(hits, b, id, name, ic);
                    }
                }
            } else if let Some(&r0) = right_k0.first() {
                used[r0] = true;
                let (id, ref name, ic, _) = items[r0];
                let r = R::new(rx, y, half_w, bento_h);
                let label_w = r.w - 56.0;
                let (s, g_ic, on, a, _) = resolve_toggle(id, ic, label_w);
                mac_card(g, r, rad);
                if r.has(mx, my) { g.fill(r, rad, g.hover()); }
                let (cx, cy) = (r.x + 27.0, r.y + bento_h / 2.0);
                g.circle(cx, cy, 15.0, if on { g.accent } else { off_circle });
                let ic_c = if on { rgba(0xFFFFFF, 1.0) } else { g.fg() };
                if !crate::mac_icons::draw_ctl(g, id, R::new(cx - 8.0, cy - 8.0, 16.0, 16.0), ic_c) {
                    g.glyph(g_ic, R::new(cx - 14.0, cy - 14.0, 28.0, 28.0), 14.0, ic_c);
                }
                g.text(name, R::new(r.x + 50.0, cy - 16.0, label_w, 18.0), 12.5, true, Al::L, g.fg());
                g.text(&s, R::new(r.x + 50.0, cy + 2.0, label_w, 16.0), 11.0, false, Al::L, g.fg2());
                hits.push((r, a));
            }
            y += bento_h + gap;
        }

        // 2. 其余模块按原顺序渲染；连续的 k==2 磁贴自动按 1/2/3/4/5/3/4 列均分铺满，杜绝孤儿格
        let mut i = 0usize;
        while i < items.len() {
            if used[i] { i += 1; continue; }
            let (id, ref name, ic, k) = items[i];
            match k {
                0 => {
                    let mut group = vec![i];
                    let mut j = i + 1;
                    while j < items.len() && (used[j] || items[j].3 == 0) {
                        if !used[j] { group.push(j); }
                        j += 1;
                    }
                    for (pos, &idx) in group.iter().enumerate() {
                        used[idx] = true;
                        let (gid, ref gname, gic, _) = items[idx];
                        let single_last = group.len() % 2 == 1 && pos == group.len() - 1;
                        let rw = if single_last { cw } else { half_w };
                        let r = R::new(x0 + (pos % 2) as f32 * (half_w + gap), y + (pos / 2) as f32 * 60.0, rw, 52.0);
                        let label_w = r.w - 58.0;
                        let (s, d_ic, on, a, more) = resolve_toggle(gid, gic, label_w);
                        let dot = R::new(r.x + 7.0, r.y + 7.0, 38.0, 38.0);
                        let at = more.is_some() && dot.has(mx, my);
                        mac_card(g, r, rad);
                        if r.has(mx, my) && !at { g.fill(r, rad, g.hover()); }
                        let (cx, cy) = (r.x + 26.0, r.y + 26.0);
                        if at { g.circle(cx, cy, 17.5, g.hover()); }
                        g.circle(cx, cy, 14.5, if on { g.accent } else { off_circle });
                        let ic_c = if on { rgba(0xFFFFFF, 1.0) } else { g.fg() };
                        if !crate::mac_icons::draw_ctl(g, gid, R::new(cx - 7.5, cy - 7.5, 15.0, 15.0), ic_c) {
                            g.glyph(d_ic, R::new(cx - 14.0, cy - 14.0, 28.0, 28.0), 14.0, ic_c);
                        }
                        g.text(gname, R::new(r.x + 49.0, r.y + 8.0, label_w, 18.0), 12.5, true, Al::L, g.fg());
                        g.text(&s, R::new(r.x + 49.0, r.y + 26.0, label_w, 16.0), 11.0, false, Al::L, g.fg2());
                        if more.is_some() { g.glyph(0xE76C, R::new(r.x + r.w - 18.0, r.y, 12.0, r.h), 8.0, g.fg2()); }
                        match more { Some(m) => { hits.push((r, m)); hits.push((dot, a)); } None => hits.push((r, a)) }
                    }
                    y += group.len().div_ceil(2) as f32 * 60.0;
                    i = j;
                }
                2 => {
                    let mut group = vec![i];
                    let mut j = i + 1;
                    while j < items.len() && (used[j] || items[j].3 == 2) {
                        if !used[j] { group.push(j); }
                        j += 1;
                    }
                    let cols = match group.len() { 1 => 1, 2 => 2, 3 => 3, 4 => 4, 5 => 5, 6 => 3, _ => 4 };
                    let bw = (cw - gap * (cols as f32 - 1.0)) / cols as f32;
                    for (pos, &idx) in group.iter().enumerate() {
                        used[idx] = true;
                        let (gid, ref gname, gic, _) = items[idx];
                        let b = R::new(x0 + (pos % cols) as f32 * (bw + gap), y + (pos / cols) as f32 * 62.0, bw, 54.0);
                        draw_square_tile(hits, b, gid, gname, gic);
                    }
                    y += group.len().div_ceil(cols) as f32 * 62.0;
                    i = j;
                }
                _ => {
                    used[i] = true;
                    let plug = id.strip_prefix('@').and_then(|pid| self.plugins.list.iter().find(|pl| pl.id == pid));
                    let own = plug.map(|pl| {
                        let pic = pl.ctl.as_ref().map(|c| c.icon).filter(|x| *x != 0).unwrap_or(ic);
                        let open = pl.panel == "custom" && pl.ctl.as_ref().is_none_or(|c| c.act.is_empty() && c.on.is_none());
                        (pl, pic, if open { Act::Launch(format!(":plugin:{}", pl.id), String::new()) } else { Act::PlugCtl(pl.id.clone()) })
                    });
                    y += match &own {
                        Some((q, pic, a)) => plug_card(g, p, hits, q, (name.as_str(), *pic, a), R::new(x0, y, cw, 0.0)),
                        None => self.control_row(g, p, hits, id, &inf, R::new(x0, y, cw, 0.0)),
                    };
                    i += 1;
                }
            }
        }
        if items.is_empty() { g.text(t!("control.empty"), R::new(x0, y, cw, 40.0), 12.5, false, Al::C, g.fg2()); y += 44.0; }
        let e = R::new(M + w / 2.0 - 44.0, y - 1.0, 88.0, 24.0);
        if e.has(mx, my) { g.fill(e, 12.0, g.hover()); }
        g.text(t!("control.edit"), e, 11.5, false, Al::C, g.fg2());
        hits.push((e, Act::Goto(crate::settings::CONTROL)));
        (w, y + 31.0 - M, 0.0)
    }

    /// 占整行的模块；返回占用高度，0 表示当前没有内容
    fn control_row(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>, id: &str, inf: &app::Info, r: R) -> f32 {
        let (mx, my) = p.mouse;
        let (y, cw) = (r.y, r.w);
        let mac = self.cfg.mac_icons;
        let draw_card = |box_r: R| if mac { mac_card(g, box_r, g.soft(14.0)); } else { g.fill(box_r, g.soft(14.0), g.card()); };
        match id {
            "media" => {
                let Some(m) = &inf.media else { return 0.0 };
                let r = R { h: 58.0, ..r };
                draw_card(r);
                g.text(&m.title, R::new(r.x + 14.0, y + 10.0, cw - 130.0, 20.0), 13.0, true, Al::L, g.fg());
                g.text(&m.artist, R::new(r.x + 14.0, y + 30.0, cw - 130.0, 18.0), 11.5, false, Al::L, g.fg2());
                for (k, c) in [0xE892, if m.playing { 0xE769 } else { 0xE768 }, 0xE893].into_iter().enumerate() {
                    let b = R::new(r.x + cw - 112.0 + k as f32 * 34.0, y + 13.0, 32.0, 32.0);
                    if b.has(mx, my) { g.fill(b, 16.0, g.hover()); }
                    g.glyph(c, b, 15.0, g.fg());
                    hits.push((b, Act::Media(k as u8)));
                }
                66.0
            }
            "bright" => {
                let Some(b) = inf.bright else { return 0.0 };
                let ch = if mac { 64.0 } else { 62.0 };
                draw_card(R { h: ch, ..r });
                g.text(t!("control.display"), R::new(r.x + 14.0, y + 7.0, 200.0, 18.0), 12.0, true, Al::L, g.fg());
                if mac {
                    mac_slider(g, hits, r.x + 12.0, y + 30.0, cw - 24.0, b, "bright", None, Act::Bright);
                } else {
                    slider(g, hits, r.x + 12.0, y + 28.0, cw - 24.0, b, 0xE706, Act::Bright);
                }
                ch + 8.0
            }
            "battery" => {
                let h = self.battery_card(g, r);
                if inf.gear.is_empty() { return h; }
                // 外设各占一行，放在同一张卡片里
                let c = R::new(r.x, y + h, cw, 12.0 + 28.0 * inf.gear.len() as f32);
                draw_card(c);
                for (i, d) in inf.gear.iter().enumerate() {
                    let t = c.y + 6.0 + i as f32 * 28.0;
                    g.glyph(crate::gear::icon_of(d), R::new(c.x + 14.0, t, 28.0, 28.0), 15.0, g.fg());
                    g.text(&d.name, R::new(c.x + 54.0, t, if d.charging { cw - 182.0 } else { cw - 170.0 }, 28.0), 12.5, false, Al::L, g.fg());
                    if d.charging { g.glyph(0xE945, R::new(c.x + cw - 122.0, t, 14.0, 28.0), 10.5, rgba(0x30D158, 1.0)); }
                    let b = R::new(c.x + cw - 104.0, t + 12.0, 44.0, 4.0);
                    g.fill(b, 2.0, g.track());
                    g.fill(R { w: (b.w * d.pct as f32 / 100.0).max(4.0), ..b }, 2.0, if d.pct <= 20 && !d.charging { rgba(0xFF453A, 1.0) } else { rgba(0x30D158, 1.0) });
                    g.text(&format!("{}%", d.pct), R::new(c.x + cw - 58.0, t, 44.0, 28.0), 12.0, false, Al::R, g.fg2());
                }
                h + c.h + 8.0
            }
            "stats" => {
                let (cpu, mem) = crate::monitor::SNAP.lock().unwrap().as_ref().and_then(|s| Some((s.cpu.back()?.round() as u32, s.mem.back()?.round() as u32))).unwrap_or_else(crate::plugin::load);
                let r = R { h: 52.0, ..r };
                draw_card(r);
                if r.has(mx, my) { g.fill(r, g.soft(14.0), g.hover()); }
                g.glyph(0xE76C, R::new(r.x + cw - 26.0, y, 16.0, 52.0), 9.0, g.fg2());
                hits.push((r, Act::Monitor));
                for (i, (t, v)) in [(t!("monitor.cpu"), cpu), (t!("monitor.memory"), mem)].into_iter().enumerate() {
                    let x = r.x + 14.0 + i as f32 * cw / 2.0;
                    let c = if v >= 85 { rgba(0xFF453A, 1.0) } else { g.accent };
                    g.ring(x + 14.0, y + 26.0, 13.0, 4.0, 1.0, g.track());
                    g.ring(x + 14.0, y + 26.0, 13.0, 4.0, v as f32 / 100.0, c);
                    g.text(t, R::new(x + 38.0, y + 8.0, 90.0, 18.0), 12.0, true, Al::L, g.fg());
                    g.text(&format!("{v}%"), R::new(x + 38.0, y + 26.0, 90.0, 16.0), 11.5, false, Al::L, g.fg2());
                }
                60.0
            }
            _ => {
                let outs = self.audio.as_ref().map(|a| a.outputs()).unwrap_or_default();
                let extra = if outs.len() > 1 { outs.len().min(6) as f32 * 26.0 + 6.0 } else { 0.0 };
                let ch = if mac { 64.0 } else { 62.0 };
                draw_card(R { h: ch + extra, ..r });
                let (v, m) = self.st.vol.unwrap_or((0.0, true));
                g.text(t!("control.sound"), R::new(r.x + 14.0, y + 7.0, 200.0, 18.0), 12.0, true, Al::L, g.fg());
                let mr = R::new(r.x + cw - 60.0, y + 6.0, 48.0, 19.0);
                g.text(if m { t!("control.unmute") } else { t!("island.mute") }, mr, 11.0, false, Al::R, g.accent);
                hits.push((mr, Act::Mute));
                if mac {
                    mac_slider(g, hits, r.x + 12.0, y + 30.0, cw - 24.0, if m { 0.0 } else { v }, "sound", self.st.vol, Act::Vol);
                } else {
                    slider(g, hits, r.x + 12.0, y + 28.0, cw - 24.0, v, vol_glyph(self.st.vol), Act::Vol);
                }
                if extra > 0.0 {
                    for (k, (id, n, on)) in outs.iter().take(6).enumerate() {
                        let q = R::new(r.x + 8.0, y + ch - 2.0 + k as f32 * 26.0, cw - 16.0, 25.0);
                        if q.has(mx, my) { g.fill(q, 7.0, g.hover()); }
                        if *on { g.glyph(0xE73E, R::new(q.x + 4.0, q.y, 16.0, 25.0), 11.0, g.accent); }
                        g.text(n, R::new(q.x + 24.0, q.y, q.w - 28.0, 25.0), 12.0, false, Al::L, g.fg());
                        hits.push((q, Act::Output(id.clone())));
                    }
                }
                ch + 8.0 + extra
            }
        }
    }

    // ---------- 输入 ----------

    fn is_toast(&self, h: isize) -> bool { self.toast.as_ref().is_some_and(|p| p.surf.hwnd.0 as isize == h) }

    pub fn on_move(&mut self, h: isize, x: i32, y: i32) {
        if self.layer_mouse(h, "move", 0) { return; }
        if !self.away() && self.tray_drag_move(h, x, y) { return; }
        if h == self.dock.surf.hwnd.0 as isize { crate::fx::warm(); return self.dock_move(x, y); }
        if self.is_isle(h) { return self.island_move(x, y); }
        if h == self.dock.sensor.hwnd.0 as isize { self.wake_dock_from_sensor(x, y); return; }
        if h == self.bar.sensor.hwnd.0 as isize { self.wake_bar_from_sensor(); return; }
        if h == self.bar.surf.hwnd.0 as isize {
            if !self.bar.mouse {
                self.bar.mouse = true;
                self.bar.dirty = true;
            }
            if self.bar_drag(x, y) { return; }
            let n = self.bar_hit(x, y);
            self.tray_hover(n.as_ref());
            let bar_key = n.as_ref().and_then(|h| self.bar_item(h)).map(|i| self.dock.items[i].key.as_str());
            let unmuted = crate::dock::should_clear_mute(self.dock.hover_mute.as_ref().map(|(k, pt)| (k.as_str(), *pt)), bar_key, crate::dock::cursor_pt(), true);
            if unmuted { self.dock.hover_mute = None; }
            if n != self.bar.hover || unmuted {
                let changed = n != self.bar.hover;
                self.bar.hover = n.clone();
                let task = matches!(n, Some(Hit::Task(_) | Hit::Win(_)));
                let has_win = n.as_ref().and_then(|h| self.bar_item(h)).is_some_and(|i| !self.dock.items[i].wins.is_empty());
                let muted = self.dock.hover_mute.is_some();
                let dock_armed = self.dock.armed || self.rest.iter().any(|v| v.dock.armed);
                if matches!(self.pop, Some(Popup { kind: Kind::Preview(_), .. })) {
                    if task && has_win && !muted { self.hover_preview(); } else { if !dock_armed { self.untimer(T_HOVER); } self.timer(T_LEAVE, 220); }
                } else if task && has_win && self.pop.is_none() && !muted {
                    self.timer(T_HOVER, 420);
                } else if !dock_armed {
                    self.untimer(T_HOVER);
                }
                // 菜单阴影覆盖顶栏边缘时会收到离开再移入；只有换到别的标题才切换。
                if changed {
                    if let (Some(hit @ (Hit::Logo | Hit::App | Hit::File | Hit::Edit | Hit::View | Hit::Window | Hit::Help | Hit::AppMenu(_) | Hit::Native(_))),
                            Some(Popup { kind: Kind::Menu(_), at: At::Below(anchor), .. })) = (&n, &self.pop) {
                        if self.bar.rect(hit).x != *anchor { self.bar_click(0, x, y); }
                    }
                    self.draw_bar();
                }
            }
            return;
        }
        let toast = self.is_toast(h);
        let sel_act = if !toast && self.is_pop(h) && matches!(self.pop, Some(Popup { kind: Kind::Panel(_), .. })) {
            self.panel_sel_act()
        } else {
            None
        };
        let Some(p) = (if toast { self.toast.as_mut() } else if self.is_pop(h) { self.pop.as_mut() } else { None }) else { return };
        let m = p.surf.to_logical(x, y);
        if p.pull.is_some() { p.mouse = m; return self.pull_move(x, y); }
        if let Some(k) = p.grip.filter(|_| !toast) {
            let rail = self.apps_geo.borrow().rail;
            // 鼠标偏到旁边也当作还在滚动条上，免得经过的应用亮起来
            p.mouse = (rail.map_or(m.0, |r| r.x), m.1);
            let to = rail.map(|r| r.to(m.1, k));
            let folder = self.pop.as_ref().is_some_and(|p| self.apps_folder_active(p));
            if let (Some(to), Some(p)) = (to, &mut self.pop) { if folder { p.folder_scroll = to.min(p.folder_max); } else { p.scroll = to.min(p.max); } }
            return self.draw_pop();
        }
        if !toast && matches!(p.kind, Kind::Apps) && p.apps_drag.is_some() {
            p.mouse = m;
            let mut active = false;
            if let Some(d) = &mut p.apps_drag {
                d.pos = m;
                if !d.on && (m.0 - d.start.0).hypot(m.1 - d.start.1) >= 6.0 {
                    d.on = true;
                    p.tip_key.clear();
                    p.tip_ready = false;
                }
                active = d.on;
            }
            if active {
                self.untimer(T_APPS_TIP);
                self.lift.borrow_mut().iter_mut().for_each(|l| l.hot = false);
                self.draw_pop();
                self.anim();
            }
            return;
        }
        if let Some((r, a)) = p.drag.clone() {
            if matches!(a, Act::WinMove | Act::WinSize(_)) { return self.win_drag(&a); }
            p.mouse = m;
            let v = ((m.0 - r.x - 13.0) / (r.w - 26.0)).clamp(0.0, 1.0);
            self.slide(&a, v);
            return;
        }
        let was = p.hit();
        let inside = |m: (f32, f32)| m.0 >= M && m.1 >= M;
        let old = p.mouse;
        let is_apps = !toast && matches!(p.kind, Kind::Apps);
        let is_panel = !toast && matches!(p.kind, Kind::Panel(_));
        let is_menu = !toast && matches!(p.kind, Kind::Menu(_));
        if is_panel && p.skip_move.is_some() {
            if p.skip_move == Some(crate::dock::cursor_pt()) { return; }
            p.skip_move = None;
        }
        let was_sel = p.sel;
        p.mouse = m;
        // 用方向键选的结果，鼠标真正移动后再清掉
        if !matches!(p.kind, Kind::Settings) && (!is_apps || (m.0 - old.0).abs() > 0.5 || (m.1 - old.1).abs() > 0.5) { p.sel = 0; }
        let cleared_panel_sel = is_panel && was_sel > 0 && p.sel == 0;
        if matches!(p.kind, Kind::Settings) { crate::settings::edge(h, p.hit_act()); }
        if cleared_panel_sel {
            if let Some(a) = sel_act { self.panel_set(&a, ""); }
            else { self.draw_pop(); }
            self.glance_sync();
            return;
        }
        if p.hit() != was || inside(old) != inside(m) {
            if toast { self.untimer(T_TOAST); self.draw_toast() }
            else {
                if is_menu { self.sync_menu_child(); }
                self.draw_pop();
                if is_apps { self.sync_apps_tip(); }
            }
        }
        if !toast { self.glance_sync(); }
    }
    /// 鼠标换了预览卡片：已经在看完整窗口的直接换，否则停一下才出现。卡片之间的缝隙不算离开
    fn glance_sync(&mut self) {
        let on = self.cfg.glance;
        let Some(p) = self.pop.as_mut().filter(|p| matches!(p.kind, Kind::Preview(_))) else { return };
        let want = match p.hit_act() { Some(Act::Activate(h) | Act::CloseWin(h)) if on => h, _ if on && p.mouse.0 >= 0.0 => return, _ => 0 };
        if want == p.glancing { return; }
        p.glancing = want;
        let live = p.glance.is_some();
        if want == 0 { p.glance = None; self.untimer(T_GLANCE); } else if live { self.glance_show(); } else { self.timer(T_GLANCE, crate::glance::WAIT); }
    }
    pub fn glance_show(&mut self) {
        #[cfg(feature = "shot")]
        if !crate::shot::SHOW.load(std::sync::atomic::Ordering::Relaxed) { return; }
        // 垫在 Dock、顶栏和预览下面
        let under = if self.cfg.dock_on() { self.dock.surf.hwnd } else { self.bar.surf.hwnd };
        let Some(p) = self.pop.as_mut().filter(|p| matches!(p.kind, Kind::Preview(_)) && p.glancing != 0) else { return };
        if p.glance.as_ref().is_some_and(|g| g.win == p.glancing) { return; }
        p.glance = crate::glance::Glance::new(p.glancing, under).ok();
        // 预览要一直在最上面
        unsafe { let _ = SetWindowPos(p.surf.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE); }
    }

    pub fn on_leave(&mut self, h: isize) {
        if self.layer_mouse(h, "leave", 0) { return; }
        if self.is_isle(h) { return self.island_leave(); }
        if h == self.dock.surf.hwnd.0 as isize {
            // 撤掉承接条、提顶或跨窗口切换也会产生离开消息。贴边时由 T_LEAVE 继续跟踪。
            let over = self.dock.cursor_over();
            if self.dock.drag.is_none() && !(self.cfg.autohide && over) { self.dock_left(); }
            if !over { self.dock.hover_mute = None; }
            self.dock.dirty = true;
            self.dock.armed = false;
            // 离开的消息可能晚到，别把另一块屏刚开始的计时取消了
            if !self.rest.iter().any(|v| v.dock.armed) { self.untimer(T_HOVER); }
            self.timer(T_LEAVE, 220);
        } else if h == self.bar.surf.hwnd.0 as isize {
            // 拖着的时候鼠标在外面也算
            if self.bar.hold.as_ref().is_some_and(|d| d.on) { return; }
            if !self.bar.cursor_over() {
                self.bar.mouse = false;
                self.bar.dirty = true;
            }
            self.bar.hover = None;
            if !self.bar.cursor_over() && !self.dock.cursor_over() { self.dock.hover_mute = None; }
            self.tray_hover(None);
            if !self.dock.armed && !self.rest.iter().any(|v| v.dock.armed) { self.untimer(T_HOVER); }
            self.timer(T_LEAVE, 220);
            self.draw_bar();
        } else if self.is_toast(h) {
            if let Some(p) = &mut self.toast { p.mouse = (-1.0, -1.0); }
            self.timer(T_TOAST, 2500);
        } else if self.is_pop(h) {
            if self.pop.as_ref().is_some_and(|p| p.grip.is_some() || p.apps_drag.as_ref().is_some_and(|d| d.on)) { return; }
            crate::settings::edge(h, None);
            self.untimer(T_APPS_TIP);
            if self.menu_sub_hwnd == h { self.cancel_menu_sub(); }
            if let Some(p) = &mut self.pop { p.mouse = (-1.0, -1.0); p.tip_key.clear(); p.tip_ready = false; }
            self.glance_sync();
            self.draw_pop();
            self.timer(T_LEAVE, 220);
        }
    }

    pub fn on_down(&mut self, h: isize, b: u8, x: i32, y: i32) {
        if self.layer_mouse(h, "down", b) { return; }
        if h == self.dock.surf.hwnd.0 as isize { return self.dock_down(b, x, y); }
        if h == self.dock.sensor.hwnd.0 as isize { self.wake_dock_from_sensor(x, y); return; }
        if h == self.bar.surf.hwnd.0 as isize { return self.bar_down(b, x, y, false); }
        if h == self.bar.sensor.hwnd.0 as isize { self.wake_bar_from_sensor(); return; }
        if self.is_isle(h) { return self.island_down(b, x, y); }
        let mut tray_start = None;
        let mut item_drag = None;
        let mut clear_tip = false;
        if let Some(p) = self.pop.as_mut().filter(|p| p.surf.hwnd.0 as isize == h) {
            p.mouse = p.surf.to_logical(x, y);
            if b == 0 { p.apps_drag_cancel = false; }
            if b == 0 && matches!(p.kind, Kind::Settings) { p.prefs_pressed = true; }
            if let (0, Kind::Fan(_), Some(Act::Kid(k))) = (b, &p.kind, p.hit_act()) { p.pull = Some(crate::fan::Pull::new(k, p.mouse)); unsafe { SetCapture(p.surf.hwnd); } return; }
            if matches!(p.kind, Kind::Apps) {
                clear_tip = true;
                p.tip_key.clear();
                p.tip_ready = false;
                let rail = self.apps_geo.borrow().rail.filter(|r| b == 0 && self.sub.is_none() && r.zone().has(p.mouse.0, p.mouse.1));
                if let Some(r) = rail {
                    p.grip = Some(r.grab(p.mouse.1));
                    unsafe { SetCapture(p.surf.hwnd); }
                    self.untimer(T_APPS_TIP);
                    return self.on_move(h, x, y);
                }
            }
            if let Some((r, a)) = p.hit().map(|i| p.hits[i].clone()) {
                if b == 0 && self.cfg.tray_drag && self.at.is_none() && matches!(p.kind, Kind::Tray) && p.tab == 0 {
                    if let Act::Tray(hw, u) = a {
                        tray_start = Some((hw, u, p.surf.hwnd, p.surf.x + x, p.surf.y + y));
                    }
                } else if b == 0 && matches!(p.kind, Kind::Apps) && !crate::launcher::naming(p) && crate::launcher::picking(p).is_none() && self.sub.is_none() {
                    let blocked = matches!(
                        a,
                        Act::Group(crate::launcher::Do::AddMenu(_) | crate::launcher::Do::ManageMenu(_) | crate::launcher::Do::New(_) | crate::launcher::Do::NameOk | crate::launcher::Do::NameCancel | crate::launcher::Do::NameFocus | crate::launcher::Do::CloseFolder | crate::launcher::Do::SetGroupView(_) | crate::launcher::Do::GroupStyleMenu)
                            | Act::AppsTab(_) | Act::AppsViews | Act::AppsSortMenu | Act::AppsFocus | Act::AppsClear | Act::AppsJump(_)
                    );
                    if !blocked {
                        let m = p.mouse;
                        let geo = self.apps_geo.borrow();
                        if geo.viewport.has(m.0, m.1) {
                            if let Some(cell) = geo.cells.iter().find(|c| c.rect.has(m.0, m.1)) {
                                item_drag = Some((cell.group.clone(), cell.target.clone(), cell.rows, cell.ic, cell.rect, m));
                            } else if self.cfg.groups.len() > 1 {
                                if let Some(sec) = geo.groups.iter().find(|s| !s.sidebar && s.header.w > 0.0 && s.header.has(m.0, m.1)) {
                                    p.apps_drag = Some(crate::launcher::AppsDrag {
                                        kind: crate::launcher::AppsDragKind::Group { name: sec.name.clone() },
                                        start: m, pos: m, grab: (m.0 - sec.header.x, m.1 - sec.header.y), on: false,
                                    });
                                    unsafe { SetCapture(p.surf.hwnd); }
                                }
                            }
                        } else if self.cfg.groups.len() > 1 {
                            if let Some(sec) = geo.groups.iter().find(|s| s.sidebar && s.header.has(m.0, m.1)) {
                                p.apps_drag = Some(crate::launcher::AppsDrag {
                                    kind: crate::launcher::AppsDragKind::Group { name: sec.name.clone() },
                                    start: m, pos: m, grab: (m.0 - sec.header.x, m.1 - sec.header.y), on: false,
                                });
                                unsafe { SetCapture(p.surf.hwnd); }
                            }
                        }
                    }
                } else if b == 0 && matches!(a, Act::Vol | Act::Bright | Act::CtlSlide(_) | Act::Slide(_) | Act::PlugSlide(_) | Act::UiSlide(_) | Act::PlugGrip(_) | Act::ModGrip(_) | Act::WinMove | Act::WinSize(_)) {
                    let mut c = POINT::default();
                    unsafe { let _ = GetCursorPos(&mut c); }
                    p.grab = (c.x - p.surf.x, c.y - p.surf.y);
                    if matches!(a, Act::WinSize(_)) { p.grab = (c.x, c.y); }
                    let (k, o) = (self.scale, (self.screen.left, self.screen.top));
                    p.base = R::new((p.surf.x - o.0) as f32 / k + M, (p.surf.y - o.1) as f32 / k + M, p.surf.w as f32 / k - 2.0 * M, p.surf.h as f32 / k - 2.0 * M);
                    if let Act::PlugGrip(id) = &a { p.carry = Some(crate::glide::Carry::new(id, p.mouse)); }
                    if let Act::ModGrip(m) = &a { p.carry = Some(crate::glide::Carry::new(&crate::settings::mod_key(*m), p.mouse)); p.base = R::new(p.mouse.0, p.mouse.1, 0.0, 0.0); }
                    p.drag = Some((r, a));
                    unsafe { SetCapture(p.surf.hwnd); }
                    self.on_move(h, x, y);
                }
            }
        }
        if clear_tip { self.untimer(T_APPS_TIP); }
        if let Some((group, target, rows, ic, rect, m)) = item_drag {
            if let Some(item) = self.apps_all().into_iter().find(|i| i.target == target) {
                if let Some(p) = self.pop.as_mut().filter(|p| p.surf.hwnd.0 as isize == h) {
                    p.apps_drag = Some(crate::launcher::AppsDrag {
                        kind: crate::launcher::AppsDragKind::Item { group, item, rows, ic, size: (rect.w, rect.h) },
                        start: m, pos: m, grab: (m.0 - rect.x, m.1 - rect.y), on: false,
                    });
                    unsafe { SetCapture(p.surf.hwnd); }
                }
            }
        }
        if let Some((hw, u, cap, sx, sy)) = tray_start {
            self.tray_drag_start(hw, u, crate::bar::TrayFrom::Pop, cap, sx, sy);
        }
    }

    pub fn on_up(&mut self, h: isize, b: u8, x: i32, y: i32) {
        if self.layer_mouse(h, "up", b) { return; }
        if !self.away() && self.tray_drag_up(h, b, x, y) { return; }
        if h == self.dock.desk_l.hwnd.0 as isize || h == self.dock.desk_r.hwnd.0 as isize {
            if b == 0 { self.close_pop(); tasks::keys(&[VK_LWIN, VK_D]); }
            else if b == 1 {
                let mut pt = POINT::default();
                unsafe { let _ = GetCursorPos(&mut pt); }
                let at = At::Point((pt.x - self.screen.left) as f32 / self.scale, (pt.y - self.screen.top) as f32 / self.scale);
                self.open(Kind::Menu(self.dock_self_menu()), at);
            }
            return;
        }
        if h == self.dock.surf.hwnd.0 as isize { return self.dock_up(b, x, y); }
        if h == self.bar.surf.hwnd.0 as isize { return self.bar_up(b, x, y); }
        if self.is_isle(h) { return self.island_up(b, x, y); }
        let toast = self.is_toast(h);
        let Some(p) = (if toast { self.toast.as_mut() } else if self.is_pop(h) { self.pop.as_mut() } else { None }) else { return };
        if !accept_up(&p.kind, b, &mut p.prefs_pressed, p.drag.is_some()) { return; }
        p.mouse = p.surf.to_logical(x, y);
        (p.glance, p.glancing) = (None, 0);
        if let Some(q) = p.pull.take() {
            unsafe { let _ = ReleaseCapture(); }
            if q.on { return self.pull_drop(&q.key, x, y); }
        }
        if !toast && p.grip.is_some() {
            if b == 0 { self.grip_drop(); }
            return;
        }
        if !toast && b == 0 {
            if let Some(d) = p.apps_drag.take() {
                unsafe { let _ = ReleaseCapture(); }
                if d.on { return self.commit_apps_drag(d); }
            }
            if std::mem::take(&mut p.apps_drag_cancel) { return; }
        }
        if let Some((_, a)) = p.drag.take() {
            if let Some(c) = &mut p.carry { c.release(); }
            unsafe { let _ = ReleaseCapture(); }
            if let Act::ModGrip(m) = a { return self.mod_drop(m, x, y); }
            if let Act::UiSlide(k) = a { return self.panel_slid(&k); }
            if let Act::PlugSlide(k) = a { return self.plug_slid(&k); }
            if matches!(a, Act::Slide(_) | Act::PlugGrip(_)) { let c = self.cfg.clone(); self.apply(&c); return; }
            if matches!(a, Act::WinSize(_)) { self.save_cfg(); }
            // 松手才告诉插件，拖的时候只在这边跟手
            if let Act::CtlSlide(id) = &a {
                let e = self.plugins.list.iter().find(|p| p.id == *id).and_then(|p| p.ctl.clone());
                if let Some(e) = e { self.plugins.act(self.ctl, id, if e.act.is_empty() { "control" } else { &e.act }, &e.value); }
            }
            return self.draw_pop();
        }
        let is_apps = !toast && matches!(p.kind, Kind::Apps);
        let m = p.mouse;
        let a = p.hit().map(|i| p.hits[i].1.clone());
        if p.focus.is_some() && !matches!(&a, Some(Act::PlugFocus(k) | Act::PlugFieldDrop(k)) if Some(k) == p.focus.as_ref()) { self.commit(); }
        if is_apps && b == 1 {
            if let Some(p) = &mut self.pop { p.tip_key.clear(); p.tip_ready = false; }
            self.untimer(T_APPS_TIP);
            if a.is_none() || matches!(&a, Some(Act::Keys(v)) if v.is_empty()) {
                let own_blank = {
                    let g = self.apps_geo.borrow();
                    g.own_tab && g.viewport.has(m.0, m.1)
                };
                if own_blank { return self.run(Act::Group(crate::launcher::Do::BlankMenu)); }
            }
        }
        let Some(a) = a else { return };
        if toast {
            let own = matches!(&self.toast, Some(Popup { kind: Kind::Toast(n), .. }) if n.plug().is_some());
            self.toast = None;
            // 应用的通知移除后会接着弹下一条，插件的没有这一步
            if own { self.timer(T_TOAST, 300); } else { self.untimer(T_TOAST); }
        }
        match (b, a) {
            (0, a) => self.run(a),
            (1, Act::Tray(hw, u)) => self.tray_pop_rclick(hw, u),
            (1, Act::Kid(k)) => self.kid_menu(&k, x, y),
            (1, Act::Group(crate::launcher::Do::Menu(n) | crate::launcher::Do::AddMenu(n) | crate::launcher::Do::ManageMenu(n) | crate::launcher::Do::Fold(n) | crate::launcher::Do::OpenFolder(n))) => self.run(Act::Group(crate::launcher::Do::Menu(n))),
            (1, Act::Tab(_)) if is_apps => {
                let gname = self.apps_geo.borrow().groups.iter().find(|s| s.sidebar && s.header.has(m.0, m.1)).map(|s| s.name.clone());
                if let Some(n) = gname { self.run(Act::Group(crate::launcher::Do::Menu(n))); }
            }
            (1, Act::App(t)) => {
                let n = self.apps_all().iter().find(|a| a.target == t).map(|a| a.name.clone()).unwrap_or_default();
                let mut own = vec![mi(t!("group.to"), Act::Group(crate::launcher::Do::To(t.clone()))).hint("›")];
                own.extend(self.cfg.groups.iter().filter(|g| g.items.contains(&t)).map(|g| mi(&t!("group.take", shorten(&g.name, 20)), Act::Group(crate::launcher::Do::Take(g.name.clone(), t.clone())))));
                let key = tasks::target_key(&t);
                let pinned = flat(&self.dock.items).any(|i| i.pinned && (i.target == t || i.key == key));
                // 分组里的文件：没有管理员运行、分类这些
                if !t.starts_with(crate::launcher::PREFIX) && self.cfg.groups.iter().any(|g| g.items.contains(&t)) {
                    let mut m = vec![];
                    if !n.is_empty() { m.push(head(&shorten(&n, 36))); }
                    m.extend([mi(t!("menu.open"), Act::App(t.clone())), mi(t!("menu.reveal"), Act::Launch("explorer.exe".into(), format!("/select,\"{t}\""))), sep()]);
                    if pinned { m.push(mi(t!("menu.unpin"), Act::Unpin(key))); } else if !t.starts_with("\\\\") && crate::dock::can_pin(&t) { m.push(mi(t!("menu.pin"), Act::PinApp(n, t.clone()))); }
                    m.push(mi(t!("menu.icon"), Act::PickIcon(t.clone())));
                    if self.cfg.image(&t).is_some() { m.push(mi(t!("menu.icon.reset"), Act::ClearIcon(t.clone()))); }
                    m.push(sep());
                    m.extend(own);
                    return self.open_sub(m, x, y);
                }
                let mut m = vec![];
                if !n.is_empty() { m.push(head(&shorten(&n, 36))); }
                m.extend([
                    mi(t!("menu.open"), Act::App(t.clone())), mi(t!("menu.admin"), Act::Launch(format!("runas:{t}"), String::new())),
                ]);
                if let Some(loc) = tasks::reveal_path(&t) {
                    m.push(mi(t!("menu.open_location"), Act::Launch("explorer.exe".into(), format!("/select,\"{loc}\""))));
                }
                m.extend([
                    sep(),
                    if pinned { mi(t!("menu.unpin"), Act::Unpin(key)) } else { mi(t!("menu.pin"), Act::PinApp(n, t.clone())) },
                    mi(t!("menu.kind"), Act::KindMenu(t.clone())).hint("›"),
                ]);
                m.extend(own);
                m.push(mi(t!("menu.icon"), Act::PickIcon(t.clone())));
                if self.cfg.image(&t).is_some() { m.push(mi(t!("menu.icon.reset"), Act::ClearIcon(t.clone()))); }
                m.extend([sep(), mi(t!("menu.apps.hide"), Act::AppsHide(t))]);
                self.open_sub(m, x, y);
            }
            (1, a @ (Act::NoteOpen(..) | Act::NoteGroup(_))) if !toast => {
                let list = notify::LIST.lock().unwrap().clone();
                let n = match &a { Act::NoteOpen(id, _) => list.iter().find(|n| n.id == *id), Act::NoteGroup(k) => list.iter().find(|n| crate::center::group_key(n) == k), _ => None };
                let Some(n) = n else { return };
                let key = crate::center::group_key(n).to_string();
                let ids: Vec<u32> = list.iter().filter(|x| crate::center::group_key(x) == key).map(|x| x.id).collect();
                let m = vec![
                    head(&shorten(&n.app, 30)), mi(t!("menu.app.open"), Act::NoteOpen(n.id, n.aumid.clone())), mi(t!("menu.note.clear"), Act::NoteDel(n.id)), mi(&t!("menu.note.clear_app", ids.len()), Act::NoteDelMany(ids)), sep(),
                    mi(t!("menu.note.mute"), Act::NoteMute(key.clone())).check(self.cfg.mutes.contains(&key)), mi(t!("menu.note.system"), l("ms-settings:notifications")),
                ];
                self.open_sub(m, x, y);
            }
            (2, Act::Activate(h)) => self.run(Act::CloseWin(h)),
            _ => {}
        }
    }

    fn slide(&mut self, a: &Act, v: f32) {
        match a {
            Act::Vol => {
                if let Some(x) = &self.audio { x.set(v); }
                self.st.vol = Some((v, false));
            }
            Act::Bright => {
                sys::set_brightness(v);
                if let Some(i) = app::INFO.lock().unwrap().as_mut() { i.bright = Some(v); }
            }
            Act::Slide(k) => {
                let Some((x, lo, hi)) = self.cfg.num(k) else { return };
                let step = if hi - lo > 3.0 { 1.0 } else { 0.05 };
                let n = ((lo + v * (hi - lo)) / step).round() * step;
                // 值没变就不重绘，拖动更省 CPU
                if (*x - n).abs() < 0.001 { return; }
                *x = (n * 100.0).round() / 100.0;
                (self.g.alpha, self.g.blur) = (self.cfg.alpha, self.cfg.blur);
                self.each(|a| { a.layout_dock(); a.draw_bar(); });
                if k.starts_with("group_") || k.starts_with("apps_") {
                    if matches!(self.prefs, Some(Popup { kind: Kind::Apps, .. })) {
                        self.in_prefs(|a| a.draw_pop());
                    }
                    self.each(|a| if matches!(a.pop, Some(Popup { kind: Kind::Apps, .. })) { a.draw_pop(); });
                }
            }
            Act::PlugSlide(k) => self.plug_slide(k, v),
            Act::CtlSlide(id) => if let Some(e) = self.plugins.list.iter_mut().find(|p| p.id == *id).and_then(|p| p.ctl.as_mut()) { e.value = format!("{:.0}", v * 100.0); },
            Act::UiSlide(k) => self.panel_slide(k, v),
            Act::ModGrip(m) => return self.mod_drag(*m),
            // 这里只排先后，画面等下一帧
            Act::PlugGrip(id) => {
                let Some(p) = &mut self.pop else { return };
                let (m, Some(c)) = (p.mouse, &mut p.carry) else { return };
                c.nudge(m);
                let Some(n) = c.nth() else { return };
                let row = self.plugins.row(id);
                let Some(w) = self.plugins.list.iter().find(|p| p.id == *id).map(|p| p.place) else { return };
                let ids = self.plugins.lineup(&self.cfg.plug_line(), w);
                if ids.len() != row.len() { return; }
                if let Some(to) = ids.get(n.min(ids.len().max(1) - 1)).map(|i| self.plugins.list[*i].id.clone()).filter(|t| t != id) { self.plug_move(id, &to); self.draw_bars(); }
                return;
            }
            _ => {}
        }
        self.draw_pop();
    }

    pub fn pop_wheel(&mut self, d: i32) {
        let folder_active = self.pop.as_ref().is_some_and(|p| self.apps_folder_active(p));
        let mut clear_tip = false;
        if let Some(p) = &mut self.pop {
            // 日历：滚轮翻月
            if matches!(p.kind, Kind::Clock) { p.month -= d.signum(); return self.draw_pop(); }
            if matches!(p.kind, Kind::Apps) { clear_tip = true; p.tip_key.clear(); p.tip_ready = false; }
            // macOS 15 全屏启动台：滚轮整页翻页
            if matches!(p.kind, Kind::Apps) && self.apps_as.unwrap_or(self.cfg.apps_view) == 2 {
                let mp = p.max as usize;
                if mp > 0 {
                    if d < 0 { p.tab = (p.tab + 1).min(mp); } else if d > 0 { p.tab = p.tab.saturating_sub(1); }
                }
                p.scroll = 0.0;
                return self.draw_pop();
            }
            let step = 80.0;
            // 设置窗口平滑滚过去
            if matches!(p.kind, Kind::Settings) {
                let to = self.glide.wheel.get().unwrap_or(p.scroll) - d as f32 / 120.0 * step;
                return self.glide.wheel.set(Some(to.clamp(0.0, p.max)));
            }
            if folder_active {
                p.folder_scroll = (p.folder_scroll - d as f32 / 120.0 * step).clamp(0.0, p.folder_max);
            } else {
                p.scroll = (p.scroll - d as f32 / 120.0 * step).clamp(0.0, p.max);
            }
        }
        if clear_tip { self.untimer(T_APPS_TIP); }
        self.draw_pop();
    }

    pub fn pop_key(&mut self, k: u16) {
        clear_space_ate();
        let (panel_live, stale, sel_act, esc_act) = (self.panel_input_live().is_some(), self.panel_stale(), self.panel_sel_act(), self.panel_esc_act());
        let opt_sel = sel_act.is_some();
        let Some(p) = &mut self.pop else { return };
        match (VIRTUAL_KEY(k), &p.kind) {
            (VK_RETURN, Kind::Settings) if p.focus.as_deref() == Some(crate::settings::FIND) => { if !p.found.is_empty() { let i = p.sel; self.commit(); self.setting(Act::Jump(i)); } }
            (VK_ESCAPE, Kind::Settings) if p.focus.as_deref() == Some(crate::settings::FIND) => { p.unfind(); p.scroll = 0.0; self.commit(); }
            (VK_DOWN | VK_UP, Kind::Settings) if p.finding && !p.found.is_empty() => {
                let n = p.found.len();
                p.sel = if k == VK_DOWN.0 { (p.sel + 1).min(n - 1) } else { p.sel.saturating_sub(1) };
                self.find_show();
            }
            (VK_RETURN, Kind::Settings) if p.focus.as_deref() == Some(crate::feedback::FOCUS) => self.edit(|s| s.push('\n')),
            (VK_BACK, Kind::Settings) => self.edit(|s| { s.pop(); }),
            (VK_RETURN | VK_ESCAPE, Kind::Settings) => self.commit(),
            // 输入框处于全选时，按左右方向键取消全选保留原文字
            (VK_LEFT | VK_RIGHT, Kind::Apps) if p.sel_all => { p.sel_all = false; self.draw_pop(); }
            // 应用面板方向键导航（非起名输入模式）
            (VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN, Kind::Apps) if !crate::launcher::naming(p) => self.apps_nav_key(k),
            // 正在给分组勾选应用：方向键选中时回车切换该项，否则勾选搜到的第一个，没在搜索就是选完了
            (VK_RETURN, Kind::Apps) if crate::launcher::picking(p).is_some() => {
                if p.sel > 0 {
                    let act = self.apps_geo.borrow().nav.get(p.sel - 1).map(|n| n.act.clone());
                    if let Some(a) = act { return self.run(a); }
                }
                let (n, q) = (crate::launcher::picking(p).unwrap_or("").to_string(), std::mem::take(&mut p.query));
                p.sel_all = false;
                if q.trim().is_empty() { return self.group_do(crate::launcher::Do::Done); }
                (p.scroll, p.sel) = (0.0, 0);
                match self.pick_first(&q) { Some(t) => self.group_do(crate::launcher::Do::Put(n, t)), None => self.draw_pop() }
            }
            (VK_ESCAPE, Kind::Apps) if crate::launcher::picking(p).is_some() && !p.query.is_empty() => { p.query.clear(); (p.scroll, p.sel, p.sel_all) = (0.0, 0, false); self.draw_pop(); }
            // 正在给分组起名
            (VK_ESCAPE, Kind::Apps) if p.page.is_some() => { p.page = None; p.query.clear(); (p.sel, p.sel_all) = (0, false); self.draw_pop(); self.apps_focus(); }
            (VK_RETURN, Kind::Apps) if p.page.is_some() => self.group_named(),
            (VK_ESCAPE, Kind::Apps) if p.folder.is_some() => { p.folder = None; p.folder_scroll = 0.0; p.folder_max = 0.0; p.sel = 0; self.draw_pop(); }
            (VK_ESCAPE, Kind::Apps) if !p.query.is_empty() => { p.query.clear(); p.tab = 0; (p.scroll, p.sel, p.sel_all) = (0.0, 0, false); self.draw_pop(); }
            (VK_LEFT, Kind::Apps) if self.apps_as.unwrap_or(self.cfg.apps_view) == 2 && p.query.is_empty() && p.folder.is_none() && crate::launcher::picking(p).is_none() && p.page.is_none() => { p.tab = p.tab.saturating_sub(1); self.draw_pop(); }
            (VK_RIGHT, Kind::Apps) if self.apps_as.unwrap_or(self.cfg.apps_view) == 2 && p.query.is_empty() && p.folder.is_none() && crate::launcher::picking(p).is_none() && p.page.is_none() => { let mp = p.max as usize; p.tab = (p.tab + 1).min(mp); self.draw_pop(); }
            (VK_ESCAPE, Kind::Panel(_)) if panel_live && esc_act.is_some() => {
                if let Some(a) = esc_act { return self.panel_set(&a, ""); }
            }
            (VK_ESCAPE, Kind::Panel(_)) if panel_live && !p.query.is_empty() => {
                p.query.clear();
                let picked = p.sel > 0;
                (p.scroll, p.sel, p.sel_all) = (0.0, 0, false);
                if let Some(a) = sel_act.filter(|_| picked) { self.panel_set_ex(&a, "", false); }
                self.panel_input_send_now();
                self.draw_pop();
                self.apps_focus();
            }
            (VK_LEFT | VK_RIGHT, Kind::Panel(_)) if panel_live && p.sel_all => {
                p.sel_all = false;
                self.draw_pop();
            }
            (VK_BACK, Kind::Panel(_)) => {
                if p.sel_all { p.query.clear(); p.sel_all = false; } else { p.query.pop(); }
                if panel_live {
                    let picked = p.sel > 0;
                    (p.scroll, p.sel) = (0.0, 0);
                    if let Some(a) = sel_act.filter(|_| picked) { self.panel_set_ex(&a, "", false); }
                    self.panel_input_queue();
                }
                self.draw_pop();
                self.apps_focus();
            }
            (VK_DOWN | VK_UP, Kind::Panel(_)) if panel_live => {
                let (next, sel_payload, bounds) = {
                    let nav = self.panel_nav.borrow();
                    let n = nav.len();
                    if n == 0 { return; }
                    let next = crate::panel::step_nav(p.sel, n, k == VK_DOWN.0, opt_sel);
                    let payload = if next == 0 { String::new() } else { match nav[next - 1].preview.as_ref() { Some(Act::Ui(s)) => s.clone(), _ => String::new() } };
                    let bounds = (next > 0).then(|| (nav[next - 1].y_top, nav[next - 1].y_bot));
                    (next, payload, bounds)
                };
                p.sel = next;
                if let Some((yt, yb)) = bounds {
                    p.mouse = (-1.0, -1.0);
                    p.skip_move = Some(crate::dock::cursor_pt());
                    // 自动滚到选中行可见，并夹紧到可滚范围
                    let vh = (p.surf.h as f32 / self.scale - 2.0 * M - 20.0).max(60.0);
                    if yt < p.scroll { p.scroll = yt.max(0.0); }
                    else if yb > p.scroll + vh { p.scroll = (yb - vh).max(0.0); }
                    p.scroll = p.scroll.clamp(0.0, p.max.max(0.0));
                } else {
                    p.scroll = 0.0;
                }
                if let Some(a) = sel_act { self.panel_set(&a, &sel_payload); } else { self.draw_pop(); }
            }
            (VK_SPACE, Kind::Panel(_)) if panel_live && opt_sel && p.sel > 0 => {
                let plain = unsafe { GetKeyState(VK_CONTROL.0 as i32) >= 0 && GetKeyState(VK_MENU.0 as i32) >= 0 && GetKeyState(VK_SHIFT.0 as i32) >= 0 };
                if plain {
                    let prev = self.panel_nav.borrow().get(p.sel - 1).and_then(|n| n.preview.clone());
                    if let Some(a) = prev {
                        let hw = p.surf.hwnd.0 as isize;
                        SPACE_ATE.with(|b| b.set(Some(hw)));
                        return self.run(a);
                    }
                }
            }
            (VK_RETURN, Kind::Panel(_)) => {
                // 要先选行的面板：没选中时回车是提交输入框，不去动看不出选中的首行
                if panel_live && !(opt_sel && p.sel == 0) {
                    if p.sel == 0 && stale {
                        if self.panel_in.is_some() { self.panel_input_send_now(); self.draw_pop(); }
                        return;
                    }
                    let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 };
                    let idx = if p.sel > 0 { p.sel - 1 } else { 0 };
                    let (has_row, picked) = {
                        let nav = self.panel_nav.borrow();
                        (nav.get(idx).is_some(), nav.get(idx).and_then(|n| if shift { n.aux.clone() } else { Some(n.act.clone()) }))
                    };
                    if let Some(a) = picked { return self.run(a); }
                    if shift && has_row { return; }
                    if !p.query.trim().is_empty() { if let Some(a) = self.panel_input() { self.panel_act(&a); } }
                } else if !p.query.trim().is_empty() {
                    if let Some(a) = self.panel_input() { self.panel_act(&a); }
                }
            }
            (VK_ESCAPE, Kind::Wifi) if p.page.is_some() => { p.page = None; p.query.clear(); self.draw_pop(); }
            (VK_BACK, Kind::Wifi) => { p.query.pop(); self.draw_pop(); }
            (VK_RETURN, Kind::Wifi) => self.wifi_do(&crate::wifi::Do::Join),
            (VK_ESCAPE | VK_LEFT, Kind::Menu(_)) if p.child.is_some() => {
                if p.child.as_deref().is_some_and(|c| c.child.is_none()) {
                    p.child = None;
                    p.child_at = None;
                    self.cancel_menu_sub();
                    self.draw_pop();
                } else if let Some(parent_h) = p.deepest_parent_hwnd() {
                    self.in_pop_child(parent_h, |a| {
                        if let Some(p) = &mut a.pop { p.child = None; p.child_at = None; }
                        a.cancel_menu_sub();
                        a.draw_pop();
                    });
                }
            }
            (VK_DOWN | VK_UP | VK_RIGHT | VK_RETURN, Kind::Menu(_)) if p.child.is_some() => {
                let leaf_h = p.deepest_hwnd();
                self.in_pop_child(leaf_h, |a| a.pop_key(k));
            }
            (VK_RIGHT, Kind::Menu(v)) if p.child.is_none() => {
                if let Some(a) = p.sel.checked_sub(1).and_then(|i| v.get(i)).map(|i| i.act.clone()) {
                    self.cascade_current(&a, true);
                }
            }
            (VK_ESCAPE, _) => self.close_pop(),
            (VK_BACK, Kind::Apps) => {
                let is_naming = crate::launcher::naming(p);
                if p.sel_all { p.query.clear(); p.sel_all = false; } else { p.query.pop(); }
                if !is_naming { p.scroll = 0.0; if self.apps_as.unwrap_or(self.cfg.apps_view) == 2 { p.tab = 0; } }
                p.sel = 0;
                self.draw_pop();
                if is_naming { self.apps_focus(); }
            }
            (VK_RETURN, Kind::Apps) => {
                if p.sel > 0 {
                    let act = self.apps_geo.borrow().nav.get(p.sel - 1).map(|n| n.act.clone());
                    if let Some(a) = act { return self.run(a); }
                }
                let in_folder = self.pop.as_ref().is_some_and(|p| self.apps_folder_active(p));
                if in_folder {
                    let act = self.apps_geo.borrow().nav.first().map(|n| n.act.clone());
                    if let Some(a) = act { self.run(a); }
                    return;
                }
                let q = self.pop.as_ref().map(|p| p.query.clone()).unwrap_or_default();
                if let Some(t) = self.apps_first(&q) { return self.run(Act::App(t)); }
                // 没有应用，只有插件的结果
                let act = self.apps_geo.borrow().nav.first().map(|n| n.act.clone()).filter(|_| !q.trim().is_empty());
                if let Some(a) = act { self.run(a); }
            }
            (VK_DOWN | VK_UP, Kind::Menu(v)) => {
                let ok: Vec<usize> = v.iter().enumerate().filter(|i| i.1.kind == 0 && i.1.on).map(|i| i.0 + 1).collect();
                if ok.is_empty() { return; }
                let i = ok.iter().position(|x| *x == p.sel);
                let n = ok.len();
                p.sel = ok[match (i, k == VK_DOWN.0) { (None, true) => 0, (None, false) => n - 1, (Some(i), true) => (i + 1) % n, (Some(i), false) => (i + n - 1) % n }];
                p.mouse = (-1.0, -1.0);
                self.draw_pop();
            }
            (VK_RETURN, Kind::Menu(v)) => if let Some(a) = p.sel.checked_sub(1).and_then(|i| v.get(i)).map(|i| i.act.clone()) { self.run(a) },
            _ => {}
        }
    }
    pub fn pop_char(&mut self, c: u16) {
        if matches!(self.pop, Some(Popup { kind: Kind::Settings, .. })) {
            // Ctrl+F 搜索，Ctrl+V 粘贴
            if c == 6 { return self.setting(Act::PlugFocus(crate::settings::FIND.into())); }
            if c == 22 { let bug = self.pop.as_ref().is_some_and(|p| p.focus.as_deref() == Some(crate::feedback::FOCUS)); let t = if bug { tasks::clip_all() } else { tasks::clip_text() }; self.edit(|s| s.push_str(&t)); }
            else if c >= 32 && c != 127 { if let Some(c) = char::from_u32(c as u32) { self.edit(|s| s.push(c)); } }
            return;
        }
        if (c < 32 && c != 22 && c != 1 && c != 3) || c == 127 { return; }
        if matches!(self.pop, Some(Popup { kind: Kind::Wifi, .. })) { return self.wifi_type(c); }
        let typing = self.panel_input().is_some();
        let live_panel = typing && self.panel_input_live().is_some();
        let stale = live_panel && self.panel_stale();
        let sel_act = self.panel_sel_act().filter(|_| live_panel);
        let opt_sel = sel_act.is_some();
        if let Some(p) = &mut self.pop {
            if matches!(p.kind, Kind::Apps) {
                if c == 3 { return; }
                if c == 1 {
                    p.sel_all = !p.query.is_empty();
                    self.draw_pop();
                    return;
                }
                let is_naming = crate::launcher::naming(p);
                if p.sel_all { p.query.clear(); p.sel_all = false; }
                if c == 22 { p.query += &tasks::clip_text(); } else if let Some(c) = char::from_u32(c as u32) { p.query.push(c); }
                if !is_naming {
                    p.scroll = 0.0;
                    if crate::launcher::picking(p).is_none() { p.folder = None; p.folder_scroll = 0.0; p.folder_max = 0.0; }
                }
                p.sel = 0;
                self.draw_pop();
                self.apps_focus();
            } else if typing {
                if c == 32 {
                    let hw = p.surf.hwnd.0 as isize;
                    if SPACE_ATE.with(|b| if b.get() == Some(hw) { b.set(None); true } else { false }) { return; }
                }
                if c == 1 {
                    if live_panel { p.sel_all = !p.query.is_empty(); self.draw_pop(); }
                    return;
                }
                if c == 3 {
                    if live_panel {
                        if p.sel_all && !p.query.is_empty() {
                            tasks::copy_text(&p.query);
                        } else if p.sel > 0 || !stale && !opt_sel {
                            let idx = if p.sel > 0 { p.sel - 1 } else { 0 };
                            let copy = self.panel_nav.borrow().get(idx).map(|n| n.copy.clone()).unwrap_or_default();
                            if !copy.is_empty() { tasks::copy_text(&copy); }
                        }
                    }
                    return;
                }
                if p.sel_all { p.query.clear(); p.sel_all = false; }
                if c == 22 { p.query += &tasks::clip_text(); } else if let Some(c) = char::from_u32(c as u32) { p.query.push(c); }
                if live_panel {
                    let picked = p.sel > 0;
                    (p.scroll, p.sel) = (0.0, 0);
                    if let Some(a) = sel_act.filter(|_| picked) { self.panel_set_ex(&a, "", false); }
                    self.panel_input_queue();
                }
                self.draw_pop();
                self.apps_focus();
            }
        }
    }

    pub fn run(&mut self, a: Act) {
        // 留在面板内的操作
        match &a {
            Act::Vol | Act::Bright | Act::CtlSlide(_) | Act::Slide(_) | Act::PlugSlide(_) | Act::UiSlide(_) | Act::PlugGrip(_) | Act::ModGrip(_) | Act::WinMove | Act::WinSize(_) | Act::None => return,
            Act::Bug(k) => { crate::feedback::act(*k, &self.cfg); return self.draw_pop(); }
            Act::Update(k) => return self.update_do(*k, true),
            // 自己的更新横幅，不在系统的通知列表里
            Act::NoteOpen(i, _) if crate::update::own_note(*i) => return self.update_open(*i),
            Act::PlugPage(_) if !matches!(self.pop, Some(Popup { kind: Kind::Settings, .. })) => { self.close_pop(); self.open_prefs(); return self.in_prefs(|s| s.setting(a)); }
            Act::Ui(x) => { let x = x.clone(); return self.panel_act(&x); }
            Act::PlugCtl(id) => {
                let id = id.clone();
                if let Some(click) = self.plugins.list.iter().find(|p| p.id == id && p.js.is_empty() && !p.click.is_empty()).map(|p| p.click.clone()) {
                    self.close_pop();
                    if !self.trigger_custom_action(&click, None) {
                        tasks::launch(click.strip_prefix("open:").unwrap_or(&click).trim(), "");
                    }
                    return;
                }
                let e = self.plugins.list.iter_mut().find(|p| p.id == id).and_then(|p| p.ctl.as_mut());
                // 开关先亮起来，插件随后会给出真正的状态
                let (act, t) = match e { Some(e) => { if let Some(on) = &mut e.on { *on = !*on; } (e.act.clone(), e.on.map_or("", |on| if on { "1" } else { "0" })) } None => (String::new(), "") };
                self.plugins.act(self.ctl, &id, if act.is_empty() { "control" } else { &act }, t);
                return self.draw_pop();
            }
            Act::UiSet(x, v) => {
                let (x, v) = (x.clone(), v.clone());
                if matches!(self.pop, Some(Popup { kind: Kind::Menu(_), .. })) {
                    self.close_pop_ex(false);
                    std::mem::swap(&mut self.pop, &mut self.sub);
                    self.panel_set_ex(&x, &v, false);
                    std::mem::swap(&mut self.pop, &mut self.sub);
                    return;
                }
                return self.panel_set(&x, &v);
            }
            Act::UiDrop(act, opts, cur) => {
                let Some(p) = &self.pop else { return };
                let r = p.hit().map(|i| p.hits[i].0).unwrap_or_default();
                let at = At::Point(
                    (p.surf.x - self.screen.left) as f32 / self.scale + r.x,
                    (p.surf.y - self.screen.top) as f32 / self.scale + r.y + r.h + 4.0,
                );
                let v = opts.iter().map(|opt| mi(opt, Act::UiSet(act.clone(), opt.clone())).check(opt == cur)).collect();
                return self.open_sub_at(v, at);
            }
            Act::UiAt(x, r, k) => {
                let m = self.pop.as_ref().map_or((0.0, 0.0), |p| p.mouse);
                let (x, v) = (x.clone(), format!("{:.0},{:.0}", (m.0 - r.x) / k, (m.1 - r.y) / k));
                return self.panel_set(&x, &v);
            }
            // 没有面板的插件只收起提醒；面板已经开着就不动
            Act::PlugOpen(id) => {
                let id = id.clone();
                if self.plugins.list.iter().any(|p| p.id == id && !p.panel.is_empty()) && self.on_pop(|a| a.panel_id()).as_ref() != Some(&id) { self.open_plugin(&id); }
                return;
            }
            Act::Mute => { if let (Some(x), Some((_, m))) = (&self.audio, self.st.vol) { x.mute(!m); } return; }
            Act::Wifi | Act::Bt => {
                let wifi = matches!(a, Act::Wifi);
                let cur = app::INFO.lock().unwrap().as_ref().and_then(|i| if wifi { i.wifi } else { i.bt });
                if let Some(c) = cur { self.bg(move || sys::set_radio(wifi, !c)); }
                return;
            }
            Act::Wlan(d) => { let d = d.clone(); return self.wifi_do(&d); }
            Act::Dark => { if matches!(self.pop, Some(Popup { kind: Kind::Menu(_), .. })) { self.close_pop(); } sys::set_dark(!sys::dark()); return; }
            Act::Output(id) => { sys::set_output(id); return; }
            Act::Media(c) => { let c = *c; if matches!(self.pop, Some(Popup { kind: Kind::Menu(_), .. })) { self.close_pop(); } self.bg(move || sys::media_cmd(c)); return; }
            Act::NoteDel(i) if !matches!(self.pop, Some(Popup { kind: Kind::Menu(_), .. })) => { notify::send(notify::Cmd::Remove(*i)); return; }
            Act::NoteDelMany(v) if !matches!(self.pop, Some(Popup { kind: Kind::Menu(_), .. })) => { notify::send(notify::Cmd::RemoveMany(v.clone())); return; }
            Act::NoteGroup(k) => { if !self.note_open.remove(k) { self.note_open.insert(k.clone()); } return self.draw_pop(); }
            Act::AppsTab(i) => {
                self.cfg.apps_tab = *i;
                self.cfg.save();
                if let Some(p) = &mut self.pop { p.page = None; p.folder = None; p.folder_scroll = 0.0; p.folder_max = 0.0; p.query.clear(); (p.scroll, p.sel, p.sel_all) = (0.0, 0, false); p.tip_key.clear(); p.tip_ready = false; }
                self.untimer(T_APPS_TIP);
                return self.draw_pop();
            }
            Act::TrayEdit => { if let Some(p) = &mut self.pop { p.tab ^= 1; } return self.draw_pop(); }
            Act::TrayKeep(..) | Act::TrayAuto => {
                if let Act::TrayKeep(k, on) = &a { self.cfg.set_tray_keep(k, *on); } else { self.cfg.trays.clear(); self.cfg.tray_order.clear(); }
                if matches!(self.pop, Some(Popup { kind: Kind::Menu(_), .. })) { self.close_pop(); }
                self.cfg.save();
                self.draw_bars();
                self.draw_prefs();
                return self.draw_pop();
            }
            Act::Group(d) => {
                let d = d.clone();
                // 从右键菜单里点的：先收起菜单，面板留着（To / SortMenu 是展开下一级）
                if matches!(self.pop, Some(Popup { kind: Kind::Menu(_), .. })) && !matches!(d, crate::launcher::Do::To(_) | crate::launcher::Do::SortMenu(_)) { self.close_pop(); }
                return self.group_do(d);
            }
            Act::AppsJump(y) => { if let Some(p) = &mut self.pop { p.scroll = *y; } return self.draw_pop(); }
            Act::AppsFocus => {
                let mut redraw = false;
                let cancel_inline = self.pop.as_ref().is_some_and(|p| crate::launcher::naming(p) && !self.search_is_naming(p));
                if let Some(p) = &mut self.pop {
                    if cancel_inline {
                        p.page = None;
                        p.query.clear();
                        p.sel_all = false;
                        redraw = true;
                    } else if p.sel_all {
                        p.sel_all = false;
                        redraw = true;
                    }
                    unsafe { let _ = SetForegroundWindow(p.surf.hwnd); let _ = SetFocus(Some(p.surf.hwnd)); }
                }
                if redraw { self.draw_pop(); }
                return self.apps_focus();
            }
            Act::AppsClear => { if let Some(p) = &mut self.pop { p.query.clear(); (p.scroll, p.sel, p.sel_all) = (0.0, 0, false); } return self.draw_pop(); }
            Act::KindMenu(_) => {
                self.cascade_current(&a, false);
                return;
            }
            Act::AppsViews => {
                let c = self.view();
                let v: Vec<Mi> = std::iter::once(head(t!("menu.view.title"))).chain(crate::launcher::VIEWS.iter().enumerate().map(|(i, n)| mi(crate::lang::tr(n), Act::AppsView(i as u8)).check(c == i as u8))).chain([sep(), mi(t!("menu.view.more"), Act::Goto(crate::settings::APPS))]).collect();
                let m = self.pop.as_ref().map(|p| p.mouse).unwrap_or_default();
                return self.open_sub(v, (m.0 * self.scale) as i32, (m.1 * self.scale) as i32);
            }
            Act::AppsSortMenu => {
                let cur = self.cfg.apps_sort;
                let v = vec![
                    head(t!("apps.sort.title")),
                    mi(t!("apps.sort.name"), Act::AppsSort(0)).check(cur == 0),
                    mi(t!("apps.sort.name_desc"), Act::AppsSort(1)).check(cur == 1),
                    mi(t!("apps.sort.freq"), Act::AppsSort(2)).check(cur == 2),
                    mi(t!("apps.sort.recent"), Act::AppsSort(3)).check(cur == 3),
                ];
                let m = self.pop.as_ref().map(|p| p.mouse).unwrap_or_default();
                return self.open_sub(v, (m.0 * self.scale) as i32, (m.1 * self.scale) as i32);
            }
            Act::AppsSort(i) => {
                self.cfg.apps_sort = (*i).min(3);
                self.cfg.save();
                if matches!(self.pop, Some(Popup { kind: Kind::Menu(_), .. })) { self.close_pop(); }
                for p in [&mut self.pop, &mut self.sub].into_iter().flatten() {
                    if matches!(p.kind, Kind::Apps) { (p.scroll, p.sel) = (0.0, 0); }
                }
                return self.draw_pop();
            }
            Act::Tab(i) if matches!(self.pop, Some(Popup { kind: Kind::Apps | Kind::Monitor, .. })) => { if let Some(p) = &mut self.pop { (p.tab, p.scroll, p.page) = (*i, 0.0, None); p.query.clear(); } return self.draw_pop(); }
            Act::Goto(i) => { let i = *i; self.sub = None; if !matches!(self.pop, Some(Popup { kind: Kind::Settings, .. })) { self.leave = true; self.close_pop(); } self.open_prefs(); return self.in_prefs(|s| s.setting(Act::Tab(i))); }
            Act::Monitor => {
                let w = (self.screen.right - self.screen.left) as f32 / self.scale;
                let at = match &self.pop { Some(Popup { kind: Kind::Control, at, .. }) => *at, _ => At::BelowRight(w - 8.0) };
                self.close_pop();
                return self.open_monitor(at);
            }
            Act::BackControl => {
                let w = (self.screen.right - self.screen.left) as f32 / self.scale;
                let at = match &self.pop {
                    Some(Popup { kind: Kind::Monitor | Kind::Notes | Kind::Wifi, at, .. }) => *at,
                    _ => At::BelowRight(w - 8.0),
                };
                self.close_pop();
                return self.open_control(at);
            }
            Act::About => {
                self.close_pop();
                self.toggle(Kind::About, At::Center);
                return;
            }
            Act::AboutCopy(s) => {
                tasks::copy_text(s);
                if let Some(p) = &mut self.pop { p.tab = 1; }
                return self.draw_pop();
            }
            Act::Spotlight => {
                self.close_pop();
                if let Some(id) = self.plugins.list.iter().find(|p| p.on && p.panel == "custom" && p.panel_float).map(|p| p.id.clone()) {
                    self.open_panel(&id, At::Spot);
                } else {
                    self.toggle(Kind::Apps, At::Center);
                }
                return;
            }
            Act::EditMenus => {
                self.close_pop();
                crate::appmenu::open_menus_ini();
                return;
            }
            Act::NoteClear => { notify::send(notify::Cmd::Clear); return; }
            Act::Month(d) => { if let Some(p) = &mut self.pop { p.month += d; } return self.draw_pop(); }
            Act::Toggle(k) => {
                if matches!(self.pop, Some(Popup { kind: Kind::Menu(_), .. })) { self.close_pop(); }
                return self.flip(k);
            }
            Act::Drop(k, opts) => {
                let Some(cur) = self.cfg.pick(k).map(|p| *p.0 as usize) else { return };
                let Some(p) = &self.pop else { return };
                let r = p.hit().map(|i| p.hits[i].0).unwrap_or_default();
                let at = At::Point(
                    (p.surf.x - self.screen.left) as f32 / self.scale + r.x,
                    (p.surf.y - self.screen.top) as f32 / self.scale + r.y + r.h + 4.0,
                );
                let v = opts.iter().enumerate().map(|(i, s)| mi(crate::lang::tr(s), Act::Pick(k, i as u8)).check(cur == i)).collect();
                return self.open_sub_at(v, at);
            }
            Act::HotkeyDrop(target) => {
                let cur = self.cfg.hotkey_of(&target).to_string();
                let Some(p) = &self.pop else { return };
                let r = p.hit().map(|i| p.hits[i].0).unwrap_or_default();
                let at = At::Point(
                    (p.surf.x - self.screen.left) as f32 / self.scale + r.x,
                    (p.surf.y - self.screen.top) as f32 / self.scale + r.y + r.h + 4.0,
                );
                let more: &[(&str, &str)] = if target.starts_with(":apps:") { &[("win", "win"), ("ctrl+`", "ctrl+`")] } else { &[] };
                let mut v: Vec<Mi> = crate::settings::PLUG_KEYS.iter().chain(more).map(|(label, key)| mi(&crate::settings::hotkey_label(label), Act::HotkeySet(target.clone(), (*key).into())).check(cur.eq_ignore_ascii_case(key))).collect();
                if !cur.is_empty() && !crate::settings::PLUG_KEYS.iter().chain(more).any(|(_, k)| cur.eq_ignore_ascii_case(k)) {
                    v.push(sep());
                    v.push(mi(&cur, Act::HotkeySet(target.clone(), cur.clone())).check(true));
                }
                return self.open_sub_at(v, at);
            }
            Act::PlugFieldDrop(k) => {
                if !matches!(self.pop, Some(Popup { kind: Kind::Settings, .. })) { return; }
                let Some(page) = self.prefs_mut().and_then(|p| p.page.clone()) else { return };
                let Some(opts) = self.plugins.list.iter().find(|x| x.id == page).and_then(|x| x.field_opts.get(k)).cloned().filter(|v| !v.is_empty()) else { return };
                let cur = self.prefs_mut().and_then(|p| p.draft.clone().filter(|_| p.focus.as_deref() == Some(k.as_str())))
                    .or_else(|| self.cfg.val(&page, k).map(str::to_string))
                    .or_else(|| self.plugins.list.iter().find(|x| x.id == page).and_then(|x| x.fields.iter().find(|f| f.key == *k)).map(|f| f.def.clone()))
                    .unwrap_or_default();
                let mut v: Vec<Mi> = opts.iter().map(|(label, val)| mi(label, Act::PlugSet(k.clone(), val.clone())).check(cur == *val)).collect();
                if !cur.is_empty() && !opts.iter().any(|(_, val)| cur == *val) {
                    v.push(sep());
                    v.push(mi(&cur, Act::PlugSet(k.clone(), cur.clone())).check(true));
                }
                let menu_w = v.iter().map(|i| self.g.width(&i.text, 13.0, false)).fold(150.0f32, f32::max).min(420.0) + 48.0;
                let Some(p) = &self.pop else { return };
                let r = p.hit().map(|i| p.hits[i].0).unwrap_or_default();
                let at = At::Point(
                    ((p.surf.x - self.screen.left) as f32 / self.scale + r.x + r.w - menu_w).max(0.0),
                    (p.surf.y - self.screen.top) as f32 / self.scale + r.y + r.h + 4.0,
                );
                return self.open_sub_at(v, at);
            }
            Act::Pick(..) | Act::Plug(_) | Act::IsleAllow(_) | Act::IsleHush(..) | Act::Place(..) | Act::Screen(..) | Act::HotkeySet(..) | Act::PlugSet(..) if matches!(self.pop, Some(Popup { kind: Kind::Menu(_), .. })) => { self.close_pop(); return self.setting(a); }
            Act::Ctl(_) | Act::CtlMove(..) | Act::CtlReset | Act::Slot(..) | Act::Layout(_) | Act::IconReset | Act::Tab(_) | Act::Sec(_) | Act::Jump(_) | Act::FindClear | Act::Pick(..) | Act::Accent(_) | Act::Preset(_) | Act::ClockFmt(_) | Act::AppsKey(_) | Act::HotkeySet(..) | Act::Place(..) | Act::Plug(_) | Act::PlugReload | Act::Reload | Act::Win(_) | Act::PlugShift(..) | Act::IsleAllow(_) | Act::IsleHush(..) | Act::IsleShift(..) | Act::PlugPage(_) | Act::PlugSet(..) | Act::PlugFocus(_) | Act::PlugReset | Act::StoreGet(_) | Act::StoreList | Act::StoreTab(_) | Act::PlugKind(_) | Act::StoreClear | Act::PlugDrop(_) | Act::AppsUnhide | Act::Screen(..) | Act::Home(_) => return self.setting(a),
            Act::Sub(..) => {
                self.cascade_current(&a, false);
                return;
            }
            Act::Confirm(t, x) => {
                if matches!(self.pop, Some(Popup { kind: Kind::Menu(_), .. })) {
                    self.cascade_current(&a, false);
                    return;
                }
                let v = vec![head(t), mi(t!("menu.ok"), (**x).clone()), mi(t!("island.cancel"), Act::Keys(vec![]))];
                if let Some(p) = &mut self.pop { p.kind = Kind::Menu(v); p.sel = 0; }
                return self.draw_pop();
            }
            Act::CloseWin(h) => { self.win_close(*h); return; }
            _ => {}
        }
        let switch = matches!(&a, Act::Launch(t, _) if !t.starts_with(':')) || matches!(a, Act::App(_) | Act::Activate(_) | Act::NoteOpen(..));
        // 内置命令（截图、锁屏等）也要先从铺满屏幕的游戏手里接过焦点
        if switch || matches!(a, Act::Launch(..)) { self.step_out(); }
        // 设置是独立窗口，执行其他操作时不关闭；马上要切到或启动目标应用时不把焦点还回旧窗口，保留前台放行权
        if !matches!(self.pop, Some(Popup { kind: Kind::Settings, .. })) { self.close_pop_ex(!switch); }
        match a {
            Act::Launch(t, x) if t.starts_with(':') => self.command(&t, &x),
            Act::Launch(t, x) => { self.leave = self.sub.is_some(); if !self.trigger_custom_action(&t, None) { tasks::launch(&t, &x); } }
            Act::App(t) => { self.leave = self.sub.is_some(); crate::launcher::record(&t); tasks::launch(&t, "") }
            Act::NoteDel(i) => notify::send(notify::Cmd::Remove(i)),
            Act::NoteDelMany(v) => notify::send(notify::Cmd::RemoveMany(v)),
            Act::NoteMute(k) => { if self.cfg.mutes.contains(&k) { self.cfg.mutes.retain(|m| *m != k) } else { self.cfg.mutes.push(k) } self.cfg.save(); }
            Act::AppsHide(t) => { self.cfg.hidden.push(t); self.cfg.save(); }
            Act::SetKind(t, k) => { self.cfg.kinds.retain(|x| x.0 != t); self.cfg.kinds.push((t, k)); self.cfg.save(); }
            Act::Keys(k) if !k.is_empty() => {
                // 等焦点回到原应用再发送
                std::thread::spawn(move || { std::thread::sleep(Duration::from_millis(90)); tasks::keys(&k); });
            }
            Act::Activate(h) => self.win_show(h),
            Act::End(n, v) => {
                let left = crate::end::kill(&v);
                if left > 0 {
                    crate::config::log(&format!("结束任务：{n} 有 {left} 个进程没能结束"));
                    self.say(0xE783, 0xFF453A, t!("menu.end.fail"), &t!("menu.end.fail.sub", n));
                }
            }
            Act::CloseAll(v) if v.len() == 1 => self.win_close(v[0]),
            Act::CloseAll(v) => for h in v { self.win_close(h); },
            Act::Min(h) => self.win_min(h),
            Act::Zoom(h) => tasks::zoom(h),
            Act::MinAll(v) => {
                if self.cfg.previews {
                    for &h in v.iter().take(6) {
                        if !tasks::has_shot(h) && tasks::capture_now(h) { self.shots.insert(h, Instant::now()); }
                    }
                }
                v.into_iter().for_each(tasks::minimize);
            }
            Act::Cmd(h, id) => unsafe { let _ = PostMessageW(Some(tasks::hw(h)), WM_COMMAND, WPARAM(id as usize), LPARAM(0)); },
            Act::Pin(k) => {
                if let Some(i) = self.dock.items.iter_mut().find(|i| i.key == k) { i.pinned = true; }
                self.save_pins();
                self.cfg.save();
                self.sync_dock();
            }
            Act::Unpin(k) => {
                // 整个分组一起取消，或者只取消其中一个
                for i in self.dock.items.iter_mut() {
                    let all = i.key == k;
                    if all { i.pinned = false; }
                    for x in i.kids.iter_mut().filter(|x| all || x.key == k) { x.pinned = false; }
                }
                self.save_pins();
                self.cfg.save();
                self.sync_dock();
            }
            Act::Kid(k) => self.kid_click(&k),
            Act::Ungroup(k) => self.ungroup(&k),
            Act::PinApp(n, t) => { self.cfg.pins.push(Pin { name: n, target: t, ..Default::default() }); self.cfg.save(); self.sync_dock(); }
            Act::PlugAct(id, x) => self.plugins.act(self.ctl, &id, &x, ""),
            Act::Copy(t) => tasks::copy_text(&t),
            Act::PlugRun(id) => { self.plugins.refresh(&id); self.plug_tick(); }
            Act::AppsView(i) => {
                // 用快捷键指定了样式的，只换这一次，不改设置
                if self.apps_as.is_some() { self.apps_as = Some(i); } else { self.cfg.apps_view = i; self.cfg.save(); }
                self.apps_top();
                self.start_refresh();
                self.draw_prefs();
            }
            Act::Isle(d) => self.isle_do(d),
            Act::IconDir => { let d = pack_dir(); let _ = std::fs::create_dir_all(&d); tasks::launch(&d.to_string_lossy(), ""); }
            Act::PlugDir => {
                let d = crate::plugin::user_dir();
                let _ = std::fs::create_dir_all(&d);
                tasks::launch(&d.to_string_lossy(), "");
            }
            Act::PickIcon(k) => {
                let ui = self.ctl.0 as isize;
                std::thread::spawn(move || {
                    let Some(f) = crate::helper::ask_file() else { return };
                    PICKED.lock().unwrap().push((k, f));
                    unsafe { let _ = PostMessageW(Some(HWND(ui as _)), WM_NOTE, WPARAM(NOTE_PICKED), LPARAM(0)); }
                });
            }
            Act::ClearIcon(k) => self.set_icon(&k, String::new()),
            Act::Backup(save) => {
                let (ui, c) = (self.ctl.0 as isize, self.cfg.clone());
                std::thread::spawn(move || {
                    let key = if save { crate::backup::save(c).then_some(crate::backup::DONE) } else { crate::backup::load().map(|ok| if ok { crate::backup::LOADED } else { crate::backup::DONE }) };
                    let Some(key) = key else { return };
                    PICKED.lock().unwrap().push((key.into(), String::new()));
                    unsafe { let _ = PostMessageW(Some(HWND(ui as _)), WM_NOTE, WPARAM(NOTE_PICKED), LPARAM(0)); }
                });
                return;
            }
            Act::Lock => sys::lock(),
            Act::Sleep => sys::sleep(),
            Act::Hibernate => sys::hibernate(),
            Act::Shut(x) => sys::shutdown(x),
            Act::Settings => self.open(Kind::Settings, At::Center),
            Act::Quit => unsafe { let _ = PostMessageW(Some(self.ctl), WM_CLOSE, WPARAM(0), LPARAM(0)); },
            Act::EmptyBin => {
                let ui = self.ctl.0 as isize;
                std::thread::spawn(move || unsafe {
                    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                    let _ = SHEmptyRecycleBinW(None, None, 0);
                    CoUninitialize();
                    tasks::bin_async(HWND(ui as _));
                });
            }
            Act::NoteOpen(id, m) => self.open_note(id, m),
            Act::NoteAsk => notify::send(notify::Cmd::Ask),
            Act::Tray(h, u) => self.tray_click(h, u, 0),
            _ => {}
        }
    }

    // ---------- 应用面板的分组、拖拽与提示 ----------

    /// 当前是否处于有效的 Win11 文件夹浮层展开态（统一作为绘制、滚轮、拖拽自动滚动、键盘导航与回车的单一判定源）
    pub fn apps_folder_active(&self, p: &Popup) -> bool {
        if !matches!(p.kind, Kind::Apps) || self.cfg.apps_group_view != 0 || crate::launcher::picking(p).is_some() || crate::launcher::creating(p) {
            return false;
        }
        let Some(fname) = p.folder.as_deref() else { return false };
        if !crate::launcher::naming(p) && !p.query.is_empty() { return false; }
        let in_view = match self.view() {
            3 => p.tab == 0,
            4 | 6 => false,
            _ => self.cfg.apps_tab == 4,
        };
        in_view && self.cfg.groups.iter().any(|g| g.name == fname)
    }

    /// 分栏样式左侧列表中自定义分组的起始下标（取决于是否有「常用」项）
    fn split_group_base(&self) -> usize {
        let all = self.apps_all();
        let has_often = crate::launcher::sections(&all, "", 0, &self.cfg, &self.used, 0).last().is_some();
        let has_all = !crate::launcher::sections(&all, "", 1, &self.cfg, &self.used, 0).is_empty();
        usize::from(has_often) + usize::from(has_all)
    }

    /// 进入分组命名或勾选态：page 以 + 开头是新建，以 = 开头是原地改名，以 * 开头是勾选应用。
    /// 重命名保留当前滚动位置（仅当目标标题栏被视口上下边缘裁切时做最小补偿），不跳回顶部。
    fn group_ask(&mut self, page: String) {
        let prefill = page.strip_prefix('=').unwrap_or("").to_string();
        let is_pick = page.starts_with('*');
        let is_new = page.starts_with('+');
        let apps_view = self.view();
        let apps_tab = self.cfg.apps_tab;
        let nudge_y = page.strip_prefix('=').and_then(|old| {
            let geo = self.apps_geo.borrow();
            let sec = geo.groups.iter().find(|s| !s.sidebar && s.header.w > 0.0 && s.name == old)?;
            crate::launcher::rename_scroll_nudge(sec.header, geo.viewport)
        });
        // 从菜单里点的时候，面板暂存在 sub 里
        for p in [&mut self.pop, &mut self.sub].into_iter().flatten() {
            if matches!(p.kind, Kind::Apps) {
                p.page = Some(page.clone());
                p.sel = 0;
                if is_new {
                    p.folder = None;
                    p.folder_scroll = 0.0;
                    p.folder_max = 0.0;
                }
                if is_pick {
                    p.scroll = 0.0;
                } else if let Some(dy) = nudge_y {
                    p.scroll = (p.scroll + dy).clamp(0.0, p.max);
                } else if is_new && ((matches!(apps_view, 0 | 1 | 2 | 5) && apps_tab == 4) || (apps_view == 3 && p.tab == 0)) {
                    p.scroll = p.max;
                }
                p.sel_all = !prefill.is_empty();
                p.query = prefill.clone();
                p.tip_key.clear();
                p.tip_ready = false;
            }
        }
        self.untimer(T_APPS_TIP);
    }
    /// 名字输好了
    fn group_named(&mut self) {
        let Some((k, name)) = self.pop.as_ref().and_then(|p| Some((p.page.clone()?, config::group_name(&p.query)))) else { return };
        if name.is_empty() { return; }
        let mut tab = None;
        let mut renamed_from: Option<String> = None;
        if let Some(old) = k.strip_prefix('=') {
            if !self.cfg.group_rename(old, &name) { return; }
            renamed_from = Some(old.to_string());
        } else {
            self.cfg.group_new(&name);
            self.cfg.group_put(&name, &k[1..]);
            self.cfg.apps_tab = 4;
            let base = self.split_group_base();
            tab = Some(if self.view() == 4 { base + self.cfg.groups.iter().position(|g| g.name == name).unwrap_or(0) } else { 0 });
        }
        self.cfg.save();
        if let Some(p) = &mut self.pop {
            if let Some(old) = renamed_from.as_deref() {
                if p.folder.as_deref() == Some(old) { p.folder = Some(name.clone()); }
            }
            p.page = None; p.query.clear(); (p.sel, p.sel_all) = (0, false); p.tab = tab.unwrap_or(p.tab);
        }
        self.draw_pop();
        self.apps_focus();
    }
    fn group_do(&mut self, d: crate::launcher::Do) {
        use crate::launcher::Do;
        let open_menu = |this: &mut Self, m: Vec<Mi>| {
            let at = this.pop.as_ref().map(|p| p.mouse).unwrap_or_default();
            this.open_sub(m, (at.0 * this.scale) as i32, (at.1 * this.scale) as i32);
        };
        let go = |t: &str, d| mi(t, Act::Group(d));
        match d {
            Do::AddMenu(n) => {
                let m = vec![
                    head(&t!("group.add.title", shorten(&n, 18))),
                    go(t!("group.apps"), Do::Apps(n.clone())),
                    go(t!("group.files"), Do::Pick(n.clone(), false)),
                    go(t!("group.folders"), Do::Pick(n.clone(), true)),
                    go(t!("group.paste"), Do::Paste(n)),
                ];
                return open_menu(self, m);
            }
            Do::ManageMenu(n) => {
                let pos = self.cfg.groups.iter().position(|g| g.name == n);
                let len = self.cfg.groups.len();
                let gv = self.cfg.apps_group_view;
                let has_sort = pos.and_then(|i| self.cfg.groups.get(i)).is_some_and(|g| g.items.len() > 1);
                let del = Act::Confirm(t!("group.ask", shorten(&n, 20)), Box::new(Act::Group(Do::Del(n.clone()))));
                let mut m = vec![head(&n), go(t!("group.rename"), Do::Rename(n.clone()))];
                if has_sort { m.push(go(t!("group.sort"), Do::SortMenu(n.clone())).hint("›")); }
                if let Some(i) = pos.filter(|_| len > 1) {
                    let (prev_lbl, next_lbl) = if gv == 0 { (t!("group.move.prev"), t!("group.move.next")) } else { (t!("group.move.up"), t!("group.move.down")) };
                    m.push(Mi { on: i > 0, ..go(prev_lbl, Do::Shift(n.clone(), -1)) });
                    m.push(Mi { on: i + 1 < len, ..go(next_lbl, Do::Shift(n.clone(), 1)) });
                }
                m.extend([
                    sep(),
                    go(t!("group.view.folder"), Do::SetGroupView(0)).check(gv == 0),
                    go(t!("group.view.list"), Do::SetGroupView(1)).check(gv == 1),
                ]);
                if len > 1 {
                    m.extend([go(t!("group.sort.groups.name"), Do::SortGroups(false)), go(t!("group.sort.groups.count"), Do::SortGroups(true))]);
                }
                m.extend([sep(), go(t!("group.new"), Do::New(String::new())), sep(), mi(t!("group.del"), del).hint("›")]);
                return open_menu(self, m);
            }
            Do::Menu(n) => {
                let pos = self.cfg.groups.iter().position(|g| g.name == n);
                let len = self.cfg.groups.len();
                let gv = self.cfg.apps_group_view;
                let has_sort = pos.and_then(|i| self.cfg.groups.get(i)).is_some_and(|g| g.items.len() > 1);
                let del = Act::Confirm(t!("group.ask", shorten(&n, 20)), Box::new(Act::Group(Do::Del(n.clone()))));
                let mut m = vec![head(&n)];
                if gv == 0 && matches!(self.view(), 0 | 1 | 2 | 3 | 5) { m.push(go(t!("group.open"), Do::OpenFolder(n.clone()))); }
                m.extend([
                    go(t!("group.apps"), Do::Apps(n.clone())),
                    go(t!("group.files"), Do::Pick(n.clone(), false)),
                    go(t!("group.folders"), Do::Pick(n.clone(), true)),
                    go(t!("group.paste"), Do::Paste(n.clone())),
                    sep(),
                    go(t!("group.rename"), Do::Rename(n.clone())),
                ]);
                if has_sort { m.push(go(t!("group.sort"), Do::SortMenu(n.clone())).hint("›")); }
                if let Some(i) = pos.filter(|_| len > 1) {
                    let (prev_lbl, next_lbl) = if gv == 0 { (t!("group.move.prev"), t!("group.move.next")) } else { (t!("group.move.up"), t!("group.move.down")) };
                    m.push(Mi { on: i > 0, ..go(prev_lbl, Do::Shift(n.clone(), -1)) });
                    m.push(Mi { on: i + 1 < len, ..go(next_lbl, Do::Shift(n.clone(), 1)) });
                }
                m.extend([
                    sep(),
                    go(t!("group.view.folder"), Do::SetGroupView(0)).check(gv == 0),
                    go(t!("group.view.list"), Do::SetGroupView(1)).check(gv == 1),
                ]);
                if len > 1 {
                    m.extend([go(t!("group.sort.groups.name"), Do::SortGroups(false)), go(t!("group.sort.groups.count"), Do::SortGroups(true))]);
                }
                m.extend([sep(), go(t!("group.new"), Do::New(String::new())), sep(), mi(t!("group.del"), del).hint("›")]);
                return open_menu(self, m);
            }
            Do::BlankMenu | Do::GroupStyleMenu => {
                let gv = self.cfg.apps_group_view;
                let mut m = vec![
                    head(t!("group.view.title")),
                    go(t!("group.view.folder"), Do::SetGroupView(0)).check(gv == 0),
                    go(t!("group.view.list"), Do::SetGroupView(1)).check(gv == 1),
                ];
                if self.cfg.groups.len() > 1 {
                    m.extend([sep(), go(t!("group.sort.groups.name"), Do::SortGroups(false)), go(t!("group.sort.groups.count"), Do::SortGroups(true))]);
                    if gv == 1 {
                        m.push(sep());
                        if self.cfg.groups.iter().any(|g| !g.fold) { m.push(go(t!("group.fold.all"), Do::FoldAll(true))); }
                        if self.cfg.groups.iter().any(|g| g.fold) { m.push(go(t!("group.unfold.all"), Do::FoldAll(false))); }
                    }
                }
                m.extend([sep(), go(t!("group.new"), Do::New(String::new()))]);
                return open_menu(self, m);
            }
            Do::OpenFolder(n) => {
                if self.cfg.apps_group_view != 0 || !matches!(self.view(), 0 | 1 | 2 | 3 | 5) { return; }
                if !self.cfg.groups.iter().any(|g| g.name == n) { return; }
                for p in [&mut self.pop, &mut self.sub].into_iter().flatten() {
                    if matches!(p.kind, Kind::Apps) {
                        // 正给别的分组起名就先取消，否则接着输入会改到看不见的那个
                        if p.page.take().is_some() { p.query.clear(); p.sel_all = false; }
                        p.folder = Some(n.clone());
                        p.folder_scroll = 0.0;
                        p.folder_max = 0.0;
                        p.sel = 0;
                        p.tip_key.clear();
                        p.tip_ready = false;
                    }
                }
                self.untimer(T_APPS_TIP);
                self.draw_pop();
                return;
            }
            Do::CloseFolder => {
                for p in [&mut self.pop, &mut self.sub].into_iter().flatten() {
                    if matches!(p.kind, Kind::Apps) {
                        p.folder = None;
                        p.folder_scroll = 0.0;
                        p.folder_max = 0.0;
                        p.sel = 0;
                        p.tip_key.clear();
                        p.tip_ready = false;
                    }
                }
                self.untimer(T_APPS_TIP);
                self.draw_pop();
                return;
            }
            Do::SetGroupView(v) => {
                let nv = v.min(1);
                self.cfg.apps_group_view = nv;
                if nv == 1 {
                    for p in [&mut self.pop, &mut self.sub].into_iter().flatten() {
                        if matches!(p.kind, Kind::Apps) { p.folder = None; p.folder_scroll = 0.0; p.folder_max = 0.0; p.sel = 0; }
                    }
                }
                for p in [&mut self.pop, &mut self.sub].into_iter().flatten() {
                    if matches!(p.kind, Kind::Apps) { p.scroll = 0.0; p.sel = 0; }
                }
                self.cfg.save();
                self.draw_prefs();
                self.draw_pop();
                return;
            }
            Do::SortMenu(n) => {
                if matches!(self.pop, Some(Popup { kind: Kind::Menu(_), .. })) {
                    self.cascade_current(&Act::Group(Do::SortMenu(n)), false);
                } else if let Some(m) = self.menu_child_items(&Act::Group(Do::SortMenu(n)), false) {
                    open_menu(self, m);
                }
                return;
            }
            Do::Sort(n, mode) => {
                let all = self.apps_all();
                let ts = crate::launcher::now_ft();
                let Some(g) = self.cfg.groups.iter_mut().find(|g| g.name == n) else { return };
                if !crate::launcher::sort_group_items(&mut g.items, &all, &self.used, ts, mode) { return; }
            }
            Do::SortGroups(by_count) => {
                let active = self.active_split_group();
                if !crate::launcher::sort_groups(&mut self.cfg.groups, by_count) { return; }
                self.restore_split_group(active);
            }
            Do::Fold(n) => { if !self.cfg.group_toggle_fold(&n) { return; } }
            Do::FoldAll(f) => { if !self.cfg.group_fold_all(f) { return; } }
            Do::Shift(n, delta) => {
                let active = self.active_split_group();
                if !self.cfg.group_shift(&n, delta) { return; }
                self.restore_split_group(active);
            }
            Do::NameOk => return self.group_named(),
            Do::NameCancel => {
                if let Some(p) = &mut self.pop { p.page = None; p.query.clear(); (p.sel, p.sel_all) = (0, false); }
                self.draw_pop();
                self.apps_focus();
                return;
            }
            Do::NameFocus => {
                let mut redraw = false;
                if let Some(p) = &mut self.pop {
                    if p.sel_all { p.sel_all = false; redraw = true; }
                    unsafe { let _ = SetForegroundWindow(p.surf.hwnd); let _ = SetFocus(Some(p.surf.hwnd)); }
                }
                if redraw { self.draw_pop(); }
                self.apps_focus();
                return;
            }
            Do::To(t) => {
                self.cascade_current(&Act::Group(Do::To(t)), false);
                return;
            }
            Do::Apps(n) => { self.group_ask(format!("*{n}")); self.draw_pop(); self.apps_focus(); return; }
            Do::Done => if let Some(p) = &mut self.pop { (p.page, p.scroll, p.sel, p.sel_all) = (None, 0.0, 0, false); p.query.clear(); },
            Do::New(t) => { self.group_ask(format!("+{t}")); self.draw_pop(); self.apps_focus(); return; }
            Do::Rename(n) => { self.group_ask(format!("={n}")); self.draw_pop(); self.apps_focus(); return; }
            Do::Put(n, t) => self.cfg.group_put(&n, &t),
            Do::Take(n, t) => self.cfg.group_take(&n, &t),
            Do::Del(n) => {
                self.cfg.groups.retain(|g| g.name != n);
                for p in [&mut self.pop, &mut self.sub].into_iter().flatten() {
                    if p.folder.as_deref() == Some(n.as_str()) { p.folder = None; p.folder_scroll = 0.0; p.folder_max = 0.0; }
                }
            }
            Do::Paste(n) => for f in tasks::clip_files() { self.cfg.group_put(&n, &f); },
            Do::Pick(n, dir) => {
                self.leave = self.sub.is_some();
                let ui = self.ctl.0 as isize;
                std::thread::spawn(move || {
                    let Some(f) = crate::helper::ask(&["--pick", if dir { "folder" } else { "files" }]) else { return };
                    PICKED.lock().unwrap().push((format!("{}{n}", crate::launcher::PICK), f));
                    unsafe { let _ = PostMessageW(Some(HWND(ui as _)), WM_NOTE, WPARAM(NOTE_PICKED), LPARAM(0)); }
                });
                return;
            }
        }
        self.cfg.save();
        // 菜单收起后面板由 in_sub 重画；直接在面板上点的在这里重画
        self.draw_pop();
    }

    /// 哪些菜单项支持鼠标悬停自动级联展开二级菜单（确认框如删除/关机需点击才展开，防止误扫弹出）
    fn has_hover_submenu(&self, a: &Act) -> bool {
        matches!(a, Act::Group(crate::launcher::Do::SortMenu(_) | crate::launcher::Do::To(_)) | Act::KindMenu(_) | Act::Sub(..))
    }

    /// 构造某菜单项对应的级联二级菜单条目；返回 None 表示不是二级菜单项
    fn menu_child_items(&self, a: &Act, hover: bool) -> Option<Vec<Mi>> {
        use crate::launcher::{Do, Sort};
        match a {
            Act::Group(Do::SortMenu(n)) => Some(vec![
                mi(t!("apps.sort.name"), Act::Group(Do::Sort(n.clone(), Sort::NameAsc))),
                mi(t!("apps.sort.name_desc"), Act::Group(Do::Sort(n.clone(), Sort::NameDesc))),
                mi(t!("apps.sort.freq"), Act::Group(Do::Sort(n.clone(), Sort::Freq))),
                mi(t!("apps.sort.recent"), Act::Group(Do::Sort(n.clone(), Sort::Recent))),
            ]),
            Act::Group(Do::To(t)) => {
                let mut v: Vec<Mi> = self.cfg.groups.iter().map(|g| {
                    let on = g.items.contains(t);
                    mi(&g.name, Act::Group(if on { Do::Take(g.name.clone(), t.clone()) } else { Do::Put(g.name.clone(), t.clone()) })).check(on)
                }).collect();
                if !v.is_empty() { v.push(sep()); }
                v.push(mi(t!("group.new"), Act::Group(Do::New(t.clone()))));
                Some(v)
            }
            Act::KindMenu(t) => {
                let cur = self.cfg.kind_of(t).or_else(|| app::APPS.lock().unwrap().iter().find(|x| x.target == *t).map(|x| x.kind));
                Some(std::iter::once(head(t!("menu.kind.title"))).chain(crate::launcher::KINDS.iter().enumerate().map(|(i, k)| mi(crate::lang::tr(k), Act::SetKind(t.clone(), i as u8)).check(cur == Some(i as u8)))).collect())
            }
            Act::Sub(hw, m, i) => {
                let v = self.read_menu(*hw, HMENU(*m as _), *i);
                (!v.is_empty()).then_some(v)
            }
            Act::Confirm(t, x) if !hover => Some(vec![head(t), mi(t!("menu.ok"), (**x).clone()), mi(t!("island.cancel"), Act::Keys(vec![]))]),
            _ => None,
        }
    }

    fn menu_active_row(p: &Popup) -> Option<R> {
        if let Some(i) = p.hit() { return Some(p.hits[i].0); }
        if p.sel > 0 {
            if let Kind::Menu(v) = &p.kind {
                let mut y = M + 5.0;
                for (k, item) in v.iter().enumerate() {
                    if item.kind == 1 { y += 10.0; continue; }
                    if k + 1 == p.sel {
                        let w = p.hits.first().map(|h| h.0.w).unwrap_or(160.0);
                        return Some(R::new(M + 5.0, y, w, 25.0));
                    }
                    y += 25.0;
                }
            }
        }
        p.hits.first().map(|h| h.0)
    }

    /// 在当前菜单对应行旁边（右侧优先，放不下自动翻到左侧）展开二级菜单
    fn open_menu_child(&mut self, row: R, a: &Act, hover: bool, select_first: bool) -> bool {
        let Some(items) = self.menu_child_items(a, hover) else { return false };
        let Some((pl, pr, py)) = self.pop.as_ref().map(|p| {
            let s = self.scale;
            let pl = (p.surf.x - self.screen.left) as f32 / s + M;
            let pr = (p.surf.x + p.surf.w - self.screen.left) as f32 / s - M;
            let py = (p.surf.y - self.screen.top) as f32 / s + row.y;
            (pl, pr, py)
        }) else { return false };
        self.pop_fx();
        let Ok(surf) = Surface::new(&self.g, SURF_CLASS, false, self.scale) else { return false };
        let first_sel = if select_first { items.iter().position(|i| i.kind == 0 && i.on).map_or(0, |i| i + 1) } else { 0 };
        let mut child = Popup::new(Kind::Menu(items), surf, At::Side(pl, pr, py));
        child.sel = first_sel;
        self.render(&mut child);
        if let Some(p) = &mut self.pop {
            p.child = Some(Box::new(child));
            p.child_at = Some(row);
        }
        self.draw_pop();
        true
    }

    fn cascade_current(&mut self, a: &Act, select_first: bool) -> bool {
        self.cancel_menu_sub();
        let Some(row) = self.pop.as_ref().and_then(Self::menu_active_row) else { return false };
        if self.pop.as_ref().is_some_and(|p| p.child.is_some() && p.child_at == Some(row)) {
            if select_first {
                if let Some(mut c) = self.pop.as_mut().and_then(|p| p.child.take()) {
                    if let Kind::Menu(v) = &c.kind {
                        c.sel = v.iter().position(|i| i.kind == 0 && i.on).map_or(0, |i| i + 1);
                    }
                    self.render(&mut c);
                    if let Some(p) = &mut self.pop { p.child = Some(c); }
                }
            }
            return true;
        }
        self.open_menu_child(row, a, false, select_first)
    }

    /// 鼠标在父菜单里移动时，同步二级菜单的悬停延迟展开与切换/关闭
    fn sync_menu_child(&mut self) {
        let hit = self.pop.as_ref().filter(|p| matches!(p.kind, Kind::Menu(_))).and_then(|p| p.hit().map(|i| p.hits[i].clone()));
        let (has_child, child_at) = self.pop.as_ref().map(|p| (p.child.is_some(), p.child_at)).unwrap_or((false, None));
        match hit {
            Some((r, a)) if self.has_hover_submenu(&a) => {
                if has_child && child_at == Some(r) {
                    self.cancel_menu_sub();
                } else {
                    self.arm_menu_sub(if has_child { MENU_STAY } else { 110 });
                }
            }
            // 斜着移向子菜单会路过别的行：停留一会儿才收起
            Some((r, _)) => if has_child && child_at != Some(r) { self.arm_menu_sub(MENU_STAY) } else { self.cancel_menu_sub() },
            None => {
                // 滑过菜单右/左边缘过渡到子菜单时不关闭已展开的子菜单，只取消未触发的计时
                self.cancel_menu_sub();
            }
        }
    }

    /// 悬停二级菜单计时器到点：光标停在有下一级的菜单项上就展开，停在别的项上就收起已展开的
    pub fn menu_sub_fire(&mut self) {
        let cand = self.pop.as_ref().filter(|p| matches!(p.kind, Kind::Menu(_))).and_then(|p| {
            let (r, a) = p.hit().map(|i| p.hits[i].clone())?;
            (p.child_at != Some(r) || p.child.is_none()).then_some((r, a))
        });
        if let Some((r, a)) = cand {
            if self.has_hover_submenu(&a) {
                self.open_menu_child(r, &a, true, false);
            } else if let Some(p) = &mut self.pop {
                if p.child.take().is_some() { p.child_at = None; self.draw_pop(); }
            }
        }
    }

    /// 同步应用面板悬停提示计时器：首次悬停延迟 240ms，气泡已显示时在相邻项之间瞬时切换
    pub fn sync_apps_tip(&mut self) {
        let cand = self.apps_geo.borrow().tip.as_ref().map(|x| x.2.clone());
        let Some(p) = &mut self.pop else { return self.untimer(T_APPS_TIP) };
        if !matches!(p.kind, Kind::Apps) || self.sub.is_some() || p.apps_drag.as_ref().is_some_and(|d| d.on) {
            p.tip_key.clear();
            p.tip_ready = false;
            return self.untimer(T_APPS_TIP);
        }
        match cand {
            None => {
                let was = p.tip_ready;
                p.tip_key.clear();
                p.tip_ready = false;
                self.untimer(T_APPS_TIP);
                if was { self.draw_pop(); }
            }
            Some(key) if key != p.tip_key => {
                p.tip_key = key;
                if p.tip_ready {
                    self.draw_pop();
                } else {
                    self.timer(T_APPS_TIP, 240);
                }
            }
            Some(_) => {}
        }
    }

    /// 悬停提示定时器到点：若仍停留在同一项上则画出气泡
    pub fn apps_tip_fire(&mut self) {
        let show = self.pop.as_mut().filter(|p| matches!(p.kind, Kind::Apps) && !p.tip_key.is_empty() && p.apps_drag.as_ref().is_none_or(|d| !d.on)).is_some_and(|p| {
            p.tip_ready = true;
            true
        });
        if show && self.sub.is_none() { self.draw_pop(); }
    }

    /// 记录分栏布局当前正在查看的自定义分组名，用于分组重排后保持右侧内容不变
    fn active_split_group(&self) -> Option<String> {
        if self.view() != 4 { return None; }
        let base = self.split_group_base();
        [&self.pop, &self.sub].into_iter().flatten()
            .find(|p| matches!(p.kind, Kind::Apps))
            .and_then(|p| p.tab.checked_sub(base))
            .and_then(|i| self.cfg.groups.get(i))
            .map(|g| g.name.clone())
    }
    fn restore_split_group(&mut self, name: Option<String>) {
        let Some(an) = name else { return };
        let base = self.split_group_base();
        if let Some(ni) = self.cfg.groups.iter().position(|g| g.name == an) {
            for p in [&mut self.pop, &mut self.sub].into_iter().flatten() {
                if matches!(p.kind, Kind::Apps) { p.tab = base + ni; }
            }
        }
    }

    /// 拖拽靠近视口上下边缘时计算自动滚动速度（支持检查任意屏幕的弹出面板）
    fn apps_drag_scroll_dy_for(&self, pop: Option<&Popup>) -> f32 {
        let Some(p) = pop.filter(|p| matches!(p.kind, Kind::Apps)) else { return 0.0 };
        let (scroll, max) = if self.apps_folder_active(p) { (p.folder_scroll, p.folder_max) } else { (p.scroll, p.max) };
        if max <= 0.0 { return 0.0; }
        let Some(d) = p.apps_drag.as_ref().filter(|d| d.on) else { return 0.0 };
        let vp = self.apps_geo.borrow().viewport;
        if vp.h <= 0.0 || d.pos.0 < vp.x || d.pos.0 > vp.x + vp.w { return 0.0; }
        let edge = 36.0;
        if d.pos.1 >= vp.y - 20.0 && d.pos.1 < vp.y + edge && scroll > 0.0 {
            let k = ((vp.y + edge - d.pos.1) / (edge + 20.0)).clamp(0.2, 1.0);
            -9.0 * k
        } else if d.pos.1 > vp.y + vp.h - edge && d.pos.1 <= vp.y + vp.h + 20.0 && scroll < max {
            let k = ((d.pos.1 - (vp.y + vp.h - edge)) / (edge + 20.0)).clamp(0.2, 1.0);
            9.0 * k
        } else {
            0.0
        }
    }
    pub fn apps_drag_scrolling(&self) -> bool {
        self.apps_drag_scroll_dy_for(self.pop.as_ref()) != 0.0
            || self.rest.iter().any(|v| self.apps_drag_scroll_dy_for(v.pop.as_ref()) != 0.0)
    }
    pub fn apps_drag_tick(&mut self) {
        let dy = self.apps_drag_scroll_dy_for(self.pop.as_ref());
        if dy == 0.0 { return; }
        let in_folder = self.pop.as_ref().is_some_and(|p| self.apps_folder_active(p));
        if let Some(p) = &mut self.pop {
            if in_folder {
                p.folder_scroll = (p.folder_scroll + dy).clamp(0.0, p.folder_max);
            } else {
                p.scroll = (p.scroll + dy).clamp(0.0, p.max);
            }
        }
        self.draw_pop();
    }
    /// 放开滚动条；返回刚才是不是正拖着
    pub fn grip_drop(&mut self) -> bool {
        if self.pop.as_mut().and_then(|p| p.grip.take()).is_none() { return false; }
        unsafe { let _ = ReleaseCapture(); }
        self.draw_pop();
        true
    }
    pub fn apps_drag_cancel(&mut self, suppress_up: bool) -> bool {
        let hit = self.pop.as_mut().is_some_and(|p| {
            let had = p.apps_drag.take().is_some();
            if had && suppress_up { p.apps_drag_cancel = true; }
            had
        });
        if hit {
            unsafe { let _ = ReleaseCapture(); }
            self.draw_pop();
        }
        hit
    }

    /// 松手提交分组拖拽结果（组内重排、跨组移动、分组重排）
    fn commit_apps_drag(&mut self, d: crate::launcher::AppsDrag) {
        use crate::launcher::{compute_apps_drop, AppsDragKind, AppsDrop};
        let drop = compute_apps_drop(&d.kind, d.pos, &self.apps_geo.borrow(), &self.cfg.groups);
        let changed = match (&d.kind, drop) {
            (AppsDragKind::Item { group: src, item, .. }, AppsDrop::ItemAt { group: dst, idx, .. }) => {
                // 提取目标分组当前可见同伴（不含正在拖拽的 item），确保与隐藏/离线项兼容
                let all = self.apps_all();
                let peers: Vec<String> = self.cfg.groups.iter().find(|g| g.name == dst).map(|g| {
                    g.items.iter().filter(|t| *t != &item.target && all.iter().any(|i| i.target == **t)).cloned().collect()
                }).unwrap_or_default();
                self.cfg.group_transfer_item(src, &dst, &item.target, &peers, Some(idx))
            }
            (AppsDragKind::Group { name }, AppsDrop::GroupAt { idx, .. }) => {
                let active = self.active_split_group();
                let ok = self.cfg.group_move(name, idx);
                if ok { self.restore_split_group(active); }
                ok
            }
            _ => false,
        };
        if changed { self.cfg.save(); }
        self.draw_pop();
    }

    /// 应用面板方向键导航并自动滚入可视区
    fn apps_nav_key(&mut self, k: u16) {
        let in_folder = self.pop.as_ref().is_some_and(|p| self.apps_folder_active(p));
        let Some(p) = &mut self.pop else { return };
        let geo = self.apps_geo.borrow();
        let has_q = !p.query.is_empty();
        let Some(next) = crate::launcher::nav_step(&geo.nav, p.sel, k, has_q) else { return };
        p.sel = next;
        let item = &geo.nav[next - 1];
        let vh = geo.viewport.h;
        if vh > 0.0 {
            let (scroll, max) = if in_folder { (&mut p.folder_scroll, p.folder_max) } else { (&mut p.scroll, p.max) };
            if item.y_top < *scroll { *scroll = item.y_top.max(0.0); }
            else if item.y_bot > *scroll + vh { *scroll = (item.y_bot - vh).clamp(0.0, max); }
        }
        drop(geo);
        self.draw_pop();
    }
    /// 选好了要放进分组的文件（每行一个）：放进去，再打开面板给主人看
    pub fn group_picked(&mut self, n: &str, files: &str) {
        for f in files.lines() { self.cfg.group_put(n, f.trim()); }
        self.cfg.apps_tab = 4;
        self.cfg.save();
        let open = self.on_pop(|a| { let on = matches!(a.pop, Some(Popup { kind: Kind::Apps, .. })); if on { a.draw_pop(); } on });
        if !open { unsafe { let _ = PostMessageW(Some(self.ctl), WM_OPEN, WPARAM(3), LPARAM(0)); } }
    }

    /// 溢出面板里右键托盘图标：保持面板不收起，等应用的右键菜单结束后再归还焦点或收起
    pub fn tray_pop_rclick(&mut self, hw: isize, u: u32) {
        let pid = taskbar::pid_of(tasks::hw(hw));
        self.tray_menu = Some(TrayMenu { pid, at: Instant::now(), seen: false });
        self.timer(T_TRAY_MENU, 80);
        self.tray_click(hw, u, 1);
    }

    pub fn tray_menu_tick(&mut self) {
        let Some(pop_hwnd) = self.pop.as_ref().filter(|p| matches!(p.kind, Kind::Tray)).map(|p| p.surf.hwnd) else {
            self.tray_menu = None;
            self.untimer(T_TRAY_MENU);
            return;
        };
        let Some(m) = self.tray_menu else {
            self.untimer(T_TRAY_MENU);
            return;
        };
        let fg = unsafe { GetForegroundWindow() };
        let mut gti = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        let in_menu = unsafe { GetGUIThreadInfo(0, &mut gti) }.is_ok()
            && (gti.flags.0 & (GUI_INMENUMODE.0 | GUI_POPUPMENUMODE.0) != 0);
        let fg_is_pop = fg == pop_hwnd;
        let fg_same_pid = m.pid != 0 && !fg.0.is_null() && taskbar::pid_of(fg) == m.pid;
        let fg_visible = !fg.0.is_null() && unsafe { IsWindowVisible(fg) }.as_bool();
        // 出现在任务栏里的是应用的正式窗口（不少应用的主窗口也没有标题栏），不能当成菜单，否则面板会一直不收
        let fg_popup_menu = fg_visible && !self.wins.iter().any(|w| w.hwnd == fg.0 as isize) && {
            let (ex, st) = unsafe { (GetWindowLongW(fg, GWL_EXSTYLE) as u32, GetWindowLongW(fg, GWL_STYLE) as u32) };
            ex & WS_EX_TOOLWINDOW.0 != 0 || (st & (WS_CAPTION.0 | WS_MINIMIZEBOX.0 | WS_THICKFRAME.0) == 0)
        };
        let (seen, act) = tray_menu_step(m.seen, m.at.elapsed().as_millis(), in_menu, fg_is_pop, fg_same_pid, fg_visible, fg_popup_menu);
        if let Some(m) = &mut self.tray_menu { m.seen = seen; }
        match act {
            MenuAct::Keep => {}
            MenuAct::Done => { self.tray_menu = None; self.untimer(T_TRAY_MENU); }
            MenuAct::Refocus => {
                self.tray_menu = None;
                self.untimer(T_TRAY_MENU);
                if !cfg!(feature = "shot") { unsafe { let _ = SetForegroundWindow(pop_hwnd); } }
            }
            MenuAct::Close => self.close_pop(),
        }
    }
}

pub fn days(y: i32, m: i32) -> i32 {
    match m { 2 => if y % 4 == 0 && y % 100 != 0 || y % 400 == 0 { 29 } else { 28 }, 4 | 6 | 9 | 11 => 30, _ => 31 }
}
/// 0 = 周日
pub fn weekday(y: i32, m: i32, d: i32) -> i32 {
    const T: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let y = if m < 3 { y - 1 } else { y };
    (y + y / 4 - y / 100 + y / 400 + T[m as usize - 1] + d) % 7
}
pub fn ago(t: i64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let s = now - (t / 10_000_000 - 11_644_473_600);
    match s { i64::MIN..60 => t!("ago.now").into(), 60..3600 => t!("ago.minutes", s / 60), 3600..86400 => t!("ago.hours", s / 3600), _ => t!("ago.days", s / 86400) }
}

pub fn dock_menu_items(cfg: &crate::config::Config, id: &str, multi: bool) -> Vec<Mi> {
    let mut v = vec![
        mi(t!("menu.magnify"), Act::Toggle("magnify")).check(cfg.magnify),
        mi(t!("menu.dock.hide"), Act::Toggle("autohide")).check(cfg.autohide),
        if !multi { mi(t!("menu.bar.show"), Act::Toggle("bar")).check(cfg.bar) } else { mi(t!("menu.bar.here"), Act::Screen(id.into(), false)).check(cfg.bar_on()) },
    ];
    if multi { v.push(mi(t!("menu.dock.here"), Act::Screen(id.into(), true)).check(cfg.dock_on())); }
    v.extend([sep(), mi(t!("menu.settings"), Act::Settings), sep(), mi(t!("menu.quit"), Act::Quit)]);
    v
}

pub fn bar_menu_items(cfg: &crate::config::Config, id: &str, multi: bool) -> Vec<Mi> {
    let mut v = vec![mi(t!("menu.bar.hide"), Act::Toggle("bar_autohide")).check(cfg.bar_autohide)];
    if cfg.dock_on() { v.push(mi(t!("menu.dock.hide"), Act::Toggle("autohide")).check(cfg.autohide)); }
    v.push(if !multi { mi(t!("menu.dock.show"), Act::Toggle("dock")).check(cfg.dock) } else { mi(t!("menu.dock.here"), Act::Screen(id.into(), true)).check(cfg.dock_on()) });
    if multi { v.push(mi(t!("menu.bar.here"), Act::Screen(id.into(), false)).check(cfg.bar_on())); }
    v.extend([sep(), mi(t!("menu.settings"), Act::Settings), sep(), mi(t!("menu.quit"), Act::Quit)]);
    v
}

#[allow(dead_code)]
fn _i(_: Instant) {}

#[cfg(test)]
mod tests {
    #[test]
    fn wifi_label_fits() {
        let fits = |s: &str| s.chars().count() <= 4;
        assert_eq!(super::wifi_label("Home", fits), "Home");
        assert_eq!(super::wifi_label("中文📶-5G", fits), "中文📶…");
    }

    use super::*;
    #[test]
    fn prefs_up_needs_a_matching_press() {
        let mut pressed = false; // 切页或失焦已取消按压
        assert!(!accept_up(&Kind::Settings, 0, &mut pressed, false));
        pressed = true;
        assert!(accept_up(&Kind::Settings, 1, &mut pressed, false));
        assert!(!accept_up(&Kind::Settings, 1, &mut pressed, true));
        assert!(accept_up(&Kind::Settings, 0, &mut pressed, true));
        assert!(!accept_up(&Kind::Settings, 0, &mut pressed, false));
        assert!(accept_up(&Kind::Apps, 0, &mut pressed, false));
    }
    #[test]
    fn prefs_busy_during_input_or_press() {
        let mut p = Popup::new(Kind::Settings, Surface::bare(windows::core::w!("STATIC"), false, 1.0).unwrap(), At::Center);
        assert!(!p.prefs_busy());
        p.focus = Some("text".into());
        assert!(p.prefs_busy());
        p.focus = None;
        p.draft = Some(String::new());
        assert!(p.prefs_busy());
        p.draft = None;
        p.drag = Some((R::default(), Act::PlugSlide("n".into())));
        assert!(p.prefs_busy());
        p.drag = None;
        p.prefs_pressed = true;
        assert!(p.prefs_busy());
        p.prefs_pressed = false;
        assert!(!p.prefs_busy());
    }
    #[test]
    fn prefs_writeback_while_dragging_with_text_focus() {
        let mut p = Popup::new(Kind::Settings, Surface::bare(windows::core::w!("STATIC"), false, 1.0).unwrap(), At::Center);
        p.page = Some("a".into());
        p.focus = Some("text".into());
        assert!(!p.editing_set("a", "text"));
        p.draft = Some("draft".into());
        p.drag = Some((R::default(), Act::PlugSlide("n".into())));
        assert!(p.editing_set("a", "text") && p.editing_set("a", "n"));
        assert!(!p.editing_set("b", "text") && !p.editing_set("b", "n") && !p.editing_set("a", "other"));
        p.draft = None;
        p.drag = None;
        assert!(!p.editing_set("a", "text") && !p.editing_set("a", "n"));
    }
    #[test]
    fn calendar() {
        assert_eq!(weekday(2026, 12, 23), 3);
        assert_eq!(weekday(2024, 2, 29), 4);
        assert_eq!((days(2024, 2), days(2026, 2), days(1900, 2)), (29, 28, 28));
    }
    #[test]
    fn bar_and_dock_self_menus_are_distinct() {
        let mut cfg = crate::config::Config::default();
        cfg.o.bar_autohide = true;
        cfg.o.autohide = false;
        let bar = bar_menu_items(&cfg, "m1", false);
        assert_eq!(bar[0].text, "自动隐藏顶栏");
        assert!(bar[0].check);
        assert!(matches!(bar[0].act, Act::Toggle("bar_autohide")));
        assert_eq!(bar[1].text, "自动隐藏 Dock");
        assert!(!bar[1].check);
        assert!(matches!(bar[1].act, Act::Toggle("autohide")));
        assert!(bar.iter().any(|i| i.text == "显示 Dock" && matches!(i.act, Act::Toggle("dock"))));

        let dock = dock_menu_items(&cfg, "m1", false);
        assert_eq!(dock[1].text, "自动隐藏 Dock");
        assert!(matches!(dock[1].act, Act::Toggle("autohide")));
        assert!(dock.iter().any(|i| i.text == "显示顶栏" && matches!(i.act, Act::Toggle("bar"))));

        // 关闭 Dock 时，顶栏右键菜单不再显示多余的「自动隐藏 Dock」
        cfg.o.dock = false;
        let bar_no_dock = bar_menu_items(&cfg, "m1", true);
        assert!(!bar_no_dock.iter().any(|i| i.text == "自动隐藏 Dock"));
        assert!(bar_no_dock.iter().any(|i| i.text == "在这块屏幕显示顶栏"));
        assert!(bar_no_dock.iter().any(|i| i.text == "在这块屏幕显示 Dock"));
    }
    #[test]
    fn tray_rclick_menu_lifecycle() {
        // 刚右键还在等应用弹菜单：保持打开
        assert_eq!(tray_menu_step(false, 80, false, true, false, true, false), (false, MenuAct::Keep));
        assert_eq!(tray_menu_step(false, 80, false, false, true, false, false), (false, MenuAct::Keep));
        // 系统右键菜单（#32768）弹出中：标记已出现并保持打开
        assert_eq!(tray_menu_step(false, 120, true, false, true, false, false), (true, MenuAct::Keep));
        // 自绘弹出菜单（微信 / QQ 等无标题弹窗）打开中：保持打开
        assert_eq!(tray_menu_step(false, 120, false, false, true, true, true), (true, MenuAct::Keep));
        // 按 Esc 取消菜单后焦点留在应用的隐藏托盘窗：把焦点还给溢出面板
        assert_eq!(tray_menu_step(true, 600, false, false, true, false, false), (true, MenuAct::Refocus));
        // 菜单里点了「显示窗口 / 选项」打开正常窗口或对话框：自动收起面板
        assert_eq!(tray_menu_step(true, 600, false, false, true, true, false), (true, MenuAct::Close));
        // 点到别的程序或桌面：自动收起面板
        assert_eq!(tray_menu_step(true, 600, false, false, false, true, false), (true, MenuAct::Close));
        // 点回溢出面板本身：停止轮询，保持打开
        assert_eq!(tray_menu_step(true, 600, false, true, false, true, false), (true, MenuAct::Done));
        // 应用本身忽略右键、500ms 未弹出菜单：停止轮询且保持打开
        assert_eq!(tray_menu_step(false, 520, false, true, false, true, false), (false, MenuAct::Done));
    }
    #[test]
    fn preview_slot_adapts_aspect_and_validates_dwm_size() {
        assert_eq!(preview_slot(Some(1548.0 / 1059.0)), (181.0, 124.0));
        assert_eq!(preview_slot(Some(16.0 / 9.0)), (220.0, 124.0));
        assert_eq!(preview_slot(Some(2560.0 / 1306.0)), (224.0, 114.0));
        assert_eq!(preview_slot(Some(0.6)), (132.0, 124.0));
        assert_eq!(preview_slot(None), (184.0, 112.0));

        assert!(valid_thumb_size(1548, 1059, true));
        assert!(!valid_thumb_size(160, 28, true));
        assert!(!valid_thumb_size(0, 0, false));
        assert!(valid_thumb_size(160, 28, false));
    }
    #[test]
    fn menu_cascade_side_and_flip() {
        // 右侧空间充足：展开在父菜单右侧，第一项与父行齐平（含阴影边距 M）
        assert_eq!(cascade_pos(400.0, 580.0, 200.0, 180.0, 120.0, 1920.0, 1080.0), (584.0 - M, 195.0 - M));
        // 靠屏幕右边放不下：自动翻到父菜单左侧
        assert_eq!(cascade_pos(1700.0, 1880.0, 200.0, 180.0, 120.0, 1920.0, 1080.0), (1516.0 - M, 195.0 - M));
        // 靠屏幕底部放不下：自动向上收齐不越屏
        assert_eq!(cascade_pos(400.0, 580.0, 1020.0, 180.0, 140.0, 1920.0, 1080.0), (584.0 - M, 934.0 - M));
    }
    #[test]
    fn note_window_picker_handles_desktop_uwp_pwa_and_mru() {
        let win = |hwnd, exe: &str, aumid: &str, title: &str| tasks::Win { hwnd, exe: exe.into(), aumid: aumid.into(), title: title.into(), ..Default::default() };
        let wins = vec![
            win(10, "C:\\Apps\\Antigravity.exe", "", "DeskGlaze Capybara 插件优化 - Antigravity"),
            win(11, "C:\\Apps\\Antigravity.exe", "", "OtherRepo - Antigravity"),
            win(20, "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe", "Chrome", "GitHub - Google Chrome"),
            win(21, "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe", "Chrome._crx_mail", "Mail"),
            win(30, "C:\\Windows\\System32\\ApplicationFrameHost.exe", "Microsoft.Settings_8wekyb3d8bbwe!App", "设置"),
            win(31, "C:\\Windows\\System32\\ApplicationFrameHost.exe", "OpenAI.Codex_2p2nqsd0c76g0!App", "Codex"),
        ];
        let mut flash = std::collections::HashSet::new();
        let mru = vec![20, 11, 10];
        // 桌面 Electron 应用无窗口 AUMID，通过反查的 exe 命中，且无标题提示时按 MRU 选最近用过的
        assert_eq!(pick_note_window(&wins, &flash, &mru, "electron.app.Antigravity", Some("c:\\apps\\antigravity.exe"), None), Some(11));
        // 多窗口且通知正文提到另一窗口的工作区/会话标题时，精准切到匹配的那一扇
        assert_eq!(
            pick_note_window(&wins, &flash, &mru, "electron.app.Antigravity", Some("c:\\apps\\antigravity.exe"), Some(("Antigravity", "Antigravity", "Agent finished: DeskGlaze Capybara 插件优化"))),
            Some(10)
        );
        // 若另一扇窗口正在闪烁，优先切到正在闪烁的那扇
        flash.insert(10);
        assert_eq!(pick_note_window(&wins, &flash, &mru, "electron.app.Antigravity", Some("C:\\Apps\\Antigravity.exe"), None), Some(10));
        // 普通 Chrome 与 PWA 互相隔离；未打开的 PWA 不误切到普通 Chrome
        assert_eq!(pick_note_window(&wins, &flash, &mru, "Chrome", Some("C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe"), None), Some(20));
        assert_eq!(pick_note_window(&wins, &flash, &mru, "Chrome._crx_mail", Some("C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe"), None), Some(21));
        assert_eq!(pick_note_window(&wins, &flash, &mru, "Chrome._crx_closed", Some("C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe"), None), None);
        // UWP / MSIX 按精确 AUMID 匹配，不误命中同为 ApplicationFrameHost 的其他应用
        assert_eq!(pick_note_window(&wins, &flash, &mru, "OpenAI.Codex_2p2nqsd0c76g0!App", None, None), Some(31));
        assert_eq!(pick_note_window(&wins, &flash, &mru, "Other.Uwp_8wekyb3d8bbwe!App", None, None), None);
        // 闪烁代记（路径直接作 aumid）也能按 exe 命中并避开 PWA
        assert_eq!(pick_note_window(&wins, &flash, &mru, "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe", Some("C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe"), None), Some(20));
    }
    #[test]
    fn note_open_grace_and_recent_system_dedup() {
        let t0 = Instant::now();
        let log = vec![("c:\\apps\\antigravity.exe".to_string(), t0)];
        assert!(recently_opened(&log, "C:\\Apps\\Antigravity.exe", t0 + Duration::from_millis(500)));
        assert!(!recently_opened(&log, "C:\\Apps\\Antigravity.exe", t0 + Duration::from_millis(3500)));
        assert!(!recently_opened(&log, "C:\\Apps\\Weixin.exe", t0 + Duration::from_millis(500)));

        let now = 200_000_000_000i64;
        let sys = Note { id: 100, app: "A".into(), aumid: "electron.app.Antigravity".into(), title: "t".into(), body: "b".into(), time: now - 5 * 10_000_000 };
        let old = Note { time: now - 30 * 10_000_000, ..sys.clone() };
        let loc = Note { id: 0xF000_0001, aumid: "C:\\Apps\\Antigravity.exe".into(), ..sys.clone() };
        assert!(is_recent_system_note(&sys, now));
        assert!(!is_recent_system_note(&old, now));
        assert!(!is_recent_system_note(&loc, now));
    }
}
