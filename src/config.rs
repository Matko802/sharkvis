use std::fs;
use std::path::Path;

pub const PALETTE: &[(&str, &str)] = &[
    ("white", "ffffff"),
    ("red", "ff0000"),
    ("green", "00ff00"),
    ("blue", "0000ff"),
    ("yellow", "ffff00"),
    ("magenta", "ff00ff"),
    ("cyan", "00ffff"),
    ("orange", "ff8800"),
    ("purple", "8800ff"),
    ("lime", "88ff00"),
    ("teal", "00ff88"),
    ("pink", "ff0088"),
    ("gray", "888888"),
    ("black", "000000"),
];

pub const DEFAULT_CHARS: &[u8] = "\u{2581}\u{2582}\u{2583}\u{2584}\u{2585}\u{2586}\u{2587}\u{2588}".as_bytes();

pub const CHARSET_PRESETS: &[(&str, &str)] = &[
    ("blocks", "▁▂▃▄▅▆▇█"),
    ("half", "▂▄▆█"),
    ("shades", "░▒▓█"),
    ("braille", "⣀⣄⣤⣦⣶⣷⣿"),
    ("ascii", " .:-=+*#"),
    ("quarters", "▁▃▅▇█"),
    ("braille-dots", "⡀⡄⡆⣆⣦⣶⣷⣿"),
    ("ticks", "▏▎▍▌▋▊▉█"),
    ("circles", "○◔◐◕●"),
    ("squares", "▫▪■"),
    ("ascii-dense", " .:-=+*#%@"),
    ("stars", "·⁺✧✦★"),
];

pub fn charset_preset_index(chars: &[u8]) -> Option<usize> {
    CHARSET_PRESETS
        .iter()
        .position(|(_, preset)| preset.as_bytes() == chars)
}

pub fn charset_preset_name(chars: &[u8]) -> Option<&'static str> {
    charset_preset_index(chars).map(|index| CHARSET_PRESETS[index].0)
}

pub fn cycle_charset_preset(chars: &[u8], dir: i64) -> Vec<u8> {
    let count = CHARSET_PRESETS.len() as i64;
    if count == 0 {
        return chars.to_vec();
    }
    let index = match charset_preset_index(chars) {
        Some(index) => (index as i64 + dir).rem_euclid(count),
        None if dir < 0 => count - 1,
        None => 0,
    } as usize;
    CHARSET_PRESETS[index].1.as_bytes().to_vec()
}

#[derive(Clone)]
pub struct Config {
    pub bars: usize,
    pub bar_width: usize,
    pub bar_spacing: usize,
    pub framerate: u32,
    pub sensitivity: f64,
    pub autosens: bool,
    pub lower_cutoff: u32,
    pub higher_cutoff: u32,
    pub noise_reduction: f64,
    pub wave_smoothing: f64,
    pub method: String,
    pub source: String,
    pub sample_rate: u32,
    pub channels: u32,
    pub color_256: bool,
    pub gradient_low: String,
    pub gradient_high: String,
    pub colors: String,
    pub gradient_amt: u32,
    pub mode: String,
    pub scroll_anim: String,
    pub text_align: String,
    pub text_size: u32,
    pub text_style: String,
    pub provider_order: Vec<String>,
    pub lyric_offset_ms: i64,
    pub lyrics_folder: String,
    pub prefer_word_synced: bool,
    pub lyrics_anim: String,
    pub lyprio_url: String,
    pub lyprio_key: String,
    pub mpris_players: String,
    pub chars: Vec<u8>,
    pub charset_fade: u32,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            bars: 0,
            bar_width: 2,
            bar_spacing: 1,
            framerate: 60,
            sensitivity: 100.0,
            autosens: true,
            lower_cutoff: 50,
            higher_cutoff: 8000,
            noise_reduction: 0.2,
            wave_smoothing: 0.5,
            method: "pulse".to_string(),
            source: "auto".to_string(),
            sample_rate: 48000,
            channels: 2,
            color_256: false,
            gradient_low: "ffffff".to_string(),
            gradient_high: "ffffff".to_string(),
            colors: String::new(),
            gradient_amt: 100,
            mode: "bars".to_string(),
            scroll_anim: "left".to_string(),
            text_align: "center".to_string(),
            text_size: 1,
            text_style: "regular".to_string(),
            provider_order: crate::lyrics::ALL_PROVIDERS
                .iter()
                .map(|name| (*name).to_string())
                .collect(),
            lyric_offset_ms: 0,
            lyrics_folder: String::new(),
            prefer_word_synced: true,
            lyrics_anim: "apple".to_string(),
            lyprio_url: String::new(),
            lyprio_key: String::new(),
            mpris_players: String::new(),
            chars: DEFAULT_CHARS.to_vec(),
            charset_fade: 0,
        }
    }
}

fn hexval(c: u8) -> i32 {
    match c {
        b'0'..=b'9' => (c - b'0') as i32,
        b'a'..=b'f' => (c - b'a' + 10) as i32,
        b'A'..=b'F' => (c - b'A' + 10) as i32,
        _ => -1,
    }
}

