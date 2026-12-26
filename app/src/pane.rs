//! 主界面。属性页和独立窗口都是一个空白对话框，由 [`attach`] 往里放控件，
//! 之后把消息交给 [`dispatch`]。
use crate::settings::{self, Settings, CLIPBOARD, UPPERCASE};
use crate::settings_dialog;
use crate::theme;
use crate::win::*;
use hashcore::algos::{by_name, Id, ALL};
use hashcore::export::{export, export_line, Format, Style};
use hashcore::job::{self, FileResult, Progress, Report, Verdict};
use hashcore::{hex, sumfile};
use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, VK_CONTROL, VK_SHIFT};
use windows::Win32::UI::Shell::{ShellExecuteW, StrCmpLogicalW};
use windows::Win32::UI::WindowsAndMessaging::*;

const ID_LIST: i32 = 100;
const ID_CHECK: i32 = 101;
const ID_STOP: i32 = 102;
const ID_FORMAT: i32 = 103;
const ID_COPY: i32 = 104;
const ID_SAVE: i32 = 105;
const ID_SETTINGS: i32 = 106;

const COLUMN_NAME: usize = 0;
const COLUMN_ALGORITHM: usize = 1;
const COLUMN_HASH: usize = 2;

// STATIC 控件样式，windows crate 把它们放在一个很大的模块里，不值得引入。
const SS_NOPREFIX: u32 = 0x80;
const SS_CENTERIMAGE: u32 = 0x200;
const SS_ENDELLIPSIS: u32 = 0x4000;

/// 属性页最多处理的文件数；更多时请用户改用独立窗口，不拿资源管理器的内存冒险。
const MAX_FILES_IN_SHEET: usize = 100_000;

const TIMER: usize = 1;
const TIMER_MS: u32 = 50;
const PROGRESS_MAX: u64 = 1000;

const fn rgb(r: u32, g: u32, b: u32) -> COLORREF {
    COLORREF(r | g << 8 | b << 16)
}
const WHITE: COLORREF = rgb(255, 255, 255);
const GREEN: COLORREF = rgb(45, 140, 23);
/// 匹配，但算法已不安全：只能说明没有意外损坏，不能防篡改。
const ORANGE: COLORREF = rgb(190, 100, 20);
const RED: COLORREF = rgb(215, 45, 23);

/// 列表的一行。出错的文件只有一行，没有算法。
#[derive(Clone, Copy)]
struct Row {
    file: usize,
    algorithm: Option<Id>,
}

struct Job {
    progress: Arc<Progress>,
    report: Receiver<Report>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.progress.cancelled.store(true, Relaxed);
    }
}

struct Pane {
    dialog: HWND,
    in_sheet: bool,
    dark: bool,
    list: HWND,
    check_label: HWND,
    check: HWND,
    status: HWND,
    progress: HWND,
    stop: HWND,
    format: HWND,
    copy: HWND,
    save: HWND,
    settings_button: HWND,
    mono: HFONT,

    settings: RefCell<Settings>,
    paths: RefCell<Vec<PathBuf>>,
    job: RefCell<Option<Job>>,
    report: RefCell<Option<Rc<Report>>>,
    rows: RefCell<Rc<Vec<Row>>>,
    formats: RefCell<Vec<Format>>,
    /// 点过的列标题与是否倒序。
    sort: Cell<Option<(usize, bool)>>,
    /// 核对框里的摘要。
    wanted: RefCell<Vec<Vec<u8>>>,
    status_color: Cell<Option<COLORREF>>,
}

