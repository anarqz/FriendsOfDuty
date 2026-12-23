//! The one SQLite file: each player's career on each board, the sum of the matches that counted, and what each of them
//! gave, for the boards of a month.
//!
//! Of a player it holds the gamertag and their kills and deaths. No address, no PIN, no account.

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::path::Path;

pub type Result<T> = rusqlite::Result<T>;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS careers (
    board  INTEGER NOT NULL,
    key    TEXT NOT NULL,              -- the gamertag in lower case
    name   TEXT NOT NULL,
    kills  INTEGER NOT NULL,
    deaths INTEGER NOT NULL,
    at     INTEGER NOT NULL,           -- Unix seconds, as everywhere
    PRIMARY KEY (board, key)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS careers_rank ON careers(board, kills DESC, deaths, at);
CREATE TABLE IF NOT EXISTS gains (     -- what a record added: the boards of a month
    board  INTEGER NOT NULL,
    key    TEXT NOT NULL,
    kills  INTEGER NOT NULL,
    deaths INTEGER NOT NULL,
    at     INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS gains_month ON gains(board, at);
CREATE INDEX IF NOT EXISTS gains_player ON gains(key);
";

/// The most kills or deaths one match may give: more than a long match gives.
pub const MOST_GAINED: u64 = 500;
/// The most a career may hold.
pub const MOST: u64 = 100_000_000;

/// A row of a board.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Row {
    /// Its place in the list, one after another, and its rank, which equal kills share.
    pub place: u32,
    pub rank: u32,
    pub name: String,
    pub kills: u64,
    pub deaths: u64,
    pub at: u64,
}

/// A line of a month's board, as the Infinity Launcher reads it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Line {
    pub place: u32,
    pub name: String,
    pub value: u64,
}

pub struct Store {
    db: Connection,
}

/// A line of a board in the standard way: players with the same kills share a place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Standing {
    pub place: u32,
    pub name: String,
    pub kills: u64,
    pub deaths: u64,
    pub at: u64,
}

/// What a board counts: the whole career, or what was gained from one second until another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Span {
    Ever,
    Gained(u64, u64),
}

impl Span {
    /// `ever`, `month`, `last-month`, or a month by its name: `2026-12`.
    pub fn read(period: &str, now: u64) -> Option<Span> {
        let gained = |(from, to)| Some(Span::Gained(from, to));
        match period {
            "ever" => Some(Span::Ever),
            "month" => gained(month(now, 0)),
            "last-month" => gained(month(now, 1)),
            _ => {
                let (y, m) = period.split_once('-')?;
                let digits = |t: &str, n: usize| t.len() == n && t.bytes().all(|b| b.is_ascii_digit());
                let (y, m) = (digits(y, 4) && digits(m, 2)).then(|| (y.parse::<i64>(), m.parse::<i64>()))?;
                let (y, m) = (y.ok()?, m.ok().filter(|m| (1..=12).contains(m))?);
                let at = y * 12 + m - 1;
                (y >= 1970).then_some(())?;
                gained((month_start(at), month_start(at + 1)))
            }
        }
    }
}

/// The first second of the month `back` months before the one of `now`, and of the month after it.
pub fn month(now: u64, back: u32) -> (u64, u64) {
    let at = month_of(now) - i64::from(back);
    (month_start(at), month_start(at + 1))
}

/// The months from the year 0 to the one of `now`.
fn month_of(now: u64) -> i64 {
    let days = now / 86_400;
    // Days to a date, from Howard Hinnant's algorithm.
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    y * 12 + (m - 1)
}

/// The first second of that month.
fn month_start(months: i64) -> u64 {
    let (y, m) = (months.div_euclid(12), months.rem_euclid(12) + 1);
    // A date to days, the same way back.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    ((era * 146_097 + doe - 719_468) * 86_400).max(0) as u64
}

