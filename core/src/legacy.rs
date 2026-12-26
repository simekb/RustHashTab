//! crates.io 上没有的老算法和专用算法。
//! 常量与流程移植自 OpenHashTab（GPL-3.0-or-later，(c) namazso）。
use crate::tables::{HAVAL_K, HAVAL_ORDER, SNEFRU};

/// 攒够整块再压缩的小缓冲。
struct Blocks<const N: usize> {
    buf: [u8; N],
    len: usize,
    total: u64,
}

impl<const N: usize> Blocks<N> {
    fn new() -> Self {
        Self { buf: [0; N], len: 0, total: 0 }
    }

    fn update(&mut self, mut data: &[u8], mut compress: impl FnMut(&[u8; N])) {
        self.total += data.len() as u64;
        if self.len > 0 {
            let take = data.len().min(N - self.len);
            self.buf[self.len..self.len + take].copy_from_slice(&data[..take]);
            self.len += take;
            data = &data[take..];
            if self.len < N {
                return;
            }
            compress(&self.buf);
            self.len = 0;
        }
        let mut chunks = data.chunks_exact(N);
        for chunk in &mut chunks {
            compress(chunk.try_into().unwrap());
        }
        let rest = chunks.remainder();
        self.buf[..rest.len()].copy_from_slice(rest);
        self.len = rest.len();
    }

    /// 不足一块时补零并返回该块。
    fn zero_padded(&mut self) -> Option<[u8; N]> {
        if self.len == 0 {
            return None;
        }
        self.buf[self.len..].fill(0);
        self.len = 0;
        Some(self.buf)
    }

    /// MD 系填充：一个标记字节、若干 0，最后以 tail 结尾。
    fn pad(&mut self, mark: u8, tail: &[u8], mut compress: impl FnMut(&[u8; N])) {
        let mut padding = vec![mark];
        while (self.len + padding.len() + tail.len()) % N != 0 {
            padding.push(0);
        }
        padding.extend_from_slice(tail);
        self.update(&padding, &mut compress);
    }
}

fn be32(b: &[u8], i: usize) -> u32 {
    u32::from_be_bytes(b[4 * i..4 * i + 4].try_into().unwrap())
}

fn le32(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[4 * i..4 * i + 4].try_into().unwrap())
}

// ---------------------------------------------------------------- SHA-0

pub struct Sha0 {
    h: [u32; 5],
    blocks: Blocks<64>,
}

impl Sha0 {
    pub fn new() -> Self {
        Self { h: [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0], blocks: Blocks::new() }
    }

    fn compress(h: &mut [u32; 5], block: &[u8; 64]) {
        let mut w = [0u32; 80];
        for t in 0..16 {
            w[t] = be32(block, t);
        }
        // 与 SHA-1 的唯一区别：这里没有循环左移 1 位。
        for t in 16..80 {
            w[t] = w[t - 3] ^ w[t - 8] ^ w[t - 14] ^ w[t - 16];
        }
        let [mut a, mut b, mut c, mut d, mut e] = *h;
        for (t, w) in w.iter().enumerate() {
            let (f, k) = match t / 20 {
                0 => (d ^ (b & (c ^ d)), 0x5A827999),
                1 => (b ^ c ^ d, 0x6ED9EBA1),
                2 => ((b & c) | (d & (b | c)), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6u32),
            };
            let next = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*w);
            (e, d, c, b, a) = (d, c, b.rotate_left(30), a, next);
        }
        for (h, v) in h.iter_mut().zip([a, b, c, d, e]) {
            *h = h.wrapping_add(v);
        }
    }

    pub fn update(&mut self, data: &[u8]) {
        let h = &mut self.h;
        self.blocks.update(data, |b| Self::compress(h, b));
    }

    pub fn finish(mut self) -> Vec<u8> {
        let bits = self.blocks.total.wrapping_mul(8).to_be_bytes();
        let h = &mut self.h;
        self.blocks.pad(0x80, &bits, |b| Self::compress(h, b));
        self.h.iter().flat_map(|w| w.to_be_bytes()).collect()
    }
}

// ---------------------------------------------------------------- HAVAL

pub struct Haval<const PASSES: usize, const BITS: usize> {
    h: [u32; 8],
    blocks: Blocks<128>,
}

/// 每一遍传给 F 的 (x6..x0) 状态字下标，按总遍数区分。
const PHI3: [[usize; 7]; 3] = [[1, 0, 3, 5, 6, 2, 4], [4, 2, 1, 0, 5, 3, 6], [6, 1, 2, 3, 4, 5, 0]];
const PHI5: [[usize; 7]; 5] = [
    [3, 4, 1, 0, 5, 2, 6],
    [6, 2, 1, 0, 3, 4, 5],
    [2, 6, 0, 4, 3, 1, 5],
    [1, 5, 3, 2, 0, 4, 6],
    [2, 5, 0, 6, 4, 3, 1],
];

