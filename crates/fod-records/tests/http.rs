//! The server over HTTP, with passes as the Identity service signs them.

mod common;

use common::{Identity, answer, decided, get, get_as, post};
use fod_records::{App, http::unix, store::Store};
use serde_json::json;
use std::sync::atomic::Ordering;
use std::time::Duration;

fn start(up: bool) -> (String, Identity, tempfile::TempDir) {
    let (network, dir) = (Identity::start(up), tempfile::tempdir().unwrap());
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let app = App::new(Store::in_memory().unwrap(), &url, &network.url, dir.path().join("records.key")).unwrap();
    std::thread::spawn(move || fod_records::serve(app, l, std::future::pending()));
    (url, network, dir)
}

#[test]
fn a_pass_is_for_this_server_and_this_game() {
    let (url, network, _dir) = start(true);
    let code = |pass: &str| get_as(&format!("{url}/v1/matches/{}", "0".repeat(32)), pass).1["error"]["code"].clone();
    // The released games' passes name no game.
    assert_eq!(code(&network.pass("Ann", &url, None)), "NO_MATCH");
    assert_eq!(code(&network.pass("Ann", &url, Some("friendsofduty"))), "NO_MATCH");
    for (why, bad) in [
        ("another game's", network.pass("Ann", &url, Some("othergame"))),
        ("another server's", network.pass("Ann", "https://elsewhere.invalid", None)),
        ("out of date", network.pass_at("Ann", &url, None, unix() - 1000)),
        ("not a gamertag", network.pass("A nn", &url, None)),
        ("another network's", Identity::start(true).pass("Ann", &url, None)),
        ("nonsense", "nplnid1.e30.x".into()),
    ] {
        assert_eq!(code(&bad), "TOKEN_INVALID", "{why}");
    }
}

