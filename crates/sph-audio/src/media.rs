//! Pause other players (Spotify, browser tabs, Media Player, …) while measuring, and resume
//! exactly those afterwards.
//!
//! Music playing during a sweep ruins the measurement, and asking the user to find and pause
//! every player is friction. All three desktop platforms expose the "now playing" controls
//! that media keys use:
//!
//! - **Windows**: Global System Media Transport Controls (WinRT
//!   `GlobalSystemMediaTransportControlsSessionManager`) — every app that shows up in the
//!   volume flyout's media panel.
//! - **Linux**: MPRIS over the D-Bus session bus (`org.mpris.MediaPlayer2.*`).
//! - **macOS**: Apple Music and Spotify through AppleScript (there is no public system-wide API).
//!
//! Only players that were *playing* are paused, and on [`PausedMedia::resume`] only those that
//! are *still paused* are resumed — if the user stopped or switched something meanwhile, it is
//! left alone. All calls block briefly; call them from a worker thread.

/// A player this app paused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PausedPlayer {
    /// Platform id (Windows AppUserModelId, MPRIS bus name, macOS application name).
    pub id: String,
    /// Friendly name for the UI.
    pub name: String,
}

/// The players paused by [`pause_others`]; resume them with [`PausedMedia::resume`].
#[derive(Debug, Default)]
#[must_use = "resume() the players afterwards"]
pub struct PausedMedia {
    pub players: Vec<PausedPlayer>,
}

impl PausedMedia {
    pub fn is_empty(&self) -> bool {
        self.players.is_empty()
    }

    pub fn names(&self) -> Vec<String> {
        self.players.iter().map(|p| p.name.clone()).collect()
    }

    /// Resume every player that is still paused. Returns the names of those resumed.
    pub fn resume(self) -> Vec<String> {
        if self.players.is_empty() {
            return Vec::new();
        }
        platform::resume(&self.players)
    }

    /// Merge players paused by a later call (keeps one entry per player).
    pub fn absorb(&mut self, other: PausedMedia) {
        for p in other.players {
            if !self.players.contains(&p) {
                self.players.push(p);
            }
        }
    }
}

/// Pause every player that is currently playing. Waits a moment for their fade-out when
/// something was paused, so the room is quiet when this returns.
pub fn pause_others() -> PausedMedia {
    let players = platform::pause_playing();
    if !players.is_empty() {
        std::thread::sleep(std::time::Duration::from_millis(450));
    }
    PausedMedia { players }
}

/// Whether this platform build can control other players.
pub fn supported() -> bool {
    cfg!(any(windows, target_os = "linux", target_os = "macos"))
}

/// "Spotify.exe" → "Spotify", "Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic" →
/// "Media Player", "org.mpris.MediaPlayer2.firefox.instance_1_23" → "firefox".
pub fn friendly_name(id: &str) -> String {
    let known = [
        ("zunemusic", "Media Player"),
        ("zunevideo", "Movies & TV"),
        ("spotify", "Spotify"),
        ("msedge", "Microsoft Edge"),
        ("chrome", "Chrome"),
        ("firefox", "Firefox"),
        ("vlc", "VLC"),
        ("foobar2000", "foobar2000"),
        ("tidal", "TIDAL"),
        ("applemusic", "Apple Music"),
        ("itunes", "iTunes"),
        ("deezer", "Deezer"),
        ("amazonmusic", "Amazon Music"),
    ];
    let lower = id.to_lowercase();
    if let Some((_, name)) = known.iter().find(|(k, _)| lower.contains(k)) {
        return name.to_string();
    }
    let s = id.strip_prefix("org.mpris.MediaPlayer2.").unwrap_or(id);
    let s = s.split(['!', '_']).next().unwrap_or(s);
    let s = s.split(".instance").next().unwrap_or(s);
    let s = s.strip_suffix(".exe").or_else(|| s.strip_suffix(".EXE")).unwrap_or(s);
    let s = s.rsplit(['\\', '/']).next().unwrap_or(s);
    if s.is_empty() {
        id.to_string()
    } else {
        s.to_string()
    }
}

#[cfg(windows)]
mod platform {
    use super::{friendly_name, PausedPlayer};
    use windows::Media::Control::{
        GlobalSystemMediaTransportControlsSession as Session,
        GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
    };

    fn sessions() -> windows::core::Result<Vec<Session>> {
        // windows-rs initialises the multithreaded apartment on demand for activation.
        let manager = Manager::RequestAsync()?.join()?;
        let list = manager.GetSessions()?;
        Ok((0..list.Size()?).filter_map(|i| list.GetAt(i).ok()).collect())
    }

    fn status(s: &Session) -> Option<Status> {
        s.GetPlaybackInfo().ok()?.PlaybackStatus().ok()
    }

    pub fn pause_playing() -> Vec<PausedPlayer> {
        let Ok(list) = sessions() else { return Vec::new() };
        let mut out = Vec::new();
        for s in list {
            if status(&s) != Some(Status::Playing) {
                continue;
            }
            let Ok(id) = s.SourceAppUserModelId().map(|h| h.to_string()) else { continue };
            let paused = s.TryPauseAsync().and_then(|op| op.join()).unwrap_or(false);
            if paused {
                out.push(PausedPlayer { name: friendly_name(&id), id });
            }
        }
        out
    }

