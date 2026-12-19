use std::time::{Duration, Instant};

const WRITE_EVERY: Duration = Duration::from_millis(50);

pub enum LiveEnds {
    Rgb((u8, u8, u8), (u8, u8, u8)),
    Idx(String, String),
}

pub struct StateWriter {
    path: Option<String>,
    custom: bool,
    started_ms: u64,
    pid: u32,
    last_write: Option<Instant>,
    tracker: BeatTracker,
    last_tick: Option<Instant>,
    dir_ready: bool,
}

impl StateWriter {
    pub fn new() -> StateWriter {
        let custom = custom_state_path().is_some();
        let path = if std::env::var_os("SHARKVIS_NO_STATE").is_some() {
            None
        } else {
            Some(state_path())
        };
        StateWriter {
            path,
            custom,
            started_ms: session_started_ms(),
            pid: own_pid(),
            last_write: None,
            tracker: BeatTracker::new(),
            last_tick: None,
            dir_ready: false,
        }
    }

    pub fn update(&mut self, energy: f64, bass: f64, left: f64, right: f64, ends: &LiveEnds, sens: f64, grad_amt: u32) {
        let now = Instant::now();
        let dt = self
            .last_tick
            .map(|t| now.duration_since(t).as_secs_f64().clamp(0.001, 1.0))
            .unwrap_or(1.0 / 60.0);
        self.last_tick = Some(now);

        let e = energy.clamp(0.0, 1.0);
        let beat = self.tracker.step(e, bass.clamp(0.0, 1.0), dt);

        let path = match &self.path {
            Some(p) => p.clone(),
            None => return,
        };
        if self.last_write.is_some_and(|t| now.duration_since(t) < WRITE_EVERY) {
            return;
        }
        self.last_write = Some(now);

        if !self.dir_ready {
            if let Some(parent) = std::path::Path::new(&path).parent() {
                if std::fs::create_dir_all(parent).is_ok() {
                    self.dir_ready = true;
                }
            } else {
                self.dir_ready = true;
            }
        }
        let amt = grad_amt.clamp(1, 256);
        let (color_field, low_field, high_field) = match ends {
            LiveEnds::Rgb(low, high) => {
                let (r, g, b) = if amt <= 1 {
                    *low
                } else {
                    let n = amt as f64;
                    let tq = (e as f64).clamp(0.0, 1.0);
                    lerp_rgb(*low, *high, ((tq * n).floor().min(n - 1.0) / (n - 1.0)) as f32)
                };
                (
                    format!("#{:02x}{:02x}{:02x}", r, g, b),
                    format!("#{:02x}{:02x}{:02x}", low.0, low.1, low.2),
                    format!("#{:02x}{:02x}{:02x}", high.0, high.1, high.2),
                )
            }
            LiveEnds::Idx(lo, hi) => {
                let t = if amt <= 1 {
                    0.0
                } else {
                    let n = amt as f64;
                    (e * n).floor().min(n - 1.0) / (n - 1.0)
                };
                let (r, g, b) = crate::palette::ramp_rgb(lo, hi, t)
                    .or_else(|| crate::palette::spec_rgb(lo))
                    .or_else(|| crate::palette::spec_rgb(hi))
                    .unwrap_or((255, 255, 255));
                (
                    format!("#{:02x}{:02x}{:02x}", r, g, b),
                    lo.clone(),
                    hi.clone(),
                )
            }
        };
        let l = left.clamp(0.0, 1.0);
        let rr = right.clamp(0.0, 1.0);

        let sens_field = if sens.is_finite() && sens > 0.0 && sens < 1e6 {
            format!(" sens={:.6}", sens)
        } else {
            String::new()
        };
        let body = format!(
            "color={} energy={:.2} beat={:.2} color_low={} color_high={} bass={:.2} left={:.2} right={:.2} gradient={} started={} pid={}{}\n",
            color_field, e, beat, low_field, high_field, bass.clamp(0.0, 1.0), l, rr,
            amt, self.started_ms, self.pid, sens_field
        );

        if !self.custom {
            if let Some(sess) = session_sibling(&path) {
                write_atomic(&sess, body.as_bytes(), &mut self.dir_ready);
            }
        }
        write_atomic(&path, body.as_bytes(), &mut self.dir_ready);
    }
}

