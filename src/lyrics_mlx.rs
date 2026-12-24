use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde_json::{Map, Value};

use crate::lyrics::{LyricLine, LyricWord};

pub(crate) const MAX_MLX_LINES: usize = 5000;
pub(crate) const MAX_MLX_LINE_CHARS: usize = 16 * 1024;
pub(crate) const MAX_MLX_WORD_MARKERS: usize = 20_000;
const MAX_DOCUMENT_CHARS: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct WordTs {
    pub text: String,
    pub start: f64,
    pub end: f64,
    pub trailing_space: bool,
    pub is_background: bool,
    pub is_line_timed: bool,
}

impl WordTs {
    pub(crate) fn new(
        text: impl Into<String>,
        start: f64,
        end: f64,
        trailing_space: bool,
        is_background: bool,
        is_line_timed: bool,
    ) -> Self {
        WordTs {
            text: text.into(),
            start,
            end,
            trailing_space,
            is_background,
            is_line_timed,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MlxDocPart {
    pub name: String,
    pub start_ms: i64,
    pub end_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Entry {
    pub time: i64,
    pub text: String,
    pub words: Option<Vec<WordTs>>,
    pub agent: Option<String>,
    pub end_time: Option<i64>,
    pub is_background: bool,
    pub translated_text: Option<String>,
    pub romanized_text: Option<String>,
    pub romanized_words: Option<Vec<WordTs>>,
    pub song_part: Option<String>,
    pub background_text: Option<String>,
    pub background_translated_text: Option<String>,
}

impl Default for Entry {
    fn default() -> Self {
        Entry {
            time: 0,
            text: String::new(),
            words: None,
            agent: None,
            end_time: None,
            is_background: false,
            translated_text: None,
            romanized_text: None,
            romanized_words: None,
            song_part: None,
            background_text: None,
            background_translated_text: None,
        }
    }
}

#[derive(Clone, Debug, Default)]
#[allow(dead_code)]
pub(crate) struct MlxSong {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub youtube_id: Option<String>,
    pub songwriters: Vec<String>,
    pub album: Option<String>,
    pub duration_ms: Option<i64>,
    pub isrc: Option<String>,
    pub platform_id: Option<String>,
    pub language: Option<String>,
    pub romanization_language: Option<String>,
    pub translation_language: Option<String>,
}

#[derive(Clone, Debug, Default)]
#[allow(dead_code)]
pub(crate) struct MlxMeta {
    pub version: String,
    pub lyric_source: Option<String>,
    pub last_fetched: Option<String>,
    pub ignore_retiming: bool,
    pub provider: Option<String>,
    pub subprovider: Option<String>,
    pub source_format: Option<String>,
    pub sync_type: Option<String>,
    pub source_id: Option<String>,
    pub curator: Option<String>,
    pub lyrics_curator: Option<String>,
    pub lyrics_curator_id: Option<String>,
    pub copyright: Option<String>,
}

#[derive(Clone, Debug, Default)]
#[allow(dead_code)]
pub(crate) struct MlxDocument {
    pub meta: MlxMeta,
    pub song: MlxSong,
    pub agents: HashMap<String, String>,
    pub lines: Vec<Entry>,
    pub song_parts: Vec<MlxDocPart>,
    pub colors: Option<HashMap<String, String>>,
}

impl MlxDocument {
    pub(crate) fn to_lines(&self) -> Vec<LyricLine> {
        let mut out = Vec::new();
        for entry in &self.lines {
            if entry.is_background {
                continue;
            }
            let words: Vec<LyricWord> = entry
                .words
                .as_ref()
                .map(|ws| {
                    ws.iter()
                        .filter(|w| !w.text.is_empty() && !w.is_background)
                        .map(|w| LyricWord {
                            t: w.start,
                            end: w.end,
                            text: w.text.clone(),
                            trailing_space: w.trailing_space,
                        })
                        .collect()
                })
                .unwrap_or_default();
            if entry.text.trim().is_empty() && words.is_empty() {
                continue;
            }
            let t = entry.time as f64 / 1000.0;
            let end = entry
                .end_time
                .filter(|e| (*e as f64 / 1000.0) > t)
                .map(|e| e as f64 / 1000.0);
            out.push(LyricLine {
                t,
                end,
                text: entry.text.clone(),
                words,
            });
        }
        out.sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap_or(std::cmp::Ordering::Equal));
        out
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct MlxWord {
    pub text: String,
    pub start_ms: i64,
    pub end_ms: i64,
    pub has_trailing_space: bool,
}

impl MlxWord {
    pub(crate) fn new(
        text: impl Into<String>,
        start_ms: i64,
        end_ms: i64,
        has_trailing_space: bool,
    ) -> Self {
        MlxWord {
            text: text.into(),
            start_ms,
            end_ms,
            has_trailing_space,
        }
    }
}

fn format_pad(value: i64, width: usize) -> String {
    if value < 0 {
        format!("-{:0width$}", value.unsigned_abs(), width = width.saturating_sub(1))
    } else {
        format!("{:0width$}", value, width = width)
    }
}

pub(crate) fn format_ms(ms: i64) -> String {
    let m = ms / 60_000;
    let s = (ms % 60_000) / 1_000;
    let mil = ms % 1_000;
    format!("{}:{}", format_pad(m, 2), format_pad(s, 2)) + &format!(".{}", format_pad(mil, 3))
}

fn ts(ms: i64, agent: Option<&str>) -> String {
    let mut s = format!("[{}", format_ms_precise(ms, 3));
    if let Some(a) = agent {
        s.push('|');
        s.push_str(a);
    }
    s.push(']');
    s
}

fn format_ms_precise(ms: i64, frac_width: usize) -> String {
    let sign = if ms < 0 { "-" } else { "" };
    let v = ms.abs();
    let m = v / 60_000;
    let s = (v % 60_000) / 1_000;
    let unit = if frac_width == 3 { 1 } else { 10 };
    let frac = (v % 1_000) / unit;
    format!(
        "{}{}:{}.{}",
        sign,
        format_pad(m, 2),
        format_pad(s, 2),
        format_pad(frac, frac_width)
    )
}

fn wts(ms: i64) -> String {
    format!("<{}>", format_ms_precise(ms, 3))
}

fn header(start: i64, end: i64, agent: Option<&str>) -> String {
    let mut s = format!(
        "[{}~{}",
        format_ms_precise(start, 3),
        format_ms_precise(end, 3)
    );
    if let Some(a) = agent {
        s.push('|');
        s.push_str(a);
    }
    s.push(']');
    s
}

#[derive(Clone, Default)]
pub(crate) struct MlxBuilder {
    meta_lines: String,
    song_lines: String,
    agent_lines: String,
    lyric_lines: String,
    roman_lines: String,
    translated_lines: String,
    has_translations: bool,
    has_roman: bool,
}

impl MlxBuilder {
    pub(crate) fn new() -> Self {
        MlxBuilder::default()
    }

    pub(crate) fn meta(
        mut self,
        source: &str,
        ignore_retiming: bool,
        source_id: Option<&str>,
        lyrics_curator: Option<&str>,
        lyrics_curator_id: Option<&str>,
    ) -> Self {
        self.meta_lines.clear();
        self.meta_lines.push_str("mlx_version=1.0\n");
        self.meta_lines
            .push_str(&format!("lyric_source={}\n", source));
        self.meta_lines
            .push_str(&format!("last_fetched={}\n", now_iso()));
        self.meta_lines
            .push_str(&format!("ignore_retiming={}\n", ignore_retiming));
        if let Some(v) = source_id {
            self.meta_lines.push_str(&format!("source_id={}\n", v));
        }
        if let Some(v) = lyrics_curator {
            self.meta_lines
                .push_str(&format!("lyrics_curator={}\n", v));
        }
        if let Some(v) = lyrics_curator_id {
            self.meta_lines
                .push_str(&format!("lyrics_curator_id={}\n", v));
        }
        self
    }

    pub(crate) fn song(
        mut self,
        title: Option<&str>,
        artist: Option<&str>,
        youtube_id: Option<&str>,
        songwriters: Option<&[String]>,
        translation_language: Option<&str>,
    ) -> Self {
        self.song_lines.clear();
        if let Some(v) = title {
            self.song_lines.push_str(&format!("title={}\n", v));
        }
        if let Some(v) = artist {
            self.song_lines.push_str(&format!("artist={}\n", v));
        }
        if let Some(v) = youtube_id {
            self.song_lines.push_str(&format!("youtube_id={}\n", v));
        }
        if let Some(v) = translation_language {
            self.song_lines
                .push_str(&format!("translation_language={}\n", v));
        }
        if let Some(sw) = songwriters {
            if !sw.is_empty() {
                self.song_lines
                    .push_str(&format!("songwriters={}\n", sw.join(", ")));
            }
        }
        self
    }

    pub(crate) fn song_part(
        mut self,
        name: &str,
        start_ms: Option<i64>,
        end_ms: Option<i64>,
    ) -> Self {
        if let (Some(s), Some(e)) = (start_ms, end_ms) {
            self.lyric_lines
                .push_str(&format!("[part:{}~{}]", format_ms(s), format_ms(e)));
        } else if let Some(s) = start_ms {
            self.lyric_lines
                .push_str(&format!("[part:{}]", format_ms(s)));
        } else {
            self.lyric_lines.push_str("[part]");
        }
        self.lyric_lines.push_str(name);
        self.lyric_lines.push('\n');
        self
    }

    pub(crate) fn roman_song_part(
        mut self,
        name: &str,
        start_ms: Option<i64>,
        end_ms: Option<i64>,
    ) -> Self {
        self.has_roman = true;
        if let (Some(s), Some(e)) = (start_ms, end_ms) {
            self.roman_lines
                .push_str(&format!("[part:{}~{}]", format_ms(s), format_ms(e)));
        } else if let Some(s) = start_ms {
            self.roman_lines.push_str(&format!("[part:{}]", format_ms(s)));
        } else {
            self.roman_lines.push_str("[part]");
        }
        self.roman_lines.push_str(name);
        self.roman_lines.push('\n');
        self
    }

    pub(crate) fn agent(mut self, id: &str, kind: &str, name: Option<&str>) -> Self {
        self.agent_lines.push_str(id);
        self.agent_lines.push('=');
        self.agent_lines.push_str(&kind.to_ascii_lowercase());
        if let Some(n) = name {
            self.agent_lines.push(',');
            self.agent_lines.push_str(n);
        }
        self.agent_lines.push('\n');
        self
    }

    pub(crate) fn unsynced_line(mut self, text: &str) -> Self {
        self.lyric_lines.push_str(text);
        self.lyric_lines.push('\n');
        self
    }

    pub(crate) fn line(mut self, start_ms: i64, text: &str, agent: Option<&str>) -> Self {
        self.lyric_lines.push_str(&ts(start_ms, agent));
        self.lyric_lines.push_str(text);
        self.lyric_lines.push('\n');
        self
    }

    pub(crate) fn line_bg(
        mut self,
        start_ms: i64,
        end_ms: i64,
        text: &str,
        agent: Option<&str>,
        background: Option<&str>,
    ) -> Self {
        self.lyric_lines.push_str(&header(start_ms, end_ms, agent));
        self.lyric_lines.push_str(text);
        if let Some(bg) = background {
            self.lyric_lines.push_str(&format!(" [bg:{}]", bg));
        }
        self.lyric_lines.push('\n');
        self
    }

    pub(crate) fn line_words(
        mut self,
        start_ms: i64,
        end_ms: i64,
        agent: Option<&str>,
        words: &[MlxWord],
        background_words: Option<&[MlxWord]>,
        is_background: bool,
    ) -> Self {
        if words.is_empty() {
            return self;
        }
        self.lyric_lines.push_str(&header(start_ms, end_ms, agent));
        if is_background {
            self.lyric_lines.push_str("{bg}");
        }
        append_words(&mut self.lyric_lines, words);
        if let Some(bg) = background_words {
            if !bg.is_empty() {
                self.lyric_lines.push_str(" [bg:");
                append_words(&mut self.lyric_lines, bg);
                self.lyric_lines.push(']');
            }
        }
        self.lyric_lines.push('\n');
        self
    }

    pub(crate) fn roman_line_text(mut self, start_ms: i64, text: &str) -> Self {
        self.has_roman = true;
        self.roman_lines.push_str(&ts(start_ms, None));
        self.roman_lines.push_str(text);
        self.roman_lines.push('\n');
        self
    }

    pub(crate) fn roman_line_bg(
        mut self,
        start_ms: i64,
        end_ms: i64,
        text: &str,
        agent: Option<&str>,
        background: Option<&str>,
    ) -> Self {
        self.has_roman = true;
        self.roman_lines.push_str(&header(start_ms, end_ms, agent));
        self.roman_lines.push_str(text);
        if let Some(bg) = background {
            self.roman_lines.push_str(&format!(" [bg:{}]", bg));
        }
        self.roman_lines.push('\n');
        self
    }

    pub(crate) fn roman_line_words(
        mut self,
        start_ms: i64,
        end_ms: i64,
        agent: Option<&str>,
        words: &[MlxWord],
        background_words: Option<&[MlxWord]>,
    ) -> Self {
        if words.is_empty() {
            return self;
        }
        self.has_roman = true;
        self.roman_lines.push_str(&header(start_ms, end_ms, agent));
        append_words(&mut self.roman_lines, words);
        if let Some(bg) = background_words {
            if !bg.is_empty() {
                self.roman_lines.push_str(" [bg:");
                append_words(&mut self.roman_lines, bg);
                self.roman_lines.push(']');
            }
        }
        self.roman_lines.push('\n');
        self
    }

    pub(crate) fn translated_line(
        mut self,
        start_ms: i64,
        text: Option<&str>,
        background: Option<&str>,
    ) -> Self {
        self.translated_lines.push_str(&ts(start_ms, None));
        self.translated_lines.push_str(text.unwrap_or(""));
        if let Some(bg) = background {
            if !bg.trim().is_empty() {
                self.translated_lines.push_str(&format!(" [bg:{}]", bg));
            }
        }
        self.translated_lines.push('\n');
        self.has_translations = self.has_translations
            || text.is_some_and(|t| !t.trim().is_empty())
            || background.is_some_and(|t| !t.trim().is_empty());
        self
    }

    pub(crate) fn build(&self) -> String {
        let mut out = String::new();
        out.push_str("[meta]\n");
        out.push_str(&self.meta_lines);
        out.push_str("\n[song]\n");
        out.push_str(&self.song_lines);
        out.push('\n');
        if !self.agent_lines.is_empty() {
            out.push_str("[agents]\n");
            out.push_str(&self.agent_lines);
            out.push('\n');
        }
        out.push_str("[lyrics]\n");
        out.push_str(&self.lyric_lines);
        if self.has_roman || !self.roman_lines.is_empty() {
            out.push_str("\n[romanLyrics]\n");
            out.push_str(&self.roman_lines);
        }
        if self.has_translations {
            out.push_str("\n[translatedLyrics]\n");
            out.push_str(&self.translated_lines);
        }
        out
    }
}

fn append_words(target: &mut String, words: &[MlxWord]) {
    let mut last_emitted: Option<i64> = None;
    for w in words {
        if last_emitted != Some(w.start_ms) {
            target.push_str(&wts(w.start_ms));
        }
        target.push_str(&w.text);
        if w.has_trailing_space {
            target.push(' ');
        }
        target.push_str(&wts(w.end_ms));
        last_emitted = Some(w.end_ms);
    }
}

fn now_iso() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        y,
        m,
        d,
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

static SECTION_HEADER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\[([a-zA-Z_]+)\]$").unwrap());
static LINE_HEADER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[(\d+:\d{2}(?:[.:]\d{1,3})?)(?:~(\d+:\d{2}(?:[.:]\d{1,3})?))?(?:\|([^\]|]+))?\]").unwrap());
static PART_TAG_I: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\[(?:part|songpart):?(?:(\d+:\d{2}[.:]\d{2,3})(?:~(\d+:\d{2}[.:]\d{2,3}))?)?\]\s*(.*)$")
        .unwrap()
});
static WORD_TS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<(\d+):(\d{2})(?:[.:](\d{1,3}))?>").unwrap());
static INLINE_BG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*\[bg:(.*)\]$").unwrap());
static LEGACY_AGENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{agent:([^}]+)\}").unwrap());
static LEGACY_PREFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(v\d+|bg):\s*").unwrap());
static LRC_METADATA: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\[(?:ar|al|ti|au|by|re|ve|length|offset):.*\]$").unwrap()
});
static LRC_OFFSET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^[ \t]*\[offset:[ \t]*([+-]?\d+)[ \t]*][ \t]*\r?$").unwrap()
});

fn section_name(trimmed: &str) -> Option<String> {
    SECTION_HEADER
        .captures(trimmed)
        .map(|c| c[1].to_ascii_lowercase())
}

fn is_section(name: &str) -> bool {
    matches!(
        name,
        "meta"
            | "song"
            | "agents"
            | "agentcolors"
            | "lyrics"
            | "romanlyrics"
            | "roman_lyrics"
            | "translatedlyrics"
            | "translated_lyrics"
            | "colors"
            | "songparts"
            | "song_parts"
    )
}

pub(crate) fn lrc_offset_ms(text: &str) -> i64 {
    LRC_OFFSET
        .captures_iter(text)
        .last()
        .and_then(|c| c[1].parse::<i64>().ok())
        .unwrap_or(0)
}

pub(crate) fn is_mlx_format(text: &str) -> bool {
    if text.chars().count() > MAX_DOCUMENT_CHARS {
        return false;
    }
    let trimmed = text.trim_start();
    let has_header = trimmed.starts_with('{')
        || trimmed.starts_with("[meta]")
        || text
            .lines()
            .any(|l| l.trim().eq_ignore_ascii_case("[lyrics]"));
    has_header && parse_mlx_document(text).lines.iter().any(|l| !l.text.trim().is_empty())
}

