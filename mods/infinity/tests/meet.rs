//! Players meet on a network of this computer's own, through everything but the game itself.

mod common;

use common::{Network, Other, Player};
use fod_infinity::online::Signing;
use fod_infinity::records::{NO_BOARDS, NOT_FOUND};
use fod_infinity::scoreboard::{Board, Line};
use fod_net::room::Settings;
use fod_net::{Event, Refusal};
use fod_plugin::rooms::{Provider, ScoreAnswer, ScoreAsk};
use infinity::run::Sign;
use std::time::{Duration, Instant};

fn settings() -> Settings {
    Settings { max: 4, numbers: vec![(76, 2)], ..Settings::default() }
}

/// Keeps a room, and waits until it is in the list. Its number and its code.
fn keep(p: &mut Player) -> (u64, String) {
    let id = p.net.create(settings(), 0, vec![], None).id;
    p.told("Your room is on Infinity.");
    let code = p.until("the room's code", |p| p.online.room_code());
    (id, code)
}

fn enter(p: &mut Player, request: u32, room: u64) -> u16 {
    p.net.join(request, room, 1, &[], None);
    p.hears("the way in", |e| match e {
        Event::Entered(n, _, me) if *n == request => Some(*me),
        Event::Refused(n, why) if *n == request => panic!("not let in: {why:?}"),
        _ => None,
    })
}

fn refused(p: &mut Player, request: u32, room: u64) -> Refusal {
    p.net.join(request, room, 1, &[], None);
    p.hears("a refusal", |e| if let Event::Refused(n, r) = e { (*n == request).then_some(*r) } else { None })
}

#[test]
fn a_match_and_its_end() {
    let network = Network::start();
    let (mut ann, mut bob) = (Player::new(&network, "Ann"), Player::new(&network, "Bob"));
    let (room, _) = keep(&mut ann);
    let found = bob.finds(1);
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].id, found[0].owner.as_str(), &found[0].numbers[..]), (room, "Ann", &[(76, 2)][..]));
    assert!(ann.finds(2).is_empty(), "her own room is not among those she finds");

    let me = enter(&mut bob, 3, room);
    assert_eq!(ann.hears("Bob", |e| if let Event::Joined(m) = e { Some(m.name.clone()) } else { None }), "Bob");
    let mut got = (None, None);
    let end = Instant::now() + Duration::from_secs(5);
    while (got.0.is_none() || got.1.is_none()) && Instant::now() < end {
        bob.net.send(1, &[0xAB; 1400]);
        ann.net.send(me, b"back");
        std::thread::sleep(Duration::from_millis(5));
        got = (got.0.or_else(|| ann.net.receive()), got.1.or_else(|| bob.net.receive()));
    }
    assert_eq!(got, (Some((me, vec![0xAB; 1400])), Some((1, b"back".to_vec()))));

    // The game is done, and says so to those still there.
    ann.net.leave();
    bob.hears("the end of the room", |e| matches!(e, Event::Closed(_)).then_some(()));
    // She keeps another one: Bob gets into it, and nothing of the first is in the way.
    let end = Instant::now() + Duration::from_secs(3);
    while ann.online.room_code().is_some() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(ann.online.room_code(), None, "a room that was closed is not on Infinity");
    let next = ann.net.create(settings(), 0, vec![], None).id;
    let code = ann.until("the next room's code", |p| p.online.room_code());
    bob.online.choose(&code);
    bob.net.search(4);
    let seen = bob.hears("the next room", |e| if let Event::Chosen(4, l) = e { Some(l.id) } else { None });
    assert_eq!(seen, next);
    enter(&mut bob, 5, next);
}

#[test]
fn whoever_is_put_out_stays_out() {
    let network = Network::start();
    let (mut ann, mut bob) = (Player::new(&network, "Ann"), Player::new(&network, "Bob"));
    let (room, _) = keep(&mut ann);
    bob.finds(1);
    let me = enter(&mut bob, 2, room);
    // Bob leaves by himself, and may come back.
    bob.net.leave();
    ann.hears("Bob's way out", |e| matches!(e, Event::Left(..)).then_some(()));
    std::thread::sleep(Duration::from_millis(1500));
    bob.finds(3);
    let again = enter(&mut bob, 4, room);
    assert_ne!(again, me);
    // Put out, he hears it, and is refused: once for each time he asks, at once.
    ann.net.kick(again);
    bob.hears("the kick", |e| (*e == Event::Kicked).then_some(()));
    std::thread::sleep(Duration::from_millis(1500));
    bob.finds(5);
    let asked = Instant::now();
    let why = refused(&mut bob, 6, room);
    assert!(matches!(why, Refusal::Kicked | Refusal::NotAllowed), "{why:?}");
    assert!(asked.elapsed() < Duration::from_secs(8), "at once, not when the patience runs out");
    let ends = bob.world.ends().len();
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(bob.world.ends().len(), ends, "nobody asks for the seat again by themselves");
}