pub fn read_sens() -> Option<f64> {
    if std::env::var_os("SHARKVIS_NO_STATE").is_some() {
        return None;
    }
    let path = state_path();
    let meta = std::fs::metadata(&path).ok()?;
    let age = std::time::SystemTime::now()
        .duration_since(meta.modified().ok()?)
        .ok()?;
    if age > std::time::Duration::from_millis(30000) {
        return None;
    }
    let text = std::fs::read_to_string(&path).ok()?;
    for tok in text.split(|c: char| c.is_whitespace() || c == ',' || c == ';') {
        if let Some(v) = tok.strip_prefix("sens=") {
            if let Ok(f) = v.parse::<f64>() {
                if f.is_finite() && f > 0.0 && f < 1e6 {
                    return Some(f);
                }
                return None;
            }
        }
    }
    None
}

fn write_atomic(path: &str, body: &[u8], dir_ready: &mut bool) {
    let tmp = format!("{}.tmp", path);
    if std::fs::write(&tmp, body).is_ok() {
        if std::fs::rename(&tmp, path).is_err() {
            let _ = std::fs::remove_file(&tmp);
            *dir_ready = false;
        }
    } else {
        *dir_ready = false;
    }
}

impl Default for StateWriter {
    fn default() -> Self {
        StateWriter::new()
    }
}

pub fn beat_step(energy: f64, avg: f64, peak: f64, prev: f64, beat: f64, dt: f64) -> (f64, f64, f64, f64) {
    let avg = avg + (energy - avg) * (1.0 - (-dt * 1.5).exp());
    let peak = energy.max(peak * (-dt * 0.8).exp());
    let range = (peak - avg).max(0.05);
    let strength = ((energy - avg) / range).clamp(0.0, 1.0);
    let beat = if strength > 0.55 && energy > 0.05 && energy > prev {
        1.0
    } else {
        beat * (-dt * 5.0).exp()
    };
    (avg, peak, energy, beat.clamp(0.0, 1.0))
}

pub struct BeatTracker {
    avg: f64,
    peak: f64,
    prev: f64,
    favg: f64,
    fpeak: f64,
    fprev: f64,
    beat: f64,
    now: f64,
    onsets: [f64; 8],
    n: usize,
    period: f64,
    next: f64,
    misses: f32,
    cand: f64,
    cstr: u32,
}

impl BeatTracker {
    pub fn new() -> BeatTracker {
        BeatTracker {
            avg: 0.0,
            peak: 0.0,
            prev: 0.0,
            favg: 0.0,
            fpeak: 0.0,
            fprev: 0.0,
            beat: 0.0,
            now: 0.0,
            onsets: [0.0; 8],
            n: 0,
            period: 0.0,
            next: 0.0,
            misses: 0.0,
            cand: 0.0,
            cstr: 0,
        }
    }

    #[allow(dead_code)]
    pub fn period(&self) -> f64 {
        self.period
    }

    pub fn step(&mut self, full: f64, bass: f64, dt: f64) -> f64 {
        let dt = dt.clamp(0.001, 1.0);
        self.now += dt;
        let e = bass.clamp(0.0, 1.0);
        let f = full.clamp(0.0, 1.0);
        let (avg, peak, prev, b) = beat_step(e, self.avg, self.peak, self.prev, self.beat, dt);
        self.avg = avg;
        self.peak = peak;
        self.prev = prev;
        let (favg, fpeak, fprev, fb) = beat_step(f, self.favg, self.fpeak, self.fprev, self.beat, dt);
        self.favg = favg;
        self.fpeak = fpeak;
        self.fprev = fprev;
        if b == 1.0 || fb == 1.0 {
            self.push_onset();
            self.beat = 1.0;
        } else if self.period > 0.0 {
            let window = 0.12 * self.period;
            let brange = (self.peak - self.avg).max(0.05);
            let frange = (self.fpeak - self.favg).max(0.05);
            let bstrength = ((e - self.avg) / brange).clamp(0.0, 1.0);
            let fstrength = ((f - self.favg) / frange).clamp(0.0, 1.0);
            let strength = bstrength.max(fstrength);
            let loud = e.max(f);
            if self.now >= self.next - window && strength > 0.25 && loud > 0.05 {
                self.beat = 1.0;
                self.misses = 0.0;
                self.next += self.period;
            } else {
                self.beat *= (-dt * 5.0).exp();
                if self.now > self.next + window {
                    self.misses += 1.0;
                    self.next += self.period;
                    if self.misses >= 4.0 {
                        self.period = 0.0;
                    }
                }
            }
        } else {
            self.beat = b.max(fb);
        }
        self.beat.clamp(0.0, 1.0)
    }