pub(crate) fn parse_mlx_lines(text: &str) -> Vec<LyricLine> {
    parse_mlx_document(text).to_lines()
}

pub(crate) fn parse_mlx_without_lrc_offset(text: &str) -> MlxDocument {
    parse_mlx_inner(text, false)
}

pub(crate) fn parse_mlx_document(text: &str) -> MlxDocument {
    parse_mlx_inner(text, true)
}

fn parse_mlx_inner(text: &str, apply_lrc_offset: bool) -> MlxDocument {
    if text.chars().count() > MAX_DOCUMENT_CHARS {
        return MlxDocument::default();
    }
    if text.trim_start().starts_with('{') {
        return parse_mlx_json(text)
            .map(with_validated_romanization)
            .unwrap_or_default();
    }
    if !is_within_budget(text) {
        return MlxDocument::default();
    }
    let cleaned = text.replace("&#x27;", "'");
    let mut sections: HashMap<String, Vec<String>> = HashMap::new();
    sections.insert("lyrics".to_string(), Vec::new());
    let mut current = "lyrics".to_string();
    for raw in cleaned.lines() {
        let trimmed = raw.trim();
        if let Some(sec) = section_name(trimmed) {
            if is_section(&sec) {
                current = sec.clone();
                sections.entry(current.clone()).or_default();
            } else {
                if !current.is_empty() {
                    sections.entry(current.clone()).or_default().push(raw.to_string());
                }
            }
        } else if !current.is_empty() {
            sections
                .entry(current.clone())
                .or_default()
                .push(raw.to_string());
        }
    }
    let agent_colors = parse_key_value(sections.get("agentcolors").map(Vec::as_slice).unwrap_or(&[]));
    let agents = parse_agents(
        sections.get("agents").map(Vec::as_slice).unwrap_or(&[]),
        agent_colors,
    );
    let mut parsed_song_parts = Vec::new();
    let main_lines = parse_lyrics_section(
        sections.get("lyrics").map(Vec::as_slice).unwrap_or(&[]),
        Some(&mut parsed_song_parts),
    );
    let external_song_parts = parse_song_parts(
        sections
            .get("songparts")
            .or_else(|| sections.get("song_parts"))
            .map(Vec::as_slice)
            .unwrap_or(&[]),
    );
    let combined_parts = if !parsed_song_parts.is_empty() {
        parsed_song_parts
    } else {
        external_song_parts
    };
    let mut lines_with_parts = if !combined_parts.is_empty()
        && main_lines.iter().any(|e| e.song_part.is_none())
    {
        main_lines
            .into_iter()
            .map(|mut e| {
                if e.song_part.is_none() {
                    let matching = combined_parts
                        .iter()
                        .find(|p| {
                            p.end_ms
                                .is_some_and(|end| e.time >= p.start_ms && e.time <= end)
                        })
                        .or_else(|| {
                            combined_parts
                                .iter()
                                .rev()
                                .find(|p| p.start_ms <= e.time)
                        });
                    e.song_part = matching.map(|p| p.name.clone());
                }
                e
            })
            .collect()
    } else {
        main_lines
    };
    let _ = &mut lines_with_parts;
    let resolved_parts: Vec<MlxDocPart> = combined_parts
        .iter()
        .map(|part| {
            if part.start_ms == 0 && part.end_ms.is_none() {
                let matching: Vec<&Entry> = lines_with_parts
                    .iter()
                    .filter(|l| l.song_part.as_deref() == Some(part.name.as_str()))
                    .collect();
                if !matching.is_empty() {
                    let min_time = matching.iter().map(|l| l.time).min().unwrap_or(0);
                    let max_time = matching.iter().map(|l| l.end_time.unwrap_or(l.time)).max();
                    MlxDocPart {
                        name: part.name.clone(),
                        start_ms: min_time,
                        end_ms: max_time,
                    }
                } else {
                    part.clone()
                }
            } else {
                part.clone()
            }
        })
        .collect();
    let roman_section = sections
        .get("romanlyrics")
        .or_else(|| sections.get("roman_lyrics"));
    let romanized_lines = if let Some(rs) = roman_section {
        if !rs.is_empty() {
            let aux = parse_lyrics_section(rs, None);
            let matches = match_auxiliary_lyrics(&lines_with_parts, &aux);
            lines_with_parts
                .iter()
                .enumerate()
                .map(|(i, entry)| {
                    if let Some(m) = matches[i].as_ref() {
                        let mut e = entry.clone();
                        e.romanized_text = Some(m.text.clone()).filter(|t| !t.trim().is_empty());
                        e.romanized_words = m.words.clone();
                        e
                    } else {
                        entry.clone()
                    }
                })
                .collect()
        } else {
            lines_with_parts
        }
    } else {
        lines_with_parts
    };
    let song = parse_song(sections.get("song").map(Vec::as_slice).unwrap_or(&[]));
    let translation_matches = match song.translation_language.as_deref() {
        Some(lang) => translation_language_matches(lang, &translation_target_language()),
        None => true,
    };
    let translated_section = if translation_matches {
        sections
            .get("translatedlyrics")
            .or_else(|| sections.get("translated_lyrics"))
            .filter(|v| !v.is_empty())
    } else {
        None
    };
    let final_lines = if let Some(ts) = translated_section {
        let aux = parse_lyrics_section(ts, None);
        let matches = match_auxiliary_lyrics(&romanized_lines, &aux);
        romanized_lines
            .iter()
            .enumerate()
            .map(|(i, entry)| {
                let mut e = entry.clone();
                if let Some(m) = matches[i].as_ref() {
                    e.translated_text = Some(m.text.clone()).filter(|t| !t.trim().is_empty());
                    e.background_translated_text = m
                        .background_text
                        .clone()
                        .filter(|t| !t.trim().is_empty());
                }
                e
            })
            .collect()
    } else {
        romanized_lines
    };
    let mut doc_agents = agents.clone();
    for line in &final_lines {
        if let Some(agent) = &line.agent {
            if !doc_agents.contains_key(agent) {
                let kind = if agent == "v1000" || agent.starts_with('g') {
                    "group"
                } else if agent == "v2000" || agent.starts_with('o') {
                    "other"
                } else {
                    "person"
                };
                doc_agents.insert(agent.clone(), kind.to_string());
            }
        }
    }
    let colors = parse_colors(sections.get("colors").map(Vec::as_slice).unwrap_or(&[]));
    let mut doc = MlxDocument {
        meta: parse_meta(sections.get("meta").map(Vec::as_slice).unwrap_or(&[])),
        song,
        agents: doc_agents,
        lines: final_lines,
        song_parts: resolved_parts,
        colors,
    };
    if apply_lrc_offset {
        doc = with_lrc_offset(doc, lrc_offset_ms(text));
    }
    with_validated_romanization(doc)
}

fn with_lrc_offset(mut doc: MlxDocument, offset_ms: i64) -> MlxDocument {
    if offset_ms == 0 {
        return doc;
    }
    let shift = |t: i64| -> i64 {
        let clamped = offset_ms.max(-t).min(i64::MAX - t);
        t + clamped
    };
    let shift_words = |words: &Vec<WordTs>| -> Vec<WordTs> {
        words
            .iter()
            .map(|w| WordTs {
                start: (w.start + offset_ms as f64 / 1000.0).max(0.0),
                end: (w.end + offset_ms as f64 / 1000.0).max(0.0),
                ..w.clone()
            })
            .collect()
    };
    doc.lines = doc
        .lines
        .iter()
        .map(|line| {
            if line.end_time.is_none()
                && line.words.as_ref().map(Vec::is_empty).unwrap_or(true)
                && line.time == 0
            {
                line.clone()
            } else {
                Entry {
                    time: shift(line.time),
                    end_time: line.end_time.map(shift),
                    words: line.words.as_ref().map(shift_words),
                    romanized_words: line.romanized_words.as_ref().map(shift_words),
                    ..line.clone()
                }
            }
        })
        .collect();
    doc.song_parts = doc
        .song_parts
        .iter()
        .map(|p| MlxDocPart {
            name: p.name.clone(),
            start_ms: shift(p.start_ms),
            end_ms: p.end_ms.map(shift),
        })
        .collect();
    doc
}

fn is_within_budget(text: &str) -> bool {
    let mut lines = 1usize;
    let mut line_chars = 0usize;
    let mut markers = 0usize;
    for ch in text.chars() {
        match ch {
            '\n' => {
                lines += 1;
                line_chars = 0;
                if lines > MAX_MLX_LINES {
                    return false;
                }
            }
            '<' => {
                markers += 1;
                line_chars += 1;
                if markers > MAX_MLX_WORD_MARKERS || line_chars > MAX_MLX_LINE_CHARS {
                    return false;
                }
            }
            _ => {
                line_chars += 1;
                if line_chars > MAX_MLX_LINE_CHARS {
                    return false;
                }
            }
        }
    }
    true
}

fn parse_key_value(lines: &[String]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for raw in lines {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") {
            continue;
        }
        let Some(eq) = trimmed.find('=') else {
            continue;
        };
        if eq == 0 {
            continue;
        }
        out.insert(trimmed[..eq].trim().to_string(), trimmed[eq + 1..].to_string());
    }
    out
}

fn parse_meta(lines: &[String]) -> MlxMeta {
    let kv = parse_key_value(lines);
    MlxMeta {
        version: kv
            .get("mlx_version")
            .cloned()
            .unwrap_or_else(|| "1.0".to_string()),
        lyric_source: kv.get("lyric_source").filter(|v| !v.trim().is_empty()).cloned(),
        last_fetched: kv.get("last_fetched").filter(|v| !v.trim().is_empty()).cloned(),
        ignore_retiming: kv
            .get("ignore_retiming")
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("true")),
        provider: kv.get("provider").filter(|v| !v.trim().is_empty()).cloned(),
        subprovider: kv.get("subprovider").filter(|v| !v.trim().is_empty()).cloned(),
        source_format: kv.get("source_format").filter(|v| !v.trim().is_empty()).cloned(),
        sync_type: kv.get("sync_type").filter(|v| !v.trim().is_empty()).cloned(),
        source_id: kv.get("source_id").filter(|v| !v.trim().is_empty()).cloned(),
        curator: kv.get("curator").filter(|v| !v.trim().is_empty()).cloned(),
        lyrics_curator: kv
            .get("lyrics_curator")
            .filter(|v| !v.trim().is_empty())
            .cloned(),
        lyrics_curator_id: kv
            .get("lyrics_curator_id")
            .filter(|v| !v.trim().is_empty())
            .cloned(),
        copyright: kv.get("copyright").filter(|v| !v.trim().is_empty()).cloned(),
    }
}

fn parse_song(lines: &[String]) -> MlxSong {
    let kv = parse_key_value(lines);
    let mut songwriters = Vec::new();
    if let Some(v) = kv.get("songwriters").or_else(|| kv.get("song_writers")) {
        if !v.trim().is_empty() {
            for w in v.split(',').map(str::trim).filter(|w| !w.is_empty()) {
                songwriters.push(w.to_string());
            }
        }
    }
    for raw in lines {
        let trimmed = raw.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("songwriter=") || lower.starts_with("song_writer=") {
            if let Some(idx) = trimmed.find('=') {
                let value = trimmed[idx + 1..].trim();
                if !value.is_empty() && !songwriters.iter().any(|w| w == value) {
                    songwriters.push(value.to_string());
                }
            }
        }
    }
    MlxSong {
        title: kv.get("title").filter(|v| !v.trim().is_empty()).cloned(),
        artist: kv.get("artist").filter(|v| !v.trim().is_empty()).cloned(),
        youtube_id: kv.get("youtube_id").filter(|v| !v.trim().is_empty()).cloned(),
        songwriters,
        album: kv.get("album").filter(|v| !v.trim().is_empty()).cloned(),
        duration_ms: kv.get("duration_ms").and_then(|v| v.trim().parse().ok()),
        isrc: kv.get("isrc").filter(|v| !v.trim().is_empty()).cloned(),
        platform_id: kv.get("platform_id").filter(|v| !v.trim().is_empty()).cloned(),
        language: kv.get("language").filter(|v| !v.trim().is_empty()).cloned(),
        romanization_language: kv
            .get("romanization_language")
            .filter(|v| !v.trim().is_empty())
            .cloned(),
        translation_language: kv
            .get("translation_language")
            .filter(|v| !v.trim().is_empty())
            .cloned(),
    }
}

fn parse_colors(lines: &[String]) -> Option<HashMap<String, String>> {
    let kv = parse_key_value(lines);
    let mut out = HashMap::new();
    for key in ["background", "text", "highlight"] {
        if let Some(v) = kv.get(key) {
            if !v.trim().is_empty() {
                out.insert(key.to_string(), v.clone());
            }
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn parse_agents(lines: &[String], colors: HashMap<String, String>) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for raw in lines {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") {
            continue;
        }
        let Some(eq) = trimmed.find('=') else { continue };
        if eq == 0 {
            continue;
        }
        let id = trimmed[..eq].trim().to_string();
        let value = trimmed[eq + 1..].trim();
        let mut parts = value.splitn(2, ',');
        let kind = parts.next().unwrap_or("").trim().to_ascii_lowercase();
        let name = parts
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let mut info = kind;
        if let Some(n) = name {
            info.push(',');
            info.push_str(&n);
        }
        if let Some(c) = colors.get(&id) {
            if !c.trim().is_empty() {
                info.push(',');
                info.push_str(c);
            }
        }
        out.insert(id, info);
    }
    out
}

fn parse_song_parts(lines: &[String]) -> Vec<MlxDocPart> {
    let mut parts = Vec::new();
    for raw in lines {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") {
            continue;
        }
        if let Some(m) = LINE_HEADER.find(trimmed) {
            if m.start() == 0 {
                let caps = LINE_HEADER.captures(trimmed).unwrap();
                let start = ts_to_ms(&caps[1]);
                let end = caps.get(2).filter(|g| !g.as_str().is_empty()).map(|g| ts_to_ms(g.as_str()));
                let name = trimmed[m.end()..].trim();
                if !name.is_empty() {
                    parts.push(MlxDocPart {
                        name: name.to_string(),
                        start_ms: start,
                        end_ms: end,
                    });
                }
                continue;
            }
        }
        if let Some(eq) = trimmed.find('=') {
            let name = trimmed[..eq].trim();
            let timing = trimmed[eq + 1..].trim();
            if let Some(tilde) = timing.find('~') {
                parts.push(MlxDocPart {
                    name: name.to_string(),
                    start_ms: ts_to_ms(timing[..tilde].trim()),
                    end_ms: Some(ts_to_ms(timing[tilde + 1..].trim())),
                });
            } else {
                parts.push(MlxDocPart {
                    name: name.to_string(),
                    start_ms: ts_to_ms(timing),
                    end_ms: None,
                });
            }
        }
    }
    parts
}

pub(crate) fn ts_to_ms(ts: &str) -> i64 {
    let normalized = ts.trim();
    let Some(colon) = normalized.find(':') else {
        return 0;
    };
    let min = normalized[..colon].parse::<i64>().unwrap_or(0);
    let rest = &normalized[colon + 1..];
    let ms_dot = rest.rfind('.');
    let ms_colon = rest.rfind(':');
    let ms_sep = ms_dot.max(ms_colon);
    let (sec, ms_str) = match ms_sep {
        Some(sep) if sep > 0 => (
            rest[..sep].parse::<i64>().unwrap_or(0),
            if sep + 1 < rest.len() { &rest[sep + 1..] } else { "0" },
        ),
        _ => (rest.parse::<i64>().unwrap_or(0), "0"),
    };
    let ms = ms_str.parse::<i64>().unwrap_or(0);
    let ms_norm = match ms_str.len() {
        1 => ms * 100,
        2 => ms * 10,
        _ => ms,
    };
    min * 60_000 + sec * 1_000 + ms_norm
}

fn groups_to_ms(min: &str, sec: &str, frac: &str) -> i64 {
    let m = min.parse::<i64>().unwrap_or(0);
    let s = sec.parse::<i64>().unwrap_or(0);
    let raw = frac.parse::<i64>().unwrap_or(0);
    let ms = match frac.len() {
        1 => raw * 100,
        2 => raw * 10,
        _ => raw,
    };
    m * 60_000 + s * 1_000 + ms
}

fn match_auxiliary_lyrics(main: &[Entry], aux: &[Entry]) -> Vec<Option<Entry>> {
    let mut by_time: HashMap<i64, Vec<usize>> = HashMap::new();
    for (i, e) in aux.iter().enumerate() {
        by_time.entry(e.time).or_default().push(i);
    }
    let mut reserved = vec![false; aux.len()];
    let mut exact: Vec<Option<usize>> = Vec::with_capacity(main.len());
    let mut queues: HashMap<i64, Vec<usize>> = by_time
        .iter()
        .map(|(k, v)| (*k, v.clone()))
        .collect();
    for line in main {
        let pos = queues.get_mut(&line.time).and_then(|q| {
            if q.is_empty() {
                None
            } else {
                Some(q.remove(0))
            }
        });
        if let Some(idx) = pos {
            reserved[idx] = true;
        }
        exact.push(pos);
    }
    main.iter()
        .enumerate()
        .map(|(i, line)| {
            let pos = exact[i].or_else(|| {
                if i < aux.len() && !reserved[i] && !by_time.contains_key(&line.time) {
                    Some(i)
                } else {
                    None
                }
            });
            pos.and_then(|p| aux.get(p).cloned())
        })
        .collect()
}

fn translation_target_language() -> String {
    std::env::var("LC_ALL")
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var("LANG").ok())
        .unwrap_or_default()
}

fn translation_language_matches(language: &str, target: &str) -> bool {
    if language.trim().is_empty() || target.trim().is_empty() {
        return false;
    }
    let norm = |s: &str| {
        s.replace('_', "-")
            .split('-')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase()
    };
    norm(language) == norm(target)
}

pub(crate) fn contains_japanese_kanji(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(c as u32, 0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0xF900..=0xFAFF | 0x20000..=0x2A6DF | 0x2A700..=0x2B73F | 0x2B740..=0x2B81F | 0x2B820..=0x2CEAF)
    })
}

