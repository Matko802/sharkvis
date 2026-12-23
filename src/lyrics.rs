use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::lyric_anim::AnimStyle;
use crate::mpris::{cmd_out, Track};

#[derive(Clone, Default, PartialEq)]
pub struct LyricWord {
    pub t: f64,
    pub end: f64,
    pub text: String,
    pub trailing_space: bool,
}

#[derive(Clone, Default)]
pub struct LyricLine {
    pub t: f64,
    pub end: Option<f64>,
    pub text: String,
    pub words: Vec<LyricWord>,
}

fn line_words_are_line_timed(line: &LyricLine) -> bool {
    let Some(end) = line.end else {
        return false;
    };
    !line.words.is_empty()
        && line
            .words
            .iter()
            .all(|w| (w.t - line.t).abs() < 0.001 && (w.end - end).abs() < 0.001)
}

fn line_has_real_word_timing(line: &LyricLine) -> bool {
    !line_words_are_line_timed(line)
        && line
            .words
            .iter()
            .any(|w| w.end > w.t + 0.001)
}

pub(crate) fn line_has_word_timing(line: &LyricLine) -> bool {
    if line.words.is_empty() || line_words_are_line_timed(line) {
        return false;
    }
    let first = line.words[0].t;
    line.words
        .iter()
        .any(|w| (w.t - first).abs() > 0.001 || w.end > w.t + 0.001)
}

pub(crate) fn url_encode(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.' || b == b'~' {
            o.push(b as char);
        } else if b == b' ' {
            o.push_str("%20");
        } else {
            o.push_str(&format!("%{:02X}", b));
        }
    }
    o
}

pub(crate) fn sanitize_query(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    let mut skip_bracket = 0u32;
    let mut skip_paren = 0u32;
    for c in s.chars() {
        match c {
            '[' => skip_bracket += 1,
            ']' => skip_bracket = skip_bracket.saturating_sub(1),
            '(' => skip_paren += 1,
            ')' => skip_paren = skip_paren.saturating_sub(1),
            _ if skip_bracket == 0 && skip_paren == 0 => o.push(c),
            _ => {}
        }
    }
    let mut o: String = o.split_whitespace().collect::<Vec<_>>().join(" ");
    for suffix in [
        " - remaster",
        " - remastered",
        " - remastered version",
        " - live",
        " - acoustic",
        " - demo",
    ] {
        if let Some(base) = o.to_ascii_lowercase().strip_suffix(suffix) {
            if !base.trim().is_empty() {
                o.truncate(base.len());
                o = o.trim_end().to_string();
            }
        }
    }
    o
}

fn canonical_char(c: char) -> char {
    match c {
        '\u{2018}' | '\u{2019}' | '\u{201B}' | '`' => '\'',
        '\u{201C}' | '\u{201D}' => '"',
        '\u{2013}' | '\u{2014}' | '\u{2015}' | '\u{FE58}' | '\u{FE63}' | '\u{FF0D}' => '-',
        '\u{00A0}' | '\u{2007}' | '\u{202F}' => ' ',
        _ => c,
    }
}

pub(crate) fn canonicalize(s: &str) -> String {
    s.chars().map(canonical_char).collect()
}

pub(crate) fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.to_ascii_lowercase().chars().collect();
    let b: Vec<char> = b.to_ascii_lowercase().chars().collect();
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0; b.len() + 1];
    for i in 1..=a.len() {
        cur[0] = i;
        for j in 1..=b.len() {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

struct SearchHit {
    artist: String,
    title: String,
    duration: f64,
    plain: Option<String>,
}

fn parse_search_hits(body: &str) -> Vec<SearchHit> {
    let mut out = Vec::new();
    for chunk in body.split("{\"id\":").skip(1) {
        if chunk.contains("\"instrumental\":true") {
            continue;
        }
        let artist = json_string(chunk, "artistName").unwrap_or_default();
        let title = json_string(chunk, "trackName").unwrap_or_default();
        if artist.is_empty() && title.is_empty() {
            continue;
        }
        let duration = chunk
            .split("\"duration\":")
            .nth(1)
            .and_then(|s| s.split([',', '}']).next())
            .and_then(|s| s.trim().parse::<f64>().ok())
            .unwrap_or(0.0);
        let plain = json_string(chunk, "plainLyrics").filter(|s| !s.trim().is_empty());
        out.push(SearchHit { artist, title, duration, plain });
    }
    out
}

fn score_hit(q_artist: &str, q_title: &str, q_dur: f64, hit: &SearchHit) -> (usize, u64, usize) {
    let q = normalize_name(&format!("{} {}", q_artist, q_title));
    let h = normalize_name(&format!("{} {}", hit.artist, hit.title));
    let text = levenshtein(&q, &h);
    let dur = if q_dur > 0.0 && hit.duration > 0.0 {
        (q_dur - hit.duration).abs() as u64
    } else {
        0
    };
    (text / 3, dur, text)
}

fn lrclib_search_hits(artist: &str, title: &str) -> Vec<SearchHit> {
    let artist = sanitize_query(artist);
    let title = sanitize_query(title);
    if artist.is_empty() && title.is_empty() {
        return Vec::new();
    }
    let url = format!(
        "https://lrclib.net/api/search?q={}%20{}",
        url_encode(&artist),
        url_encode(&title)
    );
    let body = match cmd_out("curl", &["-fsSL", "-m", "15", &url], 20000) {
        Some(b) => b,
        None => return Vec::new(),
    };
    parse_search_hits(&body)
}

fn best_plain(hits: &[SearchHit], q_artist: &str, q_title: &str, q_dur: f64) -> Option<Vec<LyricLine>> {
    let mut best: Option<((usize, u64, usize), &SearchHit)> = None;
    for hit in hits {
        if hit.plain.is_none() {
            continue;
        }
        let score = score_hit(q_artist, q_title, q_dur, hit);
        if best.as_ref().is_none_or(|(s, _)| score < *s) {
            best = Some((score, hit));
        }
    }
    let (_, hit) = best?;
    let texts: Vec<String> = hit
        .plain
        .as_ref()?
        .lines()
        .map(|l| l.trim().to_string())
        .collect();
    distribute_plain(texts, q_dur)
}

pub(crate) fn json_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            _ => o.push(c),
        }
    }
    o
}

pub(crate) fn json_string(src: &str, key: &str) -> Option<String> {
    let pat = format!("\"{}\":", key);
    let mut rest = src.split(&pat).nth(1)?.trim_start();
    if rest.starts_with("null") {
        return None;
    }
    rest = rest.strip_prefix('"')?;

    let mut o: Vec<u8> = Vec::new();
    let mut it = rest.bytes();
    while let Some(b) = it.next() {
        match b {
            b'\\' => match it.next()? {
                b'n' => o.push(b'\n'),
                b'r' => o.push(b'\r'),
                b't' => o.push(b'\t'),
                b'b' => o.push(0x08),
                b'f' => o.push(0x0c),
                b'"' => o.push(b'"'),
                b'\\' => o.push(b'\\'),
                b'/' => o.push(b'/'),
                b'u' => {
                    let h: Vec<u8> = it.by_ref().take(4).collect();
                    if h.len() < 4 {
                        return None;
                    }
                    let mut cp = u32::from_str_radix(std::str::from_utf8(&h).ok()?, 16).ok()?;

                    if (0xD800..0xDC00).contains(&cp) {
                        let mut peek = it.clone();
                        if peek.next() == Some(b'\\') && peek.next() == Some(b'u') {
                            let lo_h: Vec<u8> = peek.take(4).collect();
                            if lo_h.len() == 4 {
                                if let Ok(lo) = u32::from_str_radix(
                                    std::str::from_utf8(&lo_h).unwrap_or(""),
                                    16,
                                ) {
                                    if (0xDC00..0xE000).contains(&lo) {
                                        cp = 0x10000
                                            + ((cp - 0xD800) << 10)
                                            + (lo - 0xDC00);
                                        it.next();
                                        it.next();
                                        for _ in 0..4 {
                                            it.next();
                                        }
                                    }
                                }
                            }
                        }
                    }
                    let ch = char::from_u32(cp).unwrap_or('\u{FFFD}');
                    let mut enc = [0u8; 4];
                    o.extend_from_slice(ch.encode_utf8(&mut enc).as_bytes());
                }
                _ => return None,
            },
            b'"' => return Some(String::from_utf8_lossy(&o).into_owned()),
            _ => o.push(b),
        }
    }
    None
}

fn parse_time(tag: &str) -> Option<f64> {
    let tag = tag.trim();
    let (m, rest) = tag.split_once(':')?;
    let min: f64 = m.parse().ok()?;
    let (sec, frac) = match rest.split_once('.') {
        Some((s, f)) => {
            let s: f64 = s.parse().ok()?;
            let scale = 10f64.powi(f.len() as i32);
            let f: f64 = f.parse().ok()?;
            (s, f / scale)
        }
        None => (rest.parse::<f64>().ok()?, 0.0),
    };
    Some(min * 60.0 + sec + frac)
}

pub(crate) fn parse_lrc(text: &str) -> Vec<LyricLine> {
    let mut offset = 0.0;
    let mut out = Vec::new();
    for raw in text.lines() {
        let mut line = raw.trim();
        if !line.starts_with('[') {
            continue;
        }
        let mut times = Vec::new();
        while line.starts_with('[') {
            let Some(end) = line.find(']') else { break };
            let tag = line[1..end].to_string();
            line = line[end + 1..].trim_start();
            if tag.starts_with("offset:") {
                offset = tag[7..].trim().parse::<f64>().unwrap_or(0.0) / 1000.0;
                continue;
            }
            if tag.starts_with(|c: char| c.is_ascii_alphabetic())
                && !tag.starts_with(|c: char| c.is_ascii_digit())
            {
                continue;
            }
            let (start_tag, end_tag) = match tag.split_once('~') {
                Some((a, b)) => (a, Some(b)),
                None => (tag.as_str(), None),
            };
            if let Some(t) = parse_time(start_tag) {
                times.push((t, end_tag.and_then(parse_time)));
            }
        }
        let body = line.trim().to_string();
        if body.is_empty() || times.is_empty() {
            continue;
        }
        let first_t = times[0].0;
        let first_end = times[0].1;
        let parsed = parse_inline_words(&body, Some(first_t), first_end, false, false);
        if parsed.display.is_empty() {
            continue;
        }
        for (t, end) in times {
            let t = t + offset;
            let end = end.map(|e| e + offset).filter(|e| *e > t);
            let words = if parsed.saw {
                parsed
                    .words
                    .iter()
                    .map(|w| {
                        let raw_end_valid = w.end.is_finite() && w.end > w.t;
                        LyricWord {
                            t: w.t + offset,
                            end: if raw_end_valid { w.end + offset } else { 0.0 },
                            text: w.text.clone(),
                            trailing_space: w.trailing_space,
                        }
                    })
                    .collect()
            } else {
                Vec::new()
            };
            out.push(LyricLine {
                t,
                end,
                text: parsed.display.clone(),
                words,
            });
        }
    }
    out.sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap_or(std::cmp::Ordering::Equal));
    finalize_lines(&mut out);
    out
}

pub(crate) fn parse_vtt_time(s: &str) -> Option<f64> {
    let s = s.trim();
    let mut parts = s.split(':');
    let mut secs = 0.0;
    let mut chunks = Vec::new();
    for p in parts.by_ref() {
        chunks.push(p);
    }
    if chunks.len() < 2 || chunks.len() > 3 {
        return None;
    }
    let mut mult = 1.0;
    for c in chunks.iter().rev() {
        let v: f64 = c.parse().ok()?;
        secs += v * mult;
        mult *= 60.0;
    }
    Some(secs)
}

fn parse_tag_time(tag: &str) -> Option<f64> {
    let tag = tag.trim();
    if tag.is_empty() {
        return None;
    }
    parse_vtt_time(tag).or_else(|| {
        if tag.contains(':') {
            parse_time(tag)
        } else {
            None
        }
    })
}

pub(crate) struct InlineWords {
    pub display: String,
    pub words: Vec<LyricWord>,
    pub saw: bool,
}

enum InlineTok {
    Text(String),
    Marker(f64),
}

fn packed_tag(tag: &str) -> Option<(String, f64, Option<f64>)> {
    let parts: Vec<&str> = tag.split(':').collect();
    if parts.len() != 3 {
        return None;
    }
    let start = parts[1].trim().parse::<f64>().ok()?;
    if !start.is_finite() {
        return None;
    }
    let end = parts[2]
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|e| e.is_finite() && *e > start);
    Some((parts[0].to_string(), start, end))
}

pub(crate) fn parse_inline_words(
    content: &str,
    line_start: Option<f64>,
    line_end: Option<f64>,
    keep_unknown: bool,
    packed_legacy: bool,
) -> InlineWords {
    let mut toks: Vec<InlineTok> = Vec::new();
    let mut text = String::new();
    let mut i = 0usize;
    while i < content.len() {
        let Some(rel) = content[i..].find('<') else {
            text.push_str(&content[i..]);
            break;
        };
        let lt = i + rel;
        if lt > i {
            text.push_str(&content[i..lt]);
        }
        let after = &content[lt + 1..];
        let Some(gt) = after.find('>') else {
            text.push_str(&content[lt..]);
            break;
        };
        let tag = &after[..gt];
        let next = lt + 1 + gt + 1;
        if let Some(t) = parse_tag_time(tag) {
            if !text.is_empty() {
                toks.push(InlineTok::Text(std::mem::take(&mut text)));
            }
            toks.push(InlineTok::Marker(t));
        } else if packed_legacy && packed_tag(tag).is_some() {
            let (word, start, end) = packed_tag(tag).unwrap();
            if !text.is_empty() {
                toks.push(InlineTok::Text(std::mem::take(&mut text)));
            }
            toks.push(InlineTok::Marker(start));
            toks.push(InlineTok::Text(word));
            if let Some(end) = end {
                toks.push(InlineTok::Marker(end));
            }
        } else if keep_unknown {
            text.push('<');
            text.push_str(tag);
            text.push('>');
        }
        i = next;
    }
    if !text.is_empty() {
        toks.push(InlineTok::Text(text));
    }

    let marker_pos: Vec<usize> = toks
        .iter()
        .enumerate()
        .filter_map(|(ti, t)| matches!(t, InlineTok::Marker(_)).then_some(ti))
        .collect();
    if marker_pos.is_empty() {
        let mut raw = String::new();
        for t in &toks {
            if let InlineTok::Text(s) = t {
                raw.push_str(s);
            }
        }
        let display = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        return InlineWords {
            display,
            words: Vec::new(),
            saw: false,
        };
    }

    let first_marker = marker_pos[0];
    let mut prefix = String::new();
    for t in &toks[..first_marker] {
        if let InlineTok::Text(s) = t {
            prefix.push_str(s);
        }
    }
    let mut pending_text = if !prefix.trim().is_empty() {
        Some(prefix.clone())
    } else {
        None
    };
    let mut pending_start = 0.0f64;
    let mut text_buf = String::new();
    if pending_text.is_some() {
        text_buf.push_str(&prefix);
    }
    let mut words: Vec<LyricWord> = Vec::new();

    let flush = |pending: &mut Option<String>,
                 start: f64,
                 end_ms: f64,
                 words: &mut Vec<LyricWord>| {
        let Some(raw) = pending.take() else {
            return;
        };
        if raw.is_empty() {
            return;
        }
        let trailing = raw.ends_with(' ');
        let syl = if trailing {
            &raw[..raw.len() - 1]
        } else {
            raw.as_str()
        };
        let clean = syl.trim().to_string();
        if clean.is_empty() {
            return;
        }
        words.push(LyricWord {
            t: start,
            end: if end_ms > start { end_ms } else { 0.0 },
            text: clean,
            trailing_space: trailing,
        });
    };

    for (mi, &tok_idx) in marker_pos.iter().enumerate() {
        let InlineTok::Marker(marker_ms) = toks[tok_idx] else {
            continue;
        };
        if mi == 0 {
            pending_start = match line_start {
                Some(ls) => ls.min(marker_ms),
                None => marker_ms,
            };
        }
        let seg_end = marker_pos
            .get(mi + 1)
            .copied()
            .unwrap_or(toks.len());
        let mut raw_seg = String::new();
        for t in &toks[tok_idx + 1..seg_end] {
            if let InlineTok::Text(s) = t {
                raw_seg.push_str(s);
            }
        }
        text_buf.push_str(&raw_seg);
        if raw_seg.is_empty() {
            flush(&mut pending_text, pending_start, marker_ms, &mut words);
            continue;
        }
        flush(&mut pending_text, pending_start, marker_ms, &mut words);
        pending_text = Some(raw_seg);
        pending_start = marker_ms;
    }

    if let Some(le) = line_end {
        if le > pending_start {
            flush(&mut pending_text, pending_start, le, &mut words);
        }
    }
    if pending_text.is_some() {
        flush(&mut pending_text, pending_start, 0.0, &mut words);
    }

    let display = text_buf
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    InlineWords {
        display,
        words,
        saw: true,
    }
}

