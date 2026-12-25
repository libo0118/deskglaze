//! 天气：主人在灵动岛里选了「天气」并填了城市才联网。数据来自 Open-Meteo，只发送城市名和它的经纬度。
use crate::gfx::{rgba, Gfx, C, R};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Now { pub temp: i32, pub code: u32, pub day: bool }
struct State { city: String, spot: Option<(f64, f64)>, now: Option<Now>, next: Instant }
static S: Mutex<Option<State>> = Mutex::new(None);
static BUSY: AtomicBool = AtomicBool::new(false);

/// 取当前天气；到时间了就在后台更新：成功后半小时一次，失败两分钟后再试
pub fn get(city: &str) -> Option<Now> {
    let city = city.trim();
    if city.is_empty() { return None; }
    let mut s = S.lock().unwrap();
    if s.as_ref().is_none_or(|s| s.city != city) { *s = Some(State { city: city.into(), spot: None, now: None, next: Instant::now() }); }
    let st = s.as_mut().unwrap();
    if Instant::now() >= st.next && !BUSY.swap(true, SeqCst) {
        st.next = Instant::now() + Duration::from_secs(120);
        let (city, spot) = (st.city.clone(), st.spot);
        let ok = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || {
            let r = fetch(&city, spot);
            if let Some(st) = S.lock().unwrap().as_mut().filter(|s| s.city == city) {
                if let Some((spot, now)) = r { (st.spot, st.now, st.next) = (Some(spot), Some(now), Instant::now() + Duration::from_secs(1800)); }
            }
            BUSY.store(false, SeqCst);
        }).is_ok();
        if !ok { BUSY.store(false, SeqCst); }
    }
    st.now.clone()
}

fn curl(url: &str) -> Option<String> { crate::plugin::exec(&format!("curl.exe -sf --max-time 10 \"{url}\""), &crate::config::dir(), 12, 64).ok() }
fn fetch(city: &str, spot: Option<(f64, f64)>) -> Option<((f64, f64), Now)> {
    let spot = match spot {
        Some(s) => s,
        // 城市名百分号编码，引号等字符不会影响命令行
        None => { let j = curl(&format!("https://geocoding-api.open-meteo.com/v1/search?count=1&language=zh&name={}", crate::media::enc(city)))?; (num(&j, "latitude")?, num(&j, "longitude")?) }
    };
    let j = curl(&format!("https://api.open-meteo.com/v1/forecast?latitude={}&longitude={}&current=temperature_2m,weather_code,is_day", spot.0, spot.1))?;
    Some((spot, parse(&j)?))
}
fn parse(j: &str) -> Option<Now> {
    // 前面还有一段同名的单位说明，从真正的数值那段开始找
    let c = &j[j.find("\"current\":")?..];
    Some(Now { temp: num(c, "temperature_2m")?.round() as i32, code: num(c, "weather_code")? as u32, day: num(c, "is_day")? > 0.5 })
}
fn num(s: &str, k: &str) -> Option<f64> {
    let k = format!("\"{k}\":");
    let v = s[s.find(&k)? + k.len()..].trim_start();
    v[..v.find(|c: char| !(c.is_ascii_digit() || matches!(c, '-' | '.' | 'e' | '+'))).unwrap_or(v.len())].parse().ok()
}

/// 国际通用的天气代码 → 名称
pub fn name(code: u32) -> &'static str {
    match code { 0 => t!("weather.clear"), 1 | 2 => t!("weather.cloudy"), 3 => t!("weather.overcast"), 45 | 48 => t!("weather.fog"), 51..=57 => t!("weather.drizzle"), 61 | 80 => t!("weather.rain.light"), 63 | 66 | 81 => t!("weather.rain"), 65 | 67 | 82 => t!("weather.rain.heavy"), 71 | 85 => t!("weather.snow.light"), 73 | 77 => t!("weather.snow"), 75 | 86 => t!("weather.snow.heavy"), 95.. => t!("weather.storm"), _ => t!("weather.cloudy") }
}
/// 小图标，画在边长约 16 的方框里；ink 是云的颜色
pub fn icon(g: &Gfx, q: R, n: &Now, ink: C) {
    let k = q.w / 16.0;
    let p = |x: f32, y: f32| (q.x + x * k, q.y + y * k);
    let dot = |x: f32, y: f32, r: f32, c: C| { let (x, y) = p(x, y); g.circle(x, y, r * k, c); };
    let light = if n.day { rgba(0xFFC93C, 1.0) } else { if ink.r < 0.5 { rgba(0x5B6BD6, 1.0) } else { rgba(0xC9D0FF, 1.0) } };
    if n.code == 0 {
        dot(8.0, 8.0, if n.day { 3.6 } else { 5.0 }, light);
        if n.day { for i in 0..8 { let a = i as f32 * std::f32::consts::FRAC_PI_4; dot(8.0 + 6.2 * a.cos(), 8.0 + 6.2 * a.sin(), 0.95, light); } } else { dot(9.6, 6.4, 1.1, C { a: 0.45, ..ink }); dot(6.2, 9.6, 0.8, C { a: 0.45, ..ink }); }
        return;
    }
    if matches!(n.code, 1 | 2) { dot(11.0, 5.0, 3.2, light); }
    let up = if n.code <= 3 { 0.0 } else { -2.0 };
    for (x, y, r) in [(5.0, 10.0, 3.0), (8.4, 8.0, 3.8), (11.6, 10.2, 2.8)] { dot(x, y + up, r, ink); }
    let (x, y) = p(4.6, 9.6 + up);
    g.fill(R::new(x, y, 7.4 * k, 3.4 * k), 1.6 * k, ink);
    let bar = |x: f32, h: f32, c: C| { let (x, y) = p(x, 12.4); g.fill(R::new(x, y, 1.3 * k, h * k), 0.6 * k, c); };
    match n.code {
        45 | 48 => for (i, y) in [12.6, 14.8].into_iter().enumerate() { let (x, y) = p(3.0 + i as f32, y); g.fill(R::new(x, y, 9.0 * k, 1.1 * k), 0.5 * k, ink); },
        71..=77 | 85 | 86 => for x in [5.0, 8.2, 11.4] { dot(x, 13.8, 0.95, rgba(0x9FD8FF, 1.0)); },
        95.. => { bar(7.6, 3.4, rgba(0xFFC93C, 1.0)); bar(4.6, 2.4, rgba(0x5AB8FF, 1.0)); bar(10.8, 2.4, rgba(0x5AB8FF, 1.0)); }
        51.. => for x in [4.6, 7.7, 10.8] { bar(x, 2.8, rgba(0x5AB8FF, 1.0)); },
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reply() {
        // 取自真实返回
        let j = r#"{"latitude":39.89455,"longitude":116.35983,"current_units":{"time":"iso8601","temperature_2m":"°C","weather_code":"wmo code","is_day":""},"current":{"time":"2026-12-24T10:00","interval":900,"temperature_2m":-1.6,"weather_code":3,"is_day":0}}"#;
        assert_eq!(parse(j), Some(Now { temp: -2, code: 3, day: false }));
        assert_eq!(num(j, "longitude"), Some(116.35983));
        assert_eq!(parse("{}"), None);
        assert_eq!((name(0), name(63), name(75), name(99)), ("晴", "中雨", "大雪", "雷雨"));
    }
}
