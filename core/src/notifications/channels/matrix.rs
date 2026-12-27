//! Matrix, through a bot account on the administrator's homeserver.
//!
//! The bot opens one direct room per user and keeps writing to it. Messages
//! are not end-to-end encrypted: the homeservers in the room can read them.

use std::sync::Mutex;
use std::time::Duration;

use chrono::{DateTime, Utc};
use reqwest::{Method, StatusCode, Url};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, DbErr, Statement};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{DELIVERY_TIMEOUT, DeliveryClient};
use crate::config::models::MatrixConfig;
use crate::notifications::address::is_matrix_id;
use crate::notifications::error::{DeliveryFailure, FailureKind, SendError};

/// The most of a homeserver's answer Stacks reads. The answers it asks for
/// are a few hundred bytes.
const MAX_ANSWER_BYTES: usize = 64 * 1024;

/// What a membership request asks, for a failure to say.
const MEMBER: &str = "say who is in a room";

/// Sends notifications as Matrix messages.
pub struct MatrixChannel {
    client: DeliveryClient,
    homeserver: Url,
    token: String,
    /// The bot's own user id, once the homeserver has said it.
    bot: Mutex<Option<String>>,
}

/// What the homeserver said to one request.
struct Answer {
    status: StatusCode,
    /// The Matrix error code, such as `M_FORBIDDEN`; empty without one.
    code: String,
    retry_after: Option<Duration>,
    body: Value,
}

impl Answer {
    fn is(&self, status: StatusCode) -> bool {
        self.status == status
    }

    /// The answer's body when the homeserver did what was asked, or the
    /// failure, saying what `asked` was.
    fn accepted(self, asked: &str) -> Result<Value, DeliveryFailure> {
        if self.status.is_success() {
            return Ok(self.body);
        }
        let kind = match self.status {
            StatusCode::UNAUTHORIZED => FailureKind::Credentials,
            StatusCode::TOO_MANY_REQUESTS => FailureKind::RateLimited,
            status if status.is_server_error() => FailureKind::Server,
            _ => FailureKind::Refused,
        };
        let code = if self.code.is_empty() {
            String::new()
        } else {
            format!(" {}", self.code)
        };
        Err(DeliveryFailure {
            kind,
            detail: format!(
                "the homeserver answered {}{code} when asked to {asked}",
                self.status.as_u16()
            ),
            retry_after: self.retry_after,
        })
    }

    /// The string member `name` of the answer, which the request promises.
    fn string(self, asked: &str, name: &str) -> Result<String, DeliveryFailure> {
        let body = self.accepted(asked)?;
        body.get(name)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| {
                DeliveryFailure::new(
                    FailureKind::Server,
                    format!("the homeserver gave no {name} when asked to {asked}"),
                )
            })
    }
}

/// The bot's room with one user.
struct Room {
    /// The row's id, which the room's alias is made of.
    id: Uuid,
    room_id: Option<String>,
}

/// Whether a room can still carry a message to the user.
enum Usable {
    Yes,
    /// The user is not in it: they left, or never got the invitation. The
    /// bot may not be either: one that left still reads who was in it then.
    Invite,
    /// The bot is not in it, or it is gone.
    No,
}

