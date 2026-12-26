//! 校验文件解析：按行喂给每种格式的状态机，整份文件只属于其中一种格式才算识别成功。
//!
//! 语法规则移植自 OpenHashTab 的 SumFile 模块（GPL-3.0-or-later，(c) namazso），
//! 改为在解码后的字符上工作，不再处理编码和手工切片。
use crate::tags::{digest_size, Tag, NAMES};

const MAX_DIGEST: usize = 128;
/// 一行/一条记录里最多的摘要个数。
const MAX_DIGESTS: usize = 16;
const MAX_LINE: usize = 0x20000;
const MAX_ENTRIES: usize = 0x100000;
/// 条目之间允许夹杂的无关文本上限，免得把大文件里零星的一行当成校验文件。
const MAX_GAP: usize = 0x40000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// 可能为空：来源没有写文件名，或文件名被截断了。
    pub name: String,
    pub tag: Tag,
    pub digest: Vec<u8>,
}

type Line = [char];

// ---------------------------------------------------------------- 编码

/// 把字节解码为文本。`ansi` 用来解码既非 UTF-16 也非 UTF-8 的内容（系统代码页）。
/// 含 NUL 又不像 UTF-16 的二进制返回 None。
pub fn decode(data: &[u8], ansi: impl Fn(&[u8]) -> String) -> Option<String> {
    let utf16 = |big: bool| {
        let units = data.chunks_exact(2).map(|c| if big { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) });
        char::decode_utf16(units).map(|c| c.unwrap_or('\u{FFFD}')).collect::<String>()
    };
    if data.starts_with(&[0xFF, 0xFE]) {
        return Some(utf16(false));
    }
    if data.starts_with(&[0xFE, 0xFF]) {
        return Some(utf16(true));
    }
    let mut zeros = [0usize; 2];
    for (i, _) in data.iter().take(256).enumerate().filter(|(_, b)| **b == 0) {
        zeros[i % 2] += 1;
    }
    if zeros[0] != zeros[1] {
        return Some(utf16(zeros[0] > zeros[1]));
    }
    if zeros[0] != 0 {
        return None;
    }
    // 先排除控制字符，避免白白转换二进制文件。
    let control = |i: usize, b: u8| (b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r' | 0x0B | 0x0C) || b == 0x7F) && !(b == 0x1A && i + 1 == data.len());
    if data.iter().enumerate().any(|(i, b)| control(i, *b)) {
        return None;
    }
    Some(match std::str::from_utf8(data) {
        Ok(text) => text.to_owned(),
        Err(_) => ansi(data),
    })
}

// ---------------------------------------------------------------- 小工具

fn blank(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\x0B' | '\x0C')
}

fn trim_start(mut s: &Line) -> &Line {
    while let [c, rest @ ..] = s {
        if !blank(*c) {
            break;
        }
        s = rest;
    }
    s
}

fn trim_end(mut s: &Line) -> &Line {
    while let [rest @ .., c] = s {
        if !blank(*c) {
            break;
        }
        s = rest;
    }
    s
}

fn trim(s: &Line) -> &Line {
    trim_end(trim_start(s))
}

/// 第一个空白之前的部分，以及从该空白开始的其余部分。
fn token(s: &Line) -> (&Line, &Line) {
    s.split_at(s.iter().position(|c| blank(*c)).unwrap_or(s.len()))
}

/// 最后一个空白之后的部分，以及它之前的部分。
fn last_token(s: &Line) -> (&Line, &Line) {
    let at = s.iter().rposition(|c| blank(*c)).map_or(0, |i| i + 1);
    (&s[..at], &s[at..])
}

fn split_once(s: &Line, c: char) -> Option<(&Line, &Line)> {
    let at = s.iter().position(|x| *x == c)?;
    Some((&s[..at], &s[at + 1..]))
}

fn starts(s: &Line, prefix: &str) -> bool {
    let mut it = s.iter();
    prefix.chars().all(|p| it.next().is_some_and(|c| *c == p))
}

fn starts_nocase(s: &Line, prefix: &str) -> bool {
    let mut it = s.iter();
    prefix.chars().all(|p| it.next().is_some_and(|c| c.eq_ignore_ascii_case(&p)))
}

fn equals_nocase(s: &Line, text: &str) -> bool {
    s.len() == text.len() && starts_nocase(s, text)
}

fn string(s: &Line) -> String {
    s.iter().collect()
}

fn number(s: &Line) -> bool {
    !s.is_empty() && s.iter().all(char::is_ascii_digit)
}

/// 去掉空白和一对外层引号。
fn clean_name(s: &Line) -> &Line {
    match trim(s) {
        ['"', inner @ .., '"'] => inner,
        s => s,
    }
}

/// 是否可能是 Windows 文件名，免得松散的格式吞掉坏行。
fn is_file_name(s: &Line) -> bool {
    !s.is_empty()
        && s.iter().enumerate().all(|(i, c)| match c {
            '<' | '>' | '"' | '|' | '?' | '*' => false,
            ':' => i == 1 && s[0].is_ascii_alphabetic(),
            _ => true,
        })
}

/// PowerShell 表格会把放不下的路径截断成 "..."。
fn is_truncated(s: &Line) -> bool {
    s.ends_with(&['.', '.', '.']) || s.ends_with(&['…'])
}

/// 纯装饰的分隔行。
fn is_rule(s: &Line) -> bool {
    s.len() >= 3 && s.iter().all(|c| blank(*c) || matches!(c, '-' | '=' | '_' | '*' | '~' | '+'))
}

fn is_comment(s: &Line) -> bool {
    matches!(s.first(), Some('#' | ';'))
}

// ---------------------------------------------------------------- 名称

/// 去掉允许的标点并转小写；出现其他字符则不是名称。
fn normalize(s: &Line) -> Option<String> {
    let mut key = String::new();
    for c in s {
        if c.is_ascii_alphanumeric() {
            if key.len() == 24 {
                return None;
            }
            key.push(c.to_ascii_lowercase());
        } else if !matches!(c, ' ' | '-' | '_' | '/' | '(' | ')') {
            return None;
        }
    }
    (!key.is_empty()).then_some(key)
}

fn find_tag(s: &Line) -> Tag {
    normalize(s).and_then(|key| NAMES.iter().find(|(name, _)| *name == key)).map_or(Tag::Unknown, |(_, tag)| *tag)
}

fn fits(tag: Tag, digest: &[u8]) -> bool {
    let size = digest_size(tag);
    size == 0 || size == digest.len()
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Field {
    Other,
    Path,
    Name,
    Algorithm,
    Hash,
    Digest(Tag),
}

impl Field {
    fn is_digest(self) -> bool {
        matches!(self, Field::Hash | Field::Digest(_))
    }

    fn of(s: &Line) -> Field {
        let Some(key) = normalize(s) else { return Field::Other };
        match key.as_str() {
            "path" | "fullpath" | "fullname" | "filepath" | "literalpath" => Field::Path,
            "name" | "filename" | "file" => Field::Name,
            "algorithm" | "hashalgorithm" => Field::Algorithm,
            "hash" | "filehash" | "hashvalue" | "checksum" | "digest" => Field::Hash,
            _ => match find_tag(s) {
                Tag::Unknown => Field::Other,
                tag => Field::Digest(tag),
            },
        }
    }
}

// ---------------------------------------------------------------- 摘要

/// 可能的摘要长度：4 的倍数，外加 K12 的 33 字节。
fn is_digest_size(size: usize) -> bool {
    (4..=MAX_DIGEST).contains(&size) && (size % 4 == 0 || size == 33)
}

/// base32/base64 只接受常见长度，免得把普通单词当成摘要。
fn is_common_size(size: usize) -> bool {
    matches!(size, 16 | 20 | 24 | 28 | 32 | 48 | 64)
}

fn is_hex(s: &Line) -> bool {
    !s.is_empty() && s.iter().all(char::is_ascii_hexdigit)
}

fn pack(digits: &[u8]) -> Vec<u8> {
    digits.chunks(2).map(|p| p[0] << 4 | p[1]).collect()
}

fn hex_digest(s: &Line) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 || !is_digest_size(s.len() / 2) {
        return None;
    }
    let digits: Option<Vec<u8>> = s.iter().map(|c| c.to_digit(16).map(|d| d as u8)).collect();
    digits.map(|d| pack(&d))
}

