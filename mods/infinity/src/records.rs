//! The game's leaderboards: Friends of Duty's own records server (`crates/fod-records`). It is asked on a thread of its
//! own, so nobody waits for it; the passes that say who reports are the Infinity SDK's.
//!
//! Where that server is, Beholder's list of the game says, from the page of the game's app
//! (<https://github.com/InfinityMP/infinity-sdk/blob/main/docs/records.md>). The SDK finds it there for the boards it asks
//! itself, and has no question for it; this game's matches have a protocol of their own, so it is read here, in the same
//! way.

use crate::held::Held;
use crate::scoreboard::Line;
use fod_plugin::rooms::{ScoreAnswer, ScoreAsk, ScoreRow};
use infinity::Log;
use infinity::account::name_ok;
use infinity::http::{Http, Method, QUICK, Reply, is_local};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long it is believed what the list said of the server.
const KNOWN_FOR: Duration = Duration::from_secs(600);
/// A list that says there is none is asked again after this, and up to half as much more by chance: not all games at once.
const NONE_FOR: Duration = Duration::from_secs(120);
/// A list that does not say is asked again after this, and then less and less often, up to [`SILENT_FOR`].
const AGAIN: Duration = Duration::from_secs(5);
const SILENT_FOR: Duration = Duration::from_secs(60);
/// What the player is told when they open the leaderboards, and nobody knows where those are or there are none.
pub const NOT_FOUND: &str = "Leaderboards not found. Matches are kept and sent later, but late ones may not count.";
pub const NO_BOARDS: &str = "There are no leaderboards for this game right now.";

enum Job {
    /// Where is the server?
    Find,
    /// What the game asks, for the player with this name.
    Ask(u32, ScoreAsk, String),
    /// A match's final scoreboard, by the match's id, on this board, with the player's pass for this address.
    Report(String, String, u32, Vec<Line>, String),
    /// What became of the player's line in the match with this id, at this address.
    Verdict(String, String, String),
}

/// What the server answered.
pub enum Outcome {
    /// With a word for the player, when there is one to say.
    Scored(u32, ScoreAnswer, Option<&'static str>),
    /// The word on the player's line in a match: `{"state": "waiting" | "counted" | "refused", ...}`.
    Verdict(String, Result<Value, No>),
}

/// Why there is no answer.
#[derive(Debug)]
pub struct No {
    /// Another time there may be one. Otherwise the server will never take it.
    pub later: bool,
    /// For the log alone: it may name the server.
    pub why: String,
}

/// Where the leaderboards are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    At(String),
    /// Nobody said yet.
    Unknown,
    /// Beholder itself says that the game has none. It may be wrong for a while, so nothing is given up for it.
    Nowhere,
}

/// What is known of the server's address. One that was named is never asked for.
struct Finder {
    /// The list of the game.
    list: Option<String>,
    place: Place,
    asked: Instant,
    /// It is asked again then.
    next: Instant,
    misses: u32,
    /// The thread is to look for it.
    queued: bool,
}

impl Finder {
    /// `named`: an address, or empty for the one in the list of `game` at `beholder`.
    fn new(named: &str, beholder: &str, game: &str) -> Finder {
        let (named, now) = (infinity::base(named), Instant::now());
        let list = named.is_empty().then(|| format!("{}/v2/{game}/listings", beholder.trim_end_matches('/')));
        let place = if named.is_empty() { Place::Unknown } else { Place::At(named) };
        Finder { list, place, asked: now, next: now, misses: 0, queued: false }
    }

    fn due(&self, now: Instant) -> bool {
        self.list.is_some() && now >= self.next
    }

    /// `https://host[:port]`; from a list on this computer, `http` on it too.
    fn good(&self, address: &str) -> bool {
        let here = self.list.as_deref().is_some_and(is_local) && is_local(address);
        let rest = address.strip_prefix("https://").or(address.strip_prefix("http://").filter(|_| here));
        let part = |c: char| c.is_ascii_alphanumeric() || ".-:[]".contains(c);
        rest.is_some_and(|r| (1..=200).contains(&r.len()) && r.chars().all(part))
    }

