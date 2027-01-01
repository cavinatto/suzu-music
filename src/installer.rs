//! Installs and removes the app. It is the same program: `suzu-music-setup.exe` is a copy of
//! `suzu-music.exe`, and the name is what makes it install. Only for the current user, so it
//! never asks for an administrator.

use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use slint::ComponentHandle;

use crate::{InstallWindow, STARTUP_NAME, dress_window, instance, setup, startup, storage, vault};

const PROGRAM: &str = "suzu-music.exe";
/// Opens the window that removes the app. With `--quiet`, removes it without a window.
const UNINSTALL: &str = "--uninstall";
const QUIET: &str = "--quiet";
/// Installs without asking, and opens the app in the end.
const UPDATE: &str = "--update";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    Install,
    Update,
    Uninstall { quiet: bool },
}

/// `None` is the app itself.
pub fn mode() -> Option<Mode> {
    let program = std::env::current_exe().ok()?;
    read_mode(&program.file_name()?.to_string_lossy(), &std::env::args().skip(1).collect::<Vec<_>>())
}

fn read_mode(program: &str, args: &[String]) -> Option<Mode> {
    let has = |wanted: &str| args.iter().any(|a| a == wanted);
    if has(UNINSTALL) {
        return Some(Mode::Uninstall { quiet: has(QUIET) });
    }
    // A second download is called "suzu-music-setup (1).exe".
    program.to_lowercase().contains("setup").then_some(if has(UPDATE) { Mode::Update } else { Mode::Install })
}

fn folder() -> PathBuf {
    storage::local_data().join("Programs").join("Suzu Music")
}

fn data_folder() -> PathBuf {
    storage::local_data().join("suzu-music")
}

/// Whether this is the copy the installer put in place, and not one opened from another folder.
pub fn installed() -> bool {
    std::env::current_exe().is_ok_and(|own| own == folder().join(PROGRAM))
}

/// Opens the installer of a new version, which asks this app to close.
pub fn update_with(setup: &Path) -> Result<(), String> {
    std::process::Command::new(setup).arg(UPDATE).spawn().map(|_| ()).map_err(|e| format!("Couldn't open the installer: {e}"))
}

pub fn run(mode: Mode) -> Result<(), Box<dyn std::error::Error>> {
    if mode == (Mode::Uninstall { quiet: true }) {
        return uninstall(false).map_err(Into::into);
    }
    let window = InstallWindow::new()?;
    let updating = folder().join(PROGRAM).is_file();
    let removing = matches!(mode, Mode::Uninstall { .. });
    window.set_stage(if removing { 3 } else { 0 });
    window.set_updating(updating);
    let with_soloist = !updating && !setup::installed();
    window.set_with_soloist(with_soloist);
    window.set_version(env!("CARGO_PKG_VERSION").into());
    window.set_folder(folder().display().to_string().into());
    let size = std::env::current_exe().and_then(fs::metadata).map_or(0, |m| m.len());
    window.set_size(format!("{} MB", size.div_ceil(1024 * 1024)).into());
    window.set_desktop_shortcut(!updating || system::has_desktop_shortcut());
    window.set_open_with_windows(startup::read(STARTUP_NAME) > 0);
    dress_window(window.as_weak());
    center(window.as_weak());

    let weak = window.as_weak();
    window.on_install(move || {
        let Some(j) = weak.upgrade() else { return };
        j.set_error(Default::default());
        j.set_stage(1);
        let (weak, desktop, with_windows) = (weak.clone(), j.get_desktop_shortcut(), j.get_open_with_windows());
        std::thread::spawn(move || {
            let show = |step, part| { let _ = weak.upgrade_in_event_loop(move |j| { j.set_step(step); j.set_part(part); }); };
            // The first time, most of the wait is for Soloist.
            let own = if with_soloist { 0.4 } else { 1.0 };
            let result = install(desktop, with_windows, |step, part| show(step, part * own));
            if with_soloist && result.is_ok() {
                // If it fails, the app offers it again when it opens.
                let _ = setup::download(|part| show(3, own + part * (1.0 - own)));
            }
            let open = result.is_ok() && (mode == Mode::Update || !updating);
            finish(&weak, result, 2, 0);
            if open {
                let _ = weak.upgrade_in_event_loop(|j| j.invoke_open_app());
            }
        });
    });
    let weak = window.as_weak();
    window.on_uninstall(move || {
        let Some(j) = weak.upgrade() else { return };
        j.set_error(Default::default());
        let (weak, erase) = (weak.clone(), j.get_erase_data());
        std::thread::spawn(move || finish(&weak, uninstall(erase), 4, 3));
    });
    window.on_open_app(|| {
        let _ = std::process::Command::new(folder().join(PROGRAM)).spawn();
        let _ = slint::quit_event_loop();
    });
    window.on_open_terms(|| { let _ = webbrowser::open("https://developer.spotify.com/documentation/soloist"); });
    if mode == Mode::Update {
        window.invoke_install();
    }
    window.on_leave(|| { let _ = slint::quit_event_loop(); });
    window.run()?;
    Ok(())
}

