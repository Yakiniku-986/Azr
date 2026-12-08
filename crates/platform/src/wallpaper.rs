//! Desktop wallpaper: list the picker's images, read and set the Windows wallpaper.

use std::path::{Path, PathBuf};
use windows::core::HSTRING;
use windows::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SPI_GETDESKWALLPAPER,
    SPI_SETDESKWALLPAPER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

const EXTS: [&str; 6] = ["jpg", "jpeg", "png", "bmp", "webp", "jfif"];

/// The user's wallpaper folder: `Pictures\wallpapers`, created when missing.
pub fn folder() -> PathBuf {
    let base = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join("Pictures").join("wallpapers");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn images_in(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort_by_key(|p| p.to_string_lossy().to_lowercase());
    for p in entries {
        if p.is_dir() {
            if depth > 0 {
                images_in(&p, depth - 1, out);
            }
        } else if p
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| EXTS.contains(&e.to_ascii_lowercase().as_str()))
        {
            out.push(p);
        }
    }
}

/// Images from the wallpaper folder (one level of subfolders, sorted by name),
/// followed by the wallpapers that ship with Windows.
pub fn list() -> Vec<PathBuf> {
    let mut v = Vec::new();
    images_in(&folder(), 1, &mut v);
    let windir = std::env::var_os("WINDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    images_in(&windir.join("Web").join("Wallpaper"), 1, &mut v);
    v.truncate(200);
    v
}

/// The current Windows wallpaper file, if any.
pub fn current() -> Option<PathBuf> {
    let mut buf = [0u16; 520];
    unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            buf.len() as u32,
            Some(buf.as_mut_ptr().cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .ok()?;
    }
    let n = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    let s = String::from_utf16_lossy(&buf[..n]);
    (!s.is_empty()).then(|| PathBuf::from(s))
}

/// Set the Windows wallpaper and save it to the user profile. Slow: call off the UI thread.
pub fn set(path: &Path) -> bool {
    let h = HSTRING::from(path.as_os_str());
    unsafe {
        SystemParametersInfoW(
            SPI_SETDESKWALLPAPER,
            0,
            Some(h.as_ptr() as *mut _),
            SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
        )
        .is_ok()
    }
}
