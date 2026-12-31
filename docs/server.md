# Deck servers

Deck can connect to any server that answers these requests. A server keeps a player's in-game saves, and can offer games
to download. It's all plain HTTPS and JSON. There is nothing to register, and no server is built into Deck.

Only the first request is at a fixed address. The rest are under the `api` it names.

| Request                  | What it's for                                   |
| ------------------------ | ----------------------------------------------- |
| `GET /.well-known/deck`  | Says this is a Deck server and where its API is |
| `POST {api}/signin`      | Starts a sign-in                                |
| `POST {api}/signin/poll` | Asks whether the player has allowed it          |
| `DELETE {api}/signin`    | Signs out                                       |
| `GET {api}/saves/{id}`   | Fetches a save                                  |
| `PUT {api}/saves/{id}`   | Sends a save                                    |
| `GET {api}/played`       | Lists what was last played. Optional            |
| `POST {api}/played`      | Adds to that list                               |
| `GET {api}/games`        | Lists games. Optional                           |
| `GET {api}/games/{id}`   | Downloads a game. Optional                      |
| `GET {api}/games/{id}/files` | Lists what's in a game that's a folder. Optional |
| `GET {api}/games/{id}/sums` | Tells what changed in one. Optional      |
| `GET {api}/systems`      | Says how each system is played. Optional        |
| `GET {api}/games/{id}/setup` | Says what one game needs for that. Optional |
| `POST {api}/uploads`     | Starts adding a game. Optional, admins only     |
| `PUT {api}/uploads/{id}/{n}` | Sends a piece of it                         |
| `POST {api}/uploads/{id}` | Finishes it                                    |

## Finding the server

`GET /.well-known/deck`, without signing in:

```json
{ "name": "My server", "api": "/api/deck" }
```

`name` is what Deck calls the server. `api` is a path on the same address.

## Signing in

The player signs in on the server's own web page, so Deck never sees a password.

1. `POST {api}/signin` with `{ "client": "Deck on LIVING-ROOM" }` answers:

   ```json
   { "device": "a long secret", "code": "K7QF-2MXP", "url": "/link?code=K7QF-2MXP", "every": 2, "expires": 600 }
   ```

   Deck shows `url` as a QR code, with `code` beside it. The page signs the player in if needed, shows the same code and
   the client's name, and asks whether to allow it. `url` is a path on the same address.

2. Every `every` seconds Deck sends `POST {api}/signin/poll` with `{ "device": "a long secret" }`:

   | Status | Meaning                                                |
   | ------ | ------------------------------------------------------ |
   | 202    | Still waiting                                          |
   | 200    | Allowed: `{ "token": "…", "user": "sam@example.com" }` |
   | 403    | The player said no                                     |
   | 410    | It ran out, after `expires` seconds                    |

Every request after that has `Authorization: Bearer <token>`. A 401 means the token no longer works, and Deck asks the
player to sign in again. A 403 means this account may not use that. `DELETE {api}/signin` ends the token and answers 204.

## Game ids

A game has the same id on every device, whatever its file is called: `SYSTEM-SHA1`, such as `GBA-` followed by 40 capital
hex digits.

- The system is one of the ids in [`src/tag.rs`](../src/tag.rs): `NES`, `SNES`, `GBA`, `PS1` and so on.
- The SHA-1 is of the game itself: without the 16-byte header of an `.nes` file or the 512-byte one some SNES files have,
  and of what's inside a zip.
- A disc goes by its first track.

Saves that aren't one game's single file have ids of the same shape, such as `PC-` or `PS2-` and 40 hex digits, that
stand for a program or a shared memory card. They aren't in the list of games. The system is 2 to 8 capitals and digits.

## Saves

A save is the file an emulator keeps, sent as raw bytes, or a zip when a game keeps a folder of them. A server needn't
look inside. Its `ETag` changes whenever the save does, which is how two
devices avoid overwriting each other.

`GET {api}/saves/{id}` answers 200 with the save, its `ETag` and `Last-Modified`, or 404 when there's none. `HEAD` does
the same without the save. An empty body means something is saved that only the server itself can use.

`PUT {api}/saves/{id}` has the save as its body, and one of:

- `If-Match: "<the ETag Deck last saw>"` to replace that save
- `If-None-Match: *` for a first save

It answers 204 with the new `ETag`, or 412 if the save there changed in the meantime. Deck then fetches it, and the newest
of the two wins on every device. `Last-Modified` says when the save was made, which can be long before it's sent.
`X-Saved-At` says the same in milliseconds since 1970, and is worth answering `GET` and `HEAD` with too. A `PUT` with
`X-Save-Replaces: other` is taking the place of a save from another device, so keep that one somewhere if you can. Take saves up to 64 MB, also for games the server doesn't have, and
answer 413 to bigger ones.

### Where a game was left

Deck's own player also keeps the exact place a game was left, a libretro state that only the same core can use. It only
sends that to a server whose list of games played, below, has `"states": true`.

