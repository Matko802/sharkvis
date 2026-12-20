use std::time::Instant;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier};
use ratatui::widgets::Widget;

use crate::config::DEFAULT_CHARS;
use crate::lyric_anim::{AnimCell, STATE_LIT, STATE_UNLIT};

const LYRIC_SCROLL_MS: u128 = 320;

#[derive(PartialEq, Clone, Copy)]
pub enum RenderMode {
    Bars,
    Wave,
    Oscilloscope,
    Lyrics,
}

enum BigGlyph {
    Block([u8; 7]),
    Uni(&'static unifont::Glyph),
    Scaled([u16; 16], usize),
    Blank,
}

fn is_small_kana(c: char) -> bool {
    let cp = c as u32;
    matches!(
        cp,
        0x3041
            | 0x3043
            | 0x3045
            | 0x3047
            | 0x3049
            | 0x3063
            | 0x3083
            | 0x3085
            | 0x3087
            | 0x308E
            | 0x3095
            | 0x3096
            | 0x309D
            | 0x309E
            | 0x30A1
            | 0x30A3
            | 0x30A5
            | 0x30A7
            | 0x30A9
            | 0x30C3
            | 0x30E3
            | 0x30E5
            | 0x30E7
            | 0x30EE
            | 0x30F5
            | 0x30F6
            | 0x30FD
            | 0x30FE
            | 0x31F0..=0x31FF
            | 0xFF67..=0xFF6F
    )
}

struct LyricTransition {
    started: Instant,
    text: Vec<char>,
    cells: Vec<AnimCell>,
    focus: usize,
}

pub struct Renderer {
    pub rows: usize,
    pub cols: usize,
    pub bar_width: usize,
    pub bar_spacing: usize,
    pub num_bars: usize,
    pub color_256: bool,
    pub grad_lo: u32,
    pub grad_hi: u32,
    pub grad_amt: u32,
    pub grad_idx: Option<(String, String)>,
    pub mode: RenderMode,
    x_off: usize,
    row_col: Vec<Color>,
    grad_sig: (u32, u32, bool, usize, u32, Option<(String, String)>),
    glyphs: Vec<String>,
    wave_buf: Vec<f64>,
    wave_cap: usize,
    wave_pos: usize,
    wave_filled: usize,
    wave_spc: usize,
    wave_rate: u32,
    osc_l: Vec<f64>,
    osc_r: Vec<f64>,
    osc_cap: usize,
    osc_pos: usize,
    osc_filled: usize,
    osc_spc: usize,
    osc_win: usize,
    stereo_in: bool,
    osc_glow: Vec<u8>,
    sc_yrow: Vec<i64>,
    sc_lo: Vec<i64>,
    sc_hi: Vec<i64>,
    sc_lo2: Vec<i64>,
    sc_hi2: Vec<i64>,
    sm_l: Vec<f64>,
    sm_r: Vec<f64>,
    pub wave_sm: f64,
    pub wave_fps: u32,
    text: Vec<char>,
    text_dim: Vec<bool>,
    text_cells: Vec<AnimCell>,
    focus: usize,
    transition: Option<LyricTransition>,
    text_instant: bool,
    text_slide_left: bool,
    lyric_seen: bool,
    pub text_left: bool,
    pub text_size: usize,
    pub text_small: bool,
    pub loading: bool,
    pub loading_status: String,
    pub loading_step: usize,
    pub loading_total: usize,
    pub lyric_provider: String,
    pub yscale: usize,
    spin_t0: Option<std::time::Instant>,
}

fn put_cell(buf: &mut Buffer, x: usize, y: usize, symbol: &str, fg: Color, modifier: Modifier) {
    if let (Ok(xx), Ok(yy)) = (u16::try_from(x), u16::try_from(y)) {
        if let Some(cell) = buf.cell_mut((xx, yy)) {
            cell.set_symbol(symbol);
            cell.set_fg(fg);
            cell.bg = Color::Reset;
            cell.modifier = modifier;
        }
    }
}

fn cell_modifier(cell: AnimCell) -> Modifier {
    if cell.state == STATE_UNLIT {
        return Modifier::DIM;
    }
    Modifier::empty()
}

fn cell_boost(cell: AnimCell) -> f32 {
    let pulse = cell.pulse.clamp(0.0, 1.5);
    (cell.glow.max(0.0) * 1.7
        + cell.band.max(0.0) * 0.75
        + pulse * 0.35
        + cell.active.max(0.0) * 0.18
        + cell.word_glow.max(0.0) * 1.1
        + cell.wobble.max(0.0) * 0.08
        + cell.nudge.max(0.0) * 5.0)
        .clamp(0.0, 0.88)
}

fn cell_motion(cell: AnimCell, em_h: f32, box_w: f32) -> (i32, i32) {
    let dy = -(((0.05 * cell.lift
        + 0.035 * cell.pulse
        + 0.05 * cell.active
        + 0.02 * cell.wobble
        + cell.nudge)
        * em_h)
        .round() as i32);
    let dx = (cell.shift * 0.08 * box_w).round() as i32;
    (dx, dy)
}

fn highlight_color(base: Color, t: f32) -> Color {
    if t <= 0.001 {
        return base;
    }
    let k = t.clamp(0.0, 1.0);
    match base {
        Color::Rgb(r, g, b) => Color::Rgb(
            (r as f32 + (255.0 - r as f32) * k).round().clamp(0.0, 255.0) as u8,
            (g as f32 + (255.0 - g as f32) * k).round().clamp(0.0, 255.0) as u8,
            (b as f32 + (255.0 - b as f32) * k).round().clamp(0.0, 255.0) as u8,
        ),
        _ => base,
    }
}

fn anim_boosts(cells: &[AnimCell], text: &[char]) -> Vec<f32> {
    let n = text.len();
    let mut own = vec![0.0f32; n];
    for (i, c) in text.iter().enumerate() {
        if *c == '\n' {
            continue;
        }
        if let Some(cell) = cells.get(i) {
            if cell.state != STATE_UNLIT
                || cell.word_glow > 0.0
                || cell.wobble > 0.0
                || cell.nudge > 0.0
            {
                own[i] = cell_boost(*cell);
            }
        }
    }
    let mut out = own.clone();
    let mut seg_start = 0usize;
    for end in 0..=n {
        if end < n && text[end] != '\n' {
            continue;
        }
        for x in seg_start..end {
            let mut v = own[x];
            let from = x.saturating_sub(4).max(seg_start);
            let to = (x + 4).min(end.saturating_sub(1));
            for y in from..=to {
                if y == x {
                    continue;
                }
                let d = x.abs_diff(y) as f32;
                let w = 1.0 - d / 5.0;
                let spread = own[y] * w * w * 0.85;
                if spread > v {
                    v = spread;
                }
            }
            out[x] = v;
        }
        seg_start = end + 1;
    }
    out
}

fn scrollable_row(text: &[char], focus: usize) -> bool {
    let pos = focus.min(text.len());
    let mut start = pos;
    while start > 0 && text[start - 1] != '\n' {
        start -= 1;
    }
    let mut end = pos;
    while end < text.len() && text[end] != '\n' {
        end += 1;
    }
    if end <= start {
        return false;
    }
    let row: String = text[start..end].iter().collect();
    !row.trim().is_empty() && row != "No Lyrics"
}

fn lyric_scroll_shifts(span: usize, elapsed_ms: u128) -> (f32, i32, i32) {
    let p = (elapsed_ms as f32 / LYRIC_SCROLL_MS as f32).clamp(0.0, 1.0);
    let eased = p * p * (3.0 - 2.0 * p);
    let travel = span.max(1) as f32;
    let old_shift = -(eased * travel).round() as i32;
    let new_shift = ((1.0 - eased) * travel).round() as i32;
    (p, old_shift, new_shift)
}

pub(crate) fn provider_label(provider: &str) -> String {
    match provider {
        "lyprio" => "Lyprio".to_string(),
        "lrcred" => "LRC.RED".to_string(),
        "lrclib" => "LRCLIB".to_string(),
        "betterlyrics" => "BetterLyrics".to_string(),
        "unison" => "Unison".to_string(),
        "kugou" => "KuGou".to_string(),
        "paxsenix" => "Paxsenix".to_string(),
        "limusic" => "Limusic".to_string(),
        "simpmusic" => "SimpMusic".to_string(),
        "musixmatch" => "Musixmatch".to_string(),
        "youtube" => "YouTube".to_string(),
        "search" => "YouTube Search".to_string(),
        "local" => "Local".to_string(),
        _ => provider.to_string(),
    }
}

fn provider_rgb(provider: &str) -> (u8, u8, u8) {
    match provider {
        "lyprio" => (0x8b, 0x5c, 0xf6),
        "musixmatch" => (0xfc, 0x53, 0x2e),
        "kugou" => (0x00, 0x8a, 0xd4),
        "simpmusic" => (0x30, 0xc7, 0xf6),
        "limusic" => (0x78, 0xe8, 0x1b),
        "lrcred" => (0xc8, 0x10, 0x2e),
        "lrclib" => (0x31, 0x2e, 0x81),
        "betterlyrics" => (0xfa, 0xb4, 0x26),
        "unison" => (0xf2, 0x0c, 0x32),
        "paxsenix" => (0xf4, 0x72, 0xb6),
        "local" => (0x14, 0xb8, 0xa6),
        "youtube" | "search" => (0xff, 0x00, 0x00),
        _ => (0x60, 0xa5, 0xfa),
    }
}

pub(crate) fn provider_color(provider: &str, color_256: bool) -> Color {
    let (r, g, b) = provider_rgb(provider);
    if color_256 {
        Color::Indexed(crate::palette::cube_idx_nearest((r, g, b)))
    } else {
        Color::Rgb(r, g, b)
    }
}

impl Renderer {
    fn index_color(&self, lo: &str, hi: &str, t: f64) -> Color {
        let spec = match crate::palette::ramp_spec(lo, hi, t) {
            Some(s) => s,
            None => {
                let s = if t < 0.5 { lo } else { hi };
                s.trim().to_string()
            }
        };
        match crate::palette::spec_index(&spec) {
            Some(idx) => match idx {
                0 => Color::Black,
                1 => Color::Red,
                2 => Color::Green,
                3 => Color::Yellow,
                4 => Color::Blue,
                5 => Color::Magenta,
                6 => Color::Cyan,
                7 => Color::Gray,
                8 => Color::DarkGray,
                9 => Color::LightRed,
                10 => Color::LightGreen,
                11 => Color::LightYellow,
                12 => Color::LightBlue,
                13 => Color::LightMagenta,
                14 => Color::LightCyan,
                15 => Color::White,
                n => Color::Indexed(n),
            },
            None => match crate::config::color_to_rgb_any(&spec) {
                Some((r, g, b)) => Color::Rgb(r as u8, g as u8, b as u8),
                None => Color::Reset,
            },
        }
    }

    fn render_glyph(&self, gi: i32) -> &str {
        if gi <= 0 || self.glyphs.is_empty() {
            return " ";
        }
        let n = self.glyphs.len() as i32;
        let mut idx = ((gi - 1) as f64 * (n - 1) as f64 / 7.0 + 0.5) as i32;
        if idx < 0 {
            idx = 0;
        } else if idx >= n {
            idx = n - 1;
        }
        self.glyphs[idx as usize].as_str()
    }

    pub fn set_glyphs(&mut self, src: Option<&[u8]>) {
        let src = match src {
            Some(s) if !s.is_empty() => s,
            _ => DEFAULT_CHARS,
        };
        self.glyphs.clear();
        let mut p = 0;
        while p < src.len() && self.glyphs.len() < 64 {
            let c = src[p];
            let seq = if c < 0x80 {
                1
            } else if (c & 0xE0) == 0xC0 {
                2
            } else if (c & 0xF0) == 0xE0 {
                3
            } else {
                4
            };
            let mut dst = Vec::with_capacity(seq);
            let mut i = 0;
            while i < seq && i < 7 && p < src.len() {
                dst.push(src[p]);
                p += 1;
                i += 1;
            }
            self.glyphs
                .push(String::from_utf8_lossy(&dst).into_owned());
        }
        if self.glyphs.is_empty() {
            self.glyphs.push(" ".to_string());
        }
    }

    fn bar_color(&self, from_bottom: u32, rows: u32) -> Color {
        let mut frac = if rows > 1 {
            from_bottom as f64 / (rows - 1) as f64
        } else {
            0.0
        };

        let n = self.grad_amt.clamp(1, 256) as f64;
        frac = if n <= 1.0 {
            0.0
        } else {
            (frac * n).floor().min(n - 1.0) / (n - 1.0)
        };
        if let Some((lo, hi)) = self.grad_idx.as_ref() {
            return self.index_color(lo, hi, frac);
        }
        let lo_r = (self.grad_lo >> 16) & 0xff;
        let lo_g = (self.grad_lo >> 8) & 0xff;
        let lo_b = self.grad_lo & 0xff;
        let hi_r = (self.grad_hi >> 16) & 0xff;
        let hi_g = (self.grad_hi >> 8) & 0xff;
        let hi_b = self.grad_hi & 0xff;
        let mut cr = (lo_r as f64 + (hi_r as f64 - lo_r as f64) * frac + 0.5) as u32;
        let mut cg = (lo_g as f64 + (hi_g as f64 - lo_g as f64) * frac + 0.5) as u32;
        let mut cb = (lo_b as f64 + (hi_b as f64 - lo_b as f64) * frac + 0.5) as u32;
        if cr > 255 {
            cr = 255;
        }
        if cg > 255 {
            cg = 255;
        }
        if cb > 255 {
            cb = 255;
        }
        if self.color_256 {
            let idx = 16 + 36 * ((cr * 6) / 256) + 6 * ((cg * 6) / 256) + (cb * 6) / 256;
            Color::Indexed(idx as u8)
        } else {
            Color::Rgb(cr as u8, cg as u8, cb as u8)
        }
    }

    fn row_colors(&mut self) {
        let sig = (
            self.grad_lo,
            self.grad_hi,
            self.color_256,
            self.rows,
            self.grad_amt,
            self.grad_idx.clone(),
        );
        if self.grad_sig == sig {
            return;
        }
        self.grad_sig = sig;
        for y in 0..self.rows {
            self.row_col[y] = self.bar_color((self.rows - 1 - y) as u32, self.rows as u32);
        }
    }

