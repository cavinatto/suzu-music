//! Opening with Windows, through the user's own Run key.

/// Tells the app to open only the icon near the clock.
pub const IN_TRAY: &str = "--tray";

/// 0 does not open, 1 opens the window and 2 only the icon near the clock.
#[cfg(windows)]
pub fn read(name: &str) -> i32 {
    match windows_registry::CURRENT_USER.open(RUN).and_then(|k| k.get_string(name)) {
        Ok(command) => 1 + i32::from(command.ends_with(IN_TRAY)),
        Err(_) => 0,
    }
}

#[cfg(windows)]
pub fn write(name: &str, mode: i32, app: &std::path::Path) -> Result<(), String> {
    let key = windows_registry::CURRENT_USER.create(RUN).map_err(|e| e.to_string())?;
    if mode == 0 {
        return if read(name) == 0 { Ok(()) } else { key.remove_value(name).map_err(|e| e.to_string()) };
    }
    let command = format!("\"{}\"{}", app.display(), if mode == 2 { format!(" {IN_TRAY}") } else { String::new() });
    key.set_string(name, command).map_err(|e| e.to_string())
}

#[cfg(windows)]
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

#[cfg(not(windows))]
pub fn read(_: &str) -> i32 { 0 }

#[cfg(not(windows))]
pub fn write(_: &str, _: i32, _: &std::path::Path) -> Result<(), String> { Ok(()) }