- `PUT` then has `X-Core: mgba`, the core's name, and `X-State-Size`, how many bytes at the end of the body are the state,
  gzipped. The save comes before it, and can be empty.
- `GET` has `X-Core` with the core Deck plays that game on. If there's a state for it, answer in the same way, with
  `X-State-Size`. If there's none, or it's another core's, answer with the save alone.

Both also have `X-Disc`, which disc was in, from 0, when the game has several. A state only loads with the same disc in.

A save and its state belong together: when a save comes without a state, drop the one before it.

### Save slots

A game also has 5 slots the player saves to by hand. Deck only sends those to a server whose list of games played has
`"slots": true`. All of these have `X-Core`, as above.

- `GET {api}/saves/{id}/slots` answers `{ "slots": { "1": 1767225600000 } }`: the slots filled on that core, and when, in
  Unix milliseconds.
- `GET {api}/saves/{id}/slots/{n}` answers with the slot, or 404. Its `ETag` is that time, in quotes.
- `PUT {api}/saves/{id}/slots/{n}` fills it, with `X-Saved-At` as the time and `If-Match` or `If-None-Match: *` as for a
  save. Answer 204, or 412 if the slot changed in the meantime. Sending the same time again is fine.

The body is a picture of the game, which can be empty, then the save, then the gzipped state. `X-Picture-Size` and
`X-State-Size` say how long the first and last are, and `X-Disc` which disc was in, from 0. A slot doesn't change the
`ETag` of the game's save.

## Games played

`GET {api}/played` lists what the player last played on any device, up to the last 1000 games, in Unix seconds:

```json
{ "states": true, "slots": true, "played": [{ "id": "GBA-…", "at": 1767225600 }] }
```

Answer 304 when `If-None-Match` still matches its `ETag`, as Deck asks whenever the player comes back to it.

`POST {api}/played` adds to it, with the same `played`, and answers 204. Keep the later time of the two. An `at` of 0 takes
the game off the list until it's played again, and keeps its save. A server without this answers 404.

## Games

`GET {api}/games` lists what can be downloaded:

```json
{
  "games": [{ "id": "GBA-…", "file": "Game (USA).gba", "size": 8388608 }],
  "next": "/api/deck/games?from=5000"
}
```

`file` is the name it gets on the device and `size` is in bytes. `next` is a path to the rest, left out on the last page.
The first page has an `ETag` for the whole list; answer 304 when `If-None-Match` still matches, so an unchanged list costs
nothing. A game that needs more than one file is an arcade game or a folder, both below, or left out.

A game that also plays in a browser can have `"cloud": "/play/GBA-…"`, the path of the page it plays on. Deck marks it with a
cloud, and **Play** opens that page inside Deck. The path is on the server's own address, up to 200 letters, digits and
`-_/?=&`.

Only the first request for that page has the `Authorization` header. Answer it with what the page needs to stay signed in, such
as an `HttpOnly`, `SameSite=Strict` cookie that opens nothing but games. The page has `window.deck`: call `deck.close()` to go
back to Deck. When the player presses View and Menu together, the page gets a `deck:leave` event. Call its `preventDefault()` to
save first, then `deck.close()`; otherwise Deck closes the page at once. Going to any other path closes it too.

If the save is still uploading, pass its promise: `deck.close(upload)`. The player is back in Deck at once, and the page stays
out of sight until the promise settles, for up to a minute. Stop the game and its sound first.

`GET {api}/games/{id}` answers with the file, exactly `size` bytes long. `HEAD` does the same without the file: Deck asks
that before it deletes its own copy.

Answer `Range: bytes=0-1048575` with 206 and that part of the file. Deck then fetches a game in several pieces at once, and
carries on where it was after a bad connection. Without it, games still download, only slower.

`GET {api}/games/{id}/cover` answers with a small picture of its box, as WebP, JPEG or PNG, about 640 pixels on its longest
side, or 404. Deck shows it in lists, where it's far quicker than the full-size scans it finds by itself.

A server without games answers 404 to the list.

### Arcade games

Arcade ids start with `ARC-`, `ARCADE-` or `NEOGEO-`, then the SHA-1 of the zip, and `file` is the name FinalBurn Neo knows
the set by. Many need others beside them, such as `neogeo.zip`. `GET {api}/games/{id}/needs` lists those, in any order:

```json
{ "files": [{ "file": "neogeo.zip", "size": 1951000 }] }
```

`GET {api}/games/{id}/needs/{n}` answers with one of them, counted from 0, whole or in ranges as for any game. Deck skips the
ones it already has.

### Games that are folders

Some games are a whole folder, such as a PC game. They're listed with the folder they're in and their own:

```json
{ "id": "FOLDER-…", "file": "recomp/game.exe", "size": 9626175, "in": "Switch", "folder": "My Game" }
```

The id is `FOLDER-` and 40 hex digits that stay the same for that game. `file` is the one that starts it, with `/` between
folders, and `size` is that of all its files together. `GET {api}/games/{id}/files` lists those:

