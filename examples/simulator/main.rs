//! Imitates Soloist and the Web API, for tests only. It plays no sound and never talks to Spotify.
//! Follows what the documentation describes; the real Soloist may behave differently.
//! Usage: cargo run --release --example simulator

pub mod web;

use std::{
    io,
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde_json::{Value, json};
use tungstenite::{Error, Message, WebSocket};

/// Made-up songs.
const SONGS: [(&str, &str); 5] = [
    ("Glass in the Window", "Hana Sato"),
    ("Paper Lantern", "Aki Mori"),
    ("雨の駅 (Última estação)", "Fog Trio"),
    ("Tea at Three", "Luna Tavares"),
    ("Distant Bell", "Kei Arata"),
];

pub struct Sound {
    active: usize,
    logged_in: bool,
    playing: bool,
    is_active: bool,
    shuffle: bool,
    repeat: &'static str,
    volume: u64,
    base_ms: u64,
    since: Instant,
    duration_ms: u64,
    /// Goes up to kick every client out.
    drops: u32,
    events: Vec<Value>,
    /// Songs added by hand, which play before the rest.
    added: Vec<usize>,
    /// Address the current song was asked by.
    uri: Option<String>,
}

impl Sound {
    fn position(&self) -> u64 {
        let advanced = if self.playing { self.since.elapsed().as_millis() as u64 } else { 0 };
        (self.base_ms + advanced).min(self.duration_ms)
    }

    fn jump_to(&mut self, ms: u64) {
        self.base_ms = ms;
        self.since = Instant::now();
    }

    fn song(&self, i: usize) -> Value {
        let (name, artist) = SONGS[i];
        let uri = self.uri.clone().filter(|_| i == self.active).unwrap_or(format!("spotify:track:simulated{}", i + 1));
        json!({"uri": uri, "entity_type": "track", "decorations": {
            "identity": {"name": name},
            "visual_identity": {"cover": [
                {"url": format!("http://127.0.0.1:8766/cover/640/{i}"), "size": "large"},
                {"url": format!("http://127.0.0.1:8766/cover/300/{i}"), "size": "default"},
                {"url": format!("http://127.0.0.1:8766/cover/64/{i}"), "size": "small"}]},
            "creators": [{"entity": {"uri": format!("spotify:artist:a{i}"), "entity_type": "artist", "decorations": {"identity": {"name": artist}}}}],
            "playback": {"duration_ms": self.duration_ms}}})
    }

    fn json_position(&self) -> Value {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
        json!({"position_ms": self.position(), "timestamp_ms": now, "speed": f64::from(u8::from(self.playing))})
    }

    fn status(&self) -> &'static str {
        if self.playing { "playing" } else { "paused" }
    }

    fn json_auth(&self) -> Value {
        json!({"type": "auth_state", "logged_in": self.logged_in, "is_active": self.is_active, "device_name": "Simulated"})
    }

    fn json_state(&self) -> Value {
        json!({"type": "playback_state", "status": self.status(), "item": self.song(self.active),
            "position": self.json_position(), "volume": self.volume, "is_active": self.is_active,
            "options": self.json_options()})
    }

    fn json_options(&self) -> Value {
        json!({"shuffle": self.shuffle, "repeat": self.repeat, "playback_speed": 1.0})
    }

    fn json_queue(&self, limit: usize) -> Value {
        let prepared: Vec<_> = self.added.iter().map(|i| (*i, "queue")).chain((1..SONGS.len()).map(|n| ((self.active + n) % SONGS.len(), "context")))
            .map(|(i, source)| json!({"uid": i.to_string(), "source": source, "item": self.song(i)})).take(limit).collect();
        json!({"type": "queue_changed", "previous": [], "upcoming": prepared})
    }

    fn swap(&mut self, i: usize) {
        self.uri = None;
        self.active = i % SONGS.len();
        self.jump_to(0);
        self.announce();
    }

    fn announce(&mut self) {
        self.events.extend([
            json!({"type": "track_changed", "item": self.song(self.active)}),
            self.json_state(),
            self.json_queue(10),
        ]);
    }

    fn set_playing(&mut self, playing: bool) {
        self.base_ms = self.position();
        self.since = Instant::now();
        self.playing = playing;
        self.events.extend([
            json!({"type": "playback_changed", "status": self.status()}),
            json!({"type": "position_sync", "position": self.json_position()}),
        ]);
    }

    /// A play request that arrives through the Web API.
    fn play_uri(&mut self, uri: &str) {
        self.uri = None;
        let i = (0..SONGS.len()).find(|i| self.song(*i)["uri"] == uri.split('x').next().unwrap_or_default()).unwrap_or(0);
        self.is_active = true;
        self.active = i;
        self.uri = Some(uri.into());
        self.jump_to(0);
        self.announce();
        self.set_playing(true);
    }

    fn set_volume(&mut self, v: u64) {
        self.volume = v;
        self.events.push(json!({"type": "volume_changed", "volume": v}));
    }

    /// Handles one command. The answer goes only to whoever asked.
    fn handle(&mut self, c: &Value) -> Result<Value, String> {
        let name = c["command"].as_str().ok_or("missing command")?;
        match name {
            "get_auth_state" => return Ok(self.json_auth()),
            _ if !self.logged_in => return Err("command requires authentication".into()),
            "get_state" => return Ok(self.json_state()),
            "get_queue" => return Ok(self.json_queue(usize::MAX)),
            "activate" | "deactivate" => {
                self.is_active = name == "activate";
                self.events.push(json!({"type": "device_changed", "is_active": self.is_active, "device_name": "Simulated"}));
            }
            "play" => {
                if let Some(uri) = c["uri"].as_str() {
                    // Albums and playlists start at the first one.
                    let i = (0..SONGS.len()).find(|i| self.song(*i)["uri"] == uri)
                        .or((!uri.starts_with("spotify:track:")).then_some(0)).ok_or("unknown uri")?;
                    self.swap(i);
                }
                self.set_playing(true);
            }
            "pause" => self.set_playing(false),
            "skip_next" if !self.added.is_empty() => { let i = self.added.remove(0); self.swap(i); }
            "skip_next" => self.swap(self.active + 1),
            "add_to_queue" => {
                let i = (0..SONGS.len()).find(|i| self.song(*i)["uri"] == c["uri"]).unwrap_or(0);
                self.added.push(i);
                self.events.push(self.json_queue(10));
            }
            "skip_prev" => self.swap(self.active + SONGS.len() - 1),
            "seek" => {
                let ms = c["position_ms"].as_u64().ok_or("invalid position_ms")?;
                self.jump_to(ms.min(self.duration_ms));
                self.events.push(json!({"type": "position_sync", "position": self.json_position()}));
            }
            "set_shuffle" | "set_repeat_context" | "set_repeat_track" => {
                let turn_on = c["enabled"].as_bool().ok_or("invalid enabled")?;
                let mode = if name == "set_repeat_track" { "track" } else { "context" };
                match (name, turn_on) {
                    ("set_shuffle", _) => self.shuffle = turn_on,
                    (_, true) => self.repeat = mode,
                    (_, false) if self.repeat == mode => self.repeat = "off",
                    _ => {}
                }
                self.events.push(json!({"type": "options_changed", "options": self.json_options()}));
            }
            "set_volume" => {
                let v = c["volume"].as_u64().filter(|v| *v <= 100).ok_or("invalid volume")?;
                self.set_volume(v);
            }
            _ => return Err(format!("unknown command: {name}")),
        }
        Ok(json!({"type": "command_result", "command": name}))
    }
}