/// 把每个 `bits` 位的符号拼成字节；末尾多出来的位必须是 0。
fn unpack_bits(values: impl Iterator<Item = u32>, bits: u32) -> Option<Vec<u8>> {
    let (mut buffer, mut have, mut out) = (0u32, 0, Vec::new());
    for v in values {
        buffer = buffer << bits | v;
        have += bits;
        if have >= 8 {
            have -= 8;
            out.push((buffer >> have) as u8);
        }
        buffer &= (1 << have) - 1;
    }
    (buffer == 0).then_some(out)
}

fn strip_padding(mut s: &Line, max: usize) -> (&Line, usize) {
    let mut padding = 0;
    while let (true, [rest @ .., '=']) = (padding < max, s) {
        s = rest;
        padding += 1;
    }
    (s, padding)
}

fn base32_digest(s: &Line) -> Option<Vec<u8>> {
    let (s, padding) = strip_padding(s, 6);
    let bits = s.len() * 5;
    if bits % 8 >= 5 || (padding > 0 && (s.len() + padding) % 8 != 0) || !is_common_size(bits / 8) {
        return None;
    }
    if s.iter().any(char::is_ascii_uppercase) && s.iter().any(char::is_ascii_lowercase) {
        return None;
    }
    let values: Option<Vec<u32>> = s
        .iter()
        .map(|c| match c {
            'A'..='Z' => Some(*c as u32 - 'A' as u32),
            'a'..='z' => Some(*c as u32 - 'a' as u32),
            '2'..='7' => Some(*c as u32 - '2' as u32 + 26),
            _ => None,
        })
        .collect();
    unpack_bits(values?.into_iter(), 5)
}

fn base64_digest(s: &Line) -> Option<Vec<u8>> {
    let (s, padding) = strip_padding(s, 2);
    if s.len() % 4 == 1 || (padding > 0 && padding != (4 - s.len() % 4) % 4) {
        return None;
    }
    let size = s.len() * 6 / 8;
    // 没有补齐符号时只接受 32 字节以上，短的太像普通单词。
    let good = if padding > 0 { is_common_size(size) || size == 4 || size == 8 } else { matches!(size, 32 | 48 | 64) };
    if !good {
        return None;
    }
    let standard = s.iter().any(|c| matches!(c, '+' | '/'));
    let url = s.iter().any(|c| matches!(c, '-' | '_'));
    if standard && url || !s.iter().any(char::is_ascii_alphanumeric) {
        return None;
    }
    let values: Option<Vec<u32>> = s
        .iter()
        .map(|c| match c {
            'A'..='Z' => Some(*c as u32 - 'A' as u32),
            'a'..='z' => Some(*c as u32 - 'a' as u32 + 26),
            '0'..='9' => Some(*c as u32 - '0' as u32 + 52),
            '+' | '-' => Some(62),
            '/' | '_' => Some(63),
            _ => None,
        })
        .collect();
    unpack_bits(values?.into_iter(), 6)
}

fn any_digest(s: &Line) -> Option<Vec<u8>> {
    hex_digest(s).or_else(|| base32_digest(s)).or_else(|| base64_digest(s))
}

/// 摘要，前面可以带算法名，如 "sha256:..."、"XXH3_..."。
fn digest_token(s: &Line) -> Option<(Tag, Vec<u8>)> {
    // 算法名自己也可能含分隔符（"sha3-256:"），所以每个分隔符都试一次。
    for i in 2..s.len().min(20) {
        if !matches!(s[i], ':' | '-' | '_') {
            continue;
        }
        let tag = find_tag(&s[..i]);
        if tag != Tag::Unknown {
            if let Some(digest) = any_digest(&s[i + 1..]).filter(|d| fits(tag, d)) {
                return Some((tag, digest));
            }
        }
    }
    any_digest(s).map(|d| (Tag::Unknown, d))
}

fn is_hex_groups(s: &Line) -> bool {
    s.iter().any(char::is_ascii_hexdigit) && s.iter().all(|c| c.is_ascii_hexdigit() || blank(*c) || matches!(c, ':' | '-'))
}

/// 分组书写的十六进制，可跨多行累积（gpg、certutil、openssl -c）。
#[derive(Default)]
struct HexGroups {
    digits: Vec<u8>,
    groups: Vec<usize>,
}

impl HexGroups {
    fn append(&mut self, s: &Line) {
        for group in s.split(|c| !c.is_ascii_hexdigit()).filter(|g| !g.is_empty()) {
            self.groups.push(group.len());
            // 超长时留一位溢出标记即可。
            let room = (2 * MAX_DIGEST + 1).saturating_sub(self.digits.len());
            self.digits.extend(group.iter().take(room).map(|c| c.to_digit(16).unwrap() as u8));
        }
    }

    fn finish(&self) -> Option<Vec<u8>> {
        let size = self.digits.len() / 2;
        if self.digits.len() % 2 != 0 || !is_digest_size(size) {
            return None;
        }
        // 多组必须等长，免得把相邻的短摘要或十六进制文件名并到一起。
        if self.groups.len() > 1 {
            let first = self.groups[0];
            if self.groups.iter().any(|g| *g != first) || !matches!(first, 2 | 4 | 8) || size < 16 {
                return None;
            }
        }
        Some(pack(&self.digits))
    }
}

fn hex_groups(s: &Line) -> Option<Vec<u8>> {
    if !is_hex_groups(s) {
        return None;
    }
    let mut groups = HexGroups::default();
    groups.append(s);
    groups.finish()
}

// ---------------------------------------------------------------- 语法公共部分

#[derive(Clone, Copy, PartialEq, Debug)]
enum Fed {
    /// 不属于该格式。
    Unfit,
    /// 合法但不是条目（空行、注释、表头）。
    Aside,
    /// 贡献了摘要。
    Part,
}

#[derive(Default)]
struct Out {
    count: usize,
    /// 第一遍只计数；第二遍才保存。
    entries: Option<Vec<Entry>>,
}

impl Out {
    fn emit(&mut self, name: impl Into<String>, tag: Tag, digest: Vec<u8>) {
        self.count += 1;
        let Some(entries) = &mut self.entries else { return };
        let tag = match (tag, digest.len()) {
            (Tag::Sha3, 28) => Tag::Sha3_224,
            (Tag::Sha3, 32) => Tag::Sha3_256,
            (Tag::Sha3, 48) => Tag::Sha3_384,
            (Tag::Sha3, 64) => Tag::Sha3_512,
            (Tag::Sha3, _) => Tag::Unknown,
            (tag, _) => tag,
        };
        entries.push(Entry { name: name.into(), tag, digest });
    }
}

trait Grammar {
    fn feed(&mut self, line: &Line, out: &mut Out) -> Fed;

    /// 文件结束，输出攒着的最后一条；残缺则返回 false。
    fn finish(&mut self, _out: &mut Out) -> bool {
        true
    }
}

// ---------------------------------------------------------------- 只有摘要

#[derive(Default)]
struct Digests;

impl Grammar for Digests {
    fn feed(&mut self, line: &Line, out: &mut Out) -> Fed {
        let r = trim(line);
        if r.is_empty() || is_comment(r) {
            return Fed::Aside;
        }
        match digest_token(r).or_else(|| hex_groups(r).map(|d| (Tag::Unknown, d))) {
            Some((tag, digest)) => {
                out.emit("", tag, digest);
                Fed::Part
            }
            // base64 可以以 "//" 开头，解析失败才当注释。
            None if starts(r, "//") => Fed::Aside,
            None => Fed::Unfit,
        }
    }
}

