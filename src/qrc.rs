//! QQ 音乐的本地歌词：它每放一首歌都会把歌词存进缓存目录（歌手 - 歌名 - 秒数 - 专辑_qm.qrc），
//! 直接读这份，和 QQ 音乐里显示的一字不差。文件先异或、再用它自己改过的 3DES 加密，里面是 zlib 压缩的内容。
use std::path::PathBuf;

/// 歌词缓存目录；没装 QQ 音乐时没有
pub fn dir() -> Option<PathBuf> {
    let ini = std::fs::read(PathBuf::from(std::env::var_os("APPDATA")?).join("Tencent").join("QQMusic").join("WebkitCachePath.ini")).ok()?;
    let s = crate::plugin::decode(&ini);
    let d = PathBuf::from(s.lines().find_map(|l| l.trim().strip_prefix("Path="))?.trim()).parent()?.join("QQMusicLyricNew");
    d.is_dir().then_some(d)
}

/// 比较名字用：只留字母、数字和文字（文件名里的斜杠等符号被 QQ 音乐换成了下划线）
pub fn norm(s: &str) -> String { s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect() }

/// 这首歌的本地歌词；dur 是秒，用来区分同名的不同版本。有文件但里面没有带时间的歌词（纯音乐）时返回空列表
pub fn local(dir: &std::path::Path, artist: &str, title: &str, dur: f64) -> Option<Vec<(f64, String)>> {
    let want = norm(artist) + &norm(title);
    if want.is_empty() { return None; }
    let mut best: Option<(f64, std::time::SystemTime, PathBuf)> = None;
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(parts) = name.strip_suffix("_qm.qrc").map(|s| s.split(" - ").collect::<Vec<_>>()) else { continue };
        // 歌手、歌名里也可能有「 - 」，所以找那段纯数字的秒数，看它前面是不是正好是歌手加歌名
        let Some(sec) = (2..parts.len()).find_map(|i| (parts[i].bytes().all(|c| c.is_ascii_digit()) && norm(&parts[..i].concat()) == want).then(|| parts[i].parse::<f64>().ok()).flatten()) else { continue };
        let off = if dur > 0.0 { (sec - dur).abs() } else { 0.0 };
        if off > 2.5 { continue; }
        let at = e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
        if best.as_ref().is_none_or(|b| off < b.0 || off == b.0 && at > b.1) { best = Some((off, at, e.path())); }
    }
    Some(parse(&decrypt(std::fs::read(best?.2).ok()?)?))
}

pub fn unxml(s: &str) -> String {
    s.replace("&apos;", "'").replace("&quot;", "\"").replace("&lt;", "<").replace("&gt;", ">").replace("&nbsp;", " ").replace("&#10;", "\n").replace("&#13;", "").replace("&amp;", "&")
}

/// 逐字歌词：[起始毫秒,时长]字(起始,时长)字(起始,时长)……；没有逐字时间的歌是普通的 [分:秒] 格式
fn parse(s: &str) -> Vec<(f64, String)> {
    let body = match s.find("LyricContent=\"") {
        Some(i) => { let r = &s[i + 14..]; unxml(&r[..r.rfind("\"/>").unwrap_or(r.len())]) }
        None => s.to_string(),
    };
    let mut v = vec![];
    for l in body.lines() {
        let Some((head, rest)) = l.trim().strip_prefix('[').and_then(|x| x.split_once(']')) else { continue };
        let Some(ms) = head.split_once(',').and_then(|(a, b)| { b.trim().parse::<u32>().ok()?; a.trim().parse::<u32>().ok() }) else { continue };
        v.push((ms as f64 / 1000.0, words(rest)));
    }
    if v.is_empty() { crate::media::parse_lrc(&body) } else { v }
}
/// 去掉每个字后面的 (起始,时长)
fn words(s: &str) -> String {
    let (mut out, mut r) = (String::new(), s);
    while let Some(i) = r.find('(') {
        let t = &r[i + 1..];
        match t.find(')') {
            Some(j) if t[..j].split_once(',').is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && a.bytes().chain(b.bytes()).all(|c| c.is_ascii_digit())) => { out.push_str(&r[..i]); r = &t[j + 1..]; }
            _ => { out.push_str(&r[..=i]); r = t; }
        }
    }
    out.push_str(r);
    out.trim().to_string()
}

