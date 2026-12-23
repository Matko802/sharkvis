use std::sync::OnceLock;
use std::time::Instant;

use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Cell, Clear, Paragraph, Row, Table, Widget};

use crate::config::{
    charset_preset_name, color_index, color_name, colors_mode, cycle_charset_preset, Config,
    PALETTE,
};

pub const CH_LAYOUT: u32 = 1 << 0;
pub const CH_DSP: u32 = 1 << 1;
pub const CH_AUDIO: u32 = 1 << 2;

const S_MODE: usize = 0;
const S_BARS: usize = 1;
const S_BARW: usize = 2;
const S_SPACING: usize = 3;
const S_FPS: usize = 4;
const S_SENS: usize = 5;
const S_AUTO: usize = 6;
const S_NOISE: usize = 7;
const S_LOW: usize = 8;
const S_HIGH: usize = 9;
const S_GRAD: usize = 10;
const S_GHI: usize = 11;
const S_GLO: usize = 12;
const S_RATE: usize = 13;
const S_CH: usize = 14;
const S_CHARSET: usize = 15;
const S_TEXTSIZE: usize = 16;
const S_STYLE: usize = 17;
const S_CHARSET_FADE: usize = 18;
const S_PROVIDER_BASE: usize = 19;
const S_OFFSET: usize = S_PROVIDER_BASE + crate::lyrics::ALL_PROVIDERS.len();
const S_COLORS: usize = S_OFFSET + 1;
const S_ALIGN: usize = S_OFFSET + 2;
const S_WAVESM: usize = S_OFFSET + 3;
const S_WORD: usize = S_OFFSET + 4;
const S_COUNT: usize = S_OFFSET + 5;
const S_SCROLL_ANIM: usize = S_COUNT;
const S_LYRICS_ANIM: usize = S_COUNT + 1;
const S_LYRICS_ORDER: usize = S_COUNT + 2;
const S_RESET: usize = S_COUNT + 3;
const CONFIRM_TIMEOUT_MS: i64 = 5000;
const LABEL_W: usize = 18;
const MAX_CHARSET_CHARS: usize = 64;

const LABELS: [&str; S_COUNT] = [
    "type",
    "bars",
    "bar width",
    "bar gap",
    "framerate",
    "sensitivity",
    "autosens",
    "smoothing",
    "low cutoff",
    "high cutoff",
    "gradient",
    "color high",
    "color low",
    "sample rate",
    "channels",
    "charset",
    "text size",
    "text style",
    "charset fade",
    "lyprio",
    "betterlyrics",
    "lrcred",
    "unison",
    "lrclib",
    "kugou",
    "paxsenix",
    "limusic",
    "simpmusic",
    "musixmatch",
    "youtube",
    "offset ms",
    "colors",
    "align",
    "wave smooth",
    "word sync",
];

fn provider_id(name: &str) -> Option<usize> {
    crate::lyrics::ALL_PROVIDERS
        .iter()
        .position(|provider| *provider == name)
        .map(|index| S_PROVIDER_BASE + index)
}

fn is_provider_id(id: usize) -> bool {
    id >= S_PROVIDER_BASE && id < S_PROVIDER_BASE + crate::lyrics::ALL_PROVIDERS.len()
}

fn provider_position(cfg: &Config, id: usize) -> Option<usize> {
    let index = id.checked_sub(S_PROVIDER_BASE)?;
    let name = crate::lyrics::ALL_PROVIDERS.get(index)?;
    cfg.provider_order
        .iter()
        .position(|provider| provider.as_str() == *name)
}

fn provider_name(id: usize) -> Option<&'static str> {
    if !is_provider_id(id) {
        return None;
    }
    crate::lyrics::ALL_PROVIDERS
        .get(id - S_PROVIDER_BASE)
        .copied()
}

fn provider_style(provider: &str, selected: bool, color_256: bool) -> Style {
    let style = Style::default().fg(crate::render::provider_color(provider, color_256));
    if selected {
        style.add_modifier(Modifier::BOLD)
    } else {
        style
    }
}

const RATES: [u32; 9] = [
    8000, 11025, 16000, 22050, 32000, 44100, 48000, 96000, 192000,
];
const MODES: [&str; 4] = ["bars", "wave", "oscilloscope", "lyrics"];

fn now_ms() -> i64 {
    static REF: OnceLock<Instant> = OnceLock::new();
    let r = REF.get_or_init(Instant::now);
    r.elapsed().as_millis() as i64
}

fn clamp_l(v: i64, lo: i64, hi: i64) -> i64 {
    v.max(lo).min(hi)
}

fn clamp_d(v: f64, lo: f64, hi: f64) -> f64 {
    v.max(lo).min(hi)
}

struct ColorsStash {
    custom: String,
    lo: String,
    hi: String,
}

static COLORS_STASH: std::sync::Mutex<ColorsStash> = std::sync::Mutex::new(ColorsStash {
    custom: String::new(),
    lo: String::new(),
    hi: String::new(),
});

#[derive(Clone, Copy, PartialEq, Eq)]
enum Entry {
    Header(&'static str),
    Item(usize),
}

pub struct SettingsUi {
    sel: usize,
    confirm_reset: bool,
    confirm_deadline_ms: i64,
    scroll: usize,
    last_table: Rect,
    last_hit: Vec<Option<usize>>,
    editing_charset: bool,
    lyrics_order_open: bool,
    charset_buf: Vec<char>,
    charset_cursor: usize,
    charset_scroll: usize,
}

impl Default for SettingsUi {
    fn default() -> Self {
        SettingsUi {
            sel: 0,
            confirm_reset: false,
            confirm_deadline_ms: 0,
            scroll: 0,
            last_table: Rect::new(0, 0, 0, 0),
            last_hit: Vec::new(),
            editing_charset: false,
            lyrics_order_open: false,
            charset_buf: Vec::new(),
            charset_cursor: 0,
            charset_scroll: 0,
        }
    }
}

pub struct SettingsWidget<'a> {
    ui: &'a mut SettingsUi,
    cfg: &'a Config,
    lo: Color,
    hi: Color,
}

impl<'a> SettingsWidget<'a> {
    pub fn new(ui: &'a mut SettingsUi, cfg: &'a Config) -> Self {
        Self {
            ui,
            cfg,
            lo: Color::Rgb(0, 200, 255),
            hi: Color::Rgb(255, 90, 200),
        }
    }

    pub fn with_accent(mut self, lo: Color, hi: Color) -> Self {
        self.lo = lo;
        self.hi = hi;
        self
    }
}

impl Widget for SettingsWidget<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        self.ui.render_panel(self.cfg, area, buf, self.lo, self.hi);
    }
}

fn rgb_of(c: Color) -> (u8, u8, u8) {
    match c {
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Black => (0, 0, 0),
        Color::Red => (205, 0, 0),
        Color::Green => (0, 205, 0),
        Color::Yellow => (205, 205, 0),
        Color::Blue => (0, 0, 238),
        Color::Magenta => (205, 0, 205),
        Color::Cyan => (0, 205, 205),
        Color::Gray => (229, 229, 229),
        Color::DarkGray => (127, 127, 127),
        Color::LightRed => (255, 0, 0),
        Color::LightGreen => (0, 255, 0),
        Color::LightYellow => (255, 255, 0),
        Color::LightBlue => (92, 92, 255),
        Color::LightMagenta => (255, 0, 255),
        Color::LightCyan => (0, 255, 255),
        Color::White => (255, 255, 255),
        Color::Indexed(i) => crate::palette::pal_index_rgb(i),
        Color::Reset => (200, 200, 200),
    }
}

