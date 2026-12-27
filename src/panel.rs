//! 插件自定义面板：插件用一行一个元素描述内容，这里负责排版和绘制。
//! 「元素 文字 | 选项=值 …」，相邻的元素自动组成一张卡片，title 和 gap 把卡片分开。
use crate::app::*;
use crate::gfx::*;
use crate::popup::*;

/// 一个面板最多的元素数
pub const MAX: usize = 200;
pub const PAD: f32 = 12.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tag { Title, Big, Text, Row, Bar, Chart, Button, Cell, Image, Input, Line, Gap, Switch, Slider, Select, Canvas, /** 分栏：开始、下一栏、结束 */ Columns, Col, End, /** 灵动岛上的活动，不在面板里 */ Isle }

#[derive(Clone, Debug, PartialEq)]
pub struct El {
    pub tag: Tag, pub text: String, pub right: String, pub sub: String, /** 0..100，可含变量 */ pub value: String,
    pub icon: u32, /** 自绘的天气图标：(天气代码, 白天) */ pub wx: Option<(u32, bool)>, pub color: Option<u32>,
    pub open: String, pub args: String, pub act: String, /** 勾选状态 */ pub on: Option<bool>, pub dim: bool, pub bold: bool, pub fit: bool,
    pub size: f32, pub cols: usize, pub data: Vec<f32>, pub labels: Vec<String>, /** 只有灵动岛的活动用 */ pub level: crate::plugin::Level,
    /** 滑块的范围和一格 */ pub lo: f32, pub hi: f32, pub step: f32, /** 画布的逻辑宽度，0 是和实际一样 */ pub w: f32, pub draw: Vec<crate::canvas::Op>,
    /** 灵动岛展开时不要标题，面板里的画布也放上来 */ pub bare: bool,
    /** 输入框实时触发 input 事件且回车不清空 */ pub live: bool,
    /** Select 以紧凑下拉按钮形式显示，并可与相邻按钮/下拉并排 */ pub drop: bool,
    /** 行内次要动作（右侧小按钮或 Shift+Enter）与 Ctrl+C 复制内容 */ pub aux_icon: u32, pub aux_act: String, pub aux_open: String, pub aux_args: String, pub copy: String,
    /** 行级预览动作（显式选行后按 Space 触发）与输入框选行变更、Esc 拦截回调（存在 sel_act 即启用默认不选行模式） */ pub preview_act: String, pub sel_act: String, pub esc_act: String,
}

/// 等插件更新面板最多多久（毫秒）
const PANEL_WAIT: u32 = 3000;

/// 实时面板中可被键盘上下键选中的行
#[derive(Clone, Debug)]
pub struct PanelNav { pub act: Act, pub aux: Option<Act>, pub preview: Option<Act>, pub copy: String, pub y_top: f32, pub y_bot: f32 }

/// 实时面板上下键导航：opt_sel 为真时以 0（未选行）为首尾缓冲，便于在打字与选行间往返
pub(crate) fn step_nav(sel: usize, n: usize, down: bool, opt_sel: bool) -> usize {
    if n == 0 { return 0; }
    // 插件可能刚换了更短的列表
    let sel = sel.min(n);
    if opt_sel {
        if down { if sel >= n { 0 } else { sel + 1 } }
        else if sel == 0 { n } else { sel - 1 }
    } else {
        let cur = sel.max(1);
        if down { cur % n + 1 } else if cur <= 1 { n } else { cur - 1 }
    }
}

fn clean(s: &str, n: usize) -> String { s.trim().chars().filter(|c| !c.is_control()).take(n).collect() }
/// 图片只能写文件名：先找插件的数据目录，再找插件文件夹
pub(crate) fn name_ok(s: &str) -> bool { !s.is_empty() && !s.starts_with('.') && !s.contains(['/', '\\', ':']) && crate::tasks::is_image(s) }
pub(crate) fn pic_file(id: &str, dir: &std::path::Path, name: &str) -> Option<std::path::PathBuf> {
    name_ok(name).then(|| [crate::plugin::data_dir(id), dir.to_path_buf()].into_iter().map(|d| d.join(name)).find(|f| f.is_file())).flatten()
}

pub fn el(s: &str) -> Option<El> {
    let s = s.trim();
    let (k, r) = s.split_once(char::is_whitespace).unwrap_or((s, ""));
    read(tag(k)?, r)
}
pub fn tag(k: &str) -> Option<Tag> {
    Some(match k {
        "title" => Tag::Title, "big" => Tag::Big, "text" => Tag::Text, "row" => Tag::Row, "bar" => Tag::Bar, "chart" => Tag::Chart, "button" => Tag::Button,
        "cell" => Tag::Cell, "image" => Tag::Image, "input" => Tag::Input, "line" => Tag::Line, "gap" => Tag::Gap,
        "switch" => Tag::Switch, "slider" => Tag::Slider, "select" => Tag::Select, "canvas" => Tag::Canvas, "columns" => Tag::Columns, "col" => Tag::Col, "end" => Tag::End, _ => return None,
    })
}
/// 灵动岛的活动「文字 | icon=E916 level=active value=40」，写法和面板元素一样
pub fn isle(s: &str) -> Option<El> { read(Tag::Isle, s) }
/// 只有文字、没有选项的元素
pub fn blank(tag: Tag, r: &str) -> El {
    El { tag, text: clean(r, 300), right: String::new(), sub: String::new(), value: String::new(), icon: 0, wx: None, color: None, open: String::new(), args: String::new(), act: String::new(), on: None, dim: false, bold: false, fit: false, size: 0.0, cols: 0, data: vec![], labels: vec![], level: Default::default(), lo: 0.0, hi: 100.0, step: 1.0, w: 0.0, draw: vec![], bare: false, live: false, drop: false, aux_icon: 0, aux_act: String::new(), aux_open: String::new(), aux_args: String::new(), copy: String::new(), preview_act: String::new(), sel_act: String::new(), esc_act: String::new() }
}
fn read(tag: Tag, r: &str) -> Option<El> {
    let mut e = blank(tag, r);
    let plain = e.clone();
    // 只认最后一个竖线：写在前面的外部文字不会被当成选项
    let Some((t, o)) = r.rsplit_once('|') else { return Some(e) };
    let Some(v) = crate::plugin::opts(o).filter(|v| !v.is_empty()) else { return Some(e) };
    e.text = clean(t, 300);
    // 写错的选项原样显示出来，方便作者发现
    for (k, v) in v { if !opt(&mut e, &k, v) { return Some(plain); } }
    Some(e)
}
/// 设置一个选项；不认识的返回 false
pub fn opt(e: &mut El, k: &str, v: &str) -> bool {
        match k {
            "right" => e.right = clean(v, 60),
            "sub" => e.sub = clean(v, 80),
            "value" => e.value = clean(v, 24),
            "icon" => match v.strip_prefix('w') {
                Some(w) => { let n = w.strip_suffix('n'); e.wx = n.unwrap_or(w).parse().ok().map(|c| (c, n.is_none())); }
                None => e.icon = crate::plugin::hex(v).unwrap_or(0),
            },
            "color" => e.color = crate::plugin::hex(v),
            "open" => e.open = v.into(),
            "args" => e.args = v.into(),
            "act" => e.act = clean(v, 100),
            "refresh" => e.act = "refresh".into(),
            "check" => e.on = Some(v != "0"),
            "dim" => e.dim = true,
            "bold" => e.bold = true,
            "fit" => e.fit = true,
            "level" if e.tag == Tag::Isle => e.level = match v { "passive" => crate::plugin::Level::Passive, "urgent" => crate::plugin::Level::Urgent, _ => crate::plugin::Level::Active },
            "bare" if e.tag == Tag::Isle => e.bare = v != "0",
            "size" => e.size = v.parse().ok().filter(|n: &f32| n.is_finite()).unwrap_or(0.0),
            "cols" => e.cols = v.parse::<usize>().unwrap_or(0).min(8),
            "data" => e.data = v.split(',').filter_map(|x| x.trim().parse::<f32>().ok()).filter(|x| x.is_finite()).take(60).collect(),
            "labels" => e.labels = v.split(',').map(|x| clean(x, 12)).take(60).collect(),
            // 新元素自己的选项；写在旧元素上还是当作不认识，原来怎么显示就怎么显示
            "min" | "max" | "step" if e.tag == Tag::Slider => if let Some(n) = v.parse::<f32>().ok().filter(|n| n.is_finite()).map(|n| n.clamp(-1e6, 1e6)) { *(match k { "min" => &mut e.lo, "max" => &mut e.hi, _ => &mut e.step }) = n; },
            "options" if e.tag == Tag::Select => e.labels = v.split(',').map(|x| clean(x, 24)).filter(|x| !x.is_empty()).take(8).collect(),
            "w" if matches!(e.tag, Tag::Canvas | Tag::Isle) => e.w = v.parse::<f32>().ok().filter(|n| n.is_finite() && *n > 0.0).map_or(0.0, |n| n.clamp(10.0, 4000.0)),
            "draw" if matches!(e.tag, Tag::Canvas | Tag::Isle) => e.draw = crate::canvas::parse(v),
            "live" if e.tag == Tag::Input => e.live = v != "0",
            "drop" if e.tag == Tag::Select => e.drop = v != "0",
            "aux_icon" if e.tag == Tag::Row => e.aux_icon = crate::plugin::hex(v).unwrap_or(0),
            "aux_act" if e.tag == Tag::Row => e.aux_act = clean(v, 100),
            "aux_open" if e.tag == Tag::Row => e.aux_open = v.into(),
            "aux_args" if e.tag == Tag::Row => e.aux_args = v.into(),
            "copy" if e.tag == Tag::Row => e.copy = v.chars().take(10_000).collect(),
            "preview_act" if e.tag == Tag::Row => e.preview_act = clean(v, 100),
            "sel_act" if e.tag == Tag::Input => e.sel_act = clean(v, 100),
            "esc_act" if e.tag == Tag::Input => e.esc_act = clean(v, 100),
            _ => return false,
        }
        true
}
/// 一段文字 → 元素；不认识的行跳过，以后新增的元素不影响旧版本
pub fn parse<'a>(l: impl Iterator<Item = &'a str>) -> Vec<El> { tidy(l.filter_map(el).take(MAX).collect()) }
/// 去掉落单的 col、end 和套在里面的 columns（内容留着），排版时只会遇到成对的
pub fn tidy(v: Vec<El>) -> Vec<El> {
    let mut deep = 0;
    v.into_iter().filter(|e| match e.tag {
        Tag::Columns => { deep += 1; deep == 1 }
        Tag::Col => deep == 1,
        Tag::End => { let ok = deep == 1; deep = (deep - 1).max(0); ok }
        _ => true,
    }).collect()
}

