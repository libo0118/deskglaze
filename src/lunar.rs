//! 农历：1901–2100 年查表换算，不联网、不起进程。
use crate::popup::days;

const FIRST: i32 = 1901;
/// 每年一个数：低 13 位是各月大小（1 为 30 天），接着 4 位是闰月排在第几个（0 为没有），再往上是正月初一在公历当年的第几天。
/// 由 .NET 的 ChineseLunisolarCalendar 导出
#[rustfmt::skip]
const YEARS: [u32; 200] = [
    0x640752, 0x4E0EA5, 0x3AD64A, 0x5E064B, 0x460A9B, 0x32B556, 0x58056A, 0x420B59, 0x2C7752, 0x520752,
    0x3CFB25, 0x620B25, 0x4A0A4B, 0x34D4AB, 0x5A02AD, 0x44056B, 0x2E6B69, 0x540DA9, 0x411D92, 0x660E92,
    0x4E0D25, 0x38DA4D, 0x5E0A56, 0x4802B6, 0x30B5B5, 0x5806D4, 0x420EA9, 0x2E7E92, 0x520E92, 0x3CED26,
    0x60052B, 0x4A0A57, 0x34D2B6, 0x5A0B5A, 0x4606D4, 0x308EC9, 0x540749, 0x3F1693, 0x640A93, 0x4E052B,
    0x36EA5B, 0x5C0AAD, 0x48056A, 0x32BB55, 0x580BA4, 0x420B49, 0x2C7A93, 0x520A95, 0x3B152D, 0x600536,
    0x4A0AAD, 0x36D5AA, 0x5A05B2, 0x440DA5, 0x309D4A, 0x560D4A, 0x3F2A95, 0x620A97, 0x4E0556, 0x38EAB5,
    0x5C0AD5, 0x4806D2, 0x32AEA5, 0x580EA5, 0x42064A, 0x2A8C97, 0x500A9B, 0x3D155A, 0x60056A, 0x4A0B69,
    0x36D752, 0x5C0B52, 0x440B25, 0x2EB64B, 0x540A4B, 0x3F34AB, 0x6202AD, 0x4C056D, 0x38EB69, 0x5E0DA9,
    0x480D92, 0x32BD25, 0x580D25, 0x437A4D, 0x660A56, 0x5002B6, 0x3AE5B5, 0x6006D5, 0x4A0EA9, 0x36DE92,
    0x5C0E92, 0x460D26, 0x2E8A56, 0x520A57, 0x3F34D6, 0x64035A, 0x4C06D5, 0x38D6C9, 0x5E0749, 0x480693,
    0x30B52B, 0x56052B, 0x400A5B, 0x2C755A, 0x50056A, 0x3B1B55, 0x620BA4, 0x4C0B49, 0x34DA93, 0x5A0A95,
    0x44052D, 0x2EAAAD, 0x520AB5, 0x3F55AA, 0x6405D2, 0x4E0DA5, 0x38FD4A, 0x5E0D4A, 0x480C95, 0x32B52E,
    0x560556, 0x400AB5, 0x2C75B2, 0x5206D2, 0x3AEEA5, 0x600725, 0x4A064B, 0x34CC97, 0x580CAB, 0x44055A,
    0x2E8AD6, 0x540B69, 0x3F9752, 0x640B52, 0x4E0B25, 0x38FA4B, 0x5C0A4B, 0x4604AB, 0x30C55B, 0x5605AD,
    0x400B6A, 0x2C7B52, 0x520D92, 0x3D1D25, 0x600D25, 0x4A0A55, 0x34D4AD, 0x5A04B6, 0x4205B5, 0x2E8DAA,
    0x540EC9, 0x413E92, 0x640E92, 0x4E0D26, 0x38EA56, 0x5C0A57, 0x4604D6, 0x30A6D5, 0x560755, 0x420749,
    0x2A8E93, 0x500693, 0x3B152B, 0x60052B, 0x480A5B, 0x34D55A, 0x5A056A, 0x440B65, 0x2EB74A, 0x540B4A,
    0x3F3A95, 0x640A95, 0x4C052D, 0x36EAAD, 0x5C0AB5, 0x4805AA, 0x30ABA5, 0x560DA5, 0x420D4A, 0x2C9C95,
    0x500C96, 0x3B194E, 0x600556, 0x4A0AB5, 0x34D5B2, 0x5A06D2, 0x440EA5, 0x30AE4A, 0x52064B, 0x3D2C97,
    0x6204AB, 0x4C055B, 0x36EAD6, 0x5C0B6A, 0x480752, 0x32B725, 0x560B25, 0x400A8B, 0x2A749B, 0x5004AB,
];
const MONTH: [&str; 12] = ["正月", "二月", "三月", "四月", "五月", "六月", "七月", "八月", "九月", "十月", "冬月", "腊月"];
const NUM: [&str; 10] = ["一", "二", "三", "四", "五", "六", "七", "八", "九", "十"];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lunar { pub month: u8, pub day: u8, pub leap: bool, /** 一年的最后一天 */ eve: bool }

