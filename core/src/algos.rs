//! 全部 51 种算法的统一入口。
use crate::legacy;

/// 一个正在进行的哈希计算。
pub trait Hasher: Send {
    fn update(&mut self, data: &[u8]);
    fn finish(self: Box<Self>) -> Vec<u8>;
}

pub struct Algorithm {
    pub name: &'static str,
    pub size: usize,
    /// 仍被认为足以抵抗碰撞/篡改；为假时匹配显示为橙色而不是绿色。
    pub secure: bool,
    /// 校验文件扩展名，第一个用作导出默认值。
    pub extensions: &'static [&'static str],
    /// 导出校验文件时写在摘要前的前缀。
    pub prefix: &'static str,
    pub create: fn() -> Box<dyn Hasher>,
}

/// 算法在 [`ALL`] 里的下标。
pub type Id = usize;

/// RustCrypto 系：每个 crate 各用自己导出的 `Digest`，不受 digest 版本差异影响。
macro_rules! rc {
    ($krate:ident, $ty:ty) => {{
        struct H($ty);
        impl Hasher for H {
            fn update(&mut self, data: &[u8]) {
                $krate::Digest::update(&mut self.0, data);
            }
            fn finish(self: Box<Self>) -> Vec<u8> {
                $krate::Digest::finalize(self.0).to_vec()
            }
        }
        || Box::new(H(<$ty as $krate::Digest>::new())) as Box<dyn Hasher>
    }};
}

/// 自带的算法：`new` / `update` / `finish`。
macro_rules! own {
    ($ty:ty) => {
        with!($ty, <$ty>::new(), |s, d| s.update(d), |s| s.finish())
    };
}

/// 其他 crate：给出状态初值、更新和收尾表达式。
macro_rules! with {
    ($ty:ty, $init:expr, |$s:ident, $d:ident| $update:expr, |$f:ident| $finish:expr) => {{
        struct H($ty);
        impl Hasher for H {
            fn update(&mut self, $d: &[u8]) {
                let $s = &mut self.0;
                $update;
            }
            fn finish(self: Box<Self>) -> Vec<u8> {
                #[allow(unused_mut)]
                let mut $f = self.0;
                $finish
            }
        }
        || Box::new(H($init)) as Box<dyn Hasher>
    }};
}

macro_rules! crc {
    ($kind:ident, $int:ty) => {
        with!(
            crc_fast::Digest,
            crc_fast::Digest::new(crc_fast::CrcAlgorithm::$kind),
            |s, d| s.update(d),
            |s| (s.finalize() as $int).to_be_bytes().to_vec()
        )
    };
}

macro_rules! k12 {
    ($bytes:literal) => {
        with!(k12::Kt128, k12::Kt128::default(), |s, d| k12::Update::update(s, d), |s| {
            let mut out = vec![0; $bytes];
            k12::ExtendableOutput::finalize_xof_into(s, &mut out);
            out
        })
    };
}

macro_rules! blake3 {
    ($bytes:literal) => {
        with!(blake3::Hasher, blake3::Hasher::new(), |s, d| { s.update(d); }, |s| {
            let mut out = vec![0; $bytes];
            s.finalize_xof().fill(&mut out);
            out
        })
    };
}

const fn alg(
    name: &'static str,
    size: usize,
    secure: bool,
    extensions: &'static [&'static str],
    create: fn() -> Box<dyn Hasher>,
) -> Algorithm {
    Algorithm { name, size, secure, extensions, prefix: "", create }
}

pub const COUNT: usize = 51;

