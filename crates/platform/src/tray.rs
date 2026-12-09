use std::collections::HashMap;
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    REG_BINARY, REG_SZ,
};

use crate::wins::{enumerate, names};

/// Notification-area owners that belong to Windows itself and should not show
/// up as apps the user can quit.
const SYSTEM_TRAY: &[&str] = &[
    "azr.exe",
    "explorer.exe",
    "monotificationux.exe",
    "securityhealthsystray.exe",
    "textinputhost.exe",
    "applicationframehost.exe",
    "shellexperiencehost.exe",
    "searchhost.exe",
    "startmenuexperiencehost.exe",
    "conhost.exe",
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
    "wscript.exe",
    "cscript.exe",
    "mshta.exe",
    "windowsterminal.exe",
    "wt.exe",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayApp {
    pub name: String,
    pub exe: String,
    pub path: String,
    pub pids: Vec<u32>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn file_name(path: &str) -> String {
    path.rsplit(['\\', '/'])
        .next()
        .unwrap_or(path)
        .to_lowercase()
}

fn read_value(key: HKEY, name: &str) -> Option<String> {
    let n = wide(name);
    let mut ty = REG_SZ;
    let mut size = 0u32;
    unsafe {
        let r = RegQueryValueExW(
            key,
            PCWSTR(n.as_ptr()),
            None,
            Some(&mut ty),
            None,
            Some(&mut size),
        );
        if r != ERROR_SUCCESS || ty != REG_SZ || size == 0 {
            return None;
        }
    }
    let mut buf = vec![0u8; size as usize];
    unsafe {
        let r = RegQueryValueExW(
            key,
            PCWSTR(n.as_ptr()),
            None,
            Some(&mut ty),
            Some(buf.as_mut_ptr()),
            Some(&mut size),
        );
        if r != ERROR_SUCCESS {
            return None;
        }
    }
    let units: Vec<u16> = buf
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    Some(
        String::from_utf16_lossy(&units)
            .trim_end_matches('\0')
            .to_string(),
    )
}

/// Executables that currently own a notification-area icon, from the shell's
/// per-icon settings, paired with the icon tooltip when the shell knows one.
fn registry_names() -> Vec<(String, String)> {
    let mut out = Vec::new();
    unsafe {
        let mut root = HKEY(std::ptr::null_mut());
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Control Panel\\NotifyIconSettings"),
            Some(0),
            KEY_READ,
            &mut root,
        ) != ERROR_SUCCESS
        {
            return out;
        }
        let mut index = 0u32;
        loop {
            let mut buf = [0u16; 256];
            let mut len = buf.len() as u32;
            let r = RegEnumKeyExW(
                root,
                index,
                Some(PWSTR(buf.as_mut_ptr())),
                &mut len,
                None,
                None,
                None,
                None,
            );
            if r != ERROR_SUCCESS {
                break;
            }
            let sub = wide(&String::from_utf16_lossy(&buf[..len as usize]));
            let mut key = HKEY(std::ptr::null_mut());
            if RegOpenKeyExW(root, PCWSTR(sub.as_ptr()), Some(0), KEY_READ, &mut key)
                == ERROR_SUCCESS
            {
                if read_value(key, "Publisher").as_deref() != Some("Microsoft Windows") {
                    if let Some(path) = read_value(key, "ExecutablePath") {
                        let file = file_name(&path);
                        if !file.is_empty() && !SYSTEM_TRAY.contains(&file.as_str()) {
                            let tip = read_value(key, "InitialTooltip").unwrap_or_default();
                            out.push((file, tip.trim().to_string()));
                        }
                    }
                }
                let _ = RegCloseKey(key);
            }
            index += 1;
        }
        let _ = RegCloseKey(root);
    }
    out
}

fn read_binary(key: HKEY, name: &str) -> Option<Vec<u8>> {
    let n = wide(name);
    let mut ty = REG_BINARY;
    let mut size = 0u32;
    unsafe {
        let r = RegQueryValueExW(
            key,
            PCWSTR(n.as_ptr()),
            None,
            Some(&mut ty),
            None,
            Some(&mut size),
        );
        if r != ERROR_SUCCESS || ty != REG_BINARY || size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        let r = RegQueryValueExW(
            key,
            PCWSTR(n.as_ptr()),
            None,
            Some(&mut ty),
            Some(buf.as_mut_ptr()),
            Some(&mut size),
        );
        if r != ERROR_SUCCESS {
            return None;
        }
        buf.truncate(size as usize);
        Some(buf)
    }
}

fn rot13(c: char) -> char {
    match c {
        'a'..='m' => char::from(c as u8 + 13),
        'n'..='z' => char::from(c as u8 - 13),
        'A'..='M' => char::from(c as u8 + 13),
        'N'..='Z' => char::from(c as u8 - 13),
        _ => c,
    }
}

/// Drive-letter paths ending in `.exe` inside a decoded blob.
fn exe_paths(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 3 < chars.len() {
        if chars[i].is_ascii_alphabetic() && chars[i + 1] == ':' && chars[i + 2] == '\\' {
            let mut j = i + 3;
            while j < chars.len() {
                let c = chars[j];
                if c.is_control() || matches!(c, '"' | '<' | '>' | '|' | '?' | '*') {
                    break;
                }
                j += 1;
            }
            let candidate: String = chars[i..j].iter().collect();
            if let Some(pos) = candidate.to_lowercase().rfind(".exe") {
                out.push(candidate[..pos + 4].to_string());
            }
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

/// Executables from the shell's tray history. The blob is UTF-16 text with
/// letters rotated by 13; it exists on Windows versions that lack
/// `NotifyIconSettings`, and it also keeps icons the newer key forgets.
fn stream_names() -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let mut key = HKEY(std::ptr::null_mut());
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\CurrentVersion\\TrayNotify"),
            Some(0),
            KEY_READ,
            &mut key,
        ) != ERROR_SUCCESS
        {
            return out;
        }
        if let Some(buf) = read_binary(key, "IconStreams") {
            let units: Vec<u16> = buf
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let decoded: String = String::from_utf16_lossy(&units)
                .chars()
                .map(rot13)
                .collect();
            for path in exe_paths(&decoded) {
                let file = file_name(&path);
                if !file.is_empty() && !SYSTEM_TRAY.contains(&file.as_str()) {
                    out.push(file);
                }
            }
        }
        let _ = RegCloseKey(key);
    }
    out
}

fn processes() -> Vec<(u32, String)> {
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return out;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let n = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let file = String::from_utf16_lossy(&entry.szExeFile[..n]).to_lowercase();
                if !file.is_empty() {
                    out.push((entry.th32ProcessID, file));
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    out
}

fn pretty(stem: &str) -> String {
    let mut out = String::with_capacity(stem.len());
    let mut upper = true;
    for c in stem.chars() {
        if c == '.' || c == '_' || c == '-' {
            out.push(' ');
            upper = true;
        } else {
            if upper {
                out.extend(c.to_uppercase());
                upper = false;
            } else {
                out.push(c);
            }
        }
    }
    out
}

fn display_name(exe: &str, tooltip: &str, path: Option<&str>) -> String {
    if !tooltip.is_empty() {
        return tooltip.to_string();
    }
    let mut base = path
        .map(names::friendly)
        .unwrap_or_default()
        .trim()
        .to_string();
    if base.is_empty() {
        let mut stem = exe.trim_end_matches(".exe");
        if stem.to_lowercase().ends_with(".root") {
            stem = &stem[..stem.len() - 5];
        }
        base = pretty(stem);
    } else if base.to_lowercase().ends_with(".root") {
        base.truncate(base.len() - 5);
    }
    let base = base.trim();
    if base.is_empty() {
        pretty(exe.trim_end_matches(".exe"))
    } else {
        base.to_string()
    }
}

/// Running apps that own a notification-area icon. Every process sharing the
/// executable is grouped, so quitting terminates the whole app.
pub fn tray_apps(own_pid: u32) -> Vec<TrayApp> {
    let mut tips: HashMap<String, String> = HashMap::new();
    for (file, tip) in registry_names() {
        let slot = tips.entry(file).or_default();
        if slot.is_empty() {
            *slot = tip;
        }
    }
    for file in stream_names() {
        tips.entry(file).or_default();
    }
    if tips.is_empty() {
        return Vec::new();
    }
    let mut groups: HashMap<String, (String, String, Vec<u32>)> = HashMap::new();
    for (pid, file) in processes() {
        if pid == 0 || pid == own_pid || !tips.contains_key(&file) {
            continue;
        }
        let Some(path) = enumerate::exe_path_of_pid(pid) else {
            continue;
        };
        let key = path.to_lowercase();
        let entry = groups
            .entry(key)
            .or_insert_with(|| (file.clone(), path, Vec::new()));
        entry.2.push(pid);
    }
    let mut out: Vec<TrayApp> = groups
        .into_iter()
        .map(|(_, (exe, path, mut pids))| {
            pids.sort_unstable();
            pids.dedup();
            let name = display_name(
                &exe,
                tips.get(&exe).map(String::as_str).unwrap_or(""),
                Some(&path),
            );
            TrayApp {
                name,
                exe,
                path,
                pids,
            }
        })
        .collect();
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

pub fn running_input_app() -> Option<TrayApp> {
    let (pid, exe) = processes().into_iter().find(|(_, exe)| {
        matches!(
            exe.as_str(),
            "evkey.exe"
                | "evkey32.exe"
                | "evkey64.exe"
                | "evkeyarm64.exe"
                | "unikey.exe"
                | "unikeynt.exe"
                | "unikey64.exe"
                | "openkey.exe"
                | "gotiengviet.exe"
        )
    })?;
    let path = enumerate::exe_path_of_pid(pid)?;
    let name = if exe.starts_with("evkey") {
        "EVKey".to_string()
    } else if exe.starts_with("unikey") {
        "UniKey".to_string()
    } else {
        display_name(&exe, "", Some(&path))
    };
    Some(TrayApp {
        name,
        exe,
        path,
        pids: vec![pid],
    })
}

fn icon_matches(app: &TrayApp, tooltip: &str) -> bool {
    let tooltip = tooltip.lines().next().unwrap_or("").trim();
    let app_name = app.name.lines().next().unwrap_or("").trim();
    let exe_name = app.exe.trim_end_matches(".exe");
    if tooltip.is_empty() {
        return false;
    }
    if tooltip.eq_ignore_ascii_case(app_name) || tooltip.eq_ignore_ascii_case(exe_name) {
        return true;
    }
    let tooltip = tooltip.to_lowercase();
    let base = app_name.split(" - ").next().unwrap_or("").to_lowercase();
    !base.is_empty()
        && tooltip.strip_prefix(&base).is_some_and(|tail| {
            tail.starts_with(" - ") || tail.starts_with(" — ") || tail.starts_with(": ")
        })
}

pub fn accessible_input_mode(app: &TrayApp, parse: impl Fn(&str) -> Option<char>) -> Option<char> {
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED,
    };
    use windows::Win32::UI::Accessibility::*;
    use windows::Win32::UI::WindowsAndMessaging::{EnumChildWindows, FindWindowW, GetClassNameW};

    unsafe extern "system" fn collect_automation_children(
        window: HWND,
        context: LPARAM,
    ) -> windows::core::BOOL {
        let mut class = [0u16; 72];
        let length = GetClassNameW(window, &mut class).max(0) as usize;
        let name = String::from_utf16_lossy(&class[..length]);
        if matches!(
            name.as_str(),
            "Windows.UI.Input.InputSite.WindowClass"
                | "Windows.UI.Composition.DesktopWindowContentBridge"
                | "TrayNotifyWnd"
        ) {
            let roots = &mut *(context.0 as *mut Vec<HWND>);
            roots.push(window);
        }
        true.into()
    }

    if unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_err() {
        return None;
    }
    let result = (|| unsafe {
        let client: IUIAutomation2 =
            CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).ok()?;
        let _ = client.SetConnectionTimeout(200);
        let _ = client.SetTransactionTimeout(250);
        let condition = client
            .CreatePropertyCondition(UIA_ControlTypePropertyId, &UIA_ButtonControlTypeId.0.into())
            .ok()?;
        for class in [
            w!("Shell_TrayWnd"),
            w!("NotifyIconOverflowWindow"),
            w!("TopLevelWindowForOverflowXamlIsland"),
        ] {
            let found = if class == w!("Shell_TrayWnd") {
                // Skips Azr's own tray window, which shares the class.
                crate::systray::explorer_tray()
            } else {
                FindWindowW(class, PCWSTR::null()).ok()
            };
            let Some(window) = found else {
                continue;
            };
            let mut roots = Vec::new();
            // When Explorer's taskbar is parked, its top-level automation
            // node is empty. The XAML input site's tree remains callable.
            let _ = EnumChildWindows(
                Some(window),
                Some(collect_automation_children),
                LPARAM((&mut roots as *mut Vec<HWND>) as isize),
            );
            roots.reverse();
            roots.push(window);
            for window in roots {
                let Ok(root) = client.ElementFromHandle(window) else {
                    continue;
                };
                let Ok(buttons) = root.FindAll(TreeScope_Descendants, &condition) else {
                    continue;
                };
                for button in (0..buttons.Length().unwrap_or(0).min(128))
                    .filter_map(|i| buttons.GetElement(i).ok())
                {
                    let Ok(name) = button.CurrentName() else {
                        continue;
                    };
                    let name = name.to_string();
                    if icon_matches(app, &name) {
                        let mode = parse(&name).or_else(|| {
                            button
                                .CurrentHelpText()
                                .ok()
                                .and_then(|tip| parse(&tip.to_string()))
                        });
                        if mode.is_some() {
                            return mode;
                        }
                    }
                }
            }
        }
        None
    })();
    unsafe { CoUninitialize() };
    result
}

/// Deliver EVKey's own tray click without revealing Explorer's taskbar.
pub fn switch_evkey_mode(app: &TrayApp) -> bool {
    evkey_tray_click(app, windows::Win32::UI::WindowsAndMessaging::WM_LBUTTONDOWN)
}

fn evkey_tray_click(app: &TrayApp, event: u32) -> bool {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, GetWindowThreadProcessId, PostMessageW, WM_USER,
    };

    // The tray callback is a private app message. Only use it with the
    // verified EVKey x64 build and the window owned by that running process.
    if app.exe != "evkey64.exe" || crate::wins::names::file_version(&app.path) != Some((6, 0, 5, 0))
    {
        return false;
    }
    let Ok(window) = (unsafe { FindWindowW(w!("EVKey_MainWnd"), PCWSTR::null()) }) else {
        return false;
    };
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    app.pids.contains(&pid)
        && unsafe {
            PostMessageW(
                Some(window),
                WM_USER + 1,
                WPARAM(1000),
                LPARAM(event as isize),
            )
        }
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rot13_round_trips_paths() {
        let plain = "C:\\Users\\Caya\\AppData\\Local\\Discord\\Discord.exe";
        let coded: String = plain.chars().map(rot13).collect();
        assert_eq!(
            coded,
            "P:\\Hfref\\Pnln\\NccQngn\\Ybpny\\Qvfpbeq\\Qvfpbeq.rkr"
        );
        let back: String = coded.chars().map(rot13).collect();
        assert_eq!(back, plain);
    }

    #[test]
    fn finds_exe_paths_inside_blob() {
        let blob = "\u{14}\0P:\\Hfref\\Pnln\\NccQngn\\Ybpny\\Qvfpbeq\\Qvfpbeq.rkr\0\u{14}";
        let decoded: String = blob.chars().map(rot13).collect();
        assert_eq!(
            exe_paths(&decoded),
            vec!["C:\\Users\\Caya\\AppData\\Local\\Discord\\Discord.exe"]
        );
    }

    #[test]
    fn ignores_paths_without_exe() {
        assert!(exe_paths("C:\\Windows\\notepad.txt").is_empty());
    }

    #[test]
    fn display_name_falls_back_through_sources() {
        assert_eq!(display_name("x.exe", "Nice Name", None), "Nice Name");
        assert_eq!(display_name("whatsapp.root.exe", "", None), "Whatsapp");
    }
}