impl El {
    pub fn pct(&self) -> Option<f32> { self.value.trim_end_matches('%').parse::<f32>().ok().filter(|v| v.is_finite()).map(|v| v.clamp(0.0, 100.0)) }
    /// 滑块的范围；写反了、一样大的也能用
    fn range(&self) -> (f32, f32) { (self.lo, if self.hi > self.lo { self.hi } else { self.lo + 1.0 }) }
    /// 滑块的值，没写就在最左边
    fn num(&self) -> f32 { let (lo, hi) = self.range(); self.value.trim().trim_end_matches('%').parse::<f32>().ok().filter(|v| v.is_finite()).unwrap_or(lo).clamp(lo, hi) }
    /// 0..1 的位置对应的值，落在格子上
    fn snap(&self, k: f32) -> f32 {
        let ((lo, hi), s) = (self.range(), self.step.abs());
        let v = lo + k.clamp(0.0, 1.0) * (hi - lo);
        // 两头总能到：范围不是整数格时，最后一格短一点
        if s > 0.0 && k < 1.0 { (lo + ((v - lo) / s).round() * s).min(hi) } else { v }
    }
    /// 值写成文字：小数位数和一格的大小一致
    fn show(&self, v: f32) -> String {
        let n = |x: f32| (0..=4).find(|d| { let y = x * 10f32.powi(*d); (y - y.round()).abs() < 1e-3 * y.abs().max(1.0) }).unwrap_or(4) as usize;
        let s = format!("{v:.*}", if self.step == 0.0 { 2 } else { n(self.step).max(n(self.lo)) });
        if s.trim_start_matches('-').chars().all(|c| c == '0' || c == '.') { s.trim_start_matches('-').into() } else { s }
    }
    /// 滑块右边的字：「25 分钟」拖到 30 时跟着变成「30 分钟」
    fn tail(&self, v: f32) -> String {
        let (new, old) = (self.show(v), self.show(self.num()));
        if self.right.is_empty() { new } else if self.right.contains(&old) { self.right.replacen(&old, &new, 1) } else if new == old { self.right.clone() } else { new }
    }
    pub fn slid(&mut self, v: f32) { (self.right, self.value) = (if self.right.is_empty() { String::new() } else { self.tail(v) }, self.show(v)); }
    pub fn live(&self) -> bool { !self.act.is_empty() || !self.open.is_empty() }
    pub fn click(&self) -> Option<Act> {
        let media = [":prev", ":playpause", ":next"].iter().position(|m| *m == self.open);
        if let Some(c) = media { Some(Act::Media(c as u8)) } else if !self.act.is_empty() { Some(Act::Ui(self.act.clone())) } else if !self.open.is_empty() { Some(Act::Launch(self.open.clone(), self.args.clone())) } else { None }
    }
    pub fn aux(&self) -> Option<Act> {
        if !self.aux_act.is_empty() { Some(Act::Ui(self.aux_act.clone())) } else if !self.aux_open.is_empty() { Some(Act::Launch(self.aux_open.clone(), self.aux_args.clone())) } else { None }
    }
}

