//! 网易云音乐不向系统上报进度和时长，歌名也对不上具体是哪个版本；这些它自己的日志 cloudmusic.elog 里都有：
//! 放的是哪首歌（歌曲编号）、多长、什么时候开始、暂停、拖到了哪里，每条都带毫秒时刻，据此算出真实进度。
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::Mutex;
use windows::Win32::System::SystemInformation::GetTickCount64;

pub fn is(app: &str) -> bool { app.to_lowercase().contains("cloudmusic") }

/// 正在放的歌
pub struct Song { pub id: String, pub dur: f64, pub pos: f64 }

#[derive(Default)]
struct Log {
    /// 日志读到了哪里；最后半行留到下次
    off: u64,
    rest: Vec<u8>,
    id: String,
    dur: f64,
    /// since 时刻（日志里的毫秒计时，和 GetTickCount 同源）的进度；暂停时 since 为空
    pos: f64,
    since: Option<u32>,
    /// 刚开始加载下一首：此后的「续播位置」属于新歌
    fresh: bool,
    /// 最近一次取播放地址时返回的 (歌曲编号, 时长)
    link: (String, f64),
    /// 播放列表里这首歌的 (歌曲编号, 歌名, 时长)
    meta: Option<(String, String, f64)>,
}
static LOG: Mutex<Option<Log>> = Mutex::new(None);

fn dir() -> Option<PathBuf> { Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("NetEase").join("CloudMusic")) }

/// 日志有没有新的播放记录
pub fn sync() -> bool { LOG.lock().unwrap().get_or_insert_with(Default::default).sync() }

/// 现在放的歌；title 是系统报告的歌名，日志还没跟上（刚切歌）时对不上，返回空
pub fn now(title: &str) -> Option<Song> {
    let mut g = LOG.lock().unwrap();
    let l = g.get_or_insert_with(Default::default);
    l.sync();
    if l.id.is_empty() { return None; }
    if l.meta.as_ref().is_none_or(|m| m.0 != l.id) { let (n, d) = listed(&l.id).unwrap_or_default(); l.meta = Some((l.id.clone(), n, d)); }
    let (a, b) = (crate::qrc::norm(title), l.meta.as_ref().map(|m| crate::qrc::norm(&m.1)).unwrap_or_default());
    if !b.is_empty() && !a.contains(&b) && !b.contains(&a) { return None; }
    let dur = if l.dur > 0.0 { l.dur } else { l.meta.as_ref().map(|m| m.2).unwrap_or(0.0) };
    let pos = l.pos + l.since.map(|t| (unsafe { GetTickCount64() } as u32).wrapping_sub(t) as f64 / 1000.0).unwrap_or(0.0);
    Some(Song { id: l.id.clone(), dur, pos })
}

/// 播放列表文件里这首歌的歌名和时长
fn listed(id: &str) -> Option<(String, f64)> {
    let s = std::fs::read_to_string(dir()?.join("webdata").join("file").join("playingList")).ok()?;
    let t = &s[s.find(&format!("\"track\":{{\"id\":\"{id}\""))?..];
    let t = &t[..t.find("\"artists\"").unwrap_or(t.len())];
    Some((crate::media::json_str(t, "name")?, number(t, "\"duration\":")? / 1000.0))
}
/// key 后面紧跟的数字
fn number(s: &str, key: &str) -> Option<f64> {
    let r = &s[s.find(key)? + key.len()..];
    r[..r.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(r.len())].parse().ok()
}

impl Log {
    fn sync(&mut self) -> bool {
        let Some(mut f) = dir().and_then(|d| std::fs::File::open(d.join("cloudmusic.elog")).ok()) else { return false };
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        // 网易云重新开始写日志了
        if len < self.off { *self = Log::default(); }
        if len == self.off { return false; }
        // 第一次只看最近的一段，够覆盖正在放的这首歌
        let from = if self.off == 0 { len.saturating_sub(4 << 20) } else { self.off };
        let mut b = vec![];
        if f.seek(SeekFrom::Start(from)).is_err() || f.take(8 << 20).read_to_end(&mut b).is_err() { return false; }
        self.off = from + b.len() as u64;
        // 每个字节都被换过：高低四位各自异或后对调
        let mut d = std::mem::take(&mut self.rest);
        d.extend(b.iter().map(|e| ((e & 15) ^ (e >> 4) ^ 8) << 4 | (e >> 4) ^ 3));
        let end = d.iter().rposition(|c| *c == b'\n').map(|i| i + 1).unwrap_or(0);
        self.rest = d.split_off(end);
        let mut changed = false;
        for l in d.split(|c| *c == b'\n') { changed |= self.feed(&String::from_utf8_lossy(l)); }
        changed
    }

