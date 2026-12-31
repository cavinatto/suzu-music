//! Previous, play and next under the window's preview on the taskbar.

use slint::winit_030::winit::{raw_window_handle::{HasWindowHandle, RawWindowHandle}, window::Window};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx},
        UI::{
            Shell::{
                DefSubclassProc, ITaskbarList3, RemoveWindowSubclass, SetWindowSubclass, THB_FLAGS, THB_ICON, THB_TOOLTIP,
                THBF_DISABLED, THBF_ENABLED, THBN_CLICKED, THUMBBUTTON, TaskbarList,
            },
            WindowsAndMessaging::{CreateIcon, GetSystemMetrics, HICON, RegisterWindowMessageW, SM_CXSMICON, WM_COMMAND, WM_NCACTIVATE, WM_NCDESTROY},
        },
    },
    core::{Error, Result, w},
};

use std::cell::Cell;

use crate::media::Key;

const PREVIOUS: u32 = 1;
const TOGGLE: u32 = 2;
const NEXT: u32 = 3;

pub struct Taskbar {
    list: ITaskbarList3,
    previous: HICON,
    play: HICON,
    pause: HICON,
    next: HICON,
    /// What Windows sends when the button on the taskbar is ready, also after Explorer restarts.
    created: u32,
    press: Box<dyn Fn(Key)>,
    window: Cell<HWND>,
    /// Whether it is playing. `None` when there is no song.
    playing: Cell<Option<bool>>,
}

impl Taskbar {
    /// Lives as long as the app, because the windows keep its address.
    pub fn new(press: impl Fn(Key) + 'static) -> Result<&'static Self> {
        // SAFETY: plain calls, on the thread that runs the event loop.
        let (list, created) = unsafe {
            // The same kind the window asks for later, when it is created.
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            let list: ITaskbarList3 = CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER)?;
            list.HrInit()?;
            (list, RegisterWindowMessageW(w!("TaskbarButtonCreated")))
        };
        Ok(Box::leak(Box::new(Self {
            list,
            previous: icon("M19 5v14L9 12zM5 5h3v14H5z")?,
            play: icon("M8 5v14l11-7z")?,
            pause: icon("M7 5h4v14H7zM13 5h4v14h-4z")?,
            next: icon("M5 5v14l10-7zM16 5h3v14h-3z")?,
            created,
            press: Box::new(press),
            window: Cell::default(),
            playing: Cell::new(None),
        })))
    }

    /// Called on every event of the window, because it does not exist yet when the app starts.
    pub fn attach(&'static self, window: &Window) {
        let Ok(RawWindowHandle::Win32(handle)) = window.window_handle().map(|h| h.as_raw()) else { return };
        let window = HWND(handle.hwnd.get() as _);
        if window == self.window.get() {
            return;
        }
        // SAFETY: the window belongs to this thread, and `self` is never freed.
        if unsafe { SetWindowSubclass(window, Some(listen), 1, self as *const Self as usize) }.as_bool() {
            self.window.set(window);
            self.add();
        }
    }

    pub fn show(&self, playing: Option<bool>) {
        if self.playing.replace(playing) != playing && !self.window.get().is_invalid() {
            // SAFETY: a plain call. It fails, without harm, while the taskbar has no button for the window.
            let _ = unsafe { self.list.ThumbBarUpdateButtons(self.window.get(), &self.buttons()) };
        }
    }

    /// Fails, without harm, if the taskbar's button is not ready yet or already has these.
    fn add(&self) {
        // SAFETY: a plain call.
        let _ = unsafe { self.list.ThumbBarAddButtons(self.window.get(), &self.buttons()) };
    }

    fn buttons(&self) -> [THUMBBUTTON; 3] {
        let playing = self.playing.get();
        let button = |id, icon, tip: &str| {
            let mut b = THUMBBUTTON {
                dwMask: THB_ICON | THB_TOOLTIP | THB_FLAGS,
                iId: id,
                hIcon: icon,
                dwFlags: if playing.is_some() { THBF_ENABLED } else { THBF_DISABLED },
                ..Default::default()
            };
            for (to, from) in b.szTip.iter_mut().zip(tip.encode_utf16()) {
                *to = from;
            }
            b
        };
        let toggle = if playing == Some(true) { button(TOGGLE, self.pause, "Pause") } else { button(TOGGLE, self.play, "Play") };
        [button(PREVIOUS, self.previous, "Previous song"), toggle, button(NEXT, self.next, "Next song")]
    }
}

/// Reads the window's messages before winit, which does not pass these on.
unsafe extern "system" fn listen(window: HWND, message: u32, w: WPARAM, l: LPARAM, id: usize, bar: usize) -> LRESULT {
    // SAFETY: `attach` gave the address of a `Taskbar` that is never freed.
    let bar = unsafe { &*(bar as *const Taskbar) };
    if message == bar.created {
        bar.add();
    } else if message == WM_COMMAND && (w.0 >> 16) as u32 & 0xFFFF == THBN_CLICKED {
        match w.0 as u32 & 0xFFFF {
            PREVIOUS => (bar.press)(Key::Previous),
            TOGGLE => (bar.press)(if bar.playing.get() == Some(true) { Key::Pause } else { Key::Play }),
            NEXT => (bar.press)(Key::Next),
            _ => {}
        }
        return LRESULT(0);
    } else if message == WM_NCDESTROY {
        bar.window.set(HWND::default());
        // SAFETY: the same window and function given to `SetWindowSubclass`.
        let _ = unsafe { RemoveWindowSubclass(window, Some(listen), id) };
    }
    // In full screen, Windows drew its old title bar over the lyrics when the focus changed. -1 asks it not to.
    let l = if message == WM_NCACTIVATE { LPARAM(-1) } else { l };
    // SAFETY: passes on what came.
    unsafe { DefSubclassProc(window, message, w, l) }
}

/// Gold, which shows on both the dark and the light taskbar.
fn icon(path: &str) -> Result<HICON> {
    // SAFETY: a plain call.
    let side = unsafe { GetSystemMetrics(SM_CXSMICON) };
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="4 4 16 16" width="{side}" height="{side}"><path fill="#D9A441" d="{path}"/></svg>"##
    );
    let picture = slint::Image::load_from_svg_data(svg.as_bytes()).ok().and_then(|i| i.to_rgba8()).ok_or_else(Error::empty)?;
    let (width, height) = (picture.width(), picture.height());
    let colours: Vec<u8> = picture.as_slice().iter().flat_map(|p| [p.b, p.g, p.r, p.a]).collect();
    // The transparency is in the colours. The mask only has to be there, and this is more than it needs.
    let mask = vec![0u8; colours.len()];
    // SAFETY: both lists hold at least the pixels of the size given.
    unsafe { CreateIcon(None, width as i32, height as i32, 1, 32, mask.as_ptr(), colours.as_ptr()) }
}

#[cfg(test)]
mod tests {
    #[test]
    fn draws_an_icon() {
        assert!(super::icon("M8 5v14l11-7z").is_ok());
    }
}