impl MatrixChannel {
    /// # Errors
    ///
    /// When the homeserver's address is not one. Nothing is contacted.
    pub fn new(config: &MatrixConfig) -> Result<Self, String> {
        let invalid = |why: &str| format!("WW_MATRIX_HOMESERVER_URL: {why}");
        let homeserver = Url::parse(&config.homeserver_url).map_err(|e| invalid(&e.to_string()))?;
        if !matches!(homeserver.scheme(), "http" | "https") || homeserver.host_str().is_none() {
            return Err(invalid("it must be an absolute http or https URL"));
        }
        if !homeserver.username().is_empty()
            || homeserver.password().is_some()
            || homeserver.query().is_some()
            || homeserver.fragment().is_some()
        {
            return Err(invalid(
                "it must be the homeserver's address and nothing else",
            ));
        }
        if !config.access_token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("WW_MATRIX_ACCESS_TOKEN: it must be a single word".to_owned());
        }
        Ok(Self {
            client: DeliveryClient::with_timeout(DELIVERY_TIMEOUT)
                .map_err(|e| format!("the Matrix HTTP client: {e}"))?,
            homeserver,
            token: config.access_token.clone(),
            bot: Mutex::new(None),
        })
    }

    /// Ask the homeserver whose token this is.
    pub(super) async fn check(&self) -> Result<(), DeliveryFailure> {
        self.whoami().await.map(|_| ())
    }

    /// The bot's user id, asked for afresh.
    async fn whoami(&self) -> Result<String, DeliveryFailure> {
        let asked = "say whose access token this is";
        let bot = self
            .call(Method::GET, &["account", "whoami"], None)
            .await?
            .string(asked, "user_id")?;
        if !is_matrix_id(&bot) {
            return Err(DeliveryFailure::new(
                FailureKind::Server,
                format!("the homeserver gave no usable user_id when asked to {asked}"),
            ));
        }
        *self.bot.lock().unwrap_or_else(|e| e.into_inner()) = Some(bot.clone());
        Ok(bot)
    }

    async fn bot(&self) -> Result<String, DeliveryFailure> {
        let known = self.bot.lock().unwrap_or_else(|e| e.into_inner()).clone();
        match known {
            Some(bot) => Ok(bot),
            None => self.whoami().await,
        }
    }

    /// Send one message to `matrix_id`, in the bot's room with that user.
    /// The batch is the transaction id, so a repeated attempt shows once.
    pub(crate) async fn send(
        &self,
        db: &DatabaseConnection,
        batch: Uuid,
        user_id: Uuid,
        matrix_id: &str,
        title: &str,
        body: &str,
    ) -> Result<(), SendError> {
        let bot = self.bot().await?;
        let mut room = remembered(db, user_id, &bot, matrix_id).await?;
        // A room that can no longer be used is replaced, once an attempt.
        let mut replaced = false;
        loop {
            let room_id = match room.room_id.clone() {
                Some(room_id) => room_id,
                None => {
                    let opened = self.open(&room, &bot, matrix_id).await?;
                    remember(db, room.id, &opened).await?;
                    opened
                }
            };
            let usable = match self.usable(&room_id, matrix_id).await? {
                Usable::Yes => true,
                Usable::Invite => self.invite(&room_id, &bot, matrix_id).await?,
                Usable::No => false,
            };
            if usable {
                let answer = self
                    .call(
                        Method::PUT,
                        &[
                            "rooms",
                            &room_id,
                            "send",
                            "m.room.message",
                            &batch.to_string(),
                        ],
                        Some(json!({
                            "msgtype": "m.text",
                            "body": format!("{title}\n\n{body}"),
                        })),
                    )
                    .await?;
                if replaced || !gone(&answer) {
                    answer.accepted("send a message")?;
                    return Ok(());
                }
            } else if replaced {
                return Err(DeliveryFailure::new(
                    FailureKind::Refused,
                    "the room just opened cannot be used",
                )
                .into());
            }
            room = forget(db, &room).await?;
            replaced = true;
        }
    }

    /// Open the direct room `room` stands for and invite the user. The alias
    /// makes this safe to repeat: a room opened by an attempt that crashed
    /// before remembering it is found by the alias instead of made twice.
    async fn open(
        &self,
        room: &Room,
        bot: &str,
        matrix_id: &str,
    ) -> Result<String, DeliveryFailure> {
        let alias = format!("stacks-{}", room.id.simple());
        let answer = self
            .call(
                Method::POST,
                &["createRoom"],
                Some(json!({
                    "preset": "private_chat",
                    "is_direct": true,
                    "invite": [matrix_id],
                    "name": "Stacks",
                    "topic": "Notifications from Stacks",
                    "room_alias_name": alias,
                })),
            )
            .await?;
        if answer.code != "M_ROOM_IN_USE" {
            return answer.string("open a room", "room_id");
        }
        let server = bot.split_once(':').map_or("", |(_, server)| server);
        self.call(
            Method::GET,
            &["directory", "room", &format!("#{alias}:{server}")],
            None,
        )
        .await?
        .string("find the room it opened before", "room_id")
    }

    /// Whether the bot can write to the user in `room_id`.
    async fn usable(&self, room_id: &str, matrix_id: &str) -> Result<Usable, DeliveryFailure> {
        let answer = self.member(room_id, matrix_id).await?;
        if answer.is(StatusCode::FORBIDDEN) {
            return Ok(Usable::No);
        }
        // No membership of this user's in a room the bot can read.
        if answer.is(StatusCode::NOT_FOUND) && answer.code == "M_NOT_FOUND" {
            return Ok(Usable::Invite);
        }
        if answer.is(StatusCode::NOT_FOUND) {
            return Ok(Usable::No);
        }
        let membership = answer.string(MEMBER, "membership")?;
        Ok(match membership.as_str() {
            "join" | "invite" => Usable::Yes,
            "ban" => Usable::No,
            _ => Usable::Invite,
        })
    }

    /// Invite the user to `room_id`. Returns whether the room can be used:
    /// `false` when the bot is not in it any more. A refusal while it is, as
    /// for a user who takes no invitations, is a failure instead: another
    /// room would be refused the same.
    async fn invite(
        &self,
        room_id: &str,
        bot: &str,
        matrix_id: &str,
    ) -> Result<bool, DeliveryFailure> {
        let answer = self
            .call(
                Method::POST,
                &["rooms", room_id, "invite"],
                Some(json!({ "user_id": matrix_id })),
            )
            .await?;
        if gone(&answer) {
            let own = self.member(room_id, bot).await?;
            if gone(&own) || own.string(MEMBER, "membership")? != "join" {
                return Ok(false);
            }
        }
        answer.accepted("invite a user").map(|_| true)
    }

    /// Ask for the membership of `matrix_id` in `room_id`.
    async fn member(&self, room_id: &str, matrix_id: &str) -> Result<Answer, DeliveryFailure> {
        self.call(
            Method::GET,
            &["rooms", room_id, "state", "m.room.member", matrix_id],
            None,
        )
        .await
    }

    /// One client-server API request. Each of `path` is one path segment,
    /// escaped here.
    async fn call(
        &self,
        method: Method,
        path: &[&str],
        body: Option<Value>,
    ) -> Result<Answer, DeliveryFailure> {
        let mut url = self.homeserver.clone();
        if let Ok(mut segments) = url.path_segments_mut() {
            segments
                .pop_if_empty()
                .extend(["_matrix", "client", "v3"])
                .extend(path);
        }
        let mut request = self
            .client
            .http
            .request(method, url)
            .bearer_auth(&self.token);
        if let Some(body) = &body {
            request = request.json(body);
        }
        let mut response = request.send().await.map_err(|e| self.client.failure(e))?;
        let status = response.status();
        let header = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| retry_after(v, Utc::now()));
        let mut raw = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|e| self.client.failure(e))? {
            if raw.len() + chunk.len() > MAX_ANSWER_BYTES {
                return Err(DeliveryFailure::new(
                    FailureKind::Server,
                    "the homeserver's answer is too long to be one",
                ));
            }
            raw.extend_from_slice(&chunk);
        }
        // An error from a proxy in front need not be JSON.
        let body: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
        let member = body
            .get("retry_after_ms")
            .and_then(Value::as_u64)
            .map(Duration::from_millis);
        Ok(Answer {
            status,
            code: error_code(&body),
            retry_after: header.or(member),
            body,
        })
    }
}

