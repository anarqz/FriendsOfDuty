//! Matches whose final scoreboard no records server took yet, in a file of the mod's data folder: until it is known where
//! the leaderboards are, and across restarts of the game.

use crate::scoreboard::Line;
use serde_json::{Value, json};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const FILE: &str = "matches.json";
/// The most that are kept, and for how many seconds.
const MOST: usize = 200;
const KEPT: u64 = 30 * 24 * 3600;
/// No copy of the game writes the file for that long.
const ABANDONED: Duration = Duration::from_secs(3600);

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
    /// What is too old goes now: nobody may play for long after.
    pub fn new(folder: &Path) -> Held {
        let held = Held(folder.join(FILE));
        // And what a copy of the game that ended in the middle of it left half written.
        for f in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let name = f.file_name().to_string_lossy().into_owned();
            let half = name.starts_with("matches.") && name.ends_with(".new");
            let age = f.metadata().and_then(|m| m.modified()).ok().and_then(|at| at.elapsed().ok());
            if half && age.is_some_and(|a| a > ABANDONED) {
                let _ = std::fs::remove_file(f.path());
            }
        }
        if let Ok((all, true)) = held.all() {
            let _ = held.write(all);
        }
        held
    }

    /// What is kept, and whether there is more in the file, which is too old or makes no sense: that is not kept. A file
    /// that cannot be read now is an error, and nothing may be written over it.
    fn all(&self) -> Result<(Vec<Value>, bool), String> {
        let kept = match std::fs::read(&self.0) {
            Ok(kept) => kept,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok((Vec::new(), false)),
            Err(e) => return Err(format!("{}: {e}", self.0.display())),
        };
        let Ok(Value::Array(mut all)) = serde_json::from_slice(&kept) else { return Ok((Vec::new(), true)) };
        let (now, before) = (unix(), all.len());
        all.retain(|m| m["at"].as_u64().is_some_and(|at| at.saturating_add(KEPT) > now));
        let more = all.len() < before;
        Ok((all, more))
    }

    /// The file is another one from one moment to the next, and never half written, also when the game runs twice.
    fn write(&self, all: Vec<Value>) -> Result<(), String> {
        let wrong = |e: std::io::Error| format!("{}: {e}", self.0.display());
        if all.is_empty() {
            return std::fs::remove_file(&self.0).map_err(wrong);
        }
        let new = self.0.with_extension(format!("{}.new", std::process::id()));
        let swapped = std::fs::write(&new, Value::Array(all).to_string()).and_then(|()| std::fs::rename(&new, &self.0));
        swapped.map_err(|e| {
            let _ = std::fs::remove_file(&new);
            wrong(e)
        })
    }

    /// This player's, the oldest first.
    pub fn of(&self, name: &str) -> Vec<Match> {
        let all = self.all().unwrap_or_default().0;
        all.iter().filter_map(read).filter(|m| m.name.eq_ignore_ascii_case(name)).collect()
    }

    pub fn keep(&self, m: &Match) -> Result<(), String> {
        let mut all = self.all()?.0;
        let lines: Vec<Value> = m.lines.iter().map(|l| json!([l.name, l.kills, l.deaths])).collect();
        all.push(json!({"match": m.id, "board": m.board, "name": m.name, "lines": lines, "at": unix()}));
        let over = all.len().saturating_sub(MOST);
        all.drain(..over);
        self.write(all)
    }

    /// This player's report of the match needs no keeping any more. Another's on this computer does.
    pub fn done(&self, id: &str, name: &str) -> Result<(), String> {
        let mut all = self.all()?.0;
        let before = all.len();
        let its = |m: &Value| m["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name));
        all.retain(|m| m["match"].as_str() != Some(id) || !its(m));
        if all.len() < before { self.write(all) } else { Ok(()) }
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
        held.done("nothing", "Ann").unwrap();
        let (a, b, z) = (a_match("a", "Ann"), a_match("b", "Ann"), a_match("z", "Zoe"));
        for m in [&a, &z, &b] {
            held.keep(m).unwrap();
        }
        // Another run of the game, and another player's.
        let held = Held::new(folder.path());
        assert_eq!((held.of("ANN"), held.of("Zoe")), (vec![a, b.clone()], vec![z]));
        held.done("a", "ann").unwrap();
        assert_eq!(held.of("Ann"), [b]);
        held.done("b", "Ann").unwrap();
        held.done("z", "Zoe").unwrap();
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
        // The next start of the game takes them off the disk, and what is damaged too.
        Held::new(folder.path());
        assert!(!file.exists());
        std::fs::write(&file, b"[{\"match\"").unwrap();
        held.keep(&a_match("new", "Ann")).unwrap();
        assert_eq!(held.of("Ann").len(), 1);
        std::fs::write(&file, b"[{\"match\"").unwrap();
        Held::new(folder.path());
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
    }

    #[test]
    fn one_players_match_is_not_the_others() {
        let folder = tempfile::tempdir().unwrap();
        let held = Held::new(folder.path());
        // Both played it on this computer, in two copies of the game.
        let (ann, zoe) = (a_match("a", "Ann"), a_match("a", "Zoe"));
        held.keep(&ann).unwrap();
        held.keep(&zoe).unwrap();
        held.done("a", "Ann").unwrap();
        assert_eq!((held.of("Ann"), held.of("Zoe")), (vec![], vec![zoe]));
    }

    #[test]
    fn a_file_is_whole_at_every_moment_and_never_written_over_unread() {
        let folder = tempfile::tempdir().unwrap();
        let (held, file) = (Held::new(folder.path()), folder.path().join(FILE));
        // What another copy of the game is just writing is not touched.
        let others = file.with_extension("0.new");
        std::fs::write(&others, b"[").unwrap();
        held.keep(&a_match("a", "Ann")).unwrap();
        std::thread::scope(|s| {
            let writing = s.spawn(|| (0..200).filter(|n| held.keep(&a_match(&n.to_string(), "Ann")).is_ok()).count());
            while !writing.is_finished() {
                if let Ok(now) = std::fs::read(&file) {
                    assert!(serde_json::from_slice::<Value>(&now).is_ok(), "half a file");
                }
            }
            assert!(writing.join().unwrap() > 0);
        });
        assert_eq!(std::fs::read(&others).unwrap(), b"[");
        Held::new(folder.path());
        assert!(others.exists(), "it may still be at it");
        let old = SystemTime::now() - ABANDONED * 2;
        std::fs::File::options().write(true).open(&others).unwrap().set_modified(old).unwrap();
        Held::new(folder.path());
        assert!(!others.exists());
        // A file that is there and cannot be read: a folder in its place.
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert!(held.keep(&a_match("b", "Ann")).is_err() && held.done("a", "Ann").is_err());
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1, "nothing half done is left");
    }
}
