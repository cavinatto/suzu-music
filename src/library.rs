//! Saved login, song lists, and artist and album pages.
//!
//! The screen reads what is already stored right away, without the internet. This part runs in
//! another thread and only downloads what is missing or changed on Spotify.

use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, mpsc::{Receiver, RecvTimeoutError, TryRecvError}},
    thread,
    time::{Duration, Instant},
};

use chrono::NaiveDate;
use keyring::Entry;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    api::{self, Account, Api, ApiError, Artist, Device, KINDS, Login, Page, Playlist, Row, SaveLogin, Service},
    history::History,
    shelves::{self, Kind, Releases, Shelf},
    soloist,
    state::{PlayerState, Repeat, Track},
    storage,
};

/// Soloist only knows a playlist's original order, and does not open Liked Songs.
/// In those cases a list of tracks is sent, with this limit.
pub const MAX_TRACKS: usize = 500;
/// Songs handed straight to Soloist while the Web API does not answer. They go one by one.
const MAX_HERE: usize = 30;
/// An artist page only comes from Spotify again after this many days, or with F5.
const ARTIST_DAYS: i64 = 7;
/// Artists asked about each day, for the new releases.
const RELEASES_PER_DAY: usize = 4;
/// Between requests nobody is waiting for.
const PAUSE: Duration = Duration::from_millis(if cfg!(test) { 5 } else { 1000 });
/// Parts of a list downloaded at the same time.
const PARALLEL: usize = 4;
/// A list or the recently played songs asked less than this ago are taken as they are. F5 always asks.
const FRESH: Duration = Duration::from_secs(600);
/// Longest time between looks at what another device is doing.
const REMOTE_PAUSE: f64 = 10_000.0;

pub enum Request {
    LogIn(String),
    Cancel,
    LogOut,
    ClearHistory,
    /// Refreshes the recently played songs.
    Home,
    /// Plays these songs, in this order.
    PlayTracks(Vec<String>),
    /// Everything again, even what is recent.
    Reload,
    /// The person opened the saved albums or the followed artists.
    Shelf,
    /// Downloads the open list, if it was never downloaded or has changed.
    Check(ListId),
    CheckArtist(String),
    /// Even if the stored page is recent.
    RefreshArtist(String),
    /// The next albums, or singles.
    MoreOfArtist(String, bool),
    SaveConfig,
    /// The song's place in the original list.
    Play(u64),
    Search(String),
    /// More results for one of the `KINDS`.
    SearchMore(usize),
    PlayArtist(String),
    /// Likes or unlikes. The screen has already changed.
    Like(Track, bool),
    Follow(String, bool),
    AddToPlaylist(String, Track),
    RemoveFromPlaylist(String, String),
    /// Playlist, place of the song, and the place it goes before.
    MoveSong(String, u64, u64),
    /// Name, and a song to start with.
    CreatePlaylist(String, Option<Track>),
    RenamePlaylist(String, String),
    /// The screen has already changed.
    DeletePlaylist(String),
    /// A song was heard on this computer.
    Played(Track),
    Devices,
    /// Moves the sound to a device, or back here with `None`.
    Transfer(Option<Device>),
    /// The player's buttons, while another device plays.
    Remote(soloist::Request),
}

impl Remote {
    pub fn set_volume(&mut self, volume: u8) {
        self.state.volume = volume;
        self.wanted_volume = Some(volume);
    }
}

/// Another device the person picked, and what it is playing.
#[derive(Clone)]
pub struct Remote {
    pub device: Device,
    pub state: PlayerState,
    since: Instant,
    /// Volume not sent yet. Dragging the slider asks many times, and only the last one matters.
    wanted_volume: Option<u8>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Phase {
    #[default]
    LoggedOut,
    Waiting,
    LoggedIn,
}

/// The song list open on screen.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ListId {
    #[default]
    Nothing,
    Liked,
    /// The playlist's id.
    Playlist(String),
    /// The album's address, like spotify:album:ID.
    Album(String),
}

/// Columns that sort the list, in screen order.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Column {
    #[default]
    Number,
    Name,
    Album,
    Date,
    Time,
}

impl Column {
    pub fn from_index(n: i64) -> Self {
        [Self::Number, Self::Name, Self::Album, Self::Date, Self::Time][n.clamp(0, 4) as usize]
    }
}

/// Column, and whether it goes from high to low (arrow down).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SortOrder {
    pub column: Column,
    pub descending: bool,
}

/// A full list, already downloaded.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct StoredList {
    /// The playlist's version on Spotify when it was downloaded.
    version: String,
    /// Also counts unavailable songs.
    total: u64,
    album: Track,
    rows: Vec<Row>,
}

impl StoredList {
    fn has(&self, uri: &str) -> bool {
        self.rows.iter().any(|r| r.track.uri == uri)
    }

    fn insert(&mut self, position: u64, track: Track) {
        for r in &mut self.rows {
            r.position += u64::from(r.position >= position);
        }
        let added = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
        self.rows.push(Row { position, track, added });
        self.rows.sort_by_key(|r| r.position);
        self.total += 1;
    }

    /// Every copy of the song, as Spotify does.
    fn remove(&mut self, uri: &str) {
        let gone: Vec<u64> = self.rows.iter().filter(|r| r.track.uri == uri).map(|r| r.position).collect();
        self.rows.retain(|r| r.track.uri != uri);
        for r in &mut self.rows {
            r.position -= gone.iter().filter(|g| **g < r.position).count() as u64;
        }
        self.total -= gone.len() as u64;
    }

    /// `before` counts the places as they were before the move, like Spotify.
    fn move_song(&mut self, from: u64, before: u64) {
        for r in &mut self.rows {
            r.position = match r.position {
                p if p == from => if before > from { before - 1 } else { before },
                p if p > from && p < before => p - 1,
                p if p >= before && p < from => p + 1,
                p => p,
            };
        }
        self.rows.sort_by_key(|r| r.position);
    }
}

/// What stays on the computer so the app opens already filled.
#[derive(Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    account: Account,
    playlists: Vec<Playlist>,
    home: [Vec<Track>; 3],
    #[serde(default)]
    home_day: NaiveDate,
    #[serde(default)]
    releases: Releases,
    lists: Vec<(ListId, Arc<StoredList>)>,
    #[serde(default)]
    albums: Vec<Track>,
    #[serde(default)]
    followed: Vec<Track>,
}

#[derive(Default)]
pub struct Found {
    pub items: Vec<Track>,
    pub next: Option<u64>,
}

/// An artist page and the day it came from Spotify.
type StoredArtist = (NaiveDate, Artist);

pub struct Shortcut {
    pub list: ListId,
    pub name: String,
    pub cover: String,
}

#[derive(Default)]
pub struct Library {
    pub phase: Phase,
    pub client_id: String,
    pub notice: String,
    /// Short confirmation, taken by the screen.
    pub toast: String,
    pub account: Account,
    pub playlists: Vec<Playlist>,
    /// The albums the person saved and the artists they follow.
    pub albums: Vec<Track>,
    pub followed: Vec<Track>,
    /// Playlists opened from the search, which are not in the library.
    visited: Vec<Playlist>,
    /// Ids of the playlists whose songs Spotify did not hand over.
    closed: HashSet<String>,
    pub sort: SortOrder,
    /// Ids of the playlists at the top of the sidebar, in this order.
    pub pinned: Vec<String>,
    /// Ids of the playlists the person does not want to see for now.
    pub hidden: Vec<String>,
    pub show_hidden: bool,
    pub sidebar_closed: bool,
    pub liked_uris: Arc<HashSet<String>>,
    /// Whether the person follows the artists already seen.
    pub following: HashMap<String, bool>,
    pub history: History,
    pub devices: Vec<Device>,
    pub remote: Option<Remote>,
    /// Recently played, top songs and top artists.
    pub home: [Vec<Track>; 3],
    /// When the account and the top songs and artists were last asked. They barely change in a day.
    home_day: NaiveDate,
    /// When the recently played songs and each list were last asked, to not ask again right after.
    recent_at: Option<Instant>,
    checked: HashMap<ListId, Instant>,
    /// The saved albums and followed artists were asked since the app opened.
    shelf_seen: bool,
    /// All of the home page, in order. A new one takes its place when anything changes.
    pub shelves: Arc<Vec<Shelf>>,
    /// The day and the number of lists the shelves of the day were made with.
    day: (NaiveDate, usize, Vec<Shelf>),
    releases: Releases,
    pub current: ListId,
    /// Name, artist and cover of the open album.
    pub album: Track,
    pub artist: Artist,
    pub open_artist_uri: String,
    /// Changes with every list opened, so the screen knows when to go back to the top.
    pub version: u32,
    /// Changes when `rows` changes.
    pub revision: u32,
    /// Already in screen order.
    pub rows: Vec<Row>,
    pub loading: bool,
    pub search: String,
    /// Changes with every new search.
    pub search_version: u32,
    /// One for each of the `KINDS`.
    pub found: [Found; 4],
    stored_lists: HashMap<ListId, Arc<StoredList>>,
    artists: HashMap<String, StoredArtist>,
    /// One file per artist page already seen.
    artists_folder: PathBuf,
    /// Changes on logout, so anything still downloading does not count for the next account.
    session: u32,
}

impl Library {
    pub fn playlist(&self) -> Option<&Playlist> {
        let ListId::Playlist(id) = &self.current else { return None };
        self.playlists.iter().chain(&self.visited).find(|p| p.id == *id)
    }

    fn playlist_mut(&mut self, id: &str) -> Option<&mut Playlist> {
        self.playlists.iter_mut().chain(&mut self.visited).find(|p| p.id == id)
    }

    /// The open playlist belongs to someone else, and Spotify did not hand over its songs.
    pub fn is_closed(&self) -> bool {
        self.playlist().is_some_and(|p| self.closed.contains(&p.id))
    }

    /// Liked Songs and the person's own playlists, which say what they like.
    fn is_theirs(&self, list: &ListId) -> bool {
        match list {
            ListId::Liked => true,
            ListId::Playlist(id) => self.playlists.iter().any(|p| p.own && p.id == *id),
            _ => false,
        }
    }

    /// Keeps the name and cover of a playlist found by the search, so its page can open.
    fn visit(&mut self, id: &str) {
        if self.playlists.iter().chain(&self.visited).any(|p| p.id == id) {
            return;
        }
        if let Some(t) = self.found[3].items.iter().find(|t| uri_id(&t.uri) == id) {
            self.visited.push(Playlist {
                id: id.into(), name: t.name.clone(), own: false, version: String::new(),
                owner: t.artist.clone(), thumb: t.thumb.clone(), cover: t.cover.clone(),
            });
        }
    }

    /// Address Spotify can play in the same order as the screen, if there is one.
    pub fn context(&self) -> Option<String> {
        match &self.current {
            ListId::Album(uri) => Some(uri.clone()),
            _ => self.playlist().filter(|_| self.rows.is_empty() || self.sort == SortOrder::default()).map(|p| format!("spotify:playlist:{}", p.id)),
        }
    }

    /// Shows what is already downloaded right away. The caller then asks for a check.
    pub fn open(&mut self, current: ListId) {
        if let ListId::Playlist(id) = &current {
            self.visit(id);
        }
        self.current = current;
        self.version += 1;
        self.notice.clear();
        self.album = Track::default();
        self.rows.clear();
        self.revision += 1;
        self.loading = self.phase == Phase::LoggedIn && !self.is_closed();
        self.show_stored();
    }