    fn clear_region(&self, buf: &mut Buffer, x_start: usize, region_w: usize) {
        let x_end = (x_start + region_w).min(self.cols);
        for y in 0..self.rows {
            for x in x_start..x_end {
                if let (Ok(xx), Ok(yy)) = (u16::try_from(x), u16::try_from(y)) {
                    if let Some(cell) = buf.cell_mut((xx, yy)) {
                        cell.reset();
                    }
                }
            }
        }
    }

    pub fn new(
        rows: usize,
        cols: usize,
        bar_width: usize,
        bar_spacing: usize,
        num_bars: usize,
    ) -> Self {
        let mut r = Renderer {
            rows,
            cols,
            bar_width: if bar_width == 0 { 1 } else { bar_width },
            bar_spacing,
            num_bars,
            color_256: false,
            grad_lo: 0xff0000u32,
            grad_hi: 0x00ff00u32,
            grad_amt: 100,
            grad_idx: None,
            mode: RenderMode::Bars,
            x_off: 0,
            row_col: vec![Color::Reset; rows],
            grad_sig: (0, 0, false, 0, 100, None),
            glyphs: Vec::new(),
            wave_buf: Vec::new(),
            wave_cap: 0,
            wave_pos: 0,
            wave_filled: 0,
            wave_spc: 1,
            wave_rate: 48000,
            osc_l: Vec::new(),
            osc_r: Vec::new(),
            osc_cap: 0,
            osc_pos: 0,
            osc_filled: 0,
            osc_spc: 1,
            osc_win: 0,
            stereo_in: false,
            osc_glow: vec![0; rows * cols],
            sc_yrow: Vec::new(),
            sc_lo: Vec::new(),
            sc_hi: Vec::new(),
            sc_lo2: Vec::new(),
            sc_hi2: Vec::new(),
            sm_l: Vec::new(),
            sm_r: Vec::new(),
            wave_sm: 0.5,
            wave_fps: 60,
            text: "SHARKVIS".chars().collect(),
            text_dim: Vec::new(),
            text_cells: Vec::new(),
            focus: 0,
            transition: None,
            text_instant: false,
            text_slide_left: false,
            lyric_seen: false,
            text_left: false,
            text_size: 1,
            text_small: false,
            loading: false,
            loading_status: String::new(),
            loading_step: 0,
            loading_total: 0,
            lyric_provider: String::new(),
            yscale: 1,
            spin_t0: None,
        };
        r.set_glyphs(None);
        r
    }

    pub fn resize(&mut self, rows: usize, cols: usize, num_bars: usize) {
        self.rows = rows;
        self.cols = cols;
        self.num_bars = num_bars;
        self.osc_glow = vec![0; rows * cols];
        self.row_col = vec![Color::Reset; rows];
        self.grad_sig = (0, 0, false, 0, 100, None);
        self.transition = None;
    }

    pub fn set_scroll_anim(&mut self, mode: &str) {
        self.text_instant = mode == "instant";
        self.text_slide_left = mode == "left";
        if self.text_instant {
            self.transition = None;
        }
    }

    pub fn set_mode(&mut self, m: RenderMode) {
        if self.mode == m {
            return;
        }
        self.mode = m;
        self.transition = None;
        self.lyric_seen = false;
        if m == RenderMode::Oscilloscope {
            self.osc_glow.fill(0);
        }
    }

    pub fn mode_parse(name: &str) -> RenderMode {
        if name == "wave" {
            RenderMode::Wave
        } else if name == "oscilloscope" || name == "lissajous" {
            RenderMode::Oscilloscope
        } else if name == "lyrics" || name == "text" {
            RenderMode::Lyrics
        } else {
            RenderMode::Bars
        }
    }

    #[allow(dead_code)]
    pub fn set_text(&mut self, s: &str) {
        let v: Vec<char> = s.chars().take(512).collect();
        if self.text != v {
            self.focus = v.len().saturating_sub(1);
            self.text = v;
            self.text_dim.clear();
            self.text_cells.clear();
            self.transition = None;
            self.lyric_seen = false;
        }
    }

    #[cfg(test)]
    pub fn set_rich(&mut self, entries: &[(String, bool)]) {
        let rows: Vec<(String, bool, usize, usize, usize)> = entries
            .iter()
            .map(|(s, cur)| (s.clone(), *cur, usize::MAX, usize::MAX, usize::MAX))
            .collect();
        self.set_rich_rows(&rows);
    }

    #[cfg(test)]
    pub fn set_rich_rows(&mut self, entries: &[(String, bool, usize, usize, usize)]) {
        let mut text = Vec::new();
        let mut dim = Vec::new();
        let mut cells = Vec::new();
        let mut focus = 0;
        let mut found = false;
        let any_current = entries.iter().any(|(_, cur, ..)| *cur);
        for (i, (s, cur, lit, hot_start, hot_end)) in entries.iter().enumerate() {
            if i > 0 {
                text.push('\n');
                dim.push(false);
                cells.push(AnimCell::default());
            }
            let cur = *cur || !any_current;
            if cur && !found {
                focus = text.len();
                found = true;
            }
            for (ci, c) in s.chars().take(512).enumerate() {
                text.push(c);
                dim.push(!cur);
                let state = if !cur {
                    1
                } else if *lit == usize::MAX {
                    0
                } else if ci >= *hot_start && ci < *hot_end {
                    2
                } else if ci < *lit {
                    0
                } else {
                    1
                };
                cells.push(AnimCell::with_state(state));
            }
        }
        if self.text != text || self.text_dim != dim || self.text_cells != cells {
            self.text = text;
            self.text_dim = dim;
            self.text_cells = cells;
            self.focus = focus;
        }
    }

    #[cfg(test)]
    pub fn set_anim_rows(&mut self, entries: &[(String, bool, Vec<u8>)]) {
        let mapped: Vec<(String, bool, Vec<AnimCell>)> = entries
            .iter()
            .map(|(s, cur, states)| {
                (
                    s.clone(),
                    *cur,
                    states
                        .iter()
                        .map(|&state| AnimCell::with_state(state))
                        .collect(),
                )
            })
            .collect();
        self.set_anim_cells(&mapped);
    }

    pub fn set_anim_cells(&mut self, entries: &[(String, bool, Vec<AnimCell>)]) {
        self.set_anim_cells_with_focus(entries, None);
    }

    pub fn set_anim_cells_with_focus(
        &mut self,
        entries: &[(String, bool, Vec<AnimCell>)],
        focus_offsets: Option<&[usize]>,
    ) {
        let mut text = Vec::new();
        let mut dim = Vec::new();
        let mut cells = Vec::new();
        let mut focus = 0;
        let mut found = false;
        let any_current = entries.iter().any(|(_, cur, _)| *cur);
        for (i, (s, cur, states)) in entries.iter().enumerate() {
            if i > 0 {
                text.push('\n');
                dim.push(false);
                cells.push(AnimCell::with_state(STATE_LIT));
            }
            let cur = *cur || !any_current;
            if cur && !found {
                let stored = s.chars().take(512).count();
                let off = focus_offsets
                    .and_then(|v| v.get(i).copied())
                    .unwrap_or(0)
                    .min(stored.saturating_sub(1));
                focus = text.len() + off;
                found = true;
            }
            for (ci, c) in s.chars().take(512).enumerate() {
                text.push(c);
                dim.push(!cur);
                let cell = if !cur {
                    AnimCell::with_state(STATE_UNLIT)
                } else {
                    states.get(ci).copied().unwrap_or_default()
                };
                cells.push(cell);
            }
        }
        let text_changed = self.text != text;
        if self.text != text
            || self.text_dim != dim
            || self.text_cells != cells
            || self.focus != focus
        {
            if text_changed
                && self.mode == RenderMode::Lyrics
                && self.lyric_seen
                && !self.text_small
                && !self.text_instant
                && scrollable_row(&self.text, self.focus)
                && scrollable_row(&text, focus)
            {
                self.transition = Some(LyricTransition {
                    started: Instant::now(),
                    text: std::mem::take(&mut self.text),
                    cells: std::mem::take(&mut self.text_cells),
                    focus: self.focus,
                });
            } else if text_changed {
                self.transition = None;
            }
            self.text = text;
            self.text_dim = dim;
            self.text_cells = cells;
            self.focus = focus;
        }
        self.lyric_seen = true;
    }

    pub fn lyrics_scrolling(&self) -> bool {
        !self.text_small && !self.text_instant && self.transition.is_some()
    }

    pub fn set_wave(&mut self, sample_rate: u32) {
        let rate = if sample_rate == 0 { 48000 } else { sample_rate };
        self.wave_rate = rate;
        let cap = if sample_rate > 0 {
            sample_rate as usize * 2 / 3
        } else {
            48000 * 2 / 3
        };
        let mut cap = cap;
        if cap < 4096 {
            cap = 4096;
        }
        let mut spc = sample_rate as usize / 2000;
        if spc < 1 {
            spc = 1;
        }
        let mut osc_spc = sample_rate as usize / 800;
        if osc_spc < 1 {
            osc_spc = 1;
        }
        let mut osc_win = sample_rate as usize / 20;
        if osc_win < 256 {
            osc_win = 256;
        }
        if self.wave_cap == cap {
            self.wave_spc = spc;
            self.osc_spc = osc_spc;
            self.osc_win = osc_win;
            return;
        }
        self.wave_buf = vec![0.0; cap];
        self.osc_l = vec![0.0; cap];
        self.osc_r = vec![0.0; cap];
        self.wave_cap = cap;
        self.wave_pos = 0;
        self.wave_filled = 0;
        self.wave_spc = spc;
        self.osc_cap = cap;
        self.osc_pos = 0;
        self.osc_filled = 0;
        self.osc_spc = osc_spc;
        self.osc_win = osc_win;
    }

    pub fn feed(&mut self, left: Option<&[f64]>, right: Option<&[f64]>, n: usize) {
        if self.mode != RenderMode::Wave && self.mode != RenderMode::Oscilloscope {
            return;
        }
        if self.wave_cap == 0 || n == 0 {
            return;
        }
        self.stereo_in = right.is_some();
        let left = left.unwrap_or(&[]);
        for i in 0..n.min(left.len()) {
            let mut v = left[i];
            if let Some(r) = right {
                v = (v + r[i]) * 0.5;
            }
            self.wave_buf[self.wave_pos] = v;
            self.osc_l[self.osc_pos] = left[i];
            self.osc_r[self.osc_pos] = match right {
                Some(r) => r[i],
                None => left[i],
            };
            self.wave_pos = (self.wave_pos + 1) % self.wave_cap;
            if self.wave_filled < self.wave_cap {
                self.wave_filled += 1;
            }
            self.osc_pos = (self.osc_pos + 1) % self.osc_cap;
            if self.osc_filled < self.osc_cap {
                self.osc_filled += 1;
            }
        }
    }

    pub fn clear(&mut self) {}

    fn block_glyph(c: char) -> [u8; 7] {
        match c.to_ascii_uppercase() {
            'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
            'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
            'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
            'D' => [0x1E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1E],
            'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
            'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
            'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
            'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
            'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
            'J' => [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
            'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
            'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
            'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
            'N' => [0x11, 0x11, 0x19, 0x15, 0x13, 0x11, 0x11],
            'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
            'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
            'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
            'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
            'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
            'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
            'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
            'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
            'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
            'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
            'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
            'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
            '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
            '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
            '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
            '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
            '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
            '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
            '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
            '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
            '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
            '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
            '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
            '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
            ',' => [0x00, 0x00, 0x00, 0x00, 0x0C, 0x04, 0x08],
            '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
            '?' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x00, 0x04],
            ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
            '/' => [0x01, 0x01, 0x02, 0x04, 0x08, 0x10, 0x10],
            '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
            ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
            '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
            '*' => [0x00, 0x04, 0x15, 0x0E, 0x15, 0x04, 0x00],
            '#' => [0x0A, 0x0A, 0x1F, 0x0A, 0x1F, 0x0A, 0x0A],
            '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
            '\'' => [0x04, 0x04, 0x08, 0x00, 0x00, 0x00, 0x00],
            '%' => [0x19, 0x1A, 0x02, 0x04, 0x08, 0x0B, 0x13],
            '=' => [0x00, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x00],
            '[' => [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E],
            ']' => [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E],
            '|' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
            '"' => [0x0A, 0x0A, 0x0A, 0x00, 0x00, 0x00, 0x00],
            '$' => [0x04, 0x0F, 0x14, 0x0E, 0x05, 0x1E, 0x04],
            '&' => [0x0C, 0x12, 0x14, 0x08, 0x15, 0x12, 0x0D],
            ';' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x08],
            '<' => [0x02, 0x04, 0x08, 0x10, 0x08, 0x04, 0x02],
            '>' => [0x08, 0x04, 0x02, 0x01, 0x02, 0x04, 0x08],
            '@' => [0x0E, 0x11, 0x1B, 0x15, 0x15, 0x10, 0x0E],
            '\\' => [0x10, 0x10, 0x08, 0x04, 0x02, 0x01, 0x01],
            '^' => [0x04, 0x0A, 0x11, 0x00, 0x00, 0x00, 0x00],
            '`' => [0x08, 0x04, 0x02, 0x00, 0x00, 0x00, 0x00],
            '{' => [0x02, 0x04, 0x04, 0x08, 0x04, 0x04, 0x02],
            '}' => [0x08, 0x04, 0x04, 0x02, 0x04, 0x04, 0x08],
            '~' => [0x00, 0x00, 0x0A, 0x15, 0x00, 0x00, 0x00],
            '•' => [0x00, 0x00, 0x0C, 0x0C, 0x0C, 0x00, 0x00],
            '°' => [0x0E, 0x0A, 0x0E, 0x00, 0x00, 0x00, 0x00],
            _ => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        }
    }

