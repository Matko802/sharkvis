use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedValue, Value};

const MPRIS_PREFIX: &str = "org.mpris.MediaPlayer2.";
const MPRIS_PATH: &str = "/org/mpris/MediaPlayer2";
const MPRIS_PLAYER_IFACE: &str = "org.mpris.MediaPlayer2.Player";

#[derive(Clone, Default)]
pub struct Track {
    pub present: bool,
    pub playing: bool,
    pub player: String,
    pub artist: String,
    pub title: String,
    pub album: String,
    pub position: f64,
    pub duration: f64,
    pub url: String,
    pub art_url: String,
}

impl Track {
    pub fn key(&self) -> String {
        if !self.present {
            return String::new();
        }
        if !self.title.trim().is_empty() {
            return format!("{}|{}", self.artist.trim(), self.title.trim());
        }
        if !self.url.trim().is_empty() {
            return format!("url|{}", self.url.trim());
        }
        String::new()
    }
}

pub(crate) fn cmd_out(cmd: &str, args: &[&str], timeout_ms: u64) -> Option<String> {
    use std::os::unix::process::CommandExt;
    let mut cmd = std::process::Command::new(cmd);
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    unsafe {
        cmd.pre_exec(|| {
            libc::setpgid(0, 0);
            Ok(())
        });
    }
    let mut child = cmd.spawn().ok()?;
    let pid = child.id() as libc::pid_t;
    let out = std::thread::scope(|s| {
        let h = s.spawn(|| {
            use std::io::Read;
            let mut buf = Vec::new();
            if let Some(o) = child.stdout.take() {
                let _ = o.take(4 * 1024 * 1024).read_to_end(&mut buf);
            }
            let _ = child.wait();
            buf
        });
        let start = Instant::now();
        loop {
            if h.is_finished() {
                break;
            }
            if start.elapsed() > Duration::from_millis(timeout_ms) {
                unsafe {
                    libc::kill(-pid, libc::SIGKILL);
                }
                return None;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        h.join().ok()
    })?;
    String::from_utf8(out).ok().map(|s| s.trim().to_string())
}

fn bus() -> Option<&'static Connection> {
    static CONN: OnceLock<Connection> = OnceLock::new();
    if let Some(conn) = CONN.get() {
        return Some(conn);
    }
    let conn = Connection::session().ok()?;
    let _ = CONN.set(conn);
    CONN.get()
}

fn destination(player: &str) -> String {
    if player.starts_with(MPRIS_PREFIX) {
        player.to_string()
    } else {
        format!("{}{}", MPRIS_PREFIX, player)
    }
}

fn get_prop<T>(player: &str, name: &str) -> Option<T>
where
    T: TryFrom<OwnedValue>,
    T::Error: Into<zbus::Error>,
{
    let conn = bus()?;
    let dest = destination(player);
    let proxy = Proxy::new(conn, dest.as_str(), MPRIS_PATH, MPRIS_PLAYER_IFACE).ok()?;
    proxy.get_property::<T>(name).ok()
}

fn player_status(player: &str) -> Option<String> {
    get_prop::<String>(player, "PlaybackStatus").map(|s| s.trim().to_ascii_lowercase())
}

pub fn player_list() -> Vec<String> {
    static CACHE: std::sync::Mutex<(Vec<String>, Option<Instant>)> =
        std::sync::Mutex::new((Vec::new(), None));
    if let Ok(cache) = CACHE.lock() {
        if let Some(t) = cache.1 {
            if t.elapsed() < Duration::from_millis(2000) {
                return cache.0.clone();
            }
        }
    }
    let mut out = Vec::new();
    if let Some(conn) = bus() {
        if let Ok(reply) = conn.call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "ListNames",
            &(),
        ) {
            if let Ok(names) = reply.body().deserialize::<Vec<String>>() {
                for name in names {
                    if let Some(short) = name.strip_prefix(MPRIS_PREFIX) {
                        if !short.is_empty() && !out.iter().any(|p| p == short) {
                            out.push(short.to_string());
                        }
                    }
                }
            }
        }
    }
    if let Ok(mut cache) = CACHE.lock() {
        cache.0 = out.clone();
        cache.1 = Some(Instant::now());
    }
    out
}

fn pick_player(names: &[String], allow: &[String], status: impl Fn(&str) -> Option<String>) -> Option<String> {
    let mut names: Vec<String> = names.to_vec();
    names.sort_by_key(|p| if p == "playerctld" { 0 } else { 1 });
    let mut paused_fallback = None;
    for p in &names {
        if !allow.is_empty() && !allow.iter().any(|a| p == a || p.starts_with(a)) {
            continue;
        }
        if let Some(st) = status(p) {
            if st == "playing" {
                return Some(p.clone());
            }
            if paused_fallback.is_none() && st == "paused" {
                paused_fallback = Some(p.clone());
            }
        }
    }
    paused_fallback
}

