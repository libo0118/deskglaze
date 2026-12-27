//! 更新页里的「更新内容」：把发布说明（Markdown）整理成一行一行好显示的文字。只认说明里用到的几种写法，其余当普通文字

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind { /** 大标题 */ Head, /** 小标题 */ Sub, Item, Text }
pub type Line = (Kind, String);

/// 最多留多少行、一行多少字，防止写坏的说明拖慢界面
const LINES: usize = 400;
const CHARS: usize = 400;

pub fn parse(s: &str) -> Vec<Line> {
    let (mut o, mut skip, mut code): (Vec<Line>, _, _) = (vec![], false, false);
    let all: Vec<&str> = s.lines().map(str::trim).collect();
    for (i, l) in all.iter().enumerate() {
        if o.len() >= LINES { break; }
        if l.starts_with("```") { code = !code; continue; }
        if code { if !skip { push(&mut o, Kind::Text, l); } continue; }
        let n = l.chars().take_while(|c| *c == '#').count();
        if (1..=6).contains(&n) && l[n..].starts_with(' ') {
            // 已经在程序里了，不用再告诉怎么下载
            if n <= 2 { skip = l.contains("下载") || l.to_lowercase().contains("download"); }
            if !skip { push(&mut o, if n <= 2 { Kind::Head } else { Kind::Sub }, &plain(&l[n..])); }
            continue;
        }
        if skip || rule(l) { continue; }
        if let Some(r) = l.strip_prefix('|') {
            // 表格：表头下面有一行横线，表头本身不要
            if all.get(i + 1).is_some_and(|x| x.starts_with('|') && rule(x)) { continue; }
            let v: Vec<String> = r.trim_end_matches('|').split('|').map(plain).filter(|c| !c.is_empty()).collect();
            if let Some((a, b)) = v.split_first() { push(&mut o, Kind::Item, &if b.is_empty() { a.clone() } else { format!("{a}：{}", b.join(" · ")) }); }
        } else if let Some(r) = ["- ", "* ", "+ "].iter().find_map(|m| l.strip_prefix(m)) {
            push(&mut o, Kind::Item, &plain(r));
        } else {
            // 整行加粗的当小标题
            let bold = l.strip_prefix("**").and_then(|x| x.strip_suffix("**")).filter(|x| !x.contains("**"));
            match bold { Some(b) => push(&mut o, Kind::Sub, &plain(b)), None => push(&mut o, Kind::Text, &plain(l.trim_start_matches("> "))) }
        }
    }
    // 下面没有内容的标题不要
    let level = |k: Kind| match k { Kind::Head => 2, Kind::Sub => 1, _ => 0 };
    (0..o.len()).filter(|i| level(o[*i].0) == 0 || o[i + 1..].iter().find(|x| level(x.0) != 1 || level(o[*i].0) == 1).is_some_and(|x| level(x.0) == 0)).map(|i| o[i].clone()).collect()
}

fn push(o: &mut Vec<Line>, k: Kind, s: &str) {
    // 控制字符和改变文字方向的都不要
    let bad = |c: char| c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let mut t: String = s.chars().filter(|c| !bad(*c)).collect();
    if let Some((i, _)) = t.char_indices().nth(CHARS) { t.truncate(i); t.push('…'); }
    if !t.trim().is_empty() { o.push((k, t.trim().into())); }
}
/// 只有横线的行：分隔线，或表格里表头下面那行
fn rule(l: &str) -> bool { l.contains("--") && l.chars().all(|c| matches!(c, '-' | '|' | ':' | ' ')) }

/// 去掉一行里的标记：加粗、代码，链接只留文字，图片不要
fn plain(s: &str) -> String {
    let (mut o, mut s) = (String::new(), s.trim());
    while let Some(i) = s.find('[') {
        let link = s[i..].find("](").map(|m| i + m).and_then(|m| s[m..].find(')').map(|e| (m, m + e)));
        let Some((m, e)) = link else { break };
        let pic = s[..i].ends_with('!');
        o += if pic { &s[..i - 1] } else { &s[..i] };
        if !pic { o += &s[i + 1..m]; }
        s = &s[e + 1..];
    }
    (o + s).replace("**", "").replace('`', "").trim().into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use Kind::*;

    #[test]
    fn reads_release_notes() {
        let s = "简介，`代码`。\r\n\r\n## 下载哪一个\r\n- 大多数电脑：x64\r\n**打不开**：看[这里](https://a)\r\n\r\n## 新功能\r\n\r\n**界面**\r\n\r\n- **缩放**：放大 (#51)\r\n  - 里层\r\n\r\n| 插件 | 做什么 |\r\n| --- | :-: |\r\n| **猫** | 陪你 |\r\n\r\n1. 复制[模板](https://b/c)到仓库\r\n---\r\n![图](x.png)\r\n### 小节\r\n文字 [没写完\r\n## 空的\r\n**也空**\r\n";
        let want = [(Text, "简介，代码。"), (Head, "新功能"), (Sub, "界面"), (Item, "缩放：放大 (#51)"), (Item, "里层"), (Item, "猫：陪你"), (Text, "1. 复制模板到仓库"), (Sub, "小节"), (Text, "文字 [没写完")];
        assert_eq!(parse(s), want.map(|(k, t)| (k, t.to_string())));
    }
    #[test]
    fn survives_anything() {
        assert!(parse("").is_empty() && parse("## 只有标题").is_empty());
        assert_eq!(parse(&"长".repeat(5000))[0].1.chars().count(), CHARS + 1);
        assert_eq!(parse(&"- a\n".repeat(5000)).len(), LINES);
        assert_eq!(parse("a\u{202e}b\u{7}c"), [(Text, "abc".into())]);
        for s in ["[", "](", "[](", "![](a)", "|", "||", "|--", "#", "# ", "**", "****", "```", "[a](b", "！[甲](乙)丙[丁"] { parse(s); }
    }
}
