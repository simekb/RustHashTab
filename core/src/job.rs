//! 一次任务：收集文件、识别校验文件、并行计算、核对。
//! 整个任务是一个阻塞函数，界面在后台线程里调用它，并轮询 [`Progress`]。
use crate::algos::{Hasher, Id, ALL, COUNT};
use crate::sumfile;
use crate::tags::Tag;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

pub type Selection = [bool; COUNT];

const MAX_SUMFILE: u64 = 32 << 20;
const BLOCK: usize = 1 << 20;
/// 小于此大小的文件之间并行，更大的文件改为按算法并行。
const LARGE: u64 = 16 << 20;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Options {
    /// 自动读取旁边的 foo.iso.sha256 之类。
    pub look_for_sumfiles: bool,
    /// 打开校验文件时也计算它自己。
    pub hash_sumfile_too: bool,
    /// 打开 .sha256 时只算 SHA-256，不算其他已勾选的算法。
    pub sumfile_algorithm_only: bool,
    /// 文件数上限，0 为不限。属性页运行在资源管理器里，内存用量必须有界。
    pub max_files: usize,
}

/// 一个文件的计算结果。只存算过的算法，几十万个文件时也不占多少内存。
#[derive(Clone, Debug, Default)]
pub struct Digests(Vec<(Id, Box<[u8]>)>);

impl Digests {
    pub fn get(&self, id: Id) -> Option<&[u8]> {
        self.0.iter().find(|(i, _)| *i == id).map(|(_, d)| &d[..])
    }

    /// 算过的算法，按编号排列。
    pub fn ids(&self) -> impl Iterator<Item = Id> + '_ {
        self.0.iter().map(|(id, _)| *id)
    }
}

impl FromIterator<(Id, Vec<u8>)> for Digests {
    fn from_iter<T: IntoIterator<Item = (Id, Vec<u8>)>>(items: T) -> Self {
        let mut digests: Vec<_> = items.into_iter().map(|(id, d)| (id, d.into_boxed_slice())).collect();
        digests.sort_by_key(|(id, _)| *id);
        Self(digests)
    }
}

#[derive(Default)]
pub struct Progress {
    pub cancelled: AtomicBool,
    pub total: AtomicU64,
    pub done: AtomicU64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expected {
    /// None 表示任何同长度的算法都可以。
    pub algorithm: Option<Id>,
    pub digest: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Unchecked,
    Match,
    Mismatch,
}

#[derive(Clone, Debug)]
pub struct FileResult {
    /// 相对于 [`Report::base`] 的显示名。
    pub name: String,
    pub path: PathBuf,
    /// 修改时间，写进 corz 风格的注释。
    pub modified: Option<SystemTime>,
    pub error: Option<String>,
    pub digests: Digests,
    pub expected: Vec<Expected>,
    pub matched: Selection,
    pub mismatched: Selection,
    pub verdict: Verdict,
}

pub struct Report {
    pub files: Vec<FileResult>,
    /// 实际计算的算法，可能因校验文件而多于勾选的。
    pub algorithms: Selection,
    pub from_sumfile: bool,
    /// 校验文件里没能核对的行：看不懂，或算法不支持。
    pub skipped: usize,
    /// 文件太多，没有计算。
    pub too_many: bool,
    /// 所有输入的共同目录；跨盘时为空。
    pub base: Option<PathBuf>,
}

struct Entry {
    path: PathBuf,
    size: u64,
    modified: Option<SystemTime>,
    error: Option<String>,
    expected: Vec<Expected>,
    digests: Digests,
}

impl Entry {
    fn new(path: PathBuf) -> Self {
        Self { path, size: 0, modified: None, error: None, expected: Vec::new(), digests: Digests::default() }
    }
}

pub fn describe(error: &io::Error) -> String {
    let text = error.to_string();
    match text.rfind(" (os error ") {
        Some(at) => text[..at].trim_end().to_owned(),
        None => text,
    }
}

/// `base` 之内的写相对路径，之外的写全路径（去掉 \\?\ 前缀）。
pub fn display_name(path: &Path, base: Option<&Path>) -> String {
    let relative = base.and_then(|b| path.strip_prefix(b).ok()).filter(|r| !r.as_os_str().is_empty());
    let text = relative.unwrap_or(path).to_string_lossy();
    match text.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned(),
    }
}

