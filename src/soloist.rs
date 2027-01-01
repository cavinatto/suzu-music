//! Starts Soloist and talks to it over WebSocket.
//! Protocol: https://developer.spotify.com/documentation/soloist/reference/websocket-api

use std::{
    fs,
    io::{self, BufRead, BufReader, Read},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    path::{Path, PathBuf},
    process::Child,
    sync::{Arc, Mutex, mpsc::{Receiver, RecvTimeoutError}},
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use tungstenite::{Error, Message, WebSocket};

use crate::{equalizer::{self, Gains}, state::{PlayerState, Repeat, Track, link_uri, now_ms}, setup, storage};

pub const SIMULATED_PORT: u16 = 8765;
pub const DEVICE_NAME: &str = "Suzu Music";

/// Requests the window makes.
pub enum Request {
    Toggle,
    Next,
    Previous,
    Volume(u8),
    /// Jumps to a point in the song, in milliseconds.
    Seek(f64),
    Play(String),
    /// Plays the first one and queues the others, without the Web API.
    PlayHere(Vec<String>),
    Shuffle(bool),
    /// Moves to the next repeat mode.
    Repeat,
    AddToQueue(String),
    /// Keeps the songs at a similar volume. Soloist restarts to do it.
    Normalize(bool),
    /// Also restarts Soloist, once the person stops moving the bands.
    Equalizer(Gains),
    /// Runs this with Soloist closed, because it locks its key while open, and then opens it again.
    Restart(Box<dyn FnOnce() + Send>),
}

/// What still has to be done before anything can play.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Missing {
    #[default]
    Nothing,
    Soloist,
    Key,
    KeyRefused,
    /// Nobody picked this device in a Spotify app yet.
    Pairing,
}

/// Everything the window shows.
#[derive(Clone, Default)]
pub struct Panel {
    pub state: PlayerState,
    pub notice: String,
    pub connected: bool,
    pub missing: Missing,
}

enum Ending {
    AppClosed,
    Dropped,
    Restart,
}

/// Follows how long the current song has been heard.
#[derive(Default)]
struct Listening {
    uri: String,
    heard_ms: f64,
    last_ms: f64,
    noted: bool,
}

impl Listening {
    /// True once per play, after 30 seconds or half of a shorter song.
    fn note(&mut self, state: &PlayerState, now: f64) -> bool {
        let Some(track) = &state.track else { return false };
        let ms = state.position_ms(now);
        let started_over = ms < 5_000.0 && self.last_ms > ms + 10_000.0;
        if track.uri != self.uri || started_over {
            *self = Self { uri: track.uri.clone(), last_ms: ms, ..Self::default() };
        }
        // Jumping ahead does not count as listening.
        self.heard_ms += (ms - self.last_ms).clamp(0.0, 1_000.0);
        self.last_ms = ms;
        let enough = track.duration_ms > 0.0 && self.heard_ms >= (track.duration_ms / 2.0).min(30_000.0);
        enough && !std::mem::replace(&mut self.noted, enough)
    }
}

pub struct Controller<F: Fn(&Panel)> {
    panel: Panel,
    notify: F,
    requests: Receiver<Request>,
    /// Called once for every song heard.
    on_play: Box<dyn Fn(Track) + Send>,
    listening: Listening,
    /// Fixed simulator port, or `None` to use the real Soloist.
    simulated: Option<u16>,
    process: Option<Child>,
    /// What Soloist's log says is wrong with the key.
    key: Arc<Mutex<Missing>>,
    volume_file: PathBuf,
    /// Since when there is an unsaved volume.
    unsaved_since: Option<Instant>,
    /// Last volume sent by this app.
    sent: Option<(u8, Instant)>,
    /// Play or pause just asked here, shown before Soloist answers.
    toggled: Option<(bool, Instant)>,
    /// The next queue to arrive is the whole one, asked for here.
    whole_queue: bool,
    /// `None` leaves it as Soloist had it.
    pub normalize: Option<bool>,
    pub equalizer: Gains,
    /// What the running Soloist started with.
    equalizer_in_use: Gains,
    /// When the bands last moved.
    equalizer_moved: Option<Instant>,
    /// Song and position that come back after a restart.
    resume: Option<Resume>,
    /// When this app started Soloist.
    started: Option<Instant>,
}

struct Resume {
    uri: String,
    ms: f64,
    logged_in: Option<Instant>,
    /// When Soloist was asked to play it.
    asked: Option<Instant>,
}

