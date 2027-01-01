//! Spotify login and Web API. Only this file knows their addresses and formats.
//! Rules: https://developer.spotify.com/documentation/web-api

use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex},
    thread::{self, ScopedJoinHandle},
    time::{Duration, Instant},
};

use data_encoding::BASE64URL_NOPAD;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use ureq::{
    Agent, Body,
    http::Response,
    tls::{RootCerts, TlsConfig, TlsProvider},
};
use url::Url;

use crate::{shelves::Release, soloist::DEVICE_NAME, state::{PlayerState, Track}};

/// Spotify accepts any port on 127.0.0.1, as long as the path is the registered one.
pub const LOGIN_PATH: &str = "/login";
const SCOPES: &str = "user-library-read playlist-read-private playlist-read-collaborative \
    user-read-playback-state user-modify-playback-state user-read-recently-played user-top-read \
    user-library-modify user-follow-read user-follow-modify playlist-modify-public playlist-modify-private";

/// What the search looks for, in the order of the tabs on screen.
pub const KINDS: [&str; 4] = ["track", "artist", "album", "playlist"];

#[derive(Clone, Debug, PartialEq)]
pub enum ApiError {
    Offline,
    /// The login expired or was revoked in the account. The person has to log in again.
    LoginExpired,
    /// The saved login is older than some permission the app now needs.
    NewPermission,
    InvalidClientId,
    /// Account missing from the Client ID's user list, or without Premium.
    Refused,
    RateLimit { seconds: u64 },
    DeviceMissing,
    Other(String),
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Offline => write!(f, "Can't reach Spotify. Check your internet and try again."),
            Self::LoginExpired => write!(f, "Your Spotify login expired. Log in again."),
            Self::NewPermission => write!(f, "The app has new features and Spotify needs your permission again. Click Log in."),
            Self::InvalidClientId => write!(f, "Spotify didn't recognize this Client ID. Make sure you copied the Client ID, not the Client Secret."),
            Self::Refused => write!(f, "Spotify refused the request. Make sure the account is Premium and is on your app's user list in the Spotify dashboard."),
            Self::RateLimit { seconds } if *seconds < 120 => write!(f, "Too many requests to Spotify. Try again in {seconds} seconds."),
            Self::RateLimit { seconds } => write!(f, "Spotify's limit was reached. Try again in {} minutes.", seconds.div_ceil(60)),
            Self::DeviceMissing => write!(f, "Spotify can't see Suzu Music yet. Press play in the Spotify app, pick \"Suzu Music\" in the device list and try again."),
            Self::Other(m) => write!(f, "Spotify answered with an error: {m}"),
        }
    }
}

/// Who is logged in, shown at the top of the window.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Account {
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub photo: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Playlist {
    pub id: String,
    pub name: String,
    /// The user can change it. Spotify may keep the songs of the others to itself.
    pub own: bool,
    /// Changes when the songs change.
    pub version: String,
    pub owner: String,
    pub thumb: String,
    pub cover: String,
}

/// A track and its place in the full list, which also counts unavailable ones.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Row {
    pub position: u64,
    pub track: Track,
    /// When it joined the list, like 2026-11-19T12:00:00Z.
    pub added: String,
}

#[derive(Debug)]
pub struct Page {
    pub rows: Vec<Row>,
    pub total: u64,
    /// Where the next page starts, if there is one.
    pub next: Option<u64>,
}

/// Spotify's addresses, or the simulator's in tests.
#[derive(Clone)]
pub struct Service {
    accounts: String,
    data: String,
}

impl Service {
    pub fn spotify() -> Self {
        Self { accounts: "https://accounts.spotify.com".into(), data: "https://api.spotify.com/v1".into() }
    }

    pub fn simulated(port: u16) -> Self {
        let address = format!("http://127.0.0.1:{port}");
        Self { accounts: address.clone(), data: address }
    }
}

/// A place Spotify can play on, like a phone or a TV.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
    /// Computer, Smartphone, Speaker, TV and so on.
    pub kind: String,
    pub active: bool,
}

/// What an artist page shows.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Artist {
    /// The photo in its largest size.
    #[serde(default)]
    pub photo: String,
    pub data: Track,
    pub songs: Vec<Track>,
    pub albums: Vec<Track>,
    pub singles: Vec<Track>,
    /// Where the next albums and singles start, if there are more.
    pub more: [Option<u64>; 2],
}

/// Gets the new refresh token whenever Spotify rotates it.
pub type SaveLogin = Arc<dyn Fn(&str) + Send + Sync>;

struct Access {
    refresh: String,
    access: String,
    expires: Instant,
}

/// Can be cloned into other threads: they all share the same login.
#[derive(Clone)]
pub struct Api {
    http: Agent,
    service: Service,
    client_id: String,
    store: SaveLogin,
    access: Arc<Mutex<Access>>,
    /// Device picked by the person. `None` is this computer.
    target: Arc<Mutex<Option<String>>>,
    /// What Spotify calls this computer, once it said so.
    here: Arc<Mutex<Option<String>>>,
    /// Until when each part of the API asked to be left alone.
    resting: Arc<Mutex<HashMap<String, Instant>>>,
}

/// A login in progress, waiting for the browser to answer.
pub struct Login {
    client_id: String,
    service: Service,
    listener: TcpListener,
    redirect: String,
    verifier: String,
    state: String,
    pub address: String,
}

