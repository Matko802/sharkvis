use std::ffi::CString;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::style::Style;
use ratatui::Terminal;

mod audio;
mod config;
mod cover;
mod crypto;
mod dsp;
mod fft;
mod lyrics;
mod mpris;
mod musixmatch;
mod palette;
mod providers;
mod pulse;
mod raw;
mod render;
mod settings;
mod state;
mod term;

use crate::audio::Audio;
use crate::config::{config_default_path, config_load, config_save, colors_mode, Config};
use crate::cover::CoverWorker;
use crate::dsp::Dsp;
use crate::lyrics::{FetchOpts, LyricWorker};
use crate::mpris::{Track, TrackWorker};
use crate::render::{RenderMode, Renderer};
use crate::settings::{SettingsUi, CH_AUDIO, CH_DSP, CH_EDITOR, CH_LAYOUT};
use crate::term::{
    term_cell_aspect, term_mouse_enter, term_mouse_leave, term_raw_enter, term_raw_restore,
    term_winsize, KEY_BACKSPACE, KEY_CHAR, KEY_DOWN, KEY_ENTER, KEY_ESC, KEY_LEFT, KEY_NONE,
    KEY_RIGHT, KEY_UP,
};

const VIS_EPS: f64 = 0.001;
const VERSION: &str = env!("CARGO_PKG_VERSION");

static G_SIG: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_sig: libc::c_int) {
    G_SIG.store(true, Ordering::SeqCst);
}

extern "C" fn on_fatal(sig: libc::c_int) {
    const RESTORE: &[u8] = b"\x1b[?25h\x1b[0m\x1b[?1000l\x1b[?1006l\x1b[?1049l";
    unsafe {
        let _ = libc::write(1, RESTORE.as_ptr() as *const libc::c_void, RESTORE.len());
        term_raw_restore(0);
        libc::_exit(128 + sig);
    }
}

fn set_handler(sig: libc::c_int, handler: extern "C" fn(libc::c_int)) {
    let mut sa: libc::sigaction = unsafe { std::mem::zeroed() };
    sa.sa_sigaction = handler as libc::sighandler_t;
    unsafe {
        libc::sigaction(sig, &sa, std::ptr::null_mut());
    }
}

fn usage() {
    println!("usage: sharkvis [-p config_file] [--raw [--bars N] [--fps N] [--raw-mode bars|wave|oscilloscope]]");
    println!("  --raw: print bar levels (0-100, ';'-separated, one line per frame) to stdout");
    println!("  g - settings, q - quit");
}

fn print_version() {
    println!("sharkvis {}", VERSION);
}

fn panel_width_for(cols: u32) -> usize {
    let mut pw = cols / 3;
    if pw < 28 {
        pw = 28;
    }
    if pw > 44 {
        pw = 44;
    }
    if pw >= cols {
        pw = if cols > 2 { cols / 2 } else { 1 };
    }
    if pw < 1 {
        pw = 1;
    }
    pw as usize
}

fn bar_count_for(cols: u32, cfg: &Config) -> usize {
    let step = cfg.bar_width + cfg.bar_spacing;
    let avail = if step > 0 { (cols as usize) / step } else { cols as usize };
    let b = if cfg.bars > 0 { cfg.bars } else { avail };
    if b < 1 {
        1
    } else {
        b
    }
}

fn yscale_for(fd: i32) -> usize {
    ((2.0 / term_cell_aspect(fd)).round() as usize).clamp(1, 4)
}

fn per_ch_left(bars: usize, channels: u32) -> usize {
    if channels > 1 && bars > 1 {
        (bars + 1) / 2
    } else {
        bars
    }
}

fn per_ch_right(bars: usize, channels: u32) -> usize {
    if channels > 1 && bars > 1 {
        bars / 2
    } else {
        bars
    }
}

fn is_k(key: i32, cp: &[u8], ch: u8) -> bool {
    if key == ch as i32 {
        return true;
    }
    if key == KEY_CHAR && cp.first() == Some(&ch) {
        return true;
    }
    false
}

fn map_key(ev: &KeyEvent, cp: &mut [u8; 8]) -> (i32, usize) {
    if ev.kind == KeyEventKind::Release {
        return (KEY_NONE, 0);
    }
    if ev.modifiers.contains(KeyModifiers::CONTROL) {
        if let KeyCode::Char(c) = ev.code {
            if c.is_ascii_alphabetic() {
                let lower = c.to_ascii_lowercase() as u8;
                return ((lower - b'a' + 1) as i32, 0);
            }
            if ('4'..='7').contains(&c) {
                return ((c as u8 - b'4' + 0x1c) as i32, 0);
            }
            if c == ' ' {
                return (0, 0);
            }
        }
    }
    match ev.code {
        KeyCode::Char(c) => {
            let mut buf = [0u8; 4];
            let bytes = c.encode_utf8(&mut buf).as_bytes();
            let n = bytes.len().min(8);
            cp[..n].copy_from_slice(&bytes[..n]);
            (KEY_CHAR, n)
        }
        KeyCode::Enter => (KEY_ENTER, 0),
        KeyCode::Backspace => (KEY_BACKSPACE, 0),
        KeyCode::Esc => (KEY_ESC, 0),
        KeyCode::Up => (KEY_UP, 0),
        KeyCode::Down => (KEY_DOWN, 0),
        KeyCode::Left => (KEY_LEFT, 0),
        KeyCode::Right => (KEY_RIGHT, 0),
        KeyCode::Tab => (b'\t' as i32, 0),
        _ => (KEY_NONE, 0),
    }
}

fn run_editor(path: &str, terminal: &mut Terminal<CrosstermBackend<std::io::Stdout>>) {
    let _ = terminal.show_cursor();
    let _ = execute!(std::io::stdout(), LeaveAlternateScreen);
    term_raw_restore(0);

    let old_int = unsafe { libc::signal(libc::SIGINT, libc::SIG_IGN) };
    let pid = unsafe { libc::fork() };
    if pid == 0 {
        let cpath = CString::new(path).unwrap();
        let prog = CString::new("nano").unwrap();
        unsafe {
            libc::signal(libc::SIGINT, libc::SIG_DFL);
            libc::execlp(prog.as_ptr(), prog.as_ptr(), cpath.as_ptr(), std::ptr::null::<libc::c_char>());
            libc::_exit(127);
        }
    }
    if pid > 0 {
        let mut status: libc::c_int = 0;
        loop {
            let r = unsafe { libc::waitpid(pid, &mut status, 0) };
            if r >= 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                break;
            }
        }
        if libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 127 {
            eprintln!("sharkvis: could not launch nano");
        }
    }
    unsafe { libc::signal(libc::SIGINT, old_int) };

    term_raw_enter(0);
    let _ = execute!(std::io::stdout(), EnterAlternateScreen);
    let _ = terminal.clear();
}

