//! State of what is playing, built from Soloist's events.

use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub uri: String,
    pub name: String,
    pub artist: String,
    pub duration_ms: f64,
    /// Cover addresses, small for the lists and large for the player.
    pub thumb: String,
    pub cover: String,
    /// For the lyrics in full screen. Only the song playing and the queue have it, so the stored library stays small.
    #[serde(skip)]
    pub large_cover: String,
    pub album: String,
    /// Of the first artist and the album, to open their pages.
    pub artist_uri: String,
    pub album_uri: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Repeat {
    #[default]
    Off,
    List,
    Song,
}

#[derive(Clone, Debug, Default)]
pub struct PlayerState {
    pub logged_in: bool,
    /// Soloist is the device picked in Spotify right now.
    pub is_active: bool,
    pub playing: bool,
    pub track: Option<Track>,
    pub volume: u8,
    pub shuffle: bool,
    pub repeat: Repeat,
    /// How Spotify is sending the song, such as `very_high`. Empty when unknown.
    pub quality: String,
    pub queue: Vec<Track>,
    /// How many at the top of `queue` were added by hand.
    pub added: usize,
    position_ms: f64,
    /// Time (in ms) when `position_ms` was true.
    measured_at: f64,
    speed: f64,
}

pub fn now_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

impl Track {
    fn read(item: &Value) -> Option<Self> {
        let uri = item["uri"].as_str().filter(|u| !u.is_empty())?;
        let extras = &item["decorations"];
        let artists: Vec<_> = extras["creators"].as_array().into_iter().flatten()
            .filter_map(|c| c["entity"]["decorations"]["identity"]["name"].as_str())
            .collect();
        let covers = [extras, &extras["parent"]["entity"]["decorations"]].into_iter()
            .find_map(|e| e["visual_identity"]["cover"].as_array().filter(|c| !c.is_empty()));
        let cover = |sizes: [&str; 2]| covers.and_then(|c| {
            sizes.iter().find_map(|t| c.iter().find(|i| i["size"] == *t)).or(c.first())?["url"].as_str()
        }).map(cover_address).unwrap_or_default();
        Some(Self {
            album: extras["parent"]["entity"]["decorations"]["identity"]["name"].as_str().unwrap_or_default().into(),
            artist_uri: extras["creators"][0]["entity"]["uri"].as_str().unwrap_or_default().into(),
            album_uri: extras["parent"]["entity"]["uri"].as_str().unwrap_or_default().into(),
            thumb: cover(["small", "default"]),
            cover: cover(["default", "large"]),
            large_cover: cover(["large", "default"]),
            uri: uri.into(),
            name: extras["identity"]["name"].as_str().unwrap_or("Untitled").into(),
            artist: artists.join(", "),
            duration_ms: extras["playback"]["duration_ms"].as_f64().unwrap_or(0.0),
        })
    }
}

impl PlayerState {
    /// From the Web API's `/me/player`, when another device is playing.
    pub fn from_web(v: &Value, track: Option<Track>) -> Self {
        let playing = v["is_playing"] == true;
        Self {
            logged_in: true,
            is_active: true,
            playing,
            track,
            volume: v["device"]["volume_percent"].as_u64().unwrap_or(0).min(100) as u8,
            shuffle: v["shuffle_state"] == true,
            repeat: match v["repeat_state"].as_str() {
                Some("context") => Repeat::List,
                Some("track") => Repeat::Song,
                _ => Repeat::Off,
            },
            quality: String::new(),
            queue: vec![],
            added: 0,
            position_ms: v["progress_ms"].as_f64().unwrap_or(0.0),
            measured_at: now_ms(),
            speed: f64::from(u8::from(playing)),
        }
    }

    pub fn apply(&mut self, event: &Value) {
        if let Some(v) = event["logged_in"].as_bool() {
            self.logged_in = v;
        }
        if let Some(v) = event["is_active"].as_bool() {
            self.is_active = v;
        }
        if let Some(v) = event["volume"].as_u64() {
            self.volume = v.min(100) as u8;
        }
        if event["type"] == "playback_state" {
            self.quality = event["audio_quality"]["tier"].as_str().unwrap_or_default().into();
        }
        if let Some(v) = event["options"]["shuffle"].as_bool() {
            self.shuffle = v;
        }
        match event["options"]["repeat"].as_str() {
            Some("off") => self.repeat = Repeat::Off,
            Some("context") => self.repeat = Repeat::List,
            Some("track") => self.repeat = Repeat::Song,
            _ => {}
        }
        if let Some(status) = event["status"].as_str() {
            self.playing = matches!(status, "playing" | "buffering");
        }
        if matches!(event["type"].as_str(), Some("playback_state" | "track_changed")) {
            self.track = Track::read(&event["item"]);
        }
        if let Some(queue) = event["upcoming"].as_array() {
            self.queue = queue.iter().filter_map(|e| Track::read(&e["item"])).collect();
            self.added = queue.iter().take_while(|e| e["source"] == "queue").count();
        }
        let p = &event["position"];
        if let Some(ms) = p["position_ms"].as_f64() {
            self.position_ms = ms;
            self.measured_at = p["timestamp_ms"].as_f64().unwrap_or_else(now_ms);
            self.speed = p["speed"].as_f64().unwrap_or(0.0);
        }
    }

