use crate::icons::Bitmap;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;
use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{
    CurrentSessionChangedEventArgs, GlobalSystemMediaTransportControlsSession,
    GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus, MediaPropertiesChangedEventArgs,
    PlaybackInfoChangedEventArgs, SessionsChangedEventArgs, TimelinePropertiesChangedEventArgs,
};
use windows::Storage::Streams::{DataReader, IRandomAccessStreamReference};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

pub enum ArtUpdate {
    Unchanged,
    None,
    New(Bitmap),
}

pub struct Snapshot {
    pub has_media: bool,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub playing: bool,
    pub position_ms: i64,
    pub duration_ms: i64,
    pub can_seek: bool,
    pub art: ArtUpdate,
    pub app: String,
}

pub enum Command {
    Refresh,
    PlayPause,
    Next,
    Prev,
    SeekMs(i64),
}

pub struct Media {
    pub commands: Sender<Command>,
    pub snapshots: Receiver<Snapshot>,
}

fn read_art(r: Option<IRandomAccessStreamReference>) -> Option<Vec<u8>> {
    let stream = r?.OpenReadAsync().ok()?.join().ok()?;
    let reader = DataReader::CreateDataReader(&stream).ok()?;
    let mut all = Vec::new();
    loop {
        let n = reader.LoadAsync(65536).ok()?.join().ok()?;
        if n == 0 {
            break;
        }
        let mut chunk = vec![0u8; n as usize];
        reader.ReadBytes(&mut chunk).ok()?;
        all.extend_from_slice(&chunk);
        if all.len() > 8 * 1024 * 1024 {
            return None;
        }
    }
    (!all.is_empty()).then_some(all)
}

static PROPS_DIRTY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

struct ArtState {
    key: String,
    hash: u64,
    since: std::time::Instant,
}

fn fnv(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

struct Subscriptions {
    session: Option<GlobalSystemMediaTransportControlsSession>,
    tokens: (i64, i64, i64),
}

impl Subscriptions {
    fn drop_session(&mut self) {
        if let Some(s) = self.session.take() {
            let _ = s.RemoveMediaPropertiesChanged(self.tokens.0);
            let _ = s.RemovePlaybackInfoChanged(self.tokens.1);
            let _ = s.RemoveTimelinePropertiesChanged(self.tokens.2);
        }
    }

    fn follow(
        &mut self,
        session: Option<GlobalSystemMediaTransportControlsSession>,
        tx: &Sender<Command>,
    ) {
        let same = match (&self.session, &session) {
            (Some(a), Some(b)) => a.SourceAppUserModelId().ok() == b.SourceAppUserModelId().ok(),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        self.drop_session();
        let Some(s) = session else { return };
        let t1 = tx.clone();
        let a = s.MediaPropertiesChanged(
            &TypedEventHandler::<_, MediaPropertiesChangedEventArgs>::new(move |_, _| {
                PROPS_DIRTY.store(true, std::sync::atomic::Ordering::Relaxed);
                let _ = t1.send(Command::Refresh);
                Ok(())
            }),
        );
        let t2 = tx.clone();
        let b = s.PlaybackInfoChanged(&TypedEventHandler::<_, PlaybackInfoChangedEventArgs>::new(
            move |_, _| {
                let _ = t2.send(Command::Refresh);
                Ok(())
            },
        ));
        let t3 = tx.clone();
        let c = s.TimelinePropertiesChanged(&TypedEventHandler::<
            _,
            TimelinePropertiesChangedEventArgs,
        >::new(move |_, _| {
            let _ = t3.send(Command::Refresh);
            Ok(())
        }));
        self.tokens = (a.unwrap_or(0), b.unwrap_or(0), c.unwrap_or(0));
        self.session = Some(s);
    }
}

#[allow(unused_assignments)]
pub fn spawn(notify: impl Fn() + Send + 'static) -> Media {
    let (cmd_tx, cmd_rx) = channel::<Command>();
    let (snap_tx, snap_rx) = channel::<Snapshot>();
    let tx_for_events = cmd_tx.clone();
    std::thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let Some(manager) = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
            .ok()
            .and_then(|o| o.join().ok())
        else {
            crate::log::line("media", "manajer sesi tidak tersedia");
            return;
        };
        let t = tx_for_events.clone();
        let _ = manager.CurrentSessionChanged(&TypedEventHandler::<
            _,
            CurrentSessionChangedEventArgs,
        >::new(move |_, _| {
            let _ = t.send(Command::Refresh);
            Ok(())
        }));
        let t = tx_for_events.clone();
        let _ = manager.SessionsChanged(&TypedEventHandler::<_, SessionsChangedEventArgs>::new(
            move |_, _| {
                let _ = t.send(Command::Refresh);
                Ok(())
            },
        ));

        let mut subs = Subscriptions {
            session: None,
            tokens: (0, 0, 0),
        };
        let mut art_state = ArtState {
            key: String::new(),
            hash: 0,
            since: std::time::Instant::now(),
        };
        let mut pending = true;

        loop {
            if pending {
                pending = false;
                let current = pick(&manager);
                subs.follow(current.clone(), &tx_for_events);
                let recheck = PROPS_DIRTY.swap(false, std::sync::atomic::Ordering::Relaxed);
                let snap = build(current.as_ref(), &mut art_state, recheck);
                if snap_tx.send(snap).is_err() {
                    return;
                }
                notify();
            }
            match cmd_rx.recv() {
                Ok(Command::Refresh) => {
                    loop {
                        match cmd_rx.recv_timeout(Duration::from_millis(80)) {
                            Ok(Command::Refresh) => continue,
                            Ok(other) => {
                                act(&manager, other);
                                break;
                            }
                            Err(RecvTimeoutError::Timeout) => break,
                            Err(RecvTimeoutError::Disconnected) => return,
                        }
                    }
                    pending = true;
                }
                Ok(other) => {
                    act(&manager, other);
                    std::thread::sleep(Duration::from_millis(120));
                    pending = true;
                }
                Err(_) => return,
            }
        }
    });
    Media {
        commands: cmd_tx,
        snapshots: snap_rx,
    }
}