fn algorithm_by_extension(path: &Path) -> Option<Option<Id>> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    if extension == "hash" || extension == "sums" {
        return Some(None);
    }
    ALL.iter().position(|a| a.extensions.contains(&extension.as_str())).map(Some)
}

/// 校验文件里的算法名对应到本程序的算法；不支持时为 None。
fn supported(tag: Tag, size: usize) -> Option<Id> {
    use Tag::*;
    let name = match tag {
        Crc32 => "CRC32",
        Crc64 => "CRC64",
        Cksum => "cksum",
        Adler32 => "Adler-32",
        Fletcher32 => "Fletcher-32",
        Fletcher64 => "Fletcher-64",
        Xxh32 => "XXH32",
        Xxh64 => "XXH64",
        Xxh3_64 => "XXH3-64",
        Xxh3_128 => "XXH3-128",
        Md2 => "MD2",
        Md4 => "MD4",
        Md5 => "MD5",
        Ripemd160 => "RipeMD160",
        Sha0 => "SHA-0",
        Sha1 => "SHA-1",
        Sha224 => "SHA-224",
        Sha256 => "SHA-256",
        Sha384 => "SHA-384",
        Sha512 => "SHA-512",
        Blake2b => "Blake2b",
        Blake2s => "Blake2s",
        Blake2bp => "Blake2bp",
        Blake2sp => "Blake2sp",
        Sha3_224 => "SHA3-224",
        Sha3_256 => "SHA3-256",
        Sha3_384 => "SHA3-384",
        Sha3_512 => "SHA3-512",
        K12 if size == 33 => "K12-264",
        K12 if size == 32 => "K12-256",
        K12 => "K12-512",
        Blake3 if size == 32 => "BLAKE3",
        Blake3 => "BLAKE3-512",
        Streebog256 => "GOST 2012 (256)",
        Streebog512 => "GOST 2012 (512)",
        Sm3 => "SM3",
        Tiger => "Tiger",
        Whirlpool => "Whirlpool",
        Snefru128 => "Snefru-128",
        Snefru256 => "Snefru-256",
        Haval128_3 => "HAVAL-128/3",
        Haval256_3 => "HAVAL-256/3",
        Haval256_5 => "HAVAL-256/5",
        Skein256 => "Skein-256",
        Skein512 => "Skein-512",
        Skein1024 => "Skein-1024",
        Mdc2 => "MDC-2",
        Ed2k => "eD2k",
        Ed2kOld => "eD2k (Old)",
        Btv2 => "BitTorrent v2",
        QuickXor => "QuickXorHash",
        _ => return None,
    };
    crate::algos::by_name(name).filter(|id| ALL[*id].size == size)
}

/// 读取并解析校验文件；`by_extension` 是扩展名给出的判断。
fn read_sumfile(path: &Path, by_extension: Option<Option<Id>>, ansi: &(dyn Fn(&[u8]) -> String + Sync)) -> (Vec<(String, Expected)>, usize) {
    let read = || -> io::Result<Vec<u8>> {
        let file = File::open(path)?;
        if file.metadata()?.len() > MAX_SUMFILE {
            return Ok(Vec::new());
        }
        let mut data = Vec::new();
        file.take(MAX_SUMFILE).read_to_end(&mut data)?;
        Ok(data)
    };
    let Some(text) = read().ok().and_then(|data| sumfile::decode(&data, ansi)) else { return Default::default() };
    let default = by_extension.flatten();
    let (entries, mut skipped) = sumfile::parse_counting(&text, by_extension.is_some());
    let mut sums = Vec::new();
    for e in entries {
        let algorithm = match e.tag {
            Tag::Unknown => default.filter(|id| ALL[*id].size == e.digest.len()),
            tag => {
                let known = supported(tag, e.digest.len());
                if known.is_none() {
                    skipped += 1;
                    continue;
                }
                known
            }
        };
        sums.push((e.name, Expected { algorithm, digest: e.digest }));
    }
    (sums, skipped)
}

fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// 旁边的校验文件里适用于 `file` 的摘要。只比较文件名；一个都对不上（比如改过名）时全部采用。
fn sidecar_hashes(sums: Vec<(String, Expected)>, file: &str) -> Vec<Expected> {
    let names_file = |name: &str| same_name(name.rsplit(['/', '\\']).next().unwrap(), file);
    let named = sums.iter().any(|(name, _)| names_file(name));
    sums.into_iter().filter(|(name, _)| !named || name.is_empty() || names_file(name)).map(|(_, e)| e).collect()
}

