//! Terminal control: raw mode, window size, stdin polling and reads over
//! libc termios on Unix and kernel32 Virtual Terminal console APIs on Windows.

use std::io;
use std::time::Duration;

#[cfg(unix)]
use std::os::unix::io::RawFd;

#[cfg(unix)]
pub fn is_terminal(fd: RawFd) -> bool {
    unsafe { libc::isatty(fd) == 1 }
}

#[cfg(unix)]
pub fn size(fd: RawFd, default_w: usize, default_h: usize) -> (usize, usize) {
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    let ok = unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) } == 0;
    if ok && ws.ws_col > 0 && ws.ws_row > 0 {
        (ws.ws_col as usize, ws.ws_row as usize)
    } else {
        (default_w, default_h)
    }
}

#[cfg(unix)]
pub struct RawMode {
    fd: RawFd,
    saved: libc::termios,
}

#[cfg(unix)]
impl RawMode {
    pub fn enter(fd: RawFd) -> io::Result<RawMode> {
        let mut saved: libc::termios = unsafe { std::mem::zeroed() };
        if unsafe { libc::tcgetattr(fd, &mut saved) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let mut raw = saved;
        unsafe { libc::cfmakeraw(&mut raw) };
        if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &raw) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(RawMode { fd, saved })
    }
}

#[cfg(unix)]
impl Drop for RawMode {
    fn drop(&mut self) {
        unsafe {
            libc::tcsetattr(self.fd, libc::TCSANOW, &self.saved);
        }
    }
}

/// Wait until stdin has a byte or the timeout passes; true when readable.
#[cfg(unix)]
pub fn wait_readable(fd: RawFd, timeout: Duration) -> bool {
    let mut pfd = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    let ms = timeout.as_millis().min(i32::MAX as u128) as i32;
    let n = unsafe { libc::poll(&mut pfd, 1, ms) };
    n > 0 && (pfd.revents & libc::POLLIN) != 0
}

#[cfg(unix)]
pub fn read_stdin(buf: &mut [u8]) -> isize {
    unsafe { libc::read(0, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) }
}

// ---------- Windows Console VT backend ----------

#[cfg(windows)]
mod win {
    use std::ffi::c_void;

    pub type Handle = *mut c_void;
    pub const STD_INPUT_HANDLE: u32 = (-10i32) as u32;
    pub const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;
    pub const INVALID_HANDLE_VALUE: Handle = (-1isize) as Handle;

    pub const ENABLE_PROCESSED_INPUT: u32 = 0x0001;
    pub const ENABLE_LINE_INPUT: u32 = 0x0002;
    pub const ENABLE_ECHO_INPUT: u32 = 0x0004;
    pub const ENABLE_VIRTUAL_TERMINAL_INPUT: u32 = 0x0200;

    pub const ENABLE_PROCESSED_OUTPUT: u32 = 0x0001;
    pub const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;

    pub const WAIT_OBJECT_0: u32 = 0;

    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    pub struct Coord {
        pub x: i16,
        pub y: i16,
    }

    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    pub struct SmallRect {
        pub left: i16,
        pub top: i16,
        pub right: i16,
        pub bottom: i16,
    }

    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    pub struct ConsoleScreenBufferInfo {
        pub size: Coord,
        pub cursor_position: Coord,
        pub attributes: u16,
        pub window: SmallRect,
        pub max_window_size: Coord,
    }

    #[link(name = "kernel32")]
    extern "system" {
        pub fn GetStdHandle(n_std_handle: u32) -> Handle;
        pub fn GetConsoleMode(h_console_handle: Handle, lp_mode: *mut u32) -> i32;
        pub fn SetConsoleMode(h_console_handle: Handle, dw_mode: u32) -> i32;
        pub fn GetConsoleScreenBufferInfo(
            h_console_output: Handle,
            lp_info: *mut ConsoleScreenBufferInfo,
        ) -> i32;
        pub fn WaitForSingleObject(h_handle: Handle, dw_milliseconds: u32) -> u32;
        pub fn ReadFile(
            h_file: Handle,
            lp_buffer: *mut c_void,
            n_number_of_bytes_to_read: u32,
            lp_number_of_bytes_read: *mut u32,
            lp_overlapped: *mut c_void,
        ) -> i32;
    }
}

