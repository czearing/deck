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
| `GET {api}/games`        | Lists games. Optional                           |
| `GET {api}/games/{id}`   | Downloads a game. Optional                      |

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

It answers 204 with the new `ETag`, or 412 if the save there changed in the meantime. Deck then fetches it and lets the
player pick. Take saves up to 64 MB, also for games the server doesn't have, and
answer 413 to bigger ones.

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
nothing. Leave out games that need more than one file.

`GET {api}/games/{id}` answers with the file, exactly `size` bytes long. `HEAD` does the same without the file: Deck asks
that before it deletes its own copy.

Answer `Range: bytes=0-1048575` with 206 and that part of the file. Deck then fetches a game in several pieces at once, and
carries on where it was after a bad connection. Without it, games still download, only slower.

A server without games answers 404 to the list.