#[test]
fn nobody_plays_under_another_name() {
    let network = Network::start();
    let mut ann = Player::new(&network, "Ann");
    let mut mallory = Player::with(&network, "Mallory", Other { name: Some("Bob"), ..Other::default() });
    let (room, _) = keep(&mut ann);
    mallory.finds(1);
    assert_eq!(refused(&mut mallory, 2, room), Refusal::NotAllowed);
    // Nor do they keep a room as somebody else.
    let (room, _) = keep(&mut mallory);
    let mut cid = Player::new(&network, "Cid");
    let owners: Vec<_> = cid.finds(3).into_iter().map(|l| (l.id, l.owner)).collect();
    assert!(owners.contains(&(room, "Bob".into())), "{owners:?}");
    assert_eq!(refused(&mut cid, 4, room), Refusal::NotAllowed);
    cid.told("not who the list says");
}

#[test]
fn other_modes_and_versions_do_not_meet() {
    let network = Network::start();
    let mut ann = Player::with(&network, "Ann", Other { united_offensive: true, ..Other::default() });
    let mut old = Player::with(&network, "Old", Other { version: Some("0.1.2"), ..Other::default() });
    let mut bob = Player::new(&network, "Bob");
    let ((_, uo), (_, before)) = (keep(&mut ann), keep(&mut old));
    assert!(bob.finds(1).is_empty());
    for (request, code, word) in [(2, uo, "United Offensive"), (3, before, "another version")] {
        bob.online.choose(&code);
        assert!(bob.finds(request).is_empty());
        bob.told(word);
    }
}

#[test]
fn a_friend_is_invited() {
    let network = Network::start();
    network.befriend("Ann", "Bob");
    let (mut ann, mut bob) = (Player::new(&network, "Ann"), Player::new(&network, "Bob"));
    assert!(!ann.online.invite(), "into which room?");
    let (room, _) = keep(&mut ann);
    ann.until("her friends", |p| (p.online.friends()? == ["Bob"]).then_some(()));
    assert!(ann.online.invite());
    assert_eq!(ann.online.take_inviting(), Some(vec!["Bob".into()]));
    assert_eq!(ann.online.take_inviting(), None, "once");
    ann.online.send_invitation(Vec::new());
    ann.told("Your friend is invited.");
    let i = bob.until("the invitation", |p| p.online.take_invitation());
    assert_eq!(i.from, "Ann");
    bob.online.choose(&i.id);
    bob.net.search(1);
    let seen = bob.hears("Ann's room", |e| if let Event::Chosen(1, l) = e { Some(l.id) } else { None });
    assert_eq!(seen, room);
    enter(&mut bob, 2, room);
    // An invitation is good once.
    bob.online.choose(&i.id);
    assert!(bob.finds(3).is_empty());
    bob.told("That invitation is over.");
}

#[test]
fn the_account_goes_while_they_play() {
    let network = Network::start();
    let (mut ann, mut bob) = (Player::new(&network, "Ann"), Player::new(&network, "Bob"));
    let (room, _) = keep(&mut ann);
    bob.finds(1);
    enter(&mut bob, 2, room);
    let mut cid = Player::new(&network, "Cid");
    cid.finds(1);
    enter(&mut cid, 2, room);
    // Out: the game says so at once, and plays on the local network from then on.
    bob.online.sign_out();
    bob.told("restart the game to play online");
    let since = Instant::now();
    bob.hears("the end of the room", |e| matches!(e, Event::Closed(_)).then_some(()));
    assert!(since.elapsed() < Duration::from_secs(1), "not when the silence is noticed");
    assert!(!bob.online.search(9), "the local network is searched");
    assert!(bob.online.friends().is_none());
    assert!(bob.world.told("signed out"), "why, too");
    let left = |name: &'static str| move |e: &Event| matches!(e, Event::Left(m, _) if m.name == name).then_some(());
    ann.hears("Bob's way out", left("Bob"));
    // Somebody else on a guest's computer: the room is over for Cid's game, and what it still says does not take Zoe there.
    network.sign_in("Cid", "Zoe");
    let words = "You are Zoe now. Restart the game to play online.";
    cid.told(words);
    let since = Instant::now();
    cid.net.send(1, b"still here?");
    cid.hears("the end of the room", |e| matches!(e, Event::Closed(_)).then_some(()));
    assert!(since.elapsed() < Duration::from_secs(1), "not when the silence is noticed");
    ann.hears("Cid's way out", left("Cid"));
    assert_eq!(refused(&mut cid, 3, room), Refusal::NotAllowed);
    assert!(cid.online.room_code().is_none());
    assert_eq!(cid.world.last_told(), words, "nothing takes its place");
    ann.net.receive();
    // Somebody else on Ann's computer: she does not play on as them.
    network.sign_in("Ann", "Zed");
    ann.told("You are Zed now. Restart the game to play online.");
    assert!(!ann.online.search(9) && ann.online.room_code().is_none());
}