fn distinct_pair(lo: (u8, u8, u8), hi: (u8, u8, u8)) -> ((u8, u8, u8), (u8, u8, u8)) {
    if lo != hi {
        return (lo, hi);
    }
    let lum = 0.299 * lo.0 as f32 + 0.587 * lo.1 as f32 + 0.114 * lo.2 as f32;
    let t = if lum > 127.5 { 0 } else { 255 };
    let mix = |a: u8| (a as f32 + (t as f32 - a as f32) * 0.45 + 0.5) as u8;
    (lo, (mix(lo.0), mix(lo.1), mix(lo.2)))
}

fn parse_logo_specs_text(text: &str) -> Option<(String, String)> {
    let mut lo = None;
    let mut hi = None;
    for tok in text.split(|c: char| c.is_whitespace() || c == ',') {
        if let Some(v) = tok.strip_prefix("low=") {
            if !v.is_empty() {
                lo = Some(v.to_string());
            }
        } else if let Some(v) = tok.strip_prefix("high=") {
            if !v.is_empty() {
                hi = Some(v.to_string());
            }
        }
    }
    match (lo, hi) {
        (Some(l), Some(h)) => Some((l, h)),
        _ => None,
    }
}

fn logo_specs() -> Option<(String, String)> {
    if let Ok(p) = std::env::var("SHARKVIS_LOGO_COLORS") {
        if !p.trim().is_empty() {
            if let Ok(text) = std::fs::read_to_string(&p) {
                if let Some(pair) = parse_logo_specs_text(&text) {
                    return Some(pair);
                }
            }
            return None;
        }
    }
    let uid = unsafe { libc::getuid() };
    let mut paths = Vec::new();
    if let Ok(rt) = std::env::var("XDG_RUNTIME_DIR") {
        let t = rt.trim_end_matches('/');
        if !t.is_empty() {
            paths.push(format!("{}/sharkvis/logo_colors", t));
        }
    }
    paths.push(format!("/tmp/sharkvis-{}-logo-colors", uid));
    for p in paths {
        let text = match std::fs::read_to_string(&p) {
            Ok(t) => t,
            Err(_) => continue,
        };
        if let Some(pair) = parse_logo_specs_text(&text) {
            return Some(pair);
        }
    }
    None
}

fn apply_spec_pair(rnd: &mut Renderer, lo_spec: &str, hi_spec: &str, synth: bool) -> bool {
    use crate::config::{color_to_rgb_any, parse_index_spec};
    let lo_idx = parse_index_spec(lo_spec);
    let hi_idx = parse_index_spec(hi_spec);
    if let (Some(a), Some(b)) = (lo_idx, hi_idx) {
        rnd.grad_idx = Some((a, b));
        return true;
    }
    let lo_rgb = color_to_rgb_any(lo_spec);
    let hi_rgb = color_to_rgb_any(hi_spec);
    match (lo_rgb, hi_rgb) {
        (Some((lr, lg, lb)), Some((hr, hg, hb))) => {
            let (lo, hi) = if synth {
                distinct_pair(
                    (lr as u8, lg as u8, lb as u8),
                    (hr as u8, hg as u8, hb as u8),
                )
            } else {
                (
                    (lr as u8, lg as u8, lb as u8),
                    (hr as u8, hg as u8, hb as u8),
                )
            };
            rnd.grad_lo = ((lo.0 as u32) << 16) | ((lo.1 as u32) << 8) | lo.2 as u32;
            rnd.grad_hi = ((hi.0 as u32) << 16) | ((hi.1 as u32) << 8) | hi.2 as u32;
            rnd.grad_idx = None;
            true
        }
        _ => {
            let mut ok = false;
            if let Some((r, g, b)) = lo_rgb {
                rnd.grad_lo = (r << 16) | (g << 8) | b;
                ok = true;
            }
            if let Some((r, g, b)) = hi_rgb {
                rnd.grad_hi = (r << 16) | (g << 8) | b;
                ok = true;
            }
            if ok {
                rnd.grad_idx = None;
            }
            ok
        }
    }
}

fn apply_colors(
    rnd: &mut Renderer,
    cfg: &Config,
    cover: Option<((u8, u8, u8), (u8, u8, u8))>,
) {
    let before = (
        rnd.grad_lo,
        rnd.grad_hi,
        rnd.color_256,
        rnd.grad_amt,
        rnd.grad_idx.clone(),
    );
    rnd.color_256 = cfg.color_256;
    rnd.grad_amt = if crate::config::colors_mode(&cfg.colors) == 1 {
        2
    } else {
        cfg.gradient_amt
    };
    let mut done = false;
    if crate::config::colors_mode(&cfg.colors) == 2 {
        if let Some((lo, hi)) = cover {
            done = apply_rgb_pair(rnd, lo, hi);
        }
    } else if crate::config::colors_mode(&cfg.colors) == 1 {
        if let Some((lo, hi)) = logo_specs() {
            done = apply_spec_pair(rnd, &lo, &hi, true);
        }
    }
    if !done {
        apply_spec_pair(rnd, &cfg.gradient_low, &cfg.gradient_high, false);
    }
    let after = (
        rnd.grad_lo,
        rnd.grad_hi,
        rnd.color_256,
        rnd.grad_amt,
        rnd.grad_idx.clone(),
    );
    if after != before {
        rnd.clear();
    }
}