fn with_validated_romanization(mut doc: MlxDocument) -> MlxDocument {
    let is_lyprio = doc
        .meta
        .provider
        .as_deref()
        .is_some_and(|p| p.eq_ignore_ascii_case("LYPRIO"));
    let is_kugou = doc
        .meta
        .subprovider
        .as_deref()
        .is_some_and(|p| p.eq_ignore_ascii_case("KUGOU"));
    if !is_lyprio || !is_kugou {
        return doc;
    }
    for line in &mut doc.lines {
        let bad_text = line
            .romanized_text
            .as_deref()
            .is_some_and(contains_japanese_kanji);
        let bad_words = line.romanized_words.as_ref().is_some_and(|ws| {
            ws.iter().any(|w| contains_japanese_kanji(&w.text))
        });
        if bad_text || bad_words {
            line.romanized_text = None;
            line.romanized_words = None;
        }
    }
    doc
}

pub(crate) fn mlx_song_artist_without_offset(text: &str) -> Option<String> {
    parse_mlx_without_lrc_offset(text).song.artist
}

fn parse_lyrics_section(lines: &[String], mut out_parts: Option<&mut Vec<MlxDocPart>>) -> Vec<Entry> {
    let mut joined: Vec<String> = Vec::new();
    for line in lines {
        let previous = joined.last().map(|s| s.trim().to_string());
        if let Some(prev) = previous {
            let is_header = LINE_HEADER.find(&prev).is_some_and(|m| m.start() == 0 && m.end() == prev.len());
            let trimmed_line = line.trim_start();
            let starts_word = WORD_TS
                .find_at(trimmed_line, 0)
                .is_some_and(|m| m.start() == 0);
            if is_header && starts_word {
                if let Some(last) = joined.last_mut() {
                    *last = format!("{}{}", prev, trimmed_line);
                }
                continue;
            }
        }
        joined.push(line.clone());
    }
    let mut line_starts: Vec<i64> = Vec::new();
    for line in &joined {
        for m in LINE_HEADER.captures_iter(line) {
            let ms = ts_to_ms(&m[1]);
            if !line_starts.contains(&ms) {
                line_starts.push(ms);
            }
        }
    }
    line_starts.sort_unstable();
    let mut result: Vec<Entry> = Vec::new();
    let mut current_song_part: Option<String> = None;
    let mut last_agent: Option<String> = None;
    let mut preceding_lines: Vec<usize> = Vec::new();

    for raw_line in &joined {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") {
            continue;
        }
        if LRC_METADATA.is_match(trimmed) {
            preceding_lines.clear();
            continue;
        }
        if trimmed.starts_with('<') && trimmed.ends_with('>') && !WORD_TS.is_match(trimmed) {
            let inner = &trimmed[1..trimmed.len() - 1];
            let words = parse_legacy_words(inner);
            if !words.is_empty() {
                for &idx in &preceding_lines {
                    let entry = &mut result[idx];
                    let bg = entry.is_background;
                    entry.words = Some(
                        words
                            .iter()
                            .map(|w| WordTs {
                                is_background: bg,
                                ..w.clone()
                            })
                            .collect(),
                    );
                    let max_end = words
                        .iter()
                        .map(|w| w.end)
                        .fold(f64::NEG_INFINITY, f64::max);
                    entry.end_time = Some((max_end * 1000.0) as i64);
                }
            }
            preceding_lines.clear();
            continue;
        }
        preceding_lines.clear();

        if let Some(caps) = PART_TAG_I.captures(trimmed) {
            if caps.get(0).is_some_and(|m| m.start() == 0 && m.end() == trimmed.len()) {
                let start_str = caps.get(1).map(|g| g.as_str()).unwrap_or("");
                let end_str = caps.get(2).map(|g| g.as_str()).unwrap_or("");
                let name = caps.get(3).map(|g| g.as_str().trim()).unwrap_or("");
                if !name.is_empty() {
                    current_song_part = Some(name.to_string());
                    let start_ms = if !start_str.is_empty() {
                        ts_to_ms(start_str)
                    } else {
                        0
                    };
                    let end_ms = if !end_str.is_empty() {
                        Some(ts_to_ms(end_str))
                    } else {
                        None
                    };
                    if let Some(parts) = out_parts.as_deref_mut() {
                        parts.push(MlxDocPart {
                            name: name.to_string(),
                            start_ms,
                            end_ms,
                        });
                    }
                }
                continue;
            }
        }

        let mut headers: Vec<(i64, Option<i64>, Option<String>)> = Vec::new();
        let mut content_start = 0usize;
        loop {
            let Some(found) = LINE_HEADER.captures_at(trimmed, content_start) else {
                break;
            };
            let Some(full) = found.get(0) else { break };
            if full.start() != content_start {
                break;
            }
            let start_ms = ts_to_ms(&found[1]);
            let end_ms = found
                .get(2)
                .filter(|g| !g.as_str().is_empty())
                .map(|g| ts_to_ms(g.as_str()));
            let agent = found
                .get(3)
                .map(|g| g.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string);
            headers.push((start_ms, end_ms, agent));
            content_start = full.end();
            while content_start < trimmed.len() {
                let ch = trimmed[content_start..].chars().next().unwrap();
                if ch.is_whitespace() {
                    content_start += ch.len_utf8();
                } else {
                    break;
                }
            }
        }
        let header_match = headers.first().cloned();
        let start_ms = header_match.as_ref().map(|h| h.0).unwrap_or(0);
        let end_ms = header_match.as_ref().and_then(|h| h.1);
        let mut after_header = trimmed
            .get(content_start..)
            .unwrap_or("")
            .trim_start()
            .to_string();
        let legacy_agent = LEGACY_AGENT
            .captures(&after_header)
            .and_then(|c| c.get(1))
            .map(|g| g.as_str().to_string());
        if legacy_agent.is_some() {
            after_header = LEGACY_AGENT.replace_all(&after_header, "").to_string();
        }
        let prefix_start = WORD_TS
            .find_at(&after_header, 0)
            .filter(|m| m.start() == 0)
            .map(|m| m.end())
            .unwrap_or(0);
        let (prefix_agent, prefix_len) = if prefix_start <= after_header.len() {
            let tail = &after_header[prefix_start..];
            match LEGACY_PREFIX.captures(tail) {
                Some(c) => {
                    let ag = c.get(1).map(|g| g.as_str().to_string());
                    let len = c.get(0).map(|m| m.as_str().len()).unwrap_or(0);
                    (ag, Some(len))
                }
                None => (None, None),
            }
        } else {
            (None, None)
        };
        if let Some(len) = prefix_len {
            if prefix_start + len <= after_header.len() {
                after_header.replace_range(prefix_start..prefix_start + len, "");
            }
        }
        let standalone_background = headers.is_empty()
            && after_header.starts_with("[bg:")
            && after_header.ends_with(']');
        let is_background = after_header.contains("{bg}")
            || legacy_agent.as_deref() == Some("bg")
            || prefix_agent.as_deref() == Some("bg")
            || standalone_background;
        after_header = after_header.replace("{bg}", "");
        if standalone_background {
            after_header = after_header
                .strip_prefix("[bg:")
                .unwrap_or(&after_header)
                .strip_suffix(']')
                .unwrap_or(&after_header)
                .to_string();
        }
        let agent_id = header_match
            .as_ref()
            .and_then(|h| h.2.clone())
            .or_else(|| {
                legacy_agent
                    .clone()
                    .filter(|a| a != "bg")
            })
            .or_else(|| {
                prefix_agent
                    .clone()
                    .filter(|a| a != "bg")
            })
            .or_else(|| {
                if is_background {
                    last_agent.clone()
                } else {
                    None
                }
            });
        if !is_background {
            if let Some(a) = &agent_id {
                last_agent = Some(a.clone());
            }
        }
        let (main_content, bg_content) = if let Some(caps) = INLINE_BG.captures(&after_header) {
            let full = caps.get(0).unwrap();
            let main = after_header[..full.start()].to_string();
            let bg = caps.get(1).map(|g| g.as_str().to_string());
            (main, bg)
        } else {
            (after_header.clone(), None)
        };
        let next_start = match line_starts.binary_search(&start_ms) {
            Ok(idx) => line_starts.get(idx + 1).copied(),
            Err(insertion) => {
                if insertion == 0 {
                    line_starts.first().copied()
                } else {
                    None
                }
            }
        };
        let word_end = end_ms.or(next_start);
        let explicit_start = header_match.as_ref().map(|_| start_ms);
        let (main_text, main_words) = parse_content(&main_content, explicit_start, word_end);
        let bg_words: Option<Vec<WordTs>> = bg_content.as_deref().and_then(|bg| {
            if bg.trim().is_empty() {
                None
            } else {
                parse_content(bg, explicit_start, word_end).1.map(|ws| {
                    ws.into_iter()
                        .map(|w| WordTs {
                            is_background: true,
                            ..w
                        })
                        .collect()
                })
            }
        });
        let all_words: Option<Vec<WordTs>> = match (main_words.clone(), bg_words.clone()) {
            (Some(mut m), Some(b)) => {
                m.extend(b);
                Some(m)
            }
            (Some(m), None) => Some(m),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let first_index = result.len();
        let header_options: Vec<Option<(i64, Option<i64>, Option<String>)>> = if headers.is_empty() {
            vec![None]
        } else {
            headers.into_iter().map(Some).collect()
        };
        for header in header_options {
            let time = header
                .as_ref()
                .map(|h| h.0)
                .or_else(|| {
                    main_words
                        .as_ref()
                        .and_then(|w| w.first())
                        .map(|w| (w.start * 1000.0) as i64)
                })
                .unwrap_or(start_ms);
            let end_time = header.as_ref().and_then(|h| h.1).or(end_ms);
            result.push(Entry {
                time,
                text: main_text.clone(),
                words: all_words.clone(),
                agent: agent_id.clone(),
                end_time,
                is_background,
                translated_text: None,
                romanized_text: None,
                romanized_words: None,
                song_part: current_song_part.clone(),
                background_text: bg_content
                    .as_deref()
                    .map(|c| parse_content(c, explicit_start, end_ms).0),
                background_translated_text: None,
            });
        }
        preceding_lines = (first_index..result.len()).collect();
    }

    let mut sorted = result;
    sorted.sort_by_key(|e| e.time);
    sorted
}

fn parse_legacy_words(content: &str) -> Vec<WordTs> {
    let segments: Vec<&str> = content.split('|').collect();
    let mut out = Vec::new();
    for (index, segment) in segments.iter().enumerate() {
        let Some(end_sep) = segment.rfind(':') else {
            continue;
        };
        let Some(start_sep) = segment[..end_sep].rfind(':') else {
            continue;
        };
        if end_sep <= start_sep {
            continue;
        }
        let start: f64 = match segment[start_sep + 1..end_sep].parse() {
            Ok(v) => v,
            Err(_) => continue,
        };
        let end: f64 = match segment[end_sep + 1..].parse() {
            Ok(v) => v,
            Err(_) => continue,
        };
        if !start.is_finite()
            || !end.is_finite()
            || start < 0.0
            || end < start
            || end >= (i64::MAX as f64) / 1000.0
        {
            continue;
        }
        out.push(WordTs {
            text: segment[..start_sep].to_string(),
            start,
            end,
            trailing_space: index < segments.len() - 1,
            is_background: false,
            is_line_timed: false,
        });
    }
    out
}

fn parse_content(
    content: &str,
    line_start_ms: Option<i64>,
    line_end_ms: Option<i64>,
) -> (String, Option<Vec<WordTs>>) {
    let markers: Vec<(usize, usize, i64)> = WORD_TS
        .captures_iter(content)
        .filter_map(|c| {
            let full = c.get(0)?;
            let ms = groups_to_ms(
                &c[1],
                &c[2],
                c.get(3).map(|g| g.as_str()).unwrap_or("0"),
            );
            Some((full.start(), full.end(), ms))
        })
        .collect();
    if markers.is_empty() {
        return (content.trim().to_string(), None);
    }
    let mut words: Vec<WordTs> = Vec::new();
    let mut text_buf = String::new();
    let first_start = markers[0].0;
    let mut pending_text: Option<String> = {
        let prefix = &content[..first_start];
        if prefix.chars().any(|c| !c.is_whitespace()) {
            Some(prefix.to_string())
        } else {
            None
        }
    };
    if let Some(p) = &pending_text {
        text_buf.push_str(p);
    }
    let mut pending_start_ms: i64 = 0;

    let flush = |pending: &mut Option<String>,
                 words: &mut Vec<WordTs>,
                 start_ms: i64,
                 end_ms: i64| {
        let Some(raw) = pending.take() else { return };
        if raw.is_empty() {
            return;
        }
        let has_space = raw.ends_with(' ');
        let text = if has_space {
            raw[..raw.len() - 1].to_string()
        } else {
            raw
        };
        words.push(WordTs {
            text,
            start: start_ms as f64 / 1000.0,
            end: end_ms as f64 / 1000.0,
            trailing_space: has_space,
            is_background: false,
            is_line_timed: false,
        });
    };

    for i in 0..markers.len() {
        let (seg_start_pos, marker_end, marker_ms) = markers[i];
        let _ = seg_start_pos;
        if i == 0 {
            pending_start_ms = line_start_ms
                .map(|ls| ls.min(marker_ms))
                .unwrap_or(marker_ms);
        }
        let seg_start = marker_end;
        let seg_end = if i + 1 < markers.len() {
            markers[i + 1].0
        } else {
            content.len()
        };
        let raw_seg = &content[seg_start..seg_end];
        text_buf.push_str(raw_seg);
        if raw_seg.is_empty() {
            flush(&mut pending_text, &mut words, pending_start_ms, marker_ms);
            continue;
        }
        flush(&mut pending_text, &mut words, pending_start_ms, marker_ms);
        pending_text = Some(raw_seg.to_string());
        pending_start_ms = marker_ms;
    }
    let fallback_end = line_end_ms
        .filter(|e| *e > pending_start_ms)
        .unwrap_or(pending_start_ms + 500);
    flush(&mut pending_text, &mut words, pending_start_ms, fallback_end);
    let plain = text_buf.trim().to_string();
    (plain, if words.is_empty() { None } else { Some(words) })
}

fn json_str<'a>(obj: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>, ()> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        _ => Err(()),
    }
}

fn json_req_str<'a>(obj: &'a Map<String, Value>, key: &str, default: &'a str) -> Result<&'a str, ()> {
    match obj.get(key) {
        None => Ok(default),
        Some(Value::String(s)) => Ok(s.as_str()),
        _ => Err(()),
    }
}

fn json_i64_opt(obj: &Map<String, Value>, key: &str) -> Result<Option<i64>, ()> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i64))
            .map(Some)
            .ok_or(()),
        _ => Err(()),
    }
}

fn json_bool(obj: &Map<String, Value>, key: &str, default: bool) -> Result<bool, ()> {
    match obj.get(key) {
        None => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        _ => Err(()),
    }
}

fn json_obj<'a>(obj: &'a Map<String, Value>, key: &str) -> Result<Option<&'a Map<String, Value>>, ()> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(m)) => Ok(Some(m)),
        _ => Err(()),
    }
}

fn json_array<'a>(obj: &'a Map<String, Value>, key: &str) -> Result<&'a [Value], ()> {
    match obj.get(key) {
        None => Ok(&[]),
        Some(Value::Array(a)) => Ok(a),
        _ => Err(()),
    }
}

fn json_words(arr: &[Value], background: bool) -> Result<Vec<WordTs>, ()> {
    let mut out = Vec::new();
    for item in arr {
        let obj = item.as_object().ok_or(())?;
        let text = match obj.get("text") {
            Some(Value::String(s)) => s.clone(),
            _ => return Err(()),
        };
        let line_timed = json_bool(obj, "isLineTimed", false)?;
        let start = json_i64_opt(obj, "startMs")?.ok_or(())?;
        let end = json_i64_opt(obj, "endMs")?.ok_or(())?;
        let trailing = text.ends_with(' ');
        let clean = if trailing {
            text[..text.len() - 1].to_string()
        } else {
            text
        };
        out.push(WordTs {
            text: clean,
            start: start as f64 / 1000.0,
            end: end as f64 / 1000.0,
            trailing_space: trailing,
            is_background: background,
            is_line_timed: line_timed,
        });
    }
    Ok(out)
}