/// Whether a refused request says the room is no use to the bot any more.
fn gone(answer: &Answer) -> bool {
    answer.is(StatusCode::FORBIDDEN) || answer.is(StatusCode::NOT_FOUND)
}

/// The error code of `body`, if it looks like one: nothing else a server
/// says is repeated in a log.
fn error_code(body: &Value) -> String {
    body.get("errcode")
        .and_then(Value::as_str)
        .filter(|c| {
            c.len() <= 64
                && c.bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        })
        .unwrap_or_default()
        .to_owned()
}

/// What a `Retry-After` header asks for: seconds, or an HTTP date.
fn retry_after(raw: &str, now: DateTime<Utc>) -> Option<Duration> {
    let raw = raw.trim();
    if let Ok(secs) = raw.parse() {
        return Some(Duration::from_secs(secs));
    }
    let at = DateTime::parse_from_rfc2822(raw).ok()?;
    Some((at.to_utc() - now).to_std().unwrap_or_default())
}

fn sql(text: &str, values: impl IntoIterator<Item = sea_orm::Value>) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, text, values)
}

/// The room `bot` has with the user, by its row; the row is made first when
/// there is none, before any room is.
async fn remembered(
    db: &DatabaseConnection,
    user_id: Uuid,
    bot: &str,
    matrix_id: &str,
) -> Result<Room, DbErr> {
    let row = db
        .query_one_raw(sql(
            "INSERT INTO matrix_rooms (id, user_id, bot_id, matrix_id) VALUES ($1, $2, $3, $4) \
             ON CONFLICT ON CONSTRAINT matrix_rooms_key DO UPDATE SET bot_id = EXCLUDED.bot_id \
             RETURNING id, room_id",
            [
                Uuid::now_v7().into(),
                user_id.into(),
                bot.into(),
                matrix_id.into(),
            ],
        ))
        .await?
        .ok_or_else(|| DbErr::RecordNotFound("the room just inserted".into()))?;
    Ok(Room {
        id: row.try_get("", "id")?,
        room_id: row.try_get("", "room_id")?,
    })
}