impl<const PASSES: usize, const BITS: usize> Haval<PASSES, BITS> {
    pub fn new() -> Self {
        assert!(PASSES == 3 || PASSES == 5);
        assert!(BITS == 128 || BITS == 256);
        Self {
            h: [0x243F6A88, 0x85A308D3, 0x13198A2E, 0x03707344, 0xA4093822, 0x299F31D0, 0x082EFA98, 0xEC4E6C89],
            blocks: Blocks::new(),
        }
    }

    #[inline(always)]
    fn f(pass: usize, x: [u32; 7]) -> u32 {
        let [x6, x5, x4, x3, x2, x1, x0] = x;
        match pass {
            0 => (x1 & (x0 ^ x4)) ^ (x2 & x5) ^ (x3 & x6) ^ x0,
            1 => (x2 & ((x1 & !x3) ^ (x4 & x5) ^ x6 ^ x0)) ^ (x4 & (x1 ^ x5)) ^ (x3 & x5) ^ x0,
            2 => (x3 & ((x1 & x2) ^ x6 ^ x0)) ^ (x1 & x4) ^ (x2 & x5) ^ x0,
            3 => (x4 & ((x5 & !x2) ^ (x3 & !x6) ^ x1 ^ x6 ^ x0)) ^ (x3 & ((x1 & x2) ^ x5 ^ x6)) ^ (x2 & x6) ^ x0,
            _ => (x0 & ((x1 & x2 & x3) ^ !x5)) ^ (x1 & x4) ^ (x2 & x5) ^ (x3 & x6),
        }
    }

    fn compress(h: &mut [u32; 8], block: &[u8; 128]) {
        // v 是环形状态：v[0] 是上一步的输出。
        let mut v = *h;
        for pass in 0..PASSES {
            let phi = if PASSES == 3 { &PHI3[pass] } else { &PHI5[pass] };
            for step in 0..32 {
                let word = if pass == 0 {
                    le32(block, step)
                } else {
                    le32(block, HAVAL_ORDER[pass - 1][step] as usize).wrapping_add(HAVAL_K[pass - 1][step])
                };
                let f = Self::f(pass, phi.map(|i| v[i]));
                let t = f.rotate_right(7).wrapping_add(v[7].rotate_right(11)).wrapping_add(word);
                v = [t, v[0], v[1], v[2], v[3], v[4], v[5], v[6]];
            }
        }
        for (h, v) in h.iter_mut().zip(v) {
            *h = h.wrapping_add(v);
        }
    }

    pub fn update(&mut self, data: &[u8]) {
        let h = &mut self.h;
        self.blocks.update(data, |b| Self::compress(h, b));
    }

    pub fn finish(mut self) -> Vec<u8> {
        const VERSION: usize = 1;
        let mut tail = vec![((BITS & 3) << 6 | PASSES << 3 | VERSION) as u8, (BITS >> 2) as u8];
        tail.extend_from_slice(&self.blocks.total.wrapping_mul(8).to_le_bytes());
        let h = &mut self.h;
        self.blocks.pad(0x01, &tail, |b| Self::compress(h, b));

        let mut h = self.h;
        if BITS == 128 {
            // 把后四个字按字节拆开，折叠进前四个字。
            for i in 0..4 {
                let mut fields = 0u32;
                for k in 0..4 {
                    fields |= h[7 - k] & (0xFF << (8 * ((i + 4 - k) % 4)));
                }
                h[i] = h[i].wrapping_add(fields.rotate_right(8 * ((i as u32 + 1) % 4)));
            }
        }
        h[..BITS / 32].iter().flat_map(|w| w.to_le_bytes()).collect()
    }
}

// ---------------------------------------------------------------- Snefru

/// N 是状态字数：128 位用 4，256 位用 8。每块输入 4 * (16 - N) 字节。
pub struct Snefru<const N: usize, const BLOCK: usize> {
    h: [u32; N],
    blocks: Blocks<BLOCK>,
}

impl<const N: usize, const BLOCK: usize> Snefru<N, BLOCK> {
    pub fn new() -> Self {
        assert_eq!(BLOCK, 4 * (16 - N));
        Self { h: [0; N], blocks: Blocks::new() }
    }

    fn compress(h: &mut [u32; N], block: &[u8; BLOCK]) {
        let mut w = [0u32; 16];
        w[..N].copy_from_slice(h);
        for i in N..16 {
            w[i] = be32(block, i - N);
        }
        for boxes in SNEFRU.chunks_exact(2) {
            for shift in [16, 8, 16, 24] {
                for i in 0..16 {
                    let x = boxes[i / 2 % 2][(w[i] & 0xFF) as usize];
                    w[(i + 15) % 16] ^= x;
                    w[(i + 1) % 16] ^= x;
                }
                for w in &mut w {
                    *w = w.rotate_right(shift);
                }
            }
        }
        for i in 0..N {
            h[i] ^= w[15 - i];
        }
    }