fn parse_mlx_json(text: &str) -> Option<MlxDocument> {
    let root: Value = serde_json::from_str(text).ok()?;
    let root = root.as_object()?;
    let version = match root.get("version") {
        Some(Value::Number(n)) => n.as_i64()?,
        _ => return None,
    };
    if version != 2 {
        return None;
    }
    let lines_arr = root.get("lines")?.as_array()?;
    if lines_arr.is_empty() {
        return None;
    }
    let parts_arr = json_array(root, "parts").ok()?;
    let agents_obj = match root.get("agents") {
        None => None,
        Some(Value::Object(m)) => Some(m),
        _ => return None,
    };
    let agents_len = agents_obj.map(Map::len).unwrap_or(0);
    if lines_arr.len() > MAX_MLX_LINES
        || parts_arr.len() > MAX_MLX_LINES
        || agents_len > MAX_MLX_LINES
    {
        return None;
    }
    let mut word_count = 0usize;
    let mut parsed_lines: Vec<(&Map<String, Value>, Vec<WordTs>, Vec<WordTs>, Vec<WordTs>, Option<String>, Option<i64>, Option<i64>, bool, Option<String>, Option<i64>)> = Vec::new();
    for item in lines_arr {
        let line = item.as_object()?;
        let words_arr = json_array(line, "words").ok()?;
        let bg_words_arr = json_array(line, "backgroundWords").ok()?;
        let roman_words_arr = json_array(line, "romanizedWords").ok()?;
        let text = json_req_str(line, "text", "").ok()?.to_string();
        let bg_text = json_str(line, "backgroundText").ok()?.map(str::to_string);
        let roman_text = json_str(line, "romanizedText").ok()?.map(str::to_string);
        let translated_text = json_str(line, "translatedText").ok()?.map(str::to_string);
        let bg_translated = json_str(line, "backgroundTranslatedText").ok()?.map(str::to_string);
        word_count += words_arr.len() + bg_words_arr.len() + roman_words_arr.len();
        if bg_words_arr.is_empty() && bg_text.as_deref().is_some_and(|t| !t.trim().is_empty()) {
            word_count += 1;
        }
        if word_count > MAX_MLX_WORD_MARKERS {
            return None;
        }
        let mut chars = text.chars().count()
            + bg_text.as_ref().map(|s| s.chars().count()).unwrap_or(0)
            + roman_text.as_ref().map(|s| s.chars().count()).unwrap_or(0)
            + translated_text.as_ref().map(|s| s.chars().count()).unwrap_or(0);
        for arr in [words_arr, bg_words_arr, roman_words_arr] {
            for w in arr {
                chars += w.get("text").and_then(Value::as_str).map(|s| s.chars().count()).unwrap_or(0);
            }
        }
        if chars > MAX_MLX_LINE_CHARS {
            return None;
        }
        let words = json_words(words_arr, false).ok()?;
        let bg_words = json_words(bg_words_arr, true).ok()?;
        let roman_words = json_words(roman_words_arr, false).ok()?;
        let start_ms = json_i64_opt(line, "startMs").ok()?;
        let end_ms = json_i64_opt(line, "endMs").ok()?;
        let background = json_bool(line, "background", false).ok()?;
        let agent = json_str(line, "agent").ok()?.map(str::to_string);
        let part = json_i64_opt(line, "part").ok()?;
        parsed_lines.push((line, words, bg_words, roman_words, translated_text, start_ms, end_ms, background, agent, part));
        let _ = (bg_text, roman_text, bg_translated);
    }
    let mut parts = Vec::new();
    for p in parts_arr {
        let po = p.as_object()?;
        let name = match po.get("name") {
            Some(Value::String(s)) => s.clone(),
            _ => return None,
        };
        let start_ms = json_i64_opt(po, "startMs").ok()?.unwrap_or(0);
        let end_ms = json_i64_opt(po, "endMs").ok()?;
        parts.push(MlxDocPart { name, start_ms, end_ms });
    }
    let mut agents = HashMap::new();
    if let Some(map) = agents_obj {
        for (id, value) in map {
            let obj = value.as_object()?;
            let kind = match obj.get("type") {
                None => "person".to_string(),
                Some(Value::String(s)) => s.clone(),
                _ => return None,
            };
            let mut info = kind;
            if let Some(name) = json_str(obj, "name").ok()?.filter(|s| !s.is_empty()) {
                info.push(',');
                info.push_str(name);
            }
            if let Some(color) = json_str(obj, "color").ok()?.filter(|s| !s.is_empty()) {
                info.push(',');
                info.push_str(color);
            }
            agents.insert(id.clone(), info);
        }
    }
    let source_obj = json_obj(root, "source").ok()?;
    let song_obj = json_obj(root, "song").ok()?;
    let song = parse_json_song(song_obj)?;
    let colors = match root.get("colors") {
        None | Some(Value::Null) => None,
        Some(Value::Object(m)) => {
            let mut c = HashMap::new();
            for key in ["background", "text", "highlight"] {
                if let Some(Value::String(s)) = m.get(key) {
                    c.insert(key.to_string(), s.clone());
                }
            }
            if c.is_empty() { None } else { Some(c) }
        }
        _ => return None,
    };
    let mut lines = Vec::with_capacity(parsed_lines.len());
    for (line_obj, raw_words, raw_bg_words, raw_roman_words, translated_text, start_ms, end_ms, background, agent, part) in parsed_lines {
        let line_end_ms = if start_ms.is_some() { end_ms } else { None };
        let mut bg_words = raw_bg_words;
        let bg_text = json_str(line_obj, "backgroundText").ok()?.map(str::to_string);
        let bg_translated = json_str(line_obj, "backgroundTranslatedText").ok()?.map(str::to_string);
        let romanized_text = json_str(line_obj, "romanizedText").ok()?.map(str::to_string);
        if bg_words.is_empty() && bg_text.as_deref().is_some_and(|t| !t.trim().is_empty()) {
            let text = bg_text.clone().unwrap_or_default();
            let start = start_ms.unwrap_or(0) as f64 / 1000.0;
            let end = line_end_ms.unwrap_or(start_ms.unwrap_or(0)) as f64 / 1000.0;
            bg_words.push(WordTs::new(text, start, end, false, true, true));
        }
        let mut all_words = raw_words;
        all_words.extend(bg_words.clone());
        let words = if all_words.is_empty() { None } else { Some(all_words.clone()) };
        let raw_line_text = json_req_str(line_obj, "text", "").ok()?.to_string();
        let text = if raw_line_text.trim().is_empty() {
            let joined = line_obj
                .get("words")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|w| w.get("text").and_then(Value::as_str))
                        .collect::<String>()
                })
                .unwrap_or_default();
            if !joined.trim().is_empty() {
                joined
            } else if let Some(bt) = bg_text.as_ref().filter(|t| !t.trim().is_empty()) {
                bt.clone()
            } else {
                line_obj
                    .get("backgroundWords")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|w| w.get("text").and_then(Value::as_str))
                            .collect::<String>()
                    })
                    .unwrap_or_default()
            }
        } else {
            raw_line_text.clone()
        };
        let end_time = line_end_ms;
        let is_background = background
            || (raw_line_text.trim().is_empty()
                && words.as_ref().is_none_or(|_| raw_words_is_empty(line_obj))
                && !bg_words.is_empty());
        let song_part = part.and_then(|i| parts.get(i as usize).map(|p| p.name.clone()));
        lines.push(Entry {
            time: start_ms.unwrap_or(0),
            text,
            words,
            agent,
            end_time,
            is_background,
            translated_text,
            romanized_text,
            romanized_words: if raw_roman_words.is_empty() { None } else { Some(raw_roman_words) },
            song_part,
            background_text: bg_text,
            background_translated_text: bg_translated,
        });
    }
    let meta = MlxMeta {
        version: version.to_string(),
        ignore_retiming: json_bool(root, "ignoreRetiming", false).ok()?,
        lyric_source: source_obj.and_then(|s| json_str(s, "name").ok().flatten()).map(str::to_string),
        last_fetched: source_obj.and_then(|s| json_str(s, "lastFetched").ok().flatten()).map(str::to_string),
        provider: json_str(root, "provider").ok()?.map(str::to_string),
        subprovider: json_str(root, "subprovider").ok()?.map(str::to_string),
        source_format: json_str(root, "sourceFormat").ok()?.map(str::to_string),
        sync_type: json_str(root, "syncType").ok()?.map(str::to_string),
        source_id: source_obj.and_then(|s| json_str(s, "id").ok().flatten()).map(str::to_string),
        curator: source_obj.and_then(|s| json_str(s, "curator").ok().flatten()).map(str::to_string),
        lyrics_curator: source_obj.and_then(|s| json_str(s, "lyricsCurator").ok().flatten()).map(str::to_string),
        lyrics_curator_id: source_obj.and_then(|s| json_str(s, "lyricsCuratorId").ok().flatten()).map(str::to_string),
        copyright: source_obj.and_then(|s| json_str(s, "copyright").ok().flatten()).map(str::to_string),
    };
    Some(MlxDocument {
        meta,
        song,
        agents,
        lines,
        song_parts: parts,
        colors,
    })
}

fn raw_words_is_empty(line: &Map<String, Value>) -> bool {
    line.get("words")
        .and_then(Value::as_array)
        .is_none_or(|a| a.is_empty())
}

fn parse_json_song(obj: Option<&Map<String, Value>>) -> Option<MlxSong> {
    let Some(obj) = obj else {
        return Some(MlxSong::default());
    };
    let songwriters = match obj.get("songwriters") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(a)) => a
            .iter()
            .map(|v| v.as_str().map(str::to_string))
            .collect::<Option<Vec<_>>>()?,
        _ => return None,
    };
    Some(MlxSong {
        title: json_str(obj, "title").ok()?.map(str::to_string),
        artist: json_str(obj, "artist").ok()?.map(str::to_string),
        album: json_str(obj, "album").ok()?.map(str::to_string),
        duration_ms: json_i64_opt(obj, "durationMs").ok()?,
        youtube_id: json_str(obj, "youtubeId").ok()?.map(str::to_string),
        isrc: json_str(obj, "isrc").ok()?.map(str::to_string),
        platform_id: json_str(obj, "platformId").ok()?.map(str::to_string),
        language: json_str(obj, "language").ok()?.map(str::to_string),
        songwriters,
        romanization_language: json_str(obj, "romanizationLanguage").ok()?.map(str::to_string),
        translation_language: json_str(obj, "translationLanguage").ok()?.map(str::to_string),
    })
}

pub(crate) fn remove_lyprio_intro_header(mlx: &str, title: &str, artist: &str) -> String {
    let normalize = |text: &str| {
        text.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    let normalized_title = normalize(title);
    let normalized_artist = normalize(artist);
    if normalized_title.is_empty() || normalized_artist.is_empty() {
        return mlx.to_string();
    }
    let document = parse_mlx_document(mlx);
    let Some(index) = document.lines.iter().position(|l| !l.text.trim().is_empty()) else {
        return mlx.to_string();
    };
    let header = &document.lines[index];
    if header.words.as_ref().is_some_and(|w| !w.is_empty())
        || header.is_background
        || header
            .background_text
            .as_deref()
            .is_some_and(|b| !b.trim().is_empty())
    {
        return mlx.to_string();
    }
    let text = normalize(&header.text);
    let matches = [" - ", " – ", " — "].iter().any(|sep| {
        text == format!("{}{}{}", normalized_title, sep, normalized_artist)
            || text == format!("{}{}{}", normalized_artist, sep, normalized_title)
    });
    if !matches
        || !document
            .lines
            .iter()
            .skip(index + 1)
            .any(|l| !l.text.trim().is_empty())
    {
        return mlx.to_string();
    }
    let remaining: Vec<Entry> = document
        .lines
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != index)
        .map(|(_, e)| e.clone())
        .collect();
    if mlx.trim_start().starts_with('{') {
        let mut root: Value = match serde_json::from_str(mlx) {
            Ok(v) => v,
            Err(_) => return mlx.to_string(),
        };
        if let Some(lines) = root.get_mut("lines").and_then(Value::as_array_mut) {
            if index < lines.len() {
                lines.remove(index);
                return serde_json::to_string(&root).unwrap_or_else(|_| mlx.to_string());
            }
        }
        return mlx.to_string();
    }
    let lines: Vec<&str> = mlx.lines().collect();
    let mut section = "lyrics".to_string();
    let mut main_index: Option<usize> = None;
    let mut auxiliary_indices: Vec<usize> = Vec::new();
    let mut visited: HashSet<String> = HashSet::new();
    let section_header = Regex::new(r"^\[([a-zA-Z_]+)]$").unwrap();
    let lyric_sections = ["lyrics", "romanlyrics", "roman_lyrics", "translatedlyrics", "translated_lyrics"];
    for (line_index, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if let Some(caps) = section_header.captures(trimmed) {
            section = caps[1].to_ascii_lowercase();
            continue;
        }
        if !lyric_sections.contains(&section.as_str()) || visited.contains(&section) {
            continue;
        }
        let parsed = parse_mlx_document(line);
        let Some(entry) = parsed.lines.iter().find(|l| !l.text.trim().is_empty()) else {
            continue;
        };
        visited.insert(section.clone());
        if section == "lyrics" {
            if normalize(&entry.text) != text {
                return mlx.to_string();
            }
            main_index = Some(line_index);
        } else {
            auxiliary_indices.push(line_index);
        }
    }
    let Some(removed_index) = main_index else {
        return mlx.to_string();
    };
    let without = |indices: &[usize]| -> String {
        lines
            .iter()
            .enumerate()
            .filter(|(i, _)| !indices.contains(i))
            .map(|(_, l)| *l)
            .collect::<Vec<_>>()
            .join("\n")
    };
    let cleaned = without(&[removed_index]);
    if parse_mlx_document(&cleaned).lines == remaining {
        return cleaned;
    }
    let mut remove_all = auxiliary_indices;
    remove_all.push(removed_index);
    let aligned = without(&remove_all);
    if parse_mlx_document(&aligned).lines == remaining {
        aligned
    } else {
        mlx.to_string()
    }
}

static LRC_TO_MLX_TIME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[(\d{1,3}):(\d{2})(?:\.(\d{1,3}))?\]").unwrap());

pub(crate) fn lrc_to_mlx(
    lrc: &str,
    title: Option<&str>,
    artist: Option<&str>,
    source: &str,
    source_id: Option<&str>,
) -> Option<String> {
    let mut builder = MlxBuilder::new().meta(source, false, source_id, None, None).song(
        title,
        artist,
        None,
        None,
        None,
    );
    let source_offset = lrc_offset_ms(lrc);
    if source_offset != 0 {
        builder = builder.unsynced_line(&format!("[offset:{}]", source_offset));
    }
    let mut timed: Vec<(i64, String)> = Vec::new();
    let mut plain: Vec<String> = Vec::new();
    for raw in lrc.lines() {
        let line = raw.trim();
        let mut offset = 0usize;
        let mut times: Vec<i64> = Vec::new();
        loop {
            let Some(caps) = LRC_TO_MLX_TIME.captures_at(line, offset) else {
                break;
            };
            let Some(full) = caps.get(0) else { break };
            if full.start() != offset {
                break;
            }
            let minutes = caps[1].parse::<i64>().unwrap_or(0);
            let seconds = caps[2].parse::<i64>().unwrap_or(0);
            let frac = caps.get(3).map(|g| g.as_str()).unwrap_or("");
            let millis = format!("{:0<3}", frac)[..3].parse::<i64>().unwrap_or(0);
            times.push(minutes * 60_000 + seconds * 1_000 + millis);
            offset = full.end();
        }
        let text = line.get(offset..).unwrap_or("").trim();
        if text.is_empty() {
            continue;
        }
        if !times.is_empty() {
            for t in times {
                timed.push((t, text.to_string()));
            }
        } else if !line.starts_with('[') {
            plain.push(line.to_string());
        }
    }
    timed.sort_by_key(|(t, _)| *t);
    for (t, text) in timed {
        builder = builder.line(t, &text, None);
    }
    for text in plain {
        builder = builder.unsynced_line(&text);
    }
    let has_any = !builder.lyric_lines.is_empty();
    if has_any {
        Some(builder.build())
    } else {
        None
    }
}

static UNISON_LRC_TIME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[(\d{1,2}):(\d{2})(?:[.:](\d{1,3}))?]").unwrap());

pub(crate) fn unison_lrc_to_mlx(
    lrc: &str,
    title: &str,
    artist: &str,
    ignore_retiming: bool,
    source_id: Option<&str>,
    curator: Option<&str>,
    curator_id: Option<&str>,
) -> String {
    let mut entries: Vec<(i64, String)> = Vec::new();
    for raw in lrc.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let matches: Vec<_> = UNISON_LRC_TIME.captures_iter(line).collect();
        if matches.is_empty() {
            continue;
        }
        let last_end = matches.last().and_then(|c| c.get(0)).map(|m| m.end()).unwrap_or(0);
        let text = line.get(last_end..).unwrap_or("").trim();
        if text.is_empty() {
            continue;
        }
        for m in matches {
            let min = m[1].parse::<i64>().unwrap_or(0);
            let sec = m[2].parse::<i64>().unwrap_or(0);
            let frac_str = m.get(3).map(|g| g.as_str()).unwrap_or("");
            let frac = match frac_str.len() {
                0 => 0,
                1 => frac_str.parse::<i64>().unwrap_or(0) * 100,
                2 => frac_str.parse::<i64>().unwrap_or(0) * 10,
                _ => frac_str.get(..3).and_then(|s| s.parse().ok()).unwrap_or(0),
            };
            entries.push((min * 60_000 + sec * 1_000 + frac, text.to_string()));
        }
    }
    let mut builder = MlxBuilder::new()
        .meta(
            "Unison",
            ignore_retiming,
            source_id,
            curator,
            curator_id,
        )
        .song(Some(title), Some(artist), None, None, None);
    let offset = lrc_offset_ms(lrc);
    if offset != 0 {
        builder = builder.unsynced_line(&format!("[offset:{}]", offset));
    }
    entries.sort_by_key(|(t, _)| *t);
    for (t, text) in entries {
        builder = builder.line(t, &text, None);
    }
    builder.build()
}

pub(crate) fn unison_plain_to_mlx(
    text: &str,
    title: &str,
    artist: &str,
    ignore_retiming: bool,
    source_id: Option<&str>,
    curator: Option<&str>,
    curator_id: Option<&str>,
) -> String {
    let mut builder = MlxBuilder::new()
        .meta(
            "Unison",
            ignore_retiming,
            source_id,
            curator,
            curator_id,
        )
        .song(Some(title), Some(artist), None, None, None);
    for line in text.lines() {
        builder = builder.unsynced_line(line.trim_end());
    }
    builder.build()
}

static PAX_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\[(\d{1,2}:\d{2}[.:]\d{2,3})]\s*(?:(v\d+):\s*)?(.*)$").unwrap());
static PAX_BG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\[bg:\s*(.*)]$").unwrap());
static PAX_PACKED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<([^:|<>]+):([0-9.]+):([0-9.]+)>").unwrap());
static PAX_WORD_TS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<(\d{1,2}:\d{2}[.:]\d{2,3})>").unwrap());
static PAX_STRIP_TS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<\d{1,2}:\d{2}[.:]\d{2,3}>").unwrap());
static PAX_STRIP_PACKED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<[^:|<>]+:[0-9.]+:[0-9.]+>").unwrap());