pub fn parse_hex_rgb(s: &[u8]) -> Option<(u32, u32, u32)> {
    let mut s = s;
    if s.first() == Some(&b'#') {
        s = &s[1..];
    }
    if s.len() != 6 {
        return None;
    }
    let mut v = [0i32; 6];
    for (i, c) in s.iter().enumerate() {
        let h = hexval(*c);
        if h < 0 {
            return None;
        }
        v[i] = h;
    }
    let r = ((v[0] << 4) | v[1]) as u32;
    let g = ((v[2] << 4) | v[3]) as u32;
    let b = ((v[4] << 4) | v[5]) as u32;
    Some((r, g, b))
}

pub fn color_name(hex: &str) -> Option<&'static str> {
    for (name, col) in PALETTE {
        if col.eq_ignore_ascii_case(hex) {
            return Some(name);
        }
    }
    None
}

pub fn color_index(hex: &str) -> i32 {
    PALETTE
        .iter()
        .position(|(_, col)| col.eq_ignore_ascii_case(hex))
        .map(|i| i as i32)
        .unwrap_or(-1)
}

pub fn colors_mode(colors: &str) -> u8 {
    let tok: String = colors
        .trim_start()
        .chars()
        .take_while(|c| !c.is_whitespace() && *c != ',')
        .collect();
    if tok.eq_ignore_ascii_case("jefetch") {
        1
    } else if tok.eq_ignore_ascii_case("mpris") {
        2
    } else {
        0
    }
}

pub fn config_default_path() -> String {
    if let Ok(env) = std::env::var("SHARKVIS_CONFIG") {
        if !env.is_empty() {
            return env;
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            let p = format!("{}/.config/sharkvis/config.jsonc", home);
            if Path::new(&p).exists() {
                return p;
            }
        }
    }
    if Path::new("./config.jsonc").exists() {
        return "./config.jsonc".to_string();
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            return format!("{}/.config/sharkvis/config.jsonc", home);
        }
    }
    "./config.jsonc".to_string()
}

pub fn parse_index_spec(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    if let Ok(v) = t.parse::<i64>() {
        if (30..=37).contains(&v) || (90..=97).contains(&v) {
            return Some(format!("{v}"));
        }
        return None;
    }
    let mut parts = t.split(';').map(str::trim);
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some("38"), Some("5"), Some(n), None) => {
            if n.parse::<u32>().is_ok_and(|x| x <= 255) {
                return Some(format!("38;5;{n}"));
            }
            None
        }
        _ => None,
    }
}

pub fn color_to_rgb_any(s: &str) -> Option<(u32, u32, u32)> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    if parse_hex_rgb(t.as_bytes()).is_some() {
        return parse_hex_rgb(t.as_bytes());
    }
    let low = t.to_ascii_lowercase();
    for (name, col) in PALETTE {
        if *name == low {
            return parse_hex_rgb(col.as_bytes());
        }
    }
    let approx = match low.as_str() {
        "grey" => "888888",
        "bright_black" => "808080",
        "bright_red" => "ff5555",
        "bright_green" => "55ff55",
        "bright_yellow" => "ffff55",
        "bright_blue" => "5555ff",
        "bright_magenta" => "ff55ff",
        "bright_cyan" => "55ffff",
        "bright_white" => "ffffff",
        _ => return None,
    };
    parse_hex_rgb(approx.as_bytes())
}

fn strip_jsonc_comments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    let mut in_str = false;
    let mut esc = false;
    while let Some(c) = it.next() {
        if in_str {
            out.push(c);
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        if c == '"' {
            in_str = true;
            out.push(c);
            continue;
        }
        if c == '/' {
            match it.peek() {
                Some('/') => {
                    for c2 in it.by_ref() {
                        if c2 == '\n' {
                            out.push('\n');
                            break;
                        }
                    }
                    continue;
                }
                Some('*') => {
                    it.next();
                    let mut prev = '\0';
                    for c2 in it.by_ref() {
                        if prev == '*' && c2 == '/' {
                            break;
                        }
                        prev = c2;
                    }
                    continue;
                }
                _ => {}
            }
        }
        out.push(c);
    }
    out
}

fn jint(v: &serde_json::Value, cur: i64) -> i64 {
    if let Some(n) = v.as_i64() {
        return n;
    }
    if let Some(f) = v.as_f64() {
        return f as i64;
    }
    cur
}

fn jbool(v: &serde_json::Value, cur: bool) -> bool {
    if let Some(b) = v.as_bool() {
        return b;
    }
    if let Some(n) = v.as_i64() {
        return n != 0;
    }
    cur
}

fn apply_color_value(cfg: &mut Config, color: &serde_json::Value) {
    if let Some(s) = color.get("color_mode").and_then(|v| v.as_str()) {
        if s == "256" || s == "indexed" {
            cfg.color_256 = true;
        } else if s == "24bit" || s == "truecolor" {
            cfg.color_256 = false;
        } else if let Ok(n) = s.trim().parse::<i64>() {
            cfg.color_256 = n != 0;
        }
    } else if let Some(v) = color.get("color_mode") {
        if let Some(n) = v.as_i64() {
            cfg.color_256 = n != 0;
        }
    }
    if let Some(s) = color.get("gradient_low").and_then(|v| v.as_str()) {
        if !s.is_empty() && color_to_rgb_any(s).is_some() {
            cfg.gradient_low = s.to_string();
        }
    }
    if let Some(s) = color.get("gradient_high").and_then(|v| v.as_str()) {
        if !s.is_empty() && color_to_rgb_any(s).is_some() {
            cfg.gradient_high = s.to_string();
        }
    }
    match color.get("colors").and_then(|v| v.as_str()) {
        Some(s) if !s.is_empty() => cfg.colors = s.to_string(),
        _ => cfg.colors.clear(),
    }
    if let Some(v) = color.get("gradient") {
        cfg.gradient_amt = jint(v, cfg.gradient_amt as i64).clamp(1, 256) as u32;
    }
    apply_colors_style(cfg);
}