#[test]
fn a_new_gamertag_needs_a_new_start() {
    let network = Network::start();
    network.rename("Ann", "Anna");
    let mut ann = Player::new(&network, "Ann");
    ann.told("You are Anna now. Restart the game to play online.");
}

#[test]
fn a_sign_in_from_the_menus() {
    let network = Network::start();
    let mut new = Player::new(&network, "");
    new.until("nobody", |p| p.online.signed_out().then_some(()));
    assert!(!new.online.search(1) && new.online.friends().is_none(), "the local network, as without the mod");
    assert!(new.world.pages().is_empty(), "no page opens by itself");
    new.online.sign_in();
    let Signing::Page { url, code } = new.signing() else { panic!("no page") };
    assert_eq!((new.world.pages(), code.as_str()), (vec![url], "K7Q2-M9XD"));
    // Not now.
    new.online.sign_in_cancel();
    new.signed(Sign::Out);
    // Now.
    new.online.sign_in();
    new.until("a page", |p| matches!(p.online.take_signing(), Some(Signing::Page { .. })).then_some(()));
    network.confirm("Newman");
    new.until("the end", |p| (p.online.take_signing() == Some(Signing::Over)).then_some(()));
    new.told("You are signed in as Newman. Restart the game to play online.");
    // The name in the game is still another: nothing of it goes to Infinity before the restart.
    assert!(!new.online.search(2));
}

fn line(name: &str, kills: u16, deaths: u16) -> Line {
    Line { name: name.into(), kills, deaths }
}

/// The match is over, and the game records it.
fn record(p: &mut Player, id: u8, lines: Vec<Line>) -> ScoreAnswer {
    p.online.final_board(Board { id: [id; 16], lines });
    p.score(ScoreAsk::Record { board: 0, score: 1, info: vec![0; 64] })
}

const BEST: ScoreAsk = ScoreAsk::Range { board: 0, first: 1, count: 10 };

/// The leaderboards, as the game's menu asks for them.
fn boards(p: &mut Player) -> Vec<(String, i64, u8)> {
    match p.score(BEST) {
        ScoreAnswer::Rows { rows, .. } => rows.into_iter().flatten().map(|r| (r.name, r.score, r.info[3])).collect(),
        other => panic!("{other:?}"),
    }
}

/// The matches kept on a player's computer, as text.
fn kept(network: &Network, name: &str) -> String {
    std::fs::read_to_string(network.folder.path().join(name).join("matches.json")).unwrap_or_default()
}

