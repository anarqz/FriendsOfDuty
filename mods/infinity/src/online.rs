//! Rooms on Infinity, as the game's network: the game's side of the Infinity SDK.
//!
//! The SDK lists the room, finds the way to a host, proves who everybody is, and keeps the lines encrypted. The game
//! knows rooms and players by addresses. Each room it finds gets one of our own making, and the game's first datagram
//! there is its way in: the room is joined, and what the game sends meanwhile waits. From then on the host is that
//! address to it, and the players in a room of its own are addresses too ([`infinity::rooms::stand_in`]).
//!
//! The name a player has in the game is fixed when the game starts. So only a player who was signed in by then plays on
//! Infinity, and only for as long as that account is signed in: until then, and after it, the game plays on the local
//! network, and says so.
//!
//! How this stands between the two follows the SDK's own `infinity-netplay` (MIT, Copyright (c) 2026 anarqz).

use crate::held::Match;
use crate::records::{No, Outcome, Place, Records};
use crate::room::{self, DATA};
use crate::scoreboard::Board;
use fod_plugin::rooms::{Address, Inbound, Provider, ROOM_HIDDEN, Room, ScoreAnswer, ScoreAsk};
use infinity::listing::{Kind, Listing};
use infinity::rooms::{Came, Event, HOST, Info, PLAYERS, Stage, stand_in, stands_for};
use infinity::run::{Infinity, Me, Sign, Told};
use infinity::social::{self, Heard};
use infinity::token::Got;
use infinity::{clean, code};
use std::collections::{HashMap, VecDeque};
use std::net::SocketAddrV4;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long the game waits at a room's door, in milliseconds: a path through the relay and a sign-in take longer than
/// the local network.
pub const PATIENCE: u32 = 20_000;
/// The addresses of rooms that were found begin here. Players in a room have numbers below it.
const FOUND: u32 = 1 << 16;
/// The port of the addresses we make up.
const PORT: u16 = 28960;
/// Datagrams of the game's kept while the way into a room is made.
const WAITING: usize = 64;
/// A game that sent its host nothing for this long is not in the room any more.
const SILENT: Duration = Duration::from_secs(120);
/// One the game is done with hears its last words: until it said nothing to them for this long.
const LAST_WORDS: Duration = Duration::from_secs(1);
/// A game that talks to them for longer than this is not done with them.
const TALKS_ON: Duration = Duration::from_secs(5);
/// How long a room the player chose waits for the game to look for it.
const CHOSEN_FOR: Duration = Duration::from_secs(30);
/// How long it is looked for: the list may be ten seconds old, and the game waits fifteen.
const LOOK_FOR: Duration = Duration::from_secs(12);
const LOOK_AGAIN: Duration = Duration::from_secs(1);
/// Invitations kept for the player at once, and invitations sent at once.
const INVITATIONS: usize = 8;
const SENT_AT_ONCE: usize = 32;
/// How many friends the menu shows.
pub const FRIENDS_SHOWN: usize = 8;
/// An answer of the leaderboards nobody took in this long is dropped.
const ABANDONED: Duration = Duration::from_secs(120);
/// How long after a match ends its final scoreboard may be reported: the game records the match ten seconds after.
const BOARD_FRESH: Duration = Duration::from_secs(120);
/// How often, and for how long, the leaderboards are asked what became of the player's line in a match.
const VERDICT_EVERY: Duration = Duration::from_secs(4);
const VERDICT_FOR: Duration = Duration::from_secs(180);
/// A report that did not get through goes again after [`VERDICT_EVERY`], and then less and less often, up to this: the server
/// waits 90 seconds for the others' once it has the first.
const REPORT_EVERY: Duration = Duration::from_secs(60);
/// What the player is told when a match they played does not count. It is true either way: the others gave other
/// numbers, or too few of them reported.
pub const DID_NOT_COUNT: &str = "This match didn't count: its final score couldn't be confirmed.";

/// What the mod needs of the world outside.
pub trait Outside: Send + Sync + 'static {
    /// Sends a datagram from the game's socket, as it is.
    fn send(&self, data: &[u8], to: Address);
    fn found(&self, request: u32, rooms: &[(Room, Address)]);
    /// Answers a search with the one room the player chose.
    fn chosen(&self, request: u32, room: &Room, at: Address);
    fn unreachable(&self, at: Address, refused: bool);
    /// A line for the log.
    fn note(&self, line: &str);
    /// A word for the player, on the menus; an empty one takes the last away.
    fn tell(&self, words: &str);
    /// Opens a page of the sign-in.
    fn browse(&self, url: &str);
}

/// What the player is asked, or told, on the menus of the sign-in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Signing {
    /// The page to open, and the code to compare there.
    Page { url: String, code: String },
    /// It is over, one way or the other.
    Over,
}

/// The step a sign-in the player asked for is at.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Asked,
    Opened,
    Named,
}

/// A friend asks the player into their room.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invitation {
    pub from: String,
    /// What [`Online::choose`] takes.
    pub id: String,
}

/// The game is done with somebody: a player who left, or a room.
struct Parting {
    since: Instant,
    /// When the game last sent them something.
    spoke: Instant,
    /// There is no way back: they were put out, or the room is closed.
    for_good: bool,
}