pub fn reload_colors(cfg: &mut Config, path: &str) -> bool {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(_) => return false,
    };
    let stripped = strip_jsonc_comments(&text);
    let root: serde_json::Value = match serde_json::from_str(&stripped) {
        Ok(v) => v,
        Err(_) => return false,
    };
    match root.get("color") {
        Some(color) => {
            apply_color_value(cfg, color);
            true
        }
        None => false,
    }
}

fn apply_colors_style(cfg: &mut Config) {
    let s = cfg.colors.trim();
    if s.is_empty() {
        return;
    }
    if let Some(comma) = s.find(',') {
        let first = s[..comma].trim();
        let second = s[comma + 1..].trim();
        if first.is_empty() || second.is_empty() {
            return;
        }
        if color_to_rgb_any(first).is_some() && color_to_rgb_any(second).is_some() {
            cfg.gradient_low = first.to_string();
            cfg.gradient_high = second.to_string();
        }
        return;
    }
    if color_to_rgb_any(s).is_some() {
        cfg.gradient_low = s.to_string();
        cfg.gradient_high = s.to_string();
    }
}

pub fn config_load(cfg: &mut Config, path: &str) -> bool {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(_) => return false,
    };
    let stripped = strip_jsonc_comments(&text);
    let root: serde_json::Value = match serde_json::from_str(&stripped) {
        Ok(v) => v,
        Err(_) => return false,
    };
    if !root.is_object() {
        return false;
    }
    let mut has_provider_order = false;
    if let Some(general) = root.get("general") {
        if let Some(v) = general.get("bars") {
            cfg.bars = jint(v, cfg.bars as i64).clamp(0, 256) as usize;
        }
        if let Some(v) = general.get("bar_width") {
            cfg.bar_width = jint(v, cfg.bar_width as i64).clamp(1, 8) as usize;
        }
        if let Some(v) = general.get("bar_spacing") {
            cfg.bar_spacing = jint(v, cfg.bar_spacing as i64).clamp(0, 4) as usize;
        }
        if let Some(v) = general.get("framerate") {
            cfg.framerate = jint(v, cfg.framerate as i64).clamp(1, 240) as u32;
        }
        if let Some(v) = general.get("sensitivity") {
            if let Some(f) = v.as_f64() {
                cfg.sensitivity = f;
            }
        }
        if let Some(v) = general.get("autosens") {
            cfg.autosens = jbool(v, cfg.autosens);
        }
        if let Some(v) = general.get("lower_cutoff_freq") {
            cfg.lower_cutoff = jint(v, cfg.lower_cutoff as i64).clamp(1, 24000) as u32;
        }
        if let Some(v) = general.get("higher_cutoff_freq") {
            cfg.higher_cutoff = jint(v, cfg.higher_cutoff as i64).clamp(2, 24000) as u32;
        }
        if cfg.higher_cutoff <= cfg.lower_cutoff {
            cfg.higher_cutoff = cfg.lower_cutoff.saturating_add(1).clamp(2, 24000);
            if cfg.higher_cutoff <= cfg.lower_cutoff {
                cfg.lower_cutoff = cfg.higher_cutoff.saturating_sub(1).max(1);
            }
        }
    }
    if let Some(v) = root
        .get("smoothing")
        .and_then(|s| s.get("noise_reduction"))
    {
        if let Some(f) = v.as_f64() {
            cfg.noise_reduction = f;
        }
    }
    if let Some(v) = root
        .get("smoothing")
        .and_then(|s| s.get("wave_smoothing"))
    {
        if let Some(f) = v.as_f64() {
            cfg.wave_smoothing = f.clamp(0.0, 0.95);
        }
    }
    if let Some(input) = root.get("input") {
        if let Some(m) = input.get("method").and_then(|v| v.as_str()) {
            if m == "pulse" || m == "pipewire" || m == "auto" {
                cfg.method = m.to_string();
            } else if !m.is_empty() {
                eprintln!("sharkvis: input method '{}' not supported, using pulse", m);
            }
        }
        if let Some(s) = input.get("source").and_then(|v| v.as_str()) {
            if !s.is_empty() {
                cfg.source = s.to_string();
            }
        }
        if let Some(v) = input.get("sample_rate") {
            cfg.sample_rate = jint(v, cfg.sample_rate as i64).clamp(8000, 192000) as u32;
        }
        if let Some(v) = input.get("channels") {
            cfg.channels = jint(v, cfg.channels as i64).clamp(1, 2) as u32;
        }
    }
    if let Some(lyrics) = root.get("lyrics") {
        if let Some(s) = lyrics.get("folder").and_then(|v| v.as_str()) {
            cfg.lyrics_folder = s.to_string();
        }
        if let Some(v) = lyrics.get("prefer_word_synced").and_then(|v| v.as_bool()) {
            cfg.prefer_word_synced = v;
        }
        if let Some(s) = lyrics.get("lyrics_anim").and_then(|v| v.as_str()) {
            let s = s.trim().to_ascii_lowercase();
            if matches!(
                s.as_str(),
                "apple" | "braccato" | "expressive" | "omarchy" | "simple" | "none"
            ) {
                cfg.lyrics_anim = s;
            }
        }
        if let Some(s) = lyrics
            .get("lyprio_url")
            .or_else(|| lyrics.get("lyrio_url"))
            .and_then(|v| v.as_str())
        {
            cfg.lyprio_url = s.to_string();
        }
        if let Some(s) = lyrics
            .get("lyprio_key")
            .or_else(|| lyrics.get("lyrio_key"))
            .and_then(|v| v.as_str())
        {
            cfg.lyprio_key = s.to_string();
        }
        if let Some(value) = lyrics.get("provider_order") {
            let names: Vec<&str> = match value {
                serde_json::Value::Array(items) => {
                    items.iter().filter_map(|item| item.as_str()).collect()
                }
                serde_json::Value::String(text) => {
                    text.split(',').map(|name| name.trim()).collect()
                }
                _ => Vec::new(),
            };
            let names: Vec<&str> = names.into_iter().filter(|name| !name.is_empty()).collect();
            if !names.is_empty() {
                cfg.provider_order = crate::lyrics::normalize_provider_order(&names);
                has_provider_order = true;
            }
        }
    }
    if let Some(mpris) = root.get("mpris") {
        if let Some(s) = mpris.get("players").and_then(|v| v.as_str()) {
            cfg.mpris_players = s.to_string();
        }
    }
    if let Some(color) = root.get("color") {
        apply_color_value(cfg, color);
    }
    if let Some(vis) = root.get("visualizer") {
        if let Some(s) = vis.get("mode").and_then(|v| v.as_str()) {
            if s == "bars" || s == "wave" || s == "oscilloscope" || s == "lissajous" {
                cfg.mode = s.to_string();
            } else if s == "lyrics" {
                cfg.mode = "lyrics".to_string();
            } else if s == "text" {

                cfg.mode = "lyrics".to_string();
            }
        }
        if let Some(s) = vis
            .get("scroll_anim")
            .or_else(|| vis.get("settings_anim"))
            .and_then(|v| v.as_str())
        {
            if s == "left" || s == "top" || s == "instant" {
                cfg.scroll_anim = s.to_string();
            }
        }
        if let Some(s) = vis.get("text_align").and_then(|v| v.as_str()) {
            if s == "left" || s == "center" {
                cfg.text_align = s.to_string();
            }
        }
        if let Some(v) = vis.get("text_size") {
            if let Some(n) = v.as_u64() {
                cfg.text_size = (n as u32).min(5);
            }
        }
        if let Some(s) = vis.get("text_style").and_then(|v| v.as_str()) {
            let s = s.trim();
            match s {
                "vim" => cfg.text_style = "vim".to_string(),
                "regular" => cfg.text_style = "regular".to_string(),
                "big ahh" | "big" | "normal" => cfg.text_style = "regular".to_string(),
                "small" => cfg.text_style = "vim".to_string(),
                _ => {}
            }
        }
        if !has_provider_order {
            if let Some(s) = vis.get("provider").and_then(|v| v.as_str()) {
                let s = s.trim();
                if s == "auto" {
                    cfg.provider_order = crate::lyrics::ALL_PROVIDERS
                        .iter()
                        .map(|name| (*name).to_string())
                        .collect();
                } else if crate::lyrics::normalize_provider(s).is_some() {
                    cfg.provider_order = crate::lyrics::normalize_provider_order(&[s]);
                }
            }
        }
        if let Some(v) = vis.get("offset_ms") {
            if let Some(n) = v.as_i64() {
                cfg.lyric_offset_ms = n.clamp(-10000, 10000);
            }
        }
        if let Some(s) = vis.get("chars").and_then(|v| v.as_str()) {
            cfg.chars = s.as_bytes().to_vec();
        }
        if let Some(v) = vis.get("charset_fade") {
            if let Some(n) = v.as_i64() {
                cfg.charset_fade = n.clamp(0, 100) as u32;
            }
        }
    }
    true
}

