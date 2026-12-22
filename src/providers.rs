use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::crypto::{base64_decode, hex_lower, hmac_sha256};
use crate::lyrics::{
    artist_aliases, decode_entities, distribute_plain, finalize_lines, levenshtein, normalize_name,
    parse_inline_words, parse_lrc, parse_ttml, parse_ttml_plain, ranked_video_ids, sanitize_query,
    url_encode, FetchOpts, LyricLine, LyricWord,
};
use crate::mpris::cmd_out;

pub(crate) struct ProviderOutcome {
    pub lines: Option<Vec<LyricLine>>,
    pub contacted: bool,
}

fn none(contacted: bool) -> ProviderOutcome {
    ProviderOutcome {
        lines: None,
        contacted,
    }
}

fn fetch_with_aliases<F>(
    artist: &str,
    title: &str,
    duration: f64,
    mut fetch: F,
) -> ProviderOutcome
where
    F: FnMut(&str) -> ProviderOutcome,
{
    let first = fetch(artist);
    if first.lines.is_some() {
        return first;
    }
    let mut contacted = first.contacted;
    let want = normalize_name(artist);
    for alias in artist_aliases(artist, title, duration) {
        if normalize_name(&alias) == want {
            continue;
        }
        let out = fetch(&alias);
        contacted |= out.contacted;
        if out.lines.is_some() {
            return ProviderOutcome {
                lines: out.lines,
                contacted,
            };
        }
    }
    ProviderOutcome {
        lines: None,
        contacted,
    }
}

fn curl(args: &[String], timeout_ms: u64) -> Option<(u16, String)> {
    let mut argv: Vec<String> = vec![
        "-sS".to_string(),
        "-L".to_string(),
        "-m".to_string(),
        "15".to_string(),
        "-w".to_string(),
        "\n__SV_STATUS__%{http_code}".to_string(),
    ];
    argv.extend(args.iter().cloned());
    let refs: Vec<&str> = argv.iter().map(|s| s.as_str()).collect();
    let out = cmd_out("curl", &refs, timeout_ms)?;
    let idx = out.rfind("__SV_STATUS__")?;
    let status = out[idx + 13..].trim().parse::<u16>().ok()?;
    Some((status, out[..idx].to_string()))
}

fn find_blank_line(s: &str) -> Option<(usize, usize)> {
    let crlf = s.find("\r\n\r\n").map(|i| (i, 4));
    let lf = s.find("\n\n").map(|i| (i, 2));
    match (crlf, lf) {
        (Some(a), Some(b)) => Some(if a.0 <= b.0 { a } else { b }),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn curl_response(
    args: &[String],
    timeout_ms: u64,
) -> Option<(u16, HashMap<String, String>, String)> {
    let mut argv: Vec<String> = vec![
        "-sS".to_string(),
        "-m".to_string(),
        "20".to_string(),
        "-D".to_string(),
        "-".to_string(),
        "-w".to_string(),
        "\n__SV_STATUS__%{http_code}".to_string(),
    ];
    argv.extend(args.iter().cloned());
    let refs: Vec<&str> = argv.iter().map(|s| s.as_str()).collect();
    let out = cmd_out("curl", &refs, timeout_ms)?;
    let idx = out.rfind("__SV_STATUS__")?;
    let status = out[idx + 13..].trim().parse::<u16>().ok()?;
    let mut rest = &out[..idx];
    let mut headers = HashMap::new();
    loop {
        let Some((end, sep_len)) = find_blank_line(rest) else {
            return Some((status, headers, rest.to_string()));
        };
        let block = &rest[..end];
        let mut lines = block.lines();
        let code = lines
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|s| s.parse::<u16>().ok());
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        rest = &rest[end + sep_len..];
        if code == Some(100) {
            continue;
        }
        break;
    }
    Some((status, headers, rest.to_string()))
}

fn get(url: &str, headers: &[(&str, &str)]) -> Option<(u16, String)> {
    let mut args = Vec::new();
    for (k, v) in headers {
        args.push("-H".to_string());
        args.push(format!("{}: {}", k, v));
    }
    args.push(url.to_string());
    curl(&args, 20000)
}

fn tag_time(s: &str) -> Option<f64> {
    let s = s.trim();
    let (min, rest) = s.split_once(':')?;
    let sec: f64 = rest.replace(',', ".").parse().ok()?;
    Some(min.parse::<f64>().ok()? * 60.0 + sec)
}

fn parse_word_tags(
    body: &str,
    line_start: Option<f64>,
    line_end: Option<f64>,
) -> (String, Vec<LyricWord>) {
    let parsed = parse_inline_words(body, line_start, line_end, true, true);
    let words = if parsed.saw { parsed.words } else { Vec::new() };
    (parsed.display, words)
}

fn strip_legacy_markers(body: &str) -> (String, bool) {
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

fn parse_elrc(text: &str) -> Vec<LyricLine> {
    let mut offset = 0.0;
    let mut out = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if !line.starts_with('[') {
            continue;
        }
        let Some(close) = line.find(']') else {
            continue;
        };
        let tag = &line[1..close];
        if tag.starts_with("offset:") {
            offset = tag[7..].trim().parse::<f64>().unwrap_or(0.0) / 1000.0;
            continue;
        }
        let (start_tag, end_tag) = match tag.split_once('~') {
            Some((a, b)) => (a, Some(b)),
            None => (tag, None),
        };
        let Some(raw_t) = tag_time(start_tag) else {
            continue;
        };
        let raw_end = end_tag.and_then(tag_time).filter(|e| *e > raw_t);
        let (body, background) = strip_legacy_markers(&line[close + 1..]);
        if background {
            continue;
        }
        let (display, mut words) = parse_word_tags(&body, Some(raw_t), raw_end);
        if display.is_empty() {
            continue;
        }
        let t = raw_t + offset;
        let end = raw_end.map(|e| e + offset).filter(|e| *e > t);
        for w in &mut words {
            let raw_end_valid = w.end.is_finite() && w.end > w.t;
            w.t += offset;
            w.end = if raw_end_valid { w.end + offset } else { 0.0 };
        }
        out.push(LyricLine { t, end, text: display, words });
    }
    out.sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap_or(std::cmp::Ordering::Equal));
    finalize_lines(&mut out);
    out
}

fn lyprio_json_i64(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_f64().map(|f| f as i64))
}

fn parse_mlx_json(text: &str) -> Vec<LyricLine> {
    let Ok(root) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    if root.get("version").and_then(lyprio_json_i64) != Some(2) {
        return Vec::new();
    }
    let Some(raw_lines) = root.get("lines").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in raw_lines {
        if line
            .get("background")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            continue;
        }
        let start_ms = line.get("startMs").and_then(lyprio_json_i64);
        let t = start_ms.unwrap_or(0) as f64 / 1000.0;
        let end = start_ms
            .and_then(|_| line.get("endMs").and_then(lyprio_json_i64))
            .map(|ms| ms as f64 / 1000.0)
            .filter(|e| *e > t);
        let mut words = Vec::new();
        let mut raw_display = String::new();
        if let Some(arr) = line.get("words").and_then(Value::as_array) {
            for w in arr {
                let Some(raw) = w.get("text").and_then(Value::as_str) else {
                    continue;
                };
                let trailing_space = raw.ends_with(' ');
                let clean = if trailing_space {
                    &raw[..raw.len() - 1]
                } else {
                    raw
                };
                let word_text = clean.trim();
                raw_display.push_str(raw);
                if word_text.is_empty() {
                    continue;
                }
                let wt = w
                    .get("startMs")
                    .and_then(lyprio_json_i64)
                    .unwrap_or(start_ms.unwrap_or(0)) as f64
                    / 1000.0;
                let we = w.get("endMs").and_then(lyprio_json_i64).unwrap_or(0) as f64 / 1000.0;
                words.push(LyricWord {
                    t: wt,
                    end: if we > wt { we } else { 0.0 },
                    text: word_text.to_string(),
                    trailing_space,
                });
            }
        }
        let mut display = line
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if display.is_empty() {
            display = raw_display
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
        }
        if display.is_empty() {
            continue;
        }
        out.push(LyricLine {
            t,
            end,
            text: display,
            words,
        });
    }
    out.sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap_or(std::cmp::Ordering::Equal));
    finalize_lines(&mut out);
    decode_mlx_entities(&mut out);
    out
}

fn decode_mlx_entities(lines: &mut [LyricLine]) {
    for line in lines {
        line.text = decode_entities(&line.text);
        for word in &mut line.words {
            word.text = decode_entities(&word.text);
        }
    }
}

fn parse_mlx(text: &str) -> Vec<LyricLine> {
    if text.trim_start().starts_with('{') {
        return parse_mlx_json(text);
    }
    let mut out = Vec::new();
    let mut in_lyrics = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let section = &line[1..line.len() - 1];
            if section.eq_ignore_ascii_case("lyrics") {
                in_lyrics = true;
                continue;
            }
            if [
                "meta",
                "song",
                "agents",
                "agentcolors",
                "romanlyrics",
                "roman_lyrics",
                "translatedlyrics",
                "translated_lyrics",
                "colors",
                "songparts",
                "song_parts",
            ]
            .iter()
            .any(|name| section.eq_ignore_ascii_case(name))
            {
                in_lyrics = false;
                continue;
            }
        }
        if !in_lyrics {
            continue;
        }
        if line.starts_with('[') {
            let Some(close) = line.find(']') else {
                continue;
            };
            let tag = &line[1..close];
            let tag_lower = tag.to_ascii_lowercase();
            if tag_lower.starts_with("part")
                || tag_lower.starts_with("songpart")
                || tag_lower.starts_with("bg:")
            {
                continue;
            }
            let timing = tag.split('|').next().unwrap_or(tag);
            let (start, end_tag) = match timing.split_once('~') {
                Some((a, b)) => (a, Some(b)),
                None => (timing, None),
            };
            if let Some(t) = tag_time(start) {
                let end = end_tag.and_then(tag_time).filter(|e| *e > t);
                let (mut body, background) = strip_legacy_markers(&line[close + 1..]);
                if background {
                    continue;
                }
                if let Some(pos) = body.find("[bg:") {
                    body.truncate(pos);
                }
                let (display, words) = parse_word_tags(&body, Some(t), end);
                if !display.is_empty() {
                    out.push(LyricLine { t, end, text: display, words });
                }
                continue;
            }
            if ["ar:", "al:", "ti:", "au:", "by:", "re:", "ve:", "length:", "offset:"]
                .iter()
                .any(|prefix| tag_lower.starts_with(prefix))
            {
                continue;
            }
        }
        let (mut body, background) = strip_legacy_markers(line);
        if background {
            continue;
        }
        if let Some(pos) = body.find("[bg:") {
            body.truncate(pos);
        }
        let (display, words) = parse_word_tags(&body, None, None);
        if !display.is_empty() {
            let t = words.first().map(|w| w.t).unwrap_or(0.0);
            out.push(LyricLine {
                t,
                end: None,
                text: display,
                words,
            });
        }
    }
    out.sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap_or(std::cmp::Ordering::Equal));
    finalize_lines(&mut out);
    decode_mlx_entities(&mut out);
    out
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
            let Some(e) = chars.next() else {
                break;
            };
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

fn lr_is_word_char(c: char) -> bool {
    c.is_alphanumeric()
        || matches!(
            c as u32,
            0x0300..=0x036F
                | 0x1AB0..=0x1AFF
                | 0x1DC0..=0x1DFF
                | 0x20D0..=0x20FF
                | 0xFE20..=0xFE2F
        )
}

fn lr_normalize_title(s: &str) -> String {
    let mut out = String::new();
    let mut pending_space = false;
    for c in s.to_lowercase().chars() {
        if lr_is_word_char(c) {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(c);
        } else {
            pending_space = true;
        }
    }
    out
}

fn ascii_ci_at(s: &str, start: usize, pat: &str) -> bool {
    let bytes = s.as_bytes();
    let pat = pat.as_bytes();
    start + pat.len() <= bytes.len() && bytes[start..start + pat.len()].eq_ignore_ascii_case(pat)
}

const BRACKET_DECORATORS: [&str; 32] = [
    "official music video",
    "official video",
    "official lyric video",
    "official audio",
    "official 4k video",
    "official hd video",
    "official visualizer",
    "official visualiser",
    "music video",
    "lyric video",
    "lyrics video",
    "full video",
    "clip officiel",
    "video oficial",
    "video clip",
    "videoclip",
    "visualizer",
    "visualiser",
    "sing-along",
    "sing along",
    "singalong",
    "audio only",
    "official",
    "audio",
    "video",
    "mv",
    "m/v",
    "hd",
    "hq",
    "4k",
    "1080p",
    "",
];

const STANDALONE_DECORATORS: [&str; 29] = [
    "official music video",
    "official video",
    "official lyric video",
    "official audio",
    "official 4k video",
    "official hd video",
    "official visualizer",
    "official visualiser",
    "music video",
    "lyric video",
    "lyrics video",
    "full video",
    "clip officiel",
    "video oficial",
    "video clip",
    "videoclip",
    "visualizer",
    "visualiser",
    "sing-along",
    "sing along",
    "singalong",
    "audio only",
    "official",
    "mv",
    "m/v",
    "hd",
    "hq",
    "4k",
    "1080p",
];

fn match_longest_ci(s: &str, start: usize, phrases: &[&str]) -> Option<usize> {
    let mut best = None;
    for phrase in phrases {
        if !phrase.is_empty() && ascii_ci_at(s, start, phrase) {
            if best.is_none_or(|len: usize| phrase.len() > len) {
                best = Some(phrase.len());
            }
        }
    }
    best
}

