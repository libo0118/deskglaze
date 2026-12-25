//! 弹出面板：菜单、控制中心、日历与通知、应用列表、托盘溢出、窗口预览、设置、通知横幅。
//! 立即模式：每次绘制时登记可点击区域，点击后执行对应 Act。
use crate::app::*;
use crate::bar::{clean, vol_glyph, wifi_glyph, Hit};
use crate::config::Pin;
use crate::dock::K;
use crate::gfx::*;
use crate::jump::Jump;
use crate::notify::Note;
use crate::tasks;
use crate::*;
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Dwm::*;

pub const M: f32 = 12.0;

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
    None, Launch(String, String), Keys(Vec<VIRTUAL_KEY>), Activate(isize), CloseWin(isize), CloseAll(Vec<isize>), Min(isize), Zoom(isize), MinAll(Vec<isize>),
    Pin(String), Unpin(String), Cmd(isize, u32), Sub(isize, isize, i32), Confirm(String, Box<Act>), Lock, Sleep, Shut(&'static str), Settings, Quit,
    EmptyBin, Vol, Mute, Bright, Wifi, Bt, /** 无线局域网面板 */ Wlan(crate::wifi::Do), Dark, Output(String), Media(u8), NoteOpen(u32, String), NoteDel(u32), NoteDelMany(Vec<u32>), NoteGroup(String), NoteMute(String), NoteClear, NoteAsk, Month(i32),
    App(String), PinApp(String, String), AppsTab(u8), /** 切换「选择常驻图标」 */ TrayEdit, /** 托盘图标常驻 / 收起，键见 Config::tray_key */ TrayKeep(String, bool), /** 恢复自动 */ TrayAuto, /** 应用面板的分组 */ Group(crate::launcher::Do), AppsJump(f32), AppsFocus, AppsClear, AppsHide(String), AppsUnhide, KindMenu(String), SetKind(String, u8), Toggle(&'static str), Slide(&'static str), Tray(isize, u32),
    Tab(usize), Pick(&'static str, u8), Accent(u32), Preset(usize), ClockFmt(&'static str), AppsKey(&'static str), Place(u8, usize), Shift(u8, i32),
    Plug(String), PlugRun(String), PlugReload, PlugDir, PickIcon(String), ClearIcon(String), Reload,
    /// 设置窗口：0 关闭 1 最小化 2 最大化；拖边调大小（1 左 2 右 4 上 8 下）；小节；搜索结果
    Win(u8), WinMove, WinSize(u8), Sec(usize), Jump(usize), FindClear, /** 在线更新：0 检查 1 下载 2 安装 */ Update(u8),
    /// 打开设置的某一页；控制中心模块开关、排序、恢复；应用面板样式；倒计时等灵动岛操作
    Goto(usize), Ctl(u8), CtlMove(u8, i32), CtlReset, Monitor, /** 方案：(第几个, 是否保存) */ Slot(u8, bool), AppsView(u8), AppsViews, Layout(usize), IconDir, IconReset, Isle(crate::island::Do),
    /** 面板里的动作 */ Ui(String), /** 点了插件的提醒 */ PlugOpen(String), /** 顶栏插件前移 / 后移 */ PlugShift(String, i32), PlugPage(String), PlugSet(String, String), PlugSlide(String), PlugFocus(String), PlugReset, StoreGet(String), StoreList, /** 商店里选分类 */ StoreTab(usize), StoreClear, PlugDrop(String),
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
pub enum Kind { Menu(Vec<Mi>), Control, Tray, Clock, Notes, Apps, Settings, Preview(String), Toast(Note), Monitor, Wifi, /** 插件自己的面板 */ Panel(String) }
impl Kind {
    pub fn id(&self) -> u32 {
        match self { Kind::Menu(_) => 1, Kind::Control => 2, Kind::Tray => 3, Kind::Clock => 4, Kind::Apps => 5, Kind::Settings => 6, Kind::Preview(_) => 7, Kind::Toast(_) => 8, Kind::Panel(s) => 100 + s.bytes().fold(7u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32)) % 1_000_000, Kind::Notes => 9, Kind::Monitor => 10, Kind::Wifi => 11 }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum At { Below(f32), BelowRight(f32), /** 以 x 为中心，贴着顶栏 */ Mid(f32), /** 左右两侧的 Dock 旁边：(纵向中心, 离边距离, 右侧) */ Beside(f32, f32, bool), Above(f32, f32), Center, /** 通知位置：0 右上 1 中上 2 左上 3 右下 */ Corner(u8), /** 左上角 */ Free(f32, f32), /** 鼠标处，放不下时翻到另一侧 */ Point(f32, f32) }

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

pub struct Popup {
    pub kind: Kind,
    pub surf: Surface,
    pub at: At,
    hits: Vec<(R, Act)>,
    pub mouse: (f32, f32),
    pub scroll: f32,
    pub tab: usize,
    pub max: f32,
    pub query: String,
    pub month: i32,
    pub drag: Option<(R, Act)>,
    thumbs: Vec<isize>,
    pub sel: usize,
    /// 以下只有设置窗口使用：插件子页面、正在输入的键、最小化、最大化、拖动起点、最大化前的位置
    pub page: Option<String>,
    /// 商店里选中的分类
    pub pick: usize,
    pub focus: Option<String>,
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
}
impl Drop for Popup {
    fn drop(&mut self) { if matches!(self.kind, Kind::Wifi) { crate::wifi::stop(); } for t in self.thumbs.drain(..) { unsafe { let _ = DwmUnregisterThumbnail(t); } } }
}
impl Popup {
    pub fn new(kind: Kind, surf: Surface, at: At) -> Popup {
        Popup { kind, surf, at, hits: vec![], mouse: (-1.0, -1.0), scroll: 0.0, tab: 0, max: 0.0, query: String::new(), month: 0, drag: None, thumbs: vec![], sel: 0, page: None, pick: 0, focus: None, min: false, zoom: false, grab: (0, 0), back: at, sec: 0, find: String::new(), found: vec![], finding: false, base: R::new(0.0, 0.0, 0.0, 0.0), from: 0 }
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

fn shorten(s: &str, n: usize) -> String { if s.chars().count() > n { s.chars().take(n - 1).chain(['…']).collect() } else { s.into() } }

impl App {
    pub fn system_menu(&self) -> Vec<Mi> {
        vec![
            mi(t!("menu.about"), l("ms-settings:about")), sep(), mi(t!("menu.system"), l("ms-settings:")), mi(t!("menu.store"), l("ms-windows-store:")), mi(t!("menu.settings"), Act::Settings), sep(),
            mi(t!("monitor.taskmgr"), l("taskmgr.exe")).hint("Ctrl+Shift+Esc"), mi(t!("menu.run"), Act::Keys(vec![VK_LWIN, VK_R])).hint("Win+R"), mi(t!("menu.terminal"), l("wt.exe")), sep(),
            mi(t!("menu.sleep"), Act::Sleep), mi(t!("menu.restart"), Act::Confirm(t!("ask.restart").into(), Box::new(Act::Shut("/r")))), mi(t!("menu.shutdown"), Act::Confirm(t!("ask.shutdown").into(), Box::new(Act::Shut("/s")))), sep(),
            mi(t!("menu.lock"), Act::Lock).hint("Win+L"), mi(t!("menu.signout"), Act::Confirm(t!("ask.signout").into(), Box::new(Act::Shut("/l")))), sep(),
            mi(t!("menu.quit"), Act::Quit),
        ]
    }
    pub fn user_menu(&self) -> Vec<Mi> {
        vec![
            head(&crate::user::get().0), mi(t!("menu.account"), l("ms-settings:yourinfo")), mi(t!("menu.signin"), l("ms-settings:signinoptions")), sep(),
            mi(t!("menu.lock"), Act::Lock).hint("Win+L"), mi(t!("menu.sleep"), Act::Sleep), mi(t!("menu.signout"), Act::Confirm(t!("ask.signout").into(), Box::new(Act::Shut("/l")))), sep(),
            mi(t!("menu.restart"), Act::Confirm(t!("ask.restart").into(), Box::new(Act::Shut("/r")))), mi(t!("menu.shutdown"), Act::Confirm(t!("ask.shutdown").into(), Box::new(Act::Shut("/s")))),
        ]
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
    fn launch_target(&self, w: &tasks::Win) -> String { self.dock.items.iter().find(|i| i.key == w.key).map(|i| i.target.clone()).unwrap_or(w.exe.clone()) }

    pub fn window_menu(&self) -> Vec<Mi> {
        let f = self.front();
        let mut v = vec![
            mi(t!("menu.minimize"), Act::Min(f)), mi(t!("menu.zoom"), Act::Zoom(f)), sep(), mi(t!("menu.left"), Act::Keys(vec![VK_LWIN, VK_LEFT])).hint("Win+←"), mi(t!("menu.right"), Act::Keys(vec![VK_LWIN, VK_RIGHT])).hint("Win+→"),
            mi(t!("menu.snap"), Act::Keys(vec![VK_LWIN, VK_Z])).hint("Win+Z"), sep(), mi(t!("menu.taskview"), Act::Keys(vec![VK_LWIN, VK_TAB])).hint("Win+Tab"), mi(t!("menu.desktop"), Act::Keys(vec![VK_LWIN, VK_D])).hint("Win+D"),
            mi(t!("menu.desk.new"), Act::Keys(vec![VK_LWIN, VK_CONTROL, VK_D])),
        ];
        if let Some(w) = self.active() {
            v.push(sep());
            for x in self.wins.iter().filter(|x| x.key == w.key).take(12) { v.push(mi(&shorten(&x.title, 36), Act::Activate(x.hwnd)).check(x.hwnd == f)); }
        }
        v
    }

    pub fn dock_menu(&self, i: usize) -> Vec<Mi> {
        let it = &self.dock.items[i];
        match it.k {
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
                // 若已有托盘实例（如关闭主窗口后的微信/飞书），上面已列出唤醒项，这里提供「新建窗口」以支持多开
                v.push(mi(if it.wins.is_empty() && trays.is_empty() { t!("menu.open") } else { t!("menu.window.new") }, l(&it.target)));
                v.push(if it.pinned { mi(t!("menu.unpin"), Act::Unpin(it.key.clone())) } else { mi(t!("menu.pin"), Act::Pin(it.key.clone())) });
                v.push(mi(t!("menu.icon"), Act::PickIcon(it.key.clone())));
                if !it.icon.is_empty() { v.push(mi(t!("menu.icon.reset"), Act::ClearIcon(it.key.clone()))); }
                if !exe.is_empty() && !id.contains('!') { v.push(mi(t!("menu.reveal"), Act::Launch("explorer.exe".into(), format!("/select,\"{exe}\"")))); }
                if !it.wins.is_empty() { v.extend([sep(), mi(t!("menu.hide"), Act::MinAll(it.wins.clone())), mi(t!("menu.exit"), Act::CloseAll(it.wins.clone()))]); }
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
            v.push(if l.sep { sep() } else if let Some(c) = media { mi(&t, Act::Media(c as u8)) } else if !l.open.is_empty() { mi(&t, Act::Launch(l.open, l.args)) } else if l.refresh { mi(&t, Act::PlugRun(p.id.clone())) } else { Mi { kind: 3, on: false, ..mi(&t, Act::None) } });
        }
        v.push(sep());
        if !p.fields.is_empty() { v.push(mi(t!("menu.plugin.settings"), Act::PlugPage(p.id.clone()))); }
        if !p.run.is_empty() { v.push(mi(t!("menu.plugin.refresh"), Act::PlugRun(p.id.clone()))); }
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
        if matches!(kind, Kind::Settings) { return self.open_prefs(); }
        if !matches!(kind, Kind::Toast(_)) { self.close_others(); }
        // 从一个面板直接换到另一个时，沿用前一个记下的
        let front = unsafe { GetForegroundWindow() }.0 as isize;
        let from = if self.is_prefs(front) { front } else { self.pop.as_ref().map_or(0, |p| p.from) };
        // 横幅与面板互不影响
        if !matches!(kind, Kind::Toast(_)) {
            if matches!(self.pop, Some(Popup { kind: Kind::Apps, .. })) { self.icons.apps_close(); }
            self.pop = None;
            self.sub = None;
        }
        if matches!(&kind, Kind::Menu(v) if v.is_empty()) { return; }
        let passive = matches!(kind, Kind::Preview(_) | Kind::Toast(_));
        if matches!(kind, Kind::Apps) {
            self.icons.apps_open(self.ctl, false);
            self.used = crate::launcher::used();
        }
        let Ok(surf) = Surface::new(&self.g, SURF_CLASS, !passive, self.scale) else { return };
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
        if !passive && !cfg!(feature = "shot") && self.tray_drag.is_none() { unsafe { let _ = SetForegroundWindow(h); } }
        if matches!(self.pop, Some(Popup { kind: Kind::Apps, .. })) && self.cfg.apps_view == 2 && self.cfg.dock_on() { self.dock.surf.raise(); }
        self.apps_focus();
        self.dock.dirty = true;
    }

    pub fn close_pop(&mut self) {
        self.tray_menu = None;
        self.untimer(T_TRAY_MENU);
        let Some(p) = self.pop.take() else { return };
        // 面板用过的内存过几秒还给系统（见 T_TRIM）
        self.timer(T_TRIM, 5000);
        if matches!(p.kind, Kind::Control | Kind::Monitor) { crate::monitor::stop(); }
        let (apps, front) = (matches!(p.kind, Kind::Apps), unsafe { GetForegroundWindow() } == p.surf.hwnd);
        if matches!(p.kind, Kind::Panel(_)) { self.untimer(T_PANEL); self.icons.drop_pics(self.prefs.is_some()); }
        // 焦点还给原来的应用
        // 菜单里的操作针对这块屏最前面的窗口，焦点也还给它
        let to = if matches!(p.kind, Kind::Menu(_)) && self.front() != 0 { self.front() } else if self.is_prefs(p.from) && unsafe { IsWindowVisible(tasks::hw(p.from)) }.as_bool() { p.from } else { self.fg };
        if front && to != 0 && !cfg!(feature = "shot") { unsafe { let _ = SetForegroundWindow(tasks::hw(to)); } }
        // 正在处理右键菜单时 sub 里换进来的是面板，不能动
        if !matches!(p.kind, Kind::Menu(_)) { self.sub = None; self.note_open.clear(); }
        drop(p);
        if apps && !matches!(self.sub, Some(Popup { kind: Kind::Apps, .. })) {
            self.icons.apps_close();
            self.sync_dock();
        }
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

    /// 打开已经在运行的程序：有窗口就切过去；收在托盘里的点它的托盘图标，跟主人自己点一样
    fn open_exe(&mut self, exe: &str) {
        if let Some(h) = self.wins.iter().find(|w| w.exe.eq_ignore_ascii_case(exe)).map(|w| w.hwnd) { return self.win_show(h); }
        let i = tray::ICONS.lock().unwrap().iter().find(|i| i.exe.eq_ignore_ascii_case(exe)).map(|i| (i.hwnd, i.uid));
        match i { Some((h, u)) => self.tray_click(h, u, 0), None => tasks::launch(exe, "") }
    }
    /// 应用用闪烁提醒有新消息：记进通知中心，并弹横幅
    pub fn alert(&mut self, exe: &str) {
        if !self.cfg.tray_notes || exe.is_empty() || self.wins.iter().any(|w| w.hwnd == self.fg && w.exe.eq_ignore_ascii_case(exe)) { return; }
        let name = self.wins.iter().find(|w| w.exe.eq_ignore_ascii_case(exe)).map(|w| self.name_of(w))
            .or_else(|| tray::ICONS.lock().unwrap().iter().find(|i| i.exe.eq_ignore_ascii_case(exe)).map(|i| i.name()))
            .unwrap_or_else(|| std::path::Path::new(exe).file_stem().unwrap_or_default().to_string_lossy().into());
        notify::local(&name, exe);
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
        if !self.cfg.own_toasts || self.cfg.dnd || self.full { notify::FRESH.lock().unwrap().clear(); return; }
        self.show_note(n);
    }
    fn show_note(&mut self, n: Note) {
        if self.isle_note(&n) { return; }
        self.open(Kind::Toast(n), At::Corner(self.cfg.toast_pos));
        self.timer(T_TOAST, (self.cfg.toast_secs * 1000.0) as u32);
    }
    /// 没有应用图标时画的符号
    pub fn note_icon(&self, n: &Note) -> u32 { n.plug().and_then(|id| self.plugins.list.iter().find(|p| p.id == id)).map(|p| p.say_icon).filter(|c| *c != 0).unwrap_or(0xEA8F) }
    pub fn draw_toast(&mut self) {
        if self.away() { return self.home(|a| a.draw_toast()); }
        let Some(mut p) = self.toast.take() else { return };
        self.render(&mut p);
        self.toast = Some(p);
    }
    pub fn draw_pop(&mut self) {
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
    fn shimmer_tick(&mut self) { if self.shimmer.take() { self.timer(T_SHOP, 33); } }
    /// 圆角：没有指定时，液态玻璃更圆；设置是普通窗口
    pub fn pop_rad(&self, k: &Kind) -> f32 {
        let soft = self.pop_look(k).0 == crate::config::LIQUID;
        let own = self.cfg.panel_radius;
        match k {
            Kind::Apps if self.cfg.apps_view == 2 => 0.0,
            Kind::Apps if self.cfg.apps_radius > 0.0 => self.cfg.apps_radius,
            Kind::Apps if soft => 28.0,
            Kind::Settings => if soft { 18.0 } else { 11.0 },
            Kind::Menu(_) if own > 0.0 => own.min(14.0),
            Kind::Preview(_) if own > 0.0 => own.min(16.0),
            _ if own > 0.0 => own,
            Kind::Menu(_) => if soft { 13.0 } else { 9.0 },
            Kind::Preview(_) => if soft { 14.0 } else { 11.0 },
            Kind::Notes => if soft { 22.0 } else { 16.0 },
            _ => if soft { 24.0 } else { 16.0 },
        }
    }
    /// 面板材质：(风格, 底色浓度)。应用面板可以单独设置，否则跟随面板，面板再跟随 Dock
    pub fn pop_look(&self, k: &Kind) -> (u8, f32) {
        let c = &self.cfg;
        match k {
            Kind::Apps if c.apps_style > 0 => (c.apps_style - 1, c.apps_alpha),
            Kind::Settings => self.g.panel(),
            _ if c.panel_style > 0 => (c.panel_style - 1, c.panel_alpha),
            _ => self.g.panel(),
        }
    }
    pub fn open_notes(&mut self) {
        notify::send(notify::Cmd::Sync);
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
        let (w, h, max) = self.content(&self.g, p, &mut hits, &mut thumbs);
        self.g.dry.set(false);
        p.max = max;
        p.scroll = p.scroll.clamp(0.0, max);
        let s = self.scale;
        let (sw, sh) = ((self.screen.right - self.screen.left) as f32 / s, (self.screen.bottom - self.screen.top) as f32 / s);
        let (fw, fh) = (w + 2.0 * M, h + 2.0 * M);
        let top = self.cfg.bar_top();
        // 顶栏在底部时向上弹出
        let hang = |d: f32| if self.cfg.low() { sh - self.cfg.bar_bot() - d - h - M } else { top + d - M };
        // 全屏的应用面板铺满屏幕
        let full = matches!(p.kind, Kind::Apps) && self.cfg.apps_view == 2;
        let spot = matches!(p.kind, Kind::Apps) && self.cfg.apps_view == 6;
        let (x, y) = match if full { At::Center } else { p.at } {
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
            At::Center => ((sw - fw) / 2.0, (sh - fh) / 2.0),
        };
        let (x, y) = if full { (0.0, 0.0) } else if matches!(p.at, At::Free(..)) { (x.clamp(90.0 - fw, sw - 90.0), y.clamp(top - M, sh - 60.0)) } else { (x.clamp(-M + 6.0, (sw - fw + M - 6.0).max(-M + 6.0)), y.max(0.0)) };
        let was = (p.surf.w, p.surf.h);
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
        if !loose { p.surf.glass(blur.then_some(plate), rad, op); }
        hits.clear();
        thumbs.clear();
        p.surf.draw_in(&self.g, 255, part, |g| {
            if full {
                // macOS 15 启动台：透出模糊壁纸的深色磨砂全屏遮罩 + 纯白高对比文字
                g.fill(plate, 0.0, rgba(0x0A0E1A, 0.46));
                g.ink.set(1);
                self.content(g, p, &mut hits, &mut thumbs);
                g.ink.set(0);
            } else {
                if !loose { g.plate(plate, rad, look); }
                self.content(g, p, &mut hits, &mut thumbs);
            }
        });
        if full && self.cfg.dock_on() { self.dock.surf.raise(); }
        if loose { let c = self.cards.borrow(); p.surf.glass_cards(if blur { &c } else { &[] }, op); }
        self.g.look.set(255);
        p.hits = hits;
        for t in p.thumbs.drain(..) { unsafe { let _ = DwmUnregisterThumbnail(t); } }
        for (src, r, iconic) in thumbs {
            unsafe {
                let Ok(t) = DwmRegisterThumbnail(p.surf.hwnd, tasks::hw(src)) else { continue };
                let sz = DwmQueryThumbnailSourceSize(t).unwrap_or_default();
                if valid_thumb_size(sz.cx, sz.cy, iconic) {
                    let k = (r.w / sz.cx as f32).min(r.h / sz.cy as f32);
                    let (tw, th) = (sz.cx as f32 * k, sz.cy as f32 * k);
                    let (tx, ty) = (r.x + (r.w - tw) / 2.0, r.y + (r.h - th) / 2.0);
                    if DwmUpdateThumbnailProperties(t, &DWM_THUMBNAIL_PROPERTIES {
                        dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY,
                        rcDestination: RECT {
                            left: (tx * s).round() as i32,
                            top: (ty * s).round() as i32,
                            right: ((tx + tw) * s).round() as i32,
                            bottom: ((ty + th) * s).round() as i32,
                        },
                        opacity: 255, fVisible: true.into(), ..Default::default()
                    }).is_ok() {
                        p.thumbs.push(t);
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
                        let on = i.on && (r.has(mx, my) || p.sel == k + 1);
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
            Kind::Wifi => self.wifi(g, p, hits),
            Kind::Panel(id) => self.panel(g, p, id, hits),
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
                    let bm = if self.cfg.tray_mono {
                        self.bar.tray_mono.borrow().get(&(i.rev, pop_fg_key)).and_then(|o| o.clone()).or_else(|| self.bar.tray.borrow().get(&i.rev).and_then(|o| o.clone()))
                    } else {
                        self.bar.tray.borrow().get(&i.rev).and_then(|o| o.clone())
                    };
                    if let Some(b) = bm {
                        let n = (self.cfg.bar_icon + 1.0).clamp(16.0, 20.0);
                        g.image(&b, R::new(r.x + (r.w - n) / 2.0, r.y + (r.h - n) / 2.0, n, n), if dim { 0.35 } else if edit && !on { 0.45 } else { 1.0 });
                    }
                    if edit && on { let q = R::new(r.x + 25.0, r.y + 25.0, 13.0, 13.0); g.fill(q, 6.5, g.accent); g.glyph(0xE73E, q, 8.0, rgba(0xFFFFFF, 1.0)); }
                    hits.push((r, if edit { Act::TrayKeep(self.cfg.tray_key(i, &ic), !on) } else { Act::Tray(i.hwnd, i.uid) }));
                }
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
                let v: Vec<_> = self.wins.iter().filter(|w| w.key == *key).take(6).collect();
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
                    self.dock.items.iter().chain(&self.dock.others).find(|i| i.key == *key).and_then(|it| {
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
                let r = R::new(M, M, 340.0, 74.0);
                hits.push((r, n.act()));
                let q = R::new(M + 14.0, M + 17.0, 40.0, 40.0);
                let t = notify::target(&n.aumid);
                match (self.icons.note(n.id), if n.aumid.is_empty() || n.plug().is_some() { None } else { self.icons.get(&t, &t, 0, 64) }) {
                    (Some((b, round)), _) => g.image_round(&b, q, if round { q.w / 2.0 } else { 9.0 }),
                    (_, Some(b)) => g.image(&b, q, 1.0),
                    _ => { g.fill(q, 10.0, g.accent); g.glyph(self.note_icon(n), q, 19.0, white); }
                }
                g.text(&n.app, R::new(M + 66.0, M + 9.0, 230.0, 16.0), 11.0, false, Al::L, fg2);
                g.text(&n.title, R::new(M + 66.0, M + 25.0, 258.0, 20.0), 13.0, true, Al::L, fg);
                g.text(&n.body.replace(['\n', '\r'], " "), R::new(M + 66.0, M + 44.0, 258.0, 20.0), 12.5, false, Al::L, fg);
                let c = R::new(M + 312.0, M + 6.0, 20.0, 20.0);
                if r.has(mx, my) { g.glyph(0xE711, c, 9.0, fg2); hits.push((c, if n.plug().is_some() { Act::None } else { Act::NoteDel(n.id) })); }
                (340.0, 74.0, 0.0)
            }
        }
    }

    /// 控制中心：按设置里的顺序自上而下排，同形状的相邻模块共用一行
    fn control(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>) -> (f32, f32, f32) {
        use crate::config::CTLS;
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
            let (id, name, ic, k) = CTLS[c as usize];
            let name = crate::lang::tr(name);
            if k != kind { if kind != 9 { flush(&mut y, kind, n); } (kind, n) = (k, 0); }
            match k {
                0 => {
                    let r = R::new(x0 + (n % 2) as f32 * (cw / 2.0 + 4.0), y + (n / 2) as f32 * 60.0, cw / 2.0 - 4.0, 52.0);
                    n += 1;
                    let label_w = r.w - if id == "wifi" { 70.0 } else { 54.0 };
                    let (s, ic, on, a): (String, u32, bool, Act) = match id {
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
                    };
                    // 有列表可看的：点图标是开关，点其他地方打开列表；没有硬件时只剩后者
                    let more = match id { "wifi" if inf.wifi.is_some() => Some(Act::Wlan(crate::wifi::Do::Open)), "wifi" => Some(l("ms-availablenetworks:")), "bt" => Some(l("ms-settings:bluetooth")), _ => None };
                    let dot = R::new(r.x + 7.0, r.y + 7.0, 38.0, 38.0);
                    let at = more.is_some() && dot.has(mx, my);
                    g.fill(r, g.soft(14.0), g.card());
                    if r.has(mx, my) && !at { g.fill(r, g.soft(14.0), g.hover()); }
                    if at { g.circle(r.x + 26.0, r.y + 26.0, 18.5, g.hover()); }
                    if more.is_some() { g.glyph(0xE76C, R::new(r.x + r.w - 18.0, r.y, 12.0, r.h), 8.0, g.fg2()); }
                    g.circle(r.x + 26.0, r.y + 26.0, 15.0, if on { g.accent } else { g.hover() });
                    let ic_c = if on { rgba(0xFFFFFF, 1.0) } else { g.fg() };
                    let ir = R::new(r.x + 18.0, r.y + 18.0, 16.0, 16.0);
                    if !(self.cfg.mac_icons && crate::mac_icons::draw_ctl(g, id, ir, ic_c)) {
                        g.glyph(ic, R::new(r.x + 11.0, r.y + 11.0, 30.0, 30.0), 14.0, ic_c);
                    }
                    g.text(name, R::new(r.x + 49.0, r.y + 8.0, r.w - 54.0, 18.0), 12.5, true, Al::L, g.fg());
                    g.text(&s, R::new(r.x + 49.0, r.y + 26.0, label_w, 16.0), 11.0, false, Al::L, g.fg2());
                    match more { Some(m) => { hits.push((r, m)); hits.push((dot, a)); } None => hits.push((r, a)) }
                }
                2 => {
                    let bw = (cw - 32.0) / 5.0;
                    let b = R::new(x0 + (n % 5) as f32 * (bw + 8.0), y + (n / 5) as f32 * 60.0, bw, 52.0);
                    n += 1;
                    let win = |k: &[VIRTUAL_KEY]| Act::Keys(std::iter::once(VK_LWIN).chain(k.iter().copied()).collect());
                    let a = match id {
                        "shot" => win(&[VK_SHIFT, VK_S]), "record" => win(&[VK_SHIFT, VK_R]), "cast" => win(&[VK_K]), "clip" => win(&[VK_V]), "desk" => win(&[VK_D]), "emoji" => win(&[VK_OEM_PERIOD]),
                        "night" => l("ms-settings:nightlight"), "power" => l("ms-settings:powersleep"), "calc" => l("calc.exe"), "task" => l("taskmgr.exe"), "term" => l("wt.exe"), "files" => l("explorer.exe"),
                        "monitor" => Act::Monitor, "lock" => Act::Lock, "sleep" => Act::Sleep, "shut" => Act::Confirm(t!("ask.shutdown").into(), Box::new(Act::Shut("/s"))), _ => l("ms-settings:"),
                    };
                    g.fill(b, g.soft(13.0), g.card());
                    if b.has(mx, my) { g.fill(b, g.soft(13.0), g.hover()); }
                    let ir = R::new(b.x + (bw - 18.0) / 2.0, b.y + 9.0, 18.0, 18.0);
                    if !(self.cfg.mac_icons && crate::mac_icons::draw_ctl(g, id, ir, g.fg())) {
                        g.glyph(ic, R::new(b.x, b.y + 5.0, bw, 26.0), 16.0, g.fg());
                    }
                    g.text(name, R::new(b.x, b.y + 31.0, bw, 16.0), 10.5, false, Al::C, g.fg2());
                    hits.push((b, a));
                }
                _ => y += self.control_row(g, p, hits, id, &inf, R::new(x0, y, cw, 0.0)),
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

    /// 占整行的模块；返回占用高度，0 表示当前没有内容
    fn control_row(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>, id: &str, inf: &app::Info, r: R) -> f32 {
        let (mx, my) = p.mouse;
        let (y, cw) = (r.y, r.w);
        match id {
            "media" => {
                let Some(m) = &inf.media else { return 0.0 };
                let r = R { h: 58.0, ..r };
                g.fill(r, g.soft(14.0), g.card());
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
                g.fill(R { h: 62.0, ..r }, g.soft(14.0), g.card());
                g.text(t!("control.display"), R::new(r.x + 14.0, y + 6.0, 200.0, 18.0), 12.0, true, Al::L, g.fg());
                if self.cfg.mac_icons { crate::mac_icons::draw_ctl(g, "bright", R::new(r.x + 14.0, y + 32.0, 18.0, 18.0), g.fg()); slider(g, hits, r.x + 40.0, y + 28.0, cw - 52.0, b, 0, Act::Bright); } else { slider(g, hits, r.x + 12.0, y + 28.0, cw - 24.0, b, 0xE706, Act::Bright); }
                70.0
            }
            "battery" => self.battery_card(g, r),
            "stats" => {
                let (cpu, mem) = crate::monitor::SNAP.lock().unwrap().as_ref().and_then(|s| Some((s.cpu.back()?.round() as u32, s.mem.back()?.round() as u32))).unwrap_or_else(crate::plugin::load);
                let r = R { h: 52.0, ..r };
                g.fill(r, g.soft(14.0), g.card());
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
                g.fill(R { h: 62.0 + extra, ..r }, g.soft(14.0), g.card());
                let (v, m) = self.st.vol.unwrap_or((0.0, true));
                g.text(t!("control.sound"), R::new(r.x + 14.0, y + 6.0, 200.0, 18.0), 12.0, true, Al::L, g.fg());
                let mr = R::new(r.x + cw - 60.0, y + 5.0, 48.0, 19.0);
                g.text(if m { t!("control.unmute") } else { t!("island.mute") }, mr, 11.0, false, Al::R, g.accent);
                hits.push((mr, Act::Mute));
                if self.cfg.mac_icons { crate::mac_icons::volume(g, R::new(r.x + 14.0, y + 32.0, 18.0, 18.0), self.st.vol, g.fg()); slider(g, hits, r.x + 40.0, y + 28.0, cw - 52.0, v, 0, Act::Vol); } else { slider(g, hits, r.x + 12.0, y + 28.0, cw - 24.0, v, vol_glyph(self.st.vol), Act::Vol); }
                if extra > 0.0 {
                    for (k, (id, n, on)) in outs.iter().take(6).enumerate() {
                        let q = R::new(r.x + 8.0, y + 60.0 + k as f32 * 26.0, cw - 16.0, 25.0);
                        if q.has(mx, my) { g.fill(q, 7.0, g.hover()); }
                        if *on { g.glyph(0xE73E, R::new(q.x + 4.0, q.y, 16.0, 25.0), 11.0, g.accent); }
                        g.text(n, R::new(q.x + 24.0, q.y, q.w - 28.0, 25.0), 12.0, false, Al::L, g.fg());
                        hits.push((q, Act::Output(id.clone())));
                    }
                }
                70.0 + extra
            }
        }
    }

    // ---------- 输入 ----------

    fn is_toast(&self, h: isize) -> bool { self.toast.as_ref().is_some_and(|p| p.surf.hwnd.0 as isize == h) }

    pub fn on_move(&mut self, h: isize, x: i32, y: i32) {
        if !self.away() && self.tray_drag_move(h, x, y) { return; }
        if h == self.dock.surf.hwnd.0 as isize { return self.dock_move(x, y); }
        if self.is_isle(h) { return self.island_move(x, y); }
        if h == self.dock.sensor.hwnd.0 as isize { let v = self.cfg.dock_pos != 0; self.dock.mouse = Some((if v { y } else { x } as f32 / self.scale, if v { self.dock.surf.w } else { self.dock.surf.h } as f32 / self.scale)); self.dock.dirty = true; self.timer(T_LEAVE, 400); return; }
        if h == self.bar.surf.hwnd.0 as isize {
            if self.bar_drag(x, y) { return; }
            let n = self.bar_hit(x, y);
            self.tray_hover(n.as_ref());
            let bar_key = n.as_ref().and_then(|h| self.bar_item(h)).map(|i| self.dock.items[i].key.as_str());
            let unmuted = crate::dock::should_clear_mute(self.dock.hover_mute.as_ref().map(|(k, pt)| (k.as_str(), *pt)), bar_key, crate::dock::cursor_pt(), true);
            if unmuted { self.dock.hover_mute = None; }
            if n != self.bar.hover || unmuted {
                let changed = n != self.bar.hover;
                self.bar.hover = n.clone();
                // 菜单已展开时，滑过相邻标题直接切换
                let menuish = matches!(n, Some(Hit::Logo | Hit::App | Hit::Edit | Hit::Window | Hit::Native(_)));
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
                if changed && menuish && matches!(&self.pop, Some(Popup { kind: Kind::Menu(_), at: At::Below(_), .. })) { self.bar_click(0, x, y); }
                if changed { self.draw_bar(); }
            }
            return;
        }
        let toast = self.is_toast(h);
        let Some(p) = (if toast { self.toast.as_mut() } else if self.is_pop(h) { self.pop.as_mut() } else { None }) else { return };
        let m = p.surf.to_logical(x, y);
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
        p.mouse = m;
        // 用方向键选的搜索结果，鼠标动一下不丢
        if !matches!(p.kind, Kind::Settings) { p.sel = 0; } else { crate::settings::edge(h, p.hit_act()); }
        if p.hit() != was || inside(old) != inside(m) { if toast { self.untimer(T_TOAST); self.draw_toast() } else { self.draw_pop() } }
    }

    pub fn on_leave(&mut self, h: isize) {
        if self.is_isle(h) { return self.island_leave(); }
        if h == self.dock.surf.hwnd.0 as isize {
            if self.dock.drag.is_none() { self.dock.mouse = None; }
            if !self.dock.cursor_over() && self.dock.cursor_at().is_none() { self.dock.hover_mute = None; }
            self.dock.dirty = true;
            self.dock.armed = false;
            // 离开的消息可能晚到，别把另一块屏刚开始的计时取消了
            if !self.rest.iter().any(|v| v.dock.armed) { self.untimer(T_HOVER); }
            self.timer(T_LEAVE, 220);
        } else if h == self.dock.sensor.hwnd.0 as isize {
            self.timer(T_LEAVE, 300);
        } else if h == self.bar.surf.hwnd.0 as isize {
            self.bar.hover = None;
            if !self.bar.cursor_over() && !self.dock.cursor_over() && self.dock.cursor_at().is_none() { self.dock.hover_mute = None; }
            self.tray_hover(None);
            if !self.dock.armed && !self.rest.iter().any(|v| v.dock.armed) { self.untimer(T_HOVER); }
            self.timer(T_LEAVE, 220);
            self.draw_bar();
        } else if self.is_toast(h) {
            if let Some(p) = &mut self.toast { p.mouse = (-1.0, -1.0); }
            self.timer(T_TOAST, 2500);
        } else if self.is_pop(h) {
            crate::settings::edge(h, None);
            if let Some(p) = &mut self.pop { p.mouse = (-1.0, -1.0); }
            self.draw_pop();
            self.timer(T_LEAVE, 220);
        }
    }

    pub fn on_down(&mut self, h: isize, b: u8, x: i32, y: i32) {
        if h == self.dock.surf.hwnd.0 as isize { return self.dock_down(b, x, y); }
        if h == self.bar.surf.hwnd.0 as isize { return self.bar_down(b, x, y, false); }
        if self.is_isle(h) { return self.island_down(b, x, y); }
        let mut tray_start = None;
        if let Some(p) = self.pop.as_mut().filter(|p| p.surf.hwnd.0 as isize == h) {
            p.mouse = p.surf.to_logical(x, y);
            if let Some((r, a)) = p.hit().map(|i| p.hits[i].clone()) {
                if b == 0 && self.cfg.tray_drag && self.at.is_none() && matches!(p.kind, Kind::Tray) && p.tab == 0 {
                    if let Act::Tray(hw, u) = a {
                        tray_start = Some((hw, u, p.surf.hwnd, p.surf.x + x, p.surf.y + y));
                    }
                } else if b == 0 && matches!(a, Act::Vol | Act::Bright | Act::Slide(_) | Act::PlugSlide(_) | Act::WinMove | Act::WinSize(_)) {
                    let mut c = POINT::default();
                    unsafe { let _ = GetCursorPos(&mut c); }
                    p.grab = (c.x - p.surf.x, c.y - p.surf.y);
                    if matches!(a, Act::WinSize(_)) { p.grab = (c.x, c.y); }
                    let (k, o) = (self.scale, (self.screen.left, self.screen.top));
                    p.base = R::new((p.surf.x - o.0) as f32 / k + M, (p.surf.y - o.1) as f32 / k + M, p.surf.w as f32 / k - 2.0 * M, p.surf.h as f32 / k - 2.0 * M);
                    p.drag = Some((r, a));
                    unsafe { SetCapture(p.surf.hwnd); }
                    self.on_move(h, x, y);
                }
            }
        }
        if let Some((hw, u, cap, sx, sy)) = tray_start {
            self.tray_drag_start(hw, u, crate::bar::TrayFrom::Pop, cap, sx, sy);
        }
    }

    pub fn on_up(&mut self, h: isize, b: u8, x: i32, y: i32) {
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
        p.mouse = p.surf.to_logical(x, y);
        if let Some((_, a)) = p.drag.take() {
            unsafe { let _ = ReleaseCapture(); }
            if matches!(a, Act::Slide(_) | Act::PlugSlide(_)) { let c = self.cfg.clone(); self.apply(&c); return; }
            if matches!(a, Act::WinSize(_)) { self.cfg.save(); }
            return self.draw_pop();
        }
        let a = p.hit().map(|i| p.hits[i].1.clone());
        if p.focus.is_some() && !matches!(&a, Some(Act::PlugFocus(k)) if Some(k) == p.focus.as_ref()) { self.commit(); }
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
            (1, a @ Act::Group(crate::launcher::Do::Menu(_))) => self.run(a),
            (1, Act::App(t)) => {
                let n = self.apps_all().iter().find(|a| a.target == t).map(|a| a.name.clone()).unwrap_or_default();
                let mut own = vec![mi(t!("group.to"), Act::Group(crate::launcher::Do::To(t.clone()))).hint("›")];
                own.extend(self.cfg.groups.iter().filter(|g| g.items.contains(&t)).map(|g| mi(&t!("group.take", shorten(&g.name, 20)), Act::Group(crate::launcher::Do::Take(g.name.clone(), t.clone())))));
                let key = tasks::target_key(&t);
                let pinned = self.dock.items.iter().any(|i| i.pinned && (i.target == t || i.key == key));
                // 分组里的文件：没有管理员运行、分类这些
                if !t.starts_with(crate::launcher::PREFIX) && self.cfg.groups.iter().any(|g| g.items.contains(&t)) {
                    let mut m = vec![mi(t!("menu.open"), Act::App(t.clone())), mi(t!("menu.reveal"), Act::Launch("explorer.exe".into(), format!("/select,\"{t}\""))), sep()];
                    if pinned { m.push(mi(t!("menu.unpin"), Act::Unpin(key))); } else if !t.starts_with("\\\\") && crate::dock::can_pin(&t) { m.push(mi(t!("menu.pin"), Act::PinApp(n, t.clone()))); }
                    m.push(mi(t!("menu.icon"), Act::PickIcon(t.clone())));
                    if self.cfg.image(&t).is_some() { m.push(mi(t!("menu.icon.reset"), Act::ClearIcon(t.clone()))); }
                    m.push(sep());
                    m.extend(own);
                    return self.open_sub(m, x, y);
                }
                let mut m = vec![
                    mi(t!("menu.open"), Act::App(t.clone())), mi(t!("menu.admin"), Act::Launch(format!("runas:{t}"), String::new())), sep(),
                    if pinned { mi(t!("menu.unpin"), Act::Unpin(key)) } else { mi(t!("menu.pin"), Act::PinApp(n, t.clone())) },
                    mi(t!("menu.kind"), Act::KindMenu(t.clone())).hint("›"), mi(t!("menu.icon"), Act::PickIcon(t.clone())),
                    if self.cfg.image(&t).is_some() { mi(t!("menu.icon.reset"), Act::ClearIcon(t.clone())) } else { sep() }, mi(t!("menu.apps.hide"), Act::AppsHide(t)),
                ];
                // 放在「更改分类」后面
                m.splice(5..5, own);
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
            }
            Act::PlugSlide(k) => self.plug_slide(k, v),
            _ => {}
        }
        self.draw_pop();
    }

    pub fn pop_wheel(&mut self, d: i32) {
        if let Some(p) = &mut self.pop {
            // 日历：滚轮翻月
            if matches!(p.kind, Kind::Clock) { p.month -= d.signum(); return self.draw_pop(); }
            // macOS 15 全屏启动台：滚轮整页翻页
            if matches!(p.kind, Kind::Apps) && self.cfg.apps_view == 2 {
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
            p.scroll = (p.scroll - d as f32 / 120.0 * step).clamp(0.0, p.max);
        }
        self.draw_pop();
    }

    pub fn pop_key(&mut self, k: u16) {
        let Some(p) = &mut self.pop else { return };
        match (VIRTUAL_KEY(k), &p.kind) {
            (VK_RETURN, Kind::Settings) if p.focus.as_deref() == Some(crate::settings::FIND) => { if !p.found.is_empty() { let i = p.sel; self.commit(); self.setting(Act::Jump(i)); } }
            (VK_ESCAPE, Kind::Settings) if p.focus.as_deref() == Some(crate::settings::FIND) => { p.unfind(); p.scroll = 0.0; self.commit(); }
            (VK_DOWN | VK_UP, Kind::Settings) if p.finding && !p.found.is_empty() => {
                let n = p.found.len();
                p.sel = if k == VK_DOWN.0 { (p.sel + 1).min(n - 1) } else { p.sel.saturating_sub(1) };
                self.find_show();
            }
            (VK_BACK, Kind::Settings) => self.edit(|s| { s.pop(); }),
            (VK_RETURN | VK_ESCAPE, Kind::Settings) => self.commit(),
            // 正在给分组勾选应用：回车勾选搜到的第一个，没在搜索就是选完了
            (VK_RETURN, Kind::Apps) if crate::launcher::picking(p).is_some() => {
                let (n, q) = (crate::launcher::picking(p).unwrap_or("").to_string(), std::mem::take(&mut p.query));
                if q.trim().is_empty() { return self.group_do(crate::launcher::Do::Done); }
                p.scroll = 0.0;
                match self.pick_first(&q) { Some(t) => self.group_do(crate::launcher::Do::Put(n, t)), None => self.draw_pop() }
            }
            (VK_ESCAPE, Kind::Apps) if crate::launcher::picking(p).is_some() && !p.query.is_empty() => { p.query.clear(); p.scroll = 0.0; self.draw_pop(); }
            // 正在给分组起名
            (VK_ESCAPE, Kind::Apps) if p.page.is_some() => { p.page = None; p.query.clear(); self.draw_pop(); }
            (VK_RETURN, Kind::Apps) if p.page.is_some() => self.group_named(),
            (VK_ESCAPE, Kind::Apps) if !p.query.is_empty() => { p.query.clear(); p.tab = 0; p.scroll = 0.0; self.draw_pop(); }
            (VK_LEFT, Kind::Apps) if self.cfg.apps_view == 2 && p.query.is_empty() && crate::launcher::picking(p).is_none() && p.page.is_none() => { p.tab = p.tab.saturating_sub(1); self.draw_pop(); }
            (VK_RIGHT, Kind::Apps) if self.cfg.apps_view == 2 && p.query.is_empty() && crate::launcher::picking(p).is_none() && p.page.is_none() => { let mp = p.max as usize; p.tab = (p.tab + 1).min(mp); self.draw_pop(); }
            (VK_BACK, Kind::Panel(_)) => { p.query.pop(); self.draw_pop(); }
            (VK_RETURN, Kind::Panel(_)) => if !p.query.trim().is_empty() { if let Some(a) = self.panel_input() { self.panel_act(&a); } },
            (VK_ESCAPE, Kind::Wifi) if p.page.is_some() => { p.page = None; p.query.clear(); self.draw_pop(); }
            (VK_BACK, Kind::Wifi) => { p.query.pop(); self.draw_pop(); }
            (VK_RETURN, Kind::Wifi) => self.wifi_do(&crate::wifi::Do::Join),
            (VK_ESCAPE, _) => self.close_pop(),
            (VK_BACK, Kind::Apps) => { p.query.pop(); p.tab = 0; p.scroll = 0.0; self.draw_pop(); }
            (VK_RETURN, Kind::Apps) => { let q = p.query.clone(); if let Some(t) = self.apps_first(&q) { self.run(Act::App(t)); } }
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
            if c == 22 { let t = tasks::clip_text(); self.edit(|s| s.push_str(&t)); }
            else if c >= 32 && c != 127 { if let Some(c) = char::from_u32(c as u32) { self.edit(|s| s.push(c)); } }
            return;
        }
        if (c < 32 && c != 22) || c == 127 { return; }
        if matches!(self.pop, Some(Popup { kind: Kind::Wifi, .. })) { return self.wifi_type(c); }
        let typing = self.panel_input().is_some();
        if let Some(p) = &mut self.pop {
            if matches!(p.kind, Kind::Apps) || typing {
                if c == 22 { p.query += &tasks::clip_text(); } else if let Some(c) = char::from_u32(c as u32) { p.query.push(c); }
                if !typing { p.tab = 0; p.scroll = 0.0; }
                self.draw_pop();
                self.apps_focus();
            }
        }
    }

    pub fn run(&mut self, a: Act) {
        // 留在面板内的操作
        match &a {
            Act::Vol | Act::Bright | Act::Slide(_) | Act::PlugSlide(_) | Act::WinMove | Act::WinSize(_) | Act::None => return,
            Act::Update(k) => return self.update_do(*k, true),
            // 自己的更新横幅，不在系统的通知列表里
            Act::NoteOpen(i, _) if *i >= crate::update::NOTE_SEE => return self.update_open(*i),
            Act::NoteDel(i) if *i >= crate::update::NOTE_SEE => return,
            Act::PlugPage(_) if !matches!(self.pop, Some(Popup { kind: Kind::Settings, .. })) => { self.close_pop(); self.open_prefs(); return self.in_prefs(|s| s.setting(a)); }
            Act::Ui(x) => { let x = x.clone(); return self.panel_act(&x); }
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
            Act::Dark => { sys::set_dark(!sys::dark()); return; }
            Act::Output(id) => { sys::set_output(id); return; }
            Act::Media(c) => { let c = *c; if matches!(self.pop, Some(Popup { kind: Kind::Menu(_), .. })) { self.close_pop(); } self.bg(move || sys::media_cmd(c)); return; }
            Act::NoteDel(i) if !matches!(self.pop, Some(Popup { kind: Kind::Menu(_), .. })) => { notify::send(notify::Cmd::Remove(*i)); return; }
            Act::NoteDelMany(v) if !matches!(self.pop, Some(Popup { kind: Kind::Menu(_), .. })) => { notify::send(notify::Cmd::RemoveMany(v.clone())); return; }
            Act::NoteGroup(k) => { if !self.note_open.remove(k) { self.note_open.insert(k.clone()); } return self.draw_pop(); }
            Act::AppsTab(i) => {
                self.cfg.apps_tab = *i;
                self.cfg.save();
                if let Some(p) = &mut self.pop { p.page = None; p.query.clear(); p.scroll = 0.0; }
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
                // 从右键菜单里点的：先收起菜单，面板留着（To 是展开下一级）
                if matches!(self.pop, Some(Popup { kind: Kind::Menu(_), .. })) && !matches!(d, crate::launcher::Do::To(_)) { self.close_pop(); }
                return self.group_do(d);
            }
            Act::AppsJump(y) => { if let Some(p) = &mut self.pop { p.scroll = *y; } return self.draw_pop(); }
            Act::AppsFocus => { if let Some(p) = &self.pop { unsafe { let _ = SetForegroundWindow(p.surf.hwnd); let _ = SetFocus(Some(p.surf.hwnd)); } } return self.apps_focus(); }
            Act::AppsClear => { if let Some(p) = &mut self.pop { p.query.clear(); p.scroll = 0.0; } return self.draw_pop(); }
            Act::KindMenu(t) => {
                let cur = self.cfg.kind_of(t).or_else(|| app::APPS.lock().unwrap().iter().find(|a| a.target == *t).map(|a| a.kind));
                let v = std::iter::once(head(t!("menu.kind.title"))).chain(crate::launcher::KINDS.iter().enumerate().map(|(i, k)| mi(crate::lang::tr(k), Act::SetKind(t.clone(), i as u8)).check(cur == Some(i as u8)))).collect();
                if let Some(p) = &mut self.pop { p.kind = Kind::Menu(v); p.sel = 0; }
                return self.draw_pop();
            }
            Act::AppsViews => {
                let c = self.cfg.apps_view;
                let v: Vec<Mi> = std::iter::once(head(t!("menu.view.title"))).chain(crate::launcher::VIEWS.iter().enumerate().map(|(i, n)| mi(crate::lang::tr(n), Act::AppsView(i as u8)).check(c == i as u8))).chain([sep(), mi(t!("menu.view.more"), Act::Goto(crate::settings::APPS))]).collect();
                let m = self.pop.as_ref().map(|p| p.mouse).unwrap_or_default();
                return self.open_sub(v, (m.0 * self.scale) as i32, (m.1 * self.scale) as i32);
            }
            Act::Tab(i) if matches!(self.pop, Some(Popup { kind: Kind::Apps | Kind::Monitor, .. })) => { if let Some(p) = &mut self.pop { (p.tab, p.scroll, p.page) = (*i, 0.0, None); p.query.clear(); } return self.draw_pop(); }
            Act::Goto(i) => { let i = *i; self.sub = None; if !matches!(self.pop, Some(Popup { kind: Kind::Settings, .. })) { self.leave = true; self.close_pop(); } self.open_prefs(); return self.in_prefs(|s| s.setting(Act::Tab(i))); }
            Act::Monitor => {
                let w = (self.screen.right - self.screen.left) as f32 / self.scale;
                let at = match &self.pop { Some(Popup { kind: Kind::Control, at, .. }) => *at, _ => At::BelowRight(w - 8.0) };
                self.close_pop();
                return self.open_monitor(at);
            }
            Act::NoteClear => { notify::send(notify::Cmd::Clear); return; }
            Act::Month(d) => { if let Some(p) = &mut self.pop { p.month += d; } return self.draw_pop(); }
            Act::Toggle(k) => {
                if matches!(self.pop, Some(Popup { kind: Kind::Menu(_), .. })) { self.close_pop(); }
                return self.flip(k);
            }
            Act::Plug(_) | Act::Screen(..) if matches!(self.pop, Some(Popup { kind: Kind::Menu(_), .. })) => { self.close_pop(); return self.setting(a); }
            Act::Ctl(_) | Act::CtlMove(..) | Act::CtlReset | Act::Slot(..) | Act::Layout(_) | Act::IconReset | Act::Tab(_) | Act::Sec(_) | Act::Jump(_) | Act::FindClear | Act::Pick(..) | Act::Accent(_) | Act::Preset(_) | Act::ClockFmt(_) | Act::AppsKey(_) | Act::Place(..) | Act::Shift(..) | Act::Plug(_) | Act::PlugReload | Act::Reload | Act::Win(_) | Act::PlugShift(..) | Act::PlugPage(_) | Act::PlugSet(..) | Act::PlugFocus(_) | Act::PlugReset | Act::StoreGet(_) | Act::StoreList | Act::StoreTab(_) | Act::StoreClear | Act::PlugDrop(_) | Act::AppsUnhide | Act::Screen(..) | Act::Home(_) => return self.setting(a),
            Act::Sub(hw, m, i) => {
                let v = self.read_menu(*hw, HMENU(*m as _), *i);
                if let Some(p) = &mut self.pop { p.kind = Kind::Menu(v); p.sel = 0; }
                return self.draw_pop();
            }
            Act::Confirm(t, x) => {
                let v = vec![head(t), mi(t!("menu.ok"), (**x).clone()), mi(t!("island.cancel"), Act::Keys(vec![]))];
                if let Some(p) = &mut self.pop { p.kind = Kind::Menu(v); p.sel = 0; }
                return self.draw_pop();
            }
            Act::CloseWin(h) => { self.win_close(*h); return; }
            _ => {}
        }
        // 设置是独立窗口，执行其他操作时不关闭
        if !matches!(self.pop, Some(Popup { kind: Kind::Settings, .. })) { self.close_pop(); }
        match a {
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
            Act::CloseAll(v) if v.len() == 1 => self.win_close(v[0]),
            Act::CloseAll(v) => v.into_iter().for_each(tasks::close),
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
                if let Some(i) = self.dock.items.iter_mut().find(|i| i.key == k) { i.pinned = false; }
                self.save_pins();
                self.cfg.save();
                self.sync_dock();
            }
            Act::PinApp(n, t) => { self.cfg.pins.push(Pin { name: n, target: t, ..Default::default() }); self.cfg.save(); self.sync_dock(); }
            Act::PlugRun(id) => { self.plugins.refresh(&id); self.plug_tick(); }
            Act::AppsView(i) => {
                self.cfg.apps_view = i;
                self.cfg.save();
                // 菜单执行时面板暂存在 sub 里
                for p in [&mut self.pop, &mut self.sub].into_iter().flatten() { if matches!(p.kind, Kind::Apps) { (p.scroll, p.tab, p.page) = (0.0, 0, None); } }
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
            Act::Lock => sys::lock(),
            Act::Sleep => sys::sleep(),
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
            Act::NoteOpen(id, m) => {
                self.leave = self.sub.is_some();
                // 应用给了链接就打开链接（比如直接到那个会话），没给才只是打开应用
                let go = notify::link(id);
                // 人已经过去了：这个应用排着队的、正显示着的横幅都收掉，不然点完会接着弹下一条
                notify::opened(&m);
                if matches!(&self.toast, Some(Popup { kind: Kind::Toast(n), .. }) if n.aumid == m) { self.toast = None; self.untimer(T_TOAST); }
                notify::send(notify::Cmd::Remove(id));
                if let Some(u) = go { notify::follow(u, m); } else if m.contains(":\\") { self.open_exe(&m); } else if !m.is_empty() { tasks::launch(&notify::target(&m), ""); }
            }
            Act::NoteAsk => notify::send(notify::Cmd::Ask),
            Act::Tray(h, u) => self.tray_click(h, u, 0),
            _ => {}
        }
    }

    // ---------- 应用面板的分组 ----------

    /// 让搜索框改为输入分组名：page 以 + 开头是新建（后面是要放进去的目标），以 = 开头是改名（后面是原名）。
    /// 以 * 开头是给这个分组勾选应用，搜索框照常搜索
    fn group_ask(&mut self, page: String) {
        // 从菜单里点的时候，面板暂存在 sub 里
        for p in [&mut self.pop, &mut self.sub].into_iter().flatten() { if matches!(p.kind, Kind::Apps) { (p.page, p.scroll) = (Some(page.clone()), 0.0); p.query.clear(); } }
    }
    /// 名字输好了
    fn group_named(&mut self) {
        let Some((k, name)) = self.pop.as_ref().and_then(|p| Some((p.page.clone()?, config::group_name(&p.query)))) else { return };
        if name.is_empty() { return; }
        let mut tab = None;
        if let Some(old) = k.strip_prefix('=') { if !self.cfg.group_rename(old, &name) { return; } } else {
            self.cfg.group_new(&name);
            self.cfg.group_put(&name, &k[1..]);
            self.cfg.apps_tab = 4;
            // 分栏样式里分组排在常用、全部后面
            tab = Some(if self.cfg.apps_view == 4 { 2 + self.cfg.groups.iter().position(|g| g.name == name).unwrap_or(0) } else { 0 });
        }
        self.cfg.save();
        if let Some(p) = &mut self.pop { p.page = None; p.query.clear(); p.tab = tab.unwrap_or(p.tab); }
        self.draw_pop();
    }
    fn group_do(&mut self, d: crate::launcher::Do) {
        use crate::launcher::Do;
        match d {
            Do::Menu(n) => {
                let go = |t: &str, d| mi(t, Act::Group(d));
                let del = Act::Confirm(t!("group.ask", shorten(&n, 20)), Box::new(Act::Group(Do::Del(n.clone()))));
                let m = vec![head(&n), go(t!("group.apps"), Do::Apps(n.clone())), go(t!("group.files"), Do::Pick(n.clone(), false)), go(t!("group.folders"), Do::Pick(n.clone(), true)), go(t!("group.paste"), Do::Paste(n.clone())), sep(), go(t!("group.rename"), Do::Rename(n)), mi(t!("group.del"), del).hint("›")];
                let at = self.pop.as_ref().map(|p| p.mouse).unwrap_or_default();
                return self.open_sub(m, (at.0 * self.scale) as i32, (at.1 * self.scale) as i32);
            }
            Do::To(t) => {
                let mut v = vec![head(t!("group.to"))];
                for g in &self.cfg.groups {
                    let on = g.items.contains(&t);
                    v.push(mi(&g.name, Act::Group(if on { Do::Take(g.name.clone(), t.clone()) } else { Do::Put(g.name.clone(), t.clone()) })).check(on));
                }
                v.extend([sep(), mi(t!("group.new"), Act::Group(Do::New(t)))]);
                if let Some(p) = &mut self.pop { p.kind = Kind::Menu(v); p.sel = 0; }
                return self.draw_pop();
            }
            Do::Apps(n) => self.group_ask(format!("*{n}")),
            Do::Done => if let Some(p) = &mut self.pop { (p.page, p.scroll) = (None, 0.0); p.query.clear(); },
            Do::New(t) => self.group_ask(format!("+{t}")),
            Do::Rename(n) => self.group_ask(format!("={n}")),
            Do::Put(n, t) => self.cfg.group_put(&n, &t),
            Do::Take(n, t) => self.cfg.group_take(&n, &t),
            Do::Del(n) => self.cfg.groups.retain(|g| g.name != n),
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
}