    pub fn update(&mut self, data: &[u8]) {
        let h = &mut self.h;
        self.blocks.update(data, |b| Self::compress(h, b));
    }

    pub fn finish(mut self) -> Vec<u8> {
        let bits = self.blocks.total.wrapping_mul(8);
        if let Some(block) = self.blocks.zero_padded() {
            Self::compress(&mut self.h, &block);
        }
        let mut last = [0u8; BLOCK];
        last[BLOCK - 8..].copy_from_slice(&bits.to_be_bytes());
        Self::compress(&mut self.h, &last);
        self.h.iter().flat_map(|w| w.to_be_bytes()).collect()
    }
}

// ---------------------------------------------------------------- MDC-2

pub struct Mdc2 {
    h: [[u8; 8]; 2],
    blocks: Blocks<8>,
}

impl Mdc2 {
    pub fn new() -> Self {
        Self { h: [[0x52; 8], [0x25; 8]], blocks: Blocks::new() }
    }

    fn compress(h: &mut [[u8; 8]; 2], block: &[u8; 8]) {
        use des::cipher::{BlockCipherEncrypt, KeyInit};
        let mut out = [[0u8; 8]; 2];
        for (i, mark) in [0x40, 0x20].into_iter().enumerate() {
            let mut key = h[i];
            key[0] = (key[0] & 0x9F) | mark;
            let mut data = (*block).into();
            des::Des::new(&key.into()).encrypt_block(&mut data);
            for (o, (d, b)) in out[i].iter_mut().zip(data.iter().zip(block)) {
                *o = d ^ b;
            }
        }
        // 两路输出交换后半段。
        let [mut a, mut b] = out;
        a[4..].swap_with_slice(&mut b[4..]);
        *h = [a, b];
    }

    pub fn update(&mut self, data: &[u8]) {
        let h = &mut self.h;
        self.blocks.update(data, |b| Self::compress(h, b));
    }

    pub fn finish(mut self) -> Vec<u8> {
        if let Some(block) = self.blocks.zero_padded() {
            Self::compress(&mut self.h, &block);
        }
        self.h.concat()
    }
}

// ---------------------------------------------------------------- Fletcher

pub struct Fletcher32 {
    sums: [u64; 2],
    blocks: Blocks<2>,
}

pub struct Fletcher64 {
    sums: [u64; 2],
    blocks: Blocks<4>,
}

macro_rules! fletcher {
    ($name:ident, $bytes:literal, $word:ty, $modulus:expr) => {
        impl $name {
            pub fn new() -> Self {
                Self { sums: [0; 2], blocks: Blocks::new() }
            }

            fn add(sums: &mut [u64; 2], words: &[u8]) {
                // 每 4096 个字取一次模，中间和不会溢出 u64。
                for chunk in words.chunks($bytes * 4096) {
                    let [mut a, mut b] = *sums;
                    for word in chunk.chunks_exact($bytes) {
                        a += <$word>::from_le_bytes(word.try_into().unwrap()) as u64;
                        b += a;
                    }
                    *sums = [a % $modulus, b % $modulus];
                }
            }

            pub fn update(&mut self, mut data: &[u8]) {
                let sums = &mut self.sums;
                if self.blocks.len > 0 {
                    let head = data.len().min($bytes - self.blocks.len);
                    self.blocks.update(&data[..head], |w| Self::add(sums, w));
                    data = &data[head..];
                }
                let whole = data.len() / $bytes * $bytes;
                Self::add(sums, &data[..whole]);
                self.blocks.update(&data[whole..], |w| Self::add(sums, w));
            }

            pub fn finish(mut self) -> Vec<u8> {
                if let Some(word) = self.blocks.zero_padded() {
                    Self::add(&mut self.sums, &word);
                }
                let mut out = (self.sums[1] as $word).to_be_bytes().to_vec();
                out.extend((self.sums[0] as $word).to_be_bytes());
                out
            }
        }
    };
}

fletcher!(Fletcher32, 2, u16, 0xFFFF);
fletcher!(Fletcher64, 4, u32, 0xFFFF_FFFF);

// ---------------------------------------------------------------- QuickXorHash

/// OneDrive 用的哈希：第 i 个字节循环左移 i*11 位后异或到 160 位状态上。
pub struct QuickXor {
    /// 位移以 160 字节为周期，先把同位置的字节异或到一起。
    cells: [u8; 160],
    size: u64,
}

