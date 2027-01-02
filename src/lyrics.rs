//! Lyrics from LRCLIB, a free and open database, and from Better Lyrics when only it knows when
//! each word is sung. Only the song's name, artist, album and length are sent, never anything
//! about the account.
//! Docs: https://lrclib.net/docs and https://docs.betterlyrics.org

use std::{collections::HashMap, fs, path::{Path, PathBuf}, time::Duration};

use chrono::{Local, NaiveDate};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{api, romanize::romanize, state::Track, storage};

/// Lyrics without the time of each word are asked again after this many days.
const DAYS: i64 = 14;
/// A stored file goes away after this many days.
const KEPT: u64 = 60;

/// Where the lyrics come from and where they stay.
#[derive(Clone, Debug, Default)]
pub struct Sources {
    pub lrclib: String,
    pub better: String,
    /// Google Translate.
    pub google: String,
    /// The translation of Better Lyrics, for when Google refuses.
    pub translator: String,
    pub folder: PathBuf,
}

impl Sources {
    pub fn new(folder: PathBuf) -> Self {
        Self { lrclib: "https://lrclib.net".into(), better: "https://api.betterlyrics.org".into(), google: "https://translate.googleapis.com".into(),
            translator: "https://unison.betterlyrics.org".into(), folder }
    }

    pub fn simulated(port: u16, folder: PathBuf) -> Self {
        let here = format!("http://127.0.0.1:{port}");
        Self { lrclib: here.clone(), better: here.clone(), google: here.clone(), translator: here, folder }
    }