async fn remember(db: &DatabaseConnection, id: Uuid, room_id: &str) -> Result<(), DbErr> {
    db.execute_raw(sql(
        "UPDATE matrix_rooms SET room_id = $2 WHERE id = $1",
        [id.into(), room_id.into()],
    ))
    .await?;
    Ok(())
}

/// Give up on `room`: its row stands for a new room, under a new alias.
async fn forget(db: &DatabaseConnection, room: &Room) -> Result<Room, DbErr> {
    let id = Uuid::now_v7();
    db.execute_raw(sql(
        "UPDATE matrix_rooms SET id = $2, room_id = NULL WHERE id = $1",
        [room.id.into(), id.into()],
    ))
    .await?;
    Ok(Room { id, room_id: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_retry_after_is_seconds_or_a_date() {
        let now = DateTime::parse_from_rfc3339("2026-12-28T10:00:00Z")
            .unwrap()
            .to_utc();
        assert_eq!(retry_after(" 90 ", now), Some(Duration::from_secs(90)));
        assert_eq!(
            retry_after("Mon, 28 Dec 2026 10:01:00 GMT", now),
            Some(Duration::from_secs(60))
        );
        // Past already: nothing to wait for.
        assert_eq!(
            retry_after("Mon, 28 Dec 2026 09:00:00 GMT", now),
            Some(Duration::ZERO)
        );
        assert_eq!(retry_after("soon", now), None);
    }

    #[test]
    fn only_a_matrix_error_code_is_repeated() {
        assert_eq!(
            error_code(&json!({ "errcode": "M_FORBIDDEN", "error": "secret" })),
            "M_FORBIDDEN"
        );
        assert_eq!(error_code(&json!({ "errcode": "ada@example.org" })), "");
        assert_eq!(error_code(&Value::Null), "");
    }

    #[test]
    fn the_homeserver_is_a_bare_http_address() {
        let new = |url: &str| {
            MatrixChannel::new(&MatrixConfig {
                homeserver_url: url.into(),
                access_token: "t".into(),
                id_claim: "matrix_id".into(),
            })
        };
        assert!(new("https://matrix.example.org").is_ok());
        assert!(new("http://synapse:8008/base/").is_ok());
        for url in [
            "matrix.example.org",
            "ftp://matrix.example.org",
            "https://user:pw@matrix.example.org",
            "https://matrix.example.org/?x=1",
        ] {
            let err = new(url).err().expect(url);
            assert!(err.contains("WW_MATRIX_HOMESERVER_URL"), "{err}");
            assert!(!err.contains("pw"), "{err}");
        }
    }
}