    /// Pauses or resumes from this very moment, before Spotify confirms it.
    pub fn set_playing(&mut self, playing: bool) {
        let now = now_ms();
        self.position_ms = self.position_ms(now);
        self.measured_at = now;
        self.speed = f64::from(u8::from(playing));
        self.playing = playing;
    }

    pub fn duration_ms(&self) -> f64 {
        self.track.as_ref().map_or(0.0, |t| t.duration_ms)
    }

    /// Estimated position in the song, without having to ask Soloist.
    pub fn position_ms(&self, now: f64) -> f64 {
        let end = self.duration_ms();
        (self.position_ms + (now - self.measured_at) * self.speed).clamp(0.0, end)
    }
}

fn cover_address(url: &str) -> String {
    match url.strip_prefix("spotify:image:") {
        Some(id) => format!("https://i.scdn.co/image/{id}"),
        None => url.into(),
    }
}

/// Takes `spotify:track:ID` or an open.spotify.com link and returns the URI.
pub fn link_uri(text: &str) -> Option<String> {
    let text = text.trim();
    let parts: Vec<&str> = match text.strip_prefix("spotify:") {
        Some(rest) => rest.split(':').collect(),
        None => text.strip_prefix("https://open.spotify.com/")?
            .split(['?', '#']).next()?
            .split('/').filter(|p| !p.is_empty() && !p.starts_with("intl-"))
            .collect(),
    };
    let [kind @ ("track" | "album" | "playlist" | "episode"), id] = parts[..] else { return None };
    (!id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric()))
        .then(|| format!("spotify:{kind}:{id}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn spotify_links() {
        let uri = Some("spotify:track:2JRo0gjb".to_string());
        assert_eq!(link_uri(" spotify:track:2JRo0gjb "), uri);
        assert_eq!(link_uri("https://open.spotify.com/intl-pt/track/2JRo0gjb?si=abc"), uri);
        assert_eq!(link_uri("https://open.spotify.com/artist/2JRo0gjb"), None);
        assert_eq!(link_uri("https://other.site/track/2JRo0gjb"), None);
        assert_eq!(link_uri(""), None);
    }

    #[test]
    fn cover_from_track_or_album() {
        let covers = json!([{"url": "https://x/large", "size": "large"}, {"url": "spotify:image:abc", "size": "small"}]);
        let own = json!({"uri": "u", "decorations": {"visual_identity": {"cover": covers}}});
        let from_album = json!({"uri": "u", "decorations": {"parent": {"entity": {"decorations": {"visual_identity": {"cover": covers}}}}}});
        for item in [own, from_album] {
            let f = Track::read(&item).unwrap();
            assert_eq!((f.thumb.as_str(), f.cover.as_str()), ("https://i.scdn.co/image/abc", "https://x/large"));
        }
        assert_eq!(Track::read(&json!({"uri": "u"})).unwrap().cover, "");
    }

    #[test]
    fn the_lyrics_get_the_largest_cover() {
        let covers = json!([{"url": "300", "size": "default"}, {"url": "64", "size": "small"}, {"url": "640", "size": "large"}]);
        let read = |covers: &Value| Track::read(&json!({"uri": "u", "decorations": {"visual_identity": {"cover": covers}}})).unwrap();
        let track = read(&covers);
        assert_eq!((track.cover.as_str(), track.large_cover.as_str()), ("300", "640"));
        assert_eq!(read(&json!([covers[1], covers[0]])).large_cover, "300");
    }

    #[test]
    fn pausing_keeps_the_position() {
        let mut e = PlayerState::default();
        e.apply(&json!({"type": "playback_state", "status": "playing",
            "item": {"uri": "spotify:track:a", "decorations": {"playback": {"duration_ms": 60_000}}},
            "position": {"position_ms": 1000, "timestamp_ms": now_ms() - 4000.0, "speed": 1.0}}));
        e.set_playing(false);
        let paused_at = e.position_ms(now_ms() + 9000.0);
        assert!(!e.playing && (5000.0..6000.0).contains(&paused_at), "{paused_at}");
        e.set_playing(true);
        assert!(e.position_ms(now_ms() + 9000.0) >= paused_at + 9000.0);
    }

    #[test]
    fn position_advances_and_stops_at_the_end() {
        let mut e = PlayerState::default();
        e.apply(&json!({"type": "playback_state", "status": "playing",
            "item": {"uri": "spotify:track:a", "decorations": {"playback": {"duration_ms": 5000}}},
            "position": {"position_ms": 1000, "timestamp_ms": 100000, "speed": 1.0}}));
        assert_eq!(e.position_ms(102000.0), 3000.0);
        assert_eq!(e.position_ms(999999.0), 5000.0);
        e.apply(&json!({"type": "position_sync",
            "position": {"position_ms": 2000, "timestamp_ms": 100000, "speed": 0.0}}));
        assert_eq!(e.position_ms(102000.0), 2000.0);
    }

    #[test]
    fn incomplete_event_does_not_break() {
        let mut e = PlayerState::default();
        for v in [json!({}), json!([]), json!(null), json!({"type": "queue_changed", "upcoming": [{}]}),
                  json!({"type": "track_changed", "item": {"entity_type": "ad"}})] {
            e.apply(&v);
        }
        assert!(e.track.is_none() && e.queue.is_empty());
    }
}