// ---------------------------------------------------------------- *sum、BSD、openssl、corz、fciv

#[derive(Default)]
struct Sums {
    /// 前面的注释或列标题给出的算法。
    hints: Vec<Tag>,
}

/// 还原 md5sum 的反斜杠转义；有非法转义时返回 None。
fn unescape(s: &Line) -> Option<String> {
    let mut out = String::new();
    let mut it = s.iter();
    while let Some(c) = it.next() {
        out.push(match c {
            '\\' => match it.next()? {
                '\\' => '\\',
                'n' => '\n',
                'r' => '\r',
                _ => return None,
            },
            c => *c,
        });
    }
    Some(out)
}

impl Sums {
    fn read_hint(&mut self, comment: &Line) {
        let body = trim(&comment[if comment[0] == '/' { 2 } else { 1 }..]);
        let name = match split_once(body, '#') {
            // corz："#md5#文件名#2010.07.28@13.45:52"
            Some((name, _)) if comment[0] == '#' => name,
            _ => {
                // Gentoo："# SHA512 HASH"
                let (name, rest) = token(body);
                let rest = trim(rest);
                let words = ["hash", "hashes", "sum", "sums", "checksum", "checksums", "digest", "digests"];
                if !rest.is_empty() && !words.iter().any(|w| equals_nocase(rest, w)) {
                    return;
                }
                name
            }
        };
        let tag = find_tag(name);
        if tag != Tag::Unknown {
            self.hints = vec![tag];
        }
    }

    /// "SHA256 (name) = digest" 或 "SHA256(name)= digest"
    fn tagged(line: &Line, escaped: bool, out: &mut Out) -> Option<()> {
        let tag_len = line.iter().position(|c| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '/' | '.')))?;
        let (tag, rest) = line.split_at(tag_len);
        let [ '(', body @ .. ] = trim_start(rest) else { return None };
        if tag.is_empty() || tag.len() > 32 {
            return None;
        }
        // 文件名里可能有括号，所以找最后一个。
        let close = body.iter().rposition(|c| *c == ')')?;
        let [ '=', value @ .. ] = trim_start(&body[close + 1..]) else { return None };
        let value = trim_start(value);
        let mut digest = any_digest(value).or_else(|| hex_groups(value))?;

        let mut algorithm = find_tag(tag);
        if algorithm == Tag::Unknown && tag.len() > 3 && equals_nocase(&tag[tag.len() - 3..], "_le") {
            // xxhsum --little-endian：名称加 "_LE"，字节倒序。
            let base = find_tag(&tag[..tag.len() - 3]);
            if matches!(base, Tag::Xxh32 | Tag::Xxh64 | Tag::Xxh3_64 | Tag::Xxh3_128) {
                algorithm = base;
                digest.reverse();
            }
        }
        let name = clean_name(&body[..close]);
        if !fits(algorithm, &digest) || name.is_empty() {
            return None;
        }
        let stdin = equals_nocase(name, "-") || (rest[0] == '(' && equals_nocase(name, "stdin"));
        let name = if escaped { unescape(name)? } else { string(name) };
        out.emit(if stdin { String::new() } else { name }, algorithm, digest);
        Some(())
    }

    /// "digest  name"、"digest *name"、"digest name"
    fn untagged(&self, line: &Line, escaped: bool, out: &mut Out) -> Option<()> {
        let (mut first, mut rest) = token(line);
        // 前面可以有文件大小（md5deep -z）或算法名（Get-FileHash -HideTableHeaders）。
        let mut leading = Tag::Unknown;
        let named = find_tag(first);
        if named != Tag::Unknown || number(first) {
            let (next, after) = token(trim_start(rest));
            if let (false, Some((_, digest))) = (after.is_empty(), digest_token(next)) {
                if if named == Tag::Unknown { digest.len() >= 16 } else { fits(named, &digest) } {
                    (first, rest, leading) = (next, after, named);
                }
            }
        }

        let (tag, digest) = digest_token(first)?;
        let mut digests = vec![(if tag == Tag::Unknown { leading } else { tag }, digest)];
        // 后面还可以跟更多用单个空白隔开的长摘要（fciv -both、rhash --simple）。
        while digests.len() < MAX_DIGESTS && rest.len() > 1 && !blank(rest[1]) {
            let (next, after) = token(&rest[1..]);
            match digest_token(next) {
                Some(d) if !after.is_empty() && d.1.len() >= 16 => digests.push(d),
                _ => break,
            }
            rest = after;
        }

        let mut name = trim_start(rest);
        if name.len() == rest.len() || name.is_empty() {
            return None;
        }
        let mut marked = Tag::Unknown;
        if name[0] == '*' {
            name = &name[1..];
        } else if name[0] == '?' {
            // ExactFile："digest ?SHA256*name"
            if let Some(star) = name.iter().take(26).position(|c| *c == '*') {
                marked = find_tag(&name[1..star]);
                if marked == Tag::Unknown || digests.len() != 1 || !fits(marked, &digests[0].1) {
                    return None;
                }
                name = &name[star + 1..];
            }
        }
        let name = clean_name(name);
        if name.is_empty() {
            return None;
        }
        let nameless = name == ['-'] || (leading != Tag::Unknown && is_truncated(name));
        let name = if escaped { unescape(name)? } else { string(name) };
        let name = if nameless { String::new() } else { name };

        let hinted = self.hints.len() == digests.len();
        for (k, (mut tag, digest)) in digests.into_iter().enumerate() {
            if tag == Tag::Unknown {
                tag = marked;
            }
            if tag == Tag::Unknown && hinted && fits(self.hints[k], &digest) {
                tag = self.hints[k];
            }
            out.emit(name.clone(), tag, digest);
        }
        Some(())
    }

    /// 只有算法名的标题行（fciv -both）或分隔线。
    fn heading(&mut self, line: &Line) -> bool {
        if is_rule(line) {
            return true;
        }
        let words = line.split(|c| blank(*c)).filter(|w| !w.is_empty());
        let tags: Vec<Tag> = words.map(|w| find_tag(w.strip_suffix(&[':']).unwrap_or(w))).collect();
        if tags.contains(&Tag::Unknown) || tags.len() > MAX_DIGESTS {
            return false;
        }
        self.hints = tags;
        true
    }
}

impl Grammar for Sums {
    fn feed(&mut self, line: &Line, out: &mut Out) -> Fed {
        let mut r = trim(line);
        if r.is_empty() {
            return Fed::Aside;
        }
        if is_comment(r) {
            self.read_hint(r);
            return Fed::Aside;
        }
        let escaped = r[0] == '\\';
        if escaped {
            r = &r[1..];
        }
        if Self::tagged(r, escaped, out).or_else(|| self.untagged(r, escaped, out)).is_some() {
            return Fed::Part;
        }
        if escaped {
            return Fed::Unfit;
        }
        if starts(r, "//") {
            self.read_hint(r);
            return Fed::Aside;
        }
        if self.heading(r) { Fed::Aside } else { Fed::Unfit }
    }
}

// ---------------------------------------------------------------- SFV、rhash

#[derive(Default)]
struct Sfv;