impl Parting {
    fn new(for_good: bool) -> Parting {
        Parting { since: Instant::now(), spoke: Instant::now(), for_good }
    }

    /// Whether it is over: Some(false) if the game goes on with them after all. None: not yet.
    fn over(&self) -> Option<bool> {
        let quiet = self.spoke.elapsed() >= LAST_WORDS;
        (quiet || self.since.elapsed() >= TALKS_ON).then_some(quiet || self.for_good)
    }
}

/// A room somebody else keeps, as the list has it.
struct Known {
    id: String,
    owner: String,
}

/// Somebody else's room, which the game is in or on its way into.
struct Inside {
    number: u32,
    joined: bool,
    waiting: Vec<Vec<u8>>,
    /// When the game last sent something there.
    spoke: Instant,
    parting: Option<Parting>,
}

/// The room the player chose, which the game's next search finds alone.
struct Chosen {
    /// Its code or its id.
    room: String,
    since: Instant,
    /// The searches that look for it, since when, and when the list is asked for again.
    requests: Vec<u32>,
    searched: Option<Instant>,
    again: Option<Instant>,
}

/// Invitations on their way to friends.
#[derive(Default)]
struct Sent {
    waiting: usize,
    done: usize,
    why: String,
}

/// A match to report, and then to hear of what became of it.
struct Awaited {
    of: Match,
    /// It was played before the game last started.
    old: bool,
    /// Since when the server has the report.
    sent: Option<Instant>,
    /// It is being asked.
    asked: bool,
    next: Instant,
    misses: u32,
}

impl Awaited {
    fn new(of: Match, old: bool) -> Awaited {
        Awaited { of, old, sent: None, asked: false, next: Instant::now(), misses: 0 }
    }

    /// It did not work this time. Whether that is news.
    fn again(&mut self) -> bool {
        self.asked = false;
        self.next = Instant::now() + (VERDICT_EVERY * (1 << self.misses.min(4))).min(REPORT_EVERY);
        self.misses += 1;
        self.misses == 1
    }
}

#[derive(Default)]
struct State {
    /// The game plays on the local network, for as long as it runs.
    local: bool,
    /// The game has its socket.
    started: bool,
    /// The searches the list is awaited for.
    searches: Vec<u32>,
    /// The rooms found so far, by number, and their numbers.
    rooms: HashMap<u32, Known>,
    numbers: HashMap<String, u32>,
    inside: Option<Inside>,
    /// The room of somebody else's that ended last.
    ended: Option<(u32, Parting)>,
    /// The game's own room, as it last told of it; whether it was seen in the list; whether it was closed; and the
    /// players who left it.
    hosting: Option<Info>,
    listed: bool,
    closing: Option<Parting>,
    leaving: HashMap<u32, Parting>,
    /// The longest description of a room so far.
    longest: usize,
    chosen: Option<Chosen>,
    /// The player's friends, those who play first; whether the menu to invite them is wanted; what was sent.
    friends: Vec<String>,
    inviting: bool,
    sent: Sent,
    invitations: VecDeque<Invitation>,
    /// The room the player chose outside the game.
    offered: Option<String>,
    step: Option<Step>,
    signing: Option<Signing>,
    /// Answers for the leaderboards, by ticket (None while there is none yet), and since when it is asked.
    scores: HashMap<u32, (Option<ScoreAnswer>, Instant)>,
    tickets: u32,
    /// The last match's final scoreboard, and when it came: reported when the game records the match.
    final_board: Option<(Board, Instant)>,
    awaited: Vec<Awaited>,
}

impl State {
    /// The game is in no room of somebody else's any more. What it still says to the last one is no way back in.
    fn left_behind(&mut self) {
        if let Some(i) = self.inside.take() {
            self.ended = Some((i.number, Parting::new(true)));
        }
    }
}

fn address(a: SocketAddrV4) -> Address {
    Address { ip: a.ip().octets(), port: a.port() }
}

fn made_up(number: u32) -> Address {
    address(stand_in(number, PORT))
}

/// Whether the host would not have us, or there was no way there.
fn refused(error: i32) -> bool {
    matches!(error, code::REFUSED | code::SIGNED_OUT | code::FULL | code::VERSION)
}

pub struct Online {
    inf: Infinity,
    /// The player's name in the game for as long as it runs: the gamertag they had when it started. Empty: they were
    /// not signed in.
    name: String,
    mode: u8,
    outside: Arc<dyn Outside>,
    records: Option<Records>,
    state: Mutex<State>,
}

impl Online {
    /// `records`: the leaderboards, if there are any. The player's name in the game is to be [`Online::name`].
    pub fn new(inf: Infinity, mode: u8, outside: Arc<dyn Outside>, records: Option<Records>) -> Self {
        let me = inf.me();
        let name = if me.sign == Sign::In { me.name } else { String::new() };
        // What no server took before the game last ended.
        let held = records.iter().filter(|_| !name.is_empty()).flat_map(|r| r.held.of(&name));
        let awaited: Vec<Awaited> = held.map(|m| Awaited::new(m, true)).collect();
        if !awaited.is_empty() {
            outside.note(&format!("matches kept for the leaderboards: {}", awaited.len()));
        }
        let state = Mutex::new(State { local: name.is_empty(), awaited, ..State::default() });
        Self { inf, name, mode, outside, records, state }
    }