    /// 一行日志：[进程:线程:日期/时间:毫秒计时:级别:文件] [时间] 【playing】,"事件",参数……
    fn feed(&mut self, l: &str) -> bool {
        const TAG: &str = "【playing】,\"";
        let Some(e) = l.find(TAG).map(|i| &l[i + TAG.len()..]) else { return false };
        let Some(tick) = l.strip_prefix('[').and_then(|h| h.split(':').nth(3)).and_then(|t| t.parse::<u64>().ok()).map(|t| t as u32) else { return false };
        if e.starts_with("setPlaying\",\"enter nativePlay") {
            (self.pos, self.since, self.fresh, self.dur) = (0.0, None, true, 0.0);
            self.id.clear();
        } else if e.starts_with("apiSongEnhancePlayerUrl request success") {
            if let (Some(id), Some(ms)) = (number(e, "{\"id\":"), number(e, "\"time\":")) { self.link = (format!("{id:.0}"), ms / 1000.0); }
            return false;
        } else if e.starts_with("native播放资源开始load") {
            let Some(id) = crate::media::json_str(e, "songId") else { return false };
            if !self.fresh { self.pos = 0.0; }
            (self.fresh, self.since) = (false, None);
            self.dur = if self.link.0 == id { self.link.1 } else { 0.0 };
            self.id = id;
        } else if let Some(p) = e.strip_prefix("setPlayingPosition\",") {
            // 拖动进度，或者接着上次的位置放
            let Some(p) = number(p, "") else { return false };
            self.pos = p;
            if self.since.is_some() { self.since = Some(tick); }
        } else if e.starts_with("seekEnd") {
            if self.since.is_some() { self.since = Some(tick); }
        } else if let Some(s) = e.strip_prefix("native播放state\",") {
            if s.starts_with('1') { self.since.get_or_insert(tick); } else if let Some(t) = self.since.take() { self.pos += tick.wrapping_sub(t) as f64 / 1000.0; }
        } else {
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn log() {
        let mut l = Log::default();
        let line = |tick: u32, e: &str| format!("[30488:8404:1226/230931:{tick}:INFO:app.cpp(1231)] [2026-12-26 23:09:31] 【playing】,{e}");
        for (t, e) in [
            (1000, r#""setPlaying","enter nativePlay""#),
            (1010, r#""apiSongEnhancePlayerUrl request success","exhigh","316100",{"id":316100,"url":"http://x/y.m4a","br":96001,"time":259854}"#),
            (1020, r#""native播放资源开始load",{"bitrate":128,"type":4,"songId":"316100","fileSize":3164412}"#),
            (1500, r#""native播放state",1,"316100_Q8HDTX""#),
            (9500, r#""native播放state",2,"316100_Q8HDTX""#),
        ] { l.feed(&line(t, e)); }
        assert_eq!((l.id.as_str(), l.dur, l.pos, l.since), ("316100", 259.854, 8.0, None));
        // 暂停时拖到 60 秒，再放 2 秒，放着的时候又拖到 100.5 秒
        for (t, e) in [(20000, r#""setPlayingPosition",60"#), (30000, r#""native播放state",1,"316100_Q8HDTX""#), (32000, r#""setPlayingPosition",100.5"#), (32300, r#""seekEnd""#)] { l.feed(&line(t, e)); }
        assert_eq!((l.pos, l.since), (100.5, Some(32300)));
        // 下一首接着上次的 30 秒处放；别的日志不理会
        assert!(!l.feed(&line(40000, r#""pause","316100_Q8HDTX","316100""#)));
        for (t, e) in [(50000, r#""setPlaying","enter nativePlay""#), (50010, r#""setPlayingPosition",30"#), (50020, r#""native播放资源开始load",{"songId":"7","fileSize":1}"#), (50100, r#""native播放state",1,"7_A""#)] { l.feed(&line(t, e)); }
        assert_eq!((l.id.as_str(), l.dur, l.pos, l.since), ("7", 0.0, 30.0, Some(50100)));
        assert_eq!(number(r#"{"duration":241303,"x":1}"#, "\"duration\":"), Some(241303.0));
    }
}