fn decrypt(mut b: Vec<u8>) -> Option<String> {
    for (i, x) in b.iter_mut().enumerate() { *x ^= MASK[if i > 0x7FFF { i % 0x7FFF } else { i } & 0x7F]; }
    // 开头是一行明文 [offset:0]，后面才是密文
    let from = if b.starts_with(b"[offset:") { b.iter().position(|c| *c == b'\n')? + 1 } else { 11.min(b.len()) };
    let keys = [schedule(&KEY[16..], true), schedule(&KEY[8..], false), schedule(&KEY[..], true)];
    let mut data = b.split_off(from);
    for c in data.chunks_exact_mut(8) { for k in &keys { des(c, k); } }
    String::from_utf8(inflate(data.get(2..)?)?).ok()
}

// ---------- QQ 音乐的 DES：位的顺序和几个 S 盒的数值与标准 DES 不同，所以不能用现成的 ----------
// 算法细节参考了公开的分析：WXRIW/QQMusicDecoder、chenmozhijin/LDDC

const KEY: &[u8; 24] = b"!@#)(*$%123ZXC!@!@#)(NHL";
const MASK: [u8; 128] = [
    0xc3, 0x4a, 0xd6, 0xca, 0x90, 0x67, 0xf7, 0x52, 0xd8, 0xa1, 0x66, 0x62, 0x9f, 0x5b, 0x09, 0x00, 0xc3, 0x5e, 0x95, 0x23, 0x9f, 0x13, 0x11, 0x7e, 0xd8, 0x92, 0x3f, 0xbc, 0x90, 0xbb, 0x74, 0x0e,
    0xc3, 0x47, 0x74, 0x3d, 0x90, 0xaa, 0x3f, 0x51, 0xd8, 0xf4, 0x11, 0x84, 0x9f, 0xde, 0x95, 0x1d, 0xc3, 0xc6, 0x09, 0xd5, 0x9f, 0xfa, 0x66, 0xf9, 0xd8, 0xf0, 0xf7, 0xa0, 0x90, 0xa1, 0xd6, 0xf3,
    0xc3, 0xf3, 0xd6, 0xa1, 0x90, 0xa0, 0xf7, 0xf0, 0xd8, 0xf9, 0x66, 0xfa, 0x9f, 0xd5, 0x09, 0xc6, 0xc3, 0x1d, 0x95, 0xde, 0x9f, 0x84, 0x11, 0xf4, 0xd8, 0x51, 0x3f, 0xaa, 0x90, 0x3d, 0x74, 0x47,
    0xc3, 0x0e, 0x74, 0xbb, 0x90, 0xbc, 0x3f, 0x92, 0xd8, 0x7e, 0x11, 0x13, 0x9f, 0x23, 0x95, 0x5e, 0xc3, 0x00, 0x09, 0x5b, 0x9f, 0x62, 0x66, 0xa1, 0xd8, 0x52, 0xf7, 0x67, 0x90, 0xca, 0xd6, 0x4a,
];
const SBOX: [[u8; 64]; 8] = [
    [14, 4, 13, 1, 2, 15, 11, 8, 3, 10, 6, 12, 5, 9, 0, 7, 0, 15, 7, 4, 14, 2, 13, 1, 10, 6, 12, 11, 9, 5, 3, 8, 4, 1, 14, 8, 13, 6, 2, 11, 15, 12, 9, 7, 3, 10, 5, 0, 15, 12, 8, 2, 4, 9, 1, 7, 5, 11, 3, 14, 10, 0, 6, 13],
    [15, 1, 8, 14, 6, 11, 3, 4, 9, 7, 2, 13, 12, 0, 5, 10, 3, 13, 4, 7, 15, 2, 8, 15, 12, 0, 1, 10, 6, 9, 11, 5, 0, 14, 7, 11, 10, 4, 13, 1, 5, 8, 12, 6, 9, 3, 2, 15, 13, 8, 10, 1, 3, 15, 4, 2, 11, 6, 7, 12, 0, 5, 14, 9],
    [10, 0, 9, 14, 6, 3, 15, 5, 1, 13, 12, 7, 11, 4, 2, 8, 13, 7, 0, 9, 3, 4, 6, 10, 2, 8, 5, 14, 12, 11, 15, 1, 13, 6, 4, 9, 8, 15, 3, 0, 11, 1, 2, 12, 5, 10, 14, 7, 1, 10, 13, 0, 6, 9, 8, 7, 4, 15, 14, 3, 11, 5, 2, 12],
    [7, 13, 14, 3, 0, 6, 9, 10, 1, 2, 8, 5, 11, 12, 4, 15, 13, 8, 11, 5, 6, 15, 0, 3, 4, 7, 2, 12, 1, 10, 14, 9, 10, 6, 9, 0, 12, 11, 7, 13, 15, 1, 3, 14, 5, 2, 8, 4, 3, 15, 0, 6, 10, 10, 13, 8, 9, 4, 5, 11, 12, 7, 2, 14],
    [2, 12, 4, 1, 7, 10, 11, 6, 8, 5, 3, 15, 13, 0, 14, 9, 14, 11, 2, 12, 4, 7, 13, 1, 5, 0, 15, 10, 3, 9, 8, 6, 4, 2, 1, 11, 10, 13, 7, 8, 15, 9, 12, 5, 6, 3, 0, 14, 11, 8, 12, 7, 1, 14, 2, 13, 6, 15, 0, 9, 10, 4, 5, 3],
    [12, 1, 10, 15, 9, 2, 6, 8, 0, 13, 3, 4, 14, 7, 5, 11, 10, 15, 4, 2, 7, 12, 9, 5, 6, 1, 13, 14, 0, 11, 3, 8, 9, 14, 15, 5, 2, 8, 12, 3, 7, 0, 4, 10, 1, 13, 11, 6, 4, 3, 2, 12, 9, 5, 15, 10, 11, 14, 1, 7, 6, 0, 8, 13],
    [4, 11, 2, 14, 15, 0, 8, 13, 3, 12, 9, 7, 5, 10, 6, 1, 13, 0, 11, 7, 4, 9, 1, 10, 14, 3, 5, 12, 2, 15, 8, 6, 1, 4, 11, 13, 12, 3, 7, 14, 10, 15, 6, 8, 0, 5, 9, 2, 6, 11, 13, 8, 1, 4, 10, 7, 9, 5, 0, 15, 14, 2, 3, 12],
    [13, 2, 8, 4, 6, 15, 11, 1, 10, 9, 3, 14, 5, 0, 12, 7, 1, 15, 13, 8, 10, 3, 7, 4, 12, 5, 6, 11, 0, 14, 9, 2, 7, 11, 4, 1, 9, 12, 14, 2, 0, 6, 10, 13, 15, 3, 5, 8, 2, 1, 14, 7, 4, 10, 8, 13, 15, 12, 9, 0, 3, 5, 6, 11],
];