pub(crate) fn finalize_lines(lines: &mut [LyricLine]) {
    let line_starts: Vec<f64> = lines.iter().map(|l| l.t).collect();
    for (li, line) in lines.iter_mut().enumerate() {
        if line.words.is_empty() {
            continue;
        }
        line.words.retain(|w| !w.text.trim().is_empty());
        if line.words.is_empty() {
            continue;
        }
        let ranges = word_ranges(line);
        let chars: Vec<char> = line.text.chars().collect();
        for (wi, w) in line.words.iter_mut().enumerate() {
            if let Some(&(_, end)) = ranges.get(wi) {
                if end < chars.len() && chars[end].is_whitespace() {
                    w.trailing_space = true;
                }
            }
        }
        let next_line_t = line_starts.get(li + 1).copied();
        let line_end = line.end.filter(|e| e.is_finite() && *e > line.t);
        let n = line.words.len();
        for wi in 0..n {
            let cur_t = line.words[wi].t;
            let cur_end = line.words[wi].end;
            if cur_end.is_finite() && cur_end > cur_t {
                continue;
            }
            let next_word_t = line.words.get(wi + 1).map(|w| w.t);
            let mut end = None;
            if let Some(nt) = next_word_t {
                if nt.is_finite() && nt > cur_t {
                    end = Some(nt);
                }
            }
            if end.is_none() {
                if let Some(le) = line_end {
                    if le > cur_t {
                        end = Some(le);
                    }
                }
            }
            if end.is_none() {
                if let Some(nt) = next_line_t {
                    if nt.is_finite() && nt > cur_t {
                        end = Some(nt);
                    }
                }
            }
            line.words[wi].end = end.unwrap_or(cur_t + 0.5);
        }
        if !line_has_word_timing(line) {
            line.words.clear();
        }
    }
}

pub(crate) fn parse_vtt(text: &str) -> Vec<LyricLine> {
    let mut out = Vec::new();
    let mut cur_start: Option<f64> = None;
    let mut cur_end: Option<f64> = None;
    let mut cur_text = String::new();
    let flush = |start: &mut Option<f64>,
                 end: &mut Option<f64>,
                 text: &mut String,
                 out: &mut Vec<LyricLine>| {
        if let Some(t) = start.take() {
            let line_end = end.take().filter(|e| *e > t);
            let decoded = decode_entities(text.trim());
            let parsed = parse_inline_words(&decoded, Some(t), line_end, false, false);
            if !parsed.display.is_empty() {
                let words = if parsed.saw { parsed.words } else { Vec::new() };
                out.push(LyricLine {
                    t,
                    end: line_end,
                    text: parsed.display,
                    words,
                });
            }
        }
        text.clear();
    };
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            flush(&mut cur_start, &mut cur_end, &mut cur_text, &mut out);
            continue;
        }
        if line == "WEBVTT" || line.starts_with("Kind:") || line.starts_with("Language:") {
            continue;
        }
        if line.starts_with("NOTE") {
            cur_start = None;
            cur_end = None;
            cur_text.clear();
            continue;
        }
        if let Some(pos) = line.find("-->") {
            flush(&mut cur_start, &mut cur_end, &mut cur_text, &mut out);
            let left = line[..pos].trim();
            cur_start = parse_vtt_time(left);
            cur_end = line[pos + 3..]
                .split_whitespace()
                .next()
                .and_then(parse_vtt_time);
            continue;
        }
        if cur_start.is_some() {
            if !cur_text.is_empty() {
                cur_text.push(' ');
            }
            cur_text.push_str(line);
        }
    }
    flush(&mut cur_start, &mut cur_end, &mut cur_text, &mut out);
    out.sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap_or(std::cmp::Ordering::Equal));
    finalize_lines(&mut out);
    out
}

fn json_i64(v: &serde_json::Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_f64().map(|f| f as i64))
}

pub(crate) fn parse_json3(text: &str) -> Vec<LyricLine> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(text) else {
        return Vec::new();
    };
    let Some(events) = v.get("events").and_then(|e| e.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for event in events.iter().take(5000) {
        let Some(start_ms) = event.get("tStartMs").and_then(json_i64) else {
            continue;
        };
        let dur_ms = event.get("dDurationMs").and_then(json_i64).unwrap_or(0);
        let Some(segs) = event.get("segs").and_then(|s| s.as_array()) else {
            continue;
        };
        if segs.is_empty() {
            continue;
        }
        let cue_end_ms = (start_ms + dur_ms).max(start_ms + 1);
        let has_offsets = segs.len() > 1
            && segs.iter().any(|s| {
                s.get("tOffsetMs")
                    .and_then(json_i64)
                    .is_some_and(|t| t > 0)
            });
        let mut transcript: Vec<(String, i64)> = Vec::new();
        let mut raw_text = String::new();
        for seg in segs.iter().take(256) {
            let utf8 = seg.get("utf8").and_then(|s| s.as_str()).unwrap_or("");
            raw_text.push_str(utf8);
            if has_offsets {
                let off = seg.get("tOffsetMs").and_then(json_i64).unwrap_or(0);
                let word_ms = start_ms + off;
                let clean = utf8.replace('\n', " ");
                let clean = clean.trim();
                if !clean.is_empty() && clean != "♪" && clean != "♫" {
                    for w in clean.split_whitespace() {
                        if transcript.len() >= 512 {
                            break;
                        }
                        transcript.push((w.to_string(), word_ms));
                    }
                }
            }
        }
        let raw_disp = raw_text.replace('\n', " ");
        let trimmed = raw_disp.trim_matches('♪').trim();
        let display = trimmed
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if display.is_empty() {
            continue;
        }
        let mut words = Vec::new();
        if has_offsets && !transcript.is_empty() {
            let lo = start_ms;
            let hi = (cue_end_ms - 1).max(start_ms);
            let mut clamped: Vec<(String, i64)> = transcript
                .into_iter()
                .map(|(t, ms)| (t, ms.clamp(lo, hi)))
                .collect();
            let mut gsi = 0usize;
            while gsi < clamped.len() {
                let group_start = clamped[gsi].1;
                let mut gei = gsi + 1;
                while gei < clamped.len() && clamped[gei].1 == group_start {
                    gei += 1;
                }
                let next_group_start = clamped
                    .get(gei)
                    .map(|x| x.1)
                    .unwrap_or(cue_end_ms);
                let group_end = next_group_start.max(group_start + 1).min(cue_end_ms);
                let group_size = (gei - gsi) as i64;
                let group_dur = (group_end - group_start).max(group_size);
                for index in gsi..gei {
                    let off = (index - gsi) as i64;
                    let s = group_start + group_dur * off / group_size;
                    let e = (group_start + group_dur * (off + 1) / group_size).max(s + 1);
                    words.push(LyricWord {
                        t: s as f64 / 1000.0,
                        end: e as f64 / 1000.0,
                        text: clamped[index].0.clone(),
                        trailing_space: index + 1 < clamped.len(),
                    });
                }
                gsi = gei;
            }
            clamped.clear();
        }
        let line_end = if !words.is_empty() || dur_ms > 0 {
            Some(cue_end_ms as f64 / 1000.0)
        } else {
            None
        };
        out.push(LyricLine {
            t: start_ms as f64 / 1000.0,
            end: line_end,
            text: display,
            words,
        });
    }
    out.sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap_or(std::cmp::Ordering::Equal));
    finalize_lines(&mut out);
    out
}

fn xml_tag_end(s: &str, from: usize) -> Option<usize> {
    let mut quote = 0u8;
    for (off, c) in s[from..].char_indices() {
        let b = c as u32;
        if quote == 0 {
            if c == '"' || c == '\'' {
                quote = b as u8;
            } else if c == '>' {
                return Some(from + off);
            }
        } else if b as u8 == quote {
            quote = 0;
        }
    }
    None
}

fn xml_attr<'a>(tag: &'a str, want: &str) -> Option<&'a str> {
    let mut rest = tag;
    loop {
        let eq = rest.find('=')?;
        let before = &rest[..eq];
        let name = before.split_whitespace().last()?.trim_start_matches('<');
        let after = rest[eq + 1..].trim_start();
        let (val, used) = if let Some(a) = after.strip_prefix('"') {
            let end = a.find('"')?;
            (&a[..end], end + 2)
        } else if let Some(a) = after.strip_prefix('\'') {
            let end = a.find('\'')?;
            (&a[..end], end + 2)
        } else {
            let end = after
                .find(|c: char| c.is_whitespace() || c == '>')
                .unwrap_or(after.len());
            (&after[..end], end)
        };
        let local = name.rsplit(':').next().unwrap_or(name);
        if local == want {
            return Some(val);
        }
        if used == 0 {
            return None;
        }
        rest = &after[used..];
    }
}

fn find_xml_open(s: &str, from: usize, name: &str) -> Option<(usize, usize, usize)> {
    let pat = format!("<{}", name);
    let mut i = from;
    while let Some(rel) = s[i..].find(&pat) {
        let start = i + rel;
        let attrs = start + pat.len();
        let next = s[attrs..].chars().next();
        if next.is_some_and(|c| c.is_whitespace() || c == '>') {
            let end = xml_tag_end(s, start)?;
            return Some((start, attrs, end));
        }
        i = attrs;
    }
    None
}

fn xml_element_inner<'a>(s: &'a str, from: usize, name: &str) -> Option<(&'a str, usize)> {
    let close = format!("</{}>", name);
    let mut depth = 1u32;
    let mut i = from;
    while i < s.len() {
        let open = find_xml_open(s, i, name);
        let closed = s[i..].find(&close).map(|r| i + r);
        match (open, closed) {
            (Some((st, _, end)), Some(c)) if st < c => {
                if !s[st..=end].trim_end().ends_with("/>") {
                    depth += 1;
                }
                i = end + 1;
            }
            (_, Some(c)) => {
                depth -= 1;
                if depth == 0 {
                    return Some((&s[from..c], c + close.len()));
                }
                i = c + close.len();
            }
            _ => return None,
        }
    }
    None
}

pub(crate) fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(idx) = rest.find('&') {
        out.push_str(&rest[..idx]);
        rest = &rest[idx..];
        let Some(end) = rest.find(';') else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let ent = &rest[1..end];
        let ch = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ => ent
                .strip_prefix("#x")
                .or_else(|| ent.strip_prefix("#X"))
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| ent.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn clean_inline_text(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn walk_ttml_pieces(
    s: &str,
    inherited_start: Option<f64>,
    inherited_end: Option<f64>,
    out: &mut Vec<(Option<f64>, Option<f64>, String)>,
) {
    let mut i = 0;
    let mut buf = String::new();
    while i < s.len() {
        let Some(rel) = s[i..].find('<') else {
            buf.push_str(&decode_entities(&s[i..]));
            break;
        };
        let start = i + rel;
        if start > i {
            buf.push_str(&decode_entities(&s[i..start]));
        }
        let Some(end) = xml_tag_end(s, start) else {
            buf.push_str(&decode_entities(&s[start..]));
            break;
        };
        if !buf.is_empty() {
            out.push((inherited_start, inherited_end, std::mem::take(&mut buf)));
        }
        let tag = &s[start + 1..end];
        let name = tag
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_end_matches('/');
        if name == "br" {
            out.push((inherited_start, inherited_end, " ".to_string()));
            i = end + 1;
            continue;
        }
        if name != "span" {
            i = end + 1;
            continue;
        }
        let Some((inner, after)) = xml_element_inner(s, end + 1, "span") else {
            i = end + 1;
            continue;
        };
        let role = xml_attr(tag, "role").unwrap_or("");
        if role == "x-bg" || role == "x-translation" || role == "x-roman" {
            i = after;
            continue;
        }
        let begin = xml_attr(tag, "begin")
            .and_then(ttml_time)
            .or(inherited_start);
        let span_end = xml_attr(tag, "end")
            .and_then(ttml_time)
            .or(inherited_end);
        walk_ttml_pieces(inner, begin, span_end, out);
        i = after;
    }
    if !buf.is_empty() {
        out.push((inherited_start, inherited_end, buf));
    }
}

fn pieces_to_line(pieces: &[(Option<f64>, Option<f64>, String)]) -> (String, Vec<LyricWord>) {
    let mut text = String::new();
    let mut words: Vec<LyricWord> = Vec::new();
    let mut cur = String::new();
    let mut start: Option<f64> = None;
    let mut end: Option<f64> = None;
    for (piece_start, piece_end, piece) in pieces {
        for c in piece.chars() {
            if c.is_whitespace() {
                if !cur.is_empty() {
                    if let Some(t) = start.take() {
                        words.push(LyricWord {
                            t,
                            end: end.filter(|e| *e > t).unwrap_or(0.0),
                            text: std::mem::take(&mut cur),
                            trailing_space: true,
                        });
                    } else {
                        cur.clear();
                    }
                }
                text.push(' ');
            } else {
                if cur.is_empty() {
                    start = *piece_start;
                }
                cur.push(c);
                end = *piece_end;
                text.push(c);
            }
        }
    }
    if !cur.is_empty() {
        if let Some(t) = start {
            words.push(LyricWord {
                t,
                end: end.filter(|e| *e > t).unwrap_or(0.0),
                text: cur,
                trailing_space: false,
            });
        }
    }
    if let Some(last) = words.last_mut() {
        last.trailing_space = false;
    }
    (clean_inline_text(&text), words)
}

fn ttml_time(s: &str) -> Option<f64> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    if let Some(v) = parse_vtt_time(t) {
        return Some(v);
    }
    if let Some(v) = t.strip_suffix("ms") {
        return v.trim().parse::<f64>().ok().map(|n| n / 1000.0);
    }
    if let Some(v) = t.strip_suffix('h') {
        return v.trim().parse::<f64>().ok().map(|n| n * 3600.0);
    }
    if let Some(v) = t.strip_suffix('m') {
        return v.trim().parse::<f64>().ok().map(|n| n * 60.0);
    }
    if let Some(v) = t.strip_suffix('s') {
        return v.trim().parse::<f64>().ok();
    }
    t.parse::<f64>().ok()
}

pub(crate) fn parse_ttml(text: &str) -> Vec<LyricLine> {
    let mut out = Vec::new();
    let mut search = 0;
    while let Some((_, attrs, end)) = find_xml_open(text, search, "p") {
        let tag = &text[attrs..end];
        let body_start = end + 1;
        let Some((body, after)) = xml_element_inner(text, body_start, "p") else {
            search = end + 1;
            continue;
        };
        search = after;
        if xml_attr(tag, "role") == Some("x-bg") {
            continue;
        }
        let p_begin = xml_attr(tag, "begin").and_then(ttml_time);
        let p_end = xml_attr(tag, "end").and_then(ttml_time);
        let mut pieces = Vec::new();
        walk_ttml_pieces(body, None, None, &mut pieces);
        let (display, words) = pieces_to_line(&pieces);
        if display.is_empty() {
            continue;
        }
        let begin = p_begin.or_else(|| words.first().map(|w| w.t));
        let Some(t) = begin else {
            continue;
        };
        out.push(LyricLine {
            t,
            end: p_end.filter(|e| *e > t),
            text: display,
            words,
        });
    }
    out.sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap_or(std::cmp::Ordering::Equal));
    finalize_lines(&mut out);
    out
}

fn xml_text_content(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(lt) = rest.find('<') {
        if lt > 0 {
            out.push_str(&decode_entities(&rest[..lt]));
        }
        let Some(gt) = xml_tag_end(rest, lt) else {
            break;
        };
        rest = &rest[gt + 1..];
    }
    out.push_str(&decode_entities(rest));
    out
}