/// 在 WM_INITDIALOG 时调用。
pub fn attach(dialog: HWND, paths: Vec<PathBuf>, in_sheet: bool) {
    let settings = Settings::load();
    let dark = !in_sheet && theme::wanted(&settings);
    if dark {
        theme::allow_for_process();
        theme::darken_frame(dialog);
    }
    let button = |text: &str, id: i32| create(dialog, w!("BUTTON"), text, WS_TABSTOP.0, Default::default(), id);
    let label = |text: &str, style: u32| create(dialog, w!("STATIC"), text, style, Default::default(), -1);
    let list_style = LVS_REPORT | LVS_OWNERDATA | LVS_SHOWSELALWAYS | WS_TABSTOP.0;
    let list = create(dialog, WC_LISTVIEWW, "", list_style, WS_EX_CLIENTEDGE, ID_LIST);
    let extended = (LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER | LVS_EX_LABELTIP) as usize;
    send(list, LVM_SETEXTENDEDLISTVIEWSTYLE, extended, extended as isize);

    let pane = Rc::new(Pane {
        dialog,
        in_sheet,
        dark,
        list,
        check_label: label("核对：", SS_CENTERIMAGE),
        check: create(dialog, w!("EDIT"), "", ES_AUTOHSCROLL as u32 | WS_TABSTOP.0, WS_EX_CLIENTEDGE, ID_CHECK),
        status: label("", SS_CENTERIMAGE | SS_ENDELLIPSIS | SS_NOPREFIX),
        progress: create(dialog, PROGRESS_CLASSW, "", 0, Default::default(), -1),
        stop: button("停止", ID_STOP),
        format: create(dialog, w!("COMBOBOX"), "", CBS_DROPDOWNLIST as u32 | WS_VSCROLL.0 | WS_TABSTOP.0, Default::default(), ID_FORMAT),
        copy: button("复制", ID_COPY),
        save: button("保存…", ID_SAVE),
        settings_button: button("设置…", ID_SETTINGS),
        mono: monospace_font(dialog),
        settings: RefCell::new(settings),
        paths: RefCell::new(paths),
        job: RefCell::default(),
        report: RefCell::default(),
        rows: RefCell::default(),
        formats: RefCell::default(),
        sort: Cell::default(),
        wanted: RefCell::default(),
        status_color: Cell::default(),
    });
    send(pane.check, EM_SETCUEBANNER, 1, w!("粘贴要核对的哈希").as_ptr() as isize);
    send(pane.progress, PBM_SETRANGE32, 0, PROGRESS_MAX as isize);
    add_column(list, COLUMN_NAME as i32, "文件名", 0);
    add_column(list, COLUMN_ALGORITHM as i32, "算法", dlu(dialog, 52, 0).0);
    add_column(list, COLUMN_HASH as i32, "哈希", 0);

    if dark {
        theme::darken_list(list);
        theme::darken_progress(pane.progress);
        [pane.check, pane.format].into_iter().for_each(theme::darken_field);
        [pane.stop, pane.copy, pane.save, pane.settings_button].into_iter().for_each(theme::darken_button);
    }

    unsafe { SetWindowLongPtrW(dialog, GWLP_USERDATA, Rc::into_raw(pane.clone()) as isize) };
    pane.layout();
    if !in_sheet {
        focus(list);
    }
    if pane.settings.borrow().flags[CLIPBOARD] {
        let text = clipboard_text(dialog).unwrap_or_default();
        if let [digest, ..] = &wanted_digests(&text)[..] {
            set_text(pane.check, &hex(digest, true));
        }
    }
    pane.start();
}

/// 处理一条对话框消息，返回对话框过程的返回值。
pub fn dispatch(dialog: HWND, message: u32, w: WPARAM, l: LPARAM) -> isize {
    let pointer = unsafe { GetWindowLongPtrW(dialog, GWLP_USERDATA) } as *const Pane;
    if pointer.is_null() {
        return 0;
    }
    if message == WM_NCDESTROY {
        unsafe {
            SetWindowLongPtrW(dialog, GWLP_USERDATA, 0);
            drop(Rc::from_raw(pointer));
        }
        return 0;
    }
    // 处理期间多持有一个引用：弹菜单、弹对话框时窗口可能被关掉。
    let pane = unsafe {
        Rc::increment_strong_count(pointer);
        Rc::from_raw(pointer)
    };
    pane.handle(message, w, l)
}

fn monospace_font(dialog: HWND) -> HFONT {
    unsafe {
        let mut font = LOGFONTW::default();
        let base = HGDIOBJ(send(dialog, WM_GETFONT, 0, 0) as _);
        GetObjectW(base, size_of::<LOGFONTW>() as i32, Some(&mut font as *mut _ as _));
        font.lfFaceName = [0; 32];
        font.lfFaceName.iter_mut().zip("Consolas".encode_utf16()).for_each(|(to, c)| *to = c);
        CreateFontIndirectW(&font)
    }
}

fn wanted_digests(text: &str) -> Vec<Vec<u8>> {
    let found = sumfile::find_digests(text);
    if !found.is_empty() {
        return found;
    }
    // 十六进制以外的写法，如 "sha256-<base64>"。
    sumfile::parse(text.trim(), false).into_iter().map(|e| e.digest).collect()
}