/// 排版结果：每个元素的位置，和各张卡片的位置（y 从 0 开始）
pub struct Lay { pub at: Vec<(usize, R)>, cards: Vec<R>, h: f32 }
pub fn lay(v: &[El], x0: f32, cw: f32, lines: impl Fn(&El, f32) -> usize) -> Lay {
    let mut l = Lay { at: vec![], cards: vec![], h: 0.0 };
    let y = flow(v, 0, (x0, 0.0, cw), &lines, &mut l);
    l.h = (y - 8.0).max(0.0);
    l
}
/// 栏与栏之间
const GUT: f32 = 8.0;
/// 从 (x0, y) 往下排，返回排到哪；first 是 v 的第一个元素的序号
fn flow(v: &[El], first: usize, (x0, y, cw): (f32, f32, f32), lines: &dyn Fn(&El, f32) -> usize, out: &mut Lay) -> f32 {
    let mut y = y;
    let Lay { at, cards, .. } = out;
    let (x, w) = (x0 + PAD, cw - 2.0 * PAD);
    let mut top: Option<f32> = None;
    let close = |top: &mut Option<f32>, y: &mut f32, cards: &mut Vec<R>| if let Some(t) = top.take() { *y += 8.0; cards.push(R::new(x0, t, cw, *y - t)); *y += 8.0; };
    let mut i = 0;
    while i < v.len() {
        let e = &v[i];
        match e.tag {
            Tag::Title => { close(&mut top, &mut y, cards); at.push((first + i, R::new(x0 + 4.0, y, cw - 8.0, 24.0))); y += 30.0; i += 1; continue; }
            Tag::Gap => { close(&mut top, &mut y, cards); i += 1; continue; }
            Tag::Columns => {
                close(&mut top, &mut y, cards);
                let end = v[i..].iter().position(|e| e.tag == Tag::End).map_or(v.len(), |k| i + k);
                let mut parts = vec![];
                let mut a = i + 1;
                for k in i + 1..=end { if k == end || v[k].tag == Tag::Col { parts.push((a, k)); a = k + 1; } }
                // 栏数比 cols 多就换行；没写 cols 就全在一行
                let n = if e.cols > 0 { e.cols } else { parts.len() }.clamp(1, 4);
                let w = (cw - GUT * (n - 1) as f32) / n as f32;
                let inner = &mut Lay { at: std::mem::take(at), cards: std::mem::take(cards), h: 0.0 };
                for row in parts.chunks(n) {
                    y = row.iter().enumerate().map(|(k, (a, b))| flow(&v[*a..*b], first + a, (x0 + k as f32 * (w + GUT), y, w), lines, inner)).fold(y, f32::max);
                }
                (*at, *cards) = (std::mem::take(&mut inner.at), std::mem::take(&mut inner.cards));
                i = end + 1;
                continue;
            }
            Tag::Col | Tag::End => { i += 1; continue; }
            _ => {}
        }
        if top.is_none() { top = Some(y); y += 8.0; }
        // 相邻的按钮、紧凑下拉并排，格子并排
        let inline = |x: &El| x.tag == Tag::Button || (x.tag == Tag::Select && x.drop);
        if inline(e) {
            let run = v[i..].iter().take_while(|x| inline(x)).count();
            for (r, c) in v[i..i + run].chunks(4).enumerate() {
                let bw = (w - 8.0 * (c.len() - 1) as f32) / c.len() as f32;
                for k in 0..c.len() { at.push((first + i + r * 4 + k, R::new(x + k as f32 * (bw + 8.0), y + 3.0, bw, 28.0))); }
                y += 34.0;
            }
            i += run;
            continue;
        }
        let run = v[i..].iter().take_while(|x| x.tag == e.tag).count();
        if e.tag == Tag::Cell {
            let s = &v[i..i + run];
            let n = if e.cols > 0 { e.cols } else { run.min(6) };
            let h = cell_h(s);
            for (k, _) in s.iter().enumerate() { at.push((first + i + k, R::new(x + (k % n) as f32 * w / n as f32, y + (k / n) as f32 * h, w / n as f32, h))); }
            y += run.div_ceil(n) as f32 * h;
            i += run;
            continue;
        }
        let h = match e.tag {
            Tag::Big => 50.0,
            Tag::Text => lines(e, w) as f32 * (text_size(e) + 6.0) + 2.0,
            Tag::Row => if e.sub.is_empty() { 30.0 } else { 42.0 },
            Tag::Bar => 32.0,
            Tag::Chart => {
                let head = if e.text.is_empty() && e.right.is_empty() { 0.0 } else { 22.0 };
                let body = if e.size > 0.0 { e.size.clamp(20.0, 200.0) } else { 52.0 };
                head + body + if e.labels.is_empty() { 4.0 } else { 20.0 }
            }
            Tag::Image => 4.0 + if e.size > 0.0 { e.size.clamp(20.0, 400.0) } else { 140.0 },
            Tag::Input => 36.0,
            Tag::Switch => if e.sub.is_empty() { 34.0 } else { 44.0 },
            Tag::Slider => if e.text.is_empty() && e.right.is_empty() { 30.0 } else { 46.0 },
            Tag::Select => if e.text.is_empty() { 34.0 } else { 54.0 },
            Tag::Canvas => 4.0 + if e.size > 0.0 { e.size.clamp(20.0, 400.0) } else { 120.0 },
            _ => 9.0,
        };
        at.push((first + i, R::new(x, y, w, h)));
        y += h;
        i += 1;
    }
    close(&mut top, &mut y, cards);
    y
}
fn text_size(e: &El) -> f32 { if e.size > 0.0 { e.size.clamp(9.0, 40.0) } else { 12.5 } }
fn cell_h(s: &[El]) -> f32 {
    let any = |f: &dyn Fn(&El) -> bool, h: f32| if s.iter().any(f) { h } else { 0.0 };
    let ring = any(&|e| e.pct().is_some(), 50.0);
    let h = ring + any(&|e| !e.text.is_empty(), 17.0) + any(&|e| e.icon != 0 || e.wx.is_some(), 26.0) + any(&|e| !e.right.is_empty(), 19.0) + any(&|e| !e.sub.is_empty(), 14.0);
    h + 10.0
}