    fn push_onset(&mut self) {
        let t = self.now;
        if self.n < 8 {
            self.onsets[self.n] = t;
            self.n += 1;
        } else {
            self.onsets.copy_within(1.., 0);
            self.onsets[7] = t;
        }
        if self.n < 5 {
            return;
        }
        if self.period > 0.0 {
            let window = 0.12 * self.period;
            if (self.next - t).abs() <= window {
                self.next = t + self.period;
                self.misses = 0.0;
            }
        }
        let Some(p) = estimate_period(&self.onsets[..self.n]) else {
            return;
        };
        if (p - self.cand).abs() / self.cand.max(1e-6) <= 0.12 {
            self.cstr += 1;
        } else {
            self.cand = p;
            self.cstr = 1;
        }
        if self.cstr < 2 {
            return;
        }
        if self.period <= 0.0 || self.misses >= 3.0 {
            self.period = self.cand;
            self.next = t + self.cand;
            self.misses = 0.0;
        }
    }
}

impl Default for BeatTracker {
    fn default() -> Self {
        BeatTracker::new()
    }
}

fn estimate_period(times: &[f64]) -> Option<f64> {
    let mut iois = [0.0f64; 8];
    let mut n = 0usize;
    for w in times.windows(2) {
        let d = w[1] - w[0];
        if d > 0.05 && n < 8 {
            iois[n] = d;
            n += 1;
        }
    }
    if n < 3 {
        return None;
    }
    for i in 1..n {
        let mut j = i;
        while j > 0 && iois[j] < iois[j - 1] {
            iois.swap(j, j - 1);
            j -= 1;
        }
    }
    let mut p = iois[n / 2].clamp(0.2, 1.5);
    while p > 0.65 {
        p /= 2.0;
    }
    while p < 0.30 {
        p *= 2.0;
    }
    let bpm = (60.0 / p).round().clamp(60.0, 200.0);
    Some(60.0 / bpm)
}

pub fn lerp_rgb(lo: (u8, u8, u8), hi: (u8, u8, u8), t: f32) -> (u8, u8, u8) {
    crate::palette::lerp_rgb(lo, hi, t)
}

fn custom_state_path() -> Option<String> {
    std::env::var("SHARKVIS_STATE")
        .ok()
        .filter(|p| !p.trim().is_empty())
}

pub fn state_path() -> String {
    if let Some(p) = custom_state_path() {
        return p;
    }
    if let Ok(rt) = std::env::var("XDG_RUNTIME_DIR") {
        if !rt.is_empty() {
            return format!("{}/sharkvis/state", rt.trim_end_matches('/'));
        }
    }
    let uid = unsafe { libc::getuid() };
    format!("/tmp/sharkvis-{}.state", uid)
}

pub fn session_started_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn own_pid() -> u32 {
    unsafe { libc::getpid() as u32 }
}

fn session_sibling(state_path: &str) -> Option<String> {
    let p = std::path::Path::new(state_path);
    let parent = p.parent()?;
    let name = parent.file_name()?.to_str()?;
    if name != "sharkvis" {
        return None;
    }
    Some(format!("{}/state-{}", parent.to_string_lossy(), own_pid()))
}

fn state_disabled() -> bool {
    std::env::var_os("SHARKVIS_NO_STATE").is_some()
}

fn remove_with_tmp(path: &str) {
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(format!("{}.tmp", path));
}

pub fn clear_state_file() {
    if state_disabled() {
        return;
    }
    let path = state_path();

    if custom_state_path().is_none() {
        if let Some(sess) = session_sibling(&path) {
            remove_with_tmp(&sess);
        }
    }
    remove_with_tmp(&path);
}

fn file_age(path: &std::path::Path) -> Option<Duration> {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| std::time::SystemTime::now().duration_since(t).ok())
}

fn sweep_session_dir(dir: &std::path::Path) {
    let entries = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("state-") || name.ends_with(".tmp") {
            continue;
        }
        let p = entry.path();
        if file_age(&p).is_some_and(|a| a > Duration::from_secs(1)) {
            remove_with_tmp(&p.to_string_lossy());
        }
    }
}