    /// The gamertag the game plays under. Empty: nobody was signed in when it started.
    pub fn name(&self) -> &str {
        &self.name
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Sends what Infinity has to send, from the game's socket.
    fn flush(&self) {
        while let Some((d, to)) = self.inf.next() {
            self.outside.send(&d, address(to));
        }
    }

    // What the player does on the menus, from the game's main thread.

    /// The game starts its network only when it first wants it: until then the menus keep things going.
    pub fn on_menus(&self) {
        self.go_on();
    }

    /// Nobody is signed in, and it is certain.
    pub fn signed_out(&self) -> bool {
        self.inf.looked() && self.inf.me().sign == Sign::Out
    }

    pub fn sign(&self) -> Sign {
        self.inf.me().sign
    }

    /// The code of the room the player is in, or keeps.
    pub fn room_code(&self) -> Option<String> {
        self.inf.with(|r, _| r.here()).map(|h| h.code)
    }

    /// The player wants to sign in.
    pub fn sign_in(&self) {
        let mut s = self.lock();
        let me = self.inf.me();
        match me.sign {
            Sign::In => self.outside.tell(&format!("You are signed in as {}.", me.name)),
            Sign::Open => self.show_page(&mut s, &me),
            _ => {
                s.step = Some(Step::Asked);
                self.inf.sign_in();
                self.outside.tell("Asking Infinity for a sign-in...");
            }
        }
    }

    pub fn sign_in_cancel(&self) {
        self.lock().step = None;
        self.inf.sign_in_cancel();
    }

    pub fn sign_out(&self) {
        self.inf.sign_out();
    }

    /// What the menus of the sign-in are to show now, once for each change.
    pub fn take_signing(&self) -> Option<Signing> {
        self.lock().signing.take()
    }

    /// The friends to show, once for each time the player asks to invite some.
    pub fn take_inviting(&self) -> Option<Vec<String>> {
        let mut s = self.lock();
        std::mem::take(&mut s.inviting).then(|| s.friends.clone())
    }

    /// Invites these friends (all of them if none) into the room we are in.
    pub fn send_invitation(&self, to: Vec<String>) {
        let mut s = self.lock();
        if self.inf.with(|r, _| r.here()).is_none() {
            return self.outside.tell("Get into a room before you invite friends.");
        }
        let to = if to.is_empty() { s.friends.clone() } else { to };
        let sent = to.iter().take(SENT_AT_ONCE).filter(|n| self.inf.invite(n) == code::WAIT).count();
        if sent == 0 {
            return self.outside.tell("None of those friends could be invited.");
        }
        s.sent.waiting += sent;
    }

    /// The next invitation for the player.
    pub fn take_invitation(&self) -> Option<Invitation> {
        self.lock().invitations.pop_front()
    }

    /// The room the player chose outside the game, once.
    pub fn take_offered(&self) -> Option<String> {
        self.lock().offered.take()
    }

    /// The player chose this room, by its code, its id or an invitation's: the game's next search finds it alone.
    pub fn choose(&self, room: &str) {
        let (room, since) = (room.into(), Instant::now());
        self.lock().chosen = Some(Chosen { room, since, requests: Vec::new(), searched: None, again: None });
    }

    // Who the player is.

    fn show_page(&self, s: &mut State, me: &Me) {
        self.outside.browse(&me.url);
        s.signing = Some(Signing::Page { url: me.url.clone(), code: me.code.clone() });
    }

    /// The next step of a sign-in the player asked for.
    fn signing_in(&self, s: &mut State, me: &Me) {
        let Some(step) = s.step else { return };
        s.step = match (me.sign, step) {
            (Sign::Open, Step::Asked) => {
                self.outside.tell("");
                self.show_page(s, me);
                Some(Step::Opened)
            }
            // The menus have nowhere to type another name: a new player begins with the one that is free.
            (Sign::Choose, Step::Asked | Step::Opened) if !me.name.is_empty() => {
                self.inf.sign_in_name(&me.name);
                Some(Step::Named)
            }
            // That name was taken meanwhile: here is another.
            (Sign::Choose, Step::Named) if !me.message.is_empty() => Some(Step::Opened),
            (Sign::Open | Sign::Choose, step) => Some(step),
            (Sign::Out, Step::Asked) if me.message.is_empty() => Some(step),
            _ => None,
        };
        if s.step.is_some() {
            return;
        }
        s.signing = Some(Signing::Over);
        if me.sign == Sign::In {
            self.outside.note(&format!("signed in to Infinity as {}", me.name));
            let then = if s.local { " Restart the game to play online." } else { "" };
            self.outside.tell(&format!("You are signed in as {}.{then}", me.name));
        } else {
            let why = if me.message.is_empty() { "It was not finished." } else { &me.message };
            self.outside.note(&format!("the sign-in did not work: {why}"));
            self.outside.tell(&format!("You are not signed in. {why}"));
        }
    }

    /// The account changed, or the network said who it is.
    fn account(&self, s: &mut State) {
        let me = self.inf.me();
        self.signing_in(s, &me);
        if s.local {
            return;
        }
        match me.sign {
            Sign::In if me.name.eq_ignore_ascii_case(&self.name) => {
                self.open_room(s);
                if !s.searches.is_empty() {
                    self.inf.with(|r, now| r.browse(now));
                }
            }
            // The game cannot change the player's name while it runs, and nobody plays under one that is not theirs.
            Sign::In => {
                let words = format!("You are {} now. Restart the game to play online.", me.name);
                self.go_local(s, &words);
            }
            Sign::Held => {
                self.outside.note(&format!("not on Infinity for now: {}", me.message));
                self.outside.tell(&me.message);
                for request in std::mem::take(&mut s.searches) {
                    self.outside.found(request, &[]);
                }
            }
            _ => {
                let why = if me.message.is_empty() { "You are signed out of Infinity." } else { &me.message };
                self.go_local(s, &format!("{why} Sign in and restart the game to play online."));
            }
        }
    }

    /// From here on the game plays on the local network.
    fn go_local(&self, s: &mut State, words: &str) {
        self.outside.note(&format!("the game plays on the local network from here on: {words}"));
        self.outside.tell(words);
        // The game hears that its way in, or the room it is in, is gone.
        if let Some(i) = s.inside.as_ref().filter(|i| i.parting.is_none()) {
            self.outside.unreachable(made_up(i.number), true);
        }
        let chosen = s.chosen.take().map(|c| c.requests).unwrap_or_default();
        for request in std::mem::take(&mut s.searches).into_iter().chain(chosen) {
            self.outside.found(request, &[]);
        }
        s.left_behind();
        self.inf.with(|r, now| r.leave(now));
        s.local = true;
        (s.hosting, s.closing, s.listed, s.inviting) = (None, None, false, false);
        s.leaving.clear();
        s.friends.clear();
        s.invitations.clear();
        s.offered = None;
    }

    // Time, and what the SDK has to say.

    fn go_on(&self) {
        let now = Instant::now();
        let mut guard = self.lock();
        let s = &mut *guard;
        while let Some(told) = self.inf.poll() {
            self.told(s, told);
        }
        self.part(s);
        self.look_again(s, now);
        self.leaderboards(s, now);
        drop(guard);
        self.flush();
    }

    fn told(&self, s: &mut State, told: Told) {
        match told {
            Told::Account => self.account(s),
            Told::Play(at) if at.contains("://") => {
                self.outside.note("a server was chosen outside the game, which has rooms only");
            }
            Told::Play(_) if s.local => self.outside.tell("Restart the game to play online."),
            Told::Play(room) => {
                self.outside.note(&format!("room {room} was chosen outside the game"));
                s.offered = Some(room);
            }
            Told::Room(Event::Listings { error, text }) => self.listings(s, error, &text),
            Told::Room(Event::Room { error, text }) => {
                let stage = self.inf.with(|r, _| r.room().stage);
                self.moved(s, stage, error, &text);
            }
            // Playing on without it is the player's own choice.
            _ if s.local => {}
            Told::Social(Heard::Friends) => {
                // Those who play come first. One who was asked, or asks, is no friend yet.
                let mut all = self.inf.friends();
                all.retain(|f| !matches!(f.state, social::State::AsksYou | social::State::Asked));
                s.friends = all.into_iter().map(|f| f.name).take(100).collect();
            }
            Told::Social(Heard::Invite { from, id, .. }) => {
                self.outside.note(&format!("{from} invites the player"));
                // A newer one from the same friend takes the older one's place.
                s.invitations.retain(|i| i.id != id);
                s.invitations.push_back(Invitation { from, id });
                while s.invitations.len() > INVITATIONS {
                    s.invitations.pop_front();
                }
            }
            Told::Social(Heard::Asked { error, text, .. }) if s.sent.waiting > 0 => {
                s.sent.waiting -= 1;
                if error == code::OK {
                    s.sent.done += 1;
                } else {
                    s.sent.why = text;
                }
                if s.sent.waiting == 0 {
                    let sent = std::mem::take(&mut s.sent);
                    self.outside.note(&format!("invitations sent: {} {}", sent.done, sent.why));
                    self.outside.tell(&match sent.done {
                        0 if !sent.why.is_empty() => sent.why,
                        0 => "None of those friends could be invited.".into(),
                        1 => "Your friend is invited.".into(),
                        n => format!("{n} friends are invited."),
                    });
                }
            }
            // The game sees who comes and goes in its own way, and the rest is asked for again.
            Told::Room(_) | Told::Social(_) | Told::Scores(_) => {}
        }
    }

    /// Ends what the game is done with, once its last words are out.
    fn part(&self, s: &mut State) {
        if let Some(i) = &mut s.inside {
            let over = i.parting.as_ref().and_then(Parting::over);
            if over == Some(false) {
                i.parting = None;
            }
            if over == Some(true) || i.spoke.elapsed() > SILENT {
                s.left_behind();
                self.inf.with(|r, now| r.leave(now));
            }
        }
        if s.closing.as_ref().is_some_and(|p| p.over().is_some()) {
            (s.closing, s.listed) = (None, false);
            self.inf.with(|r, now| r.leave(now));
        }
        s.leaving.retain(|peer, p| {
            match p.over() {
                Some(true) if p.for_good => _ = self.inf.with(|r, now| r.kick(*peer, now)),
                Some(true) => self.inf.with(|r, now| r.let_go(*peer, now)),
                _ => {}
            }
            p.over().is_none()
        });
    }

    // The list.

    /// A room of the list, as the game is told of it. Err: why the player cannot go there.
    fn shown(&self, s: &mut State, l: &Listing) -> Result<(Room, Address), &'static str> {
        const NOT_OURS: &str = "That room cannot be read.";
        if l.version != env!("CARGO_PKG_VERSION") {
            return Err("That room plays another version of the game.");
        }
        let Kind::Room { data, .. } = &l.kind else { return Err(NOT_OURS) };
        let (mode, room) = room::read(data).ok_or(NOT_OURS)?;
        match mode {
            m if m == self.mode => {}
            room::UNITED_OFFENSIVE => return Err("That room plays United Offensive: start the game in that mode."),
            _ => return Err("That room plays the classic game: start the game in that mode."),
        }
        if !infinity::account::name_ok(&l.name) {
            return Err(NOT_OURS);
        }
        let number = s.numbers.get(&l.id).copied().unwrap_or_else(|| {
            let n = FOUND + s.rooms.len() as u32;
            s.rooms.insert(n, Known { id: l.id.clone(), owner: l.name.clone() });
            s.numbers.insert(l.id.clone(), n);
            n
        });
        let (players, max) = (l.players.min(PLAYERS), l.max.min(PLAYERS));
        Ok((Room { owner: l.name.clone(), players, max, ..room }, made_up(number)))
    }