/// So several bands moved in a row cost one restart.
const EQUALIZER_WAIT: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 800 });

/// Connecting takes a few seconds and needs nothing from the person. Past this, something is wrong.
const PATIENCE: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 15 });

const PICK_ME: &str = "Almost there: open Spotify on your phone or computer, on the same network, and pick \"Suzu Music\" in the device list.";

impl<F: Fn(&Panel)> Controller<F> {
    pub fn new(folder: PathBuf, simulated: Option<u16>, requests: Receiver<Request>, on_play: Box<dyn Fn(Track) + Send>, notify: F) -> Self {
        Self {
            panel: Panel::default(),
            notify,
            requests,
            on_play,
            listening: Listening::default(),
            simulated,
            process: None,
            key: Arc::default(),
            volume_file: folder.join("volume.json"),
            unsaved_since: None,
            sent: None,
            toggled: None,
            whole_queue: false,
            normalize: None,
            equalizer: Gains::default(),
            equalizer_in_use: Gains::default(),
            equalizer_moved: None,
            resume: None,
            started: None,
        }
    }

    /// Stays connected until the window closes. If the connection drops, tries again.
    pub fn run(mut self) {
        loop {
            let wait = match self.connect() {
                Ok(ws) => {
                    self.change(|p| { p.connected = true; p.notice.clear() });
                    if matches!(self.talk(ws), Ending::AppClosed) {
                        break;
                    }
                    // It comes back by itself. If it does not, `connect` says why.
                    self.change(|p| *p = Panel::default());
                    self.started = Some(Instant::now());
                    Duration::from_millis(500)
                }
                Err((notice, wait)) => {
                    if let Some(notice) = notice {
                        self.change(|p| p.notice = notice);
                    }
                    wait
                }
            };
            if self.window_closed(wait) {
                break;
            }
        }
        self.save_volume();
        self.stop_soloist();
    }

    fn stop_soloist(&mut self) {
        if let Some(mut p) = self.process.take() {
            let _ = p.kill();
            let _ = p.wait();
        }
    }

    fn move_bands(&mut self, gains: Gains) {
        self.equalizer = gains;
        self.equalizer_moved = Some(Instant::now());
    }

    fn restart(&mut self) -> Ending {
        let state = &self.panel.state;
        self.resume = state.track.as_ref().filter(|_| state.playing)
            .map(|t| Resume { uri: t.uri.clone(), ms: state.position_ms(now_ms()), logged_in: None, asked: None });
        self.save_volume();
        self.stop_soloist();
        if self.simulated.is_some() {
            self.equalizer_in_use = self.equalizer;
        }
        Ending::Restart
    }

    fn change(&mut self, f: impl FnOnce(&mut Panel)) {
        f(&mut self.panel);
        (self.notify)(&self.panel);
    }