impl Drop for Pane {
    fn drop(&mut self) {
        unsafe { _ = DeleteObject(self.mono.into()) };
    }
}

impl Pane {
    fn handle(&self, message: u32, w: WPARAM, l: LPARAM) -> isize {
        match message {
            WM_SIZE => self.layout(),
            WM_TIMER if w.0 == TIMER => self.poll(),
            WM_COMMAND => return self.command((w.0 & 0xFFFF) as i32, (w.0 >> 16) as u32),
            WM_NOTIFY => {
                let header = unsafe { &*(l.0 as *const NMHDR) };
                if header.hwndFrom == self.list {
                    let result = self.list_notify(header.code, l);
                    unsafe { SetWindowLongPtrW(self.dialog, WINDOW_LONG_PTR_INDEX(DWLP_MSGRESULT as i32), result) };
                    return 1;
                }
                return 0;
            }
            WM_CONTEXTMENU if w.0 == self.list.0 as usize => self.context_menu(l),
            WM_CTLCOLORDLG | WM_CTLCOLORSTATIC | WM_CTLCOLORBTN | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX if self.dark => {
                let brush = theme::control_color(message, w).unwrap_or(0);
                if let Some(color) = self.status_color.get().filter(|_| l.0 == self.status.0 as isize) {
                    unsafe { SetTextColor(HDC(w.0 as _), theme::brighten(color)) };
                }
                return brush;
            }
            WM_CTLCOLORSTATIC => {
                // 属性页的底色是白的，独立窗口是灰的。
                let background = if self.in_sheet { COLOR_WINDOW } else { COLOR_BTNFACE };
                let device = HDC(w.0 as _);
                let is_status = l.0 == self.status.0 as isize;
                let color = self.status_color.get().filter(|_| is_status);
                unsafe {
                    SetTextColor(device, color.unwrap_or(COLORREF(GetSysColor(COLOR_BTNTEXT))));
                    SetBkColor(device, COLORREF(GetSysColor(background)));
                    return GetSysColorBrush(background).0 as isize;
                }
            }
            WM_DESTROY => {
                *self.job.borrow_mut() = None;
                self.save_name_width();
            }
            _ => return 0,
        }
        1
    }

    fn layout(&self) {
        let mut client = RECT::default();
        unsafe { _ = GetClientRect(self.dialog, &mut client) };
        let (width, height) = (client.right, client.bottom);
        let unit = |x, y| dlu(self.dialog, x, y);
        let (margin, row) = unit(5, 14);
        let (gap, step) = unit(3, 18);
        let (button, _) = unit(34, 0);
        let bottom = height - margin - row;
        let inner = width - 2 * margin;

        place(self.list, margin, margin, inner, bottom - 2 * step - 2 * margin + margin / 2);
        let label = unit(24, 0).0;
        place(self.check_label, margin, bottom - 2 * step, label, row);
        let (_, edit) = unit(0, 12);
        place(self.check, margin + label, bottom - 2 * step + (row - edit) / 2, inner - label, edit);
        place(self.status, margin, bottom - step, inner, row);
        place(self.progress, margin, bottom - step, inner - button - gap, row);
        place(self.stop, width - margin - button, bottom - step, button, row);

        let format = (inner - 3 * (button + gap)).min(unit(90, 0).0);
        place(self.format, margin, bottom, format, unit(0, 200).1);
        // 组合框高度由字体决定，借用它来对齐其他内容。
        place(self.copy, margin + format + gap, bottom, button, row);
        place(self.save, margin + format + gap + button + gap, bottom, button, row);
        place(self.settings_button, width - margin - button, bottom, button, row);
    }

    // ------------------------------------------------------------ 计算