    fn base_latin(c: char) -> Option<char> {
        Some(match c {
            'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' | 'à' | 'á' | 'â' | 'ã' | 'ä' | 'å'
            | 'Ā' | 'ā' | 'Ă' | 'ă' | 'Ą' | 'ą' => 'A',
            'Ç' | 'ç' | 'Ć' | 'ć' | 'Ĉ' | 'ĉ' | 'Ċ' | 'ċ' | 'Č' | 'č' => 'C',
            'Ð' | 'ð' | 'Ď' | 'ď' | 'Đ' | 'đ' => 'D',
            'È' | 'É' | 'Ê' | 'Ë' | 'è' | 'é' | 'ê' | 'ë' | 'Ē' | 'ē' | 'Ĕ' | 'ĕ'
            | 'Ė' | 'ė' | 'Ę' | 'ę' | 'Ě' | 'ě' => 'E',
            'Ĝ' | 'ĝ' | 'Ğ' | 'ğ' | 'Ġ' | 'ġ' | 'Ģ' | 'ģ' => 'G',
            'Ĥ' | 'ĥ' | 'Ħ' | 'ħ' => 'H',
            'Ì' | 'Í' | 'Î' | 'Ï' | 'ì' | 'í' | 'î' | 'ï' | 'Ĩ' | 'ĩ' | 'Ī' | 'ī'
            | 'Ĭ' | 'ĭ' | 'Į' | 'į' | 'İ' => 'I',
            'Ĵ' | 'ĵ' => 'J',
            'Ķ' | 'ķ' | 'ĸ' => 'K',
            'Ĺ' | 'ĺ' | 'Ļ' | 'ļ' | 'Ľ' | 'ľ' | 'Ŀ' | 'ŀ' | 'Ł' | 'ł' => 'L',
            'Ñ' | 'ñ' | 'Ń' | 'ń' | 'Ņ' | 'ņ' | 'Ň' | 'ň' => 'N',
            'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' | 'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø'
            | 'Ō' | 'ō' | 'Ŏ' | 'ŏ' | 'Ő' | 'ő' => 'O',
            'Ŕ' | 'ŕ' | 'Ŗ' | 'ŗ' | 'Ř' | 'ř' => 'R',
            'Ś' | 'ś' | 'Ŝ' | 'ŝ' | 'Ş' | 'ş' | 'Š' | 'š' => 'S',
            'Ţ' | 'ţ' | 'Ť' | 'ť' | 'Ŧ' | 'ŧ' => 'T',
            'Ù' | 'Ú' | 'Û' | 'Ü' | 'ù' | 'ú' | 'û' | 'ü' | 'Ũ' | 'ũ' | 'Ū' | 'ū'
            | 'Ŭ' | 'ŭ' | 'Ů' | 'ů' | 'Ű' | 'ű' | 'Ų' | 'ų' => 'U',
            'Ŵ' | 'ŵ' => 'W',
            'Ý' | 'ý' | 'ÿ' | 'Ŷ' | 'ŷ' => 'Y',
            'Ź' | 'ź' | 'Ż' | 'ż' | 'Ž' | 'ž' => 'Z',
            'Þ' | 'þ' => 'P',
            'ß' | 'ẞ' => 'S',
            'æ' | 'Æ' => 'A',
            'œ' | 'Œ' => 'O',
            '¡' => '!',
            '¿' => '?',
            '“' | '”' | '„' | '«' | '»' | '‹' | '›' => '"',
            '‘' | '’' | '‚' => '\'',
            '–' | '—' | '‐' | '‑' => '-',
            '…' | '·' => '.',
            '\u{a0}' | '\t' | '\r' | '\u{2000}'..='\u{200b}' | '\u{202f}' | '\u{205f}'
            | '\u{3000}' => ' ',
            _ => return None,
        })
    }

    fn normalize_glyph(gl: &unifont::Glyph) -> Option<[u16; 16]> {
        let sw = gl.get_width();
        if sw == 0 || sw > 16 {
            return None;
        }
        let mut min_x = sw;
        let mut max_x = 0usize;
        let mut min_y = 16usize;
        let mut max_y = 0usize;
        let mut any = false;
        for y in 0..16 {
            for x in 0..sw {
                if gl.get_pixel(x, y) {
                    any = true;
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                }
            }
        }
        if !any {
            return None;
        }
        let iw = max_x - min_x + 1;
        let ih = max_y - min_y + 1;
        let max_w = sw.saturating_sub(2).max(1);
        let max_h = 14usize;
        let scale = (max_w as f32 / iw as f32).min(max_h as f32 / ih as f32);
        let tw = ((iw as f32 * scale).round() as usize).clamp(1, max_w);
        let th = ((ih as f32 * scale).round() as usize).clamp(1, max_h);
        let ox = (sw - tw) / 2;
        let oy = (16 - th) / 2;
        let mut rows = [0u16; 16];
        for ty in 0..th {
            let sy0 = min_y + ty * ih / th;
            let sy1 = (min_y + (ty + 1) * ih / th).max(sy0 + 1).min(max_y + 1);
            for tx in 0..tw {
                let sx0 = min_x + tx * iw / tw;
                let sx1 = (min_x + (tx + 1) * iw / tw).max(sx0 + 1).min(max_x + 1);
                let mut on = false;
                for yy in sy0..sy1 {
                    for xx in sx0..sx1 {
                        on |= gl.get_pixel(xx, yy);
                    }
                }
                if on {
                    rows[oy + ty] |= 0x8000u16 >> (ox + tx);
                }
            }
        }
        Some(rows)
    }

    fn resolve_glyph(c: char) -> (BigGlyph, usize, usize) {
        let g = Self::block_glyph(c);
        if c == ' ' || g.iter().any(|&r| r != 0) {
            return (BigGlyph::Block(g), 5, 7);
        }
        if let Some(b) = Self::base_latin(c) {
            return (BigGlyph::Block(Self::block_glyph(b)), 5, 7);
        }
        match unifont::get_glyph(c) {
            Some(gl) => {
                let w = (gl.get_width() / 2).max(1);
                if is_small_kana(c) {
                    if let Some(rows) = Self::normalize_glyph(gl) {
                        return (BigGlyph::Scaled(rows, gl.get_width()), w, 8);
                    }
                }
                (BigGlyph::Uni(gl), w, 8)
            }
            None => (BigGlyph::Blank, 5, 7),
        }
    }

    fn glyph_wh(c: char) -> (usize, usize) {
        let (_, w, h) = Self::resolve_glyph(c);
        (w, h)
    }

    fn glyph_on(g: &BigGlyph, x: usize, y: usize, h: usize) -> bool {
        match g {
            BigGlyph::Block(rows) => {
                let oy = h.saturating_sub(7) / 2;
                if y < oy || y >= oy + 7 || x >= 5 {
                    return false;
                }
                (rows[y - oy] >> (4 - x)) & 1 == 1
            }
            BigGlyph::Uni(gl) => gl.get_pixel(x, y),
            BigGlyph::Scaled(rows, sw) => {
                y < 16 && x < *sw && (rows[y] & (0x8000u16 >> x)) != 0
            }
            BigGlyph::Blank => false,
        }
    }

    fn glyph_draw_on(
        g: &BigGlyph,
        x: usize,
        y: usize,
        w: usize,
        lh: usize,
        s: usize,
        sy: usize,
    ) -> bool {
        match g {
            BigGlyph::Block(_) => Self::glyph_on(g, x / s, y / sy, lh),
            BigGlyph::Blank => false,
            BigGlyph::Uni(gl) => {
                let out_w = w * s;
                let out_h = lh * sy;
                if x >= out_w || y >= out_h {
                    return false;
                }
                let src_w = gl.get_width();
                let src_h = 16usize;
                let x0 = x * src_w / out_w;
                let x1 = ((x + 1) * src_w / out_w).max(x0 + 1).min(src_w);
                let y0 = y * src_h / out_h;
                let y1 = ((y + 1) * src_h / out_h).max(y0 + 1).min(src_h);
                let mut on = false;
                for yy in y0..y1 {
                    for xx in x0..x1 {
                        on |= gl.get_pixel(xx, yy);
                    }
                }
                on
            }
            BigGlyph::Scaled(rows, sw) => {
                let out_w = w * s;
                let out_h = lh * sy;
                if x >= out_w || y >= out_h {
                    return false;
                }
                let src_w = *sw;
                let src_h = 16usize;
                let x0 = x * src_w / out_w;
                let x1 = ((x + 1) * src_w / out_w).max(x0 + 1).min(src_w);
                let y0 = y * src_h / out_h;
                let y1 = ((y + 1) * src_h / out_h).max(y0 + 1).min(src_h);
                let mut on = false;
                for yy in y0..y1 {
                    for xx in x0..x1 {
                        on |= (rows[yy] & (0x8000u16 >> xx)) != 0;
                    }
                }
                on
            }
        }
    }

    fn cell_width(c: char) -> usize {
        if c.is_ascii() {
            return 1;
        }
        match c as u32 {
            0x1100..=0x115F
            | 0x2E80..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE30..=0xFE4F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x20000..=0x3FFFD => 2,
            _ => 1,
        }
    }

    fn wrap_chars(
        chars: &[char],
        widths: &[usize],
        base: usize,
        cap_px: usize,
    ) -> Vec<Vec<usize>> {
        let cap_px = cap_px.max(1);
        let mut lines: Vec<Vec<usize>> = Vec::new();
        let mut cur: Vec<usize> = Vec::new();
        let mut used = 0usize;
        let mut i = 0;
        while i < chars.len() {
            let mut sep = None;
            while i < chars.len() && chars[i] == ' ' {
                sep = Some(i);
                i += 1;
            }
            if i >= chars.len() {
                break;
            }
            let mut j = i;
            while j < chars.len() && chars[j] != ' ' {
                j += 1;
            }
            let mut ww = 0usize;
            for t in i..j {
                ww += widths[base + t] + 1;
            }
            ww = ww.saturating_sub(1);
            let sep_w = sep.map(|t| widths[base + t]).unwrap_or(0);
            let need = if cur.is_empty() { ww } else { 1 + sep_w + ww };
            if !cur.is_empty() && used + need > cap_px {
                lines.push(std::mem::take(&mut cur));
                used = 0;
            }
            if cur.is_empty() {
                if ww <= cap_px {
                    cur.extend(i..j);
                    used = ww;
                } else {
                    let mut k = i;
                    while k < j {
                        let mut cw = 0usize;
                        let mut e = k;
                        while e < j {
                            let add = widths[base + e] + if e > k { 1 } else { 0 };
                            if cw + add > cap_px {
                                break;
                            }
                            cw += add;
                            e += 1;
                        }
                        if e == k {
                            e = k + 1;
                            cw = widths[base + k];
                        }
                        cur.extend(k..e);
                        k = e;
                        if k < j {
                            lines.push(std::mem::take(&mut cur));
                            used = 0;
                        } else {
                            used = cw;
                        }
                    }
                }
            } else if let Some(s) = sep {
                cur.push(s);
                used += 1 + sep_w;
                cur.extend(i..j);
                used += 1 + ww;
            } else {
                cur.extend(i..j);
                used += 1 + ww;
            }
            i = j;
        }
        if !cur.is_empty() {
            lines.push(cur);
        }
        lines
    }

    fn line_height(line: &[usize], heights: &[usize]) -> usize {
        let mut h = 7;
        for &idx in line {
            h = h.max(heights[idx]);
        }
        h
    }

    fn layout_text(
        chars: &[char],
        region_w: usize,
        rows: usize,
        focus: usize,
        max_s: usize,
        yscale: usize,
    ) -> (usize, Vec<Vec<usize>>) {
        let ys = yscale.max(1);
        if chars.is_empty() || region_w == 0 || rows == 0 {
            return (1, Vec::new());
        }
        let auto_s = (rows / (7 * ys)).max(1);
        let mut paras: Vec<(usize, Vec<char>)> = Vec::new();
        let mut start = 0;
        for (i, c) in chars.iter().enumerate() {
            if *c == '\n' {
                paras.push((start, chars[start..i].to_vec()));
                start = i + 1;
            }
        }
        paras.push((start, chars[start..].to_vec()));
        let mut widths = vec![5usize; chars.len()];
        let mut heights = vec![7usize; chars.len()];
        for (i, c) in chars.iter().enumerate() {
            let (w, h) = Self::glyph_wh(*c);
            widths[i] = w;
            heights[i] = h;
        }
        let wrap_all = |cap_px: usize| -> Vec<Vec<usize>> {
            let mut lines = Vec::new();
            for (base, pc) in paras.iter() {
                for mut line in Self::wrap_chars(pc, &widths, *base, cap_px) {
                    for idx in line.iter_mut() {
                        *idx += *base;
                    }
                    lines.push(line);
                }
            }
            lines
        };
        let top_s = if max_s == 0 { auto_s } else { max_s.min(auto_s).max(1) };
        if max_s != 0 {
            let s = top_s;
            let sy = s * ys;
            let lines = wrap_all((region_w / s).max(1));
            if lines.is_empty() {
                return (s, lines);
            }
            let hs: Vec<usize> =
                lines.iter().map(|l| Self::line_height(l, &heights) * sy).collect();
            let mut total = lines.len().saturating_sub(1) * sy;
            for h in &hs {
                total += h;
            }
            if total <= rows {
                return (s, lines);
            }
            let mut fi = 0;
            for (i, line) in lines.iter().enumerate() {
                if line.contains(&focus) {
                    fi = i;
                }
            }
            let mut lo = fi;
            let mut hi = fi;
            let mut used = hs[fi];
            loop {
                let mut grew = false;
                if hi + 1 < lines.len() && used + sy + hs[hi + 1] <= rows {
                    hi += 1;
                    used += sy + hs[hi];
                    grew = true;
                }
                if lo > 0 && used + sy + hs[lo - 1] <= rows {
                    lo -= 1;
                    used += sy + hs[lo];
                    grew = true;
                }
                if !grew {
                    break;
                }
            }
            return (s, lines[lo..hi + 1].to_vec());
        }
        for s in (1..=top_s).rev() {
            let cap_px = (region_w / s).max(1);
            let lines = wrap_all(cap_px);
            if lines.is_empty() {
                continue;
            }
            let sy = s * ys;
            let mut need_h = lines.len().saturating_sub(1) * sy;
            for line in &lines {
                need_h += Self::line_height(line, &heights) * sy;
            }
            if need_h <= rows {
                return (s, lines);
            }
        }
        let lines = wrap_all(region_w.max(1));
        if lines.is_empty() {
            return (1, lines);
        }
        let hs: Vec<usize> = lines
            .iter()
            .map(|l| Self::line_height(l, &heights) * ys)
            .collect();
        let mut total = lines.len().saturating_sub(1) * ys;
        for h in &hs {
            total += h;
        }
        if total <= rows {
            return (1, lines);
        }
        let mut fi = 0;
        for (i, line) in lines.iter().enumerate() {
            if line.contains(&focus) {
                fi = i;
            }
        }
        let mut lo = fi;
        let mut hi = fi;
        let mut used = hs[fi];
        loop {
            let mut grew = false;
            if hi + 1 < lines.len() && used + ys + hs[hi + 1] <= rows {
                hi += 1;
                used += ys + hs[hi];
                grew = true;
            }
            if lo > 0 && used + ys + hs[lo - 1] <= rows {
                lo -= 1;
                used += ys + hs[lo];
                grew = true;
            }
            if !grew {
                break;
            }
        }
        (1, lines[lo..=hi].to_vec())
    }

