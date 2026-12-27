//! Infinity on this computer alone, and players on it: Beholder as it is, a made-up Identity service, and for each
//! player the game's own network (`fod-net`) with the mod in it. No game, no window, no browser.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use ed25519_dalek::{Signer, SigningKey};
use fod_infinity::online::{Online, Outside, Signing};
use fod_infinity::records::Records;
use fod_infinity::{APP_ID, room};
use fod_net::provider as net;
use fod_net::room::Listing;
use fod_net::{Event, Handle, Net};
use fod_plugin::rooms::{Address, Inbound, Provider, Room, ScoreAnswer, ScoreAsk};
use infinity::Log;
use infinity::run::{Infinity, Settings, Sign};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The Identity service: whoever says a name is that player.
struct Identity {
    url: String,
    key: SigningKey,
    friends: Mutex<Vec<(String, String)>>,
    /// Invitations not given yet: to whom, from whom, and what they carry.
    invites: Mutex<Vec<(String, String, Value)>>,
    /// The name a sign-in in the browser gives, once the player did it.
    confirmed: Mutex<Option<String>>,
    /// New gamertags, by the old ones.
    renamed: Mutex<HashMap<String, String>>,
}

impl Identity {
    fn answer(&self, line: &str, who: &str, body: &Value) -> (u16, Value) {
        let (line, _) = line.split_once('?').unwrap_or((line, ""));
        let uid = |name: &str| format!("u-{}", name.to_lowercase());
        let friends = || {
            let all = lock(&self.friends);
            let of = |(a, b): &(String, String)| match () {
                _ if a == who => Some(b.clone()),
                _ if b == who => Some(a.clone()),
                _ => None,
            };
            all.iter().filter_map(of).collect::<Vec<_>>()
        };
        match line.trim_end().replace("/identity/v1", "").as_str() {
            "POST /presence" => {
                let asked = body["name"].as_str().unwrap_or_default();
                let name = lock(&self.renamed).get(asked).cloned().unwrap_or_else(|| asked.into());
                (200, json!({"token": format!("t-{name}"), "name": name, "uid": uid(&name)}))
            }
            "POST /tokens" => {
                let now = unix();
                let claims = json!({"v": 1, "iss": self.url, "kid": "k", "sub": who.to_lowercase(), "uid": uid(who),
                    "name": who, "aud": body["aud"], "game": body["game"], "iat": now, "exp": now + 600});
                let input = format!("nplnid1.{}", B64.encode(claims.to_string()));
                let sig = B64.encode(self.key.sign(input.as_bytes()).to_bytes());
                (200, json!({"token": format!("{input}.{sig}")}))
            }
            "GET /keys" => {
                let key = B64.encode(self.key.verifying_key().as_bytes());
                (200, json!({"issuer": self.url, "keys": [{"kid": "k", "publicKey": key}]}))
            }
            "GET /friends" => {
                let one = |n: &String| json!({"name": n, "state": "online", "uid": uid(n)});
                (200, json!({"friends": friends().iter().map(one).collect::<Vec<_>>()}))
            }
            "POST /invites" => {
                let to: Vec<String> =
                    body["to"].as_array().unwrap().iter().map(|t| t.as_str().unwrap().into()).collect();
                let sent: Vec<String> = to.into_iter().filter(|t| friends().contains(t)).collect();
                lock(&self.invites).extend(sent.iter().map(|t| (t.clone(), who.to_string(), body["data"].clone())));
                (200, json!({ "sent": sent }))
            }
            "GET /invites" => {
                let mut all = lock(&self.invites);
                let (mine, others) = std::mem::take(&mut *all).into_iter().partition(|i| i.0 == who);
                *all = others;
                let mine: Vec<_> = mine;
                let one = |(_, from, data): (String, String, Value)| json!({"from": from, "data": data});
                (200, json!({"invites": mine.into_iter().map(one).collect::<Vec<_>>()}))
            }
            "POST /discord/oauth/begin" => {
                let url = format!("{}/link?code=K7Q2M9XD", self.url);
                (200, json!({"pollToken": "p", "shownCode": "K7Q2-M9XD", "url": url, "interval": 1}))
            }
            "POST /discord/oauth/poll" => match &*lock(&self.confirmed) {
                Some(name) => (200, json!({"state": "done", "name": name, "pin": "246810"})),
                None => (200, json!({"state": "waiting"})),
            },
            _ => (200, json!({})),
        }
    }

