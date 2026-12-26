//! 插件日志：只在内存里，每个插件留最近 200 行，在它的设置页里看。
use std::collections::VecDeque;
use std::sync::Mutex;

const MAX: usize = 200;
static LOG: Mutex<Vec<(String, VecDeque<String>)>> = Mutex::new(Vec::new());

/// level：info、warn、error；多行文字拆开记
pub fn add(id: &str, level: &str, text: &str) {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    let mut v = LOG.lock().unwrap();
    let i = v.iter().position(|x| x.0 == id).unwrap_or_else(|| { v.push((id.into(), VecDeque::new())); v.len() - 1 });
    let q = &mut v[i].1;
    for l in text.lines().map(str::trim_end).filter(|l| !l.is_empty()).take(MAX) {
        if q.len() == MAX { q.pop_front(); }
        let l: String = l.chars().filter(|c| !c.is_control()).take(300).collect();
        q.push_back(format!("{:02}:{:02}:{:02} {level} {l}", t.wHour, t.wMinute, t.wSecond));
    }
}
/// 最近 n 行，旧的在前
pub fn last(id: &str, n: usize) -> Vec<String> {
    LOG.lock().unwrap().iter().find(|x| x.0 == id).map_or(vec![], |x| x.1.iter().skip(x.1.len().saturating_sub(n)).cloned().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ring() {
        assert!(last("plog-没有", 9).is_empty());
        for i in 0..MAX + 5 { add("plog-a", "info", &format!("第{i}行")); }
        add("plog-b", "error", "甲\n\n乙\u{7}");
        assert_eq!((last("plog-a", 999).len(), last("plog-a", 8).len()), (MAX, 8));
        assert!(last("plog-a", 1)[0].ends_with(" info 第204行") && last("plog-a", 999)[0].ends_with("第5行"));
        let b = last("plog-b", 9);
        assert!(b.len() == 2 && b[1].ends_with(" error 乙"));
    }
}
