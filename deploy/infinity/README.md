# Putting Friends of Duty on Infinity

What runs for this game on Infinity, and where it comes from. How the game uses it is in
[mods/infinity/README.md](../../mods/infinity/README.md).

1. **Its rooms and its name** need nothing by hand: Infinity knows the game by its app, `friendsofduty`. The entries it had
   in the services' own files before that, `beholder-game.toml` and `identity-game.toml`, are what 0.1.2 needs. The first
   also passes the rooms of 0.2.0, and is what the mod's test runs with.
2. **The records server**: `fod-records-linux-x64` from the release, checked against its `SHA256SUMS` (built on Ubuntu
   24.04: glibc 2.39 or later), or `cargo build --release -p fod-records`. Install it as `/usr/local/bin/fod-records`
   with `fod-records.service` (a `friendsofduty` user, `/var/lib/friendsofduty`), and put a TLS proxy for
   its public address in front of `127.0.0.1:7310`. The proxy has to send `X-Forwarded-For`, as Caddy does
   by itself: without it nobody who reads without end is stopped, and the log says so. It needs nothing else: no UDP,
   since players meet through Beholder, and no secret of the app's, since it is in no list. Beside the database it keeps
   `records.key`, a key of its own, and `records.key.network`, the network's public keys, so that it also starts while the
   network is down: neither has to be backed up. Back the database up with `fod-records backup <file> --db
   /var/lib/friendsofduty/records.db`, also while it runs; `export <gamertag>` and `delete <gamertag>` answer a player who
   asks. To move it to another address, give the new one as `--url` and the old one as `--also-url`, and keep the proxy
   and the name of both: released games up to 0.2.0 go on asking the old one. Until it is up, ranked matches play as
   always, and the game's Leaderboards menu says it cannot reach them.
3. **Privacy**: `privacy.md` tells players what that server keeps of them, for whoever runs one.
4. **A release** of this repository, begun by its tag (`.github/workflows/release.yml`): it is built, tested and checked,
   and stays a draft until somebody publishes it by hand. The Launcher installs `friends-of-duty-windows-x64.zip` or
   `friends-of-duty-linux-x64.zip`, with their size and SHA-256 from GitHub. Each holds the programs, the mods that come
   with them (`mods/infinity`, `mods/united-offensive`) and `VERSION`: a room is shown only to players of the same
   release.
5. **The Launcher** reads `infinity.json`, at the top of this repository and in every release. Setup runs `fod-exporter
   build` on the player's package, licence and console keys into `{data}`; Play starts `fod-game` with the Infinity mod;
   `fod-launcher`, behind the caret, is the game's own front end (options, mods, United Offensive).

The game does not have the records server's address: it reads it in Beholder's list of the game (`records` in
`GET /v2/friendsofduty/listings`), which has it from the page of the game's app. `INFINITY_RECORDS` gives the game another
one. A server of your own takes `--url` with its own public address: players' passes are made for it. Write it, and each
`--also-url`, in lower case and without a slash at the end, as the passes name it, or they are refused. Only `infinity.json`
still names it (`rooms.records`), for Infinity Launchers that read it nowhere else. `packaging/no_servers.py` sees to it
that no other file does.
