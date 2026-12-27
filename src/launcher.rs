//! 应用面板：筛选、分类、搜索、使用统计、图标缓存与绘制。
//! 名称、分类和图标存在 apps.cache，打开时直接读取，不必等子进程重新向 Shell 索取。
use crate::app::*;
use crate::config::*;
use crate::gfx::*;
use crate::popup::*;
use crate::tasks::Pixels;
use crate::*;
use std::collections::HashMap;
use std::sync::Mutex;
use windows::core::PWSTR;

pub const PREFIX: &str = "shell:AppsFolder\\";
use crate::lang::tr;
pub const KINDS: [&str; 9] = ["kind.ai", "kind.social", "kind.office", "kind.web", "kind.dev", "kind.media", "kind.games", "kind.system", "kind.other"];
/// 面板样式，与 apps_view 对应
pub const VIEWS: [&str; 7] = ["view.grid", "view.list", "view.full", "view.start", "view.columns", "view.compact", "view.search"];
/// 应用面板位置，与 apps_pos 对应
pub const POSITIONS: [&str; 10] = ["pos.default", "pos.lt", "pos.ct", "pos.rt", "pos.lm", "pos.center", "pos.rm", "pos.lb", "pos.cb", "pos.rb"];
const TINT: [u32; 9] = [0x7A5AF8, 0x30B94D, 0x0A84FF, 0x32ADE6, 0x5E5CE6, 0xFF375F, 0xFF9F0A, 0x8E8E93, 0x64748B];
const SIGN: [u32; 9] = [0xE99A, 0xE8BD, 0xE8A5, 0xE774, 0xE943, 0xE8B2, 0xE7FC, 0xE90F, 0xECAA];
const TABS: [&str; 5] = ["apps.tab.often", "apps.tab.all", "apps.tab.letter", "apps.tab.kind", "apps.tab.group"];
const SORT_SHORT: [&str; 4] = ["apps.sort.short.name", "apps.sort.short.name_desc", "apps.sort.short.freq", "apps.sort.short.recent"];

/// 排序方式：名称正序/倒序、使用频率、最近使用
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sort { NameAsc, NameDesc, Freq, Recent }
impl Sort {
    pub fn from_u8(v: u8) -> Sort {
        match v { 1 => Sort::NameDesc, 2 => Sort::Freq, 3 => Sort::Recent, _ => Sort::NameAsc }
    }
}

/// 分组的操作；第一个参数是分组名（New、To 是要放进去的目标，可以为空）
#[derive(Clone, Debug)]
pub enum Do {
    New(String), Rename(String),
    /** 标题栏 ＋：只含添加项 */ AddMenu(String),
    /** 标题栏 ···：重命名、排序、删除等管理项 */ ManageMenu(String),
    /** 标题栏右键：完整菜单 */ Menu(String),
    /** 分组空白处右键 */ BlankMenu,
    /** 折叠 / 展开分组 */ Fold(String), FoldAll(bool),
    /** 分组上下移 */ Shift(String, i32),
    /** 分组内项目排序子菜单与执行 */ SortMenu(String), Sort(String, Sort),
    /** 全部分组排列（假：按名称，真：按项目数） */ SortGroups(bool),
    /** Win11 文件夹模式：打开 / 关闭分组浮层 */ OpenFolder(String), CloseFolder,
    /** 切换分组显示方式（0 文件夹卡片，1 折叠列表）与弹出样式菜单 */ SetGroupView(u8), GroupStyleMenu,
    /** 确认 / 取消 / 聚焦输入框起名 */ NameOk, NameCancel, NameFocus,
    To(String), Put(String, String), Take(String, String),
    /** 在面板里勾选应用 */ Apps(String), /** 勾选完了 */ Done,
    /** 选文件（假）/ 文件夹（真） */ Pick(String, bool), Paste(String), Del(String),
}
/// 选好的文件记在 PICKED 里时，键的前缀
pub const PICK: &str = "group>";
/// 正在给哪个分组勾选应用（page 以 * 开头，后面是分组名）
pub fn picking(p: &Popup) -> Option<&str> { p.page.as_deref()?.strip_prefix('*') }
/// 正在原地重命名哪个分组（page 以 = 开头，后面是原名）
pub fn renaming(p: &Popup) -> Option<&str> { p.page.as_deref()?.strip_prefix('=') }
/// 正在新建分组起名（page 以 + 开头，后面是要放进去的目标，可为空）
pub fn creating(p: &Popup) -> bool { p.page.as_deref().is_some_and(|s| s.starts_with('+')) }
/// 正在给分组起名（新建或重命名）
pub fn naming(p: &Popup) -> bool { p.page.is_some() && picking(p).is_none() }
/// 正在给分组起名时，搜索框里是名字，不拿去搜索
fn query(p: &Popup) -> &str { if naming(p) { "" } else { &p.query } }

/// 原地重命名启动时，若目标分组标题栏被视口上下边裁切，返回最小滚动微调量；已完整可见则返回 None
pub fn rename_scroll_nudge(header: R, viewport: R) -> Option<f32> {
    if viewport.h <= header.h || header.w <= 0.0 { return None; }
    if header.y < viewport.y + 2.0 {
        Some(-(viewport.y + 2.0 - header.y))
    } else if header.y + header.h > viewport.y + viewport.h - 2.0 {
        Some(header.y + header.h - (viewport.y + viewport.h - 2.0))
    } else {
        None
    }
}

/// 分组视图中可拖拽的单个条目几何（仅保留定位与 target，避免每帧克隆整份 Item）
#[derive(Clone, Debug)]
pub struct GroupCellGeo {
    pub group: String,
    pub idx: usize,
    pub target: String,
    pub rect: R,
    pub rows: bool,
    pub ic: f32,
}

/// 分组区域（标题栏 / 侧边栏项 + 内容区）几何
#[derive(Clone, Debug)]
pub struct GroupSecGeo {
    pub group_idx: usize,
    pub name: String,
    pub header: R,
    pub body: R,
    pub count: usize,
    pub fold: bool,
    pub sidebar: bool,
    pub grid: bool,
}

/// 键盘方向键导航条目（坐标为相对滚动区顶部的虚拟坐标）
#[derive(Clone, Debug)]
pub struct NavItem { pub x: f32, pub y_top: f32, pub y_bot: f32, pub act: Act }

/// 应用面板最近一帧的布局几何
#[derive(Default)]
pub struct AppsGeo {
    pub viewport: R,
    pub cells: Vec<GroupCellGeo>,
    pub groups: Vec<GroupSecGeo>,
    pub nav: Vec<NavItem>,
    /// 当前悬停触发提示气泡的候选：(锚点矩形, 完整文字, 去重键)
    pub tip: Option<(R, String, String)>,
    pub own_tab: bool,
    /// 滚动条，没有可滚的时为空
    pub rail: Option<Rail>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AppsDragKind {
    Item { group: String, item: Item, rows: bool, ic: f32, size: (f32, f32) },
    Group { name: String },
}

#[derive(Clone, Debug, PartialEq)]
pub enum AppsDrop {
    None,
    /// 放入目标分组的第 idx 个可见同伴位置；bar 为插入线，box_hl 为整组/侧栏高亮框
    ItemAt { group: String, idx: usize, bar: Option<R>, box_hl: Option<R>, sidebar: bool },
    /// 分组重排到第 idx 位
    GroupAt { idx: usize, line: R, sidebar: bool },
}

#[derive(Clone, Debug)]
pub struct AppsDrag {
    pub kind: AppsDragKind,
    pub start: (f32, f32),
    pub pos: (f32, f32),
    pub grab: (f32, f32),
    pub on: bool,
}

/// 纯几何落点计算：根据当前光标位置与面板布局几何算出条目或分组的目标位置
pub fn compute_apps_drop(kind: &AppsDragKind, pos: (f32, f32), geo: &AppsGeo, groups: &[Group]) -> AppsDrop {
    let (mx, my) = pos;
    match kind {
        AppsDragKind::Item { group: src_group, item, .. } => {
            // 1) 分栏模式：拖到左侧侧边栏的其他自定义分组上直接移入
            if let Some(sec) = geo.groups.iter().find(|s| s.sidebar && s.header.has(mx, my)) {
                return if sec.name != *src_group {
                    AppsDrop::ItemAt { group: sec.name.clone(), idx: sec.count, bar: None, box_hl: Some(sec.header), sidebar: true }
                } else {
                    AppsDrop::None
                };
            }
            if !geo.viewport.has(mx, my) { return AppsDrop::None; }
            // 2) 拖到分组标题栏上：折叠、空组或跨组均直接放入该组末尾
            if let Some(sec) = geo.groups.iter().find(|s| !s.sidebar && s.header.w > 0.0 && s.header.has(mx, my)) {
                return if sec.fold || sec.count == 0 || sec.name != *src_group {
                    AppsDrop::ItemAt { group: sec.name.clone(), idx: sec.count, bar: None, box_hl: Some(sec.header), sidebar: false }
                } else {
                    AppsDrop::None
                };
            }
            // 3) 落到某个分组内容区内
            let sec = geo.groups.iter().find(|s| !s.sidebar && !s.fold && s.body.h > 0.0 && s.body.has(mx, my))
                .or_else(|| geo.groups.iter().find(|s| !s.sidebar && !s.fold && s.body.h > 0.0 && my >= s.body.y - 6.0 && my <= s.body.y + s.body.h + 6.0));
            let Some(sec) = sec else { return AppsDrop::None };
            if sec.count == 0 {
                return AppsDrop::ItemAt { group: sec.name.clone(), idx: 0, bar: None, box_hl: Some(sec.body), sidebar: false };
            }
            let cells: Vec<&GroupCellGeo> = geo.cells.iter().filter(|c| c.group == sec.name).collect();
            if cells.is_empty() { return AppsDrop::None; }
            let cell = cells.iter().copied().find(|c| c.rect.has(mx, my))
                .or_else(|| {
                    cells.iter().copied()
                        .filter(|c| my >= c.rect.y && my < c.rect.y + c.rect.h)
                        .min_by(|a, b| (mx - (a.rect.x + a.rect.w * 0.5)).abs().total_cmp(&(mx - (b.rect.x + b.rect.w * 0.5)).abs()))
                })
                .or_else(|| {
                    cells.iter().copied()
                        .min_by(|a, b| {
                            let da = (mx - (a.rect.x + a.rect.w * 0.5)).hypot(my - (a.rect.y + a.rect.h * 0.5));
                            let db = (mx - (b.rect.x + b.rect.w * 0.5)).hypot(my - (b.rect.y + b.rect.h * 0.5));
                            da.total_cmp(&db)
                        })
                });
            let Some(cell) = cell else { return AppsDrop::None };
            let after = if cell.rows { my >= cell.rect.y + cell.rect.h * 0.5 } else { mx >= cell.rect.x + cell.rect.w * 0.5 };
            let raw_idx = cell.idx + usize::from(after);
            let existing = cells.iter().find(|c| c.target == item.target).map(|c| c.idx);
            let peer_idx = if sec.name == *src_group {
                if let Some(src_idx) = existing {
                    if raw_idx == src_idx || raw_idx == src_idx + 1 { return AppsDrop::None; }
                    if raw_idx > src_idx { raw_idx - 1 } else { raw_idx }
                } else { raw_idx }
            } else {
                match existing { Some(ei) if raw_idx > ei => raw_idx - 1, _ => raw_idx }
            };
            let bar = if cell.rows {
                R::new(cell.rect.x + 10.0, if after { cell.rect.y + cell.rect.h - 1.5 } else { cell.rect.y - 1.5 }, (cell.rect.w - 20.0).max(16.0), 3.0)
            } else {
                R::new(if after { cell.rect.x + cell.rect.w - 1.75 } else { cell.rect.x - 1.75 }, cell.rect.y + 6.0, 3.5, (cell.rect.h - 12.0).max(cell.ic + 14.0))
            };
            AppsDrop::ItemAt { group: sec.name.clone(), idx: peer_idx, bar: Some(bar), box_hl: None, sidebar: false }
        }
        AppsDragKind::Group { name: src_name } => {
            let Some(src_idx) = groups.iter().position(|g| g.name == *src_name) else { return AppsDrop::None };
            let mut secs: Vec<&GroupSecGeo> = geo.groups.iter().filter(|s| s.header.w > 0.0).collect();
            secs.sort_by_key(|s| s.group_idx);
            if secs.len() < 2 { return AppsDrop::None; }
            let sidebar = secs[0].sidebar;
            let grid = secs.iter().all(|s| s.grid);
            if grid {
                if mx < geo.viewport.x - 32.0 || mx > geo.viewport.x + geo.viewport.w + 32.0 || my < geo.viewport.y - 32.0 || my > geo.viewport.y + geo.viewport.h + 32.0 {
                    return AppsDrop::None;
                }
                let card = secs.iter().copied().find(|s| s.header.has(mx, my))
                    .or_else(|| {
                        secs.iter().copied()
                            .filter(|s| {
                                let cy = s.header.y + s.header.h * 0.5;
                                (my - cy).abs() <= s.header.h * 0.65
                            })
                            .min_by(|a, b| (mx - (a.header.x + a.header.w * 0.5)).abs().total_cmp(&(mx - (b.header.x + b.header.w * 0.5)).abs()))
                    })
                    .or_else(|| {
                        secs.iter().copied().min_by(|a, b| {
                            let da = (mx - (a.header.x + a.header.w * 0.5)).hypot(my - (a.header.y + a.header.h * 0.5));
                            let db = (mx - (b.header.x + b.header.w * 0.5)).hypot(my - (b.header.y + b.header.h * 0.5));
                            da.total_cmp(&db)
                        })
                    });
                let Some(card) = card else { return AppsDrop::None };
                let after = mx >= card.header.x + card.header.w * 0.5;
                let raw_idx = card.group_idx + usize::from(after);
                if raw_idx == src_idx || raw_idx == src_idx + 1 { return AppsDrop::None; }
                let to_idx = if raw_idx > src_idx { raw_idx - 1 } else { raw_idx };
                let bx = if after { card.header.x + card.header.w - 1.5 } else { card.header.x - 1.5 };
                let line = R::new(bx, card.header.y + 8.0, 3.0, (card.header.h - 16.0).max(20.0));
                return AppsDrop::GroupAt { idx: to_idx, line, sidebar: false };
            }
            let span_bot = |s: &GroupSecGeo| if s.sidebar || s.fold || s.body.h <= 0.0 { s.header.y + s.header.h } else { s.body.y + s.body.h };
            if sidebar {
                let top = secs[0].header.y - 24.0;
                let bot = span_bot(secs.last().unwrap()) + 24.0;
                if mx < secs[0].header.x - 24.0 || mx > secs[0].header.x + secs[0].header.w + 48.0 || my < top || my > bot {
                    return AppsDrop::None;
                }
            } else if mx < geo.viewport.x || mx > geo.viewport.x + geo.viewport.w || my < geo.viewport.y - 24.0 || my > geo.viewport.y + geo.viewport.h + 24.0 {
                return AppsDrop::None;
            }
            let slot_pos = secs.iter().position(|s| my < (s.header.y + span_bot(s)) * 0.5).unwrap_or(secs.len());
            let raw_idx = if slot_pos < secs.len() { secs[slot_pos].group_idx } else { secs.last().unwrap().group_idx + 1 };
            if raw_idx == src_idx || raw_idx == src_idx + 1 { return AppsDrop::None; }
            let to_idx = if raw_idx > src_idx { raw_idx - 1 } else { raw_idx };
            let mut ly = if slot_pos < secs.len() { secs[slot_pos].header.y - 1.5 } else { span_bot(secs.last().unwrap()) + 1.5 };
            if !sidebar && geo.viewport.h > 8.0 {
                ly = ly.clamp(geo.viewport.y + 3.0, geo.viewport.y + geo.viewport.h - 6.0);
            }
            let line = R::new(secs[0].header.x + 4.0, ly, (secs[0].header.w - 8.0).max(24.0), 3.0);
            AppsDrop::GroupAt { idx: to_idx, line, sidebar }
        }
    }
}

/// 方向键在面板网格/列表里移动选中项（返回 1-based 新下标）
pub fn nav_step(nav: &[NavItem], cur_sel: usize, vk: u16, has_query: bool) -> Option<usize> {
    if nav.is_empty() { return None; }
    let k = VIRTUAL_KEY(vk);
    if !matches!(k, VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN) { return None; }
    if cur_sel == 0 && !has_query { return Some(1); }
    let cur = if cur_sel == 0 { 0 } else { (cur_sel - 1).min(nav.len() - 1) };
    let next = match k {
        VK_RIGHT => (cur + 1).min(nav.len() - 1),
        VK_LEFT => cur.saturating_sub(1),
        VK_DOWN => {
            let cy = nav[cur].y_top;
            let next_y = nav.iter().filter(|n| n.y_top > cy + 2.0).map(|n| n.y_top).reduce(f32::min);
            match next_y {
                Some(ny) => nav.iter().enumerate()
                    .filter(|(_, n)| (n.y_top - ny).abs() <= 2.0)
                    .min_by(|a, b| (a.1.x - nav[cur].x).abs().total_cmp(&(b.1.x - nav[cur].x).abs()))
                    .map(|(i, _)| i).unwrap_or(cur),
                None => cur,
            }
        }
        VK_UP => {
            let cy = nav[cur].y_top;
            let prev_y = nav.iter().filter(|n| n.y_top < cy - 2.0).map(|n| n.y_top).reduce(f32::max);
            match prev_y {
                Some(py) => nav.iter().enumerate()
                    .filter(|(_, n)| (n.y_top - py).abs() <= 2.0)
                    .min_by(|a, b| (a.1.x - nav[cur].x).abs().total_cmp(&(b.1.x - nav[cur].x).abs()))
                    .map(|(i, _)| i).unwrap_or(cur),
                None => cur,
            }
        }
        _ => cur,
    };
    Some(next + 1)
}
/// 能放进分组的应用：(在 all 里的下标)，文件不算
fn choices(all: &[Item], q: &str, c: &Config, used: &Used) -> Vec<usize> {
    sections(all, q, 1, c, used, now()).into_iter().flat_map(|s| s.1).filter(|k| all[*k].target.starts_with(PREFIX)).collect()
}
const DAY: u64 = 864_000_000_000;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    pub name: String,
    pub target: String,
    /// 0 应用 1 系统管理工具、附属入口 2 卸载程序、文档、网址、文件夹 3 主人放进分组的文件
    pub tier: u8,
    /// KINDS 下标
    pub kind: u8,
    /// 名称的拼音首字母（英文、数字原样小写）
    pub py: String,
    /// 每个汉字的全拼，见 pinyin::read
    pub full: String,
    /// 程序名（小写，不带扩展名），用来找图标；带参数启动的可能是别的东西，空着
    pub exe: String,
}

impl Item {
    /// id 是 AppsFolder 里的标识，path / args 是快捷方式指向的目标
    pub fn new(name: &str, id: &str, path: &str, args: &str) -> Item {
        Item { name: name.into(), target: format!("{PREFIX}{id}"), tier: tier(name, id, path, args), kind: kind(name, id, path, args), py: initials(name), full: crate::pinyin::read(name), exe: if args.is_empty() { exe(path) } else { String::new() } }
    }
    /// 开始菜单里固定的、应用列表里没有的快捷方式
    pub fn link(name: &str, path: &str) -> Item { Item { name: name.into(), py: initials(name), full: crate::pinyin::read(name), ..Item::file(path) } }
    /// 分组里的文件或文件夹。只看路径，不访问磁盘：网络位置可能很慢
    fn file(path: &str) -> Item {
        let f = path.trim_end_matches('\\').rsplit('\\').next().filter(|f| !f.is_empty() && !f.ends_with(':')).unwrap_or(path);
        let name = f.rsplit_once('.').filter(|x| ["lnk", "url", "exe"].contains(&x.1.to_lowercase().as_str())).map_or(f, |x| x.0);
        Item { name: name.into(), target: path.into(), tier: 3, kind: 8, py: initials(name), full: crate::pinyin::read(name), exe: exe(path) }
    }
    pub fn pack(&self) -> [String; 3] { [self.name.clone(), self.target.clone(), format!("{}{}{}|{}|{}", self.tier, self.kind, self.py, self.exe, self.full)] }
    pub fn unpack(name: String, target: String, s: &str) -> Item {
        let d = |i: usize| s.as_bytes().get(i).map(|b| b.wrapping_sub(b'0')).filter(|b| *b < 10).unwrap_or(0);
        let mut x = s.get(2..).unwrap_or("").splitn(3, '|');
        let (py, exe, full) = (x.next().unwrap_or(""), x.next().unwrap_or(""), x.next().unwrap_or(""));
        Item { name, target, tier: d(0), kind: d(1).min(KINDS.len() as u8 - 1), py: py.into(), full: full.into(), exe: exe.into() }
    }
    fn letter(&self) -> char { self.py.chars().next().filter(|c| c.is_ascii_lowercase()).map(|c| c.to_ascii_uppercase()).unwrap_or('#') }
}

/// 带参数、且与另一个入口指向同一程序的，是附属入口（如「听歌识曲」「关于 Java」）
pub fn demote(v: &mut [(Item, String, String)]) {
    let main: Vec<String> = v.iter().filter(|x| x.2.is_empty() && !x.1.is_empty()).map(|x| x.1.to_lowercase()).collect();
    for x in v.iter_mut() { if !x.2.is_empty() && x.0.tier == 0 && main.contains(&x.1.to_lowercase()) { x.0.tier = 1; } }
}

fn exe(p: &str) -> String { if p.to_lowercase().ends_with(".exe") { stem(p).to_lowercase() } else { String::new() } }
fn stem(p: &str) -> &str { let f = p.rsplit(['\\', '/']).next().unwrap_or(p); f.rsplit_once('.').map(|x| x.0).unwrap_or(f) }

