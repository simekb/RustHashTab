//! 资源管理器扩展：“哈希”属性页和右键菜单。
//!
//! 这个 DLL 运行在 explorer.exe 里，所以：
//! - 所有入口都用 [`guard`] 拦住 panic；
//! - 加载后不再卸载，工作线程和窗口过程永远有效，更新由安装程序改名旧文件完成；
//! - 右键菜单只负责启动独立窗口，属性页的计算在后台线程。
#![cfg(windows)]
use rusthashtab::win::*;
use rusthashtab::{launch, pane, CLSID, EXE_NAME};
use std::cell::RefCell;
use std::ffi::c_void;
use std::path::PathBuf;
use windows::core::{implement, w, Error, IUnknown, Interface, Ref, Result, BOOL, GUID, HRESULT, PCSTR, PCWSTR, PSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::System::Ole::{ReleaseStgMedium, CF_HDROP};
use windows::Win32::System::Registry::HKEY;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[no_mangle]
extern "system" fn DllGetClassObject(class: *const GUID, interface: *const GUID, object: *mut *mut c_void) -> HRESULT {
    guard(E_FAIL, || unsafe {
        if class.is_null() || interface.is_null() || object.is_null() {
            return E_POINTER;
        }
        *object = std::ptr::null_mut();
        if *class != GUID::from_u128(CLSID) {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        // 固定在内存里直到进程结束。
        let mut module = HMODULE::default();
        let address = PCWSTR(DllGetClassObject as *const () as *const u16);
        _ = GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN, address, &mut module);
        IUnknown::from(Factory).query(interface, object)
    })
}

#[no_mangle]
extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

#[implement(IClassFactory)]
struct Factory;

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(&self, outer: Ref<IUnknown>, interface: *const GUID, object: *mut *mut c_void) -> Result<()> {
        guard(Err(E_FAIL.into()), || unsafe {
            if interface.is_null() || object.is_null() {
                return Err(E_POINTER.into());
            }
            *object = std::ptr::null_mut();
            if !outer.is_null() {
                return Err(CLASS_E_NOAGGREGATION.into());
            }
            IUnknown::from(Extension::default()).query(interface, object).ok()
        })
    }

    fn LockServer(&self, _lock: BOOL) -> Result<()> {
        Ok(())
    }
}

#[implement(IShellExtInit, IShellPropSheetExt, IContextMenu)]
#[derive(Default)]
struct Extension {
    paths: RefCell<Vec<PathBuf>>,
}

impl IShellExtInit_Impl for Extension_Impl {
    fn Initialize(&self, _folder: *const ITEMIDLIST, data: Ref<IDataObject>, _progid: HKEY) -> Result<()> {
        guard(Err(E_FAIL.into()), || {
            let paths = selected_paths(data.ok()?)?;
            if paths.is_empty() {
                return Err(E_INVALIDARG.into());
            }
            *self.paths.borrow_mut() = paths;
            Ok(())
        })
    }
}

fn selected_paths(data: &IDataObject) -> Result<Vec<PathBuf>> {
    let format = FORMATETC { cfFormat: CF_HDROP.0, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 };
    unsafe {
        let mut medium = data.GetData(&format)?;
        let drop = HDROP(medium.u.hGlobal.0);
        let count = DragQueryFileW(drop, u32::MAX, None);
        let paths = (0..count)
            .map(|i| {
                let mut buffer = vec![0; DragQueryFileW(drop, i, None) as usize + 1];
                DragQueryFileW(drop, i, Some(&mut buffer));
                from_wide(&buffer)
            })
            .collect();
        ReleaseStgMedium(&mut medium);
        Ok(paths)
    }
}

// ---------------------------------------------------------------- 属性页

impl IShellPropSheetExt_Impl for Extension_Impl {
    fn AddPages(&self, add: LPFNSVADDPROPSHEETPAGE, l: LPARAM) -> Result<()> {
        guard(Err(E_FAIL.into()), || unsafe {
            let add = add.ok_or(E_POINTER)?;
            // 模板要比属性页活得久；内容固定，全进程只需一份。
            static TEMPLATE: std::sync::OnceLock<Vec<u32>> = std::sync::OnceLock::new();
            let style = WS_CHILD | WS_CLIPCHILDREN | WINDOW_STYLE((DS_CONTROL | DS_3DLOOK) as u32);
            let template = TEMPLATE.get_or_init(|| dialog_template(style, WS_EX_CONTROLPARENT, "哈希", 185, 190));

            let mut page = PROPSHEETPAGEW {
                dwSize: size_of::<PROPSHEETPAGEW>() as u32,
                dwFlags: PSP_DLGINDIRECT | PSP_USETITLE | PSP_USECALLBACK,
                hInstance: module(),
                pszTitle: w!("哈希"),
                pfnDlgProc: Some(page_proc),
                pfnCallback: Some(page_callback),
                lParam: LPARAM(Box::into_raw(Box::new(self.paths.borrow().clone())) as isize),
                ..Default::default()
            };
            page.Anonymous1.pResource = template.as_ptr() as _;
            let handle = CreatePropertySheetPageW(&mut page);
            if handle.0.is_null() {
                drop(Box::from_raw(page.lParam.0 as *mut Vec<PathBuf>));
                return Err(E_OUTOFMEMORY.into());
            }
            if !add(handle, l).as_bool() {
                // 会触发 PSPCB_RELEASE，由回调释放路径。
                _ = DestroyPropertySheetPage(handle);
                return Err(E_FAIL.into());
            }
            Ok(())
        })
    }

