//! One small HTTPS GET through Windows' own client (WinHTTP: the system's proxy settings and
//! certificates). Only for what the user asked for (ADR-031, ADR-034). It blocks: call it on a worker.
//!
//! What goes out is the host, the path, the headers given and the user agent "Aroot": no cookies, no sign-in, no
//! referrer. Nothing goes out while a listed game runs, whoever asks. Redirects are not followed, so nothing is ever sent to another host.

use std::time::{Duration, Instant};

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::GetLastError;
use windows::Win32::Networking::WinHttp::*;

use crate::config::Config;
use crate::system::sysinfo;

/// Waiting for one step (name, connection, sending, the next part of the answer) at most.
const STEP_MS: i32 = 10_000;
/// The whole answer has to be in after this.
const ALL: Duration = Duration::from_secs(25);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// No answer (offline, no such host, no secure connection, too slow): WinHTTP's code.
    Net(u32),
    /// An answer other than 200.
    Status(u32),
    /// More than was allowed.
    TooBig,
    /// A listed game runs (or that can't be ruled out): nothing was sent.
    Game,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::Net(e) => write!(f, "no answer ({e})"),
            Error::Status(s) => write!(f, "status {s}"),
            Error::TooBig => write!(f, "the answer is too big"),
            Error::Game => write!(f, "not sent: a game runs"),
        }
    }
}

/// A WinHTTP handle, closed when it goes.
struct Handle(*mut core::ffi::c_void);

impl Handle {
    fn new(h: *mut core::ffi::c_void) -> Result<Handle, Error> {
        if h.is_null() {
            Err(last())
        } else {
            Ok(Handle(h))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

fn last() -> Error {
    Error::Net(unsafe { GetLastError() }.0)
}

/// A listed game runs, in front or not. Names from a process snapshot, no handles.
fn game_runs() -> bool {
    if sysinfo::game_running() {
        return true;
    }
    let Some(games) = Config::read_games() else { return true };
    let mut found = false;
    let read = sysinfo::each_process(|_, _, exe| found = found || games.contains(&exe.to_lowercase()));
    found || !read
}

/// `https://{host}{path}`: the body, `max` bytes at most.
pub fn get(host: &str, path: &str, max: usize) -> Result<Vec<u8>, Error> {
    get_with(host, path, "", max)
}

/// `get` with request headers, each ending in `\r\n`.
pub fn get_with(host: &str, path: &str, headers: &str, max: usize) -> Result<Vec<u8>, Error> {
    if game_runs() {
        return Err(Error::Game);
    }
    let headers: Vec<u16> = headers.encode_utf16().collect();
    let start = Instant::now();
    unsafe {
        let session = Handle::new(WinHttpOpen(w!("Aroot"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0))?;
        WinHttpSetTimeouts(session.0, STEP_MS, STEP_MS, STEP_MS, STEP_MS).map_err(|_| last())?;
        let connection = Handle::new(WinHttpConnect(session.0, &HSTRING::from(host), INTERNET_DEFAULT_HTTPS_PORT, 0))?;
        let request = Handle::new(WinHttpOpenRequest(connection.0, w!("GET"), &HSTRING::from(path), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), WINHTTP_FLAG_SECURE))?;
        let off = WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_AUTHENTICATION;
        WinHttpSetOption(Some(request.0), WINHTTP_OPTION_DISABLE_FEATURE, Some(&off.to_ne_bytes())).map_err(|_| last())?;
        WinHttpSendRequest(request.0, (!headers.is_empty()).then_some(&headers[..]), None, 0, 0, 0).map_err(|_| last())?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut()).map_err(|_| last())?;
        let (mut status, mut len) = (0u32, 4u32);
        WinHttpQueryHeaders(request.0, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, PCWSTR::null(), Some(&mut status as *mut u32 as *mut _), &mut len, std::ptr::null_mut()).map_err(|_| last())?;
        if status != 200 {
            return Err(Error::Status(status));
        }
        let mut body = Vec::new();
        let mut part = [0u8; 8192];
        loop {
            let mut n = 0u32;
            WinHttpReadData(request.0, part.as_mut_ptr() as *mut _, part.len() as u32, &mut n).map_err(|_| last())?;
            if n == 0 {
                return Ok(body);
            }
            if body.len() + n as usize > max {
                return Err(Error::TooBig);
            }
            body.extend_from_slice(&part[..n as usize]);
            if start.elapsed() > ALL {
                return Err(Error::Net(ERROR_WINHTTP_TIMEOUT));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    /// Asks the real service: `cargo test -- --ignored http_real`.
    #[test]
    #[ignore]
    fn http_real() {
        let path = "/v1/search?name=Cupertino&count=1&language=en&format=json";
        let b = super::get("geocoding-api.open-meteo.com", path, 100_000).unwrap();
        assert!(String::from_utf8_lossy(&b).contains("Cupertino"));
        assert_eq!(super::get("geocoding-api.open-meteo.com", path, 10), Err(super::Error::TooBig));
        assert!(matches!(super::get("geocoding-api.open-meteo.com", "/nothing-here", 1000), Err(super::Error::Status(_))));
    }
}