impl App {
    pub fn open_panel(&mut self, id: &str, at: At) {
        // 倒计时先走到现在，第一帧就是对的
        self.plugins.view(id);
        self.toggle(Kind::Panel(id.into()), at);
        if self.panel_id().is_none() { return; }
        self.plugins.show(id);
        self.plug_tick();
        self.panel_tick();
    }
    pub fn panel_id(&self) -> Option<String> { match &self.pop { Some(Popup { kind: Kind::Panel(id), .. }) => Some(id.clone()), _ => None } }
    /// 内容变了或到时间了：重算变量并重绘；没有变量就不留定时器
    pub fn panel_tick(&mut self) {
        let Some(id) = self.panel_id() else { return self.untimer(T_PANEL) };
        if !self.plugins.list.iter().any(|p| p.id == id && p.on) { self.untimer(T_PANEL); return self.close_pop(); }
        match self.plugins.view(&id) { Some(ms) => self.timer(T_PANEL, ms), None => self.untimer(T_PANEL) }
        self.draw_pop();
        // 有输入框才加载输入法
        let typing = self.panel_input().is_some();
        if let Some(p) = self.pop.as_mut().filter(|p| typing && p.focus.is_none()) {
            p.focus = Some("ime".into());
            unsafe { let _ = windows::Win32::UI::Input::Ime::ImmAssociateContextEx(p.surf.hwnd, Default::default(), windows::Win32::UI::Input::Ime::IACE_DEFAULT); }
        }
        self.apps_focus();
    }
    /// 输入框回车时执行的动作
    pub fn panel_input(&self) -> Option<String> {
        let id = self.panel_id()?;
        self.plugins.list.iter().find(|p| p.id == id)?.els().iter().find(|e| e.tag == Tag::Input).map(|e| e.act.clone())
    }
    /// 实时输入框的动作名（仅看首个 Input，与渲染一致；存在即启用 live 输入与键盘导航）
    pub fn panel_input_live(&self) -> Option<String> {
        let id = self.panel_id()?;
        self.plugins.list.iter().find(|p| p.id == id)?.els().iter().find(|e| e.tag == Tag::Input).filter(|e| e.live).map(|e| e.act.clone())
    }
    /// 显式选行与预览模式的选行变更动作名（仅看首个 live Input）
    pub fn panel_sel_act(&self) -> Option<String> {
        let id = self.panel_id()?;
        self.plugins.list.iter().find(|p| p.id == id)?.els().iter().find(|e| e.tag == Tag::Input).filter(|e| e.live && !e.sel_act.is_empty()).map(|e| e.sel_act.clone())
    }
    /// 输入框自定义 Esc 动作名（仅看首个 live Input，存在时优先于清空输入与关闭面板）
    pub fn panel_esc_act(&self) -> Option<String> {
        let id = self.panel_id()?;
        self.plugins.list.iter().find(|p| p.id == id)?.els().iter().find(|e| e.tag == Tag::Input).filter(|e| e.live && !e.esc_act.is_empty()).map(|e| e.esc_act.clone())
    }
    /// 排队防抖发送实时输入事件
    pub fn panel_input_queue(&mut self) {
        let (Some(id), Some(act), Some(p)) = (self.panel_id(), self.panel_input_live(), self.pop.as_ref()) else { return };
        let q = p.query.clone();
        self.panel_in = Some((id, act, q));
        self.timer(T_PANEL_IN, 90);
    }
    pub fn panel_input_flush(&mut self) {
        self.untimer(T_PANEL_IN);
        // 等得太久：插件可能不打算更新面板，不再拦着回车
        let Some((id, act, q)) = self.panel_in.take() else { if self.panel_wait.take().is_some() { self.draw_pop(); } return };
        if self.panel_id().as_deref() == Some(id.as_str()) { self.panel_send(&id, &act, &q); }
    }
    pub fn panel_input_send_now(&mut self) {
        self.untimer(T_PANEL_IN);
        self.panel_in = None;
        let (Some(id), Some(act), Some(p)) = (self.panel_id(), self.panel_input_live(), self.pop.as_ref()) else { return };
        let q = p.query.clone();
        self.panel_send(&id, &act, &q);
    }
    fn panel_send(&mut self, id: &str, act: &str, q: &str) {
        // 只多了空格不算换了搜索词，插件多半不会更新面板
        if q.trim() != self.panel_sent {
            self.panel_sent = q.trim().into();
            self.panel_wait = self.panel_rev(id);
        }
        if self.panel_wait.is_some() { self.timer(T_PANEL_IN, PANEL_WAIT); }
        self.plugins.live_input(id, act, q);
    }
    fn panel_rev(&self, id: &str) -> Option<u32> { self.plugins.list.iter().find(|p| p.id == id).map(|p| p.ui_rev) }
    /// 列表还是上一次搜索的：没有特意选中哪一行时，回车和复制不能用它
    pub fn panel_stale(&self) -> bool {
        self.panel_in.is_some() || self.panel_wait.is_some() && self.panel_id().is_some_and(|id| self.panel_rev(&id) == self.panel_wait)
    }
    /// 面板关掉或换成别的：没发的输入不要了
    pub fn panel_forget(&mut self) {
        self.untimer(T_PANEL_IN);
        (self.panel_in, self.panel_wait) = (None, None);
        self.panel_sent.clear();
        self.panel_nav.borrow_mut().clear();
        crate::popup::clear_space_ate();
    }
    pub fn panel_act(&mut self, act: &str) {
        let Some(id) = self.panel_id() else { return };
        let live = self.panel_input_live().is_some();
        let sent = !live && self.panel_input().is_some_and(|a| a == act);
        let Some(p) = &mut self.pop else { return };
        let t = if sent { std::mem::take(&mut p.query) } else { p.query.clone() };
        self.plugins.act(self.ctl, &id, act, t.trim());
        self.draw_pop();
    }
    /// 开关、分段、滑块、画布：带着新的值告诉插件，不动输入框里的字
    pub fn panel_set(&mut self, act: &str, v: &str) { self.panel_set_ex(act, v, true); }
    pub fn panel_set_ex(&mut self, act: &str, v: &str, redraw: bool) {
        let Some(id) = self.panel_id() else { return };
        self.plugins.act(self.ctl, &id, act, v);
        if redraw { self.draw_pop(); }
    }
    fn panel_slider(&self, act: &str) -> Option<(String, &El)> {
        let id = self.panel_id()?;
        let e = self.plugins.list.iter().find(|p| p.id == id)?.els().iter().find(|e| e.tag == Tag::Slider && e.act == act)?;
        Some((id, e))
    }
    /// 拖着滑块：画面马上跟着；JS 插件顺便知道，约 100 毫秒一次
    pub fn panel_slide(&mut self, act: &str, k: f32) {
        let Some((id, v, t)) = self.panel_slider(act).map(|(id, e)| { let v = e.snap(k); (id, v, e.show(v)) }) else { return };
        let quick = self.plugins.quick(&id);
        let Some(p) = &mut self.pop else { return };
        p.slid = Some(v);
        if quick && p.sent.as_ref().is_none_or(|s| s.1 != t && s.0.elapsed().as_millis() >= 100) {
            p.sent = Some((std::time::Instant::now(), t.clone()));
            self.plugins.act(self.ctl, &id, act, &t);
        }
    }
    /// 松手：停在这里，把最后的值告诉插件
    pub fn panel_slid(&mut self, act: &str) {
        let Some(p) = &mut self.pop else { return };
        p.sent = None;
        let Some(v) = p.slid.take() else { return self.draw_pop() };
        let Some((id, t)) = self.panel_slider(act).map(|(id, e)| (id, e.show(v))) else { return self.draw_pop() };
        self.plugins.slid(&id, act, v);
        self.panel_set(act, &t);
    }