impl Grammar for Sfv {
    fn feed(&mut self, line: &Line, out: &mut Out) -> Fed {
        let r = trim(line);
        // "#1.mp3" 是文件名，"# 注释" 才是注释。
        if matches!(r, [] | [';', ..] | ['#']) || (r[0] == '#' && blank(r[1])) {
            return Fed::Aside;
        }
        // 从右往左取摘要，文件名里的空格就不受影响。
        let mut digests: Vec<(Tag, Vec<u8>)> = Vec::new();
        let mut name = r;
        while digests.len() < MAX_DIGESTS {
            let (before, last) = last_token(name);
            let Some(digest) = digest_token(last).filter(|_| !before.is_empty()) else { break };
            if !digests.is_empty() && digest.1.len() < 16 && digests[0].1.len() < 16 {
                break;
            }
            digests.push(digest);
            name = trim_end(before);
        }
        let name = clean_name(name);
        if digests.is_empty() || !is_file_name(name) || name.ends_with(&['=']) {
            return Fed::Unfit;
        }
        for (tag, digest) in digests.into_iter().rev() {
            out.emit(string(name), tag, digest);
        }
        Fed::Part
    }
}

// ---------------------------------------------------------------- gpg --print-md

#[derive(Default)]
struct Listing {
    open: Option<(String, Tag, HexGroups)>,
}

impl Listing {
    fn begin(&mut self, r: &Line) -> Fed {
        // 从右往左找冒号，路径里的 "C:" 才不会被切开。
        let Some(at) = r.iter().rposition(|c| !c.is_ascii_hexdigit() && !blank(*c)) else { return Fed::Unfit };
        let digits = &r[at + 1..];
        let mut head = &r[..=at];
        let mut tag = Tag::Unknown;
        if let [before @ .., '='] = head {
            // gpg --print-mds："name:    MD5 = ..."
            let before = trim_end(before);
            let from = before.iter().rposition(|c| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '/' | '.'))).map_or(0, |i| i + 1);
            tag = find_tag(&before[from..]);
            head = trim_end(&before[..from]);
            if tag == Tag::Unknown {
                return Fed::Unfit;
            }
        }
        let [name @ .., ':'] = head else { return Fed::Unfit };
        let name = clean_name(name);
        // "SHA256: ..." 这样的已知属性留给 Properties。
        if !is_file_name(name) || Field::of(name) != Field::Other {
            return Fed::Unfit;
        }
        let mut groups = HexGroups::default();
        groups.append(digits);
        self.open = Some((string(name), tag, groups));
        if digits.is_empty() { Fed::Aside } else { Fed::Part }
    }
}

impl Grammar for Listing {
    fn feed(&mut self, line: &Line, out: &mut Out) -> Fed {
        let r = trim(line);
        if let Some((_, _, groups)) = self.open.as_mut().filter(|_| is_hex_groups(r)) {
            groups.append(r);
            return Fed::Part;
        }
        let closed = self.finish(out);
        let made = if r.is_empty() || is_comment(r) { Fed::Aside } else { self.begin(r) };
        if closed { made } else { Fed::Unfit }
    }

    fn finish(&mut self, out: &mut Out) -> bool {
        let Some((name, tag, groups)) = self.open.take() else { return true };
        match groups.finish().filter(|d| fits(tag, d)) {
            Some(digest) => {
                out.emit(name, tag, digest);
                true
            }
            None => false,
        }
    }
}

// ---------------------------------------------------------------- ed2k、magnet

#[derive(Default)]
struct Links;

