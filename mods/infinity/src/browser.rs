//! Opens a page in the player's browser, for a sign-in they asked for. Adapted from the Infinity SDK's
//! `infinity-netplay` (MIT, Copyright (c) anarqz).

/// With this set to 1 no browser is opened: the page's address is on the screen anyway.
const NO_BROWSER: &str = "NPLN_NO_BROWSER";

/// Only a page: never a file or a program.
fn good(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

pub fn open(url: &str) {
    if good(url) && std::env::var(NO_BROWSER).as_deref() != Ok("1") {
        start(url);
    }
}

#[cfg(windows)]
fn start(url: &str) {
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            window: *mut c_void,
            what: *const u16,
            file: *const u16,
            arguments: *const u16,
            folder: *const u16,
            show: i32,
        ) -> *mut c_void;
    }
    let wide = |t: &str| t.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (what, url) = (wide("open"), wide(url));
    // SAFETY: texts that end and live until it returns; the rest may be null. 1: a normal window.
    unsafe { ShellExecuteW(null_mut(), what.as_ptr(), url.as_ptr(), null(), null(), 1) };
}

#[cfg(not(windows))]
fn start(url: &str) {
    use std::process::{Command, Stdio};
    let quiet = Stdio::null;
    if let Ok(mut c) = Command::new("xdg-open").arg(url).stdin(quiet()).stdout(quiet()).stderr(quiet()).spawn() {
        std::thread::spawn(move || c.wait());
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_pages_are_opened() {
        assert!(super::good("https://id.example.net/link"));
        for bad in ["C:\\Windows\\notepad.exe", "file:///etc/passwd", "", "steam://run/1"] {
            assert!(!super::good(bad), "{bad}");
        }
    }
}
