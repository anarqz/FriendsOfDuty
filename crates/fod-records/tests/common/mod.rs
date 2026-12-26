//! A network of this computer's own, for made-up players: the Identity service's keys and the passes it signs.
#![allow(dead_code)]

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use ed25519_dalek::{Signer, SigningKey};
use fod_records::http::unix;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub struct Identity {
    pub url: String,
    key: SigningKey,
    /// Whether it answers.
    pub up: Arc<AtomicBool>,
}

impl Identity {
    pub fn start(up: bool) -> Identity {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let key = SigningKey::from_bytes(&[3; 32]);
        let public = B64.encode(key.verifying_key().as_bytes());
        let keys = json!({"issuer": url, "keys": [{"kid": "id1", "publicKey": public}]}).to_string();
        let up = Arc::new(AtomicBool::new(up));
        let answers = up.clone();
        std::thread::spawn(move || {
            for mut s in l.incoming().flatten() {
                let mut asked = Vec::new();
                let mut some = [0; 1024];
                while !asked.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut some) {
                        Ok(n) if n > 0 => asked.extend(&some[..n]),
                        _ => break,
                    }
                }
                let ok = answers.load(Ordering::SeqCst) && asked.starts_with(b"GET /identity/v1/keys ");
                let (status, body) = if ok { ("200 OK", keys.as_str()) } else { ("503 Away", "{}") };
                let _ = write!(
                    s,
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        Identity { url, key, up }
    }

    /// A pass for a player at the server at `aud`. Without a `game`, as the released games get them.
    pub fn pass(&self, name: &str, aud: &str, game: Option<&str>) -> String {
        self.pass_at(name, aud, game, unix())
    }

    pub fn pass_at(&self, name: &str, aud: &str, game: Option<&str>, now: u64) -> String {
        let id = name.to_lowercase();
        let mut claims = json!({"v": 1, "iss": self.url, "kid": "id1", "sub": id, "uid": format!("u-{id}"),
            "name": name, "aud": aud, "iat": now, "exp": now + 600});
        if let Some(game) = game {
            claims["game"] = game.into();
        }
        let input = format!("nplnid1.{}", B64.encode(claims.to_string()));
        format!("{input}.{}", B64.encode(self.key.sign(input.as_bytes()).to_bytes()))
    }
}

pub fn answer(r: Result<ureq::Response, ureq::Error>) -> (u16, Value) {
    match r {
        Ok(r) => (r.status(), r.into_json().unwrap()),
        Err(ureq::Error::Status(s, r)) => (s, r.into_json().unwrap_or_default()),
        Err(e) => panic!("{e}"),
    }
}

pub fn get(url: &str) -> (u16, Value) {
    answer(ureq::get(url).call())
}

pub fn get_as(url: &str, pass: &str) -> (u16, Value) {
    answer(ureq::get(url).set("Authorization", &format!("Bearer {pass}")).call())
}

pub fn post(url: &str, pass: &str, body: Value) -> (u16, Value) {
    answer(ureq::post(url).set("Authorization", &format!("Bearer {pass}")).send_json(body))
}

/// What became of the line of the pass's player, once the match is decided.
pub fn decided(url: &str, pass: &str, id: &str) -> Value {
    let since = Instant::now();
    loop {
        let (status, v) = get_as(&format!("{url}/v1/matches/{id}"), pass);
        assert_eq!(status, 200, "{v}");
        if v["state"] != "waiting" || since.elapsed() > Duration::from_secs(10) {
            return v;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
