//! JS 插件：清单里写 js=main.js。所有 JS 插件跑在同一个子进程里（deskglaze.exe --plugin-host，见 jshost.rs），
//! 界面进程不加载脚本引擎；没有启用 JS 插件时没有这个子进程。双方每行一个 JSON，写法见 jshost.rs 开头。
//! 子进程是按不可信的对方来读的：长度有上限，字段逐个校验，没有权限的操作在这边再拦一次。
use crate::panel::{self, El};
use crate::plugin::Line;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::HSTRING;
use windows::Data::Json::*;
use windows::Win32::Foundation::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

/// 一行最长多少字节：200 个元素的面板约 20 KB
const LINE: u64 = 1 << 20;
/// 十分钟内子进程最多重启几次
const TRIES: usize = 3;
/// 没处理的消息最多攒多少条，疯狂输出的插件不会占满内存
pub(crate) const QUEUE: usize = 256;

/// 只有写了的部分才变
#[derive(Debug, Default, PartialEq)]
pub struct Out { pub bar: Option<Line>, pub sub: Option<String>, pub menu: Option<Vec<Line>>, pub ui: Option<Vec<El>>, pub isle: Option<Option<El>>, /** 控制中心里的内容 */ pub ctl: Option<Option<El>> }
#[derive(Debug, PartialEq)]
pub enum What { Out(Box<Out>), Note(String, String, u32), Open(String, String), /** 脚本回写自己的设置：(版本, 键, 值) */ Set(u32, String, String), /** 文本设置项的下拉建议：(版本, 键, [(显示名, 值)]) */ Hints(u32, String, Vec<(String, String)>), Log(String, String), Err(String), /** 搜索结果：第几次问的 */ Found(u32, Vec<crate::seek::Found>), /** 改一块图层 */ Layer(crate::layer::Put), /** 子进程没了 */ Dead }
#[derive(Debug, PartialEq)]
pub struct Msg { pub id: String, pub what: What }
/// 同一个子进程中也会重载、重置单个插件。版本和待收消息在同一把锁下更新。
#[derive(Default)]
struct Inbox {
    queue: Vec<(u32, Msg)>,
    rev: u32,
    fields: std::collections::HashMap<String, (u32, Vec<crate::plugin::Field>)>,
}
impl Inbox {
    fn register(&mut self, id: &str, fields: &[crate::plugin::Field]) -> u32 {
        self.forget(id);
        self.rev = self.rev.wrapping_add(1);
        self.fields.insert(id.into(), (self.rev, fields.to_vec()));
        self.rev
    }
    // 改设置不换版本，已排队的回写也要按新字段校验。
    fn set_fields(&mut self, id: &str, fields: &[crate::plugin::Field]) {
        let Some((_, cached)) = self.fields.get_mut(id) else { return };
        fields.clone_into(cached);
        self.queue.retain(|(_, m)| match &m.what {
            What::Set(_, k, v) if m.id == id => crate::plugin::check_write(fields, k, v).is_some(),
            What::Hints(_, k, _) if m.id == id => fields.iter().any(|f| f.key == *k && f.ctl == crate::plugin::Ctl::Text),
            _ => true,
        });
    }
    fn forget(&mut self, id: &str) {
        self.fields.remove(id);
        self.queue.retain(|(_, m)| m.id != id || !matches!(m.what, What::Set(..) | What::Hints(..)));
    }
    fn receive(&mut self, gen: u32, m: Msg) -> bool {
        match &m.what {
            What::Set(rev, k, v) => {
                let Some((current, fields)) = self.fields.get(&m.id) else { return false };
                // 先校验再合并，否则一个坏值会挤掉前一个合法值。
                if rev != current || crate::plugin::check_write(fields, k, v).is_none() { return false; }
            }
            What::Hints(rev, k, _) => {
                let Some((current, fields)) = self.fields.get(&m.id) else { return false };
                if rev != current || !fields.iter().any(|f| f.key == *k && f.ctl == crate::plugin::Ctl::Text) { return false; }
            }
            _ => {}
        }
        push(&mut self.queue, gen, m)
    }
}

/// 字符串写成 JSON
pub fn quote(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o += "\\\"",
            '\\' => o += "\\\\",
            c if (c as u32) < 0x20 || matches!(c, '\u{2028}' | '\u{2029}') => o += &format!("\\u{:04x}", c as u32),
            c => o.push(c),
        }
    }
    o + "\""
}
/// 一组字符串键值写成 JSON 对象
pub fn object<'a>(v: impl IntoIterator<Item = (&'a str, &'a str)>) -> String { format!("{{{}}}", v.into_iter().map(|(k, v)| format!("{}:{}", quote(k), quote(v))).collect::<Vec<_>>().join(",")) }