fn tier(name: &str, id: &str, path: &str, args: &str) -> u8 {
    // 商店应用都有正规入口
    if id.contains('!') { return 0; }
    let (n, a) = (name.to_lowercase(), args.to_lowercase());
    let p = if path.is_empty() { id.to_lowercase() } else { path.to_lowercase() };
    if p.contains("://") { return 2; }
    // 回收站在 Dock 上已有
    if p.starts_with("::") { return if p.contains("645ff040") { 1 } else { 0 }; }
    if !p.contains('\\') { return 0; }
    let ext = p.rsplit('\\').next().and_then(|f| f.rsplit_once('.')).map(|x| x.1).unwrap_or("");
    // 不是程序：网址、帮助文档、文件夹
    if !["exe", "msc", "bat", "cmd", "com", "lnk", "ps1", "cpl", "jar", "scr", "pyw", "appref-ms"].contains(&ext) { return 2; }
    let s = stem(&p);
    if s.starts_with("unins") || s.contains("uninst") || n.starts_with("uninstall") || n.starts_with("卸载") { return 2; }
    if [".txt", ".chm", ".htm", "-m pydoc"].iter().any(|k| a.contains(k)) || (s == "explorer" && !a.is_empty()) { return 2; }
    // 与系统开始菜单一致：管理工具收在「Windows 工具」里，不单独列出
    if id == "Microsoft.Windows.AdministrativeTools" || ["taskmgr", "mstsc"].contains(&s) { return 0; }
    (p.contains(":\\windows\\") || ext == "bat" || ext == "cmd") as u8
}

/// 按顺序匹配，先中先得；英文词要求出现在单词开头
const RULES: [(u8, &[&str]); 11] = [
    (7, &["输入法"]),
    (0, &["chatgpt", "claude", "copilot", "豆包", "doubao", "kimi", "deepseek", "元宝", "通义", "千问", "文心", "智谱", "gemini", "ollama", "lm studio", "perplexity", "openai"]),
    (3, &["浏览器", "browser"]),
    (6, &["游戏", "game", "steam", "xbox", "模拟器", "solitaire", "wegame", "battle.net", "minecraft", "epic games", "ubisoft"]),
    (5, &["音乐", "music", "播放器", "player", "media", "视频", "video studio", "画图", "paint", "相机", "camera", "录音", "照片", "photo", "图片", "看图", "截图", "剪映", "clipchamp", "premiere", "illustrator", "after effects", "vlc", "spotify", "obs", "blender", "figma", "听歌", "audio", "nahimic", "anyvid", "bilibili", "哔哩", "爱奇艺", "优酷"]),
    (1, &["微信", "weixin", "wechat", "钉钉", "dingtalk", "飞书", "feishu", "lark", "teams", "slack", "discord", "telegram", "whatsapp", "skype", "zoom", "会议", "bizconf", "邮箱", "mail", "outlook", "手机连接", "qq", "tim"]),
    (4, &["visual studio", "vs 20", "vs code", "code", "cursor", "trae", "windsurf", "intellij", "idea", "pycharm", "webstorm", "goland", "clion", "rider", "phpstorm", "datagrip", "android studio", "antigravity", "git", "docker", "python", "anaconda", "node", "nvm", "navicat", "dbeaver", "mysql", "redis", "mongodb", "postman", "apifox", "mqttx", "终端", "terminal", "finalshell", "xshell", "xftp", "putty", "puttygen", "pageant", "psftp", "windterm", "hbuilder", "wsl", "sdk", "dev home", "developer", "debug", "java", "jumpserver", "notepad--", "notepad++", "sublime", "windows app cert", "堡垒机", "微信开发者"]),
    (3, &["chrome", "edge", "firefox", "夸克", "quark", "vpn", "openvpn", "easyconnect", "atrust", "todesk", "远程", "remote", "网盘", "迅雷", "thunder", "下载", "clash", "v2ray", "anydesk", "向日葵", "teamviewer", "连连控", "asklink", "云电脑", "猫猫云", "快速助手"]),
    (2, &["word", "excel", "powerpoint", "access", "onenote", "office", "wps", "pdf", "acrobat", "notion", "obsidian", "to do", "todo", "便笺", "sticky", "日历", "calendar", "记事本", "notepad", "onedrive", "power automate", "印象笔记", "有道", "滴答"]),
    (7, &["设置", "控制", "settings", "control panel", "file explorer", "calculator", "clock", "task manager", "windows security", "bandizip", "7-zip", "winrar", "crystaldisk", "清理", "备份", "amd", "nvidia", "intel", "windhawk", "资源管理器", "everything", "计算器", "时钟", "驱动", "安全中心", "运行"]),
    (8, &[]),
];

fn word(t: &str, k: &str) -> bool {
    let en = k.as_bytes()[0].is_ascii_alphanumeric();
    t.match_indices(k).any(|(i, _)| !en || !t[..i].ends_with(|c: char| c.is_ascii_alphabetic()))
}

fn kind(name: &str, id: &str, path: &str, args: &str) -> u8 {
    let p = path.to_lowercase();
    let win = p.contains(":\\windows\\");
    if win && args.is_empty() { return 7; }
    if p.contains("\\steamapps\\") { return 6; }
    let t = format!("{} {} {}", name.to_lowercase(), stem(&id.to_lowercase()), stem(&p));
    let id_word = id.rsplit('\\').next().unwrap_or(id).to_lowercase();
    if let Some(r) = RULES.iter().find(|r| r.1.iter().any(|k| word(&t, k) || (!id_word.starts_with("microsoft") && word(&id_word, k)))) { return r.0; }
    if win || id.starts_with("Microsoft.Windows") || id.starts_with("MicrosoftWindows") || (id.starts_with("Microsoft") && id.contains('!')) { 7 } else { 8 }
}

/// 汉字的拼音首字母：借系统的拼音排序，与每个字母的第一个字比较
fn initial(c: char) -> Option<char> {
    if c.is_ascii_alphanumeric() { return Some(c.to_ascii_lowercase()); }
    if !('\u{4e00}'..='\u{9fff}').contains(&c) { return None; }
    const FIRST: [(char, char); 23] = [
        ('阿', 'a'), ('八', 'b'), ('嚓', 'c'), ('哒', 'd'), ('妸', 'e'), ('发', 'f'), ('旮', 'g'), ('哈', 'h'), ('讥', 'j'), ('咔', 'k'), ('垃', 'l'), ('妈', 'm'),
        ('拿', 'n'), ('哦', 'o'), ('啪', 'p'), ('期', 'q'), ('然', 'r'), ('撒', 's'), ('塌', 't'), ('挖', 'w'), ('昔', 'x'), ('压', 'y'), ('匝', 'z'),
    ];
    use windows::Win32::Globalization::*;
    let less = |b: char| { let (x, y) = ([c as u16], [b as u16]); unsafe { CompareStringEx(w!("zh-CN"), COMPARE_STRING_FLAGS(0), &x, &y, None, None, None) == CSTR_LESS_THAN } };
    let n = FIRST.partition_point(|f| !less(f.0));
    Some(FIRST[n.max(1) - 1].1)
}
fn initials(s: &str) -> String { s.chars().filter_map(initial).collect() }

// ---------- 使用统计 ----------

/// 应用标识（小写） → (次数, 上次使用的 FILETIME)
pub type Used = HashMap<String, (u32, u64)>;

/// 一个格子的悬浮程度，弹簧驱动：0 平常，1 完全抬起
pub struct Lift { at: (i32, i32), name: String, pub x: f32, v: f32, pub hot: bool }
impl Lift {
    pub fn moving(&self) -> bool { let to = self.hot as u8 as f32; (self.x - to).abs() > 0.004 || self.v.abs() > 0.05 }
    pub fn step(&mut self, dt: f32, bouncy: bool) {
        // 弹跳只在抬起时来回晃，放下时干脆
        let (w, z) = match (self.hot, bouncy) { (true, true) => (20.0, 0.28), (true, false) => (24.0, 0.62), _ => (20.0, 1.0) };
        let to = self.hot as u8 as f32;
        for _ in 0..4 {
            self.v += (w * w * (to - self.x) - 2.0 * z * w * self.v) * dt / 4.0;
            self.x += self.v * dt / 4.0;
        }
        if !self.moving() { (self.x, self.v) = (to, 0.0); }
    }
}

pub fn now_ft() -> u64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64 / 100 + 116_444_736_000_000_000).unwrap_or(0) }
fn now() -> u64 { now_ft() }
fn id_of(target: &str) -> String { target.strip_prefix(PREFIX).unwrap_or(target).to_lowercase() }
fn rot13(s: &str) -> String {
    s.chars().map(|c| match c { 'a'..='z' => ((c as u8 - b'a' + 13) % 26 + b'a') as char, 'A'..='Z' => ((c as u8 - b'A' + 13) % 26 + b'A') as char, _ => c }).collect()
}
fn parse_used(s: &str) -> Used {
    s.lines().filter_map(|l| { let mut p = l.splitn(3, '|'); Some((p.next()?.parse().ok()?, p.next()?.parse().ok()?, p.next()?.to_string())) }).map(|(n, t, k)| (k, (n, t))).collect()
}
fn used_file() -> std::path::PathBuf { dir().join("usage.txt") }

/// 从面板启动的记在本程序里，再合并 Windows 自己的启动统计。只在本机读取，不外传
pub fn used() -> Used {
    use windows::Win32::System::Registry::*;
    let mut m = parse_used(&std::fs::read_to_string(used_file()).unwrap_or_default());
    unsafe {
        let mut k = HKEY::default();
        let p = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\UserAssist\\{CEBFF5CD-ACE2-4F4F-9178-9926F41749EA}\\Count");
        if RegOpenKeyExW(HKEY_CURRENT_USER, p, None, KEY_READ, &mut k).is_err() { return m; }
        for i in 0..5000 {
            let (mut name, mut n, mut d, mut c) = ([0u16; 1024], 1024u32, [0u8; 72], 72u32);
            let e = RegEnumValueW(k, i, Some(PWSTR(name.as_mut_ptr())), &mut n, None, None, Some(d.as_mut_ptr()), Some(&mut c));
            if e == ERROR_NO_MORE_ITEMS { break; }
            if e.is_err() || c != 72 { continue; }
            let count = u32::from_le_bytes([d[4], d[5], d[6], d[7]]);
            let last = u64::from_le_bytes(std::array::from_fn(|i| d[60 + i]));
            if count == 0 || last == 0 { continue; }
            let u = m.entry(rot13(&String::from_utf16_lossy(&name[..n as usize])).to_lowercase()).or_default();
            *u = (u.0.saturating_add(count), u.1.max(last));
        }
        let _ = RegCloseKey(k);
    }
    m
}
pub fn record(target: &str) {
    let mut m = parse_used(&std::fs::read_to_string(used_file()).unwrap_or_default());
    let u = m.entry(id_of(target)).or_default();
    *u = (u.0 + 1, now());
    let s: String = m.iter().map(|(k, (n, t))| format!("{n}|{t}|{k}\n")).collect();
    let _ = std::fs::write(used_file(), s);
}

// ---------- 分组 ----------

/// 搜索：名称、全拼、拼音首字母。正好是整个名称的排最前，其次是开头匹配的
fn rank(i: &Item, q: &str) -> Option<u8> {
    let n = i.name.to_lowercase();
    let p = crate::pinyin::hit(&i.name, &i.full, q);
    if n == q || p == Some(0) { Some(0) } else if n.starts_with(q) { Some(1) } else if p == Some(1) || i.py.starts_with(q) { Some(2) } else if n.contains(q) { Some(3) } else if p.is_some() || q.len() > 1 && i.py.contains(q) { Some(4) } else { None }
}

/// 频率衰减分：越久没用，次数的分量越轻（常用页与排序共用同一口径）
fn freq_score(u: (u32, u64), now: u64) -> f64 {
    u.0 as f64 / (1.0 + now.saturating_sub(u.1) as f64 / (7 * DAY) as f64)
}

/// 零分配名称排序键字符流：中英文统一按拼音/字母展开（每帧排序零堆分配）
struct NameKeyChars<'a> {
    chars: std::str::Chars<'a>,
    reads: std::iter::Filter<std::str::Split<'a, char>, fn(&&str) -> bool>,
    py: std::str::Chars<'a>,
    pending: std::str::Chars<'a>,
    lower: Option<std::char::ToLowercase>,
}

impl<'a> NameKeyChars<'a> {
    fn new(name: &'a str, py: &'a str, full: &'a str) -> Self {
        fn non_empty(s: &&str) -> bool { !s.is_empty() }
        Self { chars: name.chars(), reads: full.split(' ').filter(non_empty), py: py.chars(), pending: "".chars(), lower: None }
    }
}

impl Iterator for NameKeyChars<'_> {
    type Item = char;
    fn next(&mut self) -> Option<char> {
        loop {
            if let Some(c) = self.pending.next() { return Some(c); }
            if let Some(ref mut lo) = self.lower {
                if let Some(c) = lo.next() { return Some(c); }
                self.lower = None;
            }
            let c = self.chars.next()?;
            if crate::pinyin::han(c) {
                if let Some(r) = self.reads.next() {
                    let first = r.split('/').next().unwrap_or("");
                    if first != "?" && !first.is_empty() {
                        let _ = self.py.next();
                        self.pending = first.chars();
                        continue;
                    }
                }
                if let Some(p) = self.py.next() { return Some(p); }
                if let Some(p) = initial(c) { return Some(p); }
            } else if c.is_ascii_alphanumeric() {
                let _ = self.py.next();
                return Some(c.to_ascii_lowercase());
            } else {
                self.lower = Some(c.to_lowercase());
            }
        }
    }
}

/// 零分配比较两个应用条目的自然名称顺序（中英文按拼音/字母统一排，同键按原名小写兜底）
pub fn cmp_item_name(a: &Item, b: &Item) -> std::cmp::Ordering {
    NameKeyChars::new(&a.name, &a.py, &a.full)
        .cmp(NameKeyChars::new(&b.name, &b.py, &b.full))
        .then_with(|| a.name.chars().flat_map(char::to_lowercase).cmp(b.name.chars().flat_map(char::to_lowercase)))
}

/// 系统原生拼音排序（调用 CompareStringEx("zh-CN")，不在主进程加载 icu.dll，零常驻内存增量）
fn zh_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use windows::Win32::Globalization::*;
    let x: Vec<u16> = a.encode_utf16().collect();
    let y: Vec<u16> = b.encode_utf16().collect();
    let r = unsafe { CompareStringEx(w!("zh-CN"), NORM_IGNORECASE, &x, &y, None, None, None) };
    match r {
        CSTR_LESS_THAN => std::cmp::Ordering::Less,
        CSTR_GREATER_THAN => std::cmp::Ordering::Greater,
        _ => a.cmp(b),
    }
}

fn sort_indices(list: &mut [usize], all: &[Item], used: &Used, now: u64, mode: Sort) {
    if list.len() < 2 { return; }
    match mode {
        Sort::NameAsc => list.sort_by(|&a, &b| cmp_item_name(&all[a], &all[b])),
        Sort::NameDesc => list.sort_by(|&a, &b| cmp_item_name(&all[b], &all[a])),
        Sort::Freq => {
            let mut v: Vec<(usize, f64)> = list.iter().map(|&k| {
                let s = if used.is_empty() { 0.0 } else { used.get(&id_of(&all[k].target)).map_or(0.0, |u| freq_score(*u, now)) };
                (k, s)
            }).collect();
            v.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| cmp_item_name(&all[a.0], &all[b.0])));
            for (dst, (k, _)) in list.iter_mut().zip(v) { *dst = k; }
        }
        Sort::Recent => {
            let mut v: Vec<(usize, u64)> = list.iter().map(|&k| {
                let t = if used.is_empty() { 0 } else { used.get(&id_of(&all[k].target)).map_or(0, |u| u.1) };
                (k, t)
            }).collect();
            v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| cmp_item_name(&all[a.0], &all[b.0])));
            for (dst, (k, _)) in list.iter_mut().zip(v) { *dst = k; }
        }
    }
}

/// 按指定方式对自定义分组内项目原地重排，返回顺序是否变化
pub fn sort_group_items(items: &mut [String], all: &[Item], used: &Used, now: u64, mode: Sort) -> bool {
    if items.len() < 2 { return false; }
    let before = items.to_vec();
    let resolved: Vec<Item> = items.iter().map(|t| {
        all.iter().find(|i| i.target == *t).cloned().unwrap_or_else(|| Item::file(t))
    }).collect();
    let mut idx: Vec<usize> = (0..resolved.len()).collect();
    sort_indices(&mut idx, &resolved, used, now, mode);
    let next: Vec<String> = idx.into_iter().map(|i| items[i].clone()).collect();
    if next == before { return false; }
    items.clone_from_slice(&next);
    true
}

/// 按名称（A → Z，中文按拼音）或按项目数量（多到少）重排分组，返回顺序是否变化
pub fn sort_groups(groups: &mut [Group], by_count: bool) -> bool {
    if groups.len() < 2 { return false; }
    let before: Vec<String> = groups.iter().map(|g| g.name.clone()).collect();
    groups.sort_by(|a, b| {
        if by_count {
            b.items.len().cmp(&a.items.len()).then_with(|| zh_cmp(&a.name, &b.name))
        } else {
            zh_cmp(&a.name, &b.name)
        }
    });
    groups.iter().map(|g| g.name.as_str()).ne(before.iter().map(String::as_str))
}

/// 要显示的内容：(标题, 应用下标)；标题为空则不画
pub fn sections(all: &[Item], q: &str, tab: u8, c: &Config, used: &Used, now: u64) -> Vec<(String, Vec<usize>)> {
    let q = q.trim().to_lowercase();
    let find = !q.is_empty();
    // 系统管理工具平时不列出，但能搜到
    let ok = |i: &Item| (i.tier == 0 || i.tier == 1 && (c.apps_tools || find) || i.tier == 2 && c.apps_junk || i.tier == 3 && find) && !c.hidden.contains(&i.target);
    if find {
        let mut v: Vec<(u8, u8, usize)> = all.iter().enumerate().filter(|x| ok(x.1)).filter_map(|(k, i)| rank(i, &q).map(|r| (r, i.tier, k))).collect();
        v.sort();
        return if v.is_empty() { vec![] } else { vec![(String::new(), v.into_iter().map(|x| x.2).collect())] };
    }
    // 空的分组也列出来，才好往里放东西
    if tab == 4 { return c.groups.iter().map(|g| (g.name.clone(), g.items.iter().filter_map(|t| all.iter().position(|i| i.target == *t)).collect())).collect(); }
    let mut list: Vec<usize> = (0..all.len()).filter(|&k| ok(&all[k])).collect();
    let mut out: Vec<(String, Vec<usize>)> = match tab {
        0 => {
            // 用过的管理工具也算常用
            let mut v: Vec<(usize, (u32, u64))> = all.iter().enumerate().filter(|(_, i)| i.tier < 2 && !c.hidden.contains(&i.target)).filter_map(|(k, i)| used.get(&id_of(&i.target)).map(|u| (k, *u))).collect();
            v.sort_by_key(|x| std::cmp::Reverse(x.1 .1));
            let recent = v.iter().take(7).map(|x| x.0).collect();
            v.sort_by(|a, b| freq_score(b.1, now).total_cmp(&freq_score(a.1, now)));
            vec![(t!("apps.recent").into(), recent), (t!("apps.often").into(), v.iter().take(21).map(|x| x.0).collect())]
        }
        2 => {
            let mut m: std::collections::BTreeMap<char, Vec<usize>> = Default::default();
            // # 排在最后
            for k in list { let l = all[k].letter(); m.entry(if l == '#' { '~' } else { l }).or_default().push(k); }
            m.into_iter().map(|(l, v)| (if l == '~' { '#' } else { l }.to_string(), v)).collect()
        }
        3 => {
            let mut m = vec![vec![]; KINDS.len()];
            for k in list { m[c.kind_of(&all[k].target).unwrap_or(all[k].kind).min(KINDS.len() as u8 - 1) as usize].push(k); }
            m.into_iter().enumerate().map(|(i, v)| (tr(KINDS[i]).to_string(), v)).collect()
        }
        _ => {
            sort_indices(&mut list, all, used, now, Sort::from_u8(c.apps_sort));
            vec![(String::new(), list)]
        }
    };
    out.retain(|s| !s.1.is_empty());
    out
}

// ---------- 缓存 ----------

/// 名称与图标的磁盘缓存；面板打开期间整块留在内存，关闭即释放
pub struct Cache { blob: Vec<u8>, map: HashMap<String, (u32, usize, usize)>, pub old: bool }
const MAGIC: &[u8; 4] = b"DGA6";
static SAVING: Mutex<()> = Mutex::new(());
fn cache_file() -> std::path::PathBuf { dir().join("apps.cache") }

fn put(o: &mut Vec<u8>, b: &[u8]) { o.extend((b.len() as u32).to_le_bytes()); o.extend(b); }
struct Cur<'a>(&'a [u8], usize);
impl Cur<'_> {
    fn take(&mut self, n: usize) -> Option<(usize, usize)> { let e = self.1.checked_add(n).filter(|e| *e <= self.0.len())?; Some((std::mem::replace(&mut self.1, e), e)) }
    fn num(&mut self) -> Option<u32> { let (a, b) = self.take(4)?; Some(u32::from_le_bytes(self.0[a..b].try_into().ok()?)) }
    fn text(&mut self) -> Option<String> { let n = self.num()?; let (a, b) = self.take(n as usize)?; String::from_utf8(self.0[a..b].to_vec()).ok() }
}

