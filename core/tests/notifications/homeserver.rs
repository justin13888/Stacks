//! A homeserver with what the Matrix channel uses of the client-server API:
//! `whoami`, room creation with an alias, membership, and sending under a
//! transaction id, which it honours as a real one does.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde_json::{Value, json};
use stacks_core::config::models::MatrixConfig;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

pub const TOKEN: &str = "syt_bot_s3cr3t";
pub const BOT: &str = "@stacks:hs.test";

/// One room the bot opened.
pub struct Room {
    pub id: String,
    pub alias: String,
    /// The user invited, and their membership.
    pub user: String,
    pub membership: &'static str,
    pub bot: Bot,
    /// Transaction id and text of each message, in order.
    pub messages: Vec<(String, String)>,
}

/// Where the bot stands in a room.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Bot {
    Joined,
    /// Removed: it still reads the state as it was then, and does nothing
    /// else.
    Left,
    /// The homeserver knows nothing of it there.
    Unknown,
}

#[derive(Default)]
pub struct State {
    pub rooms: Vec<Room>,
    /// Every request is answered with this, when set.
    pub failing: Option<ResponseTemplate>,
    /// Sends (not other requests) are answered with this, when set.
    pub send_failing: Option<ResponseTemplate>,
    /// Nobody can be invited to a room that is already open.
    pub invites_refused: bool,
    /// Take a message, but answer only after this long.
    pub slow_send: Option<Duration>,
    pub requests: Vec<String>,
}

pub struct Homeserver {
    server: MockServer,
    state: Arc<Mutex<State>>,
}

impl Homeserver {
    pub async fn start() -> Self {
        let server = MockServer::start().await;
        let state = Arc::new(Mutex::new(State::default()));
        Mock::given(any())
            .respond_with(Answers(state.clone()))
            .mount(&server)
            .await;
        Self { server, state }
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    pub fn config(&self) -> MatrixConfig {
        MatrixConfig {
            homeserver_url: self.server.uri(),
            access_token: TOKEN.into(),
            id_claim: "matrix_id".into(),
        }
    }

    /// Every message in every room, by its text.
    pub fn messages(&self) -> Vec<String> {
        let state = self.state();
        let messages = state.rooms.iter().flat_map(|r| &r.messages);
        messages.map(|(_, text)| text.clone()).collect()
    }
}

pub fn error(status: u16, code: &str) -> ResponseTemplate {
    // The prose repeats what a log must not.
    let prose = format!("{TOKEN} may not do this to @ada:hs.test");
    ResponseTemplate::new(status).set_body_json(json!({ "errcode": code, "error": prose }))
}

struct Answers(Arc<Mutex<State>>);

impl Respond for Answers {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let mut state = self.0.lock().unwrap();
        let path: Vec<String> = request.url.path_segments().unwrap().map(unescape).collect();
        assert_eq!(path[..3], ["_matrix", "client", "v3"]);
        let path: Vec<&str> = path[3..].iter().map(String::as_str).collect();
        state.requests.push(path.join("/"));
        if let Some(failing) = &state.failing {
            return failing.clone();
        }
        if request.headers["authorization"] != format!("Bearer {TOKEN}") {
            return error(401, "M_UNKNOWN_TOKEN");
        }
        let body: Value = serde_json::from_slice(&request.body).unwrap_or_default();
        let answer = answer(&mut state, &path, &body);
        match state.slow_send {
            Some(slow) if path.contains(&"send") => answer.set_delay(slow),
            _ => answer,
        }
    }
}

fn ok(body: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

fn answer(state: &mut State, path: &[&str], body: &Value) -> ResponseTemplate {
    match path {
        ["account", "whoami"] => ok(json!({ "user_id": BOT })),
        ["createRoom"] => {
            let alias = body["room_alias_name"].as_str().unwrap().to_owned();
            if state.rooms.iter().any(|r| r.alias == alias) {
                return error(400, "M_ROOM_IN_USE");
            }
            assert_eq!(body["is_direct"], json!(true));
            let id = format!("!room/{}:hs.test", state.rooms.len());
            state.rooms.push(Room {
                id: id.clone(),
                alias,
                user: body["invite"][0].as_str().unwrap().to_owned(),
                membership: "invite",
                bot: Bot::Joined,
                messages: Vec::new(),
            });
            ok(json!({ "room_id": id }))
        }
        ["directory", "room", alias] => {
            let found = state
                .rooms
                .iter()
                .find(|r| format!("#{}:hs.test", r.alias) == *alias);
            match found {
                Some(room) => ok(json!({ "room_id": room.id })),
                None => error(404, "M_NOT_FOUND"),
            }
        }
        ["rooms", id, rest @ ..] => {
            let send_failing = state.send_failing.clone();
            let invites_refused = state.invites_refused;
            let known = |r: &&mut Room| r.id == *id && r.bot != Bot::Unknown;
            let Some(room) = state.rooms.iter_mut().find(known) else {
                return error(403, "M_FORBIDDEN");
            };
            match rest {
                ["state", "m.room.member", BOT] => {
                    let joined = room.bot == Bot::Joined;
                    ok(json!({ "membership": if joined { "join" } else { "leave" } }))
                }
                ["state", "m.room.member", user] if *user == room.user => {
                    ok(json!({ "membership": room.membership }))
                }
                _ if room.bot == Bot::Left => error(403, "M_FORBIDDEN"),
                ["invite"] if invites_refused => error(403, "M_FORBIDDEN"),
                ["invite"] => {
                    room.membership = "invite";
                    ok(json!({}))
                }
                ["send", "m.room.message", txn] => {
                    if let Some(failing) = send_failing {
                        return failing;
                    }
                    assert_eq!(body["msgtype"], "m.text");
                    if !room.messages.iter().any(|(sent, _)| sent == txn) {
                        let text = body["body"].as_str().unwrap().to_owned();
                        room.messages.push(((*txn).to_owned(), text));
                    }
                    ok(json!({ "event_id": format!("$ev-{txn}") }))
                }
                _ => error(404, "M_UNRECOGNIZED"),
            }
        }
        _ => error(404, "M_UNRECOGNIZED"),
    }
}

/// Percent-decode one path segment.
fn unescape(segment: &str) -> String {
    let mut out = Vec::new();
    let mut bytes = segment.bytes();
    while let Some(b) = bytes.next() {
        if b == b'%' {
            let hex = [bytes.next().unwrap(), bytes.next().unwrap()];
            out.push(u8::from_str_radix(std::str::from_utf8(&hex).unwrap(), 16).unwrap());
        } else {
            out.push(b);
        }
    }
    String::from_utf8(out).unwrap()
}