    fn start(&self) {
        self.save_name_width();
        *self.job.borrow_mut() = None;
        *self.report.borrow_mut() = None;
        self.set_rows(Vec::new());
        self.set_busy(true);

        let settings = self.settings.borrow().clone();
        let mut selection = settings.algorithms;
        if settings.flags[CLIPBOARD] {
            job::enable_for_clipboard(&mut selection, &self.wanted.borrow());
        }
        let progress = Arc::new(Progress::default());
        let (sender, report) = channel();
        let mut options = settings.options();
        options.max_files = if self.in_sheet { MAX_FILES_IN_SHEET } else { 0 };
        let (paths, shared) = (self.paths.borrow().clone(), progress.clone());
        // 线程 panic 时 sender 被丢弃，poll 会看到断开。
        std::thread::spawn(move || {
            guard((), || _ = sender.send(job::run(&paths, &options, selection, &shared, &decode_ansi)));
        });
        *self.job.borrow_mut() = Some(Job { progress, report });
        unsafe { SetTimer(Some(self.dialog), TIMER, TIMER_MS, None) };
    }

    fn poll(&self) {
        let received = {
            let job = self.job.borrow();
            let Some(job) = job.as_ref() else { return };
            let (done, total) = (job.progress.done.load(Relaxed), job.progress.total.load(Relaxed));
            send(self.progress, PBM_SETPOS, (done.min(total) as f64 / total.max(1) as f64 * PROGRESS_MAX as f64) as usize, 0);
            job.report.try_recv()
        };
        if matches!(received, Err(TryRecvError::Empty)) {
            return;
        }
        unsafe { _ = KillTimer(Some(self.dialog), TIMER) };
        *self.job.borrow_mut() = None;
        self.set_busy(false);
        match received {
            Ok(report) => self.finished(report),
            Err(_) => self.set_status("计算时发生内部错误", Some(RED)),
        }
    }

    fn set_busy(&self, busy: bool) {
        send(self.progress, PBM_SETPOS, 0, 0);
        show(self.progress, busy);
        show(self.stop, busy);
        show(self.status, !busy);
        for control in [self.format, self.copy, self.save] {
            unsafe { _ = EnableWindow(control, !busy) };
        }
    }

    fn finished(&self, mut report: Report) {
        if !report.from_sumfile {
            report.files.sort_by(|a, b| compare(&a.name, &b.name));
        }
        // 出错和不匹配的放最前面，不用在长列表里找。
        report.files.sort_by_key(|f| (f.verdict != Verdict::Mismatch, f.error.is_none()));
        let several = report.files.len() > 1;
        let report = Rc::new(report);
        *self.report.borrow_mut() = Some(report.clone());

        let longest = (0..ALL.len()).filter(|id| report.algorithms[*id]).map(|id| ALL[id].size).max().unwrap_or(16);
        let saved = settings::load_state("NameWidth").and_then(|w| w.parse().ok()).filter(|w| *w > 0);
        let name = if several { saved.unwrap_or(dlu(self.dialog, 80, 0).0) } else { 0 };
        self.set_width(COLUMN_NAME, name);
        self.set_width(COLUMN_HASH, self.digest_width(longest) + dlu(self.dialog, 8, 0).0);
        self.fill();
        self.fill_formats(&report);

        let count = |v: Verdict| report.files.iter().filter(|f| f.verdict == v).count();
        let (good, bad) = (count(Verdict::Match), count(Verdict::Mismatch));
        let errors = report.files.iter().filter(|f| f.error.is_some()).count();
        let total = report.files.len();
        let checked = report.files.iter().any(|f| !f.expected.is_empty());
        let mut text = if report.too_many {
            "文件太多，请改用右键菜单的“计算哈希”".to_owned()
        } else if total == 0 {
            "没有文件".to_owned()
        } else if !report.algorithms.contains(&true) {
            "没有选择算法，请点“设置”".to_owned()
        } else if checked {
            format!("匹配 {good}，不匹配 {bad}，出错 {errors}，共 {total} 个文件")
        } else {
            format!("共 {total} 个文件")
        };
        if !checked && errors > 0 {
            text += &format!("，{errors} 个出错");
        }
        let all_good = checked && good + usize::from(self.settings.borrow().options().hash_sumfile_too && report.from_sumfile) >= total;
        if report.skipped > 0 {
            text += &format!("；有 {} 行无法识别，没有核对", report.skipped);
        }
        let color = if bad + errors + report.skipped > 0 || report.too_many { Some(RED) } else { all_good.then_some(GREEN) };
        self.set_status(&text, color);
        if !self.wanted.borrow().is_empty() {
            self.check_digest();
        }
    }

    fn set_status(&self, text: &str, color: Option<COLORREF>) {
        self.status_color.set(color);
        set_text(self.status, text);
        unsafe { _ = InvalidateRect(Some(self.status), None, true) };
    }