    /// Waits without blocking the close. Requests made while disconnected are dropped.
    fn window_closed(&mut self, wait: Duration) -> bool {
        let end = Instant::now() + wait;
        loop {
            match self.requests.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Ok(Request::Normalize(on)) => {
                    self.normalize = Some(on);
                    self.stop_soloist();
                }
                // Restarts after connecting, if this Soloist already started without it.
                Ok(Request::Equalizer(gains)) => self.move_bands(gains),
                Ok(Request::Restart(change)) => {
                    self.stop_soloist();
                    // What it said about the last key no longer counts.
                    self.change(|p| *p = Panel::default());
                    change();
                    return false;
                }
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => return false,
                Err(RecvTimeoutError::Disconnected) => return true,
            }
        }
    }

    // ---- Connection ----

    /// Error: notice for the screen (if any) and how long to wait before trying again.
    fn connect(&mut self) -> Result<WebSocket<TcpStream>, (Option<String>, Duration)> {
        if let Some(port) = self.simulated {
            return open(port).map_err(|_| {
                (Some("The simulator is closed. Open the simulator.".into()), Duration::from_secs(1))
            });
        }
        // Soloist writes the port it picked here.
        let port = storage::local_data().join("soloist/data/ws.port");
        let ws = fs::read_to_string(port).ok()
            .and_then(|t| t.trim().parse().ok())
            .and_then(|p| open(p).ok());
        if let Some(ws) = ws {
            return Ok(ws);
        }
        if let Some(p) = &mut self.process {
            match p.try_wait() {
                Ok(None) => {
                    let late = self.panel.notice.is_empty() && self.started.is_some_and(|t| t.elapsed() > PATIENCE);
                    return Err((late.then(|| "Soloist is taking too long to start. Close Suzu Music and open it again.".into()), Duration::from_millis(100)));
                }
                Ok(Some(output)) => {
                    self.process = None;
                    // The last lines of the log may still be on their way.
                    std::thread::sleep(Duration::from_millis(200));
                    let missing = *self.key.lock().unwrap();
                    self.change(|p| p.missing = missing);
                    return Err((Some(exit_reason(output.code())), Duration::from_secs(5)));
                }
                Err(_) => self.process = None,
            }
        }
        let Some(program) = setup::find_soloist() else {
            self.change(|p| p.missing = Missing::Soloist);
            return Err((Some("Soloist, Spotify's player, is not installed.".into()), Duration::from_secs(2)));
        };
        // Without it, the music plays as it always did.
        let _ = equalizer::write(&storage::local_data().join("soloist/data"), &self.equalizer);
        self.equalizer_in_use = self.equalizer;
        match start_soloist(&program, storage::read_volume(&self.volume_file), self.normalize) {
            Ok(mut p) => {
                self.key = Arc::default();
                watch_output(p.stdout.take(), &self.key);
                watch_output(p.stderr.take(), &self.key);
                self.process = Some(p);
                self.started = Some(Instant::now());
                Err((None, Duration::from_millis(100)))
            }
            Err(e) => Err((Some(e), Duration::from_secs(2))),
        }
    }

    fn talk(&mut self, mut ws: WebSocket<TcpStream>) -> Ending {
        let since = Instant::now();
        loop {
            // Waits on the window's requests, not on the socket, so a click never waits its turn.
            let mut wait = Duration::ZERO;
            if ws.get_ref().set_nonblocking(true).is_err() { return Ending::Dropped }
            let message = ws.read();
            if ws.get_ref().set_nonblocking(false).is_err() { return Ending::Dropped }
            match message {
                Ok(Message::Text(t)) => {
                    if let Ok(event) = serde_json::from_str::<Value>(&t)
                        && self.receive(&mut ws, &event).is_err()
                    {
                        return Ending::Dropped;
                    }
                }
                Ok(Message::Close(_)) => return Ending::Dropped,
                Ok(_) => {}
                // shortcut: looks for Soloist's messages 20 times a second, switch to async if it gets heavy.
                Err(Error::Io(e)) if nothing_new(&e) => wait = Duration::from_millis(50),
                Err(_) => return Ending::Dropped,
            }
            match self.requests.recv_timeout(wait) {
                Ok(Request::Normalize(on)) => {
                    self.normalize = Some(on);
                    return self.restart();
                }
                Ok(Request::Restart(change)) => {
                    let ending = self.restart();
                    self.change(|p| *p = Panel::default());
                    change();
                    return ending;
                }
                Ok(Request::Equalizer(gains)) => self.move_bands(gains),
                Ok(p) => if self.handle(&mut ws, p).is_err() { return Ending::Dropped },
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ending::AppClosed,
            }
            // By now Soloist did it or not: asks, so the button never stays wrong.
            if self.toggled.is_some_and(|(_, when)| when.elapsed() > Duration::from_secs(1)) {
                self.toggled = None;
                if send_command(&mut ws, json!({"command": "get_state"})).is_err() { return Ending::Dropped }
            }
            if self.equalizer_moved.is_some_and(|t| t.elapsed() > EQUALIZER_WAIT) {
                self.equalizer_moved = None;
                if self.equalizer != self.equalizer_in_use {
                    return self.restart();
                }
            }
            if self.resume.is_some() && self.bring_back(&mut ws, since).is_err() { return Ending::Dropped }
            let missing = match *self.key.lock().unwrap() {
                _ if self.panel.state.logged_in => Missing::Nothing,
                // It takes a moment to bring back a pairing from before.
                Missing::Nothing if since.elapsed() > Duration::from_secs(3) => Missing::Pairing,
                key => key,
            };
            if missing != self.panel.missing {
                self.change(|p| p.missing = missing);
            }
            if missing == Missing::Pairing && since.elapsed() > PATIENCE && self.panel.notice.is_empty() {
                self.change(|p| p.notice = PICK_ME.into());
            }
            if self.panel.state.playing && self.listening.note(&self.panel.state, now_ms())
                && let Some(track) = self.panel.state.track.clone()
            {
                (self.on_play)(track);
            }
            if self.unsaved_since.is_some_and(|t| t.elapsed() > Duration::from_secs(1)) {
                self.save_volume();
            }
        }
    }

    /// After a restart, puts the song back where it was.
    fn bring_back(&mut self, ws: &mut WebSocket<TcpStream>, since: Instant) -> Result<(), Error> {
        let Some(mut resume) = self.resume.take() else { return Ok(()) };
        let state = &self.panel.state;
        let same_song = state.track.as_ref().is_some_and(|t| t.uri == resume.uri);
        if state.logged_in && resume.logged_in.is_none() {
            resume.logged_in = Some(Instant::now());
        }
        match resume.asked {
            // Gives up if the person moved on, or if Spotify does not answer.
            _ if since.elapsed() > Duration::from_secs(20) => {}
            None if state.logged_in && same_song => {
                self.play(ws, json!({"command": "play"}))?;
                resume.asked = Some(Instant::now());
                self.resume = Some(resume);
            }
            // Spotify did not hand the list back, so at least the song goes on.
            None if resume.logged_in.is_some_and(|t| t.elapsed() > Duration::from_secs(3)) => {
                self.play(ws, json!({"command": "play", "uri": resume.uri}))?;
                resume.asked = Some(Instant::now());
                self.resume = Some(resume);
            }
            None => self.resume = Some(resume),
            Some(_) if same_song && state.playing => {
                if (state.position_ms(now_ms()) - resume.ms).abs() > 2_000.0 {
                    send_command(ws, json!({"command": "seek", "position_ms": resume.ms as u64}))?;
                }
            }
            Some(asked) => if asked.elapsed() < Duration::from_secs(5) { self.resume = Some(resume) },
        }
        Ok(())
    }

    // ---- Incoming events ----

    fn receive(&mut self, ws: &mut WebSocket<TcpStream>, event: &Value) -> Result<(), Error> {
        if let Some(upcoming) = event["upcoming"].as_array() {
            self.whole_queue = !self.whole_queue && upcoming.len() == NOTICE_SIZE;
            if self.whole_queue {
                return send_command(ws, json!({"command": "get_queue"}));
            }
        }
        let (volume_before, was_logged_in) = (self.panel.state.volume, self.panel.state.logged_in);
        let song = |s: &PlayerState| s.track.as_ref().map(|t| t.uri.clone());
        let song_before = song(&self.panel.state);
        self.panel.state.apply(event);
        // A new song brings its own state.
        if song(&self.panel.state) != song_before {
            self.toggled = None;
        }
        // Notices sent before the click still tell the old story.
        if let Some((playing, _)) = self.toggled && self.panel.state.playing != playing {
            self.panel.state.set_playing(playing);
        }
        // Before pairing, Soloist refuses these requests.
        if self.panel.state.logged_in && !was_logged_in {
            self.panel.notice.clear();
            send_command(ws, json!({"command": "get_state"}))?;
            send_command(ws, json!({"command": "get_queue"}))?;
        }
        match event["type"].as_str() {
            Some("error") => {
                let reason = event["message"].as_str().unwrap_or("no reason given");
                self.panel.notice = format!("Soloist refused the request: {reason}");
            }
            Some("command_result") => self.panel.notice.clear(),
            _ => {}
        }
        if event["volume"].is_u64() {
            // Right after sending from here, the notice that arrives may be the echo of an old volume.
            match self.sent.filter(|(_, when)| when.elapsed() < Duration::from_secs(1)) {
                Some((v, _)) => self.panel.state.volume = v,
                None if self.panel.state.volume != volume_before => self.unsaved_since = Some(Instant::now()),
                None => {}
            }
        }
        (self.notify)(&self.panel);
        Ok(())
    }

    // ---- Requests from the window ----

    fn handle(&mut self, ws: &mut WebSocket<TcpStream>, request: Request) -> Result<(), Error> {
        match request {
            Request::Toggle => {
                let playing = !self.panel.state.playing;
                if playing { self.play(ws, json!({"command": "play"}))? } else { send_command(ws, json!({"command": "pause"}))? }
                self.panel.state.set_playing(playing);
                self.toggled = Some((playing, Instant::now()));
            }
            Request::Next => send_command(ws, json!({"command": "skip_next"}))?,
            Request::Previous => send_command(ws, json!({"command": "skip_prev"}))?,
            Request::Shuffle(turn_on) => send_command(ws, json!({"command": "set_shuffle", "enabled": turn_on}))?,
            // The documentation asks for two commands, turning one mode off before the other on.
            Request::Repeat => {
                let (first, second) = match self.panel.state.repeat {
                    Repeat::Off => (("set_repeat_track", false), ("set_repeat_context", true)),
                    Repeat::List => (("set_repeat_context", false), ("set_repeat_track", true)),
                    Repeat::Song => (("set_repeat_track", false), ("set_repeat_context", false)),
                };
                for (command, turn_on) in [first, second] {
                    send_command(ws, json!({"command": command, "enabled": turn_on}))?;
                }
            }
            // Tracks only: Soloist does not queue albums or playlists.
            Request::AddToQueue(uri) => {
                send_command(ws, json!({"command": "add_to_queue", "uri": uri}))?;
                send_command(ws, json!({"command": "get_queue"}))?;
            }
            Request::Seek(ms) => send_command(ws, json!({"command": "seek", "position_ms": ms.max(0.0) as u64}))?,
            Request::Play(link) => match link_uri(&link) {
                Some(uri) => self.play(ws, json!({"command": "play", "uri": uri}))?,
                None => self.panel.notice =
                    "Link not recognized. Use a Spotify song, album or playlist link.".into(),
            },
            Request::PlayHere(uris) => if let Some((first, others)) = uris.split_first() {
                self.play(ws, json!({"command": "play", "uri": first}))?;
                for uri in others {
                    send_command(ws, json!({"command": "add_to_queue", "uri": uri}))?;
                }
                send_command(ws, json!({"command": "get_queue"}))?;
            },
            // `talk` takes care of it, because the connection ends there.
            Request::Normalize(_) | Request::Equalizer(_) | Request::Restart(_) => {}
            Request::Volume(v) => {
                let v = v.min(100);
                self.panel.state.volume = v;
                self.sent = Some((v, Instant::now()));
                self.unsaved_since = Some(Instant::now());
                send_command(ws, json!({"command": "set_volume", "volume": v}))?;
            }
        }
        (self.notify)(&self.panel);
        Ok(())
    }

    /// Brings the sound to this computer before playing.
    fn play(&self, ws: &mut WebSocket<TcpStream>, command: Value) -> Result<(), Error> {
        if !self.panel.state.is_active {
            send_command(ws, json!({"command": "activate"}))?;
        }
        send_command(ws, command)
    }

    fn save_volume(&mut self) {
        if self.unsaved_since.take().is_some()
            && let Err(e) = storage::save_volume(&self.volume_file, self.panel.state.volume)
        {
            self.change(|p| p.notice = format!("Couldn't save the volume: {e}"));
        }
    }
}