    fn show_stored(&mut self) {
        if let Some(g) = self.stored_lists.get(&self.current) {
            self.rows.clone_from(&g.rows);
            self.album.clone_from(&g.album);
            self.loading = false;
            self.sort_rows();
        }
    }

    /// The songs of the lists that say what the person likes.
    fn saved(&self) -> impl Iterator<Item = &Row> {
        let mut lists: Vec<_> = self.stored_lists.iter().filter(|(id, _)| self.is_theirs(id)).collect();
        // Liked Songs first, and always in the same order, so the day's draw does not change.
        lists.sort_by_key(|(id, _)| match id { ListId::Playlist(id) => id.as_str(), _ => "" });
        lists.into_iter().flat_map(|(_, list)| &list.rows)
    }

    /// Builds the home page. The shelves of the day only change with the day, or when a list arrives.
    fn set_up_home(&mut self) {
        let today = chrono::Local::now().date_naive();
        let lists = self.stored_lists.keys().filter(|id| self.is_theirs(id)).count();
        if (self.day.0, self.day.1) != (today, lists) {
            let heard = self.history.plays.iter().map(|p| p.track.uri.as_str()).collect();
            self.day = (today, lists, shelves::of_the_day(self.saved(), &heard, today));
        }
        let [recent, songs, artists] = self.home.clone();
        // The last albums heard, without the ones the shortcuts already show.
        let shown: Vec<_> = self.shortcuts().into_iter().map(|s| s.list).collect();
        let mut seen = HashSet::new();
        let albums: Vec<_> = self.history.plays.iter().map(|p| &p.track)
            .filter(|t| !t.album_uri.is_empty() && seen.insert(t.album_uri.as_str()) && !shown.contains(&ListId::Album(t.album_uri.clone())))
            .take(20).map(shelves::album_of).collect();
        let mut home = vec![
            Shelf::new("On repeat", Kind::Columns, songs),
            Shelf::new("Jump back in", Kind::Albums, albums),
            Shelf::new("Recently played", Kind::Songs, recent),
        ];
        home.extend(shelves::just_released(&self.releases, today));
        home.extend(self.day.2.iter().cloned());
        home.push(Shelf::new("Top artists this month", Kind::Artists, artists));
        home.retain(|s| !s.items.is_empty());
        if *self.shelves != home {
            self.shelves = Arc::new(home);
        }
    }

    /// Shortcuts at the top of the home page: Liked Songs and, in turns, the last albums heard and
    /// the playlists. The ones that are not pinned take turns through the days.
    pub fn shortcuts(&self) -> Vec<Shortcut> {
        let day = chrono::Datelike::num_days_from_ce(&chrono::Local::now().date_naive()) as usize;
        let playlist = |p: &Playlist| Shortcut { list: ListId::Playlist(p.id.clone()), name: p.name.clone(), cover: p.cover.clone() };
        let (pinned, mut others): (Vec<_>, Vec<_>) = self.sidebar().into_iter().filter(|p| !self.hidden.contains(&p.id)).partition(|p| self.pinned.contains(&p.id));
        if !others.is_empty() {
            let turn = day % others.len();
            others.rotate_left(turn);
        }
        let mut seen = HashSet::new();
        let mut albums = self.history.plays.iter().map(|p| &p.track)
            .filter(|t| !t.album_uri.is_empty() && seen.insert(t.album_uri.as_str()))
            .map(|t| Shortcut { list: ListId::Album(t.album_uri.clone()), name: t.album.clone(), cover: t.cover.clone() });
        let mut playlists = pinned.into_iter().chain(others).map(playlist);
        let mut shortcuts = vec![Shortcut { list: ListId::Liked, name: "Liked Songs".into(), cover: String::new() }];
        while shortcuts.len() < 8 {
            let before = shortcuts.len();
            shortcuts.extend(albums.next());
            shortcuts.extend(playlists.next());
            if shortcuts.len() == before { break }
        }
        shortcuts.truncate(8);
        shortcuts
    }

    fn artist_file(&self, uri: &str) -> PathBuf {
        // Only letters and numbers, so the address never leaves the folder.
        self.artists_folder.join(uri_id(uri).chars().filter(char::is_ascii_alphanumeric).collect::<String>()).with_extension("json")
    }

    fn store_artist(&mut self, uri: &str, artist: Artist) {
        if self.open_artist_uri == uri {
            self.artist = artist.clone();
        }
        let stored = (chrono::Local::now().date_naive(), artist);
        // Without the file, it only asks again next time.
        let _ = fs::create_dir_all(&self.artists_folder).and_then(|()| storage::save(&self.artist_file(uri), &stored));
        self.artists.insert(uri.into(), stored);
    }

    /// What is already stored of an artist, to show while Spotify answers, or if it does not.
    fn known_artist(&self, uri: &str) -> Artist {
        let mut seen = HashSet::new();
        let songs: Vec<Track> = self.saved().map(|r| &r.track).chain(self.history.plays.iter().map(|p| &p.track))
            .filter(|t| t.artist_uri == uri && seen.insert(t.uri.as_str())).take(10).cloned().collect();
        let photo = self.home[2].iter().find(|a| a.uri == uri);
        // Guests come in the same text, and a song without them has the name alone.
        let name = photo.map(|a| &a.name).or_else(|| songs.iter().map(|t| &t.artist).min_by_key(|a| a.len())).cloned().unwrap_or_default();
        let cover = photo.or(songs.first()).map(|t| t.cover.clone()).unwrap_or_default();
        let uri = if name.is_empty() { String::new() } else { uri.into() };
        Artist { data: Track { uri, name, cover, ..Track::default() }, songs, ..Artist::default() }
    }

    pub fn open_artist(&mut self, uri: &str) {
        if !self.artists.contains_key(uri)
            && let Some(stored) = fs::read(self.artist_file(uri)).ok().and_then(|t| serde_json::from_slice(&t).ok())
        {
            self.artists.insert(uri.into(), stored);
        }
        self.artist = self.artists.get(uri).map_or_else(|| self.known_artist(uri), |(_, artist)| artist.clone());
        self.open_artist_uri = uri.into();
        self.notice.clear();
    }

    /// Click on a column title: picks the column, or flips the one already picked.
    pub fn sort_by_column(&mut self, column: Column) {
        self.sort = if self.sort.column == column {
            SortOrder { column, descending: !self.sort.descending }
        } else {
            // With dates, people nearly always want the latest.
            SortOrder { column, descending: column == Column::Date }
        };
        self.version += 1;
        self.sort_rows();
    }

    /// Albums always keep their own order.
    fn sort_rows(&mut self) {
        self.revision += 1;
        let sort = if matches!(self.current, ListId::Album(_)) { SortOrder::default() } else { self.sort };
        let l = &mut self.rows;
        l.sort_by_key(|l| l.position);
        match sort.column {
            Column::Number => {}
            Column::Name => l.sort_by_cached_key(|l| sort_key(&l.track.name)),
            Column::Album => l.sort_by_cached_key(|l| sort_key(&l.track.album)),
            Column::Date => l.sort_by(|a, b| a.added.cmp(&b.added)),
            Column::Time => l.sort_by(|a, b| a.track.duration_ms.total_cmp(&b.track.duration_ms)),
        }
        if sort.descending {
            l.reverse();
        }
    }

    /// The sidebar's order: pinned, the rest and, if asked for, the hidden ones.
    pub fn sidebar(&self) -> Vec<&Playlist> {
        let hidden = |p: &&Playlist| self.hidden.contains(&p.id);
        let pinned = self.pinned.iter().filter_map(|id| self.playlists.iter().find(|p| p.id == *id)).filter(|p| !hidden(p));
        let rest = self.playlists.iter().filter(|p| !self.pinned.contains(&p.id)).filter(|p| !hidden(p));
        pinned.chain(rest).chain(self.playlists.iter().filter(|p| self.show_hidden && hidden(p))).collect()
    }

    pub fn delete_playlist(&mut self, id: &str) {
        self.playlists.retain(|p| p.id != id);
        self.pinned.retain(|p| p != id);
        self.hidden.retain(|h| h != id);
        self.stored_lists.remove(&ListId::Playlist(id.into()));
    }

    pub fn toggle_pinned(&mut self, id: &str) {
        self.hidden.retain(|h| h != id);
        toggle(&mut self.pinned, id);
    }

    pub fn toggle_hidden(&mut self, id: &str) {
        self.pinned.retain(|p| p != id);
        toggle(&mut self.hidden, id);
    }

    /// A song already known by this app.
    pub fn find_track(&self, uri: &str) -> Option<Track> {
        let in_rows = self.rows.iter().map(|r| &r.track);
        let elsewhere = self.home.iter().flatten().chain(&self.artist.songs).chain(self.found.iter().flat_map(|f| &f.items))
            .chain(self.history.plays.iter().map(|p| &p.track));
        in_rows.chain(elsewhere).find(|t| t.uri == uri).cloned()
    }

    /// Changes a downloaded list and, if it is open, the screen.
    fn edit(&mut self, id: &ListId, f: impl FnOnce(&mut StoredList)) {
        if let Some(list) = self.stored_lists.get_mut(id) {
            f(Arc::make_mut(list));
            if *id == self.current {
                self.show_stored();
            }
        }
    }

    pub fn set_liked(&mut self, track: &Track, like: bool) {
        let uris = Arc::make_mut(&mut self.liked_uris);
        if like { uris.insert(track.uri.clone()) } else { uris.remove(&track.uri) };
        self.edit(&ListId::Liked, |l| match like {
            true if l.has(&track.uri) => {}
            true => l.insert(0, track.clone()),
            false => l.remove(&track.uri),
        });
    }

    /// The heart of the open artist page, and the list of artists.
    pub fn set_following(&mut self, uri: &str, follow: bool) {
        self.following.insert(uri.into(), follow);
        self.followed.retain(|a| a.uri != uri);
        if follow && let Some((_, artist)) = self.artists.get(uri) {
            self.followed.insert(0, artist.data.clone());
        }
    }

    pub fn remove_from(&mut self, playlist: &str, uri: &str) {
        self.edit(&ListId::Playlist(playlist.into()), |l| l.remove(uri));
    }

    pub fn move_in(&mut self, playlist: &str, from: u64, before: u64) {
        self.edit(&ListId::Playlist(playlist.into()), |l| l.move_song(from, before));
    }

    /// After a change made here, the stored list is already the new version.
    fn set_version(&mut self, playlist: &str, version: String) {
        if let Some(p) = self.playlist_mut(playlist) {
            p.version.clone_from(&version);
        }
        if let Some(l) = self.stored_lists.get_mut(&ListId::Playlist(playlist.into())) {
            Arc::make_mut(l).version = version;
        }
    }

    fn update_liked_uris(&mut self) {
        self.liked_uris = Arc::new(self.stored_lists.get(&ListId::Liked)
            .map(|l| l.rows.iter().map(|r| r.track.uri.clone()).collect()).unwrap_or_default());
    }

    /// First list not downloaded yet, or changed on Spotify.
    fn next_missing(&self) -> Option<ListId> {
        if !self.stored_lists.contains_key(&ListId::Liked) {
            return Some(ListId::Liked);
        }
        self.playlists.iter().filter(|p| p.own && !self.hidden.contains(&p.id)).map(|p| (ListId::Playlist(p.id.clone()), &p.version))
            .find(|(a, version)| self.stored_lists.get(a).is_none_or(|g| g.version != **version)).map(|(a, _)| a)
    }

