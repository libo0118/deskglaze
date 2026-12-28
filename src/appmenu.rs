//! 按前景应用进程自动切换 macOS 同应用顶栏菜单，并支持配置目录 `menus.ini` 热重载扩展。
use crate::app::App;
use crate::popup::{mi, sep, Act, Mi};
use crate::tasks;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::SystemTime;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuSlot {
    App(usize),
    File,
    Edit,
    View,
    Window,
    Help,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BarItem {
    pub title: String,
    pub slot: MenuSlot,
}

#[derive(Clone, Debug)]
enum IniEntry {
    Sep,
    Item { label: String, act: IniAct, hint: String },
}

#[derive(Clone, Debug)]
enum IniAct {
    Keys(Vec<VIRTUAL_KEY>),
    Open(String, String),
}

#[derive(Default)]
struct IniCache {
    stamp: Option<(SystemTime, u64)>,
    /// exe(小写) -> Vec<(菜单标题, 菜单项列表)>
    apps: HashMap<String, Vec<(String, Vec<IniEntry>)>>,
}

static INI: Mutex<Option<IniCache>> = Mutex::new(None);

fn zh() -> bool { crate::lang::zh() }
fn tr<'a>(z: &'a str, e: &'a str) -> &'a str { if zh() { z } else { e } }

fn key_item(label: &str, keys: &[VIRTUAL_KEY], hint: &str) -> Mi {
    mi(label, Act::Keys(keys.to_vec())).hint(hint)
}
fn open_item(label: &str, target: &str, args: &str) -> Mi {
    mi(label, Act::Launch(target.into(), args.into()))
}

pub(crate) fn exe_name(exe: Option<&str>) -> String {
    let Some(p) = exe else { return String::new() };
    Path::new(p)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(p)
        .to_ascii_lowercase()
}

pub(crate) fn parse_keys(spec: &str) -> Option<(Vec<VIRTUAL_KEY>, String)> {
    let mut keys = Vec::new();
    let mut parts = Vec::new();
    for raw in spec.split('+').map(str::trim).filter(|s| !s.is_empty()) {
        let low = raw.to_ascii_lowercase();
        let (vk, disp) = match low.as_str() {
            "ctrl" | "control" => (VK_CONTROL, "Ctrl"),
            "shift" => (VK_SHIFT, "Shift"),
            "alt" => (VK_MENU, "Alt"),
            "win" | "super" | "cmd" => (VK_LWIN, "Win"),
            "enter" | "return" => (VK_RETURN, "Enter"),
            "esc" | "escape" => (VK_ESCAPE, "Esc"),
            "tab" => (VK_TAB, "Tab"),
            "space" => (VK_SPACE, "Space"),
            "backspace" | "bs" => (VK_BACK, "Backspace"),
            "del" | "delete" => (VK_DELETE, "Del"),
            "up" => (VK_UP, "↑"),
            "down" => (VK_DOWN, "↓"),
            "left" => (VK_LEFT, "←"),
            "right" => (VK_RIGHT, "→"),
            "home" => (VK_HOME, "Home"),
            "end" => (VK_END, "End"),
            "pgup" => (VK_PRIOR, "PgUp"),
            "pgdn" => (VK_NEXT, "PgDn"),
            "plus" | "=" => (VK_OEM_PLUS, "+"),
            "minus" | "-" => (VK_OEM_MINUS, "-"),
            "," | "comma" => (VK_OEM_COMMA, ","),
            "." | "period" => (VK_OEM_PERIOD, "."),
            "/" | "slash" => (VK_OEM_2, "/"),
            "`" | "grave" | "tilde" => (VK_OEM_3, "`"),
            "[" => (VK_OEM_4, "["),
            "]" => (VK_OEM_6, "]"),
            "f1" => (VK_F1, "F1"), "f2" => (VK_F2, "F2"), "f3" => (VK_F3, "F3"), "f4" => (VK_F4, "F4"),
            "f5" => (VK_F5, "F5"), "f6" => (VK_F6, "F6"), "f7" => (VK_F7, "F7"), "f8" => (VK_F8, "F8"),
            "f9" => (VK_F9, "F9"), "f10" => (VK_F10, "F10"), "f11" => (VK_F11, "F11"), "f12" => (VK_F12, "F12"),
            s if s.len() == 1 => {
                let b = s.as_bytes()[0];
                if b.is_ascii_lowercase() {
                    let up = b.to_ascii_uppercase();
                    (VIRTUAL_KEY(up as u16), "")
                } else if b.is_ascii_digit() {
                    (VIRTUAL_KEY(b as u16), "")
                } else {
                    return None;
                }
            }
            _ => return None,
        };
        keys.push(vk);
        if disp.is_empty() { parts.push(raw.to_ascii_uppercase()); } else { parts.push(disp.to_string()); }
    }
    (!keys.is_empty()).then(|| (keys, parts.join("+")))
}

pub(crate) fn parse_ini(text: &str) -> HashMap<String, Vec<(String, Vec<IniEntry>)>> {
    let mut out: HashMap<String, Vec<(String, Vec<IniEntry>)>> = HashMap::new();
    let mut cur_exes: Vec<String> = Vec::new();
    for raw in text.lines() {
        let l = raw.trim();
        if l.is_empty() || l.starts_with('#') || l.starts_with(';') { continue; }
        if l.starts_with('[') && l.ends_with(']') {
            cur_exes = l[1..l.len() - 1]
                .split(',')
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
            continue;
        }
        if cur_exes.is_empty() { continue; }
        let Some((menu_title, rest)) = l.split_once('=') else { continue };
        let menu_title = menu_title.trim();
        let rest = rest.trim();
        if menu_title.is_empty() || rest.is_empty() { continue; }
        let entry = if rest == "---" {
            IniEntry::Sep
        } else {
            let mut segs = rest.split('|').map(str::trim);
            let label = segs.next().unwrap_or("");
            let action = segs.next().unwrap_or("");
            let custom_hint = segs.next().unwrap_or("");
            if label.is_empty() || action.is_empty() { continue; }
            if let Some(cmd) = action.strip_prefix("open:") {
                let cmd = cmd.trim();
                let (t, a) = cmd.split_once(' ').unwrap_or((cmd, ""));
                IniEntry::Item { label: label.into(), act: IniAct::Open(t.into(), a.trim().into()), hint: custom_hint.into() }
            } else if let Some((keys, auto_hint)) = parse_keys(action) {
                let hint = if custom_hint.is_empty() { auto_hint } else { custom_hint.into() };
                IniEntry::Item { label: label.into(), act: IniAct::Keys(keys), hint }
            } else {
                continue;
            }
        };
        for exe in &cur_exes {
            let list = out.entry(exe.clone()).or_default();
            if let Some((_, items)) = list.iter_mut().find(|(t, _)| t == menu_title) {
                items.push(entry.clone());
            } else {
                list.push((menu_title.to_string(), vec![entry.clone()]));
            }
        }
    }
    out
}

fn load_ini() -> HashMap<String, Vec<(String, Vec<IniEntry>)>> {
    let path = crate::config::dir().join("menus.ini");
    let stamp = std::fs::metadata(&path)
        .ok()
        .and_then(|m| Some((m.modified().ok()?, m.len())));
    let mut guard = INI.lock().unwrap();
    if let Some(c) = guard.as_ref() {
        if c.stamp == stamp { return c.apps.clone(); }
    }
    let apps = if stamp.is_some() {
        std::fs::read_to_string(&path).map(|s| parse_ini(&s)).unwrap_or_default()
    } else {
        HashMap::new()
    };
    *guard = Some(IniCache { stamp, apps: apps.clone() });
    apps
}

/// 打开或首次创建 `menus.ini` 示例配置，方便用户自定义任意应用顶栏菜单
pub fn open_menus_ini() {
    let path = crate::config::dir().join("menus.ini");
    if !path.exists() {
        let sample = "# DeskGlaze 按应用自定义顶栏菜单（保存即热重载，无需重启）\n\
# 格式：\n\
# [进程名.exe, 进程名2.exe]\n\
# 菜单标题 = 显示名 | 快捷键(如 ctrl+t) 或 open:命令 | 可选提示\n\
# 菜单标题 = ---\n\
#\n\
# 示例（去掉前方 # 号即可生效）：\n\
# [vivaldi.exe]\n\
# 工具 = 快捷命令 | f2\n\
# 工具 = 笔记面板 | ctrl+shift+o\n";
        let _ = std::fs::write(&path, sample);
    }
    tasks::launch(&path.to_string_lossy(), "");
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Profile {
    Desktop,
    Finder,
    Browser,
    Ide,
    Weixin,
    Feishu,
    Terminal,
    Office,
    JetBrains,
    Generic,
}

fn classify(exe: &str) -> Profile {
    match exe {
        "" => Profile::Desktop,
        "rustyfiles.exe" | "explorer.exe" | "files.exe" | "onetab.exe" => Profile::Finder,
        "vivaldi.exe" | "chrome.exe" | "msedge.exe" | "brave.exe" | "arc.exe" | "firefox.exe" | "opera.exe" | "zen.exe" => Profile::Browser,
        "antigravity.exe" | "code.exe" | "code - insiders.exe" | "cursor.exe" | "windsurf.exe" | "trae.exe" => Profile::Ide,
        "weixin.exe" | "wechat.exe" | "wechatappex.exe" => Profile::Weixin,
        "feishu.exe" | "lark.exe" => Profile::Feishu,
        "windowsterminal.exe" | "wt.exe" | "alacritty.exe" | "wezterm-gui.exe" | "powershell.exe" | "pwsh.exe" | "cmd.exe" => Profile::Terminal,
        "winword.exe" | "excel.exe" | "powerpnt.exe" | "wps.exe" | "et.exe" | "wpp.exe" => Profile::Office,
        "rider64.exe" | "idea64.exe" | "clion64.exe" | "pycharm64.exe" | "webstorm64.exe" | "goland64.exe" | "rustrover64.exe" => Profile::JetBrains,
        _ => Profile::Generic,
    }
}

/// 返回前景应用在顶栏左侧展示的菜单栏标题列表（对齐 macOS 同应用结构）
pub fn menu_bar(exe: Option<&str>) -> Vec<BarItem> {
    let name = exe_name(exe);
    if !name.is_empty() {
        let ini = load_ini();
        if let Some(custom) = ini.get(&name) {
            let mut v: Vec<BarItem> = custom
                .iter()
                .enumerate()
                .map(|(i, (t, _))| BarItem { title: t.clone(), slot: MenuSlot::App(i) })
                .collect();
            let win_t = crate::lang::tr("bar.window");
            let help_t = crate::lang::tr("bar.help");
            if !v.iter().any(|x| x.title == win_t) { v.push(BarItem { title: win_t.into(), slot: MenuSlot::Window }); }
            if !v.iter().any(|x| x.title == help_t) { v.push(BarItem { title: help_t.into(), slot: MenuSlot::Help }); }
            return v;
        }
    }
    let b = |t: &str, slot: MenuSlot| BarItem { title: t.into(), slot };
    match classify(&name) {
        Profile::Desktop => vec![
            b(crate::lang::tr("bar.file"), MenuSlot::File),
            b(crate::lang::tr("bar.edit"), MenuSlot::Edit),
            b(crate::lang::tr("bar.view"), MenuSlot::View),
            b(tr("前往", "Go"), MenuSlot::App(0)),
            b(crate::lang::tr("bar.window"), MenuSlot::Window),
            b(crate::lang::tr("bar.help"), MenuSlot::Help),
        ],
        Profile::Finder => vec![
            b(tr("文件", "File"), MenuSlot::App(0)),
            b(crate::lang::tr("bar.edit"), MenuSlot::Edit),
            b(tr("显示", "View"), MenuSlot::App(1)),
            b(tr("前往", "Go"), MenuSlot::App(2)),
            b(crate::lang::tr("bar.window"), MenuSlot::Window),
            b(crate::lang::tr("bar.help"), MenuSlot::Help),
        ],
        Profile::Browser => vec![
            b(tr("文件", "File"), MenuSlot::App(0)),
            b(tr("编辑", "Edit"), MenuSlot::App(1)),
            b(tr("显示", "View"), MenuSlot::App(2)),
            b(tr("历史记录", "History"), MenuSlot::App(3)),
            b(tr("书签", "Bookmarks"), MenuSlot::App(4)),
            b(tr("标签页", "Tab"), MenuSlot::App(5)),
            b(crate::lang::tr("bar.window"), MenuSlot::Window),
            b(crate::lang::tr("bar.help"), MenuSlot::Help),
        ],
        Profile::Ide => vec![
            b(tr("文件", "File"), MenuSlot::App(0)),
            b(tr("编辑", "Edit"), MenuSlot::App(1)),
            b(tr("显示", "View"), MenuSlot::App(2)),
            b(tr("前往", "Go"), MenuSlot::App(3)),
            b(tr("终端", "Terminal"), MenuSlot::App(4)),
            b(crate::lang::tr("bar.window"), MenuSlot::Window),
            b(crate::lang::tr("bar.help"), MenuSlot::Help),
        ],
        Profile::Weixin => vec![
            b(tr("文件", "File"), MenuSlot::App(0)),
            b(crate::lang::tr("bar.edit"), MenuSlot::Edit),
            b(crate::lang::tr("bar.view"), MenuSlot::View),
            b(crate::lang::tr("bar.window"), MenuSlot::Window),
            b(crate::lang::tr("bar.help"), MenuSlot::Help),
        ],
        Profile::Feishu => vec![
            b(tr("文件", "File"), MenuSlot::App(0)),
            b(tr("编辑", "Edit"), MenuSlot::App(1)),
            b(tr("显示", "View"), MenuSlot::App(2)),
            b(tr("前往", "Go"), MenuSlot::App(3)),
            b(crate::lang::tr("bar.window"), MenuSlot::Window),
            b(crate::lang::tr("bar.help"), MenuSlot::Help),
        ],
        Profile::Terminal => vec![
            b("Shell", MenuSlot::App(0)),
            b(tr("编辑", "Edit"), MenuSlot::App(1)),
            b(tr("显示", "View"), MenuSlot::App(2)),
            b(crate::lang::tr("bar.window"), MenuSlot::Window),
            b(crate::lang::tr("bar.help"), MenuSlot::Help),
        ],
        Profile::Office => vec![
            b(tr("文件", "File"), MenuSlot::App(0)),
            b(tr("编辑", "Edit"), MenuSlot::App(1)),
            b(tr("插入", "Insert"), MenuSlot::App(2)),
            b(tr("视图", "View"), MenuSlot::View),
            b(crate::lang::tr("bar.window"), MenuSlot::Window),
            b(crate::lang::tr("bar.help"), MenuSlot::Help),
        ],
        Profile::JetBrains => vec![
            b(tr("文件", "File"), MenuSlot::App(0)),
            b(tr("编辑", "Edit"), MenuSlot::App(1)),
            b(tr("显示", "View"), MenuSlot::App(2)),
            b(tr("导航", "Navigate"), MenuSlot::App(3)),
            b(tr("运行", "Run"), MenuSlot::App(4)),
            b(crate::lang::tr("bar.window"), MenuSlot::Window),
            b(crate::lang::tr("bar.help"), MenuSlot::Help),
        ],
        Profile::Generic => vec![
            b(crate::lang::tr("bar.file"), MenuSlot::File),
            b(crate::lang::tr("bar.edit"), MenuSlot::Edit),
            b(crate::lang::tr("bar.view"), MenuSlot::View),
            b(crate::lang::tr("bar.window"), MenuSlot::Window),
            b(crate::lang::tr("bar.help"), MenuSlot::Help),
        ],
    }
}

fn finder_go_menu(active: bool) -> Vec<Mi> {
    let mut v = Vec::new();
    if active {
        v.extend([
            key_item(tr("后退", "Back"), &[VK_MENU, VK_LEFT], "Alt+←"),
            key_item(tr("前进", "Forward"), &[VK_MENU, VK_RIGHT], "Alt+→"),
            key_item(tr("上层文件夹", "Enclosing Folder"), &[VK_MENU, VK_UP], "Alt+↑"),
            sep(),
            key_item(tr("前往文件夹…", "Go to Folder…"), &[VK_CONTROL, VK_L], "Ctrl+L"),
            sep(),
        ]);
    }
    v.extend([
        open_item(tr("桌面", "Desktop"), "explorer.exe", "shell:Desktop"),
        open_item(tr("下载", "Downloads"), "explorer.exe", "shell:Downloads"),
        open_item(tr("文稿", "Documents"), "explorer.exe", "shell:Personal"),
        open_item(tr("图片", "Pictures"), "explorer.exe", "shell:My Pictures"),
        open_item(tr("此电脑", "Computer"), "explorer.exe", "shell:MyComputerFolder"),
        sep(),
        mi(tr("应用程序", "Applications"), Act::Launch(":apps".into(), String::new())),
    ]);
    v
}

/// 返回 `MenuSlot::App(idx)` 对应的具体下拉菜单项
pub fn items(app: &App, exe: Option<&str>, idx: usize) -> Vec<Mi> {
    let name = exe_name(exe);
    if !name.is_empty() {
        let ini = load_ini();
        if let Some(custom) = ini.get(&name) {
            if let Some((_, list)) = custom.get(idx) {
                return list.iter().map(|e| match e {
                    IniEntry::Sep => sep(),
                    IniEntry::Item { label, act, hint } => {
                        let a = match act {
                            IniAct::Keys(k) => Act::Keys(k.clone()),
                            IniAct::Open(t, a) => Act::Launch(t.clone(), a.clone()),
                        };
                        let m = mi(label, a);
                        if hint.is_empty() { m } else { m.hint(hint) }
                    }
                }).collect();
            }
        }
    }

    let hwnd = app.active().map(|w| w.hwnd).unwrap_or(0);
    let close_win = || if hwnd != 0 { mi(tr("关闭窗口", "Close Window"), Act::CloseWin(hwnd)).hint("Alt+F4") } else { key_item(tr("关闭窗口", "Close Window"), &[VK_MENU, VK_F4], "Alt+F4") };

    match (classify(&name), idx) {
        (Profile::Desktop, 0) => finder_go_menu(false),

        // Finder / rustyfiles / Explorer
        (Profile::Finder, 0) => vec![
            key_item(tr("新建标签页", "New Tab"), &[VK_CONTROL, VK_T], "Ctrl+T"),
            key_item(tr("新建窗口", "New Window"), &[VK_CONTROL, VK_N], "Ctrl+N"),
            key_item(tr("新建文件夹", "New Folder"), &[VK_CONTROL, VK_SHIFT, VK_N], "Ctrl+Shift+N"),
            sep(),
            key_item(tr("重命名", "Rename"), &[VK_F2], "F2"),
            key_item(tr("拷贝路径", "Copy Path"), &[VK_CONTROL, VK_SHIFT, VK_C], "Ctrl+Shift+C"),
            key_item(tr("显示简介", "Get Info"), &[VK_MENU, VK_RETURN], "Alt+Enter"),
            sep(),
            key_item(tr("移到废纸篓", "Move to Trash"), &[VK_DELETE], "Del"),
            sep(),
            key_item(tr("关闭标签页", "Close Tab"), &[VK_CONTROL, VK_W], "Ctrl+W"),
            close_win(),
        ],
        (Profile::Finder, 1) => vec![
            key_item(tr("刷新", "Refresh"), &[VK_F5], "F5"),
            sep(),
            key_item(tr("显示预览", "Show Preview"), &[VK_MENU, VK_P], "Alt+P"),
            key_item(tr("切换全屏", "Enter Full Screen"), &[VK_F11], "F11"),
            sep(),
            mi(tr("深色外观", "Dark Appearance"), Act::Dark).check(app.g.dark),
        ],
        (Profile::Finder, 2) => finder_go_menu(true),

        // Vivaldi / Chrome / Edge (exact macOS browser menus!)
        (Profile::Browser, 0) => vec![
            key_item(tr("新建标签页", "New Tab"), &[VK_CONTROL, VK_T], "Ctrl+T"),
            key_item(tr("新建窗口", "New Window"), &[VK_CONTROL, VK_N], "Ctrl+N"),
            key_item(tr("新建无痕式窗口", "New Incognito Window"), &[VK_CONTROL, VK_SHIFT, VK_N], "Ctrl+Shift+N"),
            key_item(tr("重新打开关闭的标签页", "Reopen Closed Tab"), &[VK_CONTROL, VK_SHIFT, VK_T], "Ctrl+Shift+T"),
            sep(),
            key_item(tr("打开文件…", "Open File…"), &[VK_CONTROL, VK_O], "Ctrl+O"),
            key_item(tr("打开位置…", "Open Location…"), &[VK_CONTROL, VK_L], "Ctrl+L"),
            sep(),
            key_item(tr("关闭标签页", "Close Tab"), &[VK_CONTROL, VK_W], "Ctrl+W"),
            key_item(tr("关闭窗口", "Close Window"), &[VK_CONTROL, VK_SHIFT, VK_W], "Ctrl+Shift+W"),
            sep(),
            key_item(tr("网页另存为…", "Save Page As…"), &[VK_CONTROL, VK_S], "Ctrl+S"),
            key_item(tr("打印…", "Print…"), &[VK_CONTROL, VK_P], "Ctrl+P"),
        ],
        (Profile::Browser, 1) => vec![
            key_item(tr("撤销", "Undo"), &[VK_CONTROL, VK_Z], "Ctrl+Z"),
            key_item(tr("重做", "Redo"), &[VK_CONTROL, VK_Y], "Ctrl+Y"),
            sep(),
            key_item(tr("剪切", "Cut"), &[VK_CONTROL, VK_X], "Ctrl+X"),
            key_item(tr("拷贝", "Copy"), &[VK_CONTROL, VK_C], "Ctrl+C"),
            key_item(tr("粘贴", "Paste"), &[VK_CONTROL, VK_V], "Ctrl+V"),
            key_item(tr("粘贴并匹配样式", "Paste and Match Style"), &[VK_CONTROL, VK_SHIFT, VK_V], "Ctrl+Shift+V"),
            key_item(tr("全选", "Select All"), &[VK_CONTROL, VK_A], "Ctrl+A"),
            sep(),
            key_item(tr("查找…", "Find…"), &[VK_CONTROL, VK_F], "Ctrl+F"),
            key_item(tr("表情与符号", "Emoji & Symbols"), &[VK_LWIN, VK_OEM_PERIOD], "Win+."),
        ],
        (Profile::Browser, 2) => vec![
            key_item(tr("重新载入此页", "Reload This Page"), &[VK_CONTROL, VK_R], "Ctrl+R"),
            key_item(tr("强制重新载入此页", "Force Reload This Page"), &[VK_CONTROL, VK_SHIFT, VK_R], "Ctrl+Shift+R"),
            key_item(tr("停止", "Stop"), &[VK_ESCAPE], "Esc"),
            sep(),
            key_item(tr("实际大小", "Actual Size"), &[VK_CONTROL, VK_0], "Ctrl+0"),
            key_item(tr("放大", "Zoom In"), &[VK_CONTROL, VK_OEM_PLUS], "Ctrl++"),
            key_item(tr("缩小", "Zoom Out"), &[VK_CONTROL, VK_OEM_MINUS], "Ctrl+-"),
            sep(),
            key_item(tr("进入 / 退出全屏", "Enter Full Screen"), &[VK_F11], "F11"),
            sep(),
            key_item(tr("查看网页源代码", "View Source"), &[VK_CONTROL, VK_U], "Ctrl+U"),
            key_item(tr("开发者工具", "Developer Tools"), &[VK_CONTROL, VK_SHIFT, VK_I], "Ctrl+Shift+I"),
        ],
        (Profile::Browser, 3) => vec![
            key_item(tr("返回", "Back"), &[VK_MENU, VK_LEFT], "Alt+←"),
            key_item(tr("前进", "Forward"), &[VK_MENU, VK_RIGHT], "Alt+→"),
            sep(),
            key_item(tr("显示全部历史记录", "Show Full History"), &[VK_CONTROL, VK_H], "Ctrl+H"),
            key_item(tr("下载内容", "Downloads"), &[VK_CONTROL, VK_J], "Ctrl+J"),
            sep(),
            key_item(tr("清除浏览数据…", "Clear Browsing Data…"), &[VK_CONTROL, VK_SHIFT, VK_DELETE], "Ctrl+Shift+Del"),
        ],
        (Profile::Browser, 4) => vec![
            key_item(tr("书签管理器", "Bookmark Manager"), &[VK_CONTROL, VK_SHIFT, VK_O], "Ctrl+Shift+O"),
            key_item(tr("显示 / 隐藏书签栏", "Always Show Bookmarks Bar"), &[VK_CONTROL, VK_SHIFT, VK_B], "Ctrl+Shift+B"),
            sep(),
            key_item(tr("将此标签页加入书签…", "Bookmark This Tab…"), &[VK_CONTROL, VK_D], "Ctrl+D"),
            key_item(tr("将所有标签页加入书签…", "Bookmark All Tabs…"), &[VK_CONTROL, VK_SHIFT, VK_D], "Ctrl+Shift+D"),
        ],
        (Profile::Browser, 5) => vec![
            key_item(tr("新建标签页", "New Tab"), &[VK_CONTROL, VK_T], "Ctrl+T"),
            key_item(tr("重新打开关闭的标签页", "Reopen Closed Tab"), &[VK_CONTROL, VK_SHIFT, VK_T], "Ctrl+Shift+T"),
            sep(),
            key_item(tr("选择下一个标签页", "Select Next Tab"), &[VK_CONTROL, VK_TAB], "Ctrl+Tab"),
            key_item(tr("选择上一个标签页", "Select Previous Tab"), &[VK_CONTROL, VK_SHIFT, VK_TAB], "Ctrl+Shift+Tab"),
            sep(),
            key_item(tr("关闭标签页", "Close Tab"), &[VK_CONTROL, VK_W], "Ctrl+W"),
        ],

        // Antigravity / VS Code / Cursor (exact macOS IDE menus!)
        (Profile::Ide, 0) => vec![
            key_item(if name == "antigravity.exe" { tr("新建对话 / 文件", "New Conversation / File") } else { tr("新建文件", "New File") }, &[VK_CONTROL, VK_N], "Ctrl+N"),
            key_item(tr("新建窗口", "New Window"), &[VK_CONTROL, VK_SHIFT, VK_N], "Ctrl+Shift+N"),
            key_item(tr("打开文件…", "Open…"), &[VK_CONTROL, VK_O], "Ctrl+O"),
            sep(),
            key_item(tr("保存", "Save"), &[VK_CONTROL, VK_S], "Ctrl+S"),
            key_item(tr("另存为…", "Save As…"), &[VK_CONTROL, VK_SHIFT, VK_S], "Ctrl+Shift+S"),
            sep(),
            key_item(tr("设置…", "Settings…"), &[VK_CONTROL, VK_OEM_COMMA], "Ctrl+,"),
            sep(),
            key_item(tr("关闭编辑器 / 标签页", "Close Editor"), &[VK_CONTROL, VK_W], "Ctrl+W"),
            close_win(),
        ],
        (Profile::Ide, 1) => vec![
            key_item(tr("撤销", "Undo"), &[VK_CONTROL, VK_Z], "Ctrl+Z"),
            key_item(tr("重做", "Redo"), &[VK_CONTROL, VK_Y], "Ctrl+Y"),
            sep(),
            key_item(tr("剪切", "Cut"), &[VK_CONTROL, VK_X], "Ctrl+X"),
            key_item(tr("拷贝", "Copy"), &[VK_CONTROL, VK_C], "Ctrl+C"),
            key_item(tr("粘贴", "Paste"), &[VK_CONTROL, VK_V], "Ctrl+V"),
            key_item(tr("全选", "Select All"), &[VK_CONTROL, VK_A], "Ctrl+A"),
            sep(),
            key_item(tr("查找", "Find"), &[VK_CONTROL, VK_F], "Ctrl+F"),
            key_item(tr("替换", "Replace"), &[VK_CONTROL, VK_H], "Ctrl+H"),
            key_item(tr("在文件中查找", "Find in Files"), &[VK_CONTROL, VK_SHIFT, VK_F], "Ctrl+Shift+F"),
            sep(),
            key_item(tr("切换行注释", "Toggle Line Comment"), &[VK_CONTROL, VK_OEM_2], "Ctrl+/"),
        ],
        (Profile::Ide, 2) => vec![
            key_item(tr("命令面板…", "Command Palette…"), &[VK_CONTROL, VK_SHIFT, VK_P], "Ctrl+Shift+P"),
            sep(),
            key_item(tr("切换主侧栏", "Primary Side Bar"), &[VK_CONTROL, VK_B], "Ctrl+B"),
            key_item(tr("切换底部面板", "Panel"), &[VK_CONTROL, VK_J], "Ctrl+J"),
            sep(),
            key_item(tr("放大", "Zoom In"), &[VK_CONTROL, VK_OEM_PLUS], "Ctrl++"),
            key_item(tr("缩小", "Zoom Out"), &[VK_CONTROL, VK_OEM_MINUS], "Ctrl+-"),
            key_item(tr("重置缩放", "Reset Zoom"), &[VK_CONTROL, VK_0], "Ctrl+0"),
            sep(),
            key_item(tr("切换全屏", "Full Screen"), &[VK_F11], "F11"),
        ],
        (Profile::Ide, 3) => vec![
            key_item(tr("返回", "Back"), &[VK_MENU, VK_LEFT], "Alt+←"),
            key_item(tr("前进", "Forward"), &[VK_MENU, VK_RIGHT], "Alt+→"),
            sep(),
            key_item(tr("转到文件…", "Go to File…"), &[VK_CONTROL, VK_P], "Ctrl+P"),
            key_item(tr("转到符号…", "Go to Symbol…"), &[VK_CONTROL, VK_SHIFT, VK_O], "Ctrl+Shift+O"),
            key_item(tr("转到行…", "Go to Line…"), &[VK_CONTROL, VK_G], "Ctrl+G"),
        ],
        (Profile::Ide, 4) => vec![
            key_item(tr("新建终端", "New Terminal"), &[VK_CONTROL, VK_SHIFT, VK_OEM_3], "Ctrl+Shift+`"),
            key_item(tr("切换终端面板", "Toggle Terminal"), &[VK_CONTROL, VK_OEM_3], "Ctrl+`"),
        ],

        // WeChat / Weixin (macOS 微信)
        (Profile::Weixin, 0) => vec![
            key_item(tr("搜索联系人与聊天", "Search"), &[VK_CONTROL, VK_F], "Ctrl+F"),
            key_item(tr("截屏", "Screenshot"), &[VK_MENU, VK_A], "Alt+A"),
            sep(),
            key_item(tr("锁定微信", "Lock WeChat"), &[VK_CONTROL, VK_L], "Ctrl+L"),
            sep(),
            close_win(),
        ],

        // Feishu / Lark (macOS 飞书)
        (Profile::Feishu, 0) => vec![
            key_item(tr("快速搜索 / 新建", "Quick Search"), &[VK_CONTROL, VK_K], "Ctrl+K"),
            key_item(tr("截屏", "Screenshot"), &[VK_CONTROL, VK_SHIFT, VK_A], "Ctrl+Shift+A"),
            sep(),
            key_item(tr("偏好设置…", "Preferences…"), &[VK_CONTROL, VK_OEM_COMMA], "Ctrl+,"),
            sep(),
            key_item(tr("关闭标签 / 窗口", "Close Window"), &[VK_CONTROL, VK_W], "Ctrl+W"),
        ],
        (Profile::Feishu, 1) => vec![
            key_item(tr("撤销", "Undo"), &[VK_CONTROL, VK_Z], "Ctrl+Z"),
            key_item(tr("重做", "Redo"), &[VK_CONTROL, VK_Y], "Ctrl+Y"),
            sep(),
            key_item(tr("剪切", "Cut"), &[VK_CONTROL, VK_X], "Ctrl+X"),
            key_item(tr("拷贝", "Copy"), &[VK_CONTROL, VK_C], "Ctrl+C"),
            key_item(tr("粘贴", "Paste"), &[VK_CONTROL, VK_V], "Ctrl+V"),
            key_item(tr("无格式粘贴", "Paste Plain Text"), &[VK_CONTROL, VK_SHIFT, VK_V], "Ctrl+Shift+V"),
            key_item(tr("全选", "Select All"), &[VK_CONTROL, VK_A], "Ctrl+A"),
            sep(),
            key_item(tr("查找", "Find"), &[VK_CONTROL, VK_F], "Ctrl+F"),
            key_item(tr("表情与符号", "Emoji & Symbols"), &[VK_LWIN, VK_OEM_PERIOD], "Win+."),
        ],
        (Profile::Feishu, 2) => vec![
            key_item(tr("重新载入", "Reload"), &[VK_CONTROL, VK_R], "Ctrl+R"),
            sep(),
            key_item(tr("实际大小", "Actual Size"), &[VK_CONTROL, VK_0], "Ctrl+0"),
            key_item(tr("放大", "Zoom In"), &[VK_CONTROL, VK_OEM_PLUS], "Ctrl++"),
            key_item(tr("缩小", "Zoom Out"), &[VK_CONTROL, VK_OEM_MINUS], "Ctrl+-"),
            sep(),
            key_item(tr("切换全屏", "Full Screen"), &[VK_F11], "F11"),
        ],
        (Profile::Feishu, 3) => vec![
            key_item(tr("全局快速跳转…", "Quick Jump…"), &[VK_CONTROL, VK_K], "Ctrl+K"),
            sep(),
            key_item(tr("后退", "Back"), &[VK_MENU, VK_LEFT], "Alt+←"),
            key_item(tr("前进", "Forward"), &[VK_MENU, VK_RIGHT], "Alt+→"),
            sep(),
            key_item(tr("消息", "Messenger"), &[VK_CONTROL, VK_1], "Ctrl+1"),
            key_item(tr("云文档", "Docs"), &[VK_CONTROL, VK_2], "Ctrl+2"),
            key_item(tr("日历", "Calendar"), &[VK_CONTROL, VK_3], "Ctrl+3"),
        ],

        // Windows Terminal / Alacritty / WezTerm (macOS 终端 Terminal)
        (Profile::Terminal, 0) => vec![
            key_item(tr("新建标签页", "New Tab"), &[VK_CONTROL, VK_SHIFT, VK_T], "Ctrl+Shift+T"),
            key_item(tr("新建窗口", "New Window"), &[VK_CONTROL, VK_SHIFT, VK_N], "Ctrl+Shift+N"),
            sep(),
            key_item(tr("垂直拆分窗格", "Split Pane Vertically"), &[VK_MENU, VK_SHIFT, VK_OEM_PLUS], "Alt+Shift++"),
            key_item(tr("水平拆分窗格", "Split Pane Horizontally"), &[VK_MENU, VK_SHIFT, VK_OEM_MINUS], "Alt+Shift+-"),
            sep(),
            key_item(tr("关闭窗格 / 标签页", "Close Pane"), &[VK_CONTROL, VK_SHIFT, VK_W], "Ctrl+Shift+W"),
            close_win(),
        ],
        (Profile::Terminal, 1) => vec![
            key_item(tr("拷贝", "Copy"), &[VK_CONTROL, VK_SHIFT, VK_C], "Ctrl+Shift+C"),
            key_item(tr("粘贴", "Paste"), &[VK_CONTROL, VK_SHIFT, VK_V], "Ctrl+Shift+V"),
            key_item(tr("全选", "Select All"), &[VK_CONTROL, VK_SHIFT, VK_A], "Ctrl+Shift+A"),
            sep(),
            key_item(tr("查找…", "Find…"), &[VK_CONTROL, VK_SHIFT, VK_F], "Ctrl+Shift+F"),
            key_item(tr("清屏", "Clear Screen"), &[VK_CONTROL, VK_L], "Ctrl+L"),
        ],
        (Profile::Terminal, 2) => vec![
            key_item(tr("放大字体", "Bigger"), &[VK_CONTROL, VK_OEM_PLUS], "Ctrl++"),
            key_item(tr("缩小字体", "Smaller"), &[VK_CONTROL, VK_OEM_MINUS], "Ctrl+-"),
            key_item(tr("默认大小", "Default Size"), &[VK_CONTROL, VK_0], "Ctrl+0"),
            sep(),
            key_item(tr("切换全屏", "Full Screen"), &[VK_F11], "F11"),
            sep(),
            key_item(tr("命令面板…", "Command Palette…"), &[VK_CONTROL, VK_SHIFT, VK_P], "Ctrl+Shift+P"),
            key_item(tr("设置…", "Settings…"), &[VK_CONTROL, VK_OEM_COMMA], "Ctrl+,"),
        ],

        // Microsoft Office / WPS (macOS Word/Excel/PowerPoint)
        (Profile::Office, 0) => vec![
            key_item(tr("新建", "New"), &[VK_CONTROL, VK_N], "Ctrl+N"),
            key_item(tr("打开…", "Open…"), &[VK_CONTROL, VK_O], "Ctrl+O"),
            sep(),
            key_item(tr("保存", "Save"), &[VK_CONTROL, VK_S], "Ctrl+S"),
            key_item(tr("另存为…", "Save As…"), &[VK_F12], "F12"),
            sep(),
            key_item(tr("打印…", "Print…"), &[VK_CONTROL, VK_P], "Ctrl+P"),
            sep(),
            key_item(tr("关闭", "Close"), &[VK_CONTROL, VK_W], "Ctrl+W"),
        ],
        (Profile::Office, 1) => vec![
            key_item(tr("撤销", "Undo"), &[VK_CONTROL, VK_Z], "Ctrl+Z"),
            key_item(tr("重做", "Redo"), &[VK_CONTROL, VK_Y], "Ctrl+Y"),
            sep(),
            key_item(tr("剪切", "Cut"), &[VK_CONTROL, VK_X], "Ctrl+X"),
            key_item(tr("拷贝", "Copy"), &[VK_CONTROL, VK_C], "Ctrl+C"),
            key_item(tr("粘贴", "Paste"), &[VK_CONTROL, VK_V], "Ctrl+V"),
            key_item(tr("全选", "Select All"), &[VK_CONTROL, VK_A], "Ctrl+A"),
            sep(),
            key_item(tr("查找", "Find"), &[VK_CONTROL, VK_F], "Ctrl+F"),
            key_item(tr("替换", "Replace"), &[VK_CONTROL, VK_H], "Ctrl+H"),
        ],
        (Profile::Office, 2) => vec![
            key_item(tr("超链接…", "Hyperlink…"), &[VK_CONTROL, VK_K], "Ctrl+K"),
            key_item(tr("分页符 / 新建项", "Page Break"), &[VK_CONTROL, VK_RETURN], "Ctrl+Enter"),
        ],

        // JetBrains IDEs (Rider / IDEA / CLion / RustRover)
        (Profile::JetBrains, 0) => vec![
            key_item(tr("保存全部", "Save All"), &[VK_CONTROL, VK_S], "Ctrl+S"),
            key_item(tr("设置…", "Settings…"), &[VK_CONTROL, VK_MENU, VK_S], "Ctrl+Alt+S"),
            sep(),
            key_item(tr("关闭标签页", "Close Tab"), &[VK_CONTROL, VK_F4], "Ctrl+F4"),
            close_win(),
        ],
        (Profile::JetBrains, 1) => vec![
            key_item(tr("撤销", "Undo"), &[VK_CONTROL, VK_Z], "Ctrl+Z"),
            key_item(tr("重做", "Redo"), &[VK_CONTROL, VK_SHIFT, VK_Z], "Ctrl+Shift+Z"),
            sep(),
            key_item(tr("剪切", "Cut"), &[VK_CONTROL, VK_X], "Ctrl+X"),
            key_item(tr("拷贝", "Copy"), &[VK_CONTROL, VK_C], "Ctrl+C"),
            key_item(tr("粘贴", "Paste"), &[VK_CONTROL, VK_V], "Ctrl+V"),
            key_item(tr("全选", "Select All"), &[VK_CONTROL, VK_A], "Ctrl+A"),
            sep(),
            key_item(tr("查找", "Find"), &[VK_CONTROL, VK_F], "Ctrl+F"),
            key_item(tr("全局查找", "Find in Files"), &[VK_CONTROL, VK_SHIFT, VK_F], "Ctrl+Shift+F"),
            key_item(tr("格式化代码", "Reformat Code"), &[VK_CONTROL, VK_MENU, VK_L], "Ctrl+Alt+L"),
        ],
        (Profile::JetBrains, 2) => vec![
            key_item(tr("操作搜索…", "Find Action…"), &[VK_CONTROL, VK_SHIFT, VK_A], "Ctrl+Shift+A"),
            key_item(tr("项目工具窗口", "Project"), &[VK_MENU, VK_1], "Alt+1"),
            key_item(tr("终端工具窗口", "Terminal"), &[VK_MENU, VK_F12], "Alt+F12"),
        ],
        (Profile::JetBrains, 3) => vec![
            key_item(tr("返回", "Back"), &[VK_CONTROL, VK_MENU, VK_LEFT], "Ctrl+Alt+←"),
            key_item(tr("前进", "Forward"), &[VK_CONTROL, VK_MENU, VK_RIGHT], "Ctrl+Alt+→"),
            sep(),
            key_item(tr("转到类…", "Class…"), &[VK_CONTROL, VK_N], "Ctrl+N"),
            key_item(tr("转到文件…", "File…"), &[VK_CONTROL, VK_SHIFT, VK_N], "Ctrl+Shift+N"),
            key_item(tr("转到定义", "Declaration"), &[VK_CONTROL, VK_B], "Ctrl+B"),
        ],
        (Profile::JetBrains, 4) => vec![
            key_item(tr("运行", "Run"), &[VK_SHIFT, VK_F10], "Shift+F10"),
            key_item(tr("调试", "Debug"), &[VK_SHIFT, VK_F9], "Shift+F9"),
            key_item(tr("构建项目", "Build Project"), &[VK_CONTROL, VK_F9], "Ctrl+F9"),
            key_item(tr("停止", "Stop"), &[VK_CONTROL, VK_F2], "Ctrl+F2"),
        ],

        _ => app.file_menu(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_common_apps_to_macos_profiles() {
        assert_eq!(classify(&exe_name(Some(r"C:\Users\admin\AppData\Local\Programs\antigravity\Antigravity.exe"))), Profile::Ide);
        assert_eq!(classify(&exe_name(Some(r"D:\software\vivaldi\Application\vivaldi.exe"))), Profile::Browser);
        assert_eq!(classify(&exe_name(Some(r"D:\software\rustyfiles\current\rustyfiles.exe"))), Profile::Finder);
        assert_eq!(classify(&exe_name(Some(r"D:\software\Weixin\Weixin.exe"))), Profile::Weixin);
        assert_eq!(classify(&exe_name(Some(r"D:\software\Feishu\app\Feishu.exe"))), Profile::Feishu);
        assert_eq!(classify(&exe_name(Some("WindowsTerminal.exe"))), Profile::Terminal);
        assert_eq!(classify(&exe_name(None)), Profile::Desktop);
    }

    #[test]
    fn browser_bar_matches_macos_menus() {
        let items = menu_bar(Some("vivaldi.exe"));
        let titles: Vec<_> = items.iter().map(|i| i.title.as_str()).collect();
        assert_eq!(titles.len(), 8);
        assert!(titles.contains(&"历史记录") || titles.contains(&"History"));
        assert!(titles.contains(&"书签") || titles.contains(&"Bookmarks"));
    }

    #[test]
    fn parses_custom_menus_ini_and_shortcuts() {
        let ini = parse_ini(
            "[foo.exe, bar.exe]\n工具 = 快速命令 | ctrl+shift+p\n工具 = ---\n工具 = 打开下载 | open:explorer.exe shell:Downloads\n",
        );
        assert_eq!(ini["foo.exe"].len(), 1);
        assert_eq!(ini["bar.exe"][0].0, "工具");
        assert_eq!(ini["foo.exe"][0].1.len(), 3);
        let (k, h) = parse_keys("ctrl+shift+t").unwrap();
        assert_eq!(k, vec![VK_CONTROL, VK_SHIFT, VK_T]);
        assert_eq!(h, "Ctrl+Shift+T");
    }
}