    /// One after the other, on each connection.
    fn serve(&self, stream: &TcpStream) -> Option<()> {
        let mut from = BufReader::new(stream);
        loop {
            let (mut line, mut length, mut who) = (String::new(), 0, String::new());
            if from.read_line(&mut line).ok()? == 0 {
                return None;
            }
            loop {
                let mut h = String::new();
                from.read_line(&mut h).ok()?;
                let Some((k, v)) = h.trim().split_once(": ") else { break };
                match k.to_ascii_lowercase().as_str() {
                    "content-length" => length = v.parse().ok()?,
                    "authorization" => who = v.trim_start_matches("Bearer t-").into(),
                    _ => {}
                }
            }
            let mut body = vec![0; length];
            from.read_exact(&mut body).ok()?;
            let line = line.trim().trim_end_matches(" HTTP/1.1").to_string();
            let (status, body) = self.answer(&line, &who, &serde_json::from_slice(&body).unwrap_or_default());
            let body = body.to_string();
            write!({ stream }, "HTTP/1.1 {status} X\r\nContent-Length: {}\r\n\r\n{body}", body.len()).ok()?;
        }
    }
}

/// Beholder's list names a game's records server from the page of its app. There are no apps here.
fn tell_records(list: axum::Router, named: Arc<Mutex<Option<String>>>) -> axum::Router {
    use axum::response::{IntoResponse, Response};
    list.layer(axum::middleware::from_fn(move |r: axum::extract::Request, next: axum::middleware::Next| {
        let records = lock(&named).clone().filter(|_| r.uri().path().ends_with("/listings"));
        async move {
            let answer = next.run(r).await;
            let Some(records) = records.filter(|_| answer.status().is_success()) else { return answer };
            let (mut head, body) = answer.into_parts();
            let body = axum::body::to_bytes(body, 1 << 20).await.unwrap();
            let mut v: Value = serde_json::from_slice(&body).unwrap();
            v["records"] = records.into();
            head.headers.remove(axum::http::header::CONTENT_LENGTH);
            Response::from_parts(head, v.to_string()).into_response()
        }
    }))
}

pub struct Network {
    identity: Arc<Identity>,
    beholder: String,
    /// What the list says of the game's records server. None: nothing at all, as a Beholder from before it could.
    named: Arc<Mutex<Option<String>>>,
    pub folder: tempfile::TempDir,
    _run: tokio::runtime::Runtime,
}

impl Network {
    pub fn start() -> Network {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let identity = Arc::new(Identity {
            url: format!("http://{}", l.local_addr().unwrap()),
            key: SigningKey::from_bytes(&[3; 32]),
            friends: Mutex::default(),
            invites: Mutex::default(),
            confirmed: Mutex::default(),
            renamed: Mutex::default(),
        });
        let service = identity.clone();
        std::thread::spawn(move || {
            for stream in l.incoming().flatten() {
                let service = service.clone();
                std::thread::spawn(move || service.serve(&stream));
            }
        });
        let run = tokio::runtime::Runtime::new().unwrap();
        // As the network lists this game.
        let games = include_str!("../../../../deploy/infinity/beholder-game.toml");
        let games = beholder::games_from_toml(games).unwrap();
        let state = beholder_core::http::AppState::new(games, false, beholder_core::http::system_clock());
        let named = Arc::<Mutex<Option<String>>>::default();
        let app = tell_records(beholder_core::http::router(state), named.clone());
        let app = app.into_make_service_with_connect_info::<SocketAddr>();
        let l = run.block_on(tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))).unwrap();
        let beholder = format!("http://{}", l.local_addr().unwrap());
        run.spawn(async move { axum::serve(l, app).await });
        Network { identity, beholder, named, folder: tempfile::tempdir().unwrap(), _run: run }
    }

    /// The game's own records server, with nobody on it yet. Its address.
    pub fn records(&self) -> String {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let store = fod_records::store::Store::in_memory().unwrap();
        let keys = self.folder.path().join("records.key");
        let app = fod_records::App::new(store, &url, self.identity(), keys).unwrap();
        std::thread::spawn(move || fod_records::serve(app, l, std::future::pending()));
        url
    }

    /// What the list says of the records server from now on; empty: that there is none.
    pub fn name_records(&self, address: &str) {
        *lock(&self.named) = Some(address.into());
    }

    pub fn identity(&self) -> &str {
        &self.identity.url
    }

    pub fn befriend(&self, a: &str, b: &str) {
        lock(&self.identity.friends).push((a.into(), b.into()));
    }

    /// The player signs in on the page, as this one.
    pub fn confirm(&self, name: &str) {
        *lock(&self.identity.confirmed) = Some(name.into());
    }

    pub fn rename(&self, old: &str, new: &str) {
        lock(&self.identity.renamed).insert(old.into(), new.into());
    }

    /// Another account on this player's computer.
    pub fn sign_in(&self, computer: &str, name: &str) {
        infinity::account::write_test_store(&self.folder.path().join(computer), self.identity(), name, "246810");
    }
}