/// CON、COM1 之类的保留名在任何目录下都指向设备，读取可能永远不返回。
fn is_device(part: &str) -> bool {
    let stem = part.split(['.', ':']).next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let numbered = |prefix| stem.strip_prefix(prefix).is_some_and(|n| matches!(n, "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"));
    matches!(&stem[..], "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") || numbered("COM") || numbered("LPT")
}

/// 校验文件里的名字解析为路径。
///
/// 不允许它指向另一台机器：仅仅查看一个下载来的校验文件，不应该让 Windows
/// 向陌生服务器自动发送登录凭据。
fn resolve(directory: &Path, name: &str) -> Result<PathBuf, String> {
    let is_slash = |c: Option<char>| matches!(c, Some('/' | '\\'));
    let mut chars = name.chars();
    if is_slash(chars.next()) && (is_slash(chars.next()) || name[1..].starts_with('?')) {
        let local = display_name(directory, None).to_lowercase().replace('\\', "/");
        let share: Vec<&str> = local.trim_start_matches('/').split('/').take(2).collect();
        let wanted = name.to_lowercase().replace('\\', "/");
        let same_share = local.starts_with("//") && wanted.starts_with(&format!("//{}/", share.join("/")));
        if !same_share {
            return Err("校验文件指向网络路径，已拒绝访问".into());
        }
    }
    if name.split(['/', '\\']).any(is_device) {
        return Err("校验文件指向设备而不是文件，已拒绝访问".into());
    }
    let name = if cfg!(windows) { name.to_owned() } else { name.replace('\\', "/") };
    // 归一化 "." 和 ".."，\\?\ 长路径不认它们。
    let mut path = PathBuf::new();
    for part in directory.join(name).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                path.pop();
            }
            part => path.push(part),
        }
    }
    Ok(path)
}

/// 不跟随目录里的符号链接和联接点，避免绕圈；直接选中的则会跟随。
fn walk(directory: &Path, entries: &mut Vec<Entry>, limit: usize, progress: &Progress) {
    let mut stack = vec![directory.to_path_buf()];
    while let Some(directory) = stack.pop() {
        if progress.cancelled.load(Relaxed) {
            return;
        }
        let failed = |path: &Path, e: &io::Error| Entry { error: Some(describe(e)), ..Entry::new(path.to_path_buf()) };
        let listing = match fs::read_dir(&directory) {
            Ok(listing) => listing,
            Err(e) => {
                entries.push(failed(&directory, &e));
                continue;
            }
        };
        for item in listing {
            if entries.len() > limit || progress.cancelled.load(Relaxed) {
                return;
            }
            let item = match item {
                Ok(item) => item,
                Err(e) => {
                    entries.push(failed(&directory, &e));
                    break;
                }
            };
            match item.metadata() {
                Ok(meta) if meta.is_dir() => stack.push(item.path()),
                Ok(meta) if meta.is_file() => entries.push(Entry { size: meta.len(), modified: meta.modified().ok(), ..Entry::new(item.path()) }),
                Ok(_) => {}
                Err(e) => entries.push(failed(&item.path(), &e)),
            }
        }
    }
}

fn common_directory(paths: &[PathBuf]) -> Option<PathBuf> {
    let mut common: Option<PathBuf> = None;
    for path in paths {
        let parent = path.parent().unwrap_or(path);
        common = Some(match common {
            None => parent.to_path_buf(),
            Some(c) => c.ancestors().find(|a| parent.starts_with(a))?.to_path_buf(),
        });
    }
    common.filter(|c| !c.as_os_str().is_empty())
}

fn stat(path: &Path, entry: &mut Entry) {
    match fs::metadata(path) {
        Ok(meta) if meta.is_file() => (entry.size, entry.modified) = (meta.len(), meta.modified().ok()),
        Ok(_) => entry.error = Some("不是普通文件".into()),
        Err(e) => entry.error = Some(describe(&e)),
    }
}

