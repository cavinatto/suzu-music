//! The keyboard's play and next keys, and the song on Windows' own media panel. They work with
//! the window hidden or minimized.

#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum Key { Play, Pause, Next, Previous }

/// What the panel shows.
#[derive(Clone, Default, PartialEq)]
pub struct Playing {
    pub name: String,
    pub artist: String,
    pub cover: String,
    pub playing: bool,
}

pub use system::Media;

#[cfg(windows)]
mod system {
    use windows::{
        Foundation::{TypedEventHandler, Uri},
        Media::{
            MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls, SystemMediaTransportControlsButton as Button,
            SystemMediaTransportControlsButtonPressedEventArgs as Pressed,
        },
        Storage::Streams::RandomAccessStreamReference,
        Win32::{
            System::WinRT::ISystemMediaTransportControlsInterop,
            UI::WindowsAndMessaging::{CreateWindowExW, WINDOW_EX_STYLE, WS_POPUP},
        },
        core::{Ref, Result, factory, w},
    };

    use super::{Key, Playing};

    pub struct Media {
        controls: SystemMediaTransportControls,
        shown: Option<Playing>,
    }

    impl Media {
        pub fn new(press: impl Fn(Key) + Send + 'static) -> Result<Self> {
            // The app's window goes away when it hides, so the keys get one of their own, never shown.
            // SAFETY: plain calls, on the thread that runs the event loop. The window lives as long as the app.
            let controls: SystemMediaTransportControls = unsafe {
                let window = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!("Suzu Music"), WS_POPUP, 0, 0, 0, 0, None, None, None, None)?;
                factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>()?.GetForWindow(window)?
            };
            controls.SetIsPlayEnabled(true)?;
            controls.SetIsPauseEnabled(true)?;
            controls.SetIsNextEnabled(true)?;
            controls.SetIsPreviousEnabled(true)?;
            controls.SetIsEnabled(false)?;
            controls.ButtonPressed(&TypedEventHandler::new(move |_, pressed: Ref<Pressed>| {
                if let Some(pressed) = &*pressed {
                    match pressed.Button()? {
                        Button::Play => press(Key::Play),
                        Button::Pause => press(Key::Pause),
                        Button::Next => press(Key::Next),
                        Button::Previous => press(Key::Previous),
                        _ => {}
                    }
                }
                Ok(())
            }))?;
            Ok(Self { controls, shown: None })
        }

        /// `None` when there is no song, so the keys go to other apps.
        pub fn show(&mut self, now: Option<Playing>) {
            if now != self.shown {
                let _ = self.change(now.as_ref());
                self.shown = now;
            }
        }

        fn change(&self, now: Option<&Playing>) -> Result<()> {
            let Some(now) = now else { return self.controls.SetIsEnabled(false) };
            self.controls.SetIsEnabled(true)?;
            self.controls.SetPlaybackStatus(if now.playing { MediaPlaybackStatus::Playing } else { MediaPlaybackStatus::Paused })?;
            let song = |p: &Playing| (p.name.clone(), p.artist.clone(), p.cover.clone());
            if self.shown.as_ref().map(song) == Some(song(now)) {
                return Ok(());
            }
            let panel = self.controls.DisplayUpdater()?;
            panel.ClearAll()?;
            panel.SetType(MediaPlaybackType::Music)?;
            let texts = panel.MusicProperties()?;
            texts.SetTitle(&now.name.as_str().into())?;
            texts.SetArtist(&now.artist.as_str().into())?;
            // Without a cover, the panel still has the texts.
            if let Ok(cover) = Uri::CreateUri(&now.cover.as_str().into()).and_then(|uri| RandomAccessStreamReference::CreateFromUri(&uri)) {
                let _ = panel.SetThumbnail(&cover);
            }
            panel.Update()
        }
    }
}

#[cfg(not(windows))]
mod system {
    use super::{Key, Playing};

    pub struct Media;

    impl Media {
        pub fn new(_: impl Fn(Key) + Send + 'static) -> Result<Self, ()> { Ok(Self) }
        pub fn show(&mut self, _: Option<Playing>) {}
    }
}
