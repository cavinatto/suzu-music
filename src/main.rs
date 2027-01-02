#![windows_subsystem = "windows"]

mod api;
mod covers;
mod equalizer;
mod garden;
mod history;
mod installer;
mod instance;
mod library;
mod lyrics;
mod romanize;
mod media;
mod setup;
mod shelves;
mod soloist;
mod startup;
mod state;
mod storage;
#[cfg(windows)]
mod taskbar;
mod translate;
mod update;

use std::{
    io::Write,
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::{Arc, Mutex, mpsc::channel},
    time::{Duration, Instant},
};

use chrono::{Datelike, Local, NaiveDate, TimeZone, Timelike};
use serde_json::{Value, json};
use slint::{
    CloseRequestResponse, Color, LogicalSize, PhysicalPosition, PhysicalSize,
    ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel,
    winit_030::{EventResult, WinitWindowAccessor, winit::{dpi, event::{ElementState, MouseButton, WindowEvent}, keyboard::{Key, ModifiersState, NamedKey}, window::Fullscreen}},
};

use library::{ListId, Library, Column, Phase, Request as LibRequest};
use lyrics::Lyrics;
use soloist::{Controller, DEVICE_NAME, Missing, SIMULATED_PORT, Panel, Request};
use state::Track;
use storage::Settings;

slint::include_modules!();

#[cfg(test)]
#[path = "../examples/simulator/main.rs"]
#[allow(dead_code)]
mod simulator;

/// The numbers of `tab` in ui/main.slint.
const TAB_SEARCH: i32 = -1;
const TAB_HOME: i32 = -2;
const TAB_ALBUM: i32 = -3;
const TAB_ARTIST: i32 = -4;
const TAB_HISTORY: i32 = -5;
const TAB_SETTINGS: i32 = -7;
const TAB_LIKED: i32 = 1;
const TAB_PLAYLIST: i32 = 2;
/// Tab and address of the album or artist, or the playlist's id.
type Destination = (i32, SharedString);

/// Screens the person went through, for Back and Forward.
#[derive(Default)]
struct Trail {
    behind: Vec<Destination>,
    ahead: Vec<Destination>,
}

impl Trail {
    fn open(&mut self, active: Destination) {
        self.behind.push(active);
        self.ahead.clear();
    }

    fn go_back(&mut self, active: Destination) -> Option<Destination> {
        let destination = self.behind.pop()?;
        self.ahead.push(active);
        Some(destination)
    }

    fn go_forward(&mut self, active: Destination) -> Option<Destination> {
        let destination = self.ahead.pop()?;
        self.behind.push(active);
        Some(destination)
    }

    fn apply(&self, j: &MainWindow) {
        j.set_can_go_back(!self.behind.is_empty());
        j.set_can_go_forward(!self.ahead.is_empty());
    }
}

/// `min-width` and `min-height` of the window in ui/main.slint.
const MIN_SIZE: (f32, f32) = (900.0, 580.0);

/// Under this name, Windows opens the app when the computer turns on.
const STARTUP_NAME: &str = "Suzu Music";

