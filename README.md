# Suzu Music

A light Windows 11 app for listening to Spotify, with its own look. *Suzu* is the small round
bell of Japanese shrines.

**[Download the latest version](https://github.com/cavinatto/suzu-music/releases/latest)**

![Home page](images/home.png)

## What it does

- Opens your playlists and liked songs right away, because they stay on your computer.
- Searches, sorts, likes, follows, and edits playlists by dragging.
- Shows lyrics, also in full screen.
- Has an equalizer, media keys, shortcuts and zoom.
- Draws a home page from your own songs, different every day.
- Grows a garden: each month is a flower, and each day with music opens it a little more.

![Your garden](images/garden.png)

![Lyrics in full screen](images/lyrics.png)

The pictures use made-up songs and artists.

## What you need

- Windows 11
- Spotify Premium
- A free Spotify developer account, which you create with your own Spotify login

## Installing

1. Download `suzu-music-setup.exe` and open it. It needs no administrator.
2. Windows may say it does not know the app, because the file is not signed. If you want to go on,
   choose **More info** and then **Run anyway**.
3. The first run guides you through the rest: it downloads Soloist, Spotify's official player for
   other apps, and shows how to create your Soloist key and your Client ID.

To remove it, use Windows' list of installed apps. You choose whether your data goes too.

## Good to know

- This is a first version. Part of it was only tested with a simulated Spotify.
- Spotify limits how much each developer account can ask. If you open many new pages in a row,
  some of them may stop loading for a while. Music and stored playlists keep working.
- Spotify has not reviewed or approved this app, and it can cut the app's access. You use it with
  your own account and at your own risk.

## Privacy

There is no server of ours, no ads and no tracking. The app talks to:

- **Spotify**, for the login, your library, the covers and the music.
- **[LRCLIB](https://lrclib.net)**, for the lyrics. It gets the song's name, artist, album and
  length, and nothing about your account.
- **GitHub**, to see whether there is a new version. You can turn this off in Settings.

The login stays in the Windows vault. Playlists and listening history stay in
`%LOCALAPPDATA%\suzu-music`, and logging out erases them. Questions about your data can go to the
[issues page](https://github.com/cavinatto/suzu-music/issues).

## Notice

Suzu Music is an independent project. It is not made, sponsored or endorsed by Spotify. It is free
and comes with no warranty.

The libraries it uses and their licenses are in [THIRD-PARTY.txt](THIRD-PARTY.txt).

[![Made with Slint](images/made-with-slint.png)](https://slint.dev)

Made by [Cavinato](https://github.com/cavinatto).
