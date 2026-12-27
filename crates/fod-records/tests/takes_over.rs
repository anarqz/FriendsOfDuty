//! This program in place of the one that ran before, on the same database, address and command line; and the other way
//! round. `FOD_RECORDS_BEFORE` names the program before, such as a release's: without it, this one follows itself.
//! `FOD_RECORDS_NOW` names this one, for tests that run on another computer than the one that built them.

mod common;

use common::{Identity, decided, get, get_as, post};
use rusqlite::{Connection, OpenFlags, types::Value as Cell};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// Another address of the same server.
const OTHER: &str = "https://records.other.invalid";

struct Program(Child);

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Place {
    db: PathBuf,
    url: String,
    network: Identity,
}

impl Place {
    /// Starts a program as its unit does, and waits until it answers.
    fn run(&self, program: &Path) -> Program {
        self.run_also(program, &[], "")
    }

    /// With other addresses: as arguments, and as the variable names them.
    fn run_also(&self, program: &Path, also: &[&str], named: &str) -> Program {
        let mut c = Command::new(program);
        c.env("FOD_RECORDS_ALSO_URL", named);
        for u in also {
            c.args(["--also-url", u]);
        }
        c.arg("--db").arg(&self.db).args(["--url", &self.url, "--bind", &self.url["http://".len()..]]);
        let log = std::fs::File::create(self.log()).unwrap();
        let child = c.args(["--identity", &self.network.url]).stderr(log).spawn().unwrap();
        let (running, since) = (Program(child), Instant::now());
        while ureq::get(&format!("{}/v1/health", self.url)).call().is_err() {
            assert!(since.elapsed() < Duration::from_secs(20), "{} does not answer", program.display());
            std::thread::sleep(Duration::from_millis(50));
        }
        running
    }

    /// What the program that runs, or ran last, has to say.
    fn log(&self) -> PathBuf {
        self.db.with_extension("log")
    }

    /// Whether a pass for this address is taken.
    fn takes(&self, aud: &str) -> bool {
        let pass = self.network.pass("Ann", aud, None);
        get_as(&format!("{}/v1/matches/{}", self.url, "0".repeat(32)), &pass).0 == 404
    }

    /// A match in which all agree.
    fn play(&self, id: &str, game: Option<&str>, lines: &[(&str, u64, u64)]) {
        let all: Vec<Value> = lines.iter().map(|(n, k, d)| json!({"name": n, "kills": k, "deaths": d})).collect();
        let report = json!({"match": id, "board": 0, "lines": all});
        // Every second player comes over the other address, where there is one.
        let there = self.takes(OTHER);
        let at = |name: &str| {
            if there && lines.iter().position(|l| l.0 == name).unwrap() % 2 == 1 { OTHER } else { &self.url }
        };
        let pass = |name: &str| self.network.pass(name, at(name), game);
        for (name, ..) in lines {
            // The program before may not have the network's keys yet.
            let since = Instant::now();
            let mut got = post(&format!("{}/v1/matches", self.url), &pass(name), report.clone());
            while got.0 == 401 && since.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(100));
                got = post(&format!("{}/v1/matches", self.url), &pass(name), report.clone());
            }
            assert_eq!(got.0, 200, "{}", got.1);
        }
        for (name, kills, _) in lines {
            let v = decided(&self.url, &pass(name), id);
            assert_eq!((&v["state"], &v["kills"]), (&json!("counted"), &json!(kills)), "{name}");
        }
    }

    /// What the released games and launchers ask.
    fn asked(&self) -> Vec<Value> {
        let paths = [
            "boards/0?first=1&count=10",
            "boards/0?first=2&count=1",
            "boards/1?first=1&count=10",
            "boards/0/players?names=ann,nobody,CID",
            "boards/month?limit=50",
            "boards/month?last=1",
            "players/ann",
            "players/nobody",
        ];
        paths.iter().map(|p| get(&format!("{}/v1/{p}", self.url))).map(|(s, v)| json!([s, v])).collect()
    }

    /// Every table, row and column.
    fn rows(&self) -> Vec<(String, Vec<Vec<Cell>>)> {
        let db = Connection::open_with_flags(&self.db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let mut names = db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name").unwrap();
        let names: Vec<String> = names.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
        let of = |table: &String| {
            let mut q = db.prepare(&format!("SELECT * FROM {table} ORDER BY board, key, kills, at")).unwrap();
            let n = q.column_count();
            let all = q.query_map([], |r| (0..n).map(|i| r.get(i)).collect()).unwrap().map(Result::unwrap).collect();
            (table.clone(), all)
        };
        names.iter().map(of).collect()
    }
}

/// Whether `new` says all that `old` does. It may say more.
fn holds(new: &Value, old: &Value) -> bool {
    match (new, old) {
        (Value::Object(n), Value::Object(o)) => o.iter().all(|(k, v)| n.get(k).is_some_and(|n| holds(n, v))),
        (Value::Array(n), Value::Array(o)) => n.len() == o.len() && n.iter().zip(o).all(|(n, o)| holds(n, o)),
        _ => new == old,
    }
}