/// 8 字节里的第 b 位（每 4 字节倒着数），放到第 c 位
fn bit(a: &[u8], b: usize, c: u32) -> u32 { ((a[b / 32 * 4 + 3 - b % 32 / 8] >> (7 - b % 8)) as u32 & 1) << c }
fn bitr(a: u32, b: u32, c: u32) -> u32 { ((a >> (31 - b)) & 1) << c }
fn bitl(a: u32, b: u32, c: u32) -> u32 { ((a << b) & 0x8000_0000) >> c }

/// 16 轮的子密钥，每个 48 位
fn schedule(key: &[u8], decrypt: bool) -> [u64; 16] {
    const SHIFT: [u32; 16] = [1, 1, 2, 2, 2, 2, 2, 2, 1, 2, 2, 2, 2, 2, 2, 1];
    const C: [usize; 28] = [56, 48, 40, 32, 24, 16, 8, 0, 57, 49, 41, 33, 25, 17, 9, 1, 58, 50, 42, 34, 26, 18, 10, 2, 59, 51, 43, 35];
    const D: [usize; 28] = [62, 54, 46, 38, 30, 22, 14, 6, 61, 53, 45, 37, 29, 21, 13, 5, 60, 52, 44, 36, 28, 20, 12, 4, 27, 19, 11, 3];
    const PICK: [u32; 48] = [13, 16, 10, 23, 0, 4, 2, 27, 14, 5, 20, 9, 22, 18, 11, 3, 25, 7, 15, 6, 26, 19, 12, 1, 40, 51, 30, 36, 46, 54, 29, 39, 50, 44, 32, 47, 43, 48, 38, 55, 33, 52, 45, 41, 49, 35, 28, 31];
    let (mut c, mut d) = (0u32, 0u32);
    for i in 0..28 { c |= bit(key, C[i], 31 - i as u32); d |= bit(key, D[i], 31 - i as u32); }
    let mut k = [0u64; 16];
    for i in 0..16 {
        c = ((c << SHIFT[i]) | (c >> (28 - SHIFT[i]))) & 0xffff_fff0;
        d = ((d << SHIFT[i]) | (d >> (28 - SHIFT[i]))) & 0xffff_fff0;
        let to = if decrypt { 15 - i } else { i };
        for j in 0..48 { k[to] |= (if j < 24 { bitr(c, PICK[j], 0) } else { bitr(d, PICK[j] - 27, 0) } as u64) << (47 - j); }
    }
    k
}