    /// Where this song's lyrics stay.
    pub fn file(&self, uri: &str) -> Option<PathBuf> {
        let id = uri.rsplit(':').next().unwrap_or_default().chars().filter(char::is_ascii_alphanumeric).collect::<String>();
        (!id.is_empty()).then(|| self.folder.join(id).with_extension("json"))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Word {
    /// When it starts, in milliseconds.
    pub at: f64,
    /// When each syllable starts and ends, and how much of the word is lit by then, from 0 to 1.
    pub syllables: Vec<(f64, f64, f64)>,
    pub text: String,
    /// There is a space before the next one.
    pub space: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Lyrics {
    pub lines: Vec<String>,
    /// When each line starts, in milliseconds. Empty if the lyrics have no timing.
    pub times: Vec<f64>,
    /// The words of each line, or nothing if only the lines have a time.
    pub words: Vec<Vec<Word>>,
    /// The lines in Latin letters, or nothing if they all are.
    // The name in the file is new so that lyrics stored before the kanji are asked for again.
    #[serde(rename = "in_latin")]
    pub romans: Vec<String>,
    pub instrumental: bool,
    /// They came from Better Lyrics, and not from LRCLIB.
    pub better: bool,
}

impl Lyrics {
    /// Line being sung, or -1 before the first one.
    pub fn line_at(&self, ms: f64) -> i32 {
        self.times.partition_point(|t| *t <= ms) as i32 - 1
    }

    pub fn words_of(&self, line: i32) -> &[Word] {
        usize::try_from(line).ok().and_then(|i| self.words.get(i)).map_or(&[], Vec::as_slice)
    }

    /// How many words of the line were sung. 2.5 is in the middle of the third one.
    pub fn sung(&self, ms: f64) -> f64 {
        let words = self.words_of(self.line_at(ms));
        let started = words.partition_point(|w| w.at <= ms);
        let Some(last) = started.checked_sub(1).and_then(|i| words.get(i)) else { return 0.0 };
        let mut lit = 0.0;
        for (at, end, part) in &last.syllables {
            lit += (part - lit) * ((ms - at) / (end - at)).clamp(0.0, 1.0);
        }
        (started - 1) as f64 + lit
    }

    /// How long until the next word or line starts.
    pub fn next_change(&self, ms: f64) -> Option<f64> {
        let line = self.line_at(ms);
        let word = self.words_of(line).iter().map(|w| w.at).find(|at| *at > ms);
        let next = self.times.get((line + 1) as usize).copied();
        word.into_iter().chain(next).min_by(f64::total_cmp).map(|at| at - ms)
    }

    fn romanized(self) -> Self {
        Self { romans: romanize(&self.lines, &self.romans), ..self }
    }
}

/// `Ok(None)` if nobody added this song's lyrics yet. `early` gets the lyrics without the time of
/// each word, while the other places are asked. Slow: not for the window's own thread.
pub fn find(sources: &Sources, track: &Track, early: impl FnOnce(Lyrics)) -> Result<Option<Lyrics>, api::ApiError> {
    let file = sources.file(&track.uri);
    let today = Local::now().date_naive();
    let stored = file.as_ref().and_then(|f| serde_json::from_slice::<(NaiveDate, Lyrics)>(&fs::read(f).ok()?).ok());
    if let Some((day, lyrics)) = &stored && (lyrics.instrumental || !lyrics.words.is_empty() || (today - *day).num_days() < DAYS) {
        return Ok(Some(lyrics.clone()));
    }
    let found = match download(sources, track, early) {
        Ok(found) => found,
        // Old lyrics are better than none.
        Err(e) => return stored.map(|(_, lyrics)| Some(lyrics)).ok_or(e),
    };
    if let (Some(file), Some(lyrics)) = (file, &found) {
        // Without the file, it only asks again next time.
        let _ = fs::create_dir_all(&sources.folder).and_then(|()| storage::save(&file, &(today, lyrics)));
    }
    Ok(found)
}

/// Erases the lyrics of songs not heard for a while.
pub fn clean(folder: &Path) {
    for file in fs::read_dir(folder).into_iter().flatten().flatten() {
        if file.metadata().and_then(|m| m.modified()).is_ok_and(|m| m.elapsed().is_ok_and(|t| t > Duration::from_secs(KEPT * 86_400))) {
            let _ = fs::remove_file(file.path());
        }
    }
}

/// Each place is only asked if the one before did not have the time of each word.
fn download(sources: &Sources, track: &Track, early: impl FnOnce(Lyrics)) -> Result<Option<Lyrics>, api::ApiError> {
    let http = api::connection();
    let get = |address: String, fields: &[(&str, &str)]| -> Result<Value, api::ApiError> {
        let r = http.get(address)
            .header("User-Agent", concat!("SuzuMusic/", env!("CARGO_PKG_VERSION")))
            .query_pairs(fields.iter().copied())
            // One place that does not answer cannot hold back the next.
            .config().timeout_global(Some(Duration::from_secs(8))).build().call().map_err(api::network_error)?;
        match r.status().as_u16() {
            200 => api::read_json(r),
            404 => Ok(Value::Null),
            code => Err(api::ApiError::Other(format!("the lyrics answered with code {code}"))),
        }
    };
    let seconds = (track.duration_ms / 1000.0).round();
    let duration = seconds.to_string();
    // Names differ between places: "Song - Remastered 2011", or several artists in one field.
    let name = track.name.split(" - ").next().unwrap_or_default();
    let artist = track.artist.split(", ").next().unwrap_or_default();
    // "Album (2011 Remaster)" is only known as "Album".
    let album = track.album.split(" (").next().unwrap_or_default();
    // First, because it is the only one that knows when each word ends.
    if let Ok(v) = get(format!("{}/getLyrics", sources.better), &[("s", name), ("a", artist), ("al", album), ("d", &duration)])
        && let Some(l) = v["ttml"].as_str().and_then(read_ttml).filter(|l| l.times.last().is_some_and(|t| *t < track.duration_ms))
    {
        return Ok(Some(l.romanized()));
    }
    let lrclib = |path: &str| format!("{}/api/{path}", sources.lrclib);
    let mut best = read(&get(lrclib("get"), &[("track_name", &track.name), ("artist_name", &track.artist), ("album_name", &track.album), ("duration", &duration)])?);
    let done = |l: &Option<Lyrics>| l.as_ref().is_some_and(|l| l.instrumental || !l.words.is_empty());
    if done(&best) {
        return Ok(best.map(Lyrics::romanized));
    }
    if let Some(lines) = best.clone().filter(|l| !l.times.is_empty()) {
        early(lines.romanized());
    }
    match get(lrclib("search"), &[("track_name", name), ("artist_name", artist)]) {
        Ok(found) => {
            let apart = |v: &Value| (v["duration"].as_f64().unwrap_or(0.0) - seconds).abs();
            let mut all: Vec<&Value> = found.as_array().into_iter().flatten().filter(|v| apart(v) <= 3.0).collect();
            // Each word has to be right on time, so the closest length wins.
            all.sort_by(|a, b| apart(a).total_cmp(&apart(b)));
            let all: Vec<_> = all.into_iter().filter_map(|v| read(v).map(|l| (apart(v), l))).collect();
            let worded = all.iter().find(|(apart, l)| *apart <= 2.0 && !l.words.is_empty());
            let other = worded.or_else(|| all.iter().find(|(_, l)| !l.times.is_empty())).or(all.first()).map(|(_, l)| l.clone());
            if worded.is_some() || best.as_ref().is_none_or(|b| b.times.is_empty() && other.as_ref().is_some_and(|o| !o.times.is_empty())) {
                best = other.or(best);
            }
        }
        // What already came still counts.
        Err(e) if best.is_none() => return Err(e),
        Err(_) => {}
    }
    Ok(best.map(Lyrics::romanized))
}

fn read(v: &Value) -> Option<Lyrics> {
    if v["instrumental"] == true {
        return Some(Lyrics { instrumental: true, ..Lyrics::default() });
    }
    if v["hasWordSync"] == true && let Some(l) = v["lyricsfile"].as_str().and_then(read_worded) {
        return Some(l);
    }
    if let Some(l) = v["syncedLyrics"].as_str().map(read_timed).filter(|l| !l.lines.is_empty()) {
        return Some(l);
    }
    let lines: Vec<String> = v["plainLyrics"].as_str()?.lines().map(|l| l.trim().into()).collect();
    (!lines.is_empty()).then(|| Lyrics { lines, ..Lyrics::default() })
}

/// Start, end and text. The end is 0 if nobody wrote it down.
type Piece = (f64, f64, String);
/// A line's start and end, its text and its pieces.
type TimedLine = (f64, f64, String, Vec<Piece>);

/// `None` if no line has the time of its words.
fn put_together(mut all: Vec<TimedLine>) -> Option<Lyrics> {
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut l = Lyrics::default();
    let next_lines: Vec<f64> = all.iter().skip(1).map(|l| l.0).chain([f64::INFINITY]).collect();
    for ((at, line_end, text, mut pieces), next_line) in all.into_iter().zip(next_lines) {
        let nexts: Vec<f64> = pieces.iter().skip(1).map(|p| p.0).chain([next_line]).collect();
        let last = pieces.len().saturating_sub(1);
        for (i, (piece, next)) in pieces.iter_mut().zip(nexts).enumerate() {
            let (at, end) = (piece.0, piece.1);
            let end = if end > at { end }
                // Without an end, until the next one starts. The limit is for the silence between two of them.
                else if i < last && next > at { next.min(at + 1500.0) }
                else if i == last && line_end > at { line_end.min(at + 1500.0) }
                else { at + 400.0 };
            piece.1 = if next > at { end.min(next) } else { end };
        }
        l.times.push(at);
        l.words.push(words(pieces));
        l.lines.push(text.trim().into());
    }
    l.words.iter().any(|w| w.len() > 1).then_some(l)
}

/// Syllables become words again, except where the writing has no spaces to break the line at.
fn words(pieces: Vec<Piece>) -> Vec<Word> {
    let no_spaces = |c: Option<char>| c.is_some_and(|c| matches!(c, '\u{3000}'..='\u{30FF}' | '\u{3400}'..='\u{9FFF}' | '\u{FF00}'..='\u{FFEF}'));
    let mut all: Vec<Word> = vec![];
    for (at, end, text) in pieces {
        let (piece, space) = (text.trim(), text.ends_with(char::is_whitespace));
        // The letters so far, which become a part of the word at the end.
        let letters = piece.chars().count() as f64;
        match all.last_mut() {
            Some(last) if piece.is_empty() => last.space |= space,
            _ if piece.is_empty() => {}
            Some(last) if !last.space && !text.starts_with(char::is_whitespace)
                && !no_spaces(last.text.chars().last()) && !no_spaces(piece.chars().next()) => {
                last.text += piece;
                let before = last.syllables.last().map_or(0.0, |s| s.2);
                last.syllables.push((at, end, before + letters));
                last.space = space;
            }
            last => {
                if let Some(last) = last { last.space |= text.starts_with(char::is_whitespace) }
                all.push(Word { at, syllables: vec![(at, end, letters)], text: piece.into(), space });
            }
        }
    }
    for word in &mut all {
        let whole = word.syllables.last().map_or(1.0, |s| s.2);
        word.syllables.iter_mut().for_each(|s| s.2 /= whole);
    }
    all
}

/// LRCLIB's own format. It is YAML, but always written the same way, so its few fields are enough.
fn read_worded(file: &str) -> Option<Lyrics> {
    let text = |v: &str| match v.chars().next() {
        Some('"') => serde_json::from_str(v).unwrap_or_default(),
        Some('\'') => v.trim_matches('\'').replace("''", "'"),
        _ => v.to_string(),
    };
    let mut all: Vec<TimedLine> = vec![];
    for line in file.lines().skip_while(|l| *l != "lines:").skip(1).take_while(|l| l.starts_with([' ', '-'])) {
        if let Some(v) = line.strip_prefix("- text: ") {
            all.push((f64::NAN, 0.0, text(v), vec![]));
        } else if let Some(v) = line.strip_prefix("  - text: ") {
            all.last_mut()?.3.push((f64::NAN, 0.0, text(v)));
        } else if let Some(v) = line.strip_prefix("    start_ms: ") {
            all.last_mut()?.3.last_mut()?.0 = v.parse().ok()?;
        } else if let Some(v) = line.strip_prefix("  start_ms: ") {
            all.last_mut()?.0 = v.parse().ok()?;
        } else if let Some(v) = line.strip_prefix("  end_ms: ") {
            all.last_mut()?.1 = v.parse().ok()?;
        }
    }
    // Something this does not know: the plain lines still work.
    if all.iter().any(|(at, _, _, pieces)| at.is_nan() || pieces.iter().any(|p| p.0.is_nan())) {
        return None;
    }
    put_together(all)
}

/// Better Lyrics' format, the subtitles' TTML. The backing vocals stay out.
fn read_ttml(text: &str) -> Option<Lyrics> {
    let file = roxmltree::Document::parse(text).ok()?;
    let time = |node: roxmltree::Node, which| {
        node.attribute(which)?.trim_end_matches('s').split(':').try_fold(0.0, |sum, part| Some(sum * 60.0 + part.parse::<f64>().ok()?)).map(|s| s * 1000.0)
    };
    // Some lyrics bring their own lines in Latin letters, each one with the key of the line it is for.
    let latin: HashMap<&str, String> = file.descendants()
        .filter(|n| n.tag_name().name() == "transliteration" && n.attributes().any(|a| a.name() == "lang" && a.value().ends_with("-Latn")))
        .flat_map(|n| n.children()).filter_map(|n| {
            let sung = n.children().filter(|c| c.attributes().all(|a| a.name() != "role")).filter_map(|c| c.text()).collect::<String>();
            Some((n.attribute("for")?, sung.split_whitespace().collect::<Vec<_>>().join(" ")))
        }).collect();
    let mut romans = vec![];
    let all = file.descendants().filter(|n| n.has_tag_name("p") || n.tag_name().name() == "p").filter_map(|p| {
        let mut pieces: Vec<Piece> = vec![];
        for n in p.children() {
            if n.is_text() {
                // The space between two words.
                if let Some(last) = pieces.last_mut() { last.2 += n.text().unwrap_or_default() }
            } else if let Some(at) = time(n, "begin") && n.attributes().all(|a| a.name() != "role") {
                pieces.push((at, time(n, "end").unwrap_or_default(), n.text().unwrap_or_default().into()));
            }
        }
        let line = if pieces.is_empty() { p.text().unwrap_or_default().into() } else { pieces.iter().map(|p| p.2.as_str()).collect::<String>() };
        if line.trim().is_empty() {
            return None;
        }
        let at = time(p, "begin")?;
        let key = p.attributes().find(|a| a.name() == "key").map(|a| a.value());
        romans.push((at, key.and_then(|k| latin.get(k)).cloned().unwrap_or_default()));
        Some((at, time(p, "end").unwrap_or_default(), line, pieces))
    }).collect();
    // The same order `put_together` gives the lines.
    romans.sort_by(|a, b| a.0.total_cmp(&b.0));
    put_together(all).map(|l| Lyrics { better: true, romans: romans.into_iter().map(|r| r.1).collect(), ..l })
}

/// Lines like `[01:23.45] text`. A line may carry several times.
fn read_timed(text: &str) -> Lyrics {
    let mut all: Vec<(f64, &str)> = vec![];
    for line in text.lines() {
        let (mut rest, mut times) = (line.trim(), vec![]);
        while let Some((time, after)) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
            let Some(ms) = time.split_once(':').and_then(|(m, s)| {
                Some((m.parse::<f64>().ok()? * 60.0 + s.parse::<f64>().ok()?) * 1000.0)
            }) else { break };
            times.push(ms);
            rest = after.trim();
        }
        all.extend(times.into_iter().map(|t| (t, rest)));
    }
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    Lyrics { times: all.iter().map(|l| l.0).collect(), lines: all.iter().map(|l| l.1.into()).collect(), ..Lyrics::default() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::simulator::web::FakeApi;
    use serde_json::json;

    #[test]
    fn reads_times_and_finds_the_line() {
        let l = read_timed("[ar:Someone]\n[00:10.50] one\n[00:05.00][00:20.00] chorus\n[00:15.00]\n");
        assert_eq!(l.lines, ["chorus", "one", "", "chorus"]);
        assert_eq!([0.0, 5000.0, 12000.0, 99000.0].map(|t| l.line_at(t)), [-1, 0, 1, 3]);
        assert_eq!(read(&json!({"plainLyrics": "a\nb"})).unwrap().times.len(), 0);
        assert!(read(&json!({"instrumental": true})).unwrap().instrumental);
        assert_eq!(read(&Value::Null), None);
    }

    #[test]
    fn reads_the_time_of_each_word() {
        let l = read_worded("version: '1.0'\nlines:\n- text: 'Couldn''t beat'\n  start_ms: 550\n  end_ms: 3454\n  words:\n  - text: 'Couldn''t '\n    start_ms: 550\n  - text: be\n    start_ms: 900\n    end_ms: 1000\n  - text: \"at\"\n    start_ms: 1100\n- text: 愛して\n  start_ms: 4000\n  words:\n  - text: 愛\n    start_ms: 4000\n  - text: して\n    start_ms: 4300\nplain: |-\n  Couldn't beat\n").unwrap();
        assert_eq!((l.lines.clone(), l.times.clone()), (vec!["Couldn't beat".to_string(), "愛して".into()], vec![550.0, 4000.0]));
        let of = |i: i32| l.words_of(i).iter().map(|w| (w.at, w.text.as_str(), w.space)).collect::<Vec<_>>();
        // Syllables of one word light up together. Japanese has no spaces, so there each piece is on its own.
        assert_eq!(of(0), [(550.0, "Couldn't", true), (900.0, "beat", false)]);
        assert_eq!(of(1), [(4000.0, "愛", false), (4300.0, "して", false)]);
        // The last word goes to the end of its line, if somebody wrote it down.
        assert_eq!([0, 1].map(|i| l.words_of(i).iter().map(|w| w.syllables.clone()).collect::<Vec<_>>()),
            [[vec![(550.0, 900.0, 1.0)], vec![(900.0, 1100.0, 0.5), (1100.0, 2600.0, 1.0)]], [vec![(4000.0, 4300.0, 1.0)], vec![(4300.0, 4700.0, 1.0)]]]);
        assert_eq!([0.0, 550.0, 725.0, 900.0, 1000.0, 1850.0, 3000.0, 4150.0].map(|t| l.sung(t)), [0.0, 0.0, 0.5, 1.0, 1.25, 1.75, 2.0, 0.5]);
        assert_eq!([-1, 2].map(|i| of(i).len()), [0, 0]);
        assert_eq!([0.0, 550.0, 950.0, 4000.0, 5000.0].map(|t| l.next_change(t)), [Some(550.0), Some(350.0), Some(3050.0), Some(300.0), None]);
        assert_eq!(read_worded("lines:\n- text: a\n  begins: 3\n"), None);

        let l = read_ttml(r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata"><body><div>
            <p begin="1:02.500" end="1:04.000"><span begin="1:02.500" end="1:02.700">Lil</span> <span begin="1:03.000" end="1:03.100">Ba</span><span begin="1:03.200" end="1:09.000">by</span> <span ttm:role="x-bg"><span begin="1:03.500">(Aye)</span></span></p>
            <p begin="1:04.000"><span begin="1:04.000">x</span></p></div></body></tt>"#).unwrap();
        assert_eq!((l.lines.as_slice(), l.times.as_slice(), l.better), (&["Lil Baby".to_string(), "x".into()][..], &[62_500.0, 64_000.0][..], true));
        // The light rests in the silences, and is done before the next line even if the voice goes on.
        assert_eq!([62_600.0, 62_700.0, 62_900.0, 63_100.0, 63_150.0, 63_600.0, 63_999.9].map(|t| (l.sung(t) * 100.0).round()), [50.0, 100.0, 100.0, 150.0, 150.0, 175.0, 200.0]);
        assert_eq!(read_ttml("<html>oops"), None);

        // Out of order, in pieces, with a second voice, and one line without its own.
        let l = read_ttml(r#"<tt xmlns:itunes="i" xmlns:ttm="m"><transliterations><transliteration xml:lang="ja-Latn">
            <text for="L2"><span begin="2.0">kimi</span> <span begin="2.5">to</span><span ttm:role="x-bg"><span>(hai)</span></span></text><text for="L1">sakura</text></transliteration></transliterations>
            <p begin="2.0" itunes:key="L2"><span begin="2.0">君</span><span begin="2.5">と</span></p><p begin="1.0" itunes:key="L1">桜</p><p begin="3.0" itunes:key="L3">さくら</p></tt>"#).unwrap();
        assert_eq!((l.lines.clone(), l.romans.clone()), (vec!["桜".to_string(), "君と".into(), "さくら".into()], vec!["sakura".to_string(), "kimi to".into(), String::new()]));
        #[cfg(windows)]
        assert_eq!(l.romanized().romans, ["sakura", "kimi to", "sakura"]);
    }

    #[test]
    fn asks_the_next_place_only_when_needed_and_then_never_again() {
        let fake = FakeApi::open(0, None);
        let folder = std::env::temp_dir().join(format!("suzu-lyrics-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        let sources = Sources::simulated(fake.port, folder.clone());
        let song = |id: &str| Track { uri: format!("spotify:track:{id}"), name: "Song".into(), artist: "One".into(), duration_ms: 200_000.0, ..Track::default() };
        let worded = |duration: f64| json!({"duration": duration, "hasWordSync": true, "syncedLyrics": "[00:01.00] a b",
            "lyricsfile": "lines:\n- text: a b\n  start_ms: 1000\n  words:\n  - text: 'a '\n    start_ms: 1000\n  - text: b\n    start_ms: 1500\n"});
        let lines = json!({"duration": 200.0, "syncedLyrics": "[00:01.00] a b"});
        let total = || ["/api/get", "/api/search", "/getLyrics"].map(|p| fake.received_count(p));

        fake.respond(200, "", json!({"ttml": r#"<tt><p begin="1.0"><span begin="1.0" end="1.2">a</span> <span begin="1.5">b</span></p></tt>"#}));
        let l = find(&sources, &song("one"), |_| panic!("already whole")).unwrap().unwrap();
        assert_eq!((l.better, l.words[0].len()), (true, 2));
        assert_eq!(total(), [0, 0, 1]);

        fake.respond(404, "", json!({}));
        fake.respond(200, "", lines.clone());
        fake.respond(200, "", json!([worded(215.0), worded(201.0), lines]));
        let mut early = None;
        let l = find(&sources, &song("two"), |l| early = Some(l)).unwrap().unwrap();
        assert_eq!((l.better, l.words[0].len(), early.unwrap().words.len()), (false, 2, 0));
        assert_eq!(total(), [1, 1, 2]);

        // Both are on the computer now.
        assert!(find(&sources, &song("one"), |_| {}).unwrap().unwrap().better);
        assert_eq!(find(&sources, &song("two"), |_| {}).unwrap().unwrap().lines, ["a b"]);
        assert_eq!(total(), [1, 1, 2]);

        // A remix with another length would run ahead of the music.
        fake.respond(500, "", json!({}));
        fake.respond(200, "", lines.clone());
        fake.respond(200, "", json!([worded(215.0), worded(203.0)]));
        assert!(find(&sources, &song("three"), |_| {}).unwrap().unwrap().words.is_empty());
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn searches_when_the_exact_name_is_missing() {
        let fake = FakeApi::open(0, None);
        let track = Track { name: "Song - Remastered 2011".into(), artist: "One, Two".into(), duration_ms: 200_400.0, ..Track::default() };
        fake.respond(404, "", json!({}));
        fake.respond(404, "", json!({}));
        fake.respond(200, "", json!([
            {"duration": 300.0, "plainLyrics": "too long"}, {"duration": 200.0, "plainLyrics": "plain"},
            {"duration": 201.0, "plainLyrics": "x", "syncedLyrics": "[00:01.00] timed"}]));
        let l = find(&Sources::simulated(fake.port, PathBuf::new()), &track, |_| {}).unwrap().unwrap();
        assert_eq!((l.lines, l.times), (vec!["timed".to_string()], vec![1000.0]));
        assert_eq!(fake.received_count("/api/search?track_name=Song&artist_name=One"), 1);
    }
}