fn clean_bracketed_decorators(s: &str) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < s.len() {
        let ch = s[i..].chars().next().unwrap();
        if matches!(ch, '(' | '[' | '{') {
            let mut j = i + ch.len_utf8();
            while let Some(c) = s[j..].chars().next() {
                if c.is_whitespace() {
                    j += c.len_utf8();
                } else {
                    break;
                }
            }
            if let Some(len) = match_longest_ci(s, j, &BRACKET_DECORATORS) {
                let mut k = j + len;
                while let Some(c) = s[k..].chars().next() {
                    if c.is_whitespace() {
                        k += c.len_utf8();
                    } else {
                        break;
                    }
                }
                if let Some(close) = s[k..].chars().next() {
                    if matches!(close, ')' | ']' | '}') {
                        out.push(' ');
                        i = k + close.len_utf8();
                        continue;
                    }
                }
            }
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    out.trim().to_string()
}

fn clean_standalone_decorators(s: &str) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < s.len() {
        let boundary_before = i == 0
            || s[..i]
                .chars()
                .next_back()
                .is_none_or(|c| !lr_is_word_char(c));
        if boundary_before {
            if let Some(len) = match_longest_ci(s, i, &STANDALONE_DECORATORS) {
                let end = i + len;
                let boundary_after = s[end..]
                    .chars()
                    .next()
                    .is_none_or(|c| !lr_is_word_char(c));
                if boundary_after {
                    out.push(' ');
                    i = end;
                    continue;
                }
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out.trim().to_string()
}

fn lr_clean_core_title(title: &str) -> String {
    let without_bracket = clean_bracketed_decorators(title);
    let without_decor = clean_standalone_decorators(&without_bracket);
    let cleaned = if without_decor.trim().is_empty() {
        if without_bracket.trim().is_empty() {
            title.to_string()
        } else {
            without_bracket
        }
    } else {
        without_decor
    };
    lr_normalize_title(&cleaned)
}

fn match_feat_prefix(s: &str, start: usize, include_with: bool) -> Option<usize> {
    let mut phrases: Vec<&str> = vec!["featuring", "feat", "ft"];
    if include_with {
        phrases.push("with");
    }
    for phrase in phrases {
        if ascii_ci_at(s, start, phrase) {
            let end = start + phrase.len();
            let boundary = s[end..]
                .chars()
                .next()
                .is_none_or(|c| !lr_is_word_char(c));
            if boundary {
                return Some(phrase.len());
            }
        }
    }
    None
}

fn strip_feat_and_decorators(raw: &str) -> String {
    let mut cleaned = String::new();
    let mut i = 0;
    while i < raw.len() {
        let ch = raw[i..].chars().next().unwrap();
        if matches!(ch, '(' | '[') {
            let kw_start = i + ch.len_utf8();
            if let Some(len) = match_feat_prefix(raw, kw_start, true) {
                let after = kw_start + len;
                if let Some(pos) = raw[after..].find(|c| c == ')' || c == ']') {
                    cleaned.push(' ');
                    i = after + pos + 1;
                    continue;
                }
            }
        }
        cleaned.push(ch);
        i += ch.len_utf8();
    }
    let mut cut = None;
    let mut i = 0;
    while i < cleaned.len() {
        let ch = cleaned[i..].chars().next().unwrap();
        if ch.is_whitespace() {
            let ws_start = i;
            let mut j = i + ch.len_utf8();
            while let Some(c) = cleaned[j..].chars().next() {
                if c.is_whitespace() {
                    j += c.len_utf8();
                } else {
                    break;
                }
            }
            if match_feat_prefix(&cleaned, j, false).is_some() {
                cut = Some(ws_start);
                break;
            }
            i = j;
            continue;
        }
        i += ch.len_utf8();
    }
    if let Some(pos) = cut {
        cleaned.truncate(pos);
    }
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        raw.to_string()
    } else {
        trimmed.to_string()
    }
}

fn is_ascii_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn split_artist_tokens(raw: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut i = 0;
    while i < raw.len() {
        let ch = raw[i..].chars().next().unwrap();
        if matches!(ch, ',' | '&' | '/' | '+') {
            parts.push(std::mem::take(&mut cur));
            i += ch.len_utf8();
            continue;
        }
        let prev_word = i > 0
            && raw[..i]
                .chars()
                .next_back()
                .is_some_and(is_ascii_word);
        let mut delimiter = false;
        if !prev_word {
            for kw in ["featuring", "feat", "ft", "with", "and", "x"] {
                if ascii_ci_at(raw, i, kw) {
                    let after = i + kw.len();
                    let next_word = raw[after..]
                        .chars()
                        .next()
                        .is_some_and(is_ascii_word);
                    if !next_word {
                        parts.push(std::mem::take(&mut cur));
                        i = after;
                        delimiter = true;
                        break;
                    }
                }
            }
        }
        if delimiter {
            continue;
        }
        cur.push(ch);
        i += ch.len_utf8();
    }
    parts.push(cur);
    parts
        .into_iter()
        .map(|part| lr_normalize_title(&part))
        .filter(|part| !part.is_empty())
        .collect()
}

fn contains_bounded_phrase(hay: &str, phrase: &str) -> bool {
    if phrase.is_empty() {
        return false;
    }
    let mut from = 0;
    while let Some(pos) = hay[from..].find(phrase) {
        let start = from + pos;
        let end = start + phrase.len();
        let before = start == 0
            || hay[..start]
                .chars()
                .next_back()
                .is_none_or(|c| !lr_is_word_char(c));
        let after = end == hay.len()
            || hay[end..]
                .chars()
                .next()
                .is_none_or(|c| !lr_is_word_char(c));
        if before && after {
            return true;
        }
        from = start + hay[start..].chars().next().unwrap().len_utf8();
    }
    false
}

const DISQUALIFYING_VARIANTS: [&str; 29] = [
    "cover",
    "remix",
    "mashup",
    "medley",
    "karaoke",
    "instrumental",
    "tribute",
    "parody",
    "reaction",
    "tutorial",
    "piano tutorial",
    "guitar tutorial",
    "how to play",
    "lesson",
    "ai cover",
    "fan made",
    "fanmade",
    "slowed",
    "sped up",
    "speed up",
    "nightcore",
    "8d audio",
    "8d",
    "gameplay",
    "walkthrough",
    "teaser",
    "trailer",
    "behind the scenes",
    "synthesia",
];

fn is_disqualified_variant(track_title: &str, candidate_title: &str) -> bool {
    let norm_track = lr_normalize_title(track_title);
    let norm_candidate = lr_normalize_title(candidate_title);
    for variant in DISQUALIFYING_VARIANTS {
        let phrase = lr_normalize_title(variant);
        if phrase.is_empty() {
            continue;
        }
        if !contains_bounded_phrase(&norm_track, &phrase)
            && contains_bounded_phrase(&norm_candidate, &phrase)
        {
            return true;
        }
    }
    false
}

fn title_matches_candidate(
    raw_title: &str,
    norm_title: &str,
    core_title: &str,
    candidate_title: &str,
) -> bool {
    let norm_candidate = lr_normalize_title(candidate_title);
    if norm_candidate.is_empty() {
        return false;
    }
    if norm_candidate == norm_title {
        return true;
    }
    if is_disqualified_variant(raw_title, candidate_title) {
        return false;
    }
    let core_candidate = lr_clean_core_title(&strip_feat_and_decorators(candidate_title));
    !core_title.is_empty() && core_candidate == core_title
}

fn artist_matches_candidate(
    norm_artist: &str,
    artist_tokens: &[String],
    candidate_artist: &str,
) -> bool {
    if norm_artist.is_empty() {
        return true;
    }
    let norm_candidate = lr_normalize_title(candidate_artist);
    if norm_candidate == norm_artist {
        return true;
    }
    let candidate_tokens = split_artist_tokens(candidate_artist);
    if artist_tokens.is_empty() || candidate_tokens.is_empty() {
        return false;
    }
    artist_tokens.iter().any(|target| {
        candidate_tokens.iter().any(|candidate| {
            target == candidate
                || (target.chars().count() >= 4
                    && candidate.chars().count() >= 4
                    && (target.contains(candidate.as_str())
                        || candidate.contains(target.as_str())))
        })
    })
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

fn apply_lyricsfile_word(word: &mut LyricsFileWord, key: &str, value: &str) {
    match key {
        "text" => word.text = Some(yaml_scalar(value)),
        "start_ms" => word.start_ms = yaml_i64(value),
        "end_ms" => word.end_ms = yaml_i64(value),
        _ => {}
    }
}

fn apply_lyricsfile_line(line: &mut LyricsFileLine, key: &str, value: &str) {
    match key {
        "text" => line.text = Some(yaml_scalar(value)),
        "start_ms" => line.start_ms = yaml_i64(value),
        "end_ms" => line.end_ms = yaml_i64(value),
        _ => {}
    }
}

fn flush_lyricsfile_word(
    word: &mut Option<LyricsFileWord>,
    line: &mut Option<LyricsFileLine>,
) {
    if let Some(word) = word.take() {
        if let Some(line) = line.as_mut() {
            line.words.push(word);
        }
    }
}

fn flush_lyricsfile_line(
    line: &mut Option<LyricsFileLine>,
    lines: &mut Vec<LyricsFileLine>,
) {
    if let Some(line) = line.take() {
        lines.push(line);
    }
}

fn parse_lyricsfile(text: &str) -> Vec<LyricLine> {
    enum Section {
        None,
        Metadata,
        Lines,
        Other,
    }

    let mut section = Section::None;
    let mut raw_lines = Vec::new();
    let mut cur_line: Option<LyricsFileLine> = None;
    let mut cur_word: Option<LyricsFileWord> = None;
    let mut in_words = false;
    let mut words_key_indent = 0usize;
    let mut line_item_indent: Option<usize> = None;
    let mut version: Option<String> = None;
    let mut instrumental = false;
    let mut block_indent: Option<usize> = None;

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
            flush_lyricsfile_word(&mut cur_word, &mut cur_line);
            flush_lyricsfile_line(&mut cur_line, &mut raw_lines);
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
                "metadata" => {
                    section = Section::Metadata;
                }
                "lines" => {
                    let value = value.trim();
                    if value.is_empty() || value.starts_with('#') {
                        section = Section::Lines;
                    } else {
                        section = Section::Other;
                    }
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
                        flush_lyricsfile_word(&mut cur_word, &mut cur_line);
                        let mut word = LyricsFileWord::default();
                        if let Some((key, value)) = yaml_entry(item) {
                            apply_lyricsfile_word(&mut word, key, value);
                        }
                        cur_word = Some(word);
                    } else {
                        flush_lyricsfile_word(&mut cur_word, &mut cur_line);
                        flush_lyricsfile_line(&mut cur_line, &mut raw_lines);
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
                                apply_lyricsfile_line(&mut line, key, value);
                            }
                        }
                        cur_line = Some(line);
                    }
                } else if let Some((key, value)) = yaml_entry(trimmed) {
                    if in_words && cur_word.is_some() && indent > words_key_indent {
                        if let Some(word) = cur_word.as_mut() {
                            apply_lyricsfile_word(word, key, value);
                        }
                    } else if key == "words" {
                        flush_lyricsfile_word(&mut cur_word, &mut cur_line);
                        let value = value.trim();
                        if !value.starts_with("[]") {
                            in_words = true;
                            words_key_indent = indent;
                        } else {
                            in_words = false;
                        }
                    } else {
                        if in_words {
                            flush_lyricsfile_word(&mut cur_word, &mut cur_line);
                            in_words = false;
                        }
                        if let Some(line) = cur_line.as_mut() {
                            apply_lyricsfile_line(line, key, value);
                        }
                    }
                }
            }
            Section::None | Section::Other => {}
        }
    }
    flush_lyricsfile_word(&mut cur_word, &mut cur_line);
    flush_lyricsfile_line(&mut cur_line, &mut raw_lines);

    if version.as_deref() != Some("1.0") || instrumental {
        return Vec::new();
    }

    let mut timed_lines: Vec<(i64, LyricsFileLine)> = raw_lines
        .into_iter()
        .filter_map(|line| line.start_ms.map(|start| (start, line)))
        .collect();
    timed_lines.sort_by_key(|(start, _)| *start);
    let mut out = Vec::new();
    for (start_ms, line) in timed_lines {
        let line_end = line.end_ms.filter(|ms| *ms >= start_ms);
        let timed_words: Vec<&LyricsFileWord> = line
            .words
            .iter()
            .filter(|word| {
                word.text
                    .as_deref()
                    .is_some_and(|text| !text.is_empty())
                    && word.start_ms.is_some()
            })
            .collect();
        let mut words: Vec<LyricWord> = Vec::new();
        let mut min_word_start = i64::MAX;
        let mut max_word_end = i64::MIN;
        for (index, word) in timed_words.iter().enumerate() {
            let raw = word.text.as_deref().unwrap();
            if raw
                .chars()
                .next()
                .is_some_and(|c| c.is_whitespace())
                && !words.is_empty()
            {
                if let Some(previous) = words.last_mut() {
                    previous.trailing_space = true;
                }
            }
            if raw.chars().all(|c| c.is_whitespace()) {
                continue;
            }
            let word_start = word.start_ms.unwrap();
            let end_ms = word
                .end_ms
                .filter(|ms| *ms >= word_start)
                .or_else(|| {
                    timed_words
                        .get(index + 1)
                        .and_then(|next| next.start_ms)
                        .filter(|ms| *ms > word_start)
                })
                .or_else(|| line_end.filter(|ms| *ms > word_start))
                .unwrap_or(word_start + 500);
            min_word_start = min_word_start.min(word_start);
            max_word_end = max_word_end.max(end_ms);
            words.push(LyricWord {
                t: word_start as f64 / 1000.0,
                end: end_ms as f64 / 1000.0,
                text: raw.trim().to_string(),
                trailing_space: raw.chars().last().is_some_and(|c| c.is_whitespace()),
            });
        }
        let text = line.text.unwrap_or_default().trim().to_string();
        if !words.is_empty() {
            let mut display = String::new();
            for word in &words {
                display.push_str(&word.text);
                if word.trailing_space {
                    display.push(' ');
                }
            }
            let display = display.trim().to_string();
            let start = start_ms.min(min_word_start);
            let end = line_end.unwrap_or(0).max(max_word_end);
            out.push(LyricLine {
                t: start as f64 / 1000.0,
                end: Some(end as f64 / 1000.0),
                text: display,
                words,
            });
        } else if text.is_empty() {
            continue;
        } else if let Some(end_ms) = line_end {
            out.push(LyricLine {
                t: start_ms as f64 / 1000.0,
                end: Some(end_ms as f64 / 1000.0),
                text,
                words: Vec::new(),
            });
        } else {
            out.push(LyricLine {
                t: start_ms as f64 / 1000.0,
                end: None,
                text,
                words: Vec::new(),
            });
        }
    }
    out
}

fn parse_timed_or_plain(text: &str, duration: f64) -> (Vec<LyricLine>, bool) {
    let lrc = parse_lrc(text);
    if lrc.iter().any(|l| l.t > 0.0) {
        return (lrc, false);
    }
    let plain = text
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty() && !l.starts_with('['))
        .map(|l| l.to_string())
        .collect::<Vec<_>>();
    (distribute_plain(plain, duration).unwrap_or_default(), true)
}

fn parse_any(format: &str, text: &str, duration: f64) -> (Vec<LyricLine>, bool) {
    match format.to_ascii_lowercase().as_str() {
        "ttml" => {
            let lines = parse_ttml(text);
            if lines.is_empty() {
                parse_timed_or_plain(text, duration)
            } else {
                (lines, false)
            }
        }
        "mlx" => {
            let lines = parse_mlx(text);
            if lines.is_empty() {
                parse_timed_or_plain(text, duration)
            } else {
                (lines, false)
            }
        }
        "lrc" => {
            let lines = parse_lrc(text);
            if lines.is_empty() {
                parse_timed_or_plain(text, duration)
            } else {
                (lines, false)
            }
        }
        "elrc" => {
            let lines = parse_elrc(text);
            if lines.is_empty() {
                parse_timed_or_plain(text, duration)
            } else {
                (lines, false)
            }
        }
        _ => parse_timed_or_plain(text, duration),
    }
}

fn sync_quality(kind: &str) -> i32 {
    match kind.to_ascii_lowercase().replace('_', "-").as_str() {
        "word" | "words" | "word-synced" | "word-synchronized" => 2,
        "line" | "lines" | "line-synced" | "line-synchronized" => 1,
        _ => 0,
    }
}

static LYPRIO_V2_UNSUPPORTED_UNTIL: Mutex<Option<u64>> = Mutex::new(None);

const LYPRIO_V2_PATH: &str = "/v2/lyrics/search";
const LYPRIO_V1_PATH: &str = "/v1/lyrics/search";
const DEFAULT_LYPRIO_URL: &str = "https://ly.meowery.eu";
const DEFAULT_LYPRIO_KEY: &str = "gB0UAN5dVQt8OAAI1JM1lJyzMndkysCA+M7yojKYYlg=";
const LYPRIO_MAX_TOTAL_WAIT_MS: u64 = 20_000;
const LYPRIO_READY_POLL_INTERVAL_MS: i64 = 2_000;
const LYPRIO_UNSUPPORTED_TTL_SECONDS: u64 = 600;

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn lyprio_request_body(
    artist: &str,
    title: &str,
    album: &str,
    duration: f64,
    video_id: &str,
    all_sources: bool,
) -> String {
    let mut body = format!(
        "{{\"title\":\"{}\",\"artist\":\"{}\"",
        json_escape(title),
        json_escape(artist)
    );
    let album = album.trim();
    if !album.is_empty() {
        body.push_str(&format!(",\"album\":\"{}\"", json_escape(album)));
    }
    if duration > 0.0 {
        body.push_str(&format!(",\"duration\":{}", duration as i64));
    }
    let video_id = video_id.trim();
    if !video_id.is_empty() {
        body.push_str(&format!(",\"videoId\":\"{}\"", json_escape(video_id)));
    }
    if all_sources {
        body.push_str(",\"allSources\":true");
    }
    body.push('}');
    body
}

fn lyprio_post(
    base: &str,
    path: &str,
    key: &[u8],
    body: &str,
    client_romanization: bool,
) -> Option<(u16, HashMap<String, String>, String)> {
    let ts = now_epoch_secs().to_string();
    let payload = format!("{}\n{}", ts, body);
    let sig = hex_lower(&hmac_sha256(key, payload.as_bytes()));
    let mut args = vec![
        "-X".to_string(),
        "POST".to_string(),
        "-H".to_string(),
        "Content-Type: application/json".to_string(),
        "-H".to_string(),
        format!("X-Lyprio-Timestamp: {}", ts),
        "-H".to_string(),
        format!("X-Lyprio-Signature: {}", sig),
        "-H".to_string(),
        "Accept: application/json".to_string(),
        "--data-binary".to_string(),
        body.to_string(),
    ];
    if client_romanization {
        args.push("-H".to_string());
        args.push("X-Lyprio-Romanization: client".to_string());
    }
    args.push(format!("{}{}", base, path));
    curl_response(&args, 25000)
}

fn lyprio_v2_unsupported(now: u64) -> bool {
    if let Ok(mut guard) = LYPRIO_V2_UNSUPPORTED_UNTIL.lock() {
        if let Some(until) = *guard {
            if now < until {
                return true;
            }
            *guard = None;
        }
    }
    false
}

fn lyprio_remember_v2_unsupported(now: u64) {
    if let Ok(mut guard) = LYPRIO_V2_UNSUPPORTED_UNTIL.lock() {
        *guard = Some(now.saturating_add(LYPRIO_UNSUPPORTED_TTL_SECONDS));
    }
}

fn lyprio_clear_v2_unsupported() {
    if let Ok(mut guard) = LYPRIO_V2_UNSUPPORTED_UNTIL.lock() {
        *guard = None;
    }
}

fn lyprio_days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn lyprio_http_date_secs(value: &str) -> Option<i64> {
    let parts: Vec<&str> = value.split(' ').collect();
    if parts.len() != 6 || parts[5] != "GMT" {
        return None;
    }
    let day: i64 = parts[1].parse().ok()?;
    let month = match parts[2] {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    };
    let year: i64 = parts[3].parse().ok()?;
    let time: Vec<&str> = parts[4].split(':').collect();
    if time.len() != 3 {
        return None;
    }
    let hour: i64 = time[0].parse().ok()?;
    let minute: i64 = time[1].parse().ok()?;
    let second: i64 = time[2].parse().ok()?;
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let days_in_month = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if day < 1
        || day > days_in_month
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=59).contains(&second)
    {
        return None;
    }
    let days = lyprio_days_from_civil(year, month, day);
    Some(days * 86400 + hour * 3600 + minute * 60 + second)
}