pub struct Simulator {
    pub port: u16,
    pub sound: Arc<Mutex<Sound>>,
}

impl Simulator {
    /// Port 0 picks a free one.
    pub fn open(port: u16, duration_ms: u64) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", port)).expect("port in use: is the simulator already open?");
        let port = listener.local_addr().unwrap().port();
        let sound = Arc::new(Mutex::new(Sound {
            active: 0, logged_in: true, playing: false, is_active: false, shuffle: false, repeat: "off", volume: 40, base_ms: 0,
            since: Instant::now(), duration_ms, drops: 0, events: vec![], added: vec![], uri: None,
        }));
        let clock = sound.clone();
        thread::spawn(move || loop {
            thread::sleep(Duration::from_millis(20));
            let mut s = clock.lock().unwrap();
            if s.playing && s.position() >= s.duration_ms {
                let next = s.active + 1;
                s.swap(next);
            }
        });
        let for_clients = sound.clone();
        thread::spawn(move || for connection in listener.incoming().flatten() {
            let sound = for_clients.clone();
            thread::spawn(move || serve_client(connection, &sound));
        });
        Self { port, sound }
    }

    pub fn volume(&self) -> u64 {
        self.sound.lock().unwrap().volume
    }

    /// As if someone changed the volume on the phone.
    pub fn change_volume(&self, v: u64) {
        self.sound.lock().unwrap().set_volume(v);
    }

    pub fn playing(&self) -> bool {
        self.sound.lock().unwrap().playing
    }

    /// As if someone paused on the phone.
    pub fn pause(&self) {
        self.sound.lock().unwrap().set_playing(false);
    }

    /// As a Soloist that just opened: the song is there, stopped at the start.
    pub fn start_over(&self) {
        let mut s = self.sound.lock().unwrap();
        s.set_playing(false);
        s.jump_to(0);
        s.is_active = false;
    }

    pub fn set_paired(&self, logged_in: bool) {
        let mut s = self.sound.lock().unwrap();
        s.logged_in = logged_in;
        let event = s.json_auth();
        s.events.push(event);
    }

    pub fn drop_clients(&self) {
        self.sound.lock().unwrap().drops += 1;
    }
}