const SIMULATED_API_PORT: u16 = 8766;
const SPOTIFY_DASHBOARD: &str = "https://developer.spotify.com/dashboard";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Text fields keep Slint's dark menu instead of the Windows one, which breaks the look.
    // SAFETY: nothing else runs yet, so no other thread reads the environment.
    unsafe { std::env::set_var("SLINT_NO_MUDA", "1") };
    if let Some(mode) = installer::mode() {
        return installer::run(mode);
    }
    // With --simulated, the app uses the test server instead of Soloist.
    let simulated = std::env::args().any(|a| a == "--simulated");
    let folder = storage::local_data().join(if simulated { "suzu-music-simulated" } else { "suzu-music" });
    std::fs::create_dir_all(&folder)?;
    // The window does not exist yet when this starts to listen.
    let shared_window = Arc::new(Mutex::new(None::<slint::Weak<MainWindow>>));
    let for_others = shared_window.clone();
    let show = move |mut connection: std::net::TcpStream| if let Some(window) = &*for_others.lock().unwrap() {
        let _ = window.upgrade_in_event_loop(move |j| {
            show_window(&j);
            let _ = connection.write_all(&[1]);
        });
    };
    let quit = || { let _ = slint::invoke_from_event_loop(|| { let _ = slint::quit_event_loop(); }); };
    if !instance::first(&folder, show, quit) {
        return Ok(());
    }
    clean_old_versions(&folder);
    let history_file = folder.join("history.jsonl");
    let window_file = folder.join("window.json");
    let settings_file = folder.join("settings.json");
    let settings = storage::read_settings(&settings_file);
    let (config_file, lists_file) = (folder.join("config.json"), folder.join("library.json"));

    let window = MainWindow::new()?;
    *shared_window.lock().unwrap() = Some(window.as_weak());
    window.set_data_folder(folder.display().to_string().into());
    window.set_simulated(simulated);
    window.set_zoom(settings.zoom.clamp(70, 130));

    let library = Arc::new(Mutex::new(Library::default()));
    let ui_library = library.clone();
    let (library_requests, incoming_library_requests) = channel();
    let panel = Arc::new(Mutex::new(Panel::default()));
    let (requests, incoming_requests) = channel();
    let mut controller = {
        let (panel, library, window) = (panel.clone(), library.clone(), window.as_weak());
        let to_history = library_requests.clone();
        let on_play = Box::new(move |track| { let _ = to_history.send(LibRequest::Played(track)); });
        Controller::new(folder, simulated.then_some(SIMULATED_PORT), incoming_requests, on_play, move |fresh: &Panel| {
            *panel.lock().unwrap() = fresh.clone();
            let (panel, library) = (panel.clone(), library.clone());
            // Only fails when the window is already closed.
            let _ = window.upgrade_in_event_loop(move |j| show_player(&j, &player_now(&panel, &library)));
        })
    };
    controller.normalize = settings.normalize;
    controller.equalizer = settings.sound();
    let worker = std::thread::spawn(move || controller.run());
    // Weak for the library, so closing the window still ends the thread above.
    let to_player = Arc::new(requests.clone());

    covers::start(window.as_weak(), if simulated { |_| true } else { |url| url.starts_with("https://") });
    let weak = window.as_weak();
    // The number of covers received only makes the screen ask again when one arrives.
    window.global::<Covers>().on_get_cover(move |url, side, radius, _| {
        covers::get_cover(&url, side, radius, weak.upgrade().map_or(1.0, |j| j.window().scale_factor()))
    });

    if let Some(flower) = slint::Image::load_from_svg_data(include_bytes!("../assets/higanbana.svg")).ok().and_then(|f| f.to_rgba8_premultiplied()) {
        window.global::<Covers>().set_flower(slint::Image::from_rgba8_premultiplied(flower));
    }
    let weak = window.as_weak();
    window.on_draw_field(move |size, _| weak.upgrade().map_or(slint::Image::default(), |j| draw_field(&j, size)));
    window.global::<Covers>().on_tone(|url, _| covers::tone(&url).map_or(Color::default(), |[r, g, b]| Color::from_rgb_u8(r, g, b)));

    let controller = library::Controller {
        data: library.clone(),
        notify: {
            let (panel, window) = (panel.clone(), window.as_weak());
            move || {
                let (panel, library) = (panel.clone(), library.clone());
                let _ = window.upgrade_in_event_loop(move |j| {
                    show_library(&j, &mut library.lock().unwrap());
                    show_player(&j, &player_now(&panel, &library));
                });
            }
        },
        requests: incoming_library_requests,
        service: if simulated { api::Service::simulated(SIMULATED_API_PORT) } else { api::Service::spotify() },
        browser: |url| webbrowser::open(url).is_ok(),
        vault: Arc::new(vault(simulated)?),
        file: config_file,
        lists_file,
        history_file,
        api: None,
        prefetch: true,
        player: {
            let (panel, to_player) = (panel.clone(), Arc::downgrade(&to_player));
            Box::new(move |request| {
                let able = { let p = panel.lock().unwrap(); p.connected && p.state.logged_in };
                able && to_player.upgrade().is_some_and(|p| p.send(request).is_ok())
            })
        },
    };
    // Does not wait for this thread on close: it may be in the middle of a request.
    std::thread::spawn(move || controller.run());

    window.set_redirect_address(format!("http://127.0.0.1:8989{}", api::LOGIN_PATH).into());
    window.on_open_dashboard(|| { let _ = webbrowser::open(SPOTIFY_DASHBOARD); });
    let asker = || {
        let p = library_requests.clone();
        move |request| { let _ = p.send(request); }
    };
    let p = asker();
    window.on_log_in(move |id| p(LibRequest::LogIn(id.into())));
    let p = asker();
    window.on_cancel(move || p(LibRequest::Cancel));
    let (p, weak) = (asker(), window.as_weak());
    window.on_log_out(move || {
        // The screens of the account that left are no use to the next one.
        if let Some(j) = weak.upgrade() {
            j.invoke_forget();
        }
        p(LibRequest::LogOut);
    });
    greet(&window);
    let (p, weak, data) = (asker(), window.as_weak(), ui_library.clone());
    let shared_trail = Rc::new(RefCell::new(Trail::default()));
    let go = move |destination: Destination| {
        let Some(j) = weak.upgrade() else { return };
        let (tab, address) = destination;
        if tab != TAB_SEARCH {
            j.set_search_field_text(SharedString::default());
        }
        j.set_filter(SharedString::default());
        j.set_tab(tab);
        j.set_address(address.clone());
        match tab {
            TAB_HOME => {
                greet(&j);
                p(LibRequest::Home);
            }
            TAB_HISTORY => p(LibRequest::Home),
            TAB_SETTINGS => show_sizes(&j, &data.lock().unwrap()),
            TAB_ARTIST => {
                let mut b = data.lock().unwrap();
                b.open_artist(&address);
                show_library(&j, &mut b);
                p(LibRequest::CheckArtist(address.into()));
            }
            TAB_ALBUM | TAB_LIKED | TAB_PLAYLIST => {
                let current = match tab {
                    TAB_ALBUM => ListId::Album(address.into()),
                    TAB_LIKED => ListId::Liked,
                    _ => ListId::Playlist(address.into()),
                };
                // Shows up at the very moment of the click, and only then checks with Spotify.
                let mut b = data.lock().unwrap();
                b.open(current.clone());
                show_library(&j, &mut b);
                p(LibRequest::Check(current));
            }
            _ => {}
        }
    };
    let (go_to, trail, weak) = (go.clone(), shared_trail.clone(), window.as_weak());
    window.on_go(move |tab, address| {
        let Some(j) = weak.upgrade() else { return };
        // The search and the shelves have the whole address.
        let address = address.strip_prefix("spotify:playlist:").map_or(address.clone(), Into::into);
        MARKED.take();
        j.set_marked_row(-1);
        let active = (j.get_tab(), j.get_address());
        if active != (tab, address.clone()) {
            trail.borrow_mut().open(active);
            trail.borrow().apply(&j);
        }
        go_to((tab, address));
    });
    let (weak, data) = (window.as_weak(), ui_library.clone());
    window.on_filter_rows(move || if let Some(j) = weak.upgrade() {
        // Makes the rows again.
        j.set_revision(-1);
        show_library(&j, &mut data.lock().unwrap());
    });
    let weak = window.as_weak();
    window.on_open_song(move |uri, album| if let Some(j) = weak.upgrade() {
        j.invoke_go(TAB_ALBUM, album);
        MARKED.set(uri);
        mark_row(&j);
    });
    let (trail, weak) = (shared_trail.clone(), window.as_weak());
    window.on_forget(move || {
        *trail.borrow_mut() = Trail::default();
        if let Some(j) = weak.upgrade() {
            trail.borrow().apply(&j);
        }
    });
    let walk = |which: fn(&mut Trail, Destination) -> Option<Destination>| {
        let (go_to, trail, weak) = (go.clone(), shared_trail.clone(), window.as_weak());
        move || {
            let Some(j) = weak.upgrade() else { return };
            let destination = which(&mut trail.borrow_mut(), (j.get_tab(), j.get_address()));
            let Some(destination) = destination else { return };
            trail.borrow().apply(&j);
            if destination.0 == TAB_SEARCH {
                j.set_search_field_text(j.get_search());
            }
            go_to(destination);
        }
    };
    window.on_go_back(walk(Trail::go_back));
    window.on_go_forward(walk(Trail::go_forward));
    let (p, data) = (asker(), ui_library.clone());
    window.on_play_from_list(move |list, i| {
        let b = data.lock().unwrap();
        let uris = |tracks: &mut dyn Iterator<Item = &Track>| tracks.skip(i as usize).take(library::MAX_TRACKS).map(|t| t.uri.clone()).collect();
        p(LibRequest::PlayTracks(match list {
            3 => uris(&mut b.history.plays.iter().map(|p| &p.track)),
            _ => uris(&mut b.artist.songs.iter()),
        }));
    });
    let (p, data) = (asker(), ui_library.clone());
    window.on_play_from_shelf(move |shelf, i| {
        let b = data.lock().unwrap();
        if let Some(shelf) = b.shelves.get(shelf as usize) {
            p(LibRequest::PlayTracks(shelf.items.iter().skip(i as usize).map(|t| t.uri.clone()).collect()));
        }
    });
    let p = asker();
    let p2 = asker();
    window.on_open_shelf(move || p2(LibRequest::Shelf));
    let weak = window.as_weak();
    window.on_reload(move || {
        if let Some(j) = weak.upgrade().filter(|j| j.get_tab() == TAB_ARTIST) {
            p(LibRequest::RefreshArtist(j.get_address().into()));
        }
        p(LibRequest::Reload);
    });
    let (p, weak) = (asker(), window.as_weak());
    window.on_more_of_artist(move |singles| if let Some(j) = weak.upgrade() { p(LibRequest::MoreOfArtist(j.get_address().into(), singles)) });
    let (p, weak, data) = (asker(), window.as_weak(), ui_library.clone());
    window.on_sort_rows(move |column| {
        let Some(j) = weak.upgrade() else { return };
        let mut b = data.lock().unwrap();
        b.sort_by_column(Column::from_index(column.into()));
        show_library(&j, &mut b);
        p(LibRequest::SaveConfig);
    });
    let p = asker();
    window.on_play(move |position| p(LibRequest::Play(position as u64)));

    let requests = Rc::new(requests);
    let ask = |p: &Rc<std::sync::mpsc::Sender<Request>>| {
        let (p, library, library_requests) = (p.clone(), ui_library.clone(), library_requests.clone());
        move |request| {
            // While another device plays, the same buttons control it.
            if let Some(remote) = &mut library.lock().unwrap().remote {
                if let Request::Volume(v) = request {
                    remote.set_volume(v);
                }
                let _ = library_requests.send(LibRequest::Remote(request));
            } else {
                let _ = p.send(request);
            }
        }
    };
    let p = ask(&requests);
    window.on_toggle(move || p(Request::Toggle));
    let p = ask(&requests);
    window.on_next(move || p(Request::Next));
    let p = ask(&requests);
    window.on_previous(move || p(Request::Previous));
    let p = ask(&requests);
    window.on_shuffle_changed(move |turn_on| p(Request::Shuffle(turn_on)));
    let p = ask(&requests);
    window.on_repeat_changed(move || p(Request::Repeat));
    let p = ask(&requests);
    window.on_volume(move |v| p(Request::Volume((v * 100.0).round() as u8)));
    window.on_is_link(|text| state::link_uri(&text).is_some());
    let p = asker();
    window.on_search_text(move |text| p(LibRequest::Search(text.trim().into())));
    let p = asker();
    window.on_search_more(move |kind| p(LibRequest::SearchMore(kind as usize)));
    let p = asker();
    window.on_play_artist(move |uri| p(LibRequest::PlayArtist(uri.into())));
    let p = ask(&requests);
    window.on_play_link(move |link| p(Request::Play(link.into())));
    let (p, ask_library, data) = (ask(&requests), asker(), ui_library.clone());
    window.on_play_all(move || {
        let (context, first) = {
            let b = data.lock().unwrap();
            (b.context(), b.rows.first().map(|r| r.position))
        };
        match (context, first) {
            // Soloist can play whole albums and playlists, even someone else's.
            (Some(uri), _) => p(Request::Play(uri)),
            (_, Some(first)) => ask_library(LibRequest::Play(first)),
            _ => {}
        }
    });
    let now = {
        let (panel, library) = (panel, ui_library.clone());
        move || player_now(&panel, &library)
    };
    let (p, state) = (ask(&requests), now.clone());
    window.on_seek(move |part| p(Request::Seek(f64::from(part) * state().0.state.duration_ms())));
    let (p, state) = (ask(&requests), now.clone());
    window.on_seek_by(move |seconds| p(Request::Seek(state().0.state.position_ms(state::now_ms()) + f64::from(seconds) * 1000.0)));

    wire_songs(&window, &ui_library, now.clone(), asker, ask(&requests));
    wire_sidebar(&window, &ui_library, asker);

    let remember = remember_window(&window, window_file);
    // The song's time moves once a second, and stops while the window is minimized.
    let clock = Timer::default();
    let (weak, state, save_window) = (window.as_weak(), now.clone(), remember.clone());
    clock.start(TimerMode::Repeated, Duration::from_secs(1), move || {
        save_window();
        if let Some(j) = weak.upgrade()
            && !j.window().is_minimized()
        {
            let (panel, _) = state();
            if panel.state.playing {
                show_position(&j, &panel);
            }
        }
    });

    let lyrics_folder = std::path::Path::new(window.get_data_folder().as_str()).join("lyrics");
    lyrics::clean(&lyrics_folder);
    LYRICS.with_borrow_mut(|l| l.sources = if simulated { lyrics::Sources::simulated(SIMULATED_API_PORT, lyrics_folder) } else { lyrics::Sources::new(lyrics_folder) });
    // Lyrics have their own clock, which only runs while they are on screen.
    let lyrics_clock = Rc::new(Timer::default());
    let (weak, state) = (window.as_weak(), now.clone());
    window.on_lyrics_toggled(move |shown| {
        lyrics_clock.stop();
        let Some(j) = weak.upgrade().filter(|_| shown) else { return };
        show_lyrics(&j, state().0.state.track.as_ref());
        let (weak, state) = (weak.clone(), state.clone());
        follow_lyrics(&lyrics_clock, Rc::new(move || {
            let playing = state().0.state;
            let j = weak.upgrade().filter(|j| j.window().is_visible() && !j.window().is_minimized())?;
            let now = playing.position_ms(state::now_ms()) - f64::from(j.get_lyrics_delay()) * 100.0;
            let next = show_line(&j, now)?;
            playing.playing.then_some(next)
        }));
    });
    let p = ask(&requests);
    window.on_seek_line(move |i| {
        if let Some(ms) = LYRICS.with_borrow(|l| l.shown().and_then(|l| l.times.get(i as usize).copied())) {
            p(Request::Seek(ms));
        }
    });

    let weak = window.as_weak();
    window.on_open_new_version(move || {
        let Some(j) = weak.upgrade() else { return };
        match UPDATE.take() {
            Some(file) if j.get_can_update() => update_app(&j, file),
            _ => { let _ = webbrowser::open(update::PAGE); }
        }
    });
    if !simulated && settings.check_updates {
        look_for_update(&window, false);
    }
    let weak = window.as_weak();
    window.on_look_for_update(move || if let Some(j) = weak.upgrade() { look_for_update(&j, true) });
    window.on_open_page(|page| { let _ = webbrowser::open(&page); });
    let p = asker();
    window.on_clear_history(move || p(LibRequest::ClearHistory));

    wire_setup(&window, now, requests.clone(), simulated);
    let tray = wire_tray(&window, simulated);
    wire_settings(&window, tray.clone(), settings, settings_file, requests.clone(), simulated);
    wire_window(&window, tray.clone(), remember);
    wire_media_keys(&window);
    // Opened with Windows, the person may want only the icon.
    let hidden = std::env::args().any(|a| a == startup::IN_TRAY);
    if hidden || window.get_keep_playing() {
        tray(true);
    }
    if !hidden {
        window.show()?;
    }
    slint::run_event_loop()?;

    tray(false);
    // A window on screen keeps itself alive, and the app would never end.
    let _ = window.hide();
    // With nobody left to ask, the other thread saves the volume, closes Soloist and ends.
    drop(window);
    drop((requests, to_player));
    let _ = worker.join();
    Ok(())
}

/// Where Windows keeps the login.
fn vault(simulated: bool) -> keyring::Result<keyring::Entry> {
    keyring::Entry::new(own_name(simulated), "Spotify login")
}

/// The name of this app in Windows. Trying the first run again must not touch the real login or startup.
fn own_name(simulated: bool) -> &'static str {
    if simulated {
        "Suzu Music simulated"
    } else if std::env::var_os("SUZU_MUSIC_TEST").is_some() {
        "Suzu Music test"
    } else {
        STARTUP_NAME
    }
}

fn show_window(j: &MainWindow) {
    let _ = j.show();
    j.window().set_minimized(false);
    j.window().with_winit_window(|w| w.focus_window());
}

/// Puts the icon near the clock, or takes it away. While it is there, the app stays open.
type ShowTray = Rc<dyn Fn(bool)>;

