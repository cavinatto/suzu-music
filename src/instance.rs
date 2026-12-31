//! One Suzu Music at a time: opening it again only brings the window that is already there.
//! The installer uses the same way to ask it to close.

use std::{
    fs::{self, File, TryLockError},
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::Path,
    thread,
    time::{Duration, Instant},
};

const LOCK: &str = "instance.lock";
const PORT: &str = "instance.port";
const SHOW: u8 = b's';
const QUIT: u8 = b'q';

/// False if another one is open and showed its window. `show` runs on a thread of its own, and
/// must write one byte into the connection once the window is up.
pub fn first(folder: &Path, show: impl Fn(TcpStream) + Send + 'static, quit: impl Fn() + Send + 'static) -> bool {
    let port_file = folder.join(PORT);
    let Ok(lock) = File::create(folder.join(LOCK)) else { return true };
    // The other one may be on its way out, and then this one takes its place.
    let deadline = Instant::now() + Duration::from_secs(8);
    while matches!(lock.try_lock(), Err(TryLockError::WouldBlock)) && Instant::now() < deadline {
        if ask(&port_file, SHOW).is_some_and(|mut other| other.read_exact(&mut [0]).is_ok()) {
            return false;
        }
        thread::sleep(Duration::from_millis(100));
    }
    if let Ok(listener) = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)) {
        let _ = listener.local_addr().and_then(|a| fs::write(port_file, a.port().to_string()));
        thread::spawn(move || {
            // Windows lets go of the lock when the app ends, however it ends.
            let _lock = lock;
            for mut other in listener.incoming().flatten() {
                let mut wanted = [SHOW];
                let _ = other.set_read_timeout(Some(Duration::from_millis(300)));
                let _ = other.read_exact(&mut wanted);
                if wanted == [QUIT] { quit() } else { show(other) }
            }
        });
    }
    true
}

/// Closes the app that is open, if there is one. False if it is still open after a while.
pub fn close(folder: &Path) -> bool {
    let Ok(lock) = File::open(folder.join(LOCK)) else { return true };
    let deadline = Instant::now() + Duration::from_secs(6);
    let mut asked = false;
    while matches!(lock.try_lock(), Err(TryLockError::WouldBlock)) {
        if Instant::now() > deadline {
            return false;
        }
        asked = asked || ask(&folder.join(PORT), QUIT).is_some();
        thread::sleep(Duration::from_millis(100));
    }
    true
}

fn ask(port_file: &Path, wanted: u8) -> Option<TcpStream> {
    let port = fs::read_to_string(port_file).ok().and_then(|p| p.parse().ok()).unwrap_or(0u16);
    let mut other = TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), Duration::from_millis(300)).ok()?;
    let _ = other.set_read_timeout(Some(Duration::from_secs(1)));
    other.write_all(&[wanted]).ok()?;
    Some(other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_second_one_shows_the_first() {
        let folder = std::env::temp_dir().join(format!("suzu-instance-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let (closed, was_closed) = std::sync::mpsc::channel();
        assert!(close(&folder));
        assert!(first(&folder, |mut c| { let _ = c.write_all(&[1]); }, move || { let _ = closed.send(()); }));
        assert!(!first(&folder, |_| {}, || {}));
        // This one hears the request but does not close, so the wait ends without luck.
        assert!(was_closed.try_recv().is_err() && !close(&folder));
        assert!(was_closed.try_recv().is_ok());
    }
}