/// 单个输入是校验文件时，返回其中列出的文件，并按需要补充算法。
fn take_as_sumfile(path: &Path, options: &Options, algorithms: &mut Selection, limit: usize, progress: &Progress, ansi: &(dyn Fn(&[u8]) -> String + Sync)) -> Option<(Vec<Entry>, usize)> {
    let by_extension = algorithm_by_extension(path);
    let (mut sums, skipped) = read_sumfile(path, by_extension, ansi);
    if sums.iter().all(|(name, _)| name.is_empty()) {
        // 只有摘要的 foo.iso.sha256：核对旁边的 foo.iso。
        let target = path.with_extension("");
        if by_extension.is_none() || sums.is_empty() || !target.is_file() {
            return None;
        }
        let name = target.file_name()?.to_str()?.to_owned();
        sums.iter_mut().for_each(|(n, _)| n.clone_from(&name));
    }
    sums.retain(|(name, _)| !name.is_empty());

    if let Some(Some(id)) = by_extension {
        if options.sumfile_algorithm_only {
            algorithms.fill(false);
        }
        algorithms[id] = true;
    }
    for (_, e) in &sums {
        match e.algorithm {
            Some(id) => algorithms[id] = true,
            None => (0..COUNT).filter(|id| ALL[*id].size == e.digest.len()).for_each(|id| algorithms[id] = true),
        }
    }

    let directory = path.parent()?;
    let mut entries: Vec<Entry> = Vec::new();
    let mut by_path: HashMap<PathBuf, usize> = HashMap::new();
    for (name, expected) in sums {
        if entries.len() > limit || progress.cancelled.load(Relaxed) {
            break;
        }
        let index = match resolve(directory, &name) {
            Ok(target) => *by_path.entry(target.clone()).or_insert_with(|| {
                let mut entry = Entry::new(target.clone());
                stat(&target, &mut entry);
                entries.push(entry);
                entries.len() - 1
            }),
            Err(error) => {
                entries.push(Entry { error: Some(error), ..Entry::new(PathBuf::from(&name)) });
                entries.len() - 1
            }
        };
        entries[index].expected.push(expected);
    }
    if options.hash_sumfile_too {
        let mut entry = Entry::new(path.to_path_buf());
        stat(path, &mut entry);
        entries.push(entry);
    }
    Some((entries, skipped))
}

/// 为每个文件找旁边的校验文件。`scanned` 是遍历目录得到的全部路径，用来省掉逐个试探。
fn attach_sidecars(entries: &mut [Entry], direct: usize, algorithms: &Selection, progress: &Progress, ansi: &(dyn Fn(&[u8]) -> String + Sync)) {
    let lower = |p: &Path| p.to_string_lossy().to_lowercase();
    let scanned: HashSet<String> = entries[direct..].iter().map(|e| lower(&e.path)).collect();
    for (i, entry) in entries.iter_mut().enumerate().filter(|(_, e)| e.error.is_none()) {
        if progress.cancelled.load(Relaxed) {
            return;
        }
        let Some(name) = entry.path.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
        for (id, algorithm) in ALL.iter().enumerate().filter(|(id, _)| algorithms[*id]) {
            for extension in algorithm.extensions {
                let mut sidecar = entry.path.clone().into_os_string();
                sidecar.push(".");
                sidecar.push(extension);
                let sidecar = PathBuf::from(sidecar);
                if i < direct || scanned.contains(&lower(&sidecar)) {
                    entry.expected.extend(sidecar_hashes(read_sumfile(&sidecar, Some(Some(id)), ansi).0, &name));
                }
            }
        }
    }
}

// ---------------------------------------------------------------- 计算

const CANCELLED: &str = "已取消";

