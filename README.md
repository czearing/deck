<h1 align="center">
  <img src="assets/deck.png" width="104" height="104" alt=""><br>
  Deck
</h1>

<div align="center">

A home screen for Steam and retro games, built for handhelds.

**Download** &nbsp; [Windows] &nbsp;·&nbsp; [macOS] &nbsp;·&nbsp; [All releases]

</div>

[Windows]: https://github.com/czearing/deck/releases/latest/download/Deck-windows.zip
[macOS]: https://github.com/czearing/deck/releases/latest/download/Deck-macos.zip
[All releases]: https://github.com/czearing/deck/releases

![Deck Home with Ember Peak selected, recently played games, and recommendations from a sample library](screenshots/home.webp)

## Install

**Windows** — Extract `Deck-windows.zip` to its own folder, such as `C:\Deck`, and run `deck.exe`.
Choose **Power → Start with this device** to open Deck at sign-in.

**macOS (Apple silicon)** — Unzip `Deck-macos.zip` and drag `Deck.app` into **Applications**.

<details>
<summary>Startup and updates</summary>

Windows may flag the unsigned executable. The Mac app is not notarized.

On Windows, `deck boot shell` opens Deck instead of the desktop. `deck boot off` restores the desktop and turns off
launch at sign-in.

Release builds update automatically when Home is idle, never mid-game. Choose **Power → Restart Deck to update**
to apply a pending update. If the new build fails to start, Deck restores the previous one.

</details>

## Add your games

**Steam** — Deck reads your Steam library without an extra account or server. Switch back to Deck and the game pauses,
even if you started it in Steam. Resume or quit from Deck, or set **More → Behind Deck** to **keeps running** for online games.

**Hide what you don't play** — **More → Hide from Deck** takes a game out of every list. Hidden games are in
**Sort and filter → Where → Hidden**, where the same menu brings them back.

**Retro** — Put unzipped games in `%USERPROFILE%\Games` on Windows or `~/Games` on Mac. Deck downloads each system's
emulator on first play and saves your place every minute and whenever you pause.

<details>
<summary>Supported systems and library settings</summary>

Deck plays Atari 2600, Game Boy, Game Boy Color, Game Boy Advance, Genesis, NES, PC Engine (TurboGrafx-16), and SNES games.

Create either file in `%LOCALAPPDATA%\Deck` on Windows or `~/Library/Application Support/Deck` on Mac, one path per line:

- `games.txt` replaces the default `Games` folder with your own folders.
- `sources.txt` lists drives or network shares, such as `\\server\games`, to download games from.

Choose **Power → Look for new games** to rescan. Deck fills in descriptions, ratings, and reviews from Steam and
Backloggd as you browse, and works through the rest while plugged in. Run `deck fetch` to look up the whole library in one pass.

</details>

## Controls

| Action | Controller | Keyboard |
| --- | --- | --- |
| Open / back | A / B | `Enter` / `Esc` |
| Switch tabs | LB / RB | `[` / `]` |
| Search | X | `/` |
| Sort and filter | Y | `Tab` |
| Favorite | Menu | `F` |
| Power menu | View | `P` |

In retro games, press **View + Menu** (`Esc`) to pause and access five save slots. Hold **RT** (`Tab`) to fast-forward.

## Build from source

```sh
cargo build --release --locked
```

Run `target/release/deck` (`deck.exe` on Windows). Use `--window` for windowed mode. Local builds don't auto-update.

<details>
<summary>Packaging and catalog tools</summary>

```sh
# Package target/release/Deck.app on macOS
gh release download data --pattern known.db --dir dist
bash tools/macos.sh

# Cross-compile for Windows with cargo-zigbuild
cargo zigbuild --release --locked --target x86_64-pc-windows-gnu

# Build a catalog from prepared .dat files (nes.dat, snes.dat, ...)
target/release/deck known /path/to/dat
target/release/deck pack dist/known.db
```

</details>

`known.db` identifies 29,333 retro releases offline. Adapted from
[libretro-database](https://github.com/libretro/libretro-database) under [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/).