impl Cache {
    fn parse(blob: Vec<u8>, tile: bool) -> Option<(Vec<Item>, Cache)> {
        let mut c = Cur(&blob, 5);
        // 图标底板样式变了，整份作废
        if blob.get(..4)? != MAGIC || *blob.get(4)? != tile as u8 { return None; }
        let mut v = vec![];
        for _ in 0..c.num()? { let (n, t, s) = (c.text()?, c.text()?, c.text()?); v.push(Item::unpack(n, t, &s)); }
        let mut map = HashMap::new();
        for _ in 0..c.num()? {
            let (k, n) = (c.text()?, c.num()?);
            let (a, b) = c.take((n as usize).checked_mul(n as usize)?.checked_mul(4)?)?;
            map.insert(k, (n, a, b));
        }
        Some((v, Cache { blob, map, old: false }))
    }
    pub fn load(tile: bool) -> Option<(Vec<Item>, Cache)> {
        let f = cache_file();
        let mut r = Self::parse(std::fs::read(&f).ok()?, tile)?;
        // 每隔几天在后台重取一遍，跟上应用更新后的新图标
        r.1.old = std::fs::metadata(&f).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|d| d.as_secs() > 3 * 86400);
        Some(r)
    }
    pub fn get(&self, k: &str) -> Option<(u32, &[u8])> { self.map.get(k).map(|&(n, a, b)| (n, &self.blob[a..b])) }

    fn pack(tile: bool, items: &[Item], old: Option<&Cache>, fresh: &HashMap<String, Option<Pixels>>) -> Vec<u8> {
        let mut o = MAGIC.to_vec();
        o.push(tile as u8);
        o.extend((items.len() as u32).to_le_bytes());
        for i in items { for s in i.pack() { put(&mut o, s.as_bytes()); } }
        let v: Vec<(&str, u32, &[u8])> = items.iter().filter_map(|i| match fresh.get(&i.target) {
            Some(Some((n, p))) => Some((&i.target[..], *n, &p[..])),
            // 没取到的不写入，下次打开再试
            Some(None) => None,
            None => old.and_then(|c| c.get(&i.target)).map(|(n, p)| (&i.target[..], n, p)),
        }).collect();
        o.extend((v.len() as u32).to_le_bytes());
        for (k, n, p) in v { put(&mut o, k.as_bytes()); o.extend(n.to_le_bytes()); o.extend(p); }
        o
    }
    /// 在后台线程写盘
    pub fn save(tile: bool, items: Vec<Item>, old: Option<Cache>, fresh: Vec<(String, Option<Pixels>)>) {
        let _ = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || {
            let _g = SAVING.lock();
            let b = Self::pack(tile, &items, old.as_ref(), &fresh.into_iter().collect());
            let tmp = dir().join("apps.tmp");
            if std::fs::write(&tmp, b).is_ok() { let _ = std::fs::rename(tmp, cache_file()); }
        });
    }
}

/// 按面积平均缩小到边长 n；Shell 常常给出 256 像素的大图
pub fn shrink((s, px): Pixels, n: u32) -> Pixels {
    if s <= n { return (s, px); }
    let k = s as f32 / n as f32;
    let mut o = vec![0u8; (n * n * 4) as usize];
    let span = |i: u32| { let (a, b) = (i as f32 * k, (i + 1) as f32 * k); (a as u32..(b.ceil() as u32).min(s)).map(move |j| (j, (b.min(j as f32 + 1.0) - a.max(j as f32)).max(0.0))) };
    for y in 0..n {
        for x in 0..n {
            let (mut c, mut w) = ([0.0f32; 4], 0.0f32);
            for (j, wy) in span(y) { for (i, wx) in span(x) {
                let p = ((j * s + i) * 4) as usize;
                for q in 0..4 { c[q] += px[p + q] as f32 * wx * wy; }
                w += wx * wy;
            } }
            let d = ((y * n + x) * 4) as usize;
            for q in 0..4 { o[d + q] = (c[q] / w + 0.5) as u8; }
        }
    }
    (n, o)
}

// ---------- 界面 ----------

impl App {
    /// 全部应用，加上分组里的文件
    pub fn apps_all(&self) -> Vec<Item> {
        let mut v = APPS.lock().unwrap().clone();
        let mut e = self.extra.borrow_mut();
        if e.0 != self.cfg.groups {
            let mut f: Vec<&String> = self.cfg.groups.iter().flat_map(|g| &g.items).filter(|t| !t.starts_with(PREFIX)).collect();
            f.sort();
            f.dedup();
            *e = (self.cfg.groups.clone(), f.into_iter().map(|t| Item::file(t)).collect());
        }
        v.extend(e.1.iter().cloned());
        if self.start_menu() { for i in crate::startpins::extras() { if !v.iter().any(|x| x.target == i.target) { v.push(i); } } }
        v
    }
    /// 应用面板现在的样式
    pub fn view(&self) -> u8 { self.apps_as.unwrap_or(self.cfg.apps_view) }
    /// 面板里「已固定」要不要显示系统开始菜单固定的
    fn start_menu(&self) -> bool { self.cfg.start_pins == 1 && self.view() == 3 }
    pub fn start_refresh(&self) { if self.start_menu() { crate::startpins::refresh(self.ctl); } }
    /// 快捷键打开应用面板。已经开着另一种样式时换过来，同一种就关掉
    pub fn open_apps(&mut self, v: Option<u8>) {
        if matches!(self.pop, Some(Popup { kind: Kind::Apps, .. })) && self.view() != v.unwrap_or(self.cfg.apps_view) {
            self.apps_as = v;
            self.apps_top();
            self.start_refresh();
            return self.draw_pop();
        }
        self.apps_next = v;
        self.open_by_code(3);
        self.apps_next = None;
    }
    /// 换了样式：回到最上面。菜单执行时面板暂存在 sub 里
    pub fn apps_top(&mut self) {
        for p in [&mut self.pop, &mut self.sub].into_iter().flatten() { if matches!(p.kind, Kind::Apps) { (p.scroll, p.sel, p.tab, p.page) = (0.0, 0, 0, None); p.folder = None; p.folder_scroll = 0.0; p.folder_max = 0.0; } }
    }
    /// 当前要显示的分组
    fn shelves(&self, all: &[Item], q: &str) -> Vec<(String, Vec<usize>)> { sections(all, q, self.cfg.apps_tab, &self.cfg, &self.used, now()) }
    /// 回车启动的那一个
    pub fn apps_first(&self, q: &str) -> Option<String> {
        let all = self.apps_all();
        self.shelves(&all, q).first().and_then(|s| s.1.first()).map(|i| all[*i].target.clone())
    }

    /// 让键盘输入落到搜索框，输入法候选窗口跟着光标
    pub fn apps_focus(&self) {
        let Some(p) = self.pop.as_ref().filter(|p| matches!(p.kind, Kind::Apps | Kind::Panel(_))) else { return };
        use windows::Win32::UI::Input::Ime::*;
        let (x, y) = self.caret.get();
        let pt = POINT { x: (x * self.scale) as i32, y: (y * self.scale) as i32 };
        unsafe {
            let c = ImmGetContext(p.surf.hwnd);
            if c.0.is_null() { return; }
            let _ = ImmSetCompositionWindow(c, &COMPOSITIONFORM { dwStyle: CFS_POINT, ptCurrentPos: pt, ..Default::default() });
            let _ = ImmSetCandidateWindow(c, &CANDIDATEFORM { dwStyle: CFS_CANDIDATEPOS, ptCurrentPos: POINT { y: pt.y + (24.0 * self.scale) as i32, ..pt }, ..Default::default() });
            let _ = ImmReleaseContext(p.surf.hwnd, c);
        }
    }

    /// 应用图标：自定义的优先，还没读好时先用原来的
    fn app_icon(&self, g: &Gfx, a: &Item, q: R, alpha: f32) {
        let own = self.art(&[&a.target], || vec![a.name.clone(), a.exe.clone(), crate::iconset::prog(&a.target)]).and_then(|f| self.icons.custom(f));
        if let Some(b) = own { return g.image(&b, q, alpha); }
        match self.icons.app(g, &a.target) {
            AppIcon::Ready(b) => g.image(&b, q, alpha),
            // 还没到：一块淡淡的底上有微光扫过，看得出正在读；不拿字母顶替
            AppIcon::Wait => {
                let q = q.inset(q.w * 0.05);
                if !self.fx_ok() { return g.fill(q, q.w * 0.22, g.card()); }
                self.loading.set(true);
                g.shine(q, q.w * 0.22, ((self.born.elapsed().as_secs_f32() / 1.3).fract() * 1.25).min(1.0));
            }
            // 应用没有自己的图标：按分类给一个
            AppIcon::Missing => {
                let k = self.cfg.kind_of(&a.target).unwrap_or(a.kind).min(8) as usize;
                let r = q.inset(q.w * 0.05);
                g.fill(r, r.w * 0.23, rgba(TINT[k], alpha));
                g.fill(R::new(r.x, r.y, r.w, r.h * 0.5), r.w * 0.23, rgba(0xFFFFFF, 0.13 * alpha));
                g.glyph(SIGN[k], q, q.w * 0.48, rgba(0xFFFFFF, alpha));
            }
        }
    }
    /// 画悬浮底色，返回图标此刻的位置
    pub fn app_lift(&self, g: &Gfx, name: &str, r: R, q: R, rad: f32, hot: bool) -> R {
        let fx = self.cfg.apps_fx;
        if fx == 3 { if hot { g.fill(r.inset(3.0), rad, g.hover()); } return q; }
        let at = (r.x as i32, r.y as i32);
        let mut v = self.lift.borrow_mut();
        let i = v.iter().position(|l| l.at == at && l.name == name);
        let k = match i {
            Some(i) => { v[i].hot = hot; v[i].x }
            // 省电模式下不做动画，直接到位
            None if hot => { let x = crate::sys::saver() as u8 as f32; v.push(Lift { at, name: name.into(), x, v: 0.0, hot }); x }
            None => return q,
        };
        let h = g.hover();
        g.fill(r.inset(3.0), rad, crate::gfx::C { a: h.a * k.clamp(0.0, 1.0), ..h });
        let (s, up) = match fx { 1 => (1.04, 6.0), 2 => (1.10, 7.0), _ => (1.17, 0.0) };
        let w = q.w * (1.0 + (s - 1.0) * k);
        R::new(q.x + (q.w - w) / 2.0, q.y + (q.h - w) / 2.0 - up * k, w, w)
    }
    /// 一个应用格子；rows 为真时图标在左、名称在右。只登记可视区 (上, 下) 内的部分
    #[allow(clippy::too_many_arguments)]
    fn app_cell(&self, g: &Gfx, hits: &mut Vec<(R, Act)>, geo: &mut AppsGeo, a: &Item, r: R, rows: bool, ic: f32, hovered: bool, kb_sel: bool, dim: bool, (top, bot): (f32, f32)) {
        if g.dry.get() || r.y + r.h < top || r.y > bot { return; }
        let rad = if rows { 9.0 } else { 14.0 };
        let q = if rows { R::new(r.x + 10.0, r.y + (r.h - ic) / 2.0, ic, ic) } else { R::new(r.x + (r.w - ic) / 2.0, r.y + 11.0, ic, ic) };
        let q = if dim {
            g.stroke(r.inset(4.0), rad, g.line(), 1.0);
            q
        } else {
            self.app_lift(g, &a.target, r, q, rad, hovered || kb_sel)
        };
        if kb_sel && !dim { g.stroke(r.inset(3.0), rad, g.accent, 1.5); }
        let alpha = if dim { 0.30 } else { 1.0 };
        self.app_icon(g, a, q, alpha);
        let fg = if dim { g.fg2() } else { g.fg() };
        let tip_fit = if rows {
            let tw = r.w - ic - 28.0;
            g.text(&a.name, R::new(r.x + ic + 20.0, r.y, tw, r.h), 12.5, false, Al::L, fg);
            Some((12.5f32, tw))
        } else if r.h > ic + 30.0 {
            let tw = r.w - 12.0;
            g.text(&a.name, R::new(r.x + 6.0, r.y + ic + 16.0, tw, 20.0), 11.5, false, Al::C, fg);
            Some((11.5f32, tw))
        } else {
            None
        };
        // 仅在真正悬停的那 1 个格子上测量文字宽度，避免每帧为几十个格子创建 DirectWrite 布局
        if hovered && !dim && self.sub.is_none() && tip_fit.is_none_or(|(fs, tw)| g.width(&a.name, fs, false) > tw + 0.5) {
            geo.tip = Some((r, a.name.clone(), format!("app:{}:{}:{}", a.target, r.x as i32, r.y as i32)));
        }
        let t = r.y.max(top);
        hits.push((R::new(r.x, t, r.w, (r.y + r.h).min(bot) - t), Act::App(a.target.clone())));
    }
    /// 当前面板是否直接展示「新建分组」入口（有则原地展开输入框，否则退回顶部搜索框）
    pub fn inline_new_here(&self, p: &Popup) -> bool {
        match self.view() {
            4 => true,
            3 => p.tab == 0,
            6 => false,
            _ => self.cfg.apps_tab == 4,
        }
    }
    /// 顶部搜索框此刻是否接管分组起名（仅非分组视图里右键应用「放入分组 → 新建分组」时回退）
    pub fn search_is_naming(&self, p: &Popup) -> bool { creating(p) && !self.inline_new_here(p) }

    /// 原地行内分组输入框（用于分组标题栏重命名、侧栏重命名与原地新建分组）
    #[allow(clippy::too_many_arguments)]
    fn draw_inline_name(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>, geo: &mut AppsGeo, r: R, ph: &str, old: Option<&str>, (top, bot): (f32, f32), compact: bool) {
        if g.dry.get() || r.y + r.h <= top || r.y >= bot { return; }
        let (mx, my) = p.mouse;
        let in_view = my >= top && my < bot;
        let rad = if compact { 8.0 } else { 9.0 };
        let f = if compact { 12.0 } else { 13.0 };
        let bg = if g.dark { rgba(0x1E1E22, 0.92) } else { rgba(0xFFFFFF, 0.94) };
        g.fill(r, rad, bg);
        g.stroke(r.inset(0.5), rad, g.accent, 1.4);

        let lead = if compact {
            8.0
        } else {
            g.glyph(0xE8B7, R::new(r.x + 6.0, r.y, 20.0, r.h), 12.0, g.accent);
            28.0
        };
        let btn = if compact { 20.0 } else { 22.0 };
        let tail = btn * 2.0 + if compact { 10.0 } else { 14.0 };
        let max_q = (r.w - lead - tail).max(20.0);

        let mut q = &p.query[..];
        while g.width(q, f, false) > max_q { let mut c = q.chars(); c.next(); q = c.as_str(); }
        let cx = r.x + lead + if q.is_empty() { 0.0 } else { g.width(q, f, false) + 1.0 };

        if q.is_empty() {
            g.text(ph, R::new(r.x + lead + 1.0, r.y, max_q + 2.0, r.h), f - 0.5, false, Al::L, g.fg2());
        } else {
            if p.sel_all {
                let sw = g.width(q, f, false).min(max_q);
                g.fill(R::new(r.x + lead - 2.0, r.y + r.h / 2.0 - f * 0.72, sw + 4.0, f * 1.44), 4.0, rgba(self.cfg.accent, 0.34));
            }
            g.text(q, R::new(r.x + lead, r.y, max_q + 4.0, r.h), f, false, Al::L, g.fg());
        }
        if !(p.sel_all && !q.is_empty()) {
            g.fill(R::new(cx, r.y + r.h / 2.0 - f * 0.62, 1.5, f * 1.24), 0.0, g.accent);
        }
        self.caret.set((cx, r.y + 4.0));

        let vt = r.y.max(top);
        let vb = (r.y + r.h).min(bot);
        if vb > vt { hits.push((R::new(r.x, vt, r.w, vb - vt), Act::Group(Do::NameFocus))); }

        let by = r.y + (r.h - btn) / 2.0;
        let ok = R::new(r.x + r.w - btn * 2.0 - 6.0, by, btn, btn);
        let no = R::new(r.x + r.w - btn - 4.0, by, btn, btn);
        let cleaned = config::group_name(&p.query);
        let can = !cleaned.is_empty() && match old {
            Some(o) => cleaned == o || !self.cfg.groups.iter().any(|grp| grp.name == cleaned),
            None => true,
        };
        let ok_hot = in_view && ok.has(mx, my);
        let no_hot = in_view && no.has(mx, my);
        g.fill(ok, btn / 2.0, if can { g.accent } else { g.hover() });
        if can && ok_hot { g.fill(ok, btn / 2.0, g.hover()); }
        g.glyph(0xE73E, ok, if compact { 8.5 } else { 9.5 }, if can { rgba(0xFFFFFF, 1.0) } else { g.fg2() });
        if can && ok.y >= top && ok.y + ok.h <= bot { hits.push((ok, Act::Group(Do::NameOk))); }
        if no_hot { g.fill(no, btn / 2.0, g.hover()); }
        g.glyph(0xE711, no, if compact { 8.0 } else { 8.5 }, g.fg2());
        if no.y >= top && no.y + no.h <= bot { hits.push((no, Act::Group(Do::NameCancel))); }
        if self.sub.is_none() {
            if ok_hot { geo.tip = Some((ok, t!("menu.ok").into(), "btn:nameok".into())); }
            else if no_hot { geo.tip = Some((no, t!("island.cancel").into(), "btn:nameno".into())); }
        }
    }