pub(crate) fn enhanced_lrc_to_mlx(
    elrc: &str,
    title: &str,
    artist: &str,
    source: &str,
) -> Option<String> {
    let lines: Vec<&str> = elrc.lines().filter(|l| !l.trim().is_empty()).collect();
    if lines.is_empty() {
        return None;
    }
    let mut builder = MlxBuilder::new()
        .meta(source, false, None, None, None)
        .song(Some(title), Some(artist), None, None, None)
        .agent("v1", "person", None)
        .agent("v2", "person", None);
    let source_offset = lrc_offset_ms(elrc);
    if source_offset != 0 {
        builder = builder.unsynced_line(&format!("[offset:{}]", source_offset));
    }
    let mut has_lyrics = false;
    let mut pending_line: Option<(String, String, String)> = None;
    let mut pending_bg: Option<String> = None;

    let append_pending = |builder: MlxBuilder,
                          pending_line: &mut Option<(String, String, String)>,
                          pending_bg: &mut Option<String>,
                          next_start_ms: Option<i64>,
                          has_lyrics: &mut bool|
     -> MlxBuilder {
        let mut builder = builder;
        let Some((timestamp, agent_raw, content)) = pending_line.take() else {
            return builder;
        };
        let start = ts_to_ms(&timestamp);
        let agent = if agent_raw.trim().is_empty() {
            None
        } else {
            Some(agent_raw.as_str())
        };
        let main_words = parse_paxsenix_words(&content, Some(start), next_start_ms);
        let bg_words = pending_bg
            .take()
            .map(|bg| parse_paxsenix_words(&bg, Some(start), next_start_ms));
        let text = strip_word_markers(&content).trim().to_string();
        let end = main_words
            .last()
            .map(|w| w.end_ms)
            .into_iter()
            .chain(bg_words.as_ref().and_then(|w| w.last().map(|x| x.end_ms)))
            .max();
        if !main_words.is_empty() {
            if let Some(end) = end {
                builder = builder.line_words(
                    start,
                    end,
                    agent,
                    &main_words,
                    bg_words.as_deref().filter(|w| !w.is_empty()),
                    false,
                );
            } else if !text.is_empty() {
                builder = builder.line(start, &text, None);
            }
        } else if !text.is_empty() {
            builder = builder.line(start, &text, None);
        }
        *has_lyrics = *has_lyrics || !text.is_empty() || !main_words.is_empty();
        builder
    };

    for raw in lines {
        let trimmed = raw.trim();
        if let Some(bg_caps) = PAX_BG.captures(trimmed) {
            pending_bg = Some(bg_caps[1].to_string());
        } else if let Some(caps) = PAX_LINE.captures(trimmed) {
            let raw_content = caps.get(3).map(|g| g.as_str()).unwrap_or("");
            let (content, background) = strip_legacy_elrc_markers(raw_content);
            if background {
                continue;
            }
            let next = ts_to_ms(&caps[1]);
            builder = append_pending(
                builder,
                &mut pending_line,
                &mut pending_bg,
                Some(next),
                &mut has_lyrics,
            );
            pending_line = Some((
                caps[1].to_string(),
                caps.get(2).map(|g| g.as_str()).unwrap_or("").to_string(),
                content,
            ));
        }
    }
    builder = append_pending(
        builder,
        &mut pending_line,
        &mut pending_bg,
        None,
        &mut has_lyrics,
    );
    if has_lyrics {
        Some(builder.build())
    } else {
        None
    }
}

fn strip_legacy_elrc_markers(body: &str) -> (String, bool) {
    let mut out = String::new();
    let mut background = false;
    let mut rest = body;
    while let Some(pos) = rest.find('{') {
        let Some(end) = rest[pos..].find('}') else {
            break;
        };
        let tag = &rest[pos + 1..pos + end];
        if tag == "bg" || tag == "agent:bg" {
            background = true;
        } else if !tag.starts_with("agent:") {
            out.push_str(&rest[..pos + 1]);
            rest = &rest[pos + 1..];
            continue;
        }
        out.push_str(&rest[..pos]);
        rest = &rest[pos + end + 1..];
    }
    out.push_str(rest);
    let trimmed = out.trim_start();
    let (prefix, after) = match trimmed.split_once(':') {
        Some((p, r))
            if p == "bg"
                || p.strip_prefix('v').is_some_and(|d| {
                    !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit())
                }) =>
        {
            (Some(p), r.trim_start())
        }
        _ => (None, trimmed),
    };
    if prefix == Some("bg") {
        background = true;
    }
    (after.to_string(), background)
}

fn parse_paxsenix_words(
    content: &str,
    line_start_ms: Option<i64>,
    next_start_ms: Option<i64>,
) -> Vec<MlxWord> {
    let timestamp_matches: Vec<_> = PAX_WORD_TS
        .captures_iter(content)
        .filter_map(|c| {
            let full = c.get(0)?;
            Some((full.start(), full.end(), c[1].to_string()))
        })
        .collect();
    if !timestamp_matches.is_empty() {
        let mut out = Vec::new();
        let first_pos = timestamp_matches[0].0;
        let first_ms = ts_to_ms(&timestamp_matches[0].2);
        let prefix = &content[..first_pos];
        if prefix.chars().any(|c| !c.is_whitespace()) {
            let has_space = prefix.ends_with(' ');
            let text = if has_space {
                &prefix[..prefix.len() - 1]
            } else {
                prefix
            };
            let clean = text.trim();
            if !clean.is_empty() {
                let start = line_start_ms.map(|s| s.min(first_ms)).unwrap_or(first_ms);
                out.push(MlxWord::new(clean, start, first_ms, has_space));
            }
        }
        for (index, (_, marker_end, ts)) in timestamp_matches.iter().enumerate() {
            let start = ts_to_ms(ts);
            let seg_end = timestamp_matches
                .get(index + 1)
                .map(|m| m.0)
                .unwrap_or(content.len());
            let raw = content.get(*marker_end..seg_end).unwrap_or("");
            let has_space = raw.ends_with(' ');
            let text = if has_space {
                raw[..raw.len() - 1].to_string()
            } else {
                raw.to_string()
            };
            if text.is_empty() && !has_space {
                continue;
            }
            let end = timestamp_matches
                .get(index + 1)
                .map(|m| ts_to_ms(&m.2))
                .or_else(|| next_start_ms.filter(|n| *n > start))
                .unwrap_or(start + 500);
            out.push(MlxWord::new(text, start, end, has_space));
        }
        return out;
    }
    let mut out = Vec::new();
    for caps in PAX_PACKED.captures_iter(content) {
        let text = caps[1].to_string();
        let start = caps[2]
            .parse::<f64>()
            .ok()
            .map(|v| (v * 1000.0) as i64)
            .unwrap_or(0);
        let end = caps[3]
            .parse::<f64>()
            .ok()
            .map(|v| (v * 1000.0) as i64)
            .unwrap_or(0);
        let has_space = text.ends_with(' ');
        let clean = if has_space {
            text[..text.len() - 1].to_string()
        } else {
            text
        };
        out.push(MlxWord::new(clean, start, end, has_space));
    }
    out
}

fn strip_word_markers(content: &str) -> String {
    let s = PAX_STRIP_TS.replace_all(content, "");
    PAX_STRIP_PACKED.replace_all(&s, "").to_string()
}

pub(crate) fn plain_to_mlx(text: &str, title: Option<&str>, artist: Option<&str>, source: &str) -> String {
    let mut builder = MlxBuilder::new()
        .meta(source, false, None, None, None)
        .song(title, artist, None, None, None);
    for line in text.lines() {
        if !line.trim().is_empty() {
            builder = builder.unsynced_line(line.trim());
        }
    }
    builder.build()
}

fn yaml_hex(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, digits: usize) -> Option<u32> {
    let mut value = 0u32;
    for _ in 0..digits {
        let digit = chars.next()?.to_digit(16)?;
        value = (value << 4) | digit;
    }
    Some(value)
}

fn yaml_scalar(raw: &str) -> String {
    let s = raw.trim();
    if let Some(rest) = s.strip_prefix('\'') {
        let mut out = String::new();
        let mut chars = rest.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\'' {
                if chars.peek() == Some(&'\'') {
                    chars.next();
                    out.push('\'');
                } else {
                    break;
                }
            } else {
                out.push(c);
            }
        }
        return out;
    }
    if let Some(rest) = s.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = rest.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '"' {
                break;
            }
            if c != '\\' {
                out.push(c);
                continue;
            }
            let Some(e) = chars.next() else { break };
            match e {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                '0' => out.push('\0'),
                'b' => out.push('\u{8}'),
                'f' => out.push('\u{c}'),
                'x' => {
                    if let Some(ch) = yaml_hex(&mut chars, 2).and_then(char::from_u32) {
                        out.push(ch);
                    }
                }
                'u' => {
                    if let Some(ch) = yaml_hex(&mut chars, 4).and_then(char::from_u32) {
                        out.push(ch);
                    }
                }
                'U' => {
                    if let Some(ch) = yaml_hex(&mut chars, 8).and_then(char::from_u32) {
                        out.push(ch);
                    }
                }
                _ => {
                    out.push('\\');
                    out.push(e);
                }
            }
        }
        return out;
    }
    let mut end = s.len();
    let mut prev_space = true;
    for (i, c) in s.char_indices() {
        if c == '#' && prev_space {
            end = i;
            break;
        }
        prev_space = c.is_whitespace();
    }
    s[..end].trim().to_string()
}

fn yaml_i64(raw: &str) -> Option<i64> {
    yaml_scalar(raw).trim().parse().ok()
}

fn yaml_bool(raw: &str) -> Option<bool> {
    match yaml_scalar(raw).trim().to_ascii_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn yaml_entry(s: &str) -> Option<(&str, &str)> {
    let (key, value) = s.split_once(':')?;
    let key = key.trim();
    if key.is_empty() {
        return None;
    }
    Some((key, value))
}

fn yaml_list_item(s: &str) -> Option<&str> {
    let rest = s.strip_prefix('-')?;
    if rest.is_empty() {
        return Some("");
    }
    if !rest.chars().next().is_some_and(char::is_whitespace) {
        return None;
    }
    Some(rest.trim_start())
}

fn yaml_indent(s: &str) -> usize {
    s.bytes().take_while(|b| *b == b' ').count()
}

#[derive(Default)]
struct LyricsFileWord {
    text: Option<String>,
    start_ms: Option<i64>,
    end_ms: Option<i64>,
}

#[derive(Default)]
struct LyricsFileLine {
    text: Option<String>,
    start_ms: Option<i64>,
    end_ms: Option<i64>,
    words: Vec<LyricsFileWord>,
}

fn consume_yaml_linesfile(text: &str) -> Option<(bool, Vec<LyricsFileLine>)> {
    enum Section {
        None,
        Metadata,
        Lines,
        Other,
    }
    let mut section = Section::None;
    let mut raw_lines: Vec<LyricsFileLine> = Vec::new();
    let mut cur_line: Option<LyricsFileLine> = None;
    let mut cur_word: Option<LyricsFileWord> = None;
    let mut in_words = false;
    let mut words_key_indent = 0usize;
    let mut line_item_indent: Option<usize> = None;
    let mut version: Option<String> = None;
    let mut instrumental = false;
    let mut block_indent: Option<usize> = None;

    let apply_word = |word: &mut LyricsFileWord, key: &str, value: &str| match key {
        "text" => word.text = Some(yaml_scalar(value)),
        "start_ms" => word.start_ms = yaml_i64(value),
        "end_ms" => word.end_ms = yaml_i64(value),
        _ => {}
    };
    let apply_line = |line: &mut LyricsFileLine, key: &str, value: &str| match key {
        "text" => line.text = Some(yaml_scalar(value)),
        "start_ms" => line.start_ms = yaml_i64(value),
        "end_ms" => line.end_ms = yaml_i64(value),
        _ => {}
    };
    let flush_word = |word: &mut Option<LyricsFileWord>, line: &mut Option<LyricsFileLine>| {
        if let Some(w) = word.take() {
            if let Some(l) = line.as_mut() {
                l.words.push(w);
            }
        }
    };
    let flush_line = |line: &mut Option<LyricsFileLine>, lines: &mut Vec<LyricsFileLine>| {
        if let Some(l) = line.take() {
            lines.push(l);
        }
    };

    for raw in text.lines() {
        let trimmed = raw.trim();
        let indent = yaml_indent(raw);
        if let Some(base) = block_indent {
            if trimmed.is_empty() {
                continue;
            }
            if indent > base {
                continue;
            }
            block_indent = None;
        }
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if indent == 0 && (trimmed == "---" || trimmed == "...") {
            continue;
        }
        if indent == 0 && yaml_list_item(trimmed).is_none() {
            flush_word(&mut cur_word, &mut cur_line);
            flush_line(&mut cur_line, &mut raw_lines);
            in_words = false;
            let Some((key, value)) = yaml_entry(trimmed) else {
                section = Section::Other;
                continue;
            };
            match key {
                "version" => {
                    version = Some(yaml_scalar(value));
                    section = Section::Other;
                }
                "metadata" => section = Section::Metadata,
                "lines" => {
                    let value = value.trim();
                    section = if value.is_empty() || value.starts_with('#') {
                        Section::Lines
                    } else {
                        Section::Other
                    };
                }
                _ => {
                    section = Section::Other;
                    let value = value.trim();
                    if value.starts_with('|') || value.starts_with('>') {
                        block_indent = Some(indent);
                    }
                }
            }
            continue;
        }
        match section {
            Section::Metadata => {
                if let Some((key, value)) = yaml_entry(trimmed) {
                    if key == "instrumental" {
                        instrumental = yaml_bool(value).unwrap_or(false);
                    }
                }
            }
            Section::Lines => {
                if let Some(item) = yaml_list_item(trimmed) {
                    if in_words && line_item_indent.is_some_and(|base| indent > base) {
                        flush_word(&mut cur_word, &mut cur_line);
                        let mut word = LyricsFileWord::default();
                        if let Some((key, value)) = yaml_entry(item) {
                            apply_word(&mut word, key, value);
                        }
                        cur_word = Some(word);
                    } else {
                        flush_word(&mut cur_word, &mut cur_line);
                        flush_line(&mut cur_line, &mut raw_lines);
                        in_words = false;
                        line_item_indent = Some(indent);
                        let mut line = LyricsFileLine::default();
                        if let Some((key, value)) = yaml_entry(item) {
                            if key == "words" {
                                let value = value.trim();
                                if !value.starts_with("[]") {
                                    in_words = true;
                                    words_key_indent = indent + 2;
                                }
                            } else {
                                apply_line(&mut line, key, value);
                            }
                        }
                        cur_line = Some(line);
                    }
                } else if let Some((key, value)) = yaml_entry(trimmed) {
                    if in_words && cur_word.is_some() && indent > words_key_indent {
                        if let Some(word) = cur_word.as_mut() {
                            apply_word(word, key, value);
                        }
                    } else if key == "words" {
                        flush_word(&mut cur_word, &mut cur_line);
                        let value = value.trim();
                        if !value.starts_with("[]") {
                            in_words = true;
                            words_key_indent = indent;
                        } else {
                            in_words = false;
                        }
                    } else {
                        if in_words {
                            flush_word(&mut cur_word, &mut cur_line);
                            in_words = false;
                        }
                        if let Some(line) = cur_line.as_mut() {
                            apply_line(line, key, value);
                        }
                    }
                }
            }
            Section::None | Section::Other => {}
        }
    }
    flush_word(&mut cur_word, &mut cur_line);
    flush_line(&mut cur_line, &mut raw_lines);
    if version.as_deref() != Some("1.0") || instrumental {
        return None;
    }
    Some((instrumental, raw_lines))
}

pub(crate) fn lyricsfile_to_mlx(
    text: &str,
    title: Option<&str>,
    artist: Option<&str>,
    source_id: Option<&str>,
) -> Option<String> {
    let (instrumental, raw_lines) = consume_yaml_linesfile(text)?;
    if instrumental {
        return None;
    }
    let mut lines: Vec<LyricsFileLine> = raw_lines
        .into_iter()
        .filter(|l| l.start_ms.is_some())
        .collect();
    lines.sort_by_key(|l| l.start_ms.unwrap_or(0));
    let mut builder = MlxBuilder::new()
        .meta("LrcLib", false, source_id, None, None)
        .song(title, artist, None, None, None);
    let mut has_lyrics = false;
    for line in &lines {
        let start = line.start_ms.unwrap();
        let line_end = line.end_ms.filter(|e| *e >= start);
        let timed_words: Vec<&LyricsFileWord> = line
            .words
            .iter()
            .filter(|w| {
                w.text.as_deref().is_some_and(|t| !t.is_empty()) && w.start_ms.is_some()
            })
            .collect();
        let mut words: Vec<MlxWord> = Vec::new();
        for (word_index, word) in timed_words.iter().enumerate() {
            let raw = word.text.as_deref().unwrap_or("");
            if raw
                .chars()
                .next()
                .is_some_and(|c| c.is_whitespace())
                && !words.is_empty()
            {
                if let Some(prev) = words.last_mut() {
                    prev.has_trailing_space = true;
                }
            }
            if raw.chars().all(|c| c.is_whitespace()) {
                continue;
            }
            let word_start = word.start_ms.unwrap();
            let end = word
                .end_ms
                .filter(|e| *e >= word_start)
                .or_else(|| {
                    timed_words
                        .get(word_index + 1)
                        .and_then(|next| next.start_ms)
                        .filter(|n| *n > word_start)
                })
                .or_else(|| line_end.filter(|e| *e > word_start))
                .unwrap_or(word_start + 500);
            words.push(MlxWord::new(
                raw.trim(),
                word_start,
                end,
                raw.chars().last().is_some_and(|c| c.is_whitespace()),
            ));
        }
        let line_text = line.text.as_deref().unwrap_or("").trim();
        if !words.is_empty() {
            let min_start = words.iter().map(|w| w.start_ms).min().unwrap_or(start);
            let max_end = words.iter().map(|w| w.end_ms).max().unwrap_or(0);
            builder = builder.line_words(
                start.min(min_start),
                line_end.unwrap_or(0).max(max_end),
                None,
                &words,
                None,
                false,
            );
        } else if line_text.is_empty() {
            continue;
        } else if let Some(end) = line_end {
            builder = builder.line_bg(start, end, line_text, None, None);
        } else {
            builder = builder.line(start, line_text, None);
        }
        has_lyrics = true;
    }
    if has_lyrics {
        Some(builder.build())
    } else {
        None
    }
}

const MAX_TTML_CHARS: usize = 512 * 1024;
const MAX_TTML_DEPTH: usize = 64;
const MAX_TTML_NODES: usize = 10_000;
const MAX_TTML_LINES: usize = 5_000;
const TTML_PARAMETER_NS: &str = "http://www.w3.org/ns/ttml#parameter";

#[derive(Clone, Debug)]
enum XmlChild {
    Text(String),
    Element(XmlNode),
}

#[derive(Clone, Debug)]
struct XmlNode {
    tag: String,
    attrs: HashMap<String, String>,
    ns_attrs: HashMap<(String, String), String>,
    children: Vec<XmlChild>,
}

impl XmlNode {
    fn local_name(&self) -> &str {
        self.tag.split_once(':').map(|(_, l)| l).unwrap_or(&self.tag)
    }
    fn text_content(&self) -> String {
        let mut out = String::new();
        for c in &self.children {
            match c {
                XmlChild::Text(t) => out.push_str(t),
                XmlChild::Element(e) => out.push_str(&e.text_content()),
            }
        }
        out
    }
    fn get_attribute(&self, name: &str) -> String {
        self.attrs.get(name).cloned().unwrap_or_default()
    }
    fn get_attribute_ns(&self, ns: &str, local: &str) -> String {
        self.ns_attrs
            .get(&(ns.to_string(), local.to_string()))
            .cloned()
            .unwrap_or_default()
    }
    fn element_children(&self) -> Vec<&XmlNode> {
        self.children
            .iter()
            .filter_map(|c| match c {
                XmlChild::Element(e) => Some(e),
                _ => None,
            })
            .collect()
    }
}

static XML_ENTITY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"&(?:amp|lt|gt|quot|apos|#[0-9]+|#x[0-9a-fA-F]+);").unwrap());