fn round(s: u32, key: u64) -> u32 {
    const P: [u32; 32] = [15, 6, 19, 20, 28, 11, 27, 16, 0, 14, 22, 25, 4, 17, 30, 9, 1, 7, 23, 13, 31, 26, 2, 8, 18, 12, 29, 5, 21, 10, 3, 24];
    // 32 位扩成 48 位
    let a = bitl(s, 31, 0) | (s & 0xf000_0000) >> 1 | bitl(s, 4, 5) | bitl(s, 3, 6) | (s & 0x0f00_0000) >> 3 | bitl(s, 8, 11) | bitl(s, 7, 12) | (s & 0x00f0_0000) >> 5 | bitl(s, 12, 17) | bitl(s, 11, 18) | (s & 0x000f_0000) >> 7 | bitl(s, 16, 23);
    let b = bitl(s, 15, 0) | (s & 0xf000) << 15 | bitl(s, 20, 5) | bitl(s, 19, 6) | (s & 0xf00) << 13 | bitl(s, 24, 11) | bitl(s, 23, 12) | (s & 0xf0) << 11 | bitl(s, 28, 17) | bitl(s, 27, 18) | (s & 0xf) << 9 | bitl(s, 0, 23);
    let x = (((a >> 8) as u64) << 24 | (b >> 8) as u64) ^ key;
    let mut out = 0u32;
    for (i, sbox) in SBOX.iter().enumerate() {
        let g = (x >> (42 - 6 * i)) as usize & 63;
        out |= (sbox[(g & 32) | ((g & 31) >> 1) | ((g & 1) << 4)] as u32) << (28 - 4 * i);
    }
    (0..32).fold(0, |v, i| v | bitl(out, P[i as usize], i))
}

/// 加解密一个 8 字节的块（方向由子密钥的顺序决定）
fn des(b: &mut [u8], keys: &[u64; 16]) {
    let (mut l, mut r) = (0u32, 0u32);
    for i in 0..32 { let p = 57 + 2 * (i / 8) - 8 * (i % 8); l |= bit(b, p, 31 - i as u32); r |= bit(b, p - 1, 31 - i as u32); }
    for k in &keys[..15] { (l, r) = (r, round(r, *k) ^ l); }
    l ^= round(r, keys[15]);
    for (i, o) in b.iter_mut().enumerate() {
        let j = (i as u32 + 4) % 8;
        *o = (0..4).fold(0, |v, m| v | bitr(r, j + 8 * m, 7 - 2 * m) | bitr(l, j + 8 * m, 6 - 2 * m)) as u8;
    }
}

// ---------- 解压（deflate） ----------

struct Bits<'a> { d: &'a [u8], at: usize, hold: u32, n: u32 }
impl Bits<'_> {
    fn get(&mut self, n: u32) -> Option<usize> {
        while self.n < n { self.hold |= (*self.d.get(self.at)? as u32) << self.n; self.at += 1; self.n += 8; }
        let v = self.hold & ((1 << n) - 1);
        self.hold >>= n;
        self.n -= n;
        Some(v as usize)
    }
    /// 按码表读一个符号
    fn sym(&mut self, h: &Huff) -> Option<usize> {
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for len in 1..16 {
            code |= self.get(1)? as i32;
            let n = h.count[len] as i32;
            if code - n < first { return h.symbol.get((index + code - first) as usize).map(|s| *s as usize); }
            index += n;
            first = (first + n) << 1;
            code <<= 1;
        }
        None
    }
}
/// 码表：各长度的码有几个，以及按码的顺序排好的符号
struct Huff { count: [u16; 16], symbol: Vec<u16> }
fn huff(lens: &[u8]) -> Huff {
    let mut count = [0u16; 16];
    for l in lens { count[*l as usize & 15] += 1; }
    let mut at = [0u16; 16];
    for i in 1..15 { at[i + 1] = at[i] + count[i]; }
    let mut symbol = vec![0u16; lens.len()];
    for (s, l) in lens.iter().enumerate() { if *l != 0 { symbol[at[*l as usize & 15] as usize] = s as u16; at[*l as usize & 15] += 1; } }
    Huff { count, symbol }
}