impl QuickXor {
    pub fn new() -> Self {
        Self { cells: [0; 160], size: 0 }
    }

    pub fn update(&mut self, data: &[u8]) {
        let start = (self.size % 160) as usize;
        let (head, rest) = data.split_at(data.len().min(160 - start));
        for (cell, byte) in self.cells[start..].iter_mut().zip(head) {
            *cell ^= byte;
        }
        for chunk in rest.chunks(160) {
            for (cell, byte) in self.cells.iter_mut().zip(chunk) {
                *cell ^= byte;
            }
        }
        self.size += data.len() as u64;
    }

    pub fn finish(self) -> Vec<u8> {
        let mut hash = vec![0u8; 20];
        for (i, cell) in self.cells.iter().enumerate() {
            let bit = i * 11 % 160;
            let value = (*cell as u16) << (bit % 8);
            hash[bit / 8] ^= value as u8;
            hash[(bit / 8 + 1) % 20] ^= (value >> 8) as u8;
        }
        for (h, s) in hash[12..].iter_mut().zip(self.size.to_le_bytes()) {
            *h ^= s;
        }
        hash
    }
}

// ---------------------------------------------------------------- eD2k

const ED2K_CHUNK: usize = 9_728_000;

/// OLD 为真时，大小正好是整块倍数的文件末尾会多算一个空块（早期 eMule 的行为）。
pub struct Ed2k<const OLD: bool> {
    chunk: md4::Md4,
    filled: usize,
    chunks: Vec<u8>,
}

impl<const OLD: bool> Ed2k<OLD> {
    pub fn new() -> Self {
        Self { chunk: Default::default(), filled: 0, chunks: Vec::new() }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        use md4::Digest;
        while !data.is_empty() {
            let (part, rest) = data.split_at(data.len().min(ED2K_CHUNK - self.filled));
            self.chunk.update(part);
            self.filled += part.len();
            if self.filled == ED2K_CHUNK {
                self.chunks.extend_from_slice(&self.chunk.finalize_reset());
                self.filled = 0;
            }
            data = rest;
        }
    }

    pub fn finish(mut self) -> Vec<u8> {
        use md4::Digest;
        if self.chunks.is_empty() || self.filled > 0 || OLD {
            self.chunks.extend_from_slice(&self.chunk.finalize());
        }
        if self.chunks.len() == 16 {
            return self.chunks;
        }
        md4::Md4::digest(&self.chunks).to_vec()
    }
}

// ---------------------------------------------------------------- BitTorrent v2

const BT_BLOCK: usize = 16 * 1024;

/// BEP 52 的 pieces root：16 KiB 叶子的 SHA-256 默克尔树，缺的叶子用全 0 补齐。
pub struct BitTorrentV2 {
    leaf: sha2::Sha256,
    filled: usize,
    /// 二进制计数器式的子树栈：(层高, 根)。
    subtrees: Vec<(u32, [u8; 32])>,
}

impl BitTorrentV2 {
    pub fn new() -> Self {
        Self { leaf: Default::default(), filled: 0, subtrees: Vec::new() }
    }

    fn parent(left: &[u8; 32], right: &[u8; 32]) -> [u8; 32] {
        use sha2::Digest;
        sha2::Sha256::new().chain_update(left).chain_update(right).finalize().into()
    }

    fn push(&mut self, mut level: u32, mut node: [u8; 32]) {
        while let Some(&(top, left)) = self.subtrees.last() {
            if top != level {
                break;
            }
            self.subtrees.pop();
            node = Self::parent(&left, &node);
            level += 1;
        }
        self.subtrees.push((level, node));
    }

    pub fn update(&mut self, mut data: &[u8]) {
        use sha2::Digest;
        while !data.is_empty() {
            let (part, rest) = data.split_at(data.len().min(BT_BLOCK - self.filled));
            self.leaf.update(part);
            self.filled += part.len();
            if self.filled == BT_BLOCK {
                let node = self.leaf.finalize_reset().into();
                self.filled = 0;
                self.push(0, node);
            }
            data = rest;
        }
    }

    pub fn finish(mut self) -> Vec<u8> {
        use sha2::Digest;
        if self.filled > 0 {
            let node = std::mem::take(&mut self.leaf).finalize().into();
            self.push(0, node);
        }
        // 从最小的子树开始补零子树，直到只剩一个根。
        let mut padding = [0u8; 32];
        let mut padding_level = 0;
        while self.subtrees.len() > 1 {
            let level = self.subtrees.last().unwrap().0;
            while padding_level < level {
                padding = Self::parent(&padding, &padding);
                padding_level += 1;
            }
            self.push(level, padding);
        }
        self.subtrees.first().map_or(vec![0; 32], |(_, root)| root.to_vec())
    }
}