    fn spin_frame(elapsed_ms: u128) -> usize {
        (elapsed_ms / 120 % 8) as usize
    }

    fn draw_plain_centered(
        &self,
        buf: &mut Buffer,
        x_start: usize,
        region_w: usize,
        y: usize,
        text: &str,
        modifier: Modifier,
    ) {
        if y >= self.rows || text.is_empty() {
            return;
        }
        let x_end = (x_start + region_w).min(self.cols);
        if x_start >= x_end {
            return;
        }
        let width: usize = text.chars().map(Self::cell_width).sum();
        let lead = region_w.min(self.cols.saturating_sub(x_start)).saturating_sub(width) / 2;
        let mut cx = x_start + lead;
        let mut enc = [0u8; 4];
        for c in text.chars() {
            let w = Self::cell_width(c);
            if cx + w > x_end {
                break;
            }
            let sym = c.encode_utf8(&mut enc);
            put_cell(buf, cx, y, sym, self.row_col[y], modifier);
            cx += w;
        }
    }

    fn draw_loading_bar(
        &self,
        buf: &mut Buffer,
        x_start: usize,
        region_w: usize,
        y: usize,
        step: usize,
        total: usize,
    ) {
        if y >= self.rows || total == 0 {
            return;
        }
        let x_end = (x_start + region_w).min(self.cols);
        let avail = x_end.saturating_sub(x_start);
        let count = format!(" {}/{}", step.min(total), total);
        let count_w: usize = count.chars().map(Self::cell_width).sum();
        if avail <= count_w + 1 {
            return;
        }
        let bar_w = (avail - count_w).min(32).max(1);
        let filled = (bar_w * step.min(total) + total - 1) / total;
        let full = self.render_glyph(8).to_string();
        let lead = avail.saturating_sub(bar_w + count_w) / 2;
        let x0 = x_start + lead;
        for i in 0..bar_w {
            let modifier = if i < filled { Modifier::empty() } else { Modifier::DIM };
            put_cell(buf, x0 + i, y, &full, self.row_col[y], modifier);
        }
        let mut cx = x0 + bar_w;
        let mut enc = [0u8; 4];
        for c in count.chars() {
            let w = Self::cell_width(c);
            if cx + w > x_end {
                break;
            }
            let sym = c.encode_utf8(&mut enc);
            put_cell(buf, cx, y, sym, self.row_col[y], Modifier::empty());
            cx += w;
        }
    }

    fn draw_spinner(&mut self, x_start: usize, region_w: usize, buf: &mut Buffer) {
        let rows = self.rows;
        let cols = self.cols;
        if rows == 0 || region_w == 0 {
            return;
        }
        self.clear_region(buf, x_start, region_w);
        self.row_colors();
        const POS: [(usize, usize); 8] =
            [(0, 0), (1, 0), (2, 0), (2, 1), (2, 2), (1, 2), (0, 2), (0, 1)];
        let now = std::time::Instant::now();
        let t0 = *self.spin_t0.get_or_insert(now);
        let active = Self::spin_frame(now.saturating_duration_since(t0).as_millis());
        let ys = self.yscale.max(1);
        let bw = 4usize;
        let bh = 2 * ys;
        let px = bw + 2;
        let py = bh + ys;
        let ox = x_start + region_w.saturating_sub(2 * px + bw) / 2;
        let oy = rows.saturating_sub(2 * py + bh) / 2;
        let x_end = (x_start + region_w).min(cols);
        let full = self.render_glyph(8).to_string();
        for (i, &(gc, gr)) in POS.iter().enumerate() {
            let on = i == active;
            let modifier = if on { Modifier::empty() } else { Modifier::DIM };
            let bx = ox + gc * px;
            let by = oy + gr * py;
            for dy in 0..bh {
                let y = by + dy;
                if y >= rows {
                    break;
                }
                for dx in 0..bw {
                    let x = bx + dx;
                    if x >= x_end {
                        break;
                    }
                    put_cell(buf, x, y, &full, self.row_col[y], modifier);
                }
            }
        }
        if !self.loading_status.is_empty() || self.loading_total > 0 {
            let bottom = oy + 2 * py + bh;
            let y_status = bottom + 1;
            if y_status < rows {
                let label = if self.loading_status.is_empty() {
                    "Loading lyrics...".to_string()
                } else {
                    format!("Loading lyrics: {}", self.loading_status)
                };
                self.draw_plain_centered(buf, x_start, region_w, y_status, &label, Modifier::empty());
                if self.loading_total > 0 {
                    let y_bar = y_status + 1;
                    if y_bar < rows {
                        self.draw_loading_bar(
                            buf,
                            x_start,
                            region_w,
                            y_bar,
                            self.loading_step,
                            self.loading_total,
                        );
                    }
                }
            }
        }
    }

    fn draw_lyrics_mode(&mut self, x_start: usize, region_w: usize, buf: &mut Buffer) {
        if self.loading {
            self.draw_spinner(x_start, region_w, buf);
        } else {
            self.spin_t0 = None;
            if self.text_small {
                self.draw_small_text(x_start, region_w, buf);
            } else {
                self.draw_text(x_start, region_w, buf);
            }
            self.draw_provider_label(x_start, region_w, buf);
        }
    }

    fn draw_provider_label(&self, x_start: usize, region_w: usize, buf: &mut Buffer) {
        let provider = self.lyric_provider.trim();
        if provider.is_empty() || self.rows == 0 || region_w == 0 {
            return;
        }
        let label = provider_label(provider);
        if label.is_empty() {
            return;
        }
        let x_end = (x_start + region_w).min(self.cols);
        if x_start >= x_end {
            return;
        }
        let width: usize = label.chars().map(Self::cell_width).sum();
        let mut cx = x_end.saturating_sub(width).max(x_start);
        let y = self.rows - 1;
        let color = provider_color(provider, self.color_256);
        let mut enc = [0u8; 4];
        for c in label.chars() {
            let w = Self::cell_width(c);
            if cx >= x_end {
                break;
            }
            if cx + w <= x_end {
                let sym = c.encode_utf8(&mut enc);
                put_cell(buf, cx, y, sym, color, Modifier::empty());
            }
            cx += w;
        }
    }

    fn draw_small_text(&mut self, x_start: usize, region_w: usize, buf: &mut Buffer) {
        let rows = self.rows;
        if rows == 0 || region_w == 0 {
            return;
        }
        self.clear_region(buf, x_start, region_w);
        self.row_colors();
        self.transition = None;
        let text = std::mem::take(&mut self.text);
        let cells = std::mem::take(&mut self.text_cells);
        let focus = self.focus;
        self.draw_small_text_content(x_start, region_w, buf, &text, &cells, focus);
        self.text = text;
        self.text_cells = cells;
    }

    fn draw_small_text_content(
        &mut self,
        x_start: usize,
        region_w: usize,
        buf: &mut Buffer,
        text: &[char],
        anim_cells: &[AnimCell],
        focus: usize,
    ) {
        let rows = self.rows;
        let cols = self.cols;
        if text.is_empty() {
            return;
        }
        let mut paras: Vec<(usize, usize)> = Vec::new();
        let mut start = 0;
        for (i, c) in text.iter().enumerate() {
            if *c == '\n' {
                paras.push((start, i));
                start = i + 1;
            }
        }
        paras.push((start, text.len()));
        let mut spans: Vec<(usize, usize)> = Vec::new();
        for (ps, pe) in paras {
            if ps >= pe {
                spans.push((ps, ps));
                continue;
            }
            let mut k = ps;
            while k < pe {
                let mut cells = 0usize;
                let mut end = k;
                while end < pe {
                    let cw = Self::cell_width(text[end]);
                    if end > k && cells + cw > region_w {
                        break;
                    }
                    cells += cw;
                    end += 1;
                }
                if end == k {
                    end = k + 1;
                }
                spans.push((k, end));
                k = end;
            }
        }
        let x_end = (x_start + region_w).min(cols);
        let cur_span = spans
            .iter()
            .position(|&(s, e)| focus >= s && (focus < e || (s == e && focus == s)))
            .unwrap_or(0);
        let center = rows.saturating_sub(1) / 2;
        let first_idx = cur_span as isize - center as isize;
        let mut enc = [0u8; 4];
        for slot in 0..rows {
            let idx = first_idx + slot as isize;
            if idx < 0 || idx >= spans.len() as isize {
                continue;
            }
            let y = slot;
            let (s, e) = spans[idx as usize];
            let line = &text[s..e];
            let cells: usize = line.iter().map(|&c| Self::cell_width(c)).sum();
            let x0 = if self.text_left {
                x_start
            } else {
                x_start + region_w.saturating_sub(cells) / 2
            };
            let mut cx = x0;
            for (off, c) in line.iter().enumerate() {
                let w = Self::cell_width(*c);
                if cx >= x_end {
                    break;
                }
                if cx + w <= x_end {
                    let cell = anim_cells.get(s + off).copied().unwrap_or_default();
                    let modifier = cell_modifier(cell);
                    let fg = self.row_col[y];
                    let sym = c.encode_utf8(&mut enc);
                    put_cell(buf, cx, y, sym, fg, modifier);
                }
                cx += w;
            }
        }
    }

    fn draw_text(&mut self, x_start: usize, region_w: usize, buf: &mut Buffer) {
        let rows = self.rows;
        if rows == 0 || region_w == 0 {
            return;
        }
        self.clear_region(buf, x_start, region_w);
        self.row_colors();
        if let Some(tr) = self.transition.take() {
            let elapsed = tr.started.elapsed().as_millis();
            let horizontal = self.text_slide_left;
            let (p, old_shift, new_shift) =
                lyric_scroll_shifts(if horizontal { region_w } else { rows }, elapsed);
            if p < 1.0 {
                self.draw_text_content(
                    x_start,
                    region_w,
                    buf,
                    &tr.text,
                    &tr.cells,
                    tr.focus,
                    if horizontal { old_shift } else { 0 },
                    if horizontal { 0 } else { old_shift },
                );
            }
            let text = std::mem::take(&mut self.text);
            let cells = std::mem::take(&mut self.text_cells);
            let focus = self.focus;
            let shift = if p < 1.0 { new_shift } else { 0 };
            self.draw_text_content(
                x_start,
                region_w,
                buf,
                &text,
                &cells,
                focus,
                if horizontal { shift } else { 0 },
                if horizontal { 0 } else { shift },
            );
            self.text = text;
            self.text_cells = cells;
            if p < 1.0 {
                self.transition = Some(tr);
            }
        } else {
            let text = std::mem::take(&mut self.text);
            let cells = std::mem::take(&mut self.text_cells);
            let focus = self.focus;
            self.draw_text_content(x_start, region_w, buf, &text, &cells, focus, 0, 0);
            self.text = text;
            self.text_cells = cells;
        }
    }

    fn draw_text_content(
        &mut self,
        x_start: usize,
        region_w: usize,
        buf: &mut Buffer,
        text: &[char],
        cells: &[AnimCell],
        focus: usize,
        x_shift: i32,
        y_shift: i32,
    ) {
        let rows = self.rows;
        let cols = self.cols;
        let m = text.len();
        if m == 0 {
            return;
        }
        let ys = self.yscale.max(1);
        let (s, lines) = Self::layout_text(text, region_w, rows, focus, self.text_size, ys);
        if lines.is_empty() {
            return;
        }
        let sy = s * ys;
        let mut heights = vec![7usize; m];
        for (i, c) in text.iter().enumerate() {
            heights[i] = Self::glyph_wh(*c).1;
        }
        let mut total_h = lines.len().saturating_sub(1) * sy;
        for line in &lines {
            total_h += Self::line_height(line, &heights) * sy;
        }
        let x_end = (x_start + region_w).min(cols);
        let full = self.render_glyph(8).to_string();
        let boosts = anim_boosts(cells, text);
        let any_motion = cells.iter().any(|c| {
            c.lift > 0.02
                || c.pulse > 0.02
                || c.active > 0.02
                || c.shift.abs() > 0.02
                || c.wobble > 0.01
                || c.nudge > 0.001
        });
        let max_cell = cells
            .iter()
            .map(|c| {
                0.05 * c.lift.max(0.0)
                    + 0.035 * c.pulse.max(0.0)
                    + 0.05 * c.active.max(0.0)
                    + 0.02 * c.wobble.max(0.0)
                    + c.nudge.max(0.0)
            })
            .fold(0.0f32, f32::max);
        let mut max_h = 7usize;
        for line in &lines {
            for &ci in line {
                max_h = max_h.max(heights[ci]);
            }
        }
        let max_dy = if any_motion && max_cell > 0.0 {
            ((max_h * sy) as f32 * max_cell).round() as usize
        } else {
            0
        };
        let headroom = max_dy.min(rows.saturating_sub(total_h));
        let top = if max_dy > 0 {
            rows.saturating_sub(total_h + headroom) / 2 + headroom
        } else {
            rows.saturating_sub(total_h) / 2
        };
        let mut y0 = top;
        for line in lines.iter() {
            if line.is_empty() {
                continue;
            }
            let mut gs: Vec<(BigGlyph, usize, usize)> = Vec::with_capacity(line.len());
            let mut lw = 0usize;
            let mut lh = 7usize;
            for &ci in line {
                let (g, w, h) = Self::resolve_glyph(text[ci]);
                lw += w + 1;
                lh = lh.max(h);
                gs.push((g, w, h));
            }
            lw = lw.saturating_sub(1);
            let wline = lw * s;
            let lead = if self.text_left {
                0
            } else {
                region_w.saturating_sub(wline) / 2
            };
            let mut x0 = x_start as i32 + lead as i32 + x_shift;
            for (k, &ci) in line.iter().enumerate() {
                let (g, w, h) = &gs[k];
                let box_w = if k + 1 < line.len() { (w + 1) * s } else { w * s };
                let cell = cells.get(ci).copied().unwrap_or_default();
                let modifier = cell_modifier(cell);
                let boost = if cell.state == STATE_UNLIT
                    && cell.word_glow <= 0.0
                    && cell.wobble <= 0.0
                    && cell.nudge <= 0.0
                {
                    0.0
                } else {
                    boosts.get(ci).copied().unwrap_or(0.0)
                };
                let em_h = (*h as f32) * sy as f32;
                let (mut dx, mut dy) = cell_motion(cell, em_h, box_w as f32);
                if x_shift == 0 && y_shift == 0 {
                    let gw = (*w * s) as i32;
                    let left = x_start as i32 - x0;
                    let right = x_end as i32 - x0 - gw;
                    if left <= right {
                        dx = dx.clamp(left, right);
                    }
                    let top_room = -(y0 as i32);
                    let bottom_room = rows as i32 - y0 as i32 - (lh * sy) as i32;
                    if top_room <= bottom_room {
                        dy = dy.clamp(top_room, bottom_room);
                    }
                }
                for gr in 0..lh {
                    for pr in 0..sy {
                        let base_y = y0 as i32 + (gr * sy + pr) as i32 + y_shift;
                        if base_y < 0 || base_y >= rows as i32 {
                            continue;
                        }
                        let yd = base_y + dy;
                        if yd < 0 || yd >= rows as i32 {
                            continue;
                        }
                        let y = yd as usize;
                        let fg = highlight_color(self.row_col[base_y as usize], boost);
                        for px in 0..box_w {
                            let xd = x0 + px as i32 + dx;
                            if xd < x_start as i32 || xd >= x_end as i32 {
                                continue;
                            }
                            let py = gr * sy + pr;
                            let on = Self::glyph_draw_on(g, px, py, *w, lh, s, sy);
                            if on {
                                put_cell(buf, xd as usize, y, &full, fg, modifier);
                            }
                        }
                    }
                }
                x0 += box_w as i32;
            }
            y0 += (lh + 1) * sy;
        }
    }

