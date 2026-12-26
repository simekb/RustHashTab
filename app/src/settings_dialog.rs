//! 设置对话框：左边勾选算法，右边是选项。
use crate::settings::{Settings, FIRST_EXPORT, FLAGS};
use crate::theme;
use crate::win::*;
use hashcore::algos::ALL;
use std::cell::RefCell;
use windows::core::{w, HSTRING, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const WIDTH: i32 = 316;
const HEIGHT: i32 = 222;
const ID_LIST: i32 = 100;
const ID_FLAGS: i32 = 200;
const CHECKED: u32 = 2 << 12;
const UNCHECKED: u32 = 1 << 12;

struct State {
    settings: RefCell<Settings>,
    dark: bool,
}

/// 用户点了确定则返回 true，并已写回 `settings`。
pub fn edit(owner: HWND, settings: &mut Settings, dark: bool) -> bool {
    let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | WINDOW_STYLE((DS_MODALFRAME | DS_CENTER) as u32);
    let template = dialog_template(style, Default::default(), "RustHashTab 设置", WIDTH as u16, HEIGHT as u16);
    let state = State { settings: RefCell::new(settings.clone()), dark };
    let result = unsafe { DialogBoxIndirectParamW(Some(module()), template.as_ptr() as _, Some(owner), Some(proc), LPARAM(&state as *const _ as isize)) };
    let accepted = result == IDOK.0 as isize;
    if accepted {
        *settings = state.settings.into_inner();
    }
    accepted
}

unsafe extern "system" fn proc(dialog: HWND, message: u32, w: WPARAM, l: LPARAM) -> isize {
    guard(0, || match message {
        WM_INITDIALOG => {
            SetWindowLongPtrW(dialog, GWLP_USERDATA, l.0);
            let state = &*(l.0 as *const State);
            initialize(dialog, &state.settings.borrow());
            if state.dark {
                darken(dialog);
            }
            // 已自行设置焦点。
            0
        }
        WM_COMMAND => {
            let id = (w.0 & 0xFFFF) as i32;
            if id == IDOK.0 {
                let state = &*(GetWindowLongPtrW(dialog, GWLP_USERDATA) as *const State);
                collect(dialog, &mut state.settings.borrow_mut());
            }
            if id == IDOK.0 || id == IDCANCEL.0 {
                _ = EndDialog(dialog, id as isize);
            }
            1
        }
        _ => {
            // 初始化之前也会来消息，那时还没有状态。
            let state = GetWindowLongPtrW(dialog, GWLP_USERDATA) as *const State;
            if state.is_null() || !(*state).dark {
                return 0;
            }
            if message == WM_NOTIFY {
                let header = &*(l.0 as *const NMHDR);
                let is_flag = (ID_FLAGS as usize..ID_FLAGS as usize + FLAGS.len()).contains(&header.idFrom);
                if is_flag && header.code == NM_CUSTOMDRAW {
                    let result = theme::draw_checkbox(dialog, &*(l.0 as *const NMCUSTOMDRAW));
                    SetWindowLongPtrW(dialog, WINDOW_LONG_PTR_INDEX(DWLP_MSGRESULT as i32), result as isize);
                    return 1;
                }
            }
            theme::control_color(message, w).unwrap_or(0)
        }
    })
}

fn darken(dialog: HWND) {
    let item = |id: i32| unsafe { GetDlgItem(Some(dialog), id) }.unwrap_or_default();
    theme::darken_frame(dialog);
    theme::darken_list(item(ID_LIST));
    let flags = (0..FLAGS.len() as i32).map(|i| ID_FLAGS + i);
    flags.chain([IDOK.0, IDCANCEL.0]).for_each(|id| theme::darken_button(item(id)));
}

fn initialize(dialog: HWND, settings: &Settings) {
    let at = |control: HWND, x: i32, y: i32, width: i32, height: i32| {
        let ((x, y), (width, height)) = (dlu(dialog, x, y), dlu(dialog, width, height));
        place(control, x, y, width, height);
    };
    let label = |text: &str, x: i32, y: i32| at(create(dialog, w!("STATIC"), text, 0, Default::default(), -1), x, y, 150, 10);

    label("要计算的算法：", 7, 6);
    let style = LVS_REPORT | LVS_NOCOLUMNHEADER | LVS_SINGLESEL | WS_TABSTOP.0;
    let list = create(dialog, WC_LISTVIEWW, "", style, WS_EX_CLIENTEDGE, ID_LIST);
    at(list, 7, 18, 120, HEIGHT - 25);
    let extended = (LVS_EX_CHECKBOXES | LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER) as usize;
    send(list, LVM_SETEXTENDEDLISTVIEWSTYLE, extended, extended as isize);
    add_column(list, 0, "", dlu(dialog, 100, 0).0);
    for (id, algorithm) in ALL.iter().enumerate() {
        let name = HSTRING::from(algorithm.name);
        let item = LVITEMW { mask: LVIF_TEXT, iItem: id as i32, pszText: PWSTR(name.as_ptr() as _), ..Default::default() };
        send(list, LVM_INSERTITEMW, 0, &item as *const _ as isize);
        set_item_state(list, id as i32, if settings.algorithms[id] { CHECKED } else { UNCHECKED }, LVIS_STATEIMAGEMASK.0);
    }

    set_item_state(list, 0, LVIS_FOCUSED.0, LVIS_FOCUSED.0);
    focus(list);

    let mut y = 6;
    for (i, flag) in FLAGS.iter().enumerate() {
        if i == 0 || i == FIRST_EXPORT {
            y += if i == 0 { 0 } else { 8 };
            label(if i == 0 { "计算与核对：" } else { "导出的校验文件：" }, 135, y);
            y += 12;
        }
        let style = BS_AUTOCHECKBOX as u32 | WS_TABSTOP.0;
        let check = create(dialog, w!("BUTTON"), flag.label, style, Default::default(), ID_FLAGS + i as i32);
        at(check, 139, y, WIDTH - 144, 11);
        send(check, BM_SETCHECK, settings.flags[i] as usize, 0);
        y += 13;
    }

    let ok = create(dialog, w!("BUTTON"), "确定", BS_DEFPUSHBUTTON as u32 | WS_TABSTOP.0, Default::default(), IDOK.0);
    at(ok, WIDTH - 111, HEIGHT - 21, 50, 14);
    let cancel = create(dialog, w!("BUTTON"), "取消", WS_TABSTOP.0, Default::default(), IDCANCEL.0);
    at(cancel, WIDTH - 57, HEIGHT - 21, 50, 14);
}

fn collect(dialog: HWND, settings: &mut Settings) {
    let item = |id: i32| unsafe { GetDlgItem(Some(dialog), id) }.unwrap_or_default();
    let list = item(ID_LIST);
    for (id, on) in settings.algorithms.iter_mut().enumerate() {
        *on = send(list, LVM_GETITEMSTATE, id, LVIS_STATEIMAGEMASK.0 as isize) as u32 & LVIS_STATEIMAGEMASK.0 == CHECKED;
    }
    for (i, on) in settings.flags.iter_mut().enumerate() {
        *on = send(item(ID_FLAGS + i as i32), BM_GETCHECK, 0, 0) == 1;
    }
}