/// Both report the two matches they have kept, and those count.
fn reported(ann: &mut Player, bob: &mut Player) {
    for p in [&mut *ann, &mut *bob] {
        p.until("both reports", |p| {
            let done = p.world.times_noted("a kept match is reported") + p.world.times_noted("the match counts");
            (done == 2).then_some(())
        });
    }
    // The server decides them a moment after the last report.
    let (end, both) = (Instant::now() + Duration::from_secs(20), [("Ann".into(), 10, 4), ("Bob".into(), 4, 10)]);
    while boards(bob) != both {
        assert!(Instant::now() < end, "they do not count");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn matches_wait_until_the_list_says_where_the_leaderboards_are() {
    let network = Network::start();
    let url = network.records();
    // The list is one that says nothing of leaderboards.
    let (mut ann, mut bob) = (Player::new(&network, "Ann"), Player::new(&network, "Bob"));
    for id in [1, 2] {
        for p in [&mut ann, &mut bob] {
            let answer = record(p, id, vec![line("Ann", 5, 2), line("Bob", 2, 5)]);
            assert_eq!(answer, ScoreAnswer::Failed);
        }
    }
    // The menu says something sensible, and the match itself was nothing to say it for.
    assert!(!ann.world.told("leaderboards"));
    assert_eq!(ann.score(BEST), ScoreAnswer::Failed);
    ann.told(NOT_FOUND);
    // The game ends, and starts again: nothing is lost.
    drop((ann, bob));
    for name in ["Ann", "Bob"] {
        assert!(kept(&network, name).contains(&"01".repeat(16)) && kept(&network, name).contains(&"02".repeat(16)));
    }
    let (mut ann, mut bob) = (Player::new(&network, "Ann"), Player::new(&network, "Bob"));
    for p in [&mut ann, &mut bob] {
        assert!(p.world.noted("matches kept for the leaderboards: 2"));
        p.until("the list's silence", |p| p.world.noted("the list does not say it").then_some(()));
    }
    // One who plays under another name on this computer has none of it.
    let folder = network.folder.path();
    std::fs::create_dir_all(folder.join("Zoe")).unwrap();
    std::fs::copy(folder.join("Ann").join("matches.json"), folder.join("Zoe").join("matches.json")).unwrap();
    let zoe = Player::new(&network, "Zoe");
    assert!(!zoe.world.noted("matches kept"));
    // Now the list says it.
    network.name_records(&url);
    reported(&mut ann, &mut bob);
    assert_eq!(kept(&network, "Ann") + &kept(&network, "Bob"), "", "nothing is reported twice");
    assert!(kept(&network, "Zoe").contains("Ann"), "nor by somebody else");
}

#[test]
fn a_list_that_names_no_leaderboards_costs_no_match() {
    let network = Network::start();
    let url = network.records();
    // None at all, and then an address that no game takes: either may be a mistake.
    for (id, named) in [(1, ""), (2, "http://records.example.net")] {
        network.name_records(named);
        for name in ["Ann", "Bob"] {
            let mut p = Player::new(&network, name);
            assert_eq!(record(&mut p, id, vec![line("Ann", 5, 2), line("Bob", 2, 5)]), ScoreAnswer::Failed);
            assert_eq!(p.score(BEST), ScoreAnswer::Failed);
            p.told(NO_BOARDS);
            // For as long as the matches would have taken to go.
            let end = Instant::now() + Duration::from_secs(2);
            p.until("a while", |_| (Instant::now() > end).then_some(()));
            assert_eq!(kept(&network, name).matches("\"match\"").count(), usize::from(id));
        }
    }
    network.name_records(&url);
    let (mut ann, mut bob) = (Player::new(&network, "Ann"), Player::new(&network, "Bob"));
    reported(&mut ann, &mut bob);
    assert_eq!(kept(&network, "Ann") + &kept(&network, "Bob"), "");
}
#[test]
fn a_ranked_match_counts() {
    let network = Network::start();
    let url = network.records();
    let with = || Other { records: url.clone(), ..Other::default() };
    let (mut ann, mut bob) = (Player::with(&network, "Ann", with()), Player::with(&network, "Bob", with()));
    let play = |p: &mut Player, id: u8, lines: Vec<Line>| {
        let answer = record(p, id, lines);
        assert!(matches!(answer, ScoreAnswer::Recorded { .. }), "{answer:?}");
    };
    assert!(boards(&mut ann).is_empty());
    for p in [&mut ann, &mut bob] {
        play(p, 1, vec![line("Ann", 5, 2), line("Bob", 2, 5)]);
    }
    for p in [&mut ann, &mut bob] {
        p.until("the word on the match", |p| p.world.noted("the match counts").then_some(()));
    }
    let after = vec![("Ann".to_string(), 5, 2), ("Bob".to_string(), 2, 5)];
    assert_eq!(boards(&mut bob), after);
    // Bob's game says more of him than the others' do, and those do not agree on him either: his line does not count,
    // and he hears it.
    let mut cid = Player::with(&network, "Cid", with());
    let three = |bob| vec![line("Ann", 5, 2), line("Bob", bob, 5), line("Cid", 1, 1)];
    play(&mut ann, 2, three(2));
    play(&mut cid, 2, three(3));
    play(&mut bob, 2, three(90));
    bob.told("didn't count");
    assert_eq!(boards(&mut bob), [("Ann".into(), 10, 4), ("Bob".into(), 2, 5), ("Cid".into(), 1, 1)]);
}