fn lyprio_header_delay(value: Option<&str>, now_secs: u64) -> Result<Option<u64>, ()> {
    let Some(raw) = value else {
        return Ok(None);
    };
    let value = raw.trim();
    if value.is_empty() {
        return Ok(None);
    }
    if let Ok(seconds) = value.parse::<i64>() {
        if seconds < 0 {
            return Err(());
        }
        return (seconds as u64).checked_mul(1000).map(Some).ok_or(());
    }
    if value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(());
    }
    let Some(target) = lyprio_http_date_secs(value) else {
        return Ok(None);
    };
    let wait_ms = target
        .saturating_sub(now_secs as i64)
        .max(0) as u64
        * 1000;
    Ok(Some(wait_ms))
}

fn lyprio_valid_base_url(base: &str) -> bool {
    if base.len() < 8 || !base[..8].eq_ignore_ascii_case("https://") {
        return false;
    }
    let rest = &base[8..];
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let (host, port) = if let Some(after_open) = authority.strip_prefix('[') {
        let Some(close) = after_open.find(']') else {
            return false;
        };
        let host = &after_open[..close];
        let after = &after_open[close + 1..];
        if after.is_empty() {
            (host, None)
        } else if let Some(port) = after.strip_prefix(':') {
            (host, Some(port))
        } else {
            return false;
        }
    } else if let Some((host, port)) = authority.rsplit_once(':') {
        (host, Some(port))
    } else {
        (authority, None)
    };
    if host.is_empty() || host.chars().any(|c| c.is_whitespace()) {
        return false;
    }
    match port {
        None => true,
        Some(port) => {
            !port.is_empty()
                && port.bytes().all(|b| b.is_ascii_digit())
                && port.parse::<u16>().ok() == Some(443)
        }
    }
}

fn lyprio_retry_delay_ms(
    retry_after_ms: Option<i64>,
    retry_after_header: Option<&str>,
    now_secs: u64,
    jitter_ms: u64,
) -> Option<u64> {
    let header = lyprio_header_delay(retry_after_header, now_secs).ok()?;
    let body = match retry_after_ms {
        Some(ms) if ms >= 0 => Some(ms as u64),
        Some(_) => return None,
        None => None,
    };
    let base = match (header, body) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }?;
    if !(1..=1000).contains(&jitter_ms) {
        return None;
    }
    base.checked_add(jitter_ms)
}

fn lyprio_jitter_ms() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);
    1 + nanos % 1000
}

fn lyprio_artist_names(artist: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut word = String::new();
    for c in artist.chars() {
        if c.is_alphanumeric() {
            word.push(c);
        } else {
            lyprio_flush_artist_word(&mut word, &mut cur, &mut out);
            if matches!(c, ',' | '&' | '+' | '/' | ';') {
                lyprio_flush_artist_name(&mut cur, &mut out);
            }
        }
    }
    lyprio_flush_artist_word(&mut word, &mut cur, &mut out);
    lyprio_flush_artist_name(&mut cur, &mut out);
    out.sort();
    out.dedup();
    out
}

fn lyprio_flush_artist_name(cur: &mut String, out: &mut Vec<String>) {
    let norm = normalize_name(cur);
    let norm = norm.strip_prefix("the ").unwrap_or(&norm).trim().to_string();
    if !norm.is_empty() {
        out.push(norm);
    }
    cur.clear();
}

fn lyprio_flush_artist_word(word: &mut String, cur: &mut String, out: &mut Vec<String>) {
    let w = word.to_lowercase();
    word.clear();
    if w.is_empty() {
        return;
    }
    if matches!(
        w.as_str(),
        "x" | "and" | "feat" | "ft" | "featuring" | "with" | "vs"
    ) {
        lyprio_flush_artist_name(cur, out);
    } else {
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(&w);
    }
}

fn lyprio_artists_match(requested: &str, result: &str) -> bool {
    let requested = lyprio_artist_names(requested);
    let result = lyprio_artist_names(result);
    if requested.is_empty() || result.is_empty() {
        return true;
    }
    if requested
        .iter()
        .chain(result.iter())
        .any(|name| name.chars().any(|c| c.is_alphabetic() && c as u32 > 0x24f))
    {
        return true;
    }
    for a in &requested {
        for b in &result {
            let max_len = a.chars().count().max(b.chars().count());
            if max_len == 0 {
                return true;
            }
            let similarity = 1.0 - (levenshtein(a, b) as f64 / max_len as f64);
            if similarity >= 0.8 {
                return true;
            }
        }
    }
    false
}

fn mlx_song_artist(text: &str) -> Option<String> {
    if text.trim_start().starts_with('{') {
        let root: Value = serde_json::from_str(text).ok()?;
        return root
            .get("song")?
            .get("artist")?
            .as_str()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
    }
    let mut section = String::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].to_ascii_lowercase();
            continue;
        }
        if section != "song" {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            if k.trim().eq_ignore_ascii_case("artist") {
                let v = v.trim();
                if !v.is_empty() {
                    return Some(v.to_string());
                }
            }
        }
    }
    None
}

fn lyprio_result_names_artist(artist: &str, format: &str, lyrics: &str) -> bool {
    if !format.eq_ignore_ascii_case("mlx") {
        return true;
    }
    let Some(result_artist) = mlx_song_artist(lyrics) else {
        return true;
    };
    lyprio_artists_match(artist, &result_artist)
}

fn lyprio_is_mlx_format(text: &str) -> bool {
    if text.len() > 8 * 1024 * 1024 {
        return false;
    }
    let trimmed = text.trim_start();
    let has_header = trimmed.starts_with('{')
        || trimmed.starts_with("[meta]")
        || text
            .lines()
            .any(|line| line.trim().eq_ignore_ascii_case("[lyrics]"));
    has_header && !parse_mlx(text).is_empty()
}

fn lyprio_norm_text(text: &str) -> String {
    text.trim()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn remove_lyprio_intro_header(
    mut lines: Vec<LyricLine>,
    title: &str,
    artist: &str,
) -> Vec<LyricLine> {
    let normalized_title = lyprio_norm_text(title);
    let normalized_artist = lyprio_norm_text(artist);
    if normalized_title.is_empty() || normalized_artist.is_empty() {
        return lines;
    }
    let Some(index) = lines.iter().position(|l| !l.text.trim().is_empty()) else {
        return lines;
    };
    if !lines[index].words.is_empty() {
        return lines;
    }
    let text = lyprio_norm_text(&lines[index].text);
    let matches = [" - ", " – ", " — "].iter().any(|separator| {
        text == format!("{}{}{}", normalized_title, separator, normalized_artist)
            || text == format!("{}{}{}", normalized_artist, separator, normalized_title)
    });
    if !matches
        || !lines
            .iter()
            .enumerate()
            .skip(index + 1)
            .any(|(_, line)| !line.text.trim().is_empty())
    {
        return lines;
    }
    lines.remove(index);
    lines
}

fn parse_lrc_like_metrolist(text: &str) -> Vec<LyricLine> {
    let mut lines = parse_lrc(text);
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('[') {
            continue;
        }
        lines.push(LyricLine {
            t: 0.0,
            end: None,
            text: line.to_string(),
            words: Vec::new(),
        });
    }
    lines.sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap_or(std::cmp::Ordering::Equal));
    lines
}

fn lyprio_result_to_lines(
    format: &str,
    sync_type: &str,
    lyrics: &str,
    title: &str,
    artist: &str,
    _duration: f64,
) -> Option<(Vec<LyricLine>, bool)> {
    let content = lyrics.trim();
    if content.is_empty() {
        return None;
    }
    let (lines, plain) = match format.to_ascii_lowercase().as_str() {
        "mlx" => {
            if !lyprio_is_mlx_format(content) {
                return None;
            }
            (parse_mlx(content), false)
        }
        "ttml" => {
            let mut lines = parse_ttml(content);
            if lines.is_empty() {
                lines = parse_ttml_plain(content);
            }
            if lines.is_empty() {
                return None;
            }
            (lines, false)
        }
        "lrc" => {
            let lines = if sync_quality(sync_type) == 2 {
                let enhanced = parse_elrc(content);
                if enhanced.is_empty() {
                    parse_lrc_like_metrolist(content)
                } else {
                    enhanced
                }
            } else {
                parse_lrc_like_metrolist(content)
            };
            if lines.is_empty() {
                return None;
            }
            (lines, false)
        }
        "plain" => {
            let lines: Vec<LyricLine> = content
                .lines()
                .filter(|line| !line.trim().is_empty())
                .map(|line| LyricLine {
                    t: 0.0,
                    end: None,
                    text: line.trim_end().to_string(),
                    words: Vec::new(),
                })
                .collect();
            if lines.is_empty() {
                return None;
            }
            (lines, true)
        }
        _ => return None,
    };
    let lines = remove_lyprio_intro_header(lines, title, artist);
    if lines.is_empty() {
        return None;
    }
    Some((lines, plain))
}

struct LyprioSearchResult {
    lines: Option<(Vec<LyricLine>, bool)>,
    complete: bool,
    contacted: bool,
}

enum LyprioV2Outcome {
    Finished(LyprioSearchResult),
    Unsupported,
}

fn lyprio_best_result(
    results: &[(String, i32, Vec<LyricLine>, bool)],
) -> Option<(Vec<LyricLine>, bool)> {
    let mut best: Option<&(String, i32, Vec<LyricLine>, bool)> = None;
    for result in results {
        if best.is_none_or(|current| result.1 > current.1) {
            best = Some(result);
        }
    }
    best.map(|(_, _, lines, plain)| (lines.clone(), *plain))
}

fn lyprio_request_v2(
    base: &str,
    key: &[u8],
    body: &str,
    artist: &str,
    title: &str,
    duration: f64,
) -> LyprioV2Outcome {
    let mut response = match lyprio_post(base, LYPRIO_V2_PATH, key, body, false) {
        Some(response) => response,
        None => {
            return LyprioV2Outcome::Finished(LyprioSearchResult {
                lines: None,
                complete: false,
                contacted: false,
            });
        }
    };
    let mut results: Vec<(String, i32, Vec<LyricLine>, bool)> = Vec::new();
    let mut total_wait_ms: u64 = 0;
    let polling_started = Instant::now();
    loop {
        let (status, headers, response_body) = response;
        let protocol = headers
            .get("x-lyprio-protocol")
            .map(|value| value.as_str());
        if (status == 404 && protocol.is_none()) || status == 405 {
            lyprio_remember_v2_unsupported(now_epoch_secs());
            return LyprioV2Outcome::Unsupported;
        }
        if protocol != Some("2") {
            return LyprioV2Outcome::Finished(LyprioSearchResult {
                lines: None,
                complete: false,
                contacted: true,
            });
        }
        lyprio_clear_v2_unsupported();
        let Ok(payload) = serde_json::from_str::<Value>(&response_body) else {
            return LyprioV2Outcome::Finished(LyprioSearchResult {
                lines: None,
                complete: false,
                contacted: true,
            });
        };
        let Some(response_status) = payload.get("status").and_then(Value::as_str) else {
            return LyprioV2Outcome::Finished(LyprioSearchResult {
                lines: None,
                complete: false,
                contacted: true,
            });
        };
        let Some(complete) = payload.get("complete").and_then(Value::as_bool) else {
            return LyprioV2Outcome::Finished(LyprioSearchResult {
                lines: None,
                complete: false,
                contacted: true,
            });
        };
        let retry_after_ms = payload.get("retryAfterMs").and_then(lyprio_json_i64);
        let retry_after_header = headers.get("retry-after").map(|value| value.as_str());
        match status {
            200 => {
                if response_status != "ready" {
                    return LyprioV2Outcome::Finished(LyprioSearchResult {
                        lines: None,
                        complete: false,
                        contacted: true,
                    });
                }
                let Some(raw_results) = payload.get("results").and_then(Value::as_array) else {
                    return LyprioV2Outcome::Finished(LyprioSearchResult {
                        lines: None,
                        complete: false,
                        contacted: true,
                    });
                };
                if raw_results.is_empty() {
                    return LyprioV2Outcome::Finished(LyprioSearchResult {
                        lines: None,
                        complete: false,
                        contacted: true,
                    });
                }
                let mut seen: Vec<(&str, &str, &str, &str)> = Vec::new();
                let mut matching: Vec<&Value> = Vec::new();
                for result in raw_results {
                    let subprovider = result
                        .get("subprovider")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let format = result.get("format").and_then(Value::as_str).unwrap_or("");
                    let sync_type = result
                        .get("syncType")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let lyrics = result.get("lyrics").and_then(Value::as_str).unwrap_or("");
                    if !lyprio_result_names_artist(artist, format, lyrics) {
                        continue;
                    }
                    let key = (subprovider, format, sync_type, lyrics);
                    if seen.contains(&key) {
                        continue;
                    }
                    seen.push(key);
                    matching.push(result);
                }
                let matching_count = matching.len();
                let mut any_converted = false;
                for result in matching {
                    let subprovider = result
                        .get("subprovider")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let format = result.get("format").and_then(Value::as_str).unwrap_or("");
                    let sync_type = result
                        .get("syncType")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let lyrics = result.get("lyrics").and_then(Value::as_str).unwrap_or("");
                    let Some((lines, plain)) =
                        lyprio_result_to_lines(format, sync_type, lyrics, title, artist, duration)
                    else {
                        continue;
                    };
                    any_converted = true;
                    let quality = crate::lyrics::timing_kind(&lines) as i32;
                    if let Some(existing) =
                        results.iter_mut().find(|entry| entry.0 == subprovider)
                    {
                        if quality >= existing.1 {
                            existing.1 = quality;
                            existing.2 = lines;
                            existing.3 = plain;
                        }
                    } else {
                        results.push((subprovider.to_string(), quality, lines, plain));
                    }
                }
                if matching_count > 0 && !any_converted {
                    return LyprioV2Outcome::Finished(LyprioSearchResult {
                        lines: None,
                        complete: false,
                        contacted: true,
                    });
                }
                if complete {
                    return LyprioV2Outcome::Finished(LyprioSearchResult {
                        lines: lyprio_best_result(&results),
                        complete: true,
                        contacted: true,
                    });
                }
            }
            404 => {
                let results_empty = payload
                    .get("results")
                    .and_then(Value::as_array)
                    .is_none_or(|items| items.is_empty());
                if response_status != "not_found" || !complete || !results_empty {
                    return LyprioV2Outcome::Finished(LyprioSearchResult {
                        lines: None,
                        complete: false,
                        contacted: true,
                    });
                }
                return LyprioV2Outcome::Finished(LyprioSearchResult {
                    lines: lyprio_best_result(&results),
                    complete: true,
                    contacted: true,
                });
            }
            202 | 429 | 503 => {
                let pending = status == 202;
                if status == 503 && complete {
                    if response_status != "unavailable" {
                        return LyprioV2Outcome::Finished(LyprioSearchResult {
                            lines: None,
                            complete: false,
                            contacted: true,
                        });
                    }
                    return LyprioV2Outcome::Finished(LyprioSearchResult {
                        lines: lyprio_best_result(&results),
                        complete: false,
                        contacted: true,
                    });
                }
                let valid = if pending {
                    response_status == "pending" && !complete
                } else {
                    response_status == "unavailable" && !complete
                };
                if !valid {
                    return LyprioV2Outcome::Finished(LyprioSearchResult {
                        lines: None,
                        complete: false,
                        contacted: true,
                    });
                }
            }
            _ => {
                return LyprioV2Outcome::Finished(LyprioSearchResult {
                    lines: None,
                    complete: false,
                    contacted: true,
                });
            }
        }
        let elapsed_ms = polling_started.elapsed().as_millis().min(u64::MAX as u128) as u64;
        let remaining = LYPRIO_MAX_TOTAL_WAIT_MS
            .saturating_sub(total_wait_ms.max(elapsed_ms));
        let retry_ms = retry_after_ms.or(if status == 200 {
            Some(LYPRIO_READY_POLL_INTERVAL_MS)
        } else {
            None
        });
        let Some(wait_ms) = lyprio_retry_delay_ms(
            retry_ms,
            retry_after_header,
            now_epoch_secs(),
            lyprio_jitter_ms(),
        ) else {
            return LyprioV2Outcome::Finished(LyprioSearchResult {
                lines: lyprio_best_result(&results),
                complete: false,
                contacted: true,
            });
        };
        if wait_ms > remaining {
            return LyprioV2Outcome::Finished(LyprioSearchResult {
                lines: lyprio_best_result(&results),
                complete: false,
                contacted: true,
            });
        }
        std::thread::sleep(Duration::from_millis(wait_ms));
        total_wait_ms = total_wait_ms.saturating_add(wait_ms);
        match lyprio_post(base, LYPRIO_V2_PATH, key, body, false) {
            Some(next) => response = next,
            None => {
                return LyprioV2Outcome::Finished(LyprioSearchResult {
                    lines: lyprio_best_result(&results),
                    complete: false,
                    contacted: true,
                });
            }
        }
    }
}

