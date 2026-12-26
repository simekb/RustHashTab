//! 独立窗口与安装程序。
//!
//! rusthashtab.exe 路径...      打开窗口计算
//! rusthashtab.exe --stdin      从标准输入读路径（UTF-16，NUL 分隔），右键菜单用
//! rusthashtab.exe --install    安装；--uninstall 卸载；加 --quiet 不弹窗
//! rusthashtab.exe              询问要做什么
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {
    eprintln!("RustHashTab 只支持 Windows 10 x64 及以上");
}

#[cfg(windows)]
fn main() {
    app::main();
}

#[cfg(windows)]
mod app {
    use rusthashtab::win::*;
    use rusthashtab::{install, pane, settings, APP_NAME};
    use std::cell::RefCell;
    use std::path::PathBuf;
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::Foundation::*;
    use windows::Win32::System::LibraryLoader::{SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_SYSTEM32};
    use windows::Win32::UI::Controls::*;
    use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
    use windows::Win32::UI::WindowsAndMessaging::*;

    pub fn main() {
        // exe 常从“下载”文件夹直接运行，不能去那里找系统 DLL（DLL 劫持）。
        unsafe { _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) };
        let classes = INITCOMMONCONTROLSEX { dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_LISTVIEW_CLASSES | ICC_PROGRESS_CLASS | ICC_STANDARD_CLASSES };
        unsafe { _ = InitCommonControlsEx(&classes) };