fn wire_tray(window: &MainWindow, simulated: bool) -> ShowTray {
    let (window, tray) = (window.as_weak(), RefCell::new(None));
    Rc::new(move |show| {
        if !show {
            tray.take();
        } else if tray.borrow().is_none() && let Ok(fresh) = Tray::new() {
            fresh.set_simulated(simulated);
            let weak = window.clone();
            fresh.on_open(move || if let Some(j) = weak.upgrade() { show_window(&j) });
            let weak = window.clone();
            fresh.on_toggle(move || if let Some(j) = weak.upgrade() { j.invoke_toggle() });
            let weak = window.clone();
            fresh.on_next(move || if let Some(j) = weak.upgrade() { j.invoke_next() });
            fresh.on_quit(|| { let _ = slint::quit_event_loop(); });
            tray.replace(Some(fresh));
        }
    })
}

thread_local! {
    /// What the garden shows, to draw it again only when something grows.
    static GARDEN: RefCell<Vec<garden::Month>> = const { RefCell::new(vec![]) };
    /// Address of the song to point out in the open album.
    static MARKED: RefCell<SharedString> = RefCell::default();
    static MEDIA: RefCell<Option<media::Media>> = const { RefCell::new(None) };
    #[cfg(windows)]
    static TASKBAR: Cell<Option<&'static taskbar::Taskbar>> = const { Cell::new(None) };
}

/// The keyboard's play and next keys, wherever the person is, and the buttons on the taskbar.
fn wire_media_keys(window: &MainWindow) {
    let weak = window.as_weak();
    let press = move |key| {
        let _ = weak.upgrade_in_event_loop(move |j| match key {
            media::Key::Play => if !j.get_playing() { j.invoke_toggle() },
            media::Key::Pause => if j.get_playing() { j.invoke_toggle() },
            media::Key::Next => j.invoke_next(),
            media::Key::Previous => j.invoke_previous(),
        });
    };
    // Without them, the buttons of the app still work.
    MEDIA.set(media::Media::new(press.clone()).ok());
    #[cfg(windows)]
    TASKBAR.set(taskbar::Taskbar::new(press).ok());
}

fn gains(j: &MainWindow) -> equalizer::Gains {
    let bands = j.get_bands();
    std::array::from_fn(|i| bands.row_data(i).unwrap_or(0).clamp(-12, 12))
}

/// Makes everything in the window larger or smaller, on top of the size picked on Windows.
fn apply_zoom(j: &MainWindow) {
    let window = j.window();
    let Some((system, size)) = window.with_winit_window(|w| (w.scale_factor() as f32, w.inner_size())) else { return };
    let scale = system * j.get_zoom() as f32 / 100.0;
    if (window.scale_factor() - scale).abs() < 0.001 || size.width == 0 || size.height == 0 {
        return;
    }
    window.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: scale });
    let size = PhysicalSize::new(size.width, size.height).to_logical(scale);
    window.dispatch_event(slint::platform::WindowEvent::Resized { size });
    // The smallest window that fits everything also grows, up to the size of the screen.
    window.with_winit_window(|w| {
        let screen = w.current_monitor().map_or(PhysicalSize::new(u32::MAX, u32::MAX), |m| PhysicalSize::new(m.size().width, m.size().height / 10 * 9));
        let least = LogicalSize::new(MIN_SIZE.0, MIN_SIZE.1).to_physical(scale);
        w.set_min_inner_size(Some(dpi::PhysicalSize::new(least.width.min(screen.width), least.height.min(screen.height))));
    });
    // The covers come again, sharp at the new size.
    let covers = j.global::<Covers>();
    covers.set_received(covers.get_received().wrapping_add(1));
    window.request_redraw();
}

/// What the Settings page changes, saved at once.
fn wire_settings(
    window: &MainWindow, tray: ShowTray, settings: Settings, file: std::path::PathBuf,
    requests: Rc<std::sync::mpsc::Sender<Request>>, simulated: bool,
) {
    let startup_name = own_name(simulated);
    let app = std::env::current_exe().unwrap_or_default();
    let starts = startup::read(startup_name);
    if starts > 0 {
        // The app may have moved to another folder.
        let _ = startup::write(startup_name, starts, &app);
    }
    window.set_app_version(env!("CARGO_PKG_VERSION").into());
    window.set_startup(starts);
    window.set_keep_playing(settings.keep_playing);
    window.set_normalize(settings.normalize.unwrap_or(true));
    window.set_check_updates(settings.check_updates);
    window.set_setup_done(settings.setup_done);
    window.set_romanize(settings.romanize);
    window.set_languages(ModelRc::new(VecModel::from_iter(translate::LANGUAGES.map(|(_, name)| name.into()))));
    window.set_translate_to(translate::place(&settings.translate_to) as i32);
    window.set_always_animate(settings.always_animate);
    window.set_frames(settings.frames.clamp(30, 120));
    window.set_lyrics_delay(settings.lyrics_delay.clamp(-30, 30));
    window.set_equalizer(settings.equalizer);
    window.set_bands(ModelRc::new(VecModel::from(settings.gains.to_vec())));
    let (weak, saved) = (window.as_weak(), RefCell::new((settings, starts)));
    window.on_settings_changed(move || {
        let Some(j) = weak.upgrade() else { return };
        let (settings, starts) = &mut *saved.borrow_mut();
        let mut fresh = Settings { keep_playing: j.get_keep_playing(), check_updates: j.get_check_updates(), setup_done: j.get_setup_done(), zoom: j.get_zoom(), romanize: j.get_romanize(), translate: j.get_translate(), translate_to: translate::LANGUAGES[j.get_translate_to() as usize].0.into(), always_animate: j.get_always_animate(), frames: j.get_frames(), lyrics_delay: j.get_lyrics_delay(), equalizer: j.get_equalizer(), gains: gains(&j), ..settings.clone() };
        if j.get_normalize() != settings.normalize.unwrap_or(true) {
            fresh.normalize = Some(j.get_normalize());
            let _ = requests.send(Request::Normalize(j.get_normalize()));
        }
        if fresh.keep_playing != settings.keep_playing {
            tray(fresh.keep_playing);
        }
        apply_zoom(&j);
        if fresh.translate_to != settings.translate_to {
            LYRICS.with_borrow_mut(|l| {
                l.translations.clear();
                l.prepared.clear();
            });
            j.set_translations(ModelRc::default());
        }
        if fresh.translate && (!settings.translate || fresh.translate_to != settings.translate_to) {
            LYRICS.with_borrow_mut(|l| show_translation(&j, l));
        }
        if fresh.sound() != settings.sound() {
            let _ = requests.send(Request::Equalizer(fresh.sound()));
        }
        if fresh != *settings {
            if storage::save(&file, &fresh).is_err() {
                j.set_toast("Couldn't save the settings".into());
            }
            *settings = fresh;
        }
        if j.get_startup() != *starts {
            if startup::write(startup_name, j.get_startup(), &app).is_err() {
                j.set_toast("Windows refused the change".into());
            }
            *starts = startup::read(startup_name);
            j.set_startup(*starts);
        }
    });
    let weak = window.as_weak();
    std::thread::spawn(move || if let Some((version, last_day)) = setup::find_soloist().and_then(|p| setup::version(&p)) {
        let text = format!("{version}, valid until {}.", last_day.with_timezone(&Local).format("%b %-d, %Y"));
        let _ = weak.upgrade_in_event_loop(move |j| j.set_soloist_version(text.into()));
    });
}

/// The first run: gets Soloist, saves its key and waits for the device to be picked.
fn wire_setup(
    window: &MainWindow, state: impl Fn() -> (Panel, String) + 'static, requests: Rc<std::sync::mpsc::Sender<Request>>, simulated: bool,
) {
    let weak = window.as_weak();
    window.on_setup_changed(move || if let Some(j) = weak.upgrade() { show_setup(&j, &state().0) });
    let (weak, r) = (window.as_weak(), requests.clone());
    window.on_get_soloist(move || {
        let Some(j) = weak.upgrade() else { return };
        j.set_setup_error(SharedString::default());
        j.set_setup_busy("Downloading Soloist.".into());
        let (weak, r) = (weak.clone(), (*r).clone());
        std::thread::spawn(move || {
            let mut shown = 0.0;
            let result = setup::download(|part| if part - shown >= 0.01 {
                shown = part;
                let _ = weak.upgrade_in_event_loop(move |j| j.set_download_part(part));
            });
            let _ = r.send(Request::Restart(Box::new(move || show_result(&weak, result, "Starting Soloist."))));
        });
    });
    window.on_open_key_page(|| { let _ = webbrowser::open(setup::KEY_PAGE); });
    window.on_open_form_page(|| { let _ = webbrowser::open(setup::FORM_PAGE); });
    window.on_open_spotify(|| {
        #[cfg(windows)]
        let _ = std::process::Command::new("explorer.exe").arg("spotify:").spawn();
    });
    let weak = window.as_weak();
    window.on_save_key(move |key| {
        let Some(j) = weak.upgrade() else { return };
        j.set_setup_error(SharedString::default());
        j.set_setup_busy("Saving the key".into());
        let (weak, r) = (weak.clone(), (*requests).clone());
        let _ = r.send(Request::Restart(Box::new(move || {
            let result = if simulated { Ok(()) } else { setup::save_key(&key) };
            if result.is_ok() {
                let _ = weak.upgrade_in_event_loop(|j| j.set_changing_key(false));
            }
            show_result(&weak, result, KEY_SAVED);
        })));
    });
    let weak = window.as_weak();
    // The step and Windows' count of copies the last time, so each copy is used once, even of the same key.
    let last = Cell::new((0, 0));
    window.on_copied(move |text, sure| {
        let Some(j) = weak.upgrade() else { return };
        let (text, step) = (text.trim(), j.get_setup_step());
        #[cfg(windows)]
        let now = (step, unsafe { windows::Win32::System::DataExchange::GetClipboardSequenceNumber() });
        #[cfg(not(windows))]
        let now = (step, 0);
        let before = last.replace(now);
        // What was there when the step began may be anything, even a password.
        if !sure && (before == now || before.0 != step) {
            return;
        }
        if step == 2 && setup::looks_like_key(text) {
            show_window(&j);
            j.invoke_save_key(text.into());
        } else if step == 3 && setup::looks_like_client_id(text) {
            // The one before may have been the wrong one.
            if j.get_waiting_login() {
                j.invoke_cancel();
            }
            j.set_setup_error(SharedString::default());
            j.invoke_log_in(text.into());
        } else if sure {
            j.set_setup_error(if step == 2 { "What is copied does not look like a key. Copy it again on Spotify's page." } else { "What is copied does not look like a Client ID. Copy it again on Spotify's page." }.into());
        }
    });
    if !simulated {
        std::thread::spawn(setup::keep_fresh);
    }
}

