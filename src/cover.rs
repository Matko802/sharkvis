use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use material_colors::color::Rgb as MaterialRgb;
use material_colors::dynamic_color::{
    DynamicScheme, MaterialDynamicColors, Platform, SpecVersion, Variant,
};
use material_colors::hct::Hct;
use material_colors::score::Score;

pub type Rgb = (u8, u8, u8);
type Pair = (Rgb, Rgb);

const RETRY_AFTER: Duration = Duration::from_secs(5);
const ARTWORK_FALLBACK_SEED: MaterialRgb = MaterialRgb::new(0x42, 0x85, 0xF4);
const DEFAULT_THEME_SEED: MaterialRgb = MaterialRgb::new(0x67, 0x50, 0xA4);

#[derive(Clone, Copy)]
enum Extract {
    Pair(Pair),
    Failed,
}

pub struct CoverWorker {
    tx: Sender<(String, String)>,
    rx: Receiver<(String, String, Extract)>,
    last: Option<Pair>,
    last_target: Option<(String, String)>,
    pending: Option<String>,
    key: Option<String>,
    art: Option<String>,
    retry_at: Option<Instant>,
}

impl CoverWorker {
    pub fn new(is_dark: bool) -> CoverWorker {
        let (tx, job_rx): (Sender<(String, String)>, Receiver<(String, String)>) = mpsc::channel();
        let (res_tx, rx): (
            Sender<(String, String, Extract)>,
            Receiver<(String, String, Extract)>,
        ) = mpsc::channel();
        std::thread::spawn(move || {
            for (key, url) in job_rx {
                let pair = extract_art(&url, is_dark);
                if res_tx.send((key, url, pair)).is_err() {
                    break;
                }
            }
        });
        CoverWorker {
            tx,
            rx,
            last: None,
            last_target: None,
            pending: None,
            key: None,
            art: None,
            retry_at: None,
        }
    }

    pub fn set_target(&mut self, key: &str, art: &str) {
        let art = art.trim();
        if art.is_empty() {
            self.clear();
            return;
        }
        if self.key.as_deref() == Some(key) && self.art.as_deref() == Some(art) {
            let done = self
                .last_target
                .as_ref()
                .is_some_and(|(k, a)| k == key && a == art);
            if self.pending.is_some() || done {
                return;
            }
            if self.retry_at.is_some_and(|t| Instant::now() < t) {
                return;
            }
        }
        self.key = Some(key.to_string());
        self.art = Some(art.to_string());
        self.pending = Some(key.to_string());
        self.retry_at = None;
        let _ = self.tx.send((key.to_string(), art.to_string()));
    }

    pub fn poll(&mut self) -> bool {
        let Some(key) = self.pending.as_ref() else {
            return false;
        };
        let key = key.clone();
        let art = self.art.clone().unwrap_or_default();
        let mut changed = false;
        while let Ok((got, got_art, pair)) = self.rx.try_recv() {
            if got != key || got_art != art {
                continue;
            }
            match pair {
                Extract::Pair(pair) => {
                    self.last = Some(pair);
                    self.last_target = Some((got, got_art));
                    changed = true;
                    self.retry_at = None;
                }
                Extract::Failed => {
                    self.retry_at = Some(Instant::now() + RETRY_AFTER);
                }
            }
            self.pending = None;
            break;
        }
        changed
    }

    pub fn pair(&self) -> Option<Pair> {
        self.last
    }

    pub fn clear(&mut self) {
        self.pending = None;
        self.key = None;
        self.art = None;
        self.retry_at = None;
        while self.rx.try_recv().is_ok() {}
        self.last = None;
        self.last_target = None;
    }
}

