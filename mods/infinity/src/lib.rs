//! Infinity: playing Friends of Duty online. The base game plays on the local network; with this mod its rooms are
//! listed on Infinity, players reach each other through any router (or a relay), every line is encrypted, and every name
//! is the player's Infinity gamertag, which their account proves.
//!
//! All of that is the Infinity SDK's: https://github.com/InfinityMP/infinity-sdk. This mod is what stands between it and
//! the game: its rooms and datagrams ([`online`]), what a listing says of a room ([`room`]), the menus, and the game's
//! own leaderboards ([`records`], [`scoreboard`]).

mod browser;
pub mod held;
pub mod online;
pub mod records;
pub mod room;
pub mod scoreboard;

use fod_plugin::rooms::{Address, Network, Room};
use fod_plugin::{Align, Color, Game, Level, NOBODY, StateField, events};
use infinity::Log;
use infinity::run::{Infinity, Settings};
use online::{FRIENDS_SHOWN, Online, Outside, Signing};
use records::Records;
use scoreboard::{Board, Gathering};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// This game on Infinity. Everybody may know it.
pub const APP_ID: &str = "app_friendsofduty_9e6f577d5459619c3a48b254";
/// The setting for another records server than the one that Infinity names for this game ("off": none). What the SDK's own
/// setting names goes before it.
const RECORDS_VAR: &str = "FOD_RECORDS";
const SDK_RECORDS_VAR: &str = "INFINITY_RECORDS";
/// Another list of rooms, as this mod called the setting before it had the SDK's.
const BEHOLDER_VAR: &str = "FOD_BEHOLDER";
const SDK_BEHOLDER_VAR: &str = "INFINITY_BEHOLDER";
/// The same for the room a launcher asks the game to join, by its code.
const JOIN_VAR: &str = "FOD_INFINITY_JOIN";
/// The mod's menus, as the game reads them.
const MENUS: &str = "ui_mp/infinity.menu";
/// With this file in the mod's data folder the player is not asked to sign in.
const DO_NOT_ASK: &str = "do-not-ask";
/// The id of the mode that is United Offensive.
const UNITED_OFFENSIVE: &str = "united-offensive";
const CREDIT: &str = "Online play by Infinity, https://github.com/InfinityMP/infinity-sdk";
/// How long a word for the player stays on the menus.
const SHOWN: Duration = Duration::from_secs(8);
/// How long after the menus first show the mod opens one of its own.
const SETTLED: Duration = Duration::from_secs(4);
/// The game's `Cvar_VariableIntegerValue`.
const CVAR_INT: u32 = 0x8_7890;
/// Where the lobby asks it for `sv_maxclients`, to know whether enough players are ready for a Ranked Match to begin:
/// half of them must be. Each is the address after the call.
const RANKED_READY: [u32; 3] = [0x18_EAF0, 0x18_ECB4, 0x18_ECDC];
/// How many ready players a Ranked Match on Infinity begins with, where the game asked for four of eight.
const RANKED_LEAST: i64 = 2;
/// How players move once a match is over and its scoreboard final (the game's `PM_INTERMISSION`).
const INTERMISSION: i32 = 5;

/// Lines for the log, from any thread: the game's main thread writes them.
static NOTES: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// A word for the player, and since when it is shown: it may come while they play, and wait for the menus.
static STATUS: Mutex<Option<(String, Option<Instant>)>> = Mutex::new(None);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn note(text: &str) {
    let mut n = lock(&NOTES);
    if n.len() < 256 {
        n.push(text.to_string());
    }
}

/// Shows the player a word on the menus for a while; an empty one takes the last away.
fn status(text: &str) {
    *lock(&STATUS) = (!text.is_empty()).then(|| (text.to_string(), None));
}

/// The world outside, as it really is: the game's network and its menus.
struct Real(Network);

impl Outside for Real {
    fn send(&self, data: &[u8], to: Address) {
        self.0.send(data, to);
    }
    fn found(&self, request: u32, rooms: &[(Room, Address)]) {
        self.0.found(request, rooms);
    }
    fn chosen(&self, request: u32, room: &Room, at: Address) {
        if !self.0.chosen(request, room, at) {
            self.0.found(request, &[(room.clone(), at)]);
        }
    }
    fn unreachable(&self, at: Address, refused: bool) {
        self.0.unreachable(at, refused);
    }
    fn note(&self, line: &str) {
        note(line);
    }
    fn tell(&self, words: &str) {
        status(words);
    }
    fn browse(&self, url: &str) {
        browser::open(url);
    }
}