/// 百分号解码为 UTF-8；`plus` 时把 '+' 当空格。
fn percent_decode(s: &Line, plus: bool) -> String {
    let mut bytes = Vec::new();
    let mut i = 0;
    while i < s.len() {
        if let ['%', a, b, ..] = &s[i..] {
            if let (Some(a), Some(b)) = (a.to_digit(16), b.to_digit(16)) {
                bytes.push((a << 4 | b) as u8);
                i += 3;
                continue;
            }
        }
        let c = if plus && s[i] == '+' { ' ' } else { s[i] };
        bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
        i += 1;
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

impl Links {
    /// ed2k://|file|name|size|hash|/，后面可有 h=<AICH>
    fn ed2k(link: &Line, out: &mut Out) -> Option<()> {
        let (name, rest) = split_once(link, '|')?;
        let (size, rest) = split_once(rest, '|')?;
        let (hash, rest) = split_once(rest, '|')?;
        let digest = hex_digest(hash).filter(|d| d.len() == 16)?;
        if name.is_empty() || !number(size) {
            return None;
        }
        let name = percent_decode(name, false);
        out.emit(name.clone(), Tag::Ed2k, digest);
        for field in rest.split(|c| *c == '|').filter(|f| starts_nocase(f, "h=")) {
            if let Some(aich) = base32_digest(&field[2..]).filter(|d| d.len() == 20) {
                out.emit(name.clone(), Tag::Aich, aich);
            }
        }
        Some(())
    }

    fn magnet(link: &Line, out: &mut Out) -> Option<()> {
        let mut digests = Vec::new();
        let mut name = String::new();
        let mut add = |tag: Tag, digits: &Line| {
            let digest = any_digest(digits).filter(|d| fits(tag, d) && digests.len() < MAX_DIGESTS)?;
            digests.push((tag, digest));
            Some(())
        };
        for param in link.split(|c| *c == '&') {
            let (key, value) = split_once(param, '=').unwrap_or((param, &[]));
            if equals_nocase(key, "dn") {
                name = percent_decode(value, true);
                continue;
            }
            if !starts_nocase(key, "xt") || !starts_nocase(value, "urn:") {
                continue;
            }
            // 种类里可能有冒号（"tree:tiger"），按最后一个切。
            let value = &value[4..];
            let Some(colon) = value.iter().rposition(|c| *c == ':') else { continue };
            let (kind, digits) = (&value[..colon], &value[colon + 1..]);
            if equals_nocase(kind, "bitprint") {
                let (sha1, tth) = split_once(digits, '.')?;
                add(Tag::Sha1, sha1)?;
                add(Tag::Tth, tth)?;
                continue;
            }
            let tag = if equals_nocase(kind, "tree:tiger") { Tag::Tth } else { find_tag(kind) };
            // btih 是种子元数据的哈希，与文件内容无关。
            if tag != Tag::Unknown && tag != Tag::Btih {
                add(tag, digits)?;
            }
        }
        if digests.is_empty() {
            return None;
        }
        for (tag, digest) in digests {
            out.emit(name.clone(), tag, digest);
        }
        Some(())
    }
}

impl Grammar for Links {
    fn feed(&mut self, line: &Line, out: &mut Out) -> Fed {
        let r = trim(line);
        if matches!(r, [] | ['#', ..]) {
            return Fed::Aside;
        }
        let fits = if starts_nocase(r, "ed2k://|file|") {
            Self::ed2k(&r[13..], out)
        } else if starts_nocase(r, "magnet:?") {
            Self::magnet(&r[8..], out)
        } else {
            None
        };
        if fits.is_some() { Fed::Part } else { Fed::Unfit }
    }
}

// ---------------------------------------------------------------- certutil -hashfile

#[derive(Default)]
struct CertUtil {
    /// 上一行是 "... :" 标题：文件名、算法。
    announced: Option<(String, Tag)>,
}

impl CertUtil {
    fn announce(line: &Line) -> (String, Tag) {
        let body = trim(&line[..line.len() - 1]);
        let (first, rest) = token(body);
        let tag = find_tag(first);
        let rest = trim_start(rest);
        if tag != Tag::Unknown && starts_nocase(rest, "hash of ") {
            return (string(trim(&rest[8..])), tag);
        }
        // 中文系统："MD5 的 a.txt 哈希:"，旧版："MD5 哈希(文件 a.txt):"
        if tag != Tag::Unknown {
            let text = string(rest);
            let name = text
                .strip_prefix("的 ")
                .and_then(|t| t.strip_suffix("哈希"))
                .or_else(|| text.strip_prefix("哈希(文件 ").and_then(|t| t.strip_suffix(')')));
            if let Some(name) = name {
                return (name.trim().to_owned(), tag);
            }
        }
        // 其他语言：只找出算法，文件名留空。
        let mut words = body.split(|c| blank(*c) || *c == '-');
        (String::new(), words.find_map(|w| Some(find_tag(w)).filter(|t| *t != Tag::Unknown)).unwrap_or(Tag::Unknown))
    }
}

impl Grammar for CertUtil {
    fn feed(&mut self, line: &Line, out: &mut Out) -> Fed {
        let r = trim(line);
        if r.is_empty() {
            return Fed::Aside;
        }
        if starts_nocase(r, "certutil:") {
            self.announced = None;
            return Fed::Aside;
        }
        if let Some((name, tag)) = self.announced.take() {
            let mut name = name.as_str();
            let digest = hex_digest(r).or_else(|| {
                // Win10 之前按字节用空格隔开，标题里的文件名前还多一个 "file "。
                if name.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("file ")) {
                    name = name[5..].trim_start();
                }
                hex_groups(r)
            });
            let Some(digest) = digest.filter(|d| fits(tag, d)) else { return Fed::Unfit };
            let name: Vec<char> = name.chars().collect();
            out.emit(string(clean_name(&name)), tag, digest);
            return Fed::Part;
        }
        if !matches!(r.last(), Some(':' | '：')) {
            return Fed::Unfit;
        }
        self.announced = Some(Self::announce(r));
        Fed::Aside
    }
}

// ---------------------------------------------------------------- "名称: 值" 记录

#[derive(Clone, Copy, PartialEq, Default)]
enum Last {
    #[default]
    None,
    Name,
    Digest,
    Other,
}

struct Value {
    text: Vec<char>,
    field: Field,
    wrapped: bool,
}

/// Format-List、7-Zip 校验对话框、HashMyFiles。
#[derive(Default)]
struct Properties {
    digests: Vec<Value>,
    name: String,
    /// Path 是 2，Name 是 1，高的优先。
    name_rank: u8,
    algorithm: Option<Tag>,
    last: Last,
    /// 值开始的列；折行的内容会缩进到这里。
    column: usize,
    /// 文件名所在行的行尾空白；只有后面还有折行时才属于文件名。
    tail: String,
}

impl Properties {
    fn is_key(s: &Line) -> bool {
        !s.is_empty()
            && s.len() <= 40
            && s.iter().all(|c| !c.is_ascii() || c.is_ascii_alphanumeric() || blank(*c) || matches!(c, '-' | '_' | '.' | '/' | '(' | ')'))
    }

    fn flush(&mut self, out: &mut Out) -> bool {
        let mut good = true;
        let name = std::mem::take(&mut self.name);
        let record = self.algorithm.take().unwrap_or(Tag::Unknown);
        for value in self.digests.drain(..) {
            let mut tag = if let Field::Digest(tag) = value.field { tag } else { record };
            let decoded = if value.wrapped {
                hex_digest(&value.text)
            } else {
                match digest_token(&value.text) {
                    Some((named, digest)) => {
                        if tag == Tag::Unknown {
                            tag = named;
                        }
                        Some(digest)
                    }
                    None => hex_groups(&value.text),
                }
            };
            match decoded.filter(|d| fits(tag, d)) {
                Some(digest) => out.emit(name.clone(), tag, digest),
                None => good = false,
            }
        }
        self.name_rank = 0;
        good
    }
}

impl Grammar for Properties {
    fn feed(&mut self, line: &Line, out: &mut Out) -> Fed {
        let r = trim(line);
        if r.is_empty() || is_rule(r) {
            self.last = Last::None;
            return if self.flush(out) { Fed::Aside } else { Fed::Unfit };
        }
        let property = split_once(r, ':').map(|(k, v)| (trim(k), trim(v))).filter(|(k, _)| Self::is_key(k));
        let field = property.map_or(Field::Other, |(k, _)| Field::of(k));
        let indent = line.len() - trim_start(line).len();
        let tail = string(&line[trim_end(line).len()..]);

        if field == Field::Other && self.last != Last::None && self.column != 0 && indent >= self.column {
            match self.last {
                Last::Name => {
                    self.name += &std::mem::replace(&mut self.tail, tail);
                    self.name.extend(&trim_end(line)[self.column..]);
                }
                Last::Digest => {
                    let value = self.digests.last_mut().unwrap();
                    value.text.extend(r.iter().filter(|c| !blank(**c)));
                    value.wrapped = true;
                    return Fed::Part;
                }
                _ => {}
            }
            return Fed::Aside;
        }

        let Some((_, value)) = property else { return Fed::Unfit };
        // value 是 r 的子切片，从右往左算列号最简单。
        self.column = if value.is_empty() { 0 } else { trim_end(line).len() - value.len() };
        self.last = Last::Other;

        // 字段重复说明开始了下一条记录。
        let mut good = true;
        match field {
            Field::Name | Field::Path => {
                let rank = if field == Field::Path { 2 } else { 1 };
                if rank == self.name_rank {
                    good = self.flush(out);
                }
                if rank > self.name_rank && !value.is_empty() {
                    self.name = string(clean_name(value));
                    self.name_rank = rank;
                    self.last = Last::Name;
                    self.tail = tail;
                }
            }
            Field::Algorithm => {
                if self.algorithm.is_some() {
                    good = self.flush(out);
                }
                self.algorithm = Some(find_tag(value));
            }
            Field::Hash | Field::Digest(_) => {
                // HashMyFiles 会给没启用的算法留空。
                if !value.is_empty() {
                    if self.digests.iter().any(|d| d.field == field) {
                        good = self.flush(out);
                    }
                    if self.digests.len() == MAX_DIGESTS {
                        return Fed::Unfit;
                    }
                    self.digests.push(Value { text: value.to_vec(), field, wrapped: false });
                    self.last = Last::Digest;
                    return if good { Fed::Part } else { Fed::Unfit };
                }
            }
            Field::Other => {}
        }
        if good { Fed::Aside } else { Fed::Unfit }
    }

    fn finish(&mut self, out: &mut Out) -> bool {
        self.flush(out)
    }
}

// ---------------------------------------------------------------- 表格与 CSV 共用的一行

enum Cell {
    /// 十六进制，可能在下一行继续。
    Hex(Vec<char>),
    Done(Tag, Vec<u8>),
}

#[derive(Default)]
struct Cells {
    digests: Vec<(usize, Tag, Cell)>,
    algorithm: Option<Tag>,
}

impl Cells {
    fn add(&mut self, field: Field, column: usize, cell: &Line) -> bool {
        if cell.is_empty() {
            return true;
        }
        if field == Field::Algorithm {
            self.algorithm = Some(find_tag(cell));
        } else if field.is_digest() {
            let tag = if let Field::Digest(tag) = field { tag } else { Tag::Unknown };
            let parsed = if is_hex(cell) {
                Cell::Hex(cell.to_vec())
            } else if let Some((named, digest)) = digest_token(cell) {
                Cell::Done(named, digest)
            } else {
                return false;
            };
            if self.digests.len() == MAX_DIGESTS {
                return false;
            }
            self.digests.push((column, tag, parsed));
        }
        true
    }

    fn resume(&mut self, column: usize, cell: &Line) -> bool {
        match self.digests.iter_mut().find(|(c, ..)| *c == column) {
            Some((_, _, Cell::Hex(digits))) if is_hex(cell) => {
                digits.extend_from_slice(cell);
                true
            }
            _ => false,
        }
    }

    fn emit(self, name: &str, out: &mut Out) -> bool {
        let mut done = Vec::new();
        for (_, tag, cell) in self.digests {
            let (named, digest) = match cell {
                Cell::Hex(digits) => match hex_digest(&digits) {
                    Some(digest) => (Tag::Unknown, digest),
                    None => return false,
                },
                Cell::Done(named, digest) => (named, digest),
            };
            let tag = [tag, named, self.algorithm.unwrap_or(Tag::Unknown)].into_iter().find(|t| *t != Tag::Unknown).unwrap_or(Tag::Unknown);
            if !fits(tag, &digest) {
                return false;
            }
            done.push((tag, digest));
        }
        for (tag, digest) in done {
            out.emit(name, tag, digest);
        }
        true
    }
}

/// 文件名所在列，Path 优先于 Name。
fn name_column(fields: &[Field]) -> Option<usize> {
    let find = |f| fields.iter().position(|x| *x == f);
    find(Field::Path).or_else(|| find(Field::Name))
}

// ---------------------------------------------------------------- 带横线表头的表格

#[derive(Default, PartialEq)]
enum Stage {
    #[default]
    Outside,
    Rows,
    /// 7z 的收尾横线之后，只剩汇总。
    Closed,
}

/// Get-FileHash 默认输出、7z h。
#[derive(Default)]
struct Table {
    stage: Stage,
    previous: Option<Vec<char>>,
    columns: Vec<(usize, Field)>,
    name: Option<usize>,
    outside: usize,
    /// Format-Table -Wrap：第一列空白表示接着上一行。
    wraps: bool,
    row: Option<(Cells, String)>,
}

impl Table {
    fn is_table_rule(r: &Line) -> bool {
        r.iter().all(|c| *c == '-' || blank(*c)) && r.split(|c| blank(*c)).filter(|g| !g.is_empty()).count() >= 2
    }

    fn read_header(&mut self, titles: &Line, rule: &Line) -> bool {
        let mut columns = Vec::new();
        let mut i = 0;
        while i < rule.len() {
            if rule[i] != '-' {
                i += 1;
                continue;
            }
            let begin = i;
            while i < rule.len() && rule[i] == '-' {
                i += 1;
            }
            columns.push((begin, i - begin));
        }
        if columns.len() > 24 {
            return false;
        }
        // PowerShell 的横线与标题等长，7z 的横线占满整列。
        let mut as_titles = true;
        self.columns.clear();
        for (i, (begin, dashes)) in columns.iter().enumerate() {
            let end = columns.get(i + 1).map_or(titles.len(), |c| c.0.min(titles.len()));
            let title = trim(&titles[(*begin).min(end)..end]);
            as_titles &= title.len() == *dashes;
            self.columns.push((*begin, Field::of(title)));
        }
        let fields: Vec<Field> = self.columns.iter().map(|c| c.1).collect();
        self.name = name_column(&fields);
        self.wraps = as_titles && self.name.is_none_or(|n| n + 1 == fields.len());
        self.row = None;
        fields.iter().any(|f| f.is_digest())
    }

    fn flush(&mut self, out: &mut Out) -> bool {
        self.row.take().is_none_or(|(cells, name)| cells.emit(&name, out))
    }

    fn resume(&mut self, line: &Line) -> Fed {
        let line = trim_end(line);
        let begin = |i: usize| self.columns.get(i).map_or(line.len(), |c| c.0.min(line.len()));
        let (cells, name) = self.row.as_mut().unwrap();
        let mut made = Fed::Aside;
        for i in 0..self.name.unwrap_or(self.columns.len()) {
            let cell = trim(&line[begin(i)..begin(i + 1)]);
            if cell.is_empty() || !self.columns[i].1.is_digest() {
                continue;
            }
            if !cells.resume(i, cell) {
                return Fed::Unfit;
            }
            made = Fed::Part;
        }
        // 折行会丢掉断点处的空格，这样的文件名不可靠。
        if self.name.is_some_and(|n| begin(n) != line.len()) {
            name.clear();
        }
        made
    }

    fn row(&mut self, line: &Line, out: &mut Out) -> Fed {
        let second = self.columns[1].0.min(line.len());
        if self.wraps && self.row.is_some() && line[..second].iter().all(|c| blank(*c)) {
            return self.resume(line);
        }
        let flushed = self.flush(out);
        let line = trim_end(line);
        let count = self.columns.len();
        let name_at = self.name.unwrap_or(count);

        // 文件名之后的列会错位，从右边一个个剥下来。
        let mut right = line.len();
        for _ in name_at + 1..count {
            right = trim_end(last_token(&line[..right]).0).len();
        }
        // 前一列超宽时，下一列从它的末尾开始。
        let mut left = 0;
        let begin = |i: usize, left: usize| self.columns[i].0.max(left).min(right);
        let mut cells = Cells::default();
        for i in 0..name_at {
            let limit = if i + 1 < count { begin(i + 1, left) } else { right };
            let from = begin(i, left);
            let at = from + (limit.max(from) - from - trim_start(&line[from..limit.max(from)]).len());
            let cell = if at >= limit { &line[at..at] } else { token(&line[at..right]).0 };
            if !cells.add(self.columns[i].1, i, cell) {
                return Fed::Unfit;
            }
            left = at + cell.len();
        }
        let mut name = String::new();
        if self.name.is_some() {
            let cell = clean_name(&line[begin(name_at, left)..right]);
            if !is_truncated(cell) {
                name = string(cell);
            }
        }
        let mut rest = &line[right..];
        for i in name_at + 1..count {
            let (cell, after) = token(trim_start(rest));
            if !cells.add(self.columns[i].1, i, cell) {
                return Fed::Unfit;
            }
            rest = after;
        }
        let made = if cells.digests.is_empty() { Fed::Aside } else { Fed::Part };
        self.row = Some((cells, name));
        if flushed { made } else { Fed::Unfit }
    }
}

impl Grammar for Table {
    fn feed(&mut self, line: &Line, out: &mut Out) -> Fed {
        const MAX_OUTSIDE: usize = 40;
        let r = trim(line);
        match self.stage {
            Stage::Outside => {
                if r.is_empty() {
                    return Fed::Aside;
                }
                if Self::is_table_rule(r) {
                    if let Some(previous) = self.previous.take() {
                        if self.read_header(&previous, line) {
                            self.stage = Stage::Rows;
                            return Fed::Aside;
                        }
                    }
                }
                self.previous = Some(line.to_vec());
            }
            Stage::Rows => {
                if !r.is_empty() && !Self::is_table_rule(r) {
                    return self.row(line, out);
                }
                self.stage = if r.is_empty() { Stage::Outside } else { Stage::Closed };
                self.previous = None;
                return if self.flush(out) { Fed::Aside } else { Fed::Unfit };
            }
            Stage::Closed => {
                if r.is_empty() {
                    return Fed::Aside;
                }
            }
        }
        self.outside += 1;
        if self.outside <= MAX_OUTSIDE { Fed::Aside } else { Fed::Unfit }
    }

    fn finish(&mut self, out: &mut Out) -> bool {
        self.flush(out)
    }
}

// ---------------------------------------------------------------- CSV / TSV

/// Export-Csv、hashdeep 等带列标题的分隔文件。
#[derive(Default)]
struct Delimited {
    fields: Vec<Field>,
    name: Option<usize>,
    delimiter: Option<char>,
    /// hashdeep：没有引号，最后一列的文件名可以含分隔符。
    plain: bool,
}

impl Delimited {
    /// 切成 (内容, 是否带引号, 起始位置)；引号不配对时返回 None。
    fn split(line: &Line, delimiter: char, quotes: bool) -> Option<Vec<(String, bool, usize)>> {
        let padding = |mut i: usize| {
            while i < line.len() && blank(line[i]) && line[i] != delimiter {
                i += 1;
            }
            i
        };
        let mut fields = Vec::new();
        let mut pos = 0;
        loop {
            let start = padding(pos);
            let mut i = start;
            if quotes && line.get(i) == Some(&'"') {
                let mut text = String::new();
                i += 1;
                loop {
                    match (line.get(i)?, line.get(i + 1)) {
                        ('"', Some('"')) => {
                            text.push('"');
                            i += 2;
                        }
                        ('"', _) => break,
                        (c, _) => {
                            text.push(*c);
                            i += 1;
                        }
                    }
                }
                fields.push((text, true, start));
                i = padding(i + 1);
                if i < line.len() && line[i] != delimiter {
                    return None;
                }
            } else {
                i = line[pos..].iter().position(|c| *c == delimiter).map_or(line.len(), |n| pos + n);
                fields.push((string(trim(&line[pos..i])), false, pos));
            }
            if i >= line.len() {
                return Some(fields);
            }
            pos = i + 1;
        }
    }

    fn read_header(&mut self, line: &Line) -> bool {
        // 引号外出现最多的候选字符就是分隔符。
        let mut best = (0, ',');
        for candidate in [',', ';', '\t', '|'] {
            let (mut count, mut quoted) = (0, false);
            for c in line {
                if *c == '"' && !self.plain {
                    quoted = !quoted;
                } else if *c == candidate && !quoted {
                    count += 1;
                }
            }
            if count > best.0 {
                best = (count, candidate);
            }
        }
        if best.0 == 0 {
            return false;
        }
        let Some(cells) = Self::split(line, best.1, !self.plain) else { return false };
        let fields: Vec<Field> = cells.iter().map(|(text, ..)| Field::of(&text.chars().collect::<Vec<_>>())).collect();
        if fields.len() > 32 || !fields.iter().any(|f| f.is_digest()) {
            return false;
        }
        self.name = name_column(&fields);
        self.fields = fields;
        self.delimiter = Some(best.1);
        true
    }

    fn row(&self, line: &Line, delimiter: char, out: &mut Out) -> Fed {
        let count = self.fields.len();
        let Some(mut row) = Self::split(line, delimiter, !self.plain) else { return Fed::Unfit };
        // 没加引号的文件名在最后一列时，吃掉这一行剩下的全部。
        if row.len() > count && self.name == Some(count - 1) && !row[count - 1].1 {
            row[count - 1].0 = string(trim(&line[row[count - 1].2..]));
            row.truncate(count);
        }
        if row.len() != count {
            return Fed::Unfit;
        }
        let mut cells = Cells::default();
        for (i, (text, ..)) in row.iter().enumerate() {
            if Some(i) != self.name && !cells.add(self.fields[i], i, &text.chars().collect::<Vec<_>>()) {
                return Fed::Unfit;
            }
        }
        let made = if cells.digests.is_empty() { Fed::Aside } else { Fed::Part };
        let name = self.name.map_or("", |n| row[n].0.as_str());
        if cells.emit(name, out) { made } else { Fed::Unfit }
    }
}

impl Grammar for Delimited {
    fn feed(&mut self, line: &Line, out: &mut Out) -> Fed {
        let r = trim(line);
        if r.is_empty() {
            return Fed::Aside;
        }
        if starts(r, "%%%%") {
            self.plain = true;
            let r = trim(&r[4..]);
            return if starts_nocase(r, "hashdeep") || self.read_header(r) { Fed::Aside } else { Fed::Unfit };
        }
        let comment = r[0] == '#';
        if let Some(delimiter) = self.delimiter {
            // 文件名可以以 '#' 开头，所以先按数据行试。
            return match self.row(line, delimiter, out) {
                Fed::Unfit if comment => Fed::Aside,
                made => made,
            };
        }
        if comment || self.read_header(line) { Fed::Aside } else { Fed::Unfit }
    }
}

// ---------------------------------------------------------------- PGP / signify 外壳

#[derive(Default)]
struct Envelope {
    state: Wrapper,
    signed: bool,
}

#[derive(Default)]
enum Wrapper {
    #[default]
    Text,
    Headers,
    Armor,
    SkipLine,
}

impl Envelope {
    /// 外壳本身的行返回 None。
    fn filter<'a>(&mut self, line: &'a Line) -> Option<&'a Line> {
        let r = trim(line);
        match self.state {
            Wrapper::Headers => {
                if r.is_empty() {
                    self.state = Wrapper::Text;
                }
                return None;
            }
            Wrapper::Armor => {
                if starts(r, "-----END ") {
                    self.state = Wrapper::Text;
                }
                return None;
            }
            Wrapper::SkipLine => {
                self.state = Wrapper::Text;
                return None;
            }
            Wrapper::Text => {}
        }
        if starts(r, "-----BEGIN ") && r.ends_with(&['-'; 5]) {
            self.signed = string(r).ends_with(" SIGNED MESSAGE-----");
            self.state = if self.signed { Wrapper::Headers } else { Wrapper::Armor };
            return None;
        }
        if starts(r, "untrusted comment:") {
            self.state = Wrapper::SkipLine;
            return None;
        }
        Some(if self.signed && starts(line, "- ") { &line[2..] } else { line })
    }
}