#[derive(Default)]
struct PlayerSelect {
    active: Option<String>,
    prev: HashMap<String, bool>,
}

impl PlayerSelect {
    fn select(
        &mut self,
        names: &[String],
        allow: &[String],
        status: impl Fn(&str) -> Option<String>,
    ) -> Option<String> {
        let mut ordered: Vec<String> = names.to_vec();
        ordered.sort_by_key(|p| if p == "playerctld" { 0 } else { 1 });
        let allowed = |p: &str| {
            allow.is_empty() || allow.iter().any(|a| p == a || p.starts_with(a))
        };
        let mut statuses: HashMap<String, String> = HashMap::new();
        let mut next_prev = HashMap::new();
        for p in &ordered {
            let Some(st) = status(p) else {
                continue;
            };
            let playing = st == "playing";
            next_prev.insert(p.clone(), playing);
            statuses.insert(p.clone(), st);
        }
        let mut started: Option<String> = None;
        for p in &ordered {
            if !allowed(p) {
                continue;
            }
            if statuses.get(p).is_some_and(|s| s == "playing")
                && self.prev.get(p).copied() != Some(true)
            {
                started = Some(p.clone());
                break;
            }
        }
        self.prev = next_prev;
        if let Some(p) = started {
            self.active = Some(p.clone());
            return Some(p);
        }
        if let Some(a) = self.active.clone() {
            if allowed(&a) && ordered.iter().any(|p| *p == a) {
                return Some(a);
            }
            self.active = None;
        }
        let picked = pick_player(&ordered, allow, |p| statuses.get(p).cloned());
        if let Some(p) = &picked {
            self.active = Some(p.clone());
        }
        picked
    }
}

fn value_string(v: &Value<'_>) -> Option<String> {
    match v {
        Value::Str(s) => Some(s.to_string()),
        Value::Value(inner) => value_string(inner),
        _ => None,
    }
}

fn value_strings(v: &Value<'_>) -> Vec<String> {
    match v {
        Value::Array(arr) => arr.inner().iter().filter_map(value_string).collect(),
        Value::Value(inner) => value_strings(inner),
        _ => value_string(v).into_iter().collect(),
    }
}

fn value_i64(v: &Value<'_>) -> Option<i64> {
    match v {
        Value::I64(x) => Some(*x),
        Value::U64(x) => i64::try_from(*x).ok(),
        Value::I32(x) => Some(*x as i64),
        Value::U32(x) => Some(*x as i64),
        Value::Value(inner) => value_i64(inner),
        _ => None,
    }
}

fn fill_meta(t: &mut Track, player: &str) {
    t.player = player.to_string();
    t.playing = player_status(player).as_deref() == Some("playing");
    let Some(meta) = get_prop::<HashMap<String, OwnedValue>>(player, "Metadata") else {
        return;
    };
    let field = |key: &str| meta.get(key).map(|v| &**v);
    let mut artist = field("xesam:artist")
        .map(value_strings)
        .unwrap_or_default()
        .join(", ");
    if artist.trim().is_empty() {
        artist = field("xesam:albumArtist")
            .map(value_strings)
            .unwrap_or_default()
            .join(", ");
    }
    let title = field("xesam:title")
        .and_then(value_string)
        .unwrap_or_default();
    let album = field("xesam:album")
        .and_then(value_string)
        .unwrap_or_default();
    let duration = field("mpris:length")
        .and_then(value_i64)
        .map(|us| us as f64 / 1_000_000.0)
        .unwrap_or(0.0);
    let url = field("xesam:url")
        .and_then(value_string)
        .unwrap_or_default();
    let art_url = field("mpris:artUrl")
        .and_then(value_string)
        .unwrap_or_default();
    t.artist = artist.trim().to_string();
    t.title = title.trim().to_string();
    t.album = album.trim().to_string();
    t.duration = duration;
    t.url = url.trim().to_string();
    t.art_url = art_url.trim().to_string();
    if t.title.is_empty() && t.url.is_empty() {
        return;
    }
    t.position = poll_position(&t.player).unwrap_or(0.0);
    t.present = true;
}

pub fn poll_named(player: &str) -> Track {
    let mut t = Track::default();
    if player.trim().is_empty() {
        return t;
    }
    fill_meta(&mut t, player);
    t
}