    fn app_search(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>, geo: &mut AppsGeo, s: R, big: bool) {
        let (mx, my) = p.mouse;
        let f = if big { 18.0 } else { 13.0 };
        let search_naming = self.search_is_naming(p);
        let inline_naming = naming(p) && !search_naming;
        if !big {
            let rad = g.soft(11.0).min(s.h / 2.0);
            g.fill(s, rad, g.track());
            let rim = if inline_naming { g.line() } else if g.now_style_is_liquid() { C { a: 0.42, ..g.accent } } else { g.accent };
            g.stroke(s.inset(0.5), rad, rim, if inline_naming { 1.0 } else { 1.1 });
        }
        g.glyph(if search_naming { 0xE8B7 } else { 0xE721 }, R::new(s.x + 6.0, s.y, f * 2.0, s.h), f, if search_naming { g.accent } else { g.fg2() });
        hits.push((s, Act::AppsFocus));
        let lead = 10.0 + f * 2.0;
        let tail = if search_naming { 60.0 } else { 34.0 };
        // 原地重命名或原地新建期间，顶部搜索框保持平静待机，不抢输入内容和光标
        if inline_naming {
            g.text(t!("apps.search"), R::new(s.x + lead + 3.0, s.y, (s.w - lead - tail + 4.0).max(20.0), s.h), f, false, Al::L, g.fg2());
            return;
        }
        // 太长时显示末尾，光标始终可见
        let mut q = &p.query[..];
        while g.width(q, f, false) > (s.w - lead - tail).max(20.0) { let mut c = q.chars(); c.next(); q = c.as_str(); }
        let cx = s.x + lead + if q.is_empty() { 0.0 } else { g.width(q, f, false) + 1.0 };
        if q.is_empty() {
            let ph = if search_naming { t!("group.name") } else { t!("apps.search") };
            g.text(ph, R::new(s.x + lead + 3.0, s.y, (s.w - lead - tail + 4.0).max(20.0), s.h), f, false, Al::L, g.fg2());
        } else {
            let max_q = (s.w - lead - tail + 6.0).max(20.0);
            if p.sel_all {
                let sw = g.width(q, f, false).min(max_q);
                g.fill(R::new(s.x + lead - 2.0, s.y + s.h / 2.0 - f * 0.72, sw + 5.0, f * 1.44), 4.0, rgba(self.cfg.accent, 0.34));
            }
            g.text(q, R::new(s.x + lead, s.y, max_q, s.h), f, false, Al::L, g.fg());
        }
        if search_naming {
            let ok = R::new(s.x + s.w - 56.0, s.y + s.h / 2.0 - 12.0, 24.0, 24.0);
            let no = R::new(s.x + s.w - 28.0, s.y + s.h / 2.0 - 12.0, 24.0, 24.0);
            let can = !config::group_name(&p.query).is_empty();
            g.fill(ok, 12.0, if can { g.accent } else { g.hover() });
            if can && ok.has(mx, my) { g.fill(ok, 12.0, g.hover()); }
            g.glyph(0xE73E, ok, 10.0, if can { rgba(0xFFFFFF, 1.0) } else { g.fg2() });
            if can { hits.push((ok, Act::Group(Do::NameOk))); }
            if no.has(mx, my) { g.fill(no, 12.0, g.hover()); }
            g.glyph(0xE711, no, 9.0, g.fg2());
            hits.push((no, Act::Group(Do::NameCancel)));
            if !g.dry.get() && self.sub.is_none() {
                if ok.has(mx, my) { geo.tip = Some((ok, t!("menu.ok").into(), "btn:nameok".into())); }
                else if no.has(mx, my) { geo.tip = Some((no, t!("island.cancel").into(), "btn:nameno".into())); }
            }
        } else if !q.is_empty() {
            let b = R::new(s.x + s.w - 30.0, s.y + s.h / 2.0 - 12.0, 24.0, 24.0);
            if b.has(mx, my) { g.fill(b, 12.0, g.hover()); }
            g.glyph(0xE711, b, 9.0, g.fg2());
            hits.push((b, Act::AppsClear));
            if !g.dry.get() && b.has(mx, my) && self.sub.is_none() {
                geo.tip = Some((b, t!("apps.tip.clear").into(), "btn:clear".into()));
            }
        }
        if !(p.sel_all && !q.is_empty()) {
            g.fill(R::new(cx, s.y + s.h / 2.0 - f * 0.62, 1.5, f * 1.24), 0.0, g.accent);
        }
        self.caret.set((cx, s.y + 8.0));
    }
    /// 分组标题栏：折叠箭头 + 分组名 + 条目数 + 分割线 +「＋ 添加内容」+「··· 管理分组」；重命名时原地展开输入框
    #[allow(clippy::too_many_arguments)]
    fn group_header(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>, geo: &mut AppsGeo, name: &str, count: usize, fold: bool, r: R, (top, bot): (f32, f32), dragging: bool) {
        if g.dry.get() || r.y + r.h <= top || r.y >= bot { return; }
        if renaming(p) == Some(name) {
            let bw = r.w.min(320.0);
            let box_r = R::new(r.x, r.y + 1.0, bw, r.h - 2.0);
            let ph = t!("group.rename.hint", name);
            self.draw_inline_name(g, p, hits, geo, box_r, &ph, Some(name), (top, bot), false);
            let cnt = count.to_string();
            let cnt_w = g.width(&cnt, 11.5, false);
            if r.w > bw + cnt_w + 18.0 {
                let cx = r.x + bw + 10.0;
                g.text(&cnt, R::new(cx, r.y + 0.5, cnt_w + 2.0, r.h), 11.5, false, Al::L, g.fg2());
                let lx = cx + cnt_w + 10.0;
                let lw = r.x + r.w - 6.0 - lx;
                if lw > 8.0 { g.fill(R::new(lx, r.y + 15.0, lw, 0.8), 0.0, g.line()); }
            }
            return;
        }
        let (mx, my) = p.mouse;
        let in_view = my >= top && my < bot;
        let add_r = R::new(r.x + r.w - 56.0, r.y + 3.0, 24.0, 24.0);
        let more_r = R::new(r.x + r.w - 28.0, r.y + 3.0, 24.0, 24.0);
        let title_area = R::new(r.x, r.y + 1.0, (r.w - 60.0).max(20.0), r.h - 2.0);
        let add_hot = !dragging && in_view && add_r.has(mx, my);
        let more_hot = !dragging && in_view && more_r.has(mx, my);
        let head_hot = !dragging && in_view && !add_hot && !more_hot && title_area.has(mx, my);
        let drag_src = p.apps_drag.as_ref().filter(|d| d.on).is_some_and(|d| matches!(&d.kind, AppsDragKind::Group { name: n } if n == name));

        let cnt = count.to_string();
        let cnt_w = g.width(&cnt, 11.5, false);
        let max_tw = (r.w - 62.0 - 22.0 - cnt_w - 14.0).max(36.0);
        let tw = g.width(name, 13.0, true);
        let shown_tw = tw.min(max_tw);
        if head_hot {
            let pill_w = (22.0 + shown_tw + 7.0 + cnt_w + 8.0).min(title_area.w);
            g.fill(R::new(r.x, r.y + 2.0, pill_w, r.h - 4.0), 8.0, g.hover());
        }
        g.glyph(if fold { 0xE76C } else { 0xE70D }, R::new(r.x + 2.0, r.y + 6.0, 18.0, 18.0), 9.0, g.fg2());
        g.text(name, R::new(r.x + 22.0, r.y, shown_tw + 1.0, r.h), 13.0, true, Al::L, if drag_src { g.fg2() } else { g.fg() });
        let cx = r.x + 22.0 + shown_tw + 7.0;
        g.text(&cnt, R::new(cx, r.y + 0.5, cnt_w + 2.0, r.h), 11.5, false, Al::L, g.fg2());
        let lx = cx + cnt_w + 10.0;
        let lw = r.x + r.w - 64.0 - lx;
        if lw > 8.0 { g.fill(R::new(lx, r.y + 15.0, lw, 0.8), 0.0, g.line()); }

        if add_hot { g.fill(add_r, 12.0, g.hover()); }
        g.glyph(0xE710, add_r, 11.0, if add_hot { g.fg() } else { g.fg2() });
        if more_hot { g.fill(more_r, 12.0, g.hover()); }
        g.glyph(0xE712, more_r, 12.0, if more_hot { g.fg() } else { g.fg2() });

        if !dragging && self.sub.is_none() {
            if head_hot && tw > max_tw + 0.5 { geo.tip = Some((R::new(r.x + 22.0, r.y, shown_tw, r.h), name.into(), format!("gtitle:{name}"))); }
        }
        let vt = r.y.max(top);
        let vb = (r.y + r.h).min(bot);
        if vb > vt { hits.push((R::new(r.x, vt, r.w, vb - vt), Act::Group(Do::Fold(name.into())))); }
        if add_r.y >= top && add_r.y + add_r.h <= bot { hits.push((add_r, Act::Group(Do::AddMenu(name.into())))); }
        if more_r.y >= top && more_r.y + more_r.h <= bot { hits.push((more_r, Act::Group(Do::ManageMenu(name.into())))); }
    }
    /// 「全部」页顶部轻量标题栏：标题 + 应用总数 + 分割线 + 排序切换胶囊
    #[allow(clippy::too_many_arguments)]
    fn all_header(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>, geo: &mut AppsGeo, count: usize, r: R, (top, bot): (f32, f32)) {
        if g.dry.get() || r.y + r.h <= top || r.y >= bot { return; }
        let (mx, my) = p.mouse;
        let in_view = my >= top && my < bot;
        let title = t!("apps.tab.all");
        let cnt = count.to_string();
        let sort_lbl = tr(SORT_SHORT[self.cfg.apps_sort.min(3) as usize]);
        let btn_w = (g.width(sort_lbl, 11.5, false) + 42.0).min((r.w - 72.0).max(70.0));
        let btn = R::new(r.x + r.w - btn_w, r.y + 3.0, btn_w, 24.0);
        let hot = in_view && btn.has(mx, my);

        let tw = g.width(title, 13.0, true);
        let cnt_w = g.width(&cnt, 11.5, false);
        g.text(title, R::new(r.x + 6.0, r.y, tw + 2.0, r.h), 13.0, true, Al::L, g.fg());
        let cx = r.x + 6.0 + tw + 7.0;
        g.text(&cnt, R::new(cx, r.y + 0.5, cnt_w + 2.0, r.h), 11.5, false, Al::L, g.fg2());
        let lx = cx + cnt_w + 10.0;
        let lw = btn.x - 10.0 - lx;
        if lw > 8.0 { g.fill(R::new(lx, r.y + 15.0, lw, 0.8), 0.0, g.line()); }

        g.fill(btn, 12.0, if hot { g.hover() } else { g.track() });
        if hot { g.stroke(btn.inset(0.5), 12.0, g.line(), 0.8); }
        let ink = if hot { g.fg() } else { g.fg2() };
        g.glyph(0xE8CB, R::new(btn.x + 7.0, btn.y, 14.0, btn.h), 10.5, ink);
        g.text(sort_lbl, R::new(btn.x + 23.0, btn.y, (btn.w - 39.0).max(20.0), btn.h), 11.5, false, Al::L, g.fg());
        g.glyph(0xE70D, R::new(btn.x + btn.w - 17.0, btn.y + 0.5, 12.0, btn.h), 8.0, g.fg2());
        if btn.y >= top && btn.y + btn.h <= bot {
            hits.push((btn, Act::AppsSortMenu));
        }
        if hot && self.sub.is_none() {
            geo.tip = Some((btn, t!("apps.sort.tip").into(), "btn:sort".into()));
        }
    }
    /// 「分组」页顶部轻量标题栏：标题 + 分组总数 + 分割线 + 样式/排序胶囊按钮
    #[allow(clippy::too_many_arguments)]
    fn group_bar_header(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>, geo: &mut AppsGeo, count: usize, r: R, (top, bot): (f32, f32)) {
        if g.dry.get() || r.y + r.h <= top || r.y >= bot { return; }
        let (mx, my) = p.mouse;
        let in_view = my >= top && my < bot;
        let title = t!("apps.tab.group");
        let cnt = count.to_string();
        let gv = self.cfg.apps_group_view;
        let lbl = if gv == 0 { t!("group.view.short.folder") } else { t!("group.view.short.list") };
        let btn_w = (g.width(lbl, 11.5, false) + 42.0).min((r.w - 72.0).max(74.0));
        let btn = R::new(r.x + r.w - btn_w, r.y + 3.0, btn_w, 24.0);
        let hot = in_view && btn.has(mx, my);

        let tw = g.width(title, 13.0, true);
        let cnt_w = g.width(&cnt, 11.5, false);
        g.text(title, R::new(r.x + 6.0, r.y, tw + 2.0, r.h), 13.0, true, Al::L, g.fg());
        let cx = r.x + 6.0 + tw + 7.0;
        g.text(&cnt, R::new(cx, r.y + 0.5, cnt_w + 2.0, r.h), 11.5, false, Al::L, g.fg2());
        let lx = cx + cnt_w + 10.0;
        let lw = btn.x - 10.0 - lx;
        if lw > 8.0 { g.fill(R::new(lx, r.y + 15.0, lw, 0.8), 0.0, g.line()); }

        g.fill(btn, 12.0, if hot { g.hover() } else { g.track() });
        if hot { g.stroke(btn.inset(0.5), 12.0, g.line(), 0.8); }
        let ink = if hot { g.fg() } else { g.fg2() };
        g.glyph(if gv == 0 { 0xE8B7 } else { 0xE8FD }, R::new(btn.x + 7.0, btn.y, 14.0, btn.h), 10.5, ink);
        g.text(lbl, R::new(btn.x + 23.0, btn.y, (btn.w - 39.0).max(20.0), btn.h), 11.5, false, Al::L, g.fg());
        g.glyph(0xE70D, R::new(btn.x + btn.w - 17.0, btn.y + 0.5, 12.0, btn.h), 8.0, g.fg2());
        if btn.y >= top && btn.y + btn.h <= bot {
            hits.push((btn, Act::Group(Do::GroupStyleMenu)));
        }
        if hot && self.sub.is_none() {
            geo.tip = Some((btn, t!("group.sort.menu").into(), "btn:gstyle".into()));
        }
    }
    /// Win11 开始菜单风格的分组文件夹卡片网格：圆角方块内 2×2 缩略图预览 + 下方分组名
    #[allow(clippy::too_many_arguments)]
    fn draw_folder_grid(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>, geo: &mut AppsGeo, all: &[Item], v: &[(String, Vec<usize>)], x0: f32, gw: f32, y: &mut f32, (top, bot): (f32, f32), dragging: bool, start_mode: bool) {
        let box_s = if start_mode { 52.0 } else { (self.cfg.apps_icon * 1.12).clamp(56.0, 84.0) };
        let cols = if start_mode { 6 } else { (gw / (box_s + 46.0)).floor().max(2.0) as usize };
        let cw = gw / cols as f32;
        let ch = box_s + 42.0;
        let (mx, my) = p.mouse;
        let has = !dragging && my >= top && my < bot;
        let drag_group = p.apps_drag.as_ref().filter(|d| d.on).and_then(|d| match &d.kind {
            AppsDragKind::Group { name } => Some(name.as_str()),
            _ => None,
        });
        for (gi, (title, ids)) in v.iter().enumerate() {
            let r = R::new(x0 + (gi % cols) as f32 * cw, *y + (gi / cols) as f32 * ch, cw, ch);
            let nav_idx = geo.nav.len();
            if !g.dry.get() {
                let yt = r.y + p.scroll - top;
                geo.nav.push(NavItem { x: r.x + r.w * 0.5, y_top: yt, y_bot: yt + ch, act: Act::Group(Do::OpenFolder(title.clone())) });
                geo.groups.push(GroupSecGeo { group_idx: gi, name: title.clone(), header: r, body: r, count: ids.len(), fold: false, sidebar: false, grid: true });
            }
            if g.dry.get() || r.y + r.h < top || r.y > bot { continue; }
            let hov = has && r.has(mx, my);
            let kb = p.sel == nav_idx + 1;
            let drag_src = drag_group == Some(title.as_str());
            let op = if drag_src { 0.35 } else { 1.0 };
            let q0 = R::new(r.x + (cw - box_s) / 2.0, r.y + 8.0, box_s, box_s);
            let q = if drag_src {
                g.stroke(r.inset(4.0), 12.0, g.line(), 1.0);
                q0
            } else {
                self.app_lift(g, &format!("folder:{title}"), r, q0, 12.0, hov || kb)
            };
            if kb && !drag_src { g.stroke(r.inset(3.0), 12.0, g.accent, 1.5); }

            // 文件夹圆角方块底板
            let rad = q.w * 0.22;
            let bg = if g.dark { rgba(0xFFFFFF, 0.14 * op) } else { rgba(0xFFFFFF, 0.62 * op) };
            let bd = if g.dark { rgba(0xFFFFFF, 0.20 * op) } else { rgba(0x000000, 0.10 * op) };
            g.fill(q, rad, bg);
            g.stroke(q.inset(0.5), rad, bd, 0.8);

            if ids.is_empty() {
                g.glyph(0xE8B7, q, q.w * 0.42, rgba(if g.dark { 0xFFFFFF } else { 0x3A3A3C }, 0.38 * op));
            } else {
                let pad = q.w * 0.10;
                let igap = q.w * 0.08;
                let mini = (q.w - 2.0 * pad - igap) / 2.0;
                for (mi, &k) in ids.iter().take(4).enumerate() {
                    let mr = R::new(q.x + pad + (mi % 2) as f32 * (mini + igap), q.y + pad + (mi / 2) as f32 * (mini + igap), mini, mini);
                    self.app_icon(g, &all[k], mr, op);
                }
            }

            if renaming(p) == Some(title.as_str()) {
                let ir = R::new(r.x + 2.0, r.y + box_s + 11.0, (cw - 4.0).max(60.0), 26.0);
                self.draw_inline_name(g, p, hits, geo, ir, t!("group.rename"), Some(title), (top, bot), true);
            } else {
                let tw = cw - 8.0;
                g.text(title, R::new(r.x + 4.0, r.y + box_s + 14.0, tw, 22.0), 12.0, false, Al::C, if drag_src { g.fg2() } else { g.fg() });
                if hov && !drag_src && self.sub.is_none() && g.width(title, 12.0, false) > tw + 0.5 {
                    geo.tip = Some((r, title.clone(), format!("folder:{title}:{gi}")));
                }
                let vt = r.y.max(top);
                let vb = (r.y + r.h).min(bot);
                if vb > vt {
                    hits.push((R::new(r.x, vt, r.w, vb - vt), Act::Group(Do::OpenFolder(title.clone()))));
                }
            }
        }
        *y += v.len().div_ceil(cols) as f32 * ch;
    }
    /// Win11 文件夹展开浮层：在内容区居中呈现干净通透卡片，支持图标大小/间距/圆角/背景透明度实时调节
    #[allow(clippy::too_many_arguments)]
    fn draw_folder_overlay(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>, geo: &mut AppsGeo, all: &[Item], area: R, fname: &str) -> f32 {
        let Some(gi) = self.cfg.groups.iter().position(|x| x.name == fname) else { return 0.0 };
        let grp = &self.cfg.groups[gi];
        let ids: Vec<usize> = grp.items.iter().filter_map(|t| all.iter().position(|i| i.target == *t)).collect();

        let fic = self.cfg.group_icon;
        let gap = self.cfg.group_gap;
        let ga = self.cfg.group_alpha;
        let crad = self.cfg.group_radius * 28.0;

        let cell_w = (fic + if self.cfg.apps_names { 36.0 } else { 18.0 }).max(68.0);
        let cell_h = if self.cfg.apps_names { fic + 44.0 } else { fic + 22.0 };
        let max_cw = (area.w - 36.0).clamp(300.0, 660.0);
        let max_cols = (((max_cw - 40.0) + gap) / (cell_w + gap)).floor().clamp(2.0, 6.0) as usize;
        let fcols = if ids.is_empty() { 4.min(max_cols) } else { ids.len().clamp(3.min(max_cols), max_cols) };
        let grid_w = fcols as f32 * cell_w + fcols.saturating_sub(1) as f32 * gap;
        let cw_card = (grid_w + 44.0).clamp(320.0f32.min(max_cw), max_cw);

        let rows_n = if ids.is_empty() { 0 } else { ids.len().div_ceil(fcols) };
        let content_h = if ids.is_empty() {
            108.0
        } else {
            rows_n as f32 * cell_h + rows_n.saturating_sub(1) as f32 * gap + 12.0
        };
        let head_h = 48.0;
        let ch_card = (head_h + content_h + 20.0).max(184.0).min((area.h - 20.0).max(120.0));
        let card = R::new(area.x + (area.w - cw_card) / 2.0, area.y + (area.h - ch_card) / 2.0, cw_card, ch_card);
        let fvp = R::new(card.x + 14.0, card.y + head_h + 6.0, card.w - 28.0, (card.h - head_h - 14.0).max(40.0));
        let fmax = (content_h - fvp.h).max(0.0);

        if !g.dry.get() {
            geo.cells.clear();
            geo.groups.clear();
            geo.nav.clear();
            geo.own_tab = true;
            geo.viewport = fvp;

            // 内容区中卡片四周的 4 条区域点击关闭浮层；卡片内空白不关闭；顶部搜索/分类栏保持可用
            let close_act = Act::Group(Do::CloseFolder);
            if card.y > area.y { hits.push((R::new(area.x, area.y, area.w, card.y - area.y), close_act.clone())); }
            let card_bot = card.y + card.h;
            let area_bot = area.y + area.h;
            if area_bot > card_bot { hits.push((R::new(area.x, card_bot, area.w, area_bot - card_bot), close_act.clone())); }
            if card.x > area.x { hits.push((R::new(area.x, card.y, card.x - area.x, card.h), close_act.clone())); }
            let card_right = card.x + card.w;
            let area_right = area.x + area.w;
            if area_right > card_right { hits.push((R::new(card_right, card.y, area_right - card_right, card.h), close_act)); }
            hits.push((card, Act::None));

            // 纯净无黑影卡片底板 + 细腻边缘高光（避免半透明时卡片背面发灰及外圈台阶阴影）
            if ga > 0.005 {
                let fill_c = if g.dark { rgba(0x28282E, ga * 0.94) } else { rgba(0xFFFFFF, ga * 0.94) };
                g.fill(card, crad, fill_c);
                let inner_c = if g.dark { rgba(0xFFFFFF, 0.14 * ga.max(0.25)) } else { rgba(0xFFFFFF, 0.65 * ga.max(0.25)) };
                let outer_c = if g.dark { rgba(0xFFFFFF, 0.10 * ga.max(0.25)) } else { rgba(0x000000, 0.06 * ga.max(0.25)) };
                g.stroke(card.inset(0.5), (crad - 0.5).max(0.0), inner_c, 0.8);
                g.stroke(card.inset(-0.4), crad + 0.4, outer_c, 0.7);
            }

            // 精致顶栏
            let (mx, my) = p.mouse;
            let dragging = p.apps_drag.as_ref().is_some_and(|d| d.on);
            let btn_y = card.y + 11.0;
            let close_r = R::new(card.x + card.w - 40.0, btn_y, 26.0, 26.0);
            let more_r = R::new(close_r.x - 28.0, btn_y, 26.0, 26.0);
            let mut right_edge = more_r.x - 4.0;
            let sort_r = if ids.len() > 1 {
                let sw = g.width(t!("group.sort"), 11.5, false) + 26.0;
                let sr = R::new(right_edge - sw, btn_y + 1.0, sw, 24.0);
                right_edge = sr.x - 4.0;
                Some(sr)
            } else {
                None
            };
            let add_r = R::new(right_edge - 26.0, btn_y, 26.0, 26.0);

            if renaming(p) == Some(fname) {
                let ir = R::new(card.x + 16.0, card.y + 10.0, (add_r.x - card.x - 24.0).max(120.0), 28.0);
                let ph = t!("group.rename.hint", fname);
                self.draw_inline_name(g, p, hits, geo, ir, &ph, Some(fname), (card.y, card.y + head_h), false);
            } else {
                let cnt = ids.len().to_string();
                let cnt_w = g.width(&cnt, 12.0, false);
                let max_tw = (add_r.x - card.x - 32.0 - cnt_w - 10.0).max(40.0);
                let tw = g.width(fname, 15.5, true);
                let shown_tw = tw.min(max_tw);
                let title_r = R::new(card.x + 14.0, card.y + 9.0, shown_tw + 14.0, 30.0);
                if !dragging && title_r.has(mx, my) { g.fill(title_r, 8.0, g.hover()); }
                g.text(fname, R::new(card.x + 21.0, card.y + 9.0, shown_tw + 2.0, 30.0), 15.5, true, Al::L, g.fg());
                g.text(&cnt, R::new(card.x + 21.0 + shown_tw + 8.0, card.y + 10.0, cnt_w + 2.0, 28.0), 12.0, false, Al::L, g.fg2());
                hits.push((title_r, Act::Group(Do::Rename(fname.into()))));
                if !dragging && self.sub.is_none() && title_r.has(mx, my) {
                    let tip_txt = if tw > max_tw + 0.5 { fname } else { t!("group.rename") };
                    geo.tip = Some((title_r, tip_txt.into(), format!("ftitle:{fname}")));
                }
            }

            let add_hot = !dragging && add_r.has(mx, my);
            if add_hot { g.fill(add_r, 13.0, g.hover()); }
            g.glyph(0xE710, add_r, 12.0, if add_hot { g.fg() } else { g.fg2() });
            hits.push((add_r, Act::Group(Do::AddMenu(fname.into()))));

            if let Some(sr) = sort_r {
                let hot = !dragging && sr.has(mx, my);
                if hot { g.fill(sr, 12.0, g.hover()); }
                g.glyph(0xE8CB, R::new(sr.x + 6.0, sr.y, 14.0, sr.h), 10.5, if hot { g.fg() } else { g.fg2() });
                g.text(t!("group.sort"), R::new(sr.x + 21.0, sr.y, sr.w - 25.0, sr.h), 11.5, false, Al::L, if hot { g.fg() } else { g.fg2() });
                hits.push((sr, Act::Group(Do::SortMenu(fname.into()))));
                if hot && self.sub.is_none() {
                    geo.tip = Some((sr, t!("apps.sort.tip").into(), format!("fsort:{fname}")));
                }
            }

            let more_hot = !dragging && more_r.has(mx, my);
            if more_hot { g.fill(more_r, 13.0, g.hover()); }
            g.glyph(0xE712, more_r, 12.5, if more_hot { g.fg() } else { g.fg2() });
            hits.push((more_r, Act::Group(Do::ManageMenu(fname.into()))));

            let close_hot = !dragging && close_r.has(mx, my);
            if close_hot { g.fill(close_r, 13.0, g.hover()); }
            g.glyph(0xE711, close_r, 10.5, if close_hot { g.fg() } else { g.fg2() });
            hits.push((close_r, Act::Group(Do::CloseFolder)));

            g.fill(R::new(card.x + 18.0, card.y + head_h, card.w - 36.0, 0.6), 0.0, g.line());

            // 内容区裁剪绘制
            g.clip(Some(fvp));
            if ids.is_empty() {
                g.text(t!("group.empty"), R::new(fvp.x + 8.0, fvp.y + 18.0, fvp.w - 16.0, 28.0), 12.5, false, Al::C, g.fg2());
                let br = R::new(fvp.x + (fvp.w - 136.0) / 2.0, fvp.y + 56.0, 136.0, 30.0);
                let bh = !dragging && br.has(mx, my);
                g.fill(br, 15.0, if bh { g.hover() } else { g.track() });
                g.text(&format!("＋ {}", t!("group.apps")), br, 12.0, false, Al::C, g.fg());
                hits.push((br, Act::Group(Do::Apps(fname.into()))));
            } else {
                let gx0 = fvp.x + ((fvp.w - grid_w) / 2.0).max(0.0);
                let has = !dragging && fvp.has(mx, my);
                let scroll = p.folder_scroll.clamp(0.0, fmax);
                let fy0 = fvp.y + 6.0 - scroll;
                let step_x = cell_w + gap;
                let step_y = cell_h + gap;
                let drag_item = p.apps_drag.as_ref().filter(|d| d.on).and_then(|d| match &d.kind {
                    AppsDragKind::Item { group, item, .. } => Some((group.as_str(), item.target.as_str())),
                    _ => None,
                });
                for (i, a) in ids.iter().map(|&k| &all[k]).enumerate() {
                    let r = R::new(gx0 + (i % fcols) as f32 * step_x, fy0 + (i / fcols) as f32 * step_y, cell_w, cell_h);
                    let nav_idx = geo.nav.len();
                    let yt = r.y + scroll - fvp.y;
                    geo.nav.push(NavItem { x: r.x + r.w * 0.5, y_top: yt, y_bot: yt + cell_h, act: Act::App(a.target.clone()) });
                    geo.cells.push(GroupCellGeo { group: fname.into(), idx: i, target: a.target.clone(), rect: r, rows: false, ic: fic });
                    let dim = drag_item == Some((fname, a.target.as_str()));
                    let kb = p.sel == nav_idx + 1;
                    self.app_cell(g, hits, geo, a, r, false, fic, has && r.has(mx, my), kb, dim, (fvp.y, fvp.y + fvp.h));
                }
            }
            geo.groups.push(GroupSecGeo { group_idx: gi, name: fname.into(), header: R::default(), body: fvp, count: ids.len(), fold: false, sidebar: false, grid: false });
            self.draw_apps_drop_in_view(g, p, geo);
            g.clip(None);
            scrollbar(g, p, hits, geo, Rail { x: card.x + card.w - 8.0, top: fvp.y, bot: fvp.y + fvp.h, at: p.folder_scroll.clamp(0.0, fmax), max: fmax });
        }
        fmax
    }
    /// 「新建分组」按钮（原地新建时直接展开为行内输入框）
    #[allow(clippy::too_many_arguments)]
    fn group_add(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>, geo: &mut AppsGeo, r: R, (top, bot): (f32, f32), box_w: f32, box_x: f32, compact: bool) {
        if creating(p) && self.inline_new_here(p) {
            let box_r = if compact { r } else { R::new(box_x, r.y, box_w, r.h.max(28.0)) };
            let ph = if compact { t!("group.new") } else { t!("group.name") };
            self.draw_inline_name(g, p, hits, geo, box_r, ph, None, (top, bot), compact);
            return;
        }
        if r.y < top || r.y + r.h > bot { return; }
        g.fill(r, r.h / 2.0, g.track());
        if r.has(p.mouse.0, p.mouse.1) { g.fill(r, r.h / 2.0, g.hover()); }
        g.text(&format!("＋ {}", t!("group.new")), r, 12.0, false, Al::C, g.fg());
        hits.push((r, Act::Group(Do::New(String::new()))));
    }
    /// 切换面板样式的按钮
    fn app_switch(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>, geo: &mut AppsGeo, r: R) {
        g.fill(r, g.soft(11.0).min(r.h / 2.0), g.track());
        let hot = r.has(p.mouse.0, p.mouse.1);
        if hot { g.fill(r, g.soft(11.0).min(r.h / 2.0), g.hover()); }
        g.glyph(0xF0E2, r, 14.0, g.fg());
        hits.push((r, Act::AppsViews));
        if !g.dry.get() && hot && self.sub.is_none() && p.apps_drag.as_ref().is_none_or(|d| !d.on) {
            geo.tip = Some((r, t!("apps.tip.view").into(), "btn:view".into()));
        }
    }
    /// 底部一行：用户名、设置、电源
    fn app_foot(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>, geo: &mut AppsGeo, r: R) {
        g.fill(R::new(r.x, r.y, r.w, 0.8), 0.0, g.line());
        let c = r.y + r.h / 2.0;
        g.circle(r.x + 34.0, c, 14.0, g.accent);
        g.glyph(0xE77B, R::new(r.x + 20.0, c - 14.0, 28.0, 28.0), 13.0, rgba(0xFFFFFF, 1.0));
        g.text(&std::env::var("USERNAME").unwrap_or_default(), R::new(r.x + 58.0, r.y, r.w - 240.0, r.h), 12.5, false, Al::L, g.fg());
        let ask = |t: &str, a| Act::Confirm(t.into(), Box::new(a));
        let strip_dots = |s: &str| s.trim_end_matches(['…', '.']).to_string();
        for (i, (ic, tip, a)) in [
            (0xE7E8, strip_dots(t!("menu.shutdown")), ask(t!("ask.shutdown"), Act::Shut("/s"))),
            (0xE777, strip_dots(t!("menu.restart")), ask(t!("ask.restart"), Act::Shut("/r"))),
            (0xE72E, strip_dots(t!("menu.lock")), Act::Lock),
            (0xE713, strip_dots(t!("menu.settings")), Act::Settings),
        ].into_iter().enumerate() {
            let b = R::new(r.x + r.w - 48.0 - i as f32 * 38.0, c - 16.0, 32.0, 32.0);
            let hot = b.has(p.mouse.0, p.mouse.1);
            if hot { g.fill(b, 16.0, g.hover()); }
            g.glyph(ic, b, 14.0, g.fg());
            hits.push((b, a));
            if !g.dry.get() && hot && self.sub.is_none() && p.apps_drag.as_ref().is_none_or(|d| !d.on) {
                geo.tip = Some((b, tip, format!("foot:{i}")));
            }
        }
    }