    fn listings(&self, s: &mut State, error: i32, text: &str) {
        let searches = std::mem::take(&mut s.searches);
        if error != code::OK {
            self.outside.note(&format!("the rooms could not be listed: {text}"));
            self.outside.tell("Infinity's list of rooms cannot be reached.");
        }
        if !searches.is_empty() {
            let all: Vec<Listing> = match error {
                code::OK => self.inf.with(|r, _| r.listings().into_iter().cloned().collect()),
                _ => Vec::new(),
            };
            // A room under the player's own name is one left from a game that was stopped, or on another computer.
            let others = all.iter().filter(|l| !l.name.eq_ignore_ascii_case(&self.name));
            let rooms: Vec<_> = others.filter_map(|l| self.shown(s, l).ok()).collect();
            // The SDK leaves out the hidden ones already; the game's own flag says the same.
            let rooms: Vec<_> = rooms.into_iter().filter(|r| r.0.flags & ROOM_HIDDEN == 0).collect();
            for request in searches {
                self.outside.found(request, &rooms);
            }
        }
        let Some(mut c) = s.chosen.take() else { return };
        let Some(since) = c.searched else { return s.chosen = Some(c) };
        let words = match self.inf.with(|r, _| r.find(&c.room).cloned()) {
            Some(l) => match self.shown(s, &l) {
                Ok((room, at)) => {
                    for request in c.requests {
                        self.outside.chosen(request, &room, at);
                    }
                    return;
                }
                Err(why) => why,
            },
            // One that was just opened may be there in a moment.
            None if since.elapsed() < LOOK_FOR => {
                c.again = Some(Instant::now() + LOOK_AGAIN);
                return s.chosen = Some(c);
            }
            None => "That room is no longer on Infinity.",
        };
        self.outside.note(&format!("not into the chosen room: {words}"));
        self.outside.tell(words);
        for request in c.requests {
            self.outside.found(request, &[]);
        }
    }