/// Page the browser shows when the login ends.
fn page(title: &str, text: &str) -> String {
    include_str!("../ui/login.html")
        .replace("{{flower}}", include_str!("../assets/higanbana.svg"))
        .replace("{{bell}}", include_str!("../assets/bell.svg"))
        .replace("{{title}}", title)
        .replace("{{text}}", text)
}

fn shuffle() -> Result<String, ApiError> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|e| ApiError::Other(e.to_string()))?;
    Ok(BASE64URL_NOPAD.encode(&bytes))
}

impl Login {
    pub fn new(client_id: &str, service: &Service) -> Result<Self, ApiError> {
        let client_id = client_id.trim();
        if client_id.is_empty() || !client_id.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(ApiError::InvalidClientId);
        }
        let failed = |e: std::io::Error| ApiError::Other(e.to_string());
        let listener = TcpListener::bind("127.0.0.1:0").map_err(failed)?;
        listener.set_nonblocking(true).map_err(failed)?;
        let redirect = format!("http://127.0.0.1:{}{LOGIN_PATH}", listener.local_addr().map_err(failed)?.port());
        let (verifier, state) = (shuffle()?, shuffle()?);
        let challenge = BASE64URL_NOPAD.encode(&Sha256::digest(verifier.as_bytes()));
        let address = Url::parse_with_params(&format!("{}/authorize", service.accounts), [
            ("client_id", client_id), ("response_type", "code"), ("redirect_uri", &redirect),
            ("state", &state), ("scope", SCOPES),
            ("code_challenge_method", "S256"), ("code_challenge", &challenge),
        ]).map_err(|e| ApiError::Other(e.to_string()))?.into();
        Ok(Self {
            client_id: client_id.into(), service: service.clone(),
            listener, redirect, verifier, state, address,
        })
    }

    /// Checks whether the browser came back. `None`: not yet.
    pub fn check(&self, store: &SaveLogin) -> Option<Result<Api, ApiError>> {
        let (connection, _) = self.listener.accept().ok()?;
        let code = self.read_redirect(connection)?;
        Some(code.and_then(|c| self.swap(&c, store)))
    }

    /// Ignores requests that are not our login, like the page's icon.
    fn read_redirect(&self, mut connection: TcpStream) -> Option<Result<String, ApiError>> {
        connection.set_nonblocking(false).ok()?;
        connection.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
        let mut line = String::new();
        BufReader::new(std::io::Read::take(&connection, 8192)).read_line(&mut line).ok()?;
        let request = Url::parse(&format!("http://127.0.0.1{}", line.split(' ').nth(1)?)).ok()?;
        let field = |name: &str| request.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned());
        let valid = request.path() == LOGIN_PATH && field("state").as_ref() == Some(&self.state);
        let code = field("code").filter(|_| valid);
        let text = match (&code, valid) {
            (Some(_), _) => page("All set!", "Spotify authorized Suzu Music. You can close this page and go back to the app."),
            (None, true) => page("Login cancelled", "Nothing changed in your account. To try again, close this page and click Log in in the app."),
            _ => page("Page not found", "You can close this page and go back to the app."),
        };
        let _ = write!(connection, "HTTP/1.1 {}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
            if valid { "200 OK" } else { "404 Not Found" }, text.len());
        valid.then(|| code.ok_or(ApiError::Other("login cancelled in the browser".into())))
    }

    fn swap(&self, code: &str, store: &SaveLogin) -> Result<Api, ApiError> {
        let api = Api::restore(&self.client_id, String::new(), &self.service, store.clone());
        api.request_access(&mut api.access.lock().unwrap(), &[
            ("grant_type", "authorization_code"), ("code", code), ("redirect_uri", &self.redirect),
            ("client_id", &self.client_id), ("code_verifier", &self.verifier),
        ])?;
        Ok(api)
    }
}

/// The app's HTTPS client, using Windows' own certificates.
pub fn connection() -> Agent {
    let tls = TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier).build();
    Agent::config_builder().tls_config(tls).http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(20))).build().into()
}

impl Api {
    /// Comes back with a saved login. Access is renewed on the first request.
    pub fn restore(client_id: &str, refresh: String, service: &Service, store: SaveLogin) -> Self {
        let access = Access { refresh, access: String::new(), expires: Instant::now() };
        Self {
            http: connection(), service: service.clone(), client_id: client_id.into(), store,
            access: Arc::new(Mutex::new(access)), target: Arc::default(), here: Arc::default(), resting: Arc::default(),
        }
    }

    fn request_access(&self, active: &mut Access, fields: &[(&str, &str)]) -> Result<(), ApiError> {
        let response = self.http.post(format!("{}/api/token", self.service.accounts))
            .send_form(fields.iter().copied()).map_err(network_error)?;
        let status = response.status().as_u16();
        if status == 429 || status >= 500 {
            return Err(response_error(response));
        }
        let v = read_json(response)?;
        match v["error"].as_str() {
            Some("invalid_grant") => return Err(ApiError::LoginExpired),
            Some("invalid_client") => return Err(ApiError::InvalidClientId),
            Some(other) => return Err(ApiError::Other(other.into())),
            None => {}
        }
        if v["scope"].as_str().is_some_and(|has| SCOPES.split_whitespace().any(|p| !has.split(' ').any(|t| t == p))) {
            return Err(ApiError::NewPermission);
        }
        active.access = v["access_token"].as_str().ok_or(ApiError::Other("answer without access".into()))?.into();
        if let Some(new) = v["refresh_token"].as_str().filter(|n| *n != active.refresh) {
            active.refresh = new.into();
            (self.store)(new);
        }
        let lasts = v["expires_in"].as_u64().unwrap_or(3600);
        active.expires = Instant::now() + Duration::from_secs(lasts.saturating_sub(60));
        Ok(())
    }