        let arguments: Vec<_> = std::env::args_os().skip(1).collect();
        let has = |name: &str| arguments.iter().any(|a| a == name);
        let quiet = has("--quiet");
        if has("--install") {
            finish(install::install(), INSTALLED, quiet);
        } else if has("--uninstall") {
            if quiet || confirm("确定要卸载 RustHashTab 吗？设置也会一并删除。") {
                finish(install::uninstall(), "已卸载。", quiet);
            }
        } else if has("--stdin") {
            show_window(paths_from_stdin());
        } else if arguments.is_empty() {
            welcome();
        } else {
            show_window(arguments.into_iter().map(PathBuf::from).collect());
        }
    }

    const INSTALLED: &str = "安装完成。\n\n• 右键文件 → 属性 → “哈希”标签\n• 右键文件 → 计算哈希（Win11 在“显示更多选项”里）\n\n如果没有马上出现，请重新打开资源管理器窗口。";

    fn finish(result: Result<(), String>, message: &str, quiet: bool) {
        match (&result, quiet) {
            (_, true) => {}
            (Ok(()), _) => unsafe {
                MessageBoxW(None, &HSTRING::from(message), w!("RustHashTab"), MB_OK | MB_ICONINFORMATION);
            },
            (Err(e), _) => alert(None, e),
        }
        std::process::exit(result.is_err() as i32);
    }

    fn confirm(text: &str) -> bool {
        unsafe { MessageBoxW(None, &HSTRING::from(text), w!("RustHashTab"), MB_YESNO | MB_ICONQUESTION) == IDYES }
    }

    fn paths_from_stdin() -> Vec<PathBuf> {
        use std::io::Read;
        let mut bytes = Vec::new();
        _ = std::io::stdin().read_to_end(&mut bytes);
        let wide: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        wide.split(|c| *c == 0).filter(|p| !p.is_empty()).map(from_wide).collect()
    }

    /// 没有参数（直接双击 exe）时的选择界面。
    fn welcome() {
        const OPEN: i32 = 100;
        const INSTALL: i32 = 101;
        const UNINSTALL: i32 = 102;
        let button = |id, text: PCWSTR| TASKDIALOG_BUTTON { nButtonID: id, pszButtonText: text };
        let open = button(OPEN, w!("选择文件…\n计算哈希，或打开校验文件进行核对"));
        let buttons = if install::installed().is_some() {
            vec![open, button(INSTALL, w!("重新安装 / 更新\n用这个文件夹里的版本覆盖已安装的版本")), button(UNINSTALL, w!("卸载"))]
        } else {
            vec![button(INSTALL, w!("安装到资源管理器\n只为当前用户安装，不需要管理员权限")), open]
        };
        let config = TASKDIALOGCONFIG {
            cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
            hInstance: module(),
            dwFlags: TDF_USE_COMMAND_LINKS | TDF_ALLOW_DIALOG_CANCELLATION,
            pszWindowTitle: w!("RustHashTab"),
            Anonymous1: TASKDIALOGCONFIG_0 { pszMainIcon: PCWSTR(1 as _) },
            pszMainInstruction: w!("RustHashTab"),
            pszContent: w!("在文件属性里计算和核对哈希"),
            cButtons: buttons.len() as u32,
            pButtons: buttons.as_ptr(),
            ..Default::default()
        };
        let mut chosen = 0;
        unsafe { _ = TaskDialogIndirect(&config, Some(&mut chosen), None, None) };
        match chosen {
            OPEN => {
                let paths = ask_open_paths();
                if !paths.is_empty() {
                    show_window(paths);
                }
            }
            INSTALL => finish(install::install(), INSTALLED, false),
            UNINSTALL => finish(install::uninstall(), "已卸载。", false),
            _ => {}
        }
    }

    fn show_window(paths: Vec<PathBuf>) {
        // 相对路径（命令行里手写的）要先补全。
        let paths: Vec<PathBuf> = paths.into_iter().map(|p| std::path::absolute(&p).unwrap_or(p)).collect();
        let title = match &paths[..] {
            [path] => format!("{} - {APP_NAME}", path.file_name().unwrap_or(path.as_os_str()).to_string_lossy()),
            _ => format!("{} 个项目 - {APP_NAME}", paths.len()),
        };
        let style = WS_POPUP | WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN | WINDOW_STYLE(DS_CENTER as u32);
        let template = dialog_template(style, WS_EX_APPWINDOW, &title, 420, 210);
        let paths = RefCell::new(paths);
        unsafe { DialogBoxIndirectParamW(Some(module()), template.as_ptr() as _, None, Some(window_proc), LPARAM(&paths as *const _ as isize)) };
    }

    unsafe extern "system" fn window_proc(dialog: HWND, message: u32, w: WPARAM, l: LPARAM) -> isize {
        guard(0, || match message {
            WM_INITDIALOG => {
                for (kind, metric) in [(ICON_BIG, SM_CXICON), (ICON_SMALL, SM_CXSMICON)] {
                    let size = GetSystemMetrics(metric);
                    if let Ok(icon) = LoadImageW(Some(module()), PCWSTR(1 as _), IMAGE_ICON, size, size, LR_SHARED) {
                        send(dialog, WM_SETICON, kind as usize, icon.0 as isize);
                    }
                }
                if let Some((width, height)) = settings::load_state("WindowSize").and_then(|s| {
                    let (w, h) = s.split_once(',')?;
                    Some((w.parse::<i32>().ok()?, h.parse::<i32>().ok()?))
                }) {
                    // 换了小屏幕时不要超出去。
                    let (screen_x, screen_y) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
                    let (width, height) = (width.min(screen_x), height.min(screen_y));
                    _ = SetWindowPos(dialog, None, (screen_x - width) / 2, (screen_y - height) / 2, width, height, SWP_NOZORDER);
                }
                DragAcceptFiles(dialog, true);
                let paths = &*(l.0 as *const RefCell<Vec<PathBuf>>);
                pane::attach(dialog, paths.take(), false);
                0
            }
            WM_GETMINMAXINFO => {
                let (width, height) = dlu(dialog, 230, 130);
                (*(l.0 as *mut MINMAXINFO)).ptMinTrackSize = POINT { x: width, y: height };
                1
            }
            WM_DROPFILES => {
                // 换一个进程打开，当前结果保留。
                let drop = HDROP(w.0 as _);
                let count = DragQueryFileW(drop, u32::MAX, None);
                let paths: Vec<PathBuf> = (0..count)
                    .map(|i| {
                        let mut buffer = vec![0; DragQueryFileW(drop, i, None) as usize + 1];
                        DragQueryFileW(drop, i, Some(&mut buffer));
                        from_wide(&buffer)
                    })
                    .collect();
                DragFinish(drop);
                if let Ok(exe) = std::env::current_exe() {
                    _ = rusthashtab::launch(&exe, paths);
                }
                1
            }
            WM_COMMAND if (w.0 & 0xFFFF) as i32 == IDCANCEL.0 => {
                let mut rect = RECT::default();
                if !IsZoomed(dialog).as_bool() && !IsIconic(dialog).as_bool() && GetWindowRect(dialog, &mut rect).is_ok() {
                    settings::save_state("WindowSize", &format!("{},{}", rect.right - rect.left, rect.bottom - rect.top));
                }
                _ = EndDialog(dialog, 0);
                1
            }
            _ => pane::dispatch(dialog, message, w, l),
        })
    }
}
