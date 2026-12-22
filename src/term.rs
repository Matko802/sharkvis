use std::os::fd::RawFd;
use std::time::{Duration, Instant};

pub fn term_cell_aspect(fd: RawFd) -> f64 {
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    if unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) } != 0
        || ws.ws_row == 0
        || ws.ws_col == 0
        || ws.ws_xpixel == 0
        || ws.ws_ypixel == 0
    {
        return 2.0;
    }
    let cw = ws.ws_xpixel as f64 / ws.ws_col as f64;
    let ch = ws.ws_ypixel as f64 / ws.ws_row as f64;
    if !(cw > 0.0) || !(ch > 0.0) {
        return 2.0;
    }
    (ch / cw).clamp(0.5, 3.0)
}

pub fn term_bg_is_dark() -> bool {
    if let Some(rgb) = query_bg_rgb() {
        return rgb_is_dark(rgb);
    }
    if let Some(rgb) = env_bg_rgb() {
        return rgb_is_dark(rgb);
    }
    true
}

fn query_bg_rgb() -> Option<(u8, u8, u8)> {
    unsafe {
        if libc::isatty(0) != 1 || libc::isatty(1) != 1 {
            return None;
        }
        let mut orig: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(0, &mut orig) != 0 {
            return None;
        }
        let mut raw = orig;
        raw.c_lflag &= !(libc::ICANON | libc::ECHO);
        raw.c_iflag &= !(libc::IXON | libc::ICRNL);
        raw.c_cc[libc::VMIN] = 0;
        raw.c_cc[libc::VTIME] = 0;
        if libc::tcsetattr(0, libc::TCSANOW, &raw) != 0 {
            return None;
        }
        let query = b"\x1b]11;?\x07";
        let _ = libc::write(1, query.as_ptr() as *const libc::c_void, query.len());
        let deadline = Instant::now() + Duration::from_millis(120);
        let mut buf: Vec<u8> = Vec::new();
        let mut found = None;
        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let ms = remaining.as_millis().min(20) as i32;
            let mut pfd = libc::pollfd {
                fd: 0,
                events: libc::POLLIN,
                revents: 0,
            };
            let r = libc::poll(&mut pfd, 1, ms);
            if r > 0 && (pfd.revents & libc::POLLIN) != 0 {
                let mut tmp = [0u8; 64];
                let n = libc::read(0, tmp.as_mut_ptr() as *mut libc::c_void, tmp.len());
                if n > 0 {
                    buf.extend_from_slice(&tmp[..n as usize]);
                    if let Some(rgb) = parse_osc11_response(&buf) {
                        found = Some(rgb);
                        break;
                    }
                }
            }
            if response_done(&buf) {
                found = parse_osc11_response(&buf);
                break;
            }
        }
        libc::tcsetattr(0, libc::TCSANOW, &orig);
        found
    }
}

fn env_bg_rgb() -> Option<(u8, u8, u8)> {
    let v = std::env::var("COLORFGBG").ok()?;
    let bg = v.rsplit(';').next()?.trim().parse::<u32>().ok()?;
    Some(crate::palette::pal_index_rgb((bg & 0x0f) as u8))
}

fn response_done(bytes: &[u8]) -> bool {
    if bytes.contains(&0x07) {
        return true;
    }
    bytes.windows(2).any(|w| w == b"\x1b\\")
}

fn parse_osc11_response(bytes: &[u8]) -> Option<(u8, u8, u8)> {
    let mut i = 0;
    while i + 4 < bytes.len() {
        if bytes[i] == 0x1b
            && bytes[i + 1] == b']'
            && bytes[i + 2] == b'1'
            && bytes[i + 3] == b'1'
            && bytes[i + 4] == b';'
        {
            let start = i + 5;
            let mut end = start;
            while end < bytes.len() {
                if bytes[end] == 0x07 {
                    break;
                }
                if bytes[end] == 0x1b && end + 1 < bytes.len() && bytes[end + 1] == b'\\' {
                    break;
                }
                end += 1;
            }
            if end >= bytes.len() {
                return None;
            }
            let s = std::str::from_utf8(&bytes[start..end]).ok()?;
            return parse_color_reply(s.trim());
        }
        i += 1;
    }
    None
}

