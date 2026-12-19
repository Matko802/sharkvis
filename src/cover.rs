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
    pub fn new() -> CoverWorker {
        let (tx, job_rx): (Sender<(String, String)>, Receiver<(String, String)>) = mpsc::channel();
        let (res_tx, rx): (
            Sender<(String, String, Extract)>,
            Receiver<(String, String, Extract)>,
        ) = mpsc::channel();
        std::thread::spawn(move || {
            for (key, url) in job_rx {
                let pair = extract_art(&url);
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
        Self::new()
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

fn resolve_art(url: &str) -> Option<PathBuf> {
    if url.starts_with("http://") || url.starts_with("https://") {
        remote_art(url)
    } else {
        local_art(url)
    }
}

fn select_artwork_seed(img: &image::RgbaImage) -> MaterialRgb {
    let w = img.width() as usize;
    let h = img.height() as usize;
    if w == 0 || h == 0 {
        return ARTWORK_FALLBACK_SEED;
    }
    let sample_w = w.min(128);
    let sample_h = h.min(128);
    let mut colors = indexmap::IndexMap::with_hasher(Default::default());
    for sy in 0..sample_h {
        let y = (sy * h / sample_h) as u32;
        for sx in 0..sample_w {
            let x = (sx * w / sample_w) as u32;
            let px = img.get_pixel(x, y).0;
            if px[3] < 128 {
                continue;
            }
            let rgb = MaterialRgb::new(px[0], px[1], px[2]);
            *colors.entry(rgb).or_insert(0u32) += 1;
        }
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

fn metrolist_pair(img: &image::RgbaImage) -> Pair {
    let seed = select_artwork_seed(img);
    let scheme = DynamicScheme::from_spec(
        Hct::new(seed),
        artwork_palette_style(seed),
        true,
        Some(0.0),
        Platform::Phone,
        SpecVersion::Spec2025,
    );
    let primary = MaterialDynamicColors::primary().get_rgb(&scheme);
    let container = MaterialDynamicColors::primary_container().get_rgb(&scheme);
    let a = (primary.red, primary.green, primary.blue);
    let b = (container.red, container.green, container.blue);
    if lum(a) <= lum(b) {
        (a, b)
    } else {
        (b, a)
    }
}

fn extract_art(url: &str) -> Extract {
    let Some(path) = resolve_art(url) else {
        return Extract::Failed;
    };
    let Ok(bytes) = std::fs::read(&path) else {
        return Extract::Failed;
    };
    let img = match image::load_from_memory(&bytes) {
        Ok(img) => img,
        Err(_) => {
            if url.starts_with("http://") || url.starts_with("https://") {
                let _ = std::fs::remove_file(&path);
            }
            return Extract::Failed;
        }
    };
    let img = img.to_rgba8();
    Extract::Pair(metrolist_pair(&img))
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
        let got = metrolist_pair(&img);
        assert_eq!(got, ((0xff, 0x6e, 0xa9), (0xff, 0x88, 0xb5)));
        assert!(lum(got.0) <= lum(got.1));
    }

    #[test]
    fn grayscale_cover_gets_metrolist_monochrome_pair() {
        let img = solid(16, 16, (128, 128, 128));
        assert_eq!(select_artwork_seed(&img), ARTWORK_FALLBACK_SEED);
        assert_eq!(
            artwork_palette_style(ARTWORK_FALLBACK_SEED),
            Variant::Monochrome
        );
        let got = metrolist_pair(&img);
        assert_eq!(got, ((0xd4, 0xd4, 0xd4), (0xff, 0xff, 0xff)));
        assert!(lum(got.0) < lum(got.1));
    }

    #[test]
    fn sparse_color_noise_stays_monochrome() {
        let mut img = solid(16, 16, (240, 240, 240));
        for y in 0..5 {
            img.put_pixel(0, y, image::Rgba([20, 20, 20, 255]));
        }
        img.put_pixel(1, 0, image::Rgba([20, 60, 140, 255]));
        let got = metrolist_pair(&img);
        assert_eq!(got.0, (got.0 .0, got.0 .0, got.0 .0));
        assert_eq!(got.1, (got.1 .0, got.1 .0, got.1 .0));
    }

    #[test]
    fn transparent_cover_uses_metrolist_fallback_pair() {
        let img = image::RgbaImage::new(16, 16);
        assert_eq!(select_artwork_seed(&img), ARTWORK_FALLBACK_SEED);
        let got = metrolist_pair(&img);
        assert_eq!(got, ((0xd4, 0xd4, 0xd4), (0xff, 0xff, 0xff)));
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

        let mut w = CoverWorker::new();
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
        let mut w = CoverWorker::new();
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

        let mut w = CoverWorker::new();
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

        let mut w = CoverWorker::new();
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
