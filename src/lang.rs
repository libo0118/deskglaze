//! 界面文字：lang\<语言>.ini 编译进程序，一行一条「标识=文字」。
//! 用户目录里的 lang\<语言>.ini 可以覆盖个别条目；缺的条目先用英文、再用中文补上。
//! 文字里的 {0}、{1} 依次换成参数；{0|file|files} 按第 0 个参数是不是 1 选词。
//! 加一种语言：放一个 ini，在 LANGS 里加一行，config.rs 里 lang 的选项个数加一。
use std::fmt::Display;
use std::sync::atomic::{AtomicPtr, Ordering::*};

/// (代码, 名称, 内容)；第一个是源语言
pub const LANGS: [(&str, &str, &str); 2] = [("zh", "简体中文", include_str!("../lang/zh.ini")), ("en", "English", include_str!("../lang/en.ini"))];

struct Table { at: usize, own: String, v: Vec<(&'static str, &'static str)> }
static CUR: AtomicPtr<Table> = AtomicPtr::new(std::ptr::null_mut());

fn lines(s: &str) -> impl Iterator<Item = (&str, &str)> {
    s.trim_start_matches('\u{feff}').lines().filter(|l| !l.starts_with('#')).filter_map(|l| l.split_once('=')).map(|(k, v)| (k.trim(), v))
}

fn build(at: usize, own: String) -> Table {
    let mut v: Vec<_> = lines(LANGS[0].2).collect();
    v.sort_unstable();
    let mut lay = |s: &'static str| for (k, t) in lines(s) { if let Ok(i) = v.binary_search_by(|x| x.0.cmp(k)) { if !t.is_empty() { v[i].1 = t; } } };
    if at > 0 {
        lay(LANGS[1].2);
        if at > 1 { lay(LANGS[at].2); }
    }
    if !own.is_empty() { lay(String::leak(own.clone())); }
    Table { at, own, v }
}

/// 表一旦启用就不释放：界面各处拿着其中的文字。内容没变时不重建
fn put(at: usize, own: String) {
    if cur().is_some_and(|t| t.at == at && t.own == own) { return; }
    CUR.store(Box::into_raw(Box::new(build(at, own))), Release);
}
fn cur() -> Option<&'static Table> { unsafe { CUR.load(Acquire).as_ref() } }

/// 选语言：0 跟随系统，之后依次是 LANGS
pub fn set(pick: u8) {
    let at = match pick as usize {
        0 => if unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() } & 0x3FF == 4 { 0 } else { 1 },
        n => (n - 1).min(LANGS.len() - 1),
    };
    put(at, std::fs::read_to_string(crate::config::dir().join("lang").join(format!("{}.ini", LANGS[at].0))).unwrap_or_default());
}

fn at() -> usize { cur().map_or(0, |t| t.at) }
/// 当前语言的代码
pub fn code() -> &'static str { LANGS[at()].0 }
pub fn zh() -> bool { at() == 0 }

/// 标识 → 文字；不是标识的（如 Windows 11 这样的名称）原样返回
pub fn tr(k: &'static str) -> &'static str {
    let t = cur().unwrap_or_else(|| { put(0, String::new()); cur().unwrap() });
    t.v.binary_search_by(|x| x.0.cmp(k)).map_or(k, |i| t.v[i].1)
}

pub fn fill(s: &str, a: &[&dyn Display]) -> String {
    let mut o = String::with_capacity(s.len() + 16);
    let mut r = s;
    while let Some(i) = r.find('{') {
        o += &r[..i];
        r = &r[i..];
        let Some(e) = r.find('}') else { break };
        let mut p = r[1..e].split('|');
        match (p.next().and_then(|n| n.parse::<usize>().ok()).and_then(|n| a.get(n)), p.next(), p.next()) {
            (Some(x), None, _) => o += &x.to_string(),
            (Some(x), Some(one), many) => o += if x.to_string() == "1" { one } else { many.unwrap_or(one) },
            _ => o += &r[..=e],
        }
        r = &r[e + 1..];
    }
    o + r
}

/// 时间格式若是某种语言的预设，换成当前语言对应的那个；自己写的格式不动
pub fn clock(base: &str) -> Option<&'static str> {
    const KEYS: [&str; 6] = CLOCKS;
    if KEYS.iter().any(|k| tr(k) == base) { return None; }
    KEYS.into_iter().find(|k| LANGS.iter().any(|l| lines(l.2).any(|x| x.0 == *k && x.1 == base))).map(tr)
}
/// 时间格式的预设
pub const CLOCKS: [&str; 6] = ["clock.1", "clock.2", "clock.3", "clock.4", "clock.5", "clock.6"];