fn lyprio_request_v1(
    base: &str,
    key: &[u8],
    body: &str,
    artist: &str,
    title: &str,
    duration: f64,
    contacted: bool,
) -> LyprioSearchResult {
    let Some((status, _, response_body)) = lyprio_post(base, LYPRIO_V1_PATH, key, body, true)
    else {
        return LyprioSearchResult {
            lines: None,
            complete: false,
            contacted,
        };
    };
    if status == 404 {
        return LyprioSearchResult {
            lines: None,
            complete: true,
            contacted: true,
        };
    }
    if status != 200 {
        return LyprioSearchResult {
            lines: None,
            complete: false,
            contacted: true,
        };
    }
    let Ok(payload) = serde_json::from_str::<Value>(&response_body) else {
        return LyprioSearchResult {
            lines: None,
            complete: false,
            contacted: true,
        };
    };
    let Some(raw_results) = payload.get("results").and_then(Value::as_array) else {
        return LyprioSearchResult {
            lines: None,
            complete: false,
            contacted: true,
        };
    };
    let mut converted: Vec<(Vec<LyricLine>, bool)> = raw_results
        .iter()
        .filter(|result| {
            let format = result.get("format").and_then(Value::as_str).unwrap_or("");
            let lyrics = result.get("lyrics").and_then(Value::as_str).unwrap_or("");
            lyprio_result_names_artist(artist, format, lyrics)
        })
        .filter_map(|result| {
            let format = result.get("format").and_then(Value::as_str).unwrap_or("");
            let sync_type = result
                .get("syncType")
                .and_then(Value::as_str)
                .unwrap_or("");
            let lyrics = result.get("lyrics").and_then(Value::as_str).unwrap_or("");
            lyprio_result_to_lines(format, sync_type, lyrics, title, artist, duration)
        })
        .collect();
    converted.sort_by(|a, b| {
        crate::lyrics::timing_kind(&b.0).cmp(&crate::lyrics::timing_kind(&a.0))
    });
    LyprioSearchResult {
        lines: converted.into_iter().next(),
        complete: true,
        contacted: true,
    }
}

fn lyprio_request_search(
    base: &str,
    key: &[u8],
    artist: &str,
    title: &str,
    album: &str,
    duration: f64,
    video_id: &str,
    all_sources: bool,
) -> LyprioSearchResult {
    let body = lyprio_request_body(artist, title, album, duration, video_id, all_sources);
    let mut contacted = false;
    if !lyprio_v2_unsupported(now_epoch_secs()) {
        match lyprio_request_v2(base, key, &body, artist, title, duration) {
            LyprioV2Outcome::Finished(result) => return result,
            LyprioV2Outcome::Unsupported => contacted = true,
        }
    }
    lyprio_request_v1(
        base, key, &body, artist, title, duration, contacted,
    )
}

fn lyprio_endpoint(opts: &FetchOpts) -> (&str, &str) {
    let url = opts.lyprio_url.trim();
    let key = opts.lyprio_key.trim();
    if url.is_empty() && key.is_empty() {
        (DEFAULT_LYPRIO_URL, DEFAULT_LYPRIO_KEY)
    } else {
        (url.trim_end_matches('/'), key)
    }
}

fn lyprio_result_quality(result: &LyprioSearchResult) -> u8 {
    result
        .lines
        .as_ref()
        .map(|(lines, _)| crate::lyrics::timing_kind(lines))
        .unwrap_or(0)
}

fn lyprio_search_all_sources(
    base: &str,
    key: &[u8],
    artist: &str,
    title: &str,
    album: &str,
    duration: f64,
    video_id: &str,
) -> LyprioSearchResult {
    let first = lyprio_request_search(
        base, key, artist, title, album, duration, video_id, false,
    );
    let mut contacted = first.contacted;
    let mut result = if first.complete && first.lines.is_none() {
        lyprio_request_search(base, key, artist, title, album, duration, video_id, true)
    } else {
        first
    };
    contacted |= result.contacted;
    result.contacted = contacted;
    result
}

fn fetch_lyprio(artist: &str, title: &str, duration: f64, opts: &FetchOpts) -> ProviderOutcome {
    let (base, key_text) = lyprio_endpoint(opts);
    if !lyprio_valid_base_url(base) {
        return none(false);
    }
    let Some(key) = base64_decode(key_text) else {
        return none(false);
    };
    if key.len() != 32 {
        return none(false);
    }
    let video_id = opts.video_id.trim();
    let mut best = lyprio_search_all_sources(
        base,
        &key,
        artist,
        title,
        &opts.album,
        duration,
        video_id,
    );
    let mut contacted = best.contacted;
    let mut best_quality = lyprio_result_quality(&best);
    let mut aliases: Option<Vec<String>> = None;
    if best.lines.is_none() || (opts.prefer_word_synced && best_quality < 2) {
        let list = aliases.get_or_insert_with(|| artist_aliases(artist, title, duration));
        for alias in list.iter() {
            let alt = lyprio_search_all_sources(
                base,
                &key,
                alias,
                title,
                &opts.album,
                duration,
                video_id,
            );
            contacted |= alt.contacted;
            let quality = lyprio_result_quality(&alt);
            if quality > best_quality || (alt.lines.is_some() && best.lines.is_none()) {
                best = alt;
                best_quality = quality;
                if best_quality >= 2 {
                    break;
                }
            }
        }
    }
    if best.lines.is_none() {
        let list = aliases.get_or_insert_with(|| artist_aliases(artist, title, duration));
        let artists = std::iter::once(artist.to_string()).chain(list.iter().cloned());
        for name in artists {
            for (album, dur) in [("", duration), ("", 0.0)] {
                let loose = lyprio_search_all_sources(
                    base,
                    &key,
                    &name,
                    title,
                    album,
                    dur,
                    video_id,
                );
                contacted |= loose.contacted;
                let quality = lyprio_result_quality(&loose);
                if quality > best_quality || (loose.lines.is_some() && best.lines.is_none()) {
                    best = loose;
                    best_quality = quality;
                    if best.lines.is_some() {
                        break;
                    }
                }
            }
            if best.lines.is_some() {
                break;
            }
        }
    }
    ProviderOutcome {
        lines: best.lines.map(|(lines, _)| lines),
        contacted,
    }
}

fn fetch_betterlyrics(artist: &str, title: &str, duration: f64) -> ProviderOutcome {
    fetch_with_aliases(artist, title, duration, |artist| {
        fetch_betterlyrics_once(artist, title, duration)
    })
}

fn fetch_betterlyrics_once(artist: &str, title: &str, duration: f64) -> ProviderOutcome {
    let mut url = format!(
        "https://lyrics-api.boidu.dev/getLyrics?s={}&a={}",
        url_encode(title),
        url_encode(artist)
    );
    if duration > 0.0 {
        url.push_str(&format!("&d={}", duration as i64));
    }
    let Some((status, body)) = get(&url, &[("Accept", "application/json")]) else {
        return none(false);
    };
    if !(200..300).contains(&status) {
        return none(true);
    }
    let Ok(v) = serde_json::from_str::<Value>(&body) else {
        return none(true);
    };
    let Some(ttml) = v.get("ttml").and_then(|t| t.as_str()) else {
        return none(true);
    };
    let lines = parse_ttml(ttml);
    ProviderOutcome {
        lines: if lines.is_empty() { None } else { Some(lines) },
        contacted: true,
    }
}

fn fetch_lrcred(
    artist: &str,
    title: &str,
    duration: f64,
    album: &str,
    single_attempt: bool,
) -> ProviderOutcome {
    fetch_with_aliases(artist, title, duration, |artist| {
        fetch_lrcred_once(artist, title, duration, album, single_attempt)
    })
}

fn fetch_lrcred_once(
    artist: &str,
    title: &str,
    duration: f64,
    album: &str,
    single_attempt: bool,
) -> ProviderOutcome {
    let first = lrcred_lookup(artist, title, duration, album);
    if first.lines.is_some() || single_attempt {
        return first;
    }
    let clean = lrcred_clean_title(title);
    if !clean.is_empty() && (clean != title || duration > 0.0) {
        let retry = lrcred_lookup(artist, &clean, 0.0, album);
        if retry.lines.is_some() {
            return ProviderOutcome {
                lines: retry.lines,
                contacted: first.contacted || retry.contacted,
            };
        }
    }
    first
}

fn lrcred_clean_title(title: &str) -> String {
    let cleaned = clean_standalone_decorators(&clean_bracketed_decorators(title));
    if !cleaned.trim().is_empty() {
        return cleaned;
    }
    sanitize_query(title)
}

fn lrcred_clean_base_title(value: &str) -> String {
    lr_clean_core_title(&strip_feat_and_decorators(value))
}

const LRCRED_MODIFIERS: [&str; 25] = [
    "slowed",
    "reverb",
    "remix",
    "mixed",
    "dj mix",
    "mashup",
    "cover",
    "tribute",
    "karaoke",
    "instrumental",
    "acoustic",
    "sped up",
    "speed up",
    "live",
    "edit",
    "versión",
    "version",
    "bpm",
    "guitar",
    "piano",
    "lofi",
    "lo-fi",
    "nightcore",
    "club mix",
    "extended mix",
];

fn lrcred_text_has_modifier(text: &str, modifier: &str) -> bool {
    contains_bounded_phrase(&lr_normalize_title(text), &lr_normalize_title(modifier))
}

fn lrcred_artists_overlap(target: &str, candidate: &str) -> bool {
    let target_tokens = split_artist_tokens(target);
    let candidate_tokens = split_artist_tokens(candidate);
    target_tokens.iter().any(|ta| {
        candidate_tokens
            .iter()
            .any(|ia| ia == ta || ia.contains(ta.as_str()) || ta.contains(ia.as_str()))
    })
}

fn lrcred_best_result<'a>(
    results: &'a [Value],
    title: &str,
    artist: &str,
    duration: f64,
    album: &str,
) -> Option<&'a Value> {
    let target_full_title = normalize_name(title);
    let target_base_title = lrcred_clean_base_title(title);
    let target_artist = normalize_name(artist);
    let target_album = normalize_name(album);

    let target_modifiers: Vec<&str> = LRCRED_MODIFIERS
        .iter()
        .copied()
        .filter(|kw| {
            lrcred_text_has_modifier(title, kw)
                || (!album.is_empty() && lrcred_text_has_modifier(album, kw))
        })
        .collect();

    let mut best: Option<(&Value, f64)> = None;
    for item in results {
        let item_duration = item.get("duration").and_then(|x| x.as_f64()).unwrap_or(0.0);
        if duration > 0.0 && item_duration > 0.0 && (item_duration - duration).abs() > 2.0 {
            continue;
        }
        let track_name = item
            .get("track_name")
            .and_then(|x| x.as_str())
            .unwrap_or("");
        let artist_name = item
            .get("artist_name")
            .and_then(|x| x.as_str())
            .unwrap_or("");
        let album_name = item
            .get("album_name")
            .and_then(|x| x.as_str())
            .unwrap_or("");
        let item_full_title = normalize_name(track_name);
        let item_base_title = lrcred_clean_base_title(track_name);
        let item_artist = normalize_name(artist_name);
        let item_album = normalize_name(album_name);

        let mut score = 0.0;
        if !target_full_title.is_empty()
            && !item_full_title.is_empty()
            && target_full_title == item_full_title
        {
            score += 50.0;
        } else if !target_base_title.is_empty() && !item_base_title.is_empty() {
            if target_base_title == item_base_title {
                score += 35.0;
            } else if item_base_title.contains(&target_base_title)
                || target_base_title.contains(&item_base_title)
            {
                score += 15.0;
            } else {
                score -= 40.0;
            }
        }

        if !target_artist.is_empty() && !item_artist.is_empty() {
            if target_artist == item_artist {
                score += 30.0;
            } else if item_artist.contains(&target_artist)
                || target_artist.contains(&item_artist)
            {
                score += 15.0;
            } else if lrcred_artists_overlap(artist, artist_name) {
                score += 10.0;
            } else {
                continue;
            }
        }

        if !target_album.is_empty() && !item_album.is_empty() {
            if target_album == item_album {
                score += 35.0;
            } else if item_album.contains(&target_album)
                || target_album.contains(&item_album)
            {
                score += 20.0;
            }
            let target_single = target_album.contains("single");
            let item_single = item_album.contains("single");
            if !target_single && item_single {
                score -= 15.0;
            } else if target_single && item_single {
                score += 10.0;
            }
        }

        if duration > 0.0 && item_duration > 0.0 {
            let diff = (item_duration - duration).abs();
            if diff == 0.0 {
                score += 25.0;
            } else if diff <= 1.0 {
                score += 20.0;
            } else if diff <= 2.0 {
                score += 15.0;
            }
        }

        match item
            .get("timing_type")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_lowercase()
            .as_str()
        {
            "word" => score += 15.0,
            "line" => score += 8.0,
            _ => score -= 10.0,
        }

        for kw in LRCRED_MODIFIERS {
            if lrcred_text_has_modifier(track_name, kw)
                || (!album_name.is_empty() && lrcred_text_has_modifier(album_name, kw))
            {
                if !target_modifiers.contains(&kw) {
                    score -= 30.0;
                }
            }
        }

        if best.as_ref().is_none_or(|(_, best_score)| score > *best_score) {
            best = Some((item, score));
        }
    }
    best.filter(|(_, score)| *score > 0.0).map(|(item, _)| item)
}

fn lrcred_lookup(
    artist: &str,
    title: &str,
    duration: f64,
    album: &str,
) -> ProviderOutcome {
    let url = format!(
        "https://lrc.red/api/v1?q={}",
        url_encode(format!("{} {}", title, artist).trim())
    );
    let Some((status, body)) = get(&url, &[("Accept", "application/json")]) else {
        return none(false);
    };
    if !(200..300).contains(&status) {
        return none(true);
    }
    let Ok(v) = serde_json::from_str::<Value>(&body) else {
        return none(true);
    };
    let Some(results) = v.get("results").and_then(|r| r.as_array()) else {
        return none(true);
    };
    let Some(hit) = lrcred_best_result(results, title, artist, duration, album) else {
        return none(true);
    };
    let Some(url) = hit.get("lyricsUrl").and_then(|x| x.as_str()) else {
        return none(true);
    };
    let full = if url.starts_with('/') {
        format!("https://lrc.red{}", url)
    } else {
        url.to_string()
    };
    let Some((status, ttml)) = get(&full, &[("Accept", "text/plain")]) else {
        return none(true);
    };
    if !(200..300).contains(&status) {
        return none(true);
    }
    let lines = parse_ttml(&ttml);
    let lines = if lines.is_empty() {
        parse_timed_or_plain(&ttml, duration).0
    } else {
        lines
    };
    ProviderOutcome {
        lines: if lines.is_empty() { None } else { Some(lines) },
        contacted: true,
    }
}

fn unison_request(url: &str, duration: f64) -> Option<(Vec<LyricLine>, bool)> {
    let (status, body) = get(url, &[("Accept", "application/json")])?;
    if !(200..300).contains(&status) {
        return None;
    }
    let v = serde_json::from_str::<Value>(&body).ok()?;
    if !v.get("success").and_then(|s| s.as_bool()).unwrap_or(false) {
        return None;
    }
    let data = v.get("data")?;
    let lyrics = data.get("lyrics").and_then(|l| l.as_str())?;
    let format = data.get("format").and_then(|f| f.as_str()).unwrap_or("");
    let (lines, plain) = parse_any(format, lyrics, duration);
    if lines.is_empty() {
        None
    } else {
        Some((lines, plain))
    }
}

fn fetch_unison(artist: &str, title: &str, duration: f64, video_id: &str) -> ProviderOutcome {
    let mut contacted = false;
    if !video_id.trim().is_empty() {
        let url = format!(
            "https://unison.boidu.dev/lyrics?v={}",
            url_encode(video_id.trim())
        );
        contacted = true;
        if let Some((lines, _)) = unison_request(&url, duration) {
            return ProviderOutcome {
                lines: Some(lines),
                contacted: true,
            };
        }
    }
    let meta = fetch_with_aliases(artist, title, duration, |artist| {
        unison_lookup(artist, title, duration)
    });
    ProviderOutcome {
        lines: meta.lines,
        contacted: contacted || meta.contacted,
    }
}

fn unison_lookup(artist: &str, title: &str, duration: f64) -> ProviderOutcome {
    let mut url = format!(
        "https://unison.boidu.dev/lyrics?song={}",
        url_encode(title)
    );
    if !artist.trim().is_empty() {
        url.push_str(&format!("&artist={}", url_encode(artist)));
    }
    if duration > 0.0 {
        url.push_str(&format!("&duration={}", duration as i64));
    }
    match unison_request(&url, duration) {
        Some((lines, _)) => ProviderOutcome {
            lines: Some(lines),
            contacted: true,
        },
        None => none(true),
    }
}