fn lerp_color(a: Color, b: Color, t: f64) -> Color {
    let t = t.clamp(0.0, 1.0);
    let (ar, ag, ab) = rgb_of(a);
    let (br, bg, bb) = rgb_of(b);
    let mix = |x: u8, y: u8| {
        (x as f64 + (y as f64 - x as f64) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color::Rgb(mix(ar, br), mix(ag, bg), mix(ab, bb))
}

fn contrast_on(c: Color) -> Color {
    let (r, g, b) = rgb_of(c);
    let lum = 0.299 * r as f64 + 0.587 * g as f64 + 0.114 * b as f64;
    if lum > 140.0 {
        Color::Rgb(12, 12, 14)
    } else {
        Color::Rgb(250, 250, 250)
    }
}

fn color_for_spec(spec: &str) -> Color {
    if let Some(idx) = crate::palette::spec_index(spec) {
        let (r, g, b) = crate::palette::pal_index_rgb(idx);
        return Color::Rgb(r, g, b);
    }
    match crate::config::color_to_rgb_any(spec) {
        Some((r, g, b)) => Color::Rgb(r as u8, g as u8, b as u8),
        None => Color::DarkGray,
    }
}

fn gradient_color(lo: Color, hi: Color, steps: u32, t: f64) -> Color {
    let n = steps.clamp(1, 256) as f64;
    let t = t.clamp(0.0, 1.0);
    let q = if n <= 1.0 {
        0.0
    } else {
        (t * n).floor().min(n - 1.0) / (n - 1.0)
    };
    lerp_color(lo, hi, q)
}

#[derive(Clone, Copy)]
struct SettingsTheme {
    lo: Color,
    hi: Color,
    steps: u32,
}

impl SettingsTheme {
    fn new(lo: Color, hi: Color, cfg: &Config) -> Self {
        let steps = if colors_mode(&cfg.colors) == 1 {
            2
        } else {
            cfg.gradient_amt.max(1)
        };
        Self { lo, hi, steps }
    }

    fn at(&self, t: f64) -> Color {
        gradient_color(self.lo, self.hi, self.steps, t)
    }

    fn high(&self) -> Color {
        self.at(1.0)
    }
}

fn freq_frac(f: u32) -> f64 {
    let lo = 20f64.ln();
    let hi = 20000f64.ln();
    (((f.max(20) as f64).ln() - lo) / (hi - lo)).clamp(0.0, 1.0)
}

fn progress(cfg: &Config, id: usize) -> Option<f64> {
    Some(match id {
        S_BARS => {
            if cfg.bars == 0 {
                return None;
            }
            (cfg.bars as f64 / 256.0).clamp(0.0, 1.0)
        }
        S_FPS => ((cfg.framerate as f64 - 5.0) / 235.0).clamp(0.0, 1.0),
        S_SENS => ((cfg.sensitivity - 5.0) / 195.0).clamp(0.0, 1.0),
        S_NOISE => cfg.noise_reduction.clamp(0.0, 1.0),
        S_WAVESM => (cfg.wave_smoothing / 0.95).clamp(0.0, 1.0),
        S_LOW => {
            if cfg.lower_cutoff >= 20000 {
                return None;
            }
            freq_frac(cfg.lower_cutoff)
        }
        S_HIGH => {
            if cfg.higher_cutoff >= 20000 {
                return None;
            }
            freq_frac(cfg.higher_cutoff)
        }
        S_GRAD => ((cfg.gradient_amt as f64 - 1.0) / 255.0).clamp(0.0, 1.0),
        S_CHARSET_FADE => (cfg.charset_fade as f64 / 100.0).clamp(0.0, 1.0),
        S_OFFSET => ((cfg.lyric_offset_ms as f64 + 10000.0) / 20000.0).clamp(0.0, 1.0),
        S_TEXTSIZE => (cfg.text_size as f64 / 5.0).clamp(0.0, 1.0),
        _ => return None,
    })
}

fn gauge_spans(
    frac: f64,
    width: usize,
    theme: SettingsTheme,
    selected: bool,
    contrast: Color,
) -> Vec<Span<'static>> {
    if width == 0 {
        return Vec::new();
    }
    let filled = ((frac * width as f64).round() as usize).min(width);
    let mut spans = Vec::with_capacity(width);
    for i in 0..width {
        if i < filled {
            if selected {
                spans.push(Span::styled(
                    "━",
                    Style::default().fg(contrast).add_modifier(Modifier::BOLD),
                ));
            } else {
                let t = if width <= 1 {
                    frac
                } else {
                    i as f64 / (width - 1) as f64
                };
                spans.push(Span::styled("━", Style::default().fg(theme.at(t))));
            }
        } else {
            let color = if selected {
                contrast
            } else {
                Color::Rgb(64, 64, 72)
            };
            spans.push(Span::styled("─", Style::default().fg(color)));
        }
    }
    spans
}

fn gradient_spans(width: usize, theme: SettingsTheme) -> Vec<Span<'static>> {
    if width == 0 {
        return Vec::new();
    }
    let mut spans = Vec::with_capacity(width);
    for i in 0..width {
        let t = if width <= 1 {
            0.0
        } else {
            i as f64 / (width - 1) as f64
        };
        spans.push(Span::styled("━", Style::default().fg(theme.at(t))));
    }
    spans
}

fn control_spans(
    cfg: &Config,
    id: usize,
    width: usize,
    theme: SettingsTheme,
    selected: bool,
    contrast: Color,
) -> Vec<Span<'static>> {
    if width == 0 {
        return Vec::new();
    }
    match id {
        S_COLORS => gradient_spans(width, theme),
        S_GLO | S_GHI => {
            let spec = if id == S_GLO {
                cfg.gradient_low.as_str()
            } else {
                cfg.gradient_high.as_str()
            };
            let color = color_for_spec(spec);
            vec![Span::styled("━".repeat(width), Style::default().fg(color))]
        }
        S_CHARSET => {
            let text = String::from_utf8_lossy(&cfg.chars);
            let chars: Vec<char> = text.chars().filter(|c| !c.is_control()).collect();
            let mut out = String::new();
            if !chars.is_empty() {
                for i in 0..width {
                    out.push(chars[i * chars.len() / width]);
                }
            }
            vec![Span::styled(
                out,
                Style::default().fg(if selected { contrast } else { theme.high() }),
            )]
        }
        _ => match progress(cfg, id) {
            Some(frac) => gauge_spans(frac, width, theme, selected, contrast),
            None => Vec::new(),
        },
    }
}

fn paint_border_gradient(area: Rect, buf: &mut Buffer, theme: SettingsTheme) {
    let w = area.width as usize;
    let h = area.height as usize;
    if w == 0 || h == 0 {
        return;
    }
    let left = area.x;
    let right = area.x + area.width - 1;
    let top = area.y;
    let bottom = area.y + area.height - 1;
    let mutate = |buf: &mut Buffer, x: u16, y: u16| {
        let t = if w <= 1 {
            0.0
        } else {
            (x - area.x) as f64 / (w - 1) as f64
        };
        let color = theme.at(t);
        if let Some(cell) = buf.cell_mut((x, y)) {
            if matches!(cell.symbol(), "┌" | "┐" | "└" | "┘" | "─" | "│") {
                cell.set_fg(color);
            }
        }
    };
    for x in left..=right {
        mutate(buf, x, top);
        if bottom != top {
            mutate(buf, x, bottom);
        }
    }
    if h > 2 {
        for y in (top + 1)..bottom {
            mutate(buf, left, y);
            if right != left {
                mutate(buf, right, y);
            }
        }
    }
}

