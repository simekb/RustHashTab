//! 当前用户范围的安装与卸载，不需要管理员权限。
use crate::{settings, APP_NAME, CLSID, DLL_NAME, EXE_NAME};
use hashcore::algos::ALL;
use std::io;
use std::path::{Path, PathBuf};
use windows::core::GUID;
use windows::Win32::UI::Shell::{SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};
use windows_registry::{Result, CURRENT_USER};

const CLASSES: &str = r"Software\Classes";
const PROGID: &str = "RustHashTab.Sumfile";
const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\RustHashTab";
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Shell Extensions\Approved";

fn clsid() -> String {
    format!("{{{:?}}}", GUID::from_u128(CLSID))
}

fn clsid_key() -> String {
    format!(r"{CLASSES}\CLSID\{}", clsid())
}

/// 属性页与右键菜单的注册位置。
fn handler_keys() -> [String; 2] {
    ["PropertySheetHandlers", "ContextMenuHandlers"].map(|kind| format!(r"{CLASSES}\AllFilesystemObjects\shellex\{kind}\{}", clsid()))
}

/// 出现在“打开方式”里的校验文件扩展名。
fn extensions() -> impl Iterator<Item = &'static str> {
    ALL.iter().flat_map(|a| a.extensions.iter().copied()).chain(["hash", "sums"])
}

fn directory() -> io::Result<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA").ok_or_else(|| io::Error::other("找不到 LOCALAPPDATA"))?;
    Ok(PathBuf::from(local).join("Programs").join(APP_NAME))
}

/// 已安装的 exe。
pub fn installed() -> Option<PathBuf> {
    directory().ok().map(|d| d.join(EXE_NAME)).filter(|p| p.is_file() && CURRENT_USER.open(clsid_key()).is_ok())
}

/// 正在使用的 exe 和 dll 不能删除或覆盖，但可以改名，所以先挪到临时目录。
fn move_away(path: &Path) -> io::Result<()> {
    if !path.exists() {
        return Ok(());
    }
    if std::fs::remove_file(path).is_ok() {
        return Ok(());
    }
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let name = format!("{}.{stamp}.old", path.file_name().unwrap_or_default().to_string_lossy());
    // 临时目录在另一个盘时改名会失败，退而留在原目录。
    std::fs::rename(path, std::env::temp_dir().join(&name)).or_else(|_| std::fs::rename(path, path.with_file_name(&name)))
}

/// 清理以前挪走的旧文件；仍在使用的会删除失败，留给下次。
fn clean_old() {
    for directory in [Some(std::env::temp_dir()), directory().ok()].into_iter().flatten() {
        for entry in std::fs::read_dir(directory).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(".old") && (name.starts_with(&format!("{DLL_NAME}.")) || name.starts_with(&format!("{EXE_NAME}."))) {
                _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

pub fn install() -> std::result::Result<(), String> {
    let copy = || -> io::Result<PathBuf> {
        let source = std::env::current_exe()?;
        let source = source.parent().unwrap_or(Path::new("."));
        let target = directory()?;
        if !source.join(DLL_NAME).is_file() {
            return Err(io::Error::other(format!("找不到 {DLL_NAME}，请把它和 {EXE_NAME} 放在同一个文件夹（先解压再运行）")));
        }
        std::fs::create_dir_all(&target)?;
        clean_old();
        if source.canonicalize()? != target.canonicalize()? {
            for name in [EXE_NAME, DLL_NAME] {
                // 先完整写好新文件再替换，中途失败不会弄坏旧版本。
                let new = target.join(format!("{name}.new"));
                std::fs::copy(source.join(name), &new)?;
                move_away(&target.join(name))?;
                std::fs::rename(&new, target.join(name))?;
            }
        }
        Ok(target)
    };
    let target = copy().map_err(|e| format!("复制文件失败：{e}"))?;
    register(&target).map_err(|e| format!("写注册表失败：{}", e.message()))?;
    notify_shell();
    Ok(())
}

fn register(target: &Path) -> Result<()> {
    let set = |key: &str, name: &str, value: &str| CURRENT_USER.create(key)?.set_string(name, value);
    let exe = target.join(EXE_NAME).to_string_lossy().into_owned();
    let dll = target.join(DLL_NAME).to_string_lossy().into_owned();

    set(&clsid_key(), "", APP_NAME)?;
    let server = format!(r"{}\InprocServer32", clsid_key());
    set(&server, "", &dll)?;
    set(&server, "ThreadingModel", "Apartment")?;
    set(APPROVED, &clsid(), APP_NAME)?;
    for key in handler_keys() {
        set(&key, "", APP_NAME)?;
    }

    let progid = format!(r"{CLASSES}\{PROGID}");
    set(&progid, "", "校验文件")?;
    set(&format!(r"{progid}\DefaultIcon"), "", &format!("{exe},0"))?;
    set(&format!(r"{progid}\shell\open\command"), "", &format!("\"{exe}\" \"%1\""))?;
    for extension in extensions() {
        set(&format!(r"{CLASSES}\.{extension}\OpenWithProgids"), PROGID, "")?;
    }

    set(UNINSTALL, "DisplayName", APP_NAME)?;
    set(UNINSTALL, "DisplayVersion", env!("CARGO_PKG_VERSION"))?;
    set(UNINSTALL, "DisplayIcon", &exe)?;
    set(UNINSTALL, "InstallLocation", &target.to_string_lossy())?;
    set(UNINSTALL, "UninstallString", &format!("\"{exe}\" --uninstall"))?;
    let key = CURRENT_USER.create(UNINSTALL)?;
    key.set_u32("NoModify", 1)?;
    key.set_u32("NoRepair", 1)
}

pub fn uninstall() -> std::result::Result<(), String> {
    // 先注销再删文件，任何一步失败都不会留下指向空文件的扩展。
    for key in handler_keys().into_iter().chain([clsid_key(), format!(r"{CLASSES}\{PROGID}"), UNINSTALL.into(), settings::KEY.into()]) {
        if CURRENT_USER.open(&key).is_ok() {
            CURRENT_USER.remove_tree(&key).map_err(|e| format!("删除注册表项 {key} 失败：{}", e.message()))?;
        }
    }
    let remove_value = |key: &str, name: &str| {
        if let Ok(key) = CURRENT_USER.options().read().write().open(key) {
            _ = key.remove_value(name);
        }
    };
    // 安装时可能新建了这些项；只删完全空的，别的程序写过东西就保留。
    let remove_if_empty = |key: &str| {
        let empty = CURRENT_USER.open(key).is_ok_and(|k| k.keys().is_ok_and(|mut i| i.next().is_none()) && k.values().is_ok_and(|mut i| i.next().is_none()));
        if empty {
            _ = CURRENT_USER.remove_tree(key);
        }
    };
    remove_value(APPROVED, &clsid());
    for extension in extensions() {
        let key = format!(r"{CLASSES}\.{extension}");
        remove_value(&format!(r"{key}\OpenWithProgids"), PROGID);
        remove_if_empty(&format!(r"{key}\OpenWithProgids"));
        remove_if_empty(&key);
    }
    notify_shell();

    let remove = || -> io::Result<()> {
        let target = directory()?;
        clean_old();
        move_away(&target.join(DLL_NAME))?;
        move_away(&target.join(EXE_NAME))?;
        // 只删空目录，不碰用户自己放进去的东西。
        _ = std::fs::remove_dir(target);
        Ok(())
    };
    remove().map_err(|e| format!("已注销，但删除文件失败：{e}"))
}

fn notify_shell() {
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
}
