//! 正在播放：订阅系统媒体会话事件，不轮询；没有插件用到时线程不启动。
//! 歌词优先用播放器自己的：QQ 音乐读它本地的歌词缓存（qrc.rs），网易云按它日志里的歌曲编号取（ncm.rs，进度和时长也从那里来）；
//! 其余的找本地 lyrics\歌手 - 歌名.lrc；插件写明 lyrics=online 时才联网查询（QQ 音乐、酷狗、lrclib.net）并缓存到本地。
use crate::tasks::Pixels;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::Relaxed};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::Foundation::TypedEventHandler;
use windows::Media::Control::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

type Session = GlobalSystemMediaTransportControlsSession;
type Manager = GlobalSystemMediaTransportControlsSessionManager;

#[derive(Clone, Default)]
pub struct Now {
    pub title: String,
    pub artist: String,
    pub playing: bool,
    /// 秒；at 时刻的播放位置
    pos: f64,
    pub dur: f64,
    at: Option<Instant>,
    /// 播放器上次上报的 (位置, 上报时刻)，没变就说明它没有新消息
    raw: (i64, i64),
    /// 切歌时上一首放到了哪里：有的播放器（QQ 音乐）切歌后会把旧位置再报一次，不能当成新歌的进度
    old: Option<(f64, Instant)>,
    pub cover: Option<Pixels>,
    cover_hash: u64,
    /// 换歌或封面更新时递增
    pub rev: u64,
    lyrics: Vec<(f64, String)>,
    /// 封面主色；播放器是否允许拖进度；播放器的应用标识
    pub tone: u32,
    pub seek: bool,
    pub app: String,
    /// 播放器说这是视频。浏览器总说是音乐，分不出来
    pub video: bool,
}

static NOW: Mutex<Option<Now>> = Mutex::new(None);
static TX: Mutex<Option<Sender<Msg>>> = Mutex::new(None);
static UI: AtomicIsize = AtomicIsize::new(0);
static LYRICS: AtomicBool = AtomicBool::new(false);
static ONLINE: AtomicBool = AtomicBool::new(false);

#[derive(PartialEq)]
enum Msg { Session, Props, State, /** 歌词查到了：(歌, 歌词) */ Lyric(String, Vec<(f64, String)>), Seek(f64), Stop }

/// 按启用的插件决定是否工作
pub fn want(on: bool, lyrics: bool, online: bool, ui: HWND) {
    UI.store(ui.0 as isize, Relaxed);
    let more = (lyrics && !LYRICS.swap(lyrics, Relaxed)) | (online && !ONLINE.swap(online, Relaxed));
    LYRICS.store(lyrics, Relaxed);
    ONLINE.store(online, Relaxed);
    let mut tx = TX.lock().unwrap();
    match (&*tx, on) {
        (Some(t), false) => { let _ = t.send(Msg::Stop); *tx = None; *NOW.lock().unwrap() = None; }
        (Some(t), true) if more => { let _ = t.send(Msg::Session); }
        (None, true) => {
            let (t, r) = channel();
            let me = t.clone();
            if std::thread::Builder::new().stack_size(512 * 1024).spawn(move || work(me, r)).is_ok() { *tx = Some(t); }
        }
        _ => {}
    }
}

/// 自检用：假装正在播放
#[cfg(feature = "shot")]
static FAKE: AtomicBool = AtomicBool::new(false);
#[cfg(feature = "shot")]
pub fn fake(playing: bool) {
    FAKE.store(true, Relaxed);
    let px: Vec<u8> = (0..64 * 64).flat_map(|i| { let (x, y) = (i % 64, i / 64); [(200 - x * 2) as u8, (60 + y) as u8, (x * 3 + 40) as u8, 255] }).collect();
    *NOW.lock().unwrap() = Some(Now {
        title: if std::env::var_os("DESKGLAZE_DPI").is_some() { "星光旅行" } else { "星光旅行 | icon=x" }.into(), artist: "示例歌手".into(), playing, pos: 62.0, dur: 269.0, at: Some(Instant::now()), cover: Some((64, px)), rev: 7,
        lyrics: vec![(60.0, "这里显示正在唱的歌词".into()), (68.0, "下一句歌词会提前出现在这里".into()), (76.0, "再下一句".into())], tone: 0xC85A3C, seek: true, app: "QQMusic.exe".into(), video: false, ..Default::default()
    });
    tell();
}

