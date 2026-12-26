//! 对 Win32 的薄封装。
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use windows::core::{w, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::{MultiByteToWideChar, CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS};
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::Win32::UI::Controls::Dialogs::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::*;

/// 在 COM 或窗口过程边界拦住 panic：扩展运行在资源管理器进程里，绝不能把它带崩。
pub fn guard<T>(fallback: T, f: impl FnOnce() -> T) -> T {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(fallback)
}

/// 本段代码所在的模块（exe 或 dll）。
pub fn module() -> HINSTANCE {
    let mut handle = HMODULE::default();
    let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    unsafe { _ = GetModuleHandleExW(flags, PCWSTR(module as *const () as *const u16), &mut handle) };
    handle.into()
}

/// 老校验文件用的系统代码页。
pub fn decode_ansi(data: &[u8]) -> String {
    unsafe {
        let size = MultiByteToWideChar(CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), data, None);
        let mut wide = vec![0; size.max(0) as usize];
        MultiByteToWideChar(CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), data, Some(&mut wide));
        String::from_utf16_lossy(&wide)
    }
}

/// corz 注释里的时间，例如 "2010.07.28@13.45:52"。
pub fn corz_time(time: SystemTime) -> String {
    // FILETIME 从 1601 年起，单位 100 纳秒。
    const UNIX_EPOCH_SECONDS: u64 = 11_644_473_600;
    let since_1601 = time.duration_since(std::time::UNIX_EPOCH - Duration::from_secs(UNIX_EPOCH_SECONDS)).unwrap_or_default();
    let ticks = since_1601.as_secs() * 10_000_000 + (since_1601.subsec_nanos() / 100) as u64;
    let file_time = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        _ = FileTimeToSystemTime(&file_time, &mut utc);
        // 按该日期当时的夏令时规则换算，与资源管理器显示的一致。
        if SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_err() {
            local = utc;
        }
    }
    let t = local;
    format!("{:04}.{:02}.{:02}@{:02}.{:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

pub fn send(window: HWND, message: u32, w: usize, l: isize) -> isize {
    unsafe { SendMessageW(window, message, Some(WPARAM(w)), Some(LPARAM(l))).0 }
}

pub fn text_of(window: HWND) -> String {
    unsafe {
        let mut buffer = vec![0; GetWindowTextLengthW(window) as usize + 1];
        let n = GetWindowTextW(window, &mut buffer);
        String::from_utf16_lossy(&buffer[..n as usize])
    }
}

pub fn set_text(window: HWND, text: &str) {
    unsafe { _ = SetWindowTextW(window, &HSTRING::from(text)) };
}

pub fn show(window: HWND, visible: bool) {
    unsafe { _ = ShowWindow(window, if visible { SW_SHOWNA } else { SW_HIDE }) };
}

/// 模板里没有控件，系统不会替我们选初始焦点。
pub fn focus(control: HWND) {
    unsafe { _ = SetFocus(Some(control)) };
}

pub fn key_down(key: u16) -> bool {
    unsafe { GetKeyState(key as i32) < 0 }
}

pub fn alert(owner: Option<HWND>, text: &str) {
    unsafe { MessageBoxW(owner, &HSTRING::from(text), w!("RustHashTab"), MB_OK | MB_ICONWARNING) };
}

// ---------------------------------------------------------------- 对话框

/// 内存里的空白对话框模板（DLGTEMPLATE），控件由代码创建。大小单位是 DLU。
pub fn dialog_template(style: WINDOW_STYLE, ex_style: WINDOW_EX_STYLE, title: &str, width: u16, height: u16) -> Vec<u32> {
    const FONT_SIZE: u16 = 9;
    let style = style.0 | DS_SETFONT as u32;
    let mut words: Vec<u16> = Vec::new();
    for v in [style, ex_style.0] {
        words.extend([v as u16, (v >> 16) as u16]);
    }
    words.extend([0, 0, 0, width, height, 0, 0]);
    words.extend(title.encode_utf16().chain([0]));
    words.push(FONT_SIZE);
    words.extend("Microsoft YaHei UI".encode_utf16().chain([0]));
    if words.len() % 2 != 0 {
        words.push(0);
    }
    // 模板必须按 4 字节对齐。
    words.chunks_exact(2).map(|w| w[0] as u32 | (w[1] as u32) << 16).collect()
}

/// 对话框单位换算成像素，随字体和 DPI 变化。
pub fn dlu(dialog: HWND, x: i32, y: i32) -> (i32, i32) {
    let mut rect = RECT { right: x, bottom: y, ..Default::default() };
    unsafe { _ = MapDialogRect(dialog, &mut rect) };
    (rect.right, rect.bottom)
}

pub fn create(dialog: HWND, class: PCWSTR, text: &str, style: u32, ex_style: WINDOW_EX_STYLE, id: i32) -> HWND {
    unsafe {
        let style = WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style);
        let control = CreateWindowExW(ex_style, class, &HSTRING::from(text), style, 0, 0, 0, 0, Some(dialog), Some(HMENU(id as _)), Some(module()), None)
            .unwrap_or_default();
        send(control, WM_SETFONT, send(dialog, WM_GETFONT, 0, 0) as usize, 0);
        control
    }
}

pub fn place(control: HWND, x: i32, y: i32, width: i32, height: i32) {
    unsafe { _ = SetWindowPos(control, None, x, y, width.max(0), height.max(0), SWP_NOZORDER | SWP_NOACTIVATE) };
}

// ---------------------------------------------------------------- 列表