fn finish(weak: &slint::Weak<InstallWindow>, result: Result<(), String>, worked: i32, failed: i32) {
    let _ = weak.upgrade_in_event_loop(move |j| {
        j.set_stage(if result.is_ok() { worked } else { failed });
        j.set_error(result.err().unwrap_or_default().into());
    });
}

fn center(weak: slint::Weak<InstallWindow>) {
    use slint::winit_030::{WinitWindowAccessor, winit::dpi::PhysicalPosition};
    let _ = slint::spawn_local(async move {
        let Some(j) = weak.upgrade() else { return };
        let Ok(w) = j.window().winit_window().await else { return };
        if let Some(m) = w.current_monitor() {
            let middle = |start: i32, screen: u32, window: u32| start + (screen.saturating_sub(window) / 2) as i32;
            let (at, screen, own) = (m.position(), m.size(), w.outer_size());
            w.set_outer_position(PhysicalPosition::new(middle(at.x, screen.width, own.width), middle(at.y, screen.height, own.height)));
        }
    });
}

fn install(desktop: bool, with_windows: bool, progress: impl Fn(i32, f32)) -> Result<(), String> {
    let folder = folder();
    let program = folder.join(PROGRAM);
    let failed = |e: std::io::Error| format!("Couldn't write to {}: {e}", folder.display());
    // Each step is almost instant. The pause lets the person read what was done.
    let pause = || std::thread::sleep(Duration::from_millis(350));

    progress(0, 0.0);
    fs::create_dir_all(&folder).map_err(failed)?;
    let fresh = folder.join("suzu-music.new");
    std::env::current_exe().and_then(|own| copy(&own, &fresh, |part| progress(0, part * 0.7))).map_err(failed)?;
    close_app()?;
    replace(&fresh, &program)?;
    pause();

    progress(1, 0.8);
    system::shortcuts(&program, desktop)?;
    pause();

    progress(2, 0.95);
    system::register(&program)?;
    // The first installer had a separate program for this.
    let _ = fs::remove_file(folder.join("uninstall.exe"));
    if with_windows != (startup::read(STARTUP_NAME) > 0) {
        startup::write(STARTUP_NAME, i32::from(with_windows), &program)?;
    }
    pause();
    progress(3, 1.0);
    Ok(())
}

fn uninstall(erase_data: bool) -> Result<(), String> {
    close_app()?;
    system::unregister();
    let _ = startup::write(STARTUP_NAME, 0, Path::new(""));
    if erase_data {
        if let Ok(vault) = vault(false) {
            let _ = vault.delete_credential();
        }
        fs::remove_dir_all(data_folder()).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
            .map_err(|e| format!("Couldn't erase your data: {e}"))?;
    }
    // A program that is open cannot be deleted, but it can be moved out of the way.
    let program = folder().join(PROGRAM);
    let away = std::env::temp_dir().join(format!("suzu-music-removed-{}.exe", std::process::id()));
    if program.exists() {
        fs::rename(&program, &away).map_err(|e| format!("Couldn't remove {}: {e}", program.display()))?;
        system::delete_later(&away);
    }
    let _ = fs::remove_dir(folder());
    Ok(())
}