fn decode_xml_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    XML_ENTITY
        .replace_all(text, |caps: &regex::Captures| {
            let entity = &caps[0];
            let body = &entity[1..entity.len() - 1];
            match body {
                "amp" => "&".to_string(),
                "lt" => "<".to_string(),
                "gt" => ">".to_string(),
                "quot" => "\"".to_string(),
                "apos" => "'".to_string(),
                _ => {
                    let code = if let Some(hex) = body.strip_prefix("#x") {
                        u32::from_str_radix(hex, 16).ok()
                    } else {
                        body.strip_prefix('#').and_then(|d| d.parse::<u32>().ok())
                    };
                    match code {
                        Some(c) if (1..=0x10FFFF).contains(&c) && !(0xD800..=0xDFFF).contains(&c) => {
                            char::from_u32(c).map(|ch| ch.to_string()).unwrap_or_else(|| entity.to_string())
                        }
                        _ => entity.to_string(),
                    }
                }
            }
        })
        .into_owned()
}

struct SimpleXmlParser<'a> {
    input: &'a str,
    bytes: &'a [u8],
    pos: usize,
    nodes: usize,
}

impl<'a> SimpleXmlParser<'a> {
    fn new(input: &'a str) -> Self {
        SimpleXmlParser {
            input,
            bytes: input.as_bytes(),
            pos: 0,
            nodes: 0,
        }
    }

    fn count_node(&mut self) -> Result<(), ()> {
        self.nodes += 1;
        if self.nodes > MAX_TTML_NODES {
            Err(())
        } else {
            Ok(())
        }
    }

