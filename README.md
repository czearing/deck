# Deck

A game library that takes over a handheld's screen: retro games and Steam in one place, no server, browser or login.

## Put it on a Windows handheld

1. Unzip [Deck-windows.zip](https://github.com/czearing/deck/releases/latest/download/Deck-windows.zip) into a folder of
   its own, such as `C:\Deck`, and run `deck.exe`. Windows may warn that it isn't signed: **More info → Run anyway**.
2. Choose **Power → Start with this device** to have it open at sign-in.

`deck boot shell` goes further and opens Deck instead of the Windows desktop. `deck boot off` undoes both.

## Updates

Deck looks for a new release when it opens and every ten minutes while it's in front. It downloads the new program (a few
MB), checks it, puts it in place, and restarts once it's been left alone on the home screen for 30 seconds, never during a
game. **Power → Restart Deck to update** does it straight away. A build that won't start is swapped back for the last one.

Every push to `main` that changes the program builds and publishes a release.

## Where games come from

- **Steam**: read from the Steam app on the device. Installing, playing and removing happen through Steam.
- **On the device**: `~/Games`, or the folders listed in `games.txt`, one per line.
- **To download**: drives or network folders such as `\\server\games`, listed in `sources.txt`, one per line.

Both files go in `%LOCALAPPDATA%\Deck` (`~/Library/Application Support/Deck` on a Mac).

Atari 2600, Game Boy, Game Boy Color, Game Boy Advance, Genesis, NES, PC Engine and SNES games play inside Deck. The
emulator for each is downloaded the first time it's needed. Zip files aren't read.

## Tags, pictures and ratings

`known.db` recognises 29,333 retro releases offline. Covers load as they come into view, and pictures are kept in a
limited cache.

Descriptions, reviews and ratings come from Steam for Steam games and Backloggd for retro ones. A game you open is looked
up straight away. The rest are filled in while Deck is in front, played and favorite games first, then the best known; on
battery, only while you're using it. That takes a few seconds a game, so a very large library fills in over weeks.
`deck fetch` does it all in one go. A Steam game's score is the share of players who recommend it. Under 50 reviews it goes unrated, and lists weigh a
score by how many reviews are behind it.

`known.db` is made from [libretro-database](https://github.com/libretro/libretro-database), and is shared under the same
[CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/) licence.

## Finding and playing

Home shows what you were playing, then picks by rating, release, genre and system. **Games** lists everything, top rated
first; **Y** (Tab) sorts it by newest, recently added or A–Z, and filters by tag. The buttons along the bottom are the
controller's or the keyboard's, whichever was used last.

In a game, **View + Menu** (Esc) pauses, and holding **RT** (Tab) fast forwards. The pause menu has five save slots, settings
and each system's controls. Your place is also kept every minute and whenever you pause.

Deck comes back when a Steam game it started ends, however it was closed, unless you've moved on to something else. Switch to
Deck while a game is running and it offers **Resume** and **Quit**, even for games started in Steam. The game stands still
until you go back, so it doesn't hear the controller or use the battery; **More → Behind Deck** keeps an online one running. Starting another game asks
about the first one, and opening Deck twice brings back the one already open.

## Building

    cargo build --release
    cargo zigbuild --release --target x86_64-pc-windows-gnu
    deck known <folder>          # load libretro-database's .dat files
    deck pack dist/known.db      # write them out for a new device
    DECK_DATA=/tmp/million deck bench 1000000