/// A setting's value, if it has one.
fn set(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

/// The records server's address that was set, or nothing for the one Infinity names. None: there is to be none.
fn records_at(sdk: Option<String>, ours: Option<String>) -> Option<String> {
    match (sdk, ours) {
        (Some(url), _) => Some(url),
        (None, Some(off)) if off.eq_ignore_ascii_case("off") => None,
        (None, ours) => Some(ours.unwrap_or_default()),
    }
}

/// What Infinity's lists call the game.
fn game_id() -> String {
    infinity::app::AppKey::read(APP_ID).map_or_else(|_| APP_ID.into(), |a| a.id().into())
}

/// What the SDK is opened with.
fn settings(folder: &Path, records: Option<&str>, log: Log) -> Settings {
    // The version as the Infinity Launcher knows it: the mode is in each room's listing.
    let mut s = Settings::usual(APP_ID, env!("CARGO_PKG_VERSION"), folder, log);
    if let (None, Some(url)) = (set(SDK_BEHOLDER_VAR), set(BEHOLDER_VAR)) {
        s.beholder = url;
    }
    s.records = records.unwrap_or_default().into();
    s.play = s.play.or_else(|| set(JOIN_VAR));
    s
}

fn load(game: Game) -> Result<(), String> {
    let network = game.network().ok_or("this version of the game cannot carry its rooms on another network")?;
    let folder = game.data_folder();
    std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let (mode, mode_name) = match game.has_mod(UNITED_OFFENSIVE) {
        true => (room::UNITED_OFFENSIVE, "uo"),
        false => (room::CLASSIC, "classic"),
    };
    let log = Log::new(note);
    let records = records_at(set(SDK_RECORDS_VAR), set(RECORDS_VAR));
    let settings = settings(&folder, records.as_deref(), log.clone());
    let beholder = settings.beholder.clone();
    let opened = Infinity::open(settings);
    write_notes(game);
    let inf = opened.ok_or("Infinity could not start")?;
    let records = records.map(|named| Records::new(&named, &beholder, &game_id(), &folder, log));
    let online = Arc::new(Online::new(inf, mode, Arc::new(Real(network)), records));
    if !game.provide(online.clone(), online::PATIENCE) {
        return Err("another mod carries the game's rooms already".into());
    }
    if online.name().is_empty() {
        game.log("nobody is signed in to Infinity: the game plays on the local network");
    } else {
        if !game.set_player_name(online.name()) {
            game.log_as(Level::Warning, "the game did not take the Infinity gamertag as the player's name");
        }
        let version = env!("CARGO_PKG_VERSION");
        game.log(&format!("playing online on Infinity as {}, version {version}, {mode_name}", online.name()));
    }
    let friends = menus(game, &online, &folder);
    ranked(game, &online);
    scoreboards(game, &online);
    let menus = RefCell::new(Menus { online, friends, folder, since: None, asked: false, page: String::new() });
    game.after(events::FRAME, move |_| write_notes(game));
    game.after(events::MENU_DRAW, move |_| menus.borrow_mut().draw(game));
    Ok(())
}

/// What the players' games call a match.
fn match_id() -> [u8; 16] {
    let mut id = [0; 16];
    getrandom::fill(&mut id).expect("the system gives random numbers");
    id
}
/// Lets a Ranked Match begin once two players are ready. The game waits for half of the room's places, four of eight:
/// more than there may be on Infinity at one time, and leaderboards come only of ranked matches.
fn ranked(game: Game, online: &Arc<Online>) {
    if online.name().is_empty() {
        // On the local network the game keeps its own rules.
        return;
    }
    let hooked = game.hook(CVAR_INT, 0, move |call| {
        // There it must be asked for that setting, or this is another build of the game.
        let asked = RANKED_READY.contains(&call.caller()) && game.text_at(call.int(0) as u32) == "sv_maxclients";
        call.next();
        if asked {
            call.set_result(call.result().min(2 * RANKED_LEAST));
        }
    });
    if !hooked {
        game.log_as(Level::Warning, "ranked matches still wait for half of the room");
    }
}

/// A match counts on the leaderboards when its players agree on it: when it is over, the host's game sends the final
/// scoreboard to every player's, and each reports it when the game records the match.
fn scoreboards(game: Game, online: &Arc<Online>) {
    // Whether this map's scoreboard went out.
    let sent = Rc::new(Cell::new(false));
    let s = sent.clone();
    game.after(events::MAP_START, move |_| s.set(false));
    let o = online.clone();
    game.after(events::SERVER_FRAME, move |_| {
        if sent.get() || !game.hosting() {
            return;
        }
        let players: Vec<_> = game.all_players().collect();
        let moving = |p| game.state(p).map(|s| s.int(StateField::MoveType));
        if !players.iter().any(|&p| moving(p) == Some(INTERMISSION)) {
            return;
        }
        sent.set(true);
        let number = |n: i32| n.clamp(0, i32::from(u16::MAX)) as u16;
        let line_of = |p| {
            let ((score, deaths), name) = (game.score(p)?, game.player_name(p));
            let l = scoreboard::Line { name, kills: number(score), deaths: number(deaths) };
            infinity::account::name_ok(&l.name).then_some(l)
        };
        let playing = players.into_iter().filter(|&p| game.team(p) != "spectator");
        let lines = playing.filter_map(line_of).take(scoreboard::MOST_LINES).collect();
        let board = Board { id: match_id(), lines };
        if !board.parts().iter().all(|part| game.send_to_player(NOBODY, part)) {
            game.log_as(Level::Warning, "the match's final scoreboard did not reach every player");
        }
        o.final_board(board);
    });
    let (gathering, o) = (RefCell::new(Gathering::default()), online.clone());
    let heard = game.on_message(move |_, data| {
        // On the host, its own players' games send nothing of the kind.
        if !game.hosting()
            && let Some(board) = gathering.borrow_mut().take(data)
        {
            o.final_board(board);
        }
    });
    if !heard {
        game.log_as(Level::Warning, "final scoreboards cannot be heard: matches will not count on the leaderboards");
    }
}

/// The friends the invitation menu last showed, in its order.
type Shown = Arc<Mutex<Vec<String>>>;

/// The mod's menus, and the commands their buttons run.
fn menus(game: Game, online: &Arc<Online>, folder: &Path) -> Shown {
    if !game.replace_file(MENUS, include_bytes!("../menus/infinity.menu")) || !game.add_menu_file(MENUS) {
        game.log_as(Level::Warning, "the mod's menus could not be added");
    }
    let shown = Shown::default();
    let (o, friends) = (online.clone(), shown.clone());
    game.command("infinity_invite", move |line| {
        let which = line.split_whitespace().nth(1).unwrap_or_default();
        let friends = lock(&friends).clone();
        match which.parse::<usize>().ok().and_then(|n| friends.get(n)) {
            Some(name) => o.send_invitation(vec![name.clone()]),
            None if which == "all" => o.send_invitation(Vec::new()),
            None => game.print("infinity_invite <number of a friend in the menu, or all>\n"),
        }
    });
    let o = online.clone();
    game.command("infinity_accept", move |_| {
        let room = game.variable_text("ui_infinity_invitation_code");
        if !room.is_empty() {
            // The game searches as for a Player Match, and finds that room alone.
            note(&format!("joining the room of {room}"));
            o.choose(&room);
            game.open_menu("alreadyinprog_popup");
            game.run("findandjoingame\n");
        }
    });
    let o = online.clone();
    game.command("infinity_signin", move |_| o.sign_in());
    let o = online.clone();
    game.command("infinity_signin_cancel", move |_| o.sign_in_cancel());
    let o = online.clone();
    game.command("infinity_signout", move |_| o.sign_out());
    let file = folder.join(DO_NOT_ASK);
    game.command("infinity_signin_never", move |_| {
        if let Err(e) = std::fs::write(&file, "") {
            note(&format!("{}: {e}", file.display()));
        }
    });
    shown
}

/// The lines for the log since the last time, on the game's main thread: in a match each frame, on the menus each
/// picture of them.
fn write_notes(game: Game) {
    for line in std::mem::take(&mut *lock(&NOTES)) {
        game.log(&line);
    }
}

/// What the mod does with the game's menus.
struct Menus {
    online: Arc<Online>,
    friends: Shown,
    folder: PathBuf,
    /// When they first showed, and whether the player was asked to sign in since.
    since: Option<Instant>,
    asked: bool,
    /// The page of the sign-in that the menu shows. Empty: it is not open.
    page: String,
}

impl Menus {
    /// On the menus: whose work this is built on, the last word for the player, the sign-in, the friends to invite, a
    /// friend's invitation, and the room the Infinity Launcher wants the game in.
    fn draw(&mut self, game: Game) {
        self.online.on_menus();
        write_notes(game);
        self.sign_in(game);
        if let Some(friends) = self.online.take_inviting() {
            self.invite(game, friends);
        }
        if self.settled() {
            self.invitation(game);
        }
        game.text(CREDIT, 634.0, 474.0, 8.0, Align::Right, Color::new(0.75, 0.75, 0.75, 0.8));
        let word = match &mut *lock(&STATUS) {
            Some((text, since)) => (since.get_or_insert_with(Instant::now).elapsed() < SHOWN).then(|| text.clone()),
            None => None,
        };
        if let Some(text) = word {
            let shown = format!("Infinity: {text}");
            game.text(&shown, 634.0, 462.0, 10.0, Align::Right, Color::new(1.0, 0.85, 0.4, 1.0));
        }
    }

    /// Whether the menus have been there for a moment.
    fn settled(&mut self) -> bool {
        self.since.get_or_insert_with(Instant::now).elapsed() > SETTLED
    }

    fn sign_in(&mut self, game: Game) {
        match self.online.take_signing() {
            Some(Signing::Page { url, code }) => {
                game.set_variable("ui_infinity_page", &url);
                game.set_variable("ui_infinity_code", &format!("Code: {code}"));
                if self.page.is_empty() {
                    game.open_menu("infinity_page");
                }
                self.page = url;
            }
            Some(Signing::Over) if !std::mem::take(&mut self.page).is_empty() => {
                game.close_menu("infinity_page");
            }
            _ => {}
        }
        if !self.asked && self.settled() && self.online.signed_out() {
            self.asked = true;
            if !self.folder.join(DO_NOT_ASK).exists() {
                game.open_menu("infinity_signin");
            }
        }
    }

    fn invite(&self, game: Game, friends: Vec<String>) {
        let shown: Vec<String> = friends.into_iter().take(FRIENDS_SHOWN).collect();
        for n in 0..FRIENDS_SHOWN {
            game.set_variable(&format!("ui_infinity_friend{n}"), shown.get(n).map_or("", String::as_str));
        }
        game.set_variable("ui_infinity_friends", &shown.len().to_string());
        let title = if shown.is_empty() { "No friends on Infinity yet" } else { "Invite friends to this room" };
        game.set_variable("ui_infinity_friends_title", title);
        *lock(&self.friends) = shown;
        game.open_menu("infinity_friends");
    }

    /// The Infinity Launcher's room comes as a friend's invitation does: the player says whether to join.
    fn invitation(&self, game: Game) {
        let asked = match self.online.take_offered() {
            Some(room) => Some((offer(&room), room)),
            None => self.online.take_invitation().map(|i| (format!("{} invites you to play", i.from), i.id)),
        };
        if let Some((words, room)) = asked {
            game.set_variable("ui_infinity_invitation", &words);
            game.set_variable("ui_infinity_invitation_code", &room);
            game.open_menu("infinity_invite");
        }
    }
}

/// The question about a room chosen outside the game. Only a code means something to the player.
fn offer(room: &str) -> String {
    match infinity::listing::read_code(room) {
        Some(code) => format!("Join room {code}, as the Infinity Launcher asks?"),
        None => "Join the room you chose in the Infinity Launcher?".into(),
    }
}

fod_plugin::plugin!(load);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_records_server_is_the_one_infinity_names_unless_told() {
        let of = |sdk: Option<&str>, ours: Option<&str>| records_at(sdk.map(String::from), ours.map(String::from));
        assert_eq!(of(None, None).as_deref(), Some(""));
        assert_eq!(of(None, Some("http://127.0.0.1:7310")).as_deref(), Some("http://127.0.0.1:7310"));
        assert_eq!(of(None, Some("Off")), None);
        assert_eq!(of(Some("http://127.0.0.1:1"), Some("off")).as_deref(), Some("http://127.0.0.1:1"));
    }

    #[test]
    fn the_sdk_takes_the_games_settings() {
        let s = settings(Path::new("."), Some("https://mine.example.net"), Log::default());
        assert_eq!((s.records.as_str(), s.version.as_str()), ("https://mine.example.net", env!("CARGO_PKG_VERSION")));
        assert_eq!(game_id(), "friendsofduty");
    }

    #[test]
    fn a_room_is_offered_by_its_code() {
        assert!(offer("k7q2m9xd").contains("K7Q2-M9XD"));
        assert!(!offer("6f1c0b9e55").contains("6f1c"));
    }
}