fn show_result(weak: &slint::Weak<MainWindow>, result: Result<(), String>, next: &'static str) {
    let _ = weak.upgrade_in_event_loop(move |j| match result {
        Ok(()) => j.set_setup_busy(next.into()),
        Err(e) => {
            j.set_setup_busy(SharedString::default());
            j.set_setup_error(e.into());
        }
    });
}

/// Where the first run is. `active` stays while Soloist has not said anything yet.
fn setup_step(p: &Panel, done: bool, library: bool, asked: Asked, active: i32) -> i32 {
    match p.missing {
        _ if asked == Asked::Key => 2,
        Missing::Soloist => 1,
        Missing::Key => 2,
        _ if asked == Asked::Library && !library => 3,
        // From here on the app may be in use, and a notice is enough.
        _ if done => 0,
        Missing::KeyRefused => 2,
        Missing::Nothing if !p.state.logged_in => if active == 3 && library { 4 } else { active },
        _ if !library => 3,
        Missing::Pairing => 4,
        Missing::Nothing => 0,
    }
}

/// A step the person went back to.
#[derive(Clone, Copy, PartialEq)]
enum Asked { Nothing, Key, Library }

fn show_setup(j: &MainWindow, p: &Panel) {
    let (active, library) = (j.get_setup_step(), j.get_logged_in());
    if library {
        j.set_connecting(false);
    }
    let asked = if j.get_changing_key() { Asked::Key } else if j.get_connecting() { Asked::Library } else { Asked::Nothing };
    let step = if j.get_setup_later() && asked == Asked::Nothing { 0 } else { setup_step(p, j.get_setup_done(), library, asked, active) };
    let refused = p.missing == Missing::KeyRefused && step == 2;
    if step != active {
        j.set_setup_step(step);
        j.set_setup_busy(SharedString::default());
        j.set_download_part(0.0);
        j.set_setup_error(SharedString::default());
        if (step == 2 || step == 3) && !refused && !j.get_simulated() {
            // Long enough to read what to do there.
            let weak = j.as_weak();
            Timer::single_shot(Duration::from_secs(3), move || if let Some(j) = weak.upgrade() && j.get_setup_step() == step {
                if step == 2 { j.invoke_open_key_page() } else { j.invoke_open_form_page() }
            });
        }
        if step == 4 {
            show_window(j);
        }
    }
    if refused && (step != active || j.get_setup_busy() == KEY_SAVED) {
        j.set_setup_busy(SharedString::default());
        j.set_setup_error("Spotify refused the last key. Create it with your Premium account. A Client ID or Client Secret won't work here.".into());
    }
    if p.connected && p.state.logged_in && (library || j.get_setup_later()) && !j.get_setup_done() {
        j.set_setup_done(true);
        j.invoke_settings_changed();
    }
}

const KEY_SAVED: &str = "Key saved. Starting Soloist";

/// Asks GitHub without holding the window. With `answer`, also says when there is nothing new.
fn look_for_update(window: &MainWindow, answer: bool) {
    let weak = window.as_weak();
    std::thread::spawn(move || {
        let newer = update::newer();
        let _ = weak.upgrade_in_event_loop(move |j| match newer {
            // Halfway through the download, nothing changes.
            Some(_) if j.get_update_part() >= 0.0 => {}
            Some(release) => {
                j.set_can_update(release.file.is_some() && installer::installed());
                j.set_new_version(release.version.into());
                UPDATE.set(release.file);
            }
            None if answer => j.set_toast("No newer version found".into()),
            None => {}
        });
    });
}

/// Downloads the new version and opens its installer, which closes this app and opens the new one.
fn update_app(j: &MainWindow, file: update::File) {
    let (weak, folder) = (j.as_weak(), std::path::Path::new(j.get_data_folder().as_str()).join(update::FOLDER));
    j.set_update_part(0.0);
    std::thread::spawn(move || {
        let mut shown = 0.0;
        let result = update::download(&file, &folder, |part| if part - shown >= 0.01 {
            shown = part;
            let _ = weak.upgrade_in_event_loop(move |j| j.set_update_part(part));
        }).and_then(|setup| installer::update_with(&setup));
        if let Err(e) = result {
            let _ = weak.upgrade_in_event_loop(move |j| {
                UPDATE.set(Some(file));
                j.set_update_part(-1.0);
                j.set_toast(e.into());
            });
        }
    });
}

/// How much the app keeps on the computer, for the Settings page.
fn show_sizes(j: &MainWindow, b: &Library) {
    let size = |name: &str| std::fs::metadata(std::path::Path::new(j.get_data_folder().as_str()).join(name))
        .map_or(0.0, |m| m.len() as f64 / 1024.0);
    let text = |kb: f64| if kb >= 1000.0 { format!("{:.1} MB", kb / 1024.0) } else { format!("{:.0} KB", kb.ceil()) };
    let plays = b.history.plays.len();
    j.set_history_size(format!("{plays} {}, {}", if plays == 1 { "song" } else { "songs" }, text(size("history.jsonl"))).into());
    j.set_library_size(text(size("library.json")).into());
}

/// Leftovers of the first versions, which had Portuguese names and are not read any more.
fn clean_old_versions(folder: &std::path::Path) {
    // The installer that brought this version. If it is still open, it goes next time.
    let _ = std::fs::remove_dir_all(folder.join(update::FOLDER));
    for old in ["listas.json", "medicao.csv"] {
        let _ = std::fs::remove_file(folder.join(old));
    }
    if !folder.join("volume.json").exists() {
        let _ = std::fs::rename(folder.join("volumes.json"), folder.join("volume.json"));
    }
    if let Ok(old) = keyring::Entry::new("Suzu Music", "login do Spotify") {
        let _ = old.delete_credential();
    }
}

/// What is playing now and, if it is not this computer, the name of the device.
fn player_now(panel: &Mutex<Panel>, library: &Mutex<Library>) -> (Panel, String) {
    let mut panel = panel.lock().unwrap().clone();
    match &library.lock().unwrap().remote {
        Some(remote) => {
            panel.state = remote.state.clone();
            (panel, remote.device.name.clone())
        }
        None => (panel, String::new()),
    }
}

/// Hearts, menus and changes to the songs of a playlist.
fn wire_songs<P: Fn(LibRequest) + 'static>(
    window: &MainWindow, library: &Arc<Mutex<Library>>, now: impl Fn() -> (Panel, String) + Clone + 'static,
    asker: impl Fn() -> P, player: impl Fn(Request) + 'static,
) {
    let actions = window.global::<Actions>();
    actions.on_is_liked(|uri, _| LIKED.with_borrow(|l| l.contains(uri.as_str())));
    actions.on_link_of(|uri| web_link(&uri).into());
    actions.on_open_in_spotify(|uri| { let _ = webbrowser::open(&web_link(&uri)); });
    let weak = window.as_weak();
    actions.on_copy(move |text| if let Some(j) = weak.upgrade() {
        j.invoke_copy_text(text);
        j.set_toast("Link copied".into());
    });
    let weak = window.as_weak();
    actions.on_add_to_queue(move |uri| {
        player(Request::AddToQueue(uri.into()));
        if let Some(j) = weak.upgrade() { j.set_toast("Added to the queue".into()) }
    });

    // The song playing or in the queue may not be in any list of the library.
    let find = {
        let library = library.clone();
        move |uri: &str| {
            let state = now().0.state;
            state.track.into_iter().chain(state.queue).find(|t| t.uri == uri).or_else(|| library.lock().unwrap().find_track(uri))
        }
    };
    let change = |f: fn(&mut Library, &str, i32, i32) -> Option<LibRequest>| {
        let (p, weak, library) = (asker(), window.as_weak(), library.clone());
        move |uri: &str, a: i32, b: i32| {
            let Some(j) = weak.upgrade() else { return };
            let mut library = library.lock().unwrap();
            let request = f(&mut library, uri, a, b);
            show_library(&j, &mut library);
            if let Some(request) = request { p(request) }
        }
    };
    let (p, weak, data, find_song) = (asker(), window.as_weak(), library.clone(), find.clone());
    actions.on_toggle_like(move |uri| {
        let (Some(j), Some(track)) = (weak.upgrade(), find_song(&uri)) else { return };
        let mut b = data.lock().unwrap();
        let like = !b.liked_uris.contains(&track.uri);
        b.set_liked(&track, like);
        show_library(&j, &mut b);
        p(LibRequest::Like(track, like));
    });
    let remove = change(|b, uri, _, _| {
        let id = b.playlist()?.id.clone();
        b.remove_from(&id, uri);
        Some(LibRequest::RemoveFromPlaylist(id, uri.into()))
    });
    window.on_remove_song(move |uri| remove(&uri, 0, 0));
    let move_song = change(|b, _, from, before| {
        let id = b.playlist()?.id.clone();
        b.move_in(&id, from as u64, before as u64);
        Some(LibRequest::MoveSong(id, from as u64, before as u64))
    });
    window.on_move_song(move |from, before| if from != before && from + 1 != before { move_song("", from, before) });
    let follow = change(|b, _, _, _| {
        let uri = b.open_artist_uri.clone();
        let follow = !*b.following.get(&uri)?;
        b.set_following(&uri, follow);
        Some(LibRequest::Follow(uri, follow))
    });
    window.on_toggle_following(move || follow("", 0, 0));
    let delete = change(|b, id, _, _| {
        b.delete_playlist(id);
        Some(LibRequest::DeletePlaylist(id.into()))
    });
    window.on_delete_playlist(move |id| delete(&id, 0, 0));
    let (p, find_song) = (asker(), find.clone());
    window.on_add_to_playlist(move |id, uri| if let Some(track) = find_song(&uri) {
        p(LibRequest::AddToPlaylist(id.into(), track));
    });
    let p = asker();
    window.on_create_playlist(move |name, uri| p(LibRequest::CreatePlaylist(name.trim().into(), find(&uri))));
}

/// Pins, hidden playlists, names and devices.
fn wire_sidebar<P: Fn(LibRequest) + 'static>(window: &MainWindow, library: &Arc<Mutex<Library>>, asker: impl Fn() -> P) {
    let change = |f: fn(&mut Library, &str)| {
        let (p, weak, library) = (asker(), window.as_weak(), library.clone());
        move |id: &str| {
            let Some(j) = weak.upgrade() else { return };
            let mut b = library.lock().unwrap();
            f(&mut b, id);
            show_library(&j, &mut b);
            p(LibRequest::SaveConfig);
        }
    };
    let f = change(Library::toggle_pinned);
    window.on_toggle_pinned(move |id| f(&id));
    let f = change(Library::toggle_hidden);
    window.on_toggle_hidden(move |id| f(&id));
    let f = change(|b, _| b.show_hidden = !b.show_hidden);
    window.on_toggle_show_hidden(move || f(""));
    let f = change(|b, _| b.sidebar_closed = !b.sidebar_closed);
    window.on_toggle_sidebar(move || f(""));
    let p = asker();
    window.on_rename_playlist(move |id, name| p(LibRequest::RenamePlaylist(id.into(), name.trim().into())));
    let p = asker();
    window.on_load_devices(move || p(LibRequest::Devices));
    let (p, data) = (asker(), library.clone());
    window.on_pick_device(move |i| if let Some(d) = data.lock().unwrap().devices.get(i as usize) {
        p(LibRequest::Transfer(Some(d.clone()).filter(|d| d.name != DEVICE_NAME)));
    });
}

