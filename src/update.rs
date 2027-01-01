//! Asks GitHub whether there is a newer version of the app, and downloads it.

use std::{fs, io::{Read, Write}, path::{Path, PathBuf}, time::Duration};

use data_encoding::HEXLOWER;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::api;

const LATEST: &str = "https://api.github.com/repos/cavinatto/suzu-music/releases/latest";
/// Where the installers of this app are. Nothing from another address is opened.
const FILES: &str = "https://github.com/cavinatto/suzu-music/releases/download/";
/// The name with "setup" is what makes it install.
const SETUP: &str = "suzu-music-setup.exe";
const LARGEST: u64 = 200 * 1024 * 1024;

/// Page with the newest version.
pub const PAGE: &str = "https://github.com/cavinatto/suzu-music/releases/latest";
/// Where the download stays, inside the app's own folder.
pub const FOLDER: &str = "update";

#[derive(Debug, PartialEq)]
pub struct Release {
    pub version: String,
    /// `None` if GitHub does not say what to expect, and then the person downloads it.
    pub file: Option<File>,
}

#[derive(Debug, PartialEq)]
pub struct File {
    address: String,
    sha256: String,
}

/// The newer version, if there is one. Stays quiet offline or while nothing was published.
pub fn newer() -> Option<Release> {
    let response = api::connection().get(LATEST).header("User-Agent", "SuzuMusic").call().ok()?;
    if response.status().as_u16() != 200 {
        return None;
    }
    let release = read(&api::read_json(response).ok()?)?;
    is_newer(&release.version, env!("CARGO_PKG_VERSION")).then_some(release)
}

fn read(v: &Value) -> Option<Release> {
    let file = v["assets"].as_array().into_iter().flatten().find(|a| a["name"] == SETUP).and_then(|a| Some(File {
        address: a["browser_download_url"].as_str().filter(|url| url.starts_with(FILES))?.into(),
        sha256: a["digest"].as_str()?.strip_prefix("sha256:")?.to_lowercase(),
    }));
    Some(Release { version: v["tag_name"].as_str()?.trim_start_matches('v').into(), file })
}

/// Downloads the installer and checks that it is the published one. Slow.
pub fn download(file: &File, folder: &Path, mut progress: impl FnMut(f32)) -> Result<PathBuf, String> {
    let offline = |_| "The download stopped. Check the internet and try again".to_string();
    let failed = |e| format!("Couldn't save the new version: {e}");
    let mut response = api::connection().get(&file.address)
        .config().timeout_global(Some(Duration::from_secs(900))).build()
        .call().map_err(|e| offline(e.to_string()))?;
    if response.status().as_u16() != 200 {
        return Err(format!("GitHub answered with error {}. Try again later", response.status().as_u16()));
    }
    let total = response.body().content_length().unwrap_or(0);
    let mut body = response.body_mut().with_config().limit(LARGEST).reader();
    fs::create_dir_all(folder).map_err(failed)?;
    let unchecked = folder.join("unchecked");
    let mut out = fs::File::create(&unchecked).map_err(failed)?;
    let (mut hash, mut piece, mut done) = (Sha256::new(), vec![0; 256 * 1024], 0);
    loop {
        match body.read(&mut piece).map_err(|e| offline(e.to_string()))? {
            0 => break,
            n => {
                hash.update(&piece[..n]);
                out.write_all(&piece[..n]).map_err(failed)?;
                done += n as u64;
            }
        }
        progress(if total > 0 { done as f32 / total as f32 } else { 0.0 });
    }
    out.sync_all().map_err(failed)?;
    drop(out);
    if HEXLOWER.encode(&hash.finalize()) != file.sha256 {
        let _ = fs::remove_file(unchecked);
        return Err("The download came damaged. Try again".into());
    }
    let setup = folder.join(SETUP);
    fs::rename(unchecked, &setup).map_err(failed)?;
    Ok(setup)
}

fn is_newer(other: &str, own: &str) -> bool {
    let read = |v: &str| v.split('.').map(|n| n.parse().ok()).collect::<Option<Vec<u32>>>();
    matches!((read(other), read(own)), (Some(a), Some(b)) if a > b)
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use serde_json::json;

    use super::*;

    #[test]
    fn compares_versions() {
        assert!(is_newer("0.2.0", "0.1.9") && is_newer("0.10.0", "0.9.0"));
        assert!(!is_newer("0.1.0", "0.1.0") && !is_newer("0.0.9", "0.1.0") && !is_newer("nightly", "0.1.0"));
    }

    #[test]
    fn only_takes_the_installer_of_this_project() {
        let release = |url: String, digest: Value| read(&json!({"tag_name": "v9.0.0", "assets": [
            {"name": "other.zip", "browser_download_url": "x"}, {"name": SETUP, "browser_download_url": url, "digest": digest}]})).unwrap();
        let own = format!("{FILES}v9.0.0/{SETUP}");
        let r = release(own.clone(), json!("sha256:AB"));
        assert_eq!((r.version.as_str(), r.file), ("9.0.0", Some(File { address: own.clone(), sha256: "ab".into() })));
        assert!(release(own, json!(null)).file.is_none());
        assert!(release("https://example.com/suzu-music-setup.exe".into(), json!("sha256:ab")).file.is_none());
    }

    #[test]
    fn keeps_the_download_only_if_it_is_the_published_one() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/setup", server.local_addr().unwrap());
        std::thread::spawn(move || for c in server.incoming().take(2) {
            let mut c = c.unwrap();
            let _ = c.read(&mut [0; 2048]);
            let _ = c.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabc");
        });
        let folder = std::env::temp_dir().join(format!("suzu-update-{}", std::process::id()));
        let mut file = File { address, sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into() };
        let mut last = 0.0;
        let setup = download(&file, &folder, |part| last = part).unwrap();
        assert_eq!((last, fs::read(&setup).unwrap().as_slice()), (1.0, b"abc".as_slice()));
        fs::remove_file(&setup).unwrap();
        file.sha256 = "00".into();
        assert!(download(&file, &folder, |_| {}).unwrap_err().contains("damaged"));
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
        fs::remove_dir_all(folder).unwrap();
    }
}