pub static ALL: [Algorithm; COUNT] = [
    alg("CRC32", 4, false, &["crc32", "sfv"], crc!(Crc32IsoHdlc, u32)),
    alg("CRC64", 8, false, &["crc64"], crc!(Crc64Xz, u64)),
    // POSIX cksum 会把长度也算进 CRC，长度只能最后追加。
    alg(
        "cksum",
        4,
        false,
        &["cksum"],
        with!(
            (crc_fast::Digest, u64),
            (crc_fast::Digest::new(crc_fast::CrcAlgorithm::Crc32Cksum), 0),
            |s, d| {
                s.0.update(d);
                s.1 += d.len() as u64;
            },
            |s| {
                let used = 8 - s.1.leading_zeros() as usize / 8;
                s.0.update(&s.1.to_le_bytes()[..used]);
                (s.0.finalize() as u32).to_be_bytes().to_vec()
            }
        ),
    ),
    alg(
        "Adler-32",
        4,
        false,
        &["adler32"],
        with!(adler2::Adler32, adler2::Adler32::new(), |s, d| s.write_slice(d), |s| s.checksum().to_be_bytes().to_vec()),
    ),
    alg("Fletcher-32", 4, false, &["fletcher32"], own!(legacy::Fletcher32)),
    alg("Fletcher-64", 8, false, &["fletcher64"], own!(legacy::Fletcher64)),
    alg(
        "XXH32",
        4,
        false,
        &["xxh32"],
        with!(xxhash_rust::xxh32::Xxh32, xxhash_rust::xxh32::Xxh32::new(0), |s, d| s.update(d), |s| s.digest().to_be_bytes().to_vec()),
    ),
    alg(
        "XXH64",
        8,
        false,
        &["xxh64"],
        with!(xxhash_rust::xxh64::Xxh64, xxhash_rust::xxh64::Xxh64::new(0), |s, d| s.update(d), |s| s.digest().to_be_bytes().to_vec()),
    ),
    Algorithm {
        // xxhsum 自己就要求这个前缀，用来和 XXH64 区分。
        prefix: "XXH3_",
        ..alg(
            "XXH3-64",
            8,
            false,
            &["xxh3-64", "xxh3", "xxh3sum", "xxhash3sum"],
            with!(xxhash_rust::xxh3::Xxh3, xxhash_rust::xxh3::Xxh3::new(), |s, d| s.update(d), |s| s.digest().to_be_bytes().to_vec()),
        )
    },
    alg(
        "XXH3-128",
        16,
        false,
        &["xxh3-128", "xxh128", "xxh128sum", "xxhash128sum"],
        with!(xxhash_rust::xxh3::Xxh3, xxhash_rust::xxh3::Xxh3::new(), |s, d| s.update(d), |s| s.digest128().to_be_bytes().to_vec()),
    ),
    alg("MD2", 16, false, &["md2"], rc!(md2, md2::Md2)),
    alg("MD4", 16, false, &["md4", "md4sum", "md4sums"], rc!(md4, md4::Md4)),
    alg("MD5", 16, false, &["md5", "md5sum", "md5sums"], rc!(md5, md5::Md5)),
    alg("RipeMD160", 20, true, &["ripemd160", "ripemd160sum"], rc!(ripemd, ripemd::Ripemd160)),
    alg("SHA-0", 20, false, &["sha0"], own!(legacy::Sha0)),
    alg("SHA-1", 20, true, &["sha1", "sha1sum", "sha1sums"], rc!(sha1, sha1::Sha1)),
    alg("SHA-224", 28, true, &["sha224", "sha224sum", "sha224sums"], rc!(sha2, sha2::Sha224)),
    alg("SHA-256", 32, true, &["sha256", "sha256sum", "sha256sums"], rc!(sha2, sha2::Sha256)),
    alg("SHA-384", 48, true, &["sha384", "sha384sum", "sha384sums"], rc!(sha2, sha2::Sha384)),
    alg("SHA-512", 64, true, &["sha512", "sha512sum", "sha512sums"], rc!(sha2, sha2::Sha512)),
    alg("Blake2b", 64, true, &["blake2b", "b2sum", "b2sums"], rc!(blake2, blake2::Blake2b512)),
    alg("Blake2s", 32, true, &["blake2s"], rc!(blake2, blake2::Blake2s256)),
    alg(
        "Blake2bp",
        64,
        true,
        &["blake2bp"],
        with!(blake2b_simd::blake2bp::State, blake2b_simd::blake2bp::State::new(), |s, d| { s.update(d); }, |s| s.finalize().as_bytes().to_vec()),
    ),
    alg(
        "Blake2sp",
        32,
        true,
        &["blake2sp"],
        with!(blake2s_simd::blake2sp::State, blake2s_simd::blake2sp::State::new(), |s, d| { s.update(d); }, |s| s.finalize().as_bytes().to_vec()),
    ),
    alg("SHA3-224", 28, true, &["sha3-224"], rc!(sha3, sha3::Sha3_224)),
    alg("SHA3-256", 32, true, &["sha3-256"], rc!(sha3, sha3::Sha3_256)),
    alg("SHA3-384", 48, true, &["sha3-384"], rc!(sha3, sha3::Sha3_384)),
    alg("SHA3-512", 64, true, &["sha3", "sha3-512", "sha3sum", "sha3sums"], rc!(sha3, sha3::Sha3_512)),
    alg("K12-264", 33, true, &["k12-264"], k12!(33)),
    alg("K12-256", 32, true, &["k12-256"], k12!(32)),
    alg("K12-512", 64, true, &["k12-512"], k12!(64)),
    alg("BLAKE3", 32, true, &["blake3", "blake3sum"], blake3!(32)),
    alg("BLAKE3-512", 64, true, &["blake3-512"], blake3!(64)),
    alg("GOST 2012 (256)", 32, true, &["gost12-256"], rc!(streebog, streebog::Streebog256)),
    alg("GOST 2012 (512)", 64, true, &["gost12-512"], rc!(streebog, streebog::Streebog512)),
    alg("SM3", 32, true, &["sm3"], rc!(sm3, sm3::Sm3)),
    alg("Tiger", 24, true, &["tiger"], rc!(tiger, tiger::Tiger)),
    alg("Whirlpool", 64, true, &["whirlpool"], rc!(whirlpool, whirlpool::Whirlpool)),
    alg("Snefru-128", 16, false, &["snefru128"], own!(legacy::Snefru<4, 48>)),
    alg("Snefru-256", 32, true, &["snefru256"], own!(legacy::Snefru<8, 32>)),
    alg("HAVAL-128/3", 16, false, &["haval128-3"], own!(legacy::Haval<3, 128>)),
    alg("HAVAL-256/3", 32, false, &["haval256-3"], own!(legacy::Haval<3, 256>)),
    alg("HAVAL-256/5", 32, false, &["haval256-5"], own!(legacy::Haval<5, 256>)),
    alg("Skein-256", 32, true, &["skein256"], rc!(skein, skein::Skein256_256)),
    alg("Skein-512", 64, true, &["skein512"], rc!(skein, skein::Skein512_512)),
    alg("Skein-1024", 128, true, &["skein1024"], rc!(skein, skein::Skein1024_1024)),
    alg("MDC-2", 16, false, &["mdc2"], own!(legacy::Mdc2)),
    alg("eD2k", 16, false, &["ed2k"], own!(legacy::Ed2k<false>)),
    alg("eD2k (Old)", 16, false, &["ed2k-old"], own!(legacy::Ed2k<true>)),
    alg("BitTorrent v2", 32, false, &["btv2"], own!(legacy::BitTorrentV2)),
    alg("QuickXorHash", 20, false, &["quickxorhash"], own!(legacy::QuickXor)),
];