    /// 滚动裁剪区内画拖拽落点提示（插入线或目标组高亮框）
    fn draw_apps_drop_in_view(&self, g: &Gfx, p: &Popup, geo: &AppsGeo) {
        if g.dry.get() { return; }
        let Some(d) = p.apps_drag.as_ref().filter(|d| d.on) else { return };
        match compute_apps_drop(&d.kind, d.pos, geo, &self.cfg.groups) {
            AppsDrop::ItemAt { group, bar, box_hl, sidebar: false, .. } => {
                if let Some(b) = bar {
                    g.fill(b, b.w.min(b.h) / 2.0, g.accent);
                    if b.h > b.w {
                        g.circle(b.x + b.w / 2.0, b.y + 1.5, 3.5, g.accent);
                        g.circle(b.x + b.w / 2.0, b.y + b.h - 1.5, 3.5, g.accent);
                    } else {
                        g.circle(b.x + 1.5, b.y + b.h / 2.0, 3.5, g.accent);
                        g.circle(b.x + b.w - 1.5, b.y + b.h / 2.0, 3.5, g.accent);
                    }
                }
                if let Some(r) = box_hl {
                    let q = r.inset(1.0);
                    g.fill(q, 9.0, rgba(self.cfg.accent, 0.14));
                    g.stroke(q, 9.0, g.accent, 1.5);
                    let lbl = t!("group.drop.in", group);
                    let lw = g.width(&lbl, 11.5, false);
                    if q.w > lw + 36.0 {
                        let br = R::new(q.x + q.w - lw - 18.0, q.y + (q.h - 20.0) / 2.0, lw + 12.0, 20.0);
                        g.fill(br, 10.0, g.accent);
                        g.text(&lbl, R::new(br.x + 6.0, br.y, lw + 2.0, br.h), 11.5, false, Al::L, rgba(0xFFFFFF, 1.0));
                    }
                }
            }
            AppsDrop::GroupAt { line, sidebar: false, .. } => {
                g.fill(line, line.w.min(line.h) / 2.0, g.accent);
                if line.h > line.w {
                    g.circle(line.x + line.w / 2.0, line.y + 2.0, 3.5, g.accent);
                    g.circle(line.x + line.w / 2.0, line.y + line.h - 2.0, 3.5, g.accent);
                } else {
                    g.circle(line.x + 2.0, line.y + line.h / 2.0, 3.5, g.accent);
                    g.circle(line.x + line.w - 2.0, line.y + line.h / 2.0, 3.5, g.accent);
                }
            }
            _ => {}
        }
    }

    /// 裁剪区外画侧边栏落点与跟随光标的浮起卡片
    fn draw_apps_drag_float(&self, g: &Gfx, p: &Popup, geo: &AppsGeo, (w, h): (f32, f32)) {
        if g.dry.get() { return; }
        let Some(d) = p.apps_drag.as_ref().filter(|d| d.on) else { return };
        match compute_apps_drop(&d.kind, d.pos, geo, &self.cfg.groups) {
            AppsDrop::ItemAt { box_hl: Some(r), sidebar: true, .. } => {
                g.fill(r, 9.0, rgba(self.cfg.accent, 0.18));
                g.stroke(r.inset(0.5), 9.0, g.accent, 1.6);
            }
            AppsDrop::GroupAt { line, sidebar: true, .. } => {
                g.fill(line, 1.5, g.accent);
                g.circle(line.x + 2.0, line.y + line.h / 2.0, 3.0, g.accent);
            }
            _ => {}
        }
        match &d.kind {
            AppsDragKind::Item { item, rows, ic, size: (cw, ch), .. } => {
                let x = (d.pos.0 - d.grab.0).clamp(M + 4.0, (M + w - cw - 4.0).max(M + 4.0));
                let y = (d.pos.1 - d.grab.1).clamp(M + 4.0, (M + h - ch - 4.0).max(M + 4.0));
                let r = R::new(x, y, *cw, *ch);
                let card = r.inset(if *rows { 2.0 } else { 5.0 });
                let rad = if *rows { 9.0 } else { 13.0 };
                for (dd, a) in [(3.5, 0.09), (1.5, 0.14)] { g.fill(R::new(card.x - dd, card.y - dd + 1.5, card.w + 2.0 * dd, card.h + 2.0 * dd), rad + dd, rgba(0, a)); }
                g.fill(card, rad, if g.dark { rgba(0x2E2E33, 0.84) } else { rgba(0xFAFAFC, 0.88) });
                g.stroke(card, rad, g.accent, 1.3);
                let q = if *rows { R::new(r.x + 10.0, r.y + (r.h - ic) / 2.0, *ic, *ic) } else { R::new(r.x + (r.w - ic) / 2.0, r.y + 11.0, *ic, *ic) };
                self.app_icon(g, item, q, 0.96);
                if *rows { g.text(&item.name, R::new(r.x + ic + 20.0, r.y, r.w - ic - 28.0, r.h), 12.5, false, Al::L, g.fg()); }
                else if r.h > ic + 30.0 { g.text(&item.name, R::new(r.x + 6.0, r.y + ic + 16.0, r.w - 12.0, 20.0), 11.5, false, Al::C, g.fg()); }
            }
            AppsDragKind::Group { name } => {
                let tw = g.width(name, 13.0, true).min(220.0);
                let (pw, ph) = (tw + 44.0, 32.0);
                let x = (d.pos.0 - 20.0).clamp(M + 6.0, (M + w - pw - 6.0).max(M + 6.0));
                let y = (d.pos.1 - ph / 2.0).clamp(M + 6.0, (M + h - ph - 6.0).max(M + 6.0));
                let r = R::new(x, y, pw, ph);
                g.lifted(r, 10.0, 1.0);
                g.stroke(r, 10.0, g.accent, 1.2);
                g.glyph(0xE8B7, R::new(r.x + 10.0, r.y, 18.0, ph), 13.0, g.accent);
                g.text(name, R::new(r.x + 32.0, r.y, tw + 2.0, ph), 13.0, true, Al::L, g.fg());
            }
        }
    }

    /// 悬停气泡提示：长名称被截断、隐藏应用名或无文字图标按钮时显示完整内容
    fn draw_apps_tip(&self, g: &Gfx, p: &Popup, geo: &AppsGeo, (w, h): (f32, f32)) {
        if g.dry.get() || !p.tip_ready || self.sub.is_some() || p.apps_drag.as_ref().is_some_and(|d| d.on) { return; }
        let Some((anchor, text, key)) = &geo.tip else { return };
        if *key != p.tip_key || text.is_empty() { return; }
        let max_tw = (w - 40.0).clamp(100.0, 300.0);
        let lines = crate::panel::wrap(g, text, 12.0, max_tw, 2);
        let tw = lines.iter().map(|l| g.width(l, 12.0, false)).fold(0.0f32, f32::max);
        let pw = (tw + 20.0).max(36.0);
        let ph = if lines.len() <= 1 { 26.0 } else { 10.0 + lines.len() as f32 * 17.0 };
        let x = (anchor.x + anchor.w / 2.0 - pw / 2.0).clamp(M + 8.0, (M + w - 8.0 - pw).max(M + 8.0));
        let below = anchor.y + anchor.h + 3.0;
        let y = if anchor.y < M + 64.0 || below + ph <= M + h - 8.0 {
            below.min((M + h - 8.0 - ph).max(M + 6.0))
        } else {
            (anchor.y - ph - 4.0).max(M + 6.0)
        };
        let b = R::new(x, y, pw, ph);
        let rad = g.soft(8.0).min(12.0);
        for (d, a) in [(2.5, 0.08), (1.0, 0.12)] { g.fill(R::new(b.x - d, b.y - d + 1.0, b.w + 2.0 * d, b.h + 2.0 * d), rad + d, rgba(0, a)); }
        g.fill(b, rad, if g.dark { rgba(0x2B2B2E, 0.97) } else { rgba(0xFCFCFE, 0.98) });
        g.stroke(b.inset(0.5), rad, if g.dark { rgba(0xFFFFFF, 0.20) } else { rgba(0, 0.12) }, 0.8);
        if lines.len() <= 1 {
            g.text(&lines[0], R::new(b.x + 10.0, b.y, tw + 2.0, b.h), 12.0, false, Al::L, g.fg());
        } else {
            for (i, line) in lines.iter().enumerate() {
                g.text(line, R::new(b.x + 10.0, b.y + 5.0 + i as f32 * 17.0, tw + 2.0, 17.0), 12.0, false, Al::L, g.fg());
            }
        }
    }

    pub fn apps(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>) -> (f32, f32, f32) {
        // 这一遍没画到的格子（翻页、滚走了）自动放下
        if !g.dry.get() { self.lift.borrow_mut().iter_mut().for_each(|l| l.hot = false); }
        let mut geo = AppsGeo::default();
        let res = if let Some(n) = picking(p) {
            self.apps_pick(g, p, hits, &mut geo, n)
        } else {
            match self.view() {
                2 => self.apps_launchpad(g, p, hits, &mut geo),
                3 => self.apps_start(g, p, hits, &mut geo),
                4 => self.apps_split(g, p, hits, &mut geo),
                6 => self.apps_spot(g, p, hits, &mut geo),
                _ => self.apps_plain(g, p, hits, &mut geo),
            }
        };
        if !g.dry.get() {
            self.draw_apps_drag_float(g, p, &geo, (res.0, res.1));
            self.draw_apps_tip(g, p, &geo, (res.0, res.1));
            *self.apps_geo.borrow_mut() = geo;
        }
        res
    }
    fn app_room(&self) -> (f32, f32) {
        let (sw, sh) = ((self.screen.right - self.screen.left) as f32 / self.scale, (self.screen.bottom - self.screen.top) as f32 / self.scale);
        let (mut rw, mut rh) = (sw - 24.0, (sh - self.cfg.bar_top() - self.floor(false) - 48.0).max(300.0));
        if self.cfg.apps_pos > 0 && self.view() != 2 {
            let (l, t, r, b) = self.apps_bounds();
            rw = rw.min((r - l).max(200.0));
            rh = rh.min((b - t).max(300.0));
        }
        (rw, rh)
    }

    /// 按回车时勾选的那一个：搜索结果里的第一个
    pub fn pick_first(&self, q: &str) -> Option<String> {
        let all = self.apps_all();
        choices(&all, q, &self.cfg, &self.used).first().map(|k| all[*k].target.clone())
    }
    /// 给分组勾选应用：点一下放进去，再点一下移出来，各种面板样式共用
    fn apps_pick(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>, geo: &mut AppsGeo, name: &str) -> (f32, f32, f32) {
        let (mx, my) = p.mouse;
        let room = self.app_room();
        let full = self.view() == 2;
        let (w, h) = if full { ((self.screen.right - self.screen.left) as f32 / self.scale - 2.0 * M, (self.screen.bottom - self.screen.top) as f32 / self.scale - 2.0 * M) } else { (match self.view() { 3 => 640.0, 5 => 340.0, 6 => 620.0, _ => 760.0f32 }.min(room.0), 560.0f32.min(room.1)) };
        let pad = if full { (w * 0.12).max(24.0) } else { 20.0 };
        let (x0, iw, y0) = (M + pad, w - 2.0 * pad, M + if full { (h * 0.06).max(self.cfg.bar_top()) } else { 16.0 });
        self.app_search(g, p, hits, geo, R::new(x0, y0, iw - 84.0, 34.0), false);
        let b = R::new(x0 + iw - 74.0, y0 + 1.0, 74.0, 32.0);
        g.fill(b, 16.0, g.accent);
        if b.has(mx, my) { g.fill(b, 16.0, g.hover()); }
        g.text(t!("tray.done"), b, 12.5, true, Al::C, rgba(0xFFFFFF, 1.0));
        hits.push((b, Act::Group(Do::Done)));
        let own = self.cfg.groups.iter().find(|x| x.name == name).map(|x| &x.items[..]).unwrap_or(&[]);
        let heading = if own.is_empty() { t!("group.choose", name) } else { t!("group.choose.count", name, own.len()) };
        g.text(&heading, R::new(x0 + 6.0, y0 + 40.0, iw - 12.0, 28.0), 13.0, true, Al::L, g.fg());
        let (top, bot) = (y0 + 72.0, M + h - 8.0 - if full { self.floor(false) } else { 0.0 });
        geo.viewport = R::new(M, top, w, (bot - top).max(0.0));
        let all = self.apps_all();
        let ids = choices(&all, &p.query, &self.cfg, &self.used);
        if ids.is_empty() { g.text(if all.is_empty() { t!("apps.loading") } else { t!("apps.none") }, R::new(x0, top, iw, 80.0), 13.0, false, Al::C, g.fg2()); }
        let cols = (iw / 104.0).floor().max(1.0) as usize;
        let (cw, ch) = (iw / cols as f32, 94.0);
        g.clip(Some(R::new(M, top, w, bot - top)));
        for (i, k) in ids.iter().enumerate() {
            let r = R::new(x0 + (i % cols) as f32 * cw, top - p.scroll + (i / cols) as f32 * ch, cw, ch);
            let (a, n) = (&all[*k], hits.len());
            let on = own.contains(&a.target);
            let act = Act::Group(if on { Do::Take(name.into(), a.target.clone()) } else { Do::Put(name.into(), a.target.clone()) });
            if !g.dry.get() { geo.nav.push(NavItem { x: r.x + r.w * 0.5, y_top: (i / cols) as f32 * ch, y_bot: (i / cols + 1) as f32 * ch, act: act.clone() }); }
            let kb = p.sel == i + 1 || (p.sel == 0 && i == 0 && !p.query.is_empty());
            self.app_cell(g, hits, geo, a, r, false, 46.0, my >= top && my < bot && r.has(mx, my), kb, false, (top, bot));
            // 看不见的格子没有登记
            let Some(hit) = hits.get_mut(n) else { continue };
            hit.1 = act;
            if on {
                let (cx, cy) = (r.x + cw / 2.0 + 21.0, r.y + 15.0);
                g.circle(cx, cy, 10.0, rgba(0xFFFFFF, 1.0));
                g.circle(cx, cy, 8.5, g.accent);
                g.glyph(0xE73E, R::new(cx - 8.0, cy - 8.0, 16.0, 16.0), 9.0, rgba(0xFFFFFF, 1.0));
            }
        }
        g.clip(None);
        let max = (ids.len().div_ceil(cols) as f32 * ch - (bot - top)).max(0.0);
        scrollbar(g, p, hits, geo, Rail { x: M + w - 9.0, top, bot, at: p.scroll, max });
        (w, h, max)
    }