    fn draw_bars(
        &mut self,
        left: &[f64],
        right: Option<&[f64]>,
        nbars: usize,
        per_ch_l: usize,
        x_start: usize,
        region_w: usize,
        buf: &mut Buffer,
    ) {
        let rows = self.rows;
        let cols = self.cols;
        if rows == 0 || region_w == 0 {
            return;
        }
        self.clear_region(buf, x_start, region_w);
        self.row_colors();

        let bw = if self.bar_width == 0 { 1 } else { self.bar_width };
        let mut step = bw + self.bar_spacing;
        if step == 0 {
            step = 1;
        }

        let used = nbars * step;
        let lead = if used < region_w { (region_w - used) / 2 } else { 0 };
        let mut region_end = x_start + region_w;
        if region_end > cols {
            region_end = cols;
        }

        for y in 0..rows {
            let fb = rows - 1 - y;
            let colr = self.row_col[y];
            for b in 0..nbars {
                let col = x_start + lead + b * step;
                if col >= region_end {
                    break;
                }
                let (src, vi) = if b < per_ch_l {
                    (left, per_ch_l - 1 - b)
                } else {
                    match right {
                        Some(r) => (r, b - per_ch_l),
                        None => continue,
                    }
                };
                let mut v = src[vi];
                if !(v > 0.0) {
                    v = 0.0;
                } else if v > 1.0 {
                    v = 1.0;
                }
                let h = v * rows as f64;

                let mut frac = h - fb as f64;
                if !(frac > 0.0) {
                    frac = 0.0;
                } else if frac > 1.0 {
                    frac = 1.0;
                }
                let mut gi = (frac * 8.0 + 0.9999) as i32;
                if gi < 0 {
                    gi = 0;
                }
                if gi > 8 {
                    gi = 8;
                }
                if gi > 0 {
                    let glyph = self.render_glyph(gi);
                    let mut wvis = region_end - col;
                    if wvis > bw {
                        wvis = bw;
                    }
                    for w in 0..wvis {
                        put_cell(buf, col + w, y, glyph, colr, Modifier::empty());
                    }
                }
            }
        }
    }

    fn draw_wave(&mut self, x_start: usize, region_w: usize, buf: &mut Buffer) {
        if self.rows < 3 || region_w == 0 {
            return;
        }
        self.clear_region(buf, x_start, region_w);
        self.row_colors();
        if self.wave_cap == 0 {
            return;
        }
        let ncol = region_w.min(4096);
        if ncol == 0 {
            return;
        }
        if self.sc_yrow.len() < ncol {
            self.sc_yrow.resize(ncol, 0);
            self.sc_lo.resize(ncol, 0);
            self.sc_hi.resize(ncol, 0);
            self.sc_lo2.resize(ncol, 0);
            self.sc_hi2.resize(ncol, 0);
            self.sm_l.resize(ncol, 0.0);
            self.sm_r.resize(ncol, 0.0);
        }

        let rate = if self.wave_rate == 0 {
            48000
        } else {
            self.wave_rate as usize
        };
        let mut snap = rate * 5 / 1000;
        if snap < 64 {
            snap = 64;
        }
        if snap > 4096 {
            snap = 4096;
        }
        let avail = self.wave_filled.min(self.wave_cap);
        if avail < 16 {
            return;
        }
        let look = snap.min(avail);
        let base = (self.wave_pos + self.wave_cap - look) % self.wave_cap;
        let cap = self.wave_cap;
        let stereo = self.stereo_in;
        let (lring, rring) = (&self.osc_l, &self.osc_r);
        let center = (self.rows - 1) as f64 * 0.5;
        let height = ((self.rows as f64) - 6.0).max(4.0) / 3.0;
        let denom = (ncol - 1).max(1) as f64;
        let span = (look - 1) as f64;
        let mut pl: Option<i64> = None;
        let mut pr: Option<i64> = None;
        for c in 0..ncol {
            let p = c as f64 * span / denom;
            let i0 = (p.floor() as usize).min(look - 1);
            let i1 = (i0 + 1).min(look - 1);
            let f = (p - i0 as f64).clamp(0.0, 1.0);
            let a0 = lring[(base + i0) % cap];
            let a1 = lring[(base + i1) % cap];
            let vl = (a0 + (a1 - a0) * f).clamp(-1.0, 1.0);
            let vr = if stereo {
                let b0 = rring[(base + i0) % cap];
                let b1 = rring[(base + i1) % cap];
                (b0 + (b1 - b0) * f).clamp(-1.0, 1.0)
            } else {
                vl
            };
            let k = self.wave_sm.clamp(0.0, 0.95).powf(60.0 / self.wave_fps.max(1) as f64);
            let (vl, vr) = if vl.abs() < 0.01 && (!stereo || vr.abs() < 0.01) {
                (0.0, 0.0)
            } else {
                (vl, vr)
            };
            let svl = (1.0 - k) * vl + k * self.sm_l[c];
            self.sm_l[c] = svl;
            let svr = if stereo {
                let v = (1.0 - k) * vr + k * self.sm_r[c];
                self.sm_r[c] = v;
                v
            } else {
                svl
            };
            let yl = (center - svl * height + 0.5) as i64;
            let yr = (center - svr * height + 0.5) as i64;

            let (mut llo, mut lhi) = (yl, yl);
            if let Some(q) = pl {
                llo = llo.min(q);
                lhi = lhi.max(q);
            }
            let (mut rlo, mut rhi) = (yr, yr);
            if let Some(q) = pr {
                rlo = rlo.min(q);
                rhi = rhi.max(q);
            }
            self.sc_yrow[c] = yl;
            self.sc_lo[c] = llo;
            self.sc_hi[c] = lhi;
            self.sc_lo2[c] = rlo;
            self.sc_hi2[c] = rhi;
            pl = Some(yl);
            pr = Some(yr);
        }

        let glyph = self.render_glyph(8).to_string();
        for y in 0..self.rows {
            let yy = y as i64;
            let colr = self.row_col[y];
            for c in 0..ncol {
                if (yy >= self.sc_lo[c] && yy <= self.sc_hi[c])
                    || (yy >= self.sc_lo2[c] && yy <= self.sc_hi2[c])
                {
                    put_cell(buf, x_start + c, y, &glyph, colr, Modifier::empty());
                }
            }
        }
    }

    fn set_beam(&mut self, x: i64, y: i64) {
        if x >= 0 && y >= 0 && (x as usize) < self.cols && (y as usize) < self.rows {
            let idx = y as usize * self.cols + x as usize;
            if idx < self.osc_glow.len() {
                self.osc_glow[idx] = 255;
            }
        }
    }

    fn beam_line(&mut self, mut x0: i64, mut y0: i64, x1: i64, y1: i64) {
        let dx = if x1 > x0 { x1 - x0 } else { x0 - x1 };
        let dy = if y1 > y0 { y1 - y0 } else { y0 - y1 };
        let sx = if x0 < x1 { 1 } else { -1 };
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx - dy;
        loop {
            self.set_beam(x0, y0);
            if x0 == x1 && y0 == y1 {
                break;
            }
            let e2 = 2 * err;
            if e2 > -dy {
                err -= dy;
                x0 += sx;
            }
            if e2 < dx {
                err += dx;
                y0 += sy;
            }
        }
    }

    fn draw_oscilloscope(&mut self, x_start: usize, region_w: usize, buf: &mut Buffer) {
        if self.rows < 3 || region_w < 4 {
            return;
        }
        self.clear_region(buf, x_start, region_w);
        self.row_colors();
        if self.osc_cap == 0 {
            return;
        }
        let rows = self.rows;
        let cols = self.cols;

        self.osc_glow.fill(0);

        let mut n = self.osc_filled;
        if n > self.osc_win {
            n = self.osc_win;
        }
        if n > 1 {
            let delay = if self.osc_spc == 0 { 1 } else { self.osc_spc };
            let cx = x_start as f64 + (region_w - 1) as f64 * 0.5;
            let cy = (rows - 1) as f64 * 0.5;
            let sxc = (region_w - 1) as f64 * 0.5;
            let syc = (rows - 1) as f64 * 0.5;
            let mut px = -1i64;
            let mut py = -1i64;
            for i in 0..n {
                let idx = (self.osc_pos + self.osc_cap - n + i) % self.osc_cap;
                let mut l = self.osc_l[idx];
                let mut r = self.osc_r[idx];
                if !self.stereo_in {
                    let idx2 = (idx + self.osc_cap - delay) % self.osc_cap;
                    r = self.osc_l[idx2];
                }
                if l < -1.0 {
                    l = -1.0;
                } else if l > 1.0 {
                    l = 1.0;
                }
                if r < -1.0 {
                    r = -1.0;
                } else if r > 1.0 {
                    r = 1.0;
                }
                let xx = (cx + l * sxc + 0.5) as i64;
                let yy = (cy - r * syc + 0.5) as i64;
                if xx < x_start as i64
                    || xx >= (x_start + region_w) as i64
                    || yy < 0
                    || yy >= rows as i64
                {
                    px = -1;
                    py = -1;
                    continue;
                }
                if px >= 0 && py >= 0 {
                    self.beam_line(px, py, xx, yy);
                } else {
                    self.set_beam(xx, yy);
                }
                px = xx;
                py = yy;
            }
        }

        let x_end = (x_start + region_w).min(cols);
        let glyph = self.render_glyph(8).to_string();
        for y in 0..rows {
            let colr = self.row_col[y];
            for x in x_start..x_end {
                let idx = y * cols + x;
                if idx < self.osc_glow.len() && self.osc_glow[idx] != 0 {
                    put_cell(buf, x, y, &glyph, colr, Modifier::empty());
                }
            }
        }
    }

    pub fn draw(&mut self, values: &[f64], buf: &mut Buffer) {
        let region = self.cols.saturating_sub(self.x_off);
        if region == 0 {
            return;
        }
        self.row_colors();
        match self.mode {
            RenderMode::Wave => self.draw_wave(self.x_off, region, buf),
            RenderMode::Oscilloscope => self.draw_oscilloscope(self.x_off, region, buf),
            RenderMode::Lyrics => self.draw_lyrics_mode(self.x_off, region, buf),
            RenderMode::Bars => {
                self.draw_bars(values, None, self.num_bars, self.num_bars, self.x_off, region, buf)
            }
        }
    }

    pub fn draw_stereo(
        &mut self,
        left: &[f64],
        right: &[f64],
        per_ch_l: usize,
        _per_ch_r: usize,
        buf: &mut Buffer,
    ) {
        let region = self.cols.saturating_sub(self.x_off);
        if region == 0 {
            return;
        }
        self.row_colors();
        match self.mode {
            RenderMode::Wave => self.draw_wave(self.x_off, region, buf),
            RenderMode::Oscilloscope => self.draw_oscilloscope(self.x_off, region, buf),
            RenderMode::Lyrics => self.draw_lyrics_mode(self.x_off, region, buf),
            RenderMode::Bars => self.draw_bars(
                left,
                Some(right),
                self.num_bars,
                per_ch_l,
                self.x_off,
                region,
                buf,
            ),
        }
    }
}

pub struct RendererWidget<'a> {
    rnd: &'a mut Renderer,
    left: &'a [f64],
    right: Option<&'a [f64]>,
    pcl: usize,
    pcr: usize,
}

impl<'a> RendererWidget<'a> {
    pub fn new(rnd: &'a mut Renderer, left: &'a [f64]) -> Self {
        Self {
            rnd,
            left,
            right: None,
            pcl: 0,
            pcr: 0,
        }
    }

    pub fn stereo(
        rnd: &'a mut Renderer,
        left: &'a [f64],
        right: &'a [f64],
        pcl: usize,
        pcr: usize,
    ) -> Self {
        Self {
            rnd,
            left,
            right: Some(right),
            pcl,
            pcr,
        }
    }
}

impl Widget for RendererWidget<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        match self.right {
            Some(right) => self.rnd.draw_stereo(self.left, right, self.pcl, self.pcr, buf),
            None => self.rnd.draw(self.left, buf),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;
    use ratatui::style::{Color, Modifier};

    use crate::lyric_anim::STATE_TRANSITION;

    fn blank(r: &Renderer) -> Buffer {
        Buffer::empty(Rect::new(0, 0, r.cols as u16, r.rows as u16))
    }

    fn row_text(buf: &Buffer, y: usize) -> String {
        (0..buf.area.width)
            .map(|x| buf[(x, y as u16)].symbol())
            .collect()
    }