    fn parse_document(&mut self) -> Result<XmlNode, ()> {
        while self.pos < self.bytes.len() {
            self.skip_whitespace();
            if self.pos >= self.bytes.len() {
                break;
            }
            if self.bytes[self.pos] != b'<' {
                self.pos += self.input[self.pos..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
                continue;
            }
            if self.pos + 1 < self.bytes.len() && self.bytes[self.pos + 1] == b'?' {
                if let Some(end) = self.input[self.pos + 2..].find("?>") {
                    self.pos = self.pos + 2 + end + 2;
                } else {
                    self.pos = self.bytes.len();
                }
                continue;
            }
            if self.pos + 1 < self.bytes.len() && self.bytes[self.pos + 1] == b'!' {
                if self.input[self.pos..].starts_with("<!--") {
                    if let Some(end) = self.input[self.pos + 4..].find("-->") {
                        self.pos = self.pos + 4 + end + 3;
                    } else {
                        self.pos = self.bytes.len();
                    }
                    continue;
                }
                let rest = &self.input[self.pos..self.input.len().min(self.pos + 9)];
                let lower = rest.to_ascii_lowercase();
                if lower.starts_with("<!doctype") || lower.starts_with("<!entity") {
                    return Err(());
                }
            }
            return self.parse_element(&HashMap::new(), 1);
        }
        Ok(XmlNode {
            tag: String::new(),
            attrs: HashMap::new(),
            ns_attrs: HashMap::new(),
            children: Vec::new(),
        })
    }

    fn parse_element(
        &mut self,
        inherited_ns: &HashMap<String, String>,
        depth: usize,
    ) -> Result<XmlNode, ()> {
        if depth > MAX_TTML_DEPTH {
            return Err(());
        }
        self.count_node()?;
        self.pos += 1;
        let name = self.read_name();
        let mut attrs = HashMap::new();
        let mut self_closing = false;
        while self.pos < self.bytes.len() {
            self.skip_spaces();
            if self.pos >= self.bytes.len() {
                break;
            }
            if self.bytes[self.pos] == b'/'
                && self.pos + 1 < self.bytes.len()
                && self.bytes[self.pos + 1] == b'>'
            {
                self.pos += 2;
                self_closing = true;
                break;
            }
            if self.bytes[self.pos] == b'>' {
                self.pos += 1;
                break;
            }
            let attr_name = self.read_name();
            if attr_name.is_empty() {
                self.pos += self.input[self.pos..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
                continue;
            }
            self.skip_spaces();
            if self.pos < self.bytes.len() && self.bytes[self.pos] == b'=' {
                self.pos += 1;
                self.skip_spaces();
                let value = self.read_quoted_value();
                attrs.insert(attr_name, value);
            }
        }
        let mut namespaces = inherited_ns.clone();
        for (k, v) in &attrs {
            if let Some(prefix) = k.strip_prefix("xmlns:") {
                namespaces.insert(prefix.to_string(), v.clone());
            }
        }
        namespaces.insert(
            "xml".to_string(),
            "http://www.w3.org/XML/1998/namespace".to_string(),
        );
        let mut ns_attrs = HashMap::new();
        for (k, v) in &attrs {
            if let Some((prefix, local)) = k.split_once(':') {
                if prefix == "xmlns" {
                    continue;
                }
                if let Some(ns) = namespaces.get(prefix) {
                    ns_attrs.insert((ns.clone(), local.to_string()), v.clone());
                }
            }
        }
        let mut element = XmlNode {
            tag: name,
            attrs,
            ns_attrs,
            children: Vec::new(),
        };
        if !self_closing {
            self.parse_children(&mut element, &namespaces, depth)?;
        }
        Ok(element)
    }

    fn parse_children(
        &mut self,
        parent: &mut XmlNode,
        namespaces: &HashMap<String, String>,
        depth: usize,
    ) -> Result<(), ()> {
        while self.pos < self.bytes.len() {
            if self.bytes[self.pos] != b'<' {
                let text = self.read_until(b'<');
                if !text.is_empty() {
                    self.count_node()?;
                    parent.children.push(XmlChild::Text(decode_xml_entities(text)));
                }
                continue;
            }
            if self.pos + 1 < self.bytes.len() && self.bytes[self.pos + 1] == b'/' {
                self.pos += 2;
                let _ = self.read_name();
                while self.pos < self.bytes.len() && self.bytes[self.pos] != b'>' {
                    self.pos += 1;
                }
                if self.pos < self.bytes.len() {
                    self.pos += 1;
                }
                return Ok(());
            }
            if self.pos + 1 < self.bytes.len() && self.bytes[self.pos + 1] == b'!' {
                if self.input[self.pos..].starts_with("<![CDATA[") {
                    let start = self.pos + 9;
                    if let Some(end) = self.input[start..].find("]]>") {
                        let text = &self.input[start..start + end];
                        self.pos = start + end + 3;
                        if !text.is_empty() {
                            self.count_node()?;
                            parent.children.push(XmlChild::Text(text.to_string()));
                        }
                    } else {
                        let text = &self.input[start..];
                        self.pos = self.bytes.len();
                        if !text.is_empty() {
                            self.count_node()?;
                            parent.children.push(XmlChild::Text(text.to_string()));
                        }
                    }
                } else if self.input[self.pos..].starts_with("<!--") {
                    if let Some(end) = self.input[self.pos + 4..].find("-->") {
                        self.pos = self.pos + 4 + end + 3;
                    } else {
                        self.pos = self.bytes.len();
                    }
                } else {
                    let rest = &self.input[self.pos..self.input.len().min(self.pos + 9)];
                    let lower = rest.to_ascii_lowercase();
                    if lower.starts_with("<!doctype") || lower.starts_with("<!entity") {
                        return Err(());
                    }
                    self.pos += 1;
                }
                continue;
            }
            if self.pos + 1 < self.bytes.len() && self.bytes[self.pos + 1] == b'?' {
                if let Some(end) = self.input[self.pos + 2..].find("?>") {
                    self.pos = self.pos + 2 + end + 2;
                } else {
                    self.pos = self.bytes.len();
                }
                continue;
            }
            let child = self.parse_element(namespaces, depth + 1)?;
            parent.children.push(XmlChild::Element(child));
        }
        Ok(())
    }

    fn read_name(&mut self) -> String {
        let start = self.pos;
        while self.pos < self.bytes.len() {
            let Some(ch) = self.input[self.pos..].chars().next() else { break };
            if ch.is_alphanumeric() || matches!(ch, '_' | '-' | '.' | ':') {
                self.pos += ch.len_utf8();
            } else {
                break;
            }
        }
        self.input[start..self.pos].to_string()
    }

    fn read_quoted_value(&mut self) -> String {
        if self.pos >= self.bytes.len() {
            return String::new();
        }
        let quote = self.bytes[self.pos] as char;
        if quote != '"' && quote != '\'' {
            return String::new();
        }
        self.pos += 1;
        let start = self.pos;
        while self.pos < self.bytes.len() && self.bytes[self.pos] as char != quote {
            self.pos += 1;
        }
        let raw = &self.input[start..self.pos];
        if self.pos < self.bytes.len() {
            self.pos += 1;
        }
        decode_xml_entities(raw)
    }

    fn read_until(&mut self, c: u8) -> &'a str {
        let start = self.pos;
        while self.pos < self.bytes.len() && self.bytes[self.pos] != c {
            self.pos += self.input[self.pos..].chars().next().map(|ch| ch.len_utf8()).unwrap_or(1);
        }
        &self.input[start..self.pos]
    }

    fn skip_spaces(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\n' | b'\r')
        {
            self.pos += 1;
        }
    }

    fn skip_whitespace(&mut self) {
        self.skip_spaces();
    }
}

#[derive(Clone, Debug, PartialEq)]
struct TtmlWord {
    text: String,
    start_sec: f64,
    end_sec: f64,
    has_trailing_space: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct TtmlSongPartInfo {
    name: String,
    start_sec: Option<f64>,
    end_sec: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
struct TtmlLine {
    text: String,
    start_time: f64,
    end_time: Option<f64>,
    words: Vec<TtmlWord>,
    agent: Option<String>,
    is_background: bool,
    key: Option<String>,
    song_part: Option<TtmlSongPartInfo>,
    translation: Option<String>,
}

#[derive(Clone)]
struct AgentEntry {
    mlx_id: String,
    agent_type: String,
}

pub(crate) struct TtmlOptions<'a> {
    pub title: &'a str,
    pub artist: &'a str,
    pub source: &'a str,
    pub ignore_retiming: bool,
    pub source_id: Option<&'a str>,
    pub lyrics_curator: Option<&'a str>,
    pub lyrics_curator_id: Option<&'a str>,
    pub configured_translation_language: Option<&'a str>,
}

pub(crate) fn is_ttml_within_limits(text: &str) -> bool {
    if text.encode_utf16().count() > MAX_TTML_CHARS {
        return false;
    }
    let bytes = text.as_bytes();
    let mut index = 0usize;
    let mut depth: i32 = 0;
    let mut nodes = 0usize;
    while index < bytes.len() {
        if bytes[index] != b'<' {
            index += 1;
            continue;
        }
        let marker = bytes.get(index + 1).copied();
        let mut cursor = index + 1;
        let mut quote: Option<u8> = None;
        while cursor < bytes.len() {
            let ch = bytes[cursor];
            if quote.is_none() && (ch == b'\'' || ch == b'"') {
                quote = Some(ch);
            } else if Some(ch) == quote {
                quote = None;
            }
            if ch == b'>' && quote.is_none() {
                break;
            }
            cursor += 1;
        }
        if cursor >= bytes.len() {
            return false;
        }
        if marker == Some(b'/') {
            depth -= 1;
            if depth < 0 {
                return false;
            }
        } else if marker != Some(b'!') && marker != Some(b'?') {
            nodes += 1;
            if nodes > MAX_TTML_NODES {
                return false;
            }
            let self_closing = text[index..cursor].trim_end().ends_with('/');
            if !self_closing {
                depth += 1;
                if depth as usize > MAX_TTML_DEPTH {
                    return false;
                }
            }
        }
        index = cursor + 1;
    }
    depth == 0
}

pub(crate) fn parse_ttml_to_mlx(ttml: &str, opts: &TtmlOptions<'_>) -> String {
    if !is_ttml_within_limits(ttml) {
        return String::new();
    }
    let translation_language = if ttml.contains("translation") {
        opts.configured_translation_language
            .map(str::to_string)
            .unwrap_or_else(translation_target_language)
    } else {
        String::new()
    };
    let mut lines: Vec<TtmlLine> = Vec::new();
    let mut agent_types: Vec<(String, String)> = Vec::new();
    let mut global_offset = 0.0_f64;
    let mut songwriters: Vec<String> = Vec::new();
    let root = match parse_simple_xml(ttml) {
        Ok(r) => r,
        Err(_) => return String::new(),
    };
    if let Some(head) = find_child(&root, "head") {
        if let Some(meta) = find_child(head, "metadata") {
            if let Some(audio) = find_child(meta, "audio") {
                if let Ok(v) = audio.get_attribute("lyricOffset").trim().parse::<f64>() {
                    global_offset = v;
                }
            }
            for child in meta.element_children() {
                let name = child.local_name();
                if name == "agent" {
                    let id = child.get_attribute("xml:id");
                    if !id.is_empty() {
                        let kind = get_attr(child, "type").to_ascii_lowercase();
                        if let Some(existing) = agent_types.iter_mut().find(|(k, _)| *k == id) {
                            existing.1 = kind;
                        } else {
                            agent_types.push((id, kind));
                        }
                    }
                } else if matches!(
                    name,
                    "iTunesMetadata"
                        | "itunesmetadata"
                        | "songwriters"
                        | "sourceMetadata"
                        | "sourcemetadata"
                ) {
                    extract_songwriters(child, &mut songwriters);
                }
            }
        }
    }
    if let Some(body) = find_child(&root, "body") {
        walk_ttml(body, &mut lines, global_offset, None, &translation_language);
    }
    let mut roman_lines_list = parse_transliterations(&root, global_offset);
    roman_lines_list.truncate(MAX_TTML_LINES);
    let mut roman_key_map: HashMap<String, TtmlLine> = HashMap::new();
    for line in &roman_lines_list {
        if let Some(key) = line.key.as_deref().filter(|k| !k.trim().is_empty()) {
            roman_key_map.insert(key.to_string(), line.clone());
        }
    }
    let mut roman_time_map: HashMap<i64, Vec<TtmlLine>> = HashMap::new();
    for line in &roman_lines_list {
        roman_time_map
            .entry((line.start_time * 4.0) as i64)
            .or_default()
            .push(line.clone());
    }
    let translations = parse_translations(&root, &translation_language);
    let mut sorted_lines = lines;
    sorted_lines.sort_by(|a, b| {
        a.start_time
            .partial_cmp(&b.start_time)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    if sorted_lines.is_empty() {
        let mut plain_lines: Vec<String> = Vec::new();
        if let Some(body) = find_child(&root, "body") {
            collect_plain(body, &mut plain_lines);
        }
        if !plain_lines.is_empty() {
            let has_translation = !translations.is_empty()
                || sorted_lines.iter().any(|l| l.translation.is_some());
            let mut builder = MlxBuilder::new()
                .meta(
                    opts.source,
                    opts.ignore_retiming,
                    opts.source_id,
                    opts.lyrics_curator,
                    opts.lyrics_curator_id,
                )
                .song(
                    Some(opts.title),
                    Some(opts.artist),
                    None,
                    Some(songwriters.as_slice()).filter(|v| !v.is_empty()),
                    if has_translation && !translation_language.is_empty() {
                        Some(translation_language.as_str())
                    } else {
                        None
                    },
                );
            for line in plain_lines {
                builder = builder.unsynced_line(&line);
            }
            return builder.build();
        }
        return String::new();
    }
    let mut agent_map: Vec<(String, AgentEntry)> = Vec::new();
    let mut person_count = 0usize;
    let mut group_count = 0usize;
    let mut other_count = 0usize;
    for (id, kind) in &agent_types {
        let (agent_type_name, mlx_id) = match kind.as_str() {
            "group" => {
                group_count += 1;
                ("group", format!("v{}", 1000 + group_count))
            }
            "other" => {
                other_count += 1;
                ("other", format!("v{}", 2000 + other_count))
            }
            _ => {
                person_count += 1;
                ("person", format!("v{}", person_count))
            }
        };
        agent_map.push((
            id.clone(),
            AgentEntry {
                mlx_id,
                agent_type: agent_type_name.to_string(),
            },
        ));
    }
    let is_multi_agent = agent_map.len() > 1;
    let has_translation = !translations.is_empty()
        || sorted_lines.iter().any(|l| l.translation.is_some());
    let mut builder = MlxBuilder::new()
        .meta(
            opts.source,
            opts.ignore_retiming,
            opts.source_id,
            opts.lyrics_curator,
            opts.lyrics_curator_id,
        )
        .song(
            Some(opts.title),
            Some(opts.artist),
            None,
            Some(songwriters.as_slice()).filter(|v| !v.is_empty()),
            if has_translation && !translation_language.is_empty() {
                Some(translation_language.as_str())
            } else {
                None
            },
        );
    if is_multi_agent {
        for (_, entry) in &agent_map {
            builder = builder.agent(&entry.mlx_id, &entry.agent_type, None);
        }
    }
    let mut consumed: HashSet<usize> = HashSet::new();
    let mut main_line_count: usize = 0;
    let mut last_emitted_part: Option<TtmlSongPartInfo> = None;
    let mut last_emitted_roman_part: Option<TtmlSongPartInfo> = None;
    for idx in 0..sorted_lines.len() {
        if consumed.contains(&idx) {
            continue;
        }
        let line = &sorted_lines[idx];
        if line.song_part.is_some() && line.song_part != last_emitted_part {
            if let Some(part) = &line.song_part {
                let part_start_ms = part
                    .start_sec
                    .map(|v| (v * 1000.0) as i64)
                    .unwrap_or((line.start_time * 1000.0) as i64);
                let part_end_ms = part.end_sec.map(|v| (v * 1000.0) as i64);
                builder = builder.song_part(&part.name, Some(part_start_ms), part_end_ms);
                last_emitted_part = line.song_part.clone();
            }
        }
        let start_ms = (line.start_time * 1000.0) as i64;
        let end_ms = line.end_time.map(|v| (v * 1000.0) as i64);
        let agent_id: Option<String> = if is_multi_agent {
            line.agent.as_ref().and_then(|a| {
                agent_map
                    .iter()
                    .find(|(id, _)| id == a)
                    .map(|(_, e)| e.mlx_id.clone())
            })
        } else {
            None
        };
        let next_bg = sorted_lines
            .get(idx + 1)
            .filter(|l| l.is_background)
            .cloned();
        let bg_words: Option<Vec<TtmlWord>> = match &next_bg {
            Some(next)
                if !next.words.is_empty() && !line.is_background && end_ms.is_some() =>
            {
                consumed.insert(idx + 1);
                Some(next.words.clone())
            }
            _ => None,
        };
        if line.is_background && line.words.is_empty() {
            if let Some(end_ms) = end_ms {
                builder = builder.line_bg(
                    start_ms,
                    end_ms,
                    &format!("{{bg}}{}", line.text),
                    agent_id.as_deref(),
                    None,
                );
            } else {
                builder = builder.line(start_ms, &format!("{{bg}}{}", line.text), None);
            }
        } else if !line.words.is_empty() && end_ms.is_some() {
            let main_words: Vec<MlxWord> = line
                .words
                .iter()
                .map(|w| {
                    MlxWord::new(
                        w.text.clone(),
                        (w.start_sec * 1000.0) as i64,
                        (w.end_sec * 1000.0) as i64,
                        w.has_trailing_space,
                    )
                })
                .collect();
            let bg = bg_words.as_ref().map(|words| {
                words
                    .iter()
                    .map(|w| {
                        MlxWord::new(
                            w.text.clone(),
                            (w.start_sec * 1000.0) as i64,
                            (w.end_sec * 1000.0) as i64,
                            w.has_trailing_space,
                        )
                    })
                    .collect::<Vec<_>>()
            });
            builder = builder.line_words(
                start_ms,
                end_ms.unwrap(),
                agent_id.as_deref(),
                &main_words,
                bg.as_deref(),
                line.is_background,
            );
        } else if let Some(end_ms) = end_ms {
            let bg_text = bg_words.as_ref().map(|words| {
                words
                    .iter()
                    .map(|w| {
                        let mut s = w.text.clone();
                        if w.has_trailing_space {
                            s.push(' ');
                        }
                        s
                    })
                    .collect::<String>()
                    .trim()
                    .to_string()
            });
            builder = builder.line_bg(
                start_ms,
                end_ms,
                &line.text,
                agent_id.as_deref(),
                bg_text.as_deref(),
            );
        } else {
            builder = builder.line(start_ms, &line.text, None);
        }
        let translated = line
            .translation
            .as_deref()
            .or_else(|| {
                line.key
                    .as_ref()
                    .and_then(|k| translations.get(k))
                    .map(String::as_str)
            });
        let next_bg_translation = next_bg
            .as_ref()
            .filter(|_| bg_words.is_some())
            .and_then(|bg| bg.translation.as_deref());
        builder = builder.translated_line(start_ms, translated, next_bg_translation);
        if !line.is_background {
            let current_idx = main_line_count;
            main_line_count += 1;
            let roman_match: Option<TtmlLine> = line
                .key
                .as_deref()
                .filter(|k| !k.trim().is_empty())
                .and_then(|k| roman_key_map.get(k).cloned())
                .or_else(|| {
                    let base = (line.start_time * 4.0) as i64;
                    let mut best: Option<&TtmlLine> = None;
                    let mut best_distance = f64::INFINITY;
                    for delta in [-1i64, 0, 1] {
                        if let Some(group) = roman_time_map.get(&(base + delta)) {
                            for candidate in group {
                                let distance = (candidate.start_time - line.start_time).abs();
                                if best.is_none() || distance < best_distance {
                                    best_distance = distance;
                                    best = Some(candidate);
                                }
                            }
                        }
                    }
                    best.filter(|c| (c.start_time - line.start_time).abs() < 0.25)
                        .cloned()
                })
                .or_else(|| roman_lines_list.get(current_idx).cloned());
            if let Some(roman_match) = roman_match {
                if line.song_part.is_some() && line.song_part != last_emitted_roman_part {
                    if let Some(part) = &line.song_part {
                        let r_start_ms = part
                            .start_sec
                            .map(|v| (v * 1000.0) as i64)
                            .unwrap_or((line.start_time * 1000.0) as i64);
                        let r_end_ms = part.end_sec.map(|v| (v * 1000.0) as i64);
                        builder =
                            builder.roman_song_part(&part.name, Some(r_start_ms), r_end_ms);
                        last_emitted_roman_part = line.song_part.clone();
                    }
                }
                let r_end_ms = roman_match
                    .end_time
                    .map(|v| (v * 1000.0) as i64)
                    .or(end_ms);
                if !roman_match.words.is_empty() && r_end_ms.is_some() {
                    let r_main_words: Vec<MlxWord> = roman_match
                        .words
                        .iter()
                        .map(|w| {
                            MlxWord::new(
                                w.text.clone(),
                                (w.start_sec * 1000.0) as i64,
                                (w.end_sec * 1000.0) as i64,
                                w.has_trailing_space,
                            )
                        })
                        .collect();
                    builder = builder.roman_line_words(
                        start_ms,
                        r_end_ms.unwrap(),
                        agent_id.as_deref(),
                        &r_main_words,
                        None,
                    );
                } else if let Some(r_end) = r_end_ms {
                    builder = builder.roman_line_bg(
                        start_ms,
                        r_end,
                        &roman_match.text,
                        agent_id.as_deref(),
                        None,
                    );
                } else {
                    builder = builder.roman_line_text(start_ms, &roman_match.text);
                }
            }
        }
    }
    builder.build()
}

fn parse_simple_xml(input: &str) -> Result<XmlNode, ()> {
    let mut parser = SimpleXmlParser::new(input);
    parser.parse_document()
}

fn find_child<'a>(parent: &'a XmlNode, name: &str) -> Option<&'a XmlNode> {
    parent
        .element_children()
        .into_iter()
        .find(|c| c.local_name() == name)
}

fn get_attr(el: &XmlNode, local_name: &str) -> String {
    let itunes = el.get_attribute(&format!("itunes:{local_name}"));
    if !itunes.is_empty() {
        return itunes;
    }
    let itunes_ns = el.get_attribute_ns("http://music.apple.com/lyric-ttml-internal", local_name);
    if !itunes_ns.is_empty() {
        return itunes_ns;
    }
    let lrc = el.get_attribute(&format!("lrc:{local_name}"));
    if !lrc.is_empty() {
        return lrc;
    }
    let lrc_ns = el.get_attribute_ns("http://lrc.red/lyric-ttml-internal", local_name);
    if !lrc_ns.is_empty() {
        return lrc_ns;
    }
    let ttm = el.get_attribute(&format!("ttm:{local_name}"));
    if !ttm.is_empty() {
        return ttm;
    }
    let direct = el.get_attribute(local_name);
    if !direct.is_empty() {
        return direct;
    }
    el.get_attribute_ns("http://www.w3.org/ns/ttml#metadata", local_name)
}

fn timing_attr(el: &XmlNode, local_name: &str) -> String {
    let direct = el.get_attribute(local_name);
    if !direct.is_empty() {
        return direct;
    }
    el.get_attribute_ns(TTML_PARAMETER_NS, local_name)
}

fn find_first_span_begin(p: &XmlNode) -> Option<String> {
    let mut best: Option<String> = None;
    let mut best_seconds = f64::INFINITY;
    for child in p.element_children() {
        if child.local_name() == "span" {
            let b = timing_attr(child, "begin");
            if !b.is_empty() {
                let s = parse_time(&b);
                if s < best_seconds {
                    best_seconds = s;
                    best = Some(b);
                }
            }
        }
    }
    best
}

struct WalkItem {
    element: XmlNode,
    agent: Option<String>,
    song_part: Option<TtmlSongPartInfo>,
}

fn walk_ttml(
    element: &XmlNode,
    lines: &mut Vec<TtmlLine>,
    offset: f64,
    parent_agent: Option<String>,
    translation_language: &str,
) {
    let mut pending: Vec<WalkItem> = Vec::new();
    pending.push(WalkItem {
        element: element.clone(),
        agent: parent_agent,
        song_part: None,
    });
    while !pending.is_empty() && lines.len() < MAX_TTML_LINES {
        let item = pending.pop().unwrap();
        let current = &item.element;
        let mut current_agent = item.agent;
        let mut current_song_part = item.song_part;
        match current.local_name() {
            "div" => {
                let agent = get_attr(current, "agent");
                if !agent.is_empty() {
                    current_agent = Some(agent);
                }
                let part_name = get_attr(current, "songPart");
                if !part_name.is_empty() {
                    let b = timing_attr(current, "begin");
                    let b = if b.is_empty() {
                        None
                    } else {
                        Some(parse_time(&b) + offset)
                    };
                    let e = timing_attr(current, "end");
                    let e = if e.is_empty() {
                        None
                    } else {
                        Some(parse_time(&e) + offset)
                    };
                    current_song_part = Some(TtmlSongPartInfo {
                        name: part_name,
                        start_sec: b,
                        end_sec: e,
                    });
                }
            }
            "p" => {
                parse_p(
                    current,
                    lines,
                    offset,
                    current_agent.as_deref(),
                    current_song_part.as_ref(),
                    translation_language,
                );
                continue;
            }
            _ => {}
        }
        let children = current.element_children();
        for child in children.into_iter().rev() {
            pending.push(WalkItem {
                element: child.clone(),
                agent: current_agent.clone(),
                song_part: current_song_part.clone(),
            });
        }
    }
}

fn merge_ttml_words(words: Vec<TtmlWord>) -> Vec<TtmlWord> {
    let mut merged: Vec<TtmlWord> = Vec::new();
    for word in words {
        if word.text.is_empty() {
            continue;
        }
        if let Some(last) = merged.last_mut() {
            let starts_space = word
                .text
                .chars()
                .next()
                .is_some_and(char::is_whitespace);
            if !last.has_trailing_space && !starts_space {
                last.text.push_str(&word.text);
                last.end_sec = word.end_sec;
                last.has_trailing_space = word.has_trailing_space;
                continue;
            }
        }
        merged.push(word);
    }
    merged
}

fn fill_ttml_word_ends(words: &mut [TtmlWord], line_end: Option<f64>) {
    let starts: Vec<f64> = words.iter().map(|w| w.start_sec).collect();
    let n = words.len();
    for i in 0..n {
        let start = starts[i];
        if words[i].end_sec.is_finite() && words[i].end_sec > start {
            continue;
        }
        words[i].end_sec = starts
            .get(i + 1)
            .copied()
            .filter(|e| e.is_finite() && *e > start)
            .or_else(|| line_end.filter(|e| e.is_finite() && *e > start))
            .unwrap_or(start);
    }
}

fn parse_p(
    p: &XmlNode,
    lines: &mut Vec<TtmlLine>,
    offset: f64,
    div_agent: Option<&str>,
    div_song_part: Option<&TtmlSongPartInfo>,
    translation_language: &str,
) {
    let begin = timing_attr(p, "begin");
    let begin = if begin.is_empty() {
        match find_first_span_begin(p) {
            Some(v) => v,
            None => return,
        }
    } else {
        begin
    };
    let start_time = parse_time(&begin) + offset;
    let end = timing_attr(p, "end");
    let end_time = if !end.is_empty() {
        Some(parse_time(&end) + offset)
    } else {
        None
    };
    let attr_agent = get_attr(p, "agent");
    let agent = if !attr_agent.is_empty() {
        Some(attr_agent)
    } else {
        div_agent.map(str::to_string)
    };
    let is_p_background = get_attr(p, "role") == "x-bg";
    let attr_key = get_attr(p, "key");
    let attr_for = get_attr(p, "for");
    let attr_id = get_attr(p, "id");
    let p_key = if !attr_key.is_empty() {
        Some(attr_key)
    } else if !attr_for.is_empty() {
        Some(attr_for)
    } else if !attr_id.is_empty() {
        Some(attr_id)
    } else {
        None
    };
    let p_song_part_name = get_attr(p, "songPart");
    let p_song_part = if !p_song_part_name.is_empty() {
        Some(TtmlSongPartInfo {
            name: p_song_part_name,
            start_sec: Some(start_time),
            end_sec: end_time,
        })
    } else {
        div_song_part.cloned()
    };
    let mut span_infos: Vec<TtmlWord> = Vec::new();
    let mut background_lines: Vec<TtmlLine> = Vec::new();
    for (idx, child) in p.children.iter().enumerate() {
        let XmlChild::Element(child) = child else {
            continue;
        };
        if child.local_name() != "span" {
            continue;
        }
        let next_text = next_sibling_text(&p.children, idx);
        match get_attr(child, "role").as_str() {
            "x-bg" => {
                if is_p_background {
                    parse_word_span(child, offset, &mut span_infos, next_text);
                } else if let Some(line) = parse_background_span(
                    child,
                    start_time,
                    offset,
                    p_song_part.as_ref(),
                    translation_language,
                ) {
                    background_lines.push(line);
                }
            }
            "x-translation" | "x-roman" => {}
            _ => {
                parse_word_span(child, offset, &mut span_infos, next_text);
            }
        }
    }
    let mut words: Vec<TtmlWord> = merge_ttml_words(span_infos);
    fill_ttml_word_ends(&mut words, end_time);
    let line_text = if words.is_empty() {
        get_direct_text(p).trim().to_string()
    } else {
        build_line_text(&words)
    };
    if !line_text.is_empty() {
        let translation = inline_translation(p, translation_language);
        lines.push(TtmlLine {
            text: line_text,
            start_time,
            end_time,
            words,
            agent,
            is_background: is_p_background,
            key: p_key,
            song_part: p_song_part,
            translation,
        });
        lines.extend(background_lines);
    } else if !background_lines.is_empty() {
        lines.extend(background_lines);
    }
}

fn next_sibling_text(children: &[XmlChild], idx: usize) -> &str {
    children
        .get(idx + 1)
        .and_then(|c| match c {
            XmlChild::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .unwrap_or("")
}

fn parse_word_span(
    span: &XmlNode,
    offset: f64,
    out: &mut Vec<TtmlWord>,
    next_text: &str,
) {
    let begin = timing_attr(span, "begin");
    let end = timing_attr(span, "end");
    if begin.is_empty() {
        return;
    }
    let start_sec = parse_time(&begin) + offset;
    let end_sec = if end.is_empty() {
        f64::NAN
    } else {
        parse_time(&end) + offset
    };
    let text = span.text_content();
    let extra_whitespace = if next_text.starts_with('\n') || next_text.starts_with('\r') {
        if next_text.trim().is_empty() {
            String::new()
        } else {
            " ".to_string()
        }
    } else {
        next_text
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect()
    };
    let full_text = format!("{}{}", text, extra_whitespace);
    let has_trailing_space = full_text
        .chars()
        .last()
        .is_some_and(char::is_whitespace);
    let word_text = if has_trailing_space && full_text.ends_with(' ') {
        full_text[..full_text.len() - 1].to_string()
    } else {
        full_text
    };
    out.push(TtmlWord {
        text: word_text,
        start_sec,
        end_sec,
        has_trailing_space,
    });
}

fn parse_background_span(
    span: &XmlNode,
    parent_start: f64,
    offset: f64,
    song_part: Option<&TtmlSongPartInfo>,
    translation_language: &str,
) -> Option<TtmlLine> {
    let begin = timing_attr(span, "begin");
    let end = timing_attr(span, "end");
    let start = if !begin.is_empty() {
        parse_time(&begin) + offset
    } else {
        parent_start
    };
    let end_time = if !end.is_empty() {
        Some(parse_time(&end) + offset)
    } else {
        None
    };
    let mut span_infos: Vec<TtmlWord> = Vec::new();
    let mut has_spans = false;
    for (idx, child) in span.children.iter().enumerate() {
        let XmlChild::Element(child) = child else {
            continue;
        };
        if child.local_name() == "span" {
            has_spans = true;
            let role = get_attr(child, "role");
            if role != "x-translation" && role != "x-roman" {
                let next_text = next_sibling_text(&span.children, idx);
                parse_word_span(child, offset, &mut span_infos, next_text);
            }
        }
    }
    if !has_spans {
        let text = span.text_content().trim().to_string();
        return if text.is_empty() {
            None
        } else {
            Some(TtmlLine {
                text,
                start_time: start,
                end_time,
                words: Vec::new(),
                agent: None,
                is_background: true,
                key: None,
                song_part: song_part.cloned(),
                translation: None,
            })
        };
    }
    let mut words: Vec<TtmlWord> = merge_ttml_words(span_infos);
    fill_ttml_word_ends(&mut words, end_time);
    let text = if words.is_empty() {
        get_direct_text(span).trim().to_string()
    } else {
        build_line_text(&words)
    };
    if text.is_empty() {
        None
    } else {
        Some(TtmlLine {
            text,
            start_time: start,
            end_time,
            words,
            agent: None,
            is_background: true,
            key: None,
            song_part: song_part.cloned(),
            translation: inline_translation(span, translation_language),
        })
    }
}

fn extract_songwriters(element: &XmlNode, out: &mut Vec<String>) {
    for child in element.element_children() {
        let name = child.local_name();
        if matches!(
            name,
            "songwriters"
                | "songWriters"
                | "iTunesMetadata"
                | "itunesmetadata"
                | "sourceMetadata"
                | "sourcemetadata"
        ) {
            extract_songwriters(child, out);
        } else if name == "songwriter" || name == "songWriter" {
            let writer = child.text_content().trim().to_string();
            if !writer.is_empty() && !out.iter().any(|w| *w == writer) {
                out.push(writer);
            }
        }
    }
}

fn get_direct_text(el: &XmlNode) -> String {
    let mut out = String::new();
    for child in &el.children {
        match child {
            XmlChild::Text(t) => out.push_str(t),
            XmlChild::Element(e) if e.local_name() == "span" => {
                let role = get_attr(e, "role");
                if role != "x-bg" && role != "x-translation" && role != "x-roman" {
                    out.push_str(&e.text_content());
                }
            }
            _ => {}
        }
    }
    out
}

fn build_line_text(words: &[TtmlWord]) -> String {
    let mut out = String::new();
    let last = words.len().saturating_sub(1);
    for (i, w) in words.iter().enumerate() {
        out.push_str(&w.text);
        if w.has_trailing_space && !w.text.ends_with('-') && i < last {
            out.push(' ');
        }
    }
    out.trim().to_string()
}

fn inline_translation(element: &XmlNode, target_language: &str) -> Option<String> {
    element
        .element_children()
        .into_iter()
        .find(|child| {
            get_attr(child, "role") == "x-translation"
                && translation_language_matches(
                    &child.get_attribute("xml:lang"),
                    target_language,
                )
        })
        .map(|child| child.text_content().trim().to_string())
        .filter(|t| !t.is_empty())
}

fn parse_translations(root: &XmlNode, target_language: &str) -> HashMap<String, String> {
    let mut translations: HashMap<String, String> = HashMap::new();
    fn collect(
        element: &XmlNode,
        target_language: &str,
        translations: &mut HashMap<String, String>,
    ) {
        if element.local_name() == "translation"
            && translation_language_matches(
                &element.get_attribute("xml:lang"),
                target_language,
            )
        {
            for text in element.element_children() {
                if text.local_name() == "text" {
                    let key = get_attr(text, "for");
                    let value = text.text_content().trim().to_string();
                    if !key.trim().is_empty() && !value.trim().is_empty() {
                        translations.insert(key, value);
                    }
                }
            }
        } else {
            for child in element.element_children() {
                collect(child, target_language, translations);
            }
        }
    }
    if let Some(head) = find_child(root, "head") {
        collect(head, target_language, &mut translations);
    }
    translations
}

fn parse_transliterations(root: &XmlNode, global_offset: f64) -> Vec<TtmlLine> {
    let mut result = Vec::new();
    fn walk_for(
        node: &XmlNode,
        offset: f64,
        out: &mut Vec<TtmlLine>,
    ) {
        for child in node.element_children() {
            let name = child.local_name();
            if name == "transliteration" || name == "transliterations" {
                parse_transliteration_element(child, offset, out);
            } else {
                walk_for(child, offset, out);
            }
        }
    }
    fn parse_transliteration_element(
        container: &XmlNode,
        offset: f64,
        out: &mut Vec<TtmlLine>,
    ) {
        for child in container.element_children() {
            let name = child.local_name();
            if name == "transliteration" {
                parse_transliteration_element(child, offset, out);
            } else if name == "text" || name == "p" {
                let attr_for = get_attr(child, "for");
                let attr_key = get_attr(child, "key");
                let attr_id = get_attr(child, "id");
                let line_key = if !attr_for.is_empty() {
                    Some(attr_for)
                } else if !attr_key.is_empty() {
                    Some(attr_key)
                } else if !attr_id.is_empty() {
                    Some(attr_id)
                } else {
                    None
                };
                let mut span_infos: Vec<TtmlWord> = Vec::new();
                let mut first_begin: Option<String> = None;
                let mut last_end: Option<String> = None;
                for (idx, span_child) in child.children.iter().enumerate() {
                    let XmlChild::Element(span_child) = span_child else {
                        continue;
                    };
                    if span_child.local_name() == "span" {
                        let begin = timing_attr(span_child, "begin");
                        let end = timing_attr(span_child, "end");
                        if first_begin.is_none() && !begin.is_empty() {
                            first_begin = Some(begin);
                        }
                        if !end.is_empty() {
                            last_end = Some(end);
                        }
                        let next_text = next_sibling_text(&child.children, idx);
                        parse_word_span(span_child, offset, &mut span_infos, next_text);
                    }
                }
                let mut words: Vec<TtmlWord> = merge_ttml_words(span_infos);
                let raw_line_end = last_end.as_deref().map(parse_time);
                fill_ttml_word_ends(&mut words, raw_line_end);
                let line_text = if words.is_empty() {
                    child.text_content().trim().to_string()
                } else {
                    build_line_text(&words)
                };
                let start_sec = (first_begin
                    .as_deref()
                    .map(parse_time)
                    .or_else(|| words.first().map(|w| w.start_sec))
                    .unwrap_or(0.0))
                    + offset;
                let end_sec = last_end
                    .as_deref()
                    .map(parse_time)
                    .or_else(|| words.last().map(|w| w.end_sec));
                if !line_text.is_empty() {
                    out.push(TtmlLine {
                        text: line_text,
                        start_time: start_sec,
                        end_time: end_sec,
                        words,
                        agent: None,
                        is_background: false,
                        key: line_key,
                        song_part: None,
                        translation: None,
                    });
                }
            }
        }
    }
    walk_for(root, global_offset, &mut result);
    result
}

fn parse_time(time: &str) -> f64 {
    let t = time.trim();
    if let Some(c1) = t.find(':') {
        let c2 = t.rfind(':').unwrap();
        if c1 == c2 {
            let mins = t[..c1].trim().parse::<i64>().unwrap_or(0) as f64;
            let sec = t[c1 + 1..].trim().parse::<f64>().ok().unwrap_or(0.0);
            return mins * 60.0 + sec;
        }
        let hours = t[..c1].trim().parse::<i64>().unwrap_or(0) as f64;
        let mins = t[c1 + 1..c2].trim().parse::<i64>().unwrap_or(0) as f64;
        let sec = t[c2 + 1..].trim().parse::<f64>().ok().unwrap_or(0.0);
        return hours * 3600.0 + mins * 60.0 + sec;
    }
    if let Some(ms) = t.strip_suffix("ms") {
        return ms.parse::<f64>().ok().unwrap_or(0.0) / 1000.0;
    }
    let s = if t.ends_with('s') || t.ends_with('m') || t.ends_with('h') {
        &t[..t.len() - 1]
    } else {
        t
    };
    let v = s.parse::<f64>().ok().unwrap_or(0.0);
    if t.ends_with('m') {
        v * 60.0
    } else if t.ends_with('h') {
        v * 3600.0
    } else {
        v
    }
}

fn collect_plain(element: &XmlNode, out: &mut Vec<String>) {
    if element.local_name() == "p" {
        let text = element.text_content().trim().to_string();
        if !text.is_empty() {
            out.push(text);
        }
        return;
    }
    for child in element.element_children() {
        collect_plain(child, out);
    }
}

#[derive(Clone, Default)]
struct LimusicWord {
    text: String,
    start_ms: i64,
    end_ms: i64,
    bg: bool,
}

impl LimusicWord {
    fn to_mlx_word(&self, has_trailing_space: bool) -> MlxWord {
        MlxWord::new(
            self.text.trim().to_string(),
            self.start_ms,
            self.end_ms,
            has_trailing_space,
        )
    }
}

fn limusic_mlx_words(words: &[LimusicWord]) -> Vec<MlxWord> {
    let last = words.len().saturating_sub(1);
    words
        .iter()
        .enumerate()
        .map(|(index, word)| {
            let has_trailing_space = index < last
                && word
                    .text
                    .chars()
                    .last()
                    .is_some_and(char::is_whitespace);
            word.to_mlx_word(has_trailing_space)
        })
        .collect()
}

#[derive(Clone)]
struct LimusicLine {
    text: String,
    start: Option<i64>,
    end: Option<i64>,
    words: Option<Vec<LimusicWord>>,
    agent: Option<String>,
    romanized: Option<String>,
    romanized_words: Option<Vec<LimusicWord>>,
}

struct LimusicLyrics {
    video_id: String,
    authors: Vec<String>,
    singers: Vec<(String, String)>,
    instrumental: bool,
    lines: Vec<LimusicLine>,
}

fn limusic_req_str(obj: &Map<String, Value>, key: &str) -> Option<String> {
    match obj.get(key)? {
        Value::String(s) => Some(s.clone()),
        _ => None,
    }
}

fn limusic_opt_str(obj: &Map<String, Value>, key: &str) -> Result<Option<String>, ()> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        _ => Err(()),
    }
}

fn limusic_req_i64(obj: &Map<String, Value>, key: &str) -> Option<i64> {
    match obj.get(key)? {
        Value::Number(n) => n.as_i64(),
        _ => None,
    }
}

fn limusic_opt_i64(obj: &Map<String, Value>, key: &str) -> Result<Option<i64>, ()> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n.as_i64().map(Some).ok_or(()),
        _ => Err(()),
    }
}

