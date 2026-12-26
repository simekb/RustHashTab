//! 用户设置，保存在 HKCU\Software\RustHashTab。
use hashcore::algos::{by_name, ALL, COUNT, DEFAULTS};
use hashcore::export::Style;
use hashcore::job::{Options, Selection};
use crate::win::corz_time;
use windows_registry::CURRENT_USER;

pub const KEY: &str = r"Software\RustHashTab";

pub struct Flag {
    key: &'static str,
    pub label: &'static str,
    default: bool,
}

const fn flag(key: &'static str, label: &'static str, default: bool) -> Flag {
    Flag { key, label, default }
}

pub const UPPERCASE: usize = 0;
pub const CLIPBOARD: usize = 1;
const LOOK_FOR_SUMFILES: usize = 2;
const SUMFILE_ALGORITHM_ONLY: usize = 3;
const HASH_SUMFILE_TOO: usize = 4;
pub const FOLLOW_DARK: usize = 5;
/// 从这一项开始都是导出选项。
pub const FIRST_EXPORT: usize = 6;
const EXPORT_UPPERCASE: usize = 6;
const EXPORT_LF: usize = 7;
const EXPORT_DOUBLE_SPACE: usize = 8;
const EXPORT_FORWARD_SLASHES: usize = 9;
const EXPORT_DOT_HASH: usize = 10;
const EXPORT_BANNER: usize = 11;

/// 顺序与上面的常量一致；设置对话框按此顺序列出。
pub const FLAGS: [Flag; 12] = [
    flag("Uppercase", "哈希显示为大写", true),
    flag("Clipboard", "自动核对剪贴板里的哈希", true),
    flag("LookForSumfiles", "自动查找旁边的校验文件（a.iso.sha256）", false),
    flag("SumfileAlgorithmOnly", "打开 .sha256 等文件时只算对应算法", true),
    flag("HashSumfileToo", "打开校验文件时也计算它自己", false),
    flag("FollowDark", "独立窗口跟随系统深色模式", true),
    flag("ExportUppercase", "哈希写成大写", true),
    flag("ExportLf", "使用 LF 换行（与 Linux 工具兼容）", true),
    flag("ExportDoubleSpace", "用两个空格分隔，而不是“ *”", false),
    flag("ExportForwardSlashes", "路径使用正斜杠", true),
    flag("ExportDotHash", "写入 corz 风格的算法注释", true),
    flag("ExportBanner", "开头写入生成工具说明", true),
];

#[derive(Clone, PartialEq)]
pub struct Settings {
    pub algorithms: Selection,
    pub flags: [bool; FLAGS.len()],
}

impl Settings {
    pub fn load() -> Self {
        let key = CURRENT_USER.open(KEY).ok();
        let names = key.as_ref().and_then(|k| k.get_string("Algorithms").ok());
        let names = names.unwrap_or_else(|| DEFAULTS.join(";"));
        let mut algorithms = [false; COUNT];
        names.split(';').filter_map(by_name).for_each(|id| algorithms[id] = true);
        let flags = std::array::from_fn(|i| {
            let saved = key.as_ref().and_then(|k| k.get_u32(FLAGS[i].key).ok());
            saved.map_or(FLAGS[i].default, |v| v != 0)
        });
        Self { algorithms, flags }
    }

    pub fn save(&self) -> windows_registry::Result<()> {
        let key = CURRENT_USER.create(KEY)?;
        let names: Vec<&str> = (0..COUNT).filter(|id| self.algorithms[*id]).map(|id| ALL[id].name).collect();
        key.set_string("Algorithms", names.join(";"))?;
        for (flag, on) in FLAGS.iter().zip(self.flags) {
            key.set_u32(flag.key, on as u32)?;
        }
        Ok(())
    }

    pub fn options(&self) -> Options {
        Options {
            look_for_sumfiles: self.flags[LOOK_FOR_SUMFILES],
            hash_sumfile_too: self.flags[HASH_SUMFILE_TOO],
            sumfile_algorithm_only: self.flags[SUMFILE_ALGORITHM_ONLY],
            max_files: 0,
        }
    }

    pub fn style(&self) -> Style {
        Style {
            uppercase: self.flags[EXPORT_UPPERCASE],
            lf: self.flags[EXPORT_LF],
            double_space: self.flags[EXPORT_DOUBLE_SPACE],
            forward_slashes: self.flags[EXPORT_FORWARD_SLASHES],
            dot_hash: self.flags[EXPORT_DOT_HASH],
            banner: self.flags[EXPORT_BANNER],
            timestamp: corz_time,
        }
    }
}

/// 窗口大小、列宽之类的界面状态；读写失败无关紧要。
pub fn load_state(name: &str) -> Option<String> {
    CURRENT_USER.open(KEY).ok()?.get_string(name).ok()
}

pub fn save_state(name: &str, value: &str) {
    if let Ok(key) = CURRENT_USER.create(KEY) {
        _ = key.set_string(name, value);
    }
}