impl Default for CoverWorker {
    fn default() -> Self {
        Self::new(true)
    }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn local_art(url: &str) -> Option<PathBuf> {
    let p = if let Some(rest) = url.strip_prefix("file://") {
        let rest = rest.split(['?', '#']).next().unwrap_or(rest);
        let p = percent_decode(rest);
        if p.starts_with("localhost/") {
            format!("/{}", &p["localhost/".len()..])
        } else {
            p
        }
    } else if url.starts_with('/') {
        url.to_string()
    } else {
        return None;
    };
    let p = PathBuf::from(p);
    if p.exists() {
        Some(p)
    } else {
        None
    }
}

fn cache_dir() -> Option<PathBuf> {
    let base = std::env::var("XDG_CACHE_HOME")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var("HOME").ok().map(|h| PathBuf::from(h).join(".cache")))?;
    let dir = base.join("sharkvis").join("covers");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

fn cache_file(url: &str) -> Option<PathBuf> {
    let dir = cache_dir()?;
    let mut h = DefaultHasher::new();
    url.hash(&mut h);
    let end = if url.ends_with(".png") || url.ends_with(".PNG") {
        "png"
    } else {
        "jpg"
    };
    Some(dir.join(format!("{:016x}.{}", h.finish(), end)))
}

fn remote_art(url: &str) -> Option<PathBuf> {
    let file = cache_file(url)?;
    if file.exists() {
        return Some(file);
    }
    let st = std::process::Command::new("curl")
        .args([
            "-fsSL",
            "--connect-timeout",
            "5",
            "-m",
            "15",
            "--max-filesize",
            "10000000",
            "--output",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .arg(&file)
        .arg(url)
        .status()
        .ok()?;
    if !st.success() || !file.exists() {
        let _ = std::fs::remove_file(&file);
        return None;
    }
    Some(file)
}

fn url_host(url: &str) -> String {
    let rest = url.split_once("://").map(|(_, rest)| rest).unwrap_or("");
    let authority = rest.split('/').next().unwrap_or("");
    let host = authority.split(':').next().unwrap_or("");
    host.to_lowercase()
}

fn google_size_match(url: &str, eq: usize) -> Option<(usize, usize)> {
    let bytes = url.as_bytes();
    let mut pos = eq + 1;
    if pos >= bytes.len() {
        return None;
    }
    if bytes[pos] == b's' {
        let digits_start = pos + 1;
        let mut digits_end = digits_start;
        while digits_end < bytes.len() && bytes[digits_end].is_ascii_digit() {
            digits_end += 1;
        }
        if digits_end == digits_start {
            return None;
        }
        let end = url[digits_end..]
            .find(['?', '#'])
            .map(|offset| digits_end + offset)
            .unwrap_or(url.len());
        return Some((end, digits_end));
    }
    if bytes[pos] != b'w' {
        return None;
    }
    pos += 1;
    let digits_start = pos;
    while pos < bytes.len() && bytes[pos].is_ascii_digit() {
        pos += 1;
    }
    if pos == digits_start {
        return None;
    }
    let mut last_candidate: Option<usize> = None;
    while pos < bytes.len() && bytes[pos] == b'-' {
        if pos + 2 < bytes.len() && bytes[pos + 1] == b'h' && bytes[pos + 2].is_ascii_digit() {
            let mut end = pos + 3;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            last_candidate = Some(end);
        }
        if pos + 1 >= bytes.len() || matches!(bytes[pos + 1], b'-' | b'?' | b'#' | b'=') {
            break;
        }
        let mut seg_end = pos + 2;
        while seg_end < bytes.len() && !matches!(bytes[seg_end], b'-' | b'?' | b'#' | b'=') {
            seg_end += 1;
        }
        pos = seg_end;
    }
    let suffix_start = last_candidate?;
    let end = url[suffix_start..]
        .find(['?', '#'])
        .map(|offset| suffix_start + offset)
        .unwrap_or(url.len());
    Some((end, suffix_start))
}

fn google_artwork_size_suffix(url: &str) -> Option<(usize, usize, usize)> {
    for (eq, _) in url.match_indices('=') {
        if let Some((end, suffix_start)) = google_size_match(url, eq) {
            return Some((eq, end, suffix_start));
        }
    }
    None
}

fn rewrite_google_size(url: &str, start: usize, end: usize, suffix_start: usize) -> String {
    let suffix = &url[suffix_start..end];
    let size = if suffix.split('-').any(|part| part == "s") {
        "w256-h256"
    } else {
        "s256"
    };
    let mut out = String::with_capacity(url.len() + 8);
    out.push_str(&url[..start]);
    out.push('=');
    out.push_str(size);
    out.push_str(suffix);
    out.push_str(&url[end..]);
    out
}

fn youtube_video_path(source: &str) -> Option<(usize, usize, usize, usize)> {
    for (start, _) in source.match_indices('/') {
        let prefix_len = if source[start..].starts_with("/vi/") {
            4
        } else if source[start..].starts_with("/vi_webp/") {
            9
        } else {
            continue;
        };
        let id_start = start + prefix_len;
        let Some(slash_rel) = source[id_start..].find('/') else {
            continue;
        };
        let id_end = id_start + slash_rel;
        if id_end == id_start {
            continue;
        }
        let group1_end = id_end + 1;
        let rest = &source[group1_end..];
        let rendition_len = ["maxresdefault", "mqdefault", "hqdefault", "sddefault", "hq720"]
            .iter()
            .find(|name| rest.starts_with(**name))
            .map(|name| name.len());
        let Some(rendition_len) = rendition_len else {
            continue;
        };
        let ext_start = group1_end + rendition_len;
        let rest = &source[ext_start..];
        let ext_len = if rest.starts_with(".jpg") {
            4
        } else if rest.starts_with(".webp") {
            5
        } else {
            continue;
        };
        let end = ext_start + ext_len;
        if end == source.len() || matches!(source.as_bytes()[end], b'?' | b'#') {
            return Some((start, end, group1_end, ext_start));
        }
    }
    None
}

fn sized_artwork_url_256(url: &str) -> String {
    let host = url_host(url);
    let is_google = host.ends_with(".googleusercontent.com") || host.ends_with(".ggpht.com");
    let is_youtube = host == "i.ytimg.com" || host.ends_with(".ytimg.com");
    if !is_google && !is_youtube {
        return url.to_string();
    }
    let source_path = url.split(['#', '?']).next().unwrap_or("");
    if is_youtube && youtube_video_path(source_path).is_some() {
        let fragment = url.split_once('#').map(|(_, rest)| rest).unwrap_or("");
        if fragment.is_empty() {
            return source_path.to_string();
        }
        return format!("{}#{}", source_path, fragment);
    }
    if let Some((start, end, suffix_start)) = google_artwork_size_suffix(url) {
        return rewrite_google_size(url, start, end, suffix_start);
    }
    if !is_google {
        return url.to_string();
    }
    let index = url.find(['?', '#']).unwrap_or(url.len());
    format!("{}=s256{}", &url[..index], &url[index..])
}

fn artwork_color_source_url(url: &str) -> String {
    let source = sized_artwork_url_256(url);
    let host = url_host(&source);
    if host != "i.ytimg.com" && !host.ends_with(".ytimg.com") {
        return source;
    }
    let path_end = source.find(['?', '#']).unwrap_or(source.len());
    let path = &source[..path_end];
    let Some((start, end, group1_end, ext_start)) = youtube_video_path(path) else {
        return source;
    };
    let mut out = String::with_capacity(source.len() + 2);
    out.push_str(&source[..start]);
    out.push_str(&path[start..group1_end]);
    out.push_str("mqdefault");
    out.push_str(&path[ext_start..end]);
    out.push_str(&source[end..]);
    out
}

fn resolve_art(url: &str) -> Option<PathBuf> {
    if url.starts_with("http://") || url.starts_with("https://") {
        remote_art(&artwork_color_source_url(url))
    } else {
        local_art(url)
    }
}

fn decode_turbojpeg(bytes: &[u8]) -> Option<image::RgbaImage> {
    let img = turbojpeg::decompress(bytes, turbojpeg::PixelFormat::RGBA).ok()?;
    let width = u32::try_from(img.width).ok()?;
    let height = u32::try_from(img.height).ok()?;
    let row_bytes = width.checked_mul(4)? as usize;
    if img.pitch < row_bytes {
        return None;
    }
    let pixels = if img.pitch == row_bytes {
        img.pixels
    } else {
        let mut pixels = Vec::with_capacity(row_bytes.checked_mul(height as usize)?);
        for row in img.pixels.chunks_exact(img.pitch) {
            pixels.extend_from_slice(&row[..row_bytes]);
        }
        pixels
    };
    if pixels.len() != row_bytes * height as usize {
        return None;
    }
    image::RgbaImage::from_raw(width, height, pixels)
}

fn decode_rgba(bytes: &[u8]) -> Option<image::RgbaImage> {
    if bytes.len() >= 3 && bytes[0] == 0xff && bytes[1] == 0xd8 && bytes[2] == 0xff {
        if let Some(img) = decode_turbojpeg(bytes) {
            return Some(img);
        }
    }
    image::load_from_memory(bytes).ok().map(|img| img.to_rgba8())
}

fn artwork_sample(img: &image::RgbaImage) -> image::RgbaImage {
    let w = img.width();
    let h = img.height();
    if w == 0 || h == 0 {
        return img.clone();
    }
    let scale = (128.0 / f64::from(w)).min(128.0 / f64::from(h));
    let out_w = ((f64::from(w) * scale) as u32).max(1);
    let out_h = ((f64::from(h) * scale) as u32).max(1);
    let mut out = image::RgbaImage::new(out_w, out_h);
    if out_w == w && out_h == h {
        return img.clone();
    }
    for dy in 0..out_h {
        let sy = (((u64::from(dy) * 2 + 1) * u64::from(h) - 1) / (2 * u64::from(out_h))) as u32;
        for dx in 0..out_w {
            let sx = (((u64::from(dx) * 2 + 1) * u64::from(w) - 1) / (2 * u64::from(out_w))) as u32;
            out.put_pixel(dx, dy, *img.get_pixel(sx, sy));
        }
    }
    out
}

fn select_artwork_seed(img: &image::RgbaImage) -> MaterialRgb {
    let prepared = artwork_sample(img);
    let mut colors = indexmap::IndexMap::with_hasher(Default::default());
    for px in prepared.pixels() {
        if px.0[3] < 128 {
            continue;
        }
        let rgb = MaterialRgb::new(px.0[0], px.0[1], px.0[2]);
        *colors.entry(rgb).or_insert(0u32) += 1;
    }
    if colors.is_empty() {
        return ARTWORK_FALLBACK_SEED;
    }
    let ranked = Score::score(&colors, None, Some(ARTWORK_FALLBACK_SEED), None);
    ranked.first().copied().unwrap_or(ARTWORK_FALLBACK_SEED)
}

fn artwork_palette_style(seed: MaterialRgb) -> Variant {
    if seed == ARTWORK_FALLBACK_SEED {
        Variant::Monochrome
    } else {
        let chroma = Hct::new(seed).get_chroma();
        if chroma < 24.0 {
            Variant::Neutral
        } else if chroma < 48.0 {
            Variant::TonalSpot
        } else {
            Variant::Vibrant
        }
    }
}

fn linear_channel(channel: u8) -> f64 {
    let value = f64::from(channel) / 255.0;
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

fn luminance(color: MaterialRgb) -> f64 {
    0.2126 * linear_channel(color.red)
        + 0.7152 * linear_channel(color.green)
        + 0.0722 * linear_channel(color.blue)
}

fn contrast_ratio(a: MaterialRgb, b: MaterialRgb) -> f64 {
    let a = luminance(a);
    let b = luminance(b);
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

fn scheme_is_legible(scheme: &DynamicScheme, is_dark: bool) -> bool {
    (luminance(scheme.surface()) < luminance(scheme.on_surface())) == is_dark
        && contrast_ratio(scheme.on_surface(), scheme.surface()) >= 4.0
        && contrast_ratio(scheme.on_background(), scheme.background()) >= 4.0
        && contrast_ratio(scheme.on_surface(), scheme.surface_container_highest()) >= 4.0
        && contrast_ratio(scheme.on_primary(), scheme.primary()) >= 4.0
        && contrast_ratio(scheme.on_primary_container(), scheme.primary_container()) >= 4.0
        && contrast_ratio(scheme.on_secondary_container(), scheme.secondary_container()) >= 4.0
        && contrast_ratio(scheme.on_surface_variant(), scheme.surface()) >= 2.5
        && contrast_ratio(scheme.primary(), scheme.surface()) >= 2.5
}

fn build_scheme(seed: MaterialRgb, variant: Variant, is_dark: bool) -> DynamicScheme {
    DynamicScheme::from_spec(
        Hct::new(seed),
        variant,
        is_dark,
        Some(0.0),
        Platform::Phone,
        SpecVersion::Spec2025,
    )
}

fn dynamic_scheme(seed: MaterialRgb, variant: Variant, is_dark: bool) -> DynamicScheme {
    let scheme = build_scheme(seed, variant, is_dark);
    if seed == DEFAULT_THEME_SEED || scheme_is_legible(&scheme, is_dark) {
        return scheme;
    }
    build_scheme(DEFAULT_THEME_SEED, variant, is_dark)
}

fn metrolist_pair(img: &image::RgbaImage, is_dark: bool) -> Pair {
    let seed = select_artwork_seed(img);
    let scheme = dynamic_scheme(seed, artwork_palette_style(seed), is_dark);
    let primary = MaterialDynamicColors::primary().get_rgb(&scheme);
    let second = if is_dark || matches!(scheme.variant, Variant::Monochrome) {
        MaterialDynamicColors::primary_container().get_rgb(&scheme)
    } else {
        MaterialDynamicColors::on_primary_container().get_rgb(&scheme)
    };
    let a = (primary.red, primary.green, primary.blue);
    let b = (second.red, second.green, second.blue);
    if lum(a) <= lum(b) {
        (a, b)
    } else {
        (b, a)
    }
}

fn extract_art(url: &str, is_dark: bool) -> Extract {
    let Some(path) = resolve_art(url) else {
        return Extract::Failed;
    };
    let Ok(bytes) = std::fs::read(&path) else {
        return Extract::Failed;
    };
    let img = match decode_rgba(&bytes) {
        Some(img) => img,
        None => {
            if url.starts_with("http://") || url.starts_with("https://") {
                let _ = std::fs::remove_file(&path);
            }
            return Extract::Failed;
        }
    };
    Extract::Pair(metrolist_pair(&img, is_dark))
}

fn lum(c: Rgb) -> f32 {
    let (r, g, b) = (c.0 as f32, c.1 as f32, c.2 as f32);
    r * 0.299 + g * 0.587 + b * 0.114
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: u32, h: u32, c: Rgb) -> image::RgbaImage {
        let mut img = image::RgbaImage::new(w, h);
        for y in 0..h {
            for x in 0..w {
                img.put_pixel(x, y, image::Rgba([c.0, c.1, c.2, 255]));
            }
        }
        img
    }

    #[test]
    fn vivid_magenta_cover_matches_metrolist_pink_scheme() {
        let img = solid(32, 32, (0xff, 0x00, 0x92));
        let seed = select_artwork_seed(&img);
        assert_eq!((seed.red, seed.green, seed.blue), (0xff, 0x00, 0x92));
        assert_eq!(artwork_palette_style(seed), Variant::Vibrant);
        let got = metrolist_pair(&img, true);
        assert_eq!(got, ((0xff, 0x6e, 0xa9), (0xff, 0x88, 0xb5)));
        assert!(lum(got.0) <= lum(got.1));
    }

    #[test]
    fn light_terminal_scheme_keeps_accent_pair_dark_enough_to_see() {
        let img = solid(32, 32, (0xff, 0x00, 0x92));
        let got = metrolist_pair(&img, false);
        assert_ne!(got.0, got.1);
        assert!(lum(got.0) <= lum(got.1));
        assert!(lum(got.1) < 180.0, "light scheme must stay dark on white: {:?}", got);
    }

    #[test]
    fn artwork_sampling_matches_coil_exact_fit() {
        let img = solid(3, 1, (200, 100, 50));
        let sampled = artwork_sample(&img);
        assert_eq!((sampled.width(), sampled.height()), (128, 42));
        let big = solid(100, 100, (10, 20, 30));
        let sampled = artwork_sample(&big);
        assert_eq!((sampled.width(), sampled.height()), (128, 128));
        assert_eq!(sampled.get_pixel(127, 127).0, [10, 20, 30, 255]);
    }

    #[test]
    fn artwork_sampling_matches_skia_nearest() {
        let mut img = image::RgbaImage::new(256, 256);
        for y in 0..256 {
            for x in 0..256 {
                img.put_pixel(x, y, image::Rgba([x as u8, y as u8, 0, 255]));
            }
        }
        let sampled = artwork_sample(&img);
        assert_eq!(sampled.get_pixel(0, 0).0, [0, 0, 0, 255]);
        assert_eq!(sampled.get_pixel(1, 0).0, [2, 0, 0, 255]);
        assert_eq!(sampled.get_pixel(0, 1).0, [0, 2, 0, 255]);
        let wide = image::RgbaImage::from_fn(300, 200, |x, y| {
            image::Rgba([x as u8, y as u8, 0, 255])
        });
        let sampled = artwork_sample(&wide);
        assert_eq!((sampled.width(), sampled.height()), (128, 85));
        assert_eq!(sampled.get_pixel(0, 0).0, [1, 1, 0, 255]);
    }

    #[test]
    fn jpeg_decode_matches_libjpeg_turbo() {
        let img = solid(16, 16, (200, 80, 30));
        let mut bytes = Vec::new();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 87);
        encoder.encode_image(&img).unwrap();
        let decoded = decode_rgba(&bytes).unwrap();
        let reference = turbojpeg::decompress(&bytes, turbojpeg::PixelFormat::RGBA).unwrap();
        let mut pixels = Vec::new();
        for row in reference.pixels.chunks_exact(reference.pitch) {
            pixels.extend_from_slice(&row[..reference.width * 4]);
        }
        assert_eq!(decoded.as_raw(), &pixels);
    }

    #[test]
    fn grayscale_cover_gets_metrolist_monochrome_pair() {
        let img = solid(16, 16, (128, 128, 128));
        assert_eq!(select_artwork_seed(&img), ARTWORK_FALLBACK_SEED);
        assert_eq!(
            artwork_palette_style(ARTWORK_FALLBACK_SEED),
            Variant::Monochrome
        );
        let got = metrolist_pair(&img, true);
        assert_eq!(got, ((0xd4, 0xd4, 0xd4), (0xff, 0xff, 0xff)));
        assert!(lum(got.0) < lum(got.1));
    }

    #[test]
    fn grayscale_cover_on_light_terminal_gets_visible_dark_gray_pair() {
        let img = solid(16, 16, (128, 128, 128));
        let got = metrolist_pair(&img, false);
        assert_eq!(got.0, (got.0 .0, got.0 .0, got.0 .0));
        assert_eq!(got.1, (got.1 .0, got.1 .0, got.1 .0));
        assert!(lum(got.0) < lum(got.1));
        assert!(lum(got.1) < 180.0, "gray ramp must be visible on white: {:?}", got);
    }

    #[test]
    fn sparse_color_noise_stays_monochrome() {
        let mut img = solid(16, 16, (240, 240, 240));
        for y in 0..5 {
            img.put_pixel(0, y, image::Rgba([20, 20, 20, 255]));
        }
        img.put_pixel(1, 0, image::Rgba([20, 60, 140, 255]));
        let got = metrolist_pair(&img, true);
        assert_eq!(got.0, (got.0 .0, got.0 .0, got.0 .0));
        assert_eq!(got.1, (got.1 .0, got.1 .0, got.1 .0));
    }

    #[test]
    fn transparent_cover_uses_metrolist_fallback_pair() {
        let img = image::RgbaImage::new(16, 16);
        assert_eq!(select_artwork_seed(&img), ARTWORK_FALLBACK_SEED);
        let got = metrolist_pair(&img, true);
        assert_eq!(got, ((0xd4, 0xd4, 0xd4), (0xff, 0xff, 0xff)));
    }

    #[test]
    fn artwork_color_source_url_matches_metrolist() {
        assert_eq!(
            artwork_color_source_url("https://yt3.googleusercontent.com/X9Pkh9mzQ-wS7FhnzdrN9Ayuk6uPRZyyyvipVcZqCDDp1FzAxs5bK2PBpHnDM6VovBx1Jhl1Z_IeYLg=w544-h544-l90-rj"),
            "https://yt3.googleusercontent.com/X9Pkh9mzQ-wS7FhnzdrN9Ayuk6uPRZyyyvipVcZqCDDp1FzAxs5bK2PBpHnDM6VovBx1Jhl1Z_IeYLg=s256-l90-rj"
        );
        assert_eq!(
            artwork_color_source_url("https://yt3.googleusercontent.com/abc=s256-l90-rj"),
            "https://yt3.googleusercontent.com/abc=s256-l90-rj"
        );
        assert_eq!(
            artwork_color_source_url("https://yt3.googleusercontent.com/abc=w544-h544"),
            "https://yt3.googleusercontent.com/abc=s256"
        );
        assert_eq!(
            artwork_color_source_url("https://yt3.googleusercontent.com/abc=w544-h544-s-rj"),
            "https://yt3.googleusercontent.com/abc=w256-h256-s-rj"
        );
        assert_eq!(
            artwork_color_source_url("https://yt3.googleusercontent.com/abc?x=1#f"),
            "https://yt3.googleusercontent.com/abc=s256?x=1#f"
        );
        assert_eq!(
            artwork_color_source_url("https://i.ytimg.com/vi/abc/hqdefault.jpg?sqp=x"),
            "https://i.ytimg.com/vi/abc/mqdefault.jpg"
        );
        assert_eq!(
            artwork_color_source_url("https://i.ytimg.com/vi_webp/abc/maxresdefault.webp#f"),
            "https://i.ytimg.com/vi_webp/abc/mqdefault.webp#f"
        );
        assert_eq!(
            artwork_color_source_url("https://example.com/a=w544-h544-l90-rj"),
            "https://example.com/a=w544-h544-l90-rj"
        );
    }

    #[test]
    fn file_urls_decode_percent_escapes() {
        assert_eq!(percent_decode("a%20b%2Fc"), "a b/c");
        assert_eq!(local_art("file:///definitely-not-real%20cover.png"), None);
    }

    #[test]
    fn local_art_ignores_uri_query_and_fragment() {
        let dir = std::env::temp_dir().join(format!("sharkvis-cover-url-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cover space.png");
        std::fs::write(&path, b"x").unwrap();
        let url = format!(
            "file://{}?v=1#frag",
            path.to_string_lossy().replace(' ', "%20")
        );
        assert_eq!(local_art(&url), Some(path));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn cover_worker_extracts_via_thread() {
        let dir = std::env::temp_dir().join("sharkvis-cover-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pair.png");
        let mut buf = image::RgbaImage::new(20, 20);
        for y in 0..20 {
            for x in 0..20 {
                let c = if x < 10 { (204, 0, 0) } else { (0, 144, 204) };
                buf.put_pixel(x, y, image::Rgba([c.0, c.1, c.2, 255]));
            }
        }
        buf.save(&path).unwrap();
        let url = path.to_str().unwrap().to_string();

        let mut w = CoverWorker::new(true);
        w.set_target("k", &url);
        let mut done = false;
        for _ in 0..300 {
            if w.poll() {
                done = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(done, "worker should deliver a pair for a vivid cover");
        let pair = w.pair().unwrap();
        assert_ne!(pair.0, pair.1);
        assert!(lum(pair.0) <= lum(pair.1));

        w.set_target("k", "");
        assert!(w.pair().is_none());
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn cover_worker_retries_failed_art() {
        let url = "/definitely-not-real/sharkvis-cover.jpg";
        let mut w = CoverWorker::new(true);
        w.set_target("k", url);
        let mut failed = false;
        for _ in 0..300 {
            if w.poll() {
                break;
            }
            if w.pending.is_none() {
                failed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(failed, "a missing cover should fail without a pair");
        assert!(w.last.is_none());
        assert!(w.retry_at.is_some(), "failed art must schedule a retry");

        w.set_target("k", url);
        assert!(w.pending.is_none(), "no hot-loop retry before the delay");

        w.retry_at = Some(Instant::now() - Duration::from_millis(1));
        w.set_target("k", url);
        assert!(w.pending.is_some(), "art is retried after the delay");
    }

    #[test]
    fn retries_new_art_after_a_previous_cover_succeeded() {
        let dir = std::env::temp_dir().join(format!("sharkvis-cover-retry-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let make = |name: &str, c: Rgb| {
            let path = dir.join(name);
            let mut buf = image::RgbaImage::new(16, 16);
            for y in 0..16 {
                for x in 0..16 {
                    let px = if x < 8 {
                        c
                    } else {
                        (255 - c.0, 255 - c.1, 255 - c.2)
                    };
                    buf.put_pixel(x, y, image::Rgba([px.0, px.1, px.2, 255]));
                }
            }
            buf.save(&path).unwrap();
            path
        };
        let first = make("first.png", (204, 0, 0));
        let late = dir.join("late.png");

        let mut w = CoverWorker::new(true);
        w.set_target("first", first.to_str().unwrap());
        let mut done = false;
        for _ in 0..300 {
            if w.poll() {
                done = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(done, "the first cover should load");
        let old = w.pair();
        assert!(old.is_some());

        w.set_target("second", late.to_str().unwrap());
        for _ in 0..300 {
            w.poll();
            if w.pending.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(w.last.is_some(), "the old pair is kept while retrying");
        assert!(w.retry_at.is_some(), "the missing art must be retried");

        make("late.png", (0, 90, 204));
        w.retry_at = Some(Instant::now() - Duration::from_millis(1));
        w.set_target("second", late.to_str().unwrap());
        assert!(w.pending.is_some(), "a new track retries after a success");

        let mut done = false;
        for _ in 0..300 {
            if w.poll() {
                done = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(done, "the late cover should load on retry");
        assert!(w.pair().is_some());
        assert_ne!(w.pair(), old, "the new cover replaces the old pair");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn black_and_white_cover_replaces_the_old_pair() {
        let dir =
            std::env::temp_dir().join(format!("sharkvis-cover-gray-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let make = |name: &str, a: Rgb, b: Rgb| {
            let path = dir.join(name);
            let mut buf = image::RgbaImage::new(16, 16);
            for y in 0..16 {
                for x in 0..16 {
                    let c = if x < 8 { a } else { b };
                    buf.put_pixel(x, y, image::Rgba([c.0, c.1, c.2, 255]));
                }
            }
            buf.save(&path).unwrap();
            path
        };
        let color = make("color.png", (204, 0, 0), (0, 80, 204));
        let gray = make("gray.png", (8, 8, 8), (248, 248, 248));

        let mut w = CoverWorker::new(true);
        w.set_target("color", color.to_str().unwrap());
        let mut old = None;
        for _ in 0..300 {
            if w.poll() {
                old = w.pair();
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(old.is_some(), "the colored cover should load");

        w.set_target("gray", gray.to_str().unwrap());
        let mut got = None;
        for _ in 0..300 {
            w.poll();
            if w.last_target == Some(("gray".to_string(), gray.to_string_lossy().into_owned())) {
                got = w.pair();
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let got = got.expect("the gray cover should replace the old pair");
        assert_ne!(Some(got), old);
        assert_eq!(got.0, (got.0 .0, got.0 .0, got.0 .0));
        assert_eq!(got.1, (got.1 .0, got.1 .0, got.1 .0));
        assert!(lum(got.0) < lum(got.1));
        std::fs::remove_dir_all(&dir).ok();
    }
}
