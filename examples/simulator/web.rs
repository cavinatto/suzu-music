//! Imitates Spotify's login and Web API, with made-up playlists.

use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex},
    thread,
};

use serde_json::{Value, json};
use url::Url;

use super::{SONGS, Sound};

#[derive(Default)]
pub struct Log {
    /// "METHOD path body" of every request received.
    pub requests: Vec<String>,
    /// Answers that jump ahead of the usual ones: status, extra header and body.
    pub prepared: VecDeque<(u16, &'static str, Value)>,
    /// Device picked through the Web API.
    pub device: String,
}

pub struct FakeApi {
    pub port: u16,
    pub log: Arc<Mutex<Log>>,
}

impl FakeApi {
    pub fn open(port: u16, sound: Option<Arc<Mutex<Sound>>>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", port)).expect("port in use: is the simulator already open?");
        let port = listener.local_addr().unwrap().port();
        let log = Arc::<Mutex<Log>>::default();
        let r = log.clone();
        thread::spawn(move || for c in listener.incoming().flatten() { handle(c, &r, sound.as_deref()); });
        Self { port, log }
    }

    pub fn respond(&self, status: u16, extra: &'static str, body: Value) {
        self.log.lock().unwrap().prepared.push_back((status, extra, body));
    }

    pub fn received_count(&self, fragment: &str) -> usize {
        self.log.lock().unwrap().requests.iter().filter(|p| p.contains(fragment)).count()
    }
}

fn handle(mut c: TcpStream, log: &Mutex<Log>, sound: Option<&Mutex<Sound>>) -> Option<()> {
    let mut reader = BufReader::new(c.try_clone().ok()?);
    let mut first = String::new();
    reader.read_line(&mut first).ok()?;
    let mut size = 0;
    loop {
        let mut l = String::new();
        reader.read_line(&mut l).ok()?;
        if let Some(n) = l.to_lowercase().strip_prefix("content-length:") {
            size = n.trim().parse().ok()?;
        }
        if l.trim().is_empty() {
            break;
        }
    }
    let mut body = vec![0; size];
    reader.read_exact(&mut body).ok()?;
    let url = Url::parse(&format!("http://x{}", first.split(' ').nth(1)?)).ok()?;
    if url.path() == "/authorize" {
        // The real login page asks; this one just accepts.
        let field = |n: &str| url.query_pairs().find(|(k, _)| k == n).map(|(_, v)| v.into_owned());
        let back_to = format!("{}?code=simulated&state={}", field("redirect_uri")?, field("state")?);
        return write!(c, "HTTP/1.1 302 Found\r\nLocation: {back_to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").ok();
    }
    if let Some(bytes) = cover(url.path()) {
        write!(c, "HTTP/1.1 200 OK\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", bytes.len()).ok()?;
        return c.write_all(&bytes).ok();
    }
    if url.path() == "/me/player/play" && let Some(sound) = sound {
        let v: Value = serde_json::from_slice(&body).ok()?;
        let position = v["offset"]["position"].as_u64().unwrap_or(0);
        let uri = v["uris"][0].as_str().map_or_else(|| uri(position), Into::into);
        sound.lock().unwrap().play_uri(&uri);
    }
    let (status, extra, response) = {
        let mut r = log.lock().unwrap();
        r.requests.push(format!("{} {}", first.rsplit_once(' ')?.0, String::from_utf8_lossy(&body)));
        // Refreshing the login only uses answers prepared for it, with status 400.
        let normal = r.prepared.is_empty() || url.path() == "/api/token" && r.prepared[0].0 != 400;
        if normal { (200, "", answer_for(first.split(' ').next()?, &url, &body, &mut r.device)) } else { r.prepared.pop_front()? }
    };
    let text = if response.is_null() { String::new() } else { response.to_string() };
    write!(c, "HTTP/1.1 {status} X\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len()).ok()
}

fn uri(n: u64) -> String {
    format!("spotify:track:simulated{}x{n}", n % SONGS.len() as u64 + 1)
}

fn track(n: u64) -> Value {
    let (name, artist) = SONGS[n as usize % SONGS.len()];
    json!({"uri": uri(n), "name": format!("{name} {n}"), "artists": [{"name": artist, "uri": format!("spotify:artist:a{}", n % 5)}, {"name": "Guest", "uri": "spotify:artist:a9"}],
        "duration_ms": 200_000, "album": {"name": format!("Album {n}"), "uri": format!("spotify:album:b{n}"), "images": images(n)}})
}

fn artist(n: u64) -> Value {
    json!({"uri": format!("spotify:artist:a{n}"), "name": format!("{} {n}", SONGS[n as usize % 5].1), "images": images(n)})
}

fn album(n: u64) -> Value {
    json!({"uri": format!("spotify:album:b{n}"), "name": format!("Album {n}"), "release_date": "2020-05-01", "images": images(n),
        "artists": [{"name": SONGS[n as usize % 5].1, "uri": format!("spotify:artist:a{}", n % 5)}]})
}

/// Number at the end of the id, like 7 in b7.
fn id_number(id: &str) -> u64 {
    id.trim_start_matches(|c: char| !c.is_ascii_digit()).parse().unwrap_or(0)
}

fn date(n: u64) -> String {
    format!("2026-11-{:02}T12:00:00Z", n % 28 + 1)
}

/// Like Spotify, from largest to smallest.
pub fn images(n: u64) -> Value {
    json!([640, 300, 64].map(|side| json!({"url": format!("http://127.0.0.1:8766/cover/{side}/{}", n % 5)})))
}

/// Made-up cover: stripes in one colour per song.
fn cover(path: &str) -> Option<Vec<u8>> {
    let (side, n) = path.strip_prefix("/cover/")?.split_once('/')?;
    let (side, n): (u32, usize) = (side.parse().ok()?, n.parse().ok()?);
    let palette = [[91, 26, 42], [35, 48, 74], [20, 59, 58], [120, 70, 50], [60, 40, 90]];
    let img = image::RgbImage::from_fn(side, side, |x, y| {
        let light = if (x + y) * 6 / side % 2 == 0 { 60 } else { 0 };
        image::Rgb(palette[n % 5].map(|c: u8| c + light))
    });
    let mut bytes = std::io::Cursor::new(vec![]);
    img.write_to(&mut bytes, image::ImageFormat::Jpeg).ok()?;
    Some(bytes.into_inner())
}

fn answer_for(method: &str, url: &Url, body: &[u8], device: &mut String) -> Value {
    let sent: Value = serde_json::from_slice(body).unwrap_or_default();
    let number = |name: &str| url.query_pairs().find(|(k, _)| k == name).and_then(|(_, v)| v.parse().ok()).unwrap_or(0u64);
    let (offset, limit) = (number("offset"), number("limit"));
    let page = |total: u64, item: &dyn Fn(u64) -> Value| {
        let end = total.min(offset + limit);
        json!({"items": (offset..end).map(item).collect::<Vec<_>>(), "total": total,
            "next": if end < total { json!("mais") } else { Value::Null }})
    };
    let names = ["Rainy Night", "Someone Else's", "Study", "Road Trip", "桜の下で"];
    match url.path() {
        "/me/playlists" if method == "POST" => json!({"id": "created", "name": sent["name"], "snapshot_id": "v0", "owner": {"id": "me", "display_name": "Hana"}}),
        p if p.ends_with("/items") && method != "GET" => json!({"snapshot_id": "edited"}),
        "/me/library/contains" => json!([false]),
        "/me/player" if method == "PUT" => {
            *device = sent["device_ids"][0].as_str().unwrap_or_default().into();
            Value::Null
        }
        "/me/player" => json!({"device": {"id": device, "volume_percent": 55}, "is_playing": true, "shuffle_state": false,
            "repeat_state": "off", "progress_ms": 42_000, "item": track(3)}),
        "/api/get" => {
            let lines = ["The bell rings by the water", "밤이 천천히 내려와", "red after red", "", "桜の下で待っている"];
            let all = |line: &dyn Fn(usize, &str) -> String| (0..40).map(|n| line(n * 2000, lines[n % 5])).collect::<String>();
            json!({"hasWordSync": true, "syncedLyrics": all(&|at, line| format!("[00:{:02}.00] {line}\n", at / 1000)),
                "lyricsfile": format!("lines:\n{}", all(&|at, line| format!("- text: {line:?}\n  start_ms: {at}\n  words:\n{}",
                    line.split_inclusive(' ').enumerate().map(|(k, w)| format!("  - text: {w:?}\n    start_ms: {}\n", at + k * 300)).collect::<String>())))})
        }
        "/translate_a/single" => {
            let lines = url::form_urlencoded::parse(body).next().map(|(_, q)| q.into_owned()).unwrap_or_default();
            let known = [("The bell rings by the water", "O sino toca perto da água"), ("밤이 천천히 내려와", "A noite cai lentamente"),
                ("red after red", "vermelho após vermelho"), ("桜の下で待っている", "Esperando sob as cerejeiras")];
            let translated = known.iter().fold(lines, |text, (from, to)| text.replace(from, to));
            json!([[[translated, ""]], null, "xx"])
        }
        "/api/token" => json!({"access_token": "new", "refresh_token": "new", "expires_in": 3600}),
        "/me" => json!({"id": "me", "display_name": "Hana", "images": images(3)}),
        "/me/playlists" => page(60, &|n| json!({"id": format!("p{n}"),
            "name": names.get(n as usize).map_or(format!("Playlist {n}"), ToString::to_string),
            "images": images(n + 2), "snapshot_id": format!("v{n}"),
            "owner": {"id": if n == 1 { "other" } else { "me" }, "display_name": if n == 1 { "Someone Else" } else { "Hana" }}})),
        "/me/player/recently-played" => page(50, &|n| json!({"track": track(n % 5), "played_at": date(n)})),
        "/me/top/tracks" => page(50, &track),
        "/me/top/artists" => page(12, &artist),
        "/me/albums" => page(60, &|n| json!({"added_at": date(n), "album": album(n)})),
        "/me/following" => {
            let first = url.query_pairs().find(|(k, _)| k == "after").map_or(0, |(_, v)| id_number(&v) + 1);
            let end = 55.min(first + 50);
            json!({"artists": {"items": (first..end).map(artist).collect::<Vec<_>>(), "total": 55, "next": Value::Null,
                "cursors": {"after": if end < 55 { json!(format!("a{}", end - 1)) } else { Value::Null }}}})
        }
        "/me/tracks" => page(120, &|n| json!({"track": track(n), "added_at": date(n)})),
        "/search" => {
            let kinds = url.query_pairs().find(|(k, _)| k == "type").map(|(_, v)| v.into_owned()).unwrap_or_default();
            let mut r = json!({});
            for kind in kinds.split(',') {
                r[format!("{kind}s")] = match kind {
                    "track" => page(40, &track),
                    "artist" => page(12, &artist),
                    // Spotify leaves holes among the playlists.
                    "playlist" => page(15, &|n| if n == 1 { Value::Null } else {
                        json!({"uri": format!("spotify:playlist:found{n}"), "name": format!("Found {n}"), "images": images(n), "owner": {"display_name": "Someone Else"}})
                    }),
                    _ => page(25, &album),
                };
            }
            r
        }
        p if p.starts_with("/artists/") => match p.trim_start_matches("/artists/").split_once('/') {
            // The fifth artist only has singles.
            Some((id, _)) if id_number(id) == 4 && url.as_str().contains("groups=album") => page(0, &album),
            // One release every 15 days.
            Some(_) => page(if url.as_str().contains("groups=album") { 30 } else { 4 }, &|n| {
                let mut a = album(n);
                a["release_date"] = (chrono::Local::now().date_naive() - chrono::Days::new(n * 15)).to_string().into();
                a
            }),
            None => artist(id_number(p.trim_start_matches("/artists/"))),
        },
        p if p.starts_with("/albums/") => match p.trim_start_matches("/albums/").split_once('/') {
            Some(_) => page(60, &track),
            None => {
                let mut a = album(id_number(p.trim_start_matches("/albums/")));
                a["tracks"] = json!({"items": (0..50).map(track).collect::<Vec<_>>(), "total": 60, "next": "mais"});
                a
            }
        },
        p if p.starts_with("/playlists/") && !p.ends_with("/items") => json!({"snapshot_id": p.replace("/playlists/p", "v")}),
        // Spotify keeps the songs of this one.
        "/playlists/found2/items" => json!({}),
        // The second is unavailable and the third is a local file.
        p if p.starts_with("/playlists/") => page(130, &|n| match n {
            1 => json!({"item": null}),
            2 => json!({"item": {"uri": "spotify:local:x", "name": "Local"}}),
            _ => json!({"item": track(n), "added_at": date(n)}),
        }),
        "/me/player/devices" => json!({"devices": [{"id": "tv", "name": "TV", "type": "TV"}, {"id": "here", "name": "Suzu Music"}]}),
        _ => Value::Null,
    }
}