    fn look_again(&self, s: &mut State, now: Instant) {
        let Some(c) = &mut s.chosen else { return };
        if c.again.is_some_and(|at| now >= at) {
            c.again = None;
            self.inf.with(|r, now| r.browse(now));
        } else if c.searched.is_none() && now.duration_since(c.since) > CHOSEN_FOR {
            s.chosen = None;
        }
    }

    /// The room an invitation leads to: only a join uses one up, and tells where it goes.
    fn invited_to(&self, s: &mut State, id: &str) -> Option<String> {
        (s.hosting, s.closing, s.listed) = (None, None, false);
        s.leaving.clear();
        s.left_behind();
        let joins = self.inf.join(id) == code::OK;
        self.inf.with(|r, now| {
            let at = r.heading().filter(|_| joins);
            r.leave(now);
            at
        })
    }

    // Rooms.

    /// The room is not what it was.
    fn moved(&self, s: &mut State, stage: Stage, error: i32, text: &str) {
        if s.local {
            return;
        }
        match stage {
            Stage::Joined if s.inside.as_ref().is_some_and(|i| !i.joined) => {
                let host = self.inf.with(|r, _| r.peers()).into_iter().find(|p| p.peer == HOST).map(|p| p.name);
                let number = s.inside.as_ref().map_or(0, |i| i.number);
                let said = s.rooms.get(&number).map(|k| k.owner.as_str()).unwrap_or_default();
                // The list takes the room keeper's word for their name; the line does not.
                if !host.as_deref().is_some_and(|h| h.eq_ignore_ascii_case(said)) {
                    self.outside.note("the room's host is somebody else than its listing says");
                    self.outside.tell("The host of that room is not who the list says.");
                    self.outside.unreachable(made_up(number), true);
                    s.left_behind();
                    return self.inf.with(|r, now| r.leave(now));
                }
                self.outside.tell("");
                if let Some(i) = &mut s.inside {
                    i.joined = true;
                    for d in std::mem::take(&mut i.waiting) {
                        self.inf.with(|r, _| r.send(HOST, &d));
                    }
                }
            }
            Stage::Hosting if s.hosting.is_some() && !s.listed => {
                s.listed = true;
                self.outside.tell("Your room is on Infinity.");
            }
            Stage::None => {
                if let Some(i) = s.inside.as_ref().filter(|i| i.parting.is_none()) {
                    self.outside.unreachable(made_up(i.number), refused(error));
                }
                s.left_behind();
            }
            _ => {}
        }
        if !text.is_empty() {
            self.outside.tell(&clean(text, 120));
        }
    }