```json
{ "files": [{ "path": "original/game.nsp", "size": 3000 }, { "path": "recomp/game.exe", "size": 9623175 }] }
```

`GET {api}/games/{id}` then answers with their bytes one after another in that order, whole or in ranges as for any game.
Deck refuses a list with a path that could lead out of the game's folder.

A game can have more than one of these, each with an id that is `PART-` and 40 hex digits. The original's `folder` is
`My Game/Original`, and a recompilation's is `My Game/Recomp/Its Name`. Deck shows them as versions of one game. `saves` can
be there too, for where the game keeps its saves.

When a game can change, give it a `version` of up to 100 letters and digits in the list, and beside `files` too. Deck offers an
update when it's no longer the one it downloaded.

`GET {api}/games/{id}/sums` lets it fetch only what changed. It answers 200 with the SHA-1 of every `block` bytes of each file, in
hex and one after another. The last block is shorter:

```json
{ "version": "…", "run": "game.exe", "block": 1048576, "files": [{ "path": "game.exe", "size": 3000, "sums": "…" }] }
```

`saves` is there too if the game has it. Answer 202 with `{ "done": 0.4 }` while it's still being worked out, and Deck asks again.

When a part is added to a console game that's one folder, move what's there to `My Game/Original` first.

## Playing them the same way

A server that plays games itself, such as in a browser, can say how, so they're the same in Deck's own player.
`GET {api}/systems` lists the systems it plays on a libretro core:

```json
{ "systems": { "A52": { "core": "a5200", "options": { "a5200_bios": "internal" }, "device": 257, "buttons": [[0, 8], [8, 0]] } } }
```

Give it an `ETag`, and answer 304 when `If-None-Match` still matches. Only `core` is needed, as libretro's
[buildbot](https://buildbot.libretro.com/nightly/) names it. Deck uses it for systems it has no core for, and always downloads it
from there, or for `bluemsx`, `gw` and `parallel_n64` from its own [builds](../cores). The rest only counts when Deck plays the system on that same core:

- `newer`: a core to play it on instead of `core`, which is then only for Decks from before 0.1.86.
- `options`: the core's options that aren't at their default.
- `device`: libretro's number for the controller to plug in.
- `buttons`: the ones that do something else, each as its place on a RetroPad and what it does, or `null` for nothing. 0 to 15
  are libretro's buttons, and 16 to 23 push a stick: the left one right, left, down and up, then the right one. Deck keeps its own
  for Nintendo's consoles.
- `stick`: what the right stick presses, as up, down, left and right.
- `save`: the ending of the file the core keeps saves in, if it doesn't hand them over.
- `setup`: set when games need something of their own. Change it whenever that could have changed.

`GET {api}/games/{id}/setup` answers with that for one game. All of it is optional, and files are in base64:

```json
{ "options": { "wswan_rotate_display": "portrait" }, "rom": "…", "files": [{ "file": "colecovision.rom", "data": "…" }] }
```

With `newer` set, a game can have a `core` of its own too. `rom` is given to the core in place of the game's file, which stays as it is. `files` are the console's own software. Deck asks
when it downloads a game or first plays it, and keeps the answer until `setup` changes.

## Adding games

`deck add` sends a folder to the server. What's in it runs on other people's devices, so take it only from an account that
runs the server, check that on every request, and answer 403 to anyone else.

1. `POST {api}/uploads` with the same fields as above:

   ```json
   { "in": "Switch", "folder": "My Game", "run": "recomp/game.exe", "files": [{ "path": "…", "size": 3000 }], "stamp": "…" }
   ```

   It answers `{ "id": "…", "piece": 8388608, "have": [0, 1] }`: how many bytes a piece is, and the ones already there. The
   same request again goes on with the same upload. `stamp` changes when the files do.

   `folder` can also be `My Game/Original` or `My Game/Recomp/Its Name`. `saves` is kept for the listing. `replace` is true
   when this takes the place of what's in that folder, and `base` is then the `version` it was compared with. A file with `keep`
   is there already and isn't sent. One with `take` is partly there: `[[at, "path", from, bytes]]` says which bytes of it, from
   `at`, are those of a file there now, from `from`. Pieces that are taken whole from there are in `have`. Answer 409 if `base`
   is no longer the version there.

2. `PUT {api}/uploads/{id}/{n}` for every other piece, counted from 0, of all the files' bytes one after another. The last is
   shorter. It answers 204.

3. `POST {api}/uploads/{id}` puts the game in the library and answers `{ "id": "PART-…", "version": "…" }`, or 400 if a piece is missing.

Answer 409 when there's a game with that name already and `replace` isn't set, 413 when there's no room, and 404 if the server doesn't take games.
Don't trust any name: refuse `..`, `\`, `:`, control characters, names Windows keeps for devices, and folders of the
server's own. Keep a game out of the library until all of it is there.
