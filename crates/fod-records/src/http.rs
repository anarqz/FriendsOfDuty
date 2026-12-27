//! The requests, their passes and their limits.
//!
//! Who a pass belongs to is the Infinity SDK's to say: it has the network's public keys, fetches them when it is due, and
//! keeps them beside the database, so that this server also starts while the network is down.
//!
//! Adapted from Overbright's `ob-records` (GPL-3.0-or-later).

use crate::matches::{self, Board, Line, Matches, Refusal, Verdict};
use crate::store::{MOST_GAINED, Row, Span, Standing, Store};
use axum::extract::{ConnectInfo, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use infinity::code;
use infinity::server::{Config, Server};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The game, as Infinity knows it: a pass that names another one is not taken.
pub const GAME: &str = "friendsofduty";
/// How long a request waits for the network's keys, when its pass names one that is not here yet, and how often it looks.
const KEYS_WAIT: Duration = Duration::from_secs(6);
const KEYS_LOOK: Duration = Duration::from_millis(100);
/// How much may come at once, and how long one takes to come back.
#[derive(Clone, Copy)]
struct Limit(f64, Duration);
/// The records a player sends.
const RESULTS: Limit = Limit(10.0, Duration::from_secs(6));
/// What one address reads.
const READS: Limit = Limit(60.0, Duration::from_secs(1));
/// The boards there are: 0 is the game's own.
const BOARDS: u32 = 4;
/// The game's own board by the name it has in the standard questions (see [`boards`]), and what it is kept for.
const KILLS: &str = "kills";
const PERIODS: [&str; 2] = ["ever", "month"];
/// The most rows or names asked at once.
const MOST_ROWS: u32 = 100;
/// How often matches are looked at, to decide those whose time has come.
const DECIDE_EVERY: Duration = Duration::from_secs(1);

pub fn unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub struct App {
    store: Mutex<Store>,
    /// One for each address of this server: the SDK's takes the passes of one.
    networks: Vec<Server>,
    buckets: Mutex<HashMap<String, (f64, Instant)>>,
    matches: Mutex<Matches>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct No(StatusCode, &'static str);

impl IntoResponse for No {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error": {"code": self.1}}))).into_response()
    }
}

impl From<rusqlite::Error> for No {
    fn from(e: rusqlite::Error) -> No {
        log::error!("store: {e}");
        No(StatusCode::INTERNAL_SERVER_ERROR, "STORE")
    }
}

/// What a gamertag may be, which is also what the game takes as a name.
pub fn name_ok(n: &str) -> bool {
    (3..=16).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// An address as the SDK reads it, and passes name it.
fn bare(url: &str) -> &str {
    url.trim().trim_end_matches('/')
}

/// Whether this can be an address of a server, as the SDK sees it: a mistake on the command line, and not a fault of the
/// disk.
fn address_ok(url: &str) -> bool {
    let host = bare(url).split_once("://").filter(|(scheme, _)| matches!(*scheme, "https" | "http"));
    host.is_some_and(|(_, h)| {
        !h.is_empty()
            && !h.starts_with(':')
            && h.bytes().all(|b| b.is_ascii_alphanumeric() || b"-.:[]".contains(&b))
            && bare(url).len() <= 200
    })
}

fn beside(file: &std::path::Path, more: &str) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(more);
    name.into()
}

impl App {
    /// `url` is this server's public address, which players' passes are made out to. `keys` is where the SDK keeps this
    /// server's own key, which nobody has to know: it is in no list and has no secret of the app's. The network's public
    /// keys are kept beside it.
    pub fn new(store: Store, url: &str, identity: &str, keys: PathBuf) -> Result<Arc<App>, String> {
        App::at(store, url, &[], identity, keys)
    }

    /// With `also`, this server's other public addresses. Whichever a player comes over, they are the same player: matches
    /// and limits know the gamertag alone. Each address has a key file of its own beside `keys`, which only one of the
    /// SDK's servers may have open. That key says nothing to anybody, so it is made anew at each start, and an address
    /// for which it cannot be made is left out.
    pub fn at(store: Store, url: &str, also: &[String], identity: &str, keys: PathBuf) -> Result<Arc<App>, String> {
        if let Some(bad) = also.iter().find(|u| !address_ok(u)) {
            return Err(format!("{bad:?} is not a server's address: https://host:port"));
        }
        // What was known of the network when this last ran, before the first address writes it again.
        let known = std::fs::read(beside(&keys, ".network"));
        let mut networks = vec![App::network(url, identity, keys.clone())?];
        // From here on no other server is running with these files.
        let mut seen = vec![bare(url)];
        for url in also {
            if seen.contains(&bare(url)) {
                continue;
            }
            seen.push(bare(url));
            let its = beside(&keys, &format!(".{}", seen.len()));
            // What cannot be removed or written shows when it is opened, or is fetched again.
            let _ = std::fs::remove_file(&its);
            if let Ok(known) = &known {
                let _ = std::fs::write(beside(&its, ".network"), known);
            }
            match App::network(url, identity, its) {
                Ok(network) => {
                    log::info!("passes for {} are taken too", bare(url));
                    networks.push(network);
                }
                Err(e) => log::error!("passes for {} are REFUSED until the next start: {e}", bare(url)),
            }
        }
        let (buckets, matches) = (Mutex::default(), Mutex::default());
        Ok(Arc::new(App { store: Mutex::new(store), networks, buckets, matches }))
    }

    fn network(url: &str, identity: &str, keys: PathBuf) -> Result<Server, String> {
        let said = bare(url).to_string();
        Server::open(Config {
            game: GAME.into(),
            version: env!("CARGO_PKG_VERSION").into(),
            address: url.into(),
            key_file: keys,
            identity: identity.into(),
            log: infinity::Log::new(move |line| log::info!("{said}: {line}")),
            ..Config::default()
        })
    }

    /// Who a pass names, at whichever address of this server it is made out to. Every one is asked, as each may still
    /// wait for the network's keys.
    fn check(&self, pass: &str) -> Result<infinity::token::Player, i32> {
        let mut no = code::REFUSED;
        for network in &self.networks {
            match network.check(pass) {
                Ok(p) => return Ok(p),
                Err(code::WAIT) => no = code::WAIT,
                Err(_) => {}
            }
        }
        Err(no)
    }

    fn allowed(&self, Limit(most, every): Limit, who: &str) -> bool {
        let mut b = lock(&self.buckets);
        let now = Instant::now();
        let grown = |(left, at): (f64, Instant)| (left + (now - at).as_secs_f64() / every.as_secs_f64()).min(most);
        if b.len() > 10_000 {
            // By then everybody has all of it back. When there are still so many they all begin anew, or each question
            // would look through them.
            b.retain(|_, v| now - v.1 < Duration::from_secs(60));
            if b.len() > 5_000 {
                b.clear();
            }
        }
        let left = b.get(who).map_or(most, |v| grown(*v));
        b.insert(who.into(), (left - if left >= 1.0 { 1.0 } else { 0.0 }, now));
        left >= 1.0
    }

    /// The player a request's pass names.
    async fn who(&self, h: &HeaderMap) -> Result<String, No> {
        let pass = h.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "));
        let pass = pass.ok_or(No(StatusCode::UNAUTHORIZED, "TOKEN_REQUIRED"))?;
        let since = Instant::now();
        loop {
            match self.check(pass) {
                Ok(p) if name_ok(&p.name) => return Ok(p.name),
                // The keys are on their way.
                Err(code::WAIT) if since.elapsed() < KEYS_WAIT => tokio::time::sleep(KEYS_LOOK).await,
                Err(code::WAIT) => return Err(No(StatusCode::SERVICE_UNAVAILABLE, "NO_KEYS")),
                Ok(_) | Err(_) => {
                    log::info!("a pass refused");
                    return Err(No(StatusCode::UNAUTHORIZED, "TOKEN_INVALID"));
                }
            }
        }
    }
    pub fn router(self: Arc<App>) -> Router {
        let everybody_s = Router::new()
            .route("/v1/players/{name}", get(player))
            .route("/v1/boards", get(boards))
            .route("/v1/boards/month", get(month))
            .route("/v1/boards/{board}", get(range))
            .route("/v1/boards/{board}/players", get(players))
            .layer(from_fn_with_state(self.clone(), read));
        Router::new()
            .merge(everybody_s)
            .route("/v1/matches", post(report))
            .route("/v1/matches/{id}", get(verdict))
            .route("/v1/health", get(|| async { Json(json!({"ok": true, "version": env!("CARGO_PKG_VERSION")})) }))
            .with_state(self)
    }
}

/// Where somebody asks from, as far as one household goes. None: that cannot be told. The operator's TLS proxy, on this
/// machine or beside it, puts the address it sees at the end of what they claim.
fn network(from: IpAddr, h: &HeaderMap) -> Option<String> {
    let near = |ip: IpAddr| match ip.to_canonical() {
        IpAddr::V4(ip) => ip.is_loopback() || ip.is_private(),
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local(),
    };
    let said =
        || h.get_all("X-Forwarded-For").iter().next_back()?.to_str().ok()?.rsplit(',').next()?.trim().parse().ok();
    let ip: IpAddr = if near(from) { said()? } else { from };
    Some(match ip.to_canonical() {
        IpAddr::V6(v6) => format!("{:x?}", &v6.segments()[..4]),
        v4 => v4.to_string(),
    })
}

/// What everybody may ask, a web page too: not without end.
async fn read(
    State(app): State<Arc<App>>,
    ConnectInfo(from): ConnectInfo<SocketAddr>,
    asked: Request,
    next: Next,
) -> Response {
    static UNSAID: std::sync::Once = std::sync::Once::new();
    // A gamertag has no colon.
    let who = network(from.ip(), asked.headers()).map(|who| format!("from:{who}"));
    if who.is_none() {
        UNSAID.call_once(|| log::warn!("the TLS proxy sends no X-Forwarded-For: who reads without end is not stopped"));
    }
    let mut r = if who.is_none_or(|who| app.allowed(READS, &who)) {
        next.run(asked).await
    } else {
        ([(header::RETRY_AFTER, "1")], No(StatusCode::TOO_MANY_REQUESTS, "RATE_LIMITED")).into_response()
    };
    r.headers_mut().insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    r
}

/// Serves `app` on `l` until `stop`. Blocks.
pub fn serve(
    app: Arc<App>,
    l: std::net::TcpListener,
    stop: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    rt.block_on(async {
        l.set_nonblocking(true)?;
        let deciding = tokio::spawn(decide_every(app.clone()));
        let service = app.router().into_make_service_with_connect_info::<SocketAddr>();
        let served = axum::serve(tokio::net::TcpListener::from_std(l)?, service).with_graceful_shutdown(stop).await;
        deciding.abort();
        served
    })
}

/// Decides the matches whose time has come, and writes down the lines that count.
async fn decide_every(app: Arc<App>) {
    let mut every = tokio::time::interval(DECIDE_EVERY);
    loop {
        every.tick().await;
        let due = lock(&app.matches).due(Instant::now());
        for d in due {
            let (board, counted) = (d.board, d.counted);
            let written = with_store(app.clone(), move |s| {
                let mut verdicts = HashMap::new();
                for (key, l) in &counted {
                    // A line that cannot be written does not count either.
                    let verdict = match s.add(board, &l.name, l.kills, l.deaths, unix()) {
                        Ok(_) => Verdict::Counted { kills: l.kills, deaths: l.deaths, rank: 0 },
                        Err(e) => {
                            log::error!("store: {e}");
                            Verdict::Refused
                        }
                    };
                    verdicts.insert(key.clone(), verdict);
                }
                // The ranks once the whole match is written.
                let names: Vec<String> = counted.keys().cloned().collect();
                for (key, row) in names.iter().zip(s.players(board, &names)?) {
                    if let (Some(Verdict::Counted { rank, .. }), Some(row)) = (verdicts.get_mut(key), row) {
                        *rank = row.rank;
                    }
                }
                Ok(verdicts)
            })
            .await;
            let mut verdicts = written.unwrap_or_default();
            for key in d.refused {
                verdicts.insert(key, Verdict::Refused);
            }
            log::info!("a match decided: {} of its lines count", verdicts.values().filter(|v| counts(v)).count());
            lock(&app.matches).decided(&d.id, verdicts, Instant::now());
        }
    }
}

fn counts(v: &Verdict) -> bool {
    matches!(v, Verdict::Counted { .. })
}

/// The store's work, off the threads that serve connections.
async fn with_store<T: Send + 'static>(
    app: Arc<App>,
    f: impl FnOnce(&mut Store) -> crate::store::Result<T> + Send + 'static,
) -> Result<T, No> {
    let done = tokio::task::spawn_blocking(move || f(&mut lock(&app.store))).await;
    Ok(done.map_err(|_| No(StatusCode::INTERNAL_SERVER_ERROR, "STORE"))??)
}

fn board(n: u32) -> Result<u32, No> {
    if n < BOARDS { Ok(n) } else { Err(No(StatusCode::NOT_FOUND, "NO_BOARD")) }
}

#[derive(Deserialize)]
struct ScoreLine {
    name: String,
    kills: u64,
    deaths: u64,
}

/// A player's report of a match: its id, made by the host's game, and its whole final scoreboard.
#[derive(Deserialize)]
struct Report {
    #[serde(rename = "match")]
    id: String,
    #[serde(default)]
    board: u32,
    lines: Vec<ScoreLine>,
}

/// 32 hexadecimal digits in lower case.
fn match_id(id: &str) -> Result<&str, No> {
    let good = id.len() == 32 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if good { Ok(id) } else { Err(No(StatusCode::BAD_REQUEST, "MATCH")) }
}

fn answer(v: &Verdict) -> Response {
    Json(match v {
        Verdict::Waiting => json!({"state": "waiting"}),
        Verdict::Counted { kills, deaths, rank } => {
            json!({"state": "counted", "kills": kills, "deaths": deaths, "rank": rank})
        }
        Verdict::Refused => json!({"state": "refused"}),
    })
    .into_response()
}

/// `{"match": "<32 hex digits>", "board": 0, "lines": [{"name": "Ann", "kills": 3, "deaths": 2}, ...]}`: the
/// sender's own line must be on it.
async fn report(State(app): State<Arc<App>>, head: HeaderMap, body: axum::body::Bytes) -> Result<Response, No> {
    let who = app.who(&head).await?;
    if !app.allowed(RESULTS, &who.to_lowercase()) {
        let wait = [(header::RETRY_AFTER, "10")];
        return Ok((wait, No(StatusCode::TOO_MANY_REQUESTS, "RATE_LIMITED")).into_response());
    }
    let r: Report = serde_json::from_slice(&body).map_err(|_| No(StatusCode::BAD_REQUEST, "BODY"))?;
    let (id, b) = (match_id(&r.id)?, board(r.board)?);
    if r.lines.is_empty() || r.lines.len() > matches::MOST_LINES {
        return Err(No(StatusCode::BAD_REQUEST, "LINES"));
    }
    let mut lines = Board::new();
    for l in r.lines {
        if !name_ok(&l.name) {
            return Err(No(StatusCode::BAD_REQUEST, "LINES"));
        }
        if l.kills > MOST_GAINED || l.deaths > MOST_GAINED {
            return Err(No(StatusCode::BAD_REQUEST, "TOO_MUCH"));
        }
        let line = Line { name: l.name.clone(), kills: l.kills, deaths: l.deaths };
        if lines.insert(l.name.to_lowercase(), line).is_some() {
            return Err(No(StatusCode::BAD_REQUEST, "LINES"));
        }
    }
    if !lines.contains_key(&who.to_lowercase()) {
        return Err(No(StatusCode::BAD_REQUEST, "NOT_IN_MATCH"));
    }
    match lock(&app.matches).report(id, b, &who, lines, Instant::now()) {
        Ok(v) => Ok(answer(&v)),
        Err(Refusal::OtherBoard) => Err(No(StatusCode::BAD_REQUEST, "OTHER_BOARD")),
        Err(Refusal::Busy) => {
            let wait = [(header::RETRY_AFTER, "30")];
            Ok((wait, No(StatusCode::SERVICE_UNAVAILABLE, "BUSY")).into_response())
        }
    }
}

/// What became of the asker's line in a match: waiting, counted (with what it gave, and the rank now) or refused.
async fn verdict(State(app): State<Arc<App>>, Path(id): Path<String>, head: HeaderMap) -> Result<Response, No> {
    let who = app.who(&head).await?;
    let v = lock(&app.matches).verdict(match_id(&id)?, &who);
    v.map(|v| answer(&v)).ok_or(No(StatusCode::NOT_FOUND, "NO_MATCH"))
}

fn number(q: &HashMap<String, String>, k: &str, otherwise: u32) -> u32 {
    q.get(k).and_then(|v| v.parse().ok()).unwrap_or(otherwise)
}

fn rows(rows: Vec<Option<Row>>, total: u32) -> Response {
    Json(json!({"rows": rows, "total": total})).into_response()
}

/// An answer that may be a minute old.
fn open(v: serde_json::Value) -> Response {
    ([(header::CACHE_CONTROL, "public, max-age=60")], Json(v)).into_response()
}

fn line(l: &Standing) -> serde_json::Value {
    json!({"place": l.place, "name": l.name, "value": l.kills, "also": [l.deaths], "at": l.at})
}

/// The leaderboards, in the way that every game on the network can be asked: `docs/records.md` of the Infinity SDK.
/// `?top=1`: with the first line of each.
async fn boards(State(app): State<Arc<App>>, Query(q): Query<HashMap<String, String>>) -> Result<Response, No> {
    let mut b = json!({"id": KILLS, "title": "Kills", "periods": PERIODS,
        "columns": [{"title": "Kills"}, {"title": "Deaths"}]});
    if q.get("top").is_some_and(|v| v == "1") {
        let (first, _) = with_store(app, |s| s.standings(0, Span::Ever, 1, 1)).await?;
        if let Some(l) = first.first() {
            b["top"] = line(l);
        }
    }
    Ok(open(json!({"boards": [b]})))
}

/// `?period=month&first=1&count=50`: the lines of the board [`KILLS`].
async fn lines(app: Arc<App>, q: &HashMap<String, String>) -> Result<Response, No> {
    if q.contains_key("around") {
        return Err(No(StatusCode::NOT_FOUND, "NOT_HERE"));
    }
    let period = q.get("period").map(String::as_str).filter(|p| !p.is_empty()).unwrap_or(PERIODS[0]);
    let span = Span::read(period, unix()).ok_or(No(StatusCode::BAD_REQUEST, "PERIOD"))?;
    let (first, count) = (number(q, "first", 1).max(1), number(q, "count", 10).clamp(1, MOST_ROWS));
    let (list, total) = with_store(app, move |s| s.standings(0, span, first, count)).await?;
    Ok(open(json!({"lines": list.iter().map(line).collect::<Vec<_>>(), "total": total})))
}

/// A board by its number, as the game asks: `?first=1&count=10`. Or [`KILLS`], in the standard way.
async fn range(
    State(app): State<Arc<App>>,
    Path(n): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, No> {
    if n == KILLS {
        return lines(app, &q).await;
    }
    let b = board(n.parse().unwrap_or(BOARDS))?;
    let (first, count) = (number(&q, "first", 1).max(1), number(&q, "count", 10).clamp(1, MOST_ROWS));
    let (list, total) = with_store(app, move |s| Ok((s.range(b, first, count)?, s.total(b)?))).await?;
    Ok(rows(list.into_iter().map(Some).collect(), total))
}

/// `?names=a,b,c`: a row for each, in that order, null for one with none.
async fn players(
    State(app): State<Arc<App>>,
    Path(n): Path<u32>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, No> {
    let b = board(n)?;
    let names: Vec<String> =
        q.get("names").map_or("", String::as_str).split(',').map(str::trim).map(String::from).collect();
    if names.len() > MOST_ROWS as usize || names.iter().any(|n| n.is_empty() || n.len() > 32) {
        return Err(No(StatusCode::BAD_REQUEST, "NAMES"));
    }
    let (list, total) = with_store(app, move |s| Ok((s.players(b, &names)?, s.total(b)?))).await?;
    Ok(rows(list, total))
}

/// `?last=1`: last month's; `?limit=25`.
async fn month(State(app): State<Arc<App>>, Query(q): Query<HashMap<String, String>>) -> Result<Response, No> {
    let (back, limit) = (u32::from(q.get("last").is_some_and(|v| v == "1")), number(&q, "limit", 25).clamp(1, 100));
    let lines = with_store(app, move |s| s.months(0, back, unix(), limit)).await?;
    Ok(Json(json!({"lines": lines})).into_response())
}

async fn player(State(app): State<Arc<App>>, Path(name): Path<String>) -> Result<Response, No> {
    if name.is_empty() || name.len() > 32 {
        return Err(No(StatusCode::NOT_FOUND, "NO_PLAYER"));
    }
    let p = with_store(app, move |s| {
        let Some(mut p) = s.player(0, &name, unix())? else { return Ok(None) };
        // The same in the standard way: where they stand on each board.
        let mut places = Vec::new();
        for period in PERIODS {
            let Some(span) = Span::read(period, unix()) else { continue };
            if let Some((l, of)) = s.standing(0, span, &name)? {
                let (value, also) = (l.kills, [l.deaths]);
                places.push(json!({"board": KILLS, "period": period, "place": l.place, "of": of,
                    "value": value, "also": also}));
            }
        }
        p["places"] = json!(places);
        Ok(Some(p))
    });
    p.await?.map(open).ok_or(No(StatusCode::NOT_FOUND, "NO_PLAYER"))
}
