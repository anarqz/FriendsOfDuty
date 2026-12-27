# Changelog

## Next

- The game finds its leaderboards in Infinity's list, so their server can move without a new version.
- A match that could not be reported is kept, also when the game is closed, and reported later; it may not count
  when it arrives long after the other players'. The leaderboards' page says so when they cannot be found.
- For whoever runs the records server: `--also-url` names another public address of it, such as the one it had before it
  moved. Players who come over either are in the same matches and on the same boards.

## 0.2.0

- Online play is on the Infinity SDK now, with Infinity's official addresses. **Everybody in a room needs 0.2.0**: rooms
  of 0.1.2 and of 0.2.0 do not show each other.
- Whoever comes from the Infinity Launcher is signed in as before. Without the Launcher, the game's menus ask
  whether to sign in, in the browser ("Do not ask again" ends that). After signing in, start the game again.
- Signing out, another account or a new gamertag while the game runs: it says so, leaves the room, and plays on the local
  network until it is started again. Before, it went on as if nothing had happened.
- A refusal at a room's door says why in words: another version, no more places, put out by the host.
- Careers and leaderboards go on as they were, and 0.1.2 and 0.2.0 share them.
- The launcher finds updates again when GitHub's hourly limit is reached, also after a repository was moved.
- The launcher keeps the mods that come with the game at its own version. Before, its updates replaced the programs only.
  **Whoever updates from 0.1.2 in its own launcher** gets the mods when the new one first starts with a connection, and
  meets players of 0.2.0 from then on.
- The mod `netplay` tells a network's plugin which game this is and which server keeps its leaderboards.
- For whoever runs the records server: it takes the players' passes with the Infinity SDK, on the same database, address
  and command line. It keeps a key of its own beside the database.

Settings, setups and pictures stay as they are.

## 0.1.2

- The number keys take up the weapon in their slot.

## 0.1.1

- The game the Infinity Launcher set up is the one its own launcher plays.

## 0.1.0

- The first release.