    fn lit_colors(buf: &Buffer) -> Vec<Color> {
        let mut out = Vec::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                let c = &buf[(x, y)];
                if c.symbol() != " " {
                    out.push(c.fg);
                }
            }
        }
        out
    }

    #[test]
    fn block_font_shapes() {
        assert_eq!(Renderer::block_glyph('A'), [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11]);
        assert_eq!(Renderer::block_glyph('a'), Renderer::block_glyph('A'));
        assert_eq!(Renderer::block_glyph(' '), [0; 7]);
        assert_eq!(
            Renderer::block_glyph('~'),
            [0x00, 0x00, 0x0A, 0x15, 0x00, 0x00, 0x00]
        );
        let e = Renderer::block_glyph('E');
        assert_eq!(e[0], 0x1F);
        assert_eq!(e[3], 0x1E);
    }

    #[test]
    fn printable_ascii_never_falls_back_to_tall() {
        for b in 0x20u8..0x7Fu8 {
            let c = b as char;
            let (_, w, h) = Renderer::resolve_glyph(c);
            assert_eq!((w, h), (5, 7), "ASCII {:?} must stay chunky", c);
        }
    }

    #[test]
    fn lyric_punctuation_folds_to_chunky() {
        for c in [
            '\u{2019}', '\u{2018}', '\u{201c}', '\u{201d}', '\u{2013}', '\u{2014}',
            '\u{2026}', 'ß', ' ', '¡', '¿', '&', '"', '@',
        ] {
            let (_, w, h) = Renderer::resolve_glyph(c);
            assert_eq!((w, h), (5, 7), "{:?} must stay chunky", c);
        }
        let (g1, _, _) = Renderer::resolve_glyph('’');
        let (g2, _, _) = Renderer::resolve_glyph('\'');
        match (g1, g2) {
            (BigGlyph::Block(a), BigGlyph::Block(b)) => assert_eq!(a, b),
            _ => panic!("smart quote must fold to apostrophe"),
        }
    }

    #[test]
    fn truly_unknown_stays_blank_narrow() {
        assert_eq!(Renderer::glyph_wh(' '), (5, 7));
        match Renderer::resolve_glyph('􏿿') {
            (BigGlyph::Blank, _, _) => {}
            _ => panic!("unassigned codepoints must stay blank"),
        }
    }

    #[test]
    fn mode_parses_lyrics() {
        assert!(Renderer::mode_parse("lyrics") == RenderMode::Lyrics);
        assert!(Renderer::mode_parse("text") == RenderMode::Lyrics);
        assert!(Renderer::mode_parse("wave") == RenderMode::Wave);
        assert!(Renderer::mode_parse("nope") == RenderMode::Bars);
    }

    #[test]
    fn wave_draws_thin_stereo_snapshot() {
        use std::f64::consts::PI;
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.mode = RenderMode::Wave;
        r.set_wave(48000);

        let n = 2048;
        let mut l = vec![0.0; n];
        let rr = vec![0.0; n];
        for i in 0..n {
            l[i] = (2.0 * PI * 440.0 * i as f64 / 48000.0).sin() * 0.8;
        }
        r.feed(Some(&l), Some(&rr), n);
        let mut buf = blank(&r);
        r.draw_wave(0, 80, &mut buf);
        let glyph = r.render_glyph(8).to_string();
        assert!(
            buf.content.iter().any(|c| c.symbol() == glyph),
            "snapshot must paint cells"
        );
        let mut buf2 = blank(&r);
        r.draw_wave(0, 80, &mut buf2);

        let lo = *r.sc_lo.iter().min().unwrap();
        let hi = *r.sc_hi.iter().max().unwrap();
        assert!(hi - lo >= 6, "L sine must swing, got {}..{}", lo, hi);

        for c in 0..80 {
            assert!(
                r.sc_hi[c] - r.sc_lo[c] <= 4,
                "L trace must stay thin, col {} span {}",
                c,
                r.sc_hi[c] - r.sc_lo[c]
            );
        }

        assert!(
            r.sc_lo2.iter().all(|&v| (v - 12).abs() <= 1),
            "silent R must sit at center, got {:?}",
            &r.sc_lo2[..8]
        );
    }

    #[test]
    fn wave_relaxes_to_flat_on_silence() {
        use std::f64::consts::PI;
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.mode = RenderMode::Wave;
        r.set_wave(48000);
        let n = 2048;
        let mut l = vec![0.0; n];
        let rr = vec![0.0; n];
        for i in 0..n {
            l[i] = (2.0 * PI * 440.0 * i as f64 / 48000.0).sin() * 0.8;
        }
        r.feed(Some(&l), Some(&rr), n);
        let mut buf = blank(&r);
        r.draw_wave(0, 80, &mut buf);
        let glyph = r.render_glyph(8).to_string();
        assert!(buf.content.iter().any(|c| c.symbol() == glyph));
        let loud: Vec<f64> = r.sm_l.clone();
        assert!(loud.iter().any(|&v| v.abs() > 0.01));
        let zeros = vec![0.0; n];
        r.feed(Some(&zeros), Some(&zeros), n);
        for _ in 0..12 {
            let mut out = blank(&r);
            r.draw_wave(0, 80, &mut out);
        }
        assert!(r.sm_l.iter().all(|&v| v.abs() < 0.01));
        assert!(r.sm_r.iter().all(|&v| v.abs() < 0.01));
        let mut out1 = blank(&r);
        r.draw_wave(0, 80, &mut out1);
        let mut out2 = blank(&r);
        r.draw_wave(0, 80, &mut out2);
        assert_eq!(out1, out2, "settled flat line must produce unchanged frames");
    }

    #[test]
    fn text_draws_letters() {
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.set_text("AB");
        r.grad_lo = 0x000000;
        r.grad_hi = 0xffffff;
        let mut buf = blank(&r);
        r.draw_text(0, 80, &mut buf);
        let full = r.render_glyph(8).to_string();
        let mut seen = false;
        for y in 0..r.rows {
            for x in 0..r.cols {
                let c = &buf[(x as u16, y as u16)];
                if c.symbol() == full {
                    assert_eq!(c.fg, r.row_col[y]);
                    seen = true;
                }
            }
        }
        assert!(seen, "lit letters must draw full blocks with row colors");
    }

    #[test]
    fn lyrics_ignore_audio_levels() {
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.set_text("AB");
        r.grad_lo = 0x000000;
        r.grad_hi = 0xffffff;
        let mut buf = blank(&r);
        r.draw_text(0, 80, &mut buf);
        let lit = lit_colors(&buf);
        assert!(
            lit.contains(&r.row_col[8]),
            "top row color, got {:?}",
            &lit[..lit.len().min(20)]
        );
        assert!(
            lit.contains(&r.row_col[14]),
            "bottom row color, got {:?}",
            &lit[..lit.len().min(20)]
        );
        assert!(
            buf.content.iter().all(|c| !c.modifier.contains(Modifier::DIM)),
            "normal lyrics are not faint"
        );
    }

    #[test]
    fn wrapped_lines_follow_the_row_gradient() {
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.set_text("A\nZY");
        r.grad_lo = 0x000000;
        r.grad_hi = 0xffffff;
        let mut buf = blank(&r);
        r.draw_text(0, 80, &mut buf);
        let lit = lit_colors(&buf);
        assert!(
            lit.contains(&r.row_col[4]),
            "first line uses the top row color"
        );
        assert!(
            lit.contains(&r.row_col[18]),
            "second line uses the bottom row color"
        );
        assert_ne!(r.row_col[4], r.row_col[18], "lines must not restart a horizontal gradient");
    }

    #[test]
    fn indexed_bar_color_uses_theme_indexes() {
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.grad_idx = Some(("34".to_string(), "36".to_string()));
        r.grad_amt = 2;
        assert_eq!(r.bar_color(0, 8), Color::Blue);
        assert_eq!(r.bar_color(7, 8), Color::Cyan);
        r.grad_idx = Some(("36".to_string(), "36".to_string()));
        assert_eq!(r.bar_color(0, 8), Color::Cyan);
        assert_eq!(r.bar_color(7, 8), Color::Cyan);
    }

    #[test]
    fn indexed_bar_color_interpolates_256_pairs() {
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.color_256 = true;
        r.grad_idx = Some(("38;5;32".to_string(), "38;5;221".to_string()));
        r.grad_amt = 2;
        assert_eq!(r.bar_color(0, 8), Color::Indexed(32));
        assert_eq!(r.bar_color(7, 8), Color::Indexed(221));
        r.grad_amt = 256;
        assert_eq!(r.bar_color(0, 8), Color::Indexed(32));
        assert_eq!(r.bar_color(7, 8), Color::Indexed(221));
        let mid = match r.bar_color(3, 8) {
            Color::Indexed(v) => v,
            other => panic!("expected indexed color, got {:?}", other),
        };
        assert_ne!(mid, 32);
        assert_ne!(mid, 221);
        let mid2 = match r.bar_color(6, 8) {
            Color::Indexed(v) => v,
            other => panic!("expected indexed color, got {:?}", other),
        };
        assert_ne!(mid, mid2);
        r.grad_idx = Some(("38;5;105".to_string(), "38;5;105".to_string()));
        assert_eq!(r.bar_color(0, 8), Color::Indexed(105));
    }

    #[test]
    fn lyrics_brightness_is_fixed() {
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.set_text("AB");
        r.grad_lo = 0x000000;
        r.grad_hi = 0xffffff;
        let mut buf = blank(&r);
        r.draw_text(0, 80, &mut buf);
        let lit = lit_colors(&buf);
        assert!(
            lit.contains(&r.row_col[8]),
            "fixed top row color, got {:?}",
            &lit[..lit.len().min(20)]
        );
        assert!(
            lit.contains(&r.row_col[14]),
            "fixed bottom row color, got {:?}",
            &lit[..lit.len().min(20)]
        );
        assert!(!buf.content.iter().any(|c| c.fg == Color::Rgb(19, 19, 19)));
    }

    #[test]
    fn lyrics_stereo_ignores_audio() {
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.mode = RenderMode::Lyrics;
        r.set_text("AB");
        r.grad_lo = 0x000000;
        r.grad_hi = 0xffffff;
        let left = vec![0.001; 64];
        let right = vec![0.001; 64];
        let mut buf = blank(&r);
        r.draw_stereo(&left, &right, 4, 4, &mut buf);
        let lit = lit_colors(&buf);
        assert!(
            lit.contains(&r.row_col[8]),
            "fixed top row color, got {:?}",
            &lit[..lit.len().min(20)]
        );
        assert!(
            lit.contains(&r.row_col[14]),
            "fixed bottom row color, got {:?}",
            &lit[..lit.len().min(20)]
        );
        assert!(
            buf.content.iter().all(|c| !c.modifier.contains(Modifier::DIM)),
            "no audio-driven dimming"
        );
    }

    #[test]
    fn no_lyrics_row_is_not_dimmed() {
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.grad_lo = 0x000000;
        r.grad_hi = 0xffffff;
        r.set_rich(&[("No Lyrics".to_string(), false)]);
        r.text_small = true;
        let mut buf = blank(&r);
        r.draw_small_text(0, 80, &mut buf);
        assert!(
            buf.content.iter().all(|c| !c.modifier.contains(Modifier::DIM)),
            "inactive lone row must stay bright"
        );
    }

    #[test]
    fn small_text_draws_plain_centered_line() {
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.set_text("Hi there");
        r.text_small = true;
        let mut buf = blank(&r);
        r.draw_small_text(0, 80, &mut buf);
        let row = row_text(&buf, 11);
        assert_eq!(
            row.find("Hi there"),
            Some(36),
            "8-char line centers at col 36 row 11, got {:?}",
            row
        );
        let block = r.render_glyph(8).to_string();
        assert!(
            !buf.content.iter().any(|c| c.symbol() == block),
            "small mode must not use block glyphs"
        );
    }

    #[test]
    fn small_text_keeps_current_line_centered_with_short_context() {
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.set_rich(&[
            ("first".to_string(), true),
            ("second".to_string(), false),
            ("third".to_string(), false),
        ]);
        r.text_small = true;
        let mut buf = blank(&r);
        r.draw_small_text(0, 80, &mut buf);
        assert!(row_text(&buf, 11).contains("first"));
        assert!(row_text(&buf, 12).contains("second"));
        assert!(row_text(&buf, 13).contains("third"));
        assert!(row_text(&buf, 10).trim().is_empty());
        r.set_rich(&[
            ("first".to_string(), false),
            ("second".to_string(), false),
            ("third".to_string(), true),
        ]);
        let mut buf = blank(&r);
        r.draw_small_text(0, 80, &mut buf);
        assert!(row_text(&buf, 11).contains("third"));
        assert!(row_text(&buf, 10).contains("second"));
        assert!(row_text(&buf, 9).contains("first"));
        assert!(row_text(&buf, 12).trim().is_empty());
    }

    #[test]
    fn small_text_greys_context_lines() {
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.grad_lo = 0x000000;
        r.grad_hi = 0xffffff;
        r.set_rich(&[
            ("yesterday".to_string(), false),
            ("here".to_string(), true),
            ("tomorrow".to_string(), false),
        ]);
        r.text_small = true;
        let mut buf = blank(&r);
        r.draw_small_text(0, 80, &mut buf);
        assert!(row_text(&buf, 10).contains("yesterday"));
        assert!(row_text(&buf, 11).contains("here"));
        assert!(row_text(&buf, 12).contains("tomorrow"));
        for y in [10usize, 12] {
            let mut seen = false;
            for x in 0..r.cols {
                let c = &buf[(x as u16, y as u16)];
                if c.symbol() != " " {
                    seen = true;
                    assert_eq!(c.fg, r.row_col[y]);
                    assert_eq!(c.modifier, Modifier::DIM, "context line is faint");
                }
            }
            assert!(seen);
        }
        for x in 0..r.cols {
            let c = &buf[(x as u16, 11u16)];
            if c.symbol() != " " {
                assert_eq!(c.fg, r.row_col[11]);
                assert_eq!(c.modifier, Modifier::empty(), "current line keeps full style");
            }
        }
    }

    #[test]
    fn small_text_marks_word_progress() {
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.set_rich_rows(&[("one two three".to_string(), true, 4, 4, 7)]);
        r.text_small = true;
        let mut buf = blank(&r);
        r.draw_small_text(0, 80, &mut buf);
        let row = row_text(&buf, 11);
        let x0 = row.find("one two three").expect("line must be visible");
        assert!(row.contains("one ") && row.contains("two") && row.contains(" three"));
        for i in 0..13usize {
            let c = &buf[((x0 + i) as u16, 11u16)];
            let want = if i < 7 {
                Modifier::empty()
            } else {
                Modifier::DIM
            };
            assert_eq!(c.modifier, want, "word progress at {}", i);
        }
        assert!(
            buf.content.iter().all(|c| !c.modifier.contains(Modifier::UNDERLINED)),
            "lyrics must not underline words"
        );
    }

    #[test]
    fn small_text_applies_anim_row_states() {
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.grad_lo = 0x000000;
        r.grad_hi = 0xffffff;
        r.set_anim_rows(&[
            ("yesterday".to_string(), false, vec![0; 9]),
            ("bright".to_string(), true, vec![1, 2]),
            ("tomorrow".to_string(), false, vec![0; 8]),
        ]);
        r.text_small = true;
        let mut buf = blank(&r);
        r.draw_small_text(0, 80, &mut buf);
        assert!(row_text(&buf, 10).contains("yesterday"));
        assert!(row_text(&buf, 11).contains("bright"));
        assert!(row_text(&buf, 12).contains("tomorrow"));
        for y in [10usize, 12] {
            let mut seen = false;
            for x in 0..r.cols {
                let c = &buf[(x as u16, y as u16)];
                if c.symbol() != " " {
                    seen = true;
                    assert_eq!(c.modifier, Modifier::DIM, "context line is faint at {}", y);
                }
            }
            assert!(seen);
        }
        let row = row_text(&buf, 11);
        let x0 = row.find("bright").expect("current line must be visible");
        for i in 0..6usize {
            let c = &buf[((x0 + i) as u16, 11u16)];
            let want = if i == 0 {
                Modifier::DIM
            } else {
                Modifier::empty()
            };
            assert_eq!(c.modifier, want, "animation state at {}", i);
        }
        assert!(
            buf.content.iter().all(|c| !c.modifier.contains(Modifier::UNDERLINED)),
            "lyrics must not underline words"
        );
    }

    #[test]
    fn small_text_ignores_cell_glow_and_motion() {
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.grad_lo = 0x000000;
        r.grad_hi = 0x000000;
        let glow = AnimCell {
            state: STATE_LIT,
            glow: 0.4,
            pulse: 0.5,
            lift: 1.0,
            active: 1.0,
            shift: 1.0,
            ..AnimCell::default()
        };
        r.set_anim_cells(&[(
            "hit".to_string(),
            true,
            vec![glow, AnimCell::default(), AnimCell::default()],
        )]);
        r.text_small = true;
        let mut buf = blank(&r);
        r.draw_small_text(0, 80, &mut buf);
        let row = row_text(&buf, 11);
        let x0 = row.find("hit").expect("line must be visible");
        for i in 0..3usize {
            let c = &buf[((x0 + i) as u16, 11u16)];
            assert_eq!(c.modifier, Modifier::empty());
            assert_eq!(c.fg, r.row_col[11], "small letters must not brighten");
        }
    }

    #[test]
    fn small_text_keeps_letters_unboosted() {
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.grad_lo = 0;
        r.grad_hi = 0;
        let sung = AnimCell {
            state: STATE_TRANSITION,
            pulse: 0.5,
            glow: 0.4,
            band: 0.5,
            ..AnimCell::default()
        };
        r.set_anim_cells(&[(
            "ab".to_string(),
            true,
            vec![sung, AnimCell::with_state(STATE_UNLIT)],
        )]);
        r.text_small = true;
        let mut buf = blank(&r);
        r.draw_small_text(0, 80, &mut buf);
        let row = row_text(&buf, 11);
        let x0 = row.find("ab").expect("line must be visible");
        let base = r.row_col[11];
        let next = &buf[((x0 + 1) as u16, 11u16)];
        assert_eq!(next.fg, base, "unsung letter must not get brighter");
        assert_eq!(next.modifier, Modifier::DIM);
        assert_eq!(buf[(x0 as u16, 11u16)].fg, base);
    }

    #[test]
    fn active_syllable_leaves_unsung_letters_dim() {
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.grad_lo = 0;
        r.grad_hi = 0;
        let sung = AnimCell::with_state(STATE_LIT);
        let ahead = AnimCell {
            state: STATE_UNLIT,
            active: 1.0,
            pulse: 0.5,
            glow: 0.5,
            band: 0.5,
            ..AnimCell::default()
        };
        r.set_anim_cells(&[("ab".to_string(), true, vec![sung, ahead])]);
        r.text_small = true;
        let mut buf = blank(&r);
        r.draw_small_text(0, 80, &mut buf);
        let find = |ch: &str| -> (u16, u16) {
            for y in 0..r.rows as u16 {
                for x in 0..r.cols as u16 {
                    if buf[(x, y)].symbol() == ch {
                        return (x, y);
                    }
                }
            }
            panic!("symbol {ch} must be visible");
        };
        let (ax, ay) = find("a");
        let (bx, by) = find("b");
        assert_eq!(buf[(ax, ay)].modifier, Modifier::empty());
        assert_eq!(buf[(bx, by)].modifier, Modifier::DIM);
        assert_eq!(buf[(bx, by)].fg, r.row_col[ay as usize]);
    }

    #[test]
    fn line_synced_basic_highlight_is_static() {
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.grad_lo = 0;
        r.grad_hi = 0;
        let len = "plain line".chars().count();
        r.set_anim_cells(&[
            ("prev".to_string(), false, Vec::new()),
            ("plain line".to_string(), true, vec![AnimCell::default(); len]),
            ("next".to_string(), false, Vec::new()),
        ]);
        r.text_small = true;
        let mut buf = blank(&r);
        r.draw_small_text(0, 80, &mut buf);
        let text_rows: Vec<usize> = (0..r.rows)
            .filter(|&y| {
                let t = row_text(&buf, y);
                !t.trim().is_empty()
            })
            .collect();
        assert_eq!(text_rows.len(), 3, "each lyric line occupies one static row");
        let cur = text_rows[1];
        let row = row_text(&buf, cur);
        let x0 = row.find("plain line").expect("current line must be visible");
        for i in 0..len {
            let c = &buf[((x0 + i) as u16, cur as u16)];
            assert_eq!(c.modifier, Modifier::empty());
            assert_eq!(c.fg, r.row_col[cur]);
        }
        for &y in [text_rows[0], text_rows[2]].iter() {
            for x in 0..r.cols as u16 {
                let c = &buf[(x, y as u16)];
                if c.symbol() != " " {
                    assert_eq!(c.modifier, Modifier::DIM);
                }
            }
        }
    }

    #[test]
    fn big_text_bounces_active_cells() {
        let mut r = Renderer::new(40, 80, 2, 1, 8);
        r.grad_lo = 0x000000;
        r.grad_hi = 0x000000;
        r.text_size = 0;
        r.set_text("A");
        let mut still = blank(&r);
        r.draw_text(0, 80, &mut still);
        let full = r.render_glyph(8).to_string();
        let rows = r.rows;
        let cols = r.cols;
        let first_row = |buf: &Buffer| -> usize {
            for y in 0..rows {
                for x in 0..cols {
                    if buf[(x as u16, y as u16)].symbol() == full {
                        return y;
                    }
                }
            }
            usize::MAX
        };
        let rest = first_row(&still);
        let lifted = AnimCell {
            state: STATE_LIT,
            active: 1.0,
            ..AnimCell::default()
        };
        r.set_anim_cells(&[("A".to_string(), true, vec![lifted])]);
        let mut moving = blank(&r);
        r.draw_text(0, 80, &mut moving);
        assert!(first_row(&moving) < rest, "active syllable must lift upward");
    }

    #[test]
    fn small_text_ignores_active_cell_motion() {
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.grad_lo = 0;
        r.grad_hi = 0;
        r.set_text("A");
        r.text_small = true;
        let mut still = blank(&r);
        r.draw_small_text(0, 80, &mut still);
        let lifted = AnimCell {
            state: STATE_LIT,
            active: 1.0,
            ..AnimCell::default()
        };
        r.set_anim_cells(&[("A".to_string(), true, vec![lifted])]);
        let mut moving = blank(&r);
        r.draw_small_text(0, 80, &mut moving);
        assert_eq!(still, moving, "small letters must not lift or bounce");
    }

    #[test]
    fn lyric_change_scrolls_small_text() {
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.mode = RenderMode::Lyrics;
        r.text_small = true;
        r.grad_lo = 0;
        r.grad_hi = 0;
        r.set_anim_cells(&[(
            "old words".to_string(),
            true,
            vec![AnimCell::default(); 9],
        )]);
        assert!(!r.lyrics_scrolling());
        let mut old_buf = blank(&r);
        r.draw_small_text(0, 80, &mut old_buf);
        assert!((0..r.rows).any(|y| row_text(&old_buf, y).contains("old words")));
        r.set_anim_cells(&[(
            "new words".to_string(),
            true,
            vec![AnimCell::default(); 9],
        )]);
        assert!(!r.lyrics_scrolling(), "normal style switches lines without slide animation");
        let mut buf = blank(&r);
        r.draw_small_text(0, 80, &mut buf);
        let rows: Vec<String> = (0..r.rows).map(|y| row_text(&buf, y)).collect();
        assert!(rows.iter().all(|s| !s.contains("old words")));
        assert!(rows.iter().any(|s| s.contains("new words")));
    }

    #[test]
    fn small_text_windows_tall_context_around_current() {
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.mode = RenderMode::Lyrics;
        r.text_small = true;
        r.grad_lo = 0;
        r.grad_hi = 0;
        let entries = |cur: usize| -> Vec<(String, bool, Vec<AnimCell>)> {
            (0..50)
                .map(|i| {
                    (
                        format!("line {:02}", i),
                        i == cur,
                        vec![AnimCell::default(); 7],
                    )
                })
                .collect()
        };
        r.set_anim_cells(&entries(25));
        let mut buf = blank(&r);
        r.draw_small_text(0, 80, &mut buf);
        assert!(row_text(&buf, 11).contains("line 25"));
        assert!(row_text(&buf, 10).contains("line 24"));
        assert!(row_text(&buf, 12).contains("line 26"));
        assert!(row_text(&buf, 0).contains("line 14"));
        r.set_anim_cells(&entries(26));
        let mut buf = blank(&r);
        r.draw_small_text(0, 80, &mut buf);
        assert!(row_text(&buf, 11).contains("line 26"));
        assert!(row_text(&buf, 10).contains("line 25"));
        assert!(row_text(&buf, 12).contains("line 27"));
        assert!(row_text(&buf, 0).contains("line 15"));
    }

    #[test]
    fn lyric_change_scrolls_big_text() {
        let mut r = Renderer::new(40, 80, 2, 1, 8);
        r.mode = RenderMode::Lyrics;
        r.text_size = 0;
        r.grad_lo = 0;
        r.grad_hi = 0;
        r.set_anim_cells(&[("A".to_string(), true, vec![AnimCell::default()])]);
        let mut old_buf = blank(&r);
        r.draw_text(0, 80, &mut old_buf);
        r.set_anim_cells(&[("B".to_string(), true, vec![AnimCell::default()])]);
        assert!(r.lyrics_scrolling());
        let mut start_buf = blank(&r);
        r.draw_text(0, 80, &mut start_buf);
        assert_eq!(start_buf, old_buf);
        if let Some(tr) = r.transition.as_mut() {
            tr.started = std::time::Instant::now() - std::time::Duration::from_millis(1000);
        }
        let mut done_buf = blank(&r);
        r.draw_text(0, 80, &mut done_buf);
        assert!(!r.lyrics_scrolling());
        let mut reference = Renderer::new(40, 80, 2, 1, 8);
        reference.text_size = 0;
        reference.grad_lo = 0;
        reference.grad_hi = 0;
        reference.set_anim_cells(&[("B".to_string(), true, vec![AnimCell::default()])]);
        let mut expected = blank(&reference);
        reference.draw_text(0, 80, &mut expected);
        assert_eq!(done_buf, expected);
    }

    #[test]
    fn instant_text_skips_lyric_scroll_animation() {
        let mut r = Renderer::new(40, 80, 2, 1, 8);
        r.mode = RenderMode::Lyrics;
        r.text_size = 0;
        r.grad_lo = 0;
        r.grad_hi = 0;
        r.set_scroll_anim("instant");
        r.set_anim_cells(&[("A".to_string(), true, vec![AnimCell::default()])]);
        let mut first = blank(&r);
        r.draw_text(0, 80, &mut first);
        r.set_anim_cells(&[("B".to_string(), true, vec![AnimCell::default()])]);
        assert!(!r.lyrics_scrolling());
        let mut second = blank(&r);
        r.draw_text(0, 80, &mut second);
        let mut reference = Renderer::new(40, 80, 2, 1, 8);
        reference.text_size = 0;
        reference.grad_lo = 0;
        reference.grad_hi = 0;
        reference.set_scroll_anim("instant");
        reference.set_anim_cells(&[("B".to_string(), true, vec![AnimCell::default()])]);
        let mut expected = blank(&reference);
        reference.draw_text(0, 80, &mut expected);
        assert_eq!(second, expected);
    }

    #[test]
    fn lyric_scroll_ignores_empty_and_no_lyrics_rows() {
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.mode = RenderMode::Lyrics;
        r.text_small = false;
        r.set_anim_cells(&[("No Lyrics".to_string(), false, Vec::new())]);
        r.set_anim_cells(&[("old".to_string(), true, vec![AnimCell::default(); 3])]);
        assert!(!r.lyrics_scrolling());
        r.set_anim_cells(&[("".to_string(), true, Vec::new())]);
        r.set_anim_cells(&[("new".to_string(), true, vec![AnimCell::default(); 3])]);
        assert!(!r.lyrics_scrolling());
    }

    #[test]
    fn big_text_keeps_sung_letters_normal_weight() {
        let mut r = Renderer::new(40, 80, 2, 1, 8);
        r.text_size = 3;
        let full = r.render_glyph(8).to_string();
        for ch in ["I", "A", "中", "é"] {
            let count = |buf: &Buffer| {
                buf.content.iter().filter(|c| c.symbol() == full).count()
            };
            r.set_text(ch);
            r.set_anim_cells(&[(
                ch.to_string(),
                true,
                vec![AnimCell::with_state(STATE_LIT)],
            )]);
            let mut lit = blank(&r);
            r.draw_text(0, 80, &mut lit);
            r.set_anim_cells(&[(
                ch.to_string(),
                true,
                vec![AnimCell::with_state(STATE_UNLIT)],
            )]);
            let mut unlit = blank(&r);
            r.draw_text(0, 80, &mut unlit);
            assert!(count(&lit) > 0, "sung glyph {} must draw cells", ch);
            assert_eq!(
                count(&lit),
                count(&unlit),
                "sung glyph {} must stay solid, not outlined",
                ch
            );
            assert!(
                lit.content
                    .iter()
                    .filter(|c| c.symbol() == full)
                    .all(|c| c.modifier == Modifier::empty()),
                "sung letter {} must not be bold",
                ch
            );
        }
    }

    #[test]
    fn small_text_follows_the_row_gradient() {
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.grad_idx = Some(("34".to_string(), "36".to_string()));
        r.grad_amt = 2;
        r.set_rich(&[
            ("yesterday".to_string(), false),
            ("here".to_string(), true),
            ("tomorrow".to_string(), false),
        ]);
        r.text_small = true;
        let mut buf = blank(&r);
        r.draw_small_text(0, 80, &mut buf);
        assert_eq!(r.row_col[10], Color::Cyan);
        assert_eq!(r.row_col[11], Color::Cyan);
        assert_eq!(r.row_col[12], Color::Blue);
        for y in [10usize, 12] {
            let mut seen = false;
            for x in 0..r.cols {
                let c = &buf[(x as u16, y as u16)];
                if c.symbol() != " " {
                    seen = true;
                    assert_eq!(c.fg, r.row_col[y]);
                    assert_eq!(c.modifier, Modifier::DIM);
                }
            }
            assert!(seen);
        }
        for x in 0..r.cols {
            let c = &buf[(x as u16, 11u16)];
            if c.symbol() != " " {
                assert_eq!(c.fg, Color::Cyan);
                assert_eq!(c.modifier, Modifier::empty());
            }
        }
        assert!(
            buf.content.iter().all(|c| !matches!(c.fg, Color::Rgb(_, _, _))),
            "lyrics must use the same two terminal colors as bars"
        );
    }

    #[test]
    fn small_text_empty_clears_region() {
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.set_text("");
        r.text_small = true;
        let mut buf = blank(&r);
        buf[(10, 5)].set_symbol("X");
        r.draw_small_text(0, 80, &mut buf);
        assert_eq!(buf, blank(&r));
        let mut buf2 = blank(&r);
        r.draw_small_text(0, 80, &mut buf2);
        assert_eq!(buf2, blank(&r));
    }

    #[test]
    fn cjk_metrics_and_accent_fold() {
        assert_eq!(Renderer::glyph_wh('A'), (5, 7));
        assert_eq!(Renderer::glyph_wh(' '), (5, 7));
        assert_eq!(Renderer::glyph_wh('é'), (5, 7));
        assert_eq!(Renderer::glyph_wh('中'), (8, 8));
        assert_eq!(Renderer::glyph_wh('あ'), (8, 8));
        assert_eq!(Renderer::glyph_wh('Ä'), (5, 7));
        assert_eq!(Renderer::glyph_wh('\u{10FFFF}'), (5, 7));
    }

    #[test]
    fn accent_folds_to_base_bitmap() {
        let (g1, _, _) = Renderer::resolve_glyph('é');
        let (g2, _, _) = Renderer::resolve_glyph('E');
        match (g1, g2) {
            (BigGlyph::Block(a), BigGlyph::Block(b)) => assert_eq!(a, b),
            _ => panic!("accents must fold to block base"),
        }
    }

    #[test]
    fn mixed_line_picks_fitting_scale() {
        let text: Vec<char> = "A中".chars().collect();
        let (s, lines) = Renderer::layout_text(&text, 80, 24, 1, 0, 1);
        assert_eq!(s, 3);
        assert_eq!(lines, vec![vec![0, 1]]);
    }

    #[test]
    fn cjk_draws_lit_pixels() {
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.set_text("中文");
        let mut buf = blank(&r);
        r.draw_text(0, 80, &mut buf);
        let full = r.render_glyph(8).to_string();
        assert!(
            buf.content.iter().any(|c| c.symbol() == full),
            "CJK fallback must light pixels"
        );
    }

    #[test]
    fn cell_width_wide_chars() {
        assert_eq!(Renderer::cell_width('A'), 1);
        assert_eq!(Renderer::cell_width('é'), 1);
        assert_eq!(Renderer::cell_width('中'), 2);
        assert_eq!(Renderer::cell_width('あ'), 2);
    }

    #[test]
    fn spin_frame_cycles_eight_boxes() {
        assert_eq!(Renderer::spin_frame(0), 0);
        assert_eq!(Renderer::spin_frame(119), 0);
        assert_eq!(Renderer::spin_frame(120), 1);
        assert_eq!(Renderer::spin_frame(959), 7);
        assert_eq!(Renderer::spin_frame(960), 0);
    }

    #[test]
    fn spinner_ring_has_hollow_center() {
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.loading = true;
        let mut buf = blank(&r);
        r.draw_lyrics_mode(0, 80, &mut buf);
        let full = r.render_glyph(8).to_string();
        assert!(
            buf.content.iter().any(|c| c.symbol() == full),
            "spinner must draw boxes"
        );
        let first = &buf[(32, 8)];
        assert_eq!(first.symbol(), full);
        assert_eq!(first.modifier, Modifier::empty(), "first box active at t=0");
        let second = &buf[(38, 8)];
        assert_eq!(second.symbol(), full);
        assert_eq!(second.modifier, Modifier::DIM, "other boxes dim");
        assert_eq!(buf[(40, 12)].symbol(), " ", "center square stays empty");
    }

    #[test]
    fn spinner_shows_loading_status_and_progress() {
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.loading = true;
        r.loading_status = "lrclib".to_string();
        r.loading_step = 3;
        r.loading_total = 8;
        let mut buf = blank(&r);
        r.draw_lyrics_mode(0, 80, &mut buf);
        let row_text = |y: u16| -> String {
            (0..80u16)
                .map(|x| buf[(x, y)].symbol().to_string())
                .collect()
        };
        assert!(row_text(17).contains("Loading lyrics: lrclib"));
        let bar = row_text(18);
        assert!(bar.contains(" 3/8"));
        let full = r.render_glyph(8).to_string();
        let cells: Vec<_> = (0..80u16)
            .map(|x| &buf[(x, 18)])
            .filter(|c| c.symbol() == full)
            .collect();
        assert_eq!(cells.len(), 32);
        assert_eq!(
            cells.iter().filter(|c| c.modifier == Modifier::empty()).count(),
            12
        );
        assert_eq!(
            cells.iter().filter(|c| c.modifier == Modifier::DIM).count(),
            20
        );
    }

    #[test]
    fn provider_label_draws_bottom_right_with_brand_color() {
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.mode = RenderMode::Lyrics;
        r.text_size = 0;
        r.lyric_provider = "musixmatch".to_string();
        r.set_anim_cells(&[("A".to_string(), true, vec![AnimCell::default()])]);
        let mut buf = blank(&r);
        r.draw_lyrics_mode(0, 80, &mut buf);
        let row = row_text(&buf, 23);
        assert!(row.ends_with("Musixmatch"), "got {row:?}");
        let x = 80 - "Musixmatch".len();
        assert_eq!(buf[(x as u16, 23)].fg, Color::Rgb(0xfc, 0x53, 0x2e));
    }

    #[test]
    fn provider_label_uses_brand_color_for_every_provider() {
        let providers = crate::lyrics::ALL_PROVIDERS
            .iter()
            .copied()
            .chain(["local", "search"]);
        for provider in providers {
            let color = provider_color(provider, false);
            assert_ne!(color, Color::Rgb(0x80, 0x80, 0x80), "{provider}");
            let mut r = Renderer::new(24, 80, 2, 1, 8);
            r.mode = RenderMode::Lyrics;
            r.text_size = 0;
            r.lyric_provider = provider.to_string();
            r.set_anim_cells(&[("A".to_string(), true, vec![AnimCell::default()])]);
            let mut buf = blank(&r);
            r.draw_lyrics_mode(0, 80, &mut buf);
            let label = provider_label(provider);
            let row = row_text(&buf, 23);
            assert!(row.ends_with(label.as_str()), "{provider}: got {row:?}");
            let x = 80 - label.len();
            assert_eq!(buf[(x as u16, 23)].fg, color, "{provider}");
        }
    }

    #[test]
    fn provider_label_uses_indexed_color_in_256_mode() {
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.mode = RenderMode::Lyrics;
        r.text_size = 0;
        r.color_256 = true;
        r.lyric_provider = "musixmatch".to_string();
        r.set_anim_cells(&[("A".to_string(), true, vec![AnimCell::default()])]);
        let mut buf = blank(&r);
        r.draw_lyrics_mode(0, 80, &mut buf);
        let row = row_text(&buf, 23);
        assert!(row.ends_with("Musixmatch"), "got {row:?}");
        let x = 80 - "Musixmatch".len();
        assert_eq!(
            buf[(x as u16, 23)].fg,
            provider_color("musixmatch", true)
        );
    }

    #[test]
    fn text_empty_text_clears_region() {
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.set_text("");
        let mut buf = blank(&r);
        buf[(5, 5)].set_symbol("X");
        r.draw_text(0, 80, &mut buf);
        assert_eq!(buf, blank(&r));
        let mut buf2 = blank(&r);
        r.draw_text(0, 80, &mut buf2);
        assert_eq!(buf2, blank(&r));
        r.text_small = true;
        let mut buf3 = blank(&r);
        buf3[(3, 3)].set_symbol("X");
        r.draw_small_text(0, 80, &mut buf3);
        assert_eq!(buf3, blank(&r));
    }
}

