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
Turn on **Settings → Open when device starts** to open Deck at sign-in.

**macOS (Apple silicon)** — Unzip `Deck-macos.zip` and drag `Deck.app` into **Applications**.

<details>
<summary>Startup and updates</summary>

Windows may flag the unsigned executable. The Mac app is not notarized.

On Windows, `deck boot shell` opens Deck instead of the desktop. `deck boot off` restores the desktop and turns off
launch at sign-in.

Release builds update automatically when Home is idle, never mid-game. Choose **Restart Deck to update** in the menu
to apply a pending update. If the new build fails to start, Deck restores the previous one.

</details>

## Add your games

**Steam** — Deck reads your Steam library without an extra account or server. Switch back to Deck and the game pauses,
even if you started it in Steam. Resume or quit from Deck, or turn on **Advanced → Keep running in background** in its **⋯** menu for online games.

**One game, every version** — languages, revisions, translations and hacks show up as one game,
even under another title.
**Versions** on its page picks which one to play, and Deck remembers.

**Sounds** — soft ticks as you move around. **Settings → Sounds** silences them.

**Retro** — Put games in `%USERPROFILE%\Games` on Windows or `~/Games` on Mac.
Deck plays most systems up to the PlayStation and Nintendo DS by itself, with nothing to install: it downloads the small libretro core a system needs the first time.
**View + Menu** (or Esc) pauses, with save states, fast forward and picture settings. **View + RT** fast forwards. On the DS, touch the lower screen, or point with the right stick and press it. Your place is
kept every minute and when you leave. PlayStation, Sega CD and other disc systems may need a BIOS from your own console: put it in the `bios` folder of Deck's data folder.
Newer systems play in any emulators you install. Deck finds them, starts each game full screen, and pauses, resumes, and quits it like any other game.
**⋯ → Advanced → Emulator** switches emulator, and Deck remembers it for that system. With none installed, Deck shows where to get one.
On battery, Windows handhelds with a faster screen drop to 60 Hz while Deck plays a 60 Hz game, and go back when you leave it.
**Settings → Save battery in menus** draws Deck's own menus at about 60 Hz on battery too. It's off to begin with, as scrolling is less smooth.

**PC games and ports** — Recompilations, fan ports, itch.io games, anything with its own program. Put each game's folder in
`Games`, or a shortcut to it if it lives elsewhere. Deck picks the right program, starts it directly and
pauses, resumes and quits it. A port gets the details of the game it's based on: Ship of Harkinian shows up as Ocarina of Time.
If one is matched wrongly, rename its folder to the game's title. With a server, its saves are synced too.

**Your server** — go on from where you left off on any device, and download games from your own collection. Choose
**Settings → Server**, type its address, then scan the code with your phone and sign in there. Deck fetches the newest
save before a game starts, and sends yours while you play and when you close it. Without the server you play as usual, and saves go up once it's back.
What you last played is the same everywhere too. If a game was saved in two places, also before you connected, the newest is used. The last few replaced saves stay in the `saves` folder of Deck's data folder.
The server's games show up in your library, and take no space until you download them. Ones with a cloud play right away on the server, inside Deck and with the same save: **View + Menu** leaves. **Download** one to play it on the device instead. Without internet, Deck shows only what's on the device. Any server that answers
[a few simple requests](docs/server.md) works.

**Unsupported games** — Steam games that don't run on this device stay out of your library and suggestions. **Settings → Show
unsupported games** brings them back.

**Put a game on your server** — a Switch game with its updates, a recompilation, a DRM-free PC game, or all of a game's files
at once. Only the server's admins can.

```
deck add "My Game"
```

You can drag the folder into the terminal instead of typing it. Deck works out which game it is, what's the original and what's a
recompilation, and shows you before anything is sent. The server keeps them as `Original` and `Recomp` in one folder for the
game, and in Deck they're versions of one game that you download separately. Sending an update adds it to the game that's
there, and sending a newer recompilation replaces the old one. Only what changed is sent. If it stops halfway, run it again to
go on.

A save in the folder goes up too, if it's in `profile/save` or a folder called `saves` or the like. A Switch recompilation's save
becomes the one its emulators use as well. If your server has a different save of the game, the newest is used, and the other is kept in the `saves` folder.

Longshot plays from the original's `.nup` file, so send and download both. Deck shows it where that file is, and Longshot
builds itself again the first time you play it on another device.