fn apply_rgb_pair(
    rnd: &mut Renderer,
    lo: (u8, u8, u8),
    hi: (u8, u8, u8),
) -> bool {
    let (lo, hi) = distinct_pair(lo, hi);
    rnd.grad_lo = ((lo.0 as u32) << 16) | ((lo.1 as u32) << 8) | lo.2 as u32;
    rnd.grad_hi = ((hi.0 as u32) << 16) | ((hi.1 as u32) << 8) | hi.2 as u32;
    rnd.grad_idx = None;
    true
}

fn apply_settings(
    dsp: &mut [Dsp; 2],
    rnd: &mut Renderer,
    audio: &mut Audio,
    cfg: &mut Config,
    bars: &mut usize,
    heights: &mut [Vec<f64>; 2],
    last_h: &mut [Vec<f64>; 2],
    rows: u32,
    cols: u32,
    chmask: u32,
    audio_reinit: bool,
    x_off: usize,
    cover: Option<((u8, u8, u8), (u8, u8, u8))>,
) {
    let new_bars = bar_count_for(cols, cfg);
    let pcl = per_ch_left(new_bars, cfg.channels);
    let pcr = per_ch_right(new_bars, cfg.channels);

    if (chmask & (CH_DSP | CH_AUDIO)) != 0 || new_bars != *bars {
        let per = [pcl, pcr];
        for ch in 0..2 {
            let saved_sens = dsp[ch].sens;
            let saved_sens_init = dsp[ch].sens_init;
            dsp[ch] = Dsp::new(
                per[ch],
                cfg.sample_rate,
                cfg.autosens,
                cfg.noise_reduction,
                cfg.lower_cutoff,
                cfg.higher_cutoff,
            );
            dsp[ch].sens = saved_sens;
            dsp[ch].sens_init = saved_sens_init;
            dsp[ch].display_fps = cfg.framerate.max(1) as f64;
        }
    }

    if new_bars != *bars {
        heights[0] = vec![0.0; new_bars];
        heights[1] = vec![0.0; new_bars];
        last_h[0] = vec![0.0; new_bars];
        last_h[1] = vec![0.0; new_bars];
        *bars = new_bars;
        rnd.resize(rows as usize, cols as usize, new_bars);
    }

    rnd.bar_width = cfg.bar_width;
    rnd.bar_spacing = cfg.bar_spacing;
    rnd.color_256 = cfg.color_256;
    rnd.grad_amt = cfg.gradient_amt;
    rnd.wave_sm = cfg.wave_smoothing;
    rnd.wave_fps = cfg.framerate;
    apply_colors(rnd, cfg, cover);
    let m = if cfg.mode.is_empty() { "bars" } else { cfg.mode.as_str() };
    rnd.set_mode(Renderer::mode_parse(m));
    rnd.set_glyphs(Some(&cfg.chars));
    rnd.set_wave(cfg.sample_rate);
    rnd.set_offset(x_off);
    rnd.clear();

    if chmask != 0 {
        heights[0].fill(0.0);
        heights[1].fill(0.0);
    }

    if audio_reinit {
        audio.stop();
        *audio = Audio::new(dsp[0].render_frame_size());
        audio.start(&cfg.source, cfg.sample_rate, cfg.channels);
    }
}