/// Soloist only sends this many songs when the queue changes. The rest has to be asked for.
const NOTICE_SIZE: usize = 10;

fn send_command(ws: &mut WebSocket<TcpStream>, mut command: Value) -> Result<(), Error> {
    command["type"] = "command".into();
    ws.send(Message::text(command.to_string()))
}

fn nothing_new(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut)
}

/// Always connects to this computer (127.0.0.1), never to the network.
fn open(port: u16) -> Result<WebSocket<TcpStream>, Error> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let connection = TcpStream::connect_timeout(&address, Duration::from_secs(1))?;
    connection.set_nodelay(true)?;
    connection.set_read_timeout(Some(Duration::from_secs(2)))?;
    connection.set_write_timeout(Some(Duration::from_secs(2)))?;
    let (ws, _) = tungstenite::client(format!("ws://{address}/"), connection)
        .map_err(|e| Error::Io(io::Error::other(e.to_string())))?;
    Ok(ws)
}

fn start_soloist(program: &Path, volume: Option<u8>, normalize: Option<bool>) -> Result<Child, String> {
    let mut command = setup::command(program);
    command.args(["--device-name", DEVICE_NAME, "--ws", "127.0.0.1:0", "--verbose"])
        .args(volume.map(|v| format!("--initial-volume={v}")))
        .args(normalize.map(|on| format!("--volume-normalization={}", if on { "normal" } else { "off" })));
    command.spawn().map_err(|e| format!("Couldn't start Soloist: {e}"))
}