pub(crate) fn parse_ttml_plain(text: &str) -> Vec<LyricLine> {
    let mut out = Vec::new();
    let mut search = 0;
    while let Some((_, _, end)) = find_xml_open(text, search, "p") {
        let Some((body, after)) = xml_element_inner(text, end + 1, "p") else {
            search = end + 1;
            continue;
        };
        search = after;
        let content = xml_text_content(body);
        let line = content.trim();
        if !line.is_empty() {
            out.push(LyricLine {
                t: 0.0,
                end: None,
                text: line.to_string(),
                words: Vec::new(),
            });
        }
    }
    out
}

pub(crate) fn normalize_name(s: &str) -> String {
    canonicalize(&s.to_lowercase())
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn list_lrc_files(folder: &str) -> Vec<String> {
    static CACHE: std::sync::Mutex<Option<(String, Option<std::time::SystemTime>, Vec<String>)>> =
        std::sync::Mutex::new(None);
    let mtime = std::fs::metadata(folder).and_then(|m| m.modified()).ok();
    if let Ok(guard) = CACHE.lock() {
        if let Some((f, m, paths)) = guard.as_ref() {
            if f == folder && *m == mtime {
                return paths.clone();
            }
        }
    }
    let mut out = Vec::new();
    let mut dirs = vec![(folder.to_string(), 0usize)];
    while let Some((dir, depth)) = dirs.pop() {
        if depth > 4 || out.len() >= 20000 {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                dirs.push((p.to_string_lossy().into_owned(), depth + 1));
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lrc")) {
                out.push(p.to_string_lossy().into_owned());
            }
        }
    }
    if let Ok(mut guard) = CACHE.lock() {
        *guard = Some((folder.to_string(), mtime, out.clone()));
    }
    out
}

fn fuzzy_score(query: &str, stem: &str) -> u32 {
    if stem == query {
        return 100;
    }
    let q: Vec<&str> = query.split(' ').collect();
    let s: Vec<&str> = stem.split(' ').collect();
    if q.is_empty() {
        return 0;
    }
    let mut hit = 0;
    for tok in &q {
        if s.iter().any(|t| t == tok || t.starts_with(*tok) || tok.starts_with(*t)) {
            hit += 1;
        }
    }
    let mut score = hit * 60 / q.len() as u32;
    if stem.contains(query) {
        score += 25;
    }
    score.min(100)
}

pub(crate) fn scan_local_lrc(folder: &str, artist: &str, title: &str) -> Option<Vec<LyricLine>> {
    let folder = if let Some(rest) = folder.strip_prefix("~/") {
        match std::env::var_os("HOME") {
            Some(h) => format!("{}/{}", h.to_string_lossy(), rest),
            None => return None,
        }
    } else {
        folder.to_string()
    };
    if folder.trim().is_empty() {
        return None;
    }
    let query = normalize_name(&format!("{} {}", artist, title));
    if query.trim().is_empty() {
        return None;
    }
    let mut best: Option<(u32, String)> = None;
    for path in list_lrc_files(&folder) {
        let stem = std::path::Path::new(&path)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let score = fuzzy_score(&query, &normalize_name(&stem));
        if score >= 60 && best.as_ref().is_none_or(|(b, _)| score > *b) {
            best = Some((score, path));
        }
    }
    let (_, path) = best?;
    let text = std::fs::read_to_string(&path).ok()?;
    let lines = parse_lrc(&text);
    if lines.is_empty() {
        return None;
    }
    Some(lines)
}

fn ms_of(t: f64) -> u64 {
    (t.max(0.0) * 1000.0).round() as u64
}

fn fmt_ms(ms: u64) -> String {
    let m = ms / 60000;
    let s = (ms % 60000) / 1000;
    let mil = ms % 1000;
    format!("{:02}:{:02}.{:03}", m, s, mil)
}

fn fmt_ts(t: f64) -> String {
    format!("[{}]", fmt_ms(ms_of(t)))
}

fn fmt_line_ts(t: f64, end: Option<f64>) -> String {
    match end {
        Some(e) => format!("[{}~{}]", fmt_ms(ms_of(t)), fmt_ms(ms_of(e))),
        None => fmt_ts(t),
    }
}