    fn ReplacePage(&self, _page: u32, _add: LPFNSVADDPROPSHEETPAGE, _l: LPARAM) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
}

unsafe extern "system" fn page_callback(_window: HWND, message: PSPCB_MESSAGE, page: *mut PROPSHEETPAGEW) -> u32 {
    guard(0, || {
        if message == PSPCB_RELEASE {
            drop(Box::from_raw((*page).lParam.0 as *mut Vec<PathBuf>));
        }
        1
    })
}

/// 标签第一次被点开时才创建对话框，所以只看“常规”页不会触发计算。
unsafe extern "system" fn page_proc(dialog: HWND, message: u32, w: WPARAM, l: LPARAM) -> isize {
    guard(0, || {
        if message == WM_INITDIALOG {
            let page = &*(l.0 as *const PROPSHEETPAGEW);
            pane::attach(dialog, (*(page.lParam.0 as *const Vec<PathBuf>)).clone(), true);
            return 1;
        }
        pane::dispatch(dialog, message, w, l)
    })
}

// ---------------------------------------------------------------- 右键菜单

const VERB: &str = "rusthashtab";

impl IContextMenu_Impl for Extension_Impl {
    fn QueryContextMenu(&self, menu: HMENU, index: u32, first: u32, _last: u32, flags: u32) -> HRESULT {
        guard(E_FAIL, || unsafe {
            // 双击等只要默认动作的场合不添加。
            if flags & CMF_DEFAULTONLY != 0 {
                return HRESULT(0);
            }
            let mut text: Vec<u16> = "计算哈希\0".encode_utf16().collect();
            let item = MENUITEMINFOW {
                cbSize: size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_ID | MIIM_STRING | MIIM_BITMAP,
                wID: first,
                dwTypeData: windows::core::PWSTR(text.as_mut_ptr()),
                hbmpItem: menu_icon(),
                ..Default::default()
            };
            match InsertMenuItemW(menu, index, true, &item) {
                Ok(()) => HRESULT(1), // 占用了一个命令编号
                Err(e) => e.code(),
            }
        })
    }

    fn InvokeCommand(&self, info: *const CMINVOKECOMMANDINFO) -> Result<()> {
        guard(Err(E_FAIL.into()), || unsafe {
            let info = &*info;
            let verb = info.lpVerb.0 as usize;
            // 高位为 0 时是编号，否则是动词字符串。
            let ours = if verb >> 16 == 0 { verb == 0 } else { PCSTR(info.lpVerb.0).as_bytes() == VERB.as_bytes() };
            if !ours {
                return Err(E_INVALIDARG.into());
            }
            let mut buffer = vec![0; 0x8000];
            let n = GetModuleFileNameW(Some(module().into()), &mut buffer) as usize;
            let exe = from_wide(&buffer[..n]).with_file_name(EXE_NAME);
            if let Err(e) = launch(&exe, self.paths.borrow().clone()) {
                alert(Some(info.hwnd), &format!("无法启动 {}：{e}", exe.display()));
            }
            Ok(())
        })
    }

    fn GetCommandString(&self, id: usize, kind: u32, _reserved: *const u32, name: PSTR, size: u32) -> Result<()> {
        guard(Err(E_FAIL.into()), || unsafe {
            if id != 0 {
                return Err(E_INVALIDARG.into());
            }
            match kind {
                GCS_VALIDATEA | GCS_VALIDATEW => Ok(()),
                GCS_VERBA if size as usize > VERB.len() => {
                    std::ptr::copy_nonoverlapping(VERB.as_ptr(), name.0, VERB.len());
                    *name.0.add(VERB.len()) = 0;
                    Ok(())
                }
                GCS_VERBW if size as usize > VERB.len() => {
                    let name = name.0 as *mut u16;
                    VERB.encode_utf16().chain([0]).enumerate().for_each(|(i, c)| *name.add(i) = c);
                    Ok(())
                }
                _ => Err(Error::from(E_NOTIMPL)),
            }
        })
    }
}

/// 菜单图标要带透明通道的位图，全进程画一次。
fn menu_icon() -> HBITMAP {
    static ICON: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let draw = || unsafe {
        let size = GetSystemMetrics(SM_CXSMICON);
        let icon = LoadImageW(Some(module()), PCWSTR(1 as _), IMAGE_ICON, size, size, LR_DEFAULTCOLOR).ok()?;
        let icon = HICON(icon.0);
        let header = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: size, biHeight: -size, biPlanes: 1, biBitCount: 32, ..Default::default() };
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(None, &BITMAPINFO { bmiHeader: header, ..Default::default() }, DIB_RGB_COLORS, &mut bits, None, 0);
        if let Ok(bitmap) = bitmap {
            let device = CreateCompatibleDC(None);
            let old = SelectObject(device, bitmap.into());
            _ = DrawIconEx(device, 0, 0, icon, size, size, 0, None, DI_NORMAL);
            SelectObject(device, old);
            _ = DeleteDC(device);
        }
        _ = DestroyIcon(icon);
        bitmap.ok()
    };
    HBITMAP(*ICON.get_or_init(|| draw().unwrap_or_default().0 as usize) as _)
}