pub fn remove_stale_state() {
    if state_disabled() {
        return;
    }
    let path = state_path();
    if file_age(std::path::Path::new(&path)).is_some_and(|a| a > Duration::from_secs(1)) {
        remove_with_tmp(&path);
    }
    if custom_state_path().is_none() {
        if let Some(parent) = std::path::Path::new(&path).parent() {
            if parent.file_name().and_then(|n| n.to_str()) == Some("sharkvis") {
                sweep_session_dir(parent);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn env_guard() -> std::sync::MutexGuard<'static, ()> {
        ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn beat_fires_on_repeating_kicks() {
        let dt = 1.0 / 60.0;
        let mut avg = 0.0;
        let mut peak = 0.0;
        let mut prev = 0.0;
        let mut beat = 0.0;
        for _ in 0..120 {
            (avg, peak, prev, beat) = beat_step(0.1, avg, peak, prev, beat, dt);
        }
        let mut fires = 0;
        for _ in 0..3 {
            for e in [0.35, 0.3, 0.25, 0.2, 0.16, 0.13] {
                (avg, peak, prev, beat) = beat_step(e, avg, peak, prev, beat, dt);
                if beat == 1.0 {
                    fires += 1;
                }
            }
            for _ in 0..24 {
                (avg, peak, prev, beat) = beat_step(0.1, avg, peak, prev, beat, dt);
            }
        }
        assert!(fires >= 3, "each kick should fire, got {} fires", fires);
    }

    #[test]
    fn beat_fires_on_onset_then_decays() {
        let mut avg = 0.0;
        let mut peak = 0.0;
        let mut prev = 0.0;
        let mut beat = 0.0;
        for _ in 0..120 {
            (avg, peak, prev, beat) = beat_step(0.0, avg, peak, prev, beat, 1.0 / 60.0);
        }
        assert!(avg < 0.01);
        (avg, peak, prev, beat) = beat_step(0.8, avg, peak, prev, beat, 1.0 / 60.0);
        assert_eq!(beat, 1.0);
        for _ in 0..120 {
            (avg, peak, prev, beat) = beat_step(0.8, avg, peak, prev, beat, 1.0 / 60.0);
        }
        assert!(beat < 0.1, "beat should decay, got {}", beat);
        (_, _, _, beat) = beat_step(0.05, 0.0, 0.0, 0.0, 0.0, 1.0 / 60.0);
        assert_eq!(beat, 0.0);
    }

    #[test]
    fn weak_kicks_still_fire() {
        let dt = 1.0 / 60.0;
        let mut avg = 0.0;
        let mut peak = 0.0;
        let mut prev = 0.0;
        let mut beat = 0.0;
        for _ in 0..120 {
            (avg, peak, prev, beat) = beat_step(0.13, avg, peak, prev, beat, dt);
        }
        (_, _, _, beat) = beat_step(0.26, avg, peak, prev, beat, dt);
        assert_eq!(beat, 1.0, "0.13 -> 0.26 onset must fire");
        (_, _, _, beat) = beat_step(0.05, 0.0, 0.0, 0.0, 0.0, dt);
        assert_eq!(beat, 0.0);
    }

    #[test]
    fn dense_loud_kicks_fire_without_false_hits() {
        let dt = 1.0 / 60.0;
        let mut avg = 0.0;
        let mut peak = 0.0;
        let mut prev = 0.0;
        let mut beat = 0.0;
        for _ in 0..200 {
            (avg, peak, prev, beat) = beat_step(0.5, avg, peak, prev, beat, dt);
        }
        beat = 0.0;
        let mut false_hits = 0;
        for _ in 0..120 {
            (avg, peak, prev, beat) = beat_step(0.5, avg, peak, prev, beat, dt);
            if beat == 1.0 {
                false_hits += 1;
            }
        }
        assert_eq!(false_hits, 0, "steady loud bed must not fire");
        let mut fires = 0;
        for _ in 0..3 {
            for e in [0.65, 0.6, 0.55, 0.52] {
                (avg, peak, prev, beat) = beat_step(e, avg, peak, prev, beat, dt);
                if beat == 1.0 {
                    fires += 1;
                }
            }
            for _ in 0..20 {
                (avg, peak, prev, beat) = beat_step(0.5, avg, peak, prev, beat, dt);
            }
        }
        assert!(fires >= 3, "each loud kick should fire, got {}", fires);
    }

    fn kick_series(dt: f64, period_frames: usize, kick: f64, bed: f64, n_kicks: usize, tr: &mut BeatTracker) {
        for _ in 0..(period_frames * 2) {
            tr.step(bed, bed, dt);
        }
        for _ in 0..n_kicks {
            tr.step(kick, kick, dt);
            for _ in 1..period_frames {
                tr.step(bed, bed, dt);
            }
        }
    }

    #[test]
    fn tracker_locks_tempo_and_fills_soft_kicks() {
        let dt = 1.0 / 60.0;
        let mut tr = BeatTracker::new();
        kick_series(dt, 30, 0.7, 0.15, 8, &mut tr);
        assert!((tr.period() - 0.5).abs() < 0.05, "locks 120bpm, got {}", tr.period());
        let mut filled = 0;
        for _ in 0..4 {
            let b = tr.step(0.3, 0.3, dt);
            for _ in 1..30 {
                tr.step(0.15, 0.15, dt);
            }
            if b == 1.0 {
                filled += 1;
            }
        }
        assert!(filled >= 3, "soft kicks fire on the grid, got {}", filled);
    }

    #[test]
    fn snare_without_bass_fires() {
        let dt = 1.0 / 60.0;
        let mut tr = BeatTracker::new();
        for _ in 0..120 {
            tr.step(0.12, 0.12, dt);
        }
        let b = tr.step(0.55, 0.12, dt);
        assert_eq!(b, 1.0, "mid/high onset fires with flat bass");
        let b = tr.step(0.12, 0.12, dt);
        assert!(b < 1.0, "bed alone stays quiet");
    }

    #[test]
    fn tracker_recalibrates_on_tempo_change() {
        let dt = 1.0 / 60.0;
        let mut tr = BeatTracker::new();
        kick_series(dt, 30, 0.7, 0.15, 8, &mut tr);
        assert!((tr.period() - 0.5).abs() < 0.05);
        kick_series(dt, 24, 0.7, 0.15, 12, &mut tr);
        assert!(
            (tr.period() - 0.4).abs() < 0.05,
            "recalibrates to 150bpm, got {}",
            tr.period()
        );
    }

    #[test]
    fn tracker_unlocks_in_silence() {
        let dt = 1.0 / 60.0;
        let mut tr = BeatTracker::new();
        kick_series(dt, 30, 0.7, 0.15, 8, &mut tr);
        assert!(tr.period() > 0.0);
        for _ in 0..(60 * 4) {
            tr.step(0.12, 0.12, dt);
        }
        assert_eq!(tr.period(), 0.0, "lock drops after unsupported grid");
    }

    #[test]
    fn estimate_rounds_to_integer_bpm() {
        let steady: Vec<f64> = (0..6).map(|i| i as f64 * 0.5).collect();
        assert_eq!(estimate_period(&steady), Some(0.5));
        let jittered: Vec<f64> = (0..6).map(|i| i as f64 * 0.5 + (i as f64 % 2.0) * 0.01).collect();
        let p = estimate_period(&jittered).unwrap();
        assert!(((60.0 / p).round() - 60.0 / p).abs() < 1e-9, "whole bpm, got {}", p);
    }

    #[test]
    fn octave_wobble_keeps_grid() {
        let dt = 1.0 / 60.0;
        let mut tr = BeatTracker::new();
        for _ in 0..60 {
            tr.step(0.12, 0.12, dt);
        }
        for _ in 0..8 {
            tr.step(0.7, 0.7, dt);
            for _ in 1..30 {
                tr.step(0.12, 0.12, dt);
            }
        }
        assert!((tr.period() - 0.5).abs() < 0.05, "locked, got {}", tr.period());
        for _ in 0..6 {
            tr.step(0.6, 0.6, dt);
            for _ in 1..15 {
                tr.step(0.12, 0.12, dt);
            }
        }
        assert!(
            (tr.period() - 0.5).abs() < 0.1,
            "half-time feel keeps grid, got {}",
            tr.period()
        );
    }

    #[test]
    fn triplet_fill_keeps_grid() {
        let dt = 1.0 / 60.0;
        let mut tr = BeatTracker::new();
        for _ in 0..60 {
            tr.step(0.12, 0.12, dt);
        }
        for _ in 0..8 {
            tr.step(0.7, 0.7, dt);
            for _ in 1..30 {
                tr.step(0.12, 0.12, dt);
            }
        }
        assert!((tr.period() - 0.5).abs() < 0.05, "locked, got {}", tr.period());
        for _ in 0..12 {
            tr.step(0.6, 0.6, dt);
            for _ in 1..20 {
                tr.step(0.12, 0.12, dt);
            }
        }
        assert!(
            (tr.period() - 0.5).abs() < 0.1,
            "triplet fill holds grid, got {}",
            tr.period()
        );
    }

    #[test]
    fn lerp_midpoint() {
        assert_eq!(lerp_rgb((0, 0, 0), (255, 255, 255), 0.5), (128, 128, 128));
        assert_eq!(lerp_rgb((255, 255, 0), (255, 0, 0), 0.0), (255, 255, 0));
        assert_eq!(lerp_rgb((255, 255, 0), (255, 0, 0), 1.0), (255, 0, 0));
    }

    #[test]
    fn state_body_matches_jefetch_protocol() {
        let (r, g, b) = lerp_rgb((255, 255, 0), (255, 0, 0), 0.5);
        let body = format!("color=#{:02x}{:02x}{:02x} energy={:.2} beat={:.2}\n", r, g, b, 0.5, 1.0);
        assert!(body.starts_with("color=#"), "got {}", body);
        assert!(body.contains("energy=0.50"), "got {}", body);
        assert!(body.contains("beat=1.00"), "got {}", body);
    }

    #[test]
    fn state_path_override() {
        let _g = env_guard();
        unsafe {
            std::env::set_var("SHARKVIS_STATE", "/tmp/test-sharkvis-state");
        }
        assert_eq!(state_path(), "/tmp/test-sharkvis-state");
        unsafe {
            std::env::remove_var("SHARKVIS_STATE");
        }
        assert!(!state_path().is_empty());
    }

    #[test]
    fn disabled_writer_is_noop() {
        let _g = env_guard();
        unsafe {
            std::env::set_var("SHARKVIS_NO_STATE", "1");
        }
        let mut w = StateWriter::new();
        assert!(w.path.is_none());
        w.update(0.9, 0.9, 0.9, 0.9, &LiveEnds::Rgb((0, 0, 0), (255, 255, 255)), 100.0, 100);
        unsafe {
            std::env::remove_var("SHARKVIS_NO_STATE");
        }
    }

    #[test]
    fn writes_land_atomically() {
        let path = std::env::temp_dir().join(format!("sharkvis-atomic-{}", std::process::id()));
        let path = path.to_string_lossy().into_owned();
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}.tmp", path));
        let mut w = StateWriter::new();
        w.path = Some(path.clone());
        w.dir_ready = true;
        for _ in 0..5 {
            w.update(0.5, 0.4, 0.5, 0.5, &LiveEnds::Rgb((0, 0, 255), (255, 0, 0)), 100.0, 100);
            std::thread::sleep(std::time::Duration::from_millis(60));
        }
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("color_low=#0000ff"), "complete body, got {}", text);
        assert!(text.contains("color_high=#ff0000"), "complete body, got {}", text);
        assert!(text.contains("gradient=100"), "count published, got {}", text);
        assert!(
            !std::path::Path::new(&format!("{}.tmp", path)).exists(),
            "no temp leftovers"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn indexed_ends_write_specs() {
        let path = std::env::temp_dir().join(format!("sharkvis-indexed-{}", std::process::id()));
        let path = path.to_string_lossy().into_owned();
        let _ = std::fs::remove_file(&path);
        let mut w = StateWriter::new();
        w.path = Some(path.clone());
        w.dir_ready = true;
        let ends = LiveEnds::Idx("34".to_string(), "36".to_string());
        w.update(0.2, 0.2, 0.2, 0.2, &ends, 100.0, 100);
        std::thread::sleep(std::time::Duration::from_millis(60));
        w.update(0.8, 0.8, 0.8, 0.8, &ends, 100.0, 100);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("color_low=34"), "spec bounds, got {}", text);
        assert!(text.contains("color_high=36"), "spec bounds, got {}", text);
        let _ = std::fs::remove_file(&path);
    }

    fn with_state_path(path: &str, f: impl FnOnce()) {
        let _g = env_guard();
        let prev_state = std::env::var_os("SHARKVIS_STATE");
        let prev_no = std::env::var_os("SHARKVIS_NO_STATE");
        unsafe {
            std::env::remove_var("SHARKVIS_NO_STATE");
            std::env::set_var("SHARKVIS_STATE", path);
        }
        f();
        if let Some(v) = prev_state {
            unsafe {
                std::env::set_var("SHARKVIS_STATE", v);
            }
        } else {
            unsafe {
                std::env::remove_var("SHARKVIS_STATE");
            }
        }
        if let Some(v) = prev_no {
            unsafe {
                std::env::set_var("SHARKVIS_NO_STATE", v);
            }
        }
    }

    #[test]
    fn clear_removes_state_and_tmp() {
        let path = std::env::temp_dir().join(format!("sharkvis-clear-{}", std::process::id()));
        let path = path.to_string_lossy().into_owned();
        with_state_path(&path, || {
            std::fs::write(&path, "color=#ff0000").unwrap();
            std::fs::write(format!("{}.tmp", path), "partial").unwrap();
            clear_state_file();
            assert!(!std::path::Path::new(&path).exists(), "state file removed on exit");
            assert!(
                !std::path::Path::new(&format!("{}.tmp", path)).exists(),
                "tmp removed on exit"
            );
        });
    }

    #[test]
    fn stale_cleanup_keeps_fresh_removes_old() {
        let path = std::env::temp_dir().join(format!("sharkvis-stale-{}", std::process::id()));
        let path = path.to_string_lossy().into_owned();
        with_state_path(&path, || {
            std::fs::write(&path, "color=#ff0000").unwrap();
            remove_stale_state();
            assert!(std::path::Path::new(&path).exists(), "fresh file kept for live instance");
            let f = std::fs::File::options().write(true).open(&path).unwrap();
            let old = std::time::SystemTime::now() - std::time::Duration::from_secs(30);
            f.set_modified(old).unwrap();
            drop(f);
            remove_stale_state();
            assert!(!std::path::Path::new(&path).exists(), "crashed run's file removed");
        });
    }

    #[test]
    fn cleanup_disabled_writer_is_noop() {
        let _g = env_guard();
        let path = std::env::temp_dir().join(format!("sharkvis-noop-{}", std::process::id()));
        let path = path.to_string_lossy().into_owned();
        let prev_no = std::env::var_os("SHARKVIS_NO_STATE");
        unsafe {
            std::env::set_var("SHARKVIS_NO_STATE", "1");
            std::env::set_var("SHARKVIS_STATE", &path);
        }
        std::fs::write(&path, "color=#ff0000").unwrap();
        clear_state_file();
        remove_stale_state();
        assert!(std::path::Path::new(&path).exists(), "disabled writer touches nothing");
        let _ = std::fs::remove_file(&path);
        unsafe {
            std::env::remove_var("SHARKVIS_STATE");
        }
        if let Some(v) = prev_no {
            unsafe {
                std::env::set_var("SHARKVIS_NO_STATE", v);
            }
        } else {
            unsafe {
                std::env::remove_var("SHARKVIS_NO_STATE");
            }
        }
    }

    fn with_xdg_rt(dir: &str, f: impl FnOnce()) {
        let _g = env_guard();
        let prev_rt = std::env::var_os("XDG_RUNTIME_DIR");
        let prev_state = std::env::var_os("SHARKVIS_STATE");
        let prev_no = std::env::var_os("SHARKVIS_NO_STATE");
        unsafe {
            std::env::remove_var("SHARKVIS_NO_STATE");
            std::env::remove_var("SHARKVIS_STATE");
            std::env::set_var("XDG_RUNTIME_DIR", dir);
        }
        f();
        if let Some(v) = prev_rt {
            unsafe {
                std::env::set_var("XDG_RUNTIME_DIR", v);
            }
        } else {
            unsafe {
                std::env::remove_var("XDG_RUNTIME_DIR");
            }
        }
        if let Some(v) = prev_state {
            unsafe {
                std::env::set_var("SHARKVIS_STATE", v);
            }
        }
        if let Some(v) = prev_no {
            unsafe {
                std::env::set_var("SHARKVIS_NO_STATE", v);
            }
        }
    }

    fn backdate(path: &std::path::Path, secs: u64) {
        let f = std::fs::File::options().write(true).open(path).unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(secs);
        f.set_modified(old).unwrap();
    }

    #[test]
    fn session_sibling_paths() {
        let pid = own_pid();
        assert_eq!(
            session_sibling("/run/user/1000/sharkvis/state"),
            Some(format!("/run/user/1000/sharkvis/state-{}", pid))
        );
        assert_eq!(session_sibling("/tmp/sharkvis-1000.state"), None);
        assert_eq!(session_sibling("config.toml"), None);
        assert_eq!(session_sibling("/x/sharkvis/state"), Some(format!("/x/sharkvis/state-{}", pid)));
    }

    #[test]
    fn body_carries_session_keys() {
        let path = std::env::temp_dir().join(format!("sharkvis-sess-{}", std::process::id()));
        let path = path.to_string_lossy().into_owned();
        with_state_path(&path, || {
            let mut w = StateWriter::new();
            assert!(w.custom, "override is a custom path");
            w.update(0.5, 0.4, 0.5, 0.5, &LiveEnds::Rgb((0, 0, 255), (255, 0, 0)), 100.0, 100);
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(text.contains("started="), "session id published, got {}", text);
            assert!(text.contains(&format!("pid={}", own_pid())), "got {}", text);
            let _ = std::fs::remove_file(&path);
        });
    }

    #[test]
    fn default_writes_session_and_legacy() {
        let rt = std::env::temp_dir().join(format!("fake-rt-{}", std::process::id()));
        let rt = rt.to_string_lossy().into_owned();
        with_xdg_rt(&rt, || {
            let mut w = StateWriter::new();
            assert!(!w.custom);
            w.update(0.5, 0.4, 0.5, 0.5, &LiveEnds::Rgb((0, 0, 255), (255, 0, 0)), 100.0, 100);
            let legacy = format!("{}/sharkvis/state", rt);
            let sess = format!("{}/sharkvis/state-{}", rt, own_pid());
            let a = std::fs::read_to_string(&legacy).unwrap();
            let b = std::fs::read_to_string(&sess).unwrap();
            assert_eq!(a, b, "same body both places");
            assert!(a.contains("started="), "got {}", a);
            let _ = std::fs::remove_file(&legacy);
            let _ = std::fs::remove_file(&sess);
            let _ = std::fs::remove_dir(format!("{}/sharkvis", rt));
            let _ = std::fs::remove_dir(&rt);
        });
    }

    #[test]
    fn sweep_keeps_fresh_sessions() {
        let dir = std::env::temp_dir().join(format!("sweep-{}", std::process::id()));
        let dir = dir.join("sharkvis");
        std::fs::create_dir_all(&dir).unwrap();
        let old = dir.join("state-111");
        let fresh = dir.join("state-222");
        let bare = dir.join("state");
        let other = dir.join("notes.txt");
        std::fs::write(&old, "x").unwrap();
        std::fs::write(format!("{}.tmp", old.display()), "x").unwrap();
        std::fs::write(&fresh, "x").unwrap();
        std::fs::write(&bare, "x").unwrap();
        std::fs::write(&other, "x").unwrap();
        backdate(&old, 30);
        backdate(&bare, 30);
        sweep_session_dir(&dir);
        assert!(!old.exists(), "stale session removed");
        assert!(!std::path::Path::new(&format!("{}.tmp", old.display())).exists());
        assert!(fresh.exists(), "live session kept");
        assert!(bare.exists(), "bare legacy file is not sweep's job");
        assert!(other.exists(), "unrelated files kept");
        let _ = std::fs::remove_file(&fresh);
        let _ = std::fs::remove_file(&bare);
        let _ = std::fs::remove_file(&other);
        let _ = std::fs::remove_dir(&dir);
        let _ = std::fs::remove_dir(dir.parent().unwrap());
    }

    #[test]
    fn clear_removes_session_too() {
        let rt = std::env::temp_dir().join(format!("fake-rt2-{}", std::process::id()));
        let rt = rt.to_string_lossy().into_owned();
        with_xdg_rt(&rt, || {
            let legacy = format!("{}/sharkvis/state", rt);
            let sess = format!("{}/sharkvis/state-{}", rt, own_pid());
            std::fs::create_dir_all(format!("{}/sharkvis", rt)).unwrap();
            std::fs::write(&legacy, "x").unwrap();
            std::fs::write(&sess, "x").unwrap();
            clear_state_file();
            assert!(!std::path::Path::new(&legacy).exists());
            assert!(!std::path::Path::new(&sess).exists());
            let _ = std::fs::remove_dir(format!("{}/sharkvis", rt));
            let _ = std::fs::remove_dir(&rt);
        });
    }

    #[test]
    fn sens_published_and_restored() {
        let rt = std::env::temp_dir().join(format!("fake-rt3-{}", std::process::id()));
        let rt = rt.to_string_lossy().into_owned();
        with_xdg_rt(&rt, || {
            let path = format!("{}/sharkvis/state", rt);
            std::fs::create_dir_all(format!("{}/sharkvis", rt)).unwrap();
            let mut w = StateWriter::new();
            w.path = Some(path.clone());
            w.dir_ready = true;
            w.update(0.5, 0.4, 0.5, 0.5, &LiveEnds::Rgb((0, 0, 255), (255, 0, 0)), 7.654321, 100);
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(text.contains("sens=7.654321"), "sens field, got {}", text);
            let got = read_sens();
            assert!(got.is_some_and(|v| (v - 7.654321).abs() < 1e-6));
            let _ = std::fs::remove_file(&path);
            let _ = std::fs::remove_dir(format!("{}/sharkvis", rt));
            let _ = std::fs::remove_dir(&rt);
        });
    }

    #[test]
    fn sens_rejected_when_stale_or_garbage() {
        let rt = std::env::temp_dir().join(format!("fake-rt4-{}", std::process::id()));
        let rt = rt.to_string_lossy().into_owned();
        with_xdg_rt(&rt, || {
            let path = format!("{}/sharkvis/state", rt);
            std::fs::create_dir_all(format!("{}/sharkvis", rt)).unwrap();
            std::fs::write(&path, "energy=0.5 sens=nan started=1 pid=1\n").unwrap();
            assert_eq!(read_sens(), None);
            std::fs::write(&path, "energy=0.5 started=1 pid=1\n").unwrap();
            assert_eq!(read_sens(), None);
            let _ = std::fs::remove_file(&path);
            let _ = std::fs::remove_dir(format!("{}/sharkvis", rt));
            let _ = std::fs::remove_dir(&rt);
        });
    }
}