fn get(o: &JsonObject, k: &str) -> Option<IJsonValue> { o.GetNamedValue(&HSTRING::from(k)).ok()?.cast().ok() }
use windows::core::Interface;
/// 文字、数字、真假都写成文字，和 plugin.ini 里的写法一致；数组用逗号隔开
fn text(v: &IJsonValue) -> Option<String> {
    Some(match v.ValueType().ok()? {
        JsonValueType::String => v.GetString().ok()?.to_string(),
        JsonValueType::Number => v.GetNumber().ok()?.to_string(),
        JsonValueType::Boolean => (v.GetBoolean().ok()? as u8).to_string(),
        JsonValueType::Array => {
            let a = v.GetArray().ok()?;
            let one = |i| a.GetStringAt(i).map(|s| s.to_string().replace(',', "，")).or_else(|_| a.GetNumberAt(i).map(|n| n.to_string())).ok();
            (0..a.Size().ok()?.min(60)).filter_map(one).collect::<Vec<_>>().join(",")
        }
        _ => return None,
    })
}
fn word(o: &JsonObject, k: &str) -> String { get(o, k).and_then(|v| text(&v)).unwrap_or_default() }
fn list(v: &IJsonValue, max: usize) -> Vec<JsonObject> { v.GetArray().map(|a| (0..a.Size().unwrap_or(0)).filter_map(|i| a.GetObjectAt(i).ok()).take(max).collect()).unwrap_or_default() }