/// Reads Soloist's log without keeping anything, because it may hold account data.
fn watch_output(output: Option<impl Read + Send + 'static>, key: &Arc<Mutex<Missing>>) {
    let Some(output) = output else { return };
    let key = key.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(output).split(b'\n').map_while(Result::ok) {
            if let Some(v) = key_status_in_line(&String::from_utf8_lossy(&line)) {
                *key.lock().unwrap() = v;
            }
        }
    });
}

/// `None` if the line says nothing about the key.
fn key_status_in_line(line: &str) -> Option<Missing> {
    if line.contains("make sure the API key is valid") {
        Some(Missing::KeyRefused)
    } else if line.contains("API key setup is incomplete") {
        Some(Missing::Key)
    } else {
        line.contains("-> LOGGED_IN").then_some(Missing::Nothing)
    }
}

fn exit_reason(code: Option<i32>) -> String {
    match code {
        Some(10) => "This version of Soloist expired (each one lasts 90 days). Suzu Music is getting the new one.".into(),
        _ => format!("Soloist closed (code {}). Check that the account is Premium and that it isn't already open somewhere else.",
            code.map_or("unknown".into(), |c| c.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Sender, channel};
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::simulator;

    struct Harness {
        panel: Arc<Mutex<Panel>>,
        requests: Option<Sender<Request>>,
        line: Option<std::thread::JoinHandle<()>>,
        folder: PathBuf,
        sim: simulator::Simulator,
    }

    impl Harness {
        fn new(name: &str, duration_ms: u64) -> Self {
            let folder = std::env::temp_dir().join(format!("suzu-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&folder);
            fs::create_dir_all(&folder).unwrap();
            let sim = simulator::Simulator::open(0, duration_ms);
            let mut t = Self { panel: Arc::default(), requests: None, line: None, folder, sim };
            t.open_app();
            t
        }

        fn open_app(&mut self) {
            self.open_app_until("connect", |p| p.connected && p.state.track.is_some());
        }

        fn open_app_until(&mut self, what: &str, f: impl Fn(&Panel) -> bool) {
            let (tx, rx) = channel();
            let panel = self.panel.clone();
            let c = Controller::new(self.folder.clone(), Some(self.sim.port), rx, Box::new(|_| {}),
                move |p: &Panel| *panel.lock().unwrap() = p.clone());
            self.requests = Some(tx);
            self.line = Some(std::thread::spawn(move || c.run()));
            self.until(what, f);
        }

        fn close_app(&mut self) {
            self.requests = None;
            self.line.take().unwrap().join().unwrap();
        }

        fn ask(&self, p: Request) {
            self.requests.as_ref().unwrap().send(p).unwrap();
        }

        fn until(&self, what: &str, f: impl Fn(&Panel) -> bool) {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !f(&self.panel.lock().unwrap()) {
                assert!(Instant::now() < deadline, "did not happen: {what}");
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        fn name(&self) -> String {
            self.panel.lock().unwrap().state.track.clone().unwrap().name
        }
    }

    #[test]
    fn play_pause_skip_volume_and_queue() {
        let t = Harness::new("basic", 60_000);
        t.until("read the queue", |p| p.state.queue.len() == 4);
        t.ask(Request::Play("not a link".into()));
        t.until("refuse the link", |p| p.notice.starts_with("Link not recognized"));
        let first = t.name();
        t.ask(Request::Toggle);
        t.until("play", |p| p.state.playing && p.state.is_active);
        t.ask(Request::Next);
        t.until("skip", |p| p.state.track.as_ref().unwrap().name != first);
        t.ask(Request::Previous);
        t.until("go back", |p| p.state.track.as_ref().unwrap().name == first);
        t.ask(Request::Volume(25));
        t.until("volume on the server", |_| t.sim.volume() == 25);
        t.ask(Request::Seek(30_000.0));
        t.until("seek", |p| p.state.position_ms(crate::state::now_ms()) >= 30_000.0);
        t.ask(Request::Toggle);
        t.until("pause", |p| !p.state.playing);
        t.ask(Request::Play("https://open.spotify.com/track/simulated3?si=x".into()));
        t.until("play the link", |p| p.state.playing
            && p.state.track.as_ref().unwrap().uri == "spotify:track:simulated3");
    }

    #[test]
    fn button_follows_the_click_and_then_the_truth() {
        let t = Harness::new("toggle", 60_000);
        t.ask(Request::Toggle);
        t.until("play on the server", |p| p.state.playing && t.sim.playing());
        // Paused on the phone right after the click here.
        t.sim.pause();
        t.until("show the pause", |p| !p.state.playing);
        assert!(!t.sim.playing());
    }

    #[test]
    fn shuffle_and_repeat() {
        let t = Harness::new("modes", 60_000);
        t.ask(Request::Shuffle(true));
        t.until("turn shuffle on", |p| p.state.shuffle);
        for mode in [Repeat::List, Repeat::Song, Repeat::Off, Repeat::List] {
            t.ask(Request::Repeat);
            t.until("switch repeat", |p| p.state.repeat == mode);
        }
        t.ask(Request::Shuffle(false));
        t.until("turn shuffle off", |p| !p.state.shuffle && p.state.repeat == Repeat::List);
    }

    #[test]
    fn remembers_volume_changed_here_or_on_the_phone() {
        let mut t = Harness::new("volume", 60_000);
        let file = t.folder.join("volume.json");
        t.ask(Request::Volume(70));
        t.until("volume on the server", |_| t.sim.volume() == 70);
        t.until("save", |_| storage::read_volume(&file) == Some(70));
        t.sim.change_volume(55);
        t.until("show", |p| p.state.volume == 55);
        t.close_app();
        assert_eq!(storage::read_volume(&file), Some(55));
    }

    #[test]
    fn reconnects_after_a_drop() {
        let t = Harness::new("drop", 60_000);
        t.sim.drop_clients();
        t.until("notice the drop", |p| !p.connected && p.notice.is_empty());
        t.until("reconnect", |p| p.connected && p.notice.is_empty());
        t.ask(Request::Toggle);
        t.until("play again", |p| p.state.playing);
    }

    #[test]
    fn shows_the_queue_right_after_pairing() {
        let mut t = Harness::new("pairing", 60_000);
        t.close_app();
        t.sim.set_paired(false);
        *t.panel.lock().unwrap() = Panel::default();
        let logged_out = |p: &Panel| p.connected && !p.state.logged_in;
        t.open_app_until("connect without login", logged_out);
        t.until("ask to be picked", |p| p.missing == Missing::Pairing && p.notice == PICK_ME);
        t.sim.set_paired(true);
        t.until("read song and queue", |p| p.state.track.is_some() && p.state.queue.len() == 4);
        t.until("no error notice", |p| p.notice.is_empty() && p.missing == Missing::Nothing);
    }

    #[test]
    fn notes_each_play_once() {
        let mut l = Listening::default();
        let mut s = PlayerState::default();
        let mut play = |s: &mut PlayerState, uri: &str, from: f64, seconds: u32| {
            s.apply(&json!({"type": "playback_state", "status": "playing",
                "item": {"uri": uri, "decorations": {"playback": {"duration_ms": 200_000}}},
                "position": {"position_ms": from, "timestamp_ms": 0, "speed": 1.0}}));
            (0..=seconds).filter(|t| l.note(s, f64::from(*t) * 1000.0)).count()
        };
        assert_eq!(play(&mut s, "a", 0.0, 20), 0);
        // Jumping ahead does not count.
        assert_eq!(play(&mut s, "a", 100_000.0, 5), 0);
        assert_eq!(play(&mut s, "a", 105_000.0, 60), 1);
        // The same song from the top, and then another one.
        assert_eq!(play(&mut s, "a", 0.0, 60), 1);
        assert_eq!(play(&mut s, "b", 0.0, 31), 1);
    }

    #[test]
    fn asks_for_the_songs_missing_from_a_notice() {
        let t = Harness::new("whole-queue", 60_000);
        t.until("read the queue", |p| p.state.queue.len() == 4);
        for _ in 0..8 {
            t.ask(Request::AddToQueue("spotify:track:simulated1".into()));
        }
        t.until("grow", |p| p.state.queue.len() == 12 && p.state.added == 8);
        t.ask(Request::Next);
        t.until("skip with the whole queue", |p| p.state.queue.len() == 11 && p.state.added == 7);
    }

    #[test]
    fn plays_a_list_without_the_web_api() {
        let t = Harness::new("here", 60_000);
        t.until("read the queue", |p| p.state.queue.len() == 4);
        t.ask(Request::PlayHere([3, 1, 2].map(|n| format!("spotify:track:simulated{n}")).into()));
        t.until("play the first and queue the others", |p| p.state.playing && p.state.added == 2
            && p.state.track.as_ref().is_some_and(|t| t.uri.ends_with('3')) && p.state.queue[0].uri.ends_with('1') && p.state.queue[1].uri.ends_with('2'));
    }

    #[test]
    fn adds_to_the_queue() {
        let t = Harness::new("queue", 60_000);
        t.until("read the queue", |p| p.state.queue.len() == 4);
        t.ask(Request::AddToQueue("spotify:track:simulated1".into()));
        t.until("grow", |p| p.state.queue.len() == 5 && p.state.queue[0].uri == "spotify:track:simulated1");
    }

    #[test]
    fn moves_on_to_the_next_by_itself() {
        let t = Harness::new("end", 300);
        let first = t.name();
        t.ask(Request::Toggle);
        t.until("switch at the end", |p| p.state.track.as_ref().unwrap().name != first);
    }

    /// Soloist locks its key while open. Needs the real one, in a SUZU_MUSIC_TEST folder made only for this.
    #[test]
    #[ignore = "needs Soloist"]
    fn saves_the_key_with_soloist_open() {
        let local = storage::local_data();
        assert!(local.ends_with("soloist-test"), "set SUZU_MUSIC_TEST");
        setup::save_key("made-up-key-for-the-test-0").unwrap();
        let (panel, (requests, rx)) = (Arc::new(Mutex::new(Panel::default())), channel());
        let shown = panel.clone();
        let c = Controller::new(local, None, rx, Box::new(|_| {}), move |p: &Panel| *shown.lock().unwrap() = p.clone());
        let line = std::thread::spawn(move || c.run());
        let wait_open = || {
            let deadline = Instant::now() + Duration::from_secs(20);
            while !panel.lock().unwrap().connected {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        wait_open();
        assert!(setup::save_key("made-up-key-for-the-test-1").unwrap_err().contains("Another Soloist"));
        for _ in 0..3 {
            wait_open();
            let (tx, saved) = channel();
            requests.send(Request::Restart(Box::new(move || tx.send(setup::save_key("made-up-key-for-the-test-2")).unwrap()))).unwrap();
            assert_eq!(saved.recv_timeout(Duration::from_secs(10)).unwrap(), Ok(()));
        }
        wait_open();
        drop(requests);
        line.join().unwrap();
    }

    #[test]
    fn notices_a_refused_key_in_the_log() {
        let refused = Arc::default();
        let log = "login failed: make sure the API key is valid\r\n\u{FFFD}another line\n";
        watch_output(Some(io::Cursor::new(log)), &refused);
        let deadline = Instant::now() + Duration::from_secs(5);
        while *refused.lock().unwrap() != Missing::KeyRefused {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(key_status_in_line("changed: LOGGING_IN -> LOGGED_OUT"), None);
        assert_eq!(key_status_in_line("changed: LOGGING_IN -> LOGGED_IN"), Some(Missing::Nothing));
        assert_eq!(key_status_in_line("Error: API key setup is incomplete. Run soloist setup-api-key"), Some(Missing::Key));
    }

    #[test]
    fn changing_the_normalization_connects_again() {
        let t = Harness::new("normalize", 60_000);
        t.ask(Request::Normalize(false));
        t.until("restart without a notice", |p| !p.connected && p.notice.is_empty());
        t.until("connect again", |p| p.connected && p.state.track.is_some());
    }

    #[test]
    fn the_equalizer_restarts_once_and_the_song_goes_on() {
        let t = Harness::new("equalizer", 60_000);
        t.ask(Request::Toggle);
        t.until("play", |p| p.state.playing);
        t.ask(Request::Next);
        t.ask(Request::Seek(30_000.0));
        t.until("seek", |p| p.state.position_ms(now_ms()) >= 30_000.0);
        let song = t.name();
        for gain in 1..=6 {
            t.ask(Request::Equalizer([gain; 6]));
        }
        t.until("restart without a notice", |p| !p.connected && p.notice.is_empty());
        t.sim.start_over();
        t.until("play again", |p| p.state.playing && t.sim.playing());
        t.until("at the same place", |p| (30_000.0..40_000.0).contains(&p.state.position_ms(now_ms())));
        assert_eq!(t.name(), song);
        // Back to what it already had: nothing to do.
        t.ask(Request::Equalizer([0; 6]));
        t.ask(Request::Equalizer([6; 6]));
        std::thread::sleep(EQUALIZER_WAIT * 6);
        assert!(t.panel.lock().unwrap().connected);
    }

    #[test]
    fn warns_when_the_build_expired() {
        assert!(exit_reason(Some(10)).contains("expired"));
        assert!(exit_reason(Some(1)).contains("code 1"));
    }
}