    fn store(&mut self, current: ListId, mut list: StoredList) {
        if let ListId::Playlist(id) = &current {
            list.version = self.playlists.iter().chain(&self.visited).find(|p| p.id == *id).map(|p| p.version.clone()).unwrap_or_default();
        }
        let on_screen = current == self.current;
        let liked = current == ListId::Liked;
        list.rows.shrink_to_fit();
        self.stored_lists.insert(current, Arc::new(list));
        if liked {
            self.update_liked_uris();
        }
        if on_screen {
            self.show_stored();
        }
    }

    fn file(&self) -> Saved {
        Saved {
            account: self.account.clone(),
            playlists: self.playlists.clone(),
            home: self.home.clone(),
            home_day: self.home_day,
            releases: self.releases.clone(),
            lists: self.stored_lists.iter().filter(|(a, _)| match a {
                ListId::Playlist(id) => self.playlists.iter().any(|p| p.id == *id),
                a => **a == ListId::Liked,
            }).map(|(a, g)| (a.clone(), g.clone())).collect(),
            albums: self.albums.clone(),
            followed: self.followed.clone(),
        }
    }
}

/// Asks what a few of the person's artists released, other ones each day. True if anything arrived.
/// Spotify answers few of these: asking for all at once closes the artist pages for hours.
fn look_for_releases(api: &Api, data: &Mutex<Library>, file: &Path, session: u32) -> bool {
    let today = chrono::Local::now().date_naive();
    let mut artists = {
        let mut b = data.lock().unwrap();
        if b.session != session || b.releases.looked_at == today {
            return false;
        }
        // Counts as done even if it fails, so it only tries again tomorrow.
        b.releases.looked_at = today;
        shelves::followed(&b.home[2], b.saved())
    };
    save_lists(data, file, session);
    if !artists.is_empty() {
        let turn = chrono::Datelike::num_days_from_ce(&today) as usize * RELEASES_PER_DAY % artists.len();
        artists.rotate_left(turn);
    }
    let mut found = vec![];
    for uri in artists.iter().take(RELEASES_PER_DAY) {
        let Ok(new) = api.releases(uri_id(uri)) else { break };
        found.extend(new);
        thread::sleep(PAUSE * 30);
        if data.lock().unwrap().session != session {
            return false;
        }
    }
    let mut b = data.lock().unwrap();
    if b.session != session || found.is_empty() {
        return false;
    }
    b.releases.found.retain(|old| found.iter().all(|new| new.album.uri != old.album.uri));
    b.releases.found.extend(found);
    // Old ones never show.
    let oldest = (today - chrono::Days::new(120)).to_string();
    b.releases.found.retain(|r| r.date > oldest);
    b.set_up_home();
    true
}

fn toggle(ids: &mut Vec<String>, id: &str) {
    match ids.iter().position(|i| i == id) {
        Some(i) => { ids.remove(i); }
        None => ids.push(id.into()),
    }
}

/// "É Isso" stays with the names in E, and case does not matter.
pub fn sort_key(text: &str) -> String {
    text.trim().to_lowercase().chars().map(|c| match c {
        'á' | 'à' | 'â' | 'ã' | 'ä' | 'å' => 'a',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' => 'i',
        'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
        'ú' | 'ù' | 'û' | 'ü' => 'u',
        'ç' => 'c',
        'ñ' => 'n',
        _ => c,
    }).collect()
}

/// Downloads the whole list, or `None` if `keep_going` says to stop halfway.
/// `first` gets the first part, so something shows up early.
fn download(api: &Api, current: &ListId, keep_going: impl Fn() -> bool, first: impl FnOnce(&[Row], &Track)) -> Result<Option<StoredList>, ApiError> {
    let part = |offset| match current {
        ListId::Playlist(id) => api.songs(id, offset),
        ListId::Album(uri) => api.album_songs(uri_id(uri), offset),
        _ => api.liked(offset),
    };
    let (album, Page { mut rows, total, next }) = match current {
        ListId::Album(uri) => api.album(uri_id(uri))?,
        _ => (Track::default(), part(0)?),
    };
    first(&rows, &album);
    let step = if matches!(current, ListId::Playlist(_)) { 100 } else { 50 };
    let offsets: Vec<u64> = next.map(|p| (p..total).step_by(step).collect()).unwrap_or_default();
    for chunk in offsets.chunks(PARALLEL) {
        if !keep_going() {
            return Ok(None);
        }
        let parts = thread::scope(|s| {
            let requests: Vec<_> = chunk.iter().map(|i| s.spawn(|| part(*i))).collect();
            requests.into_iter().map(api::join).collect::<Result<Vec<_>, _>>()
        })?;
        rows.extend(parts.into_iter().flat_map(|p| p.rows));
    }
    Ok(Some(StoredList { version: String::new(), total, album, rows }))
}

/// Only one thread touches the lists file at a time.
static LISTS_FILE: Mutex<()> = Mutex::new(());

fn save_lists(data: &Mutex<Library>, file: &Path, session: u32) {
    let _turn = LISTS_FILE.lock().unwrap();
    let lists = {
        let b = data.lock().unwrap();
        // The person logged out: nothing of theirs may come back to the computer.
        if b.session != session {
            return;
        }
        b.file()
    };
    // Without the file the app just opens slower, so it is not worth a notice.
    let _ = storage::save(file, &lists);
}

pub struct Controller<F: Fn() + Clone + Send + Sync + 'static> {
    pub data: Arc<Mutex<Library>>,
    pub notify: F,
    pub requests: Receiver<Request>,
    pub service: Service,
    pub browser: fn(&str) -> bool,
    pub vault: Arc<Entry>,
    pub file: PathBuf,
    pub lists_file: PathBuf,
    pub history_file: PathBuf,
    pub api: Option<Api>,
    /// Downloads the playlists before the person opens them.
    pub prefetch: bool,
    /// Asks this computer's Soloist directly. False if it cannot play now.
    pub player: Box<dyn Fn(soloist::Request) -> bool + Send>,
}