pub fn get<R>(f: impl FnOnce(&Now) -> R) -> Option<R> { NOW.lock().unwrap().as_ref().map(f) }
/// 跳到某处，k 为 0..1
pub fn seek(k: f64) {
    // 先按新位置显示，播放器稍后上报的真实位置会再校正
    if let Some(n) = NOW.lock().unwrap().as_mut() { (n.pos, n.at) = (k * n.dur, Some(Instant::now())); }
    if let Some(t) = &*TX.lock().unwrap() { let _ = t.send(Msg::Seek(k)); } }
pub fn playing() -> bool { get(|n| n.playing).unwrap_or(false) }

impl Now {
    pub fn position(&self) -> f64 {
        let p = self.pos + if self.playing { self.at.map(|a| a.elapsed().as_secs_f64()).unwrap_or(0.0) } else { 0.0 };
        if self.dur > 0.0 { p.clamp(0.0, self.dur) } else { p.max(0.0) }
    }
    pub fn name(&self) -> String { if self.artist.is_empty() { self.title.clone() } else { format!("{} - {}", self.title, self.artist) } }
    /// 全部歌词和正在唱的是第几句
    pub fn lines(&self) -> (&[(f64, String)], Option<usize>) { self.lines_at(self.position()) }
    pub fn lines_at(&self, p: f64) -> (&[(f64, String)], Option<usize>) { (&self.lyrics, self.lyrics.partition_point(|l| l.0 <= p + 0.15).checked_sub(1)) }
    /// (当前这句歌词, 距离下一句的秒数)
    pub fn lyric(&self) -> (Option<&str>, Option<f64>) {
        let p = self.position() + 0.15;
        let i = self.lyrics.partition_point(|l| l.0 <= p);
        (i.checked_sub(1).map(|i| self.lyrics[i].1.as_str()).filter(|s| !s.is_empty()), self.lyrics.get(i).map(|l| l.0 - p))
    }
}
pub fn mmss(s: f64) -> String { format!("{}:{:02}", s as u64 / 60, s as u64 % 60) }

fn tell() { unsafe { let _ = PostMessageW(Some(HWND(UI.load(Relaxed) as _)), crate::WM_NOTE, WPARAM(crate::NOTE_MEDIA), LPARAM(0)); } }

struct Watch { s: Session, t: [i64; 3] }
impl Watch {
    fn new(s: Session, tx: &Sender<Msg>) -> Watch {
        let (a, b, c) = (tx.clone(), tx.clone(), tx.clone());
        let t = [
            s.MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| { let _ = a.send(Msg::Props); Ok(()) })).unwrap_or(0),
            s.PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| { let _ = b.send(Msg::State); Ok(()) })).unwrap_or(0),
            s.TimelinePropertiesChanged(&TypedEventHandler::new(move |_, _| { let _ = c.send(Msg::State); Ok(()) })).unwrap_or(0),
        ];
        Watch { s, t }
    }
}
impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.s.RemoveMediaPropertiesChanged(self.t[0]);
        let _ = self.s.RemovePlaybackInfoChanged(self.t[1]);
        let _ = self.s.RemoveTimelinePropertiesChanged(self.t[2]);
    }
}

