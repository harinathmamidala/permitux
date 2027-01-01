//! One window per user session. A second start hands over what it was asked to
//! show and ends. The socket exists only while the window is open.

use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Request {
    pub page: String,
    pub app: String,
    /// Lets the open window come to the front on Wayland.
    pub token: String,
}

pub enum Claim {
    /// This is the only window.
    First(UnixListener),
    HandedOver,
    /// No runtime directory; several windows are possible.
    Unavailable,
}

/// The session's runtime directory is private to the user, and sandboxed
/// applications do not see it.
pub fn socket_path(runtime: &Path) -> PathBuf {
    runtime.join("permitux-window")
}

pub fn claim(runtime: Option<&Path>, request: &Request) -> Claim {
    let Some(path) = runtime.map(socket_path) else { return Claim::Unavailable };
    if let Ok(mut stream) = UnixStream::connect(&path) {
        let sent = serde_json::to_vec(request).is_ok_and(|text| stream.write_all(&text).is_ok());
        return if sent { Claim::HandedOver } else { Claim::Unavailable };
    }
    // Nobody answers, so the file is left from a window that crashed.
    let _ = fs::remove_file(&path);
    UnixListener::bind(&path).map_or(Claim::Unavailable, Claim::First)
}

pub fn serve(listener: UnixListener, mut deliver: impl FnMut(Request) -> bool + Send + 'static) {
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
            let mut text = Vec::new();
            if stream.take(4096).read_to_end(&mut text).is_ok()
                && let Ok(request) = serde_json::from_slice(&text)
                && !deliver(request)
            {
                break;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_start_reaches_the_first() {
        let dir = tempfile::tempdir().unwrap();
        // Left behind by a crash.
        drop(UnixListener::bind(socket_path(dir.path())).unwrap());
        let Claim::First(listener) = claim(Some(dir.path()), &Request::default()) else { panic!() };
        let (tx, rx) = std::sync::mpsc::channel();
        serve(listener, move |r| tx.send(r).is_ok());
        let request = Request { app: "vlc".into(), ..Request::default() };
        // Garbage is ignored.
        UnixStream::connect(socket_path(dir.path())).unwrap().write_all(b"{nonsense").unwrap();
        assert!(matches!(claim(Some(dir.path()), &request), Claim::HandedOver));
        assert_eq!(rx.recv_timeout(Duration::from_secs(3)).unwrap(), request);
    }
}
