//! Matches whose final scoreboard no records server took yet, in a file of the mod's data folder: until it is known where
//! the leaderboards are, and across restarts of the game.

use crate::scoreboard::Line;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const FILE: &str = "matches.json";
/// The most that are kept, and for how many seconds.
const MOST: usize = 200;
const KEPT: u64 = 30 * 24 * 3600;

/// A match to report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match {
    pub id: String,
    pub board: u32,
    pub lines: Vec<Line>,
    /// Who played it: nobody else may report it.
    pub name: String,
}

pub struct Held(PathBuf);

fn unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn read(v: &Value) -> Option<Match> {
    let text = |v: &Value| v.as_str().map(String::from);
    let number = |v: &Value| v.as_u64()?.try_into().ok();
    let line = |l: &Value| Some(Line { name: text(&l[0])?, kills: number(&l[1])?, deaths: number(&l[2])? });
    Some(Match {
        id: text(&v["match"])?,
        board: v["board"].as_u64()?.try_into().ok()?,
        lines: v["lines"].as_array()?.iter().map(line).collect::<Option<_>>()?,
        name: text(&v["name"])?,
    })
}

impl Held {
    pub fn new(folder: &Path) -> Held {
        Held(folder.join(FILE))
    }

    fn all(&self) -> Vec<Value> {
        let Ok(kept) = std::fs::read(&self.0) else { return Vec::new() };
        let Ok(Value::Array(mut all)) = serde_json::from_slice(&kept) else {
            // Not written over: somebody may still make sense of it.
            let _ = std::fs::rename(&self.0, self.0.with_extension("damaged"));
            return Vec::new();
        };
        let now = unix();
        all.retain(|m| m["at"].as_u64().is_some_and(|at| at + KEPT > now));
        all
    }

    fn write(&self, all: Vec<Value>) -> Result<(), String> {
        let wrong = |e: std::io::Error| format!("{}: {e}", self.0.display());
        if all.is_empty() {
            return std::fs::remove_file(&self.0).map_err(wrong);
        }
        let new = self.0.with_extension("new");
        std::fs::write(&new, Value::Array(all).to_string()).map_err(wrong)?;
        std::fs::rename(&new, &self.0).map_err(wrong)
    }

    /// This player's, the oldest first.
    pub fn of(&self, name: &str) -> Vec<Match> {
        self.all().iter().filter_map(read).filter(|m| m.name.eq_ignore_ascii_case(name)).collect()
    }

    pub fn keep(&self, m: &Match) -> Result<(), String> {
        let mut all = self.all();
        let lines: Vec<Value> = m.lines.iter().map(|l| json!([l.name, l.kills, l.deaths])).collect();
        all.push(json!({"match": m.id, "board": m.board, "name": m.name, "lines": lines, "at": unix()}));
        let over = all.len().saturating_sub(MOST);
        all.drain(..over);
        self.write(all)
    }

    /// This one needs no keeping any more.
    pub fn done(&self, id: &str) {
        let mut all = self.all();
        let before = all.len();
        all.retain(|m| m["match"].as_str() != Some(id));
        if all.len() < before {
            let _ = self.write(all);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a_match(id: &str, name: &str) -> Match {
        let line = |name: &str, kills| Line { name: name.into(), kills, deaths: 2 };
        Match { id: id.into(), board: 1, lines: vec![line(name, 7), line("Bob", 0)], name: name.into() }
    }

    #[test]
    fn matches_stay_until_they_are_done() {
        let folder = tempfile::tempdir().unwrap();
        let held = Held::new(folder.path());
        assert!(held.of("Ann").is_empty());
        held.done("nothing");
        let (a, b, z) = (a_match("a", "Ann"), a_match("b", "Ann"), a_match("z", "Zoe"));
        for m in [&a, &z, &b] {
            held.keep(m).unwrap();
        }
        // Another run of the game, and another player's.
        let held = Held::new(folder.path());
        assert_eq!((held.of("ANN"), held.of("Zoe")), (vec![a, b.clone()], vec![z]));
        held.done("a");
        assert_eq!(held.of("Ann"), [b]);
        held.done("b");
        held.done("z");
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0, "nothing is left behind");
    }

    #[test]
    fn there_is_an_end_to_them_and_damage_stops_nothing() {
        let folder = tempfile::tempdir().unwrap();
        let (held, file) = (Held::new(folder.path()), folder.path().join(FILE));
        for n in 0..MOST + 3 {
            held.keep(&a_match(&n.to_string(), "Ann")).unwrap();
        }
        let all = held.of("Ann");
        assert_eq!((all.len(), all[0].id.as_str()), (MOST, "3"), "the oldest go");
        let old = json!([{"match": "x", "board": 0, "name": "Ann", "lines": [], "at": unix() - KEPT - 1}]);
        std::fs::write(&file, old.to_string()).unwrap();
        assert!(held.of("Ann").is_empty());
        std::fs::write(&file, b"[{\"match\"").unwrap();
        held.keep(&a_match("new", "Ann")).unwrap();
        assert_eq!(held.of("Ann").len(), 1);
        assert!(folder.path().join("matches.damaged").exists());
    }
}