    // ------------------------------------------------------------ 列表

    fn fill(&self) {
        let Some(report) = self.report.borrow().clone() else { return };
        let mut rows = Vec::new();
        for (file, result) in report.files.iter().enumerate() {
            if result.error.is_some() {
                rows.push(Row { file, algorithm: None });
            }
            rows.extend(result.digests.ids().map(|id| Row { file, algorithm: Some(id) }));
        }
        if let Some((column, descending)) = self.sort.get() {
            let key = |row: &Row| &report.files[row.file];
            rows.sort_by(|a, b| {
                let order = match column {
                    COLUMN_NAME => compare(&key(a).name, &key(b).name),
                    COLUMN_ALGORITHM => a.algorithm.cmp(&b.algorithm),
                    _ => digest_of(key(a), a.algorithm).cmp(&digest_of(key(b), b.algorithm)),
                };
                if descending { order.reverse() } else { order }
            });
        }
        self.set_rows(rows);
    }

    fn set_rows(&self, rows: Vec<Row>) {
        let count = rows.len();
        *self.rows.borrow_mut() = Rc::new(rows);
        set_item_state(self.list, -1, 0, LVIS_SELECTED.0);
        send(self.list, LVM_SETITEMCOUNT, count, 0);
        unsafe { _ = InvalidateRect(Some(self.list), None, true) };
    }

    fn set_width(&self, column: usize, width: i32) {
        send(self.list, LVM_SETCOLUMNWIDTH, column, width as isize);
    }

    fn save_name_width(&self) {
        let several = self.report.borrow().as_ref().is_some_and(|r| r.files.len() > 1);
        if several {
            settings::save_state("NameWidth", &send(self.list, LVM_GETCOLUMNWIDTH, COLUMN_NAME, 0).to_string());
        }
    }

    fn digest_width(&self, bytes: usize) -> i32 {
        unsafe {
            let device = GetDC(Some(self.list));
            let old = SelectObject(device, self.mono.into());
            let mut size = SIZE::default();
            _ = GetTextExtentPoint32W(device, &vec![b'0' as u16; bytes * 2], &mut size);
            SelectObject(device, old);
            ReleaseDC(Some(self.list), device);
            size.cx
        }
    }

    fn cell(&self, row: usize, column: usize) -> String {
        let (Some(row), Some(report)) = (self.rows.borrow().get(row).copied(), self.report.borrow().clone()) else { return String::new() };
        let file = &report.files[row.file];
        match (column, row.algorithm) {
            (COLUMN_NAME, _) => file.name.clone(),
            (COLUMN_ALGORITHM, Some(id)) => ALL[id].name.to_owned(),
            (COLUMN_HASH, Some(_)) => hex(digest_of(file, row.algorithm), self.settings.borrow().flags[UPPERCASE]),
            (COLUMN_HASH, None) => file.error.clone().unwrap_or_default(),
            _ => String::new(),
        }
    }

    /// 哈希单元格的 (文字颜色, 背景色)；None 表示普通样式。
    fn cell_color(&self, row: usize) -> Option<(COLORREF, Option<COLORREF>)> {
        let row = self.rows.borrow().get(row).copied()?;
        let report = self.report.borrow().clone()?;
        let file = &report.files[row.file];
        let Some(id) = row.algorithm else { return Some((if self.dark { theme::brighten(RED) } else { RED }, None)) };
        let digest = digest_of(file, row.algorithm);
        if file.matched[id] || self.wanted.borrow().iter().any(|w| w == digest) {
            return Some((WHITE, Some(if ALL[id].secure { GREEN } else { ORANGE })));
        }
        file.mismatched[id].then_some((WHITE, Some(RED)))
    }