fn parse_color_reply(s: &str) -> Option<(u8, u8, u8)> {
    if let Some(hex) = s.strip_prefix('#') {
        let digits = hex.len();
        if digits != 6 && digits != 3 && digits != 12 {
            return None;
        }
        let step = digits / 3;
        let chan = |i: usize| -> Option<u8> {
            let part = &hex[i * step..(i + 1) * step];
            let v = u32::from_str_radix(part, 16).ok()?;
            let max = (1u32 << (4 * step as u32)) - 1;
            Some(((v * 255 + max / 2) / max) as u8)
        };
        return Some((chan(0)?, chan(1)?, chan(2)?));
    }
    let rest = s
        .strip_prefix("rgb:")
        .or_else(|| s.strip_prefix("rgba:"))?;
    let mut parts = rest.split('/');
    let mut comp = || -> Option<u8> {
        let p = parts.next()?.trim();
        if p.is_empty() || p.len() > 4 {
            return None;
        }
        let v = u32::from_str_radix(p, 16).ok()?;
        let max = (1u32 << (4 * p.len() as u32)) - 1;
        Some(((v * 255 + max / 2) / max) as u8)
    };
    Some((comp()?, comp()?, comp()?))
}

fn rgb_is_dark((r, g, b): (u8, u8, u8)) -> bool {
    let lum = 0.2126 * r as f64 + 0.7152 * g as f64 + 0.0722 * b as f64;
    lum < 128.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_aspect_defaults_without_pixels() {
        assert_eq!(term_cell_aspect(-1), 2.0);
    }

    #[test]
    fn osc11_reply_parses_rgb_and_hash_forms() {
        assert_eq!(
            parse_color_reply("rgb:ffff/ffff/ffff"),
            Some((255, 255, 255))
        );
        assert_eq!(parse_color_reply("rgb:0000/8080/ffff"), Some((0, 128, 255)));
        assert_eq!(parse_color_reply("rgb:f/0/8"), Some((255, 0, 136)));
        assert_eq!(
            parse_color_reply("rgba:eeee/dddd/cccc/ffff"),
            Some((238, 221, 204))
        );
        assert_eq!(parse_color_reply("#ffffff"), Some((255, 255, 255)));
        assert_eq!(parse_color_reply("#000"), Some((0, 0, 0)));
        assert_eq!(parse_color_reply("#112233"), Some((0x11, 0x22, 0x33)));
        assert_eq!(parse_color_reply("rgb:xyz/000/000"), None);
    }

    #[test]
    fn osc11_response_is_extracted_from_raw_bytes() {
        let bel = b"\x1b]11;rgb:ffff/ffff/ffff\x07";
        assert_eq!(parse_osc11_response(bel), Some((255, 255, 255)));
        let st = b"\x1b]11;rgb:1e1e/1e1e/1e1e\x1b\\";
        assert_eq!(parse_osc11_response(st), Some((0x1e, 0x1e, 0x1e)));
        let split = b"\x1b]11;rgb:ffff/ffff/";
        assert_eq!(parse_osc11_response(split), None);
        assert!(!response_done(split));
        assert!(response_done(bel));
        assert!(response_done(st));
    }

    #[test]
    fn background_brightness_classification() {
        assert!(rgb_is_dark((0x1e, 0x1e, 0x1e)));
        assert!(rgb_is_dark((0x28, 0x28, 0x28)));
        assert!(!rgb_is_dark((0xff, 0xff, 0xff)));
        assert!(!rgb_is_dark((0xfd, 0xf9, 0xf3)));
    }
}