fn act(manager: &GlobalSystemMediaTransportControlsSessionManager, cmd: Command) {
    let Some(s) = pick(manager) else {
        return;
    };
    match cmd {
        Command::PlayPause => {
            let _ = s.TryTogglePlayPauseAsync();
        }
        Command::Next => {
            let _ = s.TrySkipNextAsync();
        }
        Command::Prev => {
            let _ = s.TrySkipPreviousAsync();
        }
        Command::SeekMs(ms) => {
            let _ = s.TryChangePlaybackPositionAsync(ms * 10_000);
        }
        Command::Refresh => {}
    }
}

fn build(
    session: Option<&GlobalSystemMediaTransportControlsSession>,
    art_state: &mut ArtState,
    recheck: bool,
) -> Snapshot {
    let empty = |st: &mut ArtState| {
        st.key.clear();
        st.hash = 0;
        Snapshot {
            has_media: false,
            title: String::new(),
            artist: String::new(),
            album: String::new(),
            playing: false,
            position_ms: 0,
            duration_ms: 0,
            can_seek: false,
            art: ArtUpdate::None,
            app: String::new(),
        }
    };
    let Some(s) = session else {
        return empty(art_state);
    };
    let Some(props) = s
        .TryGetMediaPropertiesAsync()
        .ok()
        .and_then(|o| o.join().ok())
    else {
        return empty(art_state);
    };
    let title = props.Title().map(|t| t.to_string()).unwrap_or_default();
    if title.is_empty() {
        return empty(art_state);
    }
    let artist = props.Artist().map(|t| t.to_string()).unwrap_or_default();
    let album = props
        .AlbumTitle()
        .map(|t| t.to_string())
        .unwrap_or_default();

    let key = format!("{title}\u{1}{artist}");
    let new_track = art_state.key != key;
    if new_track {
        art_state.key = key;
        art_state.hash = 0;
        art_state.since = std::time::Instant::now();
    }
    let art = if new_track || recheck || art_state.since.elapsed() < Duration::from_secs(8) {
        match read_art(props.Thumbnail().ok()) {
            Some(bytes) => {
                let h = fnv(&bytes);
                if h == art_state.hash && !new_track {
                    ArtUpdate::Unchanged
                } else {
                    art_state.hash = h;
                    match crate::wic::decode_artwork(&bytes, 128) {
                        Some(bmp) => ArtUpdate::New(bmp),
                        None if new_track => ArtUpdate::None,
                        None => ArtUpdate::Unchanged,
                    }
                }
            }
            None if new_track => ArtUpdate::None,
            None => ArtUpdate::Unchanged,
        }
    } else {
        ArtUpdate::Unchanged
    };

    let playing = s
        .GetPlaybackInfo()
        .ok()
        .and_then(|p| p.PlaybackStatus().ok())
        .is_some_and(|st| st == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing);
    let can_seek = s
        .GetPlaybackInfo()
        .ok()
        .and_then(|p| p.Controls().ok())
        .and_then(|c| c.IsPlaybackPositionEnabled().ok())
        .unwrap_or(false);
    let (position_ms, duration_ms) = match s.GetTimelineProperties() {
        Ok(t) => {
            let ms = |r: windows::core::Result<windows::Foundation::TimeSpan>| {
                r.map(|v| v.Duration / 10_000).unwrap_or(0)
            };
            let (start, end, pos) = (ms(t.StartTime()), ms(t.EndTime()), ms(t.Position()));
            (pos, (end - start).max(0))
        }
        Err(_) => (0, 0),
    };
    let app = s
        .SourceAppUserModelId()
        .map(|h| h.to_string())
        .unwrap_or_default();
    Snapshot {
        has_media: true,
        title,
        artist,
        album,
        playing,
        position_ms,
        duration_ms,
        can_seek,
        art,
        app,
    }
}