/// 解开 deflate 数据（不含 zlib 的两字节头）；歌词很小，超过 4 MB 就当作坏数据
fn inflate(d: &[u8]) -> Option<Vec<u8>> {
    const LEN: [u16; 29] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
    const LEN_X: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
    const FAR: [u16; 30] = [1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577];
    const FAR_X: [u8; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];
    const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
    let mut b = Bits { d, at: 0, hold: 0, n: 0 };
    let mut out: Vec<u8> = vec![];
    loop {
        let last = b.get(1)?;
        let (lit, far) = match b.get(2)? {
            // 不压缩的一段
            0 => {
                (b.hold, b.n) = (0, 0);
                let n = *d.get(b.at)? as usize | (*d.get(b.at + 1)? as usize) << 8;
                out.extend_from_slice(d.get(b.at + 4..b.at + 4 + n)?);
                b.at += 4 + n;
                if last == 1 { break; }
                continue;
            }
            1 => {
                let mut l = [8u8; 288];
                l[144..256].fill(9);
                l[256..280].fill(7);
                (huff(&l), huff(&[5; 30]))
            }
            2 => {
                let (nl, nf, nc) = (b.get(5)? + 257, b.get(5)? + 1, b.get(4)? + 4);
                let mut c = [0u8; 19];
                for o in &ORDER[..nc] { c[*o] = b.get(3)? as u8; }
                let c = huff(&c);
                let mut l: Vec<u8> = vec![];
                while l.len() < nl + nf {
                    let (v, n) = match b.sym(&c)? {
                        s @ 0..=15 => (s as u8, 1),
                        16 => (*l.last()?, 3 + b.get(2)?),
                        17 => (0, 3 + b.get(3)?),
                        _ => (0, 11 + b.get(7)?),
                    };
                    l.resize(l.len() + n, v);
                }
                if l.len() != nl + nf { return None; }
                (huff(&l[..nl]), huff(&l[nl..]))
            }
            _ => return None,
        };
        loop {
            match b.sym(&lit)? {
                s @ 0..=255 => out.push(s as u8),
                256 => break,
                s @ 257..=285 => {
                    let n = LEN[s - 257] as usize + b.get(LEN_X[s - 257] as u32)?;
                    let f = b.sym(&far).filter(|f| *f < 30)?;
                    let back = FAR[f] as usize + b.get(FAR_X[f] as u32)?;
                    if back > out.len() { return None; }
                    for _ in 0..n { out.push(out[out.len() - back]); }
                }
                _ => return None,
            }
            if out.len() > 4 << 20 { return None; }
        }
        if last == 1 { break; }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn text() {
        assert_eq!(words("一(0,35)生(35,35) ((175,35)DJ(210,35)版(350,35))(385,35)"), "一生 (DJ版)");
        assert_eq!(words("(笑) a(1,2)"), "(笑) a");
        let v = parse("<QrcInfos>\n<Lyric_1 LyricType=\"1\" LyricContent=\"[ti:x]\n[offset:0]\n[3821,3776]多(3821,248)少(4069,208)\n[7600,10]It&apos;s(7600,5)\n\"/>\n</QrcInfos>");
        assert_eq!(v, [(3.821, "多少".to_string()), (7.6, "It's".to_string())]);
        assert_eq!(parse("[ti:x]\n[00:01.50]一\n"), [(1.5, "一".to_string())]);
        assert_eq!(norm("BY2_林俊杰 - 凑热闹 (Live)"), "by2林俊杰凑热闹live");
    }
    /// 拿本机 QQ 音乐缓存里的全部歌词试一遍：set QRC_DIR=D:\QQMusicCache\QQMusicLyricNew && cargo test sweep -- --ignored --nocapture
    #[test]
    #[ignore]
    fn sweep() {
        let dir = std::env::var("QRC_DIR").unwrap();
        let (mut ok, mut bad) = (0, vec![]);
        for e in std::fs::read_dir(&dir).unwrap().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".qrc") { continue; }
            match decrypt(std::fs::read(e.path()).unwrap()).map(|s| parse(&s)) { Some(v) => { ok += 1; if v.len() < 3 { println!("没有歌词: {name} {v:?}"); } } None => bad.push(name) }
        }
        println!("解开 {ok} 个，失败 {}: {bad:?}", bad.len());
        if let Ok(k) = std::env::var("QRC_SONG") {
            let p: Vec<&str> = k.split('|').collect();
            let v = local(std::path::Path::new(&dir), p[0], p[1], p[2].parse().unwrap());
            println!("{:?}", v.map(|v| v.into_iter().take(12).collect::<Vec<_>>()));
        }
        assert!(bad.is_empty());
    }
}
