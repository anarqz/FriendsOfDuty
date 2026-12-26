# Putting Friends of Duty on Infinity

What the services need for this game, ready to copy. Each step is made by Infinity's own infrastructure and Launcher,
with the owner's go. How the game uses them is in [mods/infinity/README.md](../../mods/infinity/README.md).

1. **Beholder**: `beholder-game.toml` is the game's entry in its `games.toml`, for the releases up to 0.1.2. 0.2.0 lists its
   rooms in the Infinity SDK's form, which passes the same entry and needs none of its `version` and `meta`: keep them for
   as long as 0.1.2 is played.
2. **Identity Provider**: add the line of `identity-game.toml`. Until then friends see the id, `friendsofduty`, not the
   name.
3. **The records server**: `fod-records-linux-x64` from the release, checked against its `SHA256SUMS` (built on Ubuntu
   24.04: glibc 2.39 or later), or `cargo build --release -p fod-records`. Install it as `/usr/local/bin/fod-records`
   with `fod-records.service` (a `friendsofduty` user, `/var/lib/friendsofduty`), and put a TLS proxy for
   `friendsofduty.infinitymp.dev` in front of `127.0.0.1:7310`. The proxy has to send `X-Forwarded-For`, as Caddy does
   by itself: without it nobody who reads without end is stopped, and the log says so. It needs nothing else: no UDP,
   since players meet through Beholder, and no secret of the app's, since it is in no list. Beside the database it keeps
   `records.key`, a key of its own, and `records.key.network`, the network's public keys, so that it also starts while the
   network is down: neither has to be backed up. Back the database up with `fod-records backup <file> --db
   /var/lib/friendsofduty/records.db`, also while it runs; `export <gamertag>` and `delete <gamertag>` answer a player who
   asks. Until it is up, ranked matches play as always, and the game's Leaderboards menu says it cannot reach them.
4. **Privacy**: `privacy.md` is a draft for the network's privacy text. The owner approves it before records are kept.
5. **A release** of this repository, made on GitHub by its tag (`.github/workflows/release.yml`): the Launcher installs
   `friends-of-duty-windows-x64.zip` or `friends-of-duty-linux-x64.zip`, with their size and SHA-256 from GitHub. Each
   holds the programs, the mods that come with them (`mods/infinity`, `mods/united-offensive`) and `VERSION`: a room is
   shown only to players of the same release.
6. **The Launcher** reads `infinity.json`, at the top of this repository and in every release. Setup runs `fod-exporter
   build` on the player's package, licence and console keys into `{data}`; Play starts `fod-game` with the Infinity mod;
   `fod-launcher`, behind the caret, is the game's own front end (options, mods, United Offensive).
The records server's address is `https://friendsofduty.infinitymp.dev`, built into the game
(`mods/infinity/src/lib.rs`, `RECORDS`); `INFINITY_RECORDS` gives the game another one. A server of your own takes
`--url` with its own public address: players' tokens are made for it.
