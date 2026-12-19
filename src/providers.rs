use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::crypto::{base64_decode, hex_lower, hmac_sha256};
use crate::lyrics::{
    distribute_plain, finalize_lines, normalize_name, parse_inline_words, parse_lrc, parse_ttml,
    ranked_video_ids, sanitize_query, url_encode, FetchOpts, LyricLine, LyricWord,
};
use crate::mpris::cmd_out;

pub(crate) struct ProviderOutcome {
    pub lines: Option<Vec<LyricLine>>,
    pub contacted: bool,
    pub plain: bool,
}

fn none(contacted: bool) -> ProviderOutcome {
    ProviderOutcome {
        lines: None,
        contacted,
        plain: false,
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

fn get(url: &str, headers: &[(&str, &str)]) -> Option<(u16, String)> {
    let mut args = Vec::new();
    for (k, v) in headers {
        args.push("-H".to_string());
        args.push(format!("{}: {}", k, v));
    }
    args.push(url.to_string());
    curl(&args, 20000)
}

fn post_json(url: &str, body: &str, headers: &[(&str, &str)]) -> Option<(u16, String)> {
    let mut args = vec![
        "-X".to_string(),
        "POST".to_string(),
        "-H".to_string(),
        "Content-Type: application/json".to_string(),
        "--data-binary".to_string(),
        body.to_string(),
    ];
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

fn parse_elrc(text: &str) -> Vec<LyricLine> {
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
        let (start_tag, end_tag) = match tag.split_once('~') {
            Some((a, b)) => (a, Some(b)),
            None => (tag, None),
        };
        let Some(t) = tag_time(start_tag) else {
            continue;
        };
        let end = end_tag.and_then(tag_time).filter(|e| *e > t);
        let body = line[close + 1..].trim_start();
        let (display, words) = parse_word_tags(body, Some(t), end);
        if !display.is_empty() {
            out.push(LyricLine { t, end, text: display, words });
        }
    }
    out.sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap_or(std::cmp::Ordering::Equal));
    finalize_lines(&mut out);
    out
}

fn parse_mlx(text: &str) -> Vec<LyricLine> {
    let mut out = Vec::new();
    let mut in_lyrics = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line == "[lyrics]" {
            in_lyrics = true;
            continue;
        }
        if line == "[romanLyrics]" || line == "[translatedLyrics]" {
            in_lyrics = false;
            continue;
        }
        if !in_lyrics || !line.starts_with('[') {
            continue;
        }
        let Some(close) = line.find(']') else {
            continue;
        };
        let tag = &line[1..close];
        if tag.starts_with("part") {
            continue;
        }
        let timing = tag.split('|').next().unwrap_or(tag);
        let (start, end_tag) = match timing.split_once('~') {
            Some((a, b)) => (a, Some(b)),
            None => (timing, None),
        };
        let Some(t) = tag_time(start) else {
            continue;
        };
        let end = end_tag.and_then(tag_time).filter(|e| *e > t);
        let mut body = &line[close + 1..];
        if let Some(pos) = body.find("[bg:") {
            body = &body[..pos];
        }
        let (display, words) = parse_word_tags(body, Some(t), end);
        if !display.is_empty() {
            out.push(LyricLine { t, end, text: display, words });
        }
    }
    out.sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap_or(std::cmp::Ordering::Equal));
    finalize_lines(&mut out);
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