    /// Valid access. `refused` is one Spotify no longer accepts.
    fn access(&self, refused: Option<&str>) -> Result<String, ApiError> {
        // Whoever arrives at the same time waits here, so the login is renewed only once.
        let mut active = self.access.lock().unwrap();
        if Instant::now() >= active.expires || refused == Some(&active.access) {
            let refresh = active.refresh.clone();
            self.request_access(&mut active, &[
                ("grant_type", "refresh_token"), ("refresh_token", &refresh), ("client_id", &self.client_id),
            ])?;
        }
        Ok(active.access.clone())
    }

    fn request(&self, path: &str) -> Result<Value, ApiError> {
        self.send("GET", path, &Value::Null)
    }

    fn send(&self, method: &str, path: &str, body: &Value) -> Result<Value, ApiError> {
        // Each part has its own limit, like "/artists" or "/me/top". Asking before the time only makes it worse.
        let part = path.split('?').next().unwrap_or_default().split('/').take(if path.starts_with("/me/") { 3 } else { 2 }).collect::<Vec<_>>().join("/");
        let part = format!("{method} {part}");
        let left = self.resting.lock().unwrap().get(&part).and_then(|until| until.checked_duration_since(Instant::now()));
        if let Some(left) = left {
            return Err(ApiError::RateLimit { seconds: left.as_secs() + 1 });
        }
        let result = self.send_now(method, path, body);
        if let Err(ApiError::RateLimit { seconds }) = result {
            self.resting.lock().unwrap().insert(part, Instant::now() + Duration::from_secs(seconds));
        }
        result
    }

    fn send_now(&self, method: &str, path: &str, body: &Value) -> Result<Value, ApiError> {
        let body = if body.is_null() { String::new() } else { body.to_string() };
        let mut refused: Option<String> = None;
        loop {
            let access = self.access(refused.as_deref())?;
            let url = format!("{}{path}", self.service.data);
            let who = format!("Bearer {access}");
            let response = match method {
                "GET" => self.http.get(url).header("Authorization", who).call(),
                _ => match method {
                    "POST" => self.http.post(url),
                    "DELETE" => self.http.delete(url).force_send_body(),
                    _ => self.http.put(url),
                }.header("Authorization", who).header("Content-Type", "application/json").send(&body),
            }.map_err(network_error)?;
            match response.status().as_u16() {
                204 => return Ok(Value::Null),
                200..300 => return read_json(response).or_else(|e| if method == "GET" { Err(e) } else { Ok(Value::Null) }),
                401 if refused.is_none() => refused = Some(access),
                _ => return Err(response_error(response)),
            }
        }
    }

    /// With the account already `known`, only the playlists are asked.
    pub fn account_and_playlists(&self, known: Option<&Account>) -> Result<(Account, Vec<Playlist>), ApiError> {
        let page = |offset: usize| self.request(&format!("/me/playlists?limit=50&offset={offset}"));
        let ask = || self.request("/me").map(|profile| {
            let id = profile["id"].as_str().unwrap_or_default().to_string();
            Account {
                name: profile["display_name"].as_str().filter(|n| !n.is_empty()).unwrap_or(&id).into(),
                photo: image_url(&profile["images"], usize::MAX),
                id,
            }
        });
        let (account, first) = thread::scope(|s| {
            let account = s.spawn(|| known.map_or_else(ask, |a| Ok(a.clone())));
            (join(account), page(0))
        });
        let account = account?;
        let mut v = first?;
        let mut all = vec![];
        loop {
            let items = v["items"].as_array().map_or(&[][..], Vec::as_slice);
            all.extend(items.iter().map(|p| read_playlist(p, p["owner"]["id"].as_str() == Some(&account.id))));
            if items.is_empty() || v["next"].is_null() {
                all.retain(|p| !p.id.is_empty());
                return Ok((account, all));
            }
            v = page(all.len())?;
        }
    }

    /// Last songs played. `added` is when each one played.
    pub fn recent(&self) -> Result<Vec<Row>, ApiError> {
        let v = self.request("/me/player/recently-played?limit=50")?;
        Ok(read_page(&v, 0, |i| &i["track"]).rows)
    }

    /// Most played in the last four weeks. `kind` is "tracks" or "artists".
    pub fn top_items(&self, kind: &str) -> Result<Vec<Track>, ApiError> {
        let v = self.request(&format!("/me/top/{kind}?limit=20&time_range=short_term"))?;
        Ok(read_page(&v, 0, |i| i).rows.into_iter().map(|l| l.track).collect())
    }

    /// One page of the albums the person saved, from the newest.
    pub fn saved_albums(&self, offset: u64) -> Result<Page, ApiError> {
        self.request(&format!("/me/albums?limit=50&offset={offset}")).map(|v| read_page(&v, offset, |i| &i["album"]))
    }