impl SettingsUi {
    fn adjust(cfg: &mut Config, id: usize, dir: i64, changed: &mut u32) {
        match id {
            S_BARS => {
                let v = clamp_l(cfg.bars as i64 + dir, 0, 256);
                if v as usize != cfg.bars {
                    cfg.bars = v as usize;
                    *changed |= CH_LAYOUT;
                }
            }
            S_BARW => {
                let v = clamp_l(cfg.bar_width as i64 + dir, 1, 8);
                if v as usize != cfg.bar_width {
                    cfg.bar_width = v as usize;
                    *changed |= CH_LAYOUT;
                }
            }
            S_SPACING => {
                let v = clamp_l(cfg.bar_spacing as i64 + dir, 0, 4);
                if v as usize != cfg.bar_spacing {
                    cfg.bar_spacing = v as usize;
                    *changed |= CH_LAYOUT;
                }
            }
            S_FPS => {
                let v = clamp_l(cfg.framerate as i64 + dir * 5, 5, 240);
                if v as u32 != cfg.framerate {
                    cfg.framerate = v as u32;
                    *changed |= CH_LAYOUT;
                }
            }
            S_SENS => {
                let v = clamp_d(cfg.sensitivity + dir as f64 * 5.0, 5.0, 200.0);
                if v != cfg.sensitivity {
                    cfg.sensitivity = v;
                    *changed |= CH_LAYOUT;
                }
            }
            S_AUTO => {
                let v = !cfg.autosens;
                if v != cfg.autosens {
                    cfg.autosens = v;
                    *changed |= CH_DSP;
                }
            }
            S_NOISE => {
                let v = clamp_d(cfg.noise_reduction + dir as f64 * 0.05, 0.0, 1.0);
                if v != cfg.noise_reduction {
                    cfg.noise_reduction = v;
                    *changed |= CH_DSP;
                }
            }
            S_WAVESM => {
                let v = clamp_d(cfg.wave_smoothing + dir as f64 * 0.05, 0.0, 0.95);
                if v != cfg.wave_smoothing {
                    cfg.wave_smoothing = v;
                    *changed |= CH_LAYOUT;
                }
            }
            S_LOW => {
                let mut v = clamp_l(cfg.lower_cutoff as i64 + dir * 25, 25, 20000);
                if v >= cfg.higher_cutoff as i64 {
                    v = (cfg.higher_cutoff as i64 - 1) / 25 * 25;
                }
                if v as u32 != cfg.lower_cutoff {
                    cfg.lower_cutoff = v as u32;
                    *changed |= CH_DSP;
                }
            }
            S_HIGH => {
                let mut v = clamp_l(cfg.higher_cutoff as i64 + dir * 500, 500, 24000);
                if v <= cfg.lower_cutoff as i64 {
                    v = (cfg.lower_cutoff as i64 / 500 + 1) * 500;
                }
                if v as u32 != cfg.higher_cutoff {
                    cfg.higher_cutoff = v as u32;
                    *changed |= CH_DSP;
                }
            }
            S_GRAD => {
                if colors_mode(&cfg.colors) == 1 {
                    return;
                }
                let v = clamp_l(cfg.gradient_amt as i64 + dir, 1, 256);
                if v as u32 != cfg.gradient_amt {
                    cfg.gradient_amt = v as u32;
                    *changed |= CH_LAYOUT;
                }
            }
            S_GLO | S_GHI => {
                let cur = if id == S_GLO {
                    cfg.gradient_low.clone()
                } else {
                    cfg.gradient_high.clone()
                };
                let mut idx = color_index(&cur);
                if idx < 0 {
                    idx = 0;
                }
                idx = (idx + dir as i32 + PALETTE.len() as i32) % PALETTE.len() as i32;
                let new = PALETTE[idx as usize].1.to_string();
                if id == S_GLO {
                    cfg.gradient_low = new;
                } else {
                    cfg.gradient_high = new;
                }
                if colors_mode(&cfg.colors) != 0 {
                    cfg.colors.clear();
                } else if !cfg.colors.is_empty() {
                    cfg.colors = format!("{},{}", cfg.gradient_low, cfg.gradient_high);
                }
                *changed |= CH_LAYOUT;
            }
            S_COLORS => {
                let cur = colors_mode(&cfg.colors);
                let next = (cur as i64 + dir).rem_euclid(3) as u8;
                if cur == 0 {
                    let mut stash = COLORS_STASH.lock().unwrap_or_else(|e| e.into_inner());
                    if !cfg.colors.is_empty() {
                        stash.custom = cfg.colors.clone();
                    }
                    stash.lo = cfg.gradient_low.clone();
                    stash.hi = cfg.gradient_high.clone();
                }
                match next {
                    0 => {
                        let stash = COLORS_STASH.lock().unwrap_or_else(|e| e.into_inner());
                        if !stash.custom.is_empty() {
                            cfg.colors = stash.custom.clone();
                        } else {
                            cfg.colors.clear();
                        }
                        if !stash.lo.is_empty() && !stash.hi.is_empty() {
                            cfg.gradient_low = stash.lo.clone();
                            cfg.gradient_high = stash.hi.clone();
                        }
                    }
                    1 => cfg.colors = "jefetch".to_string(),
                    _ => cfg.colors = "mpris".to_string(),
                }
                *changed |= CH_LAYOUT;
            }
            S_MODE => {
                if cfg.mode == "text" {
                    cfg.mode = "lyrics".to_string();
                }
                let mut idx = 0;
                for i in 0..MODES.len() {
                    if cfg.mode == MODES[i] {
                        idx = i as i64;
                        break;
                    }
                }
                idx = (idx + dir + MODES.len() as i64) % MODES.len() as i64;
                if cfg.mode != MODES[idx as usize] {
                    cfg.mode = MODES[idx as usize].to_string();
                    *changed |= CH_LAYOUT;
                }
            }
            S_SCROLL_ANIM => {
                const ANIMS: [&str; 3] = ["left", "top", "instant"];
                let idx = ANIMS
                    .iter()
                    .position(|a| *a == cfg.scroll_anim)
                    .unwrap_or(0) as i64;
                let next = ANIMS[(idx + dir).rem_euclid(ANIMS.len() as i64) as usize];
                if cfg.scroll_anim != next {
                    cfg.scroll_anim = next.to_string();
                    *changed |= CH_LAYOUT;
                }
            }
            S_LYRICS_ANIM => {
                const STYLES: [&str; 6] =
                    ["apple", "braccato", "expressive", "omarchy", "simple", "none"];
                let idx = STYLES
                    .iter()
                    .position(|s| *s == cfg.lyrics_anim)
                    .unwrap_or(0) as i64;
                let next = STYLES[(idx + dir).rem_euclid(STYLES.len() as i64) as usize];
                if cfg.lyrics_anim != next {
                    cfg.lyrics_anim = next.to_string();
                    *changed |= CH_LAYOUT;
                }
            }
            S_RATE => {
                let mut idx = 0;
                for i in 0..RATES.len() {
                    if RATES[i] <= cfg.sample_rate {
                        idx = i as i64;
                    }
                }
                idx = clamp_l(idx + dir, 0, RATES.len() as i64 - 1);
                if RATES[idx as usize] != cfg.sample_rate {
                    cfg.sample_rate = RATES[idx as usize];
                    *changed |= CH_AUDIO;
                }
            }
            S_CH => {
                let v = if cfg.channels == 1 { 2 } else { 1 };
                if v != cfg.channels {
                    cfg.channels = v;
                    *changed |= CH_AUDIO;
                }
            }
            S_CHARSET => {
                let v = cycle_charset_preset(&cfg.chars, dir);
                if v != cfg.chars {
                    cfg.chars = v;
                    *changed |= CH_LAYOUT;
                }
            }
            S_CHARSET_FADE => {
                let v = clamp_l(cfg.charset_fade as i64 + dir * 5, 0, 100);
                if v as u32 != cfg.charset_fade {
                    cfg.charset_fade = v as u32;
                    *changed |= CH_LAYOUT;
                }
            }
            id if is_provider_id(id) => {
                let Some(pos) = provider_position(cfg, id) else {
                    return;
                };
                let target = pos as i64 + dir;
                if target >= 0 && (target as usize) < cfg.provider_order.len() {
                    cfg.provider_order.swap(pos, target as usize);
                    *changed |= CH_LAYOUT;
                }
            }
            S_OFFSET => {
                let v = (cfg.lyric_offset_ms + dir * 500).clamp(-10000, 10000);
                if v != cfg.lyric_offset_ms {
                    cfg.lyric_offset_ms = v;
                    *changed |= CH_LAYOUT;
                }
            }
            S_TEXTSIZE => {
                let v = (cfg.text_size as i64 + dir).clamp(0, 5) as u32;
                if v != cfg.text_size {
                    cfg.text_size = v;
                    *changed |= CH_LAYOUT;
                }
            }
            S_STYLE => {
                cfg.text_style = if cfg.text_style == "vim" {
                    "regular".to_string()
                } else {
                    "vim".to_string()
                };
                *changed |= CH_LAYOUT;
            }
            S_ALIGN => {
                cfg.text_align = if cfg.text_align == "left" {
                    "center".to_string()
                } else {
                    "left".to_string()
                };
                *changed |= CH_LAYOUT;
            }
            S_WORD => {
                cfg.prefer_word_synced = !cfg.prefer_word_synced;
                *changed |= CH_LAYOUT;
            }
            _ => {}
        }
    }

    fn expire_confirm(&mut self) {
        if self.confirm_reset && now_ms() > self.confirm_deadline_ms {
            self.confirm_reset = false;
        }
    }

    fn handle_reset(&mut self, cfg: &mut Config, changed: &mut u32) {
        self.expire_confirm();
        if !self.confirm_reset {
            self.confirm_reset = true;
            self.confirm_deadline_ms = now_ms() + CONFIRM_TIMEOUT_MS;
            return;
        }
        self.confirm_reset = false;
        *cfg = Config::default();
        *changed |= CH_LAYOUT | CH_DSP | CH_AUDIO;
    }

    fn sections_with(cfg: &Config, lyrics_order_open: bool) -> Vec<(&'static str, Vec<usize>)> {
        let mut visualizer = vec![S_MODE, S_FPS];
        if cfg.mode == "wave" {
            visualizer.push(S_WAVESM);
        }
        let cm = colors_mode(&cfg.colors);
        let mut colors = vec![S_COLORS];
        if cm != 1 {
            colors.push(S_GRAD);
        }
        if cm == 0 {
            colors.push(S_GHI);
            colors.push(S_GLO);
        }
        let mut layout = vec![S_CHARSET, S_CHARSET_FADE];
        let mut audio = vec![S_RATE, S_CH];
        let mut lyrics = Vec::new();
        match cfg.mode.as_str() {
            "bars" => {
                layout = vec![S_BARS, S_BARW, S_SPACING, S_CHARSET, S_CHARSET_FADE];
                audio.extend_from_slice(&[S_SENS, S_AUTO, S_NOISE, S_LOW, S_HIGH]);
            }
            "lyrics" | "text" => {
                audio.clear();
                lyrics.extend_from_slice(&[
                    S_TEXTSIZE,
                    S_STYLE,
                    S_ALIGN,
                    S_LYRICS_ANIM,
                    S_SCROLL_ANIM,
                    S_LYRICS_ORDER,
                ]);
                if lyrics_order_open {
                    for provider in &cfg.provider_order {
                        if let Some(id) = provider_id(provider) {
                            if !lyrics.contains(&id) {
                                lyrics.push(id);
                            }
                        }
                    }
                    for index in 0..crate::lyrics::ALL_PROVIDERS.len() {
                        let id = S_PROVIDER_BASE + index;
                        if !lyrics.contains(&id) {
                            lyrics.push(id);
                        }
                    }
                }
                lyrics.extend_from_slice(&[S_WORD, S_OFFSET]);
            }
            _ => {}
        }
        let mut out = Vec::new();
        out.push(("Visualizer", visualizer));
        out.push(("Colors", colors));
        if !layout.is_empty() {
            out.push(("Layout", layout));
        }
        if !audio.is_empty() {
            out.push(("Audio", audio));
        }
        if !lyrics.is_empty() {
            out.push(("Lyrics", lyrics));
        }
        out
    }

    #[cfg(test)]
    fn sections(cfg: &Config) -> Vec<(&'static str, Vec<usize>)> {
        Self::sections_with(cfg, false)
    }

    #[cfg(test)]
    pub fn visible_rows(cfg: &Config) -> Vec<usize> {
        Self::visible_rows_with(cfg, false)
    }

    fn visible_rows_with(cfg: &Config, lyrics_order_open: bool) -> Vec<usize> {
        let mut rows = Vec::new();
        for (_, ids) in Self::sections_with(cfg, lyrics_order_open) {
            rows.extend(ids);
        }
        rows
    }

    fn entries_with(cfg: &Config, lyrics_order_open: bool) -> Vec<Entry> {
        let mut entries = Vec::new();
        for (title, ids) in Self::sections_with(cfg, lyrics_order_open) {
            if ids.is_empty() {
                continue;
            }
            entries.push(Entry::Header(title));
            for id in ids {
                entries.push(Entry::Item(id));
            }
        }
        entries.push(Entry::Header("System"));
        entries.push(Entry::Item(S_RESET));
        entries
    }

    fn nav_ids_with(cfg: &Config, lyrics_order_open: bool) -> Vec<usize> {
        let mut ids = Self::visible_rows_with(cfg, lyrics_order_open);
        ids.push(S_RESET);
        ids
    }

    fn nav_ids(&self, cfg: &Config) -> Vec<usize> {
        Self::nav_ids_with(cfg, self.lyrics_order_open)
    }

    fn clamp_sel(&mut self, cfg: &Config) {
        let ids = self.nav_ids(cfg);
        if !ids.contains(&self.sel) {
            self.sel = S_MODE;
        }
    }