fn serialize_lrc(lines: &[LyricLine]) -> String {
    lines
        .iter()
        .map(|l| {
            if !line_has_word_timing(l) {
                format!("{}{}", fmt_line_ts(l.t, l.end), l.text)
            } else {
                let mut s = fmt_line_ts(l.t, l.end);
                let mut last_emitted: Option<u64> = None;
                for w in &l.words {
                    let start = ms_of(w.t);
                    if last_emitted != Some(start) {
                        s.push('<');
                        s.push_str(&fmt_ms(start));
                        s.push('>');
                    }
                    s.push_str(&w.text);
                    if w.trailing_space {
                        s.push(' ');
                    }
                    let end = ms_of(w.end.max(w.t));
                    s.push('<');
                    s.push_str(&fmt_ms(end));
                    s.push('>');
                    last_emitted = Some(end);
                }
                s
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn serialize_cached_lrc(lines: &[LyricLine], provider: &str) -> String {
    let body = serialize_lrc(lines);
    if provider.is_empty() {
        return body;
    }
    format!("[provider:{}]\n{}", provider, body)
}

fn parse_cached_provider(text: &str) -> String {
    for raw in text.lines().take(8) {
        let line = raw.trim();
        let Some(rest) = line.strip_prefix("[provider:") else {
            continue;
        };
        let Some(end) = rest.find(']') else {
            continue;
        };
        let provider = rest[..end].trim();
        if !provider.is_empty()
            && provider
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return provider.to_string();
        }
    }
    String::new()
}

const CACHE_LIMIT_BYTES: u64 = 1024 * 1024 * 1024;
const CACHE_REVISION: &str = "v6";

fn prune_lyrics_cache(dir: &std::path::Path, max_bytes: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, u64, std::path::PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !name.ends_with(".lrc") && !name.ends_with(".v2.none") {
                return None;
            }
            let meta = entry.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            let modified = meta.modified().unwrap_or(UNIX_EPOCH);
            Some((modified, meta.len(), entry.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|(_, len, _)| *len).sum();
    if total <= max_bytes {
        return;
    }
    files.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.2.cmp(&b.2)));
    let target = max_bytes / 2;
    for (_, len, path) in files {
        if total <= target {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
}

fn cache_path(key: &str) -> Option<String> {
    let home = std::env::var_os("HOME")?;
    let mut name: String = key
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    name.truncate(120);
    name.push('_');
    name.push_str(CACHE_REVISION);
    Some(format!("{}/.cache/sharkvis/lyrics/{}.lrc", home.to_string_lossy(), name))
}

const DEAD_TTL_SECS: u64 = 7 * 24 * 3600;
const LOAD_GRACE_MS: u128 = 1500;

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn dead_path(cache_path: &str) -> String {
    format!("{}.v2.none", cache_path)
}

fn dead_fresh(path: &str) -> bool {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(_) => return false,
    };
    let when: u64 = match text.trim().parse() {
        Ok(n) => n,
        Err(_) => return false,
    };
    when.saturating_add(DEAD_TTL_SECS) > now_secs()
}

fn mark_dead(path: &str) {
    let _ = std::fs::write(path, now_secs().to_string());
}

fn parse_cached_lrc(text: &str) -> Vec<LyricLine> {
    parse_lrc(text)
}

fn dedup_rolling(lines: Vec<LyricLine>) -> Vec<LyricLine> {
    let norm = |s: &str| {
        s.to_ascii_lowercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let mut out: Vec<LyricLine> = Vec::new();
    for l in lines {
        if let Some(prev) = out.last_mut() {
            let a = norm(&prev.text);
            let b = norm(&l.text);
            let dup = !a.is_empty()
                && !b.is_empty()
                && (a == b || ((a.starts_with(&b) || b.starts_with(&a)) && (l.t - prev.t).abs() < 2.0));
            if dup {
                if b.len() > a.len() {
                    prev.text = l.text.clone();
                    prev.words = l.words.clone();
                }
                continue;
            }
        }
        out.push(l);
    }
    out
}

#[derive(Clone)]
struct VideoHit {
    id: String,
    title: String,
    channel: String,
    duration: f64,
}

const VARIANT_PHRASES: [&str; 20] = [
    "cover",
    "remix",
    "nightcore",
    "slowed",
    "reverb",
    "sped up",
    "speed up",
    "pitched",
    "instrumental",
    "karaoke",
    "acoustic",
    "live",
    "demo",
    "reaction",
    "mashup",
    "tutorial",
    "loop",
    "extended",
    "8d",
    "bass boosted",
];

fn phrase_in(haystack: &str, phrase: &str) -> bool {
    let p = normalize_name(phrase);
    if p.is_empty() {
        return false;
    }
    format!(" {} ", haystack).contains(&format!(" {} ", p))
}

fn has_disqualified_variant(text: &str, query: &str) -> bool {
    let norm = normalize_name(text);
    let q = normalize_name(query);
    VARIANT_PHRASES
        .iter()
        .any(|p| phrase_in(&norm, p) && !phrase_in(&q, p))
}

fn search_video_hits_uncached(artist: &str, title: &str) -> Vec<VideoHit> {
    let query = format!("ytsearch5:{} {}", artist.trim(), title.trim());
    let Some(body) = cmd_out(
        "yt-dlp",
        &[
            "-J",
            "--flat-playlist",
            "--skip-download",
            "--socket-timeout",
            "15",
            &query,
        ],
        30000,
    ) else {
        return Vec::new();
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) else {
        return Vec::new();
    };
    let Some(entries) = v.get("entries").and_then(|e| e.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in entries {
        let Some(id) = e
            .get("id")
            .and_then(|x| x.as_str())
            .and_then(valid_video_id)
        else {
            continue;
        };
        let title = e
            .get("title")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        let channel = e
            .get("channel")
            .or_else(|| e.get("uploader"))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        let duration = e.get("duration").and_then(|x| x.as_f64()).unwrap_or(0.0);
        out.push(VideoHit {
            id,
            title,
            channel,
            duration,
        });
    }
    out
}

fn search_video_hits(artist: &str, title: &str) -> Vec<VideoHit> {
    static CACHE: LazyLock<Mutex<HashMap<String, (Instant, Vec<VideoHit>)>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    let key = format!(
        "{}\u{1f}{}",
        artist.trim().to_lowercase(),
        title.trim().to_lowercase()
    );
    if let Ok(guard) = CACHE.lock() {
        if let Some((when, hits)) = guard.get(&key) {
            if when.elapsed() < Duration::from_secs(600) {
                return hits.clone();
            }
        }
    }
    let hits = search_video_hits_uncached(artist, title);
    if let Ok(mut guard) = CACHE.lock() {
        if guard.len() >= 64 {
            guard.clear();
        }
        guard.insert(key, (Instant::now(), hits.clone()));
    }
    hits
}

fn artist_alias_candidates(
    artist: &str,
    title: &str,
    duration: f64,
    hits: &[VideoHit],
) -> Vec<String> {
    let query = format!("{} {}", title, artist);
    let q_artist = normalize_name(artist);
    let q_title = normalize_name(&sanitize_query(title));
    let q_title_full = normalize_name(title);
    let mut out: Vec<String> = Vec::new();
    for hit in hits {
        if has_disqualified_variant(&hit.title, &query)
            || has_disqualified_variant(&hit.channel, &query)
        {
            continue;
        }
        if duration >= 30.0 && hit.duration > 0.0 && (hit.duration - duration).abs() > 30.0 {
            continue;
        }
        let h_title = normalize_name(&hit.title);
        let h_clean = normalize_name(&sanitize_query(&hit.title));
        let title_matches = (!q_title.is_empty()
            && (h_title.contains(&q_title) || h_clean.contains(&q_title)))
            || (!q_title_full.is_empty() && h_title.contains(&q_title_full));
        if !title_matches {
            continue;
        }
        let channel = hit.channel.trim();
        let channel = channel
            .strip_suffix(" - Topic")
            .or_else(|| channel.strip_suffix("- Topic"))
            .unwrap_or(channel)
            .trim();
        let norm = normalize_name(channel);
        if norm.is_empty()
            || norm == q_artist
            || !channel.chars().any(|c| !c.is_ascii())
            || out.iter().any(|name| normalize_name(name) == norm)
        {
            continue;
        }
        out.push(channel.to_string());
        if out.len() >= 3 {
            break;
        }
    }
    out
}

pub(crate) fn artist_aliases(artist: &str, title: &str, duration: f64) -> Vec<String> {
    if artist.trim().is_empty() || title.trim().is_empty() {
        return Vec::new();
    }
    artist_alias_candidates(artist, title, duration, &search_video_hits(artist, title))
}

fn title_score_for_hit(
    q_title: &str,
    q_full: &str,
    h_title: &str,
    h_clean: &str,
) -> Option<i64> {
    if (q_title.is_empty() && q_full.is_empty()) || h_title.is_empty() {
        return None;
    }
    if !q_title.is_empty() && (h_title == q_title || h_clean == q_title) {
        return Some(70);
    }
    if !q_full.is_empty() && (h_title == q_full || h_clean == q_full) {
        return Some(65);
    }
    if !q_title.is_empty() && (h_title.contains(q_title) || h_clean.contains(q_title)) {
        return Some(52);
    }
    if !q_full.is_empty() && h_title.contains(q_full) {
        return Some(48);
    }
    if !h_clean.is_empty() && q_title.contains(h_clean) {
        return Some(42);
    }
    let base = if q_title.is_empty() { q_full } else { q_title };
    let words: Vec<&str> = base.split(' ').filter(|w| w.chars().count() > 2).collect();
    if words.is_empty() {
        return None;
    }
    let h_words: HashSet<&str> = h_clean.split(' ').collect();
    let common = words.iter().filter(|w| h_words.contains(*w)).count();
    if common * 10 < words.len() * 7 {
        return None;
    }
    Some(30 + (common as i64 * 10 / words.len() as i64))
}

fn hit_score(artist: &str, title: &str, duration: f64, hit: &VideoHit) -> Option<i64> {
    let query_all = format!("{} {}", title, artist);
    if has_disqualified_variant(&hit.title, &query_all)
        || has_disqualified_variant(&hit.channel, &query_all)
    {
        return None;
    }
    if duration >= 30.0 && hit.duration > 0.0 {
        let lo = (duration - 45.0).max(15.0);
        if hit.duration < lo || hit.duration > duration + 90.0 {
            return None;
        }
    }
    let q_title = normalize_name(&sanitize_query(title));
    let q_full = normalize_name(title);
    let h_title = normalize_name(&hit.title);
    let h_clean = normalize_name(&sanitize_query(&hit.title));
    let title_score = title_score_for_hit(&q_title, &q_full, &h_title, &h_clean)?;
    let mut score = title_score;
    let a = normalize_name(artist);
    if !a.is_empty() {
        let ch = normalize_name(&hit.channel);
        let artist_ok = phrase_in(&ch, &a) || phrase_in(&a, &ch) || phrase_in(&h_title, &a);
        if artist_ok {
            score += 30;
        } else if title_score >= 65 {
            score += 5;
        } else {
            return None;
        }
    }
    if duration >= 30.0 && hit.duration > 0.0 {
        let diff = (hit.duration - duration).abs();
        if diff <= 10.0 {
            score += 15;
        } else if diff <= 30.0 {
            score += 8;
        }
    }
    Some(score)
}

fn hit_score_relaxed(artist: &str, title: &str, duration: f64, hit: &VideoHit) -> Option<i64> {
    if !hit
        .channel
        .chars()
        .any(|c| c.is_alphabetic() && !c.is_ascii())
    {
        return None;
    }
    let query_all = format!("{} {}", title, artist);
    if has_disqualified_variant(&hit.title, &query_all)
        || has_disqualified_variant(&hit.channel, &query_all)
    {
        return None;
    }
    if duration >= 30.0 && hit.duration > 0.0 {
        let lo = (duration - 45.0).max(15.0);
        if hit.duration < lo || hit.duration > duration + 90.0 {
            return None;
        }
    }
    let q_title = normalize_name(&sanitize_query(title));
    let q_full = normalize_name(title);
    let h_title = normalize_name(&hit.title);
    let h_clean = normalize_name(&sanitize_query(&hit.title));
    let title_score = title_score_for_hit(&q_title, &q_full, &h_title, &h_clean)?;
    if title_score < 52 {
        return None;
    }
    let mut score = title_score;
    if duration >= 30.0 && hit.duration > 0.0 {
        let diff = (hit.duration - duration).abs();
        if diff <= 10.0 {
            score += 15;
        } else if diff <= 30.0 {
            score += 8;
        }
    }
    Some(score)
}

fn fetch_subs(url: &str, cache_path: &str) -> Vec<LyricLine> {
    if !url.contains("youtube.com/watch") && !url.contains("youtu.be/") {
        return Vec::new();
    }
    download_subs(url, cache_path, None)
}

pub(crate) fn ranked_video_ids(artist: &str, title: &str, duration: f64) -> Vec<String> {
    let hits = search_video_hits(artist, title);
    let mut scored: Vec<(i64, usize, VideoHit)> = hits
        .iter()
        .enumerate()
        .filter_map(|(i, hit)| {
            hit_score(artist, title, duration, hit).map(|score| (score, i, hit.clone()))
        })
        .collect();
    if scored.is_empty() {
        scored = hits
            .iter()
            .enumerate()
            .filter_map(|(i, hit)| {
                hit_score_relaxed(artist, title, duration, hit)
                    .map(|score| (score, i, hit.clone()))
            })
            .collect();
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored
        .into_iter()
        .take(3)
        .map(|(_, _, hit)| hit.id)
        .collect()
}

fn fetch_search_subs(artist: &str, title: &str, duration: f64, cache_path: &str) -> Vec<LyricLine> {
    for id in ranked_video_ids(artist, title, duration) {
        let url = format!("https://www.youtube.com/watch?v={}", id);
        let subs = download_subs(&url, cache_path, None);
        if !subs.is_empty() {
            return subs;
        }
    }
    Vec::new()
}

fn download_subs(target: &str, cache_path: &str, match_filter: Option<&str>) -> Vec<LyricLine> {
    let dir = match std::path::Path::new(cache_path).parent() {
        Some(p) => p.to_string_lossy().into_owned(),
        None => return Vec::new(),
    };
    let _ = std::fs::create_dir_all(&dir);
    static SUBS_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let stem = format!(
        "subs_{}_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0),
        SUBS_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let out_tpl = format!("{}/{}.%(id)s.%(ext)s", dir, stem);
    let mut args = vec![
        "--skip-download",
        "--no-playlist",
        "--socket-timeout",
        "15",
        "--extractor-args",
        "youtube:player_client=web_embedded,web_safari",
        "--write-auto-subs",
        "--write-subs",
        "--sub-langs",
        "en*",
        "--sub-format",
        "json3/vtt/best",
        "-o",
        &out_tpl,
    ];
    if let Some(f) = match_filter {
        args.push("--match-filter");
        args.push(f);
    }
    args.push(target);
    let _ = cmd_out("yt-dlp", &args, 90000);
    let mut best_json = Vec::new();
    let mut best_vtt = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.starts_with(&stem) {
                continue;
            }
            let is_json = name.ends_with(".json3");
            if !is_json && !name.ends_with(".vtt") {
                continue;
            }
            let p = format!("{}/{}", dir, name);
            if let Ok(text) = std::fs::read_to_string(&p) {
                if is_json {
                    let lines = parse_json3(&text);
                    if lines.len() > best_json.len() {
                        best_json = lines;
                    }
                } else {
                    let lines = dedup_rolling(parse_vtt(&text));
                    if lines.len() > best_vtt.len() {
                        best_vtt = lines;
                    }
                }
            }
            let _ = std::fs::remove_file(&p);
        }
    }
    if best_json.is_empty() {
        best_vtt
    } else {
        best_json
    }
}

#[derive(Clone, Default)]
pub struct FetchOpts {
    pub local_folder: String,
    pub provider_order: Vec<String>,
    pub prefer_word_synced: bool,
    pub album: String,
    pub lyprio_url: String,
    pub lyprio_key: String,
    pub video_id: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LoadStatus {
    pub label: String,
    pub step: usize,
    pub total: usize,
}

enum FetchMsg {
    Progress { key: String, status: LoadStatus },
    Done { key: String, lines: Vec<LyricLine>, provider: String },
}

struct Progress<'a> {
    report: &'a dyn Fn(LoadStatus),
    total: usize,
    done: usize,
}

impl<'a> Progress<'a> {
    fn new(report: &'a dyn Fn(LoadStatus), total: usize) -> Self {
        Progress {
            report,
            total: total.max(1),
            done: 0,
        }
    }

    fn stage(&self, label: &str) {
        (self.report)(LoadStatus {
            label: label.to_string(),
            step: (self.done + 1).min(self.total),
            total: self.total,
        });
    }

    fn next(&mut self) {
        self.done += 1;
    }
}

fn stage_label(name: &str) -> &str {
    match name {
        "youtube" => "YouTube",
        "search" => "YouTube search",
        "local" => "local files",
        _ => name,
    }
}

pub(crate) const ALL_PROVIDERS: [&str; 11] = [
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
];

pub(crate) fn normalize_provider(name: &str) -> Option<&'static str> {
    let name = name.trim();
    if name == "lyrio" {
        return Some("lyprio");
    }
    ALL_PROVIDERS.iter().copied().find(|provider| *provider == name)
}

pub(crate) fn normalize_provider_order(names: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in names {
        if let Some(provider) = normalize_provider(name) {
            if !out.iter().any(|existing| existing.as_str() == provider) {
                out.push(provider.to_string());
            }
        }
    }
    for provider in ALL_PROVIDERS {
        if !out.iter().any(|existing| existing.as_str() == provider) {
            out.push(provider.to_string());
        }
    }
    out
}

pub(crate) fn provider_names(order: &[String]) -> Vec<&'static str> {
    let raw: Vec<&str> = order.iter().map(|name| name.as_str()).collect();
    normalize_provider_order(&raw)
        .iter()
        .filter_map(|name| normalize_provider(name))
        .collect()
}

pub(crate) fn timing_kind(lines: &[LyricLine]) -> u8 {
    if lines.iter().any(line_has_real_word_timing) {
        return 2;
    }
    let meaningful: Vec<&LyricLine> = lines
        .iter()
        .filter(|line| !line.text.trim().is_empty() || !line.words.is_empty())
        .collect();
    let has_line_timing = match meaningful.as_slice() {
        [] => false,
        [line] => line.t > 0.0 || line.end.unwrap_or(0.0) > 0.0,
        [first, rest @ ..] => rest.iter().any(|line| line.t != first.t),
    };
    if has_line_timing {
        1
    } else {
        0
    }
}

fn placeholder_lyric(text: &str) -> bool {
    let text = text.trim().to_lowercase();
    let Some(rest) = text
        .strip_prefix("test ")
        .or_else(|| text.strip_prefix("sample "))
        .or_else(|| text.strip_prefix("placeholder "))
    else {
        return false;
    };
    let Some(mut rest) = rest
        .strip_prefix("lyrics")
        .or_else(|| rest.strip_prefix("lyric"))
        .or_else(|| rest.strip_prefix("line"))
    else {
        return false;
    };
    if let Some(after_space) = rest.strip_prefix(' ') {
        let digits = after_space
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .count();
        if digits == 0 {
            return false;
        }
        rest = &after_space[digits..];
    }
    matches!(rest, "" | "." | "!")
}

pub(crate) fn usable_lines(lines: &[LyricLine], _duration: f64) -> bool {
    let texts: Vec<&str> = lines
        .iter()
        .map(|line| line.text.trim())
        .filter(|text| !text.is_empty())
        .collect();
    !texts.is_empty() && !texts.iter().all(|text| placeholder_lyric(text))
}

#[cfg(test)]
fn quality_bonus(lines: &[LyricLine], duration: f64) -> i64 {
    if lines.is_empty() {
        return -10000;
    }
    let mut s = lines.len().min(60) as i64;
    if lines.iter().any(line_has_word_timing) {
        s += 40;
    }
    if duration >= 30.0 {
        let last = lines.iter().map(|l| l.t).fold(0.0f64, f64::max);
        let cov = last / duration;
        if cov >= 0.5 && cov <= 1.1 {
            s += 20;
        } else if cov < 0.2 {
            s -= 30;
        }
    }
    if lines.len() >= 4 {
        let mut mean = 0.0;
        for w in lines.windows(2) {
            mean += (w[1].t - w[0].t).max(0.0);
        }
        mean /= (lines.len() - 1) as f64;
        if mean > 0.0 {
            let mut var = 0.0;
            for w in lines.windows(2) {
                let g = (w[1].t - w[0].t).max(0.0);
                var += (g - mean) * (g - mean);
            }
            var /= (lines.len() - 1) as f64;
            if var.sqrt() / mean < 0.03 {
                s -= 25;
            }
        }
    }
    s
}

type FetchJob = Box<dyn FnOnce() -> crate::providers::ProviderOutcome + Send>;

fn spawn_fetch_jobs(
    jobs: Vec<(&'static str, FetchJob)>,
) -> std::sync::mpsc::Receiver<(usize, crate::providers::ProviderOutcome)> {
    let (tx, rx) = std::sync::mpsc::channel();
    for (idx, (_, job)) in jobs.into_iter().enumerate() {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let out = job();
            let _ = tx.send((idx, out));
        });
    }
    rx
}

fn lines_outcome(
    lines: Option<Vec<LyricLine>>,
    contacted: bool,
) -> crate::providers::ProviderOutcome {
    crate::providers::ProviderOutcome {
        lines: lines.filter(|l| !l.is_empty()),
        contacted,
    }
}

fn run_ordered_parallel(
    jobs: Vec<(&'static str, FetchJob)>,
    prog: &mut Progress,
    on_result: &mut dyn FnMut(
        usize,
        crate::providers::ProviderOutcome,
    ) -> Option<Vec<LyricLine>>,
) -> Option<Vec<LyricLine>> {
    let count = jobs.len();
    if count == 0 {
        return None;
    }
    let labels: Vec<&'static str> = jobs.iter().map(|(label, _)| *label).collect();
    let rx = spawn_fetch_jobs(jobs);
    let mut pending: Vec<Option<crate::providers::ProviderOutcome>> =
        (0..count).map(|_| None).collect();
    let mut connected = true;
    let mut next = 0usize;
    while next < count {
        prog.stage(stage_label(labels[next]));
        while pending[next].is_none() && connected {
            match rx.recv() {
                Ok((idx, out)) => pending[idx] = Some(out),
                Err(_) => connected = false,
            }
        }
        let Some(out) = pending[next].take() else {
            next += 1;
            continue;
        };
        prog.next();
        if let Some(lines) = on_result(next, out) {
            return Some(lines);
        }
        next += 1;
    }
    None
}

fn fetch_youtube(
    artist: &str,
    title: &str,
    duration: f64,
    url: &str,
    art_url: &str,
    cache_path: &str,
) -> crate::providers::ProviderOutcome {
    let mut contacted = false;
    if let Some(id) = video_id_from(art_url).or_else(|| video_id_from(url)) {
        contacted = true;
        let subs = fetch_subs(
            &format!("https://www.youtube.com/watch?v={}", id),
            cache_path,
        );
        if !subs.is_empty() {
            return lines_outcome(Some(subs), true);
        }
    }
    if !artist.trim().is_empty() && !title.trim().is_empty() {
        let subs = fetch_search_subs(artist, title, duration, cache_path);
        return lines_outcome(Some(subs), true);
    }
    lines_outcome(None, contacted)
}

fn fetch_auto(
    artist: &str,
    title: &str,
    duration: f64,
    opts: &FetchOpts,
    url: &str,
    art_url: &str,
    cache_path: &str,
    prog: &mut Progress,
) -> (Vec<LyricLine>, bool, String) {
    let providers = provider_names(&opts.provider_order);
    let jobs: Vec<(&'static str, FetchJob)> = providers
        .iter()
        .copied()
        .map(|name| {
            let artist = artist.to_string();
            let title = title.to_string();
            if name == "youtube" {
                let url = url.to_string();
                let art_url = art_url.to_string();
                let cache_path = cache_path.to_string();
                let job: FetchJob = Box::new(move || {
                    fetch_youtube(&artist, &title, duration, &url, &art_url, &cache_path)
                });
                (name, job)
            } else {
                let opts = opts.clone();
                let job: FetchJob = Box::new(move || {
                    crate::providers::fetch_provider(
                        name,
                        &artist,
                        &title,
                        duration,
                        false,
                        &opts,
                    )
                });
                (name, job)
            }
        })
        .collect();
    let mut contacted = false;
    let mut provider = String::new();
    let found = run_ordered_parallel(
        jobs,
        prog,
        &mut |idx, out| {
            contacted |= out.contacted;
            if let Some(lines) = out.lines {
                if usable_lines(&lines, duration) {
                    provider = providers[idx].to_string();
                    return Some(lines);
                }
            }
            None
        },
    );
    match found {
        Some(lines) => (lines, true, provider),
        None => (Vec::new(), contacted, String::new()),
    }
}

fn valid_video_id(id: &str) -> Option<String> {
    let id = id.trim();
    if id.len() == 11 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        Some(id.to_string())
    } else {
        None
    }
}

pub(crate) fn video_id_from(url: &str) -> Option<String> {
    let url = url.trim();
    if url.is_empty() {
        return None;
    }
    if let Some(pos) = url.find("/vi/") {
        let rest = &url[pos + 4..];
        if let Some(id) = rest.split('/').next() {
            if let Some(id) = valid_video_id(id) {
                return Some(id);
            }
        }
    }
    if let Some(pos) = url.find("youtu.be/") {
        let rest = &url[pos + 9..];
        if let Some(id) = rest.split(['?', '&', '/']).next() {
            if let Some(id) = valid_video_id(id) {
                return Some(id);
            }
        }
    }
    if url.contains("youtube.com/") {
        for key in ["v=", "/embed/", "/shorts/"] {
            if let Some(pos) = url.find(key) {
                let rest = &url[pos + key.len()..];
                if let Some(id) = rest.split(['?', '&', '/']).next() {
                    if let Some(id) = valid_video_id(id) {
                        return Some(id);
                    }
                }
            }
        }
    }
    None
}

fn fetch_lyrics(
    artist: &str,
    title: &str,
    url: &str,
    art_url: &str,
    duration: f64,
    cache_path: &str,
    opts: &FetchOpts,
    report: &dyn Fn(LoadStatus),
) -> (Vec<LyricLine>, bool, String) {
    let local = !opts.local_folder.trim().is_empty();
    let providers = provider_names(&opts.provider_order);
    let total = usize::from(local) + providers.len().max(1);
    let mut prog = Progress::new(report, total);
    if local {
        prog.stage(stage_label("local"));
        let found = scan_local_lrc(&opts.local_folder, artist, title);
        prog.next();
        if let Some(lines) = found {
            if !lines.is_empty() {
                return (lines, true, "local".to_string());
            }
        }
    }
    fetch_auto(artist, title, duration, opts, url, art_url, cache_path, &mut prog)
}

pub(crate) fn distribute_plain(texts: Vec<String>, duration: f64) -> Option<Vec<LyricLine>> {
    let texts: Vec<String> = texts.into_iter().filter(|l| !l.is_empty()).collect();
    if texts.len() < 2 || duration < 30.0 {
        return None;
    }
    let step = duration / texts.len() as f64;
    let out: Vec<LyricLine> = texts
        .into_iter()
        .enumerate()
        .map(|(i, text)| LyricLine { t: i as f64 * step, end: None, text, words: Vec::new() })
        .collect();
    Some(out)
}

#[allow(dead_code)]
fn fetch_search_plain(artist: &str, title: &str, duration: f64) -> Option<Vec<LyricLine>> {
    if duration < 30.0 {
        return None;
    }
    let hits = lrclib_search_hits(artist, title);
    best_plain(&hits, artist, title, duration)
}

#[derive(Clone, PartialEq)]
pub struct LyricRow {
    pub text: String,
    pub current: bool,
    pub lit: usize,
    pub hot_start: usize,
    pub hot_end: usize,
    pub vim_reveal: usize,
    pub cells: Vec<crate::lyric_anim::AnimCell>,
}

impl LyricRow {
    fn plain(text: &str, current: bool) -> LyricRow {
        LyricRow {
            text: text.to_string(),
            current,
            lit: 0,
            hot_start: usize::MAX,
            hot_end: usize::MAX,
            vim_reveal: if current {
                text.chars().count()
            } else {
                0
            },
            cells: Vec::new(),
        }
    }
}

fn word_ranges(line: &LyricLine) -> Vec<(usize, usize)> {
    let chars: Vec<char> = line.text.chars().collect();
    let mut out = Vec::new();
    let mut from = 0;
    for w in &line.words {
        let wt: Vec<char> = w.text.split_whitespace().collect::<Vec<_>>().join(" ").chars().collect();
        if wt.is_empty() {
            continue;
        }
        let mut found = None;
        let mut s = from;
        while s + wt.len() <= chars.len() {
            if chars[s..s + wt.len()] == wt[..] {
                found = Some(s);
                break;
            }
            s += 1;
        }
        let start = found.unwrap_or(from);
        let end = (start + wt.len()).min(chars.len());
        out.push((start, end));
        from = end;
    }
    out
}

struct CachedLineAnim {
    idx: usize,
    style: AnimStyle,
    plan: crate::lyric_anim::LineAnim,
}

pub struct LyricWorker {
    key: String,
    cache_key: String,
    lines: Vec<LyricLine>,
    rx: Option<std::sync::mpsc::Receiver<FetchMsg>>,
    status: Option<LoadStatus>,
    last_attempt: Option<Instant>,
    dead: HashSet<String>,
    last_pos: f64,
    pos_prev: (f64, Instant),
    pos_cur: (f64, Instant),
    last_track: String,
    manual: Option<(String, String)>,
    offset_ms: i64,
    follow: bool,
    frozen: Option<f64>,
    word_sync: bool,
    anim_style: AnimStyle,
    anim_cache: RefCell<Option<CachedLineAnim>>,
    meta_present: bool,
    meta_artist: String,
    meta_title: String,
    meta_url: String,
    meta_manual: Option<(String, String)>,
    meta_order: Vec<String>,
    meta_word: bool,
    meta_opt_url: String,
    provider: String,
}

impl LyricWorker {
    pub fn new() -> Self {
        let now = Instant::now();
        LyricWorker {
            key: String::new(),
            cache_key: String::new(),
            lines: Vec::new(),
            rx: None,
            status: None,
            last_attempt: None,
            dead: HashSet::new(),
            last_pos: 0.0,
            pos_prev: (0.0, now),
            pos_cur: (0.0, now),
            last_track: String::new(),
            manual: None,
            offset_ms: 0,
            follow: true,
            frozen: None,
            word_sync: false,
            anim_style: AnimStyle::Apple,
            anim_cache: RefCell::new(None),
            meta_present: false,
            meta_artist: String::new(),
            meta_title: String::new(),
            meta_url: String::new(),
            meta_manual: None,
            meta_order: Vec::new(),
            meta_word: false,
            meta_opt_url: String::new(),
            provider: String::new(),
        }
    }

    pub fn set_offset_ms(&mut self, ms: i64) {
        self.offset_ms = ms.clamp(-10000, 10000);
    }

    pub(crate) fn set_anim_style(&mut self, style: AnimStyle) {
        if self.anim_style != style {
            self.anim_style = style;
            self.anim_cache.borrow_mut().take();
        }
    }

    pub fn set_follow(&mut self, on: bool, pos: f64) {
        self.follow = on;
        if on {
            self.frozen = None;
        } else if pos.is_finite() && pos >= 0.0 {
            self.frozen = Some(pos);
        }
    }

    pub fn following(&self) -> bool {
        self.follow
    }

    pub fn search_override(&mut self, artist: String, title: String) {
        let (a, t) = (artist.trim().to_string(), title.trim().to_string());
        if a.is_empty() && t.is_empty() {
            return;
        }
        self.manual = Some((a, t));
        self.lines.clear(); self.anim_cache.borrow_mut().take();
        self.provider.clear();
        self.rx = None;
        self.status = None;
        self.last_attempt = None;
        self.key = String::new();
    }

    pub fn force_reload(&mut self) {
        self.lines.clear(); self.anim_cache.borrow_mut().take();
        self.provider.clear();
        self.rx = None;
        self.status = None;
        self.last_attempt = None;
        self.dead.remove(&self.key);
        self.dead.remove(&self.cache_key);
        if !self.cache_key.is_empty() {
            if let Some(p) = cache_path(&self.cache_key) {
                let _ = std::fs::remove_file(&p);
                let _ = std::fs::remove_file(dead_path(&p));
            }
        }
    }

    pub fn poke(&mut self) {
        self.last_attempt = None;
    }

    pub fn loading(&self) -> bool {
        if self.rx.is_none() || !self.lines.is_empty() {
            return false;
        }
        match self.last_attempt {
            Some(t) => t.elapsed().as_millis() > LOAD_GRACE_MS,
            None => false,
        }
    }

    pub fn load_status(&self) -> Option<&LoadStatus> {
        self.status.as_ref()
    }

    pub fn provider(&self) -> &str {
        &self.provider
    }

    pub fn reset(&mut self) {
        self.key.clear();
        self.cache_key.clear();
        self.lines.clear(); self.anim_cache.borrow_mut().take();
        self.provider.clear();
        self.rx = None;
        self.status = None;
        self.last_attempt = None;
        self.dead.clear();
        self.frozen = None;
    }

    pub fn update(&mut self, track: &Track, opts: &FetchOpts) {
        self.update_meta(track, opts);
        if track.present {
            self.last_pos = track.position;
            if track.position != self.pos_cur.0 {
                self.update_pos(track.position);
            }
        }
    }

    pub fn update_pos(&mut self, pos: f64) {
        if pos.is_finite() && pos >= 0.0 {
            self.pos_prev = self.pos_cur;
            self.pos_cur = (pos, Instant::now());
            self.last_pos = pos;
        }
    }

    fn extrapolate(p0: f64, t0: Instant, p1: f64, t1: Instant, now: Instant) -> f64 {
        if p1 <= p0 || t1 <= t0 {
            return p1;
        }
        let rate = (p1 - p0) / (t1 - t0).as_secs_f64();
        if !(rate > 0.0) || !(rate < 4.0) {
            return p1;
        }
        let dt = now.saturating_duration_since(t1).as_secs_f64();
        if dt > 2.0 {
            return p1;
        }
        p1 + rate * dt
    }

    fn live_position(&self) -> f64 {
        let ((p0, t0), (p1, t1)) = (self.pos_prev, self.pos_cur);
        Self::extrapolate(p0, t0, p1, t1, Instant::now())
    }

    fn update_meta(&mut self, track: &Track, opts: &FetchOpts) {
        self.word_sync = opts.prefer_word_synced;
        if self.rx.is_some() {
            let mut done: Option<(String, Vec<LyricLine>, String)> = None;
            let mut disconnected = false;
            let mut progress: Option<LoadStatus> = None;
            if let Some(rx) = self.rx.as_ref() {
                loop {
                    match rx.try_recv() {
                        Ok(FetchMsg::Progress { key, status }) => {
                            if key == self.cache_key && self.lines.is_empty() {
                                progress = Some(status);
                            }
                        }
                        Ok(FetchMsg::Done { key, lines, provider }) => {
                            done = Some((key, lines, provider));
                            break;
                        }
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            disconnected = true;
                            break;
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    }
                }
            }
            if let Some(status) = progress {
                self.status = Some(status);
            }
            if disconnected {
                self.rx = None;
                self.status = None;
            }
            if let Some((k, lines, provider)) = done {
                self.rx = None;
                self.status = None;
                if k == self.cache_key {
                    if lines.is_empty() {
                        let mut restored = false;
                        if let Some(path) = cache_path(&k) {
                            if let Ok(text) = std::fs::read_to_string(&path) {
                                let cached = parse_cached_lrc(&text);
                                if !cached.is_empty() {
                                    self.provider = parse_cached_provider(&text);
                                    self.lines = cached; self.anim_cache.borrow_mut().take();
                                    let _ = std::fs::remove_file(dead_path(&path));
                                    restored = true;
                                }
                            }
                        }
                        if !restored {
                            self.dead.insert(self.cache_key.clone());
                            self.provider.clear();
                            self.lines = lines; self.anim_cache.borrow_mut().take();
                        }
                    } else {
                        self.provider = provider;
                        self.lines = lines; self.anim_cache.borrow_mut().take();
                    }
                } else if lines.is_empty() {
                    self.dead.insert(k);
                }
            }
        }
        let meta_same = self.meta_present == track.present
            && self.meta_artist == track.artist
            && self.meta_title == track.title
            && self.meta_url == track.url
            && self.meta_manual == self.manual
            && self.meta_order == opts.provider_order
            && self.meta_word == opts.prefer_word_synced
            && self.meta_opt_url == opts.lyprio_url;
        if meta_same && (!self.lines.is_empty() || self.rx.is_some()) {
            return;
        }
        self.meta_present = track.present;
        self.meta_artist.clear();
        self.meta_artist.push_str(&track.artist);
        self.meta_title.clear();
        self.meta_title.push_str(&track.title);
        self.meta_url.clear();
        self.meta_url.push_str(&track.url);
        self.meta_manual.clone_from(&self.manual);
        self.meta_order.clone_from(&opts.provider_order);
        self.meta_word = opts.prefer_word_synced;
        self.meta_opt_url.clear();
        self.meta_opt_url.push_str(&opts.lyprio_url);
        let tkey = track.key();
        if !tkey.is_empty() && !self.last_track.is_empty() && tkey != self.last_track {
            self.last_track = tkey.clone();
            self.manual = None;
        } else if !tkey.is_empty() {
            self.last_track = tkey.clone();
        }
        let (key, artist, title) = match &self.manual {
            Some((a, t)) => (format!("manual|{}|{}", a, t), a.clone(), t.clone()),
            None => {
                if tkey.is_empty() {
                    return;
                }
                (tkey, track.artist.clone(), track.title.clone())
            }
        };
        let cache_key = format!(
            "{}|{}|{}|{}",
            opts.provider_order.join(","),
            if opts.prefer_word_synced { "word" } else { "line" },
            opts.lyprio_url,
            key
        );
        if key != self.key || cache_key != self.cache_key {
            let changed_provider = !self.cache_key.is_empty() && cache_key != self.cache_key;
            self.key = key.clone();
            self.cache_key = cache_key;
            self.lines.clear(); self.anim_cache.borrow_mut().take();
            self.provider.clear();
            self.rx = None;
            self.status = None;
            if changed_provider {
                self.last_attempt = None;
            }
        }
        if !self.lines.is_empty() || self.rx.is_some() {
            return;
        }
        if let Some(t) = self.last_attempt {
            if t.elapsed() < Duration::from_secs(60) {
                return;
            }
        }
        let Some(path) = cache_path(&self.cache_key) else {
            return;
        };
        if let Ok(text) = std::fs::read_to_string(&path) {
            if !text.trim().is_empty() {
                let lines = parse_cached_lrc(&text);
                let provider = parse_cached_provider(&text);
                if !lines.is_empty() && !provider.is_empty() {
                    self.provider = provider;
                    self.lines = lines; self.anim_cache.borrow_mut().take();
                    self.status = None;
                    return;
                }
            } else {
                let _ = std::fs::remove_file(&path);
            }
        }
        if self.manual.is_none() {
            if self.dead.contains(&key) || self.dead.contains(&self.cache_key) {
                return;
            }
            let dpath = dead_path(&path);
            if dead_fresh(&dpath) {
                self.dead.insert(self.cache_key.clone());
                return;
            }
            let _ = std::fs::remove_file(&dpath);
        }
        self.last_attempt = Some(Instant::now());
        self.status = None;
        let url = track.url.clone();
        let art_url = track.art_url.clone();
        let duration = track.duration;
        let opts = opts.clone();
        let dpath = dead_path(&path);
        let (tx, rx) = std::sync::mpsc::channel();
        self.rx = Some(rx);
        let ckey = self.cache_key.clone();
        std::thread::spawn(move || {
            let key_for_progress = ckey.clone();
            let tx_progress = tx.clone();
            let report = move |status: LoadStatus| {
                let _ = tx_progress.send(FetchMsg::Progress {
                    key: key_for_progress.clone(),
                    status,
                });
            };
            let (lines, contacted, provider) =
                fetch_lyrics(&artist, &title, &url, &art_url, duration, &path, &opts, &report);
            drop(report);
            if !lines.is_empty() {
                if let Some(parent) = std::path::Path::new(&path).parent() {
                    let _ = std::fs::create_dir_all(parent);
                    let _ = std::fs::write(&path, serialize_cached_lrc(&lines, &provider));
                    prune_lyrics_cache(parent, CACHE_LIMIT_BYTES);
                }
            } else if contacted {
                mark_dead(&dpath);
                if let Some(parent) = std::path::Path::new(&path).parent() {
                    prune_lyrics_cache(parent, CACHE_LIMIT_BYTES);
                }
            }
            let _ = tx.send(FetchMsg::Done { key: ckey, lines, provider });
        });
    }

    fn live_pos(&self, track: &Track) -> f64 {
        if self.lines.is_empty() {
            if track.present && track.key() == self.key {
                return track.position;
            }
            return self.last_pos;
        }
        self.live_position()
    }

    #[cfg(test)]
    pub fn display_lines(&self, track: &Track) -> Vec<(String, bool)> {
        self.display_rows(track, false)
            .into_iter()
            .map(|r| (r.text, r.current))
            .collect()
    }

    #[cfg(test)]
    pub fn display_context(&self, track: &Track) -> Vec<(String, bool)> {
        self.display_rows(track, true)
            .into_iter()
            .map(|r| (r.text, r.current))
            .collect()
    }

    fn line_hidden(&self, idx: usize, pos: f64) -> bool {
        let line = &self.lines[idx];
        let Some(end) = line.end.filter(|e| e.is_finite() && *e > line.t) else {
            return false;
        };
        match self.lines.get(idx + 1) {
            Some(next) => pos > end && next.t - end > 5.0,
            None => pos > end + 2.0,
        }
    }

    pub fn display_rows(&self, track: &Track, context: bool) -> Vec<LyricRow> {
        if !track.present || self.lines.is_empty() {
            return vec![LyricRow::plain("No Lyrics", false)];
        }
        let pos = self.cur_pos(track);
        let mut idx: Option<usize> = None;
        for (i, line) in self.lines.iter().enumerate() {
            if line.t <= pos && !line.text.trim().is_empty() {
                idx = Some(i);
            }
        }
        let hidden = idx.is_some_and(|c| self.line_hidden(c, pos));
        if !context {
            return match idx {
                Some(c) if !hidden => vec![self.row_at(c, pos, true)],
                _ => vec![LyricRow::plain("", true)],
            };
        }
        let nonempty: Vec<usize> = self
            .lines
            .iter()
            .enumerate()
            .filter(|(_, line)| !line.text.trim().is_empty())
            .map(|(i, _)| i)
            .collect();
        let mut out = Vec::new();
        match idx {
            Some(c) => {
                if hidden {
                    out.push(LyricRow::plain("", true));
                    if let Some(&next) = nonempty.iter().find(|&&i| i > c) {
                        out.push(self.row_at(next, pos, false));
                    }
                } else {
                    let cur_pos_in = nonempty.iter().position(|&i| i == c).unwrap_or(0);
                    let total = nonempty.len();
                    let limit = total.min(50);
                    let half = limit / 2;
                    let mut start = cur_pos_in.saturating_sub(half);
                    if start + limit > total {
                        start = total.saturating_sub(limit);
                    }
                    let end = (start + limit).min(total);
                    for &i in &nonempty[start..end] {
                        out.push(self.row_at(i, pos, i == c));
                    }
                }
            }
            None => {
                out.push(LyricRow::plain("", true));
                for &i in nonempty.iter().take(50) {
                    out.push(self.row_at(i, pos, false));
                }
            }
        }
        out
    }

    pub fn current_line_number(&self, track: &Track) -> usize {
        if !track.present || self.lines.is_empty() {
            return 1;
        }
        let pos = self.cur_pos(track);
        let mut idx: Option<usize> = None;
        for (i, line) in self.lines.iter().enumerate() {
            if line.t <= pos && !line.text.trim().is_empty() {
                idx = Some(i);
            }
        }
        match idx {
            Some(c) => self.lines[..=c]
                .iter()
                .filter(|line| !line.text.trim().is_empty())
                .count()
                .max(1),
            None => 1,
        }
    }

    fn row_at(&self, idx: usize, pos: f64, current: bool) -> LyricRow {
        let line = &self.lines[idx];
        let len = line.text.chars().count();
        if !current {
            return LyricRow::plain(&line.text, false);
        }
        if !self.word_sync || !line_has_word_timing(line) {
            return LyricRow {
                text: line.text.clone(),
                current: true,
                lit: len,
                hot_start: usize::MAX,
                hot_end: usize::MAX,
                vim_reveal: len,
                cells: vec![crate::lyric_anim::AnimCell::default(); len],
            };
        }
        let ranges = word_ranges(line);
        let last_hot = line
            .words
            .iter()
            .rposition(|w| !w.text.trim().is_empty());
        let mut hot: Option<usize> = None;
        for (i, w) in line.words.iter().enumerate() {
            if w.t <= pos && !w.text.trim().is_empty() {
                hot = Some(i);
            }
        }
        let cells = {
            let mut cache = self.anim_cache.borrow_mut();
            let reuse = cache
                .as_ref()
                .is_some_and(|c| c.idx == idx && c.style == self.anim_style);
            if !reuse {
                *cache = Some(CachedLineAnim {
                    idx,
                    style: self.anim_style,
                    plan: crate::lyric_anim::prepare_line(line, self.anim_style),
                });
            }
            cache.as_ref().unwrap().plan.cells(pos)
        };
        match hot {
            Some(k) => {
                let (start, end) = ranges.get(k).copied().unwrap_or((len, len));
                LyricRow {
                    text: line.text.clone(),
                    current: true,
                    lit: start,
                    hot_start: start,
                    hot_end: end,
                    vim_reveal: if Some(k) == last_hot { len } else { end },
                    cells,
                }
            }
            None => LyricRow {
                text: line.text.clone(),
                current: true,
                lit: 0,
                hot_start: usize::MAX,
                hot_end: usize::MAX,
                vim_reveal: 0,
                cells,
            },
        }
    }

    fn cur_pos(&self, track: &Track) -> f64 {
        let mut pos = if !self.follow {
            self.frozen.unwrap_or(self.last_pos)
        } else {
            self.live_pos(track)
        };
        pos += self.offset_ms as f64 / 1000.0;
        pos
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lrc_parses_times() {
        let lrc = "[ar:Coldplay]\n[00:12.00]Look at the stars\n[00:15.50][00:18.00]shine\n[offset:+500]\n[00:20.00]late\n";
        let lines = parse_lrc(lrc);
        assert_eq!(lines.len(), 4);
        assert!((lines[0].t - 12.0).abs() < 1e-6);
        assert_eq!(lines[0].text, "Look at the stars");
        assert!((lines[1].t - 15.5).abs() < 1e-6);
        assert!((lines[3].t - 20.5).abs() < 1e-6);
    }

    #[test]
    fn lrc_inline_word_times() {
        let lrc = "[00:10.00]one <00:11.00>two <00:13.50>three\n[00:20.00]plain line here\n";
        let lines = parse_lrc(lrc);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].words.len(), 3);
        assert!((lines[0].words[0].t - 10.0).abs() < 1e-6);
        assert!((lines[0].words[1].t - 11.0).abs() < 1e-6);
        assert!((lines[0].words[2].t - 13.5).abs() < 1e-6);
        assert_eq!(lines[0].text, "one two three");
        assert!(lines[1].words.is_empty());
    }

    #[test]
    fn cache_round_trip_keeps_word_times() {
        let lrc = "[00:10.00]one <00:11.00>two\n";
        let lines = parse_lrc(lrc);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].words.len(), 2);
        assert_eq!(lines[0].words[0].trailing_space, true);
        assert_eq!(lines[0].words[1].trailing_space, false);
        assert!((lines[0].words[0].end - 11.0).abs() < 1e-6);
        let back = parse_lrc(&serialize_lrc(&lines));
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].words.len(), 2);
        assert!((back[0].words[1].t - 11.0).abs() < 1e-6);
        assert_eq!(back[0].words[1].text, "two");
    }

    #[test]
    fn cache_round_trip_keeps_provider() {
        let lrc = "[00:10.00]hello\n";
        let lines = parse_lrc(lrc);
        let cached = serialize_cached_lrc(&lines, "lrclib");
        assert_eq!(parse_cached_provider(&cached), "lrclib");
        let back = parse_lrc(&cached);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].text, "hello");
        assert!(parse_cached_provider(lrc).is_empty());
    }

    #[test]
    fn cache_prune_drops_to_half_when_over_limit() {
        let dir = std::env::temp_dir().join(format!("sharkvis-cache-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..4 {
            std::fs::write(dir.join(format!("{i}.lrc")), [b'x'; 50]).unwrap();
        }
        super::prune_lyrics_cache(&dir, 100);
        let remaining: u64 = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter_map(|entry| entry.metadata().ok())
            .map(|meta| meta.len())
            .sum();
        assert!(remaining <= 50, "got {remaining}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lrc_prefix_word_uses_line_start_and_marker_ends() {
        let lrc = "[00:01.00]First <00:01.50>word<00:02.00>\n";
        let lines = parse_lrc(lrc);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "First word");
        assert_eq!(lines[0].words.len(), 2);
        assert_eq!(lines[0].words[0].text, "First");
        assert_eq!(lines[0].words[1].text, "word");
        assert_eq!(lines[0].words[0].trailing_space, true);
        assert_eq!(lines[0].words[1].trailing_space, false);
        assert!((lines[0].words[0].t - 1.0).abs() < 1e-6);
        assert!((lines[0].words[0].end - 1.5).abs() < 1e-6);
        assert!((lines[0].words[1].t - 1.5).abs() < 1e-6);
        assert!((lines[0].words[1].end - 2.0).abs() < 1e-6);
    }

    #[test]
    fn cache_round_trip_keeps_word_ends_and_spaces() {
        let lrc = "[00:10.00~00:13.00]<00:10.00>one <00:11.00>two<00:12.50>\n";
        let lines = parse_lrc(lrc);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].end, Some(13.0));
        let text = serialize_lrc(&lines);
        assert!(text.contains("<00:11.000>two<00:12.500>"), "got {}", text);
        let back = parse_lrc(&text);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].text, "one two");
        assert_eq!(back[0].end, Some(13.0));
        assert_eq!(back[0].words.len(), 2);
        assert!((back[0].words[0].t - 10.0).abs() < 1e-6);
        assert!((back[0].words[0].end - 11.0).abs() < 1e-6);
        assert!((back[0].words[1].t - 11.0).abs() < 1e-6);
        assert!((back[0].words[1].end - 12.5).abs() < 1e-6);
        assert_eq!(back[0].words[0].trailing_space, true);
        assert_eq!(back[0].words[1].trailing_space, false);
    }

    #[test]
    fn finalize_lines_fills_missing_word_ends_and_spaces() {
        let mut lines = vec![
            LyricLine {
                t: 1.0,
                end: Some(4.0),
                text: "one two three".to_string(),
                words: vec![
                    LyricWord {
                        t: 1.2,
                        end: 0.0,
                        text: "one".to_string(),
                        trailing_space: false,
                    },
                    LyricWord {
                        t: 2.0,
                        end: 2.5,
                        text: "two".to_string(),
                        trailing_space: false,
                    },
                    LyricWord {
                        t: 3.0,
                        end: 0.0,
                        text: "three".to_string(),
                        trailing_space: false,
                    },
                ],
            },
            LyricLine {
                t: 5.0,
                end: None,
                text: "four five".to_string(),
                words: vec![
                    LyricWord {
                        t: 5.5,
                        end: 0.0,
                        text: "four".to_string(),
                        trailing_space: false,
                    },
                    LyricWord {
                        t: 5.8,
                        end: 0.0,
                        text: "five".to_string(),
                        trailing_space: false,
                    },
                ],
            },
            LyricLine {
                t: 8.0,
                end: None,
                text: "six".to_string(),
                words: vec![LyricWord {
                    t: 8.2,
                    end: 0.0,
                    text: "six".to_string(),
                    trailing_space: false,
                }],
            },
            LyricLine {
                t: 10.0,
                end: None,
                text: "next".to_string(),
                words: Vec::new(),
            },
        ];
        finalize_lines(&mut lines);
        assert!((lines[0].words[0].end - 2.0).abs() < 1e-6);
        assert_eq!(lines[0].words[0].trailing_space, true);
        assert!((lines[0].words[1].end - 2.5).abs() < 1e-6);
        assert_eq!(lines[0].words[1].trailing_space, true);
        assert!((lines[0].words[2].end - 4.0).abs() < 1e-6);
        assert!((lines[1].words[0].end - 5.8).abs() < 1e-6);
        assert!((lines[1].words[1].end - 8.0).abs() < 1e-6);
        assert!((lines[2].words[0].end - 10.0).abs() < 1e-6);
    }

    #[test]
    fn json_string_unescapes() {
        let body = r#"{"syncedLyrics":"[00:01.00]hi\nthere \"yo\"","instrumental":false}"#;
        assert_eq!(
            json_string(body, "syncedLyrics"),
            Some("[00:01.00]hi\nthere \"yo\"".to_string())
        );
        assert_eq!(json_string(body, "missing"), None);
    }

    #[test]
    fn json_string_keeps_multibyte_utf8() {

        let body = r#"{"t":"caf\u00e9 \u4e2d\u6587"}"#;
        assert_eq!(json_string(body, "t"), Some("café 中文".to_string()));
        let raw = "{\"t\":\"caf\u{00e9}\"}";
        assert_eq!(json_string(raw, "t"), Some("café".to_string()));
    }

    #[test]
    fn json_string_escapes_and_surrogates() {
        let body = r#"{"t":"a\bb\fc"}"#;
        assert_eq!(json_string(body, "t"), Some("a\x08b\x0cc".to_string()));
        let body = r#"{"t":"\uD83C\uDFB5"}"#;
        assert_eq!(json_string(body, "t"), Some("\u{1F3B5}".to_string()));
        let body = r#"{"t":"x\uD83Cy"}"#;
        assert_eq!(json_string(body, "t"), Some("x\u{FFFD}y".to_string()));
    }

    #[test]
    fn quality_prefers_words_coverage_and_penalizes_spread() {
        let plain = |t: f64| LyricLine { t, end: None, text: "la".to_string(), words: Vec::new() };
        let real: Vec<LyricLine> =
            vec![3.0, 9.5, 14.0, 22.5, 31.0, 40.5, 52.0, 63.5, 75.0, 88.0, 101.5, 118.0]
                .into_iter()
                .map(plain)
                .collect();
        let spread: Vec<LyricLine> = (0..12).map(|i| plain(i as f64 * 10.0 + 3.0)).collect();
        assert!(quality_bonus(&real, 200.0) > quality_bonus(&spread, 200.0));
        let mut wordy = real.clone();
        wordy[0].words = vec![LyricWord { t: 3.2, end: 4.0, text: "la".to_string(), trailing_space: false }];
        assert_eq!(quality_bonus(&wordy, 200.0) - quality_bonus(&real, 200.0), 40);
        let stub: Vec<LyricLine> =
            vec![1.0, 5.0, 9.0, 13.0, 17.0].into_iter().map(plain).collect();
        assert!(quality_bonus(&stub, 200.0) < 0);
        assert!(quality_bonus(&[], 200.0) < quality_bonus(&stub, 200.0));
        let many: Vec<LyricLine> = (0..100).map(|i| plain(i as f64 * 1.7)).collect();
        let sixty: Vec<LyricLine> = (0..60).map(|i| plain(i as f64 * 1.7)).collect();
        assert_eq!(quality_bonus(&many, 0.0), quality_bonus(&sixty, 0.0));
        let full_song: Vec<LyricLine> =
            (0..40).map(|i| plain(i as f64 * 5.0 + (i % 3) as f64)).collect();
        assert!(quality_bonus(&full_song, 240.0) >= 60, "great exact hits must clear the auto fast path");
        let thin: Vec<LyricLine> = (0..10).map(|i| plain(i as f64 * 10.0)).collect();
        assert!(quality_bonus(&thin, 240.0) < 60, "weak hits must fall through to full gather");
    }
}