pub fn add_column(list: HWND, index: i32, title: &str, width: i32) {
    let title = HSTRING::from(title);
    let column = LVCOLUMNW { mask: LVCF_TEXT | LVCF_WIDTH, cx: width, pszText: PWSTR(title.as_ptr() as _), ..Default::default() };
    send(list, LVM_INSERTCOLUMNW, index as usize, &column as *const _ as isize);
}

pub fn set_item_state(list: HWND, item: i32, state: u32, mask: u32) {
    let state = LVITEMW { state: LIST_VIEW_ITEM_STATE_FLAGS(state), stateMask: LIST_VIEW_ITEM_STATE_FLAGS(mask), ..Default::default() };
    send(list, LVM_SETITEMSTATE, item as usize, &state as *const _ as isize);
}

pub fn selected_items(list: HWND) -> Vec<usize> {
    let mut items = Vec::new();
    let mut at = -1;
    loop {
        at = send(list, LVM_GETNEXTITEM, at as usize, LVNI_SELECTED as isize);
        if at < 0 {
            return items;
        }
        items.push(at as usize);
    }
}

// ---------------------------------------------------------------- 剪贴板

/// 剪贴板里的文本；太长的不会是哈希，忽略。
pub fn clipboard_text(owner: HWND) -> Option<String> {
    const MAX: usize = 0x10000;
    unsafe {
        OpenClipboard(Some(owner)).ok()?;
        let text = GetClipboardData(CF_UNICODETEXT.0 as u32).ok().and_then(|data| {
            let data = HGLOBAL(data.0);
            let size = GlobalSize(data) / 2;
            let pointer = GlobalLock(data) as *const u16;
            if pointer.is_null() {
                return None;
            }
            let wide = std::slice::from_raw_parts(pointer, size.min(MAX));
            let end = wide.iter().position(|c| *c == 0);
            let text = end.map(|end| String::from_utf16_lossy(&wide[..end]));
            _ = GlobalUnlock(data);
            text
        });
        _ = CloseClipboard();
        text
    }
}

pub fn set_clipboard_text(owner: HWND, text: &str) -> bool {
    let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
    unsafe {
        if OpenClipboard(Some(owner)).is_err() {
            return false;
        }
        let put = || -> windows::core::Result<()> {
            EmptyClipboard()?;
            let data = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2)?;
            let pointer = GlobalLock(data) as *mut u16;
            if !pointer.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), pointer, wide.len());
                _ = GlobalUnlock(data);
            }
            // 成功后内存归剪贴板所有。
            SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(data.0))).map(|_| ()).inspect_err(|_| _ = GlobalFree(Some(data)))
        };
        let done = put().is_ok();
        _ = CloseClipboard();
        done
    }
}

// ---------------------------------------------------------------- 文件对话框

const PATH_CHARS: usize = 0x8000;

pub fn ask_save_path(owner: HWND, directory: Option<&Path>, name: &str, extension: &str) -> Option<PathBuf> {
    let mut buffer = vec![0u16; PATH_CHARS];
    // 名称里可能有 "目录\" 之类的字符，文件对话框会直接报错。
    let name = name.replace(['\\', '/', ':', '*', '?', '"', '<', '>', '|'], "_");
    buffer.iter_mut().zip(name.encode_utf16().take(PATH_CHARS - 1)).for_each(|(b, c)| *b = c);
    let directory = HSTRING::from(directory.unwrap_or(Path::new("")));
    let filter: Vec<u16> = format!("校验文件 (*.{extension})\0*.{extension}\0所有文件 (*.*)\0*.*\0\0").encode_utf16().collect();
    let extension = HSTRING::from(extension);
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(buffer.as_mut_ptr()),
        nMaxFile: PATH_CHARS as u32,
        lpstrInitialDir: PCWSTR(directory.as_ptr()),
        lpstrDefExt: PCWSTR(extension.as_ptr()),
        Flags: OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_HIDEREADONLY | OFN_NOCHANGEDIR | OFN_EXPLORER,
        ..Default::default()
    };
    unsafe { GetSaveFileNameW(&mut dialog) }.as_bool().then(|| from_wide(&buffer))
}

pub fn ask_open_paths() -> Vec<PathBuf> {
    let mut buffer = vec![0u16; PATH_CHARS * 2];
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        lpstrFilter: w!("所有文件 (*.*)\0*.*\0"),
        lpstrFile: PWSTR(buffer.as_mut_ptr()),
        nMaxFile: buffer.len() as u32,
        Flags: OFN_FILEMUSTEXIST | OFN_HIDEREADONLY | OFN_ALLOWMULTISELECT | OFN_EXPLORER,
        ..Default::default()
    };
    if !unsafe { GetOpenFileNameW(&mut dialog) }.as_bool() {
        return Vec::new();
    }
    // 多选时是 "目录\0文件1\0文件2\0\0"，单选时只有一个完整路径。
    let mut parts = buffer.split(|c| *c == 0).take_while(|p| !p.is_empty()).map(from_wide);
    let Some(first) = parts.next() else { return Vec::new() };
    let names: Vec<PathBuf> = parts.collect();
    if names.is_empty() { vec![first] } else { names.iter().map(|n| first.join(n)).collect() }
}

/// 到第一个 NUL 为止。
pub fn from_wide(wide: &[u16]) -> PathBuf {
    use std::os::windows::ffi::OsStringExt;
    let end = wide.iter().position(|c| *c == 0).unwrap_or(wide.len());
    std::ffi::OsString::from_wide(&wide[..end]).into()
}
