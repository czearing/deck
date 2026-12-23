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

**One game, every version** — languages, revisions, translations and hacks with the same title show up as one game.
**Versions** on its page picks which one to play, and Deck remembers.

**Sounds** — soft ticks as you move around. **Power → Turn sounds off** silences them.

**Retro** — Put games in `%USERPROFILE%\Games` on Windows or `~/Games` on Mac, and install the emulators you like.
Deck finds them, starts each game full screen in the right one, and pauses, resumes, and quits it like any other game.
[RetroArch](https://www.retroarch.com/?page=platforms) alone covers most systems, and Deck adds the cores it needs.

<details>
<summary>Supported systems and library settings</summary>

| Systems | Emulators, in order of preference |
| --- | --- |
| NES, Famicom Disk System, SNES, Nintendo 64, Virtual Boy, Pokémon Mini | RetroArch |
| Master System, Game Gear, SG-1000, Genesis, Sega CD, 32X, Saturn | RetroArch |
| Atari 2600, 5200, 7800, 8-bit, ST, Jaguar, Lynx | RetroArch |
| TurboGrafx-16 and CD, SuperGrafx, PC-FX, PC-88, PC-98 | RetroArch |
| Arcade, Neo Geo CD, Neo Geo Pocket, WonderSwan, 3DO, CD-i, ColecoVision, Intellivision, Vectrex, Supervision | RetroArch |
| Commodore 64, Amiga, ZX Spectrum, Amstrad CPC, MSX, X68000, DOS | RetroArch |
| Game Boy, Game Boy Color, Game Boy Advance | RetroArch, mGBA |
| PlayStation | DuckStation, RetroArch |
| PlayStation 2 | PCSX2, RetroArch |
| PSP | PPSSPP, RetroArch |
| GameCube, Wii | Dolphin, RetroArch |
| Nintendo DS | melonDS, RetroArch |
| Nintendo 3DS | Azahar, RetroArch |
| Dreamcast | Flycast, RetroArch |
| Wii U | Cemu |
| Xbox | xemu |
| Xbox 360 | Xenia |
| PlayStation 3 | RPCS3 |
| Switch | Ryujinx |

Disc games, zipped games, and arcade games go in a folder named after their system, such as `Games\PS2` or `Games\Arcade`. Some emulators need a BIOS from your own console.

Create any of these files in `%LOCALAPPDATA%\Deck` on Windows or `~/Library/Application Support/Deck` on Mac:

- `emulators.txt` adds emulators or changes how they start, in the format of [`assets/emulators.txt`](assets/emulators.txt).
- `games.txt` replaces the default `Games` folder with your own folders, one per line.
- `sources.txt` lists drives or network shares, such as `\\server\games`, to download games from, one per line.

Choose **Power → Look for new games** to rescan. Deck downloads the LaunchBox Games Database (about 110 MB, checked
monthly) and describes every retro game from it at once, offline. Steam games are described from Steam, and reviews come from
Steam and Backloggd as you open games. Run `deck fetch` to do it all in one pass.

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

Retro descriptions, ratings, and missing covers come from the [LaunchBox Games Database](https://gamesdb.launchbox-app.com).
