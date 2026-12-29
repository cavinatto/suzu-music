<a id="readme-top"></a>

<p align="center">
  <img src="images/banner.png" alt="Suzu Music, a light, quiet player for your Spotify playlists">
</p>

<p align="center">
  <a href="https://github.com/cavinatto/suzu-music/releases/latest"><img src="images/download.png" alt="Download for Windows 11" width="260"></a>
</p>

<p align="center">
  <a href="https://cavinatto.github.io/suzu-music/"><strong>Website</strong></a> ·
  <a href="#performance">Performance</a> ·
  <a href="#your-garden">Your garden</a> ·
  <a href="#features">Features</a> ·
  <a href="#installing">Installing</a> ·
  <a href="#help">Help</a> ·
  <a href="#privacy">Privacy</a> ·
  <a href="#notice">Notice</a>
</p>

*Suzu* is the small round bell of Japanese shrines. The flower is the higanbana, the red spider
lily. Suzu Music is a small app written in Rust, and the sound comes from
[Soloist](https://developer.spotify.com/documentation/soloist), Spotify's own player for other apps.

![Home page](images/home.png)

<p align="center"><img src="images/divider.png" alt=""></p>

## Performance

**Light on purpose.** That came first, before any feature. There is no browser inside, it does not need the
graphics card, and the whole app is a single 24 MB file.

| While music plays | Suzu Music | Soloist |
|---|---|---|
| Memory | 35 MB | 33 MB |
| Processor | 0.04% | 0.07% |

<sub>Averages over 2 minutes of use on Windows 11 with an Intel Core i7-13620H, version 0.2.0,
December 29, 2026. Memory is counted the way Task Manager does. At most, the app used 41 MB and 0.51%.</sub>

<p align="center"><img src="images/divider.png" alt=""></p>

## Your garden

Each month is a flower, and each day with music opens it a little more.

![Your garden](images/garden.png)

<p align="center"><img src="images/divider.png" alt=""></p>

## Features

- **Library** that opens on the click, because your playlists stay on your computer. Your saved albums and
  the artists you follow are there too.
- **Search** for songs, artists, albums and playlists, and inside any list you open.
- **Queue** that shows what plays next.
- **Home** made from your own songs, different every day.
- **Lyrics** that follow the song, also in [full screen](images/lyrics.png).
- **Taskbar buttons** to pause and skip without opening the window.
- **Equalizer**, media keys, other devices and keyboard shortcuts.

### What it does not have

- **Daily Mix, Discover Weekly and friends' activity.** Spotify does not offer them to new apps.
- **Every song list of other people's playlists.** Spotify may keep the list from other apps. The playlist
  still plays whole.
- **Offline listening.**

<sub>The pictures use made-up songs and artists.</sub>

<p align="center"><img src="images/divider.png" alt=""></p>

## Installing

**You need Windows 11 and Spotify Premium.**

1. Download `suzu-music-setup.exe` from the
   [latest version](https://github.com/cavinatto/suzu-music/releases/latest) and open it.
2. Windows may say it does not know the app, because the file is not signed. If you want to go on,
   choose **More info** and then **Run anyway**.
3. The first time, the app guides you through four short steps to connect your account.

<details>
<summary>The four steps</summary>

1. **Soloist** is downloaded straight from Spotify.
2. **Soloist key.** Create it on [Spotify's page](https://developer.spotify.com/dashboard/soloist)
   and copy it. It is like a password, so never share it.
3. **Pairing.** In the Spotify app, on the same network, play any song, open the list of devices
   and pick **Suzu Music**.
4. **Client ID.** Create an app in the [Spotify dashboard](https://developer.spotify.com/dashboard)
   with **Web API** ticked and `http://127.0.0.1:8989/login` under Redirect URIs, and copy its
   Client ID. The Client Secret is not used.

</details>

<p align="center"><img src="images/divider.png" alt=""></p>

## Help

- **"Spotify's limit was reached."** Spotify limits how much each developer account can ask. Wait
  the time shown. Music and stored playlists keep working.
- **Suzu Music is not in the list of devices.** Allow Soloist if Windows asks about the network, and
  use the same network on both.
- **Something else?** Tell me on the [issues page](https://github.com/cavinatto/suzu-music/issues).
  Never send your key or Client ID.

> This is an early version, and part of it was only tested with a simulated Spotify.

<p align="center"><img src="images/divider.png" alt=""></p>

## Privacy

No server of its own, no ads, no tracking.

- **On your computer:** the login, in the Windows vault, and your playlists and history, until you
  log out.
- **What leaves it:** the app talks to Spotify, to [LRCLIB](https://lrclib.net) for the lyrics (it
  gets the song's name, artist, album and length), and to GitHub to look for new versions, which
  you can turn off.

Questions about your data can go to the [issues page](https://github.com/cavinatto/suzu-music/issues).

<p align="center"><img src="images/divider.png" alt=""></p>

## Notice

Suzu Music is an independent project. It is not made, sponsored or endorsed by Spotify, which has
not reviewed or approved it and can cut its access. You use it with your own account and at your
own risk. It is free and comes with no warranty. Spotify is a trademark of Spotify AB.

The libraries it uses and their licenses are in [THIRD-PARTY.txt](THIRD-PARTY.txt).

<p align="center">
  <img src="images/quote.png" alt="秘すれば花なり. What is kept hidden is the flower. Zeami Motokiyo">
</p>

<p align="center"><a href="https://slint.dev"><img src="images/made-with-slint.png" alt="Made with Slint" width="70"></a></p>

<p align="center">Made by <a href="https://github.com/cavinatto">Cavinato</a> · <a href="#readme-top">Back to the menu ↑</a></p>