const KEYS: [&str; 35] = ["right", "sub", "value", "icon", "color", "open", "args", "act", "check", "dim", "bold", "fit", "size", "cols", "data", "labels", "level", "refresh", "min", "max", "step", "options", "w", "draw", "bare", "live", "aux_icon", "aux_act", "aux_open", "aux_args", "copy", "drop", "preview_act", "sel_act", "esc_act"];
/// 画布的指令：一整段，或一条一个的数组。数组里的分号换成全角，一条不会变成两条
fn ops(v: &IJsonValue) -> Option<String> {
    let Ok(a) = v.GetArray() else { return text(v) };
    Some((0..a.Size().ok()?.min(crate::canvas::MAX as u32)).filter_map(|i| Some(a.GetStringAt(i).ok()?.to_string().replace(';', "；"))).collect::<Vec<_>>().join(";"))
}
/// 面板内容。{tag:'columns', items:[[…],[…]]} 摊平成和文字写法一样的 columns … col … end
fn els(v: &IJsonValue) -> Vec<El> {
    let one = |o: &JsonObject| Some(el(o, panel::tag(&word(o, "tag"))?));
    let mut out = vec![];
    for o in list(v, panel::MAX) {
        out.extend(one(&o));
        let Some(a) = get(&o, "items").filter(|_| word(&o, "tag") == "columns").and_then(|v| v.GetArray().ok()) else { continue };
        for i in 0..a.Size().unwrap_or(0).min(panel::MAX as u32) {
            let Ok(c) = a.GetArrayAt(i) else { continue };
            if i > 0 { out.push(panel::blank(panel::Tag::Col, "")); }
            for j in 0..c.Size().unwrap_or(0).min(panel::MAX as u32) { if let Ok(o) = c.GetObjectAt(j) { out.extend(one(&o).filter(|e| !matches!(e.tag, panel::Tag::Columns | panel::Tag::Col | panel::Tag::End))); } }
            if out.len() > panel::MAX { break; }
        }
        out.push(panel::blank(panel::Tag::End, ""));
        if out.len() > panel::MAX { break; }
    }
    out.truncate(panel::MAX);
    panel::tidy(out)
}
/// 元素的选项和 plugin.ini 里同名同义，由 panel.rs 逐个校验；不认识的键略过，旧版本也能显示新插件
fn el(o: &JsonObject, tag: panel::Tag) -> El {
    let mut e = panel::blank(tag, &word(o, "text"));
    for k in KEYS {
        let Some(v) = get(o, k).and_then(|v| if k == "draw" { ops(&v) } else { text(&v) }) else { continue };
        // 开关类的写 false 等于没写
        if matches!(k, "dim" | "bold" | "fit" | "refresh" | "bare" | "live" | "drop") && v != "1" { continue; }
        panel::opt(&mut e, k, &v);
    }
    e
}
/// 图层：没写的不动，v 是 null 就拿掉
fn layer(m: &JsonObject) -> crate::layer::Put {
    let name = word(m, "name").chars().take(40).collect();
    let Some(o) = get(m, "v").and_then(|v| v.GetObject().ok()) else { return crate::layer::Put { name, gone: true, ..Default::default() } };
    let n = |k: &str| word(&o, k).parse::<f32>().ok().filter(|v| v.is_finite()).map(|v| v.clamp(-20000.0, 20000.0));
    crate::layer::Put { name, x: n("x"), y: n("y"), w: n("w"), h: n("h"), draw: get(&o, "draw").and_then(|v| ops(&v)).map(|s| crate::canvas::parse(&s)), hit: get(&o, "hit").and_then(|v| text(&v)).map(|t| t == "1"), deep: get(&o, "level").and_then(|v| text(&v)).map(|t| t == "desktop"), glass: get(&o, "glass").map(|_| n("glass").unwrap_or(-1.0)), near: get(&o, "near").map(|_| n("near").unwrap_or(0.0)), gone: false }
}
/// 一条搜索结果；没有文字的不要
fn found(o: &JsonObject) -> Option<crate::seek::Found> {
    let clean = |k: &str, n: usize| word(o, k).chars().filter(|c| !c.is_control()).take(n).collect::<String>();
    // 复制的内容可以有换行
    let copy = word(o, "copy").chars().take(10_000).collect();
    Some(crate::seek::Found { text: clean("text", 200), sub: clean("sub", 200), icon: crate::plugin::hex(&word(o, "icon")).unwrap_or(0), open: clean("open", 1000), args: clean("args", 1000), act: clean("act", 100), copy }).filter(|f| !f.text.is_empty())
}
/// 顶栏文字、菜单项
fn line(o: &JsonObject) -> Line {
    let clean = |k: &str, n: usize| word(o, k).chars().filter(|c| !c.is_control()).take(n).collect::<String>();
    let value = word(o, "value").parse::<f32>().ok().filter(|v| v.is_finite()).map(|v| v.clamp(0.0, 100.0) as u8);
    let box_w = get(o, "box").and_then(|v| match v.ValueType().ok()? {
        JsonValueType::Boolean => Some(if v.GetBoolean().ok()? { 160.0 } else { 0.0 }),
        JsonValueType::Number => { let n = v.GetNumber().ok()? as f32; Some(if n.is_finite() && n > 0.0 { n.clamp(60.0, 320.0) } else { 0.0 }) }
        JsonValueType::String => { let s = v.GetString().ok()?.to_string(); Some(if s == "1" || s.eq_ignore_ascii_case("true") { 160.0 } else { s.parse::<f32>().ok().filter(|n| n.is_finite() && *n > 0.0).map_or(0.0, |n| n.clamp(60.0, 320.0)) }) }
        _ => None,
    }).unwrap_or(0.0);
    Line { text: clean("text", 80), icon: crate::plugin::hex(&word(o, "icon")).unwrap_or(0), mac_icon: clean("mac_icon", 40), color: crate::plugin::hex(&word(o, "color")), value, open: clean("open", 1000), args: clean("args", 1000), act: clean("act", 100), sep: word(o, "sep") == "1", refresh: false, box_w }
}
pub fn parse(s: &str) -> Option<Msg> {
    let o = JsonObject::Parse(&HSTRING::from(s)).ok()?;
    let short = |k: &str, n: usize| word(&o, k).chars().take(n).collect::<String>();
    let what = match word(&o, "t").as_str() {
        "out" => What::Out(Box::new(Out {
            // null 是清空
            bar: get(&o, "bar").map(|v| v.GetObject().map(|o| line(&o)).unwrap_or_default()),
            sub: get(&o, "sub").map(|_| short("sub", 80)),
            menu: get(&o, "menu").map(|v| list(&v, crate::plugin::MENU).iter().map(line).collect()),
            ui: get(&o, "ui").map(|v| els(&v)),
            isle: get(&o, "island").map(|v| v.GetObject().ok().map(|o| el(&o, panel::Tag::Isle))),
            ctl: get(&o, "control").map(|v| v.GetObject().ok().map(|o| el(&o, panel::Tag::Isle))),
        })),
        "notify" => What::Note(short("title", 80), short("sub", 300), crate::plugin::hex(&word(&o, "icon")).unwrap_or(0)),
        "open" => What::Open(short("target", 2000), short("args", 2000)),
        "set" => {
            let id = get(&o, "id")?.GetString().ok()?.to_string();
            let rev = get(&o, "rev")?.GetNumber().ok()?;
            let k = get(&o, "k")?.GetString().ok()?.to_string();
            if id.is_empty() || rev != rev as u32 as f64 || !crate::plugin::write_key(&k) { return None; }
            let v = get(&o, "v")?.GetString().ok()?.to_string();
            return Some(Msg { id, what: What::Set(rev as u32, k, v.chars().take(2048).collect()) });
        }
        "log" => What::Log(short("level", 8), short("text", 500)),
        "hints" => {
            let id = get(&o, "id")?.GetString().ok()?.to_string();
            let rev = get(&o, "rev")?.GetNumber().ok()?;
            let k = get(&o, "k")?.GetString().ok()?.to_string();
            if id.is_empty() || rev != rev as u32 as f64 || !crate::plugin::write_key(&k) { return None; }
            let arr = get(&o, "list")?.GetArray().ok()?;
            let clean = |s: String, n: usize| s.chars().filter(|c| !c.is_control()).take(n).collect::<String>();
            let mut items = Vec::new();
            for i in 0..arr.Size().unwrap_or(0).min(128) {
                if items.len() >= 16 { break; }
                let Ok(it) = arr.GetObjectAt(i) else { continue };
                let Some(lv) = get(&it, "label").filter(|v| v.ValueType().ok() == Some(JsonValueType::String)) else { continue };
                let Some(vv) = get(&it, "value").filter(|v| v.ValueType().ok() == Some(JsonValueType::String)) else { continue };
                let (Ok(ls), Ok(vs)) = (lv.GetString(), vv.GetString()) else { continue };
                let label = clean(ls.to_string(), 48).trim().to_string();
                if label.is_empty() { continue; }
                let value = clean(vs.to_string(), 300);
                items.push((label, value));
            }
            return Some(Msg { id, what: What::Hints(rev as u32, k, items) });
        }
        "layer" => What::Layer(layer(&o)),
        "error" => What::Err(short("text", 500)),
        "results" => What::Found(word(&o, "n").parse().ok()?, get(&o, "list").map(|v| list(&v, crate::seek::MOST).iter().filter_map(found).collect()).unwrap_or_default()),
        _ => return None,
    };
    Some(Msg { id: word(&o, "id"), what })
}