impl<F: Fn() + Clone + Send + Sync + 'static> Controller<F> {
    pub fn run(mut self) {
        self.restore();
        loop {
            // While another device plays, asks now and then what it is doing, and right after each song ends.
            let wait = self.lock_library().remote.as_ref().map_or(Duration::from_secs(3600), |r| {
                let left = r.state.track.as_ref().filter(|_| r.state.playing).map(|t| t.duration_ms - r.state.position_ms(crate::state::now_ms()) + 500.0);
                Duration::from_millis(left.unwrap_or(REMOTE_PAUSE).clamp(2000.0, REMOTE_PAUSE) as u64)
            });
            let request = match self.requests.recv_timeout(wait) {
                Ok(request) => request,
                Err(RecvTimeoutError::Timeout) => {
                    self.refresh_remote();
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => return,
            };
            match request {
                Request::LogIn(client_id) => self.log_in(&client_id),
                Request::Cancel => {}
                Request::LogOut => self.log_out(String::new()),
                Request::ClearHistory => {
                    self.forget_lyrics();
                    self.change(|b| b.history.erase());
                }
                Request::Home => {
                    if self.lock_library().recent_at.is_none_or(|at| at.elapsed() >= FRESH) {
                        self.refresh_recent();
                    }
                    let stale = self.lock_library().releases.looked_at != chrono::Local::now().date_naive();
                    if let Some(api) = self.api.clone().filter(|_| self.prefetch && stale) {
                        self.prefetch_lists(api);
                    }
                }
                Request::Reload => self.load(true),
                Request::Shelf => if !self.lock_library().shelf_seen {
                    self.load_albums_and_artists();
                    self.save_lists();
                },
                Request::Check(current) => {
                    let fresh = {
                        let b = self.lock_library();
                        b.stored_lists.contains_key(&current) && b.checked.get(&current).is_some_and(|at| at.elapsed() < FRESH)
                    };
                    if !fresh {
                        self.check(&current);
                    }
                }
                Request::CheckArtist(uri) => self.check_artist(&uri, false),
                Request::RefreshArtist(uri) => self.check_artist(&uri, true),
                Request::MoreOfArtist(uri, singles) => self.more_of_artist(&uri, singles),
                Request::SaveConfig => self.save_config(),
                Request::Play(position) => self.play(position),
                Request::PlayTracks(uris) => self.start(|api| api.play_tracks(&uris), &uris),
                Request::PlayArtist(uri) => {
                    let songs: Vec<_> = self.lock_library().artists.get(&uri)
                        .map(|(_, a)| a.songs.iter().map(|t| t.uri.clone()).collect()).unwrap_or_default();
                    self.start(|api| api.play_artist(&uri), &songs);
                }
                Request::Search(text) => self.search_for(text),
                Request::SearchMore(kind) => self.search_more(kind),
                Request::Like(track, like) => {
                    if self.call_api(|api| api.set_saved(&track.uri, like)).is_none() {
                        self.change(|b| b.set_liked(&track, !like));
                    }
                    self.save_lists();
                }
                Request::Follow(uri, follow) => if self.call_api(|api| api.set_saved(&uri, follow)).is_none() {
                    self.change(|b| b.set_following(&uri, !follow));
                },
                Request::AddToPlaylist(id, track) => self.add_to_playlist(&id, &track),
                Request::RemoveFromPlaylist(id, uri) => {
                    let result = self.call_api(|api| api.remove_song(&id, &uri));
                    self.after_edit(&id, result);
                }
                Request::MoveSong(id, from, before) => {
                    let version = self.lock_library().playlists.iter().find(|p| p.id == id).map(|p| p.version.clone()).unwrap_or_default();
                    let result = self.call_api(|api| api.move_song(&id, from, before, &version));
                    self.after_edit(&id, result);
                }
                Request::CreatePlaylist(name, track) => self.create_playlist(&name, track),
                Request::RenamePlaylist(id, name) => if self.call_api(|api| api.rename_playlist(&id, &name)).is_some() {
                    self.change(|b| if let Some(p) = b.playlists.iter_mut().find(|p| p.id == id) { p.name = name });
                    self.save_lists();
                },
                Request::DeletePlaylist(id) => {
                    if self.call_api(|api| api.set_saved(&format!("spotify:playlist:{id}"), false)).is_none() && self.api.is_some() {
                        // It is still there, so it comes back, with the reason on screen.
                        let notice = self.lock_library().notice.clone();
                        self.load(true);
                        self.change(|b| b.notice = notice);
                    }
                    self.save_config();
                    self.save_lists();
                }
                Request::Played(track) => {
                    let at = chrono::Utc::now().timestamp_millis();
                    if self.api.is_some() {
                        self.change(|b| {
                            // Already knows it, without asking Spotify.
                            b.home[0].retain(|t| t.uri != track.uri);
                            b.home[0].insert(0, track.clone());
                            b.home[0].truncate(20);
                            b.history.add(track, at);
                            b.set_up_home();
                        });
                    }
                }
                Request::Devices => if let Some(devices) = self.call_api(Api::devices) {
                    self.change(|b| b.devices = devices);
                },
                Request::Transfer(device) => self.transfer(device),
                Request::Remote(command) => self.remote_command(command),
            }
        }
    }

    fn lock_library(&self) -> MutexGuard<'_, Library> {
        self.data.lock().unwrap()
    }

    fn change(&self, f: impl FnOnce(&mut Library)) {
        f(&mut self.lock_library());
        (self.notify)();
    }

    /// Makes a request to the API and shows the error, if any.
    fn call_api<T>(&mut self, f: impl FnOnce(&Api) -> Result<T, ApiError>) -> Option<T> {
        let result = f(self.api.as_ref()?);
        self.settle(result)
    }

    fn settle<T>(&mut self, result: Result<T, ApiError>) -> Option<T> {
        match result {
            Ok(v) => return Some(v),
            Err(e @ (ApiError::LoginExpired | ApiError::NewPermission)) => self.log_out(e.to_string()),
            Err(e) => self.change(|b| {
                b.notice = e.to_string();
                b.loading = false;
            }),
        }
        None
    }

    /// For what nobody clicked. The saved lists still work, so Spotify's limit is not worth a notice.
    fn settle_quietly<T>(&mut self, result: Result<T, ApiError>) -> Option<T> {
        if matches!(result, Err(ApiError::RateLimit { .. })) { None } else { self.settle(result) }
    }

    fn call_quietly<T>(&mut self, f: impl FnOnce(&Api) -> Result<T, ApiError>) -> Option<T> {
        let result = f(self.api.as_ref()?);
        self.settle_quietly(result)
    }

    /// Plays through the Web API or, if its limit was reached, `here` straight on this computer.
    fn start(&mut self, f: impl FnOnce(&Api) -> Result<(), ApiError>, here: &[String]) {
        let Some(result) = self.api.as_ref().map(f) else { return };
        let blocked = matches!(result, Err(ApiError::RateLimit { .. } | ApiError::DeviceMissing));
        let played = blocked && !here.is_empty() && self.lock_library().remote.is_none()
            && (self.player)(soloist::Request::PlayHere(here.iter().take(MAX_HERE).cloned().collect()));
        if played || self.settle(result).is_some() {
            self.change(|b| b.notice.clear());
        }
    }

    fn after_playing(&mut self, f: impl FnOnce(&Api) -> Result<(), ApiError>) {
        if self.call_api(f).is_some() {
            self.change(|b| b.notice.clear());
        }
    }

    // ---- Login ----

    /// Puts every refresh token Spotify sends into the vault.
    fn store(&self) -> SaveLogin {
        let (vault, data, notify, session) = (self.vault.clone(), self.data.clone(), self.notify.clone(), self.lock_library().session);
        Arc::new(move |refresh| {
            let mut b = data.lock().unwrap();
            if b.session != session {
                return;
            }
            if let Err(e) = vault.set_password(refresh) {
                b.notice = format!("Couldn't save the login in Windows: {e}");
                drop(b);
                notify();
            }
        })
    }

    fn restore(&mut self) {
        let text = fs::read_to_string(&self.file).unwrap_or_default();
        let config: Value = serde_json::from_str(&text).unwrap_or_default();
        let client_id = config["client_id"].as_str().unwrap_or_default().to_string();
        let sort = match config["sort"].as_array() {
            Some(o) => SortOrder { column: Column::from_index(o.first().and_then(Value::as_i64).unwrap_or(0)), descending: o.get(1) == Some(&json!(true)) },
            // Settings from before columns could sort.
            None if config["recentes_primeiro"] == true => SortOrder { column: Column::Date, descending: true },
            None => SortOrder::default(),
        };
        let ids = |name: &str| config[name].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(Into::into)).collect();
        self.change(|b| {
            b.client_id.clone_from(&client_id);
            b.sort = sort;
            b.pinned = ids("pinned");
            b.hidden = ids("hidden");
            b.sidebar_closed = config["sidebar_closed"] == true;
        });
        let artists_folder = self.lists_file.with_extension("artists");
        for file in fs::read_dir(&artists_folder).into_iter().flatten().flatten() {
            let old = file.metadata().and_then(|m| m.modified()).is_ok_and(|m| m.elapsed().is_ok_and(|t| t > Duration::from_secs(60 * 86_400)));
            if old {
                let _ = fs::remove_file(file.path());
            }
        }
        self.lock_library().artists_folder = artists_folder;
        self.lock_library().history = History::read(self.history_file.clone());
        let Some(saved) = self.vault.get_password().ok().filter(|_| !client_id.is_empty()) else { return };
        let lists: Saved = fs::read(&self.lists_file).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default();
        self.change(|b| {
            b.phase = Phase::LoggedIn;
            b.account = lists.account;
            b.playlists = lists.playlists;
            b.home = lists.home;
            b.home_day = lists.home_day;
            b.releases = lists.releases;
            b.albums = lists.albums;
            b.followed = lists.followed;
            b.stored_lists = lists.lists.into_iter().collect();
            b.update_liked_uris();
            b.set_up_home();
        });
        self.api = Some(Api::restore(&client_id, saved, &self.service, self.store()));
        // Nothing on the computer yet, or it comes from an older version.
        let first = self.lock_library().home_day == NaiveDate::default();
        self.load(first);
    }

    fn log_in(&mut self, client_id: &str) {
        match self.wait_for_login(client_id.trim()) {
            Ok(Some(api)) => {
                self.api = Some(api);
                self.save_config();
                self.load(true);
            }
            Ok(None) => self.change(|b| b.phase = Phase::LoggedOut),
            Err(e) => self.change(|b| {
                b.phase = Phase::LoggedOut;
                b.notice = e.to_string();
            }),
        }
    }

    fn save_config(&self) {
        let data = {
            let b = self.lock_library();
            json!({"client_id": b.client_id, "sort": [b.sort.column as u8, b.sort.descending],
                "pinned": b.pinned, "hidden": b.hidden, "sidebar_closed": b.sidebar_closed})
        };
        if let Err(e) = storage::save(&self.file, &data) {
            self.change(|b| b.notice = format!("Couldn't save the settings: {e}"));
        }
    }

    /// `None` if the person cancelled or closed the app.
    fn wait_for_login(&self, client_id: &str) -> Result<Option<Api>, ApiError> {
        let login = Login::new(client_id, &self.service)?;
        self.change(|b| {
            b.phase = Phase::Waiting;
            b.client_id = client_id.into();
            b.notice.clear();
        });
        if !(self.browser)(&login.address) {
            return Err(ApiError::Other("couldn't open the browser".into()));
        }
        let store = self.store();
        let deadline = Instant::now() + Duration::from_secs(300);
        while Instant::now() < deadline {
            if let Some(result) = login.check(&store) {
                return result.map(Some);
            }
            match self.requests.try_recv() {
                Ok(Request::Cancel) | Err(TryRecvError::Disconnected) => return Ok(None),
                _ => thread::sleep(Duration::from_millis(100)),
            }
        }
        Err(ApiError::Other("the login took more than 5 minutes".into()))
    }

    /// The stored lyrics also tell which songs were heard.
    fn forget_lyrics(&self) {
        let _ = fs::remove_dir_all(self.lists_file.with_file_name("lyrics"));
    }

    /// Erases the account's login and lists from the computer. With a `notice`, Spotify ended the
    /// login and the same person will be back, so their history and choices stay.
    fn log_out(&mut self, notice: String) {
        self.api = None;
        let left = notice.is_empty();
        if left {
            self.forget_lyrics();
            let mut b = self.lock_library();
            b.history.erase();
            b.pinned.clear();
            b.hidden.clear();
        }
        self.change(|b| *b = Library {
            pinned: std::mem::take(&mut b.pinned),
            hidden: std::mem::take(&mut b.hidden),
            history: std::mem::take(&mut b.history),
            artists_folder: std::mem::take(&mut b.artists_folder),
            sidebar_closed: b.sidebar_closed,
            client_id: std::mem::take(&mut b.client_id),
            version: b.version + 1,
            revision: b.revision + 1,
            search_version: b.search_version + 1,
            session: b.session + 1,
            sort: b.sort,
            notice,
            ..Library::default()
        });
        let _ = self.vault.delete_credential();
        if left {
            self.save_config();
        }
        let _turn = LISTS_FILE.lock().unwrap();
        let _ = fs::remove_file(&self.lists_file);
        let _ = fs::remove_dir_all(self.lists_file.with_extension("artists"));
    }

    // ---- Lists ----

    /// With `everything` false, what was already asked today is left as it is.
    fn load(&mut self, everything: bool) {
        let Some(api) = self.api.clone() else { return };
        let today = chrono::Local::now().date_naive();
        let known = {
            let b = self.lock_library();
            Some(b.account.clone()).filter(|a| !everything && b.home_day == today && !a.id.is_empty())
        };
        self.change(|b| {
            b.phase = Phase::LoggedIn;
            b.notice.clear();
            // Spotify may have opened them since.
            b.closed.clear();
        });
        let (playlists, recent, home) = thread::scope(|s| {
            let recent = s.spawn(|| api.recent());
            let home = if known.is_some() { vec![] } else { ["tracks", "artists"].map(|kind| s.spawn(|| api.top_items(kind))).into() };
            let playlists = api.account_and_playlists(known.as_ref());
            (playlists, api::join(recent), home.into_iter().map(api::join).collect::<Vec<_>>())
        });
        let playlists = if everything { self.settle(playlists) } else { self.settle_quietly(playlists) };
        let Some((account, playlists)) = playlists else { return };
        self.change(|b| {
            b.stored_lists.retain(|a, _| match a {
                ListId::Playlist(id) => playlists.iter().chain(&b.visited).any(|p| p.id == *id),
                _ => true,
            });
            // The versions just arrived, so the unchanged ones need no other request.
            for p in &playlists {
                let list = ListId::Playlist(p.id.clone());
                if b.stored_lists.get(&list).is_some_and(|l| l.version == p.version) {
                    b.checked.insert(list, Instant::now());
                }
            }
            b.account = account;
            b.playlists = playlists;
        });
        if let Some(recent) = self.settle_quietly(recent) {
            self.show_recent(recent);
        }
        let mut arrived = 0;
        for (place, tracks) in home.into_iter().enumerate() {
            if let Some(tracks) = self.settle_quietly(tracks) {
                arrived += 1;
                self.change(|b| b.home[place + 1] = tracks);
            }
        }
        if arrived == 2 {
            self.lock_library().home_day = today;
        }
        self.change(Library::set_up_home);
        let current = self.lock_library().current.clone();
        self.check(&current);
        if everything {
            self.load_albums_and_artists();
        }
        self.save_lists();
        if self.prefetch && self.api.is_some() {
            self.prefetch_lists(api);
        }
    }

    /// If the first page is the one already here, the rest did not change either.
    fn load_albums_and_artists(&mut self) {
        let same = |old: &[Track], page: &Page| old.len() as u64 == page.total && page.rows.iter().zip(old).all(|(r, t)| r.track.uri == t.uri);
        let empty = { let b = self.lock_library(); (b.albums.is_empty(), b.followed.is_empty()) };
        let old = self.lock_library().albums.clone();
        let albums = self.api.as_ref().map(|api| {
            let mut page = api.saved_albums(0)?;
            let mut albums = vec![];
            while !same(&old, &page) {
                albums.extend(page.rows.into_iter().map(|r| r.track));
                let Some(next) = page.next else { return Ok(Some(albums)) };
                page = api.saved_albums(next)?;
            }
            Ok(None)
        });
        let albums = albums.and_then(|a| if empty.0 { self.settle(a) } else { self.settle_quietly(a) });
        let old = self.lock_library().followed.clone();
        let followed = self.api.as_ref().map(|api| {
            let (mut page, mut after) = api.followed_artists("")?;
            let mut artists = vec![];
            while !same(&old, &page) {
                artists.extend(page.rows.into_iter().map(|r| r.track));
                let Some(last) = after else { return Ok(Some(artists)) };
                (page, after) = api.followed_artists(&last)?;
            }
            Ok(None)
        });
        let followed = followed.and_then(|f| if empty.1 { self.settle(f) } else { self.settle_quietly(f) });
        self.change(|b| {
            b.shelf_seen = albums.is_some() && followed.is_some();
            if let Some(albums) = albums.flatten() { b.albums = albums }
            if let Some(followed) = followed.flatten() { b.followed = followed }
        });
    }

    /// Slowly downloads the missing lists, so they open instantly later.
    fn prefetch_lists(&self, api: Api) {
        let (data, notify, file, session) = (self.data.clone(), self.notify.clone(), self.lists_file.clone(), self.lock_library().session);
        thread::spawn(move || {
            let mut downloaded = 0;
            loop {
                let target = {
                    let b = data.lock().unwrap();
                    if b.session != session {
                        return;
                    }
                    b.next_missing()
                };
                let Some(target) = target else { break };
                // Offline or rate limited, the list is downloaded when the person opens it.
                let keep_going = || data.lock().unwrap().session == session;
                let Ok(Some(list)) = download(&api, &target, keep_going, |_, _| {}) else { break };
                let mut b = data.lock().unwrap();
                if b.session != session {
                    return;
                }
                b.store(target, list);
                downloaded += 1;
                // The first one is enough for the home page. The rest comes in at the end, so it does not keep changing.
                if downloaded == 1 {
                    b.set_up_home();
                }
                drop(b);
                notify();
                // Every now and then, so closing the app halfway does not lose everything.
                if downloaded % 10 == 0 {
                    save_lists(&data, &file, session);
                }
                // Slowly, to leave some of Spotify's limit for the person's clicks.
                thread::sleep(PAUSE);
            }
            if downloaded > 0 {
                data.lock().unwrap().set_up_home();
                notify();
                save_lists(&data, &file, session);
            }
            if look_for_releases(&api, &data, &file, session) {
                notify();
                save_lists(&data, &file, session);
            }
        });
    }

    fn save_lists(&self) {
        let session = self.lock_library().session;
        // After logging out there is nothing to keep.
        if self.api.is_some() {
            save_lists(&self.data, &self.lists_file, session);
        }
    }

    fn check(&mut self, current: &ListId) {
        let liked = {
            let b = self.lock_library();
            // The person already moved to another list, or Spotify does not hand over this one's songs.
            if b.current != *current || *current == ListId::Nothing || b.is_closed() {
                return;
            }
            match (current, b.stored_lists.get(current)) {
                (_, None) => None,
                (ListId::Liked, Some(g)) => Some((g.total, g.rows.iter().take(40).map(|l| l.track.uri.clone()).collect::<Vec<_>>())),
                (ListId::Playlist(_), Some(_)) => None,
                (_, Some(_)) => return,
            }
        };
        if let ListId::Playlist(id) = current {
            // It may have changed on the phone while the app was open.
            let stored = self.lock_library().stored_lists.get(current).map(|g| g.version.clone());
            if let Some(stored) = stored {
                let Some(latest) = self.call_quietly(|api| api.version(id)) else { return };
                self.lock_library().checked.insert(current.clone(), Instant::now());
                if latest == stored {
                    return;
                }
                if let Some(p) = self.lock_library().playlist_mut(id) {
                    p.version = latest;
                }
            }
        }
        // Liked Songs has no version: compares the total and the newest ones.
        if let Some((total, uris)) = liked {
            let Some(p) = self.call_quietly(|api| api.liked(0)) else { return };
            self.lock_library().checked.insert(current.clone(), Instant::now());
            if p.total == total && p.rows.iter().take(uris.len()).map(|l| &l.track.uri).eq(&uris) {
                return;
            }
        }
        let (data, notify) = (self.data.clone(), self.notify.clone());
        // If the person moves to another list, this one stops and makes way.
        let keep_going = || data.lock().unwrap().current == *current;
        let Some(api) = self.api.clone() else { return };
        let list = download(&api, current, keep_going, |rows, album| {
            let mut b = data.lock().unwrap();
            // Outside the original order, part of the list would show the wrong songs at the top.
            let in_order = b.sort == SortOrder::default() || matches!(current, ListId::Album(_));
            if in_order && b.current == *current && !b.stored_lists.contains_key(current) {
                b.rows = rows.to_vec();
                b.album.clone_from(album);
                b.sort_rows();
                drop(b);
                notify();
            }
        });
        if let ListId::Playlist(id) = current && self.lock_library().playlist().is_some_and(|p| p.id == *id && !p.own) {
            let refused = match &list {
                Ok(list) => list.as_ref().is_some_and(|l| l.rows.is_empty()),
                Err(e) => *e == ApiError::Refused || *e == ApiError::Other("code 404".into()),
            };
            if refused {
                return self.change(|b| {
                    b.stored_lists.remove(current);
                    b.closed.insert(id.clone());
                    b.loading = false;
                    if b.current == *current {
                        b.rows.clear();
                        b.revision += 1;
                    }
                });
            }
        }
        let stored = self.lock_library().stored_lists.contains_key(current);
        let list = if stored { self.settle_quietly(list) } else { self.settle(list) };
        if let Some(list) = list.flatten() {
            self.change(|b| {
                b.store(current.clone(), list);
                b.checked.insert(current.clone(), Instant::now());
            });
            if !matches!(current, ListId::Album(_)) {
                self.save_lists();
            }
        }
    }

    fn check_artist(&mut self, uri: &str, even_if_recent: bool) {
        let (stored, name) = {
            let b = self.lock_library();
            // The person already moved on, so it is not worth part of Spotify's limit.
            if b.open_artist_uri != uri {
                return;
            }
            (b.artists.get(uri).map(|(day, _)| *day), b.artist.data.name.clone())
        };
        self.check_following(uri);
        if !even_if_recent && stored.is_some_and(|day| (chrono::Local::now().date_naive() - day).num_days() < ARTIST_DAYS) {
            return;
        }
        if let Some(artist) = self.call_api(|api| api.artist(uri_id(uri), &name)) {
            self.change(|b| b.store_artist(uri, artist));
        }
    }

    fn more_of_artist(&mut self, uri: &str, singles: bool) {
        let which = usize::from(singles);
        let next = self.lock_library().artists.get(uri).and_then(|(_, a)| a.more[which]);
        let Some(offset) = next else { return };
        if let Some((more, next)) = self.call_api(|api| api.discography(uri_id(uri), ["album", "single"][which], offset)) {
            self.change(|b| if let Some((_, mut artist)) = b.artists.get(uri).cloned() {
                if singles { &mut artist.singles } else { &mut artist.albums }.extend(more);
                artist.more[which] = next;
                b.store_artist(uri, artist);
            });
        }
    }

    fn refresh_recent(&mut self) {
        if let Some(rows) = self.call_quietly(Api::recent) {
            self.show_recent(rows);
        }
    }

    fn show_recent(&self, rows: Vec<Row>) {
        self.change(|b| {
            b.recent_at = Some(Instant::now());
            b.history.merge(&rows);
            let mut seen = HashSet::new();
            b.home[0] = rows.into_iter().map(|r| r.track).filter(|t| seen.insert(t.uri.clone())).take(20).collect();
            b.set_up_home();
        });
    }

    fn check_following(&mut self, uri: &str) {
        if self.lock_library().following.contains_key(uri) {
            return;
        }
        // Without an answer the button just stays off, so it is not worth a notice.
        if let Some(Ok(follows)) = self.api.as_ref().map(|api| api.is_saved(uri)) {
            self.change(|b| { b.following.insert(uri.into(), follows); });
        }
    }

    // ---- Playlist changes ----

    /// The screen already shows the change. If Spotify refused it, downloads the real list.
    fn after_edit(&mut self, id: &str, result: Option<String>) {
        if self.api.is_none() {
            return;
        }
        match result {
            Some(version) => self.change(|b| b.set_version(id, version)),
            None => {
                let list = ListId::Playlist(id.into());
                self.lock_library().stored_lists.remove(&list);
                let notice = self.lock_library().notice.clone();
                self.check(&list);
                self.change(|b| b.notice = notice);
            }
        }
        self.save_lists();
    }

    fn add_to_playlist(&mut self, id: &str, track: &Track) {
        let list = ListId::Playlist(id.into());
        let (name, already) = {
            let b = self.lock_library();
            (b.playlists.iter().find(|p| p.id == id).map(|p| p.name.clone()).unwrap_or_default(),
                b.stored_lists.get(&list).is_some_and(|l| l.has(&track.uri)))
        };
        if already {
            return self.change(|b| b.toast = format!("Already in {name}"));
        }
        if let Some(version) = self.call_api(|api| api.add_song(id, &track.uri)) {
            self.change(|b| {
                b.edit(&list, |l| l.insert(l.total, track.clone()));
                b.set_version(id, version);
                b.notice.clear();
                b.toast = format!("Added to {name}");
            });
            self.save_lists();
        }
    }

    fn create_playlist(&mut self, name: &str, track: Option<Track>) {
        let Some(playlist) = self.call_api(|api| api.create_playlist(name)) else { return };
        let id = playlist.id.clone();
        self.change(|b| {
            b.stored_lists.insert(ListId::Playlist(id.clone()), Arc::new(StoredList { version: playlist.version.clone(), ..StoredList::default() }));
            b.playlists.insert(0, playlist);
        });
        if let Some(track) = track {
            self.add_to_playlist(&id, &track);
        }
        self.save_lists();
    }

    // ---- Other devices ----

    fn transfer(&mut self, device: Option<Device>) {
        let id = device.as_ref().map(|d| d.id.clone());
        if self.call_api(|api| api.transfer(id.as_deref())).is_none() {
            // The sound did not move, so neither do the buttons.
            if let Some(api) = &self.api {
                api.keep_here();
            }
            return self.change(|b| b.remote = None);
        }
        self.change(|b| b.remote = device.map(|device| Remote {
            device, state: PlayerState::from_web(&Value::Null, None), since: Instant::now(), wanted_volume: None,
        }));
        thread::sleep(Duration::from_millis(400));
        self.refresh_remote();
    }

    fn refresh_remote(&mut self) {
        if self.lock_library().remote.is_none() {
            return;
        }
        let Some(state) = self.call_quietly(Api::remote_state) else { return };
        let here = self.api.clone();
        self.change(|b| match (&mut b.remote, state) {
            (Some(r), Some(state)) => r.state = state,
            // Spotify takes a moment to move the sound.
            (Some(r), None) if r.since.elapsed() < Duration::from_secs(8) => {}
            _ => {
                b.remote = None;
                if let Some(api) = here {
                    api.keep_here();
                }
            }
        });
    }

    fn remote_command(&mut self, command: soloist::Request) {
        use soloist::Request as Command;
        let Some(remote) = self.lock_library().remote.clone() else { return };
        let (method, path) = match command {
            Command::Toggle => {
                let playing = !remote.state.playing;
                self.change(|b| if let Some(r) = &mut b.remote { r.state.set_playing(playing) });
                ("PUT", if playing { "play".to_string() } else { "pause".into() })
            }
            Command::Next => ("POST", "next".into()),
            Command::Previous => ("POST", "previous".into()),
            Command::Shuffle(on) => ("PUT", format!("shuffle?state={on}")),
            Command::Repeat => ("PUT", format!("repeat?state={}", match remote.state.repeat {
                Repeat::Off => "context",
                Repeat::List => "track",
                Repeat::Song => "off",
            })),
            Command::Seek(ms) => ("PUT", format!("seek?position_ms={}", ms.max(0.0) as u64)),
            Command::AddToQueue(uri) => ("POST", format!("queue?uri={uri}")),
            Command::Volume(_) => {
                let wanted = self.lock_library().remote.as_mut().and_then(|r| r.wanted_volume.take());
                let Some(volume) = wanted else { return };
                self.call_api(|api| api.remote_command("PUT", &format!("volume?volume_percent={volume}")));
                return;
            }
            // Only the Soloist on this computer does it.
            Command::PlayHere(_) | Command::Normalize(_) | Command::Equalizer(_) | Command::Restart(_) => return,
            Command::Play(link) => {
                let Some(uri) = crate::state::link_uri(&link) else { return };
                self.after_playing(|api| if uri.contains(":track:") { api.play_tracks(&[uri]) } else { api.play_context(&uri, 0) });
                return self.refresh_remote();
            }
        };
        self.after_playing(|api| api.remote_command(method, &path));
        // Spotify's answer right after a command may still be the old one.
        thread::sleep(Duration::from_millis(300));
        self.refresh_remote();
    }

    fn search_for(&mut self, text: String) {
        if text == self.lock_library().search {
            return;
        }
        let Some(pages) = self.call_api(|api| api.search_for(&text, &KINDS, 0)) else { return };
        self.change(|b| {
            b.search = text;
            b.search_version += 1;
            b.notice.clear();
            for (found, p) in b.found.iter_mut().zip(pages) {
                *found = Found { items: p.rows.into_iter().map(|l| l.track).collect(), next: p.next };
            }
        });
    }

    fn search_more(&mut self, kind: usize) {
        let (text, next) = {
            let b = self.lock_library();
            (b.search.clone(), b.found[kind].next)
        };
        let Some(offset) = next else { return };
        // On an error, stops asking until a new search.
        self.lock_library().found[kind].next = None;
        if let Some(p) = self.call_api(|api| api.search_for(&text, &KINDS[kind..=kind], offset)).and_then(|mut p| p.pop()) {
            self.change(|b| {
                b.found[kind].items.extend(p.rows.into_iter().map(|l| l.track));
                b.found[kind].next = p.next;
            });
        }
    }

    fn play(&mut self, position: u64) {
        let (context, uris) = {
            let b = self.lock_library();
            (b.context(), b.rows.iter().skip_while(|l| l.position != position).take(MAX_TRACKS)
                .map(|l| l.track.uri.clone()).collect::<Vec<_>>())
        };
        match context {
            // Soloist takes the whole list, but only from the top.
            Some(uri) if position == 0 || uris.is_empty() => self.start(|api| api.play_context(&uri, position), std::slice::from_ref(&uri)),
            Some(uri) => self.start(|api| api.play_context(&uri, position), &uris),
            None if uris.is_empty() => {}
            None => self.start(|api| api.play_tracks(&uris), &uris),
        }
    }
}

