use std::os::fd::RawFd;
use std::sync::atomic::{AtomicBool, Ordering};

pub const KEY_NONE: i32 = -1;
pub const KEY_ESC: i32 = 0x1b;
pub const KEY_UP: i32 = 0x1001;
pub const KEY_DOWN: i32 = 0x1002;
pub const KEY_LEFT: i32 = 0x1003;
pub const KEY_RIGHT: i32 = 0x1004;
pub const KEY_ENTER: i32 = 0x1005;
pub const KEY_BACKSPACE: i32 = 0x1006;
pub const KEY_CHAR: i32 = 0x1007;

static mut SAVED: std::mem::MaybeUninit<libc::termios> = std::mem::MaybeUninit::uninit();
static HAVE_SAVED: AtomicBool = AtomicBool::new(false);

pub fn term_winsize(fd: RawFd, rows: &mut u32, cols: &mut u32) -> bool {
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    if unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) } != 0 || ws.ws_row == 0 || ws.ws_col == 0 {
        return false;
    }
    *rows = ws.ws_row as u32;
    *cols = ws.ws_col as u32;
    true
}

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

pub fn term_raw_enter(fd: RawFd) -> bool {
    if HAVE_SAVED.load(Ordering::Acquire) {
        return true;
    }
    let mut t: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(fd, &mut t) } != 0 {
        return false;
    }
    unsafe {
        std::ptr::addr_of_mut!(SAVED).cast::<libc::termios>().write(t);
    }
    HAVE_SAVED.store(true, Ordering::Release);
    t.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG);
    t.c_iflag &= !(libc::IXON | libc::ICRNL);
    t.c_cc[libc::VMIN] = 0;
    t.c_cc[libc::VTIME] = 0;
    unsafe { libc::tcsetattr(fd, libc::TCSANOW, &t) == 0 }
}

pub fn term_raw_restore(fd: RawFd) {
    if HAVE_SAVED.swap(false, Ordering::SeqCst) {
        unsafe {
            let p = std::ptr::addr_of!(SAVED).cast::<libc::termios>();
            libc::tcsetattr(fd, libc::TCSANOW, p);
        }
    }
}

pub fn term_mouse_enter() {
    unsafe {
        libc::write(1, b"\x1b[?1000h\x1b[?1006h".as_ptr() as *const libc::c_void, 16);
    }
}

pub fn term_mouse_leave() {
    unsafe {
        libc::write(1, b"\x1b[?1000l\x1b[?1006l".as_ptr() as *const libc::c_void, 16);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_aspect_defaults_without_pixels() {
        assert_eq!(term_cell_aspect(-1), 2.0);
    }
}
