//! RustHashTab 的 Windows 部分，exe 和资源管理器扩展共用。
#![cfg(windows)]
pub mod install;
pub mod pane;
pub mod settings;
mod settings_dialog;
mod theme;
pub mod win;

pub const APP_NAME: &str = "RustHashTab";
pub const EXE_NAME: &str = "rusthashtab.exe";
pub const DLL_NAME: &str = "rusthashtab_shell.dll";
/// 资源管理器扩展的 COM 类标识，本项目自有，与 OpenHashTab 不同，可以共存。
pub const CLSID: u128 = 0x7d3f5c1e_92b4_4a6d_8e27_c05b91fa36d8;

/// 启动独立窗口。路径走标准输入，不受命令行 32K 长度限制。
pub fn launch(exe: &std::path::Path, paths: Vec<std::path::PathBuf>) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::windows::ffi::OsStrExt;
    let mut child = std::process::Command::new(exe).arg("--stdin").stdin(std::process::Stdio::piped()).spawn()?;
    let mut stdin = child.stdin.take().expect("piped");
    // 管道写满时会等对方读，不能占着资源管理器的界面线程。
    std::thread::spawn(move || {
        let bytes: Vec<u8> = paths.iter().flat_map(|p| p.as_os_str().encode_wide().chain([0])).flat_map(u16::to_le_bytes).collect();
        _ = stdin.write_all(&bytes);
    });
    Ok(())
}