pub fn pause_app(exe_stem: String, done: impl FnOnce(Vec<String>) + Send + 'static) {
    std::thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let mut paused = Vec::new();
        if let Some(m) = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
            .ok()
            .and_then(|o| o.join().ok())
        {
            if let Ok(list) = m.GetSessions() {
                for s in list {
                    let id = s
                        .SourceAppUserModelId()
                        .map(|h| h.to_string())
                        .unwrap_or_default();
                    if !id.to_ascii_lowercase().contains(&exe_stem) {
                        continue;
                    }
                    let playing = s
                        .GetPlaybackInfo()
                        .and_then(|i| i.PlaybackStatus())
                        .map(|p| {
                            p == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing
                        })
                        .unwrap_or(false);
                    if playing && s.TryPauseAsync().and_then(|o| o.join()).unwrap_or(false) {
                        paused.push(id);
                    }
                }
            }
        }
        done(paused);
    });
}

pub fn resume_ids(ids: Vec<String>) {
    if ids.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        if let Some(m) = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
            .ok()
            .and_then(|o| o.join().ok())
        {
            if let Ok(list) = m.GetSessions() {
                for s in list {
                    let id = s
                        .SourceAppUserModelId()
                        .map(|h| h.to_string())
                        .unwrap_or_default();
                    if ids.contains(&id) {
                        let _ = s.TryPlayAsync().and_then(|o| o.join());
                    }
                }
            }
        }
    });
}

/// Players whose sessions Azr shows: Spotify, YouTube Music and YouTube.
/// Browser sessions count only while a window titled "YouTube" is open,
/// since a browser session doesn't say which site is playing.
pub fn allowed(aumid: &str, youtube_open: impl FnOnce() -> bool) -> bool {
    let id = aumid.to_ascii_lowercase();
    // Spotify, the YouTube Music desktop app, and the YouTube / YouTube Music web apps.
    const APPS: [&str; 4] = [
        "spotify",
        "youtube",
        "cinhimbnkkaeohfgghhklpknlkffjgod",
        "agimnkijcaahngcdmfeangaknmldooml",
    ];
    if APPS.iter().any(|a| id.contains(a)) {
        return true;
    }
    const BROWSERS: [&str; 8] = [
        "chrome",
        "msedge",
        "brave",
        "firefox",
        "308046b0af4a39cb",
        "opera",
        "vivaldi",
        "thebrowsercompany",
    ];
    BROWSERS.iter().any(|b| id.contains(b)) && youtube_open()
}

fn youtube_window_open() -> bool {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowTextW, IsWindowVisible};
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        if !IsWindowVisible(h).as_bool() {
            return BOOL(1);
        }
        let mut buf = [0u16; 512];
        let n = GetWindowTextW(h, &mut buf).max(0) as usize;
        if String::from_utf16_lossy(&buf[..n]).contains("YouTube") {
            *(lp.0 as *mut bool) = true;
            return BOOL(0);
        }
        BOOL(1)
    }
    let mut found = false;
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut found as *mut bool as isize));
    }
    found
}

fn session_allowed(s: &GlobalSystemMediaTransportControlsSession) -> bool {
    let id = s
        .SourceAppUserModelId()
        .map(|h| h.to_string())
        .unwrap_or_default();
    allowed(&id, youtube_window_open)
}

/// The session to show: the system's current one when it's an allowed player,
/// else a playing allowed session, else any allowed session.
fn pick(
    manager: &GlobalSystemMediaTransportControlsSessionManager,
) -> Option<GlobalSystemMediaTransportControlsSession> {
    if let Some(s) = manager.GetCurrentSession().ok().filter(session_allowed) {
        return Some(s);
    }
    let list: Vec<_> = manager
        .GetSessions()
        .ok()?
        .into_iter()
        .filter(session_allowed)
        .collect();
    let playing = |s: &GlobalSystemMediaTransportControlsSession| {
        s.GetPlaybackInfo()
            .and_then(|p| p.PlaybackStatus())
            .is_ok_and(|st| st == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing)
    };
    list.iter().find(|s| playing(s)).or(list.first()).cloned()
}

#[cfg(test)]
mod tests {
    use super::allowed;

    #[test]
    fn only_spotify_and_youtube_players_are_shown() {
        assert!(allowed("Spotify.exe", || false));
        assert!(allowed(
            "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify",
            || false
        ));
        assert!(allowed("com.github.th-ch.youtube-music", || false));
        assert!(allowed(
            "Chrome._crx_cinhimbnkkaeohfgghhklpknlkffjgod",
            || false
        ));
        assert!(allowed("Chrome", || true));
        assert!(!allowed("Chrome", || false));
        assert!(!allowed("Riot Client", || true));
        assert!(!allowed(
            "Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic",
            || true
        ));
    }
}