// ---------------------------------------------------------------- 入口

struct Candidate {
    grammar: Box<dyn Grammar>,
    out: Out,
    parts: usize,
    unfit: usize,
    gap: usize,
    alive: bool,
}

const FORMATS: usize = 9;

/// 按平局时的优先顺序排列。
fn grammar(index: usize) -> Box<dyn Grammar> {
    match index {
        0 => Box::<CertUtil>::default(),
        1 => Box::<Table>::default(),
        2 => Box::<Delimited>::default(),
        3 => Box::<Properties>::default(),
        4 => Box::<Links>::default(),
        5 => Box::<Digests>::default(),
        6 => Box::<Sums>::default(),
        7 => Box::<Listing>::default(),
        _ => Box::<Sfv>::default(),
    }
}

/// 返回 None 表示内容根本不是文本，或条目多得不合理。
fn run(text: &str, lenient: bool, which: &[usize], keep: bool) -> Option<Vec<Candidate>> {
    let mut candidates: Vec<Candidate> = which
        .iter()
        .map(|i| Candidate {
            grammar: grammar(*i),
            out: Out { count: 0, entries: keep.then(Vec::new) },
            parts: 0,
            unfit: 0,
            gap: 0,
            alive: true,
        })
        .collect();
    let mut envelope = Envelope::default();
    let mut line: Vec<char> = Vec::new();
    let text = text.strip_suffix('\x1A').unwrap_or(text);
    let mut rest = text;
    while !rest.is_empty() && candidates.iter().any(|c| c.alive) {
        let end = rest.find(['\n', '\r']).unwrap_or(rest.len());
        let raw = &rest[..end];
        rest = &rest[end..];
        rest = rest.strip_prefix("\r\n").or_else(|| rest.get(1..)).unwrap_or("");

        line.clear();
        line.extend(raw.strip_prefix('\u{FEFF}').unwrap_or(raw).chars());
        if line.len() > MAX_LINE || line.iter().any(|c| c.is_ascii_control() && !blank(*c)) {
            return None;
        }
        let body = envelope.filter(&line);
        for c in candidates.iter_mut().filter(|c| c.alive) {
            let before = c.out.count;
            let fed = body.map_or(Fed::Aside, |body| c.grammar.feed(body, &mut c.out));
            c.parts += (fed == Fed::Part) as usize;
            c.unfit += (fed == Fed::Unfit) as usize;
            c.gap = if c.out.count == before { c.gap + line.len() + 1 } else { 0 };
            if c.out.count > MAX_ENTRIES {
                return None;
            }
            c.alive = (lenient || fed != Fed::Unfit) && c.gap <= MAX_GAP;
        }
    }
    for c in candidates.iter_mut().filter(|c| c.alive) {
        let good = c.grammar.finish(&mut c.out);
        c.unfit += !good as usize;
        c.alive = lenient || good;
    }
    Some(candidates)
}