    /// The list's answer. Only its own word that there is no server means that: not everything that answers is Beholder,
    /// and an older one does not say. An address that it named once stays when it names none any more.
    fn heard(&mut self, answer: Result<Reply, String>, now: Instant, log: &Log) {
        self.asked = now;
        let says = |r: &Reply| r.ok() && r.body["records"].is_string() || r.status == 404 && r.code() == "UNKNOWN_GAME";
        let known = matches!(self.place, Place::At(_));
        let (place, wait) = match answer {
            Ok(r) if says(&r) => {
                let named = r.body["records"].as_str().map(infinity::base).filter(|a| self.good(a));
                self.misses = 0;
                named.map_or_else(|| (Place::Nowhere, by_chance(NONE_FOR)), |a| (Place::At(a), KNOWN_FOR))
            }
            other => {
                let asked_for = other.ok().and_then(|r| r.retry_after).unwrap_or_default();
                let again = (AGAIN * (1 << self.misses.min(4))).max(asked_for).min(SILENT_FOR);
                self.misses += 1;
                (Place::Unknown, if known { SILENT_FOR } else { again })
            }
        };
        self.next = now + wait;
        if place != self.place && (!known || matches!(place, Place::At(_))) {
            self.place = place;
            match &self.place {
                Place::At(at) => log.line(&format!("the leaderboards are at {at}")),
                Place::Nowhere => log.line("the list names no leaderboards that this game can use: matches are kept"),
                Place::Unknown => {}
            }
        }
        if self.misses == 1 && !known {
            log.line("where the leaderboards are is not known: the list does not say it");
        }
    }

    /// The server did not answer there: it may have moved.
    fn missed(&mut self) {
        self.next = self.next.min(self.asked + SILENT_FOR);
    }
}

/// This, and up to half as much more.
fn by_chance(least: Duration) -> Duration {
    let chance = getrandom::u32().unwrap_or_default();
    least + least.mul_f64(f64::from(chance) / f64::from(u32::MAX) / 2.0)
}

pub struct Records {
    finder: Arc<Mutex<Finder>>,
    jobs: Sender<Job>,
    outcomes: Arc<Mutex<Vec<Outcome>>>,
    /// The matches it did not take yet.
    pub held: Held,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Records {
    /// `named`: the server's address, or empty for the one that the list of `game` at `beholder` names. `folder`: the
    /// mod's own.
    pub fn new(named: &str, beholder: &str, game: &str, folder: &Path, log: Log) -> Records {
        let finder = Arc::new(Mutex::new(Finder::new(named, beholder, game)));
        let (jobs, todo) = channel();
        let outcomes: Arc<Mutex<Vec<Outcome>>> = Arc::default();
        let worker = Worker { finder: finder.clone(), http: Http::default(), log: log.clone() };
        let done = outcomes.clone();
        if std::thread::Builder::new().name("records".into()).spawn(move || worker.work(&todo, &done)).is_err() {
            log.line("the leaderboards' thread could not start");
        }
        Records { finder, jobs, outcomes, held: Held::new(folder) }
    }

    fn give(&self, job: Job) {
        let _ = self.jobs.send(job);
    }

    /// Where the server is, as far as that is known now. When it is time to ask for that, it is asked for.
    pub fn place(&self) -> Place {
        let mut f = lock(&self.finder);
        if f.due(Instant::now()) && !f.queued {
            f.queued = true;
            self.give(Job::Find);
        }
        f.place.clone()
    }

    pub fn ask(&self, ticket: u32, ask: ScoreAsk, name: &str) {
        self.give(Job::Ask(ticket, ask, name.into()));
    }

    pub fn report(&self, at: &str, id: &str, board: u32, lines: Vec<Line>, pass: &str) {
        self.give(Job::Report(at.into(), id.into(), board, lines, pass.into()));
    }

    pub fn verdict(&self, at: &str, id: &str, pass: &str) {
        self.give(Job::Verdict(at.into(), id.into(), pass.into()));
    }

    /// What was answered since the last time.
    pub fn take(&self) -> Vec<Outcome> {
        std::mem::take(&mut *lock(&self.outcomes))
    }
}

/// What the thread has.
struct Worker {
    finder: Arc<Mutex<Finder>>,
    http: Http,
    log: Log,
}

impl Worker {
    fn work(&self, todo: &Receiver<Job>, done: &Mutex<Vec<Outcome>>) {
        for job in todo {
            let outcome = match job {
                Job::Find => {
                    self.find();
                    lock(&self.finder).queued = false;
                    continue;
                }
                Job::Ask(ticket, ask, name) => self.scored(ticket, &ask, &name),
                Job::Report(at, id, board, lines, pass) => {
                    let lines: Vec<Value> =
                        lines.iter().map(|l| json!({"name": l.name, "kills": l.kills, "deaths": l.deaths})).collect();
                    let body = json!({"match": id, "board": board, "lines": lines}).to_string();
                    let r = send(&self.http, Method::Post, &format!("{at}/v1/matches"), Some(&pass), Some(&body));
                    Outcome::Verdict(id, self.answered(r))
                }
                Job::Verdict(at, id, pass) => {
                    let r = send(&self.http, Method::Get, &format!("{at}/v1/matches/{id}"), Some(&pass), None);
                    Outcome::Verdict(id, self.answered(r))
                }
            };
            lock(done).push(outcome);
        }
    }

