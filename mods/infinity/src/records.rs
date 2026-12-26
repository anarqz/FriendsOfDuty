//! The game's leaderboards: Friends of Duty's own records server (`crates/fod-records`). It is asked on a thread of its
//! own, so nobody waits for it; the passes that say who reports are the Infinity SDK's.

use crate::scoreboard::Line;
use fod_plugin::rooms::{ScoreAnswer, ScoreAsk, ScoreRow};
use infinity::Log;
use infinity::account::name_ok;
use infinity::http::{Http, Method, QUICK, Reply};
use serde_json::{Value, json};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

enum Job {
    /// What the game asks, for the player with this name.
    Ask(u32, ScoreAsk, String),
    /// A match's final scoreboard, by the match's id, on this board, with the player's pass.
    Report(String, u32, Vec<Line>, String),
    /// What became of the player's line in the match with this id.
    Verdict(String, String),
}

/// What the server answered.
pub enum Outcome {
    Scored(u32, ScoreAnswer),
    /// The word on the player's line in a match: `{"state": "waiting" | "counted" | "refused", ...}`.
    Verdict(String, Result<Value, String>),
}

pub struct Records {
    /// The server's address: the passes for it are made out to it.
    pub url: String,
    jobs: Sender<Job>,
    outcomes: Arc<Mutex<Vec<Outcome>>>,
}

impl Records {
    pub fn new(url: &str, log: Log) -> Records {
        let url = infinity::base(url);
        let (jobs, todo) = channel();
        let outcomes: Arc<Mutex<Vec<Outcome>>> = Arc::default();
        let (at, done, words) = (url.clone(), outcomes.clone(), log.clone());
        let work = move || work(&at, &todo, &done, &words);
        if std::thread::Builder::new().name("records".into()).spawn(work).is_err() {
            log.line("the leaderboards' thread could not start");
        }
        Records { url, jobs, outcomes }
    }

    fn give(&self, job: Job) {
        let _ = self.jobs.send(job);
    }

    pub fn ask(&self, ticket: u32, ask: ScoreAsk, name: &str) {
        self.give(Job::Ask(ticket, ask, name.into()));
    }

    pub fn report(&self, id: &str, board: u32, lines: Vec<Line>, pass: &str) {
        self.give(Job::Report(id.into(), board, lines, pass.into()));
    }

    pub fn verdict(&self, id: &str, pass: &str) {
        self.give(Job::Verdict(id.into(), pass.into()));
    }

    /// What was answered since the last time.
    pub fn take(&self) -> Vec<Outcome> {
        std::mem::take(&mut *self.outcomes.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

fn work(url: &str, todo: &Receiver<Job>, done: &Mutex<Vec<Outcome>>, log: &Log) {
    let http = Http::default();
    for job in todo {
        let outcome = match job {
            Job::Ask(ticket, ask, name) => {
                let answer = read(&http, url, &ask, &name).unwrap_or_else(|why| {
                    log.line(&why);
                    ScoreAnswer::Failed
                });
                Outcome::Scored(ticket, answer)
            }
            Job::Report(id, board, lines, pass) => {
                let lines: Vec<Value> =
                    lines.iter().map(|l| json!({"name": l.name, "kills": l.kills, "deaths": l.deaths})).collect();
                let body = json!({"match": id, "board": board, "lines": lines}).to_string();
                let r = send(&http, Method::Post, &format!("{url}/v1/matches"), Some(&pass), Some(&body));
                Outcome::Verdict(id, r)
            }
            Job::Verdict(id, pass) => {
                let r = send(&http, Method::Get, &format!("{url}/v1/matches/{id}"), Some(&pass), None);
                Outcome::Verdict(id, r)
            }
        };
        done.lock().unwrap_or_else(|e| e.into_inner()).push(outcome);
    }
}

fn send(http: &Http, method: Method, url: &str, pass: Option<&str>, body: Option<&str>) -> Result<Value, String> {
    let auth = pass.map(|p| format!("Bearer {p}"));
    let headers: Vec<(&str, &str)> = auth.iter().map(|a| ("Authorization", a.as_str())).collect();
    answered(http.send(method, url, &headers, body.map(str::as_bytes), QUICK))
}

/// Why, for the log alone: it may name the server.
fn answered(reply: Result<Reply, String>) -> Result<Value, String> {
    match reply {
        Ok(r) if r.ok() => Ok(r.body),
        Ok(r) => Err(format!("the leaderboards said no: {} ({})", r.status, r.code())),
        Err(e) => Err(format!("the leaderboards cannot be reached: {e}")),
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
fn read(http: &Http, url: &str, ask: &ScoreAsk, name: &str) -> Result<ScoreAnswer, String> {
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
        let r = Records::new("http://127.0.0.1:9/", Log::default());
        assert_eq!(r.url, "http://127.0.0.1:9");
        r.ask(5, ScoreAsk::Range { board: 1, first: 1, count: 10 }, "Ann");
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            match r.take().pop() {
                Some(Outcome::Scored(5, ScoreAnswer::Failed)) => return,
                Some(_) => panic!("another answer"),
                None => assert!(std::time::Instant::now() < end, "no answer"),
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}