    pub fn resume(players: &[PausedPlayer]) -> Vec<String> {
        let Ok(list) = sessions() else { return Vec::new() };
        let mut out = Vec::new();
        for p in players {
            let found =
                list.iter().find(|s| s.SourceAppUserModelId().map(|h| h.to_string()).ok().as_deref() == Some(&p.id));
            if let Some(s) = found {
                if status(s) == Some(Status::Paused) && s.TryPlayAsync().and_then(|op| op.join()).unwrap_or(false) {
                    out.push(p.name.clone());
                }
            }
        }
        out
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::{friendly_name, PausedPlayer};
    use zbus::blocking::{fdo::DBusProxy, Connection, Proxy};

    const PATH: &str = "/org/mpris/MediaPlayer2";
    const PLAYER: &str = "org.mpris.MediaPlayer2.Player";

    fn players(conn: &Connection) -> Vec<String> {
        let Ok(dbus) = DBusProxy::new(conn) else { return Vec::new() };
        dbus.list_names()
            .map(|names| {
                names.into_iter().map(|n| n.to_string()).filter(|n| n.starts_with("org.mpris.MediaPlayer2.")).collect()
            })
            .unwrap_or_default()
    }

    fn proxy<'a>(conn: &'a Connection, name: &'a str, iface: &'a str) -> Option<Proxy<'a>> {
        Proxy::new(conn, name, PATH, iface).ok()
    }

    fn status(conn: &Connection, name: &str) -> Option<String> {
        proxy(conn, name, PLAYER)?.get_property::<String>("PlaybackStatus").ok()
    }

    fn identity(conn: &Connection, name: &str) -> String {
        proxy(conn, name, "org.mpris.MediaPlayer2")
            .and_then(|p| p.get_property::<String>("Identity").ok())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| friendly_name(name))
    }

    pub fn pause_playing() -> Vec<PausedPlayer> {
        let Ok(conn) = Connection::session() else { return Vec::new() };
        let mut out = Vec::new();
        for name in players(&conn) {
            if status(&conn, &name).as_deref() != Some("Playing") {
                continue;
            }
            let ok = proxy(&conn, &name, PLAYER).is_some_and(|p| p.call_method("Pause", &()).is_ok());
            if ok {
                out.push(PausedPlayer { name: identity(&conn, &name), id: name });
            }
        }
        out
    }

    pub fn resume(players: &[PausedPlayer]) -> Vec<String> {
        let Ok(conn) = Connection::session() else { return Vec::new() };
        let mut out = Vec::new();
        for p in players {
            if status(&conn, &p.id).as_deref() == Some("Paused")
                && proxy(&conn, &p.id, PLAYER).is_some_and(|x| x.call_method("Play", &()).is_ok())
            {
                out.push(p.name.clone());
            }
        }
        out
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::PausedPlayer;
    use std::process::Command;

    const APPS: [&str; 2] = ["Spotify", "Music"];

    fn script(s: &str) -> Option<String> {
        let out = Command::new("osascript").arg("-e").arg(s).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    fn state(app: &str) -> Option<String> {
        // Asking a closed app for its state would launch it: check first.
        script(&format!(
            "if application \"{app}\" is running then tell application \"{app}\" to get player state as string"
        ))
        .filter(|s| !s.is_empty())
    }

    pub fn pause_playing() -> Vec<PausedPlayer> {
        APPS.iter()
            .filter(|app| state(app).as_deref() == Some("playing"))
            .filter(|app| script(&format!("tell application \"{app}\" to pause")).is_some())
            .map(|app| PausedPlayer {
                id: app.to_string(),
                name: if *app == "Music" { "Apple Music".into() } else { app.to_string() },
            })
            .collect()
    }

    pub fn resume(players: &[PausedPlayer]) -> Vec<String> {
        players
            .iter()
            .filter(|p| state(&p.id).as_deref() == Some("paused"))
            .filter(|p| script(&format!("tell application \"{}\" to play", p.id)).is_some())
            .map(|p| p.name.clone())
            .collect()
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod platform {
    use super::PausedPlayer;

    pub fn pause_playing() -> Vec<PausedPlayer> {
        Vec::new()
    }

    pub fn resume(_: &[PausedPlayer]) -> Vec<String> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn friendly_names() {
        assert_eq!(friendly_name("Spotify.exe"), "Spotify");
        assert_eq!(friendly_name("Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic"), "Media Player");
        assert_eq!(friendly_name("org.mpris.MediaPlayer2.firefox.instance_1_23"), "Firefox");
        assert_eq!(friendly_name("org.mpris.MediaPlayer2.rhythmbox"), "rhythmbox");
        assert_eq!(friendly_name("C:\\Apps\\Player.exe"), "Player");
    }

    #[test]
    fn absorb_keeps_one_entry_per_player() {
        let p = |id: &str| PausedPlayer { id: id.into(), name: id.into() };
        let mut a = PausedMedia { players: vec![p("a")] };
        a.absorb(PausedMedia { players: vec![p("a"), p("b")] });
        assert_eq!(a.names(), vec!["a", "b"]);
        // Nothing paused: resume is a no-op.
        assert!(PausedMedia::default().resume().is_empty());
    }
}