    fn list_notify(&self, code: u32, l: LPARAM) -> isize {
        match code {
            LVN_GETDISPINFOW => {
                let item = unsafe { &mut (*(l.0 as *mut NMLVDISPINFOW)).item };
                if item.mask.contains(LVIF_TEXT) && item.cchTextMax > 0 {
                    let text: Vec<u16> = self.cell(item.iItem as usize, item.iSubItem as usize).encode_utf16().collect();
                    let n = text.len().min(item.cchTextMax as usize - 1);
                    unsafe {
                        std::ptr::copy_nonoverlapping(text.as_ptr(), item.pszText.0, n);
                        *item.pszText.0.add(n) = 0;
                    }
                }
            }
            NM_CUSTOMDRAW => return self.draw(unsafe { &mut *(l.0 as *mut NMLVCUSTOMDRAW) }) as isize,
            LVN_COLUMNCLICK => {
                let column = unsafe { &*(l.0 as *const NMLISTVIEW) }.iSubItem as usize;
                let descending = matches!(self.sort.get(), Some((c, false)) if c == column);
                self.sort.set(Some((column, descending)));
                self.fill();
            }
            NM_DBLCLK => {
                let item = unsafe { &*(l.0 as *const NMITEMACTIVATE) };
                if item.iItem >= 0 {
                    let what = if item.iSubItem as usize == COLUMN_HASH { Copy::Digest } else { Copy::Line };
                    self.copy_rows(what, &[item.iItem as usize]);
                }
            }
            LVN_KEYDOWN if key_down(VK_CONTROL.0) => match unsafe { (*(l.0 as *const NMLVKEYDOWN)).wVKey } as u8 {
                b'C' => self.copy_rows(Copy::Digest, &selected_items(self.list)),
                b'A' => set_item_state(self.list, -1, LVIS_SELECTED.0, LVIS_SELECTED.0),
                _ => {}
            },
            _ => {}
        }
        0
    }

