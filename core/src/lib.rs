//! 与平台无关的核心：算法、校验文件解析、导出、核对。
pub mod algos;
pub mod export;
pub mod job;
mod legacy;
pub mod sumfile;
mod tables;
pub mod tags;

pub fn hex(bytes: &[u8], upper: bool) -> String {
    let digits = if upper { b"0123456789ABCDEF" } else { b"0123456789abcdef" };
    bytes.iter().flat_map(|b| [digits[(b >> 4) as usize] as char, digits[(b & 15) as usize] as char]).collect()
}

/// 解码十六进制；空串、奇数位或非法字符返回 None。
pub fn unhex(text: &str) -> Option<Vec<u8>> {
    let digits: Option<Vec<u32>> = text.chars().map(|c| c.to_digit(16)).collect();
    let digits = digits.filter(|d| !d.is_empty() && d.len() % 2 == 0)?;
    Some(digits.chunks(2).map(|p| (p[0] << 4 | p[1]) as u8).collect())
}