    /// 聚焦搜索：只有一个搜索框，输入后向下展开结果；没输入时给出最近使用
    fn apps_spot(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>, geo: &mut AppsGeo) -> (f32, f32, f32) {
        let w = 620.0f32.min(self.app_room().0);
        self.app_search(g, p, hits, geo, R::new(M + 8.0, M, w - 62.0, 58.0), true);
        self.app_switch(g, p, hits, geo, R::new(M + w - 46.0, M + 13.0, 32.0, 32.0));
        let all = self.apps_all();
        let v = sections(&all, query(p), 0, &self.cfg, &self.used, now());
        let ids: Vec<usize> = v.first().map(|s| s.1.iter().copied().take(if query(p).is_empty() { 4 } else { 8 }).collect()).unwrap_or_default();
        if ids.is_empty() && query(p).is_empty() { return (w, 58.0, 0.0); }
        g.fill(R::new(M, M + 58.0, w, 0.8), 0.0, g.line());
        let mut y = M + 66.0;
        if ids.is_empty() && !self.seek_quiet() { g.text(t!("apps.none"), R::new(M, y, w, 40.0), 13.0, false, Al::C, g.fg2()); y += 40.0; }
        for (i, k) in ids.iter().enumerate() {
            let r = R::new(M + 8.0, y, w - 16.0, 46.0);
            let a = &all[*k];
            if !g.dry.get() { geo.nav.push(NavItem { x: r.x + r.w * 0.5, y_top: i as f32 * 46.0, y_bot: (i + 1) as f32 * 46.0, act: Act::App(a.target.clone()) }); }
            let kb = p.sel == i + 1 || (p.sel == 0 && i == 0 && !query(p).is_empty());
            self.app_cell(g, hits, geo, a, r, true, 32.0, r.has(p.mouse.0, p.mouse.1), kb, false, (0.0, 9999.0));
            g.text(tr(KINDS[self.cfg.kind_of(&a.target).unwrap_or(a.kind).min(8) as usize]), R::new(r.x, y, r.w - 16.0, 46.0), 11.5, false, Al::R, g.fg2());
            y += 46.0;
        }
        self.seek_rows(g, p, hits, geo, (M + 8.0, w - 16.0), &mut y, (M + 66.0, 9999.0));
        geo.viewport = R::new(M, M + 58.0, w, (y - M - 58.0).max(0.0));
        (w, y + 8.0 - M, 0.0)
    }

    /// 开始菜单：已固定 + 推荐，或全部应用
    fn apps_start(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>, geo: &mut AppsGeo) -> (f32, f32, f32) {
        let (mw, mh) = self.app_room();
        let (w, h) = (640.0f32.min(mw), 690.0f32.min(mh));
        let (mx, my) = p.mouse;
        let dragging = p.apps_drag.as_ref().is_some_and(|d| d.on);
        let (x0, iw) = (M + 28.0, w - 56.0);
        self.app_search(g, p, hits, geo, R::new(x0, M + 22.0, iw - 42.0, 34.0), false);
        self.app_switch(g, p, hits, geo, R::new(x0 + iw - 34.0, M + 22.0, 34.0, 34.0));
        let foot = R::new(M, M + h - 56.0, w, 56.0);
        self.app_foot(g, p, hits, geo, foot);
        let (top, bot) = (M + 68.0, foot.y - 4.0);
        geo.viewport = R::new(M, top, w, (bot - top).max(0.0));
        let all = self.apps_all();
        if self.apps_folder_active(p) {
            if let Some(fname) = p.folder.as_deref() {
                let fmax = self.draw_folder_overlay(g, p, hits, geo, &all, R::new(M, top, w, (bot - top).max(0.0)), fname);
                return (w, h, fmax);
            }
        }
        let has = !dragging && my >= top && my < bot;
        let mut y = top - p.scroll;
        let drag_item = p.apps_drag.as_ref().filter(|d| d.on).and_then(|d| match &d.kind {
            AppsDragKind::Item { group, item, .. } => Some((group.as_str(), item.target.as_str())),
            _ => None,
        });
        g.clip(Some(R::new(M, top, w, bot - top)));
        let list = |ids: &[usize], y: &mut f32, cols: usize, rows: bool, ch: f32, first: bool, grp: Option<&str>, hits: &mut Vec<(R, Act)>, geo: &mut AppsGeo| {
            let cw = iw / cols as f32;
            let ic = if rows { 30.0 } else { 40.0 };
            for (i, k) in ids.iter().enumerate() {
                let r = R::new(x0 + (i % cols) as f32 * cw, *y + (i / cols) as f32 * ch, cw, ch);
                let a = &all[*k];
                let nav_idx = geo.nav.len();
                if !g.dry.get() {
                    let yt = r.y + p.scroll - top;
                    geo.nav.push(NavItem { x: r.x + r.w * 0.5, y_top: yt, y_bot: yt + ch, act: Act::App(a.target.clone()) });
                    if let Some(gn) = grp {
                        geo.cells.push(GroupCellGeo { group: gn.into(), idx: i, target: a.target.clone(), rect: r, rows, ic });
                    }
                }
                let dim = grp.is_some_and(|gn| drag_item == Some((gn, a.target.as_str())));
                let kb = p.sel == nav_idx + 1 || (p.sel == 0 && first && i == 0);
                self.app_cell(g, hits, geo, a, r, rows, ic, has && r.has(mx, my), kb, dim, (top, bot));
            }
            *y += ids.len().div_ceil(cols) as f32 * ch;
        };
        let title = |y: &mut f32, t: &str, link: Option<(&str, usize)>, hits: &mut Vec<(R, Act)>| {
            g.text(t, R::new(x0 + 6.0, *y, 300.0, 34.0), 13.5, true, Al::L, g.fg());
            if let Some((l, i)) = link {
                let b = R::new(x0 + iw - 92.0, *y + 4.0, 88.0, 26.0);
                g.fill(b, 13.0, g.track());
                if b.has(mx, my) { g.fill(b, 13.0, g.hover()); }
                g.text(l, b, 12.0, false, Al::C, g.fg());
                if b.y > top - 20.0 { hits.push((b, Act::Tab(i))); }
            }
            *y += 38.0;
        };
        if !query(p).is_empty() {
            let v = sections(&all, query(p), 1, &self.cfg, &self.used, now());
            if !v.is_empty() || !self.seek_quiet() { title(&mut y, if v.is_empty() { t!("apps.none") } else { t!("apps.results") }, None, hits); }
            for s in &v { list(&s.1, &mut y, 2, true, 46.0, true, None, hits, geo); }
            self.seek_rows(g, p, hits, geo, (x0, iw), &mut y, (top, bot));
        } else if p.tab == 1 {
            title(&mut y, t!("apps.all"), Some((t!("apps.back"), 0)), hits);
            for (t, ids) in sections(&all, "", 2, &self.cfg, &self.used, now()) {
                g.text(&t, R::new(x0 + 12.0, y, 100.0, 26.0), 12.5, true, Al::L, g.fg2());
                y += 26.0;
                list(&ids, &mut y, 2, true, 42.0, false, None, hits, geo);
            }
        } else {
            geo.own_tab = !self.cfg.groups.is_empty();
            title(&mut y, t!("apps.pinned"), Some((t!("apps.all.go"), 1)), hits);
            if self.start_menu() {
                let (ids, note): (Vec<usize>, &str) = match crate::startpins::list() {
                    Ok(v) if v.is_empty() => (vec![], t!("apps.start.none")),
                    Ok(v) => (v.iter().filter_map(|p| all.iter().position(|a| a.target == p.1)).collect(), ""),
                    Err(bad) => (vec![], if bad { t!("apps.start.bad") } else { t!("apps.loading") }),
                };
                if !note.is_empty() { g.text(note, R::new(x0, y, iw, 40.0), 12.5, false, Al::C, g.fg2()); y += 44.0; }
                list(&ids, &mut y, 6, false, 88.0, false, None, hits, geo);
            } else {
                // Dock 上固定的应用，直接用 Dock 已加载的图标
                let pins: Vec<_> = crate::dock::flat(&self.dock.items).filter(|i| i.k == crate::dock::K::App && i.pinned).collect();
                let cw = iw / 6.0;
                for (i, it) in pins.iter().enumerate() {
                    let r = R::new(x0 + (i % 6) as f32 * cw, y + (i / 6) as f32 * 88.0, cw, 88.0);
                    let act = if it.args.is_empty() { Act::App(it.target.clone()) } else { Act::Launch(it.target.clone(), it.args.clone()) };
                    let nav_idx = geo.nav.len();
                    if !g.dry.get() {
                        let yt = r.y + p.scroll - top;
                        geo.nav.push(NavItem { x: r.x + r.w * 0.5, y_top: yt, y_bot: yt + 88.0, act: act.clone() });
                    }
                    if g.dry.get() || r.y + r.h < top || r.y > bot { continue; }
                    let hov = has && r.has(mx, my);
                    let kb = p.sel == nav_idx + 1;
                    let q = self.app_lift(g, &it.target, r, R::new(r.x + (cw - 40.0) / 2.0, r.y + 11.0, 40.0, 40.0), 14.0, hov || kb);
                    if kb { g.stroke(r.inset(3.0), 14.0, g.accent, 1.5); }
                    match self.icons.get(&it.icon_key(), if it.icon.is_empty() { &it.target } else { &it.icon }, 0, 96) { Some(b) => g.image(&b, q, 1.0), None => g.fill(q.inset(2.0), 9.0, g.card()) }
                    let tw = cw - 8.0;
                    g.text(&it.name, R::new(r.x + 4.0, r.y + 56.0, tw, 20.0), 11.5, false, Al::C, g.fg());
                    if hov && g.width(&it.name, 11.5, false) > tw + 0.5 && self.sub.is_none() {
                        geo.tip = Some((r, it.name.clone(), format!("pin:{}:{}", it.key, i)));
                    }
                    let t = r.y.max(top);
                    let vis = R::new(r.x, t, r.w, (r.y + r.h).min(bot) - t);
                    hits.push((vis, act));
                }
                y += pins.len().div_ceil(6) as f32 * 88.0;
                if pins.is_empty() { g.text(t!("apps.pin.hint"), R::new(x0, y, iw, 40.0), 12.5, false, Al::C, g.fg2()); y += 44.0; }
            }
            y += 8.0;
            let gs = sections(&all, "", 4, &self.cfg, &self.used, now());
            if !gs.is_empty() {
                self.group_bar_header(g, p, hits, geo, gs.len(), R::new(x0, y, iw, 30.0), (top, bot));
                y += 32.0;
            }
            if self.cfg.apps_group_view == 0 && !gs.is_empty() {
                self.draw_folder_grid(g, p, hits, geo, &all, &gs, x0, iw, &mut y, (top, bot), dragging, true);
                y += 6.0;
            } else {
                for (gi, (t, ids)) in gs.into_iter().enumerate() {
                    let fold = self.cfg.groups.get(gi).is_some_and(|g| g.fold);
                    let hr = R::new(x0, y, iw, 30.0);
                    self.group_header(g, p, hits, geo, &t, ids.len(), fold, hr, (top, bot), dragging);
                    y += 30.0;
                    let by = y;
                    if !fold {
                        if ids.is_empty() { g.text(t!("group.empty"), R::new(x0 + 6.0, y, iw - 12.0, 30.0), 12.0, false, Al::L, g.fg2()); y += 34.0; }
                        else { list(&ids, &mut y, 6, false, 88.0, false, Some(&t), hits, geo); }
                    }
                    if !g.dry.get() {
                        geo.groups.push(GroupSecGeo { group_idx: gi, name: t, header: hr, body: R::new(x0, by, iw, (y - by).max(0.0)), count: ids.len(), fold, sidebar: false, grid: false });
                    }
                    y += 6.0;
                }
            }
            let v = sections(&all, "", 0, &self.cfg, &self.used, now());
            for (s, n) in v.iter().zip([6, 8]) {
                title(&mut y, &s.0, None, hits);
                list(&s.1[..s.1.len().min(n)], &mut y, 2, true, 46.0, false, None, hits, geo);
                y += 6.0;
            }
            let bw = iw.min(300.0);
            self.group_add(g, p, hits, geo, R::new(x0 + (iw - 120.0) / 2.0, y + 4.0, 120.0, 28.0), (top, bot), bw, x0 + (iw - bw) / 2.0, false);
            y += 40.0;
        }
        self.draw_apps_drop_in_view(g, p, geo);
        g.clip(None);
        let max = (y + p.scroll - bot).max(0.0);
        scrollbar(g, p, hits, geo, Rail { x: M + w - 9.0, top, bot, at: p.scroll, max });
        (w, h, max)
    }

    /// 分栏：左侧分类，右侧应用
    fn apps_split(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>, geo: &mut AppsGeo) -> (f32, f32, f32) {
        let (mw, mh) = self.app_room();
        let (w, h, side) = (760.0f32.min(mw), 560.0f32.min(mh), 172.0);
        let (mx, my) = p.mouse;
        let dragging = p.apps_drag.as_ref().is_some_and(|d| d.on);
        let all = self.apps_all();
        // 分类：常用、全部、自己的分组、各类型
        let mut cats: Vec<(String, u32, u32, Vec<usize>)> = vec![];
        let freq = sections(&all, "", 0, &self.cfg, &self.used, now());
        if let Some(s) = freq.last() { cats.push((t!("apps.tab.often").into(), 0xE735, 0xFF9F0A, s.1.clone())); }
        let all_idx = cats.len();
        let all_secs = sections(&all, "", 1, &self.cfg, &self.used, now());
        let all_cat = (!all_secs.is_empty()).then_some(all_idx);
        cats.extend(all_secs.into_iter().map(|s| (t!("apps.tab.all").to_string(), 0xE71D, 0x8E8E93, s.1)));
        let own = cats.len();
        cats.extend(sections(&all, "", 4, &self.cfg, &self.used, now()).into_iter().map(|s| (s.0, 0xE8B7, 0x0A84FF, s.1)));
        let own = own..cats.len();
        for (t, ids) in sections(&all, "", 3, &self.cfg, &self.used, now()) { let k = KINDS.iter().position(|x| tr(x) == t).unwrap_or(8); cats.push((t, SIGN[k], TINT[k], ids)); }
        let sel = p.tab.min(cats.len().saturating_sub(1));
        let foot = R::new(M, M + h - 52.0, w, 52.0);
        // 分类多了就排得紧一些，最后留一行放「新建分组」
        let lh = ((foot.y - M - 18.0) / (cats.len() + 1) as f32).clamp(26.0, 36.0);
        let last = foot.y - lh;
        let add_r = if creating(p) {
            R::new(M + 10.0, (M + 14.0 + cats.len() as f32 * lh).min(last), side - 14.0, (lh - 2.0).max(26.0))
        } else {
            R::new(M + 14.0, (M + 16.0 + cats.len() as f32 * lh).min(last), side - 22.0, lh - 4.0)
        };
        self.group_add(g, p, hits, geo, add_r, (M, foot.y), add_r.w, add_r.x, true);
        for (i, c) in cats.iter().enumerate() {
            let r = R::new(M + 10.0, M + 14.0 + i as f32 * lh, side - 14.0, lh - 2.0);
            if r.y + r.h > last { break; }
            let is_own = own.contains(&i);
            if is_own && renaming(p) == Some(c.0.as_str()) {
                let edit_r = R::new(r.x, r.y, r.w, r.h.max(26.0));
                self.draw_inline_name(g, p, hits, geo, edit_r, t!("group.rename"), Some(&c.0), (M, foot.y), true);
                if !g.dry.get() {
                    geo.groups.push(GroupSecGeo { group_idx: i - own.start, name: c.0.clone(), header: r, body: r, count: c.3.len(), fold: false, sidebar: true, grid: false });
                }
                continue;
            }
            let on = i == sel && query(p).is_empty();
            let row_hot = !dragging && r.has(mx, my);
            let show_btns = is_own && (row_hot || (on && !dragging));
            if on { g.fill(r, 9.0, g.accent); } else if row_hot { g.fill(r, 9.0, g.hover()); }
            let q = R::new(r.x + 8.0, r.y + (r.h - 22.0) / 2.0, 22.0, 22.0);
            g.fill(q, 6.0, rgba(c.2, 1.0));
            g.glyph(c.1, q, 12.0, rgba(0xFFFFFF, 1.0));
            let ink = if on { rgba(0xFFFFFF, 1.0) } else { g.fg() };
            let tw = r.w - if show_btns { 94.0 } else { 66.0 };
            g.text(&c.0, R::new(r.x + 38.0, r.y, tw.max(20.0), r.h), 12.5, on, Al::L, ink);
            hits.push((r, Act::Tab(i)));
            if is_own {
                if !g.dry.get() {
                    geo.groups.push(GroupSecGeo { group_idx: i - own.start, name: c.0.clone(), header: r, body: r, count: c.3.len(), fold: false, sidebar: true, grid: false });
                }
                if show_btns {
                    let add_b = R::new(r.x + r.w - 52.0, r.y + (r.h - 24.0) / 2.0, 24.0, 24.0);
                    let more_b = R::new(r.x + r.w - 27.0, r.y + (r.h - 24.0) / 2.0, 24.0, 24.0);
                    let add_hot = add_b.has(mx, my);
                    let more_hot = more_b.has(mx, my);
                    if add_hot { g.fill(add_b, 12.0, g.hover()); }
                    g.glyph(0xE710, add_b, 11.0, ink);
                    hits.push((add_b, Act::Group(Do::AddMenu(c.0.clone()))));
                    if more_hot { g.fill(more_b, 12.0, g.hover()); }
                    g.glyph(0xE712, more_b, 13.0, ink);
                    hits.push((more_b, Act::Group(Do::ManageMenu(c.0.clone()))));
                    if !g.dry.get() && self.sub.is_none() {
                        if row_hot && !add_hot && !more_hot && g.width(&c.0, 12.5, on) > tw + 0.5 { geo.tip = Some((r, c.0.clone(), format!("side:{i}"))); }
                    }
                } else {
                    g.text(&c.3.len().to_string(), R::new(r.x, r.y, r.w - 10.0, r.h), 11.0, false, Al::R, if on { ink } else { g.fg2() });
                }
            } else {
                g.text(&c.3.len().to_string(), R::new(r.x, r.y, r.w - 10.0, r.h), 11.0, false, Al::R, if on { ink } else { g.fg2() });
                if !g.dry.get() && row_hot && g.width(&c.0, 12.5, on) > tw + 0.5 && self.sub.is_none() {
                    geo.tip = Some((r, c.0.clone(), format!("side:{i}")));
                }
            }
        }
        g.fill(R::new(M + side + 2.0, M + 14.0, 0.8, h - 80.0), 0.0, g.line());
        let (x0, iw) = (M + side + 14.0, w - side - 30.0);
        self.app_search(g, p, hits, geo, R::new(x0, M + 14.0, iw - 42.0, 34.0), false);
        self.app_switch(g, p, hits, geo, R::new(x0 + iw - 34.0, M + 14.0, 34.0, 34.0));
        self.app_foot(g, p, hits, geo, foot);
        let (top, bot) = (M + 58.0, foot.y - 4.0);
        let own_active = own.contains(&sel) && query(p).is_empty();
        geo.own_tab = own_active;
        geo.viewport = R::new(M + side + 4.0, top, w - side - 4.0, (bot - top).max(0.0));
        let found: Vec<usize> = if query(p).is_empty() { vec![] } else { sections(&all, query(p), 1, &self.cfg, &self.used, now()).into_iter().flat_map(|s| s.1).collect() };
        let ids = if query(p).is_empty() { cats.get(sel).map(|c| &c.3[..]).unwrap_or(&[]) } else { &found };
        if ids.is_empty() && !self.seek_quiet() { g.text(if own_active { t!("group.empty") } else if all.is_empty() { t!("apps.loading") } else { t!("apps.none") }, R::new(x0, top, iw, 80.0), 13.0, false, Al::C, g.fg2()); }
        let cols = (iw / 104.0).floor().max(1.0) as usize;
        let (cw, ch) = (iw / cols as f32, 94.0);
        let active_name = own_active.then(|| cats[sel].0.clone());
        let drag_item = p.apps_drag.as_ref().filter(|d| d.on).and_then(|d| match &d.kind {
            AppsDragKind::Item { group, item, .. } => Some((group.as_str(), item.target.as_str())),
            _ => None,
        });
        let is_all_cat = query(p).is_empty() && all_cat == Some(sel);
        g.clip(Some(R::new(M + side + 4.0, top, w - side - 4.0, bot - top)));
        if let Some(gn) = &active_name {
            if !g.dry.get() {
                geo.groups.push(GroupSecGeo { group_idx: sel - own.start, name: gn.clone(), header: R::default(), body: R::new(x0, top, iw, (bot - top).max(0.0)), count: ids.len(), fold: false, sidebar: false, grid: false });
            }
        }
        let mut y = top - p.scroll;
        if is_all_cat && !ids.is_empty() {
            self.all_header(g, p, hits, geo, ids.len(), R::new(x0, y, iw, 30.0), (top, bot));
            y += 34.0;
        }
        for (i, k) in ids.iter().enumerate() {
            let r = R::new(x0 + (i % cols) as f32 * cw, y + (i / cols) as f32 * ch, cw, ch);
            let a = &all[*k];
            if !g.dry.get() {
                let yt = r.y + p.scroll - top;
                geo.nav.push(NavItem { x: r.x + r.w * 0.5, y_top: yt, y_bot: yt + ch, act: Act::App(a.target.clone()) });
                if let Some(gn) = &active_name {
                    geo.cells.push(GroupCellGeo { group: gn.clone(), idx: i, target: a.target.clone(), rect: r, rows: false, ic: 46.0 });
                }
            }
            let dim = active_name.as_deref().is_some_and(|gn| drag_item == Some((gn, a.target.as_str())));
            let kb = p.sel == i + 1 || (p.sel == 0 && i == 0 && !query(p).is_empty());
            self.app_cell(g, hits, geo, a, r, false, 46.0, !dragging && my >= top && my < bot && r.has(mx, my), kb, dim, (top, bot));
        }
        y += ids.len().div_ceil(cols) as f32 * ch;
        self.seek_rows(g, p, hits, geo, (x0, iw), &mut y, (top, bot));
        self.draw_apps_drop_in_view(g, p, geo);
        g.clip(None);
        let max = (y + p.scroll - bot).max(0.0);
        scrollbar(g, p, hits, geo, Rail { x: M + w - 9.0, top, bot, at: p.scroll, max });
        (w, h, max)
    }