    /// One page of the artists the person follows, after this one, and the last of the page if there are more.
    pub fn followed_artists(&self, after: &str) -> Result<(Page, Option<String>), ApiError> {
        let after = if after.is_empty() { String::new() } else { format!("&after={after}") };
        let v = self.request(&format!("/me/following?type=artist&limit=50{after}"))?;
        let v = &v["artists"];
        Ok((read_page(v, 0, |i| i), v["cursors"]["after"].as_str().map(Into::into)))
    }

    pub fn liked(&self, offset: u64) -> Result<Page, ApiError> {
        self.request(&format!("/me/tracks?limit=50&offset={offset}")).map(|v| read_page(&v, offset, |i| &i["track"]))
    }

    /// Changes when the playlist's songs change.
    pub fn version(&self, playlist: &str) -> Result<String, ApiError> {
        let v = self.request(&format!("/playlists/{playlist}?fields=snapshot_id"))?;
        Ok(v["snapshot_id"].as_str().unwrap_or_default().into())
    }

    pub fn songs(&self, playlist: &str, offset: u64) -> Result<Page, ApiError> {
        // Only what the screen uses: the full answer is much bigger and slower.
        const FIELDS: &str = "total,next,items(added_at,item(uri,name,duration_ms,artists(name,uri),album(name,uri,images(url))))";
        let path = format!("/playlists/{playlist}/items?limit=100&offset={offset}");
        let read = |v: Value| read_page(&v, offset, |i| &i["item"]);
        let page = self.request(&format!("{path}&fields={FIELDS}")).map(read)?;
        // If Spotify renamed a field, the list would come back empty.
        if page.rows.is_empty() && page.total > offset {
            return self.request(&path).map(read);
        }
        Ok(page)
    }

    /// One page for each requested kind. Spotify hands over up to 10 at a time and 1000 in total.
    pub fn search_for(&self, text: &str, kinds: &[&str], offset: u64) -> Result<Vec<Page>, ApiError> {
        let fields = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("q", text).append_pair("type", &kinds.join(","))
            .append_pair("limit", "10").append_pair("offset", &offset.to_string()).finish();
        let v = self.request(&format!("/search?{fields}"))?;
        Ok(kinds.iter().map(|kind| {
            let mut page = read_page(&v[format!("{kind}s")], offset, |i| i);
            page.next = page.next.filter(|p| p + 10 <= 1000);
            page
        }).collect())
    }

    pub fn devices(&self) -> Result<Vec<Device>, ApiError> {
        let v = self.request("/me/player/devices")?;
        Ok(v["devices"].as_array().into_iter().flatten().filter_map(|d| Some(Device {
            // Without an id, or restricted, Spotify does not let apps control it.
            id: d["id"].as_str().filter(|_| d["is_restricted"] != true)?.into(),
            name: d["name"].as_str().unwrap_or("Unnamed device").into(),
            kind: d["type"].as_str().unwrap_or_default().into(),
            active: d["is_active"] == true,
        })).collect())
    }

    /// The device picked by the person, or this computer.
    fn device(&self) -> Result<String, ApiError> {
        if let Some(id) = self.target.lock().unwrap().clone() {
            return Ok(id);
        }
        if let Some(id) = self.here.lock().unwrap().clone() {
            return Ok(id);
        }
        let id = self.devices()?.into_iter().find(|d| d.name == DEVICE_NAME).map(|d| d.id).ok_or(ApiError::DeviceMissing)?;
        *self.here.lock().unwrap() = Some(id.clone());
        Ok(id)
    }

    /// Asks Spotify who this computer is only once, and again if it no longer knows that answer.
    fn on_device(&self, f: impl Fn(&str) -> Result<Value, ApiError>) -> Result<(), ApiError> {
        let known = self.target.lock().unwrap().is_none() && self.here.lock().unwrap().is_some();
        let mut result = f(&self.device()?);
        if known && result == Err(ApiError::Other("code 404".into())) {
            *self.here.lock().unwrap() = None;
            result = f(&self.device()?);
        }
        result.map(drop)
    }

    /// Moves the sound to another device, or back to this computer with `None`.
    pub fn transfer(&self, id: Option<&str>) -> Result<(), ApiError> {
        *self.target.lock().unwrap() = id.map(Into::into);
        self.on_device(|device| self.send("PUT", "/me/player", &json!({"device_ids": [device], "play": true})))
    }

    /// Goes back to playing on this computer, without telling Spotify.
    pub fn keep_here(&self) {
        *self.target.lock().unwrap() = None;
    }

    /// What the picked device is playing. `None` if it is no longer the active one.
    pub fn remote_state(&self) -> Result<Option<PlayerState>, ApiError> {
        let v = self.request("/me/player")?;
        let target = self.target.lock().unwrap().clone();
        if target.is_none() || v["device"]["id"].as_str() != target.as_deref() {
            return Ok(None);
        }
        let track = read_track(&v["item"]).map(|t| Track { large_cover: image_url(&v["item"]["album"]["images"], 0), ..t });
        Ok(Some(PlayerState::from_web(&v, track)))
    }

    /// `path` is one of the player's endpoints, like "pause" or "seek?position_ms=0".
    pub fn remote_command(&self, method: &str, path: &str) -> Result<(), ApiError> {
        self.send(method, &format!("/me/player/{path}"), &Value::Null).map(drop)
    }