/// The song, album, artist or playlist on Spotify's own site.
fn web_link(uri: &str) -> String {
    format!("https://open.spotify.com/{}", uri.trim_start_matches("spotify:").replace(':', "/"))
}

thread_local! {
    static LIKED: RefCell<Arc<HashSet<String>>> = RefCell::default();
    static LYRICS: RefCell<LyricsOnScreen> = RefCell::default();
    /// The installer of the new version.
    static UPDATE: RefCell<Option<update::File>> = RefCell::default();
    /// The home page on screen.
    static SHELVES: RefCell<Arc<Vec<shelves::Shelf>>> = RefCell::default();
}

#[derive(Default)]
struct LyricsOnScreen {
    sources: lyrics::Sources,
    /// Song on screen.
    uri: String,
    /// Line whose words are on the screen.
    line: i32,
    /// `None` means nobody added the lyrics yet.
    known: HashMap<String, Option<Lyrics>>,
    translations: HashMap<String, Vec<String>>,
    /// How many times the translation of the song on screen was asked again.
    tries: usize,
    /// Songs whose translation is on its way.
    translating: HashSet<String>,
    /// The next song in the queue.
    next: Option<Track>,
    /// The last one whose lyrics were asked for before it played.
    prepared: String,
}

impl LyricsOnScreen {
    fn shown(&self) -> Option<&Lyrics> {
        self.known.get(&self.uri)?.as_ref()
    }

    /// Nothing else has to be asked about the song on screen.
    fn done(&self) -> bool {
        self.known.get(&self.uri).is_some_and(|l| l.as_ref().is_none_or(|l| l.lines.is_empty() || self.translations.contains_key(&self.uri)))
    }
}

/// Wakes up when the lyrics have to change on screen, and four times a second for pauses and jumps.
fn follow_lyrics(clock: &Rc<Timer>, step: Rc<dyn Fn() -> Option<f64>>) {
    let wait = step().unwrap_or(250.0).clamp(15.0, 250.0);
    let again = Rc::downgrade(clock);
    clock.start(TimerMode::SingleShot, Duration::from_millis(wait as u64), move || {
        if let Some(clock) = again.upgrade() {
            follow_lyrics(&clock, step.clone());
        }
    });
}

/// Lights up the line and the words already sung. Returns how long until the next change.
fn show_line(j: &MainWindow, now: f64) -> Option<f64> {
    LYRICS.with_borrow_mut(|on_screen| {
        let line = on_screen.shown().map_or(-1, |l| l.line_at(now));
        let changed = std::mem::replace(&mut on_screen.line, line) != line;
        let Some(l) = on_screen.shown() else {
            j.set_lyrics_line(-1);
            return None;
        };
        let words = l.words_of(line);
        if changed {
            j.set_lyrics_words(ModelRc::new(VecModel::from_iter(words.iter().map(|w| LyricWord { text: w.text.as_str().into(), space: w.space }))));
        }
        let sung = l.sung(now);
        j.set_lyrics_sung(sung as f32);
        j.set_lyrics_line(line);
        let next = l.next_change(now);
        // In the middle of a word, the light moves 60 times a second.
        if sung.fract() > 0.0 { Some(next.unwrap_or(16.0).min(16.0)) } else { next }
    })
}

/// Shows the lyrics of this song, downloading them the first time.
fn show_lyrics(j: &MainWindow, track: Option<&Track>) {
    let Some(track) = track else {
        LYRICS.with_borrow_mut(|l| l.uri.clear());
        return set_lyrics(j, "Play a song to see its lyrics.", None);
    };
    LYRICS.with_borrow_mut(|l| {
        if l.uri == track.uri {
            return;
        }
        l.uri.clone_from(&track.uri);
        l.line = -1;
        l.tries = 0;
        match l.known.get(&track.uri) {
            Some(Some(lyrics)) => {
                set_lyrics(j, "", Some(lyrics));
                show_translation(j, l);
            }
            Some(None) => set_lyrics(j, NO_LYRICS, None),
            None => {
                set_lyrics(j, "Looking for the lyrics.", None);
                let (sources, track, weak) = (l.sources.clone(), track.clone(), j.as_weak());
                std::thread::spawn(move || {
                    let (early, uri) = (weak.clone(), track.uri.clone());
                    let found = lyrics::find(&sources, &track, move |lines| {
                        let _ = early.upgrade_in_event_loop(move |j| LYRICS.with_borrow_mut(|l| if l.uri == uri {
                            set_lyrics(&j, "", Some(&lines));
                            l.line = -1;
                            l.known.insert(uri, Some(lines));
                        }));
                    });
                    let _ = weak.upgrade_in_event_loop(move |j| LYRICS.with_borrow_mut(|l| {
                        let on_screen = l.uri == track.uri;
                        l.line = -1;
                        match &found {
                            Ok(found) if on_screen => set_lyrics(&j, if found.is_some() { "" } else { NO_LYRICS }, found.as_ref()),
                            // Asks again the next time the lyrics are opened.
                            Err(_) if on_screen => {
                                l.uri.clear();
                                set_lyrics(&j, "Couldn't reach LRCLIB, where the lyrics come from. Try again in a moment.", None);
                            }
                            _ => {}
                        }
                        if let Ok(found) = found {
                            // The lines may be other than the early ones.
                            l.translations.remove(&track.uri);
                            l.known.insert(track.uri, found);
                            if on_screen {
                                show_translation(&j, l);
                            }
                        }
                    }));
                });
            }
        }
    });
}

/// Shows the translation of the song on screen, asking for it if the person wants one.
fn show_translation(j: &MainWindow, on_screen: &mut LyricsOnScreen) {
    let uri = on_screen.uri.clone();
    if let Some(translation) = on_screen.translations.get(&uri) {
        // Nothing to translate, so the lyrics stay as they are.
        let any = translation.iter().any(|line| !line.is_empty());
        j.set_translations(lines_model(if any { translation } else { &[] }));
        return prepare_next(j, on_screen);
    }
    ask_translation(j, on_screen, uri);
}

/// Leaves the next song translated before it plays. Only with the translation on, and after the song on screen.
fn prepare_next(j: &MainWindow, on_screen: &mut LyricsOnScreen) {
    let Some(track) = on_screen.next.clone().filter(|t| t.uri != on_screen.prepared) else { return };
    if !j.get_translate() || !j.get_lyrics_shown() || !on_screen.done() {
        return;
    }
    on_screen.prepared.clone_from(&track.uri);
    if on_screen.known.contains_key(&track.uri) {
        return ask_translation(j, on_screen, track.uri);
    }
    let (sources, weak) = (on_screen.sources.clone(), j.as_weak());
    std::thread::spawn(move || {
        // If it fails, it is asked again when the song plays.
        let Ok(found) = lyrics::find(&sources, &track, |_| {}) else { return };
        let _ = weak.upgrade_in_event_loop(move |j| LYRICS.with_borrow_mut(|l| {
            // It may have started meanwhile, and then it asks for its own.
            if l.uri != track.uri {
                l.known.insert(track.uri.clone(), found);
                ask_translation(&j, l, track.uri);
            }
        }));
    });
}

fn ask_translation(j: &MainWindow, on_screen: &mut LyricsOnScreen, uri: String) {
    if on_screen.translations.contains_key(&uri) {
        return;
    }
    let Some(lines) = on_screen.known.get(&uri).and_then(Option::as_ref).map(|l| l.lines.clone()).filter(|l| !l.is_empty()) else { return };
    let Some(file) = on_screen.sources.file(&uri).filter(|_| j.get_translate()) else { return };
    if !on_screen.translating.insert(uri.clone()) {
        return;
    }
    let (sources, weak, to) = (on_screen.sources.clone(), j.as_weak(), j.get_translate_to());
    std::thread::spawn(move || {
        let found = translate::find(&sources, &file, &lines, translate::LANGUAGES[to as usize].0);
        let _ = weak.upgrade_in_event_loop(move |j| LYRICS.with_borrow_mut(|l| {
            l.translating.remove(&uri);
            let same = l.known.get(&uri).and_then(Option::as_ref).is_some_and(|now| now.lines == lines);
            match found {
                // Another language was picked meanwhile, so it asks for that one below.
                _ if j.get_translate_to() != to => {}
                Ok(found) if same => { l.translations.insert(uri.clone(), found); }
                Err(e) => {
                    if l.uri == uri {
                        translate_again(&j, l, e);
                    }
                    return;
                }
                Ok(_) => {}
            }
            if l.uri == uri {
                show_translation(&j, l);
            }
        }));
    });
}

/// The translation failed, which rarely lasts: tries some more times while the song is on screen, and only then says so.
fn translate_again(j: &MainWindow, on_screen: &mut LyricsOnScreen, problem: &str) {
    let Some(wait) = [10, 20, 40].get(on_screen.tries) else {
        on_screen.tries = 0;
        return j.set_toast(problem.into());
    };
    on_screen.tries += 1;
    let (weak, uri) = (j.as_weak(), on_screen.uri.clone());
    Timer::single_shot(Duration::from_secs(*wait), move || if let Some(j) = weak.upgrade() {
        LYRICS.with_borrow_mut(|l| if l.uri == uri { show_translation(&j, l) });
    });
}

fn lines_model(lines: &[String]) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from_iter(lines.iter().map(SharedString::from)))
}

const NO_LYRICS: &str = "Nobody added the lyrics of this song to LRCLIB yet.";

fn set_lyrics(j: &MainWindow, status: &str, lyrics: Option<&Lyrics>) {
    let instrumental = lyrics.is_some_and(|l| l.instrumental);
    j.set_lyrics_status(if instrumental { "This song is instrumental." } else { status }.into());
    j.set_lyrics_line(-1);
    j.set_lyrics_words(ModelRc::default());
    j.set_lyrics_timed(lyrics.is_some_and(|l| !l.times.is_empty()));
    j.set_translations(ModelRc::default());
    j.set_romans(lines_model(lyrics.map_or(&[], |l| &l.romans)));
    j.set_lyrics(lines_model(lyrics.map_or(&[], |l| &l.lines)));
}

