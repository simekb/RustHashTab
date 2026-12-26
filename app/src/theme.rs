//! 深色模式。只用于独立窗口：资源管理器的“属性”窗口本身是浅色的，而且让菜单和滚动条
//! 变深需要未公开的 uxtheme 接口，不该放进 explorer.exe 里冒险。
use crate::settings::{Settings, FOLLOW_DARK};
use crate::win::{dlu, send, text_of};
use std::sync::OnceLock;
use windows::core::{w, BOOL, PCSTR, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_registry::{CURRENT_USER, LOCAL_MACHINE};

/// Windows 10 1903：从这一版起控件自带深色主题，接口也稳定下来。
const FIRST_BUILD: u32 = 18362;

pub const BACKGROUND: COLORREF = COLORREF(0x202020);
/// 列表和输入框。
pub const FIELD: COLORREF = COLORREF(0x2B2B2B);
pub const TEXT: COLORREF = COLORREF(0xF0F0F0);
const HEADER_LINE: COLORREF = COLORREF(0x505050);

/// 是否该用深色：用户没有关掉、系统应用主题是深色、没有开高对比度。
pub fn wanted(settings: &Settings) -> bool {
    let build = || LOCAL_MACHINE.open(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion").ok()?.get_string("CurrentBuildNumber").ok()?.parse::<u32>().ok();
    let light = || CURRENT_USER.open(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize").ok()?.get_u32("AppsUseLightTheme").ok();
    settings.flags[FOLLOW_DARK] && light() == Some(0) && build().is_some_and(|b| b >= FIRST_BUILD) && !high_contrast()
}

fn high_contrast() -> bool {
    let mut info = HIGHCONTRASTW { cbSize: size_of::<HIGHCONTRASTW>() as u32, ..Default::default() };
    let known = unsafe { SystemParametersInfoW(SPI_GETHIGHCONTRAST, info.cbSize, Some(&mut info as *mut _ as _), Default::default()) };
    known.is_ok() && info.dwFlags.contains(HCF_HIGHCONTRASTON)
}

/// 让本进程的菜单、滚动条和文件对话框可以变深。接口只有序号没有名字；
/// 找不到时跳过，窗口其余部分照样是深色。
pub fn allow_for_process() {
    const SET_PREFERRED_APP_MODE: usize = 135;
    const FLUSH_MENU_THEMES: usize = 136;
    const ALLOW_DARK: i32 = 1;
    unsafe {
        let Ok(library) = LoadLibraryExW(w!("uxtheme.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) else { return };
        let set = GetProcAddress(library, PCSTR(SET_PREFERRED_APP_MODE as _));
        let flush = GetProcAddress(library, PCSTR(FLUSH_MENU_THEMES as _));
        if let (Some(set), Some(flush)) = (set, flush) {
            let set: extern "system" fn(i32) -> i32 = std::mem::transmute(set);
            let flush: extern "system" fn() = std::mem::transmute(flush);
            set(ALLOW_DARK);
            flush();
        }
    }
}

/// 标题栏。
pub fn darken_frame(window: HWND) {
    let on = BOOL(1);
    unsafe { _ = DwmSetWindowAttribute(window, DWMWA_USE_IMMERSIVE_DARK_MODE, &on as *const _ as _, size_of::<BOOL>() as u32) };
}

fn set_theme(control: HWND, name: PCWSTR) {
    unsafe { _ = SetWindowTheme(control, name, None) };
}

/// 按钮、复选框。
pub fn darken_button(control: HWND) {
    set_theme(control, w!("DarkMode_Explorer"));
}

/// 输入框、组合框。
pub fn darken_field(control: HWND) {
    set_theme(control, w!("DarkMode_CFD"));
}

/// 系统没有深色的进度条，改用可以指定颜色的经典样式。
pub fn darken_progress(control: HWND) {
    unsafe { _ = SetWindowTheme(control, w!(""), w!("")) };
    send(control, PBM_SETBKCOLOR, 0, FIELD.0 as isize);
    send(control, PBM_SETBARCOLOR, 0, 0x60B030);
}

pub fn darken_list(list: HWND) {
    set_theme(list, w!("DarkMode_Explorer"));
    send(list, LVM_SETBKCOLOR, 0, FIELD.0 as isize);
    send(list, LVM_SETTEXTBKCOLOR, 0, FIELD.0 as isize);
    send(list, LVM_SETTEXTCOLOR, 0, TEXT.0 as isize);
    // 列标题把绘制通知发给列表而不是对话框，只能在列表的窗口过程里接。
    // 不用 SetWindowSubclass：老版 comctl32 不按名字导出它，会让扩展 DLL 加载失败。
    unsafe {
        let original = SetWindowLongPtrW(list, GWLP_WNDPROC, list_proc as *const () as isize);
        LIST_PROC.get_or_init(|| original);
    }
}

/// 所有列表同属一个窗口类，原窗口过程只有一个。
static LIST_PROC: OnceLock<isize> = OnceLock::new();

unsafe extern "system" fn list_proc(list: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if message == WM_NOTIFY {
        let header = &*(l.0 as *const NMHDR);
        if header.code == NM_CUSTOMDRAW && header.hwndFrom.0 as isize == send(list, LVM_GETHEADER, 0, 0) {
            return LRESULT(crate::win::guard(CDRF_DODEFAULT, || draw_header(&*(l.0 as *const NMCUSTOMDRAW))) as isize);
        }
    }
    let original: WNDPROC = std::mem::transmute(LIST_PROC.get().copied().unwrap_or_default());
    CallWindowProcW(original, list, message, w, l)
}

fn draw_header(draw: &NMCUSTOMDRAW) -> u32 {
    let header = draw.hdr.hwndFrom;
    match draw.dwDrawStage {
        CDDS_PREPAINT => CDRF_NOTIFYITEMDRAW | CDRF_NOTIFYPOSTPAINT,
        CDDS_ITEMPREPAINT => {
            let mut text = [0u16; 64];
            let mut item = HDITEMW { mask: HDI_TEXT, pszText: PWSTR(text.as_mut_ptr()), cchTextMax: text.len() as i32, ..Default::default() };
            send(header, HDM_GETITEMW, draw.dwItemSpec, &mut item as *mut _ as isize);
            let end = text.iter().position(|c| *c == 0).unwrap_or(text.len());
            let mut rect = draw.rc;
            fill(draw.hdc, &rect, FIELD);
            fill(draw.hdc, &RECT { left: rect.right - 1, ..rect }, HEADER_LINE);
            rect.left += 6;
            rect.right -= 3;
            unsafe {
                SetTextColor(draw.hdc, TEXT);
                SetBkMode(draw.hdc, TRANSPARENT);
                DrawTextW(draw.hdc, &mut text[..end], &mut rect, DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
            }
            CDRF_SKIPDEFAULT
        }
        CDDS_POSTPAINT => {
            // 最后一列右边的空白。
            let mut client = RECT::default();
            unsafe { _ = GetClientRect(header, &mut client) };
            for i in 0..send(header, HDM_GETITEMCOUNT, 0, 0) {
                let mut rect = RECT::default();
                send(header, HDM_GETITEMRECT, i as usize, &mut rect as *mut _ as isize);
                client.left = client.left.max(rect.right);
            }
            if client.left < client.right {
                fill(draw.hdc, &client, FIELD);
            }
            CDRF_DODEFAULT
        }
        _ => CDRF_DODEFAULT,
    }
}

fn fill(device: HDC, rect: &RECT, color: COLORREF) {
    unsafe {
        let brush = CreateSolidBrush(color);
        FillRect(device, rect, brush);
        _ = DeleteObject(brush.into());
    }
}

/// 处理 WM_CTLCOLOR*；其他消息返回 None。
pub fn control_color(message: u32, w: WPARAM) -> Option<isize> {
    static BRUSHES: OnceLock<[isize; 2]> = OnceLock::new();
    let (index, color) = match message {
        WM_CTLCOLORDLG | WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => (0, BACKGROUND),
        WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => (1, FIELD),
        _ => return None,
    };
    let device = HDC(w.0 as _);
    unsafe {
        SetTextColor(device, TEXT);
        SetBkColor(device, color);
        // 进程内共用，不释放。
        Some(BRUSHES.get_or_init(|| [BACKGROUND, FIELD].map(|c| CreateSolidBrush(c).0 as isize))[index])
    }
}

/// 复选框的深色主题只有方框，文字仍是黑的，所以整个自己画。
pub fn draw_checkbox(dialog: HWND, draw: &NMCUSTOMDRAW) -> u32 {
    if draw.dwDrawStage != CDDS_PREPAINT {
        return CDRF_DODEFAULT;
    }
    let button = draw.hdr.hwndFrom;
    let checked = send(button, BM_GETCHECK, 0, 0) == 1;
    // CBS_UNCHECKEDNORMAL = 1，CBS_CHECKEDNORMAL = 5，其后依次是悬停、按下。
    let state = if checked { 5 } else { 1 } + if draw.uItemState.contains(CDIS_SELECTED) { 2 } else { draw.uItemState.contains(CDIS_HOT) as i32 };
    let mut rect = draw.rc;
    fill(draw.hdc, &rect, BACKGROUND);
    unsafe {
        let size = GetSystemMetrics(SM_CXMENUCHECK);
        let top = rect.top + (rect.bottom - rect.top - size) / 2;
        let mark = RECT { left: rect.left, top, right: rect.left + size, bottom: top + size };
        let theme = OpenThemeData(Some(button), w!("Button"));
        if theme.is_invalid() {
            let mut mark = mark;
            _ = DrawFrameControl(draw.hdc, &mut mark, DFC_BUTTON, DFCS_STATE(DFCS_BUTTONCHECK.0 | if checked { DFCS_CHECKED.0 } else { 0 }));
        } else {
            _ = DrawThemeBackground(theme, draw.hdc, BP_CHECKBOX.0, state, &mark, None);
            _ = CloseThemeData(theme);
        }
        rect.left = mark.right + dlu(dialog, 2, 0).0;
        let mut text: Vec<u16> = text_of(button).encode_utf16().collect();
        SetTextColor(draw.hdc, TEXT);
        SetBkMode(draw.hdc, TRANSPARENT);
        let old = SelectObject(draw.hdc, HGDIOBJ(send(button, WM_GETFONT, 0, 0) as _));
        DrawTextW(draw.hdc, &mut text, &mut rect, DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
        if draw.uItemState.contains(CDIS_FOCUS) {
            _ = DrawFocusRect(draw.hdc, &rect);
        }
        SelectObject(draw.hdc, old);
    }
    CDRF_SKIPDEFAULT
}

/// 状态文字的红、绿、橙在深色背景上要提亮才看得清。
pub fn brighten(color: COLORREF) -> COLORREF {
    let lift = |shift: u32| {
        let c = color.0 >> shift & 0xFF;
        (c + (255 - c) * 2 / 5) << shift
    };
    COLORREF(lift(0) | lift(8) | lift(16))
}