    // ---- Changes to the account ----

    /// Saves or removes a song, album, artist or playlist.
    pub fn set_saved(&self, uri: &str, save: bool) -> Result<(), ApiError> {
        self.send(if save { "PUT" } else { "DELETE" }, &format!("/me/library?uris={uri}"), &Value::Null).map(drop)
    }

    pub fn is_saved(&self, uri: &str) -> Result<bool, ApiError> {
        self.request(&format!("/me/library/contains?uris={uri}")).map(|v| v[0] == true)
    }

    pub fn create_playlist(&self, name: &str) -> Result<Playlist, ApiError> {
        let v = self.send("POST", "/me/playlists", &json!({"name": name, "public": false}))?;
        let p = read_playlist(&v, true);
        if p.id.is_empty() { Err(ApiError::Other("the playlist came back without an id".into())) } else { Ok(p) }
    }

    pub fn rename_playlist(&self, id: &str, name: &str) -> Result<(), ApiError> {
        self.send("PUT", &format!("/playlists/{id}"), &json!({"name": name})).map(drop)
    }

    /// The three below return the playlist's new version.
    pub fn add_song(&self, playlist: &str, uri: &str) -> Result<String, ApiError> {
        self.edit(playlist, "POST", json!({"uris": [uri]}))
    }

    pub fn remove_song(&self, playlist: &str, uri: &str) -> Result<String, ApiError> {
        self.edit(playlist, "DELETE", json!({"items": [{"uri": uri}]}))
    }

    /// `before` counts the places as they were before the move.
    pub fn move_song(&self, playlist: &str, from: u64, before: u64, version: &str) -> Result<String, ApiError> {
        self.edit(playlist, "PUT", json!({"range_start": from, "insert_before": before, "snapshot_id": version}))
    }

    fn edit(&self, playlist: &str, method: &str, body: Value) -> Result<String, ApiError> {
        let v = self.send(method, &format!("/playlists/{playlist}/items"), &body)?;
        Ok(v["snapshot_id"].as_str().unwrap_or_default().into())
    }

    /// Album data and the first part of its songs.
    pub fn album(&self, id: &str) -> Result<(Track, Page), ApiError> {
        let v = self.request(&format!("/albums/{id}"))?;
        let data = read_track(&v).ok_or(ApiError::Other("album not found".into()))?;
        Ok((data, read_page(&v["tracks"], 0, |i| i)))
    }

    pub fn album_songs(&self, id: &str, offset: u64) -> Result<Page, ApiError> {
        self.request(&format!("/albums/{id}/tracks?limit=50&offset={offset}")).map(|v| read_page(&v, offset, |i| i))
    }

    /// The API no longer has a popular songs list, so the songs come from the search. It also brings
    /// the artist, which saves a request when the name is already known.
    pub fn artist(&self, id: &str, name: &str) -> Result<Artist, ApiError> {
        let search = |name: &str| self.search_for(&format!("artist:\"{}\"", name.replace('"', "")), &["artist", "track"], 0)
            .map(|pages| pages.into_iter().map(|p| p.rows.into_iter().map(|r| r.track).collect::<Vec<_>>()).collect::<Vec<_>>());
        thread::scope(|s| {
            let releases = ["album", "single"].map(|group| s.spawn(move || self.discography(id, group, 0)));
            let mut found = if name.is_empty() { vec![vec![]] } else { search(name)? };
            let known = found[0].iter().find(|a| a.uri.rsplit(':').next() == Some(id)).cloned();
            let data = match known {
                Some(data) => data,
                None => {
                    let data = read_track(&self.request(&format!("/artists/{id}"))?).ok_or(ApiError::Other("artist not found".into()))?;
                    found = search(&data.name)?;
                    data
                }
            };
            let songs = found.pop().unwrap_or_default().into_iter().filter(|f| f.artist_uri == data.uri).collect();
            let [albums, singles] = releases.map(join);
            let ((albums, more_albums), (singles, more_singles)) = (albums?, singles?);
            Ok(Artist { songs, albums, singles, photo: data.large_cover.clone(), data, more: [more_albums, more_singles] })
        })
    }

    /// Ten releases, which is Spotify's maximum, and where the next ones start. `group` is "album" or "single".
    pub fn discography(&self, id: &str, group: &str, offset: u64) -> Result<(Vec<Track>, Option<u64>), ApiError> {
        let v = self.request(&format!("/artists/{id}/albums?include_groups={group}&limit=10&offset={offset}"))?;
        let page = read_page(&v, offset, |i| i);
        Ok((page.rows.into_iter().map(|l| l.track).collect(), page.next))
    }

    /// The latest albums and singles of an artist, with their dates.
    pub fn releases(&self, id: &str) -> Result<Vec<Release>, ApiError> {
        let mut found = vec![];
        for group in ["album", "single"] {
            let v = self.request(&format!("/artists/{id}/albums?include_groups={group}&limit=5"))?;
            found.extend(v["items"].as_array().into_iter().flatten().filter_map(|a| {
                let date = a["release_date"].as_str()?.to_string();
                let mut album = read_track(a)?;
                // The year says nothing next to what just came out.
                if let Some(names) = album.artist.strip_suffix(&format!(", {}", date.get(..4)?)) {
                    album.artist = names.into();
                }
                Some(Release { date, album })
            }));
        }
        Ok(found)
    }