/// t!("标识") 得到 &'static str；t!("标识", 参数…) 得到 String
macro_rules! t {
    ($k:literal) => { $crate::lang::tr($k) };
    ($k:literal, $($a:expr),+ $(,)?) => { $crate::lang::fill($crate::lang::tr($k), &[$(&$a as &dyn std::fmt::Display),+]) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    /// 这些条目在不同语言里用到的参数本来就不同
    const FREE: [&str; 1] = ["date.month"];
    fn args(s: &str) -> BTreeSet<&str> { s.split('{').skip(1).filter_map(|x| x.split(['}', '|']).next()).collect() }

    #[test]
    fn complete() {
        let zh: BTreeMap<_, _> = lines(LANGS[0].2).collect();
        assert_eq!(zh.len(), lines(LANGS[0].2).count(), "有重复的标识");
        for l in &LANGS[1..] {
            let v: BTreeMap<_, _> = lines(l.2).collect();
            assert_eq!(v.len(), lines(l.2).count(), "{} 有重复的标识", l.0);
            let lost: Vec<_> = zh.keys().filter(|k| !v.contains_key(*k)).collect();
            let more: Vec<_> = v.keys().filter(|k| !zh.contains_key(*k)).collect();
            assert!(lost.is_empty() && more.is_empty(), "{} 缺 {lost:?} 多 {more:?}", l.0);
            for (k, t) in &v {
                assert!(!t.trim().is_empty(), "{k} 是空的");
                assert!(l.0 != "en" || !t.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)), "{k} 还是中文: {t}");
                if !FREE.contains(k) { assert_eq!(args(t), args(zh[k]), "{k} 的参数不一致"); }
            }
        }
    }

    /// 源码里用到的标识都有文字，有文字的都用到了
    #[test]
    fn used() {
        let zh: BTreeSet<_> = lines(LANGS[0].2).map(|x| x.0).collect();
        let mut seen = BTreeSet::new();
        for f in std::fs::read_dir("src").unwrap().flatten() {
            let s = std::fs::read_to_string(f.path()).unwrap();
            seen.extend(s.split('"').filter(|p| zh.contains(p)).map(String::from));
            for (i, _) in s.match_indices("t!(\"").filter(|(i, _)| !s[..*i].ends_with(|c: char| c.is_ascii_alphanumeric())) {
                let k = s[i + 4..].split('"').next().unwrap();
                assert!(zh.contains(k) || k == "标识", "{:?} 用了没有的标识 {k}", f.file_name());
            }
        }
        let idle: Vec<_> = zh.iter().filter(|k| !seen.contains(**k)).collect();
        assert!(idle.is_empty(), "没有用到: {idle:?}");
    }

    #[test]
    fn filling() {
        assert_eq!(fill("{1} {0}", &[&"a", &2]), "2 a");
        assert_eq!((fill("{0} {0|file|files}", &[&1]), fill("{0} {0|file|files}", &[&3])), ("1 file".into(), "3 files".into()));
        // 参数里的花括号不再展开；多出来的占位原样留下
        assert_eq!((fill("{0}!", &[&"{0}"]), fill("{3} {x", &[&1])), ("{0}!".into(), "{3} {x".into()));
    }

    /// 时间格式的预设换语言时跟着换，自己写的不动
    #[test]
    fn clocks() {
        let c = |s: &str| crate::config::Config::parse(&format!("clock={s}")).clock;
        assert_eq!((c("ddd MMM d {lunar}  HH:mm:ss"), c("h:mm tt")), ("M月d日 ddd {lunar}  HH:mm:ss".into(), "tth:mm".into()));
        assert_eq!((c("MMM d, yyyy"), c("ddd HH:mm")), ("MMM d, yyyy".into(), "ddd HH:mm".into()));
        let t = windows::Win32::Foundation::SYSTEMTIME { wYear: 2026, wMonth: 12, wDay: 5, ..Default::default() };
        assert_eq!(crate::config::fmt_time("MMM|MM|M|d", &t), "12月|12|12|5");
    }

    #[test]
    fn fallback() {
        let t = build(1, "tab.bar=Panel\nnope=x\ntab.system=\n".into());
        let g = |k: &str| t.v.iter().find(|x| x.0 == k).map(|x| x.1);
        assert_eq!((g("tab.bar"), g("tab.system"), g("nope")), (Some("Panel"), Some("System"), None));
    }
}
