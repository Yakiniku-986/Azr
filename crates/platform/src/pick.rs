use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, IShellLinkW, ShellLink, FOS_FILEMUSTEXIST,
    FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};

pub fn folder(title: &str) -> Option<String> {
    unsafe {
        let dlg: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dlg.GetOptions().ok()?;
        dlg.SetOptions(opts | FOS_PICKFOLDERS | FOS_PATHMUSTEXIST | FOS_FORCEFILESYSTEM)
            .ok()?;
        let _ = dlg.SetTitle(&HSTRING::from(title));
        dlg.Show(Some(HWND::default())).ok()?;
        let item = dlg.GetResult().ok()?;
        let name = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = name.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(name.0 as *const _));
        s
    }
}

pub fn open_file(title: &str, filters: &[(&str, &str)]) -> Option<String> {
    unsafe {
        let dlg: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dlg.GetOptions().ok()?;
        dlg.SetOptions(opts | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST | FOS_FORCEFILESYSTEM)
            .ok()?;
        let _ = dlg.SetTitle(&HSTRING::from(title));
        let owned: Vec<(HSTRING, HSTRING)> = filters
            .iter()
            .map(|(n, p)| (HSTRING::from(*n), HSTRING::from(*p)))
            .collect();
        let specs: Vec<COMDLG_FILTERSPEC> = owned
            .iter()
            .map(|(n, p)| COMDLG_FILTERSPEC {
                pszName: PCWSTR(n.as_ptr()),
                pszSpec: PCWSTR(p.as_ptr()),
            })
            .collect();
        if !specs.is_empty() {
            let _ = dlg.SetFileTypes(&specs);
        }
        dlg.Show(Some(HWND::default())).ok()?;
        let item = dlg.GetResult().ok()?;
        let name = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = name.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(name.0 as *const _));
        s
    }
}

/// Show the Windows colour dialog starting at `initial`; `None` if cancelled.
pub fn color(owner: isize, initial: [u8; 3]) -> Option<[u8; 3]> {
    use std::sync::Mutex;
    use windows::Win32::Foundation::COLORREF;
    use windows::Win32::UI::Controls::Dialogs::{
        ChooseColorW, CC_ANYCOLOR, CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW,
    };
    // The dialog's 16 "custom colours" slots, kept for the session.
    static CUSTOM: Mutex<[u32; 16]> = Mutex::new([0x00FF_FFFF; 16]);
    let pack = |c: [u8; 3]| c[0] as u32 | (c[1] as u32) << 8 | (c[2] as u32) << 16;
    let mut custom = CUSTOM.lock().ok()?;
    let mut slots: [COLORREF; 16] = custom.map(COLORREF);
    let mut cc = CHOOSECOLORW {
        lStructSize: std::mem::size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: HWND(owner as *mut _),
        rgbResult: COLORREF(pack(initial)),
        lpCustColors: slots.as_mut_ptr(),
        Flags: CC_RGBINIT | CC_FULLOPEN | CC_ANYCOLOR,
        ..Default::default()
    };
    let ok = unsafe { ChooseColorW(&mut cc) }.as_bool();
    *custom = slots.map(|c| c.0);
    if !ok {
        return None;
    }
    let v = cc.rgbResult.0;
    Some([v as u8, (v >> 8) as u8, (v >> 16) as u8])
}

pub fn resolve_shortcut(path: &str) -> Option<String> {
    if !path.to_ascii_lowercase().ends_with(".lnk") {
        return Some(path.to_string());
    }
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let file: IPersistFile = windows::core::Interface::cast(&link).ok()?;
        file.Load(&HSTRING::from(path), STGM_READ).ok()?;
        let mut buf = [0u16; 520];
        link.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
        let n = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        let target = String::from_utf16_lossy(&buf[..n]);
        let _ = w!("");
        if !target.is_empty() {
            return Some(target);
        }
        let pidl = link.GetIDList().ok()?;
        let name = windows::Win32::UI::Shell::SHGetNameFromIDList(
            pidl,
            windows::Win32::UI::Shell::SIGDN_DESKTOPABSOLUTEPARSING,
        )
        .ok()?;
        let parsed = name.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(name.0 as *const _));
        windows::Win32::System::Com::CoTaskMemFree(Some(pidl as *const _));
        let parsed = parsed?;
        let lower = parsed.to_ascii_lowercase();
        if lower.starts_with("shell:appsfolder") {
            Some(parsed)
        } else if let Some(pos) = lower.rfind("appsfolder\\") {
            Some(format!(
                "shell:AppsFolder\\{}",
                &parsed[pos + "appsfolder\\".len()..]
            ))
        } else if parsed.contains('!') && !parsed.contains('\\') {
            Some(format!("shell:AppsFolder\\{parsed}"))
        } else {
            None
        }
    }
}