    /// Plays the playlist or album from a position; it becomes the queue's source.
    pub fn play_context(&self, uri: &str, position: u64) -> Result<(), ApiError> {
        self.play(&json!({"context_uri": uri, "offset": {"position": position}}))
    }

    /// Soloist does not take artists, but the Web API does.
    pub fn play_artist(&self, uri: &str) -> Result<(), ApiError> {
        self.play(&json!({"context_uri": uri}))
    }

    pub fn play_tracks(&self, uris: &[String]) -> Result<(), ApiError> {
        self.play(&json!({"uris": uris}))
    }

    fn play(&self, body: &Value) -> Result<(), ApiError> {
        self.on_device(|device| self.send("PUT", &format!("/me/player/play?device_id={device}"), body))
    }
}

/// Waits for another thread. If it panicked, that becomes an ordinary error instead of a crash.
pub fn join<T>(line: ScopedJoinHandle<Result<T, ApiError>>) -> Result<T, ApiError> {
    line.join().unwrap_or(Err(ApiError::Other("internal failure".into())))
}

pub fn network_error(e: ureq::Error) -> ApiError {
    match e {
        ureq::Error::Io(_) | ureq::Error::Timeout(_) | ureq::Error::HostNotFound | ureq::Error::ConnectionFailed => ApiError::Offline,
        // The error text carries neither the access token nor the full address.
        other => ApiError::Other(other.to_string()),
    }
}

pub fn read_json(mut response: Response<Body>) -> Result<Value, ApiError> {
    let text = response.body_mut().read_to_string().map_err(network_error)?;
    serde_json::from_str(&text).map_err(|_| ApiError::Other("an answer the app doesn't understand".into()))
}

fn response_error(response: Response<Body>) -> ApiError {
    let status = response.status().as_u16();
    let wait = response.headers().get("Retry-After")
        .and_then(|v| v.to_str().ok()?.parse().ok()).unwrap_or(30);
    match status {
        401 => ApiError::LoginExpired,
        403 => ApiError::Refused,
        429 => ApiError::RateLimit { seconds: wait },
        _ => ApiError::Other(format!("code {status}")),
    }
}

fn read_page(v: &Value, offset: u64, track: fn(&Value) -> &Value) -> Page {
    let items = v["items"].as_array().map_or(&[][..], Vec::as_slice);
    let rows = items.iter().zip(offset..)
        .filter_map(|(i, position)| Some(Row {
            position, track: read_track(track(i))?,
            added: i["added_at"].as_str().or(i["played_at"].as_str()).unwrap_or_default().into(),
        }))
        .collect();
    let next = (!items.is_empty() && !v["next"].is_null()).then_some(offset + items.len() as u64);
    Page { rows, total: v["total"].as_u64().unwrap_or(0), next }
}

fn read_playlist(p: &Value, own: bool) -> Playlist {
    Playlist {
        id: p["id"].as_str().unwrap_or_default().into(),
        name: p["name"].as_str().filter(|n| !n.is_empty()).unwrap_or("Untitled").into(),
        own,
        version: p["snapshot_id"].as_str().unwrap_or_default().into(),
        owner: p["owner"]["display_name"].as_str().unwrap_or_default().into(),
        thumb: image_url(&p["images"], usize::MAX),
        cover: image_url(&p["images"], 1),
    }
}

/// Images come from largest to smallest. If the wanted one is missing, the smallest is used.
fn image_url(images: &Value, which: usize) -> String {
    let all = images.as_array().map_or(&[][..], Vec::as_slice);
    all.get(which).or(all.last()).and_then(|i| i["url"].as_str()).unwrap_or_default().into()
}