fn fetch_lyrio(artist: &str, title: &str, duration: f64, opts: &FetchOpts) -> ProviderOutcome {
    let base = opts.lyrio_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return none(false);
    }
    let Some(key) = base64_decode(opts.lyrio_key.trim()) else {
        return none(false);
    };
    if key.len() != 32 {
        return none(false);
    }
    let body = format!(
        "{{\"title\":\"{}\",\"artist\":\"{}\",\"album\":null,\"duration\":{},\"videoId\":null,\"allSources\":false}}",
        json_escape(title),
        json_escape(artist),
        if duration > 0.0 { duration as i64 } else { 0 }
    );
    let mut best: Option<(i32, Vec<LyricLine>, bool)> = None;
    let mut contacted = false;
    for attempt in 0..3 {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let sig = hex_lower(&hmac_sha256(&key, format!("{}\n{}", ts, body).as_bytes()));
        let ts_s = ts.to_string();
        let res = post_json(
            &format!("{}/v2/lyrics/search", base),
            &body,
            &[
                ("X-Lyprio-Timestamp", ts_s.as_str()),
                ("X-Lyprio-Signature", sig.as_str()),
                ("Accept", "application/json"),
            ],
        );
        let Some((status, text)) = res else {
            continue;
        };
        contacted = true;
        if status == 404 {
            break;
        }
        if !(200..300).contains(&status) {
            break;
        }
        let Ok(v) = serde_json::from_str::<Value>(&text) else {
            break;
        };
        let Some(results) = v.get("results").and_then(|r| r.as_array()) else {
            break;
        };
        for r in results {
            let format = r.get("format").and_then(|f| f.as_str()).unwrap_or("");
            let kind = r.get("syncType").and_then(|f| f.as_str()).unwrap_or("");
            let Some(lyrics) = r.get("lyrics").and_then(|f| f.as_str()) else {
                continue;
            };
            let (lines, plain) = parse_any(format, lyrics, duration);
            if lines.is_empty() {
                continue;
            }
            let q = sync_quality(kind);
            if best.as_ref().is_none_or(|(bq, _, _)| q > *bq) {
                best = Some((q, lines, plain));
            }
        }
        let complete = v.get("complete").and_then(|c| c.as_bool()).unwrap_or(true);
        if best.is_some() || complete {
            break;
        }
        let retry = v.get("retryAfterMs").and_then(|c| c.as_u64()).unwrap_or(2000);
        let wait = retry.clamp(250, 3000);
        if attempt < 2 {
            std::thread::sleep(std::time::Duration::from_millis(wait));
        }
    }
    ProviderOutcome {
        lines: best.as_ref().map(|(_, l, _)| l.clone()),
        contacted,
        plain: best.as_ref().is_some_and(|(_, _, p)| *p),
    }
}

fn fetch_betterlyrics(artist: &str, title: &str, duration: f64) -> ProviderOutcome {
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
        plain: false,
    }
}

fn fetch_lrcred(artist: &str, title: &str, duration: f64) -> ProviderOutcome {
    let first = lrcred_lookup(artist, title, duration);
    if first.lines.is_some() {
        return first;
    }
    let clean = sanitize_query(title);
    if !clean.is_empty() && clean != title {
        let retry = lrcred_lookup(artist, &clean, 0.0);
        if retry.lines.is_some() {
            return retry;
        }
    }
    first
}