    fn move_sel(&mut self, cfg: &Config, delta: i64) {
        let ids = self.nav_ids(cfg);
        if ids.is_empty() {
            return;
        }
        let pos = ids.iter().position(|&id| id == self.sel).unwrap_or(0);
        let n = ids.len() as i64;
        let next = (pos as i64 + delta).rem_euclid(n);
        self.sel = ids[next as usize];
        self.confirm_reset = false;
    }

    pub fn editing_charset(&self) -> bool {
        self.editing_charset
    }

    fn open_charset_editor(&mut self, cfg: &Config) {
        self.charset_buf = String::from_utf8_lossy(&cfg.chars)
            .chars()
            .filter(|c| !c.is_control())
            .take(MAX_CHARSET_CHARS)
            .collect();
        self.charset_cursor = self.charset_buf.len();
        self.charset_scroll = 0;
        self.editing_charset = true;
        self.confirm_reset = false;
    }

    fn close_charset_editor(&mut self) {
        self.editing_charset = false;
        self.charset_buf.clear();
        self.charset_cursor = 0;
        self.charset_scroll = 0;
    }

    fn commit_charset_editor(&mut self, cfg: &mut Config, changed: &mut u32) {
        let next = if self.charset_buf.is_empty() {
            crate::config::DEFAULT_CHARS.to_vec()
        } else {
            self.charset_buf
                .iter()
                .copied()
                .collect::<String>()
                .into_bytes()
        };
        if next != cfg.chars {
            cfg.chars = next;
            *changed |= CH_LAYOUT;
        }
        self.close_charset_editor();
    }

    fn key_charset_editor(&mut self, cfg: &mut Config, key: KeyEvent, changed: &mut u32) {
        match key.code {
            KeyCode::Esc => self.close_charset_editor(),
            KeyCode::Enter => self.commit_charset_editor(cfg, changed),
            KeyCode::Backspace => {
                if self.charset_cursor > 0 {
                    self.charset_cursor -= 1;
                    self.charset_buf.remove(self.charset_cursor);
                }
            }
            KeyCode::Delete => {
                if self.charset_cursor < self.charset_buf.len() {
                    self.charset_buf.remove(self.charset_cursor);
                }
            }
            KeyCode::Left => {
                self.charset_cursor = self.charset_cursor.saturating_sub(1);
            }
            KeyCode::Right => {
                self.charset_cursor = (self.charset_cursor + 1).min(self.charset_buf.len());
            }
            KeyCode::Home => self.charset_cursor = 0,
            KeyCode::End => self.charset_cursor = self.charset_buf.len(),
            KeyCode::Char('c') | KeyCode::Char('C')
                if key.modifiers.contains(KeyModifiers::CONTROL) =>
            {
                self.close_charset_editor();
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                if !c.is_control() && self.charset_buf.len() < MAX_CHARSET_CHARS {
                    self.charset_buf.insert(self.charset_cursor, c);
                    self.charset_cursor += 1;
                }
            }
            _ => {}
        }
    }