    pub fn panel(&self, g: &Gfx, p: &Popup, id: &str, hits: &mut Vec<(R, Act)>) -> (f32, f32, f32) {
        let Some(q) = self.plugins.list.iter().find(|p| p.id == id) else { return (280.0, 60.0, 0.0) };
        let v = q.els();
        let [el, _, er, _] = self.edges();
        let sw = (self.screen.right - self.screen.left - el - er) as f32 / self.scale;
        let w = q.width.min((sw - 2.0 * M - 16.0).max(40.0));
        let (x0, cw) = (M + 10.0, w - 20.0);
        let (fg, fg2) = (g.fg(), g.fg2());
        if v.is_empty() {
            let (t, c) = if !q.err.is_empty() { (q.err.as_str(), rgba(0xFF9F0A, 1.0)) } else if q.waiting() { (t!("panel.loading"), fg2) } else { (t!("panel.empty"), fg2) };
            g.text(&q.name, R::new(x0 + 6.0, M + 10.0, cw - 12.0, 22.0), 14.0, true, Al::L, fg);
            let l = wrap(g, t, 12.0, cw - 12.0, 4);
            for (i, t) in l.iter().enumerate() { g.text(t, R::new(x0 + 6.0, M + 36.0 + i as f32 * 18.0, cw - 8.0, 18.0), 12.0, false, Al::L, c); }
            return (w, 48.0 + l.len() as f32 * 18.0, 0.0);
        }
        let l = lay(v, x0, cw, |e, w| wrap(g, &e.text, text_size(e), w, 12).len());
        let note = if q.err.is_empty() { 0.0 } else { 20.0 };
        let full = l.h + 20.0 + note;
        let sh = (self.screen.bottom - self.screen.top) as f32 / self.scale;
        let h = full.min((sh * 0.74).round());
        let max = full - h;
        let view = R::new(M, M + 1.0, w, h - 2.0);
        let dy = M + 10.0 - p.scroll.clamp(0.0, max);
        let shift = |r: R| R { y: r.y + dy, ..r };
        let seen = |r: R| r.y + r.h > view.y && r.y < view.y + view.h;
        let over = |r: R| view.has(p.mouse.0, p.mouse.1) && r.has(p.mouse.0, p.mouse.1);
        g.clip(Some(view));
        for r in &l.cards { let r = shift(*r); if seen(r) { g.fill(r, g.soft(12.0), g.card()); } }
        // 滚出去的部分点不到
        let inside = |hits: &mut Vec<(R, Act)>, r: R, a: Act| { let (a0, a1) = (r.y.max(view.y), (r.y + r.h).min(view.y + view.h)); if a1 > a0 { hits.push((R { y: a0, h: a1 - a0, ..r }, a)); } };
        let live_panel = v.iter().find(|e| e.tag == Tag::Input).is_some_and(|e| e.live);
        let opt_sel = v.iter().find(|e| e.tag == Tag::Input).is_some_and(|e| e.live && !e.sel_act.is_empty());
        let pending = self.panel_stale();
        let mut nav = self.panel_nav.borrow_mut();
        nav.clear();
        let mut typed = false;
        for (i, r) in &l.at {
            let (e, base_r) = (&v[*i], *r);
            let r = shift(base_r);
            let row_nav = if live_panel && e.tag == Tag::Row {
                e.click().map(|act| {
                    let idx = nav.len();
                    let preview = (!e.preview_act.is_empty()).then(|| Act::Ui(e.preview_act.clone()));
                    nav.push(PanelNav { act, aux: e.aux(), preview, copy: e.copy.clone(), y_top: base_r.y, y_bot: base_r.y + base_r.h });
                    idx
                })
            } else { None };
            if !seen(r) { continue; }
            let kb = row_nav.is_some_and(|idx| p.sel == idx + 1 || !opt_sel && !pending && p.sel == 0 && idx == 0);
            let ink = e.color.map(|c| rgba(c, 1.0)).unwrap_or(if e.dim { fg2 } else { fg });
            let tone = e.color.map(|c| rgba(c, 1.0)).unwrap_or(g.accent);
            let icon = |q: R, size: f32, c: C| match e.wx { Some((code, day)) => crate::weather::icon(g, q, &crate::weather::Now { temp: 0, code, day }, if g.lit() { rgba(0xF2F4F8, 1.0) } else { rgba(0x8E98A8, 1.0) }), None if e.icon != 0 => g.glyph(e.icon, q, size, c), _ => {} };
            let has = e.icon != 0 || e.wx.is_some();
            let mut hit = r;
            if e.live() && (over(r) || kb) && matches!(e.tag, Tag::Row | Tag::Big | Tag::Bar | Tag::Image) {
                hit = R::new(r.x - 6.0, r.y, r.w + 12.0, r.h);
                g.fill(hit, 7.0, g.hover());
                if kb { g.stroke(hit.inset(0.8), 7.0, g.accent, 1.4); }
            }
            let mut aux_r: Option<R> = None;
            match e.tag {
                Tag::Title => {
                    let k = if has { icon(R::new(r.x, r.y + 3.0, 18.0, 18.0), 14.0, tone); 24.0 } else { 0.0 };
                    let rw = if e.right.is_empty() { 0.0 } else { g.width(&e.right, 11.5, false).min(r.w * 0.6) + 10.0 };
                    g.text(&e.text, R::new(r.x + k, r.y, r.w - k - rw, r.h), 14.0, true, Al::L, ink);
                    if e.live() && over(r) { g.fill(R::new(r.x + r.w - rw - 2.0, r.y + 1.0, rw + 6.0, 22.0), 11.0, g.hover()); }
                    g.text(&e.right, R::new(r.x + r.w - rw, r.y, rw, r.h), 11.5, false, Al::R, fg2);
                }
                Tag::Big => {
                    let k = if has { icon(R::new(r.x, r.y + 5.0, 40.0, 40.0), 32.0, tone); 50.0 } else { 0.0 };
                    let tw = g.width(&e.text, 30.0, true) + 2.0;
                    g.text(&e.text, R::new(r.x + k, r.y, r.w - k, r.h), 30.0, true, Al::L, ink);
                    g.text(&e.sub, R::new(r.x + k + tw + 8.0, r.y + 18.0, (r.w - k - tw - 8.0).max(0.0), 22.0), 12.5, false, Al::L, fg2);
                    g.text(&e.right, R::new(r.x + r.w * 0.45, r.y + 4.0, r.w * 0.55, 18.0), 12.0, false, Al::R, fg2);
                }
                Tag::Text => {
                    let n = text_size(e);
                    for (k, t) in wrap(g, &e.text, n, r.w, 12).iter().enumerate() { g.text(t, R::new(r.x, r.y + 1.0 + k as f32 * (n + 6.0), r.w + 4.0, n + 6.0), n, e.bold, Al::L, ink); }
                }
                Tag::Row => {
                    let mut k = 0.0;
                    if let Some(on) = e.on {
                        let (cx, cy) = (r.x + 9.0, r.y + r.h / 2.0);
                        if on { g.circle(cx, cy, 8.5, tone); g.glyph(0xE73E, R::new(cx - 9.0, cy - 9.0, 18.0, 18.0), 9.5, rgba(0xFFFFFF, 1.0)); } else { g.stroke(R::new(cx - 8.0, cy - 8.0, 16.0, 16.0), 8.0, fg2, 1.3); }
                        k = 28.0;
                    }
                    if has { icon(R::new(r.x + k, r.y + r.h / 2.0 - 10.0, 20.0, 20.0), 14.0, if e.color.is_some() { ink } else { fg }); k += 28.0; }
                    let aw = if e.aux_icon != 0 && e.aux().is_some() { 30.0 } else { 0.0 };
                    let rw = if e.right.is_empty() { 0.0 } else { g.width(&e.right, 12.0, false).min((r.w - aw) * 0.6) + 8.0 };
                    let th = if e.sub.is_empty() { r.h } else { 22.0 };
                    let ty = if e.sub.is_empty() { r.y } else { r.y + 3.0 };
                    g.text(&e.text, R::new(r.x + k, ty, (r.w - k - rw - aw).max(0.0), th), 12.5, e.bold, Al::L, ink);
                    g.text(&e.sub, R::new(r.x + k, r.y + 22.0, (r.w - k - rw - aw).max(0.0), 16.0), 11.0, false, Al::L, fg2);
                    g.text(&e.right, R::new(r.x + r.w - aw - rw, r.y, rw, r.h), 12.0, false, Al::R, fg2);
                    if aw > 0.0 {
                        let b = R::new(r.x + r.w - 26.0, r.y + r.h / 2.0 - 12.0, 24.0, 24.0);
                        if over(b) { g.fill(b, 6.0, g.hover()); }
                        g.glyph(e.aux_icon, b, 12.5, if over(b) { fg } else { fg2 });
                        aux_r = Some(b);
                    }
                }
                Tag::Bar => {
                    g.text(&e.text, R::new(r.x, r.y + 2.0, r.w * 0.6, 18.0), 12.0, false, Al::L, if e.dim { fg2 } else { fg });
                    let pc = e.pct().unwrap_or(0.0);
                    g.text(&if e.right.is_empty() { format!("{pc:.0}%") } else { e.right.clone() }, R::new(r.x + r.w * 0.4, r.y + 2.0, r.w * 0.6, 18.0), 11.5, false, Al::R, fg2);
                    let q = R::new(r.x, r.y + 22.0, r.w, 5.0);
                    g.fill(q, 2.5, g.track());
                    if pc > 0.0 { g.fill(R { w: (q.w * pc / 100.0).max(5.0), ..q }, 2.5, tone); }
                }
                Tag::Chart => {
                    let mut y = r.y;
                    if !(e.text.is_empty() && e.right.is_empty()) {
                        g.text(&e.text, R::new(r.x, y + 1.0, r.w * 0.6, 18.0), 12.0, false, Al::L, fg2);
                        g.text(&e.right, R::new(r.x + r.w * 0.4, y + 1.0, r.w * 0.6, 18.0), 12.0, false, Al::R, fg);
                        y += 22.0;
                    }
                    let low = if e.labels.is_empty() { 4.0 } else { 20.0 };
                    let ph = r.y + r.h - low - y;
                    let (lo, hi) = e.data.iter().fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
                    // 默认从 0 画起；有负数或写了 fit 时按最小到最大缩放
                    let base = if e.fit || lo < 0.0 { lo - (hi - lo).max(1.0) * 0.18 } else { 0.0 };
                    let span = (hi - base).max(1e-6);
                    let n = e.data.len().max(1) as f32;
                    let step = r.w / n;
                    let bw = (step * 0.62).clamp(1.0, 18.0);
                    for (k, d) in e.data.iter().enumerate() {
                        let bh = (ph * (d - base) / span).max(2.0);
                        let cx = r.x + (k as f32 + 0.5) * step;
                        let q = R::new(cx - bw / 2.0, y + ph - bh, bw, bh);
                        g.fill(q, (bw / 2.0).min(4.0).min(bh / 2.0), tone);
                    }
                    let ln = e.labels.len().max(1) as f32;
                    for (k, t) in e.labels.iter().enumerate() { g.text(t, R::new(r.x + k as f32 * r.w / ln - 6.0, y + ph + 2.0, r.w / ln + 12.0, 15.0), 10.0, false, Al::C, fg2); }
                }
                Tag::Button => {
                    let main = e.on == Some(true);
                    g.fill(r, 14.0, if main { tone } else { g.track() });
                    if over(r) { g.fill(r, 14.0, g.hover()); }
                    let c = if main { rgba(0xFFFFFF, 1.0) } else { ink };
                    let tw = g.width(&e.text, 12.0, false).min(r.w - 12.0);
                    let k = if has { 20.0 } else { 0.0 };
                    let x = r.x + (r.w - tw - if e.text.is_empty() { k - 4.0 } else { k }) / 2.0;
                    icon(R::new(x, r.y + 6.0, 16.0, 16.0), 12.0, c);
                    g.text(&e.text, R::new(x + k, r.y, tw + 3.0, r.h), 12.0, false, Al::L, c);
                }
                Tag::Cell => {
                    let on = e.on == Some(true);
                    let q = R::new(r.x + 2.0, r.y + 1.0, r.w - 4.0, r.h - 2.0);
                    if on { g.fill(q, 9.0, tone); } else if e.live() && over(r) { g.fill(q, 9.0, g.hover()); }
                    let (c, c2) = if on { (rgba(0xFFFFFF, 1.0), rgba(0xFFFFFF, 0.82)) } else { (ink, fg2) };
                    let mut y = r.y + 5.0;
                    let mut put = |t: &str, h: f32, n: f32, b: bool, c: C| { if !t.is_empty() { g.text(t, R::new(r.x, y, r.w, h), n, b, Al::C, c); y += h; } };
                    if let Some(v) = e.pct() {
                        g.ring(r.x + r.w / 2.0, r.y + 28.0, 20.0, 5.0, 1.0, g.track());
                        if v > 0.0 { g.ring(r.x + r.w / 2.0, r.y + 28.0, 20.0, 5.0, v / 100.0, tone); }
                        g.text(&format!("{v:.0}"), R::new(r.x, r.y + 18.0, r.w, 20.0), 12.5, true, Al::C, fg);
                        put(" ", 50.0, 10.0, false, c);
                    }
                    put(&e.text, 17.0, 12.0, e.bold, c);
                    if has { let q = R::new(r.x + r.w / 2.0 - 11.0, y + 2.0, 22.0, 22.0); icon(q, 17.0, c); y += 26.0; }
                    let mut put = |t: &str, h: f32, n: f32, b: bool, c: C| { if !t.is_empty() { g.text(t, R::new(r.x, y, r.w, h), n, b, Al::C, c); y += h; } };
                    put(&e.right, 19.0, 13.0, true, c);
                    put(&e.sub, 14.0, 10.0, false, c2);
                }
                Tag::Image => {
                    let q = R { h: r.h - 4.0, ..r };
                    let f = Some(&e.text).filter(|t| name_ok(t)).and_then(|t| [crate::plugin::data_dir(id), q_dir(self, id)].into_iter().map(|d| d.join(t)).find(|f| f.is_file()));
                    match f.and_then(|f| self.icons.pic(&f.to_string_lossy(), (r.w * self.scale) as i32)) { Some(b) => g.image_wide(&b, q, 8.0), None => g.fill(q, 8.0, g.track()) }
                }
                Tag::Input if !typed => {
                    typed = true;
                    let q = R::new(r.x, r.y + 3.0, r.w, 30.0);
                    g.fill(q, 9.0, g.track());
                    let lead = if e.icon != 0 { g.glyph(e.icon, R::new(q.x + 8.0, q.y, 18.0, q.h), 13.0, fg2); 22.0 } else { 0.0 };
                    let tx = q.x + 10.0 + lead;
                    let tw = g.width(&p.query, 12.5, false);
                    let room = (q.w - 22.0 - lead).max(20.0);
                    // 太长时显示末尾
                    let mut t = &p.query[..];
                    if tw > room { for (k, _) in p.query.char_indices() { t = &p.query[k..]; if g.width(t, 12.5, false) <= room { break; } } }
                    if p.sel_all && !t.is_empty() { g.fill(R::new(tx - 2.0, q.y + 5.0, tw.min(room) + 4.0, 20.0), 4.0, rgba(0x0A84FF, 0.28)); }
                    if t.is_empty() { g.text(&e.text, R::new(tx + 2.0, q.y, room, q.h), 12.5, false, Al::L, fg2); }
                    g.text(t, R::new(tx, q.y, room + 4.0, q.h), 12.5, false, Al::L, fg);
                    let cx = tx + if t.is_empty() { 0.0 } else { tw.min(room) + 1.0 };
                    g.fill(R::new(cx, q.y + 7.0, 1.5, 16.0), 0.0, g.accent);
                    self.caret.set((cx, q.y + 6.0));
                }
                Tag::Line => g.fill(R::new(r.x, r.y + 4.0, r.w, 1.0), 0.0, g.line()),
                Tag::Switch => {
                    let mut k = 0.0;
                    if has { icon(R::new(r.x, r.y + r.h / 2.0 - 10.0, 20.0, 20.0), 14.0, if e.color.is_some() { ink } else { fg }); k = 28.0; }
                    let (tw, plain) = ((r.w - k - 50.0).max(0.0), e.sub.is_empty());
                    g.text(&e.text, R::new(r.x + k, if plain { r.y } else { r.y + 4.0 }, tw, if plain { r.h } else { 20.0 }), 12.5, e.bold, Al::L, if e.dim { fg2 } else { fg });
                    g.text(&e.sub, R::new(r.x + k, r.y + 23.0, tw, 16.0), 11.0, false, Al::L, fg2);
                    let on = e.on == Some(true);
                    let b = R::new(r.x + r.w - 38.0, r.y + r.h / 2.0 - 10.0, 38.0, 20.0);
                    g.fill(b, 10.0, if on { tone } else { g.track() });
                    g.knob(R::new(b.x + if on { 14.0 } else { 2.0 }, b.y + 2.0, 22.0, 16.0));
                    if !e.act.is_empty() { inside(hits, r, Act::UiSet(e.act.clone(), if on { "0" } else { "1" }.into())); }
                }
                Tag::Slider => {
                    let held = p.slid.filter(|_| matches!(&p.drag, Some((_, Act::UiSlide(k))) if *k == e.act));
                    let v = held.unwrap_or_else(|| e.num());
                    let head = if r.h > 40.0 { 18.0 } else { 0.0 };
                    if head > 0.0 {
                        let t = e.tail(v);
                        let rw = (g.width(&t, 11.5, false) + 4.0).min(r.w * 0.6);
                        g.text(&e.text, R::new(r.x, r.y + 2.0, r.w - rw - 6.0, 18.0), 12.0, false, Al::L, if e.dim { fg2 } else { fg });
                        g.text(&t, R::new(r.x + r.w - rw, r.y + 2.0, rw, 18.0), 11.5, false, Al::R, fg2);
                    }
                    let ((lo, hi), mut h) = (e.range(), vec![]);
                    slider(g, &mut h, r.x, r.y + head + 2.0, r.w, (v - lo) / (hi - lo), e.icon, Act::UiSlide(e.act.clone()));
                    if !e.act.is_empty() { for (q, a) in h { inside(hits, q, a); } }
                }
                Tag::Select if e.drop => {
                    g.fill(r, 14.0, g.track());
                    if over(r) { g.fill(r, 14.0, g.hover()); }
                    let mut x = r.x + 10.0;
                    if has { icon(R::new(x, r.y + 6.0, 16.0, 16.0), 11.5, fg2); x += 20.0; }
                    let room = (r.x + r.w - 22.0 - x).max(0.0);
                    let pre = if e.text.is_empty() { String::new() } else { format!("{}: ", e.text) };
                    let pw = if pre.is_empty() { 0.0 } else { g.width(&pre, 11.5, false).min(room * 0.55) };
                    if pw > 0.0 { g.text(&pre, R::new(x, r.y, pw + 2.0, r.h), 11.5, false, Al::L, fg2); }
                    let val = if e.value.is_empty() { "" } else { &e.value };
                    if room > pw { g.text(val, R::new(x + pw, r.y, room - pw, r.h), 11.5, true, Al::L, fg); }
                    g.glyph(0xE70D, R::new(r.x + r.w - 20.0, r.y, 14.0, r.h), 8.5, fg2);
                    if !e.act.is_empty() && !e.labels.is_empty() {
                        inside(hits, r, Act::UiDrop(e.act.clone(), e.labels.clone(), val.into()));
                    }
                }
                Tag::Select => {
                    let head = if e.text.is_empty() { 0.0 } else { 20.0 };
                    g.text(&e.text, R::new(r.x, r.y + 2.0, r.w, 18.0), 12.0, false, Al::L, if e.dim { fg2 } else { fg });
                    let q = R::new(r.x, r.y + head + 4.0, r.w, 26.0);
                    g.fill(q, 13.0, g.track());
                    // 按文字长短分配宽度，长选项不会被截断；实在放不下就平均分
                    let mut ws: Vec<f32> = e.labels.iter().map(|t| g.width(t, 12.0, false) + 14.0).collect();
                    let (n, sum) = (ws.len().max(1) as f32, ws.iter().sum::<f32>());
                    for w in &mut ws { *w = if sum > q.w { q.w / n } else { *w + (q.w - sum) / n }; }
                    let mut x = q.x;
                    for (t, w) in e.labels.iter().zip(ws) {
                        let b = R::new(x, q.y, w, q.h);
                        let on = *t == e.value;
                        if on { g.knob(b.inset(2.0)); } else if over(b) { g.fill(b.inset(2.0), 11.0, g.hover()); }
                        g.text(t, b.inset(3.0), 12.0, false, Al::C, if on { g.on_knob() } else { fg });
                        if !e.act.is_empty() { inside(hits, b, Act::UiSet(e.act.clone(), t.clone())); }
                        x += w;
                    }
                }
                Tag::Canvas => {
                    let q = R { h: r.h - 4.0, ..r };
                    let k = if e.w > 0.0 { q.w / e.w } else { 1.0 };
                    let dir = q_dir(self, id);
                    crate::canvas::draw(g, q, k, self.scale, &e.draw, |f, sz| pic_file(id, &dir, f).and_then(|p| self.icons.pic(&p.to_string_lossy(), sz)));
                    if !e.act.is_empty() { inside(hits, q, Act::UiAt(e.act.clone(), q, k)); }
                }
                Tag::Input | Tag::Gap | Tag::Isle | Tag::Columns | Tag::Col | Tag::End => {}
            }
            if let Some(a) = e.click().filter(|_| !matches!(e.tag, Tag::Input | Tag::Switch | Tag::Slider | Tag::Select | Tag::Canvas | Tag::Columns | Tag::Col | Tag::End)) {
                let row_w = aux_r.map_or(hit.w, |b| (b.x - hit.x - 2.0).max(0.0));
                let (a0, a1) = (hit.y.max(view.y), (hit.y + hit.h).min(view.y + view.h));
                if a1 > a0 && row_w > 0.0 { hits.push((R { y: a0, h: a1 - a0, w: row_w, ..hit }, a)); }
            }
            if let (Some(b), Some(aux)) = (aux_r, e.aux()) { inside(hits, b, aux); }
        }
        drop(nav);
        if note > 0.0 { g.text(&q.err, R::new(x0 + 4.0, dy + l.h + 6.0, cw - 8.0, 18.0), 11.0, false, Al::L, rgba(0xFF9F0A, 1.0)); }
        g.clip(None);
        // 动作执行中：顶边一条细线
        if q.waiting() { g.fill(R::new(M + w / 2.0 - 18.0, M + 4.0, 36.0, 2.5), 1.2, g.accent); }
        if max > 0.0 { let k = h * h / full; g.fill(R::new(M + w - 5.0, M + 6.0 + (h - 12.0 - k) * p.scroll / max, 3.0, k), 1.5, g.hover()); }
        (w, h, max)
    }
}
fn q_dir(a: &App, id: &str) -> std::path::PathBuf { a.plugins.list.iter().find(|p| p.id == id).map(|p| p.dir.clone()).unwrap_or_default() }