    /// Opens the game's room, or changes it.
    fn open_room(&self, s: &mut State) {
        let Some(info) = s.hosting.clone() else { return };
        match self.inf.with(|r, now| r.host(info, now)) {
            code::OK => {}
            // It is opened as soon as the sign-in is known.
            code::SIGNED_OUT if !self.inf.looked() => {}
            code::SIGNED_OUT => self.outside.tell(&match self.inf.me().message {
                why if why.is_empty() => "Your room is not on Infinity: sign in first.".into(),
                why => why,
            }),
            _ => self.outside.note("the game said something about its room that Infinity cannot carry"),
        }
    }

    /// The room as Infinity is told of it.
    fn info(&self, s: &mut State, room: &Room) -> Option<Info> {
        let data = room::describe(room, self.mode);
        if data.len() > s.longest {
            // The real size is known only from the game: once for each longer one.
            s.longest = data.len();
            self.outside.note(&format!("what the game says of its room takes {} of {DATA} bytes", data.len()));
        }
        if data.len() > DATA {
            // An open room keeps its players, and its listing what it last said.
            let last = s.hosting.clone().map(|last| Info { players: room.players, ..last });
            if last.is_none() {
                self.outside.tell("This room is too big for Infinity's list.");
            }
            return last;
        }
        Some(Info {
            name: room.owner.clone(),
            max: room.max.clamp(2, PLAYERS),
            players: room.players.min(PLAYERS),
            hidden: room.flags & ROOM_HIDDEN != 0,
            data,
        })
    }

    /// The game's first datagram to a room is its way in; the rest go to the host once it is.
    fn to_host(&self, s: &mut State, number: u32, data: &[u8]) {
        // The account the game plays under is gone: another one does not go in its place.
        if s.local {
            return self.outside.unreachable(made_up(number), true);
        }
        if let Some(i) = s.inside.as_mut().filter(|i| i.number == number) {
            i.spoke = Instant::now();
            i.parting.iter_mut().for_each(|p| p.spoke = Instant::now());
            if i.joined {
                self.inf.with(|r, _| r.send(HOST, data));
            } else if i.waiting.len() < WAITING {
                i.waiting.push(data.into());
            }
            return;
        }
        // What is still said to a room that ended does not ask for a seat again.
        if let Some((_, p)) = s.ended.as_mut().filter(|e| e.0 == number && e.1.over().is_none()) {
            p.spoke = Instant::now();
            return;
        }
        let Some(id) = s.rooms.get(&number).map(|k| k.id.clone()) else { return };
        s.left_behind();
        (s.hosting, s.closing, s.listed) = (None, None, false);
        s.leaving.clear();
        match self.inf.with(|r, now| r.join(&id, now)) {
            code::OK => {
                self.outside.tell("Joining through Infinity...");
                let waiting = vec![data.to_vec()];
                s.inside = Some(Inside { number, joined: false, waiting, spoke: Instant::now(), parting: None });
            }
            error => self.outside.unreachable(made_up(number), refused(error)),
        }
    }

    // The leaderboards.

    /// The final scoreboard of the match that just ended, from the host's game, or ours as the host.
    pub fn final_board(&self, board: Board) {
        self.outside.note(&format!("the match is over: a final scoreboard of {} players", board.lines.len()));
        self.lock().final_board = Some((board, Instant::now()));
    }

