//! What the first run needs: Soloist straight from Spotify, its key, and a new version before
//! the one in use expires.

use std::{
    fs,
    io::{self, Cursor, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

use chrono::{DateTime, TimeDelta, Utc};
use zip::ZipArchive;

use crate::{api, storage};

/// Listed on Spotify's official download page. Soloist must not be handed out by anyone else.
const DOWNLOAD: &str = "https://soloist-builds.spotifycdn.com/soloist_release_windows_x86_64.zip";
pub const KEY_PAGE: &str = "https://developer.spotify.com/dashboard/soloist";
pub const FORM_PAGE: &str = "https://developer.spotify.com/dashboard/create";

const PROGRAM: &str = if cfg!(windows) { "soloist.exe" } else { "soloist" };
/// Checked and waiting for Soloist to be closed, because Windows locks a program that is open.
const FRESH: &str = if cfg!(windows) { "soloist-new.exe" } else { "soloist-new" };
const UNCHECKED: &str = if cfg!(windows) { "soloist-unchecked.exe" } else { "soloist-unchecked" };

const LARGEST_DOWNLOAD: u64 = 80 * 1024 * 1024;
const LARGEST_FILE: u64 = 160 * 1024 * 1024;

pub fn folder() -> PathBuf {
    storage::local_data().join("suzu-music/soloist")
}

/// The Soloist this app downloaded, or one in `soloist`, next to the app or up to two folders above.
pub fn find_soloist() -> Option<PathBuf> {
    let own = folder();
    // Fails while Soloist is open, and then the change waits for the next time.
    let _ = fs::rename(own.join(FRESH), own.join(PROGRAM));
    let app = std::env::current_exe().unwrap_or_default();
    std::iter::once(own).chain(app.ancestors().skip(1).take(3).map(|p| p.join("soloist")))
        .map(|p| p.join(PROGRAM)).find(|p| p.is_file())
}

/// Whether this app already downloaded Soloist.
pub fn installed() -> bool {
    [PROGRAM, FRESH].iter().any(|name| folder().join(name).is_file())
}

/// Soloist without the black console window.
pub fn command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    // Soloist keeps its data and its key in here.
    command.env("LOCALAPPDATA", crate::storage::local_data());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// The version and the day it stops working, 90 days after it was built.
pub fn version(program: &Path) -> Option<(String, DateTime<Utc>)> {
    let output = command(program).arg("--version").output().ok()?;
    read_version(&String::from_utf8_lossy(&output.stdout))
}

/// From a line like `soloist 2.1.1.16 build 1766000000 (date)`.
fn read_version(line: &str) -> Option<(String, DateTime<Utc>)> {
    let mut words = line.split_whitespace().skip(1);
    let version = words.next()?.to_string();
    let built = words.skip_while(|w| *w != "build").nth(1)?.parse().ok()?;
    Some((version, DateTime::from_timestamp(built, 0)? + TimeDelta::days(90)))
}

/// Downloads Soloist and leaves it ready for the next time it starts.
pub fn download(progress: impl FnMut(f32)) -> Result<(), String> {
    download_from(DOWNLOAD, &folder(), progress)
}

fn download_from(address: &str, folder: &Path, mut progress: impl FnMut(f32)) -> Result<(), String> {
    let offline = |e: &dyn std::fmt::Display| format!("The download stopped. Check the internet and try again. ({e})");
    // Without redirects, the file can only come from Spotify's server.
    let mut response = api::connection().get(address)
        .config().max_redirects(0).timeout_global(Some(Duration::from_secs(900))).build()
        .call().map_err(|e| offline(&e))?;
    if response.status().as_u16() != 200 {
        return Err(format!("Spotify's download server answered with error {}. Try again later.", response.status().as_u16()));
    }
    let total = response.body().content_length().unwrap_or(0);
    let mut body = response.body_mut().with_config().limit(LARGEST_DOWNLOAD).reader();
    let (mut zip, mut piece) = (Vec::new(), vec![0; 256 * 1024]);
    loop {
        match body.read(&mut piece).map_err(|e| offline(&e))? {
            0 => break,
            n => zip.extend_from_slice(&piece[..n]),
        }
        progress(if total > 0 { zip.len() as f32 / total as f32 } else { 0.0 });
    }
    install(&zip, folder)
}

fn install(zip: &[u8], folder: &Path) -> Result<(), String> {
    let failed = |e: &dyn std::fmt::Display| format!("Couldn't install Soloist: {e}");
    fs::create_dir_all(folder).map_err(|e| failed(&e))?;
    let mut zip = ZipArchive::new(Cursor::new(zip)).map_err(|e| failed(&e))?;
    let unchecked = folder.join(UNCHECKED);
    let mut found = false;
    for i in 0..zip.len() {
        let file = zip.by_index(i).map_err(|e| failed(&e))?;
        // Only these files, always under a name of our own, wherever the zip says they go.
        let to = match file.name().rsplit(['/', '\\']).next() {
            Some(name) if name == PROGRAM => { found = true; unchecked.clone() }
            Some(name @ ("THIRD_PARTY_LICENSES.txt" | "CHANGELOG.md")) => folder.join(name),
            _ => continue,
        };
        let mut out = fs::File::create(to).map_err(|e| failed(&e))?;
        let copied = io::copy(&mut file.take(LARGEST_FILE), &mut out).map_err(|e| failed(&e))?;
        if copied == LARGEST_FILE {
            return Err(failed(&"the file is too large"));
        }
    }
    if !found {
        return Err(failed(&"the program is not in the file Spotify sent"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&unchecked, fs::Permissions::from_mode(0o700)).map_err(|e| failed(&e))?;
    }
    match version(&unchecked) {
        Some((_, last_day)) if last_day > Utc::now() => fs::rename(unchecked, folder.join(FRESH)).map_err(|e| failed(&e)),
        Some(_) => Err("The version Spotify sent has already expired. Check this computer's date, or try again later.".into()),
        None => Err(failed(&"it does not open on this computer")),
    }
}

/// Once a day, gets a new version if the one in use is close to its end. Never returns.
pub fn keep_fresh() {
    // shortcut: near the end, downloads again every day until Spotify has a newer one. Around 10 MB.
    loop {
        if let Some((_, last_day)) = find_soloist().and_then(|p| version(&p))
            && last_day - Utc::now() < TimeDelta::days(14)
        {
            // Offline, tries again tomorrow or when the app opens.
            let _ = download(|_| {});
        }
        std::thread::sleep(Duration::from_secs(24 * 3600));
    }
}

/// Hands the key to Soloist, which keeps it. This app does not store it.
pub fn save_key(key: &str) -> Result<(), String> {
    let program = find_soloist().ok_or("Soloist is not installed yet.")?;
    let mut process = command(&program).arg("setup-api-key").stdin(Stdio::piped()).spawn()
        .map_err(|e| format!("Couldn't start Soloist: {e}"))?;
    let sent = process.stdin.take().map(|mut input| writeln!(input, "{key}"));
    let output = process.wait_with_output().map_err(|e| format!("Couldn't save the key: {e}"))?;
    if output.status.success() && matches!(sent, Some(Ok(()))) {
        return Ok(());
    }
    if String::from_utf8_lossy(&output.stderr).contains("cannot lock") {
        return Err("Another Soloist is open on this computer. Close it and copy the key again.".into());
    }
    // Soloist's own words stay out of the screen, in case they repeat the key.
    Err("Soloist did not accept this key. Copy it again from Spotify's page.".into())
}

/// Same shape Soloist asks for: one line without spaces.
pub fn looks_like_key(text: &str) -> bool {
    (16..=4096).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_graphic())
        && !text.contains("://") && !text.starts_with("spotify:")
}

pub fn looks_like_client_id(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zip_with(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(vec![]));
        for (name, content) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(content).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn new_folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("suzu-setup-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        folder
    }

    #[test]
    fn reads_version_and_last_day() {
        let (version, last_day) = read_version("soloist 2.1.1.16 build 1766620800 (Dec 25 2025)\n").unwrap();
        assert_eq!((version.as_str(), last_day.to_rfc3339().as_str()), ("2.1.1.16", "2026-03-25T00:00:00+00:00"));
        assert!(read_version("soloist 2.1.1.16").is_none() && read_version("").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn downloads_checks_and_installs() {
        use std::net::TcpListener;
        let program = format!("#!/bin/sh\necho soloist 9.9 build {}\n", Utc::now().timestamp());
        let zip = zip_with(&[("pack/soloist", program.as_bytes()), ("../../outside.txt", b"no"), ("CHANGELOG.md", b"new")]);
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/soloist.zip", server.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut c, _) = server.accept().unwrap();
            let _ = c.read(&mut [0; 2048]);
            let _ = c.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", zip.len()).as_bytes());
            let _ = c.write_all(&zip);
        });
        let folder = new_folder("download");
        let mut last = 0.0;
        download_from(&address, &folder, |p| last = p).unwrap();
        assert_eq!(last, 1.0);
        let mut names: Vec<_> = fs::read_dir(&folder).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        assert_eq!(names, ["CHANGELOG.md", FRESH]);
    }

    #[cfg(unix)]
    #[test]
    fn refuses_what_is_expired_broken_or_not_soloist() {
        let folder = new_folder("refuse");
        let refused = |zip: &[u8]| install(zip, &folder).unwrap_err();
        assert!(refused(&zip_with(&[("soloist", b"#!/bin/sh\necho soloist 1.0 build 1500000000\n")])).contains("expired"));
        assert!(refused(&zip_with(&[("soloist", b"#!/bin/sh\necho hello\n")])).contains("does not open"));
        assert!(refused(&zip_with(&[("readme.txt", b"hi")])).contains("not in the file"));
        assert!(refused(b"<html>").contains("Couldn't install"));
        assert!(!folder.join(FRESH).exists());
    }

    #[test]
    fn tells_what_was_copied() {
        assert!(looks_like_key("abcdefghijklmnop-123_456"));
        for text in ["short", "two words are not a key", "https://developer.spotify.com/dashboard", "line\nanother-line-here", ""] {
            assert!(!looks_like_key(text), "{text}");
        }
        assert!(looks_like_client_id("0123456789abcdef0123456789ABCDEF"));
        assert!(!looks_like_client_id("0123456789abcdef0123456789abcdeg") && !looks_like_client_id("0123"));
    }
}
