//! An SMTP server that keeps the mail it is given, and refuses what a test
//! tells it to.

use std::sync::{Arc, Mutex, MutexGuard};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use stacks_core::config::models::{SmtpConfig, SmtpSecurity};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

pub const PASSWORD: &str = "m4il-s3cr3t";

#[derive(Default)]
pub struct State {
    /// Recipient and message of each mail accepted.
    pub mail: Vec<(String, String)>,
    /// Answer connections with this instead of the greeting, and hang up.
    pub closed: Option<&'static str>,
    /// Refuse every mail at `MAIL FROM`, whoever signed in.
    pub unwelcoming: bool,
    /// Recipients refused, and how.
    pub refused: Vec<(&'static str, &'static str)>,
    /// Take the message, then hang up without saying so.
    pub forgetful: bool,
}

pub struct MailServer {
    port: u16,
    state: Arc<Mutex<State>>,
}

impl MailServer {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                tokio::spawn(serve(socket, shared.clone()));
            }
        });
        Self { port, state }
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    pub fn config(&self, password: &str) -> SmtpConfig {
        SmtpConfig {
            host: "127.0.0.1".into(),
            port: self.port,
            security: SmtpSecurity::None,
            credentials: Some(("stacks".into(), password.into())),
            from: "Stacks <stacks@mail.test>".into(),
        }
    }
}

async fn serve(socket: TcpStream, state: Arc<Mutex<State>>) -> std::io::Result<()> {
    let (read, mut write) = socket.into_split();
    let mut lines = BufReader::new(read).lines();
    let closed = state.lock().unwrap().closed;
    if let Some(closed) = closed {
        return write.write_all(format!("{closed}\r\n").as_bytes()).await;
    }
    write.write_all(b"220 mail.test\r\n").await?;
    let mut to = String::new();
    let mut signed_in = false;
    while let Some(line) = lines.next_line().await? {
        let verb = line.split([' ', ':']).next().unwrap_or_default();
        let answer = match verb.to_ascii_uppercase().as_str() {
            "EHLO" => "250-mail.test\r\n250 AUTH PLAIN",
            "AUTH" => {
                let given = line.rsplit(' ').next().unwrap();
                signed_in = given == STANDARD.encode(format!("\0stacks\0{PASSWORD}"));
                if signed_in {
                    "235 welcome"
                } else {
                    "535 stacks is not who it says"
                }
            }
            "NOOP" => "250 ok",
            "MAIL" if !signed_in || state.lock().unwrap().unwelcoming => "530 sign in first",
            "MAIL" => "250 ok",
            "RCPT" => {
                to = line.split(['<', '>']).nth(1).unwrap_or_default().to_owned();
                let state = state.lock().unwrap();
                let refused = state.refused.iter().find(|(who, _)| *who == to);
                refused.map_or("250 ok", |(_, how)| how)
            }
            "DATA" => {
                write.write_all(b"354 go on\r\n").await?;
                let mut message = String::new();
                while let Some(line) = lines.next_line().await? {
                    if line == "." {
                        break;
                    }
                    message.push_str(&line);
                    message.push('\n');
                }
                let mut state = state.lock().unwrap();
                state.mail.push((to.clone(), message));
                if state.forgetful {
                    return Ok(());
                }
                "250 accepted"
            }
            "QUIT" => {
                write.write_all(b"221 bye\r\n").await?;
                return Ok(());
            }
            _ => "502 unknown",
        };
        write.write_all(format!("{answer}\r\n").as_bytes()).await?;
    }
    Ok(())
}