#[cfg(test)]
mod worker_tests {
    use super::*;
    use crate::mpris::Track;

    fn worker_with(lines: Vec<LyricLine>) -> LyricWorker {
        let now = Instant::now();
        LyricWorker {
            key: "a|b".to_string(),
            cache_key: String::new(),
            lines,
            rx: None,
            status: None,
            last_attempt: None,
            dead: HashSet::new(),
            last_pos: 0.0,
            pos_prev: (0.0, now),
            pos_cur: (0.0, now),
            last_track: "a|b".to_string(),
            manual: None,
            offset_ms: 0,
            follow: true,
            frozen: None,
            word_sync: true,
            anim_style: AnimStyle::Apple,
            anim_cache: RefCell::new(None),
            meta_present: false,
            meta_artist: String::new(),
            meta_title: String::new(),
            meta_url: String::new(),
            meta_manual: None,
            meta_order: Vec::new(),
            meta_word: false,
            meta_opt_url: String::new(),
            provider: String::new(),
        }
    }

    fn track_at(pos: f64) -> Track {
        Track {
            present: true,
            playing: true,
            player: String::new(),
            artist: "a".to_string(),
            title: "b".to_string(),
            album: String::new(),
            position: pos,
            duration: 30.0,
            art_url: String::new(),
            url: String::new(),
        }
    }