/// Runs the shortcut of this key. False lets the key go on to the screen.
fn press_key(j: &MainWindow, key: &Key, m: ModifiersState, repeated: bool) -> bool {
    let typing = j.get_typing();
    let only = |wanted: ModifiersState| m == wanted;
    let (none, ctrl, alt, shift) = (m.is_empty(), only(ModifiersState::CONTROL), only(ModifiersState::ALT), only(ModifiersState::SHIFT));
    let volume = |by: f32| j.invoke_volume((j.get_level() + by).clamp(0.0, 1.0));
    // The plus sign may need Shift.
    if m.control_key() && !m.alt_key() && let Key::Character(c) = key {
        match c.as_str() {
            "+" | "=" => return { j.invoke_zoom_to(j.get_zoom() + 10); true },
            "-" | "_" => return { j.invoke_zoom_to(j.get_zoom() - 10); true },
            "0" if ctrl => return { j.invoke_zoom_to(100); true },
            _ => {}
        }
    }
    match key {
        Key::Named(NamedKey::Escape) => return j.invoke_escape(),
        Key::Named(NamedKey::F5) if none && !repeated => j.invoke_reload(),
        Key::Named(NamedKey::F11) if none && !repeated && j.get_logged_in() => j.invoke_toggle_full_lyrics(),
        Key::Named(NamedKey::ArrowLeft) if alt => j.invoke_go_back(),
        Key::Named(NamedKey::ArrowRight) if alt => j.invoke_go_forward(),
        Key::Named(NamedKey::Space) if none && !typing && !repeated => j.invoke_toggle(),
        // In a text field the arrows move the cursor.
        Key::Named(NamedKey::ArrowLeft) if ctrl && !typing => j.invoke_previous(),
        Key::Named(NamedKey::ArrowRight) if ctrl && !typing => j.invoke_next(),
        Key::Named(NamedKey::ArrowLeft) if shift && !typing => j.invoke_seek_by(-10.0),
        Key::Named(NamedKey::ArrowRight) if shift && !typing => j.invoke_seek_by(10.0),
        Key::Named(NamedKey::ArrowUp) if ctrl => volume(0.05),
        Key::Named(NamedKey::ArrowDown) if ctrl => volume(-0.05),
        Key::Character(c) if !repeated && (ctrl || none && !typing) => match (ctrl, c.to_lowercase().as_str()) {
            (true, "f") => j.invoke_focus_search(),
            (true, "h") => j.invoke_go(TAB_HOME, SharedString::default()),
            (true, "b") => j.invoke_flip_sidebar(),
            (true, "/") => j.invoke_show_shortcuts(),
            (false, "s") => j.invoke_shuffle_changed(!j.get_shuffle()),
            (false, "r") => j.invoke_repeat_changed(),
            (false, "l") => j.global::<Actions>().invoke_toggle_like(j.get_active_uri()),
            (false, "y") if j.get_logged_in() => j.invoke_toggle_lyrics(),
            (false, "m") => j.invoke_toggle_mute(),
            _ => return false,
        },
        _ => return false,
    }
    true
}

/// Opens the window as it was left. The function returned saves it again if something changed.
fn remember_window(window: &MainWindow, file: std::path::PathBuf) -> Rc<dyn Fn()> {
    let saved: Value = std::fs::read(&file).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default();
    let number = |name: &str| saved[name].as_f64().map(|n| n as f32);
    // The size is saved without the zoom, which only comes in once the window exists.
    let zoom = window.get_zoom() as f32 / 100.0;
    if let (Some(width), Some(height)) = (number("width"), number("height")) {
        window.window().set_size(LogicalSize::new(width.clamp(MIN_SIZE.0 * zoom, 16_000.0), height.clamp(MIN_SIZE.1 * zoom, 16_000.0)));
    }
    if let (Some(x), Some(y)) = (saved["x"].as_i64(), saved["y"].as_i64()) {
        window.window().set_position(PhysicalPosition::new(x as i32, y as i32));
        let weak = window.as_weak();
        // If the screen it was on is gone, comes back to the main one.
        let _ = slint::spawn_local(async move {
            let Some(j) = weak.upgrade() else { return };
            let Ok(w) = j.window().winit_window().await else { return };
            let top = (x + i64::from(w.outer_size().width) / 2, y + 20);
            let on_screen = w.available_monitors().any(|m| {
                let (at, size) = (m.position(), m.size());
                (0..i64::from(size.width)).contains(&(top.0 - i64::from(at.x)))
                    && (0..i64::from(size.height)).contains(&(top.1 - i64::from(at.y)))
            });
            if !on_screen && let Some(m) = w.primary_monitor() {
                w.set_outer_position(m.position());
            }
        });
    }
    window.window().set_maximized(saved["maximized"] == true);
    if let Some(width) = number("sidebar") { window.set_sidebar_width(width) }
    if let Some(side) = number("cover") { window.set_cover_side(side) }
    window.set_pane(saved["pane"].as_i64().filter(|p| (0..=2).contains(p)).unwrap_or(0) as i32);
    let (weak, last) = (window.as_weak(), RefCell::new(saved));
    Rc::new(move || {
        let Some(j) = weak.upgrade() else { return };
        let w = j.window();
        // While the window changes, Slint still has the old size, and saving it would mix the two.
        let settled = w.with_winit_window(|real| {
            let (size, known) = (real.inner_size(), w.size());
            real.fullscreen().is_none() && real.is_maximized() == w.is_maximized() && (size.width, size.height) == (known.width, known.height)
        });
        if w.is_minimized() || w.is_fullscreen() || settled == Some(false) {
            return;
        }
        let mut last = last.borrow_mut();
        let mut now = json!({"width": last["width"], "height": last["height"], "x": last["x"], "y": last["y"], "maximized": w.is_maximized(),
            "sidebar": j.get_sidebar_width(), "cover": j.get_cover_side(), "pane": j.get_pane()});
        // A maximized window goes back to the size and place it had before.
        if !w.is_maximized() {
            let size = w.size().to_logical(w.scale_factor() * 100.0 / j.get_zoom() as f32);
            (now["width"], now["height"]) = (size.width.into(), size.height.into());
            let place = w.position();
            (now["x"], now["y"]) = (place.x.into(), place.y.into());
        }
        if now != *last {
            let _ = storage::save(&file, &now);
            *last = now;
        }
    })
}

/// Without a frame, Windows 11 neither rounds the corners nor draws the shadow by itself.
#[cfg_attr(not(windows), allow(unused_variables))]
fn dress_window<W: ComponentHandle + 'static>(weak: slint::Weak<W>) {
    #[cfg(windows)]
    let _ = slint::spawn_local(async move {
        let Some(j) = weak.upgrade() else { return };
        if let Ok(w) = j.window().winit_window().await {
            frame_window(&w, false);
        }
    });
}

/// In full screen, the shadow, the thin line and the round corners would let the desktop show at the edges.
#[cfg(windows)]
fn frame_window(w: &slint::winit_030::winit::window::Window, full_screen: bool) {
    use slint::winit_030::winit::platform::windows::{Color as FrameColor, CornerPreference, WindowExtWindows};
    w.set_undecorated_shadow(!full_screen);
    w.set_corner_preference(if full_screen { CornerPreference::DoNotRound } else { CornerPreference::Round });
    // Same colour as `Palette.base`, so the thin line around the window does not show.
    let base = Some(FrameColor::from_rgb(0, 0, 0));
    w.set_border_color(if full_screen { None } else { base });
    w.set_title_background_color(base);
}

/// What the Windows title bar used to do, the shortcuts and the mouse's side buttons.
fn wire_window(window: &MainWindow, tray: ShowTray, remember: Rc<dyn Fn()>) {
    let weak = window.as_weak();
    // Without the window and the icon near the clock, the app ends.
    let j = weak.clone();
    let close = Rc::new(move || {
        remember();
        if j.upgrade().is_some_and(|j| !j.get_keep_playing()) {
            tray(false);
        }
    });
    let before = close.clone();
    window.window().on_close_requested(move || { before(); CloseRequestResponse::HideWindow });
    let j = weak.clone();
    window.on_close_window(move || { close(); if let Some(j) = j.upgrade() { let _ = j.hide(); } });
    let j = weak.clone();
    // Straight to the window: Slint applies its own properties later, and a late notice from Windows undid them.
    window.on_fill_screen(move |on, maximize| {
        let Some(j) = j.upgrade() else { return };
        j.window().with_winit_window(|w| {
            if on {
                // Windows keeps a maximized window without a frame inside the taskbar's area.
                w.set_maximized(false);
                w.set_fullscreen(Some(Fullscreen::Borderless(None)));
            } else {
                w.set_fullscreen(None);
                w.set_maximized(maximize);
            }
        });
    });
    let j = weak.clone();
    let modifiers = Cell::new(ModifiersState::empty());
    #[cfg(windows)]
    let was_full = Cell::new(false);
    let drawn = Cell::new(Instant::now());
    window.window().on_winit_window_event(move |_, event| {
        let Some(j) = j.upgrade() else { return EventResult::Propagate };
        // Windows gives its own size back to a new window, and when the window changes screens.
        apply_zoom(&j);
        // Slint reads the Windows switch again each time the window gets the focus, after this function.
        // shortcut: turned off, it only goes back to the Windows choice on the next focus.
        if j.get_always_animate() {
            slint::private_unstable_api::re_exports::WindowInner::from_pub(j.window()).context().set_motion_preference(Default::default());
        }
        #[cfg(windows)]
        if let Some(bar) = TASKBAR.get() {
            j.window().with_winit_window(|w| bar.attach(w));
        }
        #[cfg(windows)]
        j.window().with_winit_window(|w| {
            let full = w.fullscreen().is_some();
            if was_full.replace(full) != full {
                frame_window(w, full);
            }
        });
        match event {
            // Slint draws as often as the screen does, which costs a lot at 240 Hz.
            // A little under the whole wait, so a screen of 60 Hz does not miss every other turn.
            WindowEvent::RedrawRequested if drawn.get().elapsed() < Duration::from_micros(850_000 / j.get_frames() as u64) => {
                j.window().request_redraw();
                return EventResult::PreventDefault;
            }
            WindowEvent::RedrawRequested => drawn.set(Instant::now()),
            WindowEvent::ModifiersChanged(m) => modifiers.set(m.state()),
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                if press_key(&j, &event.logical_key, modifiers.get(), event.repeat) {
                    return EventResult::PreventDefault;
                }
            }
            WindowEvent::MouseInput { state, button: side @ (MouseButton::Back | MouseButton::Forward), .. } => {
                if *state == ElementState::Pressed {
                    if *side == MouseButton::Back { j.invoke_go_back() } else { j.invoke_go_forward() }
                }
                return EventResult::PreventDefault;
            }
            _ => {}
        }
        EventResult::Propagate
    });

    dress_window(weak);
}

