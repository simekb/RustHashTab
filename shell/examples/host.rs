//! 开发用宿主：像资源管理器一样经注册表加载已安装的扩展，不必反复重启 explorer。
//!
//! host.exe 路径...          显示属性页
//! host.exe --menu 路径...   列出右键菜单项并执行
//! host.exe --loop 路径...   反复开关属性页 300 次，报告句柄与内存是否增长
#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() -> windows::core::Result<()> {
    use rusthashtab::CLSID;
    use windows::core::{Interface, GUID, HSTRING, PCSTR};
    use windows::Win32::Foundation::*;
    use windows::Win32::System::Com::*;
    use windows::Win32::System::Ole::OleInitialize;
    use windows::Win32::System::Threading::*;
    use windows::Win32::UI::Controls::*;
    use windows::Win32::UI::Shell::*;
    use windows::Win32::UI::WindowsAndMessaging::*;

    let mut arguments: Vec<String> = std::env::args().skip(1).collect();
    let menu = arguments.first().is_some_and(|a| a == "--menu");
    let looping = arguments.first().is_some_and(|a| a == "--loop");
    if menu || looping {
        arguments.remove(0);
    }
    unsafe extern "system" fn add(page: HPROPSHEETPAGE, l: LPARAM) -> windows::core::BOOL {
        (*(l.0 as *mut Vec<HPROPSHEETPAGE>)).push(page);
        true.into()
    }
    unsafe {
        OleInitialize(None)?;
        let folder = std::path::Path::new(&arguments[0]).parent().unwrap().to_owned();
        let folder: IShellFolder = {
            let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(folder.as_path()), None)?;
            item.BindToHandler(None, &BHID_SFObject)?
        };
        let children: Vec<_> = arguments
            .iter()
            .map(|a| {
                let id = ILCreateFromPathW(&HSTRING::from(a.as_str()));
                ILFindLastID(id) as *const _
            })
            .collect();
        let data: IDataObject = folder.GetUIObjectOf(HWND::default(), &children, None)?;

        let extension: IShellExtInit = CoCreateInstance(&GUID::from_u128(CLSID), None, CLSCTX_INPROC_SERVER)?;
        extension.Initialize(None, &data, Default::default())?;
        if menu {
            let context: IContextMenu = extension.cast()?;
            let popup = CreatePopupMenu()?;
            let used = context.QueryContextMenu(popup, 0, 100, 200, CMF_NORMAL);
            let mut text = [0; 64];
            let n = GetMenuStringW(popup, 100, Some(&mut text), MF_BYCOMMAND);
            println!("QueryContextMenu = {}, item = {}", used.0, String::from_utf16_lossy(&text[..n as usize]));
            let info = CMINVOKECOMMANDINFO { cbSize: size_of::<CMINVOKECOMMANDINFO>() as u32, lpVerb: PCSTR(std::ptr::null()), ..Default::default() };
            context.InvokeCommand(&info)?;
            // 等路径写进管道。
            std::thread::sleep(std::time::Duration::from_secs(2));
            return Ok(());
        }
        let title = HSTRING::from("属性");
        let show = || -> windows::core::Result<()> {
            let mut pages: Vec<HPROPSHEETPAGE> = Vec::new();
            extension.cast::<IShellPropSheetExt>()?.AddPages(Some(add), LPARAM(&mut pages as *mut _ as isize))?;
            let mut sheet = PROPSHEETHEADERW_V2 {
                dwSize: size_of::<PROPSHEETHEADERW_V2>() as u32,
                dwFlags: PSH_NOAPPLYNOW,
                pszCaption: windows::core::PCWSTR(title.as_ptr()),
                nPages: pages.len() as u32,
                ..Default::default()
            };
            sheet.Anonymous3.phpage = pages.as_mut_ptr();
            PropertySheetW(&mut sheet);
            Ok(())
        };
        if !looping {
            show()?;
            println!("sheet closed");
            return Ok(());
        }
        // 每次在不同的时刻关闭，覆盖“正在计算”和“已完成”两种情况。
        unsafe extern "system" fn close(_: HWND, _: u32, _: usize, _: u32) {
            if let Ok(sheet) = FindWindowW(None, windows::core::w!("属性")) {
                _ = PostMessageW(Some(sheet), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        let count = |kind| GetGuiResources(GetCurrentProcess(), kind);
        for i in 0..=300u32 {
            let timer = SetTimer(None, 0, 10 + i * 7 % 140, Some(close));
            show()?;
            _ = KillTimer(None, timer);
            if i % 50 == 0 {
                let mut handles = 0;
                _ = GetProcessHandleCount(GetCurrentProcess(), &mut handles);
                println!("{i}: GDI {} USER {} handles {handles}", count(GR_GDIOBJECTS), count(GR_USEROBJECTS));
            }
        }
    }
    Ok(())
}