**Updates** — when a game you downloaded changes on the server, its page gets an **Update** button, which fetches only what
changed. Your saves, and settings and mods you changed or added, stay as they are. Ryujinx and Eden are told about a Switch
game's updates and DLC when you play it, so there's nothing to install. Eden has to have been opened once before, and Ryujinx
can't use `.nsz` or `.xcz` files. That goes for games you put on the device yourself too, with updates and DLC anywhere in
the same game folder. They aren't listed as games or versions, and an update you picked in Ryujinx stays picked.

**Uninstall** — in a game's **⋯** menu. One you downloaded can be downloaded again. One you put on the device yourself goes to the
Recycle Bin (Trash on a Mac), and a PC game or port goes there with its whole folder.

**Saves** — With a server connected, these are synced. If only the server has a save the first time you play a game on a
device, Deck asks whether to use it:

- **PC games, ports and other programs.** The first time you close one, Deck finds the folder it saved in and tells you.
- **Emulators.** Cartridge saves, in the folder melonDS is set to if that's the one, and the memory cards and save folders of DuckStation, PCSX2, PPSSPP, Dolphin, Cemu and RPCS3.
  3DS emulators have a folder for each game, which Deck finds after you've played it.
- **Switch games.** Ryujinx, Eden and a recompilation of the game share one save, so you can go on in any of them, even
  one that never opened the game. Ryujinx itself has to have been opened once. A recompilation has to keep its saves the way a Switch does, in `profile/save`.

If Deck didn't find a game's saves, or found the wrong ones, choose **⋯ → Advanced → Save location** on its page and pick the folder.
That's also where to turn syncing off for a game. Steam syncs its own games. Saves a game keeps in the Windows registry
can't be synced, and neither can folders over 64 MB.

Deck's own player syncs every system it plays. RetroArch's saves are synced for NES, SNES, Nintendo 64, Game Boy, DS, Virtual Boy,
Master System, Game Gear, Genesis, 32X, PlayStation, TurboGrafx-16 and WonderSwan, and cartridge saves for mGBA, melonDS, SameBoy, bsnes, Snes9x, Mesen and FCEUX.

In Deck's own player, the exact place you left a game goes with its save, so you go on right there. The save
states you make yourself are synced too. A game always opens at the newest of them all.

<details>
<summary>Supported systems and library settings</summary>

- **Nintendo** — NES, Famicom Disk System, SNES, Nintendo 64, GameCube, Wii, Wii U, Switch, Switch 2, Game & Watch, Game Boy, Game Boy Color, Game Boy Advance, DS, 3DS, Virtual Boy, Pokémon Mini
- **Sony** — PlayStation, PlayStation 2, PlayStation 3, PSP
- **Microsoft** — Xbox, Xbox 360
- **Sega** — SG-1000, Master System, Game Gear, Genesis, Sega CD, 32X, Saturn, Dreamcast
- **Atari** — 2600, 5200, 7800, 8-bit, ST, Jaguar, Lynx
- **NEC** — TurboGrafx-16 and CD, SuperGrafx, PC-FX, PC-88, PC-98
- **Computers** — PC, Commodore 64, Amiga, ZX Spectrum, Amstrad CPC, MSX, X68000, DOS
- **Others** — Arcade, Neo Geo, Neo Geo CD, Neo Geo Pocket, WonderSwan, 3DO, CD-i, ColecoVision, Intellivision, Odyssey 2, Vectrex, Supervision

Deck knows how to start [these emulators](assets/emulators.txt). Any other one works too: put it in an `Emulators` folder
in your home folder and pick it with **Play with…**, or add it to `emulators.txt` to have it start full screen.

Disc games, zipped games, and arcade games go in a folder named after their system, such as `Games\PS2` or `Games\Arcade`. Some emulators need a BIOS from your own console.

Home lists the platforms you have games for, newest first. Steam and other PC games are one platform. Each game's page shows similar games from your library under **More like this**.

Add as many folders as you like in **Settings → Game folders**: other drives, SD cards, network shares. Each holds games to play,
or games to download to this device first. PC games are only read from folders to play from.

Create any of these files in `%LOCALAPPDATA%\Deck` on Windows or `~/Library/Application Support/Deck` on Mac:

- `emulators.txt` adds emulators or changes how they start, in the format of [Deck's own list](assets/emulators.txt).
  A `saves` line there has Deck sync an emulator's saves.
- `ports.txt` names the game a port or program is, in the format of [Deck's own list](assets/ports.txt).

On Windows, a game started from Deck that opens in a resizable window is made to fill the screen after a few seconds.

New games show up by themselves. Deck downloads the LaunchBox Games Database (about 110 MB, checked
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
| Menu and settings | View | `P` |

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
