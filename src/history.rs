//! Every song played, kept on this computer. Spotify only hands over the last 50.

use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::PathBuf,
};

use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};

use crate::{api::Row, garden::{self, Month}, state::Track, storage};

const LIMIT: usize = 3000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Played {
    pub track: Track,
    /// Milliseconds since 1970.
    pub at: i64,
    /// Noted by this app, and not read from Spotify.
    here: bool,
}

#[cfg(test)]
impl Played {
    pub fn new(track: Track, at: i64) -> Self {
        Self { track, at, here: true }
    }
}

#[derive(Default)]
pub struct History {
    /// Newest first.
    pub plays: Vec<Played>,
    /// The months that ended, newest first. They outlive the plays they came from.
    past: Vec<Month>,
    /// The month when `past` was last looked at.
    grown: (i32, u32),
    file: PathBuf,
}

impl History {
    pub fn read(file: PathBuf) -> Self {
        let text = fs::read_to_string(&file).unwrap_or_default();
        // A line cut in half by a crash is skipped.
        let mut plays: Vec<Played> = text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
        plays.sort_by_key(|p| -p.at);
        let mut history = Self { plays, past: vec![], grown: (0, 0), file };
        history.past = fs::read(history.garden_file()).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default();
        history.grow();
        // The garden still counts this month, however much was played.
        let this_month = history.plays.iter().take_while(|p| garden::year_and_month(p.at) >= history.grown).count();
        if history.plays.len() > LIMIT.max(this_month) {
            history.plays.truncate(LIMIT.max(this_month));
            history.rewrite();
        }
        history
    }

    fn garden_file(&self) -> PathBuf {
        self.file.with_extension("garden.json")
    }

    /// Keeps the months that ended.
    fn grow(&mut self) {
        self.grown = garden::year_and_month(Local::now().timestamp_millis());
        let before = self.past.clone();
        for fresh in garden::months(&self.plays).into_iter().filter(|m| (m.year, m.month) < self.grown) {
            match self.past.iter_mut().find(|m| (m.year, m.month) == (fresh.year, fresh.month)) {
                // Part of the plays may already be gone.
                Some(old) if old.ms > fresh.ms => {}
                Some(old) => *old = fresh,
                None => self.past.push(fresh),
            }
        }
        if self.past != before {
            self.past.sort_by_key(|m| (-m.year, 13 - m.month));
            let _ = storage::save(&self.garden_file(), &self.past);
        }
    }

    /// This month first, even without music yet, and then the ones that ended.
    pub fn garden(&mut self) -> Vec<Month> {
        let now = garden::year_and_month(Local::now().timestamp_millis());
        if self.grown != now {
            self.grow();
        }
        let start = self.plays.iter().take_while(|p| garden::year_and_month(p.at) > now).count();
        let end = self.plays.iter().take_while(|p| garden::year_and_month(p.at) >= now).count();
        let current = garden::months(&self.plays[start..end]).pop().unwrap_or(Month { year: now.0, month: now.1, ..Month::default() });
        std::iter::once(current).chain(self.past.iter().cloned()).collect()
    }

    pub fn add(&mut self, track: Track, at: i64) {
        let play = Played { track, at, here: true };
        if let Ok(line) = serde_json::to_string(&play)
            && let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&self.file)
        {
            let _ = writeln!(f, "{line}");
        }
        self.plays.insert(0, play);
    }

    /// Adds what was played on other devices.
    pub fn merge(&mut self, recent: &[Row]) {
        let before = self.plays.len();
        for r in recent {
            let Ok(at) = DateTime::parse_from_rfc3339(&r.added).map(|d| d.timestamp_millis()) else { continue };
            // This app and Spotify note the same play at slightly different moments.
            let window = r.track.duration_ms as i64 + 60_000;
            let known = self.plays.iter().any(|p| p.track.uri == r.track.uri
                && if p.here { (p.at - at).abs() <= window } else { p.at == at });
            if !known {
                self.plays.push(Played { track: r.track.clone(), at, here: false });
            }
        }
        if self.plays.len() > before {
            self.plays.sort_by_key(|p| -p.at);
            self.rewrite();
            self.grow();
        }
    }

    fn rewrite(&self) {
        let lines: String = self.plays.iter().rev().filter_map(|p| serde_json::to_string(p).ok()).map(|l| l + "\n").collect();
        let temporary = self.file.with_extension("tmp");
        let _ = fs::write(&temporary, lines).and_then(|()| fs::rename(temporary, &self.file));
    }

    pub fn erase(&mut self) {
        self.plays.clear();
        self.past.clear();
        let _ = fs::remove_file(&self.file);
        let _ = fs::remove_file(self.garden_file());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_every_play_once() {
        let file = std::env::temp_dir().join(format!("suzu-history-{}.jsonl", std::process::id()));
        let _ = fs::remove_file(&file);
        let track = |uri: &str| Track { uri: uri.into(), duration_ms: 180_000.0, ..Track::default() };
        let row = |uri: &str, at: &str| Row { position: 0, track: track(uri), added: at.into() };
        let at = |t: &str| DateTime::parse_from_rfc3339(t).unwrap().timestamp_millis();
        let mut h = History::read(file.clone());
        h.add(track("a"), at("2026-12-26T10:00:30Z"));
        // The same play seen by Spotify, and a loop of another song on the phone.
        let recent = [row("a", "2026-12-26T10:03:00Z"), row("b", "2026-12-26T09:03:00.120Z"), row("b", "2026-12-26T09:00:00Z")];
        h.merge(&recent);
        h.merge(&recent);
        let uris = |h: &History| h.plays.iter().map(|p| p.track.uri.clone()).collect::<Vec<_>>();
        assert_eq!(uris(&h), ["a", "b", "b"]);
        h.add(track("a"), at("2026-12-26T11:00:00Z"));
        fs::write(&file, fs::read_to_string(&file).unwrap() + "{\"track\":").unwrap();
        assert_eq!(uris(&History::read(file.clone())), ["a", "a", "b", "b"]);
        h.erase();
        assert!(!file.exists() && h.plays.is_empty());
    }

    #[test]
    fn the_garden_outlives_the_plays() {
        let file = std::env::temp_dir().join(format!("suzu-garden-{}.jsonl", std::process::id()));
        let day = 86_400_000;
        let now = Local::now().timestamp_millis();
        let track = Track { uri: "a".into(), duration_ms: 180_000.0, ..Track::default() };
        // A year of music, twelve songs a day.
        let plays: Vec<_> = (0..365 * 12).map(|i| Played::new(track.clone(), now - i * day / 12)).collect();
        History { plays, file: file.clone(), ..History::default() }.rewrite();
        let whole = History::read(file.clone()).garden();
        assert!((12..=13).contains(&whole.len()) && whole[1].plays > 300);
        // The file now holds fewer plays, and the months are the same.
        assert_eq!(fs::read_to_string(&file).unwrap().lines().count(), LIMIT);
        let mut again = History::read(file.clone());
        assert_eq!(again.garden(), whole);
        assert!(fs::metadata(again.garden_file()).unwrap().len() < 1024 * 13);
        again.erase();
        assert!(again.garden().len() == 1 && again.garden()[0].plays == 0 && !again.garden_file().exists());
    }
}