/// Also reads the artists, albums and playlists found by the search.
/// Skips what Soloist cannot play: local files and unavailable tracks.
fn read_track(t: &Value) -> Option<Track> {
    let uri = t["uri"].as_str().filter(|u| !u.starts_with("spotify:local:"))?;
    let mut artist = t["artists"].as_array().into_iter().flatten().filter_map(|a| a["name"].as_str())
        .collect::<Vec<_>>().join(", ");
    if let Some(year) = t["release_date"].as_str().and_then(|d| d.get(..4)) {
        artist = format!("{artist}, {year}");
    }
    if artist.is_empty() && let Some(owner) = t["owner"]["display_name"].as_str() {
        artist = owner.into();
    }
    let images = if t["album"]["images"].is_array() { &t["album"]["images"] } else { &t["images"] };
    Some(Track {
        thumb: image_url(images, usize::MAX),
        cover: image_url(images, 1),
        large_cover: if t["type"] == "artist" { image_url(images, 0) } else { String::new() },
        artist_uri: t["artists"][0]["uri"].as_str().unwrap_or_default().into(),
        album_uri: t["album"]["uri"].as_str().unwrap_or_default().into(),
        album: t["album"]["name"].as_str().unwrap_or_default().into(),
        uri: uri.into(),
        name: t["name"].as_str().unwrap_or("Untitled").into(),
        artist,
        duration_ms: t["duration_ms"].as_f64().unwrap_or(0.0),
        ..Track::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::simulator::web::FakeApi;

    fn api(fake: &FakeApi) -> Api {
        Api::restore("abc", "old".into(), &Service::simulated(fake.port), Arc::new(|_| {}))
    }

    fn login(fake: &FakeApi) -> Login {
        Login::new("abc", &Service::simulated(fake.port)).unwrap()
    }

    fn navegar(url: &str) -> String {
        let http: Agent = Agent::config_builder().http_status_as_error(false).build().into();
        http.get(url).call().unwrap().body_mut().read_to_string().unwrap()
    }

    fn wait_for(login: &Login) -> Result<Api, ApiError> {
        for _ in 0..500 {
            if let Some(r) = login.check(&(Arc::new(|_: &str| {}) as SaveLogin)) { return r; }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("login did not finish");
    }

    #[test]
    fn full_login_ignores_strange_requests() {
        let fake = FakeApi::open(0, None);
        let login = login(&fake);
        let url = Url::parse(&login.address).unwrap();
        let field = |n: &str| url.query_pairs().find(|(k, _)| k == n).unwrap().1.into_owned();
        assert_eq!(field("code_challenge"), BASE64URL_NOPAD.encode(&Sha256::digest(login.verifier.as_bytes())));
        assert!((43..=128).contains(&login.verifier.len()));
        let (redirect, state) = (field("redirect_uri"), field("state"));
        let browser = std::thread::spawn(move || {
            assert!(navegar(&redirect.replace("/login", "/favicon.ico")).contains("not found"));
            assert!(!navegar(&redirect).contains("{{"));
            assert!(navegar(&format!("{redirect}?code=stolen&state=wrong")).contains("not found"));
            navegar(&format!("{redirect}?code=right&state={state}"))
        });
        let api = wait_for(&login).ok().unwrap();
        assert!(browser.join().unwrap().contains("All set"));
        let access = api.access.lock().unwrap();
        assert_eq!((access.refresh.as_str(), access.access.as_str()), ("new", "new"));
        assert_eq!(fake.received_count("code=right"), 1);
        assert_eq!(fake.received_count("stolen"), 0);
    }

    #[test]
    fn cancelled_login_and_wrong_client_id() {
        let fake = FakeApi::open(0, None);
        let login = login(&fake);
        let url = format!("{}?error=access_denied&state={}", login.redirect, login.state);
        let browser = std::thread::spawn(move || navegar(&url));
        assert!(matches!(wait_for(&login), Err(ApiError::Other(_))));
        assert!(browser.join().unwrap().contains("cancelled"));
        assert!(matches!(Login::new("has space", &Service::spotify()), Err(ApiError::InvalidClientId)));
        assert!(matches!(Login::new("", &Service::spotify()), Err(ApiError::InvalidClientId)));
    }

    #[test]
    fn reads_every_playlist_and_pages_songs() {
        let fake = FakeApi::open(0, None);
        let api = api(&fake);
        let (account, lists) = api.account_and_playlists(None).unwrap();
        assert_eq!(account.name, "Hana");
        assert!(!account.photo.is_empty());
        assert_eq!(lists.len(), 60);
        assert!(lists[0].own && !lists[1].own);
        let p = api.songs("p0", 0).unwrap();
        assert_eq!((p.rows.len(), p.total, p.next), (98, 130, Some(100)));
        // Skipped ones do not shift the position of the others.
        assert_eq!((p.rows[1].position, p.rows[1].track.name.as_str()), (3, "Tea at Three 3"));
        assert_eq!(p.rows[1].track.artist, "Luna Tavares, Guest");
        assert_eq!((p.rows[1].track.album.as_str(), p.rows[1].added.as_str()), ("Album 3", "2026-11-04T12:00:00Z"));
        assert_eq!((lists[0].owner.as_str(), lists[0].thumb.is_empty()), ("Hana", false));
        assert_eq!(api.songs("p0", 100).unwrap().next, None);
        assert_eq!(api.liked(50).unwrap().rows[0].position, 50);
        assert_eq!(fake.received_count("/api/token"), 1);
    }

    #[test]
    fn album_and_artist_pages() {
        let fake = FakeApi::open(0, None);
        let api = api(&fake);
        let (data, p) = api.album("b7").unwrap();
        assert_eq!((data.name.as_str(), data.artist.as_str(), data.artist_uri.as_str()), ("Album 7", "Fog Trio, 2020", "spotify:artist:a2"));
        assert_eq!((p.rows.len(), p.total, p.next), (50, 60, Some(50)));
        assert_eq!(api.album_songs("b7", 50).unwrap().rows[0].position, 50);
        let a = api.artist("a2", "").unwrap();
        // Out of the 10 found, only the artist's own get in.
        assert_eq!((a.data.name.as_str(), a.songs.len(), a.albums.len(), a.singles.len()), ("Fog Trio 2", 2, 10, 4));
        assert_eq!(a.more, [Some(10), None]);
        // With the name known, the search brings the artist too.
        let asked = fake.received_count("/artists/a2 ");
        assert_eq!(api.artist("a2", &a.data.name).unwrap().data, a.data);
        assert_eq!(fake.received_count("/artists/a2 "), asked);
        assert_eq!(a.songs[0].album_uri, "spotify:album:b2");
    }

    #[test]
    fn reads_the_home_lists() {
        let fake = FakeApi::open(0, None);
        let api = api(&fake);
        assert_eq!(api.recent().unwrap().len(), 50);
        assert_eq!(api.top_items("tracks").unwrap().len(), 20);
        assert_eq!(api.top_items("artists").unwrap()[0].uri, "spotify:artist:a0");
    }

    #[test]
    fn old_login_asks_for_new_permissions() {
        let fake = FakeApi::open(0, None);
        fake.respond(400, "", json!({"access_token": "a", "scope": "user-library-read"}));
        assert_eq!(api(&fake).liked(0).unwrap_err(), ApiError::NewPermission);
        fake.respond(400, "", json!({"access_token": "a", "scope": SCOPES}));
        assert!(api(&fake).liked(0).is_ok());
    }

    #[test]
    fn searches_songs_artists_and_albums() {
        let fake = FakeApi::open(0, None);
        let api = api(&fake);
        let r = api.search_for("chá & lua", &KINDS, 0).unwrap();
        assert_eq!(fake.received_count("/search?q=ch%C3%A1+%26+lua&type=track%2Cartist%2Calbum%2Cplaylist&limit=10&offset=0"), 1);
        assert_eq!(r.iter().map(|p| p.rows.len()).collect::<Vec<_>>(), [10, 10, 10, 9]);
        assert_eq!((r[3].rows[0].track.uri.as_str(), r[3].rows[0].track.artist.as_str()), ("spotify:playlist:found0", "Someone Else"));
        assert_eq!(r[1].rows[0].track.uri, "spotify:artist:a0");
        assert_eq!(r[2].rows[0].track.artist, "Hana Sato, 2020");
        assert!(r[0].rows[0].track.thumb.ends_with("/cover/64/0") && r[0].rows[0].track.cover.ends_with("/cover/300/0"));
        assert_eq!(api.search_for("x", &["album"], 20).unwrap()[0].next, None);
    }

    #[test]
    fn many_threads_refresh_once_and_save() {
        let fake = FakeApi::open(0, None);
        let stored_lists = Arc::new(Mutex::new(vec![]));
        let g = stored_lists.clone();
        let api = Api::restore("abc", "old".into(), &Service::simulated(fake.port), Arc::new(move |r| g.lock().unwrap().push(r.to_string())));
        thread::scope(|s| for _ in 0..6 { s.spawn(|| api.liked(0).unwrap()); });
        assert_eq!((fake.received_count("/api/token"), fake.received_count("/me/tracks")), (1, 6));
        assert_eq!(*stored_lists.lock().unwrap(), ["new"]);
    }

    #[test]
    fn asks_for_the_full_answer_when_fields_come_back_empty() {
        let fake = FakeApi::open(0, None);
        fake.respond(200, "", json!({"total": 130, "items": [{}, {}]}));
        assert_eq!(api(&fake).songs("p0", 0).unwrap().rows.len(), 98);
        assert_eq!((fake.received_count("fields="), fake.received_count("/items")), (1, 2));
    }

    #[test]
    fn plays_on_the_right_device() {
        let fake = FakeApi::open(0, None);
        let api = api(&fake);
        api.play_context("spotify:playlist:p0", 7).unwrap();
        assert_eq!(fake.received_count("PUT /me/player/play?device_id=here"), 1);
        assert_eq!(fake.received_count(r#""offset":{"position":7}"#), 1);
        api.play_context("spotify:playlist:p0", 8).unwrap();
        assert_eq!(fake.received_count("/me/player/devices"), 1);
        // Spotify forgot this device: looks for it again.
        fake.respond(404, "", json!({}));
        api.play_context("spotify:playlist:p0", 9).unwrap();
        assert_eq!(fake.received_count("/me/player/devices"), 2);
        fake.respond(404, "", json!({}));
        fake.respond(200, "", json!({"devices": []}));
        assert_eq!(api.play_context("spotify:playlist:p0", 7), Err(ApiError::DeviceMissing));
    }

    #[test]
    fn errors_become_clear_notices() {
        let fake = FakeApi::open(0, None);
        let api = api(&fake);
        api.account_and_playlists(None).unwrap();
        // Access expired early: renews once and carries on.
        fake.respond(401, "", Value::Null);
        assert!(api.liked(0).is_ok());
        assert_eq!(fake.received_count("/api/token"), 2);
        fake.respond(429, "Retry-After: 300\r\n", json!({}));
        let e = api.liked(0).unwrap_err();
        assert_eq!(e, ApiError::RateLimit { seconds: 300 });
        assert!(e.to_string().contains("5 minutes"));
        // Until then that part is left alone, and the rest goes on.
        let asked = fake.received_count("/me/tracks");
        assert!(matches!(api.liked(50), Err(ApiError::RateLimit { seconds: 299..=300 })));
        assert_eq!(fake.received_count("/me/tracks"), asked);
        assert!(api.top_items("tracks").is_ok());
        api.resting.lock().unwrap().clear();
        fake.respond(403, "", json!({}));
        assert_eq!(api.liked(0).unwrap_err(), ApiError::Refused);
        api.access.lock().unwrap().expires = Instant::now();
        fake.respond(400, "", json!({"error": "invalid_grant"}));
        assert_eq!(api.liked(0).unwrap_err(), ApiError::LoginExpired);
        let outside = Api::restore("abc", "x".into(), &Service::simulated(1), Arc::new(|_| {}));
        assert_eq!(outside.liked(0).unwrap_err(), ApiError::Offline);
    }
}