struct LrcLibCandidate {
    name: String,
    artist_name: String,
    album_name: Option<String>,
    duration: f64,
    instrumental: bool,
    plain_lyrics: Option<String>,
    synced_lyrics: Option<String>,
    has_word_sync: bool,
    lyrics_file: Option<String>,
}

fn lrclib_plain_lines(text: &str) -> Option<Vec<LyricLine>> {
    let lines: Vec<LyricLine> = text
        .lines()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .map(|line| LyricLine {
            t: 0.0,
            end: None,
            text: line.to_string(),
            words: Vec::new(),
        })
        .collect();
    if lines.is_empty() {
        None
    } else {
        Some(lines)
    }
}

fn lrclib_lrc_plain_lines(text: &str) -> Option<Vec<LyricLine>> {
    let mut plain = String::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('[') {
            continue;
        }
        plain.push_str(line);
        plain.push('\n');
    }
    lrclib_plain_lines(&plain)
}

fn lrclib_candidate_to_lines(candidate: &LrcLibCandidate) -> Option<Vec<LyricLine>> {
    if candidate.has_word_sync {
        if let Some(file) = candidate
            .lyrics_file
            .as_deref()
            .filter(|text| !text.trim().is_empty())
        {
            let lines = parse_lyricsfile(file);
            if !lines.is_empty() {
                return Some(lines);
            }
        }
    }
    if let Some(synced) = candidate
        .synced_lyrics
        .as_deref()
        .filter(|text| !text.trim().is_empty())
    {
        let lines = parse_lrc(synced);
        let lines = if lines.is_empty() {
            lrclib_lrc_plain_lines(synced)
        } else {
            Some(lines)
        };
        if lines.is_some() {
            return lines;
        }
    }
    let plain = candidate
        .plain_lyrics
        .as_deref()
        .filter(|text| !text.trim().is_empty())?;
    lrclib_plain_lines(plain)
}

fn lrclib_parse_candidate(value: &Value) -> Option<LrcLibCandidate> {
    let field_str = |key: &str| {
        value
            .get(key)
            .and_then(|item| item.as_str())
            .map(|s| s.to_string())
    };
    Some(LrcLibCandidate {
        name: value.get("name")?.as_str()?.to_string(),
        artist_name: field_str("artistName").unwrap_or_default(),
        album_name: field_str("albumName"),
        duration: value.get("duration").and_then(|x| x.as_f64()).unwrap_or(0.0),
        instrumental: value
            .get("instrumental")
            .and_then(|x| x.as_bool())
            .unwrap_or(false),
        plain_lyrics: field_str("plainLyrics"),
        synced_lyrics: field_str("syncedLyrics"),
        has_word_sync: value
            .get("hasWordSync")
            .and_then(|x| x.as_bool())
            .unwrap_or(false),
        lyrics_file: field_str("lyricsfile"),
    })
}

fn lrclib_search(
    query_title: &str,
    artist: &str,
    known_duration: Option<i64>,
    album: Option<&str>,
) -> (Option<Vec<LyricLine>>, bool) {
    let mut url = format!(
        "https://lrclib.net/api/search?track_name={}",
        url_encode(query_title)
    );
    if !artist.trim().is_empty() {
        url.push_str(&format!("&artist_name={}", url_encode(artist)));
    }
    if let Some(album) = album {
        url.push_str(&format!("&album_name={}", url_encode(album)));
    }
    if let Some(duration_ms) = known_duration {
        url.push_str(&format!("&duration={}", duration_ms / 1000));
    }
    let Some((status, body)) = get(
        &url,
        &[
            ("Accept", "application/json"),
            (
                "User-Agent",
                "sharkvis/3.0.1 (+https://github.com/Matko802/sharkvis)",
            ),
        ],
    ) else {
        return (None, false);
    };
    if !(200..300).contains(&status) {
        return (None, true);
    }
    let Ok(value) = serde_json::from_str::<Value>(&body) else {
        return (None, true);
    };
    let Some(results) = value.as_array() else {
        return (None, true);
    };
    let norm_title = lr_normalize_title(query_title);
    let core_title = lr_clean_core_title(&strip_feat_and_decorators(query_title));
    let norm_artist = lr_normalize_title(artist);
    let artist_tokens = split_artist_tokens(artist);
    let norm_album = album.map(lr_normalize_title).unwrap_or_default();
    let mut candidates: Vec<LrcLibCandidate> = results
        .iter()
        .filter_map(lrclib_parse_candidate)
        .filter(|candidate| {
            if candidate.instrumental {
                return false;
            }
            if !title_matches_candidate(query_title, &norm_title, &core_title, &candidate.name) {
                return false;
            }
            if !artist_matches_candidate(&norm_artist, &artist_tokens, &candidate.artist_name) {
                return false;
            }
            if let Some(duration_ms) = known_duration {
                if ((candidate.duration * 1000.0) - duration_ms as f64).abs() > 10_000.0 {
                    return false;
                }
            }
            let has_lyrics = (candidate.has_word_sync
                && candidate
                    .lyrics_file
                    .as_deref()
                    .is_some_and(|text| !text.trim().is_empty()))
                || candidate
                    .synced_lyrics
                    .as_deref()
                    .is_some_and(|text| !text.trim().is_empty())
                || candidate
                    .plain_lyrics
                    .as_deref()
                    .is_some_and(|text| !text.trim().is_empty());
            has_lyrics
        })
        .collect();
    candidates.sort_by(|a, b| {
        let a_title = lr_normalize_title(&a.name) == norm_title;
        let b_title = lr_normalize_title(&b.name) == norm_title;
        b_title
            .cmp(&a_title)
            .then_with(|| {
                let a_artist =
                    norm_artist.is_empty() || lr_normalize_title(&a.artist_name) == norm_artist;
                let b_artist =
                    norm_artist.is_empty() || lr_normalize_title(&b.artist_name) == norm_artist;
                b_artist.cmp(&a_artist)
            })
            .then_with(|| {
                let a_album = !norm_album.is_empty()
                    && lr_normalize_title(a.album_name.as_deref().unwrap_or("")) == norm_album;
                let b_album = !norm_album.is_empty()
                    && lr_normalize_title(b.album_name.as_deref().unwrap_or("")) == norm_album;
                b_album.cmp(&a_album)
            })
            .then_with(|| {
                let a_dist = known_duration
                    .map(|ms| ((a.duration * 1000.0) - ms as f64).abs())
                    .unwrap_or(0.0);
                let b_dist = known_duration
                    .map(|ms| ((b.duration * 1000.0) - ms as f64).abs())
                    .unwrap_or(0.0);
                a_dist
                    .partial_cmp(&b_dist)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| b.has_word_sync.cmp(&a.has_word_sync))
            .then_with(|| {
                let a_synced = a
                    .synced_lyrics
                    .as_deref()
                    .is_some_and(|text| !text.trim().is_empty());
                let b_synced = b
                    .synced_lyrics
                    .as_deref()
                    .is_some_and(|text| !text.trim().is_empty());
                b_synced.cmp(&a_synced)
            })
    });
    for candidate in candidates {
        if let Some(lines) = lrclib_candidate_to_lines(&candidate) {
            return (Some(lines), true);
        }
    }
    (None, true)
}

fn fetch_lrclib(
    artist: &str,
    title: &str,
    duration: f64,
    album: &str,
    single_attempt: bool,
) -> ProviderOutcome {
    fetch_with_aliases(artist, title, duration, |artist| {
        fetch_lrclib_once(artist, title, duration, album, single_attempt)
    })
}

fn fetch_lrclib_once(
    artist: &str,
    title: &str,
    duration: f64,
    album: &str,
    single_attempt: bool,
) -> ProviderOutcome {
    let known_duration = {
        let ms = (duration * 1000.0) as i64;
        (ms > 0).then_some(ms)
    };
    let trimmed_album = {
        let trimmed = album.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    };
    let (mut lines, mut contacted) = lrclib_search(title, artist, known_duration, trimmed_album);
    if lines.is_some() {
        return ProviderOutcome {
            lines,
            contacted,
        };
    }
    if single_attempt {
        return ProviderOutcome {
            lines: None,
            contacted,
        };
    }
    let fallback_title = strip_feat_and_decorators(title);
    if trimmed_album.is_none() && fallback_title == title {
        return ProviderOutcome {
            lines: None,
            contacted,
        };
    }
    let (fallback_lines, fallback_contacted) =
        lrclib_search(&fallback_title, artist, known_duration, None);
    contacted |= fallback_contacted;
    lines = fallback_lines;
    ProviderOutcome { lines, contacted }
}

fn kugou_title(title: &str) -> String {
    let mut s = title.to_string();
    for (open, close) in [
        ("(", ")"),
        ("（", "）"),
        ("「", "」"),
        ("『", "』"),
        ("<", ">"),
        ("《", "》"),
        ("〈", "〉"),
        ("＜", "＞"),
    ] {
        while let Some(a) = s.find(open) {
            let Some(b) = s[a..].find(close) else {
                break;
            };
            s.replace_range(a..a + b + close.len(), "");
        }
    }
    s.trim().to_string()
}

fn kugou_pick_candidate<'a>(cands: &'a [Value], duration: f64) -> Option<&'a Value> {
    if duration <= 0.0 {
        return cands.first();
    }
    let mut best: Option<(&Value, f64)> = None;
    for c in cands {
        let d = c.get("duration").and_then(|x| x.as_f64()).unwrap_or(0.0);
        let diff = if d > 10000.0 {
            (d / 1000.0 - duration).abs()
        } else {
            (d - duration).abs()
        };
        if diff > 8.0 {
            continue;
        }
        if best.as_ref().is_none_or(|(_, bd)| diff < *bd) {
            best = Some((c, diff));
        }
    }
    best.map(|(cand, _)| cand)
}

fn fetch_kugou(artist: &str, title: &str, duration: f64) -> ProviderOutcome {
    fetch_with_aliases(artist, title, duration, |artist| {
        fetch_kugou_once(artist, title, duration)
    })
}

fn fetch_kugou_once(artist: &str, title: &str, duration: f64) -> ProviderOutcome {
    let keyword = format!("{} - {}", kugou_title(title), artist.replace(", ", "、"))
        .trim()
        .to_string();
    if keyword == "-" || keyword.is_empty() {
        return none(false);
    }
    let mut url = format!(
        "https://lyrics.kugou.com/search?ver=1&man=yes&client=pc&keyword={}",
        url_encode(&keyword)
    );
    if duration > 0.0 {
        url.push_str(&format!("&duration={}", (duration * 1000.0) as i64));
    }
    let Some((status, body)) = get(&url, &[("Accept", "application/json")]) else {
        return none(false);
    };
    if !(200..300).contains(&status) {
        return none(true);
    }
    let Ok(v) = serde_json::from_str::<Value>(&body) else {
        return none(true);
    };
    let Some(cands) = v.get("candidates").and_then(|c| c.as_array()) else {
        return none(true);
    };
    let Some(cand) = kugou_pick_candidate(cands, duration) else {
        return none(true);
    };
    let Some(id) = cand.get("id").and_then(|x| x.as_i64()) else {
        return none(true);
    };
    let Some(key) = cand.get("accesskey").and_then(|x| x.as_str()) else {
        return none(true);
    };
    let url = format!(
        "https://lyrics.kugou.com/download?fmt=lrc&charset=utf8&client=pc&ver=1&id={}&accesskey={}",
        id,
        url_encode(key)
    );
    let Some((status, body)) = get(&url, &[("Accept", "application/json")]) else {
        return none(true);
    };
    if !(200..300).contains(&status) {
        return none(true);
    }
    let Ok(v) = serde_json::from_str::<Value>(&body) else {
        return none(true);
    };
    let Some(content) = v.get("content").and_then(|c| c.as_str()) else {
        return none(true);
    };
    let Some(raw) = base64_decode(content) else {
        return none(true);
    };
    let text = String::from_utf8_lossy(&raw);
    let lines = parse_lrc(&text);
    ProviderOutcome {
        lines: if lines.is_empty() { None } else { Some(lines) },
        contacted: true,
    }
}

static APPLE_TOKEN: Mutex<Option<String>> = Mutex::new(None);

fn apple_token() -> Option<String> {
    if let Ok(guard) = APPLE_TOKEN.lock() {
        if let Some(t) = guard.as_ref() {
            return Some(t.clone());
        }
    }
    let (status, page) = get("https://beta.music.apple.com", &[])?;
    if !(200..300).contains(&status) {
        return None;
    }
    let marker = "/assets/index~";
    let start = page.find(marker)?;
    let rest = &page[start..];
    let end = rest.find(".js")? + 3;
    let path = &rest[..end];
    let (status, js) = get(&format!("https://beta.music.apple.com{}", path), &[])?;
    if !(200..300).contains(&status) {
        return None;
    }
    let token = find_jwt(&js)?;
    if let Ok(mut guard) = APPLE_TOKEN.lock() {
        *guard = Some(token.clone());
    }
    Some(token)
}

fn find_jwt(s: &str) -> Option<String> {
    let mut from = 0;
    while let Some(rel) = s[from..].find("eyJ") {
        let start = from + rel;
        let bytes = s.as_bytes();
        let mut end = start;
        while end < bytes.len()
            && (bytes[end].is_ascii_alphanumeric()
                || bytes[end] == b'-'
                || bytes[end] == b'_'
                || bytes[end] == b'.'
                || bytes[end] == b'=')
        {
            end += 1;
        }
        let cand = &s[start..end];
        if cand.matches('.').count() == 2 && cand.len() > 60 {
            return Some(cand.to_string());
        }
        from = end;
    }
    None
}

fn limusic_try_ids(ids: &[String]) -> (Option<Vec<LyricLine>>, bool) {
    let mut contacted = false;
    for video_id in ids {
        let url = format!("https://lyrics.limusic.app/v1/lyrics/{}", video_id);
        let Some((status, body)) = get(
            &url,
            &[
                (
                    "User-Agent",
                    "Metrolist (https://github.com/MetrolistGroup/Metrolist)",
                ),
                ("Accept", "application/json"),
            ],
        ) else {
            continue;
        };
        contacted = true;
        if !(200..300).contains(&status) {
            continue;
        }
        if let Some(lines) = parse_limusic(&body, video_id) {
            return (Some(lines), contacted);
        }
    }
    (None, contacted)
}

fn fetch_limusic(artist: &str, title: &str, duration: f64, opts: &FetchOpts) -> ProviderOutcome {
    let raw_id = opts.video_id.trim();
    let mut contacted = false;
    if provider_video_id(raw_id).is_some() {
        let (lines, hit) = limusic_try_ids(&[raw_id.to_string()]);
        contacted |= hit;
        if lines.is_some() {
            return ProviderOutcome {
                lines,
                contacted: true,
            };
        }
    }
    if !artist.trim().is_empty() && !title.trim().is_empty() {
        let ids = ranked_video_ids(artist, title, duration);
        let (lines, hit) = limusic_try_ids(&ids);
        contacted |= hit;
        if lines.is_some() {
            return ProviderOutcome {
                lines,
                contacted: true,
            };
        }
    }
    none(contacted)
}

fn provider_video_id(id: &str) -> Option<&str> {
    if id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        Some(id)
    } else {
        None
    }
}