/// 按宽度折行，最多 max 行，放不下时末尾加省略号
pub fn wrap(g: &Gfx, s: &str, size: f32, w: f32, max: usize) -> Vec<String> { fold(s, w, max, |t| g.width(t, size, false)) }
fn fold(s: &str, w: f32, max: usize, width: impl Fn(&str) -> f32) -> Vec<String> {
    // 英文单词、数字、网址这类连着写的字；中日韩文字可以在任意处断开
    let word = |c: char| !c.is_whitespace() && (c as u32) < 0x2E80;
    let mut v = vec![String::new()];
    for c in s.trim_end().chars() {
        let n = v.len();
        let l = v.last_mut().unwrap();
        if n > 1 && l.is_empty() && c.is_whitespace() { continue; }
        l.push(c);
        if width(l) <= w { continue; }
        l.pop();
        if n == max { l.pop(); l.truncate(l.trim_end().len()); l.push('…'); break; }
        if c.is_whitespace() { v.push(String::new()); continue; }
        // 单词没写完、标点不放在行首：把前面连着的一起带到下一行；整行就是一个长单词时只能从中间断
        let mark = "，。、；：！？）」』”’…》,.;:!?)".contains(c);
        let mut k = if word(c) || mark { l.len() - l.trim_end_matches(word).len() } else { 0 };
        if k == l.len() { k = 0; }
        if k == 0 && mark && l.chars().count() > 1 { k = l.chars().last().map_or(0, char::len_utf8); }
        let mut next = l.split_off(l.len() - k);
        l.truncate(l.trim_end().len());
        next.push(c);
        v.push(next);
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn folding() {
        let f = |s: &str, w: usize, max| fold(s, w as f32, max, |t| t.chars().count() as f32);
        assert_eq!(f("it is just text", 8, 9), ["it is", "just", "text"]);
        assert_eq!(f("one two ", 3, 9), ["one", "two"]);
        assert_eq!(f("打开 just 看看", 5, 9), ["打开", "just", "看看"]);
        assert_eq!(f("一二abc，三", 5, 9), ["一二", "abc，三"]);
        // 中文照旧随处断开，标点不在行首
        assert_eq!(f("一二三四，五", 4, 9), ["一二三", "四，五"]);
        // 比一行还长的单词从中间断，一个字都放不下也不会死循环
        assert_eq!(f("abcdefgh", 3, 9), ["abc", "def", "gh"]);
        assert_eq!(f("一二", 0, 9), ["", "一", "二"]);
        assert_eq!(f("one two three", 5, 2), ["one", "two…"]);
        assert_eq!(f("", 5, 2), [""]);
    }
    #[test]
    fn elements() {
        let e = el("row 买菜 | right=\"明天\" check=1 act=toggle:3 color=#FF0000").unwrap();
        assert_eq!((e.tag, e.text.as_str(), e.right.as_str(), e.on, e.act.as_str(), e.color), (Tag::Row, "买菜", "明天", Some(true), "toggle:3", Some(0xFF0000)));
        assert_eq!(el("row x | check=0").unwrap().on, Some(false));
        // 外部文字里的竖线不会变成选项
        let e = el("row 坏 | open=calc.exe | act=a").unwrap();
        assert_eq!((e.text.as_str(), e.open.as_str(), e.act.as_str()), ("坏 | open=calc.exe", "", "a"));
        assert_eq!(el("text a | b").unwrap().text, "a | b");
        let e = el("cell 周一 | icon=w63n").unwrap();
        assert_eq!((e.wx, e.icon), (Some((63, false)), 0));
        assert_eq!(el("chart | data=1,x,-2,NaN,3.5").unwrap().data, vec![1.0, -2.0, 3.5]);
        assert!(el("knob 以后才有").is_none() && el("").is_none());
        assert_eq!(parse("text a\n".repeat(500).lines()).len(), MAX);
    }
    #[test]
    fn controls() {
        let e = el("slider 时长 | min=5 max=60 step=5 value=25 right=\"25 分钟\" act=len").unwrap();
        assert_eq!((e.num(), e.snap(0.0), e.snap(0.5), e.snap(1.0)), (25.0, 5.0, 35.0, 60.0));
        assert_eq!((e.tail(25.0).as_str(), e.tail(30.0).as_str()), ("25 分钟", "30 分钟"));
        let mut e2 = e.clone();
        e2.slid(30.0);
        assert_eq!((e2.value.as_str(), e2.right.as_str()), ("30", "30 分钟"));
        // 小数、写反的范围、不能整除的一格、乱写的值
        let e = el("slider x | min=-1 max=1 step=0.1 value=abc").unwrap();
        assert_eq!((e.show(e.snap(0.5)).as_str(), e.show(0.3).as_str(), e.num()), ("0.0", "0.3", -1.0));
        let e = el("slider x | min=9 max=1 step=0").unwrap();
        assert!(e.range() == (9.0, 10.0) && e.snap(0.5) == 9.5);
        let e = el("slider x | max=10 step=4").unwrap();
        assert_eq!((e.snap(0.9), e.snap(1.0)), (8.0, 10.0));
        assert_eq!(el("select 单位 | options=\"天, 周,月\" value=周").unwrap().labels, ["天", "周", "月"]);
        assert_eq!(el("switch 提醒 | check=1 act=n").unwrap().on, Some(true));
        let e = el("canvas | size=80 w=100 act=hit draw=\"rect 0 0 10 10 4 #FF0000; text 0 0 9 9 9 l fg a, b\"").unwrap();
        assert_eq!((e.draw.len(), e.w, e.size), (2, 100.0, 80.0));
        // 新选项写在旧元素上还是原样显示
        assert_eq!(el("row a | min=3").unwrap().text, "a | min=3");
        let e = el("input s | live=1 sel_act=sel esc_act=esc").unwrap();
        assert_eq!((e.live, e.sel_act.as_str(), e.esc_act.as_str()), (true, "sel", "esc"));
        let r = el("row x | act=o preview_act=pv").unwrap();
        assert_eq!(r.preview_act, "pv");
        assert!(el("row x | sel_act=s esc_act=e").unwrap().sel_act.is_empty());
        assert!(el("row x | sel_act=s esc_act=e").unwrap().esc_act.is_empty());
        assert!(el("input x | preview_act=p").unwrap().preview_act.is_empty());
        // 显式选行模式下首尾经 0（未选行）循环；默认模式保持旧循环
        assert_eq!([0, 1, 2, 3].map(|s| step_nav(s, 3, true, true)), [1, 2, 3, 0]);
        assert_eq!([0, 1, 2, 3].map(|s| step_nav(s, 3, false, true)), [3, 0, 1, 2]);
        // 列表变短：不会指到不存在的行
        assert_eq!([step_nav(5, 2, false, true), step_nav(5, 2, true, true), step_nav(5, 2, false, false), step_nav(5, 2, true, false)], [1, 0, 1, 1]);
        assert_eq!([0, 1, 2, 3].map(|s| step_nav(s, 3, true, false)), [2, 2, 3, 1]);
        assert_eq!([0, 1, 2, 3].map(|s| step_nav(s, 3, false, false)), [3, 3, 1, 2]);
    }
    #[test]
    fn columns() {
        let tags = |s: &str| parse(s.lines()).iter().map(|e| e.tag).collect::<Vec<_>>();
        assert_eq!(tags("col\nend\nbutton a\nend\nbutton b"), [Tag::Button, Tag::Button]);
        assert_eq!(tags("columns\ntext a\ncolumns\ncol\ntext b\nend\ncol\ntext c\nend"), [Tag::Columns, Tag::Text, Tag::Text, Tag::Col, Tag::Text, Tag::End]);
        let v = parse("text 前\ncolumns | cols=2\nrow a\nrow b\ncol\ntitle 标题\nbutton c\nend\ntext 后".lines());
        let l = lay(&v, 10.0, 300.0, |_, _| 1);
        let at = |i: usize| l.at.iter().find(|a| a.0 == i).unwrap().1;
        // 两栏从同一高度开始，各占一半；后面的内容在较高的一栏下面
        assert!(at(2).x < 160.0 && at(5).x > 160.0 && at(6).x > 160.0 && at(2).w == at(6).w);
        assert!(at(8).y > at(3).y + at(3).h && at(8).y > at(6).y + at(6).h && at(8).w > at(2).w * 2.0);
        assert_eq!(l.cards.len(), 4);
        // 没写 end 到结尾；多出来的栏换行；空的也不出错
        let v = parse("columns | cols=2\nrow a\ncol\nrow b\ncol\nrow c".lines());
        let l = lay(&v, 0.0, 300.0, |_, _| 1);
        assert!(l.at[0].1.y == l.at[1].1.y && l.at[2].1.y > l.at[0].1.y && l.at[2].1.x == l.at[0].1.x);
        assert_eq!(lay(&parse(["columns"].into_iter()), 0.0, 100.0, |_, _| 1).h, 0.0);
    }
    #[test]
    fn images() { assert!(name_ok("a.png") && !name_ok("..\\a.png") && !name_ok("\\\\host\\a.png") && !name_ok("C:a.png") && !name_ok("a.exe")); }
    #[test]
    fn layout() {
        let v = parse("title 标题\nbutton a\nbutton b\ngap\ncell 1 | cols=7\ncell 2\ncell 3\ncell 4\ncell 5\ncell 6\ncell 7\ncell 8\ngap\ngap".lines());
        let l = lay(&v, 10.0, 300.0, |_, _| 1);
        assert_eq!((l.at.len(), l.cards.len()), (11, 2));
        // 按钮并排，第 8 个格子换行，都在卡片内
        assert!(l.at[1].1.y == l.at[2].1.y && l.at[10].1.y > l.at[9].1.y && l.at[10].1.x == l.at[3].1.x);
        assert!(l.at[3..].iter().all(|a| { let c = l.cards[1]; a.1.y >= c.y && a.1.y + a.1.h <= c.y + c.h && a.1.x >= c.x && a.1.x + a.1.w <= c.x + c.w + 0.01 }));
        assert_eq!(lay(&[], 0.0, 100.0, |_, _| 1).h, 0.0);
    }
}