fn show_player(j: &MainWindow, (p, remote): &(Panel, String)) {
    let e = &p.state;
    if j.get_lyrics_shown() {
        show_lyrics(j, e.track.as_ref());
    }
    LYRICS.with_borrow_mut(|l| {
        l.next = e.queue.first().cloned();
        prepare_next(j, l);
    });
    j.set_remote(remote.as_str().into());
    let track = e.track.clone().unwrap_or_default();
    j.set_ready(p.connected && e.logged_in);
    show_setup(j, p);
    j.set_has_song(e.track.is_some());
    j.set_active_uri(track.uri.into());
    let queue = e.queue.iter().enumerate().map(|(i, t)| Item {
        added: if i < e.added { "Added by you".into() } else { SharedString::default() },
        ..item(t, i as u64)
    });
    // Only when it changes, so scrolling and hovering are left alone.
    if !queue.clone().eq(j.get_queue().iter()) {
        j.set_queue(ModelRc::new(VecModel::from_iter(queue)));
    }
    // The file of this song and of the next one, so the lyrics in full screen open already sharp.
    let large: Vec<_> = e.track.iter().chain(e.queue.first()).map(|t| t.large_cover.as_str()).filter(|url| !url.is_empty()).collect();
    covers::keep(&large);
    j.set_large_cover(if track.large_cover.is_empty() { &track.cover } else { &track.large_cover }.into());
    j.set_cover(track.cover.into());
    j.set_artist_uri(track.artist_uri.into());
    j.set_name(track.name.into());
    j.set_artist(track.artist.into());
    j.set_duration(time(track.duration_ms));
    j.set_playing(e.playing);
    j.set_level(f32::from(e.volume) / 100.0);
    j.set_notice(match p.missing {
        Missing::KeyRefused => "Spotify refused the Soloist key. Go to Settings and pick Change key.".into(),
        Missing::Key => "Nothing plays without a Soloist key yet. Go to Settings and pick Change key.".into(),
        _ => p.notice.as_str().into(),
    });
    j.set_shuffle(e.shuffle);
    j.set_quality(match e.quality.as_str() {
        "low" => "Low",
        "normal" => "Normal",
        "high" => "High",
        "very_high" => "Very high",
        "lossless" => "Lossless",
        _ => "",
    }.into());
    j.set_repeat(e.repeat as i32);
    show_position(j, p);
    MEDIA.with_borrow_mut(|m| if let Some(m) = m {
        m.show(e.track.as_ref().map(|t| media::Playing { name: t.name.clone(), artist: t.artist.clone(), cover: t.cover.clone(), playing: e.playing }));
    });
    #[cfg(windows)]
    if let Some(bar) = TASKBAR.get() {
        bar.show(e.track.as_ref().map(|_| e.playing));
    }
}

fn item(f: &Track, position: u64) -> Item {
    Item {
        name: f.name.as_str().into(),
        artist: f.artist.as_str().into(),
        // Artists and albums from the search have no duration.
        duration: if f.duration_ms > 0.0 { time(f.duration_ms) } else { SharedString::default() },
        uri: f.uri.as_str().into(),
        cover: f.thumb.as_str().into(),
        album: f.album.as_str().into(),
        added: SharedString::default(),
        artist_uri: f.artist_uri.as_str().into(),
        album_uri: f.album_uri.as_str().into(),
        position: position as i32,
        is_song: f.uri.starts_with("spotify:track:"),
    }
}

/// In the same list, only appends what arrived, so scrolling does not jump to the top.
fn append(active: ModelRc<Item>, keep_going: bool, fresh: Vec<Item>) -> ModelRc<Item> {
    let already = if keep_going { active.row_count() } else { 0 };
    match active.as_any().downcast_ref::<VecModel<Item>>().filter(|_| already > 0) {
        Some(model) => {
            model.extend(fresh.into_iter().skip(already));
            active
        }
        None => ModelRc::new(VecModel::from(fresh)),
    }
}

fn show_library(j: &MainWindow, b: &mut Library) {
    let logged_in = b.phase == Phase::LoggedIn;
    if !logged_in && j.get_tab() != TAB_SETTINGS {
        j.set_tab(TAB_HOME);
    }
    if j.get_tab() == TAB_PLAYLIST && b.playlist().is_none() {
        j.set_tab(TAB_HOME);
    }
    if !b.toast.is_empty() {
        j.set_toast(std::mem::take(&mut b.toast).into());
    }
    let liked_now = &b.liked_uris;
    if LIKED.with_borrow(|l| !Arc::ptr_eq(l, liked_now)) {
        LIKED.set(liked_now.clone());
        let actions = j.global::<Actions>();
        actions.set_likes(actions.get_likes().wrapping_add(1));
    }
    let liked = List { name: "Liked Songs".into(), ..List::default() };
    let list = |p: &api::Playlist| List {
        id: p.id.as_str().into(),
        name: p.name.as_str().into(),
        // Your own need no name under them.
        detail: if p.own { "" } else if p.owner.is_empty() { "Spotify" } else { &p.owner }.into(),
        owner: if p.owner.is_empty() { "Spotify" } else { &p.owner }.into(),
        thumb: p.thumb.as_str().into(),
        cover: p.cover.as_str().into(),
        own: p.own,
        pinned: b.pinned.contains(&p.id),
        hidden: b.hidden.contains(&p.id),
    };
    j.set_open_list(b.playlist().map_or_else(|| liked.clone(), list));
    let same_or_new = |active: ModelRc<List>, fresh: Vec<List>| {
        if active.iter().eq(fresh.iter().cloned()) { active } else { ModelRc::new(VecModel::from(fresh)) }
    };
    j.set_lists(same_or_new(j.get_lists(), Some(liked.clone()).filter(|_| logged_in).into_iter().chain(b.sidebar().into_iter().map(list)).collect()));
    j.set_own_lists(same_or_new(j.get_own_lists(), b.playlists.iter().filter(|p| p.own).map(list).collect()));
    j.set_hidden_count(b.playlists.iter().filter(|p| b.hidden.contains(&p.id)).count() as i32);
    j.set_show_hidden(b.show_hidden);
    j.set_sidebar_closed(b.sidebar_closed);
    j.set_following(b.following.get(&b.open_artist_uri).map_or(0, |f| 1 + i32::from(*f)));
    let devices: Vec<_> = b.devices.iter().map(|d| Device { name: if d.name == DEVICE_NAME { "This computer" } else { &d.name }.into(), kind: d.kind.as_str().into(), active: d.active }).collect();
    if !j.get_devices().iter().eq(devices.iter().cloned()) {
        j.set_devices(ModelRc::new(VecModel::from(devices)));
    }
    show_history(j, b);
    show_garden(j, b);
    if j.get_tab() == TAB_SETTINGS {
        show_sizes(j, b);
    }
    // The cards are big, so they use the larger cover.
    let large = |f: &Track| Item { cover: f.cover.as_str().into(), ..item(f, 0) };
    let shelf = |tracks: &[Track], active: ModelRc<Item>| {
        let fresh: Vec<_> = tracks.iter().map(large).collect();
        if active.iter().eq(fresh.iter().cloned()) { active } else { ModelRc::new(VecModel::from(fresh)) }
    };
    let shelf_small = |tracks: &[Track], active: ModelRc<Item>| {
        let fresh: Vec<_> = tracks.iter().map(|t| item(t, 0)).collect();
        if active.iter().eq(fresh.iter().cloned()) { active } else { ModelRc::new(VecModel::from(fresh)) }
    };
    if SHELVES.with_borrow(|shown| !Arc::ptr_eq(shown, &b.shelves)) {
        SHELVES.set(b.shelves.clone());
        // The model stays, so the shelves that did not change keep their place.
        let shown = j.get_shelves();
        let fresh: Vec<_> = b.shelves.iter().enumerate().map(|(i, s)| HomeShelf {
            heading: s.heading.as_str().into(),
            kind: s.kind as i32,
            items: shelf(&s.items, shown.row_data(i).map(|s| s.items).unwrap_or_default()),
        }).collect();
        j.set_shelves(ModelRc::new(VecModel::from(fresh)));
    }
    let shortcuts: Vec<_> = b.shortcuts().into_iter().map(|s| {
        let (tab, address) = match s.list {
            ListId::Liked | ListId::Nothing => (TAB_LIKED, String::new()),
            ListId::Playlist(id) => (TAB_PLAYLIST, id),
            ListId::Album(uri) => (TAB_ALBUM, uri),
        };
        HomeShortcut { name: s.name.into(), cover: s.cover.into(), tab, address: address.into() }
    }).collect();
    if !j.get_shortcuts().iter().eq(shortcuts.iter().cloned()) {
        j.set_shortcuts(ModelRc::new(VecModel::from(shortcuts)));
    }
    j.set_album(large(&b.album));
    j.set_artist_data(large(&b.artist.data));
    j.set_artist_photo(if b.artist.photo.is_empty() { &b.artist.data.cover } else { &b.artist.photo }.into());
    j.set_more_albums(b.artist.more[0].is_some());
    j.set_more_singles(b.artist.more[1].is_some());
    j.set_artist_songs(shelf(&b.artist.songs, j.get_artist_songs()));
    j.set_artist_albums(shelf(&b.artist.albums, j.get_artist_albums()));
    j.set_artist_singles(shelf(&b.artist.singles, j.get_artist_singles()));
    j.set_logged_in(logged_in);
    j.set_waiting_login(b.phase == Phase::Waiting);
    j.set_account_name(b.account.name.as_str().into());
    j.set_account_photo(b.account.photo.as_str().into());
    j.set_client_id(b.client_id.as_str().into());
    j.set_library_notice(b.notice.as_str().into());
    j.set_total(b.rows.len() as i32);
    j.set_list_length(length(b.rows.iter().map(|r| r.track.duration_ms).sum()).into());
    j.set_column(b.sort.column as i32);
    j.set_descending(b.sort.descending);
    j.set_someone_elses(b.is_closed());
    j.set_saved_albums(shelf_small(&b.albums, j.get_saved_albums()));
    j.set_followed(shelf_small(&b.followed, j.get_followed()));

    if j.get_revision() != b.revision as i32 {
        j.set_revision(b.revision as i32);
        let today = Local::now().date_naive();
        let words = library::sort_key(&j.get_filter());
        j.set_rows(ModelRc::new(VecModel::from_iter(b.rows.iter().filter(|l| words.is_empty() || library::matches(&l.track, &words))
            .map(|l| Item { added: date(&l.added, today).into(), ..item(&l.track, l.position) }))));
        mark_row(j);
    }
    let same = j.get_search_version() == b.search_version as i32;
    let found = |kind: usize, active| append(active, same, b.found[kind].items.iter().map(|f| item(f, 0)).collect());
    j.set_songs(found(0, j.get_songs()));
    j.set_artists(found(1, j.get_artists()));
    j.set_albums(found(2, j.get_albums()));
    j.set_playlists(found(3, j.get_playlists()));
    j.set_more_found(ModelRc::new(VecModel::from_iter(b.found.iter().map(|a| a.next.is_some()))));
    j.set_search(b.search.as_str().into());
    j.set_search_version(b.search_version as i32);
    j.set_version(b.version as i32);
    j.set_loading(b.loading);
}