fn simpmusic_strip_credit(text: &str) -> String {
    text.lines()
        .filter(|line| {
            let rest = strip_lrc_timestamps(line.trim()).trim();
            !rest.eq_ignore_ascii_case("Synced by Noob.exe")
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

fn strip_lrc_timestamps(mut s: &str) -> &str {
    loop {
        if !s.starts_with('[') {
            break;
        }
        let Some(end) = s.find(']') else {
            break;
        };
        if !is_lrc_timestamp(&s[1..end]) {
            break;
        }
        s = s[end + 1..].trim_start();
    }
    s
}

fn is_lrc_timestamp(tag: &str) -> bool {
    let Some((min, rest)) = tag.split_once(':') else {
        return false;
    };
    if min.is_empty()
        || min.len() > 2
        || !min.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    let Some((sec, frac)) = rest.split_once('.') else {
        return false;
    };
    sec.len() == 2
        && sec.bytes().all(|b| b.is_ascii_digit())
        && (2..=3).contains(&frac.len())
        && frac.bytes().all(|b| b.is_ascii_digit())
}

fn simpmusic_duration_sec(v: &Value) -> i64 {
    v.get("durationSeconds")
        .and_then(|x| x.as_i64())
        .or_else(|| {
            v.get("durationSeconds")
                .and_then(|x| x.as_f64())
                .map(|f| f as i64)
        })
        .unwrap_or(0)
}

fn parse_simpmusic(body: &str, duration: f64) -> Option<Vec<LyricLine>> {
    let root: Value = serde_json::from_str(body).ok()?;
    if root.get("type").and_then(Value::as_str) != Some("success") {
        return None;
    }
    let data = root.get("data")?.as_array()?;
    if data.is_empty() {
        return None;
    }
    let chosen = if duration > 0.0 {
        let want = duration as i64;
        let near: Vec<&Value> = data
            .iter()
            .filter(|t| (simpmusic_duration_sec(t) - want).abs() <= 10)
            .collect();
        let pool: Vec<&Value> = if near.is_empty() {
            data.iter().collect()
        } else {
            near
        };
        pool.into_iter()
            .min_by_key(|t| (simpmusic_duration_sec(t) - want).abs())?
    } else {
        data.first()?
    };
    let raw = chosen
        .get("richSyncLyrics")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            chosen
                .get("syncedLyrics")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
        })?;
    let cleaned = simpmusic_strip_credit(raw);
    if cleaned.is_empty() {
        return None;
    }
    let mut lines = parse_lrc(&cleaned);
    if lines.is_empty() {
        return None;
    }
    for line in &mut lines {
        line.text = decode_entities(&line.text);
        for w in &mut line.words {
            w.text = decode_entities(&w.text);
        }
    }
    Some(lines)
}

fn simpmusic_try_ids(ids: &[String], duration: f64) -> (Option<Vec<LyricLine>>, bool) {
    let mut contacted = false;
    for video_id in ids {
        let url = format!("https://api-lyrics.simpmusic.org/v1/{}", video_id);
        let Some((status, body)) = get(
            &url,
            &[
                ("User-Agent", "SimpMusicLyrics/1.0"),
                ("Accept", "application/json"),
            ],
        ) else {
            continue;
        };
        contacted = true;
        if !(200..300).contains(&status) {
            continue;
        }
        if let Some(lines) = parse_simpmusic(&body, duration) {
            return (Some(lines), contacted);
        }
    }
    (None, contacted)
}

fn fetch_simpmusic(artist: &str, title: &str, duration: f64, opts: &FetchOpts) -> ProviderOutcome {
    let raw_id = opts.video_id.trim();
    let mut contacted = false;
    if provider_video_id(raw_id).is_some() {
        let (lines, hit) = simpmusic_try_ids(&[raw_id.to_string()], duration);
        contacted |= hit;
        if lines.is_some() {
            return ProviderOutcome {
                lines,
                contacted: true,
            };
        }
    }
    if !artist.trim().is_empty() && !title.trim().is_empty() {
        let ids = ranked_video_ids(artist, title, duration);
        let (lines, hit) = simpmusic_try_ids(&ids, duration);
        contacted |= hit;
        if lines.is_some() {
            return ProviderOutcome {
                lines,
                contacted: true,
            };
        }
    }
    none(contacted)
}

struct LimusicWordRaw {
    text: String,
    start: i64,
    end: i64,
    bg: bool,
}

fn limusic_opt_i64(obj: &Value, key: &str) -> Result<Option<i64>, ()> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_i64().map(Some).ok_or(()),
    }
}

fn limusic_req_i64(obj: &Value, key: &str) -> Result<i64, ()> {
    obj.get(key).and_then(Value::as_i64).ok_or(())
}

fn limusic_opt_str<'a>(obj: &'a Value, key: &str) -> Result<Option<&'a str>, ()> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_str().map(Some).ok_or(()),
    }
}

fn limusic_words(v: &Value, key: &str) -> Result<Vec<LimusicWordRaw>, ()> {
    let Some(field) = v.get(key) else {
        return Ok(Vec::new());
    };
    if field.is_null() {
        return Ok(Vec::new());
    }
    let arr = field.as_array().ok_or(())?;
    let mut out = Vec::with_capacity(arr.len());
    for w in arr {
        if !w.is_object() {
            return Err(());
        }
        let text = w.get("text").and_then(Value::as_str).ok_or(())?;
        let start = limusic_req_i64(w, "start_ms")?;
        let end = limusic_req_i64(w, "end_ms")?;
        let bg = match w.get("bg") {
            None => false,
            Some(x) => x.as_bool().ok_or(())?,
        };
        out.push(LimusicWordRaw {
            text: text.to_string(),
            start,
            end,
            bg,
        });
    }
    Ok(out)
}

fn limusic_line_words(words: &[LimusicWordRaw], bg: bool) -> (String, Vec<LyricWord>) {
    let selected: Vec<&LimusicWordRaw> = words.iter().filter(|w| w.bg == bg).collect();
    let raw: String = selected.iter().map(|w| w.text.as_str()).collect();
    let display = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = Vec::new();
    for w in selected {
        let clean = w.text.trim();
        if clean.is_empty() {
            continue;
        }
        out.push(LyricWord {
            t: w.start as f64 / 1000.0,
            end: w.end as f64 / 1000.0,
            text: clean.to_string(),
            trailing_space: false,
        });
    }
    (display, out)
}

fn parse_limusic(body: &str, video_id: &str) -> Option<Vec<LyricLine>> {
    let root: Value = serde_json::from_str(body).ok()?;
    if !root.is_object() {
        return None;
    }
    if root.get("video_id").and_then(Value::as_str) != Some(video_id) {
        return None;
    }
    let instrumental = match root.get("instrumental") {
        None => false,
        Some(v) => v.as_bool()?,
    };
    if instrumental {
        return None;
    }
    let raw_lines = root.get("lines")?.as_array()?;
    if raw_lines.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    for line in raw_lines {
        if !line.is_object() {
            return None;
        }
        let text = line.get("text").and_then(Value::as_str)?;
        let line_start = limusic_opt_i64(line, "time_ms").ok()?;
        let line_end = limusic_opt_i64(line, "end_time_ms").ok()?;
        let words = limusic_words(line, "words").ok()?;
        let roman_words = limusic_words(line, "romanized_words").ok()?;
        let _romanized = limusic_opt_str(line, "romanized").ok()?;
        let start = line_start.or_else(|| words.iter().map(|w| w.start).min());
        let end = line_end.or_else(|| words.iter().map(|w| w.end).max());
        if start.is_none() && text.trim().is_empty() {
            continue;
        }
        if let Some(s) = start {
            if s < 0 || end.is_some_and(|e| e < s) {
                return None;
            }
        }
        if words.iter().any(|w| w.start < 0 || w.end < w.start) {
            return None;
        }
        if roman_words.iter().any(|w| w.start < 0 || w.end < w.start) {
            return None;
        }
        let Some(s) = start else {
            out.push(LyricLine {
                t: 0.0,
                end: None,
                text: text.trim().to_string(),
                words: Vec::new(),
            });
            continue;
        };
        let t = s as f64 / 1000.0;
        let Some(e) = end else {
            let display = text.trim();
            if display.is_empty() {
                continue;
            }
            out.push(LyricLine {
                t,
                end: None,
                text: display.to_string(),
                words: Vec::new(),
            });
            continue;
        };
        let line_end_s = e as f64 / 1000.0;
        if words.is_empty() {
            let display = text.trim();
            if display.is_empty() {
                continue;
            }
            out.push(LyricLine {
                t,
                end: Some(line_end_s),
                text: display.to_string(),
                words: Vec::new(),
            });
            continue;
        }
        let (mut display, mut lyric_words) = limusic_line_words(&words, false);
        if display.is_empty() {
            (display, lyric_words) = limusic_line_words(&words, true);
        }
        if display.is_empty() {
            continue;
        }
        out.push(LyricLine {
            t,
            end: Some(line_end_s),
            text: display,
            words: lyric_words,
        });
    }
    if out.is_empty() {
        return None;
    }
    out.sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap_or(std::cmp::Ordering::Equal));
    finalize_lines(&mut out);
    Some(out)
}

fn fetch_paxsenix(
    artist: &str,
    title: &str,
    duration: f64,
    album: &str,
) -> ProviderOutcome {
    fetch_with_aliases(artist, title, duration, |artist| {
        fetch_paxsenix_once(artist, title, duration, album)
    })
}

fn paxsenix_clean_title(title: &str) -> String {
    let mut cleaned = strip_feat_and_decorators(title);
    cleaned = sanitize_query(&cleaned);
    let lower = cleaned.to_ascii_lowercase();
    for suffix in [
        " - official music video",
        " - official video",
        " - official audio",
        " - official lyric video",
        " - lyric video",
        " - lyrics video",
        " - visualizer",
        " - audio",
        " - video",
    ] {
        if lower.ends_with(suffix) {
            cleaned.truncate(cleaned.len() - suffix.len());
            break;
        }
    }
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        title.trim().to_string()
    } else {
        cleaned.to_string()
    }
}

fn paxsenix_clean_artist(artist: &str) -> String {
    split_artist_tokens(artist)
        .into_iter()
        .next()
        .unwrap_or_else(|| normalize_name(artist))
}

fn paxsenix_similarity(a: &str, b: &str) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a == b {
        return 1.0;
    }
    let distance = levenshtein(a, b);
    let max_len = a.chars().count().max(b.chars().count());
    if max_len == 0 {
        return 1.0;
    }
    1.0 - distance as f64 / max_len as f64
}

fn paxsenix_tokens_match(a: &str, b: &str) -> bool {
    a == b
        || a.contains(b)
        || b.contains(a)
        || paxsenix_similarity(a, b) >= 0.82
}

fn paxsenix_artist_score(target: &[String], result: &[String]) -> f64 {
    if target.is_empty() || result.is_empty() {
        return 0.0;
    }
    let matched_target = target
        .iter()
        .filter(|t| result.iter().any(|r| paxsenix_tokens_match(t, r)))
        .count();
    let matched_result = result
        .iter()
        .filter(|r| target.iter().any(|t| paxsenix_tokens_match(t, r)))
        .count();
    (matched_target as f64 / target.len() as f64)
        .max(matched_result as f64 / result.len() as f64)
}

fn paxsenix_score_result(
    attr: &Value,
    title: &str,
    artist: &str,
    duration: f64,
    album: &str,
) -> f64 {
    let result_name_raw = attr.get("name").and_then(|x| x.as_str()).unwrap_or("");
    let result_title = normalize_name(result_name_raw);
    let target_title = normalize_name(title);
    let result_artist_raw = attr
        .get("artistName")
        .and_then(|x| x.as_str())
        .unwrap_or("");
    let result_artists = split_artist_tokens(result_artist_raw);
    let target_artists = split_artist_tokens(artist);
    let target_album = normalize_name(album);
    let result_duration = attr
        .get("durationInMillis")
        .and_then(|x| x.as_f64())
        .unwrap_or(0.0);

    let mut score = 0.0;
    if duration > 0.0 && result_duration > 0.0 {
        let delta = (result_duration - duration * 1000.0).abs();
        score += if delta <= 2_000.0 {
            30.0
        } else if delta <= 5_000.0 {
            20.0
        } else if delta <= 10_000.0 {
            5.0
        } else {
            -30.0
        };
    }

    if !target_title.is_empty() && !result_title.is_empty() {
        let sim = paxsenix_similarity(&target_title, &result_title);
        score += if result_title == target_title {
            90.0
        } else if result_title.contains(&target_title) || target_title.contains(&result_title) {
            60.0 + sim * 20.0
        } else if sim >= 0.75 {
            sim * 70.0
        } else {
            sim * 30.0
        };
        if is_disqualified_variant(title, result_name_raw) {
            score -= 60.0;
        }
    }

    let artist_overlap = paxsenix_artist_score(&target_artists, &result_artists);
    score += artist_overlap * 60.0;
    if artist_overlap == 0.0 {
        score -= 40.0;
    }

    if !target_album.is_empty() {
        if let Some(result_album) = attr.get("albumName").and_then(|x| x.as_str()) {
            let result_album = normalize_name(result_album);
            if !result_album.is_empty()
                && paxsenix_similarity(&target_album, &result_album) >= 0.8
            {
                score += 15.0;
            }
        }
    }
    score
}

fn fetch_paxsenix_once(
    artist: &str,
    title: &str,
    duration: f64,
    album: &str,
) -> ProviderOutcome {
    let Some(token) = apple_token() else {
        return none(false);
    };
    let clean_title = paxsenix_clean_title(title);
    let clean_artist = paxsenix_clean_artist(artist);
    let mut queries: Vec<String> = Vec::new();
    let combined = format!("{} {}", clean_title, clean_artist).trim().to_string();
    if !combined.is_empty() {
        queries.push(combined);
    }
    let title_only = clean_title.trim().to_string();
    if !title_only.is_empty() && !queries.contains(&title_only) {
        queries.push(title_only);
    }
    let album_trimmed = album.trim();
    if !album_trimmed.is_empty() {
        let with_album = format!("{} {} {}", clean_title, clean_artist, album_trimmed)
            .trim()
            .to_string();
        if !with_album.is_empty() && !queries.contains(&with_album) {
            queries.push(with_album);
        }
    }
    if queries.is_empty() {
        return none(false);
    }
    let auth = format!("Bearer {}", token);
    let headers = [
        ("Authorization", auth.as_str()),
        ("Origin", "https://music.apple.com"),
        ("Referer", "https://music.apple.com/"),
        (
            "User-Agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:95.0) Gecko/20100101 Firefox/95.0",
        ),
        ("Accept", "application/json"),
        ("x-apple-renewal", "true"),
    ];
    let mut contacted = false;
    let mut scores: HashMap<String, f64> = HashMap::new();
    for query in &queries {
        let url = format!(
            "https://amp-api.music.apple.com/v1/catalog/us/search?term={}&types=songs&limit=25&l=en-US&platform=web&format%5Bresources%5D=map&include%5Bsongs%5D=artists&extend=artistUrl",
            url_encode(query)
        );
        let Some((status, body)) = get(&url, &headers) else {
            continue;
        };
        contacted = true;
        if status == 401 {
            if let Ok(mut guard) = APPLE_TOKEN.lock() {
                *guard = None;
            }
            return none(true);
        }
        if !(200..300).contains(&status) {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&body) else {
            continue;
        };
        let Some(data) = v
            .get("results")
            .and_then(|r| r.get("songs"))
            .and_then(|s| s.get("data"))
            .and_then(|d| d.as_array())
        else {
            continue;
        };
        let resources = v
            .get("resources")
            .and_then(|r| r.get("songs"))
            .and_then(|s| s.as_object());
        for song in data {
            let Some(id) = song.get("id").and_then(|x| x.as_str()) else {
                continue;
            };
            let Some(attr) = resources
                .and_then(|m| m.get(id))
                .and_then(|r| r.get("attributes"))
            else {
                continue;
            };
            let score = paxsenix_score_result(attr, title, artist, duration, album);
            if score >= 40.0 {
                let entry = scores.entry(id.to_string()).or_insert(f64::NEG_INFINITY);
                if score > *entry {
                    *entry = score;
                }
            }
        }
    }
    if !contacted {
        return none(false);
    }
    let mut cands: Vec<(String, f64)> = scores.into_iter().collect();
    cands.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let mut best: Option<Vec<LyricLine>> = None;
    for (id, _) in cands.iter().take(10) {
        let url = format!(
            "https://lyrics.paxsenix.org/apple-music/lyrics?id={}",
            url_encode(id)
        );
        let Some((status, body)) = get(&url, &[("User-Agent", "Metrolist")]) else {
            continue;
        };
        if !(200..300).contains(&status) {
            continue;
        }
        let (lines, _) = parse_paxsenix(&body, duration);
        if !lines.is_empty() {
            best = Some(lines);
            break;
        }
    }
    ProviderOutcome {
        lines: best,
        contacted: true,
    }
}

fn parse_paxsenix(body: &str, duration: f64) -> (Vec<LyricLine>, bool) {
    let Ok(v) = serde_json::from_str::<Value>(body) else {
        return (Vec::new(), false);
    };
    if let Some(ttml) = v.get("ttmlContent").and_then(|x| x.as_str()) {
        if !ttml.trim().is_empty() {
            let lines = parse_ttml(ttml);
            if !lines.is_empty() {
                return (lines, false);
            }
        }
    }
    for key in ["elrcMultiPerson", "elrc"] {
        if let Some(text) = v.get(key).and_then(|x| x.as_str()) {
            if !text.trim().is_empty() {
                let lines = parse_elrc(text);
                if !lines.is_empty() {
                    return (lines, false);
                }
            }
        }
    }
    if let Some(plain) = v.get("plain").and_then(|x| x.as_str()) {
        if !plain.trim().is_empty() {
            let texts = plain
                .lines()
                .map(|l| l.trim())
                .filter(|l| !l.is_empty())
                .map(|l| l.to_string())
                .collect::<Vec<_>>();
            if let Some(lines) = distribute_plain(texts, duration) {
                if !lines.is_empty() {
                    return (lines, true);
                }
            }
        }
    }
    let Some(content) = v.get("content").and_then(|x| x.as_array()) else {
        return (Vec::new(), false);
    };
    let mut out = Vec::new();
    for line in content {
        if line.get("background").and_then(|x| x.as_bool()).unwrap_or(false) {
            continue;
        }
        let start = line.get("timestamp").and_then(|x| x.as_i64()).unwrap_or(0);
        let endtime = line.get("endtime").and_then(|x| x.as_i64()).unwrap_or(0);
        let duration = line.get("duration").and_then(|x| x.as_i64()).unwrap_or(0);
        let line_end_ms = if endtime > start {
            endtime
        } else if start + duration > start {
            start + duration
        } else {
            start
        };
        let Some(words_json) = line.get("text").and_then(|x| x.as_array()) else {
            continue;
        };
        let mut words = Vec::new();
        for w in words_json {
            let Some(raw) = w.get("text").and_then(|x| x.as_str()) else {
                continue;
            };
            if raw.trim().is_empty() {
                continue;
            }
            let trailing_space = raw.ends_with(' ');
            let text = if trailing_space {
                &raw[..raw.len() - 1]
            } else {
                raw
            };
            let t_ms = w.get("timestamp").and_then(|x| x.as_i64()).unwrap_or(0);
            let end_ms = w.get("endtime").and_then(|x| x.as_i64()).unwrap_or(0);
            words.push(LyricWord {
                t: t_ms as f64 / 1000.0,
                end: end_ms as f64 / 1000.0,
                text: text.to_string(),
                trailing_space,
            });
        }
        if words.is_empty() {
            continue;
        }
        let mut raw_display = String::new();
        for w in &words {
            raw_display.push_str(&w.text);
            if w.trailing_space {
                raw_display.push(' ');
            }
        }
        let display = raw_display.trim().to_string();
        if display.is_empty() {
            continue;
        }
        let t = start as f64 / 1000.0;
        let end = (line_end_ms > start).then_some(line_end_ms as f64 / 1000.0);
        out.push(LyricLine {
            t,
            end,
            text: display,
            words,
        });
    }
    out.sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap_or(std::cmp::Ordering::Equal));
    finalize_lines(&mut out);
    (out, false)
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