#[test]
fn every_row_stays_and_released_games_go_on() {
    let named = |var| std::env::var_os(var).map(PathBuf::from);
    let this = named("FOD_RECORDS_NOW").unwrap_or_else(|| env!("CARGO_BIN_EXE_fod-records").into());
    let before = named("FOD_RECORDS_BEFORE").unwrap_or_else(|| this.clone());
    let dir = tempfile::tempdir().unwrap();
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let place =
        Place { db: dir.path().join("records.db"), url: format!("http://{free}"), network: Identity::start(true) };
    let id = |n: u8| format!("{n:02x}").repeat(16);

    let running = place.run(&before);
    place.play(&id(1), None, &[("Ann", 12, 5), ("Bob", 20, 2)]);
    place.play(&id(2), None, &[("Ann", 1, 9), ("Cid", 7, 7), ("Bob", 0, 3)]);
    let (rows, said) = (place.rows(), place.asked());
    assert_eq!(
        rows.iter().map(|(name, all)| (name.as_str(), all.len())).collect::<Vec<_>>(),
        [("careers", 3), ("gains", 5)]
    );
    drop(running);

    let running = place.run_also(&this, &[OTHER], "");
    assert!(place.takes(&place.url) && place.takes(OTHER) && !place.takes("https://elsewhere.invalid"));
    assert_eq!(place.rows(), rows);
    for (new, old) in place.asked().iter().zip(&said) {
        assert!(holds(new, old), "{new}\nwas {old}");
    }
    let no_match = format!("{}/v1/matches/{}", place.url, id(9));
    let wrong = place.network.pass("Ann", &place.url, Some("othergame"));
    assert_eq!(get_as(&no_match, &wrong).0, 401);
    // A released game and a new one, whose passes name the game.
    place.play(&id(3), None, &[("Ann", 3, 0), ("Bob", 1, 1)]);
    place.play(&id(4), Some("friendsofduty"), &[("Ann", 4, 0), ("Dee", 2, 1)]);
    let (rows, said) = (place.rows(), place.asked());
    assert_eq!(said[0][1]["total"], 4);
    assert_eq!((&said[6][1]["kills"], &said[6][1]["deaths"]), (&json!(20), &json!(14)));
    drop(running);

    // The way back.
    let _running = place.run(&before);
    assert_eq!(place.rows(), rows);
    for (old, new) in place.asked().iter().zip(&said) {
        assert!(holds(new, old), "{old}\nwas {new}");
    }
    place.play(&id(5), None, &[("Ann", 1, 0), ("Bob", 1, 1)]);
}

#[test]
fn other_addresses_come_from_the_command_line_or_else_the_variable() {
    let this = std::env::var_os("FOD_RECORDS_NOW").map_or(env!("CARGO_BIN_EXE_fod-records").into(), PathBuf::from);
    let dir = tempfile::tempdir().unwrap();
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let place =
        Place { db: dir.path().join("records.db"), url: format!("http://{free}"), network: Identity::start(true) };
    let (a, b) = ("https://a.invalid", "https://b.invalid");
    for (also, named, taken) in [
        (&[][..], "", [false, false, false]),
        (&[], "https://a.invalid, https://b.invalid/,", [true, true, false]),
        (&[OTHER], "https://a.invalid", [false, false, true]),
        (&[OTHER, b], "", [false, true, true]),
    ] {
        let _running = place.run_also(&this, also, named);
        assert!(place.takes(&place.url));
        assert_eq!([a, b, OTHER].map(|u| place.takes(u)), taken, "{also:?} {named:?}");
    }
}

#[test]
fn what_is_wrong_with_another_address_stops_nobody() {
    let this = std::env::var_os("FOD_RECORDS_NOW").map_or(env!("CARGO_BIN_EXE_fod-records").into(), PathBuf::from);
    let dir = tempfile::tempdir().unwrap();
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let place =
        Place { db: dir.path().join("records.db"), url: format!("http://{free}"), network: Identity::start(true) };
    let file = |end: &str| dir.path().join(format!("records.key{end}"));
    let start = || place.run_also(&this, &[OTHER], "");

    let running = start();
    assert!(place.takes(&place.url) && place.takes(OTHER));
    drop(running);
    // From here on the network is down: both addresses have only what is kept.
    place.network.up.store(false, Ordering::SeqCst);
    let first = || [file(""), file(".network")].map(|f| std::fs::read(f).unwrap());
    let (kept, good) = (first(), std::fs::read(file(".2")).unwrap());
    let half_known = &kept[1][..kept[1].len() / 2];
    for (why, key, known) in [
        ("a damaged key", &b"not a key"[..], &kept[1][..]),
        ("a half-written key", &good[..good.len() / 2], &kept[1]),
        ("an empty key", b"", &kept[1]),
        ("damaged keys of the network", &good, b"nonsense"),
        ("half-written keys of the network", &good, half_known),
        ("old keys of the network", &good, br#"{"identity": "https://old.invalid", "keys": []}"#),
    ] {
        std::fs::write(file(".2"), key).unwrap();
        std::fs::write(file(".2.network"), known).unwrap();
        let running = start();
        assert!(place.takes(&place.url) && place.takes(OTHER), "{why}");
        drop(running);
        assert_eq!(first(), kept, "{why}: the first address's files stay");
        assert_eq!(std::fs::read(file(".2.network")).unwrap(), kept[1], "{why}");
        assert_ne!(std::fs::read(file(".2")).unwrap(), key, "{why}: made anew");
    }

    // One that cannot be made: here a folder is in its place.
    std::fs::remove_file(file(".2")).unwrap();
    std::fs::create_dir(file(".2")).unwrap();
    let running = start();
    assert!(place.takes(&place.url) && !place.takes(OTHER));
    drop(running);
    let log = std::fs::read_to_string(place.log()).unwrap();
    assert!(log.lines().any(|l| l.contains("ERROR") && l.contains(OTHER) && l.contains("REFUSED")), "{log}");
    assert!(!log.contains("are taken too"), "{log}");
    assert_eq!(first(), kept);
    std::fs::remove_dir(file(".2")).unwrap();
    let _running = start();
    assert!(place.takes(OTHER), "again once it can be");
}