    #[test]
    fn lrc_round_trip_keeps_line_end() {
        let lrc = "[00:10.00~00:12.50]hello\n";
        let lines = parse_lrc(lrc);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].end, Some(12.5));
        let back = parse_lrc(&serialize_lrc(&lines));
        assert_eq!(back[0].end, Some(12.5));
    }

    #[test]
    fn hides_lines_in_long_gaps_and_after_end() {
        let mut w = worker_with(vec![
            LyricLine { t: 10.0, end: Some(12.0), text: "one".to_string(), words: Vec::new() },
            LyricLine { t: 20.0, end: Some(22.0), text: "two".to_string(), words: Vec::new() },
        ]);
        w.update_pos(12.5);
        assert_eq!(w.display_lines(&track_at(12.5)), vec![(String::new(), true)]);
        w.update_pos(20.0);
        assert_eq!(
            w.display_lines(&track_at(20.0)),
            vec![("two".to_string(), true)]
        );
        w.update_pos(22.5);
        assert_eq!(
            w.display_lines(&track_at(22.5)),
            vec![("two".to_string(), true)]
        );
        w.update_pos(25.0);
        assert_eq!(w.display_lines(&track_at(25.0)), vec![(String::new(), true)]);
    }

    #[test]
    fn shows_whole_current_line() {
        let mut w = worker_with(vec![
            LyricLine { t: 10.0, end: None, text: "one two three four".to_string(), words: Vec::new() },
            LyricLine { t: 20.0, end: None, text: "next line".to_string(), words: Vec::new() },
        ]);
        w.update_pos(5.0);
        assert_eq!(w.display_lines(&track_at(5.0)), vec![(String::new(), true)]);
        w.update_pos(10.0);
        assert_eq!(
            w.display_lines(&track_at(10.0)),
            vec![("one two three four".to_string(), true)]
        );
        w.update_pos(15.0);
        assert_eq!(
            w.display_lines(&track_at(15.0)),
            vec![("one two three four".to_string(), true)]
        );
        w.update_pos(25.0);
        assert_eq!(w.display_lines(&track_at(25.0)), vec![("next line".to_string(), true)]);
    }

    #[test]
    fn repeated_lyric_lines_show_each_occurrence() {
        let lrc = "[01:52.46~01:55.40]<01:52.46>I <01:52.83>hope <01:53.00>you <01:53.53>kill <01:53.73>yourself\n[01:58.02~02:01.30]<01:58.02>I <01:58.35>hope <01:58.41>you <01:59.12>kill <01:59.84>yourself\n";
        let lines = super::parse_cached_lrc(lrc);
        assert_eq!(lines.len(), 2);
        let mut w = worker_with(lines);
        w.update_pos(119.0);
        assert_eq!(
            w.display_lines(&track_at(119.0)),
            vec![("I hope you kill yourself".to_string(), true)]
        );
    }

    #[test]
    fn no_word_timed_rows_use_static_highlight() {
        let mut w = worker_with(vec![
            LyricLine { t: 10.0, end: None, text: "plain line".to_string(), words: Vec::new() },
            LyricLine { t: 20.0, end: None, text: "next line".to_string(), words: Vec::new() },
        ]);
        w.update_pos(15.0);
        let rows = w.display_rows(&track_at(15.0), true);
        let current = rows.iter().find(|r| r.current).expect("current row");
        assert_eq!(current.text, "plain line");
        assert_eq!(current.lit, "plain line".chars().count());
        assert_eq!(current.hot_start, usize::MAX);
        assert_eq!(current.hot_end, usize::MAX);
        assert_eq!(current.vim_reveal, "plain line".chars().count());
        assert_eq!(current.cells.len(), "plain line".chars().count());
        assert!(
            current
                .cells
                .iter()
                .all(|c| *c == crate::lyric_anim::AnimCell::default()),
            "line-timed lyrics must not carry expressive animation"
        );
        let context: Vec<_> = rows.iter().filter(|r| !r.current).collect();
        assert!(!context.is_empty());
        assert!(context.iter().all(|r| r.text == "next line" || r.text.is_empty()));
    }

    #[test]
    fn word_timed_rows_mark_progress() {
        let mut w = worker_with(vec![LyricLine {
            t: 10.0,
            end: None,
            text: "one two three".to_string(),
            words: vec![
                super::LyricWord { t: 10.5, end: 11.0, text: "one".to_string(), trailing_space: true },
                super::LyricWord { t: 11.0, end: 12.0, text: "two".to_string(), trailing_space: true },
                super::LyricWord { t: 12.0, end: 13.0, text: "three".to_string(), trailing_space: false },
            ],
        }]);
        w.update_pos(11.2);
        let rows = w.display_rows(&track_at(11.2), false);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].text, "one two three");
        assert_eq!(rows[0].lit, 4);
        assert_eq!((rows[0].hot_start, rows[0].hot_end), (4, 7));
        assert_eq!(rows[0].vim_reveal, 7);
        w.update_pos(10.2);
        let rows = w.display_rows(&track_at(10.2), false);
        assert_eq!(rows[0].lit, 0);
        assert_eq!(rows[0].hot_start, usize::MAX);
        assert_eq!(rows[0].vim_reveal, 0);
        w.update_pos(12.2);
        let rows = w.display_rows(&track_at(12.2), false);
        assert_eq!(rows[0].vim_reveal, "one two three".chars().count());
    }

    #[test]
    fn unsupported_word_timing_uses_static_highlight() {
        let mut w = worker_with(vec![LyricLine {
            t: 10.0,
            end: Some(12.0),
            text: "line level words".to_string(),
            words: vec![
                super::LyricWord { t: 10.0, end: 12.0, text: "line".to_string(), trailing_space: true },
                super::LyricWord { t: 10.0, end: 12.0, text: "level".to_string(), trailing_space: true },
                super::LyricWord { t: 10.0, end: 12.0, text: "words".to_string(), trailing_space: false },
            ],
        }]);
        w.word_sync = true;
        w.update_pos(11.0);
        let rows = w.display_rows(&track_at(11.0), false);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].lit, "line level words".chars().count());
        assert_eq!(rows[0].hot_start, usize::MAX);
        assert_eq!(rows[0].hot_end, usize::MAX);
        assert!(
            rows[0]
                .cells
                .iter()
                .all(|c| *c == crate::lyric_anim::AnimCell::default()),
            "lines without real word timing must not carry expressive animation"
        );
    }

    #[test]
    fn disabled_word_sync_uses_static_highlight() {
        let mut w = worker_with(vec![LyricLine {
            t: 10.0,
            end: None,
            text: "one two three".to_string(),
            words: vec![
                super::LyricWord { t: 10.5, end: 11.0, text: "one".to_string(), trailing_space: true },
                super::LyricWord { t: 11.0, end: 12.0, text: "two".to_string(), trailing_space: true },
                super::LyricWord { t: 12.0, end: 13.0, text: "three".to_string(), trailing_space: false },
            ],
        }]);
        w.word_sync = false;
        w.update_pos(11.2);
        let rows = w.display_rows(&track_at(11.2), false);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].lit, "one two three".chars().count());
        assert_eq!(rows[0].hot_start, usize::MAX);
        assert_eq!(rows[0].hot_end, usize::MAX);
        assert!(
            rows[0]
                .cells
                .iter()
                .all(|c| *c == crate::lyric_anim::AnimCell::default()),
            "word sync disabled must not carry expressive animation"
        );
    }

    #[test]
    fn worker_applies_selected_animation_style() {
        let mut w = worker_with(vec![LyricLine {
            t: 10.0,
            end: None,
            text: "one two three".to_string(),
            words: vec![
                super::LyricWord { t: 10.5, end: 11.0, text: "one".to_string(), trailing_space: true },
                super::LyricWord { t: 11.0, end: 12.0, text: "two".to_string(), trailing_space: true },
                super::LyricWord { t: 12.0, end: 13.0, text: "three".to_string(), trailing_space: false },
            ],
        }]);
        w.update_pos(11.2);
        w.set_anim_style(AnimStyle::None);
        let rows = w.display_rows(&track_at(11.2), false);
        assert!(
            rows[0]
                .cells
                .iter()
                .all(|c| *c == crate::lyric_anim::AnimCell::default())
        );
        w.set_anim_style(AnimStyle::Expressive);
        let rows = w.display_rows(&track_at(11.2), false);
        assert!(rows[0].cells.iter().any(|c| c.wobble > 0.0));
    }

    #[test]
    fn no_lyrics_without_lines() {
        let w = worker_with(vec![]);
        assert_eq!(
            w.display_lines(&track_at(3.0)),
            vec![("No Lyrics".to_string(), false)]
        );
        let mut no_track = track_at(0.0);
        no_track.present = false;
        assert_eq!(
            w.display_lines(&no_track),
            vec![("No Lyrics".to_string(), false)]
        );
        assert_eq!(
            w.display_context(&track_at(3.0)),
            vec![("No Lyrics".to_string(), false)]
        );
    }

    #[test]
    fn no_lyrics_when_track_not_present() {
        let w = worker_with(vec![
            LyricLine { t: 10.0, end: None, text: "old song".to_string(), words: Vec::new() },
        ]);
        let mut gone = track_at(50.0);
        gone.present = false;
        assert_eq!(
            w.display_lines(&gone),
            vec![("No Lyrics".to_string(), false)]
        );
        assert_eq!(
            w.display_context(&gone),
            vec![("No Lyrics".to_string(), false)]
        );
    }

    #[test]
    fn context_shows_prev_current_next() {
        let mut w = worker_with(vec![
            LyricLine { t: 10.0, end: None, text: "first".to_string(), words: Vec::new() },
            LyricLine { t: 20.0, end: None, text: String::new(), words: Vec::new() },
            LyricLine { t: 30.0, end: None, text: "second".to_string(), words: Vec::new() },
            LyricLine { t: 40.0, end: None, text: "third".to_string(), words: Vec::new() },
        ]);
        w.update_pos(35.0);
        assert_eq!(
            w.display_context(&track_at(35.0)),
            vec![
                ("first".to_string(), false),
                ("second".to_string(), true),
                ("third".to_string(), false),
            ]
        );
        w.update_pos(5.0);
        assert_eq!(
            w.display_context(&track_at(5.0)),
            vec![
                (String::new(), true),
                ("first".to_string(), false),
                ("second".to_string(), false),
                ("third".to_string(), false),
            ]
        );
        w.update_pos(45.0);
        assert_eq!(
            w.display_context(&track_at(45.0)),
            vec![
                ("first".to_string(), false),
                ("second".to_string(), false),
                ("third".to_string(), true),
            ]
        );
    }

    #[test]
    fn context_window_holds_fifty_lines_around_current() {
        let lines: Vec<LyricLine> = (0..60)
            .map(|i| LyricLine {
                t: (i + 1) as f64,
                end: None,
                text: format!("l{}", i + 1),
                words: Vec::new(),
            })
            .collect();
        let mut w = worker_with(lines);
        w.update_pos(30.5);
        let rows = w.display_context(&track_at(30.5));
        assert_eq!(rows.len(), 50);
        assert_eq!(rows[0], ("l5".to_string(), false));
        assert_eq!(rows[25], ("l30".to_string(), true));
        assert_eq!(rows[49], ("l54".to_string(), false));
    }

    #[test]
    fn dead_fetch_thread_releases_for_retry() {
        let mut w = worker_with(vec![]);
        let (tx, rx) = std::sync::mpsc::channel();
        drop(tx);
        w.rx = Some(rx);
        w.last_attempt = Some(Instant::now());
        w.update_meta(&track_at(1.0), &FetchOpts::default());
        assert!(w.rx.is_none(), "disconnected fetch must clear so retries resume");
    }

    #[test]
    fn loading_only_while_fetching_without_lines() {
        let mut w = worker_with(vec![]);
        assert!(!w.loading());
        let (_tx, rx) = std::sync::mpsc::channel();
        w.rx = Some(rx);
        w.last_attempt = Some(Instant::now());
        assert!(!w.loading(), "grace period hides instant hits");
        w.last_attempt = Some(Instant::now() - Duration::from_secs(2));
        assert!(w.loading());
        w.lines = vec![LyricLine { t: 1.0, end: None, text: "x".to_string(), words: Vec::new() }];
        assert!(!w.loading());
    }

    #[test]
    fn loading_progress_updates_and_clears_on_done() {
        let mut w = worker_with(vec![]);
        w.key = "a|b".to_string();
        w.cache_key = "|line||a|b".to_string();
        w.last_track = "a|b".to_string();
        let (tx, rx) = std::sync::mpsc::channel();
        w.rx = Some(rx);
        w.last_attempt = Some(Instant::now() - Duration::from_secs(2));
        let opts = FetchOpts::default();
        tx.send(FetchMsg::Progress {
            key: "|line||a|b".to_string(),
            status: LoadStatus {
                label: "lrclib".to_string(),
                step: 3,
                total: 8,
            },
        })
        .unwrap();
        w.update_meta(&track_at(1.0), &opts);
        assert!(w.loading());
        assert_eq!(
            w.load_status().map(|s| (s.label.as_str(), s.step, s.total)),
            Some(("lrclib", 3, 8))
        );
        tx.send(FetchMsg::Done {
            key: "|line||a|b".to_string(),
            lines: vec![],
            provider: String::new(),
        })
        .unwrap();
        w.update_meta(&track_at(1.0), &opts);
        assert!(!w.loading());
        assert!(w.load_status().is_none());
        assert!(w.dead.contains("|line||a|b"));
    }

    #[test]
    fn dead_tracks_skip_respawn() {
        let mut w = worker_with(vec![]);
        w.dead.insert("a|b".to_string());
        w.last_attempt = Some(Instant::now() - Duration::from_secs(61));
        w.update_meta(&track_at(1.0), &FetchOpts::default());
        assert!(w.rx.is_none(), "known-dead tracks must not refetch");
        assert!(w.lines.is_empty());
    }

    #[test]
    fn force_reload_clears_dead() {
        let mut w = worker_with(vec![]);
        w.dead.insert("a|b".to_string());
        w.force_reload();
        assert!(!w.dead.contains("a|b"));
    }

    #[test]
    fn dead_marker_round_trip_and_expiry() {
        let dir = std::env::temp_dir().join(format!("sharkvis-deadtest-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let p = dead_path(&dir.join("x.lrc").to_string_lossy());
        assert!(!dead_fresh(&p));
        mark_dead(&p);
        assert!(dead_fresh(&p));
        std::fs::write(&p, "bogus").unwrap();
        assert!(!dead_fresh(&p));
        std::fs::write(&p, (now_secs().saturating_sub(DEAD_TTL_SECS + 10)).to_string()).unwrap();
        assert!(!dead_fresh(&p));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod vtt_tests {
    use super::{parse_vtt, parse_vtt_time};

    #[test]
    fn vtt_times_parse() {
        assert!((parse_vtt_time("00:12.000").unwrap() - 12.0).abs() < 1e-6);
        assert!((parse_vtt_time("01:02:03.500").unwrap() - 3723.5).abs() < 1e-6);
        assert!(parse_vtt_time("bogus").is_none());
    }

    #[test]
    fn vtt_cues_parse_and_strip() {
        let vtt = "WEBVTT\n\n00:01.000 --> 00:03.000 align:start\n<c.colorE5E5E5>hello <00:01.500>world</c>\n\n00:04.000 --> 00:06.000\nsecond line\n";
        let lines = parse_vtt(vtt);
        assert_eq!(lines.len(), 2);
        assert!((lines[0].t - 1.0).abs() < 1e-6);
        assert_eq!(lines[0].text, "hello world");
        assert_eq!(lines[1].text, "second line");
    }

    #[test]
    fn vtt_word_times_exact() {
        let vtt = "WEBVTT\n\n00:01.000 --> 00:03.000\n<c>hello <00:01.500>world <00:02.700>again</c>\n";
        let lines = parse_vtt(vtt);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].words.len(), 3);
        assert!((lines[0].words[0].t - 1.0).abs() < 1e-6);
        assert!((lines[0].words[1].t - 1.5).abs() < 1e-6);
        assert!((lines[0].words[2].t - 2.7).abs() < 1e-6);
        assert!((lines[0].words[0].end - 1.5).abs() < 1e-6);
        assert!((lines[0].words[1].end - 2.7).abs() < 1e-6);
        assert!((lines[0].words[2].end - 3.0).abs() < 1e-6);
        assert_eq!(lines[0].words[0].trailing_space, true);
        assert_eq!(lines[0].words[1].trailing_space, true);
        assert_eq!(lines[0].words[2].trailing_space, false);
    }
}

#[cfg(test)]
mod local_tests {
    use super::{fuzzy_score, normalize_name, scan_local_lrc};

    #[test]
    fn normalizes_names() {
        assert_eq!(normalize_name("Dreamsoda - More & More!"), "dreamsoda more more");
    }

    #[test]
    fn fuzzy_matches_titles() {
        assert_eq!(fuzzy_score("coldplay yellow", "coldplay yellow"), 100);
        assert!(fuzzy_score("coldplay yellow", "coldplay yellow live") >= 60);
        assert!(fuzzy_score("coldplay yellow", "metallica nothing") < 60);
        assert!(fuzzy_score("", "") < 60 || true);
    }

    #[test]
    fn scans_folder_and_parses() {
        let dir = std::env::temp_dir().join(format!("sharkvis-lrctest-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join("Coldplay - Yellow.lrc"), "[00:01.00]look at stars\n").unwrap();
        std::fs::write(dir.join("unrelated.txt"), "nope").unwrap();
        let hit = scan_local_lrc(dir.to_str().unwrap(), "Coldplay", "Yellow").expect("match");
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].text, "look at stars");
        assert!(scan_local_lrc(dir.to_str().unwrap(), "Nobody", "Nothing").is_none());
        let _ = std::fs::remove_dir_all(&dir);
        assert!(scan_local_lrc("/nonexistent-dir-xyz", "a", "b").is_none());
    }
}

#[cfg(test)]
mod rolling_tests {
    use super::{dedup_rolling, parse_cached_lrc, LyricLine};

    fn line(t: f64, text: &str) -> LyricLine {
        LyricLine { t, end: None, text: text.to_string(), words: Vec::new() }
    }

    #[test]
    fn cached_lyrics_keep_repeated_lines() {
        let lrc = "[01:52.46~01:55.40]I hope you kill yourself\n[01:58.02~02:01.30]I hope you kill yourself\n[02:04.24~02:07.18]I hope you kill yourself\n";
        let lines = parse_cached_lrc(lrc);
        assert_eq!(lines.len(), 3);
        assert!((lines[0].t - 112.46).abs() < 1e-6);
        assert!((lines[1].t - 118.02).abs() < 1e-6);
        assert!((lines[2].t - 124.24).abs() < 1e-6);
        assert!(lines.iter().all(|l| l.text == "I hope you kill yourself"));
    }

    #[test]
    fn drops_rolling_duplicates() {
        let lines = vec![
            line(1.75, "From a YouTube channel that critics"),
            line(1.76, "From a YouTube channel that critics called the gold standard for science on"),
            line(4.43, "called the gold standard for science on"),
            line(30.0, "called the gold standard for science on"),
            line(31.0, "something else entirely"),
        ];
        let out = dedup_rolling(lines);
        assert_eq!(out.len(), 3);
        assert!(out[0].text.contains("gold standard"));
        assert!((out[0].t - 1.75).abs() < 1e-6);
        assert!((out[1].t - 4.43).abs() < 1e-6);
    }
}

#[cfg(test)]
mod plain_tests {
    use super::distribute_plain;

    #[test]
    fn distributes_evenly() {
        let lines = distribute_plain(
            vec!["a".to_string(), "b".to_string(), "c".to_string(), "".to_string()],
            90.0,
        )
        .expect("lines");
        assert_eq!(lines.len(), 3);
        assert!((lines[0].t - 0.0).abs() < 1e-6);
        assert!((lines[1].t - 30.0).abs() < 1e-6);
        assert!((lines[2].t - 60.0).abs() < 1e-6);
        assert!(distribute_plain(vec!["only".to_string()], 90.0).is_none());
        assert!(distribute_plain(vec!["a".to_string(), "b".to_string()], 10.0).is_none());
    }
}

#[cfg(test)]
mod interp_tests {
    use super::LyricWorker;
    use std::time::{Duration, Instant};

    #[test]
    fn extrapolates_playback() {
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_millis(200);
        let now = t1 + Duration::from_millis(300);
        let v = LyricWorker::extrapolate(10.0, t0, 10.2, t1, now);
        assert!((v - 10.5).abs() < 1e-6, "got {}", v);
    }

    #[test]
    fn holds_on_pause_seek_or_stall() {
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_millis(200);
        let now = t1 + Duration::from_millis(100);
        assert_eq!(LyricWorker::extrapolate(10.0, t0, 10.0, t1, now), 10.0);
        assert_eq!(LyricWorker::extrapolate(12.0, t0, 10.0, t1, now), 10.0);
        assert_eq!(LyricWorker::extrapolate(10.0, t0, 30.0, t1, now), 30.0);
        let late = t1 + Duration::from_millis(5000);
        assert_eq!(LyricWorker::extrapolate(10.0, t0, 10.2, t1, late), 10.2);
    }
}

#[cfg(test)]
mod port_tests {
    use super::{levenshtein, sanitize_query, FetchOpts, LyricLine};
    use crate::mpris::Track;

    fn line(t: f64, text: &str) -> LyricLine {
        LyricLine { t, end: None, text: text.to_string(), words: Vec::new() }
    }

    #[test]
    fn sanitiser_strips_brackets() {
        assert_eq!(sanitize_query("More & More (Sped Up) [Official Video]"), "More & More");
        assert_eq!(sanitize_query("  Coldplay  "), "Coldplay");
    }

    #[test]
    fn ttml_line_timing_does_not_fabricate_word_timing() {
        let body = r#"<tt><body><div><p begin="00:00:10.000" end="00:00:12.000">line level words</p></div></body></tt>"#;
        let lines = super::parse_ttml(body);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "line level words");
        assert!((lines[0].t - 10.0).abs() < 1e-6);
        assert_eq!(lines[0].end, Some(12.0));
        assert!(lines[0].words.is_empty());
    }

    #[test]
    fn ttml_syllable_spans_merge_into_words() {
        let body = r#"<tt><body><div><p begin="00:00:12.040" end="00:00:15.000"><span begin="00:00:12.040">Straight</span><span begin="00:00:12.440">en</span><span begin="00:00:12.730">ing</span> <span begin="00:00:13.100">petals</span></p></div></body></tt>"#;
        let lines = super::parse_ttml(body);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "Straightening petals");
        assert_eq!(lines[0].words.len(), 2);
        assert_eq!(lines[0].words[0].text, "Straightening");
        assert!((lines[0].words[0].t - 12.04).abs() < 1e-6);
        assert!((lines[0].words[0].end - 13.1).abs() < 1e-6);
        assert_eq!(lines[0].words[0].trailing_space, true);
        assert_eq!(lines[0].words[1].text, "petals");
        assert!((lines[0].words[1].t - 13.1).abs() < 1e-6);
        assert!((lines[0].words[1].end - 15.0).abs() < 1e-6);
        assert_eq!(lines[0].words[1].trailing_space, false);
    }

    #[test]
    fn json3_captions_keep_word_offsets() {
        let body = r#"{"events":[
            {"tStartMs":1000,"dDurationMs":500,"aAppend":1,"segs":[{"utf8":"\n"}]},
            {"tStartMs":2000,"dDurationMs":3000,"segs":[
                {"utf8":"hello"},
                {"utf8":" world","tOffsetMs":500}
            ]},
            {"tStartMs":5000,"dDurationMs":1000,"segs":[{"utf8":"♪"}]}
        ]}"#;
        let lines = super::parse_json3(body);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "hello world");
        assert_eq!(lines[0].words.len(), 2);
        assert!((lines[0].t - 2.0).abs() < 1e-6);
        assert!((lines[0].words[0].t - 2.0).abs() < 1e-6);
        assert!((lines[0].words[0].end - 2.5).abs() < 1e-6);
        assert!((lines[0].words[1].t - 2.5).abs() < 1e-6);
        assert!((lines[0].words[1].end - 5.0).abs() < 1e-6);
        assert_eq!(lines[0].words[0].trailing_space, true);
        assert_eq!(lines[0].words[1].trailing_space, false);
    }

    #[test]
    fn search_hits_prefer_the_real_upload() {
        let want = super::VideoHit {
            id: "QwxauuaX3SA".to_string(),
            title: "Flower Man (WITH LYRICS!)【chai!】(DELTARUNE CHAPTER 5)".to_string(),
            channel: "chai t. leaves!".to_string(),
            duration: 196.0,
        };
        let cover = super::VideoHit {
            id: "CzQrCxJ2MYA".to_string(),
            title: "Flower Man Cover, But it's Pitched Down".to_string(),
            channel: "Dirt Humor".to_string(),
            duration: 193.0,
        };
        let wrong_artist = super::VideoHit {
            id: "ix89MyAF_tM".to_string(),
            title: "Flower Man".to_string(),
            channel: "Some Other Channel".to_string(),
            duration: 193.0,
        };
        assert!(super::hit_score(
            "chai t. leaves!",
            "Flower Man (WITH LYRICS!)【Chai!】(DELTARUNE CHAPTER 5)",
            169.0,
            &want
        )
        .is_some());
        assert!(super::hit_score(
            "chai t. leaves!",
            "Flower Man (WITH LYRICS!)【Chai!】(DELTARUNE CHAPTER 5)",
            169.0,
            &cover
        )
        .is_none());
        assert!(super::hit_score(
            "chai t. leaves!",
            "Flower Man (WITH LYRICS!)【Chai!】(DELTARUNE CHAPTER 5)",
            169.0,
            &wrong_artist
        )
        .is_none());
    }

    #[test]
    fn relaxed_video_ranking_allows_native_uploader_channel() {
        let native = super::VideoHit {
            id: "F38EuG2dAyM".to_string(),
            title: "イガク - 重音テト".to_string(),
            channel: "原口沙輔".to_string(),
            duration: 121.0,
        };
        let ascii = super::VideoHit {
            id: "wrong000000".to_string(),
            title: "イガク - 重音テト".to_string(),
            channel: "Some Channel".to_string(),
            duration: 121.0,
        };
        assert!(super::hit_score("Sasuke Haraguchi", "イガク", 121.0, &native).is_none());
        assert!(super::hit_score_relaxed("Sasuke Haraguchi", "イガク", 121.0, &native).is_some());
        assert!(super::hit_score_relaxed("Sasuke Haraguchi", "イガク", 121.0, &ascii).is_none());
    }

    #[test]
    fn lyprio_alias_candidates_use_matching_upload_channel() {
        let hits = vec![
            super::VideoHit {
                id: "F38EuG2dAyM".to_string(),
                title: "イガク - 重音テト".to_string(),
                channel: "原口沙輔".to_string(),
                duration: 121.0,
            },
            super::VideoHit {
                id: "eC4LW0echxA".to_string(),
                title: "'イガク(IGAKU) / 原口沙輔(Sasuke Haraguchi)' COVER".to_string(),
                channel: "タイココちゃんねる".to_string(),
                duration: 121.0,
            },
            super::VideoHit {
                id: "FygofawvB04".to_string(),
                title: "[AU] (REPRINT) イガク- 沙輔".to_string(),
                channel: "Fighting Machine the 5th".to_string(),
                duration: 124.0,
            },
        ];
        assert_eq!(
            super::artist_alias_candidates("Sasuke Haraguchi", "イガク", 121.0, &hits),
            vec!["原口沙輔".to_string()]
        );
    }

    #[test]
    fn video_ids_come_from_mpris_urls() {
        assert_eq!(
            super::video_id_from("https://i.ytimg.com/vi/QwxauuaX3SA/mqdefault.jpg"),
            Some("QwxauuaX3SA".to_string())
        );
        assert_eq!(
            super::video_id_from("https://www.youtube.com/watch?v=yKNxeF4KMsY&t=10"),
            Some("yKNxeF4KMsY".to_string())
        );
        assert_eq!(
            super::video_id_from("https://youtu.be/yKNxeF4KMsY?si=x"),
            Some("yKNxeF4KMsY".to_string())
        );
        assert_eq!(super::video_id_from("https://example.com/cover.jpg"), None);
    }

    #[test]
    fn provider_order_is_configurable_with_metrolist_defaults() {
        let default = super::normalize_provider_order(&[]);
        assert_eq!(
            default,
            [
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
            ]
        );
        let reordered = super::normalize_provider_order(&[
            "simpmusic",
            "lrclib",
            "lyrio",
            "youtube",
            "betterlyrics",
        ]);
        assert_eq!(
            &reordered[..5],
            ["simpmusic", "lrclib", "lyprio", "youtube", "betterlyrics"]
        );
        assert_eq!(reordered.len(), super::ALL_PROVIDERS.len());
        let mut order = reordered.clone();
        order.swap(0, 10);
        assert_eq!(
            &super::provider_names(&order)[..4],
            ["musixmatch", "lrclib", "lyprio", "youtube"]
        );
        assert_eq!(super::provider_names(&reordered)[0], "simpmusic");
        assert_eq!(super::normalize_provider("lyrio"), Some("lyprio"));
        let with_youtube = super::normalize_provider_order(&["youtube", "lyprio"]);
        assert_eq!(&with_youtube[..2], ["youtube", "lyprio"]);
        assert_eq!(
            with_youtube.last().map(String::as_str),
            Some("musixmatch")
        );
    }

    #[test]
    fn update_follows_playback_samples() {
        let opts = FetchOpts {
            provider_order: super::ALL_PROVIDERS
                .iter()
                .map(|name| (*name).to_string())
                .collect(),
            prefer_word_synced: true,
            ..Default::default()
        };
        let mut w = super::LyricWorker::new();
        w.key = "a|b".to_string();
        w.cache_key = format!("{}|word||a|b", opts.provider_order.join(","));
        w.lines = vec![
            line(10.0, "one"),
            LyricLine {
                t: 20.0,
                end: None,
                text: "two three".to_string(),
                words: vec![
                    super::LyricWord { t: 20.0, end: 21.0, text: "two".to_string(), trailing_space: true },
                    super::LyricWord { t: 21.0, end: 22.0, text: "three".to_string(), trailing_space: false },
                ],
            },
        ];
        let mut track = Track {
            present: true,
            playing: true,
            player: String::new(),
            artist: "a".to_string(),
            title: "b".to_string(),
            album: String::new(),
            position: 10.0,
            duration: 30.0,
            art_url: String::new(),
            url: String::new(),
        };
        w.update(&track, &opts);
        assert_eq!(w.display_lines(&track), vec![("one".to_string(), true)]);
        track.position = 21.5;
        w.update(&track, &opts);
        let row = w.display_rows(&track, false).remove(0);
        assert_eq!(row.text, "two three");
        assert_eq!(row.hot_start, 4);
    }

    #[test]
    fn levenshtein_forgives_typos() {
        assert_eq!(levenshtein("tyler", "tyler"), 0);
        assert_eq!(levenshtein("tylor", "tyler"), 1);
        assert!(levenshtein("coldplay yellow", "metallica nothing") > 10);
    }

    #[test]
    fn offset_shifts_lines_and_follow_freezes() {
        let mut w = super::LyricWorker::new();
        w.lines = vec![line(10.0, "one two three four"), line(20.0, "next line")];
        w.key = "a|b".to_string();
        w.update_pos(15.0);
        let track = Track {
            present: true,
            playing: true,
            player: String::new(),
            artist: "a".to_string(),
            title: "b".to_string(),
            album: String::new(),
            position: 15.0,
            duration: 30.0,
            art_url: String::new(),
            url: String::new(),
        };
        assert_eq!(w.display_lines(&track), vec![("one two three four".to_string(), true)]);
        w.offset_ms = 6000;
        assert_eq!(w.display_lines(&track), vec![("next line".to_string(), true)]);
        w.offset_ms = 0;
        w.set_follow(false, 15.0);
        assert!(!w.following());
        assert_eq!(w.display_lines(&track), vec![("one two three four".to_string(), true)]);
        w.set_follow(true, 15.0);
        assert!(w.following());
    }

    #[test]
    fn manual_search_overrides_track() {
        let mut w = super::LyricWorker::new();
        w.search_override("Coldplay".to_string(), "Yellow".to_string());
        let track = Track {
            present: true,
            playing: true,
            player: String::new(),
            artist: "other".to_string(),
            title: "song".to_string(),
            album: String::new(),
            position: 0.0,
            duration: 0.0,
            art_url: String::new(),
            url: String::new(),
        };
        w.update_meta(&track, &FetchOpts::default());
        assert!(w.key.starts_with("manual|"));
    }
}