#[cfg(windows)]
pub fn is_terminal(fd: i32) -> bool {
    let h = unsafe {
        win::GetStdHandle(if fd == 0 {
            win::STD_INPUT_HANDLE
        } else {
            win::STD_OUTPUT_HANDLE
        })
    };
    if h.is_null() || h == win::INVALID_HANDLE_VALUE {
        return false;
    }
    let mut mode = 0u32;
    unsafe { win::GetConsoleMode(h, &mut mode) != 0 }
}

#[cfg(windows)]
pub fn size(_fd: i32, default_w: usize, default_h: usize) -> (usize, usize) {
    let h = unsafe { win::GetStdHandle(win::STD_OUTPUT_HANDLE) };
    if h.is_null() || h == win::INVALID_HANDLE_VALUE {
        return (default_w, default_h);
    }
    let mut info = win::ConsoleScreenBufferInfo::default();
    if unsafe { win::GetConsoleScreenBufferInfo(h, &mut info) } != 0 {
        let cols = (info.window.right - info.window.left + 1) as isize;
        let rows = (info.window.bottom - info.window.top + 1) as isize;
        if cols > 0 && rows > 0 {
            return (cols as usize, rows as usize);
        }
    }
    (default_w, default_h)
}

#[cfg(windows)]
pub struct RawMode {
    in_h: win::Handle,
    out_h: win::Handle,
    saved_in: u32,
    saved_out: u32,
}

#[cfg(windows)]
impl RawMode {
    pub fn enter(_fd: i32) -> io::Result<RawMode> {
        let in_h = unsafe { win::GetStdHandle(win::STD_INPUT_HANDLE) };
        let out_h = unsafe { win::GetStdHandle(win::STD_OUTPUT_HANDLE) };
        let mut saved_in = 0u32;
        let mut saved_out = 0u32;
        if unsafe { win::GetConsoleMode(in_h, &mut saved_in) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if unsafe { win::GetConsoleMode(out_h, &mut saved_out) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let raw_in = (saved_in
            & !(win::ENABLE_LINE_INPUT | win::ENABLE_ECHO_INPUT | win::ENABLE_PROCESSED_INPUT))
            | win::ENABLE_VIRTUAL_TERMINAL_INPUT;
        let raw_out =
            saved_out | win::ENABLE_PROCESSED_OUTPUT | win::ENABLE_VIRTUAL_TERMINAL_PROCESSING;
        if unsafe { win::SetConsoleMode(in_h, raw_in) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let _ = unsafe { win::SetConsoleMode(out_h, raw_out) };
        Ok(RawMode {
            in_h,
            out_h,
            saved_in,
            saved_out,
        })
    }
}

#[cfg(windows)]
impl Drop for RawMode {
    fn drop(&mut self) {
        unsafe {
            win::SetConsoleMode(self.in_h, self.saved_in);
            win::SetConsoleMode(self.out_h, self.saved_out);
        }
    }
}

#[cfg(windows)]
pub fn wait_readable(_fd: i32, timeout: Duration) -> bool {
    let h = unsafe { win::GetStdHandle(win::STD_INPUT_HANDLE) };
    if h.is_null() || h == win::INVALID_HANDLE_VALUE {
        std::thread::sleep(timeout);
        return false;
    }
    let ms = timeout.as_millis().min(u32::MAX as u128) as u32;
    unsafe { win::WaitForSingleObject(h, ms) == win::WAIT_OBJECT_0 }
}

#[cfg(windows)]
pub fn read_stdin(buf: &mut [u8]) -> isize {
    let h = unsafe { win::GetStdHandle(win::STD_INPUT_HANDLE) };
    let mut got = 0u32;
    let ok = unsafe {
        win::ReadFile(
            h,
            buf.as_mut_ptr() as *mut std::ffi::c_void,
            buf.len().min(u32::MAX as usize) as u32,
            &mut got,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        -1
    } else {
        got as isize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_falls_back_for_pipes() {
        let (w, h) = size(-1, 80, 24);
        assert!(w > 0 && h > 0);
    }
}