/// 公历 → 农历；超出 1901-02-19 ～ 2101-01-28 返回 None
pub fn of(y: i32, m: i32, d: i32) -> Option<Lunar> {
    let nth = (1..m).map(|k| days(y, k)).sum::<i32>() + d;
    let year = |y: i32| usize::try_from(y - FIRST).ok().and_then(|i| YEARS.get(i)).copied();
    let start = |v: u32| (v >> 17) as i32;
    // 正月初一之前属于上一个农历年
    let (v, mut left) = match year(y).filter(|v| nth >= start(*v)) {
        Some(v) => (v, nth - start(v)),
        None => { let v = year(y - 1)?; (v, nth + 337 + days(y - 1, 2) - start(v)) }
    };
    let leap = v >> 13 & 15;
    let n = if leap > 0 { 13 } else { 12 };
    for i in 1..=n {
        let len = 29 + (v >> (i - 1) & 1) as i32;
        if left < len {
            let month = if leap > 0 && i >= leap { i - 1 } else { i };
            return Some(Lunar { month: month as u8, day: left as u8 + 1, leap: i == leap, eve: i == n && left + 1 == len });
        }
        left -= len;
    }
    None
}

impl Lunar {
    pub fn month_name(&self) -> String { format!("{}{}", if self.leap { "闰" } else { "" }, MONTH[self.month as usize - 1]) }
    pub fn day_name(&self) -> String {
        match self.day {
            d @ 1..=10 => format!("初{}", NUM[d as usize - 1]),
            d @ 11..=19 => format!("十{}", NUM[d as usize - 11]),
            20 => "二十".into(),
            d @ 21..=29 => format!("廿{}", NUM[d as usize - 21]),
            _ => "三十".into(),
        }
    }
    /// 「冬月十七」
    pub fn text(&self) -> String { self.month_name() + &self.day_name() }
    fn feast(&self) -> Option<&'static str> {
        if self.eve { return Some("除夕"); }
        if self.leap { return None; }
        Some(match (self.month, self.day) { (1, 1) => "春节", (1, 15) => "元宵", (5, 5) => "端午", (7, 7) => "七夕", (8, 15) => "中秋", (9, 9) => "重阳", (12, 8) => "腊八", _ => return None })
    }
}

/// 月历格子里的小字：(文字, 是不是节日)。公历节日、农历节日、初一写月份、其余写日子
pub fn cell(y: i32, m: i32, d: i32) -> (String, bool) {
    let l = of(y, m, d);
    let solar = match (m, d) { (1, 1) => Some("元旦"), (5, 1) => Some("劳动节"), (6, 1) => Some("儿童节"), (10, 1) => Some("国庆节"), _ => None };
    if let Some(f) = solar.or_else(|| l.and_then(|l| l.feast())) { return (f.into(), true); }
    (l.map(|l| if l.day == 1 { l.month_name() } else { l.day_name() }).unwrap_or_default(), false)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dates() {
        let t = |y, m, d| of(y, m, d).map(|l| l.text()).unwrap_or_default();
        for (y, m, d, s) in [
            (2026, 12, 25, "冬月十七"), (2026, 2, 17, "正月初一"), (2026, 2, 16, "腊月廿九"),
            // 闰月和闰月之后
            (2025, 7, 25, "闰六月初一"), (2025, 8, 23, "七月初一"), (2023, 3, 22, "闰二月初一"),
            // 两头
            (1901, 2, 18, ""), (1901, 2, 19, "正月初一"), (2101, 1, 28, "腊月廿九"), (2101, 1, 29, ""), (1600, 1, 1, ""),
        ] { assert_eq!(t(y, m, d), s, "{y}-{m}-{d}"); }
    }
    #[test]
    fn feasts() {
        for (y, m, d, s) in [(2026, 2, 16, "除夕"), (2026, 2, 17, "春节"), (2025, 1, 28, "除夕"), (2026, 9, 25, "中秋"), (2026, 10, 1, "国庆节"), (2026, 12, 9, "冬月")] { assert_eq!(cell(y, m, d).0, s, "{y}-{m}-{d}"); }
        assert_eq!(cell(2026, 12, 25), ("十七".into(), false));
    }
}