fn mkdir_p(path: &Path) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
}

fn json_escape_into(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            _ => out.push(c),
        }
    }
    out.push('"');
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    json_escape_into(&mut out, s);
    out
}

pub fn config_save(cfg: &Config, path: &str) -> bool {
    mkdir_p(Path::new(path));
    let mut out = String::new();
    out.push_str("{\n");
    out.push_str("    \"general\": {\n");
    out.push_str(&format!("        \"bars\": {},\n", cfg.bars));
    out.push_str(&format!("        \"bar_width\": {},\n", cfg.bar_width));
    out.push_str(&format!("        \"bar_spacing\": {},\n", cfg.bar_spacing));
    out.push_str(&format!("        \"framerate\": {},\n", cfg.framerate));
    out.push_str(&format!("        \"sensitivity\": {:.0},\n", cfg.sensitivity));
    out.push_str(&format!(
        "        \"autosens\": {},\n",
        if cfg.autosens { "true" } else { "false" }
    ));
    out.push_str(&format!(
        "        \"lower_cutoff_freq\": {},\n",
        cfg.lower_cutoff
    ));
    out.push_str(&format!(
        "        \"higher_cutoff_freq\": {}\n",
        cfg.higher_cutoff
    ));
    out.push_str("    },\n");
    out.push_str("    \"smoothing\": {\n");
    out.push_str(&format!("        \"noise_reduction\": {:.2},\n", cfg.noise_reduction));
    out.push_str(&format!("        \"wave_smoothing\": {:.2}\n", cfg.wave_smoothing));
    out.push_str("    },\n");
    out.push_str("    \"input\": {\n");
    out.push_str(&format!("        \"method\": {},\n", json_escape(&cfg.method)));
    out.push_str(&format!("        \"source\": {},\n", json_escape(&cfg.source)));
    out.push_str(&format!("        \"sample_rate\": {},\n", cfg.sample_rate));
    out.push_str(&format!("        \"channels\": {}\n", cfg.channels));
    out.push_str("    },\n");
    out.push_str("    \"color\": {\n");
    out.push_str(&format!(
        "        \"color_mode\": \"{}\",\n",
        if cfg.color_256 { "256" } else { "24bit" }
    ));
    out.push_str(&format!(
        "        \"gradient_low\": {},\n",
        json_escape(&cfg.gradient_low)
    ));
    out.push_str(&format!(
        "        \"gradient_high\": {},\n",
        json_escape(&cfg.gradient_high)
    ));
    out.push_str(&format!("        \"colors\": {},\n", json_escape(&cfg.colors)));
    out.push_str(&format!("        \"gradient\": {}\n", cfg.gradient_amt));
    out.push_str("    },\n");
    out.push_str("    \"visualizer\": {\n");
    out.push_str(&format!("        \"mode\": {},\n", json_escape(&cfg.mode)));
    out.push_str(&format!(
        "        \"scroll_anim\": {},\n",
        json_escape(&cfg.scroll_anim)
    ));
    out.push_str(&format!(
        "        \"text_align\": {},\n",
        json_escape(&cfg.text_align)
    ));
    out.push_str(&format!("        \"text_size\": {},\n", cfg.text_size));
    out.push_str(&format!(
        "        \"text_style\": {},\n",
        json_escape(&cfg.text_style)
    ));
    out.push_str(&format!("        \"offset_ms\": {},\n", cfg.lyric_offset_ms));
    out.push_str("        \"chars\": \"");

    {
        let mut esc = Vec::with_capacity(cfg.chars.len() + 2);
        for &ch in &cfg.chars {
            if ch == b'"' || ch == b'\\' {
                esc.push(b'\\');
            }
            if ch >= 0x20 {
                esc.push(ch);
            }
        }
        out.push_str(&String::from_utf8_lossy(&esc));
    }
    out.push_str("\",\n");
    out.push_str(&format!(
        "        \"charset_fade\": {}\n",
        cfg.charset_fade
    ));
    out.push_str("    },\n");
    out.push_str("    \"lyrics\": {\n");
    out.push_str(&format!(
        "        \"folder\": {},\n",
        json_escape(&cfg.lyrics_folder)
    ));
    let order: Vec<String> = cfg
        .provider_order
        .iter()
        .map(|name| json_escape(name))
        .collect();
    out.push_str(&format!(
        "        \"provider_order\": [{}],\n",
        order.join(", ")
    ));
    out.push_str(&format!(
        "        \"prefer_word_synced\": {},\n",
        cfg.prefer_word_synced
    ));
    out.push_str(&format!(
        "        \"lyrics_anim\": {},\n",
        json_escape(&cfg.lyrics_anim)
    ));
    out.push_str(&format!(
        "        \"lyprio_url\": {},\n",
        json_escape(&cfg.lyprio_url)
    ));
    out.push_str(&format!(
        "        \"lyprio_key\": {}\n",
        json_escape(&cfg.lyprio_key)
    ));
    out.push_str("    },\n");
    out.push_str("    \"mpris\": {\n");
    out.push_str(&format!(
        "        \"players\": {}\n",
        json_escape(&cfg.mpris_players)
    ));
    out.push_str("    }\n");
    out.push_str("}\n");
    let tmp = format!("{}.tmp", path);
    if fs::write(&tmp, out.as_bytes()).is_err() {
        let _ = fs::remove_file(&tmp);
        return false;
    }
    if fs::rename(&tmp, path).is_err() {
        let _ = fs::remove_file(&tmp);
        return false;
    }
    true
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn charset_presets_cycle_and_custom_falls_back() {
        assert!(CHARSET_PRESETS
            .iter()
            .all(|(name, chars)| !name.is_empty() && !chars.is_empty()));
        assert_eq!(charset_preset_name(DEFAULT_CHARS), Some("blocks"));
        assert_eq!(
            cycle_charset_preset(DEFAULT_CHARS, 1),
            CHARSET_PRESETS[1].1.as_bytes().to_vec()
        );
        assert_eq!(
            cycle_charset_preset(DEFAULT_CHARS, -1),
            CHARSET_PRESETS[CHARSET_PRESETS.len() - 1]
                .1
                .as_bytes()
                .to_vec()
        );
        let custom = b"custom".to_vec();
        assert_eq!(charset_preset_index(&custom), None);
        assert_eq!(cycle_charset_preset(&custom, 1), DEFAULT_CHARS.to_vec());
        assert_eq!(
            cycle_charset_preset(&custom, -1),
            CHARSET_PRESETS[CHARSET_PRESETS.len() - 1]
                .1
                .as_bytes()
                .to_vec()
        );
    }

    #[test]
    fn index_specs_parse() {
        assert_eq!(parse_index_spec("34"), Some("34".to_string()));
        assert_eq!(parse_index_spec("97"), Some("97".to_string()));
        assert_eq!(
            parse_index_spec("38;5;196"),
            Some("38;5;196".to_string())
        );
        assert_eq!(parse_index_spec("1;36"), None);
        assert_eq!(parse_index_spec("#ff0000"), None);
        assert_eq!(parse_index_spec("red"), None);
        assert_eq!(parse_index_spec(""), None);
    }

    #[test]
    fn jsonc_load_with_comments() {
        let text = r##"{
            // leading comment
            "general": {
                "bars": 24, /* inline block */
                "sensitivity": 150,
                "autosens": false,
                "lower_cutoff_freq": 30,
                "higher_cutoff_freq": 9000
            },
            "smoothing": {"noise_reduction": 0.5},
            "input": {"method": "auto", "source": "alsa", "sample_rate": 44100, "channels": 1},
            "color": {
                "color_mode": "256",
                "gradient_low": "red",
                "gradient_high": "#00ff00",
                "colors": "jefetch",
                "gradient": 50
            },
            "visualizer": {
                "mode": "wave", "scroll_anim": "top", "text_align": "left", "text_size": 3,
                "text_style": "small", "provider": "lrclib", "offset_ms": -250,
                "chars": "ab", "charset_fade": 35
            },
            "lyrics": {"folder": "/tmp/x", "provider_order": ["betterlyrics", "lrclib"], "prefer_word_synced": true, "lyrics_anim": "expressive", "lyprio_url": "https://x", "lyprio_key": "k"},
            "mpris": {"players": "a,b"}
        }"##;
        let path =
            std::env::temp_dir().join(format!("sharkvis-cfgtest-{}.jsonc", std::process::id()));
        std::fs::write(&path, text).unwrap();
        let mut c = Config::default();
        assert!(config_load(&mut c, path.to_str().unwrap()));
        assert_eq!(c.bars, 24);
        assert_eq!(c.sensitivity, 150.0);
        assert!(!c.autosens);
        assert_eq!(c.lower_cutoff, 30);
        assert_eq!(c.higher_cutoff, 9000);
        assert_eq!(c.noise_reduction, 0.5);
        assert_eq!(c.method, "auto");
        assert_eq!(c.source, "alsa");
        assert_eq!(c.sample_rate, 44100);
        assert_eq!(c.channels, 1);
        assert!(c.color_256);

        assert_eq!(c.gradient_low, "red");
        assert_eq!(c.gradient_high, "#00ff00");
        assert_eq!(c.colors, "jefetch");
        assert_eq!(c.gradient_amt, 50);
        assert_eq!(c.mode, "wave");
        assert_eq!(c.scroll_anim, "top");
        assert_eq!(c.text_align, "left");
        assert_eq!(c.text_size, 3);
        assert_eq!(c.text_style, "vim");
        assert_eq!(c.provider_order[0].as_str(), "betterlyrics");
        assert_eq!(c.provider_order[1].as_str(), "lrclib");
        assert_eq!(c.provider_order[2].as_str(), "lyprio");
        assert_eq!(
            c.provider_order.last().map(String::as_str),
            Some("youtube")
        );
        assert_eq!(c.provider_order.len(), crate::lyrics::ALL_PROVIDERS.len());
        assert_eq!(c.lyric_offset_ms, -250);
        assert_eq!(c.chars, b"ab");
        assert_eq!(c.charset_fade, 35);
        assert_eq!(c.lyrics_folder, "/tmp/x");
        assert!(c.prefer_word_synced);
        assert_eq!(c.lyrics_anim, "expressive");
        assert_eq!(c.lyprio_url, "https://x");
        assert_eq!(c.lyprio_key, "k");
        assert_eq!(c.mpris_players, "a,b");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn lyrics_anim_accepts_omarchy() {
        let text = r#"{
            "lyrics": {"lyrics_anim": "OMARCHY"}
        }"#;
        let path = std::env::temp_dir()
            .join(format!("sharkvis-omarchy-anim-{}.jsonc", std::process::id()));
        std::fs::write(&path, text).unwrap();
        let mut c = Config::default();
        assert!(config_load(&mut c, &path.to_string_lossy()));
        assert_eq!(c.lyrics_anim, "omarchy");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn legacy_settings_anim_loads_as_scroll_anim() {
        let text = r#"{
            "visualizer": {"settings_anim": "top"}
        }"#;
        let path =
            std::env::temp_dir().join(format!("sharkvis-legacy-anim-{}.jsonc", std::process::id()));
        std::fs::write(&path, text).unwrap();
        let mut c = Config::default();
        assert!(config_load(&mut c, &path.to_string_lossy()));
        assert_eq!(c.scroll_anim, "top");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn legacy_lyrio_config_migrates_to_lyprio() {
        let text = r#"{
            "visualizer": {"provider": "lyrio"},
            "lyrics": {"lyrio_url": "https://x", "lyrio_key": "k"}
        }"#;
        let path =
            std::env::temp_dir().join(format!("sharkvis-lyrio-{}.jsonc", std::process::id()));
        std::fs::write(&path, text).unwrap();
        let mut c = Config::default();
        assert!(config_load(&mut c, path.to_str().unwrap()));
        assert_eq!(c.provider_order[0].as_str(), "lyprio");
        assert_eq!(c.provider_order[1].as_str(), "betterlyrics");
        assert_eq!(
            c.provider_order.last().map(String::as_str),
            Some("youtube")
        );
        assert_eq!(c.lyprio_url, "https://x");
        assert_eq!(c.lyprio_key, "k");
        let ps = path.to_string_lossy().into_owned();
        assert!(config_save(&c, &ps));
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("\"provider_order\""));
        assert!(!saved.contains("\"provider\":"));
        assert!(saved.contains("\"lyprio_url\""));
        assert!(saved.contains("\"lyprio_key\""));
        assert!(!saved.contains("\"lyrio_url\""));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn jsonc_load_preserves_youtube_provider_position() {
        let text = r#"{
            "lyrics": {"provider_order": ["youtube", "lrclib", "lyrio"]}
        }"#;
        let path =
            std::env::temp_dir().join(format!("sharkvis-order-{}.jsonc", std::process::id()));
        std::fs::write(&path, text).unwrap();
        let mut c = Config::default();
        assert!(config_load(&mut c, path.to_str().unwrap()));
        assert_eq!(c.provider_order[0].as_str(), "youtube");
        assert_eq!(c.provider_order[1].as_str(), "lrclib");
        assert_eq!(c.provider_order[2].as_str(), "lyprio");
        assert_eq!(
            c.provider_order.last().map(String::as_str),
            Some("musixmatch")
        );
        assert_eq!(c.provider_order.len(), crate::lyrics::ALL_PROVIDERS.len());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn jsonc_roundtrip_preserves_values() {
        let mut c = Config::default();
        c.gradient_low = "red".to_string();
        c.gradient_high = "#00ff00".to_string();
        c.colors = "jefetch".to_string();
        c.gradient_amt = 42;
        c.method = "auto".to_string();
        c.scroll_anim = "top".to_string();
        c.provider_order = vec!["simpmusic".to_string(), "lyprio".to_string()];
        c.prefer_word_synced = true;
        c.lyrics_anim = "braccato".to_string();
        c.lyprio_url = "https://x".to_string();
        c.lyprio_key = "k".to_string();
        c.chars = "x\"y\\z".as_bytes().to_vec();
        c.charset_fade = 40;
        let path =
            std::env::temp_dir().join(format!("sharkvis-rt-{}.jsonc", std::process::id()));
        let ps = path.to_string_lossy().into_owned();
        assert!(config_save(&c, &ps));
        let mut c2 = Config::default();
        assert!(config_load(&mut c2, &ps));

        assert_eq!(c2.gradient_low, "red");
        assert_eq!(c2.gradient_high, "#00ff00");
        assert_eq!(c2.colors, "jefetch");
        assert_eq!(c2.gradient_amt, 42);
        assert_eq!(c2.method, "auto");
        assert_eq!(c2.scroll_anim, "top");
        c.scroll_anim = "instant".to_string();
        assert!(config_save(&c, &ps));
        let mut c3 = Config::default();
        assert!(config_load(&mut c3, &ps));
        assert_eq!(c3.scroll_anim, "instant");
        assert_eq!(c2.provider_order[0].as_str(), "simpmusic");
        assert_eq!(c2.provider_order[1].as_str(), "lyprio");
        assert_eq!(c2.provider_order[2].as_str(), "betterlyrics");
        assert_eq!(
            c2.provider_order.last().map(String::as_str),
            Some("youtube")
        );
        assert_eq!(c2.provider_order.len(), crate::lyrics::ALL_PROVIDERS.len());
        assert!(c2.prefer_word_synced);
        assert_eq!(c2.lyrics_anim, "braccato");
        assert_eq!(c2.lyprio_url, "https://x");
        assert_eq!(c2.lyprio_key, "k");
        assert_eq!(c2.chars, "x\"y\\z".as_bytes());
        assert_eq!(c2.charset_fade, 40);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn jsonc_roundtrip_keeps_multibyte_chars_byte_identical() {

        let mut c = Config::default();
        c.chars = "▁▂▃▄▅▆▇█".as_bytes().to_vec();
        let path =
            std::env::temp_dir().join(format!("sharkvis-rtuni-{}.jsonc", std::process::id()));
        let ps = path.to_string_lossy().into_owned();
        assert!(config_save(&c, &ps));
        let raw = std::fs::read(&path).unwrap();
        assert!(
            raw.windows(3).any(|w| w == "▁".as_bytes()),
            "block bytes must survive the save"
        );
        assert!(
            !raw.contains(&0xC3),
            "no double-encoded bytes (0xC3 appears only via mojibake here)"
        );
        let mut c2 = Config::default();
        assert!(config_load(&mut c2, &ps));
        assert_eq!(c2.chars, "▁▂▃▄▅▆▇█".as_bytes());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn wave_smoothing_loads_and_clamps() {
        let mut c = Config::default();
        assert_eq!(c.wave_smoothing, 0.5);
        let text = r#"{"smoothing": {"noise_reduction": 0.2, "wave_smoothing": 0.8}}"#;
        let path =
            std::env::temp_dir().join(format!("sharkvis-wsm-{}.jsonc", std::process::id()));
        std::fs::write(&path, text).unwrap();
        assert!(config_load(&mut c, path.to_str().unwrap()));
        assert_eq!(c.wave_smoothing, 0.8);
        std::fs::write(&path, r#"{"smoothing": {"wave_smoothing": 99.0}}"#).unwrap();
        assert!(config_load(&mut c, path.to_str().unwrap()));
        assert_eq!(c.wave_smoothing, 0.95);
        let ps = path.to_string_lossy().into_owned();
        assert!(config_save(&c, &ps));
        let mut c2 = Config::default();
        assert!(config_load(&mut c2, &ps));
        assert_eq!(c2.wave_smoothing, 0.95);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn jsonc_rejects_garbage_and_keeps_defaults() {
        let mut c = Config::default();
        let path =
            std::env::temp_dir().join(format!("sharkvis-bad-{}.jsonc", std::process::id()));
        std::fs::write(&path, "{oops").unwrap();
        let ps = path.to_string_lossy().into_owned();
        assert!(!config_load(&mut c, &ps));
        assert_eq!(c.gradient_low, "ffffff");
        std::fs::write(&path, "[1,2]").unwrap();
        assert!(!config_load(&mut c, &ps));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn out_of_range_values_are_clamped() {
        let text = r#"{
            "general": {
                "bars": -5, "bar_width": 100, "bar_spacing": -3,
                "framerate": -10, "lower_cutoff_freq": -50,
                "higher_cutoff_freq": 1
            },
            "input": {"sample_rate": 0, "channels": 9}
        }"#;
        let path =
            std::env::temp_dir().join(format!("sharkvis-clamp-{}.jsonc", std::process::id()));
        std::fs::write(&path, text).unwrap();
        let mut c = Config::default();
        assert!(config_load(&mut c, path.to_str().unwrap()));
        assert_eq!(c.bars, 0);
        assert_eq!(c.bar_width, 8);
        assert_eq!(c.bar_spacing, 0);
        assert_eq!(c.framerate, 1);
        assert_eq!(c.sample_rate, 8000);
        assert_eq!(c.channels, 2);
        assert!(c.lower_cutoff >= 1 && c.higher_cutoff > c.lower_cutoff);
        assert!(c.higher_cutoff <= 24000);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn colors_mode_tokens() {
        assert_eq!(colors_mode(""), 0);
        assert_eq!(colors_mode("custom"), 0);
        assert_eq!(colors_mode("jefetch"), 1);
        assert_eq!(colors_mode("JEFETCH"), 1);
        assert_eq!(colors_mode("mpris"), 2);
        assert_eq!(colors_mode("MPRIS"), 2);
        assert_eq!(colors_mode("mpris, trailing"), 2);
    }

    #[test]
    fn reload_colors_absent_or_empty_clears_mode() {
        let dir = std::env::temp_dir().join(format!("sharkvis-reload-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("config.jsonc");
        let mut c = Config::default();
        c.colors = "jefetch".to_string();

        std::fs::write(
            &path,
            r#"{"color": {"colors": "jefetch", "gradient_low": "red", "gradient_high": "lime"}}"#,
        )
        .unwrap();
        assert!(reload_colors(&mut c, path.to_str().unwrap()));
        assert_eq!(colors_mode(&c.colors), 1);

        std::fs::write(
            &path,
            r#"{"color": {"colors": "", "gradient_low": "red", "gradient_high": "lime"}}"#,
        )
        .unwrap();
        assert!(reload_colors(&mut c, path.to_str().unwrap()));
        assert_eq!(colors_mode(&c.colors), 0, "empty token must leave override mode");

        std::fs::write(
            &path,
            r#"{"color": {"gradient_low": "red", "gradient_high": "lime"}}"#,
        )
        .unwrap();
        assert!(reload_colors(&mut c, path.to_str().unwrap()));
        assert_eq!(colors_mode(&c.colors), 0, "removed key must leave override mode");

        std::fs::write(&path, r#"{"color": {"colors": "mpris"}}"#).unwrap();
        assert!(reload_colors(&mut c, path.to_str().unwrap()));
        assert_eq!(colors_mode(&c.colors), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn colors_style_rules() {
        let mut c = Config::default();
        c.colors = "".to_string();
        c.gradient_low = "aa".to_string();
        apply_colors_style(&mut c);
        assert_eq!(c.gradient_low, "aa");
        c.colors = "red".to_string();
        apply_colors_style(&mut c);
        assert_eq!((c.gradient_low.as_str(), c.gradient_high.as_str()), ("red", "red"));
        c.colors = "red, #00ff00".to_string();
        apply_colors_style(&mut c);
        assert_eq!(
            (c.gradient_low.as_str(), c.gradient_high.as_str()),
            ("red", "#00ff00")
        );
        c.colors = "nope, red".to_string();
        apply_colors_style(&mut c);
        assert_eq!(
            (c.gradient_low.as_str(), c.gradient_high.as_str()),
            ("red", "#00ff00"),
            "invalid pair keeps previous"
        );
        c.colors = "mpris".to_string();
        apply_colors_style(&mut c);
        assert_eq!(
            (c.gradient_low.as_str(), c.gradient_high.as_str()),
            ("red", "#00ff00"),
            "override tokens keep custom gradient"
        );
    }
}