    /// macOS 15 启动台（Launchpad）：全屏模糊深色磨砂 + 顶部居中极简搜索框 + 7列大图标分页 + 底部圆点指示器
    fn apps_launchpad(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>, geo: &mut AppsGeo) -> (f32, f32, f32) {
        let (mx, my) = p.mouse;
        let c = self.cfg.o;
        let (sw, sh) = ((self.screen.right - self.screen.left) as f32 / self.scale, (self.screen.bottom - self.screen.top) as f32 / self.scale);
        // 点空白处关闭启动台
        hits.push((R::new(0.0, 0.0, sw, sh), Act::Keys(vec![])));

        // 顶部居中极简透明磨砂搜索框
        let sb_w = 264.0f32.min(sw * 0.45);
        let sb_h = 30.0;
        let s = R::new((sw - sb_w) / 2.0, (sh * 0.052).max(c.bar_top() + 18.0), sb_w, sb_h);
        g.fill(s, 7.0, rgba(0xFFFFFF, 0.14));
        g.stroke(s.inset(0.5), 7.0, rgba(0xFFFFFF, if p.query.is_empty() { 0.28 } else { 0.48 }), 1.0);
        hits.push((s, Act::AppsFocus));
        let f = 13.0;
        if p.query.is_empty() {
            let ph = "搜索";
            let pw = g.width(ph, f, false);
            let total = 18.0 + pw;
            let sx = s.x + (s.w - total) / 2.0;
            g.glyph(0xE721, R::new(sx, s.y, 16.0, s.h), 12.0, rgba(0xFFFFFF, 0.72));
            g.text(ph, R::new(sx + 18.0, s.y, pw + 2.0, s.h), f, false, Al::L, rgba(0xFFFFFF, 0.72));
            self.caret.set((sx + 18.0, s.y + 7.0));
        } else {
            g.glyph(0xE721, R::new(s.x + 8.0, s.y, 18.0, s.h), 12.0, rgba(0xFFFFFF, 0.78));
            let lead = 30.0;
            let mut q = &p.query[..];
            while g.width(q, f, false) > s.w - lead - 30.0 {
                let mut ch = q.chars();
                ch.next();
                q = ch.as_str();
            }
            let qw = g.width(q, f, false);
            g.text(q, R::new(s.x + lead, s.y, s.w - lead - 28.0, s.h), f, false, Al::L, rgba(0xFFFFFF, 0.96));
            let cx = s.x + lead + qw + 1.0;
            g.fill(R::new(cx, s.y + 7.0, 1.4, s.h - 14.0), 0.0, rgba(0xFFFFFF, 0.90));
            self.caret.set((cx, s.y + 7.0));
            let clr = R::new(s.x + s.w - 25.0, s.y + (s.h - 18.0) / 2.0, 18.0, 18.0);
            g.circle(clr.x + 9.0, clr.y + 9.0, 7.5, rgba(0xFFFFFF, if clr.has(mx, my) { 0.36 } else { 0.22 }));
            g.glyph(0xE711, clr, 8.0, rgba(0xFFFFFF, 0.95));
            hits.push((clr, Act::AppsClear));
        }

        // 右上角低调切换样式按钮
        let sw_btn = R::new(sw - (sw * 0.055).max(24.0) - 28.0, s.y + 1.0, 28.0, 28.0);
        g.fill(sw_btn, 7.0, rgba(0xFFFFFF, if sw_btn.has(mx, my) { 0.22 } else { 0.08 }));
        g.glyph(0xF0E2, sw_btn, 13.0, rgba(0xFFFFFF, if sw_btn.has(mx, my) { 0.95 } else { 0.65 }));
        hits.push((sw_btn, Act::AppsViews));

        // 扁平应用列表（全部应用 / 搜索过滤）
        let all = APPS.lock().unwrap();
        let secs = sections(&all, &p.query, 1, &self.cfg, &self.used, now());
        let ids: Vec<usize> = secs.into_iter().flat_map(|(_, v)| v).collect();

        let pad_x = (sw * 0.115).max(68.0);
        let gw = (sw - 2.0 * pad_x).max(320.0);
        let top = s.y + s.h + (sh * 0.042).max(26.0);
        let bot = sh - self.floor(false) - 56.0;
        let vh = (bot - top).max(200.0);

        if ids.is_empty() {
            if !p.query.is_empty() && self.seek_quiet() {
                let bw = 580.0f32.min(gw);
                let bx = (sw - bw) / 2.0;
                let mut sy = top + 12.0;
                let est = self.plugins.seek.height();
                if est > 0.0 {
                    let panel_r = R::new(bx, top, bw, (est + 20.0).min(vh));
                    g.fill(panel_r, 16.0, rgba(0xFFFFFF, 0.12));
                    g.stroke(panel_r.inset(0.5), 15.5, rgba(0xFFFFFF, 0.24), 1.0);
                    self.seek_rows(g, p, hits, geo, (bx + 10.0, bw - 20.0), &mut sy, (top + 6.0, bot));
                } else {
                    g.text("正在检索…", R::new(0.0, top, sw, 48.0), 13.5, false, Al::C, rgba(0xFFFFFF, 0.72));
                }
                geo.viewport = R::new(bx, top, bw, vh);
                return (sw - 2.0 * M, sh - 2.0 * M, 0.0);
            }
            let msg = if all.is_empty() { "正在载入…" } else if !p.query.is_empty() { "没有找到应用" } else { "没有应用" };
            g.text(msg, R::new(0.0, top, sw, vh * 0.6), 14.0, false, Al::C, rgba(0xFFFFFF, 0.72));
            return (sw - 2.0 * M, sh - 2.0 * M, 0.0);
        }

        let cols: usize = if gw >= 960.0 { 7 } else if gw >= 680.0 { 6 } else { 5 };
        let ic = c.apps_icon.clamp(68.0, 88.0).max(74.0);
        let max_rows = (vh / (ic + 56.0)).floor().clamp(3.0, 5.0) as usize;
        let per_page = (cols * max_rows).max(1);
        let pages = ids.len().div_ceil(per_page).max(1);
        let page = if !p.query.is_empty() { 0 } else { p.tab.min(pages - 1) };
        let start = (page * per_page).min(ids.len());
        let end = (start + per_page).min(ids.len());
        let slice = &ids[start..end];

        let cw = gw / cols as f32;
        let ch = (vh / max_rows as f32).min(ic + 78.0);

        for (i, &idx) in slice.iter().enumerate() {
            let a = &all[idx];
            let r = R::new(pad_x + (i % cols) as f32 * cw, top + (i / cols) as f32 * ch, cw, ch);
            let hot = my >= top && my < bot && r.has(mx, my);
            let first_hit = i == 0 && !p.query.is_empty();
            let q = R::new(r.x + (r.w - ic) / 2.0, r.y + 8.0, ic, ic);

            // macOS 启动台无丑陋灰框，仅在搜索首项给柔和半透明高光，悬停时图标轻盈微放大
            if first_hit {
                g.fill(r.inset(6.0), 16.0, rgba(0xFFFFFF, 0.14));
            }
            let iq = if g.dry.get() {
                q
            } else {
                let at = (r.x as i32, r.y as i32);
                let mut v = self.lift.borrow_mut();
                let k = match v.iter().position(|l| l.at == at && l.name == a.target) {
                    Some(j) => { v[j].hot = hot; v[j].x }
                    None if hot => { let x = crate::sys::saver() as u8 as f32; v.push(Lift { at, name: a.target.clone(), x, v: 0.0, hot }); x }
                    None => 0.0,
                };
                let w = q.w * (1.0 + 0.07 * k);
                R::new(q.x + (q.w - w) / 2.0, q.y + (q.h - w) / 2.0 - 2.0 * k, w, w)
            };
            self.app_icon(g, a, iq, 1.0);

            if c.apps_names {
                let lr = R::new(r.x + 6.0, q.y + ic + 10.0, r.w - 12.0, 22.0);
                // 柔和深色投影保证任意壁纸上纯白名称都锐利可读
                g.text(&a.name, R::new(lr.x, lr.y + 1.0, lr.w, lr.h), 12.5, false, Al::C, rgba(0x000000, 0.55));
                g.text(&a.name, lr, 12.5, false, Al::C, rgba(0xFFFFFF, 0.96));
            }
            let act = Act::App(a.target.clone());
            if !p.query.is_empty() {
                geo.nav.push(NavItem { x: r.x + r.w * 0.5, y_top: r.y - top, y_bot: r.y + r.h - top, act: act.clone() });
            }
            hits.push((r, act));
        }

        let est = self.plugins.seek.height();
        if !p.query.is_empty() && est > 0.0 {
            let used_rows = slice.len().div_ceil(cols);
            let sy0 = top + used_rows as f32 * ch + 12.0;
            if sy0 + 70.0 < bot {
                let bw = 580.0f32.min(gw);
                let bx = (sw - bw) / 2.0;
                let panel_r = R::new(bx, sy0, bw, (est + 18.0).min(bot - sy0));
                g.fill(panel_r, 16.0, rgba(0xFFFFFF, 0.12));
                g.stroke(panel_r.inset(0.5), 15.5, rgba(0xFFFFFF, 0.24), 1.0);
                let mut sy = sy0 + 10.0;
                self.seek_rows(g, p, hits, geo, (bx + 10.0, bw - 20.0), &mut sy, (sy0 + 4.0, bot));
            }
        }
        geo.viewport = R::new(pad_x, top, gw, vh);

        // 底部居中 macOS 分页圆点（点圆点直达，滚轮/左右方向键翻页）
        if p.query.is_empty() && pages >= 1 {
            let dot_y = bot + 22.0;
            let gap = 18.0;
            let dx0 = (sw - (pages as f32 - 1.0) * gap) / 2.0;
            for k in 0..pages {
                let cx = dx0 + k as f32 * gap;
                let on = k == page;
                let hr = R::new(cx - 9.0, dot_y - 10.0, 18.0, 20.0);
                let col = if on {
                    rgba(0xFFFFFF, 0.96)
                } else if hr.has(mx, my) {
                    rgba(0xFFFFFF, 0.68)
                } else {
                    rgba(0xFFFFFF, 0.34)
                };
                g.circle(cx, dot_y, if on { 4.2 } else { 3.5 }, col);
                hits.push((hr, Act::Tab(k)));
            }
        }

        (sw - 2.0 * M, sh - 2.0 * M, (pages.saturating_sub(1)) as f32)
    }

    /// 网格、列表、全屏、紧凑列表
    fn apps_plain(&self, g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>, geo: &mut AppsGeo) -> (f32, f32, f32) {
        let (mx, my) = p.mouse;
        let dragging = p.apps_drag.as_ref().is_some_and(|d| d.on);
        let mut c = self.cfg.o;
        c.apps_view = self.view();
        let slim = c.apps_view == 5;
        if slim { (c.apps_w, c.apps_h) = (340.0, 620.0); }
        let (sw, sh) = ((self.screen.right - self.screen.left) as f32 / self.scale, (self.screen.bottom - self.screen.top) as f32 / self.scale);
        let (full, rows) = (c.apps_view == 2, c.apps_view == 1 || slim);
        let room = self.app_room();
        let (w, h) = if full { (sw - 2.0 * M, sh - 2.0 * M) } else { (c.apps_w.min(room.0), c.apps_h.min(room.1)) };
        // 全屏时点空白处关闭
        if full { hits.push((R::new(0.0, 0.0, sw, sh), Act::Keys(vec![]))); }
        let pad = if full { (w * 0.12).max(24.0) } else { 20.0 };
        let (x0, iw) = (M + pad, w - 2.0 * pad);
        let y0 = M + if full { (h * 0.06).max(c.bar_top()) } else { 16.0 };

        // 搜索框与分类；窄面板分两行
        let tw = 320.0f32.min(iw);
        let wide = iw >= 600.0;
        let s = if full { R::new(M + w / 2.0 - 190.0, y0, 340.0, 34.0) } else { R::new(x0, y0, if wide { iw - tw - 58.0 } else { iw - 42.0 }, 34.0) };
        let t = if full { R::new(M + (w - tw) / 2.0, y0 + 48.0, tw, 30.0) } else if wide { R::new(x0 + iw - tw, y0 + 2.0, tw, 30.0) } else { R::new(x0 + (iw - tw) / 2.0, y0 + 44.0, tw, 30.0) };
        self.app_search(g, p, hits, geo, s, false);
        self.app_switch(g, p, hits, geo, R::new(s.x + s.w + 8.0, y0, 34.0, 34.0));

        g.fill(t, 15.0, g.track());
        for (i, n) in TABS.map(tr).into_iter().enumerate() {
            let r = R::new(t.x + i as f32 * tw / 5.0, t.y, tw / 5.0, 30.0);
            let on = query(p).is_empty() && c.apps_tab == i as u8;
            if on { g.knob(r.inset(2.0)); } else if r.has(mx, my) { g.fill(r.inset(2.0), 13.0, g.hover()); }
            g.text(n, r, 12.5, on, Al::C, if on { g.on_knob() } else { g.fg() });
            hits.push((r, Act::AppsTab(i as u8)));
        }

        let top = if wide && !full { s.y + 46.0 } else { t.y + 42.0 };
        let vh = M + h - top - if full { self.floor(false) } else { 8.0 };
        geo.viewport = R::new(M, top, w, vh.max(0.0));
        let all = self.apps_all();
        let own = c.apps_tab == 4 && query(p).is_empty();
        if self.apps_folder_active(p) {
            if let Some(fname) = p.folder.as_deref() {
                let fmax = self.draw_folder_overlay(g, p, hits, geo, &all, R::new(M, top, w, vh.max(0.0)), fname);
                return (w, h, fmax);
            }
        }
        let v = self.shelves(&all, query(p));
        if v.is_empty() && !self.seek_quiet() {
            let m = if c.apps_tab == 4 && query(p).is_empty() { t!("group.none") } else if all.is_empty() { t!("apps.loading") } else if !query(p).is_empty() { t!("apps.none") } else if c.apps_tab == 0 { t!("apps.unused") } else { t!("apps.empty") };
            g.text(m, R::new(M, top, w, 100.0), 13.0, false, Al::C, g.fg2());
        }
        // 字母分类时右侧留出索引条
        let strip = c.apps_tab == 2 && query(p).is_empty() && v.len() > 1;
        let gw = iw - if strip { 20.0 } else { 0.0 };
        let ic = if rows { 30.0 } else { c.apps_icon };
        let cols = if rows { gw / 220.0 } else { gw / (ic + if c.apps_names { 48.0 } else { 26.0 }) }.floor().max(1.0) as usize;
        let cw = gw / cols as f32;
        let ch = if rows { 44.0 } else if c.apps_names { ic + 52.0 } else { ic + 24.0 };
        let has = !dragging && R::new(M, top, w, vh).has(mx, my);
        let mut y = top - p.scroll;
        let mut jump = vec![];
        geo.own_tab = own;
        let drag_item = p.apps_drag.as_ref().filter(|d| d.on).and_then(|d| match &d.kind {
            AppsDragKind::Item { group, item, .. } => Some((group.as_str(), item.target.as_str())),
            _ => None,
        });
        g.clip(Some(R::new(M, top, w, vh)));
        if own {
            self.group_bar_header(g, p, hits, geo, v.len(), R::new(x0, y, gw, 30.0), (top, top + vh));
            y += 34.0;
        }
        if own && self.cfg.apps_group_view == 0 && !v.is_empty() {
            self.draw_folder_grid(g, p, hits, geo, &all, &v, x0, gw, &mut y, (top, top + vh), dragging, false);
            y += 6.0;
        } else {
            for (k, (title, ids)) in v.iter().enumerate() {
                jump.push((title.clone(), y + p.scroll - top));
                let fold = own && self.cfg.groups.get(k).is_some_and(|g| g.fold);
                let hr = R::new(x0, y, gw, 30.0);
                let all_head = c.apps_tab == 1 && query(p).is_empty() && k == 0;
                if all_head {
                    self.all_header(g, p, hits, geo, ids.len(), hr, (top, top + vh));
                    y += 30.0;
                } else if !title.is_empty() {
                    if own {
                        self.group_header(g, p, hits, geo, title, ids.len(), fold, hr, (top, top + vh), dragging);
                    } else if y + 30.0 > top && y < top + vh {
                        let max_tw = (gw - 20.0).max(40.0);
                        let tw = g.width(title, 13.0, true).min(max_tw);
                        g.text(title, R::new(x0 + 6.0, y, tw + 2.0, 30.0), 13.0, true, Al::L, g.fg());
                        let tx = x0 + 16.0 + tw;
                        let lw = x0 + gw - 6.0 - tx;
                        if lw > 8.0 { g.fill(R::new(tx, y + 15.0, lw, 0.8), 0.0, g.line()); }
                    }
                    y += 30.0;
                }
                let by = y;
                if !fold {
                    if own && ids.is_empty() { g.text(t!("group.empty"), R::new(x0 + 6.0, y, gw - 12.0, 30.0), 12.0, false, Al::L, g.fg2()); y += 34.0; }
                    for (i, a) in ids.iter().map(|i| &all[*i]).enumerate() {
                        let r = R::new(x0 + (i % cols) as f32 * cw, y + (i / cols) as f32 * ch, cw, ch);
                        let nav_idx = geo.nav.len();
                        if !g.dry.get() {
                            let yt = r.y + p.scroll - top;
                            geo.nav.push(NavItem { x: r.x + r.w * 0.5, y_top: yt, y_bot: yt + ch, act: Act::App(a.target.clone()) });
                            if own {
                                geo.cells.push(GroupCellGeo { group: title.clone(), idx: i, target: a.target.clone(), rect: r, rows, ic });
                            }
                        }
                        let dim = own && drag_item == Some((title.as_str(), a.target.as_str()));
                        // 搜索时默认高亮第一个，方向键选中时高亮选中项
                        let kb = p.sel == nav_idx + 1 || (p.sel == 0 && k == 0 && i == 0 && !query(p).is_empty());
                        self.app_cell(g, hits, geo, a, r, rows, ic, has && r.has(mx, my), kb, dim, (top, top + vh));
                    }
                    y += ids.len().div_ceil(cols) as f32 * ch;
                }
                if own && !g.dry.get() {
                    geo.groups.push(GroupSecGeo { group_idx: k, name: title.clone(), header: hr, body: R::new(x0, by, gw, (y - by).max(0.0)), count: ids.len(), fold, sidebar: false, grid: false });
                }
                if !title.is_empty() || all_head { y += 6.0; }
            }
        }
        self.seek_rows(g, p, hits, geo, (x0, gw), &mut y, (top, top + vh));
        if own {
            if v.is_empty() { y += 76.0; }
            let bw = gw.min(if v.is_empty() { 300.0 } else { 320.0 });
            let bx = if v.is_empty() { x0 + (gw - bw) / 2.0 } else { x0 };
            self.group_add(g, p, hits, geo, R::new(x0 + (gw - 120.0) / 2.0, y + 6.0, 120.0, 28.0), (top, top + vh), bw, bx, false);
            y += 42.0;
        }
        self.draw_apps_drop_in_view(g, p, geo);
        g.clip(None);
        let max = (y + p.scroll - top - vh).max(0.0);
        if strip {
            let lh = ((vh - 8.0) / jump.len() as f32).min(17.0);
            let y1 = top + (vh - lh * jump.len() as f32) / 2.0;
            for (i, (l, at)) in jump.iter().enumerate() {
                let r = R::new(x0 + iw - 16.0, y1 + i as f32 * lh, 20.0, lh);
                let on = r.has(mx, my);
                if on { g.circle(r.x + 10.0, r.y + lh / 2.0, 8.5, g.accent); }
                g.text(l, r, 10.5, true, Al::C, if on { rgba(0xFFFFFF, 1.0) } else { g.fg2() });
                hits.push((r, Act::AppsJump(at.min(max))));
            }
        }
        scrollbar(g, p, hits, geo, Rail { x: M + w - 8.0, top, bot: top + vh, at: p.scroll, max });
        (w, h, max)
    }
}