fn clamp_cfg(cfg: &mut Config) {
    if cfg.bar_width < 1 {
        cfg.bar_width = 1;
    }
    if cfg.bar_width > 8 {
        cfg.bar_width = 8;
    }
    if cfg.bar_spacing > 4 {
        cfg.bar_spacing = 4;
    }
    if cfg.bars > 256 {
        cfg.bars = 256;
    }
    if cfg.framerate < 1 {
        cfg.framerate = 1;
    }
    if cfg.framerate > 240 {
        cfg.framerate = 240;
    }
    if cfg.sensitivity < 0.1 {
        cfg.sensitivity = 0.1;
    }
    if cfg.noise_reduction < 0.0 {
        cfg.noise_reduction = 0.0;
    }
    if cfg.noise_reduction > 1.0 {
        cfg.noise_reduction = 1.0;
    }
    if cfg.wave_smoothing.is_nan() {
        cfg.wave_smoothing = 0.5;
    } else {
        cfg.wave_smoothing = cfg.wave_smoothing.clamp(0.0, 0.95);
    }
    if cfg.lower_cutoff < 1 {
        cfg.lower_cutoff = 1;
    }
    if cfg.lower_cutoff > 24000 {
        cfg.lower_cutoff = 24000;
    }
    if cfg.higher_cutoff < 2 {
        cfg.higher_cutoff = 2;
    }
    if cfg.higher_cutoff > 24000 {
        cfg.higher_cutoff = 24000;
    }
    if cfg.higher_cutoff <= cfg.lower_cutoff {
        cfg.higher_cutoff = cfg.lower_cutoff.saturating_add(1).clamp(2, 24000);
        if cfg.higher_cutoff <= cfg.lower_cutoff {
            cfg.lower_cutoff = cfg.higher_cutoff.saturating_sub(1).max(1);
        }
    }
    if cfg.sample_rate < 8000 {
        cfg.sample_rate = 8000;
    }
    if cfg.sample_rate > 192000 {
        cfg.sample_rate = 192000;
    }
    if cfg.gradient_amt < 1 {
        cfg.gradient_amt = 1;
    }
    if cfg.gradient_amt > 256 {
        cfg.gradient_amt = 256;
    }
    if cfg.channels < 1 {
        cfg.channels = 1;
    }
    if cfg.channels > 2 {
        cfg.channels = 2;
    }

    if cfg.mode == "text" {
        cfg.mode = "lyrics".to_string();
    }
    if cfg.text_align != "left" && cfg.text_align != "center" {
        cfg.text_align = "center".to_string();
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut cfgpath: Option<String> = None;
    let mut raw = false;
    let mut raw_bars: Option<usize> = None;
    let mut raw_fps: Option<u32> = None;
    let mut raw_mode: Option<crate::raw::RawMode> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-p" => {
                if i + 1 < args.len() {
                    i += 1;
                    cfgpath = Some(args[i].clone());
                }
            }
            "--raw" => {
                raw = true;
            }
            "--bars" => {
                if i + 1 < args.len() {
                    i += 1;
                    raw_bars = args[i].parse::<usize>().ok();
                }
            }
            "--fps" => {
                if i + 1 < args.len() {
                    i += 1;
                    raw_fps = args[i].parse::<u32>().ok();
                }
            }
            "--raw-mode" => {
                if i + 1 < args.len() {
                    i += 1;
                    raw_mode = crate::raw::parse_mode(&args[i]);
                }
            }
            "-h" | "--help" => {
                usage();
                return;
            }
            "-v" | "--version" => {
                print_version();
                return;
            }
            other => {
                eprintln!("sharkvis: unknown option '{}'", other);
                usage();
                std::process::exit(1);
            }
        }
        i += 1;
    }

    let mut cfg = Config::default();

    let mut g_debug = false;
    let mut g_dbg: Option<std::fs::File> = None;
    if std::env::var_os("SHARKVIS_DEBUG").is_some() {
        g_debug = true;
        g_dbg = std::fs::File::create("/tmp/sharkvis_dbg.log").ok();
    }

    let save_path;
    if let Some(p) = &cfgpath {
        save_path = p.clone();
        if !config_load(&mut cfg, &save_path) {
            eprintln!("sharkvis: error loading config {}", save_path);
            std::process::exit(1);
        }
    } else {
        save_path = config_default_path();
        if std::path::Path::new(&save_path).exists() && !config_load(&mut cfg, &save_path) {
            eprintln!("sharkvis: error loading config {}, using defaults", save_path);
        }
    }

    clamp_cfg(&mut cfg);

    if raw {
        let bars = raw_bars.unwrap_or(if cfg.bars > 0 { cfg.bars } else { 48 });
        let fps = raw_fps.unwrap_or(cfg.framerate.clamp(1, 240));
        let mode = raw_mode.unwrap_or(crate::raw::RawMode::Bars);
        std::process::exit(crate::raw::run_raw(&cfg, bars, fps, mode));
    }

    let mut rows = 24u32;
    let mut cols = 80u32;
    if !term_winsize(1, &mut rows, &mut cols) {
        rows = 24;
        cols = 80;
    }

    let mut bars = bar_count_for(cols, &cfg);
    let per = [
        per_ch_left(bars, cfg.channels),
        per_ch_right(bars, cfg.channels),
    ];

    let mut dsp: [Dsp; 2] = [
        Dsp::new(
            per[0],
            cfg.sample_rate,
            cfg.autosens,
            cfg.noise_reduction,
            cfg.lower_cutoff,
            cfg.higher_cutoff,
        ),
        Dsp::new(
            per[1],
            cfg.sample_rate,
            cfg.autosens,
            cfg.noise_reduction,
            cfg.lower_cutoff,
            cfg.higher_cutoff,
        ),
    ];
    dsp[0].display_fps = cfg.framerate.max(1) as f64;
    dsp[1].display_fps = cfg.framerate.max(1) as f64;

    if let Some(rsens) = state::read_sens() {
        dsp[0].sens = rsens;
        dsp[0].sens_init = false;
        dsp[1].sens = rsens;
        dsp[1].sens_init = false;
    }

    let mut audio = Audio::new(dsp[0].render_frame_size());
    audio.start(&cfg.source, cfg.sample_rate, cfg.channels);

    if !term_raw_enter(0) {
        eprintln!("sharkvis: not a terminal");
        audio.stop();
        return;
    }

    set_handler(libc::SIGINT, on_signal);
    set_handler(libc::SIGTERM, on_signal);
    set_handler(libc::SIGHUP, on_signal);
    set_handler(libc::SIGSEGV, on_fatal);
    set_handler(libc::SIGABRT, on_fatal);
    set_handler(libc::SIGBUS, on_fatal);
    set_handler(libc::SIGFPE, on_fatal);
    set_handler(libc::SIGILL, on_fatal);

    let mut terminal = match Terminal::new(CrosstermBackend::new(std::io::stdout())) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("sharkvis: could not initialize terminal: {}", e);
            term_raw_restore(0);
            audio.stop();
            return;
        }
    };
    let _ = execute!(std::io::stdout(), EnterAlternateScreen);
    let _ = terminal.clear();
    let _ = terminal.hide_cursor();

    let mut rnd = Renderer::new(
        rows as usize,
        cols as usize,
        cfg.bar_width,
        cfg.bar_spacing,
        bars,
    );
    apply_colors(&mut rnd, &cfg, None);
    rnd.wave_sm = cfg.wave_smoothing;
    rnd.wave_fps = cfg.framerate;
    let m = if cfg.mode.is_empty() { "bars" } else { cfg.mode.as_str() };
    rnd.set_mode(Renderer::mode_parse(m));
    rnd.set_glyphs(Some(&cfg.chars));
    rnd.set_wave(cfg.sample_rate);
    let mut auto_yscale = yscale_for(1);
    rnd.yscale = auto_yscale;

    let mut heights: [Vec<f64>; 2] = [vec![0.001; bars], vec![0.001; bars]];
    let mut last_h: [Vec<f64>; 2] = [vec![0.001; bars], vec![0.001; bars]];

    let mut audio_backoff_ms: u64 = 500;
    let mut audio_retry_at = Instant::now();

    let mut st = SettingsUi::default();
    let mut in_settings = false;
    let mut force_draw = true;
    let mut last_static_draw = Instant::now();
    let mut chmask: u32 = 0;

    let mut cfg_dirty = false;
    let had_file = std::path::Path::new(&save_path).exists();

    let mut last_color_check = Instant::now();
    let mut last_color_stamp: Option<(std::time::SystemTime, u64)> = None;
    let mut lyric = LyricWorker::new();
    let mut track = Track::default();
    let mut last_lyric_shown = String::new();
    let mut search_buf: Option<String> = None;
    let mut last_provider = cfg.provider.clone();
    let mut cover = CoverWorker::new();
    let mut cover_colors: Option<((u8, u8, u8), (u8, u8, u8))> = None;
    let mut track_worker = TrackWorker::new();

    let mut next = Instant::now();
    let mut live = state::StateWriter::new();

    let mut gate_open = false;

    state::remove_stale_state();

    let rc = 0;
    while !G_SIG.load(Ordering::SeqCst) {
        let t_frame0 = if g_debug { Some(Instant::now()) } else { None };
        let mut last_bytes = 0usize;
        let mut t_write_us: i64 = -1;
        let mut drew = false;

        let mut cp = [0u8; 8];
        let mut key = KEY_NONE;
        let mut clen = 0usize;
        let mut mouse_pos: Option<(u32, u32)> = None;
        let mut pending_resize: Option<(u32, u32)> = None;
        while event::poll(Duration::ZERO).unwrap_or(false) {
            match event::read() {
                Ok(Event::Key(kev)) => {
                    let (k, l) = map_key(&kev, &mut cp);
                    if k != KEY_NONE {
                        key = k;
                        clen = l;
                        break;
                    }
                }
                Ok(Event::Mouse(mev)) => match mev.kind {
                    MouseEventKind::Down(_) => {
                        mouse_pos = Some((mev.column as u32 + 1, mev.row as u32 + 1));
                        break;
                    }
                    MouseEventKind::ScrollUp => {
                        key = KEY_UP;
                        clen = 0;
                        break;
                    }
                    MouseEventKind::ScrollDown => {
                        key = KEY_DOWN;
                        clen = 0;
                        break;
                    }
                    _ => {}
                },
                Ok(Event::Resize(w, h)) => {
                    pending_resize = Some((w as u32, h as u32));
                }
                _ => {}
            }
        }

        if search_buf.is_some() {
            match key {
                KEY_ESC => {
                    search_buf = None;
                    force_draw = true;
                }
                KEY_ENTER => {
                    if let Some(q) = search_buf.take() {
                        let q = q.trim().to_string();
                        if !q.is_empty() {
                            let (a, t) = match q.split_once(" - ") {
                                Some((a, t)) => (a.to_string(), t.to_string()),
                                None => (String::new(), q),
                            };
                            lyric.search_override(a, t);
                            force_draw = true;
                        }
                    }
                }
                KEY_BACKSPACE => {
                    if let Some(b) = search_buf.as_mut() {
                        b.pop();
                        force_draw = true;
                    }
                }
                KEY_CHAR => {
                    let chunk = std::str::from_utf8(&cp[..clen]).unwrap_or("").to_string();
                    if let Some(b) = search_buf.as_mut() {
                        for c in chunk.chars() {
                            if !c.is_control() && b.len() < 120 {
                                b.push(c);
                            }
                        }
                        force_draw = true;
                    }
                }
                _ => {}
            }
        } else if in_settings {
            if is_k(key, &cp[..clen], b'g') || is_k(key, &cp[..clen], b'G') || key == KEY_ESC {
                in_settings = false;
                term_mouse_leave();
                apply_settings(
                    &mut dsp, &mut rnd, &mut audio, &mut cfg, &mut bars, &mut heights, &mut last_h,
                    rows, cols, chmask, (chmask & CH_AUDIO) != 0, 0, cover_colors,
                );
                chmask = 0;
                force_draw = true;
                if !config_save(&cfg, &save_path) {
                    eprintln!("sharkvis: could not save config to {}", save_path);
                }
            } else if is_k(key, &cp[..clen], b'q')
                || is_k(key, &cp[..clen], b'Q')
                || key == 3
            {
                break;
            } else {
                if let Some((mx, my)) = mouse_pos {
                    st.click(&mut cfg, my, mx, panel_width_for(cols), &mut chmask);
                } else {
                    st.key(
                        &mut cfg,
                        key,
                        if key == KEY_CHAR { Some(&cp[..clen]) } else { None },
                        &mut chmask,
                    );
                }
                if (chmask & CH_EDITOR) != 0 {
                    if !config_save(&cfg, &save_path) {
                        eprintln!("sharkvis: could not save config to {}", save_path);
                    }
                    term_mouse_leave();
                    run_editor(&save_path, &mut terminal);
                    term_mouse_enter();
                    if !config_load(&mut cfg, &save_path) {
                        eprintln!("sharkvis: error loading config {}", save_path);
                    }
    clamp_cfg(&mut cfg);
                    chmask = CH_LAYOUT | CH_DSP | CH_AUDIO;
                }
                if chmask != 0 {
                    apply_settings(
                        &mut dsp, &mut rnd, &mut audio, &mut cfg, &mut bars, &mut heights,
                        &mut last_h, rows, cols, chmask, (chmask & CH_AUDIO) != 0,
                        panel_width_for(cols), cover_colors,
                    );

                    cfg_dirty = true;
                    if !config_save(&cfg, &save_path) {
                        eprintln!("sharkvis: could not save config to {}", save_path);
                    }
                    chmask = 0;
                    force_draw = true;
                }
            }
        } else {
            if is_k(key, &cp[..clen], b'g') || is_k(key, &cp[..clen], b'G') {
                in_settings = true;
                chmask = 0;
                term_mouse_enter();
                rnd.set_offset(panel_width_for(cols));
                force_draw = true;
            } else if is_k(key, &cp[..clen], b'q')
                || is_k(key, &cp[..clen], b'Q')
                || key == 3
            {
                break;
            } else if rnd.mode == RenderMode::Lyrics {
                if is_k(key, &cp[..clen], b's') || is_k(key, &cp[..clen], b'S') {
                    search_buf = Some(String::new());
                    force_draw = true;
                } else if is_k(key, &cp[..clen], b'l') || is_k(key, &cp[..clen], b'L') {
                    let players = crate::mpris::player_list();
                    if !players.is_empty() {
                        let next = if track.player.is_empty() {
                            None
                        } else {
                            players.iter().position(|p| *p == track.player)
                        };
                        track_worker.set_manual(match next {
                            Some(i) if i + 1 < players.len() => Some(players[i + 1].clone()),
                            Some(_) => None,
                            None => Some(players[0].clone()),
                        });
                        force_draw = true;
                    }
                } else if is_k(key, &cp[..clen], b'r') || is_k(key, &cp[..clen], b'R') {
                    lyric.force_reload();
                    force_draw = true;
                } else if is_k(key, &cp[..clen], b'c') || is_k(key, &cp[..clen], b'C') {
                    cfg.text_align = if cfg.text_align == "left" { "center".to_string() } else { "left".to_string() };
                    cfg_dirty = true;
                    if !config_save(&cfg, &save_path) {
                        eprintln!("sharkvis: could not save config to {}", save_path);
                    }
                    force_draw = true;
                } else if is_k(key, &cp[..clen], b'a') || is_k(key, &cp[..clen], b'A') {
                    lyric.set_follow(!lyric.following(), track.position);
                    force_draw = true;
                } else if is_k(key, &cp[..clen], b'p') || is_k(key, &cp[..clen], b'P') {
                    const ORDER: [&str; 8] = [
                        "auto",
                        "lyrio",
                        "betterlyrics",
                        "lrcred",
                        "unison",
                        "lrclib",
                        "kugou",
                        "paxsenix",
                    ];
                    let cur = ORDER
                        .iter()
                        .position(|p| *p == cfg.provider)
                        .unwrap_or(0);
                    cfg.provider = ORDER[(cur + 1) % ORDER.len()].to_string();
                    lyric.poke();
                    cfg_dirty = true;
                    if !config_save(&cfg, &save_path) {
                        eprintln!("sharkvis: could not save config to {}", save_path);
                    }
                    force_draw = true;
                } else if is_k(key, &cp[..clen], b'+') || is_k(key, &cp[..clen], b'=') {
                    cfg.lyric_offset_ms = (cfg.lyric_offset_ms + 500).clamp(-10000, 10000);
                    cfg_dirty = true;
                    if !config_save(&cfg, &save_path) {
                        eprintln!("sharkvis: could not save config to {}", save_path);
                    }
                    force_draw = true;
                } else if is_k(key, &cp[..clen], b'-') || is_k(key, &cp[..clen], b'_') {
                    cfg.lyric_offset_ms = (cfg.lyric_offset_ms - 500).clamp(-10000, 10000);
                    cfg_dirty = true;
                    if !config_save(&cfg, &save_path) {
                        eprintln!("sharkvis: could not save config to {}", save_path);
                    }
                    force_draw = true;
                } else if is_k(key, &cp[..clen], b'0') {
                    cfg.lyric_offset_ms = 0;
                    cfg_dirty = true;
                    if !config_save(&cfg, &save_path) {
                        eprintln!("sharkvis: could not save config to {}", save_path);
                    }
                    force_draw = true;
                }
            }
        }

        if let Some((nc, nr)) = pending_resize {
            if nr > 0 && nc > 0 && (nr != rows || nc != cols) {
                let new_bars = bar_count_for(nc, &cfg);
                let new_bars = if new_bars < 1 { 1 } else { new_bars };
                let per = [
                    per_ch_left(new_bars, cfg.channels),
                    per_ch_right(new_bars, cfg.channels),
                ];
                cols = nc;
                rows = nr;
                bars = new_bars;
                for ch in 0..2 {
                    let saved_sens = dsp[ch].sens;
                    let saved_sens_init = dsp[ch].sens_init;
                    dsp[ch] = Dsp::new(
                        per[ch],
                        cfg.sample_rate,
                        cfg.autosens,
                        cfg.noise_reduction,
                        cfg.lower_cutoff,
                        cfg.higher_cutoff,
                    );
                    dsp[ch].sens = saved_sens;
                    dsp[ch].sens_init = saved_sens_init;
                    dsp[ch].display_fps = cfg.framerate.max(1) as f64;
                }
                heights[0] = vec![0.001; bars];
                heights[1] = vec![0.001; bars];
                last_h[0] = vec![0.001; bars];
                last_h[1] = vec![0.001; bars];
                rnd.resize(rows as usize, cols as usize, bars);
                auto_yscale = yscale_for(1);
                rnd.yscale = auto_yscale;
                if in_settings {
                    rnd.set_offset(panel_width_for(cols));
                }
                let _ = terminal.clear();
                force_draw = true;
            }
        }

        let (n, samples_l, samples_r) = audio.consume();
        if n > 0 {
            rnd.feed(samples_l, samples_r, n);
        }

        let disp_fps = cfg.framerate.max(1) as f64;
        dsp[0].display_fps = disp_fps;
        dsp[1].display_fps = disp_fps;
        dsp[0].execute(samples_l, n, &mut heights[0]);
        if cfg.channels > 1 {
            dsp[1].execute(samples_r.or(samples_l), n, &mut heights[1]);
        }
        if audio.failed() {
            if Instant::now() >= audio_retry_at {
                eprintln!("\nsharkvis: audio input failed: {}; retrying", audio.error());
                let mut na = Audio::new(dsp[0].render_frame_size());
                na.start(&cfg.source, cfg.sample_rate, cfg.channels);
                audio.stop();
                audio = na;
                for h in heights.iter_mut() {
                    h.fill(0.0);
                }
                dsp[0].flush();
                dsp[1].flush();
                audio_retry_at = Instant::now() + Duration::from_millis(audio_backoff_ms);
                if audio_backoff_ms < 5000 {
                    audio_backoff_ms *= 2;
                }
            }
        } else {
            audio_backoff_ms = 500;
        }

        let pcl = per_ch_left(bars, cfg.channels);
        let pcr = per_ch_right(bars, cfg.channels);
        dsp[0].sens_scale = cfg.sensitivity / 100.0;
        if cfg.channels > 1 {
            dsp[1].sens_scale = cfg.sensitivity / 100.0;
        }

        {
            let nbass = per_ch_left(bars, cfg.channels).max(2) / 4 + 1;
            let mut sum = 0.0f64;
            let mut cnt = 0usize;
            let mut bsum = 0.0f64;
            let mut bcnt = 0usize;
            let mut lsum = 0.0f64;
            let mut lcnt = 0usize;
            for i in 0..pcl.min(heights[0].len()) {
                sum += heights[0][i];
                cnt += 1;
                lsum += heights[0][i];
                lcnt += 1;
                if i < nbass {
                    bsum += heights[0][i];
                    bcnt += 1;
                }
            }
            let mut rsum = 0.0f64;
            let mut rcnt = 0usize;
            if cfg.channels > 1 {
                let nbass_r = pcr.max(2) / 4 + 1;
                for i in 0..pcr.min(heights[1].len()) {
                    sum += heights[1][i];
                    cnt += 1;
                    rsum += heights[1][i];
                    rcnt += 1;
                    if i < nbass_r {
                        bsum += heights[1][i];
                        bcnt += 1;
                    }
                }
            }
            let energy = if cnt > 0 { sum / cnt as f64 } else { 0.0 };
            let bass = if bcnt > 0 { bsum / bcnt as f64 } else { energy };
            let left = if lcnt > 0 { lsum / lcnt as f64 } else { energy };
            let right = if rcnt > 0 {
                rsum / rcnt as f64
            } else {
                left
            };
            let mut energy = energy;
            let mut bass = bass;
            let mut left = left;
            let mut right = right;
            {
                let mut raw = dsp[0].raw_peak();
                if cfg.channels > 1 {
                    let r1 = dsp[1].raw_peak();
                    if r1 > raw {
                        raw = r1;
                    }
                }
                if gate_open {
                    if raw < 0.01 {
                        gate_open = false;
                    }
                } else if raw > 0.02 {
                    gate_open = true;
                }
                if !gate_open {
                    energy = 0.0;
                    bass = 0.0;
                    left = 0.0;
                    right = 0.0;
                }
            }

            let ends = match rnd.grad_idx.clone() {
                Some((lo, hi)) => crate::state::LiveEnds::Idx(lo, hi),
                _ => {
                    let lo_u = rnd.grad_lo;
                    let hi_u = rnd.grad_hi;
                    crate::state::LiveEnds::Rgb(
                        (
                            ((lo_u >> 16) & 0xff) as u8,
                            ((lo_u >> 8) & 0xff) as u8,
                            (lo_u & 0xff) as u8,
                        ),
                        (
                            ((hi_u >> 16) & 0xff) as u8,
                            ((hi_u >> 8) & 0xff) as u8,
                            (hi_u & 0xff) as u8,
                        ),
                    )
                }
            };
            live.update(
                energy,
                bass,
                left,
                right,
                &ends,
                dsp[0].sens,
                rnd.grad_amt,
            );
        }

        if last_color_check.elapsed() >= Duration::from_millis(1000) {
            last_color_check = Instant::now();
            if let Ok(meta) = std::fs::metadata(&save_path) {
                if let Ok(mtime) = meta.modified() {
                    let stamp = (mtime, meta.len());
                    if last_color_stamp.as_ref() != Some(&stamp) {
                        if last_color_stamp.is_none() {
                            last_color_stamp = Some(stamp);
                        } else if crate::config::reload_colors(&mut cfg, &save_path) {
                            apply_colors(&mut rnd, &cfg, cover_colors);
                            force_draw = true;
                            last_color_stamp = Some(stamp);
                        }
                    }
                }
            }
            if colors_mode(&cfg.colors) == 1 {
                let before = (rnd.grad_lo, rnd.grad_hi, rnd.grad_idx.clone());
                apply_colors(&mut rnd, &cfg, cover_colors);
                let after = (rnd.grad_lo, rnd.grad_hi, rnd.grad_idx.clone());
                if after != before {
                    force_draw = true;
                }
            }
        }
        let need_lyrics = rnd.mode == RenderMode::Lyrics;
        let need_cover = colors_mode(&cfg.colors) == 2;
        let allow: Vec<String> = cfg
            .mpris_players
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        track_worker.set_allow(allow);
        track_worker.set_want_pos(need_lyrics);
        if need_lyrics || need_cover {
            while let Some(t) = track_worker.poll() {
                if !t.present && track.present {
                    lyric.reset();
                }
                track = t;
            }
            if need_lyrics {
                lyric.update(
                    &track,
                    &FetchOpts {
                        local_folder: cfg.lyrics_folder.clone(),
                        provider: cfg.provider.clone(),
                        prefer_word_synced: cfg.prefer_word_synced,
                        lyrio_url: cfg.lyrio_url.clone(),
                        lyrio_key: cfg.lyrio_key.clone(),
                        video_id: crate::lyrics::video_id_from(&track.art_url)
                            .or_else(|| crate::lyrics::video_id_from(&track.url))
                            .unwrap_or_default(),
                    },
                );
            }
        }
        if need_cover {
            let key = if track.present {
                track.key()
            } else {
                String::new()
            };
            let art = if track.present {
                track.art_url.as_str()
            } else {
                ""
            };
            cover.set_target(&key, &art);
            cover.poll();
            let colors = cover.pair();
            if colors != cover_colors {
                cover_colors = colors;
                apply_colors(&mut rnd, &cfg, cover_colors);
                force_draw = true;
            }
        } else if cover_colors.take().is_some() {
            cover.clear();
            apply_colors(&mut rnd, &cfg, None);
            force_draw = true;
        }
        lyric.set_offset_ms(cfg.lyric_offset_ms);
        rnd.text_left = cfg.text_align == "left";
        rnd.text_size = cfg.text_size.min(5) as usize;
        rnd.yscale = auto_yscale;
        rnd.text_small = cfg.text_style == "normal";
        rnd.loading = need_lyrics && lyric.loading();
        if cfg.provider != last_provider {
            last_provider = cfg.provider.clone();
            lyric.poke();
            force_draw = true;
        }
        if rnd.mode == RenderMode::Lyrics {
            let rows = lyric.display_rows(&track, cfg.text_style == "normal");
            let shown: String = rows
                .iter()
                .map(|r| format!("{}|{}|{}", r.text, r.lit, r.hot_start))
                .collect::<Vec<_>>()
                .join("\n");
            if shown != last_lyric_shown {
                last_lyric_shown = shown;
                force_draw = true;
            }
            let rich: Vec<(String, bool, usize, usize, usize)> = rows
                .iter()
                .map(|r| (r.text.clone(), r.current, r.lit, r.hot_start, r.hot_end))
                .collect();
            rnd.set_rich_rows(&rich);
        }

        let mut need_draw = force_draw || in_settings;
        if !need_draw {

            if rnd.mode == RenderMode::Bars
            {
                for i in 0..pcl {
                    if heights[0][i] < last_h[0][i] - VIS_EPS || heights[0][i] > last_h[0][i] + VIS_EPS
                    {
                        need_draw = true;
                        break;
                    }
                }
                if !need_draw && cfg.channels > 1 {
                    for i in 0..pcr {
                        if heights[1][i] < last_h[1][i] - VIS_EPS
                            || heights[1][i] > last_h[1][i] + VIS_EPS
                        {
                            need_draw = true;
                            break;
                        }
                    }
                }
            } else if rnd.mode == RenderMode::Lyrics {
                need_draw = n > 0;
                if !need_draw
                    && last_static_draw.elapsed() >= Duration::from_millis(500)
                {
                    need_draw = true;
                }
            } else {
                need_draw = true;
            }
        }

        if need_draw {
            force_draw = false;
            if rnd.mode != RenderMode::Bars {
                last_static_draw = Instant::now();
            }
            drew = true;
            last_h[0][..pcl].copy_from_slice(&heights[0][..pcl]);
            if cfg.channels > 1 {
                last_h[1][..pcr].copy_from_slice(&heights[1][..pcr]);
            }

            let t_write = if g_debug { Some(Instant::now()) } else { None };
            let _ = terminal.draw(|frame| {
                let buf = frame.buffer_mut();
                buf.reset();
                if in_settings {
                    st.draw(&cfg, buf, rows, panel_width_for(cols));
                }
                if cfg.channels > 1 {
                    rnd.draw_stereo(&heights[0], &heights[1], pcl, pcr, buf);
                } else {
                    rnd.draw(&heights[0], buf);
                }
                if let Some(q) = search_buf.as_ref() {
                    if rows > 0 {
                        let y = (rows - 1) as u16;
                        let area = buf.area;
                        if y < area.height {
                            let line = format!("search: {}_", q);
                            let reset_w = line.chars().count().min(area.width as usize);
                            for x in 0..reset_w {
                                buf[(x as u16, y)].reset();
                            }
                            buf.set_stringn(0, y, &line, area.width as usize, Style::default());
                        }
                    }
                }
            });
            if let Some(t0) = t_write {
                t_write_us = t0.elapsed().as_micros() as i64;
            }
            last_bytes = 0;
        }

        let frame_dur = Duration::from_nanos((1_000_000_000u64) / (cfg.framerate as u64).max(1));
        let now = Instant::now();
        if let Some(until) = next.checked_duration_since(now) {
            thread::sleep(until);
            next = next.checked_add(frame_dur).unwrap_or_else(Instant::now);
        } else {

            next = Instant::now().checked_add(frame_dur).unwrap_or_else(Instant::now);
        }

        if g_debug {
            if let Some(dbg) = g_dbg.as_mut() {
                if let Some(t0) = t_frame0 {
                    let iter_us = t0.elapsed().as_micros() as i64;
                    let _ = writeln!(
                        dbg,
                        "iter={}us write={}us bytes={} drew={} fps={}",
                        iter_us, t_write_us, last_bytes, drew, cfg.framerate
                    );
                    let _ = dbg.flush();
                }
            }
        }
    }

    if cfg_dirty || !had_file {
        if !config_save(&cfg, &save_path) {
            eprintln!("sharkvis: could not save config to {}", save_path);
        }
    }

    let _ = terminal.show_cursor();
    let _ = execute!(std::io::stdout(), LeaveAlternateScreen);
    let _ = execute!(std::io::stdout(), ratatui::crossterm::style::ResetColor);
    term_mouse_leave();
    term_raw_restore(0);

    audio.stop();

    state::clear_state_file();

    std::process::exit(rc);
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logo_specs_text_parses() {
        assert_eq!(
            parse_logo_specs_text("low=34 high=36"),
            Some(("34".to_string(), "36".to_string()))
        );
        assert_eq!(
            parse_logo_specs_text("low=#112233 high=#aabbcc\n"),
            Some(("#112233".to_string(), "#aabbcc".to_string()))
        );
        assert_eq!(parse_logo_specs_text("low=34"), None);
        assert_eq!(parse_logo_specs_text("nothing here"), None);
    }

    #[test]
    fn jefetch_mode_follows_published_pair() {
        let path = std::env::temp_dir().join(format!("sharkvis-logo-specs-{}", std::process::id()));
        std::fs::write(&path, "low=#ff00ff high=#88ff00\n").unwrap();
        std::env::set_var("SHARKVIS_LOGO_COLORS", &path);
        assert_eq!(
            logo_specs(),
            Some(("#ff00ff".to_string(), "#88ff00".to_string()))
        );
        let mut cfg = Config::default();
        cfg.colors = "jefetch".to_string();
        cfg.gradient_low = "000000".to_string();
        cfg.gradient_high = "ffffff".to_string();
        cfg.gradient_amt = 256;
        let mut rnd = Renderer::new(24, 80, 2, 1, 8);
        cfg.colors = "mpris".to_string();
        apply_colors(
            &mut rnd,
            &cfg,
            Some(((0x12, 0x34, 0x56), (0x65, 0x43, 0x21))),
        );
        assert_eq!(
            (rnd.grad_lo, rnd.grad_hi),
            (0x123456, 0x654321),
            "cover colors land first"
        );
        cfg.colors.clear();
        apply_colors(&mut rnd, &cfg, None);
        assert_eq!(
            (rnd.grad_lo, rnd.grad_hi),
            (0x000000, 0xffffff),
            "custom returns to the configured ends"
        );
        cfg.colors = "jefetch".to_string();
        apply_colors(&mut rnd, &cfg, None);
        assert_eq!(
            (rnd.grad_lo, rnd.grad_hi),
            (0xff00ff, 0x88ff00),
            "the published pair wins over the configured ends"
        );
        assert_eq!(rnd.grad_amt, 2, "jefetch mode is always two colors");
        std::env::set_var("SHARKVIS_LOGO_COLORS", "/nonexistent-sharkvis-logo-colors");
        assert_eq!(logo_specs(), None);
        std::env::remove_var("SHARKVIS_LOGO_COLORS");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn spec_pair_prefers_indexes() {
        let mut rnd = Renderer::new(24, 80, 2, 1, 8);
        assert!(apply_spec_pair(&mut rnd, "34", "36", true));
        assert_eq!(
            rnd.grad_idx,
            Some(("34".to_string(), "36".to_string()))
        );
        assert!(apply_spec_pair(&mut rnd, "#112233", "#aabbcc", true));
        assert_eq!(rnd.grad_idx, None);
        assert_eq!(rnd.grad_lo, 0x112233);
        assert_eq!(rnd.grad_hi, 0xaabbcc);
    }
}