    /// Reports the final scoreboard of the match the game records, if the player is on it. The game also records a
    /// match the player leaves, which has no final scoreboard: nothing is reported then.
    fn report(&self, s: &mut State, records: &Records, board: u32) {
        let fresh = s.final_board.take().filter(|(_, at)| at.elapsed() < BOARD_FRESH);
        let Some((b, _)) = fresh else {
            return self.outside.note("the match is recorded with no final scoreboard: it is not reported");
        };
        if !b.lines.iter().any(|l| l.name.eq_ignore_ascii_case(&self.name)) {
            return self.outside.note("the player is not on the match's final scoreboard: it is not reported");
        }
        let of = Match { id: b.id_text(), board, lines: b.lines, name: self.name.clone() };
        self.outside.note(&format!("the match's final scoreboard goes to the leaderboards, as match {}", of.id));
        // Until the server has it: nobody may know yet where that is, and the game may end first.
        if let Err(why) = records.held.keep(&of) {
            self.outside.note(&format!("the match is kept for as long as the game runs alone: {why}"));
        }
        s.awaited.push(Awaited::new(of, false));
    }

    fn leaderboards(&self, s: &mut State, now: Instant) {
        let Some(records) = &self.records else { return };
        for outcome in records.take() {
            match outcome {
                Outcome::Scored(ticket, answer, word) => {
                    s.scores.entry(ticket).and_modify(|slot| slot.0 = Some(answer));
                    word.into_iter().for_each(|w| self.outside.tell(w));
                }
                Outcome::Verdict(id, answer) => self.verdict(s, records, &id, answer),
            };
        }
        // Answers the game no longer waits for.
        s.scores.retain(|_, (_, since)| now.duration_since(*since) < ABANDONED);
        s.awaited.retain(|a| {
            let over = a.sent.is_some_and(|at| now.duration_since(at) > VERDICT_FOR);
            if over {
                self.outside.note("the leaderboards did not say in time what became of the match");
            }
            !over
        });
        // One after the other.
        let Some(n) = s.awaited.iter().position(|a| !a.asked && now >= a.next) else { return };
        // Whoever else signed in reports none of this player's.
        if s.local || !self.inf.me().name.eq_ignore_ascii_case(&self.name) {
            s.awaited[n].next = now + VERDICT_EVERY;
            return;
        }
        let at = match records.place() {
            Place::At(at) => at,
            // It waits, also when the list says that there are none: that may be a mistake.
            Place::Unknown | Place::Nowhere => {
                s.awaited[n].next = now + Duration::from_millis(500);
                return;
            }
        };
        let a = &mut s.awaited[n];
        match self.inf.server_pass(&at) {
            Got::Wait => {}
            Got::Pass(pass) => {
                a.asked = true;
                match a.sent {
                    None => records.report(&at, &a.of.id, a.of.board, a.of.lines.clone(), &pass),
                    Some(_) => records.verdict(&at, &a.of.id, &pass),
                }
            }
            Got::Failed(_, why) => {
                if a.again() {
                    self.outside.note(&format!("no pass for the leaderboards: {why}"));
                }
            }
        }
    }

    /// The leaderboards' word on the player's line in a match.
    fn verdict(&self, s: &mut State, records: &Records, id: &str, answer: Result<serde_json::Value, No>) {
        let Some(n) = s.awaited.iter().position(|a| a.of.id == id) else { return };
        let a = &mut s.awaited[n];
        let v = match answer {
            Err(no) if no.later => {
                if a.again() {
                    let kept = if a.sent.is_none() { ": the match is kept, and reported later" } else { "" };
                    self.outside.note(&format!("{}{kept}", no.why));
                }
                return;
            }
            answer => answer,
        };
        if a.sent.is_none() {
            // The server has it, or will never take it.
            if let Err(why) = records.held.done(id, &self.name) {
                self.outside.note(&format!("a match that was reported is still kept: {why}"));
            }
            a.sent = Some(Instant::now());
        }
        match v {
            Err(no) => {
                self.outside.note(&format!("what became of the match on the leaderboards is not known: {}", no.why));
            }
            Ok(v) => match v["state"].as_str().unwrap_or_default() {
                // The player no longer waits for this one, and there may be many.
                "waiting" if a.old => self.outside.note("a kept match is reported"),
                "waiting" => {
                    (a.asked, a.misses, a.next) = (false, 0, Instant::now() + VERDICT_EVERY);
                    return;
                }
                "counted" => {
                    let (kills, deaths, rank) = (&v["kills"], &v["deaths"], &v["rank"]);
                    self.outside.note(&format!("the match counts: {kills} kills and {deaths} deaths, rank {rank}"));
                }
                "refused" => {
                    self.outside.note("the match does not count: its final score could not be confirmed");
                    // Of one from another day the player would not know which it is.
                    if !a.old {
                        self.outside.tell(DID_NOT_COUNT);
                    }
                }
                other => {
                    let other = clean(other, 40);
                    self.outside.note(&format!("the leaderboards said something new of the match: {other}"));
                }
            },
        }
        s.awaited.remove(n);
    }
}

impl Provider for Online {
    fn start(&self, port: u16) {
        let mut s = self.lock();
        s.started = self.inf.use_socket(port) == code::OK;
        if !s.started {
            self.outside.note("Infinity did not take the game's socket: the game plays on the local network");
            s.local = true;
        }
    }