/// Every word typed is somewhere in the name, the artist or the album. `words` comes from `sort_key`.
pub fn matches(track: &Track, words: &str) -> bool {
    let text = sort_key(&format!("{}\n{}\n{}", track.name, track.artist, track.album));
    words.split_whitespace().all(|w| text.contains(w))
}

fn uri_id(uri: &str) -> &str {
    uri.rsplit(':').next().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Sender, channel};

    use super::*;
    use crate::simulator::web::FakeApi;

    struct Harness {
        data: Arc<Mutex<Library>>,
        requests: Sender<Request>,
        fake: Arc<FakeApi>,
        vault: Arc<Entry>,
        file: PathBuf,
        /// What was asked straight to Soloist.
        player: std::sync::mpsc::Receiver<soloist::Request>,
    }

    /// Plays the part of the person accepting the login in the browser.
    fn accept_login(url: &str) -> bool {
        let url = url.to_string();
        thread::spawn(move || ureq::get(url).call().unwrap());
        true
    }

    fn playlist(n: u32) -> ListId {
        ListId::Playlist(format!("p{n}"))
    }

    impl Harness {
        fn new(name: &str, logged_in: bool, browser: fn(&str) -> bool) -> Self {
            let file = std::env::temp_dir().join(format!("suzu-lib-{name}-{}.json", std::process::id()));
            let _ = fs::remove_file(&file);
            let _ = fs::remove_file(file.with_extension("lists"));
            let _ = fs::remove_file(file.with_extension("history"));
            let _ = fs::remove_dir_all(file.with_extension("artists"));
            let vault = Arc::new(Entry::new_with_credential(Box::new(keyring::mock::MockCredential::default())));
            if logged_in {
                vault.set_password("old").unwrap();
                fs::write(&file, r#"{"client_id":"abc"}"#).unwrap();
            }
            Self::with(file, vault, Arc::new(FakeApi::open(0, None)), browser, false)
        }

        fn with(file: PathBuf, vault: Arc<Entry>, fake: Arc<FakeApi>, browser: fn(&str) -> bool, prefetch: bool) -> Self {
            let (requests, rx) = channel();
            let (to_player, player) = channel();
            let data = Arc::<Mutex<Library>>::default();
            let controller = Controller {
                data: data.clone(), notify: || {}, requests: rx, service: Service::simulated(fake.port), browser,
                vault: vault.clone(), file: file.clone(), lists_file: file.with_extension("lists"),
                history_file: file.with_extension("history"), api: None, prefetch,
                player: Box::new(move |r| to_player.send(r).is_ok()),
            };
            thread::spawn(move || controller.run());
            Self { data, requests, fake, vault, file, player }
        }

        /// Closes and reopens the app, with the same computer and the same Spotify.
        fn reopen(&self, prefetch: bool) -> Self {
            Self::with(self.file.clone(), self.vault.clone(), self.fake.clone(), |_| false, prefetch)
        }

        fn until(&self, what: &str, f: impl Fn(&Library) -> bool) {
            let deadline = Instant::now() + Duration::from_secs(8);
            while !f(&self.data.lock().unwrap()) {
                assert!(Instant::now() < deadline, "did not happen: {what}");
                thread::sleep(Duration::from_millis(5));
            }
        }

        fn ready(&self) {
            self.until("fill the home screen", |b| b.home.iter().map(Vec::len).eq([5, 20, 12]) && b.followed.len() == 55);
        }

        fn ask(&self, p: Request) {
            self.requests.send(p).unwrap();
        }

        /// What the screen does on a click. Returns how many songs showed up at once.
        fn open(&self, current: ListId) -> usize {
            let mut b = self.data.lock().unwrap();
            b.open(current.clone());
            self.ask(Request::Check(current));
            b.rows.len()
        }
    }

    fn names(b: &Library) -> Vec<&str> {
        b.rows.iter().map(|l| l.track.name.as_str()).collect()
    }

    #[test]
    fn logs_in_reads_lists_and_logs_out() {
        let t = Harness::new("log in", false, accept_login);
        t.ask(Request::LogIn(" abc ".into()));
        t.ready();
        t.ask(Request::PlayTracks(vec!["spotify:track:x".into()]));
        t.open(ListId::Liked);
        t.until("load liked songs", |b| b.rows.len() == 120 && !b.loading);
        assert_eq!(t.data.lock().unwrap().playlists.len(), 60);
        assert_eq!(t.fake.received_count(r#"{"uris":["spotify:track:x"]}"#), 1);
        assert_eq!(t.vault.get_password().unwrap(), "new");
        t.until("save the lists", |_| t.file.with_extension("lists").exists());
        t.ask(Request::LogOut);
        t.until("log out", |b| b.phase == Phase::LoggedOut && b.playlists.is_empty() && b.client_id == "abc");
        t.until("erase from the computer", |_| !t.file.with_extension("lists").exists() && t.vault.get_password().is_err());
    }

    #[test]
    fn opens_instantly_after_the_first_time() {
        let t = Harness::new("instant", true, |_| false);
        t.ready();
        assert_eq!(t.open(playlist(0)), 0);
        t.until("download", |b| b.rows.len() == 128 && !b.loading);
        assert_eq!(t.open(ListId::Liked), 0);
        t.until("download liked songs", |b| b.rows.len() == 120 && !b.loading);
        // Again: it shows up on the click, and is not downloaded twice.
        assert_eq!(t.open(playlist(0)), 128);
        let downloaded = t.fake.received_count("/playlists/p0/items");
        thread::sleep(Duration::from_millis(100));
        assert_eq!((downloaded, t.fake.received_count("/playlists/p0/items")), (2, 2));

        // Reopening the app, even before Spotify answers.
        let t = t.reopen(false);
        t.until("read from the computer", |b| b.playlists.len() == 60);
        assert_eq!(t.open(playlist(0)), 128);
        t.ready();
        assert_eq!(t.open(ListId::Liked), 120);
        thread::sleep(Duration::from_millis(150));
        assert_eq!(t.fake.received_count("/playlists/p0/items"), 2);
        // All of it had just arrived, so nobody asked whether it changed.
        assert_eq!(t.fake.received_count("fields=snapshot_id"), 0);
        // The list changed on the phone: shows the old one and swaps in the new one.
        t.data.lock().unwrap().checked.clear();
        t.fake.respond(200, "", json!({"snapshot_id": "other"}));
        assert_eq!(t.open(playlist(0)), 128);
        t.until("download again", |b| b.stored_lists[&playlist(0)].version == "other");
        assert_eq!(t.fake.received_count("/playlists/p0/items"), 4);
        // Liked Songs changed: only the first part had been checked.
        t.data.lock().unwrap().checked.clear();
        t.fake.respond(200, "", json!({"items": [], "total": 0}));
        t.fake.respond(200, "", json!({"items": [], "total": 0}));
        t.open(ListId::Liked);
        t.until("swap liked songs", |b| b.rows.is_empty() && !b.loading);
    }

    #[test]
    fn prefetches_playlists_nobody_opened() {
        let t = Harness::new("prefetch", true, |_| false).reopen(true);
        t.ready();
        t.until("download three", |b| b.stored_lists.len() >= 3);
        assert_eq!(t.open(playlist(0)), 128);
        assert_eq!(t.fake.received_count("/playlists/p1/"), 0);
        t.ask(Request::LogOut);
        t.until("log out", |b| b.phase == Phase::LoggedOut);
        thread::sleep(Duration::from_millis(300));
        assert!(t.data.lock().unwrap().stored_lists.is_empty());
    }

    #[test]
    fn columns_sort_the_screen_and_the_queue() {
        let t = Harness::new("sort", true, |_| false);
        t.ready();
        t.open(playlist(0));
        t.until("download", |b| b.rows.len() == 128 && !b.loading);
        t.ask(Request::Play(3));
        t.until("play the playlist", |_| t.fake.received_count(r#""context_uri":"spotify:playlist:p0","offset":{"position":3}"#) == 1);
        let first_rows = |column| {
            let mut b = t.data.lock().unwrap();
            b.sort_by_column(column);
            (b.rows[0].position, b.sort.descending)
        };
        assert_eq!(first_rows(Column::Number), (129, true));
        assert_eq!(first_rows(Column::Number), (0, false));
        assert_eq!(first_rows(Column::Name).0, 104);
        assert_eq!(names(&t.data.lock().unwrap())[0], "Distant Bell 104");
        // In the simulator dates repeat every 28: the one closest to the end wins.
        assert_eq!(first_rows(Column::Date), (111, true));
        t.ask(Request::Play(111));
        t.ask(Request::SaveConfig);
        t.until("play in screen order", |_| t.fake.received_count(r#"{"uris":["spotify:track:simulated2x111","#) == 1);
        t.until("save the sort", |_| fs::read_to_string(&t.file).unwrap().contains(r#""sort":[3,true]"#));
        // Someone else's playlist plays whole while its songs are not here, and an album keeps its own order.
        t.open(playlist(1));
        assert!(t.data.lock().unwrap().context().is_some());
        t.open(ListId::Album("spotify:album:b7".into()));
        t.until("open the album", |b| b.rows.len() == 60 && !b.loading);
        assert_eq!(t.data.lock().unwrap().rows[0].position, 0);
        t.reopen(false).until("remember the sort", |b| b.sort == SortOrder { column: Column::Date, descending: true });
    }

    fn first_uris(b: &Library, n: usize) -> Vec<String> {
        b.rows.iter().take(n).map(|r| r.track.uri.trim_start_matches("spotify:track:").into()).collect()
    }

    #[test]
    fn likes_show_at_once_and_come_back_if_refused() {
        let t = Harness::new("like", true, |_| false);
        t.ready();
        t.open(ListId::Liked);
        t.until("download liked songs", |b| b.rows.len() == 120 && b.liked_uris.len() == 120);
        let song = Track { uri: "spotify:track:new".into(), ..Track::default() };
        let like = |on| {
            t.data.lock().unwrap().set_liked(&song, on);
            t.ask(Request::Like(song.clone(), on));
        };
        like(true);
        assert_eq!(first_uris(&t.data.lock().unwrap(), 1), ["new"]);
        t.until("tell Spotify", |_| t.fake.received_count("PUT /me/library?uris=spotify:track:new") == 1);
        like(false);
        t.until("tell Spotify again", |_| t.fake.received_count("DELETE /me/library?uris=spotify:track:new") == 1);
        assert_eq!(t.data.lock().unwrap().rows.len(), 120);
        t.fake.respond(403, "", json!({}));
        like(true);
        t.until("undo", |b| b.rows.len() == 120 && !b.liked_uris.contains(&song.uri) && b.notice.contains("refused"));
    }

    #[test]
    fn opens_playlists_of_other_people() {
        let t = Harness::new("others", true, |_| false);
        t.ready();
        t.open(playlist(1));
        t.until("download", |b| b.rows.len() == 128 && !b.loading && !b.is_closed());
        // They do not say what the person likes, so the home page leaves them out.
        assert_eq!(t.data.lock().unwrap().saved().count(), 0);

        // One found by the search, which is not in the library.
        t.ask(Request::Search("lua".into()));
        t.until("find", |b| b.found[3].items.len() == 9);
        let found = ListId::Playlist("found0".into());
        t.open(found.clone());
        t.until("open it", |b| b.playlist().is_some_and(|p| p.name == "Found 0" && !p.own) && b.rows.len() == 128);
        let other = ListId::Playlist("found3".into());
        t.fake.respond(403, "", json!({}));
        t.open(other);
        t.until("take a refusal the same way", |b| b.is_closed() && !b.loading && b.notice.is_empty());
        t.open(found.clone());
        t.ask(Request::Reload);
        t.until("reload", |b| b.playlists.len() == 60 && b.playlist().is_some());

        // Spotify keeps the songs of this one: it still plays whole, with no error on screen.
        let refused = ListId::Playlist("found2".into());
        t.open(refused.clone());
        t.until("say so", |b| b.is_closed() && !b.loading && b.rows.is_empty() && b.notice.is_empty());
        assert_eq!(t.data.lock().unwrap().context().unwrap(), "spotify:playlist:found2");
        t.open(found);
        t.open(refused);
        thread::sleep(Duration::from_millis(150));
        assert_eq!(t.fake.received_count("/playlists/found2/items"), 1);
        t.until("save", |_| fs::read_to_string(t.file.with_extension("lists")).is_ok_and(|f| f.contains("p1") && !f.contains("found0")));
    }

    #[test]
    fn keeps_saved_albums_and_followed_artists() {
        let t = Harness::new("shelf", true, |_| false);
        t.until("bring all", |b| b.albums.len() == 60 && b.followed.len() == 55);
        assert_eq!(t.fake.received_count("/me/albums") + t.fake.received_count("/me/following"), 4);
        t.until("save", |_| fs::read_to_string(t.file.with_extension("lists")).is_ok_and(|f| f.contains("followed")));
        let t = t.reopen(false);
        t.until("read from the computer", |b| b.albums.len() == 60 && b.followed.len() == 55);
        // Opening the app does not ask them again. Opening their tab does, once.
        t.until("open", |b| b.recent_at.is_some());
        thread::sleep(Duration::from_millis(100));
        assert_eq!(t.fake.received_count("/me/albums") + t.fake.received_count("/me/following"), 4);
        t.ask(Request::Shelf);
        t.ask(Request::Shelf);
        // Nothing changed, so only the first page of each is asked again.
        t.until("check", |_| t.fake.received_count("/me/following") == 3);
        assert_eq!(t.fake.received_count("/me/albums"), 3);
        let mut b = t.data.lock().unwrap();
        b.set_following("spotify:artist:a3", false);
        assert_eq!(b.followed.len(), 54);
    }

    #[test]
    fn finds_songs_inside_a_list() {
        let t = Track { name: "É Isso".into(), artist: "Fog Trio, Guest".into(), album: "Água".into(), ..Track::default() };
        for (typed, found) in [("", true), ("e isso", true), ("AGUA fog", true), ("guest é", true), ("lua", false), ("isso lua", false)] {
            assert_eq!(matches(&t, &sort_key(typed)), found, "{typed}");
        }
    }

    #[test]
    fn edits_playlists() {
        let t = Harness::new("edit", true, |_| false);
        t.ready();
        t.open(playlist(0));
        t.until("download", |b| b.rows.len() == 128 && !b.loading);
        // The second and the third place hold songs that cannot be shown, and still count.
        t.data.lock().unwrap().move_in("p0", 0, 5);
        t.ask(Request::MoveSong("p0".into(), 0, 5));
        t.until("move", |b| b.stored_lists[&playlist(0)].version == "edited");
        assert!(t.fake.received_count(r#""insert_before":5,"range_start":0,"snapshot_id":"v0""#) == 1);
        let places = |b: &Library| b.rows.iter().take(4).map(|r| r.position).collect::<Vec<_>>();
        assert_eq!(places(&t.data.lock().unwrap()), [2, 3, 4, 5]);
        let song = Track { uri: "spotify:track:new".into(), ..Track::default() };
        t.ask(Request::AddToPlaylist("p0".into(), song.clone()));
        t.until("add", |b| b.rows.last().unwrap().track.uri == song.uri && b.toast == "Added to Rainy Night");
        assert_eq!(t.data.lock().unwrap().rows.last().unwrap().position, 130);
        t.ask(Request::AddToPlaylist("p0".into(), song.clone()));
        t.until("not add twice", |b| b.toast == "Already in Rainy Night");
        t.data.lock().unwrap().remove_from("p0", &song.uri);
        t.ask(Request::RemoveFromPlaylist("p0".into(), song.uri.clone()));
        t.until("remove", |b| b.rows.len() == 128 && t.fake.received_count("DELETE /playlists/p0/items {\"items\"") == 1);
        // A refused change brings the real list back.
        t.fake.respond(403, "", json!({}));
        t.data.lock().unwrap().move_in("p0", 5, 0);
        t.ask(Request::MoveSong("p0".into(), 5, 0));
        t.until("undo", |b| b.rows.len() == 128 && b.rows[0].position == 0 && b.rows[1].position == 3 && b.notice.contains("refused"));

        t.ask(Request::CreatePlaylist("Fresh".into(), Some(song.clone())));
        t.until("create", |b| b.playlists[0].name == "Fresh" && b.toast == "Added to Fresh");
        assert_eq!(t.open(ListId::Playlist("created".into())), 1);
        t.ask(Request::RenamePlaylist("created".into(), "Fresher".into()));
        t.until("rename", |b| b.playlists[0].name == "Fresher");

        let delete = |id: &str| {
            t.data.lock().unwrap().delete_playlist(id);
            t.ask(Request::DeletePlaylist(id.into()));
        };
        delete("created");
        t.until("delete", |b| b.playlists[0].id == "p0" && t.fake.received_count("DELETE /me/library?uris=spotify:playlist:created") == 1);
        t.fake.respond(403, "", json!({}));
        delete("p0");
        t.until("bring it back", |b| b.playlists.first().is_some_and(|p| p.id == "p0") && b.notice.contains("refused"));
    }

    #[test]
    fn pins_and_hides_playlists() {
        let t = Harness::new("pins", true, |_| false);
        t.ready();
        let names = |b: &Library| b.sidebar().iter().map(|p| p.id.clone()).collect::<Vec<_>>();
        {
            let mut b = t.data.lock().unwrap();
            b.toggle_pinned("p3");
            b.toggle_hidden("p0");
            assert_eq!((names(&b)[..2].to_vec(), names(&b).len()), (vec!["p3".to_string(), "p1".into()], 59));
            b.show_hidden = true;
            assert_eq!(names(&b).last().unwrap(), "p0");
        }
        t.ask(Request::SaveConfig);
        t.until("save", |_| fs::read_to_string(&t.file).unwrap().contains(r#""hidden":["p0"]"#));
        let again = t.reopen(false);
        again.until("remember", |b| b.pinned == ["p3"] && b.hidden == ["p0"]);
        // Logging out forgets the account's choices and history.
        again.ask(Request::Played(Track { uri: "spotify:track:x".into(), ..Track::default() }));
        again.until("note the song", |b| b.history.plays.iter().any(|p| p.track.uri == "spotify:track:x"));
        assert!(t.file.with_extension("history").exists());
        again.ask(Request::LogOut);
        again.until("forget", |b| b.pinned.is_empty() && b.history.plays.is_empty());
        again.until("erase", |_| !t.file.with_extension("history").exists() && !fs::read_to_string(&t.file).unwrap().contains("p3"));
    }

    #[test]
    fn plays_on_another_device() {
        let t = Harness::new("devices", true, |_| false);
        t.ready();
        t.ask(Request::Devices);
        t.until("list devices", |b| b.devices.len() == 2);
        let tv = t.data.lock().unwrap().devices[0].clone();
        t.ask(Request::Transfer(Some(tv)));
        t.until("play on the TV", |b| b.remote.as_ref().is_some_and(|r| r.state.playing && r.state.track.is_some()));
        assert_eq!(t.fake.received_count(r#"PUT /me/player {"device_ids":["tv"],"play":true}"#), 1);
        t.ask(Request::Remote(soloist::Request::Toggle));
        t.until("pause there", |_| t.fake.received_count("PUT /me/player/pause") == 1);
        for v in [10, 20, 30] {
            t.data.lock().unwrap().remote.as_mut().unwrap().set_volume(v);
            t.ask(Request::Remote(soloist::Request::Volume(v)));
        }
        t.ask(Request::PlayTracks(vec!["spotify:track:x".into()]));
        t.until("play a song there", |_| t.fake.received_count("/me/player/play?device_id=tv") == 1);
        assert_eq!(t.fake.received_count("volume?volume_percent=30"), 1);
        assert!(t.fake.received_count("volume?") <= 3);
        t.ask(Request::Transfer(None));
        t.until("come back", |b| b.remote.is_none() && t.fake.received_count(r#""device_ids":["here"]"#) == 1);
    }

    #[test]
    fn accents_and_case_do_not_break_sorting() {
        let mut v = ["Zebra", "É Isso", "eco", "Ágata", "abelha", "Çara"];
        v.sort_by_key(|n| sort_key(n));
        assert_eq!(v, ["abelha", "Ágata", "Çara", "É Isso", "eco", "Zebra"]);
    }

    #[test]
    fn opens_album_and_artist() {
        let t = Harness::new("pages", true, |_| false);
        t.ready();
        t.open(ListId::Album("spotify:album:b7".into()));
        t.until("open the album", |b| b.album.name == "Album 7" && b.rows.len() == 60 && !b.loading);
        t.ask(Request::Play(4));
        t.data.lock().unwrap().open_artist("spotify:artist:a2");
        t.ask(Request::CheckArtist("spotify:artist:a2".into()));
        t.until("open the artist", |b| b.artist.data.name == "Fog Trio 2" && b.artist.albums.len() == 10);
        t.ask(Request::MoreOfArtist("spotify:artist:a2".into(), false));
        t.until("bring more albums", |b| b.artist.albums.len() == 20 && b.artist.more == [Some(20), None]);
        assert_eq!(t.fake.received_count(r#"{"context_uri":"spotify:album:b7","offset":{"position":4}}"#), 1);
        let mut b = t.data.lock().unwrap();
        // Spotify was not asked about these: one is in the home lists and the other is unknown.
        b.open_artist("spotify:artist:a3");
        assert_eq!((b.artist.data.name.as_str(), b.artist.songs.is_empty(), b.artist.albums.len()), ("Luna Tavares 3", false, 0));
        b.open_artist("spotify:artist:a99");
        assert_eq!((b.artist.data.name.as_str(), b.artist.data.uri.as_str()), ("", ""));
        b.open_artist("spotify:artist:a2");
        assert_eq!(b.artist.data.name, "Fog Trio 2");
    }

    #[test]
    fn expired_login_returns_to_the_start() {
        let t = Harness::new("expired", true, |_| false);
        t.ready();
        t.fake.respond(401, "", Value::Null);
        t.fake.respond(400, "", json!({"error": "invalid_grant"}));
        t.open(playlist(0));
        t.until("warn", |b| b.phase == Phase::LoggedOut && b.notice.contains("expired"));
    }

    #[test]
    fn temporary_error_keeps_the_login() {
        let t = Harness::new("limit", true, |_| false);
        t.ready();
        t.fake.respond(429, "Retry-After: 1\r\n", json!({}));
        t.open(playlist(0));
        t.until("warn", |b| b.notice.contains("1 seconds") && !b.loading);
        thread::sleep(Duration::from_millis(1100));
        t.ask(Request::Reload);
        t.until("carry on", |b| b.rows.len() == 128 && b.phase == Phase::LoggedIn && b.notice.is_empty());
    }

    #[test]
    fn a_limit_never_stops_the_music() {
        let t = Harness::new("limited play", true, |_| false);
        t.ready();
        t.open(playlist(0));
        t.until("download", |b| b.rows.len() == 128 && !b.loading);
        let played = || match t.player.recv_timeout(Duration::from_secs(5)) {
            Ok(soloist::Request::PlayHere(uris)) => uris,
            _ => panic!("nothing was played"),
        };
        t.fake.respond(429, "Retry-After: 3600\r\n", json!({}));
        t.ask(Request::Play(0));
        assert_eq!(played(), ["spotify:playlist:p0"]);
        let asked = t.fake.received_count("/me/player/");
        t.ask(Request::Play(3));
        let songs: Vec<_> = t.data.lock().unwrap().rows.iter().skip_while(|r| r.position != 3).take(MAX_HERE).map(|r| r.track.uri.clone()).collect();
        assert_eq!(played(), songs);
        // While it rests, Spotify is not asked again, and nobody has to know.
        assert_eq!(t.fake.received_count("/me/player/"), asked);
        assert!(t.data.lock().unwrap().notice.is_empty());
    }

    #[test]
    fn a_limit_on_what_nobody_clicked_is_silent() {
        let t = Harness::new("quiet", true, |_| false);
        t.ready();
        t.open(playlist(0));
        t.until("download", |b| b.rows.len() == 128 && !b.loading);
        let asked = t.fake.received_count("fields=snapshot_id");
        t.data.lock().unwrap().checked.clear();
        t.fake.respond(429, "Retry-After: 3600\r\n", json!({}));
        t.open(playlist(0));
        t.until("ask", |_| t.fake.received_count("fields=snapshot_id") == asked + 1);
        thread::sleep(Duration::from_millis(100));
        let b = t.data.lock().unwrap();
        assert!(b.notice.is_empty() && !b.loading && b.rows.len() == 128);
    }

    #[test]
    fn search_loads_more_and_plays_artist() {
        let t = Harness::new("search", true, |_| false);
        t.ready();
        t.ask(Request::Search("lua".into()));
        t.ask(Request::Search("lua".into()));
        t.until("find", |b| b.search == "lua" && b.found[..3].iter().all(|a| a.items.len() == 10));
        for _ in 0..4 {
            t.ask(Request::SearchMore(2));
        }
        t.until("find more albums", |b| b.found[2].items.len() == 25 && b.found[2].next.is_none());
        assert_eq!(t.data.lock().unwrap().found[0].items.len(), 10);
        t.ask(Request::PlayArtist("spotify:artist:a1".into()));
        t.ask(Request::LogOut);
        t.until("clear on logout", |b| b.search.is_empty() && b.found[0].items.is_empty());
        assert_eq!(t.fake.received_count("/search"), 3);
        assert_eq!(t.fake.received_count(r#"{"context_uri":"spotify:artist:a1"}"#), 1);
    }

    #[test]
    fn the_home_page_fills_up_and_asks_for_releases_once_a_day() {
        let t = Harness::new("home", true, |_| false).reopen(true);
        t.ready();
        t.until("find the releases", |b| b.shelves.iter().any(|s| s.heading == "Just released"));
        let (home, shortcuts) = { let b = t.data.lock().unwrap(); (b.shelves.clone(), b.shortcuts().len()) };
        let headings: Vec<_> = home.iter().map(|s| s.heading.as_str()).collect();
        assert_eq!((headings[..4].to_vec(), headings[headings.len() - 1]),
            (vec!["On repeat", "Jump back in", "Recently played", "Just released"], "Top artists this month"));
        assert!(headings.len() > 5, "{headings:?}");
        assert_eq!(shortcuts, 8);
        assert!(home[3].items.iter().all(|a| !a.artist.ends_with(|c: char| c.is_ascii_digit())));
        let asked = || t.fake.received_count("include_groups");
        t.until("save", |_| fs::read_to_string(t.file.with_extension("lists")).is_ok_and(|f| f.contains("\"found\":[{")));
        let before = asked();
        assert_eq!(before, RELEASES_PER_DAY * 2);
        let again = t.reopen(true);
        again.until("open already filled", |b| b.shelves.iter().any(|s| s.heading == "Just released"));
        again.ready();
        again.ask(Request::Home);
        thread::sleep(Duration::from_millis(300));
        assert_eq!(asked(), before);
    }

    #[test]
    fn a_limit_on_releases_waits_for_the_next_day() {
        let t = Harness::new("limited", true, |_| false);
        t.ready();
        let api = Api::restore("abc", "old".into(), &Service::simulated(t.fake.port), Arc::new(|_| {}));
        t.fake.respond(429, "Retry-After: 9000\r\n", json!({}));
        for _ in 0..5 {
            assert!(!look_for_releases(&api, &t.data, &t.file.with_extension("lists"), 0));
        }
        assert_eq!(t.fake.received_count("include_groups"), 1);
        t.reopen(true).ready();
        thread::sleep(Duration::from_millis(300));
        assert_eq!(t.fake.received_count("include_groups"), 1);
    }

    #[test]
    fn opening_again_and_going_around_costs_little() {
        let t = Harness::new("thrift", true, |_| false);
        t.ready();
        t.until("save", |_| fs::read_to_string(t.file.with_extension("lists")).is_ok_and(|f| f.contains("followed")));
        let all = |t: &Harness| t.fake.received_count("");
        let before = all(&t);
        let t = t.reopen(false);
        t.until("ask the recent ones", |b| b.recent_at.is_some());
        thread::sleep(Duration::from_millis(200));
        // The login, the playlists' two pages and the recent songs.
        assert_eq!(all(&t) - before, 4);

        // Back and forth between Home and a list that just arrived asks nothing.
        let versions = || t.fake.received_count("fields=snapshot_id");
        let recent = t.fake.received_count("recently-played");
        t.open(ListId::Playlist("p0".into()));
        t.until("download", |b| b.stored_lists.contains_key(&ListId::Playlist("p0".into())));
        t.open(ListId::Playlist("p0".into()));
        for _ in 0..3 {
            t.ask(Request::Home);
            t.open(ListId::Playlist("p0".into()));
        }
        thread::sleep(Duration::from_millis(200));
        assert_eq!((versions(), t.fake.received_count("recently-played") - recent), (0, 0));

        // A new day asks for the top songs again, and so does F5.
        t.ask(Request::Reload);
        t.until("reload", |_| t.fake.received_count("/me/top/tracks") == 2);
    }

    #[test]
    fn an_artist_seen_this_week_costs_nothing() {
        let t = Harness::new("artist", true, |_| false);
        t.ready();
        let open = |t: &Harness, id: &str| {
            t.data.lock().unwrap().open_artist(id);
            t.ask(Request::CheckArtist(id.into()));
        };
        let artist = "spotify:artist:a2";
        let asked = |t: &Harness| t.fake.received_count("/artists/") + t.fake.received_count("/search");
        open(&t, artist);
        t.until("open the artist", |b| b.artist.albums.len() == 10 && b.following.contains_key(artist));
        // The name was in the home lists, so the search brings everything but the releases.
        assert_eq!(asked(&t), 3);

        let again = t.reopen(false);
        again.ready();
        open(&again, artist);
        assert_eq!(again.data.lock().unwrap().artist.albums.len(), 10);
        // Passing by many artists only asks about the one that stays open.
        for n in 0..10 {
            again.data.lock().unwrap().open_artist(&format!("spotify:artist:a{n}"));
        }
        for n in 0..10 {
            again.ask(Request::CheckArtist(format!("spotify:artist:a{n}")));
        }
        again.until("open the last one", |b| b.artist.data.uri == "spotify:artist:a9" && !b.artist.albums.is_empty());
        assert_eq!(asked(&again), 6);

        let days = |ago| { let mut b = again.data.lock().unwrap(); b.artists.get_mut(artist).unwrap().0 = chrono::Local::now().date_naive() - chrono::Days::new(ago); };
        days(6);
        open(&again, artist);
        thread::sleep(Duration::from_millis(200));
        assert_eq!(asked(&again), 6);
        days(7);
        open(&again, artist);
        again.until("ask again", |b| b.artists[artist].0 == chrono::Local::now().date_naive());
        again.ask(Request::RefreshArtist(artist.into()));
        again.ask(Request::LogOut);
        again.until("log out", |b| b.phase == Phase::LoggedOut);
        assert_eq!(asked(&again), 12);
        thread::sleep(Duration::from_millis(100));
        assert!(!again.file.with_extension("artists").exists());
    }

    #[test]
    fn login_can_be_cancelled() {
        let t = Harness::new("cancel", false, |_| true);
        t.ask(Request::LogIn("abc".into()));
        t.until("wait", |b| b.phase == Phase::Waiting);
        t.ask(Request::Cancel);
        t.until("cancel", |b| b.phase == Phase::LoggedOut);
        t.ask(Request::LogIn("with space".into()));
        t.until("refuse", |b| b.notice.contains("Client ID"));
    }
}