fn read_block(file: &mut File, buffer: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buffer.len() {
        match file.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

type Hashers = Vec<(Id, Box<dyn Hasher>)>;

fn hashers(ids: &[Id]) -> Hashers {
    ids.iter().map(|id| (*id, (ALL[*id].create)())).collect()
}

fn hash_small(path: &Path, ids: &[Id], buffer: &mut [u8], progress: &Progress) -> Result<Vec<(Id, Vec<u8>)>, String> {
    let mut file = File::open(path).map_err(|e| describe(&e))?;
    let mut hashers = hashers(ids);
    loop {
        if progress.cancelled.load(Relaxed) {
            return Err(CANCELLED.into());
        }
        let n = read_block(&mut file, buffer).map_err(|e| describe(&e))?;
        hashers.iter_mut().for_each(|(_, h)| h.update(&buffer[..n]));
        progress.done.fetch_add(n as u64, Relaxed);
        if n < buffer.len() {
            return Ok(hashers.into_iter().map(|(id, h)| (id, h.finish())).collect());
        }
    }
}

/// 一个线程读，每组算法一个线程算；块用完后回收再用。
fn hash_large(path: &Path, ids: &[Id], threads: usize, progress: &Progress) -> Result<Vec<(Id, Vec<u8>)>, String> {
    let mut file = File::open(path).map_err(|e| describe(&e))?;
    let threads = threads.min(ids.len()).max(1);
    std::thread::scope(|scope| {
        let mut senders = Vec::new();
        let mut workers = Vec::new();
        for t in 0..threads {
            let mine: Vec<Id> = ids.iter().copied().skip(t).step_by(threads).collect();
            let (sender, receiver) = sync_channel::<Arc<(Vec<u8>, usize)>>(4);
            senders.push(sender);
            workers.push(scope.spawn(move || {
                let mut hashers = hashers(&mine);
                for block in receiver {
                    hashers.iter_mut().for_each(|(_, h)| h.update(&block.0[..block.1]));
                }
                hashers.into_iter().map(|(id, h)| (id, h.finish())).collect::<Vec<_>>()
            }));
        }
        let mut pool: VecDeque<Arc<(Vec<u8>, usize)>> = VecDeque::new();
        let result = loop {
            if progress.cancelled.load(Relaxed) {
                break Err(CANCELLED.to_owned());
            }
            let mut block = match pool.front_mut().and_then(Arc::get_mut) {
                Some(_) => pool.pop_front().unwrap(),
                None => Arc::new((vec![0; BLOCK], 0)),
            };
            let slot = Arc::get_mut(&mut block).unwrap();
            match read_block(&mut file, &mut slot.0) {
                Ok(n) => slot.1 = n,
                Err(e) => break Err(describe(&e)),
            }
            let n = block.1;
            // 发送失败只会是工作线程 panic，下面 join 时会重新抛出。
            if senders.iter().any(|s| s.send(block.clone()).is_err()) {
                break Err("内部错误".into());
            }
            pool.push_back(block);
            progress.done.fetch_add(n as u64, Relaxed);
            if n < BLOCK {
                break Ok(());
            }
        };
        drop(senders);
        let digests: Vec<_> = workers.into_iter().flat_map(|w| w.join().unwrap_or_else(|p| std::panic::resume_unwind(p))).collect();
        result.map(|()| digests)
    })
}

fn hash_all(entries: &mut [Entry], ids: &[Id], progress: &Progress) {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let mut large = Vec::new();
    let mut small = Vec::new();
    for entry in entries.iter_mut().filter(|e| e.error.is_none()) {
        if entry.size >= LARGE { large.push(entry) } else { small.push(entry) }
    }
    let store = |entry: &mut Entry, result: Result<Vec<(Id, Vec<u8>)>, String>| match result {
        Ok(digests) => entry.digests = digests.into_iter().collect(),
        Err(error) => entry.error = Some(error),
    };

    let next = AtomicUsize::new(0);
    let slots: Vec<Mutex<&mut Entry>> = small.into_iter().map(Mutex::new).collect();
    std::thread::scope(|scope| {
        for _ in 0..threads.min(8).min(slots.len()) {
            scope.spawn(|| {
                let mut buffer = vec![0; BLOCK];
                while let Some(slot) = slots.get(next.fetch_add(1, Relaxed)) {
                    let mut entry = slot.lock().unwrap();
                    let result = hash_small(&entry.path, ids, &mut buffer, progress);
                    store(&mut entry, result);
                }
            });
        }
    });
    for entry in large {
        let result = hash_large(&entry.path, ids, threads, progress);
        store(entry, result);
    }
}

pub struct Verification {
    pub matched: Selection,
    pub mismatched: Selection,
    pub verdict: Verdict,
}

/// 每个期望值都要有某个同长度（且算法相符）的结果与之相等，否则就是不匹配。
pub fn verify(digests: &Digests, expected: &[Expected]) -> Verification {
    let applies = |e: &Expected, id: Id, d: &[u8]| d.len() == e.digest.len() && e.algorithm.is_none_or(|a| a == id);
    let mut matched = [false; COUNT];
    let mut applied = [false; COUNT];
    for id in digests.ids() {
        let digest = digests.get(id).unwrap_or_default();
        for e in expected.iter().filter(|e| applies(e, id, digest)) {
            applied[id] = true;
            matched[id] |= *e.digest == *digest;
        }
    }
    // 同一算法列了多个摘要时，对上其中一个即可；没写算法名的摘要会对上同长度的
    // 好几种算法，也只要其中一种匹配。
    let failed = expected.iter().any(|e| {
        let mut ids = digests.ids().filter(|id| applies(e, *id, digests.get(*id).unwrap_or_default())).peekable();
        ids.peek().is_some() && !ids.any(|id| matched[id])
    });
    let verdict = if failed {
        Verdict::Mismatch
    } else if matched.contains(&true) {
        Verdict::Match
    } else {
        Verdict::Unchecked
    };
    let mismatched = std::array::from_fn(|id| failed && applied[id] && !matched[id]);
    Verification { matched, mismatched, verdict }
}

/// 剪贴板里有某种长度的摘要、而已勾选的算法都不产生这种长度时，临时启用同长度的算法。
pub fn enable_for_clipboard(selection: &mut Selection, found: &[Vec<u8>]) {
    for digest in found {
        let mut same = (0..COUNT).filter(|id| ALL[*id].size == digest.len());
        if !same.clone().any(|id| selection[id]) {
            same.by_ref().for_each(|id| selection[id] = true);
        }
    }
}

/// 执行整个任务。`paths` 应为绝对路径；`ansi` 用系统代码页解码老校验文件。
pub fn run(paths: &[PathBuf], options: &Options, selection: Selection, progress: &Progress, ansi: &(dyn Fn(&[u8]) -> String + Sync)) -> Report {
    let mut algorithms = selection;
    let mut from_sumfile = false;
    let mut entries = Vec::new();
    let mut skipped = 0;
    let limit = if options.max_files == 0 { usize::MAX } else { options.max_files };

    if let [path] = paths {
        if path.is_file() {
            if let Some(listed) = take_as_sumfile(path, options, &mut algorithms, limit, progress, ansi) {
                (entries, skipped) = listed;
                from_sumfile = true;
            }
        }
    }
    if !from_sumfile {
        let mut seen = HashSet::new();
        let mut directories = Vec::new();
        for path in paths.iter().filter(|p| seen.insert(p.as_path())) {
            if path.is_dir() {
                directories.push(path);
                continue;
            }
            let mut entry = Entry::new(path.clone());
            stat(path, &mut entry);
            entries.push(entry);
        }
        let direct = entries.len();
        directories.into_iter().for_each(|d| walk(d, &mut entries, limit, progress));
        if options.look_for_sumfiles && entries.len() <= limit {
            attach_sidecars(&mut entries, direct, &algorithms, progress, ansi);
        }
    }

    let too_many = entries.len() > limit;
    if too_many {
        entries.clear();
    }
    let ids: Vec<Id> = (0..COUNT).filter(|id| algorithms[*id]).collect();
    if !ids.is_empty() {
        progress.total.store(entries.iter().filter(|e| e.error.is_none()).map(|e| e.size).sum(), Relaxed);
        hash_all(&mut entries, &ids, progress);
    }

    let base = common_directory(paths);
    let files = entries
        .into_iter()
        .map(|e| {
            // 出错的文件没有结果，自然是未核对。
            let Verification { matched, mismatched, verdict } = verify(&e.digests, &e.expected);
            FileResult { name: display_name(&e.path, base.as_deref()), path: e.path, modified: e.modified, error: e.error, digests: e.digests, expected: e.expected, matched, mismatched, verdict }
        })
        .collect();
    Report { files, algorithms, from_sumfile, skipped, too_many, base }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::algos::{by_name, DEFAULTS};
    use crate::export::{export, Format, Style};
    use crate::hex;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("rusthashtab-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn file(&self, name: &str, data: impl AsRef<[u8]>) -> PathBuf {
            let path = self.0.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, data).unwrap();
            path
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn defaults() -> Selection {
        let mut s = [false; COUNT];
        DEFAULTS.iter().for_each(|n| s[by_name(n).unwrap()] = true);
        s
    }

    fn go(paths: &[PathBuf], options: &Options) -> Report {
        run(paths, options, defaults(), &Progress::default(), &|b| String::from_utf8_lossy(b).into_owned())
    }

    fn digest(file: &FileResult, name: &str) -> String {
        hex(file.digests.get(by_name(name).unwrap()).unwrap(), false)
    }

    const STYLE: Style = Style { uppercase: true, lf: true, double_space: false, forward_slashes: true, dot_hash: true, banner: true, timestamp: |t| format!("T{}", t.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()) };
    const HELLO: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

    #[test]
    fn folder_and_export_round_trip() {
        let s = Scratch::new("roundtrip");
        s.file("dir/a b.txt", "hello");
        s.file("dir/sub/文件.bin", vec![7; 3 << 20]);
        s.file("dir/# odd", "");
        let report = go(&[s.0.join("dir")], &Options::default());
        assert_eq!(report.files.len(), 3);
        assert_eq!(report.base.as_deref(), Some(s.0.as_path()));

        for format in Format::available(&{ let mut a = report.algorithms; a[by_name("CRC32").unwrap()] = true; a }) {
            if format == Format::Sfv || format == Format::Sums(by_name("CRC32").unwrap()) {
                continue;
            }
            let path = s.file(&format!("sums.{}", format.extension()), export(format, &report.files, Some(&s.0), &STYLE));
            let check = go(&[path], &Options { sumfile_algorithm_only: true, ..Default::default() });
            assert!(check.from_sumfile);
            assert_eq!(check.files.len(), 3, "{format:?}");
            assert!(check.files.iter().all(|f| f.verdict == Verdict::Match), "{format:?}: {:?}", check.files);
        }
    }

    #[test]
    fn dot_hash_comment_has_the_modification_time() {
        let s = Scratch::new("mtime");
        let path = s.file("d/a", "hello");
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_234_567_890);
        File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
        // 直接选中、遍历文件夹、经校验文件三条路都要带上时间。
        let sums = s.file("x.sha256", format!("{HELLO}  d/a\n"));
        for input in [path, s.0.join("d"), sums] {
            let report = go(&[input], &Options { sumfile_algorithm_only: true, ..Default::default() });
            let text = export(Format::DotHash, &report.files, None, &STYLE);
            assert!(text.contains("#T1234567890\r\n"), "{text}");
        }
    }

    #[test]
    fn sumfile_reports_each_outcome() {
        let s = Scratch::new("outcomes");
        s.file("good.txt", "hello");
        s.file("bad.txt", "tampered");
        let sums = s.file("list.sha256", format!("{HELLO}  good.txt\n{HELLO}  bad.txt\n{HELLO}  missing.txt\n{HELLO}  \\\\evil\\share\\x\nnot a line\n"));
        let report = go(&[sums], &Options { sumfile_algorithm_only: true, ..Default::default() });
        let by = |n: &str| report.files.iter().find(|f| f.name.contains(n)).unwrap();
        assert_eq!(by("good").verdict, Verdict::Match);
        assert_eq!(by("bad").verdict, Verdict::Mismatch);
        assert!(by("missing").error.is_some());
        assert!(by("evil").error.as_ref().unwrap().contains("网络路径"));
        assert_eq!(report.algorithms.iter().filter(|a| **a).count(), 1);
    }

    #[test]
    fn network_paths_only_on_the_same_share() {
        for name in [r"\\evil\share\x", "//evil/share/x", r"\/evil/share/x", r"\??\UNC\evil\share\x", r"\\?\UNC\evil\share\x"] {
            assert!(resolve(Path::new(r"C:\dir"), name).is_err(), "{name}");
        }
        assert!(resolve(Path::new(r"\\nas\data\dir"), r"\\nas\data\x").is_ok());
        assert!(resolve(Path::new(r"\\nas\data\dir"), r"\\nas\database\x").is_err());
    }

    #[test]
    fn nothing_is_silently_ignored() {
        let s = Scratch::new("skipped");
        s.file("a", "hello");
        // 一行损坏，一行是不支持的算法：都要计入 skipped，不能只显示“匹配”。
        let sums = s.file("x.sha256", format!("{HELLO}  a\n2cf24dba5f  b\nSHA512/256 (c) = {HELLO}\n"));
        let report = go(&[sums], &Options::default());
        assert_eq!((report.files.len(), report.skipped), (1, 2));
    }

    #[test]
    fn file_limit() {
        let s = Scratch::new("limit");
        (0..5).for_each(|i| _ = s.file(&format!("d/{i}"), "x"));
        let sums = s.file("x.sha256", (0..5).map(|i| format!("{HELLO}  d/{i}\n")).collect::<String>());
        for path in [s.0.join("d"), sums] {
            for (max_files, too_many, count) in [(4, true, 0), (5, false, 5), (0, false, 5)] {
                let report = go(&[path.clone()], &Options { max_files, ..Default::default() });
                assert_eq!((report.too_many, report.files.len()), (too_many, count));
            }
        }
    }

    #[test]
    fn devices_are_refused() {
        for name in ["CON", "dir/com1", r"dir\\NUL.txt", "aux .x", "LPT9:", "conin$"] {
            assert!(resolve(Path::new("/x"), name).is_err(), "{name}");
        }
        for name in ["console", "com", "com12", "null", "a.con"] {
            assert!(resolve(Path::new("/x"), name).is_ok(), "{name}");
        }
    }

    #[test]
    fn bare_digest_and_sidecar() {
        let s = Scratch::new("sidecar");
        let file = s.file("a.iso", "hello");
        let sum = s.file("a.iso.sha256", format!("{HELLO}\n"));
        let report = go(&[sum], &Options::default());
        assert_eq!((report.files[0].name.as_str(), report.files[0].verdict), ("a.iso", Verdict::Match));

        assert_eq!(go(&[file.clone()], &Options::default()).files[0].verdict, Verdict::Unchecked);
        let options = Options { look_for_sumfiles: true, ..Default::default() };
        assert_eq!(go(&[file], &options).files[0].verdict, Verdict::Match);
        let folder = go(&[s.0.clone()], &options);
        assert_eq!(folder.files.iter().filter(|f| f.verdict == Verdict::Match).count(), 1);
    }

    #[test]
    fn large_file_equals_small_path() {
        let s = Scratch::new("large");
        let data: Vec<u8> = (0..LARGE as usize + 12345).map(|i| (i * 31 >> 3) as u8).collect();
        let report = go(&[s.file("big", &data)], &Options::default());
        let mut h = (ALL[by_name("SHA-256").unwrap()].create)();
        h.update(&data);
        assert_eq!(digest(&report.files[0], "SHA-256"), hex(&h.finish(), false));
        // 正好整块的文件，末尾会读到一个空块。
        let report = go(&[s.file("exact", &data[..LARGE as usize])], &Options::default());
        let mut h = (ALL[by_name("MD5").unwrap()].create)();
        h.update(&data[..LARGE as usize]);
        assert_eq!(digest(&report.files[0], "MD5"), hex(&h.finish(), false));
    }

    #[test]
    fn cancel_and_errors() {
        let s = Scratch::new("cancel");
        let progress = Progress { cancelled: true.into(), ..Default::default() };
        let report = run(&[s.file("a", "x")], &Options::default(), defaults(), &progress, &|_| String::new());
        assert_eq!(report.files[0].error.as_deref(), Some(CANCELLED));
        assert!(go(&[s.0.join("nope")], &Options::default()).files[0].error.is_some());
    }

    #[test]
    fn verification_rules() {
        let (md5, sha1) = (by_name("MD5").unwrap(), by_name("SHA-1").unwrap());
        let digests = Digests::from_iter([(sha1, vec![2; 20]), (md5, vec![1; 16])]);
        let e = |algorithm, digest: Vec<u8>| Expected { algorithm, digest };
        assert_eq!(verify(&digests, &[]).verdict, Verdict::Unchecked);
        assert_eq!(verify(&digests, &[e(None, vec![1; 16])]).verdict, Verdict::Match);
        assert_eq!(verify(&digests, &[e(None, vec![1; 16]), e(None, vec![9; 16])]).verdict, Verdict::Match);
        assert_eq!(verify(&digests, &[e(None, vec![1; 16]), e(Some(sha1), vec![9; 20])]).verdict, Verdict::Mismatch);
        assert_eq!(verify(&digests, &[e(None, vec![9; 32])]).verdict, Verdict::Unchecked);
    }
}
