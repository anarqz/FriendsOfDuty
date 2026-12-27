# Infinity: playing online

The base game plays on the local network only. This mod, which comes with the game, takes its rooms online through
Infinity, with the [Infinity SDK](https://github.com/InfinityMP/infinity-sdk):

- the room a player keeps is in **Infinity's list of rooms**;
- a player who wants in gets a **path to the host**, through both routers, or through Infinity's relay when that fails;
- every datagram between them goes on an **encrypted line** that only the two can read;
- every name in a room is the player's **Infinity gamertag**, proven to the host before the game hears of the player;
- the game's **friends** are the player's Infinity friends: the lobby's Invite Friends sends them an invitation, and an
  invitation from one of them shows on the menus, ready to join;
- the game's **leaderboards** are Friends of Duty's own on Infinity (`fod-records`), kept from ranked matches as the
  console kept them, and a match counts only when its players' games agree on the final scoreboard;
- a room has a short **code**, and a game that the Infinity Launcher starts with one goes into that room.

The game itself does not change: its menus, lobbies and matches work as on the local network. The mod is a plugin like
anybody's, on the game's Rooms table (`abi::Rooms`, `abi::Provider`), and the base game has no Infinity code.

## Using it

Whoever signed in to the Infinity Launcher is signed in here too. Without the Launcher the game asks on its menus
whether to sign in, once each time it runs, until it is told not to ask again: a page opens in the browser, with a code to
compare, and the game keeps that sign-in for itself. The
player's name is taken when the game starts, so the game has to be **started again** after signing in, after signing out,
and after a new gamertag. Until then, and while nobody is signed in, it plays on the local network as without the mod.

It is turned on like any mod, in the player's `user/mods.json`:

```json
{ "mods": { "infinity": { "on": true } } }
```

or for one run with `fod-game --mod <folder of this mod>`. Its library, `fod_infinity.dll` or `libfod_infinity.so`,
goes in this folder or beside the game.

The menus have no page of their own for the account yet. To sign out, sign out in the Infinity Launcher, or start the
game once with `fod-game --command "10:infinity_signout"`. To be asked again after "Do not ask again", delete
`user/mods/infinity/do-not-ask`.

While a player is on Infinity, only players on Infinity can be found or come in: the local network is not searched, and
nothing reaches the game that did not come on a line.

| Setting | |
|---|---|
| `INFINITY_ACCOUNTS_DIR` | Another folder for the sign-in (the Launcher uses the same one) |
| `INFINITY_IDENTITY` | Another Identity service, such as one on this computer |
| `INFINITY_BEHOLDER`, or as before `FOD_BEHOLDER` | Another list of rooms |
| `INFINITY_RECORDS`, or as before `FOD_RECORDS` | Another records server than the one in Infinity's list; `FOD_RECORDS=off` for none |
| `INFINITY_PLAY`, or as before `FOD_INFINITY_JOIN` | A room's code: the game offers to join it once its menus show |
| `NPLN_NO_BROWSER=1` | Never open a page: the menus still show its address and the code |

## How it works

**A room.** When the game opens a room, the SDK lists it as the game `friendsofduty`, with the owner's gamertag, the
places, the release and what the game says about the room, deflated (`src/room.rs`): the mode (Classic or United Offensive)
first. Only rooms of the player's own release and mode are shown. A room the game says is hidden is not shown, except to a
player who asks for it by its code.

**Friends.** The game's friend list is the player's Infinity friends. The lobby's Invite Friends opens the mod's own
menu (the console's screen is not there): one friend, or all of them, are invited. An invitation that comes in shows on
the menus, from whom, and Join takes the player into that room: the mod answers the game's next search with that room
only, so it goes through the game's own Player Match.
**Leaderboards.** The console kept a player's career on its servers from ranked matches: kills as the score, and
deaths beside them. The mod keeps it on Friends of Duty's records server (`crates/fod-records`), and a match counts only
when its players agree on it:

1. When a match is over (its players move as in the intermission), the host's mod gives it a random id and sends the
   final scoreboard, every player's score and deaths, to the mod on each player's game, in the game's own commands.
2. When the game records the ranked match, ten seconds later, each player's mod reports that scoreboard to the records
   server (`POST /v1/matches`), with a pass of the player's made out to that server. A game that leaves before
   the end has no final scoreboard, and reports nothing.
3. The server waits until everybody on the scoreboard has reported, or 90 seconds. A player's line counts only when more
   than half of the other players who reported give the same numbers: their own report never counts for it, and in a
   match of two the other's is enough. Only players the other reports name have a say.
4. Each mod asks what became of its player's line (`GET /v1/matches/<id>`). One that did not count says so on the
   menus: "This match didn't count: its final score couldn't be confirmed." That is so whether the others gave other
   numbers or too few of them reported.

**Where that server is**, Infinity's list of the game says; no version has its address. While the list does not say it,
or the server does not answer, the matches are kept in the mod's data folder (`matches.json`, for 30 days) and reported
when it does, also after a restart; the leaderboards' page says so. So are they while the list says that the game has no
leaderboards, which may be a mistake: it is asked again every two to three minutes. The server
decides a match 90 seconds after its first report, so one that is reported late counts only when enough of its other
players' games report it at about that time too.

So a game changed to report more kills for its own player alone does not get them. It is no proof against players who
work together: in a match of two, two accounts that report the same false numbers are believed. So is a host's game that
gives everybody false numbers, as the host's game keeps the score, as it always did. The server keeps the
scoreboards in memory only, until a few minutes after the match is decided, and adds what counted to each career: no
more than 500 kills or deaths from one match. The game's Leaderboards menu reads the careers back: everybody, the
player's friends, and the player's own place.

A ranked match waited for half of the room's places to be ready, four of eight. With the mod it begins once two
players are ready, as a Player Match does: a leaderboard should not need more players than are on at one time. That is
the only rule of the game's the mod changes.

**Joining.** The game asks for a room it found at an address the mod made up, and the mod joins it with the SDK. What the
game sends meanwhile waits. From then on that address is the host, and the players in a room of one's own are such
addresses too. The game hears of a player once the SDK knows who they are, and lets them in only by that name. A player
the host kicks is refused by account for as long as the room is open. When a line ends, either side says so on it, and
the other knows at once.

**When the account goes.** A player who signs out, or whose account changes, leaves the room they are in, is told, and
plays on the local network until the game is started again.

## Trying it without the game

`tests/meet.rs` plays the mod through the game's own network code (`fod-net`), two and three players on one computer:
rooms, codes, invitations, kicks, other releases, accounts that go, a sign-in, a ranked match. Infinity's list of rooms
and the records server are the real programs, the Identity service is made up, and nothing leaves the computer:

```text
cargo test -p fod-infinity
```

On Windows the system may ask whether the test may use the network, as each player's game listens on it.

## Credits

Online play by Infinity: the [Infinity SDK](https://github.com/InfinityMP/infinity-sdk) (MIT, Copyright (c) 2026 anarqz).
`src/online.rs` and `src/browser.rs` follow its `infinity-netplay`.
