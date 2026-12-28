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

**One game, every version** — languages, revisions, translations and hacks show up as one game,
even under another title.
**Versions** on its page picks which one to play, and Deck remembers.

**Sounds** — soft ticks as you move around. **Power → Turn sounds off** silences them.

**Retro** — Put games in `%USERPROFILE%\Games` on Windows or `~/Games` on Mac.
Deck plays most systems up to the PlayStation by itself, with nothing to install: it downloads the small libretro core a system needs the first time.
**View + Menu** (or Esc) pauses, with save states, fast forward and picture settings. **View + RT** fast forwards. Your place is
kept every minute and when you leave. PlayStation, Sega CD and other disc systems may need a BIOS from your own console: put it in the `bios` folder of Deck's data folder.
Newer systems play in any emulators you install. Deck finds them, starts each game full screen, and pauses, resumes, and quits it like any other game.
**More → Play with…** switches emulator, and Deck remembers it for that system. With none installed, Deck shows where to get one.

**PC games and ports** — Recompilations, fan ports, itch.io games, anything with its own program. Put each game's folder in
`Games`, or a shortcut to it if it lives elsewhere. Deck picks the right program, starts it directly and
pauses, resumes and quits it. A port gets the details of the game it's based on: Ship of Harkinian shows up as Ocarina of Time.
If one is matched wrongly, rename its folder to the game's title. With a server, its saves are synced too.

**Your server** — go on from where you left off on any device, and download games from your own collection. Choose
**Power → Your server**, type its address, then scan the code with your phone and sign in there. Deck fetches the newest
save before a game starts, and sends yours while you play and when you close it. Without the server you play as usual, and saves go up once it's back.
What you last played is the same everywhere too. If a game was saved in two places, also before you connected, Deck asks which to use. The last few replaced saves stay in the `saves` folder of Deck's data folder.
The server's games show up in your library, and take no space until you download them. Ones with a cloud play right away on the server, inside Deck and with the same save: **View + Menu** leaves. **Download** one to play it on the device instead. Without internet, Deck shows only what's on the device. Any server that answers
[a few simple requests](docs/server.md) works.

**Put a game on your server** — for games that are a whole folder, such as a recompilation or a DRM-free PC game. Only the
server's admins can, and it never replaces a game.

```
deck add "My Game" --to Switch --run recomp/game.exe
```

`--to` is any folder on the server and `--run` is the file that starts the game. The folder goes up as it is, whatever is in it,
and other devices download all of it. If it stops halfway, run it again to go on. `--saves <folder>` says where the game keeps
its saves, if Deck doesn't find them by itself. What starts a game is kept in a `deck.txt` in its folder, as
`run = recomp/game.exe`, so you can also copy a folder to the server yourself and write that.

**Saves** — With a server connected, these are synced:

- **PC games, ports and other programs.** The first time you close one, Deck finds the folder it saved in and tells you.
- **Emulators.** Cartridge saves, and the memory cards and save folders of DuckStation, PCSX2, PPSSPP, Dolphin, Cemu and RPCS3.
  Switch and 3DS emulators have a folder for each game, which Deck finds after you've played it.

If Deck didn't find a game's saves, or found the wrong ones, choose **More → Saves…** on its page and pick the folder.
That's also where to turn syncing off for a game. Steam syncs its own games. Saves a game keeps in the Windows registry
can't be synced, and neither can folders over 64 MB.

Single files are synced for NES, SNES, Nintendo 64, Game Boy, DS, Virtual Boy, Master System, Game Gear, Genesis, 32X, PlayStation,
TurboGrafx-16 and WonderSwan in Deck's own player and RetroArch, and for the cartridges mGBA, melonDS, SameBoy, bsnes, Snes9x, Mesen and FCEUX play.

In Deck's own player, the exact place you left a game goes with its save, so you go on right there. Save states you make
yourself stay on this device.

<details>
<summary>Supported systems and library settings</summary>

- **Nintendo** — NES, Famicom Disk System, SNES, Nintendo 64, GameCube, Wii, Wii U, Switch, Switch 2, Game Boy, Game Boy Color, Game Boy Advance, DS, 3DS, Virtual Boy, Pokémon Mini
- **Sony** — PlayStation, PlayStation 2, PlayStation 3, PSP
- **Microsoft** — Xbox, Xbox 360
- **Sega** — SG-1000, Master System, Game Gear, Genesis, Sega CD, 32X, Saturn, Dreamcast
- **Atari** — 2600, 5200, 7800, 8-bit, ST, Jaguar, Lynx
- **NEC** — TurboGrafx-16 and CD, SuperGrafx, PC-FX, PC-88, PC-98
- **Computers** — PC, Commodore 64, Amiga, ZX Spectrum, Amstrad CPC, MSX, X68000, DOS
- **Others** — Arcade, Neo Geo, Neo Geo CD, Neo Geo Pocket, WonderSwan, 3DO, CD-i, ColecoVision, Intellivision, Vectrex, Supervision

Deck knows how to start [these emulators](assets/emulators.txt). Any other one works too: put it in an `Emulators` folder
in your home folder and pick it with **Play with…**, or add it to `emulators.txt` to have it start full screen.

Disc games, zipped games, and arcade games go in a folder named after their system, such as `Games\PS2` or `Games\Arcade`. Some emulators need a BIOS from your own console.

Home lists the platforms you have games for, newest first. Steam and other PC games are one platform. Each game's page shows similar games from your library under **More like this**.

Add as many folders as you like in **Power → Game folders**: other drives, SD cards, network shares. Each holds games to play,
or games to download to this device first. PC games are only read from folders to play from.

Create any of these files in `%LOCALAPPDATA%\Deck` on Windows or `~/Library/Application Support/Deck` on Mac:

- `emulators.txt` adds emulators or changes how they start, in the format of [Deck's own list](assets/emulators.txt).
  A `saves` line there has Deck sync an emulator's saves.
- `ports.txt` names the game a port or program is, in the format of [Deck's own list](assets/ports.txt).

On Windows, a game started from Deck that opens in a resizable window is made to fill the screen after a few seconds.

Choose **Power → Look for new games** to rescan. Deck downloads the LaunchBox Games Database (about 110 MB, checked
monthly) and describes every retro and PC game from it at once, offline. Steam games are described from Steam, and reviews come from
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

While typing, X deletes (hold it to keep going), Y is the wide key on the left (a space, or `.com`), Menu is done and LT
changes the letters where there are more. By touch, slide to another key to correct a letter before letting go.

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

Console pictures are free photos from Wikimedia Commons, most of them by Evan-Amos. Sources and licences are in [CREDITS.txt](assets/systems/CREDITS.txt).

Retro descriptions, ratings, and missing covers come from the [LaunchBox Games Database](https://gamesdb.launchbox-app.com).