fn work(tx: Sender<Msg>, rx: std::sync::mpsc::Receiver<Msg>) {
    unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
    let Some(m) = Manager::RequestAsync().ok().and_then(|o| o.join().ok()) else { return };
    let t = tx.clone();
    let token = m.CurrentSessionChanged(&TypedEventHandler::new(move |_, _| { let _ = t.send(Msg::Session); Ok(()) })).unwrap_or(0);
    let mut watch: Option<Watch> = None;
    let mut song = String::new();
    let mut msg = Msg::Session;
    #[allow(unused_assignments)]
    'work: loop {
        // 播放器常一次触发好几个事件，合并处理
        std::thread::sleep(Duration::from_millis(40));
        let (mut props, mut again, mut stop, mut found) = (false, false, false, None);
        for n in std::iter::once(msg).chain(rx.try_iter()) {
            match n {
                Msg::Stop => { stop = true; break; }
                Msg::Session => (props, again) = (true, true),
                Msg::Props => props = true,
                Msg::State => {}
                Msg::Lyric(k, v) => found = Some((k, v)),
                Msg::Seek(k) => if let Some(w) = &watch { let d = get(|n| n.dur).unwrap_or(0.0); let _ = w.s.TryChangePlaybackPositionAsync((k * d * 1e7) as i64).and_then(|o| o.join()); },
            }
        }
        if stop { break; }
        if again { watch = m.GetCurrentSession().ok().map(|s| Watch::new(s, &tx)); song.clear(); }
        // 看得见的状态：很多播放器每秒上报一次进度，进度本来就按时间推算，没有别的变化就不必叫界面重画
        let face = || NOW.lock().unwrap().as_ref().map(|n| (n.title.clone(), n.artist.clone(), n.playing, (n.seek, n.video), n.app.clone(), n.dur, n.rev, n.position()));
        let was = face();
        update(watch.as_ref().map(|w| &w.s), props, &mut song, &tx);
        let now = face();
        let same = !props && !again && found.is_none() && match (&was, &now) {
            (Some(a), Some(b)) => (&a.0, &a.1, a.2, a.3, &a.4, a.5, a.6) == (&b.0, &b.1, b.2, b.3, &b.4, b.5, b.6) && (a.7 - b.7).abs() < 0.5,
            (None, None) => true,
            _ => false,
        };
        if let (Some((k, v)), Some(n)) = (found, NOW.lock().unwrap().as_mut()) { if k == song { n.lyrics = v; } }
        if !same { tell(); }
        msg = loop {
            // 网易云拖动进度时系统不会有任何通知，播放期间每秒看一眼它的日志有没有新记录
            let ncm = get(|n| n.playing && crate::ncm::is(&n.app)).unwrap_or(false);
            match if ncm { rx.recv_timeout(Duration::from_secs(1)) } else { rx.recv().map_err(|_| RecvTimeoutError::Disconnected) } {
                Ok(Msg::Stop) | Err(RecvTimeoutError::Disconnected) => break 'work,
                Ok(n) => break n,
                Err(RecvTimeoutError::Timeout) => if crate::ncm::sync() { break Msg::State; },
            }
        };
    }
    drop(watch);
    let _ = m.RemoveCurrentSessionChanged(token);
}