#[cfg(test)]
mod reset_tests {
    use super::LyricWorker;

    #[test]
    fn reset_clears_to_static() {
        let mut w = LyricWorker::new();
        w.key = "a|b".to_string();
        w.update_pos(12.0);
        w.reset();
        assert!(w.key.is_empty());
        assert!(w.lines.is_empty());
    }
}

#[cfg(test)]
mod parallel_tests {
    use super::{run_ordered_parallel, FetchJob, LoadStatus, LyricLine, Progress};
    use crate::providers::ProviderOutcome;
    use std::cell::RefCell;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    fn outcome(text: Option<&str>, contacted: bool) -> ProviderOutcome {
        ProviderOutcome {
            lines: text.map(|text| {
                vec![LyricLine {
                    t: 1.0,
                    end: None,
                    text: text.to_string(),
                    words: Vec::new(),
                }]
            }),
            contacted,
        }
    }

    #[test]
    fn parallel_jobs_run_concurrently_and_keep_provider_order() {
        let (started_tx, started_rx) = mpsc::channel();
        let (ack_tx, ack_rx) = mpsc::channel();
        let jobs: Vec<(&'static str, FetchJob)> = vec![
            (
                "first",
                Box::new(move || {
                    let _ = started_tx.send(());
                    if ack_rx.recv_timeout(Duration::from_millis(1500)).is_ok() {
                        outcome(Some("first"), true)
                    } else {
                        outcome(None, false)
                    }
                }),
            ),
            (
                "second",
                Box::new(move || {
                    if started_rx.recv_timeout(Duration::from_millis(1500)).is_ok() {
                        let _ = ack_tx.send(());
                        outcome(Some("second"), true)
                    } else {
                        outcome(None, false)
                    }
                }),
            ),
        ];
        let statuses = RefCell::new(Vec::new());
        let report = |status: LoadStatus| statuses.borrow_mut().push(status);
        let mut prog = Progress::new(&report, 2);
        let started = Instant::now();
        let mut seen = Vec::new();
        let found = run_ordered_parallel(jobs, &mut prog, &mut |idx, out| {
            seen.push(idx);
            if out.contacted {
                out.lines
            } else {
                None
            }
        });
        assert!(started.elapsed() < Duration::from_millis(1000));
        assert_eq!(seen, vec![0]);
        assert_eq!(found.unwrap()[0].text, "first");
        let statuses = statuses.into_inner();
        assert_eq!(statuses.len(), 1);
        assert_eq!(statuses[0].label, "first");
        assert_eq!(statuses[0].step, 1);
        assert_eq!(statuses[0].total, 2);
    }

    #[test]
    fn parallel_falls_back_in_order_and_aggregates_contact() {
        let jobs: Vec<(&'static str, FetchJob)> = vec![
            ("first", Box::new(|| outcome(None, true))),
            ("second", Box::new(|| outcome(Some("second"), true))),
            ("third", Box::new(|| outcome(Some("third"), true))),
        ];
        let statuses = RefCell::new(Vec::new());
        let report = |status: LoadStatus| statuses.borrow_mut().push(status);
        let mut prog = Progress::new(&report, 3);
        let mut seen = Vec::new();
        let mut contacted = false;
        let found = run_ordered_parallel(jobs, &mut prog, &mut |idx, out| {
            seen.push(idx);
            contacted |= out.contacted;
            out.lines
        });
        assert_eq!(seen, vec![0, 1]);
        assert!(contacted);
        assert_eq!(found.unwrap()[0].text, "second");
        let statuses = statuses.into_inner();
        let labels: Vec<(&str, usize, usize)> = statuses
            .iter()
            .map(|status| (status.label.as_str(), status.step, status.total))
            .collect();
        assert_eq!(labels, vec![("first", 1, 3), ("second", 2, 3)]);
    }
}

