<a id="readme-top"></a>

<div align="center">

<p><img src="images/banner.png" width="100%" alt="Suzu Music, a light, quiet player for your Spotify playlists, with two of its screens under the moon and a red spider lily"></p>

<a href="https://github.com/cavinatto/suzu-music/releases/latest"><img src="images/download.png" width="230" alt="Download for Windows 11"></a>

Did Windows warn you? **[Here is why](#install)** · **[Website](https://cavinatto.github.io/suzu-music/)**

<img src="images/hero.png" width="100%" alt="NewJeans' artist page in Suzu Music, with Ditto in the player and its lyrics beside it, in Korean and in Latin letters">

<p><img src="images/captions.png" width="100%" alt="Lyrics that light up word by word; a flower a month, opened by your music; and light on purpose, one 25 MB file with no browser inside"></p>

**[Why Suzu](#why-suzu)** · **[Install](#install)** · **[Light](#light-on-purpose)** · **[Privacy](#privacy)** · **[Help](#help)** · **[Under the hood](#under-the-hood)**

</div>

## Why Suzu

A small, native Windows app for your Spotify Premium. *Suzu* is the small round bell of Japanese shrines, and the
flower is the higanbana, the red spider lily.

<details>
<summary><b>Lyrics</b>: word by word, and in your language</summary>
<br>

Each word lights up as it is sung, when somebody has timed the song. The others go line by line. Read them beside the
page or in full screen, scroll by hand, or click a line to jump to it.

Press **Translation** to read them in the language of your Windows, or in another one you pick in Settings.

Korean, Japanese and other alphabets can show each line in Latin letters too. If your headphones are late, move the
timing up to 3 seconds in Settings.

</details>
<details>
<summary><b>Your garden</b>: a flower for each month</summary>
<br>

Every day with music opens the flower of the month a little more. The page also keeps the artist and the song you
played most, your best day and how much you listened.

</details>
<details>
<summary><b>Home</b>: made from your own songs</summary>
<br>

Shortcuts to what you use, the songs on repeat, the last albums you heard, and shelves that change every day. Play
straight from a cover.

</details>
<details>
<summary><b>Library</b>: it opens on the click</summary>
<br>

Your playlists stay on your computer, so there is nothing to wait for. Pin, hide, rename and reorder them, and see
the albums you saved and the artists you follow.

</details>
<details>
<summary><b>Search</b>: everywhere, or inside a list</summary>
<br>

Look for songs, artists, albums and playlists, or for one song inside any list you open.

</details>
<details>
<summary><b>Player</b>: queue, devices and an equalizer</summary>
<br>

See what plays next, send the music to another device, and pause or skip from the taskbar, the media keys or the
keyboard. The equalizer is the one inside Soloist, Spotify's own player.

</details>
<details>
<summary><b>What it does not have</b></summary>
<br>

- **Daily Mix, Discover Weekly and friends' activity.** Spotify does not offer them to new apps.
- **The songs of some playlists made by others.** Spotify may keep the list from other apps. The playlist still
  plays whole.
- **Offline listening.**

</details>

<img src="images/lyrics.png" width="100%" alt="The lyrics of Ditto in full screen, lit up word by word, in Korean and in Latin letters">

<img src="images/shots.png" width="100%" alt="An album page, in the colour of its cover, and the garden, with the flower of November in front of the moon">

## Install

**You need Windows 11 and Spotify Premium.**

1. Download `suzu-music-setup.exe` from the
   [latest release](https://github.com/cavinatto/suzu-music/releases/latest) and open it. It needs no administrator.
2. The installer also downloads Soloist, Spotify's own player, straight from Spotify. Then three short steps connect
   your account. The app opens each page and notices what you copy.

From version 0.4.0 on, the app installs the next ones with one click.

<details>
<summary><b>The three steps</b></summary>
<br>

1. **Key.** On [Spotify's page](https://developer.spotify.com/dashboard/soloist), press **Generate API Key** and then
   **Copy**. It is like a password, so never share it.
2. **Client ID.** [Create an app](https://developer.spotify.com/dashboard/create) with any name and description. Under
   Redirect URI, paste `http://127.0.0.1:8989/login` and press **Add**. Read the terms, tick the box if you agree and
   press **Save**. Then copy the Client ID and say yes when Spotify asks. The Client Secret is not used.
3. **Pairing.** In the Spotify app, on the same network, play any song, open the list of devices and pick
   **Suzu Music**.

</details>

> [!NOTE]
> The file is not signed, so Windows may say it does not know the app. If you want to go on, choose **More info** and
> then **Run anyway**. Each release shows the SHA-256 of its file, under **Check the file**, and
> the code is all here.

> [!WARNING]
> Suzu Music is an independent project. Spotify has not reviewed or approved it, and can cut its access. You use it
> with your own account and at your own risk.

## Light on purpose

There is no browser inside, and it does not need the graphics card.

| While music plays | Suzu Music | Soloist |
|---|---|---|
| Memory | 35 MB | 33 MB |
| Processor | 0.04% | 0.07% |

<sub>Averages over 2 minutes on Windows 11 with an Intel Core i7-13620H, version 0.2.0, December 29, 2026. Memory is
counted the way Task Manager does. At most, the app used 41 MB and 0.51%.</sub>

## Privacy

No server of its own, no ads, no tracking.

- **On your computer:** the login, in the Windows vault, and your playlists and history, until you log out.
- **What leaves it:** the app talks to Spotify, to [Better Lyrics](https://betterlyrics.org) and
  [LRCLIB](https://lrclib.net) for the lyrics (they get the song's name, artist, album and length), and to GitHub to
  look for new versions, which you can turn off. If you turn on **Translation**, Google Translate gets the lines of
  the lyrics, or Better Lyrics when Google can't answer.

## Help

- **"Spotify's limit was reached."** Spotify limits how much each developer account can ask. Wait the time shown.
  Music and stored playlists keep working.
- **Suzu Music is not in the list of devices.** Allow Soloist if Windows asks about the network, and use the same
  network on both.
- **Something else?** Tell me on the [issues page](https://github.com/cavinatto/suzu-music/issues). Never send your
  key or Client ID.

This is an early version, and part of it was only tested with a simulated Spotify.

## Under the hood

The window is native code, written in Rust with [Slint](https://slint.dev). The sound comes from
[Soloist](https://developer.spotify.com/documentation/soloist), Spotify's official player for other apps.

<details>
<summary><b>How it works</b></summary>
<br>

```mermaid
flowchart LR
    api(["Spotify Web API"]) -->|playlists, search, likes| app["Suzu Music<br/>Rust"]
    words(["Better Lyrics, LRCLIB"]) -->|timed lyrics| app
    app <-->|WebSocket, on this computer only| solo["Soloist<br/>Spotify's player"]
    spotify(["Spotify"]) -->|music| solo
    solo --> out(["Your speakers"])
    app --> ui["Slint window<br/>drawn without the graphics card"]
```

Playlists are stored on the computer, and only what changed is asked for again. That keeps the app fast and away from
Spotify's limits. Soloist never comes with the app: it is downloaded from Spotify on the first run and replaced before
the 90 days of each version are over.

| Path | What it does |
|---|---|
| `ui/main.slint` | The whole window |
| `src/main.rs` | Connects the window to the rest |
| `src/soloist.rs`, `src/state.rs`, `src/setup.rs` | Download Soloist, start it and follow what is playing |
| `src/api.rs`, `src/library.rs` | Login, Web API, playlists, likes and search |
| `src/lyrics.rs`, `src/romanize.rs`, `src/translate.rs` | Lyrics, in Latin letters and translated |
| `src/covers.rs`, `src/shelves.rs`, `src/garden.rs` | Covers, the home page and the garden |
| `src/media.rs`, `src/taskbar.rs` | Media keys and the taskbar buttons |
| `src/installer.rs`, `src/update.rs` | Installer and updates |
| `examples/simulator` | A pretend Soloist and Web API, also used by the tests |

</details>

<details>
<summary><b>Building from source</b></summary>
<br>

You need Windows 11 and [Rust](https://rustup.rs), with Microsoft's C++ tools.

```powershell
cargo run --release
```

```powershell
cargo test
```

To work without a Spotify account, use the simulator, in two windows:

```powershell
cargo run --example simulator
```

```powershell
cargo run -- --simulated
```

The app is its own installer: a copy whose name contains `setup` opens the install window. `tools\release.bat` runs the
tests and leaves that file in `dist`.

</details>

## Contributing

You do not need to write code to help. [Report a problem](https://github.com/cavinatto/suzu-music/issues/new?template=problem.yml),
[suggest an idea](https://github.com/cavinatto/suzu-music/issues/new?template=idea.yml) or add missing lyrics to
[LRCLIB](https://lrclib.net). To change the code, start with the [guide](CONTRIBUTING.md).

## License

Suzu Music is free software under the [GNU General Public License, version 3](LICENSE), and comes with no warranty. It
uses [Slint](https://slint.dev) under its GPL-3.0 option. The other libraries and their licenses are in
[THIRD-PARTY.txt](THIRD-PARTY.txt).

Lyrics come from [Better Lyrics](https://betterlyrics.org) and [LRCLIB](https://lrclib.net). Thanks to both. The
letters are [Figtree](https://github.com/erikdkennedy/figtree). The covers, photos and lyrics in the pictures belong to
their owners.

<div align="center">

<p><img src="images/quote.png" width="100%" alt="秘すれば花なり. What is kept hidden is the flower. Zeami Motokiyo"></p>

<a href="https://slint.dev"><img src="images/made-with-slint.png" alt="Made with Slint" width="70"></a>

<sub>Not made, sponsored or endorsed by Spotify. Spotify is a trademark of Spotify AB.</sub>

Made by [Cavinato](https://github.com/cavinatto) · [Back to the top ↑](#readme-top)

</div>