fn limusic_words(value: &Value) -> Result<Vec<LimusicWord>, ()> {
    let arr = value.as_array().ok_or(())?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let obj = item.as_object().ok_or(())?;
        let text = limusic_req_str(obj, "text").ok_or(())?;
        let start_ms = limusic_req_i64(obj, "start_ms").ok_or(())?;
        let end_ms = limusic_req_i64(obj, "end_ms").ok_or(())?;
        let bg = match obj.get("bg") {
            None => false,
            Some(Value::Bool(b)) => *b,
            _ => return Err(()),
        };
        out.push(LimusicWord {
            text,
            start_ms,
            end_ms,
            bg,
        });
    }
    Ok(out)
}

fn parse_limusic(body: &str) -> Result<LimusicLyrics, ()> {
    let root: Value = serde_json::from_str(body).map_err(|_| ())?;
    let obj = root.as_object().ok_or(())?;
    let video_id = limusic_req_str(obj, "video_id").ok_or(())?;
    let authors = match obj.get("authors") {
        None => Vec::new(),
        Some(Value::Array(arr)) => arr
            .iter()
            .map(|v| v.as_str().map(str::to_string).ok_or(()))
            .collect::<Result<Vec<_>, _>>()?,
        _ => return Err(()),
    };
    let singers = match obj.get("singers") {
        None => Vec::new(),
        Some(Value::Object(m)) => {
            let mut out = Vec::with_capacity(m.len());
            for (k, v) in m {
                let s = v.as_str().ok_or(())?;
                out.push((k.clone(), s.to_string()));
            }
            out
        }
        _ => return Err(()),
    };
    let instrumental = match obj.get("instrumental") {
        None => false,
        Some(Value::Bool(b)) => *b,
        _ => return Err(()),
    };
    let lines_arr = obj
        .get("lines")
        .and_then(Value::as_array)
        .ok_or(())?;
    let mut lines = Vec::with_capacity(lines_arr.len());
    for item in lines_arr {
        let lo = item.as_object().ok_or(())?;
        let text = limusic_req_str(lo, "text").ok_or(())?;
        let start = limusic_opt_i64(lo, "time_ms")?;
        let end = limusic_opt_i64(lo, "end_time_ms")?;
        let words = match lo.get("words") {
            None | Some(Value::Null) => None,
            Some(v) => Some(limusic_words(v)?),
        };
        let agent = limusic_opt_str(lo, "agent")?;
        let romanized = limusic_opt_str(lo, "romanized")?;
        let romanized_words = match lo.get("romanized_words") {
            None | Some(Value::Null) => None,
            Some(v) => Some(limusic_words(v)?),
        };
        lines.push(LimusicLine {
            text,
            start,
            end,
            words,
            agent,
            romanized,
            romanized_words,
        });
    }
    Ok(LimusicLyrics {
        video_id,
        authors,
        singers,
        instrumental,
        lines,
    })
}

pub(crate) fn limusic_to_mlx(
    body: &str,
    video_id: &str,
    title: &str,
    artist: &str,
    is_video_context: bool,
) -> Option<String> {
    let result = parse_limusic(body).ok()?;
    if result.video_id != video_id || result.instrumental || result.lines.is_empty() {
        return None;
    }
    let authors_joined = result
        .authors
        .iter()
        .filter(|a| !a.trim().is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    let authors = if authors_joined.trim().is_empty() {
        None
    } else {
        Some(authors_joined)
    };
    let mut builder = MlxBuilder::new()
        .meta(
            "Limusic",
            is_video_context,
            Some(video_id),
            authors.as_deref(),
            None,
        )
        .song(Some(title), Some(artist), Some(video_id), None, None);
    for (id, name) in &result.singers {
        let kind = if id == "v1000" { "group" } else { "person" };
        builder = builder.agent(id, kind, Some(name));
    }
    let mut skipped_readings: HashMap<i64, usize> = HashMap::new();
    for line in &result.lines {
        let words = line.words.clone().unwrap_or_default();
        let start = line
            .start
            .or_else(|| words.iter().map(|w| w.start_ms).min());
        let end = line.end.or_else(|| words.iter().map(|w| w.end_ms).max());
        if start.is_none() && line.text.trim().is_empty() {
            continue;
        }
        if let Some(s) = start {
            if s < 0 {
                return None;
            }
            if let Some(e) = end {
                if e < s {
                    return None;
                }
            }
        }
        if words.iter().any(|w| w.start_ms < 0 || w.end_ms < w.start_ms) {
            return None;
        }
        match (start, end) {
            (None, _) => {
                builder = builder.unsynced_line(&line.text);
            }
            (Some(start), None) => {
                builder = builder.line(start, &line.text, line.agent.as_deref());
            }
            (Some(start), Some(end)) if words.is_empty() => {
                builder = builder.line_bg(
                    start,
                    end,
                    &line.text,
                    line.agent.as_deref(),
                    None,
                );
            }
            (Some(start), Some(end)) => {
                let mut backing: Vec<LimusicWord> = Vec::new();
                let mut lead: Vec<LimusicWord> = Vec::new();
                for w in words {
                    if w.bg {
                        backing.push(w);
                    } else {
                        lead.push(w);
                    }
                }
                let leading_empty = lead.is_empty();
                let main_source = if leading_empty { &backing } else { &lead };
                let main_words = limusic_mlx_words(main_source);
                let bg_words: Option<Vec<MlxWord>> = if leading_empty {
                    None
                } else {
                    Some(limusic_mlx_words(&backing))
                };
                builder = builder.line_words(
                    start,
                    end,
                    line.agent.as_deref(),
                    &main_words,
                    bg_words.as_deref(),
                    false,
                );
            }
        }
        let time = start.unwrap_or(0);
        let roman_words = line.romanized_words.clone().unwrap_or_default();
        if roman_words
            .iter()
            .any(|w| w.start_ms < 0 || w.end_ms < w.start_ms)
        {
            return None;
        }
        if line
            .romanized
            .as_deref()
            .map_or(true, |s| s.trim().is_empty())
            && roman_words.is_empty()
        {
            *skipped_readings.entry(time).or_insert(0) += 1;
        } else {
            if let Some(skipped) = skipped_readings.remove(&time) {
                for _ in 0..skipped {
                    builder = builder.roman_line_text(time, "");
                }
            }
            if let (Some(start), Some(end)) = (start, end) {
                if !roman_words.is_empty() {
                    let mut backing: Vec<LimusicWord> = Vec::new();
                    let mut lead: Vec<LimusicWord> = Vec::new();
                    for w in roman_words {
                        if w.bg {
                            backing.push(w);
                        } else {
                            lead.push(w);
                        }
                    }
                    let leading_empty = lead.is_empty();
                    let main_source = if leading_empty { &backing } else { &lead };
                    let main_words = limusic_mlx_words(main_source);
                    let bg_words: Option<Vec<MlxWord>> = if leading_empty {
                        None
                    } else {
                        Some(limusic_mlx_words(&backing))
                    };
                    builder = builder.roman_line_words(
                        start,
                        end,
                        line.agent.as_deref(),
                        &main_words,
                        bg_words.as_deref(),
                    );
                    continue;
                }
            }
            let roman_text = line
                .romanized
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    roman_words
                        .iter()
                        .map(|w| w.text.as_str())
                        .collect::<String>()
                });
            builder = builder.roman_line_text(time, &roman_text);
        }
    }
    Some(builder.build())
}