fn close_app() -> Result<(), String> {
    if instance::close(&data_folder()) { Ok(()) } else {
        Err("Suzu Music is open. Close it, also from the icon near the clock, and try again.".into())
    }
}

fn copy(from: &Path, to: &Path, progress: impl Fn(f32)) -> std::io::Result<()> {
    let (mut from, mut to) = (File::open(from)?, File::create(to)?);
    let total = from.metadata()?.len().max(1);
    let (mut piece, mut done) = (vec![0; 1024 * 1024], 0);
    loop {
        match from.read(&mut piece)? {
            0 => return to.sync_all(),
            n => { to.write_all(&piece[..n])?; done += n as u64; }
        }
        progress(done as f32 / total as f32);
    }
}

/// Windows takes a moment to let go of a program that has just closed.
fn replace(fresh: &Path, program: &Path) -> Result<(), String> {
    let mut result = Ok(());
    for _ in 0..30 {
        result = fs::rename(fresh, program);
        if result.is_ok() { break }
        std::thread::sleep(Duration::from_millis(100));
    }
    result.map_err(|e| {
        let _ = fs::remove_file(fresh);
        format!("Couldn't replace the previous version. Close Suzu Music and try again. ({e})")
    })
}

#[cfg(windows)]
mod system {
    use std::path::{Path, PathBuf};

    use windows::{
        Win32::{
            System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, IPersistFile},
            UI::Shell::{FOLDERID_Desktop, FOLDERID_Programs, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderPath, ShellLink},
        },
        core::{GUID, HSTRING, Interface},
    };

    use super::{PROGRAM, QUIET, UNINSTALL};

    const ENTRY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\SuzuMusic";
    const LINK: &str = "Suzu Music.lnk";

    /// Asks Windows, because OneDrive may have moved the desktop.
    fn known_folder(id: &GUID) -> Option<PathBuf> {
        // SAFETY: Windows gives back a text that ends in zero, freed here after being copied.
        unsafe {
            let path = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
            let copied = path.to_string().ok();
            CoTaskMemFree(Some(path.0.cast()));
            copied.map(Into::into)
        }
    }

    fn create_link(link: &Path, program: &Path) -> windows::core::Result<()> {
        // SAFETY: plain COM calls on this thread, with texts that outlive them.
        unsafe {
            // Fails if the thread already had COM, and then it can be used as it is.
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            shell.SetPath(&HSTRING::from(program))?;
            if let Some(folder) = program.parent() {
                shell.SetWorkingDirectory(&HSTRING::from(folder))?;
            }
            shell.cast::<IPersistFile>()?.Save(&HSTRING::from(link), true)
        }
    }

    pub fn has_desktop_shortcut() -> bool {
        known_folder(&FOLDERID_Desktop).is_some_and(|f| f.join(LINK).exists())
    }

    pub fn shortcuts(program: &Path, desktop: bool) -> Result<(), String> {
        let failed = |e: windows::core::Error| format!("Couldn't create the shortcuts: {}", e.message());
        let menu = known_folder(&FOLDERID_Programs).ok_or("Couldn't find the Start menu.")?;
        create_link(&menu.join(LINK), program).map_err(failed)?;
        let Some(link) = known_folder(&FOLDERID_Desktop).map(|f| f.join(LINK)) else { return Ok(()) };
        if desktop {
            create_link(&link, program).map_err(failed)?;
        } else {
            let _ = std::fs::remove_file(link);
        }
        Ok(())
    }

    /// The entry in Windows Settings, under Installed apps.
    pub fn register(program: &Path) -> Result<(), String> {
        let write = || -> windows_registry::Result<()> {
            let key = windows_registry::CURRENT_USER.create(ENTRY)?;
            let app = program.display();
            key.set_string("DisplayName", "Suzu Music")?;
            key.set_string("DisplayVersion", env!("CARGO_PKG_VERSION"))?;
            key.set_string("DisplayIcon", app.to_string())?;
            key.set_string("Publisher", "Cavinato")?;
            key.set_string("InstallLocation", program.parent().unwrap_or(program).display().to_string())?;
            key.set_string("UninstallString", format!("\"{app}\" {UNINSTALL}"))?;
            key.set_string("QuietUninstallString", format!("\"{app}\" {UNINSTALL} {QUIET}"))?;
            key.set_u32("EstimatedSize", std::fs::metadata(program).map_or(0, |m| (m.len() / 1024) as u32))?;
            key.set_u32("NoModify", 1)?;
            key.set_u32("NoRepair", 1)
        };
        write().map_err(|e| format!("Windows refused to list the app: {}", e.message()))
    }

    pub fn unregister() {
        for folder in [&FOLDERID_Programs, &FOLDERID_Desktop] {
            if let Some(folder) = known_folder(folder) {
                let _ = std::fs::remove_file(folder.join(LINK));
            }
        }
        let _ = windows_registry::CURRENT_USER.remove_tree(ENTRY);
    }

    /// Deletes the copy in the temporary folder a few seconds after this program ends.
    pub fn delete_later(program: &Path) {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        debug_assert!(program.extension() == Path::new(PROGRAM).extension());
        // Keeps trying for as long as the window with the goodbye stays open.
        let _ = std::process::Command::new("cmd").creation_flags(CREATE_NO_WINDOW)
            .raw_arg(format!("/c for /l %i in (1,1,300) do @if exist \"{0}\" (ping -n 3 127.0.0.1 >nul & del \"{0}\" 2>nul)", program.display()))
            .spawn();
    }
}