    fn draw(&self, draw: &mut NMLVCUSTOMDRAW) -> u32 {
        const SUBITEM: u32 = CDDS_ITEMPREPAINT.0 | CDDS_SUBITEM.0;
        match draw.nmcd.dwDrawStage.0 {
            s if s == CDDS_PREPAINT.0 => CDRF_NOTIFYITEMDRAW,
            s if s == CDDS_ITEMPREPAINT.0 => CDRF_NOTIFYSUBITEMDRAW,
            SUBITEM if draw.iSubItem as usize == COLUMN_HASH => {
                let row = draw.nmcd.dwItemSpec;
                let device = draw.nmcd.hdc;
                let Some((text_color, background)) = self.cell_color(row) else {
                    unsafe { SelectObject(device, self.mono.into()) };
                    return CDRF_NEWFONT;
                };
                // 自己画，否则选中时系统会用高亮色盖掉匹配颜色。
                let mut rect = RECT { top: COLUMN_HASH as i32, left: LVIR_BOUNDS as i32, ..Default::default() };
                send(self.list, LVM_GETSUBITEMRECT, row, &mut rect as *mut _ as isize);
                let font = if background.is_some() { self.mono } else { HFONT(send(self.dialog, WM_GETFONT, 0, 0) as _) };
                let mut text: Vec<u16> = self.cell(row, COLUMN_HASH).encode_utf16().collect();
                unsafe {
                    let brush = CreateSolidBrush(background.unwrap_or(if self.dark { theme::FIELD } else { COLORREF(GetSysColor(COLOR_WINDOW)) }));
                    FillRect(device, &rect, brush);
                    _ = DeleteObject(brush.into());
                    let old = SelectObject(device, font.into());
                    SetTextColor(device, text_color);
                    SetBkMode(device, TRANSPARENT);
                    rect.left += dlu(self.dialog, 4, 0).0;
                    DrawTextW(device, &mut text, &mut rect, DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
                    SelectObject(device, old);
                }
                CDRF_SKIPDEFAULT
            }
            SUBITEM => {
                // 上一个单元格可能换过字体。
                unsafe { SelectObject(draw.nmcd.hdc, HGDIOBJ(send(self.dialog, WM_GETFONT, 0, 0) as _)) };
                CDRF_NEWFONT
            }
            _ => CDRF_DODEFAULT,
        }
    }

    // ------------------------------------------------------------ 核对

    fn check_changed(&self) {
        *self.wanted.borrow_mut() = wanted_digests(&text_of(self.check));
        unsafe { _ = InvalidateRect(Some(self.list), None, true) };
        self.check_digest();
    }

    fn check_digest(&self) {
        let Some(report) = self.report.borrow().clone() else { return };
        let wanted = self.wanted.borrow().clone();
        if wanted.is_empty() {
            let empty = text_of(self.check).trim().is_empty();
            self.set_status(if empty { "" } else { "这不是完整的哈希" }, None);
            return;
        }
        let rows = self.rows.borrow().clone();
        let found = rows.iter().position(|r| r.algorithm.is_some() && wanted.iter().any(|w| w == digest_of(&report.files[r.file], r.algorithm)));
        let Some(index) = found else {
            let known = wanted.iter().any(|w| (0..ALL.len()).any(|id| report.algorithms[id] && ALL[id].size == w.len()));
            let text = if known { "不匹配：没有文件是这个哈希" } else { "无法核对：没有计算这种长度的哈希" };
            self.set_status(text, Some(RED));
            return;
        };
        set_item_state(self.list, -1, 0, LVIS_SELECTED.0);
        let current = LVIS_SELECTED.0 | LVIS_FOCUSED.0;
        set_item_state(self.list, index as i32, current, current);
        send(self.list, LVM_ENSUREVISIBLE, index, 0);
        let algorithm = &ALL[rows[index].algorithm.unwrap()];
        let weak = if algorithm.secure { "" } else { "（该算法不防篡改）" };
        let text = format!("匹配：{}{weak}  {}", algorithm.name, report.files[rows[index].file].name);
        self.set_status(&text, Some(if algorithm.secure { GREEN } else { ORANGE }));
    }

    // ------------------------------------------------------------ 命令

    fn command(&self, id: i32, notification: u32) -> isize {
        match id {
            ID_CHECK if notification == EN_CHANGE => self.check_changed(),
            ID_STOP => {
                if let Some(job) = self.job.borrow().as_ref() {
                    job.progress.cancelled.store(true, Relaxed);
                }
            }
            ID_COPY => self.export_to_clipboard(),
            ID_SAVE => self.export_to_file(),
            ID_SETTINGS => self.open_settings(),
            ID_FORMAT if notification == CBN_SELCHANGE => {
                if let Some(format) = self.selected_format() {
                    settings::save_state("Format", format.name());
                }
            }
            _ => return 0,
        }
        1
    }

    fn open_settings(&self) {
        let mut settings = self.settings.borrow().clone();
        if !settings_dialog::edit(self.dialog, &mut settings, self.dark) {
            return;
        }
        if let Err(e) = settings.save() {
            alert(Some(self.dialog), &format!("设置保存失败：{}", e.message()));
        }
        let old = self.settings.replace(settings.clone());
        if old.algorithms != settings.algorithms || old.options() != settings.options() {
            self.start();
        } else {
            unsafe { _ = InvalidateRect(Some(self.list), None, true) };
        }
    }

    fn fill_formats(&self, report: &Report) {
        let formats = Format::available(&report.algorithms);
        let saved = settings::load_state("Format");
        let index = formats
            .iter()
            .position(|f| Some(f.name()) == saved.as_deref())
            .or_else(|| formats.iter().position(|f| *f == Format::Sums(by_name("SHA-256").unwrap())))
            .unwrap_or(0);
        send(self.format, CB_RESETCONTENT, 0, 0);
        for format in &formats {
            send(self.format, CB_ADDSTRING, 0, HSTRING::from(format.name()).as_ptr() as isize);
        }
        send(self.format, CB_SETCURSEL, index, 0);
        *self.formats.borrow_mut() = formats;
    }

    fn selected_format(&self) -> Option<Format> {
        self.formats.borrow().get(send(self.format, CB_GETCURSEL, 0, 0) as usize).copied()
    }

    fn export_to_clipboard(&self) {
        let (Some(report), Some(format)) = (self.report.borrow().clone(), self.selected_format()) else { return };
        let style = Style { lf: false, banner: false, ..self.settings.borrow().style() };
        self.copy_text(&export(format, &report.files, None, &style));
    }

    fn export_to_file(&self) {
        let (Some(report), Some(format)) = (self.report.borrow().clone(), self.selected_format()) else { return };
        let stem = match &report.files[..] {
            [file] => file.path.file_name().map(|n| n.to_string_lossy().into_owned()),
            _ => None,
        };
        let name = format!("{}.{}", stem.as_deref().unwrap_or("checksums"), format.extension());
        // 按住 Shift 直接存到文件旁边；已有同名文件时仍然询问。
        let beside = report.base.as_ref().map(|b| b.join(&name)).filter(|p| key_down(VK_SHIFT.0) && !p.exists());
        let Some(path) = beside.or_else(|| ask_save_path(self.dialog, report.base.as_deref(), &name, format.extension())) else { return };
        let text = export(format, &report.files, path.parent(), &self.settings.borrow().style());
        match std::fs::write(&path, text) {
            Ok(()) => self.set_status(&format!("已保存 {}", path.display()), None),
            Err(e) => alert(Some(self.dialog), &format!("保存失败：{}", job::describe(&e))),
        }
    }

    fn copy_text(&self, text: &str) {
        let done = !text.is_empty() && set_clipboard_text(self.dialog, text);
        self.set_status(if done { "已复制" } else { "没有内容可复制" }, None);
    }

    fn copy_rows(&self, what: Copy, rows: &[usize]) {
        let Some(report) = self.report.borrow().clone() else { return };
        let style = self.settings.borrow().style();
        let mut lines = Vec::new();
        for index in rows {
            let Some(row) = self.rows.borrow().get(*index).copied() else { continue };
            let file = &report.files[row.file];
            let line = match (what, row.algorithm) {
                (Copy::Name, _) => file.name.clone(),
                (Copy::Line, Some(id)) => export_line(file, id, &style),
                _ => self.cell(*index, COLUMN_HASH),
            };
            // 同一文件的多个算法选中时，文件名只要一个。
            if what != Copy::Name || lines.last() != Some(&line) {
                lines.push(line);
            }
        }
        self.copy_text(&lines.join("\r\n"));
    }

    fn context_menu(&self, position: LPARAM) {
        const COPY_DIGEST: usize = 1;
        const COPY_LINE: usize = 2;
        const COPY_NAME: usize = 3;
        const VIRUSTOTAL: usize = 4;
        let selected = selected_items(self.list);
        let (Some(first), Some(report)) = (selected.first(), self.report.borrow().clone()) else { return };
        let file = &report.files[self.rows.borrow()[*first].file];
        let lookup = ["SHA-256", "SHA-1", "MD5"].iter().find_map(|n| file.digests.get(by_name(n).unwrap()));

        // 键盘菜单键给的坐标是 -1。
        let mut point = POINT { x: position.0 as i16 as i32, y: (position.0 >> 16) as i16 as i32 };
        if position.0 as i32 == -1 {
            let mut rect = RECT { left: LVIR_BOUNDS as i32, ..Default::default() };
            send(self.list, LVM_GETITEMRECT, *first, &mut rect as *mut _ as isize);
            point = POINT { x: rect.left.max(0) + 20, y: rect.bottom };
            unsafe { _ = ClientToScreen(self.list, &mut point) };
        }
        let chosen = unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            let add = |id: usize, text: PCWSTR, flags: MENU_ITEM_FLAGS| _ = AppendMenuW(menu, MF_STRING | flags, id, text);
            add(COPY_DIGEST, w!("复制哈希\tCtrl+C"), Default::default());
            add(COPY_LINE, w!("复制校验行（哈希 + 文件名）"), Default::default());
            add(COPY_NAME, w!("复制文件名"), Default::default());
            _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            add(VIRUSTOTAL, w!("在 VirusTotal 上查看（打开浏览器）"), if lookup.is_some() { MF_ENABLED } else { MF_GRAYED });
            let chosen = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, point.x, point.y, None, self.dialog, None);
            _ = DestroyMenu(menu);
            chosen.0 as usize
        };
        match (chosen, lookup) {
            (COPY_DIGEST, _) => self.copy_rows(Copy::Digest, &selected),
            (COPY_LINE, _) => self.copy_rows(Copy::Line, &selected),
            (COPY_NAME, _) => self.copy_rows(Copy::Name, &selected),
            (VIRUSTOTAL, Some(digest)) => {
                // 只发送哈希，不上传文件。
                let url = HSTRING::from(format!("https://www.virustotal.com/gui/file/{}", hex(digest, false)));
                unsafe { ShellExecuteW(Some(self.dialog), w!("open"), &url, None, None, SW_SHOWNORMAL) };
            }
            _ => {}
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Copy {
    Digest,
    Line,
    Name,
}

fn digest_of(file: &FileResult, algorithm: Option<Id>) -> &[u8] {
    algorithm.and_then(|id| file.digests.get(id)).unwrap_or_default()
}

/// 与资源管理器一致的排序：a2 在 a10 之前。
fn compare(a: &str, b: &str) -> Ordering {
    unsafe { StrCmpLogicalW(&HSTRING::from(a), &HSTRING::from(b)) }.cmp(&0)
}