/// The lines a span has, before they are put in order. ?1 the board, ?2 and ?3 the span.
fn lines_of(span: Span) -> (&'static str, i64, i64) {
    match span {
        Span::Ever => {
            let all = "SELECT key, name, kills, deaths, at FROM careers WHERE board = ?1 AND at >= ?2 AND at < ?3";
            (all, 0, i64::MAX)
        }
        Span::Gained(from, to) => (
            "SELECT g.key AS key, c.name AS name, SUM(g.kills) AS kills, SUM(g.deaths) AS deaths, MAX(g.at) AS at
             FROM gains g JOIN careers c ON c.board = g.board AND c.key = g.key
             WHERE g.board = ?1 AND g.at >= ?2 AND g.at < ?3 GROUP BY g.key HAVING SUM(g.kills) > 0",
            from as i64,
            to as i64,
        ),
    }
}

impl Store {
    pub fn open(path: &Path) -> Result<Store> {
        Store::with(Connection::open(path)?)
    }

    pub fn in_memory() -> Result<Store> {
        Store::with(Connection::open_in_memory()?)
    }

    fn with(db: Connection) -> Result<Store> {
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "busy_timeout", 5000)?;
        db.execute_batch(SCHEMA)?;
        Ok(Store { db })
    }

    /// Adds what a match that counted gave a player: at most [`MOST_GAINED`] of each, and a career holds at most
    /// [`MOST`]. The rank it has now.
    pub fn add(&mut self, board: u32, name: &str, kills: u64, deaths: u64, now: u64) -> Result<u32> {
        let key = name.to_lowercase();
        let t = self.db.transaction()?;
        let old: Option<(u64, u64)> = t
            .query_row("SELECT kills, deaths FROM careers WHERE board = ?1 AND key = ?2", params![board, key], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
        let (was_kills, was_deaths) = old.unwrap_or((0, 0));
        let (more_kills, more_deaths) = (kills.min(MOST_GAINED), deaths.min(MOST_GAINED));
        let (kills, deaths) = ((was_kills + more_kills).min(MOST), (was_deaths + more_deaths).min(MOST));
        t.execute(
            "INSERT INTO careers (board, key, name, kills, deaths, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (board, key) DO UPDATE SET name = ?3, kills = ?4, deaths = ?5, at = ?6",
            params![board, key, name, kills, deaths, now],
        )?;
        if more_kills + more_deaths > 0 {
            t.execute(
                "INSERT INTO gains (board, key, kills, deaths, at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![board, key, more_kills, more_deaths, now],
            )?;
        }
        let rank = t.query_row(
            "SELECT 1 + COUNT(*) FROM careers WHERE board = ?1 AND kills > ?2",
            params![board, kills],
            |r| r.get(0),
        )?;
        t.commit()?;
        Ok(rank)
    }

    /// How many players a board has.
    pub fn total(&self, board: u32) -> Result<u32> {
        self.db.query_row("SELECT COUNT(*) FROM careers WHERE board = ?1", [board], |r| r.get(0))
    }

    /// `count` rows from the place `first` (1 is the best).
    pub fn range(&self, board: u32, first: u32, count: u32) -> Result<Vec<Row>> {
        let mut q = self.db.prepare_cached(
            "SELECT place, rank, name, kills, deaths, at FROM (
                SELECT ROW_NUMBER() OVER (ORDER BY kills DESC, deaths, at, key) AS place,
                       RANK() OVER (ORDER BY kills DESC) AS rank, name, kills, deaths, at
                FROM careers WHERE board = ?1)
             WHERE place >= ?2 ORDER BY place LIMIT ?3",
        )?;
        q.query_map(params![board, first.max(1), count], row)?.collect()
    }

    /// The rows of these players, in that order; `None` for one with no career here.
    pub fn players(&self, board: u32, names: &[String]) -> Result<Vec<Option<Row>>> {
        let mut q = self.db.prepare_cached(
            "SELECT place, rank, name, kills, deaths, at FROM (
                SELECT ROW_NUMBER() OVER (ORDER BY kills DESC, deaths, at, key) AS place,
                       RANK() OVER (ORDER BY kills DESC) AS rank, key, name, kills, deaths, at
                FROM careers WHERE board = ?1)
             WHERE key = ?2",
        )?;
        names.iter().map(|n| q.query_row(params![board, n.to_lowercase()], row).optional()).collect()
    }

    /// `count` lines from the `first` on (1 is the best), and how many there are.
    pub fn standings(&self, board: u32, span: Span, first: u32, count: u32) -> Result<(Vec<Standing>, u32)> {
        let (lines, from, to) = lines_of(span);
        let total = format!("SELECT COUNT(*) FROM ({lines})");
        let total = self.db.prepare_cached(&total)?.query_row(params![board, from, to], |r| r.get(0))?;
        let mut q = self.db.prepare_cached(&format!(
            "SELECT place, name, kills, deaths, at FROM (
                SELECT ROW_NUMBER() OVER (ORDER BY kills DESC, deaths, at, key) AS n,
                       RANK() OVER (ORDER BY kills DESC) AS place, name, kills, deaths, at FROM ({lines}))
             WHERE n >= ?4 ORDER BY n LIMIT ?5"
        ))?;
        let some = q.query_map(params![board, from, to, first, count], standing)?.collect::<Result<_>>()?;
        Ok((some, total))
    }

    /// A player's line, and how many there are. None: they have none there.
    pub fn standing(&self, board: u32, span: Span, name: &str) -> Result<Option<(Standing, u32)>> {
        let (lines, from, to) = lines_of(span);
        let mut q = self.db.prepare_cached(&format!(
            "SELECT place, name, kills, deaths, at, total FROM (
                SELECT RANK() OVER (ORDER BY kills DESC) AS place, COUNT(*) OVER () AS total, key, name, kills, deaths, at
                FROM ({lines})) WHERE key = ?4"
        ))?;
        let its = |r: &rusqlite::Row| Ok((standing(r)?, r.get(5)?));
        q.query_row(params![board, from, to, name.to_lowercase()], its).optional()
    }

    /// The kills gained in a month (`back` months before the one of `now`), best first.
    pub fn months(&self, board: u32, back: u32, now: u64, limit: u32) -> Result<Vec<Line>> {
        let (from, to) = month(now, back);
        let mut q = self.db.prepare_cached(
            "SELECT c.name, SUM(g.kills) AS v FROM gains g JOIN careers c ON c.board = g.board AND c.key = g.key
             WHERE g.board = ?1 AND g.at >= ?2 AND g.at < ?3 GROUP BY g.key HAVING v > 0
             ORDER BY v DESC, MIN(g.at), g.key LIMIT ?4",
        )?;
        let lines = q.query_map(params![board, from, to, limit], |r| Ok((r.get::<_, String>(0)?, r.get(1)?)))?;
        let lines: Vec<(String, u64)> = lines.collect::<Result<_>>()?;
        Ok(lines.into_iter().zip(1..).map(|((name, value), place)| Line { place, name, value }).collect())
    }

    /// A player's career and month, as the Infinity Launcher reads it. None for one never seen.
    pub fn player(&self, board: u32, name: &str, now: u64) -> Result<Option<serde_json::Value>> {
        let Some(Some(r)) = self.players(board, &[name.to_string()])?.pop() else { return Ok(None) };
        let (from, to) = month(now, 0);
        let key = name.to_lowercase();
        let month: Option<(u32, u64)> = self
            .db
            .query_row(
                "WITH m AS (SELECT key, SUM(kills) AS v, MIN(at) AS first FROM gains
                            WHERE board = ?1 AND at >= ?2 AND at < ?3 GROUP BY key HAVING v > 0)
                 SELECT (SELECT COUNT(*) FROM m o WHERE o.v > m.v OR (o.v = m.v AND (o.first < m.first
                         OR (o.first = m.first AND o.key < m.key)))) + 1, v FROM m WHERE key = ?4",
                params![board, from, to, key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let (month_place, month_points) = month.unwrap_or((0, 0));
        Ok(Some(serde_json::json!({
            "name": r.name, "kills": r.kills, "deaths": r.deaths, "rank": r.rank, "place": r.place,
            "month_place": month_place, "month_points": month_points,
        })))
    }

    /// Everything kept of a player, as JSON.
    pub fn export(&self, name: &str) -> Result<Option<serde_json::Value>> {
        let key = name.to_lowercase();
        let mut q =
            self.db.prepare("SELECT board, name, kills, deaths, at FROM careers WHERE key = ?1 ORDER BY board")?;
        let careers: Vec<serde_json::Value> = q
            .query_map([&key], |r| {
                Ok(serde_json::json!({"board": r.get::<_, u32>(0)?, "name": r.get::<_, String>(1)?,
                    "kills": r.get::<_, u64>(2)?, "deaths": r.get::<_, u64>(3)?, "at": r.get::<_, u64>(4)?}))
            })?
            .collect::<Result<_>>()?;
        if careers.is_empty() {
            return Ok(None);
        }
        let mut q = self.db.prepare("SELECT board, kills, deaths, at FROM gains WHERE key = ?1 ORDER BY at")?;
        let gains: Vec<serde_json::Value> = q
            .query_map([&key], |r| {
                Ok(serde_json::json!({"board": r.get::<_, u32>(0)?, "kills": r.get::<_, u64>(1)?,
                    "deaths": r.get::<_, u64>(2)?, "at": r.get::<_, u64>(3)?}))
            })?
            .collect::<Result<_>>()?;
        Ok(Some(serde_json::json!({"careers": careers, "gains": gains})))
    }

    /// Forgets a player. False if there was nothing of them.
    pub fn delete(&mut self, name: &str) -> Result<bool> {
        let key = name.to_lowercase();
        let t = self.db.transaction()?;
        let n = t.execute("DELETE FROM careers WHERE key = ?1", [&key])?;
        t.execute("DELETE FROM gains WHERE key = ?1", [&key])?;
        t.commit()?;
        Ok(n > 0)
    }

    /// A copy of the database, also while the server runs.
    pub fn backup(&self, to: &Path) -> Result<()> {
        self.db.execute("VACUUM INTO ?1", [to.to_string_lossy()]).map(|_| ())
    }
}

