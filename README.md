<p align="center">
  <img src="images/banner.png" alt="Suzu Music, a light, quiet player for your Spotify playlists">
</p>

<p align="center">
  <a href="https://github.com/cavinatto/suzu-music/releases/latest"><strong>Download for Windows 11</strong></a> ·
  <a href="#first-run">First run</a> ·
  <a href="#shortcuts">Shortcuts</a> ·
  <a href="#if-something-goes-wrong">Help</a> ·
  <a href="#privacy">Privacy</a>
</p>

*Suzu* is the small round bell of Japanese shrines. The flower is the higanbana, the red spider
lily. Suzu Music is a small app written in Rust, with no browser inside, and the sound comes from
[Soloist](https://developer.spotify.com/documentation/soloist), Spotify's own player for other apps.

**You need Windows 11 and Spotify Premium.**

![Home page](images/home.png)

## What it does

| Where | What you get |
|---|---|
| **Library** | Playlists and liked songs stay on your computer and open on the click. Search, sort, like, follow, and edit playlists by dragging. |
| **Home** | Shelves made from your own songs, different every day. |
| **Your&nbsp;garden** | Each month is a flower, and each day with music opens it a little more. |
| **Lyrics** | Follow the song, also in full screen. |
| **Sound** | Equalizer, and playing on your other devices. |
| **Windows** | Media keys, icon near the clock, opening with Windows, zoom and shortcuts. |

![Your garden](images/garden.png)

![Lyrics in full screen](images/lyrics.png)

The pictures use made-up songs and artists.

## Installing

1. Download `suzu-music-setup.exe` from the
   [latest version](https://github.com/cavinatto/suzu-music/releases/latest) and open it. It needs
   no administrator.
2. Windows may say it does not know the app, because the file is not signed. If you want to go on,
   choose **More info** and then **Run anyway**.

The app tells you when there is a new version. To remove it, use Windows' list of installed apps.
You choose whether your data goes too.

## First run

The app guides you through four steps, only once:

1. **Soloist.** It is downloaded straight from Spotify.
2. **Soloist key.** Create it on [Spotify's page](https://developer.spotify.com/dashboard/soloist)
   and copy it. It is like a password, so never share it.
3. **Pairing.** In the Spotify app, on the same network, play any song, open the list of devices
   and pick **Suzu Music**.
4. **Client ID.** Create an app in the [Spotify dashboard](https://developer.spotify.com/dashboard)
   with **Web API** ticked and `http://127.0.0.1:8989/login` under Redirect URIs, and copy its
   Client ID. The Client Secret is not used.

## Shortcuts

| Keys | What they do |
|---|---|
| `Space` | Play or pause |
| `Ctrl` + `←` / `→` | Previous or next song |
| `Ctrl` + `↑` / `↓` | Volume |
| `L` | Like the song |
| `Y` / `F11` | Lyrics / full screen lyrics |
| `Ctrl` + `F` | Search |
| `Ctrl` + `/` | The whole list |

## If something goes wrong

| What you see | What to do |
|---|---|
| "Spotify's limit was reached" | Spotify limits how much each developer account can ask, and opening many new pages in a row can reach it. Wait the time shown. Music and stored playlists keep working. |
| Suzu Music is not in the list of devices | Allow Soloist if Windows asks about the network, and use the same network on both. |
| Spotify refused the key | Create it with your Premium account. A Client ID or Client Secret does not work there. |
| Spotify refused the request | The account must be Premium and on your app's user list in the Spotify dashboard. |
| Something else | Tell me on the [issues page](https://github.com/cavinatto/suzu-music/issues). Never send your key or Client ID. |

This is a first version, and part of it was only tested with a simulated Spotify.

## Privacy

The app has no server of its own, no ads and no tracking. It talks to:

- **Spotify**, for the login, your library, the covers and the music.
- **[LRCLIB](https://lrclib.net)**, for the lyrics. It gets the song's name, artist, album and
  length, and nothing about your account.
- **GitHub**, to see whether there is a new version. You can turn this off in Settings.

The login stays in the Windows vault. Playlists and listening history stay in
`%LOCALAPPDATA%\suzu-music`, and logging out erases them. Questions about your data can go to the
[issues page](https://github.com/cavinatto/suzu-music/issues).

## Notice

Suzu Music is an independent project. It is not made, sponsored or endorsed by Spotify, which has
not reviewed or approved it and can cut its access. You use it with your own account and at your
own risk. It is free and comes with no warranty. Spotify is a trademark of Spotify AB.

The libraries it uses and their licenses are in [THIRD-PARTY.txt](THIRD-PARTY.txt).

<a href="https://slint.dev"><img src="images/made-with-slint.png" alt="Made with Slint" width="180"></a>

Made by [Cavinato](https://github.com/cavinatto).