fn update(s: Option<&Session>, props: bool, song: &mut String, tx: &Sender<Msg>) {
    #[cfg(feature = "shot")]
    if FAKE.load(Relaxed) { return; }
    let Some(s) = s else { *NOW.lock().unwrap() = None; return };
    let mut n = NOW.lock().unwrap().take().unwrap_or_default();
    // 按上一次的状态推算到此刻的进度：播放器没有新的上报时接着用它
    let (here, mut moved) = (n.position(), false);
    let info = s.GetPlaybackInfo();
    n.playing = info.as_ref().ok().and_then(|i| i.PlaybackStatus().ok()) == Some(GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing);
    n.video = info.as_ref().ok().and_then(|i| i.PlaybackType().ok()).and_then(|t| t.Value().ok()) == Some(windows::Media::MediaPlaybackType::Video);
    n.seek = info.and_then(|i| i.Controls()).and_then(|c| c.IsPlaybackPositionEnabled()).unwrap_or(false);
    n.app = s.SourceAppUserModelId().map(|s| s.to_string()).unwrap_or_default();
    if let Ok(t) = s.GetTimelineProperties() {
        let sec = |d: windows::core::Result<windows::Foundation::TimeSpan>| d.map(|d| d.Duration as f64 / 1e7).unwrap_or(0.0);
        n.dur = sec(t.EndTime());
        let raw = (t.Position().map(|d| d.Duration).unwrap_or(0), t.LastUpdatedTime().map(|u| u.UniversalTime).unwrap_or(0));
        moved = raw != n.raw && !n.old.is_some_and(|(p, at)| at.elapsed() < Duration::from_secs(3) && (raw.0 as f64 / 1e7 - p).abs() < 3.0);
        n.raw = raw;
        if moved {
            n.pos = raw.0 as f64 / 1e7;
            // 播放器上报位置的时刻可能早于现在，补上差值
            let late = (now_filetime() - raw.1) as f64 / 1e7;
            if n.playing && (0.0..3600.0).contains(&late) { n.pos += late; }
        } else {
            // 只是暂停、继续或换了歌名：上报的位置还是旧的，照它算会把暂停的那段时间也加进去
            n.pos = here;
        }
        n.at = Some(Instant::now());
    }
    if props {
        if let Some(p) = s.TryGetMediaPropertiesAsync().ok().and_then(|o| o.join().ok()) {
            n.title = p.Title().unwrap_or_default().to_string();
            n.artist = p.Artist().unwrap_or_default().to_string();
            let key = format!("{}\n{}", n.artist, n.title);
            let fresh = key != *song;
            if fresh { n.lyrics.clear(); }
            // 换歌了而播放器还没报新歌的位置（网易云从来不报）：从头算
            if fresh && !song.is_empty() {
                n.old = (here > 3.0).then(|| (here, Instant::now()));
                if !moved || n.old.is_some() && (n.pos - here).abs() < 3.0 { n.pos = 0.0; }
            }
            // 播放器（如网易云）切歌时会分两次触发 MediaPropertiesChanged：先改歌名、稍后再换封面；
            // 每次属性变化都核对缩略图字节哈希，变了才解码更新，没变不重复解码
            match p.Thumbnail().ok().and_then(|t| cover_bytes(&t)) {
                Some(b) => {
                    let h = hash_bytes(&b);
                    if n.cover.is_none() || h != n.cover_hash {
                        let c = crate::tasks::image_bytes(&b, 128);
                        if fresh || c.is_some() {
                            n.tone = c.as_ref().map(|c| crate::wall::tone(&c.1)).unwrap_or(0);
                            n.cover = c;
                            n.cover_hash = if n.cover.is_some() { h } else { 0 };
                            n.rev += 1;
                        }
                    }
                }
                None if fresh => {
                    n.tone = 0;
                    n.cover = None;
                    n.cover_hash = 0;
                    n.rev += 1;
                }
                None => {}
            }
            if fresh {
                *song = key;
                if !n.title.is_empty() && LYRICS.load(Relaxed) {
                    // 联网可能要几秒，另开线程查，不耽误歌名和进度
                    let (p, a, t, d, k, tx) = (n.app.clone(), n.artist.clone(), n.title.clone(), n.dur, song.clone(), tx.clone());
                    let _ = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || { let v = lyrics(&p, &a, &t, d); if !v.is_empty() { let _ = tx.send(Msg::Lyric(k, v)); } });
                }
            }
        }
    }
    // 网易云不报进度和时长，从它的日志里算
    if crate::ncm::is(&n.app) {
        if let Some(s) = crate::ncm::now(&n.title) { (n.dur, n.pos, n.at) = (s.dur, s.pos, Some(Instant::now())); }
    }
    *NOW.lock().unwrap() = (!n.title.is_empty()).then_some(n);
}

fn now_filetime() -> i64 {
    let f = unsafe { windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime() };
    (f.dwHighDateTime as i64) << 32 | f.dwLowDateTime as i64
}

fn cover_bytes(r: &windows::Storage::Streams::IRandomAccessStreamReference) -> Option<Vec<u8>> {
    use windows::Storage::Streams::*;
    let s = r.OpenReadAsync().ok()?.join().ok()?;
    let n = s.Size().ok()?;
    if n == 0 || n > 8 << 20 { return None; }
    let d = DataReader::CreateDataReader(&s.GetInputStreamAt(0).ok()?).ok()?;
    d.LoadAsync(n as u32).ok()?.join().ok()?;
    let mut b = vec![0u8; n as usize];
    d.ReadBytes(&mut b).ok()?;
    Some(b)
}