#[cfg(not(windows))]
mod system {
    use std::path::Path;

    pub fn has_desktop_shortcut() -> bool { false }
    pub fn shortcuts(_: &Path, _: bool) -> Result<(), String> { Ok(()) }
    pub fn register(_: &Path) -> Result<(), String> { Ok(()) }
    pub fn unregister() {}
    pub fn delete_later(_: &Path) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_or_the_argument_decides() {
        let read = |program: &str, args: &[&str]| read_mode(program, &args.iter().map(ToString::to_string).collect::<Vec<_>>());
        assert_eq!(read("suzu-music.exe", &["--tray"]), None);
        assert_eq!(read("suzu-music-setup.exe", &[]), Some(Mode::Install));
        assert_eq!(read("Suzu-Music-Setup (1).exe", &[]), Some(Mode::Install));
        assert_eq!((read("suzu-music-setup.exe", &["--update"]), read("suzu-music.exe", &["--update"])), (Some(Mode::Update), None));
        assert_eq!(read("suzu-music.exe", &["--uninstall"]), Some(Mode::Uninstall { quiet: false }));
        assert_eq!(read("suzu-music.exe", &["--uninstall", "--quiet"]), Some(Mode::Uninstall { quiet: true }));
    }

    #[test]
    fn copies_and_replaces_the_previous_version() {
        let folder = std::env::temp_dir().join(format!("suzu-installer-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let (own, fresh, program) = (folder.join("own"), folder.join("fresh"), folder.join("program"));
        fs::write(&own, vec![7; 2_500_000]).unwrap();
        fs::write(&program, "old").unwrap();
        let last = std::cell::Cell::new(0.0);
        copy(&own, &fresh, |part| last.set(part)).unwrap();
        replace(&fresh, &program).unwrap();
        assert_eq!((last.get(), fs::read(&program).unwrap().len(), fresh.exists()), (1.0, 2_500_000, false));
    }
}