pub fn poll_position(player: &str) -> Option<f64> {
    if player.is_empty() {
        return None;
    }
    get_prop::<i64>(player, "Position").map(|us| us as f64 / 1_000_000.0)
}

#[derive(Clone, Default)]
struct TrackCmd {
    manual: Option<String>,
    allow: Vec<String>,
    allow_init: bool,
    want_pos: bool,
    quit: bool,
}

pub struct TrackWorker {
    cmd: Arc<Mutex<TrackCmd>>,
    rx: Receiver<Track>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl TrackWorker {
    pub fn new() -> TrackWorker {
        let cmd = Arc::new(Mutex::new(TrackCmd::default()));
        let (res_tx, rx): (Sender<Track>, Receiver<Track>) = mpsc::channel();
        let cmd_thread = Arc::clone(&cmd);
        let handle = std::thread::spawn(move || {
            let mut track = Track::default();
            let mut picker = PlayerSelect::default();
            let mut last_poll = Instant::now();
            let mut last_pos = Instant::now();
            loop {
                let cmd = {
                    let Ok(g) = cmd_thread.lock() else {
                        return;
                    };
                    if g.quit {
                        return;
                    }
                    g.clone()
                };
                if cmd.allow_init && last_poll.elapsed() >= Duration::from_millis(1000) {
                    last_poll = Instant::now();
                    let names = player_list();
                    let picked = picker.select(&names, &cmd.allow, player_status);
                    let chosen = match cmd.manual.clone() {
                        Some(m) => {
                            let t = poll_named(&m);
                            if t.present {
                                Some((m, t))
                            } else {
                                if let Ok(mut g) = cmd_thread.lock() {
                                    g.manual = None;
                                }
                                picked.map(|p| {
                                    let t = poll_named(&p);
                                    (p, t)
                                })
                            }
                        }
                        None => picked.map(|p| {
                            let t = poll_named(&p);
                            (p, t)
                        }),
                    };
                    let selected = chosen.as_ref().map(|(p, _)| p.clone());
                    let fresh = chosen.map(|(_, t)| t).unwrap_or_default();
                    if fresh.present {
                        track = fresh;
                        let _ = res_tx.send(track.clone());
                    } else if track.present {
                        let keep = selected.as_deref() == Some(track.player.as_str());
                        if !keep {
                            track.present = false;
                            track.playing = false;
                            track.player.clear();
                            track.art_url.clear();
                            let _ = res_tx.send(track.clone());
                        }
                    }
                }
                if cmd.want_pos
                    && track.present
                    && !track.player.is_empty()
                    && last_pos.elapsed() >= Duration::from_millis(200)
                {
                    last_pos = Instant::now();
                    if let Some(pos) = poll_position(&track.player) {
                        track.position = pos;
                        let _ = res_tx.send(track.clone());
                    }
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        TrackWorker {
            cmd,
            rx,
            handle: Some(handle),
        }
    }

    pub fn set_manual(&self, m: Option<String>) {
        if let Ok(mut g) = self.cmd.lock() {
            g.manual = m;
        }
    }

    pub fn set_allow(&self, allow: Vec<String>) {
        if let Ok(mut g) = self.cmd.lock() {
            g.allow = allow;
            g.allow_init = true;
        }
    }

    pub fn set_want_pos(&self, b: bool) {
        if let Ok(mut g) = self.cmd.lock() {
            g.want_pos = b;
        }
    }

    pub fn poll(&mut self) -> Option<Track> {
        self.rx.try_recv().ok()
    }
}

impl Drop for TrackWorker {
    fn drop(&mut self) {
        if let Ok(mut g) = self.cmd.lock() {
            g.quit = true;
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cmd_out_kills_process_group() {
        let start = Instant::now();
        let r = cmd_out("sh", &["-c", "sleep 30"], 200);
        assert!(r.is_none());
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timeout must reap grandchildren holding the pipe"
        );
    }

    #[test]
    fn pick_player_prefers_playing_over_paused() {
        let names = vec!["spotify".to_string(), "mpv".to_string()];
        let status = |p: &str| match p {
            "spotify" => Some("paused".to_string()),
            "mpv" => Some("playing".to_string()),
            _ => None,
        };
        assert_eq!(
            pick_player(&names, &[], status),
            Some("mpv".to_string())
        );
    }

    #[test]
    fn pick_player_prefers_playerctld_when_playing() {
        let names = vec!["spotify".to_string(), "playerctld".to_string()];
        let status = |p: &str| match p {
            "spotify" => Some("playing".to_string()),
            "playerctld" => Some("playing".to_string()),
            _ => None,
        };
        assert_eq!(
            pick_player(&names, &[], status),
            Some("playerctld".to_string())
        );
    }

    #[test]
    fn pick_player_falls_back_to_paused() {
        let names = vec!["spotify".to_string()];
        let status = |p: &str| (p == "spotify").then(|| "paused".to_string());
        assert_eq!(
            pick_player(&names, &[], status),
            Some("spotify".to_string())
        );
    }

    #[test]
    fn pick_player_respects_allow_list() {
        let names = vec!["spotify".to_string(), "mpv".to_string()];
        let status = |p: &str| (p == "mpv").then(|| "playing".to_string());
        assert_eq!(
            pick_player(&names, &["spotify".to_string()], status),
            None
        );
        assert_eq!(
            pick_player(&names, &["mp".to_string()], status),
            Some("mpv".to_string())
        );
    }

    #[test]
    fn pick_player_ignores_stopped_and_unknown() {
        let names = vec!["a".to_string(), "b".to_string()];
        let status = |p: &str| match p {
            "a" => Some("stopped".to_string()),
            _ => None,
        };
        assert_eq!(pick_player(&names, &[], status), None);
    }

    #[test]
    fn select_keeps_active_stopped_while_other_plays() {
        let names = vec!["a".to_string(), "b".to_string()];
        let mut sel = PlayerSelect::default();
        let first = |p: &str| match p {
            "a" => Some("playing".to_string()),
            "b" => Some("playing".to_string()),
            _ => None,
        };
        assert_eq!(sel.select(&names, &[], first), Some("a".to_string()));
        let second = |p: &str| match p {
            "a" => Some("stopped".to_string()),
            "b" => Some("playing".to_string()),
            _ => None,
        };
        assert_eq!(sel.select(&names, &[], second), Some("a".to_string()));
    }

    #[test]
    fn select_switches_when_other_starts_playing() {
        let names = vec!["a".to_string(), "b".to_string()];
        let mut sel = PlayerSelect::default();
        let first = |p: &str| match p {
            "a" => Some("playing".to_string()),
            "b" => Some("paused".to_string()),
            _ => None,
        };
        assert_eq!(sel.select(&names, &[], first), Some("a".to_string()));
        let second = |p: &str| match p {
            "a" => Some("paused".to_string()),
            "b" => Some("playing".to_string()),
            _ => None,
        };
        assert_eq!(sel.select(&names, &[], second), Some("b".to_string()));
    }

    #[test]
    fn select_falls_back_when_active_disappears() {
        let names = vec!["a".to_string(), "b".to_string()];
        let mut sel = PlayerSelect::default();
        let first = |p: &str| match p {
            "a" => Some("playing".to_string()),
            "b" => Some("paused".to_string()),
            _ => None,
        };
        assert_eq!(sel.select(&names, &[], first), Some("a".to_string()));
        let gone = vec!["b".to_string()];
        let second = |p: &str| (p == "b").then(|| "paused".to_string());
        assert_eq!(sel.select(&gone, &[], second), Some("b".to_string()));
    }

    #[test]
    fn select_respects_allow_list() {
        let names = vec!["a".to_string(), "b".to_string()];
        let mut sel = PlayerSelect::default();
        let status = |p: &str| match p {
            "a" => Some("playing".to_string()),
            "b" => Some("playing".to_string()),
            _ => None,
        };
        assert_eq!(
            sel.select(&names, &["b".to_string()], status),
            Some("b".to_string())
        );
    }

    #[test]
    fn metadata_values_extract_strings_and_lengths() {
        let s = Value::from("buzzG");
        assert_eq!(value_string(&s).as_deref(), Some("buzzG"));
        let arr = Value::from(vec!["a", "b"]);
        assert_eq!(
            value_strings(&arr),
            vec!["a".to_string(), "b".to_string()]
        );
        assert_eq!(
            value_strings(&Value::from("solo")),
            vec!["solo".to_string()]
        );
        assert_eq!(value_i64(&Value::from(194_000_000i64)), Some(194_000_000));
        assert_eq!(value_i64(&Value::from(42u64)), Some(42));
        assert_eq!(value_i64(&Value::from("x")), None);
    }

    #[test]
    fn destination_prefixes_short_player_names() {
        assert_eq!(destination("spotify"), "org.mpris.MediaPlayer2.spotify");
        assert_eq!(
            destination("org.mpris.MediaPlayer2.metrolist"),
            "org.mpris.MediaPlayer2.metrolist"
        );
    }
}