    pub fn key(&mut self, cfg: &mut Config, key: KeyEvent, changed: &mut u32) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        if self.editing_charset {
            self.key_charset_editor(cfg, key, changed);
            return;
        }
        self.expire_confirm();
        match key.code {
            KeyCode::Up => self.move_sel(cfg, -1),
            KeyCode::Down => self.move_sel(cfg, 1),
            KeyCode::PageUp => self.move_sel(cfg, -6),
            KeyCode::PageDown => self.move_sel(cfg, 6),
            KeyCode::Home => {
                let ids = self.nav_ids(cfg);
                if let Some(&id) = ids.first() {
                    self.sel = id;
                }
                self.confirm_reset = false;
            }
            KeyCode::End => {
                let ids = self.nav_ids(cfg);
                if let Some(&id) = ids.last() {
                    self.sel = id;
                }
                self.confirm_reset = false;
            }
            KeyCode::Left => {
                if self.sel == S_RESET {
                    self.confirm_reset = false;
                } else if self.sel == S_LYRICS_ORDER {
                    self.confirm_reset = false;
                    self.lyrics_order_open = false;
                    self.clamp_sel(cfg);
                } else {
                    self.confirm_reset = false;
                    Self::adjust(cfg, self.sel, -1, changed);
                    self.clamp_sel(cfg);
                }
            }
            KeyCode::Right => {
                if self.sel == S_RESET {
                    self.handle_reset(cfg, changed);
                    self.clamp_sel(cfg);
                } else if self.sel == S_LYRICS_ORDER {
                    self.confirm_reset = false;
                    self.lyrics_order_open = true;
                    self.clamp_sel(cfg);
                } else {
                    self.confirm_reset = false;
                    Self::adjust(cfg, self.sel, 1, changed);
                    self.clamp_sel(cfg);
                }
            }
            KeyCode::Enter => {
                if self.sel == S_CHARSET {
                    self.open_charset_editor(cfg);
                } else if self.sel == S_RESET {
                    self.handle_reset(cfg, changed);
                    self.clamp_sel(cfg);
                } else if self.sel == S_LYRICS_ORDER {
                    self.confirm_reset = false;
                    self.lyrics_order_open = !self.lyrics_order_open;
                    self.clamp_sel(cfg);
                } else {
                    self.confirm_reset = false;
                    Self::adjust(cfg, self.sel, 1, changed);
                    self.clamp_sel(cfg);
                }
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                if self.sel != S_RESET {
                    if c == '-' {
                        self.confirm_reset = false;
                        Self::adjust(cfg, self.sel, -1, changed);
                    } else if c == '+' || c == '=' {
                        self.confirm_reset = false;
                        Self::adjust(cfg, self.sel, 1, changed);
                    }
                    self.clamp_sel(cfg);
                }
            }
            _ => {}
        }
    }

    pub fn click(&mut self, cfg: &mut Config, x: u32, y: u32, changed: &mut u32) {
        if self.editing_charset {
            return;
        }
        self.expire_confirm();
        let t = self.last_table;
        if t.width == 0 || t.height == 0 {
            return;
        }
        let (tx, ty, tw, th) = (t.x as u32, t.y as u32, t.width as u32, t.height as u32);
        if x < tx || y < ty || x >= tx + tw || y >= ty + th {
            return;
        }
        let idx = (y - ty) as usize;
        let Some(Some(id)) = self.last_hit.get(idx).copied() else {
            return;
        };
        self.sel = id;
        if id == S_RESET {
            self.handle_reset(cfg, changed);
            self.clamp_sel(cfg);
            return;
        }
        if id == S_LYRICS_ORDER {
            self.confirm_reset = false;
            self.lyrics_order_open = !self.lyrics_order_open;
            self.clamp_sel(cfg);
            return;
        }
        self.confirm_reset = false;
        if x >= tx + tw / 2 {
            if id == S_CHARSET {
                self.open_charset_editor(cfg);
            } else {
                Self::adjust(cfg, id, 1, changed);
            }
        } else {
            Self::adjust(cfg, id, -1, changed);
        }
        self.clamp_sel(cfg);
    }

    fn render_charset_editor(
        &mut self,
        area: Rect,
        buf: &mut Buffer,
        theme: SettingsTheme,
        hi_accent: Color,
    ) {
        let title = vec![
            Span::styled(
                "◆ ",
                Style::default().fg(hi_accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "sharkvis ",
                Style::default().fg(hi_accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled("charset editor ", Style::default().fg(theme.at(0.35))),
            Span::styled(
                format!("· {}/{} ", self.charset_buf.len(), MAX_CHARSET_CHARS),
                Style::default().fg(Color::DarkGray),
            ),
        ];
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Plain)
            .border_style(Style::default().fg(theme.at(0.0)))
            .title(Line::from(title))
            .title_bottom(
                Line::from(Span::styled(
                    " enter save · esc cancel ",
                    Style::default().fg(Color::DarkGray),
                ))
                .right_aligned(),
            );
        let inner = block.inner(area);
        block.render(area, buf);
        paint_border_gradient(area, buf, theme);
        if inner.width == 0 || inner.height == 0 {
            return;
        }

        let avail = inner.width.saturating_sub(2) as usize;
        if avail > 0 {
            if self.charset_cursor < self.charset_scroll {
                self.charset_scroll = self.charset_cursor;
            }
            if self.charset_cursor >= self.charset_scroll + avail {
                self.charset_scroll = self.charset_cursor + 1 - avail;
            }
        }
        let contrast = contrast_on(hi_accent);
        let mut spans = vec![Span::styled(
            "▸ ",
            Style::default().fg(hi_accent).add_modifier(Modifier::BOLD),
        )];
        if avail > 0 {
            let end = (self.charset_scroll + avail)
                .min(self.charset_buf.len().max(self.charset_cursor + 1));
            for idx in self.charset_scroll..end {
                if idx < self.charset_buf.len() {
                    let c = self.charset_buf[idx];
                    if idx == self.charset_cursor {
                        spans.push(Span::styled(
                            c.to_string(),
                            Style::default()
                                .fg(contrast)
                                .bg(hi_accent)
                                .add_modifier(Modifier::BOLD),
                        ));
                    } else {
                        spans.push(Span::styled(c.to_string(), Style::default().fg(Color::White)));
                    }
                } else if idx == self.charset_cursor {
                    spans.push(Span::styled(
                        " ",
                        Style::default().fg(contrast).bg(hi_accent),
                    ));
                }
            }
        }
        let input_area = Rect::new(inner.x, inner.y, inner.width, 1);
        Paragraph::new(Line::from(spans))
            .style(Style::default().bg(Color::Reset))
            .render(input_area, buf);

        if inner.height >= 2 {
            let preview_area = Rect::new(inner.x, inner.y + 1, inner.width, 1);
            let label = " preview ";
            let mut spans = vec![Span::styled(label, Style::default().fg(Color::DarkGray))];
            let avail_p = (inner.width as usize).saturating_sub(label.chars().count());
            let mut used = 0usize;
            let n = self.charset_buf.len();
            for (i, &c) in self.charset_buf.iter().enumerate() {
                if used + 2 > avail_p {
                    break;
                }
                let t = if n <= 1 {
                    0.0
                } else {
                    i as f64 / (n - 1) as f64
                };
                spans.push(Span::styled(c.to_string(), Style::default().fg(theme.at(t))));
                spans.push(Span::raw(" "));
                used += 2;
            }
            if self.charset_buf.is_empty() && avail_p > 0 {
                spans.push(Span::styled(
                    "(default blocks)",
                    Style::default().fg(Color::DarkGray),
                ));
            }
            Paragraph::new(Line::from(spans))
                .style(Style::default().bg(Color::Reset))
                .render(preview_area, buf);
        }
        self.last_table = Rect::new(0, 0, 0, 0);
        self.last_hit.clear();
    }

    fn render_panel(
        &mut self,
        cfg: &Config,
        area: Rect,
        buf: &mut Buffer,
        accent_lo: Color,
        accent_hi: Color,
    ) {
        self.expire_confirm();
        self.clamp_sel(cfg);
        let area = area.intersection(buf.area);
        if area.width < 3 || area.height < 3 {
            return;
        }
        Clear.render(area, buf);
        let theme = SettingsTheme::new(accent_lo, accent_hi, cfg);
        let hi_accent = theme.high();
        if self.editing_charset {
            self.render_charset_editor(area, buf, theme, hi_accent);
            return;
        }
        let mut title = vec![
            Span::styled(
                "◆ ",
                Style::default().fg(hi_accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "sharkvis ",
                Style::default().fg(hi_accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled("settings ", Style::default().fg(theme.at(0.35))),
        ];
        if area.width >= 38 {
            title.push(Span::styled(
                format!("· {} ", cfg.mode),
                Style::default().fg(Color::DarkGray),
            ));
        }
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Plain)
            .border_style(Style::default().fg(theme.at(0.0)))
            .title(Line::from(title))
            .title_bottom(
                Line::from(Span::styled(
                    " esc · save ",
                    Style::default().fg(Color::DarkGray),
                ))
                .right_aligned(),
            );
        let inner = block.inner(area);
        block.render(area, buf);
        paint_border_gradient(area, buf, theme);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let (table_area, footer_area) = if inner.height >= 2 {
            let chunks = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).split(inner);
            (chunks[0], Some(chunks[1]))
        } else {
            (inner, None)
        };

        let entries = Self::entries_with(cfg, self.lyrics_order_open);
        let vis = table_area.height as usize;
        let sel_line = entries
            .iter()
            .position(|e| matches!(e, Entry::Item(id) if *id == self.sel))
            .unwrap_or(0);
        if vis > 0 {
            if sel_line < self.scroll {
                self.scroll = sel_line;
            } else if sel_line >= self.scroll + vis {
                self.scroll = sel_line + 1 - vis;
            }
            let max_scroll = entries.len().saturating_sub(vis);
            if self.scroll > max_scroll {
                self.scroll = max_scroll;
            }
        } else {
            self.scroll = 0;
        }

        let contrast = contrast_on(theme.at(0.0));
        let three = table_area.width >= 34;
        let widths: Vec<Constraint> = if three {
            vec![
                Constraint::Length(LABEL_W as u16 + 1),
                Constraint::Min(4),
                Constraint::Length(13),
            ]
        } else {
            let w = table_area.width as usize;
            let lw = LABEL_W.min(w.saturating_sub(8)).max(1);
            vec![Constraint::Length(lw as u16), Constraint::Min(7)]
        };
        let gauge_w = if three {
            let fixed = (LABEL_W + 1) + 13 + 2;
            (table_area.width as usize).saturating_sub(fixed)
        } else {
            0
        };

        let mut rows: Vec<Row> = Vec::new();
        let mut hit: Vec<Option<usize>> = Vec::with_capacity(vis);
        for entry in entries.iter().skip(self.scroll).take(vis) {
            match *entry {
                Entry::Header(title) => {
                    let cell = Cell::from(Line::from(Span::styled(
                        format!(" {title}"),
                        Style::default().fg(hi_accent).add_modifier(Modifier::BOLD),
                    )));
                    if three {
                        rows.push(Row::new(vec![cell, Cell::from(""), Cell::from("")]).height(1));
                    } else {
                        rows.push(Row::new(vec![cell, Cell::from("")]).height(1));
                    }
                    hit.push(None);
                }
                Entry::Item(id) => {
                    let selected = id == self.sel;
                    let row_style = if selected {
                        Style::default()
                            .bg(theme.at(0.0))
                            .fg(contrast)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default()
                    };
                    let label = if id == S_RESET {
                        "reset all".to_string()
                    } else if id == S_LYRICS_ORDER {
                        "lyrics order".to_string()
                    } else if id == S_SCROLL_ANIM {
                        "scroll animation".to_string()
                    } else if id == S_LYRICS_ANIM {
                        "lyrics animation".to_string()
                    } else if let Some(provider) = provider_name(id) {
                        crate::render::provider_label(provider)
                    } else {
                        LABELS[id].to_string()
                    };
                    let marker = if selected { "▸" } else { " " };
                    let label_style = if let Some(provider) = provider_name(id) {
                        provider_style(provider, selected, cfg.color_256)
                    } else if selected {
                        Style::default().fg(contrast).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default()
                    };
                    let label_cell = Cell::from(Line::from(Span::styled(
                        format!("{marker} {label}"),
                        label_style,
                    )));
                    let value = value_line(
                        cfg,
                        id,
                        selected,
                        theme,
                        contrast,
                        self.lyrics_order_open,
                    );
                    if three {
                        let control =
                            Line::from(control_spans(cfg, id, gauge_w, theme, selected, contrast));
                        let value_cell = Cell::from(value.alignment(Alignment::Right));
                        rows.push(
                            Row::new(vec![label_cell, Cell::from(control), value_cell])
                                .style(row_style)
                                .height(1),
                        );
                    } else {
                        let value_cell = Cell::from(value.alignment(Alignment::Right));
                        rows.push(
                            Row::new(vec![label_cell, value_cell])
                                .style(row_style)
                                .height(1),
                        );
                    }
                    hit.push(Some(id));
                }
            }
        }
        self.last_table = table_area;
        self.last_hit = hit;

        let table = Table::new(rows, widths)
            .column_spacing(1)
            .style(Style::default().bg(Color::Reset));
        table.render(table_area, buf);

        if let Some(fa) = footer_area {
            let (text, style) = if self.confirm_reset {
                (
                    " confirm reset: press →".to_string(),
                    Style::default()
                        .fg(Color::White)
                        .bg(Color::Red)
                        .add_modifier(Modifier::BOLD),
                )
            } else {
                let ids = self.nav_ids(cfg);
                let pos = ids.iter().position(|&id| id == self.sel).unwrap_or(0);
                let text = if is_provider_id(self.sel) {
                    format!(" {}/{} · ←→ reorder · enter", pos + 1, ids.len())
                } else if self.sel == S_LYRICS_ORDER {
                    if self.lyrics_order_open {
                        " enter/click collapse".to_string()
                    } else {
                        " enter/click expand".to_string()
                    }
                } else {
                    match self.sel {
                        S_CHARSET => " ←→ preset · enter edit".to_string(),
                        S_RESET => " → · reset to defaults".to_string(),
                        _ => format!(" {}/{} · ←→ change · enter", pos + 1, ids.len()),
                    }
                };
                (text, Style::default().fg(Color::DarkGray))
            };
            Paragraph::new(Line::from(Span::styled(text, style))).render(fa, buf);
        }
    }
}

fn format_value(cfg: &Config, id: usize) -> String {
    match id {
        S_BARS => {
            if cfg.bars == 0 {
                "auto".to_string()
            } else {
                format!("{}", cfg.bars)
            }
        }
        S_AUTO => {
            if cfg.autosens {
                "on".to_string()
            } else {
                "off".to_string()
            }
        }
        S_GRAD => format!("{}", cfg.gradient_amt),
        S_COLORS => match colors_mode(&cfg.colors) {
            1 => "jefetch".to_string(),
            2 => "mpris".to_string(),
            _ => "custom".to_string(),
        },
        S_GLO | S_GHI => {
            let hx = if id == S_GLO {
                cfg.gradient_low.as_str()
            } else {
                cfg.gradient_high.as_str()
            };
            match color_name(hx) {
                Some(nm) => nm.to_string(),
                None => hx.to_string(),
            }
        }
        S_MODE => cfg.mode.clone(),
        S_SCROLL_ANIM => cfg.scroll_anim.clone(),
        S_LYRICS_ANIM => {
            let mut chars = cfg.lyrics_anim.chars();
            match chars.next() {
                Some(c) => c.to_ascii_uppercase().to_string() + chars.as_str(),
                None => String::new(),
            }
        }
        S_NOISE => format!("{:.2}", cfg.noise_reduction),
        S_WAVESM => format!("{:.2}", cfg.wave_smoothing),
        S_SENS => format!("{:.0}", cfg.sensitivity),
        S_BARW => format!("{}", cfg.bar_width),
        S_SPACING => format!("{}", cfg.bar_spacing),
        S_FPS => format!("{}", cfg.framerate),
        S_LOW => format!("{}", cfg.lower_cutoff),
        S_HIGH => format!("{}", cfg.higher_cutoff),
        S_RATE => format!("{}", cfg.sample_rate),
        S_CH => format!("{}", cfg.channels),
        S_CHARSET => match charset_preset_name(&cfg.chars) {
            Some(name) => name.to_string(),
            None => String::from_utf8_lossy(&cfg.chars).into_owned(),
        },
        S_CHARSET_FADE => format!("{}", cfg.charset_fade),
        S_TEXTSIZE => {
            if cfg.text_size == 0 {
                "auto".to_string()
            } else {
                format!("{}", cfg.text_size)
            }
        }
        id if is_provider_id(id) => match provider_position(cfg, id) {
            Some(pos) => format!("#{}", pos + 1),
            None => String::new(),
        },
        S_OFFSET => format!("{:+}ms", cfg.lyric_offset_ms),
        S_STYLE => {
            if cfg.text_style == "vim" {
                "Vim".to_string()
            } else {
                "Regular".to_string()
            }
        }
        S_ALIGN => cfg.text_align.clone(),
        S_WORD => {
            if cfg.prefer_word_synced {
                "on".to_string()
            } else {
                "off".to_string()
            }
        }
        _ => String::new(),
    }
}

fn value_line(
    cfg: &Config,
    id: usize,
    selected: bool,
    theme: SettingsTheme,
    contrast: Color,
    lyrics_order_open: bool,
) -> Line<'static> {
    if id == S_LYRICS_ORDER {
        let style = if selected {
            Style::default().fg(contrast).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        let text = if lyrics_order_open {
            "▾ collapse"
        } else {
            "▸ expand"
        };
        return Line::from(Span::styled(text, style));
    }
    if id == S_RESET {
        let style = if selected {
            Style::default().fg(contrast).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        return Line::from(Span::styled("press →", style));
    }
    let text = format_value(cfg, id);
    let base = if let Some(provider) = provider_name(id) {
        provider_style(provider, selected, cfg.color_256)
    } else if selected {
        Style::default().fg(contrast).add_modifier(Modifier::BOLD)
    } else {
        Style::default()
    };
    if id == S_GLO || id == S_GHI {
        let spec = if id == S_GLO {
            cfg.gradient_low.as_str()
        } else {
            cfg.gradient_high.as_str()
        };
        let swatch = color_for_spec(spec);
        return Line::from(vec![
            Span::styled("■ ", Style::default().fg(swatch)),
            Span::styled(text, base),
        ]);
    }
    if id == S_AUTO || id == S_WORD {
        let on = if id == S_AUTO {
            cfg.autosens
        } else {
            cfg.prefer_word_synced
        };
        let marker = if on { "■ " } else { "□ " };
        if selected {
            return Line::from(Span::styled(format!("{marker}{text}"), base));
        }
        let marker_style = Style::default().fg(if on { theme.high() } else { Color::DarkGray });
        let text_style = if on {
            Style::default()
        } else {
            Style::default().fg(Color::DarkGray)
        };
        return Line::from(vec![
            Span::styled(marker, marker_style),
            Span::styled(text, text_style),
        ]);
    }
    Line::from(Span::styled(text, base))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use ratatui::layout::Rect;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn render(ui: &mut SettingsUi, cfg: &Config, w: u16, h: u16) -> Buffer {
        let mut buf = Buffer::empty(Rect::new(0, 0, w, h));
        SettingsWidget::new(ui, cfg).render(buf.area, &mut buf);
        buf
    }

    fn buffer_text(buf: &Buffer) -> String {
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn visible_rows_per_mode() {
        fn rows_for(mode: &str) -> Vec<usize> {
            let mut cfg = Config::default();
            cfg.mode = mode.to_string();
            SettingsUi::visible_rows(&cfg)
        }
        let bars = rows_for("bars");
        assert!(bars.contains(&S_BARS) && bars.contains(&S_CHARSET) && bars.contains(&S_SENS));
        assert!(!bars.contains(&S_TEXTSIZE));
        assert!(bars.contains(&S_GRAD) && bars.contains(&S_COLORS));
        let wave = rows_for("wave");
        assert!(wave.contains(&S_CHARSET));
        assert!(!wave.contains(&S_BARS) && !wave.contains(&S_TEXTSIZE) && !wave.contains(&S_SENS));
        assert!(wave.contains(&S_MODE) && wave.contains(&S_FPS) && wave.contains(&S_RATE));
        assert!(wave.contains(&S_WAVESM) && !wave.contains(&S_ALIGN));
        assert!(!wave.contains(&S_SCROLL_ANIM));
        let scope = rows_for("oscilloscope");
        assert!(scope.contains(&S_CHARSET) && scope.contains(&S_RATE));
        assert!(!scope.contains(&S_BARS) && !scope.contains(&S_TEXTSIZE));
        let lyr = rows_for("lyrics");
        assert!(lyr.contains(&S_CHARSET));
        assert!(lyr.contains(&S_TEXTSIZE) && lyr.contains(&S_OFFSET));
        assert!(lyr.contains(&S_LYRICS_ORDER));
        assert!(lyr.contains(&S_SCROLL_ANIM));
        assert!(lyr.contains(&S_LYRICS_ANIM));
        for index in 0..crate::lyrics::ALL_PROVIDERS.len() {
            assert!(!lyr.contains(&(S_PROVIDER_BASE + index)));
        }
        assert!(lyr.contains(&S_ALIGN));
        assert!(lyr.contains(&S_WORD));
        assert!(!lyr.contains(&S_SENS) && !lyr.contains(&S_BARS));
        assert!(!lyr.contains(&S_RATE) && !lyr.contains(&S_CH));
        let mut lyrics_cfg = Config::default();
        lyrics_cfg.mode = "lyrics".to_string();
        let expanded = SettingsUi::visible_rows_with(&lyrics_cfg, true);
        for index in 0..crate::lyrics::ALL_PROVIDERS.len() {
            assert!(expanded.contains(&(S_PROVIDER_BASE + index)));
        }

        assert_eq!(rows_for("text"), lyr);
        let unknown = rows_for("ai");
        assert!(!unknown.contains(&S_BARS) && !unknown.contains(&S_TEXTSIZE));
        assert!(unknown.contains(&S_MODE) && unknown.contains(&S_FPS));
        for m in ["bars", "wave", "oscilloscope", "lyrics", "text", "bogus"] {
            let v = rows_for(m);
            let mut s = v.clone();
            s.sort_unstable();
            s.dedup();
            assert_eq!(v.len(), s.len(), "no dupes for {}", m);
        }
    }

    #[test]
    fn charset_in_every_mode_and_audio_hidden_for_lyrics() {
        for mode in ["bars", "wave", "oscilloscope", "lyrics", "text"] {
            let mut cfg = Config::default();
            cfg.mode = mode.to_string();
            let sections = SettingsUi::sections(&cfg);
            let layout = sections
                .iter()
                .find(|(name, _)| *name == "Layout")
                .expect("layout section");
            assert!(
                layout.1.contains(&S_CHARSET) && layout.1.contains(&S_CHARSET_FADE),
                "{}",
                mode
            );
            let has_audio = sections.iter().any(|(name, _)| *name == "Audio");
            assert_eq!(has_audio, mode != "lyrics" && mode != "text", "{}", mode);
        }
    }

    #[test]
    fn override_colors_hide_custom_gradient_rows() {
        let mut cfg = Config::default();
        cfg.mode = "bars".to_string();
        assert!(SettingsUi::visible_rows(&cfg).contains(&S_GLO));
        for mode in ["jefetch", "mpris"] {
            cfg.colors = mode.to_string();
            let rows = SettingsUi::visible_rows(&cfg);
            assert!(!rows.contains(&S_GLO) && !rows.contains(&S_GHI), "{}", mode);
            assert!(rows.contains(&S_COLORS), "{}", mode);
            assert_eq!(
                rows.contains(&S_GRAD),
                mode == "mpris",
                "jefetch keeps two fixed colors; {} gradient row",
                mode
            );
        }
    }

    #[test]
    fn colors_cycle_custom_jefetch_mpris() {
        let mut cfg = Config::default();
        cfg.gradient_low = "112233".to_string();
        cfg.gradient_high = "445566".to_string();
        let mut changed = 0;
        SettingsUi::adjust(&mut cfg, S_COLORS, 1, &mut changed);
        assert_eq!(colors_mode(&cfg.colors), 1);
        SettingsUi::adjust(&mut cfg, S_COLORS, 1, &mut changed);
        assert_eq!(colors_mode(&cfg.colors), 2);
        SettingsUi::adjust(&mut cfg, S_COLORS, 1, &mut changed);
        assert_eq!(colors_mode(&cfg.colors), 0);
        assert_eq!(cfg.gradient_low, "112233");
        assert_eq!(cfg.gradient_high, "445566");
        assert_ne!(changed & CH_LAYOUT, 0);
    }

    #[test]
    fn click_selects_and_adjusts() {
        let mut cfg = Config::default();
        cfg.mode = "bars".to_string();
        let mut ui = SettingsUi::default();
        let buf = render(&mut ui, &cfg, 44, 30);
        assert!(buffer_text(&buf).contains("sharkvis"));
        let t = ui.last_table;
        let idx = ui
            .last_hit
            .iter()
            .position(|h| *h == Some(S_FPS))
            .expect("fps row visible");
        let y = t.y as u32 + idx as u32;
        let before = cfg.framerate;
        let mut changed = 0;
        ui.click(&mut cfg, 4, y, &mut changed);
        assert_eq!(ui.sel, S_FPS);
        assert_eq!(cfg.framerate, before - 5);
        assert_eq!(changed & CH_LAYOUT, CH_LAYOUT);
        ui.click(&mut cfg, t.x as u32 + t.width as u32 - 2, y, &mut changed);
        assert_eq!(cfg.framerate, before);
        ui.click(&mut cfg, 99, y, &mut changed);
        assert_eq!(ui.sel, S_FPS);
    }

    #[test]
    fn nav_never_lands_offscreen() {
        let mut cfg = Config::default();
        cfg.mode = "wave".to_string();
        let mut ui = SettingsUi::default();
        ui.sel = S_BARS;
        ui.clamp_sel(&cfg);
        assert_eq!(ui.sel, S_MODE);
        let ids = ui.nav_ids(&cfg);
        assert!(ids.contains(&S_RESET));
        assert!(!ids.contains(&S_BARS));
        ui.sel = S_MODE;
        ui.key(&mut cfg, key(KeyCode::Down), &mut 0);
        assert!(ui.nav_ids(&cfg).contains(&ui.sel));
    }

    #[test]
    fn charset_fade_slider_clamps_and_updates() {
        let mut cfg = Config::default();
        let mut changed = 0;
        assert_eq!(format_value(&cfg, S_CHARSET_FADE), "0");
        SettingsUi::adjust(&mut cfg, S_CHARSET_FADE, -1, &mut changed);
        assert_eq!(cfg.charset_fade, 0);
        SettingsUi::adjust(&mut cfg, S_CHARSET_FADE, 1, &mut changed);
        assert_eq!(cfg.charset_fade, 5);
        assert_eq!(format_value(&cfg, S_CHARSET_FADE), "5");
        assert_ne!(changed & CH_LAYOUT, 0);
        for _ in 0..30 {
            SettingsUi::adjust(&mut cfg, S_CHARSET_FADE, 1, &mut changed);
        }
        assert_eq!(cfg.charset_fade, 100);
        assert_eq!(format_value(&cfg, S_CHARSET_FADE), "100");
    }

    #[test]
    fn charset_cycles_presets_and_enter_edits() {
        let mut cfg = Config::default();
        let mut changed = 0;
        assert_eq!(format_value(&cfg, S_CHARSET), "blocks");
        SettingsUi::adjust(&mut cfg, S_CHARSET, 1, &mut changed);
        assert_eq!(
            cfg.chars,
            crate::config::CHARSET_PRESETS[1].1.as_bytes().to_vec()
        );
        assert_eq!(format_value(&cfg, S_CHARSET), "half");
        assert_ne!(changed & CH_LAYOUT, 0);
        SettingsUi::adjust(&mut cfg, S_CHARSET, -1, &mut changed);
        assert_eq!(cfg.chars, crate::config::DEFAULT_CHARS.to_vec());
        let mut ui = SettingsUi::default();
        ui.sel = S_CHARSET;
        changed = 0;
        ui.key(&mut cfg, key(KeyCode::Enter), &mut changed);
        assert!(ui.editing_charset());
        assert_eq!(changed, 0);
        ui.key(&mut cfg, key(KeyCode::Backspace), &mut changed);
        ui.key(&mut cfg, key(KeyCode::Char('x')), &mut changed);
        ui.key(&mut cfg, key(KeyCode::Left), &mut changed);
        ui.key(&mut cfg, key(KeyCode::Char('y')), &mut changed);
        assert_eq!(changed, 0);
        ui.key(&mut cfg, key(KeyCode::Enter), &mut changed);
        assert!(!ui.editing_charset());
        assert_eq!(cfg.chars, "▁▂▃▄▅▆▇yx".as_bytes());
        assert_ne!(changed & CH_LAYOUT, 0);
        assert_eq!(format_value(&cfg, S_CHARSET), "▁▂▃▄▅▆▇yx");
        ui.sel = S_CHARSET;
        changed = 0;
        ui.key(&mut cfg, key(KeyCode::Enter), &mut changed);
        assert!(ui.editing_charset());
        ui.key(&mut cfg, key(KeyCode::Char('!')), &mut changed);
        ui.key(&mut cfg, key(KeyCode::Esc), &mut changed);
        assert!(!ui.editing_charset());
        assert_eq!(cfg.chars, "▁▂▃▄▅▆▇yx".as_bytes());
        assert_eq!(changed, 0);
        cfg.chars = b"xyz".to_vec();
        assert_eq!(format_value(&cfg, S_CHARSET), "xyz");
        SettingsUi::adjust(&mut cfg, S_CHARSET, 1, &mut changed);
        assert_eq!(cfg.chars, crate::config::DEFAULT_CHARS.to_vec());
        SettingsUi::adjust(&mut cfg, S_CHARSET, -1, &mut changed);
        assert_eq!(
            cfg.chars,
            crate::config::CHARSET_PRESETS[crate::config::CHARSET_PRESETS.len() - 1]
                .1
                .as_bytes()
                .to_vec()
        );
    }

    #[test]
    fn charset_editor_renders_and_empty_save_uses_defaults() {
        let mut cfg = Config::default();
        cfg.mode = "bars".to_string();
        cfg.chars = b"xyz".to_vec();
        let mut ui = SettingsUi::default();
        ui.sel = S_CHARSET;
        let mut changed = 0;
        ui.key(&mut cfg, key(KeyCode::Enter), &mut changed);
        let buf = render(&mut ui, &cfg, 44, 30);
        let text = buffer_text(&buf);
        assert!(text.contains("charset editor"));
        assert!(text.contains("preview"));
        assert!(text.contains("xyz"));
        ui.key(&mut cfg, key(KeyCode::Home), &mut changed);
        ui.key(&mut cfg, key(KeyCode::Delete), &mut changed);
        ui.key(&mut cfg, key(KeyCode::Delete), &mut changed);
        ui.key(&mut cfg, key(KeyCode::Delete), &mut changed);
        ui.key(&mut cfg, key(KeyCode::Enter), &mut changed);
        assert_eq!(cfg.chars, crate::config::DEFAULT_CHARS.to_vec());
        assert_ne!(changed & CH_LAYOUT, 0);
    }

    #[test]
    fn provider_order_reorders_in_settings() {
        let mut cfg = Config::default();
        cfg.mode = "lyrics".to_string();
        let mut changed = 0;
        let first = provider_id("lyprio").unwrap();
        let second = provider_id("betterlyrics").unwrap();
        SettingsUi::adjust(&mut cfg, first, 1, &mut changed);
        assert_eq!(cfg.provider_order[0].as_str(), "betterlyrics");
        assert_eq!(cfg.provider_order[1].as_str(), "lyprio");
        assert_eq!(cfg.provider_order[2].as_str(), "lrcred");
        assert_eq!(format_value(&cfg, first), "#2");
        SettingsUi::adjust(&mut cfg, second, 1, &mut changed);
        assert_eq!(cfg.provider_order[0].as_str(), "lyprio");
        assert_eq!(cfg.provider_order[1].as_str(), "betterlyrics");
        SettingsUi::adjust(&mut cfg, first, -1, &mut changed);
        assert_eq!(cfg.provider_order[0].as_str(), "lyprio");
        let youtube = provider_id("youtube").unwrap();
        SettingsUi::adjust(&mut cfg, youtube, -1, &mut changed);
        assert_eq!(cfg.provider_order[9].as_str(), "youtube");
        assert_eq!(cfg.provider_order[10].as_str(), "musixmatch");
        for _ in 0..9 {
            SettingsUi::adjust(&mut cfg, youtube, -1, &mut changed);
        }
        assert_eq!(cfg.provider_order[0].as_str(), "youtube");
        assert_eq!(format_value(&cfg, youtube), "#1");
        let before = cfg.provider_order.clone();
        SettingsUi::adjust(&mut cfg, youtube, -1, &mut changed);
        assert_eq!(cfg.provider_order, before);
        SettingsUi::adjust(&mut cfg, youtube, 1, &mut changed);
        assert_eq!(cfg.provider_order[1].as_str(), "youtube");
        assert_eq!(cfg.provider_order[0].as_str(), "lyprio");
        assert!(!SettingsUi::visible_rows(&cfg).iter().any(|id| is_provider_id(*id)));
        let rows = SettingsUi::visible_rows_with(&cfg, true);
        let provider_rows: Vec<usize> = rows
            .into_iter()
            .filter(|id| is_provider_id(*id))
            .collect();
        let expected: Vec<usize> = cfg
            .provider_order
            .iter()
            .filter_map(|name| provider_id(name))
            .collect();
        assert_eq!(provider_rows, expected);
        assert_eq!(provider_rows[0], first);
        assert_eq!(provider_rows[1], youtube);
        assert_eq!(provider_rows.len(), crate::lyrics::ALL_PROVIDERS.len());
    }

    #[test]
    fn provider_rows_use_brand_colors() {
        let mut cfg = Config::default();
        cfg.mode = "lyrics".to_string();
        let mut ui = SettingsUi::default();
        ui.lyrics_order_open = true;
        ui.sel = provider_id("lyprio").unwrap();
        let buf = render(&mut ui, &cfg, 44, 60);
        let table = ui.last_table;
        for (index, provider) in crate::lyrics::ALL_PROVIDERS.iter().copied().enumerate() {
            let id = S_PROVIDER_BASE + index;
            let row = ui
                .last_hit
                .iter()
                .position(|hit| *hit == Some(id))
                .unwrap_or_else(|| panic!("{provider} row visible"));
            let x = table.x + 2;
            let y = table.y + row as u16;
            let expected = crate::render::provider_color(provider, cfg.color_256);
            assert_ne!(expected, Color::Rgb(0x80, 0x80, 0x80), "{provider}");
            assert_eq!(buf[(x, y)].fg, expected, "{provider}");
        }
    }

    #[test]
    fn lyrics_order_button_expands_and_collapses() {
        let mut cfg = Config::default();
        cfg.mode = "lyrics".to_string();
        let mut ui = SettingsUi::default();
        ui.sel = S_LYRICS_ORDER;
        let mut changed = 0;
        assert!(!ui.nav_ids(&cfg).iter().any(|id| is_provider_id(*id)));
        assert!(ui.nav_ids(&cfg).contains(&S_LYRICS_ORDER));
        let buf = render(&mut ui, &cfg, 44, 40);
        let text = buffer_text(&buf);
        assert!(text.contains("lyrics order"));
        assert!(text.contains("expand"));
        assert!(!ui.nav_ids(&cfg).iter().any(|id| is_provider_id(*id)));
        ui.key(&mut cfg, key(KeyCode::Enter), &mut changed);
        assert!(ui.lyrics_order_open);
        assert_eq!(changed, 0);
        let ids = ui.nav_ids(&cfg);
        assert!(ids.contains(&provider_id("lyprio").unwrap()));
        let buf = render(&mut ui, &cfg, 44, 40);
        let idx = ui
            .last_hit
            .iter()
            .position(|h| *h == Some(S_LYRICS_ORDER))
            .expect("lyrics order row visible");
        let t = ui.last_table;
        ui.click(&mut cfg, 4, t.y as u32 + idx as u32, &mut changed);
        assert!(!ui.lyrics_order_open);
        assert_eq!(changed, 0);
        assert!(buffer_text(&buf).contains("lyrics order"));
        ui.key(&mut cfg, key(KeyCode::Right), &mut changed);
        assert!(ui.lyrics_order_open);
        ui.key(&mut cfg, key(KeyCode::Left), &mut changed);
        assert!(!ui.lyrics_order_open);
    }

    #[test]
    fn scroll_anim_cycles_left_top_and_instant() {
        let mut cfg = Config::default();
        let mut changed = 0;
        assert_eq!(format_value(&cfg, S_SCROLL_ANIM), "left");
        SettingsUi::adjust(&mut cfg, S_SCROLL_ANIM, 1, &mut changed);
        assert_eq!(cfg.scroll_anim, "top");
        assert_eq!(format_value(&cfg, S_SCROLL_ANIM), "top");
        assert_ne!(changed & CH_LAYOUT, 0);
        SettingsUi::adjust(&mut cfg, S_SCROLL_ANIM, 1, &mut changed);
        assert_eq!(cfg.scroll_anim, "instant");
        assert_eq!(format_value(&cfg, S_SCROLL_ANIM), "instant");
        SettingsUi::adjust(&mut cfg, S_SCROLL_ANIM, 1, &mut changed);
        assert_eq!(cfg.scroll_anim, "left");
        SettingsUi::adjust(&mut cfg, S_SCROLL_ANIM, -1, &mut changed);
        assert_eq!(cfg.scroll_anim, "instant");
        SettingsUi::adjust(&mut cfg, S_SCROLL_ANIM, -1, &mut changed);
        assert_eq!(cfg.scroll_anim, "top");
        SettingsUi::adjust(&mut cfg, S_SCROLL_ANIM, -1, &mut changed);
        assert_eq!(cfg.scroll_anim, "left");
    }

    #[test]
    fn lyrics_anim_cycles_metrolist_styles() {
        let mut cfg = Config::default();
        let mut changed = 0;
        assert_eq!(format_value(&cfg, S_LYRICS_ANIM), "Apple");
        SettingsUi::adjust(&mut cfg, S_LYRICS_ANIM, 1, &mut changed);
        assert_eq!(cfg.lyrics_anim, "braccato");
        assert_eq!(format_value(&cfg, S_LYRICS_ANIM), "Braccato");
        assert_ne!(changed & CH_LAYOUT, 0);
        SettingsUi::adjust(&mut cfg, S_LYRICS_ANIM, 1, &mut changed);
        assert_eq!(cfg.lyrics_anim, "expressive");
        assert_eq!(format_value(&cfg, S_LYRICS_ANIM), "Expressive");
        SettingsUi::adjust(&mut cfg, S_LYRICS_ANIM, 1, &mut changed);
        assert_eq!(cfg.lyrics_anim, "omarchy");
        assert_eq!(format_value(&cfg, S_LYRICS_ANIM), "Omarchy");
        SettingsUi::adjust(&mut cfg, S_LYRICS_ANIM, 1, &mut changed);
        assert_eq!(cfg.lyrics_anim, "simple");
        assert_eq!(format_value(&cfg, S_LYRICS_ANIM), "Simple");
        SettingsUi::adjust(&mut cfg, S_LYRICS_ANIM, 1, &mut changed);
        assert_eq!(cfg.lyrics_anim, "none");
        assert_eq!(format_value(&cfg, S_LYRICS_ANIM), "None");
        SettingsUi::adjust(&mut cfg, S_LYRICS_ANIM, 1, &mut changed);
        assert_eq!(cfg.lyrics_anim, "apple");
        SettingsUi::adjust(&mut cfg, S_LYRICS_ANIM, -1, &mut changed);
        assert_eq!(cfg.lyrics_anim, "none");
    }

    #[test]
    fn word_sync_toggles() {
        let mut cfg = Config::default();
        let mut changed = 0;
        assert!(cfg.prefer_word_synced);
        SettingsUi::adjust(&mut cfg, S_WORD, 1, &mut changed);
        assert!(!cfg.prefer_word_synced);
        SettingsUi::adjust(&mut cfg, S_WORD, 1, &mut changed);
        assert!(cfg.prefer_word_synced);
        assert_ne!(changed & CH_LAYOUT, 0);
    }

    #[test]
    fn settings_widget_shows_groups_and_selection() {
        let mut cfg = Config::default();
        cfg.mode = "bars".to_string();
        let mut ui = SettingsUi::default();
        let buf = render(&mut ui, &cfg, 44, 30);
        let text = buffer_text(&buf);
        assert!(text.contains("Visualizer"));
        assert!(text.contains("Colors"));
        assert!(text.contains("Layout"));
        assert!(text.contains("Audio"));
        assert!(text.contains("System"));
        let mut found_selected = false;
        for cell in buf.content.iter() {
            if cell.bg == Color::Rgb(0, 200, 255) {
                found_selected = true;
            }
        }
        assert!(found_selected);
    }

    #[test]
    fn scroll_animation_label_is_not_truncated() {
        let mut cfg = Config::default();
        cfg.mode = "lyrics".to_string();
        let mut ui = SettingsUi::default();
        let buf = render(&mut ui, &cfg, 44, 40);
        assert!(buffer_text(&buf).contains("scroll animation"));
        assert!(buffer_text(&buf).contains("lyrics animation"));
        let narrow = render(&mut ui, &cfg, 28, 40);
        let narrow_text = buffer_text(&narrow);
        assert!(narrow_text.contains("scroll animation"));
        assert!(narrow_text.contains("lyrics animation"));
    }

    #[test]
    fn scroll_keeps_selection_visible_in_short_panel() {
        let mut cfg = Config::default();
        cfg.mode = "bars".to_string();
        let mut ui = SettingsUi::default();
        ui.sel = S_RESET;
        render(&mut ui, &cfg, 44, 12);
        let t = ui.last_table;
        assert!(ui.scroll > 0);
        let idx = ui.last_hit.iter().position(|h| *h == Some(S_RESET));
        assert!(
            idx.is_some(),
            "selected reset row should be visible, table {:?}",
            t
        );
        assert!((idx.unwrap() as u16) < t.height);
    }

    #[test]
    fn navigation_page_and_home_end_keys() {
        let mut cfg = Config::default();
        cfg.mode = "bars".to_string();
        let mut ui = SettingsUi::default();
        ui.key(&mut cfg, key(KeyCode::End), &mut 0);
        assert_eq!(ui.sel, S_RESET);
        ui.key(&mut cfg, key(KeyCode::Home), &mut 0);
        assert_eq!(ui.sel, S_MODE);
        ui.key(&mut cfg, key(KeyCode::PageDown), &mut 0);
        assert_ne!(ui.sel, S_MODE);
        let mut changed = 0;
        ui.key(&mut cfg, key(KeyCode::Enter), &mut changed);
        assert_ne!(changed, 0);
    }

    #[test]
    fn reset_requires_confirmation() {
        let mut cfg = Config::default();
        cfg.framerate = 90;
        let mut ui = SettingsUi::default();
        ui.sel = S_RESET;
        let mut changed = 0;
        ui.key(&mut cfg, key(KeyCode::Right), &mut changed);
        assert!(ui.confirm_reset);
        assert_eq!(cfg.framerate, 90);
        ui.key(&mut cfg, key(KeyCode::Left), &mut changed);
        assert!(!ui.confirm_reset);
        ui.key(&mut cfg, key(KeyCode::Right), &mut changed);
        ui.key(&mut cfg, key(KeyCode::Right), &mut changed);
        assert_eq!(cfg.framerate, Config::default().framerate);
        assert_eq!(changed & CH_LAYOUT, CH_LAYOUT);
    }
    #[test]
    fn gradient_colors_follow_step_count() {
        let lo = Color::Rgb(0, 0, 255);
        let hi = Color::Rgb(255, 0, 0);
        let two = SettingsTheme { lo, hi, steps: 2 };
        assert_eq!(two.at(0.0), lo);
        assert_eq!(two.at(0.49), lo);
        assert_eq!(two.at(0.5), hi);
        assert_eq!(two.at(1.0), hi);
        let one = SettingsTheme { lo, hi, steps: 1 };
        assert_eq!(one.at(0.0), lo);
        assert_eq!(one.at(0.9), lo);
        let four = SettingsTheme { lo, hi, steps: 4 };
        let mut seen = std::collections::HashSet::new();
        for t in [0.1, 0.35, 0.6, 0.9] {
            seen.insert(format!("{:?}", four.at(t)));
        }
        assert_eq!(seen.len(), 4);
    }

    #[test]
    fn settings_panel_uses_sharp_thin_controls() {
        let mut cfg = Config::default();
        cfg.mode = "bars".to_string();
        let mut ui = SettingsUi::default();
        let buf = render(&mut ui, &cfg, 44, 30);
        let text = buffer_text(&buf);
        assert!(text.contains('┌'));
        assert!(text.contains('┐'));
        assert!(text.contains('━'));
        assert!(!text.contains('╭'));
        assert!(!text.contains('░'));
    }
}