#[cfg(test)]
mod layout_tests {
    use super::Renderer;

    fn chars(s: &str) -> Vec<char> {
        s.chars().collect()
    }

    #[test]
    fn short_text_stays_big_single_line() {
        let (s, lines) = Renderer::layout_text(&chars("HI"), 80, 24, 1, 0, 1);
        assert_eq!(s, 3);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0], vec![0, 1]);
    }

    #[test]
    fn fixed_size_caps_scale() {
        let (s, lines) = Renderer::layout_text(&chars("HI"), 80, 24, 1, 1, 1);
        assert_eq!(s, 1);
        assert_eq!(lines.len(), 1);
        let (s, lines) = Renderer::layout_text(&chars("HI"), 80, 24, 1, 5, 1);
        assert_eq!(s, 3);
        assert_eq!(lines.len(), 1);
    }

    #[test]
    fn long_text_shrinks_before_wrapping() {
        let (s, lines) = Renderer::layout_text(&chars("HELLO WORLD"), 80, 24, 10, 0, 1);
        assert_eq!(lines.len(), 1);
        assert!(s < 3);
        let flat: Vec<usize> = lines.concat();
        assert_eq!(flat.len(), 11);
    }

    #[test]
    fn overflow_wraps_to_two_lines() {
        let text = chars("ONE TWO THREE FOUR");
        let (s, lines) = Renderer::layout_text(&text, 60, 24, 17, 0, 1);
        assert!(lines.len() >= 2);
        for line in &lines {
            assert!((line.len() * 6 - 1) * s <= 60);
        }
        let flat: Vec<usize> = lines.concat();
        assert!(flat.contains(&17));
        assert!(flat.len() < text.len() + 1);
    }

    #[test]
    fn narrow_region_splits_words() {
        let text = chars("AB CD EF");
        let (s, lines) = Renderer::layout_text(&text, 18, 24, 7, 0, 1);
        assert_eq!(s, 1);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], vec![0, 1]);
        assert_eq!(lines[2], vec![6, 7]);
    }

    #[test]
    fn impossible_sizes_keep_focus_visible() {
        let text = chars("ONE TWO THREE FOUR FIVE SIX SEVEN EIGHT");
        let (_, lines) = Renderer::layout_text(&text, 40, 24, 38, 0, 1);
        let flat: Vec<usize> = lines.concat();
        assert!(flat.contains(&38));
        assert!(flat.len() < text.len());
    }

    #[test]
    fn empty_or_zero_is_safe() {
        assert_eq!(Renderer::layout_text(&[], 80, 24, 0, 0, 1).1.len(), 0);
        assert_eq!(Renderer::layout_text(&chars("HI"), 0, 24, 1, 0, 1).1.len(), 0);
        assert_eq!(Renderer::layout_text(&chars("HI"), 80, 0, 1, 0, 1).1.len(), 0);
    }

    #[test]
    fn explicit_size_windows_overflow_keeping_focus() {
        let text = chars("this is a very long lyric line indeed");
        let (s, lines) = Renderer::layout_text(&text, 80, 24, 0, 5, 1);
        assert_eq!(s, 3);
        let flat: Vec<usize> = lines.concat();
        assert!(flat.contains(&0));
        let total_h: usize = lines.len() * 7 * 3 + lines.len().saturating_sub(1) * 3;
        assert!(total_h <= 24);
    }

    #[test]
    fn explicit_size_fits_unchanged() {
        let (s, lines) = Renderer::layout_text(&chars("HI"), 80, 24, 1, 5, 1);
        assert_eq!(s, 3);
        assert_eq!(lines.len(), 1);
    }

    #[test]
    fn auto_still_shrinks_long_lines() {
        let text = chars("this is a very long lyric line indeed");
        let (s, lines) = Renderer::layout_text(&text, 80, 24, 0, 0, 1);
        assert_eq!(s, 1);
        assert!(lines.len() >= 2);
        assert!(lines.concat().contains(&0));
    }

    #[test]
    fn japanese_text_fits_big_mode() {
        let text = chars("あいうえおかきくけこさしすせそたちつてと");
        for focus in [0usize, 9, 19] {
            let (s, lines) = Renderer::layout_text(&text, 80, 24, focus, 0, 1);
            assert!(!lines.is_empty());
            assert!(lines.concat().contains(&focus), "focus must stay visible");
            let heights: Vec<usize> = text.iter().map(|c| Renderer::glyph_wh(*c).1).collect();
            let widths: Vec<usize> = text.iter().map(|c| Renderer::glyph_wh(*c).0).collect();
            let total_h: usize = lines
                .iter()
                .map(|l| Renderer::line_height(l, &heights) * s)
                .sum::<usize>()
                + lines.len().saturating_sub(1) * s;
            assert!(total_h <= 24, "japanese text overflowed rows: {}", total_h);
            for line in &lines {
                let w: usize = line.iter().map(|&i| widths[i]).sum::<usize>()
                    + line.len().saturating_sub(1);
                assert!(w * s <= 80, "japanese line overflowed width: {}", w * s);
            }
        }
    }

    #[test]
    fn yscale_doubles_row_heights() {
        let text = chars("HI");
        let (s1, _) = Renderer::layout_text(&text, 80, 24, 1, 1, 1);
        assert_eq!(s1, 1);
        let (s2, lines2) = Renderer::layout_text(&text, 80, 10, 1, 5, 2);
        assert_eq!(s2, 1);
        assert_eq!(lines2, vec![vec![0, 1]]);
    }
}

#[cfg(test)]
mod probe_tests {
    use super::*;
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;

    #[test]
    fn probe_stereo_ramps() {
        let mut r = Renderer::new(24, 80, 2, 1, 8);
        r.set_text("AB");
        r.grad_lo = 0x000000;
        r.grad_hi = 0xffffff;
        let mut buf = Buffer::empty(Rect::new(0, 0, 80, 24));
        r.draw_text(0, 80, &mut buf);
        println!("RAMPS-BUF: {:?}", buf);
    }
}