pub(crate) fn fetch_provider(
    name: &str,
    artist: &str,
    title: &str,
    duration: f64,
    single_attempt: bool,
    opts: &FetchOpts,
) -> ProviderOutcome {
    match name {
        "lyprio" | "lyrio" => fetch_lyprio(artist, title, duration, opts),
        "betterlyrics" => fetch_betterlyrics(artist, title, duration),
        "lrcred" => fetch_lrcred(
            artist,
            title,
            duration,
            &opts.album,
            single_attempt,
        ),
        "unison" => fetch_unison(artist, title, duration, &opts.video_id),
        "simpmusic" => fetch_simpmusic(artist, title, duration, opts),
        "lrclib" => fetch_lrclib(artist, title, duration, &opts.album, single_attempt),
        "kugou" => fetch_kugou(artist, title, duration),
        "paxsenix" => fetch_paxsenix(artist, title, duration, &opts.album),
        "limusic" => fetch_limusic(artist, title, duration, opts),
        "musixmatch" => fetch_with_aliases(artist, title, duration, |artist| {
            ProviderOutcome {
                lines: crate::musixmatch::fetch_musixmatch(artist, title, duration),
                contacted: true,
            }
        }),
        _ => none(false),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::{
        lyprio_artists_match, lyprio_endpoint, lyprio_request_body, lyprio_result_names_artist,
        lyprio_result_to_lines, lyprio_retry_delay_ms, lyprio_valid_base_url, mlx_song_artist,
        kugou_pick_candidate, lrcred_best_result, lrcred_clean_title, parse_elrc, parse_limusic,
        parse_lyricsfile, parse_mlx, parse_paxsenix, parse_simpmusic, paxsenix_clean_artist,
        paxsenix_clean_title, paxsenix_score_result, tag_time, FetchOpts, DEFAULT_LYPRIO_KEY,
        DEFAULT_LYPRIO_URL,
    };

    #[test]
    fn time_tags_parse() {
        assert!((tag_time("01:02.500").unwrap() - 62.5).abs() < 1e-6);
        assert!((tag_time("00:05.25").unwrap() - 5.25).abs() < 1e-6);
        assert!(tag_time("nope").is_none());
    }

    #[test]
    fn mlx_words_split() {
        let text = "[meta]\nmlx_version=1.0\n\n[lyrics]\n[00:01.000~00:03.000]<00:01.000>hello <00:02.000>world<00:03.000>\n";
        let lines = parse_mlx(text);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "hello world");
        assert_eq!(lines[0].end, Some(3.0));
        assert_eq!(lines[0].words.len(), 2);
        assert!((lines[0].words[0].t - 1.0).abs() < 1e-6);
        assert!((lines[0].words[0].end - 2.0).abs() < 1e-6);
        assert!((lines[0].words[1].t - 2.0).abs() < 1e-6);
        assert!((lines[0].words[1].end - 3.0).abs() < 1e-6);
        assert_eq!(lines[0].words[0].trailing_space, true);
        assert_eq!(lines[0].words[1].trailing_space, false);
    }

    #[test]
    fn elrc_words_split() {
        let lines = parse_elrc("[00:10.00]<00:10.00>one <00:11.00>two\n");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "one two");
        assert_eq!(lines[0].words.len(), 2);
        assert!((lines[0].words[0].end - 11.0).abs() < 1e-6);
        assert!((lines[0].words[1].end - 11.5).abs() < 1e-6);
        assert_eq!(lines[0].words[0].trailing_space, true);
        assert_eq!(lines[0].words[1].trailing_space, false);
    }

    #[test]
    fn enhanced_lrc_prefix_keeps_line_start() {
        let lines = parse_elrc("[00:01.00]First <00:01.50>word<00:02.00>\n");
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
    fn lrclib_lyricsfile_parses_word_timing() {
        let text = r#"version: '1.0'
metadata:
  title: I Bet My Life
  artist: Imagine Dragons
  duration_ms: 192784
  offset_ms: 0
  instrumental: false
lines:
- text: I know I let you down, didn't I?
  start_ms: 13760
  end_ms: 18060
  words:
  - text: 'I '
    start_ms: 13760
  - text: 'know '
    start_ms: 14100
  - text: 'didn''t '
    start_ms: 15540
  - text: I?
    start_ms: 15860
- text: Well, I'm just a slave unto the night
  start_ms: 22580
  end_ms: 26500
  words:
  - text: 'Well, '
    start_ms: 22580
  - text: 'I''m '
    start_ms: 22798
  - text: night
    start_ms: 24540
plain: |
  - text: Fake
    start_ms: 1
"#;
        let lines = parse_lyricsfile(text);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "I know didn't I?");
        assert!((lines[0].t - 13.76).abs() < 1e-6);
        assert!((lines[0].end.unwrap() - 18.06).abs() < 1e-6);
        assert_eq!(lines[0].words.len(), 4);
        assert_eq!(lines[0].words[0].text, "I");
        assert_eq!(lines[0].words[0].trailing_space, true);
        assert_eq!(lines[0].words[2].text, "didn't");
        assert!((lines[0].words[2].t - 15.54).abs() < 1e-6);
        assert!((lines[0].words[1].end - 15.54).abs() < 1e-6);
        assert!((lines[0].words[3].end - 18.06).abs() < 1e-6);
        assert_eq!(lines[1].text, "Well, I'm night");
        assert_eq!(lines[1].words.len(), 3);
        assert_eq!(lines[1].words[1].text, "I'm");
        assert_eq!(lines[1].words[1].trailing_space, true);
        assert!((lines[1].words[2].end - 26.5).abs() < 1e-6);
    }

    #[test]
    fn lrclib_lyricsfile_handles_indented_yaml_quotes_and_ignores_offset() {
        let text = r#"version: "1.0"
metadata:
  offset_ms: 500
  instrumental: false
lines:
  - text: "Say \"hi\" now"
    start_ms: 1000
    end_ms: 2500
    words:
      - text: "Say "
        start_ms: 1000
        end_ms: 1500
      - text: "\"hi\" "
        start_ms: 1500
        end_ms: 2000
      - text: "now"
        start_ms: 2000
        end_ms: 2500
plain: |
  lines:
  - text: fake
    start_ms: 1
"#;
        let lines = parse_lyricsfile(text);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "Say \"hi\" now");
        assert!((lines[0].t - 1.0).abs() < 1e-6);
        assert_eq!(lines[0].end, Some(2.5));
        assert_eq!(lines[0].words.len(), 3);
        assert_eq!(lines[0].words[1].text, "\"hi\"");
        assert_eq!(lines[0].words[1].trailing_space, true);
        assert!((lines[0].words[0].end - 1.5).abs() < 1e-6);
        assert!((lines[0].words[2].end - 2.5).abs() < 1e-6);
        assert!(parse_lyricsfile(
            "version: '2.0'\nlines:\n- text: x\n  start_ms: 1000\n"
        )
        .is_empty());
        assert!(parse_lyricsfile("lines:\n- text: x\n  start_ms: 1000\n").is_empty());
        let line_only = parse_lyricsfile(
            "version: '1.0'\nlines:\n- text: Only line\n  start_ms: 1000\n",
        );
        assert_eq!(line_only.len(), 1);
        assert_eq!(line_only[0].end, None);
        assert!(line_only[0].words.is_empty());
    }

    #[test]
    fn paxsenix_words_keep_ends_spaces_and_duration() {
        let body = r#"{"content":[
            {"timestamp":1000,"endtime":3000,"text":[
                {"text":"Hel","timestamp":1000,"endtime":1500},
                {"text":"lo ","timestamp":1500,"endtime":2000},
                {"text":"world","timestamp":2000,"endtime":2500}
            ]},
            {"timestamp":4000,"duration":2000,"text":[
                {"text":"Bye ","timestamp":4000,"endtime":4500},
                {"text":"now","timestamp":4500}
            ]}
        ]}"#;
        let (lines, plain) = parse_paxsenix(body, 10.0);
        assert!(!plain);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "Hello world");
        assert_eq!(lines[0].end, Some(3.0));
        assert_eq!(lines[0].words.len(), 3);
        assert_eq!(lines[0].words[0].text, "Hel");
        assert_eq!(lines[0].words[1].text, "lo");
        assert_eq!(lines[0].words[2].text, "world");
        assert_eq!(lines[0].words[0].trailing_space, false);
        assert_eq!(lines[0].words[1].trailing_space, true);
        assert!((lines[0].words[0].t - 1.0).abs() < 1e-6);
        assert!((lines[0].words[0].end - 1.5).abs() < 1e-6);
        assert!((lines[0].words[2].end - 2.5).abs() < 1e-6);
        assert_eq!(lines[1].text, "Bye now");
        assert_eq!(lines[1].end, Some(6.0));
        assert_eq!(lines[1].words.len(), 2);
        assert_eq!(lines[1].words[0].trailing_space, true);
        assert!((lines[1].words[0].end - 4.5).abs() < 1e-6);
        assert!((lines[1].words[1].end - 6.0).abs() < 1e-6);
    }

    #[test]
    fn limusic_parses_words_backing_and_romanized_timing() {
        let response = r#"{
          "video_id":"J42CQsVbEGU","revision":2,"origin":"community","authors":["alex","sam"],
          "singers":{"v2":"Guest"},
          "lines":[
            {"time_ms":16977,"end_time_ms":18821,"agent":"v2","text":"Good morning Echo","words":[
              {"text":"Good ","start_ms":16977,"end_ms":17194},
              {"text":"morn","start_ms":17327,"end_ms":17577},
              {"text":"ing","start_ms":17577,"end_ms":18821},
              {"text":"Echo","start_ms":17113,"end_ms":17930,"bg":true}
            ]},
            {"time_ms":19600,"agent":"v2","text":"Next line"},
            {"time_ms":19600,"agent":"v1","text":"朝","romanized":"asa"},
            {"time_ms":101484,"end_time_ms":103997,"agent":"v1","text":"난 사탕을 Baby (Baby)","words":[
              {"text":"난 ","start_ms":101484,"end_ms":101673},
              {"text":"사탕을 ","start_ms":101673,"end_ms":102280},
              {"text":"Baby ","start_ms":102847,"end_ms":103609},
              {"text":"(Baby)","start_ms":103414,"end_ms":103997,"bg":true}
            ],"romanized":"nan sa tang eul Baby (Baby)","romanized_words":[
              {"text":"nan ","start_ms":101484,"end_ms":101673},
              {"text":"sa tang eul ","start_ms":101673,"end_ms":102280},
              {"text":"Baby ","start_ms":102847,"end_ms":103609},
              {"text":"(Baby)","start_ms":103414,"end_ms":103997,"bg":true}
            ]}
          ]
        }"#;
        assert!(parse_limusic(response, "otherVideo1").is_none());
        let lines = parse_limusic(response, "J42CQsVbEGU").unwrap();
        assert_eq!(lines.len(), 4);
        assert!((lines[0].t - 16.977).abs() < 1e-6);
        assert_eq!(lines[0].end, Some(18.821));
        assert_eq!(lines[0].text, "Good morning");
        assert_eq!(lines[0].words.len(), 3);
        assert_eq!(lines[0].words[0].text, "Good");
        assert_eq!(lines[0].words[0].trailing_space, true);
        assert!((lines[0].words[0].end - 17.194).abs() < 1e-6);
        assert!((lines[0].words[1].t - 17.327).abs() < 1e-6);
        assert_eq!(lines[0].words[1].trailing_space, false);
        assert_eq!(lines[1].text, "Next line");
        assert_eq!(lines[1].end, None);
        assert_eq!(lines[2].text, "朝");
        assert_eq!(lines[2].end, None);
        assert_eq!(lines[3].text, "난 사탕을 Baby");
        assert_eq!(lines[3].end, Some(103.997));
        assert_eq!(lines[3].words.len(), 3);
        assert_eq!(lines[3].words[0].text, "난");
        assert_eq!(lines[3].words[0].trailing_space, true);
        assert_eq!(lines[3].words[2].trailing_space, false);
        assert!((lines[3].words[1].end - 102.28).abs() < 1e-6);
    }

    #[test]
    fn limusic_uses_backing_when_no_lead_and_infers_line_timing() {
        let response = r#"{
          "video_id":"J42CQsVbEGU",
          "lines":[
            {"text":"Echo","words":[
              {"text":"Echo ","start_ms":1000,"end_ms":1500,"bg":true},
              {"text":"echo","start_ms":1600,"end_ms":2000,"bg":true}
            ]},
            {"text":"Lead","time_ms":3000,"end_time_ms":3400}
          ]
        }"#;
        let lines = parse_limusic(response, "J42CQsVbEGU").unwrap();
        assert_eq!(lines.len(), 2);
        assert!((lines[0].t - 1.0).abs() < 1e-6);
        assert_eq!(lines[0].end, Some(2.0));
        assert_eq!(lines[0].text, "Echo echo");
        assert_eq!(lines[0].words.len(), 2);
        assert_eq!(lines[0].words[0].trailing_space, true);
        assert!((lines[1].t - 3.0).abs() < 1e-6);
        assert_eq!(lines[1].end, Some(3.4));
        assert_eq!(lines[1].text, "Lead");
        assert!(lines[1].words.is_empty());
    }

    #[test]
    fn limusic_rejects_invalid_or_instrumental_payloads() {
        let base = |lines: &str| {
            format!(r#"{{"video_id":"J42CQsVbEGU","lines":[{}]}}"#, lines)
        };
        assert!(parse_limusic(
            r#"{"video_id":"J42CQsVbEGU","instrumental":true,"lines":[{"time_ms":1000,"text":"x"}]}"#,
            "J42CQsVbEGU"
        )
        .is_none());
        assert!(parse_limusic(r#"{"video_id":"J42CQsVbEGU","lines":[]}"#, "J42CQsVbEGU").is_none());
        assert!(parse_limusic(r#"{"video_id":"J42CQsVbEGU","lines":[{"text":"   "}]}"#, "J42CQsVbEGU").is_none());
        assert!(parse_limusic(&base(r#"{"time_ms":-1,"text":"x"}"#), "J42CQsVbEGU").is_none());
        assert!(parse_limusic(
            &base(r#"{"time_ms":2000,"end_time_ms":1000,"text":"x"}"#),
            "J42CQsVbEGU"
        )
        .is_none());
        assert!(parse_limusic(
            &base(r#"{"time_ms":1000,"text":"x","words":[{"text":"x","start_ms":1000,"end_ms":900}]}"#),
            "J42CQsVbEGU"
        )
        .is_none());
        assert!(parse_limusic(
            &base(r#"{"time_ms":1000,"text":"x","romanized_words":[{"text":"x","start_ms":-1,"end_ms":900}]}"#),
            "J42CQsVbEGU"
        )
        .is_none());
        assert!(parse_limusic(
            &base(r#"{"time_ms":"1000","text":"x"}"#),
            "J42CQsVbEGU"
        )
        .is_none());
        assert!(parse_limusic("not json", "J42CQsVbEGU").is_none());
    }

    #[test]
    fn limusic_provider_requires_video_id_or_searchable_track() {
        let opts = super::FetchOpts::default();
        let out = super::fetch_provider("limusic", "", "", 0.0, false, &opts);
        assert!(out.lines.is_none());
        assert!(!out.contacted);
    }

    #[test]
    fn simpmusic_parses_rich_sync_entities_and_strips_credit() {
        let response = r#"{
          "type":"success",
          "data":[{
            "videoId":"dQw4w9WgXcQ",
            "durationSeconds":213,
            "syncedLyrics":"[00:18.64] fallback",
            "richSyncLyrics":"[offset:-0.196136956521738]\n[00:18.59] <00:18.59> We&#x27;re <00:18.81>   <00:18.86> no <00:18.95>   <00:19.01> strangers <00:19.73>   <00:19.82> to <00:19.98>   <00:20.09> love <00:20.51>\n[00:22.64] Synced by Noob.exe\n"
          }]
        }"#;
        let lines = parse_simpmusic(response, 213.0).unwrap();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "We're no strangers to love");
        assert!((lines[0].t - 18.59).abs() < 1e-2);
        assert_eq!(lines[0].words.len(), 5);
        assert_eq!(lines[0].words[0].text, "We're");
        assert_eq!(lines[0].words[0].trailing_space, true);
        assert_eq!(lines[0].words[1].text, "no");
        assert_eq!(lines[0].words[2].text, "strangers");
        assert_eq!(lines[0].words[4].text, "love");
        assert!((lines[0].words[0].t - 18.59).abs() < 1e-2);
        assert!((lines[0].words[0].end - 18.81).abs() < 1e-2);
    }

    #[test]
    fn simpmusic_falls_back_to_synced_lyrics() {
        let response = r#"{
          "type":"success",
          "data":[{
            "videoId":"dQw4w9WgXcQ",
            "durationSeconds":213,
            "richSyncLyrics":"   ",
            "syncedLyrics":"[00:10.00] Synced by Noob.exe\n[00:18.64] First &amp; line\n[00:22.64] Second line\n"
          }]
        }"#;
        let lines = parse_simpmusic(response, 213.0).unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "First & line");
        assert!(lines[0].words.is_empty());
        assert!((lines[0].t - 18.64).abs() < 1e-6);
        assert_eq!(lines[1].text, "Second line");
        assert!((lines[1].t - 22.64).abs() < 1e-6);
    }

    #[test]
    fn simpmusic_selects_track_closest_to_duration() {
        let response = r#"{
          "type":"success",
          "data":[
            {"videoId":"aaaaaaaaaaa","durationSeconds":100,"richSyncLyrics":"[00:01.00] <00:01.00> wrong"},
            {"videoId":"bbbbbbbbbbb","durationSeconds":213,"richSyncLyrics":"[00:01.00] <00:01.00> right"}
          ]
        }"#;
        let lines = parse_simpmusic(response, 210.0).unwrap();
        assert_eq!(lines[0].text, "right");
        let lines = parse_simpmusic(response, 150.0).unwrap();
        assert_eq!(lines[0].text, "wrong");
        assert!(parse_simpmusic(r#"{"type":"error"}"#, 200.0).is_none());
        assert!(parse_simpmusic(r#"{"type":"success","data":[]}"#, 200.0).is_none());
        assert!(parse_simpmusic(
            r#"{"type":"success","data":[{"videoId":"x","durationSeconds":200,"richSyncLyrics":"","syncedLyrics":""}]}"#,
            200.0
        )
        .is_none());
    }

    #[test]
    fn simpmusic_provider_requires_video_id_or_searchable_track() {
        let opts = super::FetchOpts::default();
        let out = super::fetch_provider("simpmusic", "", "", 0.0, false, &opts);
        assert!(out.lines.is_none());
        assert!(!out.contacted);
    }

    #[test]
    fn lyprio_request_body_matches_protocol_fields() {
        assert_eq!(
            lyprio_request_body("Artist", "Title", " Album ", 213.4, "dQw4w9WgXcQ", false),
            r#"{"title":"Title","artist":"Artist","album":"Album","duration":213,"videoId":"dQw4w9WgXcQ"}"#
        );
        assert_eq!(
            lyprio_request_body("Artist", "Title", "   ", 0.0, "  ", true),
            r#"{"title":"Title","artist":"Artist","allSources":true}"#
        );
    }

    #[test]
    fn lyprio_retry_delay_uses_larger_source_and_jitter() {
        assert_eq!(
            lyprio_retry_delay_ms(Some(1500), Some("2"), 1000, 100),
            Some(2100)
        );
        assert_eq!(
            lyprio_retry_delay_ms(None, Some("Thu, 01 Jan 1970 00:00:03 GMT"), 1, 50),
            Some(2050)
        );
        assert_eq!(
            lyprio_retry_delay_ms(Some(100), Some(""), 0, 10),
            Some(110)
        );
        assert_eq!(
            lyprio_retry_delay_ms(Some(100), Some("garbage"), 0, 10),
            Some(110)
        );
        assert_eq!(lyprio_retry_delay_ms(Some(-1), None, 0, 10), None);
        assert_eq!(lyprio_retry_delay_ms(None, Some("-1"), 0, 10), None);
        assert_eq!(lyprio_retry_delay_ms(None, None, 0, 10), None);
        assert_eq!(lyprio_retry_delay_ms(Some(100), None, 0, 0), None);
    }

    #[test]
    fn lyprio_base_url_requires_https_default_port_and_no_credentials() {
        assert!(lyprio_valid_base_url("https://lyrics.example.com"));
        assert!(lyprio_valid_base_url("https://lyrics.example.com:443/base"));
        assert!(lyprio_valid_base_url("HTTPS://lyrics.example.com"));
        assert!(!lyprio_valid_base_url("http://lyrics.example.com"));
        assert!(!lyprio_valid_base_url("https://lyrics.example.com:8443"));
        assert!(!lyprio_valid_base_url("https://user:pass@lyrics.example.com"));
        assert!(!lyprio_valid_base_url("https://"));
        assert!(!lyprio_valid_base_url("https://:443"));
        assert!(!lyprio_valid_base_url("https://lyrics.example.com:abc"));
    }

    #[test]
    fn lyprio_mlx_json_parses_main_words_and_skips_background() {
        let body = r#"{
          "version": 2,
          "song": {"title": "Title", "artist": "Artist"},
          "lines": [
            {"startMs": 1000, "endMs": 3000, "text": "Hello world", "words": [
              {"text": "Hello ", "startMs": 1000, "endMs": 1500},
              {"text": "world", "startMs": 1500, "endMs": 3000}
            ]},
            {"startMs": 3500, "endMs": 4000, "text": "Echo", "background": true, "words": [
              {"text": "Echo", "startMs": 3500, "endMs": 4000}
            ]},
            {"startMs": 4000, "endMs": 5000, "text": "Next"}
          ]
        }"#;
        let lines = parse_mlx(body);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "Hello world");
        assert_eq!(lines[0].words.len(), 2);
        assert_eq!(lines[0].words[0].trailing_space, true);
        assert_eq!(lines[0].words[1].text, "world");
        assert!((lines[0].words[1].t - 1.5).abs() < 1e-6);
        assert_eq!(lines[1].text, "Next");
        assert!(lines[1].words.is_empty());
        assert_eq!(mlx_song_artist(body).as_deref(), Some("Artist"));
        assert!(parse_mlx(r#"{"version":1,"lines":[{"startMs":0,"text":"x"}]}"#).is_empty());
    }

    #[test]
    fn lyprio_formats_convert_and_remove_intro_header() {
        let (lines, plain) = lyprio_result_to_lines(
            "lrc",
            "word",
            "[00:01.00]<00:01.00>Hello <00:02.00>world\n",
            "Title",
            "Artist",
            10.0,
        )
        .unwrap();
        assert!(!plain);
        assert_eq!(lines[0].text, "Hello world");
        assert_eq!(lines[0].words.len(), 2);

        let ttml = r#"<tt><body><div><p begin="00:00:10.000" end="00:00:12.000"><span begin="00:00:10.000">One</span> <span begin="00:00:11.000">two</span></p></div></body></tt>"#;
        let (lines, _) = lyprio_result_to_lines("ttml", "word", ttml, "Title", "Artist", 12.0).unwrap();
        assert_eq!(lines[0].text, "One two");
        assert_eq!(lines[0].words.len(), 2);

        let (lines, plain) = lyprio_result_to_lines(
            "plain",
            "none",
            "First line\nSecond line\n",
            "Title",
            "Artist",
            60.0,
        )
        .unwrap();
        assert!(plain);
        assert_eq!(lines.len(), 2);

        let (lines, _) = lyprio_result_to_lines(
            "lrc",
            "line",
            "[00:00.00]Title - Artist\n[00:05.00]First line\n[00:10.00]Second line\n",
            "Title",
            "Artist",
            15.0,
        )
        .unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "First line");
    }

    #[test]
    fn lyprio_matches_metrolist_plain_and_untimed_formats() {
        let (lines, plain) = lyprio_result_to_lines(
            "plain",
            "none",
            "Only line\n",
            "Title",
            "Artist",
            5.0,
        )
        .unwrap();
        assert!(plain);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "Only line");
        assert_eq!(lines[0].t, 0.0);

        let (lines, _) = lyprio_result_to_lines(
            "lrc",
            "line",
            "[00:05.00]First line\nplain line\n",
            "Title",
            "Artist",
            10.0,
        )
        .unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "plain line");
        assert_eq!(lines[0].t, 0.0);
        assert_eq!(lines[1].text, "First line");

        let ttml = r#"<tt><body><div><p>One &amp; <span>two</span></p><p>Three</p></div></body></tt>"#;
        let (lines, _) = lyprio_result_to_lines("ttml", "none", ttml, "Title", "Artist", 10.0)
            .unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "One & two");
        assert_eq!(lines[1].text, "Three");

        let mlx = "[meta]\nmlx_version=1.0\n[lyrics]\nHello\nWorld\n";
        let lines = parse_mlx(mlx);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "Hello");
        assert_eq!(lines[0].t, 0.0);
        assert_eq!(lines[1].text, "World");

        let json = r#"{"version":2,"lines":[{"endMs":1000,"text":"Untimed","words":[{"text":"Untimed","startMs":0,"endMs":500}]}]}"#;
        let lines = parse_mlx(json);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "Untimed");
        assert_eq!(lines[0].t, 0.0);
        assert_eq!(lines[0].end, None);
        assert_eq!(lines[0].words.len(), 1);
    }

    #[test]
    fn lyprio_enhanced_lrc_handles_offset_and_legacy_markers() {
        let text = "[offset:500]\n[00:10.00]v1: <00:10.50>Hello <00:11.00>world\n[00:12.00]bg: echo\n[00:14.00]{agent:v2} Again\n";
        let lines = parse_elrc(text);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "Hello world");
        assert!((lines[0].t - 10.5).abs() < 1e-6);
        assert_eq!(lines[0].words.len(), 2);
        assert!((lines[0].words[0].t - 11.0).abs() < 1e-6);
        assert!((lines[0].words[1].t - 11.5).abs() < 1e-6);
        assert_eq!(lines[1].text, "Again");
        assert!((lines[1].t - 14.5).abs() < 1e-6);
    }

    #[test]
    fn lyprio_uses_builtin_endpoint_when_config_empty() {
        let mut opts = FetchOpts {
            local_folder: String::new(),
            provider_order: vec!["lyprio".to_string()],
            prefer_word_synced: true,
            album: String::new(),
            lyprio_url: String::new(),
            lyprio_key: String::new(),
            video_id: String::new(),
        };
        let (url, key) = lyprio_endpoint(&opts);
        assert_eq!(url, DEFAULT_LYPRIO_URL);
        assert_eq!(key, DEFAULT_LYPRIO_KEY);
        assert!(lyprio_valid_base_url(url));
        assert_eq!(crate::crypto::base64_decode(key).unwrap().len(), 32);

        opts.lyprio_url = " https://lyrics.example.com/ ".to_string();
        opts.lyprio_key = " custom ".to_string();
        assert_eq!(
            lyprio_endpoint(&opts),
            ("https://lyrics.example.com", "custom")
        );
    }

    #[test]
    fn lyprio_api_mlx_json_preserves_word_timing() {
        let body = r#"{"lines":[{"endMs":5045,"startMs":2389,"text":"That's just who I am it's just my radio","words":[{"endMs":2637,"startMs":2389,"text":"That's "},{"endMs":2837,"startMs":2637,"text":"just "},{"endMs":3037,"startMs":2837,"text":"who "},{"endMs":3357,"startMs":3037,"text":"I "},{"endMs":3581,"startMs":3357,"text":"am "},{"endMs":3861,"startMs":3581,"text":"it's "},{"endMs":4125,"startMs":3861,"text":"just "},{"endMs":4469,"startMs":4125,"text":"my "},{"endMs":5045,"startMs":4469,"text":"radio"}]}],"provider":"LYPRIO","song":{"artist":"femtanyl","title":"I MIGHT B3 SICK"},"sourceFormat":"krc","subprovider":"KUGOU","syncType":"word","version":2}"#;
        let (lines, plain) = lyprio_result_to_lines(
            "mlx",
            "word",
            body,
            "I MIGHT B3 SICK",
            "femtanyl",
            99.0,
        )
        .unwrap();
        assert!(!plain);
        assert_eq!(lines.len(), 1);
        assert_eq!(crate::lyrics::timing_kind(&lines), 2);
        assert_eq!(lines[0].words.len(), 9);
        assert_eq!(lines[0].words[0].text, "That's");
        assert!(lines[0].words[0].trailing_space);
    }

    #[test]
    fn lyprio_filters_mlx_artist_mismatch() {
        let matching = "[song]\nartist=Artist\n[lyrics]\n[00:01.00]hi\n";
        let wrong = "[song]\nartist=Other Artist\n[lyrics]\n[00:01.00]hi\n";
        assert!(lyprio_result_names_artist("Artist", "mlx", matching));
        assert!(!lyprio_result_names_artist("Artist", "mlx", wrong));
        assert!(lyprio_result_names_artist("Artist", "lrc", "[00:01.00]hi"));
        assert!(lyprio_artists_match("The Beatles", "Beatles"));
        assert!(!lyprio_artists_match("Coldplay", "Some Other"));
        assert!(lyprio_artists_match("YOASOBI", "幾田りら"));
    }

    #[test]
    fn lrcred_match_uses_artist_tokens_album_and_duration() {
        let results: Vec<Value> = serde_json::from_str(
            r#"[
              {"track_name":"イガク","artist_name":"Other Artist","album_name":"イガク","duration":121.0,"timing_type":"word","lyricsUrl":"/wrong"},
              {"track_name":"イガク","artist_name":"原口沙輔","album_name":"イガク","duration":121.0,"timing_type":"word","lyricsUrl":"/right"},
              {"track_name":"イガク","artist_name":"原口沙輔","album_name":"イガク","duration":140.0,"timing_type":"word","lyricsUrl":"/slow"}
            ]"#,
        )
        .unwrap();
        let best = lrcred_best_result(&results, "イガク", "原口沙輔", 121.0, "イガク").unwrap();
        assert_eq!(best["lyricsUrl"], "/right");
        assert!(lrcred_best_result(&results, "イガク", "Sasuke Haraguchi", 121.0, "イガク").is_none());
        assert!(lrcred_best_result(&results[2..], "イガク", "原口沙輔", 121.0, "").is_none());
        assert_eq!(lrcred_clean_title("Song (Official Video)"), "Song");
    }

    #[test]
    fn kugou_rejects_duration_mismatched_candidates() {
        let cands: Vec<Value> = serde_json::from_str(
            r#"[{"id":1,"accesskey":"a","duration":130000},{"id":2,"accesskey":"b","duration":220000}]"#,
        )
        .unwrap();
        assert!(kugou_pick_candidate(&cands, 121.0).is_none());
        assert_eq!(kugou_pick_candidate(&cands, 0.0).unwrap()["id"], 1);
        let close: Vec<Value> = serde_json::from_str(
            r#"[{"id":1,"accesskey":"a","duration":130000},{"id":2,"accesskey":"b","duration":122000}]"#,
        )
        .unwrap();
        assert_eq!(kugou_pick_candidate(&close, 121.0).unwrap()["id"], 2);
    }

    #[test]
    fn paxsenix_cleans_queries_and_scores_matching_artist() {
        let attr: Value = serde_json::from_str(
            r#"{"name":"イガク","artistName":"原口沙輔","albumName":"イガク","durationInMillis":121000}"#,
        )
        .unwrap();
        let good = paxsenix_score_result(&attr, "イガク", "原口沙輔", 121.0, "イガク");
        let wrong_artist =
            paxsenix_score_result(&attr, "イガク", "Some Other Artist", 121.0, "イガク");
        assert!(good > wrong_artist);
        assert!(good >= 40.0);
        let remix: Value = serde_json::from_str(
            r#"{"name":"イガク (Remix)","artistName":"原口沙輔","albumName":"イガク","durationInMillis":121000}"#,
        )
        .unwrap();
        assert!(
            paxsenix_score_result(&remix, "イガク", "原口沙輔", 121.0, "イガク")
                < good
        );
        assert_eq!(paxsenix_clean_title("イガク (Official Video)"), "イガク");
        assert_eq!(paxsenix_clean_title("Song feat. Guest"), "Song");
        assert_eq!(
            paxsenix_clean_artist("Sasuke Haraguchi feat. Guest"),
            "sasuke haraguchi"
        );
    }
}