fn lrcred_lookup(artist: &str, title: &str, duration: f64) -> ProviderOutcome {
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
    let want_title = normalize_name(title);
    let want_artist = normalize_name(artist);
    let mut best: Option<(&Value, f64)> = None;
    for r in results {
        let d = r.get("duration").and_then(|x| x.as_f64()).unwrap_or(0.0);
        if duration > 0.0 && d > 0.0 && (d - duration).abs() > 3.0 {
            continue;
        }
        let name = normalize_name(r.get("track_name").and_then(|x| x.as_str()).unwrap_or(""));
        let art = normalize_name(r.get("artist_name").and_then(|x| x.as_str()).unwrap_or(""));
        let mut score = 0.0;
        if !want_title.is_empty() && name == want_title {
            score += 50.0;
        } else if !name.is_empty() && (name.contains(&want_title) || want_title.contains(&name)) {
            score += 20.0;
        }
        if !want_artist.is_empty() && art == want_artist {
            score += 40.0;
        }
        if duration > 0.0 && d > 0.0 {
            score -= (d - duration).abs();
        }
        if best.as_ref().is_none_or(|(_, bs)| score > *bs) {
            best = Some((r, score));
        }
    }
    let Some((hit, _)) = best else {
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
    let (lines, plain) = if lines.is_empty() {
        parse_timed_or_plain(&ttml, duration)
    } else {
        (lines, false)
    };
    ProviderOutcome {
        lines: if lines.is_empty() { None } else { Some(lines) },
        contacted: true,
        plain,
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
    if !video_id.trim().is_empty() {
        let url = format!(
            "https://unison.boidu.dev/lyrics?v={}",
            url_encode(video_id.trim())
        );
        if let Some((lines, plain)) = unison_request(&url, duration) {
            return ProviderOutcome {
                lines: Some(lines),
                contacted: true,
                plain,
            };
        }
    }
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
        Some((lines, plain)) => ProviderOutcome {
            lines: Some(lines),
            contacted: true,
            plain,
        },
        None => none(true),
    }
}

fn fetch_lrclib(artist: &str, title: &str, duration: f64) -> ProviderOutcome {
    let first = lrclib_lookup(artist, title, duration);
    if first.lines.is_some() {
        return first;
    }
    let clean = sanitize_query(title);
    if !clean.is_empty() && clean != title {
        let retry = lrclib_lookup(artist, &clean, 0.0);
        if retry.lines.is_some() {
            return retry;
        }
    }
    first
}

fn lrclib_lookup(artist: &str, title: &str, duration: f64) -> ProviderOutcome {
    let mut url = format!(
        "https://lrclib.net/api/search?track_name={}",
        url_encode(title)
    );
    if !artist.trim().is_empty() {
        url.push_str(&format!("&artist_name={}", url_encode(artist)));
    }
    if duration > 0.0 {
        url.push_str(&format!("&duration={}", duration as i64));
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
    let Some(results) = v.as_array() else {
        return none(true);
    };
    let want_title = normalize_name(title);
    let want_artist = normalize_name(artist);
    let mut best: Option<(&Value, f64)> = None;
    for r in results {
        if r.get("instrumental").and_then(|x| x.as_bool()).unwrap_or(false) {
            continue;
        }
        let d = r.get("duration").and_then(|x| x.as_f64()).unwrap_or(0.0);
        if duration > 0.0 && d > 0.0 && (d - duration).abs() > 10.0 {
            continue;
        }
        let name = normalize_name(r.get("name").and_then(|x| x.as_str()).unwrap_or(""));
        let art = normalize_name(
            r.get("artistName")
                .and_then(|x| x.as_str())
                .unwrap_or(""),
        );
        if !want_title.is_empty() && name != want_title && !name.contains(&want_title) {
            continue;
        }
        if !want_artist.is_empty() && !art.is_empty() && art != want_artist {
            continue;
        }
        let mut score = 0.0;
        if name == want_title {
            score += 20.0;
        }
        if art == want_artist {
            score += 10.0;
        }
        if r.get("syncedLyrics")
            .and_then(|x| x.as_str())
            .is_some_and(|s| !s.trim().is_empty())
        {
            score += 5.0;
        }
        if duration > 0.0 && d > 0.0 {
            score -= (d - duration).abs();
        }
        if best.as_ref().is_none_or(|(_, bs)| score > *bs) {
            best = Some((r, score));
        }
    }
    let Some((hit, _)) = best else {
        return none(true);
    };
    if let Some(synced) = hit
        .get("syncedLyrics")
        .and_then(|x| x.as_str())
        .filter(|s| !s.trim().is_empty())
    {
        let lines = parse_lrc(synced);
        return ProviderOutcome {
            lines: if lines.is_empty() { None } else { Some(lines) },
            contacted: true,
            plain: false,
        };
    }
    if let Some(plain) = hit
        .get("plainLyrics")
        .and_then(|x| x.as_str())
        .filter(|s| !s.trim().is_empty())
    {
        let texts = plain
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .map(|l| l.to_string())
            .collect::<Vec<_>>();
        let lines = distribute_plain(texts, duration).unwrap_or_default();
        return ProviderOutcome {
            lines: if lines.is_empty() { None } else { Some(lines) },
            contacted: true,
            plain: true,
        };
    }
    none(true)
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

fn fetch_kugou(artist: &str, title: &str, duration: f64) -> ProviderOutcome {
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
    let mut best: Option<(&Value, f64)> = None;
    for c in cands {
        let d = c.get("duration").and_then(|x| x.as_f64()).unwrap_or(0.0);
        let diff = if d > 10000.0 {
            (d / 1000.0 - duration).abs()
        } else {
            (d - duration).abs()
        };
        if duration > 0.0 && diff > 8.0 {
            continue;
        }
        if best.as_ref().is_none_or(|(_, bd)| diff < *bd) {
            best = Some((c, diff));
        }
    }
    let Some((cand, _)) = best.or_else(|| cands.first().map(|c| (c, 0.0))) else {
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
        plain: false,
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

fn fetch_limusic(artist: &str, title: &str, duration: f64, opts: &FetchOpts) -> ProviderOutcome {
    let raw_id = opts.video_id.trim();
    let candidates = if limusic_video_id(raw_id).is_some() {
        vec![raw_id.to_string()]
    } else if !artist.trim().is_empty() && !title.trim().is_empty() {
        ranked_video_ids(artist, title, duration)
    } else {
        return none(false);
    };
    let mut contacted = false;
    for video_id in candidates {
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
        if let Some(lines) = parse_limusic(&body, &video_id) {
            return ProviderOutcome {
                lines: Some(lines),
                contacted: true,
                plain: false,
            };
        }
    }
    none(contacted)
}

fn limusic_video_id(id: &str) -> Option<&str> {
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

fn fetch_paxsenix(artist: &str, title: &str, duration: f64) -> ProviderOutcome {
    let Some(token) = apple_token() else {
        return none(false);
    };
    let query = format!("{} {}", title, artist).trim().to_string();
    let url = format!(
        "https://amp-api.music.apple.com/v1/catalog/us/search?term={}&types=songs&limit=25&l=en-US&platform=web&format%5Bresources%5D=map&include%5Bsongs%5D=artists&extend=artistUrl",
        url_encode(&query)
    );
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
    let Some((status, body)) = get(&url, &headers) else {
        return none(false);
    };
    if status == 401 {
        if let Ok(mut guard) = APPLE_TOKEN.lock() {
            *guard = None;
        }
        return none(true);
    }
    if !(200..300).contains(&status) {
        return none(true);
    }
    let Ok(v) = serde_json::from_str::<Value>(&body) else {
        return none(true);
    };
    let Some(data) = v
        .get("results")
        .and_then(|r| r.get("songs"))
        .and_then(|s| s.get("data"))
        .and_then(|d| d.as_array())
    else {
        return none(true);
    };
    let resources = v
        .get("resources")
        .and_then(|r| r.get("songs"))
        .and_then(|s| s.as_object());
    let want_title = normalize_name(title);
    let mut cands: Vec<(String, f64)> = Vec::new();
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
        let name = normalize_name(attr.get("name").and_then(|x| x.as_str()).unwrap_or(""));
        let art = normalize_name(
            attr.get("artistName")
                .and_then(|x| x.as_str())
                .unwrap_or(""),
        );
        let d = attr
            .get("durationInMillis")
            .and_then(|x| x.as_f64())
            .unwrap_or(0.0);
        let mut score = 0.0;
        if name == want_title {
            score += 90.0;
        } else if !name.is_empty() && (name.contains(&want_title) || want_title.contains(&name)) {
            score += 50.0;
        }
        let want_artist = normalize_name(artist);
        if !want_artist.is_empty() && art == want_artist {
            score += 40.0;
        }
        if duration > 0.0 && d > 0.0 {
            let delta = (d / 1000.0 - duration).abs();
            score += if delta <= 2.0 {
                30.0
            } else if delta <= 5.0 {
                15.0
            } else if delta <= 10.0 {
                5.0
            } else {
                -30.0
            };
        }
        if score >= 40.0 {
            cands.push((id.to_string(), score));
        }
    }
    cands.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let mut best: Option<(Vec<LyricLine>, bool)> = None;
    let contacted = true;
    for (id, _) in cands.iter().take(5) {
        let url = format!("https://lyrics.paxsenix.org/apple-music/lyrics?id={}", url_encode(id));
        let Some((status, body)) = get(&url, &[("User-Agent", "Metrolist")]) else {
            continue;
        };
        if !(200..300).contains(&status) {
            continue;
        }
        let (lines, plain) = parse_paxsenix(&body, duration);
        if !lines.is_empty() {
            best = Some((lines, plain));
            break;
        }
    }
    ProviderOutcome {
        lines: best.as_ref().map(|(l, _)| l.clone()),
        contacted,
        plain: best.as_ref().is_some_and(|(_, p)| *p),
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
    opts: &FetchOpts,
) -> ProviderOutcome {
    match name {
        "lyrio" => fetch_lyrio(artist, title, duration, opts),
        "betterlyrics" => fetch_betterlyrics(artist, title, duration),
        "lrcred" => fetch_lrcred(artist, title, duration),
        "unison" => fetch_unison(artist, title, duration, &opts.video_id),
        "lrclib" => fetch_lrclib(artist, title, duration),
        "kugou" => fetch_kugou(artist, title, duration),
        "paxsenix" => fetch_paxsenix(artist, title, duration),
        "limusic" => fetch_limusic(artist, title, duration, opts),
        _ => none(false),
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_elrc, parse_limusic, parse_mlx, parse_paxsenix, tag_time};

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
        let out = super::fetch_provider("limusic", "", "", 0.0, &opts);
        assert!(out.lines.is_none());
        assert!(!out.contacted);
    }
}