fn show_history(j: &MainWindow, b: &Library) {
    let plays = &b.history.plays;
    let now = Local::now();
    let row = |p: &history::Played| Item { added: when(p.at, now).into(), ..item(&p.track, 0) };
    let shown = j.get_history();
    if shown.row_count() != plays.len() || shown.row_data(0) != plays.first().map(row) {
        j.set_history(ModelRc::new(VecModel::from_iter(plays.iter().map(row))));
    }
}

fn show_garden(j: &MainWindow, b: &mut Library) {
    let garden = garden::with_empty_months(b.history.garden());
    if GARDEN.with_borrow(|shown| *shown == garden) && j.get_garden().row_count() > 0 {
        return;
    }
    let this_year = Local::now().year();
    let picture = |svg: String| slint::Image::load_from_svg_data(svg.as_bytes()).unwrap_or_default();
    // The colours are `Palette.text` and `Palette.gold`.
    j.set_garden_icon(picture(garden::icon(garden[0].heard(), garden[0].length(), "#B3B3B3")));
    j.set_garden_icon_lit(picture(garden::icon(garden[0].heard(), garden[0].length(), "#D9A441")));
    j.set_garden(ModelRc::new(VecModel::from_iter(garden.iter().enumerate().map(|(i, m)| {
        let (heard, first) = (m.heard(), m.first_day());
        let time = |ms: f64| if ms < 60_000.0 { String::new() } else { format!(", {}", length(ms)) };
        GardenMonth {
            name: first.format(if m.year == this_year { "%B" } else { "%B %Y" }).to_string().into(),
            short: first.format(if m.year == this_year { "%b" } else { "%b %Y" }).to_string().into(),
            summary: match heard {
                0 if i == 0 => "The first song opens the first petal.".into(),
                0 => "No music noted here.".into(),
                1 => format!("1 day of music{}", time(m.ms)).into(),
                _ => format!("{heard} days of music{}", time(m.ms)).into(),
            },
            heard: heard as i32,
            days: ModelRc::new(VecModel::from_iter((0..m.length()).map(|d| m.days >> d & 1 == 1))),
            song: item(&m.song, 0),
            artist: m.artist.name.as_str().into(),
            artist_uri: m.artist.artist_uri.as_str().into(),
            artist_cover: m.artist.thumb.as_str().into(),
            best_day: first.with_day(m.best_day).map_or(String::new(), |d| format!("{}{}", d.format("%A %-d"), time(m.best_ms))).into(),
            plays: m.plays.to_string().into(),
        }
    }))));
    GARDEN.set(garden);
    j.set_garden_version(j.get_garden_version() + 1);
}

/// The flower of the chosen month, drawn once as a picture. Slint would draw the SVG again whenever something moves over it.
fn draw_field(window: &MainWindow, size: FieldSize) -> slint::Image {
    let scale = window.window().scale_factor();
    let px = |v: f32| f64::from((v * scale).round());
    let at = garden::Field {
        width: px(size.width), height: px(size.height), ground: px(size.ground), hero: px(size.hero), hero_scale: f64::from(size.hero_scale * scale),
        corner: f64::from(10.0 * scale),
    };
    GARDEN.with_borrow(|garden| {
        let Some(chosen) = garden.get(size.picked as usize) else { return slint::Image::default() };
        slint::Image::load_from_svg_data(garden::field(&at, chosen).as_bytes()).ok()
            .and_then(|f| f.to_rgba8_premultiplied()).map(slint::Image::from_rgba8_premultiplied).unwrap_or_default()
    })
}

/// Where the song the person came for is, in the album that is open.
fn mark_row(j: &MainWindow) {
    let row = MARKED.with_borrow(|uri| if uri.is_empty() { None } else { j.get_rows().iter().position(|r| r.uri == *uri) });
    j.set_marked_row(row.map_or(-1, |i| i as i32));
}

/// Like "Today 22:14" or "Dec 24, 22:14".
fn when(ms: i64, now: chrono::DateTime<Local>) -> String {
    let Some(at) = Local.timestamp_millis_opt(ms).single() else { return String::new() };
    let days = (now.date_naive() - at.date_naive()).num_days();
    match days {
        0 => at.format("Today %H:%M"),
        1 => at.format("Yesterday %H:%M"),
        _ if at.year() == now.year() => at.format("%b %-d, %H:%M"),
        _ => at.format("%b %-d, %Y"),
    }.to_string()
}

/// Like "7 hr 3 min".
fn length(ms: f64) -> String {
    let minutes = (ms / 60_000.0).round() as u64;
    match (minutes / 60, minutes % 60) {
        (0, 0) => String::new(),
        (0, m) => format!("{m} min"),
        (h, m) => format!("{h} hr {m} min"),
    }
}

fn show_position(j: &MainWindow, p: &Panel) {
    let ms = p.state.position_ms(state::now_ms());
    let end = p.state.duration_ms();
    j.set_time(time(ms));
    j.set_progress(if end > 0.0 { (ms / end) as f32 } else { 0.0 });
}

/// Like "3 days ago" or "2 weeks ago" and, after a month, "Nov 19, 2026".
fn date(iso: &str, today: NaiveDate) -> String {
    let Some(day) = iso.get(..10).and_then(|d| d.parse::<NaiveDate>().ok()) else { return String::new() };
    match (today - day).num_days() {
        // Spotify uses 1970 when it does not know the date.
        _ if day.year() <= 1970 => String::new(),
        // Spotify's clock is in another time zone, so today may come as tomorrow.
        ..=0 => "Today".into(),
        1 => "Yesterday".into(),
        d @ 2..=6 => format!("{d} days ago"),
        7..=13 => "1 week ago".into(),
        d @ 14..=29 => format!("{} weeks ago", d / 7),
        _ => day.format("%b %-d, %Y").to_string(),
    }
}

fn greet(j: &MainWindow) {
    let now = Local::now();
    j.set_greeting(greeting(now.hour()).into());
    j.set_today(now.format("%A, %B %-d").to_string().into());
}

fn greeting(hour_of_day: u32) -> &'static str {
    match hour_of_day {
        5..12 => "Good morning",
        12..18 => "Good afternoon",
        _ => "Good evening",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goes_back_and_forward() {
        let screen = |n: i32| (n, SharedString::default());
        let mut c = Trail::default();
        assert_eq!(c.go_back(screen(1)), None);
        c.open(screen(1));
        c.open(screen(2));
        assert_eq!(c.go_back(screen(3)), Some(screen(2)));
        assert_eq!(c.go_back(screen(2)), Some(screen(1)));
        assert_eq!(c.go_forward(screen(1)), Some(screen(2)));
        assert_eq!(c.go_forward(screen(2)), Some(screen(3)));
        assert_eq!(c.go_forward(screen(3)), None);
        // Opening another screen halfway erases the ones ahead.
        c.go_back(screen(3));
        c.open(screen(2));
        assert_eq!(c.go_forward(screen(9)), None);
        assert_eq!(c.go_back(screen(9)), Some(screen(2)));
    }

    #[test]
    fn first_run_follows_soloist() {
        let panel = |missing, logged_in| {
            let mut p = Panel { missing, ..Panel::default() };
            p.state.logged_in = logged_in;
            p
        };
        let step = |missing, library, active| setup_step(&panel(missing, false), false, library, Asked::Nothing, active);
        assert_eq!(step(Missing::Nothing, false, 0), 0);
        assert_eq!(step(Missing::Soloist, false, 0), 1);
        // While Soloist starts, the screen stays where it was.
        assert_eq!((step(Missing::Nothing, false, 1), step(Missing::Nothing, false, 2)), (1, 2));
        assert_eq!((step(Missing::Key, false, 1), step(Missing::Pairing, false, 2), step(Missing::Pairing, true, 3), step(Missing::KeyRefused, true, 4)), (2, 3, 4, 2));
        // The library came first, and Soloist is still on its way.
        assert_eq!(step(Missing::Nothing, true, 3), 4);
        // Paired before the library.
        let paired = |library| setup_step(&panel(Missing::Nothing, true), false, library, Asked::Nothing, 4);
        assert_eq!((paired(false), paired(true)), (3, 0));
        // Whoever already uses the app only stops when nothing can play.
        let later = |missing| setup_step(&panel(missing, false), true, false, Asked::Nothing, 0);
        assert_eq!((later(Missing::Pairing), later(Missing::KeyRefused), later(Missing::Key), later(Missing::Soloist)), (0, 0, 2, 1));
        let asked = |asked, library| setup_step(&panel(Missing::Nothing, true), true, library, asked, 0);
        assert_eq!((asked(Asked::Key, true), asked(Asked::Library, false), asked(Asked::Library, true)), (2, 3, 0));
    }

    #[test]
    fn when_and_length() {
        let now = Local.with_ymd_and_hms(2026, 12, 26, 1, 0, 0).unwrap();
        let ago = |hours: i64| when((now - chrono::Duration::hours(hours)).timestamp_millis(), now);
        assert_eq!([ago(0), ago(2), ago(48), ago(9000)], ["Today 01:00", "Yesterday 23:00", "Dec 24, 01:00", "Dec 16, 2025"]);
        assert_eq!([length(0.0), length(200_000.0), length(25_380_000.0)], ["", "3 min", "7 hr 3 min"]);
        assert_eq!(web_link("spotify:track:abc"), "https://open.spotify.com/track/abc");
    }

    #[test]
    fn date_and_greeting() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 26).unwrap();
        let shown = |d: &str| date(d, today);
        assert_eq!(["2026-12-27T01:00:00Z", "2026-12-25", "2026-12-20", "2026-12-17", "2026-12-01", "2026-11-09"].map(shown),
            ["Today", "Yesterday", "6 days ago", "1 week ago", "3 weeks ago", "Nov 9, 2026"]);
        assert_eq!(["1970-01-01", "", "2026-13-01"].map(shown), ["", "", ""]);
        assert_eq!([0, 5, 12, 18].map(greeting), ["Good evening", "Good morning", "Good afternoon", "Good evening"]);
    }
}

fn time(ms: f64) -> SharedString {
    let s = (ms / 1000.0) as u64;
    format!("{}:{:02}", s / 60, s % 60).into()
}