/// 滚动条的位置和现在滚到哪
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rail { pub x: f32, pub top: f32, pub bot: f32, pub at: f32, pub max: f32 }
impl Rail {
    /// 滑块：内容再多也留够按得住的长度
    pub fn thumb(&self) -> R {
        let vh = self.bot - self.top;
        let h = (vh * vh / (vh + self.max) - 6.0).max(28.0).min(vh);
        R::new(self.x, self.top + (vh - 6.0 - h).max(0.0) * (self.at / self.max).clamp(0.0, 1.0), 4.0, h)
    }
    /// 按得到的范围，比看见的宽
    pub fn zone(&self) -> R { R::new(self.x - 5.0, self.top, 14.0, self.bot - self.top) }
    /// 在 y 处按下：抓住滑块的哪里；按在滑块外面时抓正中，滑块会直接过来
    pub fn grab(&self, y: f32) -> f32 { let t = self.thumb(); if y >= t.y && y <= t.y + t.h { y - t.y } else { t.h / 2.0 } }
    /// 抓着 grab 处拖到 y 时滚到哪
    pub fn to(&self, y: f32, grab: f32) -> f32 {
        let room = self.bot - self.top - 6.0 - self.thumb().h;
        if room <= 0.0 { return self.at; }
        ((y - grab - self.top) / room).clamp(0.0, 1.0) * self.max
    }
}
fn scrollbar(g: &Gfx, p: &Popup, hits: &mut Vec<(R, Act)>, geo: &mut AppsGeo, r: Rail) {
    if r.max <= 0.0 { return; }
    let (t, hot) = (r.thumb(), p.grip.is_some() || p.apps_drag.is_none() && r.zone().has(p.mouse.0, p.mouse.1));
    if hot { g.fill(R::new(t.x - 1.0, t.y, 6.0, t.h), 3.0, g.fg()); } else { g.fill(t, 2.0, g.fg2()); }
    // 登记一下：鼠标移上来时重画，点在这里也不会点到下面的应用
    hits.push((r.zone(), Act::None));
    geo.rail = Some(r);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scrollbar_follows_the_mouse() {
        let r = Rail { x: 700.0, top: 60.0, bot: 460.0, at: 300.0, max: 600.0 };
        let t = r.thumb();
        // 按住不动时不滚；拖过头停在两端
        let k = r.grab(t.y + 10.0);
        assert!((r.to(t.y + 10.0, k) - 300.0).abs() < 0.01);
        assert_eq!((r.to(-500.0, k), r.to(5000.0, k)), (0.0, 600.0));
        // 滑块跟着鼠标走同样的距离
        let b = Rail { at: r.to(t.y + 60.0, k), ..r };
        assert!((b.thumb().y - t.y - 50.0).abs() < 0.01);
        // 按在滑块外面：滑块中间过来
        let y = 100.0;
        let b = Rail { at: r.to(y, r.grab(y)), ..r };
        assert!((b.thumb().y + b.thumb().h / 2.0 - y).abs() < 0.01 || b.at == 0.0);
        // 内容特别多时滑块仍按得住，两端都到得了
        let l = Rail { at: 90000.0, max: 90000.0, ..r };
        assert!(l.thumb().h == 28.0 && l.thumb().y + l.thumb().h <= l.bot);
    }
    fn it(n: &str, id: &str, p: &str, a: &str) -> Item { Item::new(n, id, p, a) }

    #[test]
    fn lift() {
        for (bouncy, over) in [(false, 1.03..1.15), (true, 1.25..1.55)] {
            let mut l = Lift { at: (0, 0), name: String::new(), x: 0.0, v: 0.0, hot: true };
            let (mut top, mut n) = (0f32, 0);
            while l.moving() && n < 200 { l.step(1.0 / 60.0, bouncy); top = top.max(l.x); n += 1; }
            assert!(over.contains(&top) && n < 80 && l.x == 1.0, "{bouncy} 最高 {top} 帧数 {n}");
            l.hot = false;
            n = 0;
            while l.moving() { l.step(1.0 / 60.0, bouncy); assert!(l.x > -0.01); n += 1; }
            assert!(n < 40 && l.x == 0.0);
        }
    }
    #[test]
    fn tiers() {
        let t = |n: &str, id: &str, p: &str, a: &str| it(n, id, p, a).tier;
        // 正常应用
        assert_eq!(t("微信", "D:\\soft\\Weixin\\Weixin.exe", "D:\\soft\\Weixin\\Weixin.exe", ""), 0);
        assert_eq!(t("Google Chrome", "Chrome", "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe", "--source-shortcut-location=start-menu"), 0);
        assert_eq!(t("获取帮助", "Microsoft.GetHelp_8wekyb3d8bbwe!App", "", ""), 0);
        assert_eq!(t("文件资源管理器", "Microsoft.Windows.Explorer", "::{52205FD8-5DFB-447D-801A-D0B52F2E83E1}", ""), 0);
        assert_eq!(t("任务管理器", "Microsoft.AutoGenerated.{5E8F}", "C:\\Windows\\system32\\taskmgr.exe", "/7"), 0);
        // 管理工具
        assert_eq!(t("服务", "{1AC1}\\services.msc", "C:\\Windows\\system32\\services.msc", ""), 1);
        assert_eq!(t("Delete ALL TAP virtual ethernet adapters", "{6D80}\\deltapall.bat", "C:\\Program Files\\TAP-Windows\\bin\\deltapall.bat", ""), 1);
        // 杂项
        for (n, p, a) in [
            ("Uninstall", "D:\\soft\\dbeaver\\Uninstall.exe", ""), ("Uninstall nvm", "D:\\soft\\nvm\\unins000.exe", ""), ("卸载 腾讯会议", "D:\\soft\\WeMeetUninstall.exe", ""),
            ("FinalShell网站", "http://www.hostbuf.com/", ""), ("Website", "D:\\soft\\AnyVid\\AnyVid.url", ""), ("PuTTY Manual", "C:\\PuTTY\\putty.chm", ""),
            ("OpenVPN log file directory", "C:\\Program Files\\OpenVPN\\log", ""), ("Python 3.8 Manuals", "C:\\Windows\\hh.exe", "D:\\soft\\python389.chm"),
            ("Windows Software Development Kit", "C:\\Windows\\explorer.exe", "\"C:\\Program Files (x86)\\Windows Kits\\10\\\""),
        ] { assert_eq!(t(n, "x\\y", p, a), 2, "{n}"); }
        // 附属入口
        let mk = |n: &str, a: &str| (it(n, n, "D:\\QQMusic.exe", a), "D:\\QQMusic.exe".to_string(), a.to_string());
        let mut v = [mk("QQ音乐", ""), mk("听歌识曲", "-songrecognition")];
        demote(&mut v);
        assert_eq!((v[0].0.tier, v[1].0.tier), (0, 1));
    }

    #[test]
    fn kinds() {
        for (n, id, p, k) in [
            ("ChatGPT", "OpenAI.Codex_2p2!App", "", 0), ("豆包", "Doubao.ChatApp", "D:\\Doubao.exe", 0), ("微信", "D:\\Weixin.exe", "D:\\Weixin.exe", 1), ("微信输入法", "x", "C:\\wetype_update.exe", 7),
            ("QQ音乐", "D:\\QQMusic.exe", "D:\\QQMusic.exe", 5), ("Word", "Microsoft.Office.WINWORD.EXE.15", "C:\\WINWORD.EXE", 2), ("Google Chrome", "Chrome", "C:\\chrome.exe", 3),
            ("OpenVPN GUI", "{6D80}\\openvpn-gui.exe", "C:\\openvpn-gui.exe", 3), ("PyCharm 2026.3.2", "D:\\pycharm64.exe", "D:\\pycharm64.exe", 4), ("Steam", "D:\\Steam.exe", "D:\\Steam.exe", 6),
            ("Microsoft Store", "Microsoft.WindowsStore_8wekyb3d8bbwe!App", "", 7), ("空间归档", "top.ehre.qzonearchive", "D:\\qzonearchive.exe", 8),
        ] { assert_eq!(KINDS[it(n, id, p, "").kind as usize], KINDS[k], "{n}"); }
    }

    #[test]
    fn pinyin() {
        for (s, p) in [("微信", "wx"), ("钉钉", "dd"), ("飞书", "fs"), ("计算器", "jsq"), ("青椒云电脑", "qjydn"), ("夸克", "kk"), ("QQ音乐", "qqyl"), ("阿里", "al"), ("座", "z"), ("Git Bash", "gitbash")] { assert_eq!(initials(s), p, "{s}"); }
        assert_eq!((it("微信", "a", "", "").letter(), it("7-Zip", "a", "", "").letter()), ('W', '#'));
    }

    #[test]
    fn views() {
        let all = [it("Chrome", "Chrome", "", ""), it("服务", "s\\a", "C:\\Windows\\services.msc", ""), it("微信", "wx", "", ""), it("卸载", "u\\a", "D:\\uninst.exe", ""), it("Word", "word", "", "")];
        let mut c = Config::default();
        let mut used = Used::new();
        used.insert("wx".into(), (50, 100 * DAY));
        used.insert("chrome".into(), (3, 200 * DAY));
        let s = |c: &Config, q: &str, tab: u8| sections(&all, q, tab, c, &used, 200 * DAY);
        assert_eq!(s(&c, "", 1), [(String::new(), vec![0, 2, 4])]);
        // 最近使用按时间，经常使用按次数与新近程度
        assert_eq!(s(&c, "", 0), [("最近使用".into(), vec![0, 2]), ("经常使用".into(), vec![2, 0])]);
        assert_eq!(s(&c, "", 2), [("C".into(), vec![0]), ("W".into(), vec![2, 4])]);
        assert_eq!(s(&c, "wx", 1)[0].1, [2]);
        assert_eq!(s(&c, "w", 1)[0].1, [4, 2]);
        assert_eq!((s(&c, "weixin", 1), s(&c, "微信", 1)), (s(&c, "wx", 1), s(&c, "wx", 1)));
        // 旧版缓存没有全拼，首字母仍能用
        let old = Item::unpack("微信".into(), "x".into(), "01wx");
        assert_eq!((rank(&old, "wx"), rank(&old, "weixin")), (Some(2), None));
        // 管理工具能搜到，卸载程序搜不到
        assert_eq!(s(&c, "服务", 1)[0].1, [1]);
        assert!(s(&c, "卸载", 1).is_empty());
        c.hidden.push(all[0].target.clone());
        c.kinds.push((all[4].target.clone(), 6));
        assert_eq!(s(&c, "", 3), [("社交沟通".into(), vec![2]), ("游戏".into(), vec![4])]);
        // 分组：空的也列出；文件只在分组和搜索里出现
        c.group_new("空");
        c.group_put("工作", "D:\\报告 2026.docx");
        c.group_put("工作", &all[2].target);
        let mut more = all.to_vec();
        more.push(Item::file("D:\\报告 2026.docx"));
        let g = |q: &str, tab: u8| sections(&more, q, tab, &c, &used, 200 * DAY);
        assert_eq!(g("", 4), [("空".into(), vec![]), ("工作".into(), vec![5, 2])]);
        // 勾选应用时不混进文件
        assert_eq!((choices(&more, "", &c, &used), choices(&more, "baogao", &c, &used), choices(&more, "wx", &c, &used)), (vec![2, 4], vec![], vec![2]));
        assert_eq!((g("baogao", 1), g("", 1)), (vec![(String::new(), vec![5])], vec![(String::new(), vec![2, 4])]));
        (c.apps_tools, c.apps_junk) = (true, true);
        // 名称 A→Z 按拼音自然排：服务(fuwu) < 微信(weixin) < Word(word) < 卸载(xiezai)
        assert_eq!(s(&c, "", 1)[0].1, [1, 2, 4, 3]);
        c.apps_sort = 1; // 名称 Z→A
        assert_eq!(s(&c, "", 1)[0].1, [3, 4, 2, 1]);
        c.apps_sort = 2; // 使用频率：微信(50) 在前，其余按名称 A→Z
        assert_eq!(s(&c, "", 1)[0].1, [2, 1, 4, 3]);
        c.apps_sort = 3; // 最近使用：微信有记录在前
        assert_eq!(s(&c, "", 1)[0].1, [2, 1, 4, 3]);

        // 分组内排序与分组间排序
        let mut gitems = vec![all[4].target.clone(), all[2].target.clone(), all[0].target.clone()];
        assert!(sort_group_items(&mut gitems, &all, &used, 200 * DAY, Sort::NameAsc));
        assert_eq!(gitems, [all[0].target.clone(), all[2].target.clone(), all[4].target.clone()]);
        assert!(sort_group_items(&mut gitems, &all, &used, 200 * DAY, Sort::Freq));
        assert_eq!(gitems, [all[2].target.clone(), all[0].target.clone(), all[4].target.clone()]);
        assert!(sort_group_items(&mut gitems, &all, &used, 200 * DAY, Sort::Recent));
        assert_eq!(gitems, [all[0].target.clone(), all[2].target.clone(), all[4].target.clone()]);

        let mut gs = vec![
            Group { name: "娱乐".into(), items: vec!["a".into()], fold: false },
            Group { name: "工具".into(), items: vec!["a".into(), "b".into(), "c".into()], fold: false },
            Group { name: "AI".into(), items: vec!["a".into(), "b".into()], fold: false },
        ];
        assert!(sort_groups(&mut gs, false));
        assert_eq!(gs.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["AI", "工具", "娱乐"]);
        assert!(sort_groups(&mut gs, true));
        assert_eq!(gs.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["工具", "AI", "娱乐"]);
    }

    #[test]
    fn files() {
        for (p, n) in [("D:\\a\\报告.docx", "报告.docx"), ("C:\\x\\微信.LNK", "微信"), ("D:\\", "D:\\"), ("D:\\项目\\", "项目"), ("\\\\nas\\共享", "共享")] { assert_eq!(Item::file(p).name, n); }
    }

    #[test]
    fn cache() {
        let v = vec![it("微信", "wx", "", ""), it("无图标", "none", "", ""), it("新装", "new", "", "")];
        let fresh = HashMap::from([(v[0].target.clone(), Some((2u32, vec![7u8; 16]))), (v[1].target.clone(), None)]);
        let b = Cache::pack(true, &v, None, &fresh);
        let (w, c) = Cache::parse(b.clone(), true).unwrap();
        assert_eq!(w, v);
        assert_eq!(c.get(&v[0].target), Some((2, &[7u8; 16][..])));
        // 没取到图标的不缓存，下次重试
        assert!(c.get(&v[1].target).is_none() && c.get(&v[2].target).is_none());
        // 卸载的应用从缓存中去掉，其余沿用旧图标
        let (_, d) = Cache::parse(Cache::pack(true, &v[..1], Some(&c), &HashMap::new()), true).unwrap();
        assert!(d.get(&v[0].target).is_some());
        let (_, d) = Cache::parse(Cache::pack(true, &v[1..], Some(&c), &HashMap::new()), true).unwrap();
        assert!(d.get(&v[0].target).is_none());
        // 样式不符或文件残缺都当作没有缓存
        assert!(Cache::parse(b.clone(), false).is_none());
        assert!(Cache::parse(b[..b.len() - 1].to_vec(), true).is_none());
        assert!(Cache::parse(vec![], true).is_none());
    }

    #[test]
    fn scale() {
        assert_eq!(shrink((4, vec![200; 64]), 2), (2, vec![200; 16]));
        assert_eq!(shrink((2, vec![9; 16]), 5).0, 2);
        assert!(shrink((256, vec![100; 256 * 256 * 4]), 97).1.iter().all(|b| *b == 100));
    }
    #[test]
    fn usage() {
        assert_eq!(rot13("Puebzr"), "Chrome");
        assert_eq!(parse_used("3|99|a|b\nbad\n"), HashMap::from([("a|b".to_string(), (3, 99))]));
    }

    #[test]
    fn apps_drop_and_nav() {
        let a = it("A", "a", "", "");
        let b = it("B", "b", "", "");
        let c = it("C", "c", "", "");
        let groups = vec![
            Group { name: "G1".into(), items: vec![a.target.clone(), b.target.clone()], fold: false },
            Group { name: "G2".into(), items: vec![c.target.clone()], fold: false },
            Group { name: "G3".into(), items: vec![], fold: false },
        ];
        let geo = AppsGeo {
            viewport: R::new(0.0, 50.0, 400.0, 400.0),
            groups: vec![
                GroupSecGeo { group_idx: 0, name: "G1".into(), header: R::new(10.0, 60.0, 380.0, 30.0), body: R::new(10.0, 90.0, 380.0, 90.0), count: 2, fold: false, sidebar: false, grid: false },
                GroupSecGeo { group_idx: 1, name: "G2".into(), header: R::new(10.0, 186.0, 380.0, 30.0), body: R::new(10.0, 216.0, 380.0, 90.0), count: 1, fold: false, sidebar: false, grid: false },
                GroupSecGeo { group_idx: 2, name: "G3".into(), header: R::new(10.0, 312.0, 380.0, 30.0), body: R::new(10.0, 342.0, 380.0, 34.0), count: 0, fold: false, sidebar: false, grid: false },
            ],
            cells: vec![
                GroupCellGeo { group: "G1".into(), idx: 0, target: a.target.clone(), rect: R::new(10.0, 90.0, 100.0, 90.0), rows: false, ic: 48.0 },
                GroupCellGeo { group: "G1".into(), idx: 1, target: b.target.clone(), rect: R::new(110.0, 90.0, 100.0, 90.0), rows: false, ic: 48.0 },
                GroupCellGeo { group: "G2".into(), idx: 0, target: c.target.clone(), rect: R::new(10.0, 216.0, 100.0, 90.0), rows: false, ic: 48.0 },
            ],
            nav: vec![
                NavItem { x: 60.0, y_top: 0.0, y_bot: 90.0, act: Act::App(a.target.clone()) },
                NavItem { x: 160.0, y_top: 0.0, y_bot: 90.0, act: Act::App(b.target.clone()) },
                NavItem { x: 60.0, y_top: 126.0, y_bot: 216.0, act: Act::App(c.target.clone()) },
            ],
            tip: None,
            own_tab: true, rail: None
        };
        let drag_a = AppsDragKind::Item { group: "G1".into(), item: a.clone(), rows: false, ic: 48.0, size: (100.0, 90.0) };
        // 落在自己原来位置两侧视为无变化
        assert_eq!(compute_apps_drop(&drag_a, (120.0, 130.0), &geo, &groups), AppsDrop::None);
        // 落在 B 右半边：移到 G1 末尾（peer_idx = 1）
        assert!(matches!(compute_apps_drop(&drag_a, (190.0, 130.0), &geo, &groups), AppsDrop::ItemAt { ref group, idx: 1, bar: Some(_), .. } if group == "G1"));
        // 跨组拖到 G2 的 C 左半边：插入到 G2 下标 0
        assert!(matches!(compute_apps_drop(&drag_a, (30.0, 250.0), &geo, &groups), AppsDrop::ItemAt { ref group, idx: 0, bar: Some(_), .. } if group == "G2"));
        // 拖到空分组 G3 的区域：整组高亮、idx = 0
        assert!(matches!(compute_apps_drop(&drag_a, (80.0, 355.0), &geo, &groups), AppsDrop::ItemAt { ref group, idx: 0, box_hl: Some(_), .. } if group == "G3"));
        // 拖出视口取消
        assert_eq!(compute_apps_drop(&drag_a, (50.0, 10.0), &geo, &groups), AppsDrop::None);

        // 分组标题拖拽重排：G1 拖到 G3 下方 → to_idx = 2
        let drag_g1 = AppsDragKind::Group { name: "G1".into() };
        assert!(matches!(compute_apps_drop(&drag_g1, (80.0, 370.0), &geo, &groups), AppsDrop::GroupAt { idx: 2, .. }));
        // G1 留在原处 → None
        assert_eq!(compute_apps_drop(&drag_g1, (80.0, 100.0), &geo, &groups), AppsDrop::None);

        // 分栏侧栏分组拖拽：首项前/末项后有效区允许放置，拖到面板外很远（纵向越界）取消
        let side_geo = AppsGeo {
            viewport: R::new(170.0, 50.0, 400.0, 400.0),
            groups: vec![
                GroupSecGeo { group_idx: 0, name: "G1".into(), header: R::new(12.0, 120.0, 140.0, 30.0), body: R::new(0.0, 0.0, 0.0, 0.0), count: 2, fold: false, sidebar: true, grid: false },
                GroupSecGeo { group_idx: 1, name: "G2".into(), header: R::new(12.0, 154.0, 140.0, 30.0), body: R::new(0.0, 0.0, 0.0, 0.0), count: 1, fold: false, sidebar: true, grid: false },
                GroupSecGeo { group_idx: 2, name: "G3".into(), header: R::new(12.0, 188.0, 140.0, 30.0), body: R::new(0.0, 0.0, 0.0, 0.0), count: 0, fold: false, sidebar: true, grid: false },
            ],
            cells: vec![],
            nav: vec![],
            tip: None,
            own_tab: true, rail: None
        };
        let drag_g3 = AppsDragKind::Group { name: "G3".into() };
        assert!(matches!(compute_apps_drop(&drag_g3, (60.0, 106.0), &side_geo, &groups), AppsDrop::GroupAt { idx: 0, sidebar: true, .. }));
        assert!(matches!(compute_apps_drop(&drag_g1, (60.0, 228.0), &side_geo, &groups), AppsDrop::GroupAt { idx: 2, sidebar: true, .. }));
        assert_eq!(compute_apps_drop(&drag_g1, (60.0, 450.0), &side_geo, &groups), AppsDrop::None);
        assert_eq!(compute_apps_drop(&drag_g3, (60.0, 40.0), &side_geo, &groups), AppsDrop::None);

        // Win11 文件夹卡片网格拖拽重排：横排 G1 | G2 | G3
        let grid_geo = AppsGeo {
            viewport: R::new(0.0, 50.0, 400.0, 300.0),
            groups: vec![
                GroupSecGeo { group_idx: 0, name: "G1".into(), header: R::new(20.0, 80.0, 100.0, 100.0), body: R::new(20.0, 80.0, 100.0, 100.0), count: 2, fold: false, sidebar: false, grid: true },
                GroupSecGeo { group_idx: 1, name: "G2".into(), header: R::new(130.0, 80.0, 100.0, 100.0), body: R::new(130.0, 80.0, 100.0, 100.0), count: 1, fold: false, sidebar: false, grid: true },
                GroupSecGeo { group_idx: 2, name: "G3".into(), header: R::new(240.0, 80.0, 100.0, 100.0), body: R::new(240.0, 80.0, 100.0, 100.0), count: 0, fold: false, sidebar: false, grid: true },
            ],
            cells: vec![],
            nav: vec![],
            tip: None,
            own_tab: true, rail: None
        };
        assert!(matches!(compute_apps_drop(&drag_g1, (320.0, 130.0), &grid_geo, &groups), AppsDrop::GroupAt { idx: 2, sidebar: false, .. }));
        assert!(matches!(compute_apps_drop(&drag_g3, (40.0, 130.0), &grid_geo, &groups), AppsDrop::GroupAt { idx: 0, sidebar: false, .. }));
        assert_eq!(compute_apps_drop(&drag_g1, (140.0, 130.0), &grid_geo, &groups), AppsDrop::None);
        assert_eq!(compute_apps_drop(&drag_g1, (500.0, 130.0), &grid_geo, &groups), AppsDrop::None);

        // 方向键导航：第一行第 1 个 → 右到第 2 个 → 下到第二行最近的 C → 上回到 A
        assert_eq!(nav_step(&geo.nav, 0, VK_DOWN.0, false), Some(1));
        assert_eq!(nav_step(&geo.nav, 0, VK_RIGHT.0, true), Some(2));
        assert_eq!(nav_step(&geo.nav, 2, VK_DOWN.0, false), Some(3));
        assert_eq!(nav_step(&geo.nav, 3, VK_UP.0, false), Some(1));

        // 原地重命名滚动微调：标题栏已在视口内时不跳动，仅在被上下边缘裁切时做最小补偿
        let vp = R::new(0.0, 60.0, 760.0, 460.0);
        assert_eq!(rename_scroll_nudge(R::new(20.0, 280.0, 720.0, 30.0), vp), None);
        assert_eq!(rename_scroll_nudge(R::new(20.0, 50.0, 720.0, 30.0), vp), Some(-12.0));
        assert_eq!(rename_scroll_nudge(R::new(20.0, 505.0, 720.0, 30.0), vp), Some(17.0));
    }
}