pub fn by_name(name: &str) -> Option<Id> {
    ALL.iter().position(|a| a.name == name)
}

/// 默认勾选的算法。
pub const DEFAULTS: [&str; 4] = ["MD5", "SHA-1", "SHA-256", "SHA-512"];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hex;

    fn digest(name: &str, data: &[u8], step: usize) -> String {
        let mut h = (ALL[by_name(name).unwrap_or_else(|| panic!("{name}"))].create)();
        for part in data.chunks(step) {
            h.update(part);
        }
        hex(&h.finish(), false)
    }

    /// 上游 TestVectors.cpp 里的公开向量。
    #[test]
    fn known_vectors() {
        let million = vec![b'a'; 1_000_000];
        let mut count = 0;
        for line in include_str!("../tests/data/vectors.txt").lines() {
            let mut parts = line.split('\t');
            let (name, input, want) = (parts.next().unwrap(), parts.next().unwrap(), parts.next().unwrap());
            let bytes;
            let input = if input == "M" { &million } else { bytes = crate::unhex(input).unwrap_or_default(); &bytes };
            for step in [usize::MAX, 777, 13] {
                assert_eq!(digest(name, input, step), want, "{name} {} bytes, step {step}", input.len());
            }
            count += 1;
        }
        assert_eq!(count, 96);
    }

    /// 用上游 C++ 实现在本地算出的参考值（没有公开向量的算法）。
    #[test]
    fn matches_upstream_cpp() {
        for line in include_str!("../tests/data/upstream_digests.txt").lines() {
            let mut parts = line.rsplitn(3, ' ');
            let (want, len, name) = (parts.next().unwrap(), parts.next().unwrap(), parts.next().unwrap());
            let data: Vec<u8> = (0..len.parse::<usize>().unwrap()).map(|i| (i * 7 + i / 251) as u8).collect();
            for step in [usize::MAX, 777] {
                assert_eq!(digest(name, &data, step), want, "{name} {len}");
            }
        }
    }

    /// 其余由成熟 crate 提供的算法，用各自标准里 "abc" 的向量确认没有接错。
    #[test]
    fn abc() {
        for (name, want) in [
            ("CRC32", "352441c2"),
            ("XXH32", "32d153ff"),
            ("XXH64", "44bc2cf5ad770999"),
            ("XXH3-64", "78af5f94892f3950"),
            ("XXH3-128", "06b05ab6733a618578af5f94892f3950"),
            ("MD4", "a448017aaf21d8525fc10ae87aa6729d"),
            ("eD2k", "a448017aaf21d8525fc10ae87aa6729d"),
            ("MD5", "900150983cd24fb0d6963f7d28e17f72"),
            ("RipeMD160", "8eb208f7e05d987a9b044a8e98c6b087f15a0bfc"),
            ("SHA-1", "a9993e364706816aba3e25717850c26c9cd0d89d"),
            ("SHA-224", "23097d223405d8228642a477bda255b32aadbce4bda0b3f7e36c9da7"),
            ("SHA-256", "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"),
            ("SHA3-256", "3a985da74fe225b2045c172d6bd390bd855f086e3e9d525b46bfe24511431532"),
            ("Blake2s", "508c5e8c327c14e2e1a72ba34eeb452f37458b209ed63a294d999b4c86675982"),
            ("BLAKE3", "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"),
            ("K12-256", "ab174f328c55a5510b0b209791bf8b60e801a7cfc2aa42042dcb8f547fbe3a7d"),
        ] {
            assert_eq!(digest(name, b"abc", 2), want, "{name}");
        }
    }

    #[test]
    fn ed2k_chunk_boundary() {
        let one = vec![0u8; 9_728_000];
        assert_eq!(digest("eD2k", &one, 1 << 20), "d7def262a127cd79096a108e7a9fc138");
        assert_eq!(digest("eD2k (Old)", &one, 1 << 20), "fc21d9af828f92a8df64beac3357425d");
        let two = vec![0u8; 19_456_000];
        assert_eq!(digest("eD2k", &two, usize::MAX), "194ee9e4fa79b2ee9f8829284c466051");
        assert_eq!(digest("eD2k (Old)", &two, 12345), "114b21c63a74b6ca922291a11177dd5c");
    }

    #[test]
    fn sizes_and_openssl() {
        for a in &ALL {
            assert_eq!((a.create)().finish().len(), a.size, "{}", a.name);
        }
    }
}
