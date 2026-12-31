# Contributing to Suzu Music

Thank you for helping. You do not need to write code: [reporting a problem](https://github.com/cavinatto/suzu-music/issues/new?template=problem.yml),
[suggesting an idea](https://github.com/cavinatto/suzu-music/issues/new?template=idea.yml) or adding missing lyrics to
[LRCLIB](https://lrclib.net) helps too.

Never paste your Soloist key, your Client ID or a password in an issue or in the code.

## Running it

You need Windows 11 and [Rust](https://rustup.rs), with Microsoft's C++ tools. You do not need a Spotify account: the
simulator has made-up songs. Start it in one window and the app in another:

```powershell
cargo run --example simulator
```

```powershell
cargo run -- --simulated
```

Run the tests before you send a change:

```powershell
cargo test
```

## Where things are

| Folder or file | What is there |
|---|---|
| `ui/main.slint` | The screens |
| `src/main.rs` | Joins the screens and the rest |
| `src/soloist.rs`, `src/state.rs` | Spotify's own player and what it is playing |
| `src/api.rs`, `src/library.rs` | Spotify's Web API, playlists, artists and albums |
| `src/lyrics.rs`, `src/romanize.rs` | Lyrics and Latin letters |
| `src/garden.rs`, `src/history.rs` | The garden and the songs you played |
| `examples/simulator` | The made-up Spotify |
| `docs` | The site |

## What fits

- **It stays light.** A change should not cost memory, processor or many more requests to Spotify.
- **It stays simple.** The smallest change that works is the best one.
- **Red** is only for the current song, progress, likes and selection. **Gold** is for what is on.
- The app, the code and the messages are in English.

For anything big, open an issue first, so you do not work for nothing.

## Sending a change

1. Fork the project and make a branch.
2. Change one thing at a time, and run `cargo test`.
3. Open a pull request that tells what changed and how you tested it. If the screen changed, add a picture.

By sending a change, you agree to share it under the [GPL-3.0](LICENSE), like the rest of the app.
