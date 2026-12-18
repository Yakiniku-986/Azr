//! Keeps the Rio terminal's colours in step with Azr's theme. When the
//! theme changes, the `[colors]` section of Rio's config is rewritten and
//! Rio, which reloads its config on save, picks it up. Nothing happens when
//! Rio has no config file.

use azr_core::termcolors;
use azr_platform::log;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

/// The section last written (or found already in place).
static WRITTEN: Mutex<String> = Mutex::new(String::new());
static PENDING: AtomicBool = AtomicBool::new(false);

fn config() -> Option<PathBuf> {
    let dir = std::env::var_os("RIO_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("rio")))?;
    Some(dir.join("config.toml")).filter(|p| p.is_file())
}

/// Call when settings change. The write waits a moment, so a theme that
/// changes in steps (the wallpaper transition) is written once, at the end.
pub fn sync() {
    if PENDING.swap(true, Ordering::Relaxed) {
        return;
    }
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(600));
        PENDING.store(false, Ordering::Relaxed);
        let section = termcolors::section(azr_core::theme::active(&crate::prefs::get()));
        let mut written = WRITTEN.lock().unwrap_or_else(|e| e.into_inner());
        if *written == section {
            return;
        }
        let Some(path) = config() else {
            return;
        };
        let Ok(old) = std::fs::read_to_string(&path) else {
            return;
        };
        let new = termcolors::replace_colors(&old, &section);
        if new != old {
            match std::fs::write(&path, &new) {
                Ok(()) => log::line("riotheme", "Rio colours updated"),
                Err(e) => {
                    log::line("riotheme", &format!("could not write Rio config: {e}"));
                    return;
                }
            }
        }
        *written = section;
    });
}