    fn inbound(&self, data: &[u8], from: Address) -> Inbound {
        let came = self.inf.inbound(data, SocketAddrV4::new(from.ip.into(), from.port));
        self.flush();
        let s = self.lock();
        match came {
            Came::Game(peer, d) => {
                let number = s.inside.as_ref().filter(|_| peer == HOST).map_or(peer, |i| i.number);
                Inbound::Give(d, made_up(number))
            }
            // The local network, when the game plays there.
            Came::Theirs if s.local => Inbound::Pass,
            _ => Inbound::Taken,
        }
    }

    fn outbound(&self, data: &[u8], to: Address) -> bool {
        let mut guard = self.lock();
        let s = &mut *guard;
        // On Infinity nothing leaves in the clear.
        let Some(number) = stands_for(to.ip) else { return !s.local };
        if number >= FOUND {
            self.to_host(s, number, data);
        } else {
            s.leaving.get_mut(&number).into_iter().chain(&mut s.closing).for_each(|p| p.spoke = Instant::now());
            self.inf.with(|r, _| r.send(number, data));
        }
        drop(guard);
        self.flush();
        true
    }

    fn tick(&self) {
        self.go_on();
    }

    fn search(&self, request: u32) -> bool {
        let mut guard = self.lock();
        let s = &mut *guard;
        if s.local {
            return false;
        }
        let me = self.inf.me();
        if self.inf.looked() && me.sign != Sign::In {
            self.outside.tell(&me.message);
            self.outside.found(request, &[]);
            return true;
        }
        match s.chosen.take() {
            Some(mut c) => {
                if c.room.contains('.') {
                    match self.invited_to(s, &c.room) {
                        Some(room) => c.room = room,
                        None => {
                            self.outside.tell("That invitation is over.");
                            self.outside.found(request, &[]);
                            return true;
                        }
                    }
                }
                c.requests.push(request);
                c.searched.get_or_insert_with(Instant::now);
                s.chosen = Some(c);
            }
            None => s.searches.push(request),
        }
        // A room found before the player is known would not let them in: the list waits for that.
        if self.inf.looked() {
            self.inf.with(|r, now| r.browse(now));
        }
        true
    }

    fn keeping(&self, room: Option<Room>) {
        let mut guard = self.lock();
        let s = &mut *guard;
        if s.local {
            return;
        }
        let Some(room) = room else {
            if s.hosting.take().is_some() && s.inside.is_none() {
                s.closing = Some(Parting::new(true));
            }
            return;
        };
        let Some(info) = self.info(s, &room) else { return };
        if s.hosting.as_ref() == Some(&info) {
            return;
        }
        s.hosting = Some(info);
        s.left_behind();
        if s.closing.take().is_some() {
            // Another room: nobody of the last one is in it.
            self.inf.with(|r, now| r.leave(now));
            s.leaving.clear();
            s.listed = false;
        }
        self.open_room(s);
        drop(guard);
        self.flush();
    }

    fn admit(&self, from: Address, name: &str) -> bool {
        let mut s = self.lock();
        // Somebody on the local network comes in as they always could, when the game plays there.
        let Some(number) = stands_for(from.ip) else { return s.local };
        if s.leaving.get(&number).is_some_and(|p| p.for_good) {
            return false;
        }
        // One who left, and comes back before that was over.
        s.leaving.remove(&number);
        let peers = self.inf.with(|r, _| r.peers());
        // The name in the game is the one Infinity vouches for: names are one whatever their letters' case.
        peers.iter().any(|p| p.peer == number && p.name.eq_ignore_ascii_case(name))
    }

    fn gone(&self, from: Address, kicked: bool) {
        let mut s = self.lock();
        let Some(number) = stands_for(from.ip) else { return };
        if let Some(i) = s.inside.as_mut().filter(|i| i.number == number) {
            i.parting = Some(Parting::new(false));
        } else if self.inf.with(|r, _| r.peers()).iter().any(|p| p.peer == number) {
            s.leaving.insert(number, Parting::new(kicked));
        }
    }

    fn invite(&self) -> bool {
        let mut s = self.lock();
        let may = !s.local && self.inf.with(|r, _| r.here()).is_some();
        if may {
            // The list is asked for more often while the player looks at it.
            let _ = self.inf.friends();
            s.inviting = true;
        }
        may
    }

    fn friends(&self) -> Option<Vec<String>> {
        let s = self.lock();
        // With no list at all the game takes the player for signed out.
        (!s.local).then(|| s.friends.clone())
    }

    fn score(&self, ask: ScoreAsk) -> Option<u32> {
        let records = self.records.as_ref()?;
        let mut s = self.lock();
        if s.local || s.scores.len() >= 64 {
            return None;
        }
        s.tickets = s.tickets % 0xFFFF + 1;
        let ticket = s.tickets;
        s.scores.insert(ticket, (None, Instant::now()));
        if let ScoreAsk::Record { board, .. } = &ask {
            self.report(&mut s, records, *board);
        }
        records.ask(ticket, ask, &self.name);
        Some(ticket)
    }

    fn scored(&self, ticket: u32) -> Option<ScoreAnswer> {
        let mut s = self.lock();
        self.leaderboards(&mut s, Instant::now());
        let answer = s.scores.get_mut(&ticket)?.0.take()?;
        s.scores.remove(&ticket);
        Some(answer)
    }
}