/// What the game and the player got of the mod.
#[derive(Default)]
pub struct World {
    handle: OnceLock<Handle>,
    notes: Mutex<Vec<String>>,
    told: Mutex<Vec<String>>,
    pages: Mutex<Vec<String>>,
    /// The joins that ended before the host's game heard of them, and whether the host would not have them.
    ends: Mutex<Vec<bool>>,
}

fn socket(a: Address) -> SocketAddr {
    (Ipv4Addr::from(a.ip), a.port).into()
}

fn address(a: SocketAddr) -> Address {
    let SocketAddr::V4(a) = a else { panic!("IPv4 alone") };
    Address { ip: a.ip().octets(), port: a.port() }
}

fn listing((r, at): &(Room, Address)) -> Option<(Listing, SocketAddr)> {
    Some((Listing::with_rest(r.id, &r.owner, r.max, r.flags, r.players as u16, &r.rest)?, socket(*at)))
}

impl World {
    fn handle(&self) -> &Handle {
        self.handle.get().expect("the network runs")
    }

    pub fn told(&self, word: &str) -> bool {
        lock(&self.told).iter().any(|t| t.contains(word))
    }

    /// The word that the menus show now.
    pub fn last_told(&self) -> String {
        lock(&self.told).last().cloned().unwrap_or_default()
    }

    pub fn noted(&self, word: &str) -> bool {
        lock(&self.notes).iter().any(|t| t.contains(word))
    }

    pub fn times_noted(&self, word: &str) -> usize {
        lock(&self.notes).iter().filter(|t| t.contains(word)).count()
    }

    pub fn ends(&self) -> Vec<bool> {
        lock(&self.ends).clone()
    }

    pub fn pages(&self) -> Vec<String> {
        lock(&self.pages).clone()
    }
}

impl Outside for World {
    fn send(&self, data: &[u8], to: Address) {
        assert!(!data.windows(4).any(|w| w == b"FoD\x01"), "nothing of the game's leaves in the clear");
        self.handle().send(data, socket(to));
    }
    fn found(&self, request: u32, rooms: &[(Room, Address)]) {
        self.handle().found(request, rooms.iter().filter_map(listing).collect());
    }
    fn chosen(&self, request: u32, room: &Room, at: Address) {
        let (room, at) = listing(&(room.clone(), at)).unwrap();
        self.handle().chosen(request, room, at);
    }
    fn unreachable(&self, at: Address, refused: bool) {
        lock(&self.ends).push(refused);
        self.handle().unreachable(socket(at), refused);
    }
    fn note(&self, line: &str) {
        lock(&self.notes).push(line.into());
    }
    fn tell(&self, words: &str) {
        assert!(!words.contains("://") && !words.contains("127.0.0.1"), "an address is nothing to a player: {words}");
        lock(&self.told).push(words.into());
    }
    fn browse(&self, url: &str) {
        lock(&self.pages).push(url.into());
    }
}

/// The mod as the game's network has it: what `fod-mods` does through the plugin's table.
struct Between(Arc<Online>, Arc<World>);

impl net::Provider for Between {
    fn start(&self, handle: Handle) {
        let port = handle.port();
        assert!(self.1.handle.set(handle).is_ok());
        self.0.start(port);
    }
    fn inbound(&self, data: &[u8], from: SocketAddr) -> net::Inbound {
        match self.0.inbound(data, address(from)) {
            Inbound::Pass => net::Inbound::Pass,
            Inbound::Taken => net::Inbound::Taken,
            Inbound::Give(d, at) => net::Inbound::Give(d, socket(at)),
        }
    }
    fn outbound(&self, data: &[u8], to: SocketAddr) -> bool {
        self.0.outbound(data, address(to))
    }
    fn tick(&self) {
        self.0.tick();
    }
    fn search(&self, request: u32) -> bool {
        self.0.search(request)
    }
    fn keeping(&self, room: Option<&Listing>) {
        self.0.keeping(room.map(|l| Room {
            id: l.id,
            owner: l.owner.clone(),
            players: l.players.into(),
            max: l.max,
            flags: l.flags,
            rest: l.rest(),
        }));
    }
    fn admit(&self, from: SocketAddr, name: &str) -> bool {
        self.0.admit(address(from), name)
    }
    fn gone(&self, from: SocketAddr, kicked: bool) {
        self.0.gone(address(from), kicked);
    }
    fn patience(&self) -> Duration {
        Duration::from_millis(fod_infinity::online::PATIENCE.into())
    }
}