/// 不用 run 权限就能打开的：网页，和「:settings」这类主程序自己的命令
pub fn may_open(perms: &[String], t: &str) -> bool {
    let t = t.trim();
    t.is_empty() || t.starts_with("https://") || t.starts_with("http://") || t.starts_with(':') || perms.iter().any(|p| p == "run")
}

/// 收进队列，返回是不是要叫醒界面。同一个插件连着改界面时合并成一条
fn push(v: &mut Vec<(u32, Msg)>, gen: u32, m: Msg) -> bool {
    let Msg { id, what } = m;
    let what = match what {
        What::Out(n) => {
            if *n == Out::default() { return false; }
            let old = v.iter_mut().rev().find_map(|x| match &mut x.1.what { What::Out(o) if x.0 == gen && x.1.id == id => Some(o), _ => None });
            if let Some(o) = old {
                macro_rules! over { ($($k:ident)*) => { $(if n.$k.is_some() { o.$k = n.$k; })* } }
                over!(bar sub menu ui isle ctl);
                return false;
            }
            What::Out(n)
        }
        // 一秒几十次的挪动，界面忙的时候只留最后的样子
        What::Layer(mut n) => {
            let old = v.iter_mut().rev().find_map(|x| match &mut x.1.what { What::Layer(o) if x.0 == gen && x.1.id == id && o.name == n.name => Some(o), _ => None });
            if old.is_some_and(|o| o.join(&mut n)) { return false; }
            What::Layer(n)
        }
        What::Set(rev, k, val) => {
            let old = v.iter_mut().rev().find_map(|x| match &mut x.1.what { What::Set(r, ok, ov) if x.0 == gen && x.1.id == id && *r == rev && *ok == k => Some(ov), _ => None });
            if let Some(ov) = old { *ov = val; return false; }
            What::Set(rev, k, val)
        }
        What::Hints(rev, k, items) => {
            let old = v.iter_mut().rev().find_map(|x| match &mut x.1.what { What::Hints(r, ok, ov) if x.0 == gen && x.1.id == id && *r == rev && *ok == k => Some(ov), _ => None });
            if let Some(ov) = old { *ov = items; return false; }
            What::Hints(rev, k, items)
        }
        w => w,
    };
    if v.len() >= QUEUE && what != What::Dead { return false; }
    v.push((gen, Msg { id, what }));
    v.len() == 1
}