/// 解析校验文件。`lenient` 时跳过看不懂的行，否则整份都得是校验文件。
/// 不是校验文件时返回空列表。
pub fn parse(text: &str, lenient: bool) -> Vec<Entry> {
    parse_counting(text, lenient).0
}

/// 同 [`parse`]，另外返回跳过了多少看不懂的行。
pub fn parse_counting(text: &str, lenient: bool) -> (Vec<Entry>, usize) {
    let all: Vec<usize> = (0..FORMATS).collect();
    // 第一遍给所有格式打分，第二遍只跑胜者并收集条目。
    let Some(scores) = run(text, lenient, &all, false) else { return Default::default() };
    let best = scores
        .iter()
        .enumerate()
        .filter(|(_, c)| c.alive && c.out.count > 0)
        .min_by_key(|(i, c)| (c.unfit != 0, std::cmp::Reverse(c.parts), c.unfit, *i));
    let Some((best, score)) = best else { return Default::default() };
    let entries = run(text, lenient, &[best], true).and_then(|mut c| c.remove(0).out.entries);
    (entries.unwrap_or_default(), score.unfit)
}

// ---------------------------------------------------------------- 从任意文本里找摘要

/// 从剪贴板或输入框的随意文本里找出所有十六进制摘要（至少 4 字节，大小写一致）。
pub fn find_digests(text: &str) -> Vec<Vec<u8>> {
    const MIN_DIGITS: usize = 8;
    let text: Vec<char> = text.chars().collect();
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    // (结尾, 是否为十六进制, 有小写, 有大写)
    let word = |begin: usize| {
        let end = text[begin..].iter().position(|c| !is_word(*c)).map_or(text.len(), |n| begin + n);
        let w = &text[begin..end];
        let lower = w.iter().any(char::is_ascii_lowercase);
        let upper = w.iter().any(char::is_ascii_uppercase);
        (end, is_hex(w) && w.len() % 2 == 0 && !(lower && upper), lower, upper)
    };
    // 分组之间的空格；单字节分组还可以用 ':' 或 '-'。
    let gap = |i: usize, size: usize| {
        let next = i + text[i..].iter().take_while(|c| **c == ' ').count();
        if next == i && size == 2 && matches!(text.get(i), Some(':' | '-')) { i + 1 } else { next }
    };

    let mut found = Vec::new();
    let mut report = |s: &Line| {
        let digits: Vec<u8> = s.iter().filter_map(|c| c.to_digit(16).map(|d| d as u8)).collect();
        if digits.len() <= 2 * MAX_DIGEST {
            found.push(pack(&digits));
        }
    };
    let mut i = 0;
    while i < text.len() {
        if !is_word(text[i]) {
            i += 1;
            continue;
        }
        let (end, hex, mut lower, mut upper) = word(i);
        if !hex {
            // "XXH3_<hex>"：下划线算单词字符，跳过算法前缀再试。
            let prefix = (i..end.min(i + 20)).find(|k| {
                let tag = if text[*k] == '_' { find_tag(&text[i..*k]) } else { Tag::Unknown };
                tag != Tag::Unknown && hex_digest(&text[k + 1..end]).is_some_and(|d| fits(tag, &d))
            });
            i = prefix.map_or(end, |k| k + 1);
            continue;
        }
        let size = end - i;
        let mut run_end = end;
        let mut groups = vec![i];
        loop {
            let next = gap(run_end, size);
            if next == run_end || next >= text.len() || !is_word(text[next]) {
                break;
            }
            let (next_end, hex, l, u) = word(next);
            if !hex || next_end - next != size || (lower && u) || (upper && l) {
                break;
            }
            run_end = next_end;
            groups.push(next);
            lower |= l;
            upper |= u;
        }
        if groups.len() * size < MIN_DIGITS {
            i = end;
            continue;
        }
        report(&text[i..run_end]);
        if groups.len() > 1 && size >= MIN_DIGITS {
            groups.iter().for_each(|g| report(&text[*g..g + size]));
        }
        i = run_end;
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hex;

    /// 从上游 C++ 测试套件导出的全部用例。
    #[test]
    fn upstream_cases() {
        let mut failed = Vec::new();
        let mut count = 0;
        for line in include_str!("../tests/data/sumfile_cases.txt").lines() {
            let f: Vec<&str> = line.split('\t').collect();
            // 跳过只测自定义上限参数的用例。
            if f[4] != "131072 262144 1048576" {
                continue;
            }
            let bytes = |s: &str| crate::unhex(s).unwrap_or_default();
            let what = String::from_utf8(bytes(f[5])).unwrap();
            let data = bytes(f[6]);
            let want: Vec<(String, i32, String)> = f[7]
                .split_terminator(',')
                .map(|e| {
                    let p: Vec<&str> = e.split(':').collect();
                    (String::from_utf8_lossy(&bytes(p[0])).into_owned(), p[1].parse().unwrap(), p[2].to_owned())
                })
                .collect();
            // 与上游一样，把同一内容换几种编码和换行再试。
            let mut variants = vec![data.clone()];
            if let (Ok(text), "0") = (std::str::from_utf8(&data), f[2]) {
                variants.push(text.replace('\n', "\r\n").into_bytes());
                variants.push(["\u{FEFF}", text].concat().into_bytes());
                variants.push(["\u{FEFF}", text].concat().encode_utf16().flat_map(u16::to_le_bytes).collect());
                variants.push(["\u{FEFF}", text].concat().encode_utf16().flat_map(u16::to_be_bytes).collect());
            }
            for (v, data) in variants.iter().enumerate() {
                count += 1;
                let text = decode(data, |b| String::from_utf8_lossy(b).into_owned());
                let got: Vec<(String, i32, String)> = match (f[0], text) {
                    (_, None) => Vec::new(),
                    ("F", Some(t)) => find_digests(&t).iter().map(|d| (String::new(), 0, hex(d, false))).collect(),
                    (_, Some(t)) => parse(&t, f[1] == "1").into_iter().map(|e| (e.name, e.tag as i32, hex(&e.digest, false))).collect(),
                };
                if got != want {
                    failed.push(format!("[{v}] {what}\n  got  {got:?}\n  want {want:?}"));
                }
            }
        }
        assert!(count > 1000, "only {count} cases");
        assert!(failed.is_empty(), "{} of {count} failed:\n{}", failed.len(), failed.join("\n"));
    }

    #[test]
    fn chinese_certutil() {
        let md5 = "d41d8cd98f00b204e9800998ecf8427e";
        for (title, name) in [("MD5 的 C:\\下载\\a b.iso 哈希:", "C:\\下载\\a b.iso"), ("MD5 哈希(文件 a.iso):", "a.iso")] {
            let entries = parse(&format!("{title}\n{md5}\nCertUtil: -hashfile 命令成功完成。\n"), false);
            assert_eq!(entries, [Entry { name: name.into(), tag: Tag::Md5, digest: crate::unhex(md5).unwrap() }]);
        }
    }

    /// 截断、替换、重复真实样例：任何输入都不能 panic。
    #[test]
    fn mutations_never_panic() {
        // 设 FUZZ_ROUNDS 可以跑得更久。
        let rounds = std::env::var("FUZZ_ROUNDS").map_or(60, |v| v.parse().unwrap());
        let mut seed = 0x2545F4914F6CDD1Du64;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n.max(1) as u64) as usize
        };
        let special = b" \t\n\r:=|\"\\-*#();,%&?.0afZ\x00\x1a\xff\xe5";
        for line in include_str!("../tests/data/sumfile_cases.txt").lines() {
            let data = crate::unhex(line.split('\t').nth(6).unwrap()).unwrap_or_default();
            for _ in 0..rounds {
                let mut data = data.clone();
                for _ in 0..1 + next(6) {
                    if data.is_empty() {
                        break;
                    }
                    let at = next(data.len());
                    match next(4) {
                        0 => data.truncate(at),
                        1 => data[at] = special[next(special.len())],
                        2 => data.insert(at, special[next(special.len())]),
                        _ => {
                            let end = (at + next(40)).min(data.len());
                            data.drain(at..end);
                        }
                    }
                }
                if let Some(text) = decode(&data, |b| String::from_utf8_lossy(b).into_owned()) {
                    parse(&text, true);
                    parse(&text, false);
                    find_digests(&text);
                }
            }
        }
    }
}