pub struct Player {
    pub online: Arc<Online>,
    pub net: Net,
    pub world: Arc<World>,
    events: Vec<Event>,
}

/// How a player's game differs from the usual one.
#[derive(Default)]
pub struct Other {
    /// Their name in the game, when it is not their gamertag.
    pub name: Option<&'static str>,
    pub version: Option<&'static str>,
    pub united_offensive: bool,
    /// The records server they set. Otherwise it is the one in the list.
    pub records: String,
}

impl Player {
    pub fn new(network: &Network, name: &str) -> Player {
        Player::with(network, name, Other::default())
    }

    /// `name`: the account on this computer; empty: there is none.
    pub fn with(network: &Network, name: &str, other: Other) -> Player {
        let computer = network.folder.path().join(if name.is_empty() { "nobody" } else { name });
        std::fs::create_dir_all(&computer).unwrap();
        if !name.is_empty() {
            network.sign_in(name, name);
        }
        let world = Arc::<World>::default();
        let to = world.clone();
        let log = Log::new(move |l| to.note(l));
        let inf = Infinity::open(Settings {
            app_key: APP_ID.into(),
            version: other.version.unwrap_or(env!("CARGO_PKG_VERSION")).into(),
            folder: computer.clone(),
            identity: network.identity().into(),
            beholder: network.beholder.clone(),
            accounts: Some(computer.clone()),
            log: log.clone(),
            ..Settings::default()
        });
        let mode = if other.united_offensive { room::UNITED_OFFENSIVE } else { room::CLASSIC };
        let game = "friendsofduty";
        let records = Some(Records::new(&other.records, &network.beholder, game, &computer, log));
        let online = Arc::new(Online::new(inf.unwrap(), mode, world.clone(), records));
        assert_eq!(online.name(), name, "the name is there at once");
        let shown = other.name.unwrap_or(if name.is_empty() { "Soldier-1" } else { name });
        let between: Arc<dyn net::Provider> = Arc::new(Between(online.clone(), world.clone()));
        let net = Net::start_with(shown, 7, Some(between)).unwrap();
        Player { online, net, world, events: Vec::new() }
    }

    pub fn until<T>(&mut self, what: &str, mut ready: impl FnMut(&mut Player) -> Option<T>) -> T {
        let end = Instant::now() + Duration::from_secs(25);
        loop {
            self.events.extend(self.net.events());
            if let Some(t) = ready(self) {
                return t;
            }
            if Instant::now() > end {
                let (notes, told) = (lock(&self.world.notes), lock(&self.world.told));
                panic!("{} waited in vain: {what}\n{:?}\n{notes:#?}\n{told:#?}", self.net.name(), self.events);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    pub fn hears<T>(&mut self, what: &str, pick: impl Fn(&Event) -> Option<T>) -> T {
        self.until(what, |p| {
            let (n, t) = p.events.iter().enumerate().find_map(|(n, e)| pick(e).map(|t| (n, t)))?;
            p.events.remove(n);
            Some(t)
        })
    }

    pub fn told(&mut self, word: &str) {
        self.until(word, |p| p.world.told(word).then_some(()));
    }

    pub fn finds(&mut self, request: u32) -> Vec<Listing> {
        self.net.search(request);
        self.hears("rooms", |e| match e {
            Event::Found(n, l) if *n == request => Some(l.clone()),
            _ => None,
        })
    }

    pub fn signing(&mut self) -> Signing {
        self.until("the sign-in", |p| p.online.take_signing())
    }

    pub fn signed(&mut self, sign: Sign) {
        self.until("the account", |p| (p.online.sign() == sign).then_some(()));
    }

    pub fn score(&mut self, ask: ScoreAsk) -> ScoreAnswer {
        let ticket = self.online.score(ask).expect("there are leaderboards");
        self.until("the leaderboards", |p| p.online.scored(ticket))
    }
}