/// 和子进程的连接
#[derive(Default)]
pub struct Link { tx: Option<Sender<String>>, gen: u32, inbox: Arc<Mutex<Inbox>>, /** 已经载入的插件 */ on: Vec<String>, born: Vec<Instant>, pub dark: bool }
impl Link {
    fn send(&mut self, s: String) { if let Some(t) = &self.tx { let _ = t.send(s); } }
    fn start(&mut self, ui: isize) -> Result<(), String> {
        if self.tx.is_some() { return Ok(()); }
        self.born.retain(|t| t.elapsed() < Duration::from_secs(600));
        if self.born.len() > TRIES { return Err(t!("plugin.js.crash").into()); }
        use std::os::windows::process::CommandExt;
        let e = |e: std::io::Error| t!("plugin.js.start", e);
        // 0x0800_4000：不要控制台窗口，低于普通优先级
        let mut c = Command::new(std::env::current_exe().map_err(e)?).arg("--plugin-host").env("DESKGLAZE_HOST_PID", std::process::id().to_string()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).creation_flags(0x0800_4000).spawn().map_err(e)?;
        let (Some(mut w), Some(r)) = (c.stdin.take(), c.stdout.take()) else { return Err(t!("plugin.js.start", "stdio")) };
        self.gen += 1;
        let gen = self.gen;
        let inbox = self.inbox.clone();
        let (tx, rx) = channel::<String>();
        let small = || std::thread::Builder::new().stack_size(256 * 1024);
        // 写在单独的线程：脚本正忙时管道会满，不能卡住界面。发送端没了就关掉管道，子进程随之退出
        small().spawn(move || for s in rx { if w.write_all(s.as_bytes()).and_then(|_| w.write_all(b"\n")).and_then(|_| w.flush()).is_err() { return; } }).map_err(e)?;
        small().spawn(move || {
            let mut r = BufReader::new(r);
            let mut b = vec![];
            let tell = |m| if inbox.lock().unwrap().receive(gen, m) { unsafe { let _ = PostMessageW(Some(HWND(ui as _)), crate::WM_NOTE, WPARAM(crate::NOTE_PLUGIN), LPARAM(0)); } };
            loop {
                b.clear();
                match (&mut r).take(LINE).read_until(b'\n', &mut b) { Ok(n) if n > 0 && b.ends_with(b"\n") => {} _ => break }
                if let Some(m) = std::str::from_utf8(&b).ok().and_then(parse) { tell(m); }
            }
            // 一行太长也按坏了处理
            let _ = c.kill();
            let _ = c.wait();
            tell(Msg { id: String::new(), what: What::Dead });
        }).map_err(e)?;
        self.tx = Some(tx);
        Ok(())
    }
    /// 载入或重新载入一个插件；rest 是 load 消息里除了 t、id、dark 以外的部分
    pub fn load(&mut self, ui: isize, id: &str, rest: &str, fields: &[crate::plugin::Field]) -> Result<(), String> {
        self.start(ui)?;
        let rev = self.inbox.lock().unwrap().register(id, fields);
        self.send(format!("{{\"t\":\"load\",\"id\":{},\"rev\":{rev},\"dark\":{},{rest}}}", quote(id), self.dark));
        if !self.has(id) { self.on.push(id.into()); }
        Ok(())
    }
    pub fn reset(&mut self, id: &str, fields: &[crate::plugin::Field]) {
        if !self.has(id) { return; }
        let rev = self.inbox.lock().unwrap().register(id, fields);
        self.send(format!("{{\"t\":\"reset\",\"id\":{},\"rev\":{rev}}}", quote(id)));
    }
    pub fn set_fields(&mut self, id: &str, fields: &[crate::plugin::Field]) { self.inbox.lock().unwrap().set_fields(id, fields); }
    pub fn forget_sets(&mut self, id: &str) { self.inbox.lock().unwrap().forget(id); }
    /// 只留下 keep 里的；一个都不剩就结束子进程
    pub fn keep(&mut self, keep: &[&str]) {
        let gone: Vec<String> = self.on.iter().filter(|x| !keep.contains(&x.as_str())).cloned().collect();
        for id in gone { self.forget_sets(&id); self.send(format!("{{\"t\":\"unload\",\"id\":{}}}", quote(&id))); self.on.retain(|x| *x != id); }
        if self.on.is_empty() { self.tx = None; }
    }
    /// data 是 JSON 对象
    pub fn event(&mut self, id: &str, name: &str, data: &str) {
        if self.has(id) { self.send(format!("{{\"t\":\"event\",\"id\":{},\"name\":{},\"data\":{data}}}", quote(id), quote(name))); }
    }
    pub fn has(&self, id: &str) -> bool { self.on.iter().any(|x| x == id) }
    /// 收到的消息。子进程没了时，Dead 换成每个受影响的插件各一条
    pub fn take(&mut self) -> Vec<Msg> {
        let mut o = vec![];
        let messages = std::mem::take(&mut self.inbox.lock().unwrap().queue);
        for (gen, m) in messages {
            if gen != self.gen || self.tx.is_none() { continue; }
            if m.what == What::Dead {
                // 只有意外退出才计次，主人开关插件不算
                (self.tx, _) = (None, self.born.push(Instant::now()));
                self.inbox.lock().unwrap().fields.clear();
                o.extend(std::mem::take(&mut self.on).into_iter().map(|id| Msg { id, what: What::Dead }));
            } else if self.has(&m.id) { o.push(m); }
        }
        o
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panel::Tag;
    fn out(s: &str) -> Out { match parse(s).unwrap().what { What::Out(o) => *o, x => panic!("{x:?}") } }
    /// 分栏摊平成文字写法的顺序，画布指令可以一条一个
    #[test]
    fn widgets() {
        let ui = |s: &str| match parse(&format!(r#"{{"t":"out","id":"a","ui":{s}}}"#)).unwrap().what { What::Out(o) => o.ui.unwrap(), _ => unreachable!() };
        let v = ui(r#"[{"tag":"columns","items":[[{"tag":"switch","text":"a","check":true}],[{"tag":"columns","items":[[{"tag":"row","text":"b"}]]}]]},{"tag":"slider","min":5,"max":"60","value":7}]"#);
        use crate::panel::Tag::*;
        assert_eq!(v.iter().map(|e| e.tag).collect::<Vec<_>>(), [Columns, Switch, Col, End, Slider]);
        assert_eq!((v[1].on, v[4].lo, v[4].hi, v[4].value.as_str()), (Some(true), 5.0, 60.0, "7"));
        let v = ui(r#"[{"tag":"canvas","draw":["circle 1 1 1 fg","text 0 0 9 9 9 l fg a;circle 1 1 1 fg",5]},{"tag":"canvas","draw":"circle 1 1 1 fg;circle 1 1 1 fg"},{"tag":"select","options":["天","周"]}]"#);
        assert_eq!((v[0].draw.len(), v[1].draw.len(), v[2].labels.len()), (2, 2, 2));
        let i = out(r#"{"t":"out","id":"a","island":{"w":180,"draw":["img 10 4 18 18 4 a.png","ring 50 13 6 2 0.7 accent"]}}"#).isle.unwrap().unwrap();
        assert_eq!((i.w, i.draw.len(), i.bare), (180.0, 2, false));
        let bare = |v: &str| out(&format!(r#"{{"t":"out","id":"a","island":{{"text":"a","bare":{v}}}}}"#)).isle.unwrap().unwrap().bare;
        assert!(bare("true") && !bare("false"));
    }
    #[test]
    fn layers() {
        let l = |s: &str| match parse(&format!(r#"{{"t":"layer","id":"a","name":"p","v":{s}}}"#)).unwrap().what { What::Layer(l) => l, x => panic!("{x:?}") };
        let a = l(r#"{"x":5,"draw":["circle 1 1 1 fg","circle 2 2 2 fg"],"hit":false}"#);
        assert_eq!((a.x, a.y, a.draw.as_ref().unwrap().len(), a.hit, a.gone), (Some(5.0), None, 2, Some(false), false));
        assert!(l("null").gone);
        let g = l(r#"{"level":"desktop","glass":18}"#);
        assert_eq!((g.near, l(r#"{"near":160}"#).near), (None, Some(160.0)));
        assert_eq!(l(r#"{"near":4000}"#).near, Some(4000.0));
        for bad in [r#"{"near":"NaN"}"#, r#"{"near":"-inf"}"#, r#"{"near":null}"#] {
            assert_eq!(l(bad).near, Some(0.0));
        }
        assert_eq!((g.deep, g.glass, l(r#"{"level":"top","glass":null}"#).glass, a.deep, a.glass), (Some(true), Some(18.0), Some(-1.0), None, None));
        // 没来得及处理的合并成一条；拿掉之后又放上来的不合并
        let mut v = vec![];
        let m = |x: crate::layer::Put| Msg { id: "a".into(), what: What::Layer(x) };
        for s in [r#"{"x":5}"#, r#"{"x":6,"y":7}"#, "null", r#"{"x":8}"#, r#"{"y":9}"#] { push(&mut v, 1, m(l(s))); }
        let got: Vec<_> = v.iter().map(|x| match &x.1.what { What::Layer(l) => (l.x, l.y, l.gone), _ => unreachable!() }).collect();
        assert_eq!(got, [(Some(6.0), Some(7.0), false), (None, None, true), (Some(8.0), Some(9.0), false)]);
    }
    #[test]
    fn reading() {
        let o = out(r##"{"t":"out","id":"a","bar":{"text":"3 项","icon":"E9D5","color":"#FF0000","value":140},"ui":[{"tag":"row","text":"买菜 | open=calc.exe","check":true,"act":"t:1","dim":false},{"tag":"以后才有"},{"tag":"chart","data":[1,-2.5,3],"labels":["a,b","c"]},{"tag":"cell","value":40,"icon":"w63n"}]}"##);
        let b = o.bar.unwrap();
        assert_eq!((b.text.as_str(), b.icon, b.color, b.value), ("3 项", 0xE9D5, Some(0xFF0000), Some(100)));
        let u = o.ui.unwrap();
        // 文字里的竖线不会变成选项，不认识的元素跳过
        assert_eq!((u.len(), u[0].text.as_str(), u[0].open.as_str(), u[0].on, u[0].act.as_str(), u[0].dim), (3, "买菜 | open=calc.exe", "", Some(true), "t:1", false));
        assert_eq!((u[1].data.clone(), u[1].labels.clone(), u[2].wx, u[2].pct()), (vec![1.0, -2.5, 3.0], vec!["a，b".to_string(), "c".into()], Some((63, false)), Some(40.0)));
        // 没写的不动，null 是清空
        assert!(o.menu.is_none() && o.isle.is_none() && o.sub.is_none());
        let o = out(r#"{"t":"out","id":"a","bar":null,"island":null,"menu":[{"text":"甲","act":"x"},{"sep":true}]}"#);
        assert!(o.bar == Some(Line::default()) && o.isle == Some(None) && o.menu.as_ref().is_some_and(|m| m[0].act == "x" && m[1].sep));
        let e = out(r#"{"t":"out","id":"a","island":{"text":"专注","level":"urgent","value":5}}"#).isle.unwrap().unwrap();
        assert_eq!((e.tag, e.level, e.pct()), (Tag::Isle, crate::plugin::Level::Urgent, Some(5.0)));
        for s in ["", "[]", "{", r#"{"t":"没有","id":"a"}"#, r#"{"id":"a"}"#] { assert!(parse(s).is_none(), "{s}"); }
    }
    #[test]
    fn results() {
        let What::Found(n, l) = parse(r#"{"t":"results","id":"a","n":7,"list":[{"text":"42","sub":"6*7","icon":"E8EF","copy":"4\n2"},{"sub":"没有文字"},{"text":3,"open":":lock"}]}"#).unwrap().what else { panic!() };
        assert_eq!((n, l.len(), l[0].icon, l[0].copy.as_str(), l[1].text.as_str(), l[1].open.as_str()), (7, 2, 0xE8EF, "4\n2", "3", ":lock"));
        let many = format!(r#"{{"t":"results","id":"a","n":1,"list":[{}]}}"#, vec![r#"{"text":"x"}"#; 50].join(","));
        assert!(matches!(parse(&many).unwrap().what, What::Found(1, l) if l.len() == crate::seek::MOST));
        assert!(matches!(parse(r#"{"t":"results","id":"a","n":1,"list":"坏"}"#).unwrap().what, What::Found(1, l) if l.is_empty()) && parse(r#"{"t":"results","id":"a"}"#).is_none());
    }
    #[test]
    fn quoting() {
        let s = "a\"b\\c\n\u{2028}\u{1}中😀";
        let o = JsonObject::Parse(&HSTRING::from(object([("k", s)]))).unwrap();
        assert_eq!(word(&o, "k"), s);
        assert!(!quote(s).contains('\n'));
    }
    #[test]
    fn merging() {
        let (mut v, m) = (vec![], |s: &str| parse(s).unwrap());
        assert!(push(&mut v, 1, m(r#"{"t":"out","id":"a","bar":{"text":"1"},"sub":"x"}"#)));
        assert!(!push(&mut v, 1, m(r#"{"t":"out","id":"a","bar":{"text":"2"}}"#)) && !push(&mut v, 1, m(r#"{"t":"out","id":"b"}"#)));
        assert!(v.len() == 1 && matches!(&v[0].1.what, What::Out(o) if o.bar.as_ref().unwrap().text == "2" && o.sub.as_deref() == Some("x")));
        assert!(!push(&mut v, 1, m(r#"{"t":"set","id":"a","rev":1,"k":"pin","v":"bar"}"#)));
        assert!(!push(&mut v, 1, m(r#"{"t":"set","id":"a","rev":1,"k":"pin","v":"floor"}"#)));
        assert!(v.len() == 2 && matches!(&v[1].1.what, What::Set(1, k, val) if k == "pin" && val == "floor"));
        assert!(parse(r#"{"t":"set","id":"a","rev":1,"k":"","v":"1"}"#).is_none());
        for _ in 0..QUEUE * 2 { push(&mut v, 1, m(r#"{"t":"log","id":"a","text":"x"}"#)); }
        assert_eq!(v.len(), QUEUE);
        // 再满也收得到退出
        push(&mut v, 1, Msg { id: String::new(), what: What::Dead });
        assert_eq!(v.len(), QUEUE + 1);
    }
    #[test]
    fn writeback_rejects_malformed_and_stale_messages() {
        let fields = [crate::plugin::field("pin | 位置 | choice 顶栏:bar; 底部:floor").unwrap()];
        let mut inbox = Inbox::default();
        let write = |rev, v: &str| Msg { id: "a".into(), what: What::Set(rev, "pin".into(), v.into()) };
        let first = inbox.register("a", &fields);
        assert!(inbox.receive(1, write(first, "bar")));
        assert!(!inbox.receive(1, write(first, "floor")));
        assert!(!inbox.receive(1, write(first, "invalid")));
        assert_eq!(inbox.queue, [(1, write(first, "floor"))]);
        let next = inbox.register("a", &fields);
        assert!(inbox.queue.is_empty());
        assert!(!inbox.receive(1, write(first, "bar")));
        assert!(inbox.receive(1, write(next, "bar")));
        inbox.forget("a");
        assert!(!inbox.receive(1, write(next, "floor")));
        assert!(inbox.queue.is_empty());
        for bad in [r#""k":"pin""#, r#""k":"pin","v":{}"#, r#""k":["pin"],"v":"bar""#, r#""k":":isle","v":"1""#] {
            assert!(parse(&format!(r#"{{"t":"set","id":"a","rev":1,{bad}}}"#)).is_none());
        }
        assert!(parse(&format!(r#"{{"t":"set","id":"a","rev":1,"k":"{}","v":"bar"}}"#, "x".repeat(65))).is_none());
        assert!(parse(r#"{"t":"set","id":["a"],"rev":1,"k":"pin","v":"bar"}"#).is_none());
        assert!(parse(r#"{"t":"set","id":"a","rev":1.5,"k":"pin","v":"bar"}"#).is_none());
        // 带换行的长文本应先剥离控制字符再按 300 字限长，不丢失有效字符。
        let txt_fields = [crate::plugin::field("txt | 文 | text").unwrap()];
        let msg = parse(&format!(r#"{{"t":"set","id":"a","rev":1,"k":"txt","v":"{}"}}"#, "a\\n".repeat(200))).unwrap();
        let What::Set(1, k, v) = msg.what else { panic!() };
        assert_eq!(crate::plugin::check_write(&txt_fields, &k, &v).as_deref(), Some("a".repeat(200).as_str()));
    }
    #[test]
    fn writeback_tracks_run_permission() {
        let src = "js=main.js\nset=mode | 权限 | text net\npermissions={@mode}\nset=label | 标题 | text A\nmenu={@label}\nset=sw | 开关 | switch 0";
        let mut h = crate::plugin::Host::default();
        h.list.push(crate::plugin::test_plugin("a", src));
        h.live.on.push("a".into());
        let inbox = h.live.inbox.clone();
        let a = inbox.lock().unwrap().register("a", &h.list[0].fields);
        let write = |id: &str, rev, k: &str| Msg { id: id.into(), what: What::Set(rev, k.into(), "1".into()) };
        assert!(!inbox.lock().unwrap().receive(1, write("a", a, "label")));
        h.set(&[("a".into(), "mode".into(), "run".into())]);
        let mut i = inbox.lock().unwrap();
        let b = i.register("b", &h.list[0].fields);
        assert!(i.receive(1, write("a", a, "label")));
        i.receive(1, write("a", a, "sw"));
        i.receive(1, write("b", b, "label"));
        drop(i);
        let pending = |id: &str, k: &str| (id.into(), k.into(), "1".into());
        h.sets_out = vec![pending("a", "label"), pending("a", "sw"), pending("b", "label")];
        h.set(&[]);
        assert_eq!(h.sets_out, [pending("a", "sw"), pending("b", "label")]);
        let mut i = inbox.lock().unwrap();
        assert_eq!(i.queue, [(1, write("a", a, "sw")), (1, write("b", b, "label"))]);
        i.queue.clear();
        assert!(!i.receive(1, write("a", a, "label")));
        assert!(i.receive(1, write("a", a, "sw")));
    }
    #[test]
    fn hints() {
        let m = parse(r#"{"t":"hints","id":"a","rev":1,"k":"cmd","list":[{"label":"Auto\n","value":""},{"label":"Tool","value":"tool\t1"},{"label":"   ","value":"ws"},{"label":123,"value":"num"},{"label":"","value":"skip"},{"label":"Bad","value":{}}]}"#).unwrap();
        let What::Hints(1, k, list) = m.what else { panic!() };
        assert_eq!(k, "cmd");
        assert_eq!(list, [("Auto".into(), String::new()), ("Tool".into(), "tool1".into())]);
        for bad in [
            r#"{"t":"hints","id":"a","rev":1,"k":"","list":[]}"#,
            r#"{"t":"hints","id":"a","rev":1,"k":":bad","list":[]}"#,
            r#"{"t":"hints","id":"a","rev":1.5,"k":"cmd","list":[]}"#,
            r#"{"t":"hints","id":"a","rev":1,"k":"cmd","list":"bad"}"#,
            r#"{"t":"hints","id":"a","rev":1,"k":"cmd"}"#,
        ] {
            assert!(parse(bad).is_none(), "{bad}");
        }
        let many = format!(r#"{{"t":"hints","id":"a","rev":1,"k":"cmd","list":[{}]}}"#, vec![format!(r#"{{"label":"{}","value":"{}"}}"#, "L".repeat(60), "V".repeat(350)); 20].join(","));
        let What::Hints(1, _, list) = parse(&many).unwrap().what else { panic!() };
        assert_eq!((list.len(), list[0].0.len(), list[0].1.len()), (16, 48, 300));
        let mut q = vec![];
        assert!(push(&mut q, 1, parse(r#"{"t":"hints","id":"a","rev":1,"k":"cmd","list":[{"label":"One","value":"1"}]}"#).unwrap()));
        assert!(!push(&mut q, 1, parse(r#"{"t":"hints","id":"a","rev":1,"k":"cmd","list":[{"label":"Two","value":"2"}]}"#).unwrap()));
        assert_eq!(q.len(), 1);
        assert!(matches!(&q[0].1.what, What::Hints(1, k, v) if k == "cmd" && v == &[("Two".into(), "2".into())]));
        let fields = [crate::plugin::field("cmd | 命令 | text").unwrap(), crate::plugin::field("sw | 开关 | switch 0").unwrap()];
        let mut inbox = Inbox::default();
        let rev = inbox.register("a", &fields);
        let hint = |r, k: &str| Msg { id: "a".into(), what: What::Hints(r, k.into(), vec![("X".into(), "x".into())]) };
        assert!(!inbox.receive(1, hint(rev, "sw")));
        assert!(!inbox.receive(1, hint(rev + 1, "cmd")));
        assert!(inbox.receive(1, hint(rev, "cmd")));
        inbox.forget("a");
        assert!(inbox.queue.is_empty());
    }
    #[test]
    fn opening() {
        let run = ["run".to_string()];
        for t in ["https://a.com", ":settings", ""] { assert!(may_open(&[], t)); }
        for t in ["calc.exe", "file:///c:/x.exe", "runas:cmd", "C:\\a.lnk", "ms-settings:x"] { assert!(!may_open(&[], t) && may_open(&run, t), "{t}"); }
    }
}