fn row(r: &rusqlite::Row) -> Result<Row> {
    Ok(Row { place: r.get(0)?, rank: r.get(1)?, name: r.get(2)?, kills: r.get(3)?, deaths: r.get(4)?, at: r.get(5)? })
}

fn standing(r: &rusqlite::Row) -> Result<Standing> {
    Ok(Standing { place: r.get(0)?, name: r.get(1)?, kills: r.get(2)?, deaths: r.get(3)?, at: r.get(4)? })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-21 12:00 UTC.
    const NOW: u64 = 1_797_854_400;

    #[test]
    fn months_begin_where_the_calendar_says() {
        // 2026-12-01 and 2027-01-01.
        assert_eq!(month(NOW, 0), (1_796_083_200, 1_798_761_600));
        // 2026-11-01, and across a year: 2026-01-01.
        assert_eq!(month(NOW, 1).0, 1_793_491_200);
        assert_eq!(month(NOW, 11).0, 1_767_225_600);
        assert_eq!(month(0, 0), (0, 2_678_400));
    }

    #[test]
    fn spans_are_read_by_name() {
        let read = |p: &str| Span::read(p, NOW);
        assert_eq!(read("ever"), Some(Span::Ever));
        assert_eq!(read("month"), Some(Span::Gained(1_796_083_200, 1_798_761_600)));
        assert_eq!(read("2026-12"), read("month"));
        assert_eq!(read("2026-11"), read("last-month"));
        assert_eq!(read("1970-01"), Some(Span::Gained(0, 2_678_400)));
        for wrong in ["", "week", "2026-13", "2026-00", "2026-1", "+026-12", "1969-12", "2026-w48", "12-2026"] {
            assert_eq!(read(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn standings_share_places() {
        let mut s = Store::in_memory().unwrap();
        s.add(0, "Old", 50, 1, month(NOW, 1).0).unwrap();
        for (name, kills, deaths) in [("Ann", 10, 4), ("Bob", 30, 9), ("Cid", 10, 2), ("Dee", 0, 3)] {
            s.add(0, name, kills, deaths, NOW).unwrap();
        }
        let of = |span, first, count| {
            let (lines, total) = s.standings(0, span, first, count).unwrap();
            (lines.into_iter().map(|l| (l.place, l.name, l.kills, l.deaths)).collect::<Vec<_>>(), total)
        };
        let line = |place, name: &str, kills, deaths| (place, name.to_string(), kills, deaths);
        let ever = vec![line(1, "Old", 50, 1), line(2, "Bob", 30, 9), line(3, "Cid", 10, 2), line(3, "Ann", 10, 4)];
        assert_eq!(of(Span::Ever, 1, 4), (ever, 5));
        // Nobody is on a month's board for deaths alone.
        let now = Span::read("month", NOW).unwrap();
        assert_eq!(of(now, 2, 10), (vec![line(2, "Cid", 10, 2), line(2, "Ann", 10, 4)], 3));
        assert_eq!(of(now, 9, 10), (vec![], 3));
        assert_eq!(of(Span::read("last-month", NOW).unwrap(), 1, 10), (vec![line(1, "Old", 50, 1)], 1));
        let (ann, total) = s.standing(0, now, "ANN").unwrap().unwrap();
        assert_eq!((ann.place, ann.kills, ann.at, total), (2, 10, NOW, 3));
        assert_eq!(s.standing(0, now, "old").unwrap(), None);
        assert_eq!(s.standing(0, Span::Ever, "nobody").unwrap(), None);
    }

    #[test]
    fn careers_grow_and_rank() {
        let mut s = Store::in_memory().unwrap();
        assert_eq!(s.add(0, "Ann", 6, 3, NOW).unwrap(), 1);
        assert_eq!(s.add(0, "Bob", 30, 9, NOW + 1).unwrap(), 1);
        assert_eq!(s.add(0, "Cid", 10, 2, NOW + 2).unwrap(), 2);
        // Each match adds to the career, by a bounded amount.
        assert_eq!(s.add(0, "ann", 4, 1, NOW + 3).unwrap(), 2);
        s.add(0, "Dee", 100_000, 0, NOW + 4).unwrap();
        let rows = s.range(0, 1, 10).unwrap();
        let seen: Vec<_> = rows.iter().map(|r| (r.place, r.rank, r.name.as_str(), r.kills, r.deaths)).collect();
        assert_eq!(seen, [(1, 1, "Dee", 500, 0), (2, 2, "Bob", 30, 9), (3, 3, "Cid", 10, 2), (4, 3, "ann", 10, 4)]);
        assert_eq!(s.range(0, 3, 1).unwrap()[0].name, "Cid");
        assert_eq!(s.total(0).unwrap(), 4);
        let asked = s.players(0, &["BOB".into(), "nobody".into()]).unwrap();
        assert_eq!((asked[0].as_ref().map(|r| r.place), asked[1].is_none()), (Some(2), true));
        // The month: what was gained in it.
        let lines = s.months(0, 0, NOW, 10).unwrap();
        let seen: Vec<_> = lines.iter().map(|l| (l.place, l.name.as_str(), l.value)).collect();
        assert_eq!(seen, [(1, "Dee", 500), (2, "Bob", 30), (3, "ann", 10), (4, "Cid", 10)]);
        assert!(s.months(0, 1, NOW, 10).unwrap().is_empty());
        let me = s.player(0, "cid", NOW).unwrap().unwrap();
        assert_eq!(
            (me["month_place"].as_u64(), me["month_points"].as_u64(), me["rank"].as_u64()),
            (Some(4), Some(10), Some(3))
        );
        assert!(s.player(0, "nobody", NOW).unwrap().is_none());
        // Forgotten.
        assert!(s.export("ANN").unwrap().is_some());
        assert!(s.delete("Ann").unwrap() && s.export("ann").unwrap().is_none() && !s.delete("ann").unwrap());
    }
}