fn hash_bytes(b: &[u8]) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for &x in b {
        h ^= x as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

// ---------- 歌词 ----------

fn dir() -> PathBuf { crate::config::dir().join("lyrics") }

fn curl(url: &str) -> Option<String> {
    crate::plugin::exec(&format!("curl.exe -sf --max-time 8 -e https://y.qq.com/ \"{url}\""), &crate::config::dir(), 10, 64).ok()
}
/// 比较歌名用：去掉空格和括号里的说明，不分大小写
fn plain(s: &str) -> String {
    let mut deep = 0;
    s.to_lowercase().chars().filter(|c| { match c { '(' | '（' | '[' | '【' => deep += 1, ')' | '）' | ']' | '】' => { deep -= 1; return false; } _ => {} } deep <= 0 && !c.is_whitespace() }).collect()
}
/// 搜索结果里最像的一首：歌名、歌手要对得上，时长越接近越好（同名的现场版、翻唱很多）
fn best(s: &str, artist: &str, title: &str, dur: f64) -> Option<String> {
    let (a, t) = (plain(artist), plain(title));
    s.split("\"albumid\":").skip(1).filter_map(|x| {
        let (mid, name) = (json_str(x, "songmid")?, json_str(x, "songname")?);
        let sec: f64 = x.split("\"interval\":").nth(1)?.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()?;
        let who = x.split("\"singer\":").nth(1).unwrap_or("").split(']').next().unwrap_or("").split("\"name\":").skip(1).filter_map(|n| json_str(&format!("\"n\":{n}"), "n")).map(|n| plain(&n)).any(|n| !n.is_empty() && (a.contains(&n) || n.contains(&a)));
        let same = plain(&name) == t;
        if !who || !same && !plain(&name).contains(&t) && !t.contains(&plain(&name)) { return None; }
        let off = if dur > 0.0 { (sec - dur).abs() } else { 0.0 };
        Some((mid, off + if same { 0.0 } else { 20.0 } + if name.to_lowercase() == title.to_lowercase() { 0.0 } else { 2.0 }))
    }).min_by(|a, b| a.1.total_cmp(&b.1)).filter(|b| b.1 < 40.0).map(|b| b.0)
}
/// QQ 音乐的公开歌词，中文歌最全
fn from_qq(artist: &str, title: &str, dur: f64) -> Option<String> {
    let s = curl(&format!("https://c.y.qq.com/soso/fcgi-bin/client_search_cp?format=json&n=8&p=1&cr=1&w={}", enc(&format!("{title} {artist}"))))?;
    let mid = best(&s, artist, title, dur)?;
    let l = json_str(&curl(&format!("https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg?songmid={}&format=json&nobase64=1", enc(&mid)))?, "lyric")?;
    let l = crate::qrc::unxml(&l);
    (parse_lrc(&l).len() > 2).then_some(l)
}

/// 网易云按歌曲编号取，不会拿错版本
fn from_ncm(id: &str) -> Option<String> {
    let l = json_str(&curl(&format!("https://music.163.com/api/song/lyric?id={}&lv=1&tv=-1", enc(id)))?, "lyric")?;
    (parse_lrc(&l).len() > 2).then_some(l)
}
/// 播放器自己的歌词。刚切歌时它们还没准备好（QQ 音乐还没存下歌词，网易云的日志还没写到），等一会儿再看
fn native(app: &str, artist: &str, title: &str, dur: f64) -> Option<Vec<(f64, String)>> {
    let me = format!("{artist}\n{title}");
    // 已经换成别的歌了就不必再等
    let mine = || get(|n| format!("{}\n{}", n.artist, n.title) == me);
    if app.to_lowercase().contains("qqmusic") {
        let d = crate::qrc::dir()?;
        for i in 0..8 {
            if i > 0 { std::thread::sleep(Duration::from_millis(600)); }
            if mine() == Some(false) { return None; }
            // 刚切歌时时长可能还是上一首的，每次都取最新的
            if let Some(v) = crate::qrc::local(&d, artist, title, get(|n| n.dur).filter(|_| mine() == Some(true)).unwrap_or(dur)) { return Some(v); }
        }
    } else if crate::ncm::is(app) {
        for i in 0..8 {
            if i > 0 { std::thread::sleep(Duration::from_millis(600)); }
            if mine() == Some(false) { return None; }
            let Some(s) = crate::ncm::now(title) else { continue };
            let f = dir().join(format!("ncm-{}.lrc", s.id));
            if let Ok(l) = std::fs::read_to_string(&f) { return Some(parse_lrc(&l)); }
            if !ONLINE.load(Relaxed) { return None; }
            let l = from_ncm(&s.id)?;
            let _ = std::fs::create_dir_all(dir());
            let _ = std::fs::write(f, &l);
            return Some(parse_lrc(&l));
        }
    }
    None
}

/// 酷狗的公开歌词：同一首歌的各个版本都带时长，挑时长对得上的
fn from_kugou(artist: &str, title: &str, dur: f64) -> Option<String> {
    let s = curl(&format!("https://krcs.kugou.com/search?ver=1&man=yes&client=mobi&keyword={}", enc(&format!("{title} {artist}"))))?;
    let (id, key) = kugou_best(&s, artist, title, dur)?;
    let b = json_str(&curl(&format!("https://lyrics.kugou.com/download?ver=1&client=pc&id={}&accesskey={}&fmt=lrc&charset=utf8", enc(&id), enc(&key)))?, "content")?;
    let l = String::from_utf8(unbase64(&b)?).ok()?;
    (parse_lrc(&l).len() > 2).then_some(l)
}
/// 候选里歌名、歌手对得上且时长相差不到 3 秒的那份：(编号, 取歌词用的口令)
fn kugou_best(s: &str, artist: &str, title: &str, dur: f64) -> Option<(String, String)> {
    let (a, t) = (plain(artist), plain(title));
    s.split("{\"id\":\"").skip(1).filter_map(|x| {
        let (who, name) = (plain(&json_str(x, "singer")?), plain(&json_str(x, "song")?));
        if who.is_empty() || name.is_empty() || !a.contains(&who) && !who.contains(&a) || !t.contains(&name) && !name.contains(&t) { return None; }
        let ms: f64 = x.split("\"duration\":").nth(1)?.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()?;
        let off = if dur > 0.0 { (ms / 1000.0 - dur).abs() } else { 0.0 };
        (off < 3.0).then(|| Some((x.split('"').next()?.to_string(), json_str(x, "accesskey")?, off + if name == t { 0.0 } else { 1.0 }))).flatten()
    }).min_by(|a, b| a.2.total_cmp(&b.2)).map(|b| (b.0, b.1))
}
fn unbase64(s: &str) -> Option<Vec<u8>> {
    let (mut out, mut acc, mut n) = (vec![], 0u32, 0);
    for c in s.bytes() {
        let v = match c { b'A'..=b'Z' => c - b'A', b'a'..=b'z' => c - b'a' + 26, b'0'..=b'9' => c - b'0' + 52, b'+' => 62, b'/' => 63, b'=' | b'\r' | b'\n' => continue, _ => return None };
        acc = acc << 6 | v as u32;
        n += 6;
        if n >= 8 { n -= 8; out.push((acc >> n) as u8); }
    }
    Some(out)
}

/// 开头的「歌名 - 歌手」和「词：」「曲：」「编曲：」这些制作信息不是歌词；去掉后前奏时显示的是歌名
fn tidy(mut v: Vec<(f64, String)>, title: &str) -> Vec<(f64, String)> {
    let t = crate::qrc::norm(title);
    let credit = |s: &str| s.split_once([':', '：']).is_some_and(|(k, _)| (1..=12).contains(&k.trim().chars().count()));
    let head = v.iter().take_while(|l| l.1.is_empty() || credit(&l.1) || !t.is_empty() && l.1.contains(" - ") && crate::qrc::norm(&l.1).contains(&t)).count();
    if head < v.len() { v.drain(..head); }
    v
}

fn lyrics(app: &str, artist: &str, title: &str, dur: f64) -> Vec<(f64, String)> { tidy(find(app, artist, title, dur), title) }
fn find(app: &str, artist: &str, title: &str, dur: f64) -> Vec<(f64, String)> {
    if let Some(v) = native(app, artist, title, dur) { return v; }
    let name: String = format!("{artist} - {title}").chars().map(|c| if c.is_control() || "\\/:*?\"<>|".contains(c) { '_' } else { c }).take(120).collect();
    let f = dir().join(format!("{name}.lrc"));
    if let Ok(s) = std::fs::read_to_string(&f) { return parse_lrc(&s); }
    if !ONLINE.load(Relaxed) || artist.is_empty() { return vec![]; }
    // 参数全部百分号编码，歌名里的引号等字符不会影响命令行
    let l = from_qq(artist, title, dur).or_else(|| from_kugou(artist, title, dur)).or_else(|| json_str(&curl(&format!("https://lrclib.net/api/get?artist_name={}&track_name={}", enc(artist), enc(title)))?, "syncedLyrics"));
    let Some(l) = l else { return vec![] };
    let _ = std::fs::create_dir_all(dir());
    let _ = std::fs::write(f, &l);
    parse_lrc(&l)
}

pub fn enc(s: &str) -> String { s.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect() }

/// 从 JSON 中取一个字符串字段
pub fn json_str(s: &str, key: &str) -> Option<String> {
    let k = format!("\"{key}\":");
    let mut c = s[s.find(&k)? + k.len()..].trim_start().strip_prefix('"')?.chars();
    let mut u: Vec<u16> = vec![];
    let mut b = [0; 2];
    loop {
        match c.next()? {
            '"' => return Some(String::from_utf16_lossy(&u)),
            '\\' => match c.next()? {
                'n' => u.push(10),
                'r' | 't' | 'b' | 'f' => u.push(32),
                'u' => { let h: String = c.by_ref().take(4).collect(); u.push(u16::from_str_radix(&h, 16).ok()?); }
                x => u.extend_from_slice(x.encode_utf16(&mut b)),
            },
            x => u.extend_from_slice(x.encode_utf16(&mut b)),
        }
    }
}

pub fn parse_lrc(s: &str) -> Vec<(f64, String)> {
    let mut v = vec![];
    for l in s.lines() {
        let (mut r, mut at) = (l.trim(), vec![]);
        while let Some((t, rest)) = r.strip_prefix('[').and_then(|x| x.split_once(']')) {
            let Some(x) = t.split_once(':').and_then(|(m, s)| Some(m.parse::<u32>().ok()? as f64 * 60.0 + s.replace(':', ".").parse::<f64>().ok()?)) else { break };
            at.push(x);
            r = rest.trim();
        }
        for t in at { v.push((t, r.to_string())); }
    }
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lrc() {
        let v = parse_lrc("[ar:x]\n[00:01.50]一\n[00:10.00][01:00.0]二\n[00:05]\n乱七八糟");
        assert_eq!(v.iter().map(|x| (x.0, x.1.as_str())).collect::<Vec<_>>(), [(1.5, "一"), (5.0, ""), (10.0, "二"), (60.0, "二")]);
        let n = Now { lyrics: v, pos: 7.0, ..Default::default() };
        assert_eq!(n.lyric().0, None);
        let n = Now { pos: 12.0, ..n };
        assert_eq!(n.lyric().0, Some("二"));
        assert!((n.lyric().1.unwrap() - 47.85).abs() < 0.01);
    }
    /// 实机看一遍真实播放器（先让它放歌）：cargo test live -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live() {
        want(true, true, true, HWND::default());
        for _ in 0..std::env::var("LIVE_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(20) * 2 {
            std::thread::sleep(Duration::from_millis(500));
            let f = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
            println!("{:02}:{:02}:{:02}.{:03} {:?}", f.wHour, f.wMinute, f.wSecond, f.wMilliseconds, get(|n| (n.app.clone(), n.name(), n.playing, format!("{:.1}/{:.1}", n.position(), n.dur), n.lines().0.len(), n.lyric().0.map(String::from))));
        }
    }
    /// 联网的几个歌词来源各取一次：cargo test sources -- --ignored --nocapture
    #[test]
    #[ignore]
    fn sources() {
        let n = |l: Option<String>| l.map(|l| { let v = tidy(parse_lrc(&l), "一生有你 (DJ小鱼儿版)"); (v.len(), v.first().cloned()) });
        println!("酷狗 {:?}", n(from_kugou("王小乱", "一生有你 (DJ小鱼儿版)", 243.85)));
        println!("酷狗（时长对不上） {:?}", n(from_kugou("王小乱", "一生有你 (DJ小鱼儿版)", 300.0)));
        println!("QQ {:?}", n(from_qq("王小乱", "一生有你 (DJ小鱼儿版)", 243.85)));
        println!("网易云 {:?}", n(from_ncm("316100")));
    }
    #[test]
    fn kugou() {
        let c = |id: &str, who: &str, name: &str, ms: u32| format!(r#"{{"id":"{id}","product_from":"x","accesskey":"K{id}","can_score":false,"singer":"{who}","song":"{name}","duration":{ms},"uid":"1"}}"#);
        let s = format!(r#"{{"status":200,"candidates":[{}]}}"#, [c("1", "王小乱", "一生有你", 18860), c("2", "别人", "一生有你", 243000), c("3", "王小乱", "一生有你", 243000), c("4", "王小乱", "一生有你", 182000)].join(","));
        assert_eq!(kugou_best(&s, "王小乱", "一生有你 (DJ小鱼儿版)", 243.85), Some(("3".into(), "K3".into())));
        assert_eq!(kugou_best(&s, "王小乱", "一生有你", 0.0), Some(("1".into(), "K1".into())));
        assert_eq!(kugou_best(&s, "王小乱", "一生有你", 300.0), None);
        assert_eq!(unbase64("W3RpOuS4gF0NCg==").unwrap(), "[ti:一]\r\n".as_bytes());
        assert_eq!(unbase64("a b"), None);
    }
    #[test]
    fn credits() {
        let l = |v: &[(f64, &str)]| v.iter().map(|x| (x.0, x.1.to_string())).collect::<Vec<_>>();
        // QQ 音乐、酷狗、网易云各自的开头
        assert_eq!(tidy(l(&[(0.0, "一生有你 (DJ小鱼儿版) - 王小乱"), (0.6, "词：卢庚戌"), (1.9, "编曲：DJ小鱼儿"), (3.8, "多少人曾爱慕你"), (7.5, "他说：再见")]), "一生有你 (DJ小鱼儿版)"), l(&[(3.8, "多少人曾爱慕你"), (7.5, "他说：再见")]));
        assert_eq!(tidy(l(&[(0.0, "王小乱 - 一生有你"), (0.7, "作词 : Wonderful"), (1.0, "Lyrics by：Dan Balan"), (2.0, ""), (3.0, "窗外的天气")]), "一生有你"), l(&[(3.0, "窗外的天气")]));
        // 全是制作信息或只有一句提示时原样留着
        assert_eq!(tidy(l(&[(0.0, "作曲：甲")]), "x").len(), 1);
        assert_eq!(tidy(l(&[(0.0, "此歌曲为没有填词的纯音乐，请您欣赏")]), "x").len(), 1);
    }
    #[test]
    fn choose() {
        // 取自真实的搜索结果格式
        let song = |mid: &str, name: &str, sec: u32, who: &str| format!(r#"{{"albumid":1,"albumname":"x","interval":{sec},"singer":[{{"id":1,"mid":"m","name":"{who}","name_hilight":"y"}}],"songid":2,"songmid":"{mid}","songname":"{name}","songname_hilight":"z"}}"#);
        let s = format!("[{}]", [song("live", "三国恋 (Live)", 157, "Tank吕建忠"), song("ok", "三国恋", 246, "Tank吕建忠"), song("cover", "三国恋", 246, "别人")].join(","));
        assert_eq!(best(&s, "Tank吕建忠", "三国恋", 246.2).as_deref(), Some("ok"));
        assert_eq!(best(&s, "Tank吕建忠", "三国恋", 157.0).as_deref(), Some("live"));
        assert_eq!(best(&s, "周杰伦", "三国恋", 246.0), None);
        assert_eq!(best(&s, "Tank吕建忠", "晴天", 246.0), None);
        assert_eq!(plain("晴天 (Live版) "), "晴天");
    }
    #[test]
    fn json() {
        let s = r#"{"id":1,"plainLyrics":null,"syncedLyrics":"[00:01.00] \"a\"\n[00:02.00] \u4f60\ud83d\ude00"}"#;
        assert_eq!(json_str(s, "syncedLyrics").unwrap(), "[00:01.00] \"a\"\n[00:02.00] 你😀");
        assert_eq!(json_str(s, "plainLyrics"), None);
        assert_eq!(json_str(r#"{"a":"断"#, "a"), None);
        assert_eq!(enc("a\"&你"), "a%22%26%E4%BD%A0");
    }
}