    /// Where the server is, asked for when it is time to.
    fn find(&self) -> Place {
        let list = {
            let f = lock(&self.finder);
            f.list.clone().filter(|_| f.due(Instant::now()))
        };
        if let Some(list) = list {
            let answer = self.http.send(Method::Get, &list, &[], None, QUICK);
            lock(&self.finder).heard(answer, Instant::now(), &self.log);
        }
        lock(&self.finder).place.clone()
    }

    fn answered<T>(&self, r: Result<T, No>) -> Result<T, No> {
        if matches!(&r, Err(no) if no.later) {
            lock(&self.finder).missed();
        }
        r
    }

    fn scored(&self, ticket: u32, ask: &ScoreAsk, name: &str) -> Outcome {
        // What the game records of a match is no question for the player.
        let word = |w| (!matches!(ask, ScoreAsk::Record { .. })).then_some(w);
        match self.find() {
            Place::At(at) => {
                let answer = self.answered(read(&self.http, &at, ask, name)).unwrap_or_else(|no| {
                    self.log.line(&no.why);
                    ScoreAnswer::Failed
                });
                Outcome::Scored(ticket, answer, None)
            }
            Place::Unknown => Outcome::Scored(ticket, ScoreAnswer::Failed, word(NOT_FOUND)),
            Place::Nowhere => Outcome::Scored(ticket, ScoreAnswer::Failed, word(NO_BOARDS)),
        }
    }
}

fn send(http: &Http, method: Method, url: &str, pass: Option<&str>, body: Option<&str>) -> Result<Value, No> {
    let auth = pass.map(|p| format!("Bearer {p}"));
    let headers: Vec<(&str, &str)> = auth.iter().map(|a| ("Authorization", a.as_str())).collect();
    answered(http.send(method, url, &headers, body.map(str::as_bytes), QUICK))
}

/// Only the records server's own word that something is wrong with the question is the last one: a pass may be good again
/// later, and what stands in front of the server is not the server.
fn answered(reply: Result<Reply, String>) -> Result<Value, No> {
    match reply {
        Ok(r) if r.ok() => Ok(r.body),
        Ok(r) => {
            let its = r.body["error"]["code"].is_string();
            let last = its && (400..500).contains(&r.status) && !matches!(r.status, 401 | 408 | 429);
            Err(No { later: !last, why: format!("the leaderboards said no: {} ({})", r.status, r.code()) })
        }
        Err(e) => Err(No { later: true, why: format!("the leaderboards cannot be reached: {e}") }),
    }
}

/// A row of the leaderboards, as the game keeps it: the kills are the score, and the deaths the first word kept
/// beside it.
fn row(r: &Value) -> Option<ScoreRow> {
    let number = |k: &str| r[k].as_u64();
    let name = r["name"].as_str().filter(|n| name_ok(n))?;
    let deaths = number("deaths")?.min(u64::from(u32::MAX)) as u32;
    let mut info = deaths.to_be_bytes().to_vec();
    info.resize(64, 0);
    Some(ScoreRow {
        name: name.into(),
        place: number("place")?.try_into().ok()?,
        rank: number("rank")?.try_into().ok()?,
        score: number("kills")?.try_into().ok()?,
        info,
        at: number("at")?.saturating_mul(1000),
    })
}

/// What the game asks of the boards. What it records of the player's career goes nowhere: a match counts by its final
/// scoreboard, which every player's game reports. The game hears the player's rank as it is.
fn read(http: &Http, url: &str, ask: &ScoreAsk, name: &str) -> Result<ScoreAnswer, No> {
    let get = |path: String| send(http, Method::Get, &format!("{url}{path}"), None, None);
    let total = |b: &Value| b["total"].as_u64().unwrap_or(0) as u32;
    let rows = |b: &Value| -> Vec<ScoreRow> { b["rows"].as_array().into_iter().flatten().filter_map(row).collect() };
    match ask {
        ScoreAsk::Record { board, .. } => {
            let b = get(format!("/v1/boards/{board}/players?names={name}"))?;
            Ok(ScoreAnswer::Recorded { rank: b["rows"][0]["rank"].as_u64().unwrap_or(0) as u32 })
        }
        ScoreAsk::Range { board, first, count } => {
            let b = get(format!("/v1/boards/{board}?first={first}&count={count}"))?;
            Ok(ScoreAnswer::Rows { rows: rows(&b).into_iter().map(Some).collect(), total: total(&b) })
        }
        ScoreAsk::Players { board, names } => {
            let asked: Vec<&str> = names.iter().map(String::as_str).filter(|n| name_ok(n)).collect();
            if asked.is_empty() {
                return Ok(ScoreAnswer::Rows { rows: vec![None; names.len()], total: 0 });
            }
            let b = get(format!("/v1/boards/{board}/players?names={}", asked.join(",")))?;
            // One for each name asked, in that order, whatever came back.
            let given = rows(&b);
            let of = |n: &String| given.iter().find(|r| r.name.eq_ignore_ascii_case(n)).cloned();
            Ok(ScoreAnswer::Rows { rows: names.iter().map(of).collect(), total: total(&b) })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_is_read_as_the_game_keeps_it() {
        let good = json!({"name": "Ann", "place": 2, "rank": 1, "kills": 30, "deaths": 258, "at": 7});
        let r = row(&good).expect("read");
        assert_eq!((r.name.as_str(), r.place, r.rank, r.score, r.at), ("Ann", 2, 1, 30, 7000));
        assert_eq!((r.info.len(), &r.info[..4]), (64, &[0, 0, 1, 2][..]));
        for (field, bad) in [("name", json!("A B/")), ("kills", json!(-1)), ("rank", Value::Null)] {
            let mut other = good.clone();
            other[field] = bad;
            assert!(row(&other).is_none(), "{field}");
        }
    }

    #[test]
    fn a_server_that_is_not_there_is_an_answer_too() {
        let folder = tempfile::tempdir().unwrap();
        let r = Records::new("http://127.0.0.1:9/", "https://nobody.invalid", "x", folder.path(), Log::default());
        assert_eq!(r.place(), Place::At("http://127.0.0.1:9".into()));
        r.ask(5, ScoreAsk::Range { board: 1, first: 1, count: 10 }, "Ann");
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            match r.take().pop() {
                Some(Outcome::Scored(5, ScoreAnswer::Failed, None)) => return,
                Some(_) => panic!("another answer"),
                None => assert!(Instant::now() < end, "no answer"),
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn the_list_says_where_the_server_is() {
        let (log, now) = (Log::default(), Instant::now());
        let after = |s| now + Duration::from_secs(s);
        let reply = |status, body| Ok(Reply { status, body, retry_after: None });
        let named = |a: &str| reply(200, json!({"items": [], "records": a}));
        let mut f = Finder::new("", "https://list.example.net/", "friendsofduty");
        assert_eq!(f.list.as_deref(), Some("https://list.example.net/v2/friendsofduty/listings"));
        // No word of it, from whoever that is, means that there is none.
        let silent = [
            Err("away".into()),
            reply(200, json!({"items": []})),
            reply(200, json!({"records": null})),
            reply(404, Value::Null),
            reply(503, json!({"error": {"code": "BUSY"}})),
        ];
        for (n, answer) in silent.into_iter().enumerate() {
            f.heard(answer, now, &log);
            assert_eq!(f.place, Place::Unknown);
            let wait = [5, 10, 20, 40, 60][n];
            assert!(!f.due(after(wait - 1)) && f.due(after(wait)), "less and less often");
        }
        // Its own word does, for a while.
        for none in [named(""), reply(404, json!({"error": {"code": "UNKNOWN_GAME"}}))] {
            f.heard(none, now, &log);
            assert_eq!(f.place, Place::Nowhere);
            assert!(!f.due(after(119)) && f.due(after(181)), "in minutes");
        }
        let waits: std::collections::HashSet<Duration> = (0..20).map(|_| by_chance(NONE_FOR)).collect();
        assert!(waits.len() > 1, "not all games at once");
        for odd in ["http://records.example.net", "http://127.0.0.1:80", "https://", "https://a/b", "https://a@b"] {
            f.heard(named(odd), now, &log);
            assert_eq!(f.place, Place::Nowhere, "{odd}");
        }
        let at = |a: &str| Place::At(a.into());
        f.heard(named("https://Records.example.net:8443/"), now, &log);
        assert_eq!(f.place, at("https://records.example.net:8443"));
        assert!(!f.due(after(599)) && f.due(after(600)));
        // The server does not answer there: the list is asked sooner. The address stays while the list says none.
        f.missed();
        assert!(!f.due(after(59)) && f.due(after(60)));
        for nothing in [Err("away".into()), named("")] {
            f.heard(nothing, now, &log);
            assert_eq!(f.place, at("https://records.example.net:8443"));
        }
        f.heard(named("https://moved.example.net"), now, &log);
        assert_eq!(f.place, at("https://moved.example.net"));
        // One that was named is that one.
        assert!(!Finder::new("https://mine.example.net", "https://list.example.net", "x").due(after(9999)));
    }

    #[test]
    fn only_the_servers_own_no_is_the_last_word() {
        let later = |status, body| answered(Ok(Reply { status, body, retry_after: None })).unwrap_err().later;
        let code = |c: &str| json!({"error": {"code": c}});
        assert!(!later(400, code("NOT_IN_MATCH")) && !later(404, code("NO_MATCH")));
        assert!(later(401, code("TOKEN_INVALID")) && later(429, code("RATE_LIMITED")) && later(503, code("BUSY")));
        assert!(later(404, Value::Null) && later(301, Value::Null) && later(502, Value::Null));
        assert!(answered(Err("away".into())).unwrap_err().later);
    }
}