#[test]
fn a_player_waits_for_the_networks_keys_and_not_for_ever() {
    let (url, network, _dir) = start(false);
    let ask = || get_as(&format!("{url}/v1/matches/{}", "0".repeat(32)), &network.pass("Ann", &url, None));
    let (status, v) = ask();
    assert_eq!((status, &v["error"]["code"]), (503, &json!("NO_KEYS")));
    // The boards need nobody's word.
    assert_eq!(get(&format!("{url}/v1/boards/0")).0, 200);
    let up = network.up.clone();
    let later = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        up.store(true, Ordering::SeqCst);
    });
    let known = (0..5).map(|_| ask()).any(|(status, v)| status == 404 && v["error"]["code"] == "NO_MATCH");
    later.join().unwrap();
    assert!(known);
}
#[test]
fn matches_count_when_the_players_agree_and_make_the_boards() {
    let (url, network, _dir) = start(true);
    let matches = format!("{url}/v1/matches");
    // Ids as the host's game makes them: 32 hexadecimal digits.
    let (first, other) = ("ab".repeat(16), "cd".repeat(16));
    let (first, other) = (first.as_str(), other.as_str());
    let (ann, bob) = (network.pass("Ann", &url, None), network.pass("Bob", &url, None));
    let lines = json!([{"name": "Ann", "kills": 12, "deaths": 5}, {"name": "Bob", "kills": 20, "deaths": 2}]);
    let report = json!({"match": first, "board": 0, "lines": lines});
    assert_eq!(post(&matches, &ann, report.clone()), (200, json!({"state": "waiting"})));
    // A token for another server, or none, is not taken; nor a report its sender is not on, nor nonsense.
    let elsewhere = network.pass("Cid", "https://elsewhere.invalid", None);
    assert_eq!(post(&matches, &elsewhere, report.clone()).0, 401);
    assert_eq!(post(&matches, "", report.clone()).0, 401);
    let cid = network.pass("Cid", &url, None);
    assert_eq!(post(&matches, &cid, report.clone()).1["error"]["code"], "NOT_IN_MATCH");
    let wrong = [
        (json!({"match": "nope", "lines": lines}), "MATCH"),
        (json!({"match": first, "lines": []}), "LINES"),
        (json!({"match": first, "lines": [{"name": "Ann", "kills": 501, "deaths": 0}]}), "TOO_MUCH"),
        (
            json!({"match": first, "lines": [{"name": "Ann", "kills": 1, "deaths": 0}, {"name": "ann", "kills": 1, "deaths": 0}]}),
            "LINES",
        ),
        (json!({"match": first, "lines": [{"name": "A n", "kills": 1, "deaths": 0}]}), "LINES"),
    ];
    for (body, code) in wrong {
        assert_eq!(post(&matches, &ann, body).1["error"]["code"], code);
    }
    assert_eq!(post(&matches, &ann, json!({"match": first, "board": 9, "lines": lines})).0, 404);
    assert_eq!(get_as(&format!("{matches}/{first}"), &ann).1, json!({"state": "waiting"}));
    assert_eq!(get(&format!("{matches}/{first}")).0, 401);

    // Bob agrees: both lines count, as soon as everybody on the scoreboard has said.
    assert_eq!(post(&matches, &bob, report).0, 200);
    assert_eq!(decided(&url, &ann, first), json!({"state": "counted", "kills": 12, "deaths": 5, "rank": 2}));
    assert_eq!(decided(&url, &bob, first)["state"], "counted");

    // Another match, of three. Cid gives himself more than he had, and Bob gives Cid other numbers again: Ann and Bob
    // do not agree on Cid, so his line does not count. Theirs do, as the other two give them alike.
    let line = |name: &str, kills: u64| json!({"name": name, "kills": kills, "deaths": 1});
    let board_of = |cid: u64| json!([line("Ann", 1), line("Bob", 1), line("Cid", cid)]);
    for (token, cid_kills) in [(&ann, 1), (&bob, 9), (&cid, 40)] {
        assert_eq!(post(&matches, token, json!({"match": other, "lines": board_of(cid_kills)})).0, 200);
    }
    assert_eq!(decided(&url, &cid, other), json!({"state": "refused"}));
    assert_eq!(decided(&url, &ann, other)["kills"], 1);
    assert_eq!(get_as(&format!("{matches}/{}", "0".repeat(32)), &ann).0, 404);

    let (status, board) = get(&format!("{url}/v1/boards/0?first=1&count=10"));
    assert_eq!((status, board["total"].as_u64()), (200, Some(2)));
    let names: Vec<_> = board["rows"].as_array().unwrap().iter().map(|r| r["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Bob", "Ann"]);
    assert_eq!((board["rows"][1]["kills"].as_u64(), board["rows"][1]["deaths"].as_u64()), (Some(13), Some(6)));

    let (_, some) = get(&format!("{url}/v1/boards/0/players?names=ann,cid"));
    assert_eq!((some["rows"][0]["place"].as_u64(), some["rows"][1].is_null()), (Some(2), true));

    // The Infinity Launcher's: the month, and a player's place in it.
    let (_, month) = get(&format!("{url}/v1/boards/month?limit=50"));
    assert_eq!(month["lines"][0], json!({"place": 1, "name": "Bob", "value": 21}));
    let (_, me) = get(&format!("{url}/v1/players/Ann"));
    assert_eq!((me["month_place"].as_u64(), me["month_points"].as_u64()), (Some(2), Some(13)));
    assert_eq!(get(&format!("{url}/v1/players/nobody")).0, 404);

    // The same in the way every game on the network answers.
    let (_, all) = get(&format!("{url}/v1/boards?top=1"));
    let kills = &all["boards"][0];
    assert_eq!((&kills["id"], &kills["periods"]), (&json!("kills"), &json!(["ever", "month"])));
    assert_eq!((&kills["top"]["name"], &kills["top"]["value"]), (&json!("Bob"), &json!(21)));
    assert!(get(&format!("{url}/v1/boards")).1["boards"][0]["top"].is_null());
    for period in ["", "?period=", "?period=ever&count=50", "?period=month&count=50"] {
        let (status, b) = get(&format!("{url}/v1/boards/kills{period}"));
        assert_eq!((status, &b["total"]), (200, &json!(2)), "{period}");
        let ann = &b["lines"][1];
        assert_eq!(
            (&ann["place"], &ann["name"], &ann["value"], &ann["also"]),
            (&json!(2), &json!("Ann"), &json!(13), &json!([6]))
        );
    }
    assert_eq!(get(&format!("{url}/v1/boards/kills?period=last-month")).1, json!({"lines": [], "total": 0}));
    let place =
        |period: &str| json!({"board": "kills", "period": period, "place": 2, "of": 2, "value": 13, "also": [6]});
    assert_eq!(get(&format!("{url}/v1/players/ANN")).1["places"], json!([place("ever"), place("month")]));
    let code = |path: &str| {
        let (status, v) = get(&format!("{url}/v1/boards/{path}"));
        (status, v["error"]["code"].as_str().unwrap_or_default().to_string())
    };
    assert_eq!(code("kills?period=week"), (400, "PERIOD".into()));
    assert_eq!(code("deaths"), (404, "NO_BOARD".into()));
    assert_eq!(code("9"), (404, "NO_BOARD".into()));
    let read = ureq::get(&format!("{url}/v1/boards/kills")).call().unwrap();
    assert_eq!(read.header("access-control-allow-origin"), Some("*"));
    assert_eq!(read.header("cache-control"), Some("public, max-age=60"));
    let Err(ureq::Error::Status(404, no)) = ureq::get(&format!("{url}/v1/boards/deaths")).call() else { panic!() };
    assert_eq!(no.header("access-control-allow-origin"), Some("*"), "a web page may read why not");
}

#[test]
fn one_who_reads_without_end_waits_and_others_do_not() {
    let (url, _network, _dir) = start(true);
    let boards = format!("{url}/v1/boards");
    // As the proxy says it: what they claim themselves comes first, and a household is one however many addresses it has.
    let from = |who: &str| match ureq::get(&boards).set("X-Forwarded-For", who).call() {
        Err(ureq::Error::Status(429, r)) => {
            assert_eq!(r.header("retry-after"), Some("1"));
            429
        }
        r => answer(r).0,
    };
    let all: Vec<u16> = (0..70).map(|n| from(&format!("198.51.100.{n}, 2001:db8:1:2::{n:x}"))).collect();
    assert_eq!((all[0], all[59], all[69]), (200, 200, 429));
    assert_eq!(from("2001:db8:1:3::1"), 200);
    // A proxy that does not say who asks: nobody waits for the others.
    assert!((0..70).all(|_| get(&boards).0 == 200));
}