fn serve_client(connection: TcpStream, sound: &Mutex<Sound>) -> Option<()> {
    let mut ws = tungstenite::accept(connection).ok()?;
    ws.get_ref().set_read_timeout(Some(Duration::from_millis(10))).ok()?;
    let (mut seen_events, drops, home) = {
        let s = sound.lock().unwrap();
        let mut home = vec![s.json_auth()];
        home.extend(s.logged_in.then(|| s.json_state()));
        (s.events.len(), s.drops, home)
    };
    for e in home {
        send_event(&mut ws, &e)?;
    }
    loop {
        let response = match ws.read() {
            Ok(Message::Text(t)) => {
                let r = serde_json::from_str::<Value>(&t).map_err(|e| e.to_string())
                    .and_then(|c| if c["type"] == "command" { sound.lock().unwrap().handle(&c) }
                        else { Err("unknown message type".into()) });
                Some(r.unwrap_or_else(|m| json!({"type": "error", "message": m})))
            }
            Ok(_) => None,
            Err(Error::Io(e)) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => None,
            Err(_) => return None,
        };
        if let Some(r) = response {
            send_event(&mut ws, &r)?;
        }
        let new_items = {
            let s = sound.lock().unwrap();
            if s.drops != drops {
                return None;
            }
            let new_items = s.events[seen_events..].to_vec();
            seen_events = s.events.len();
            new_items
        };
        for e in &new_items {
            send_event(&mut ws, e)?;
        }
    }
}

fn send_event(ws: &mut WebSocket<TcpStream>, v: &Value) -> Option<()> {
    ws.send(Message::text(v.to_string())).ok()
}

fn main() {
    let s = Simulator::open(8765, 20_000);
    web::FakeApi::open(8766, Some(s.sound.clone()));
    // With --unpaired, waits as if nobody had picked the device yet, and then pairs by itself.
    if std::env::args().any(|a| a == "--unpaired") {
        s.set_paired(false);
    }
    println!("SIMULATOR open at 127.0.0.1:{}. There is no sound: it only imitates Soloist.", s.port);
    println!("Each made-up song lasts 20 seconds. Close this window to stop.");
    thread::sleep(Duration::from_secs(20));
    if !s.sound.lock().unwrap().logged_in {
        s.set_paired(true);
    }
    loop {
        thread::park();
    }
}
