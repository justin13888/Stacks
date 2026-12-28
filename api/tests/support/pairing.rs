//! The pairing half of a Beam server: whose code is whose, and which browser
//! session began. It verifies what Stacks sends it, as the real one does.

use std::sync::{Arc, Mutex};

use futures::FutureExt as _;
use jiff::Timestamp;
use kynos::http::Uri;
use stacks_link::verify::NonceStore;
use stacks_link::wire::{
    ConfirmPairing, EndLink, LinkAccount, LookUpPairing, PairingRequest, RedeemPairing,
    RedeemedPairing, paths, problems,
};
use stacks_link::{Fingerprint, PublicKey, RequestHead, Token, Verifier};
use uuid::Uuid;
use wiremock::matchers::method;
use wiremock::{Mock, Request, Respond, ResponseTemplate};

use super::peers::Beam;

/// A pairing a browser session of Beam's began.
struct Begun {
    session: String,
    account: LinkAccount,
    code: [u8; 32],
    expired: bool,
    /// What redeemed it.
    link: Option<(Uuid, LinkAccount)>,
}

#[derive(Default)]
struct State {
    begun: Vec<Begun>,
    ended: Vec<Uuid>,
    down: bool,
}

/// What a [`Beam`] knows of its pairings, once [`Beam::pairs_with`] made it
/// answer for them.
#[derive(Clone)]
pub struct Pairings {
    own: Fingerprint,
    stacks: PublicKey,
    state: Arc<Mutex<State>>,
}

impl Beam {
    /// Answer the pairing operations of the Stacks server with this key.
    pub async fn pairs_with(&self, stacks: &PublicKey) -> Pairings {
        let pairings = Pairings {
            own: self.key.fingerprint(),
            stacks: stacks.clone(),
            state: Arc::default(),
        };
        Mock::given(method("POST"))
            .respond_with(pairings.clone())
            .mount(&self.server)
            .await;
        pairings
    }
}

/// Every nonce is new to it.
struct Fresh;

impl NonceStore for Fresh {
    type Error = std::io::Error;

    async fn insert(&self, _: &Fingerprint, _: &str, _: Timestamp) -> std::io::Result<bool> {
        Ok(true)
    }
}

impl Pairings {
    fn with<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        f(&mut self.state.lock().expect("the state"))
    }

    /// The user of `session`, signed in as `account`, chooses to connect
    /// Stacks. Returns the code the browser takes there.
    pub fn begin(&self, session: &str, account: &str) -> Token {
        let code = Token::generate().expect("a code");
        self.with(|state| {
            state.begun.push(Begun {
                session: session.to_owned(),
                account: LinkAccount {
                    id: format!("beam-{account}"),
                    display_name: account.to_owned(),
                },
                code: code.hash(),
                expired: false,
                link: None,
            });
        });
        code
    }

    /// Ten minutes pass.
    pub fn expire(&self, code: &Token) {
        self.with(|state| {
            for begun in &mut state.begun {
                begun.expired |= begun.code == code.hash();
            }
        });
    }

    /// The browser of `session` arrives at `url`. Returns what Beam then asks
    /// Stacks to confirm: nothing, unless that session began a pairing that
    /// was approved.
    pub fn arrive(&self, session: &str, url: &str) -> Option<ConfirmPairing> {
        let confirmation = url.split_once("#confirmation=")?.1;
        let link = self.with(|state| {
            let begun = state.begun.iter().rev().find(|b| b.session == session)?;
            begun.link.as_ref().map(|(link, _)| *link)
        })?;
        Some(ConfirmPairing {
            link,
            confirmation: confirmation.parse().expect("a confirmation"),
        })
    }

    pub fn set_down(&self, down: bool) {
        self.with(|state| state.down = down);
    }

    /// The links Stacks said have ended.
    pub fn told_ended(&self) -> Vec<Uuid> {
        self.with(|state| state.ended.clone())
    }

    /// The Stacks account that redeemed `code`.
    pub fn redeemed_by(&self, code: &Token) -> Option<LinkAccount> {
        self.with(|state| {
            let begun = state.begun.iter().find(|b| b.code == code.hash())?;
            begun.link.as_ref().map(|(_, account)| account.clone())
        })
    }

    fn accepts(&self, request: &Request) -> bool {
        let uri: Uri = request.url.path().parse().expect("a path");
        let head = RequestHead {
            method: &request.method,
            uri: &uri,
        };
        let now = Timestamp::now();
        Verifier::new(self.own)
            .verify_head(head, &request.headers, now, |signer| {
                (*signer == self.stacks.fingerprint()).then_some(&self.stacks)
            })
            .is_ok_and(|pending| {
                let checked = pending.verify_body(&request.body, now, &Fresh);
                checked.now_or_never().is_some_and(|body| body.is_ok())
            })
    }

    fn redeem(&self, asked: &RedeemPairing) -> Option<RedeemedPairing> {
        self.with(|state| {
            let begun = state.live(&asked.code)?;
            let (link, _) = begun
                .link
                .get_or_insert_with(|| (asked.link, asked.account.clone()));
            (*link == asked.link).then(|| RedeemedPairing {
                account: begun.account.clone(),
            })
        })
    }

    fn look_up(&self, asked: &LookUpPairing) -> Option<PairingRequest> {
        self.with(|state| {
            let begun = state.live(&asked.code)?;
            begun.link.is_none().then(|| PairingRequest {
                account: begun.account.clone(),
                expires_at: Timestamp::now(),
            })
        })
    }
}

impl State {
    fn live(&mut self, code: &Token) -> Option<&mut Begun> {
        self.begun
            .iter_mut()
            .find(|b| b.code == code.hash() && !b.expired)
    }
}

impl Respond for Pairings {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        if self.with(|state| state.down) {
            return ResponseTemplate::new(503);
        }
        assert!(self.accepts(request), "Stacks signed its request wrongly");
        let answer = |found: Option<serde_json::Value>| match found {
            Some(body) => ResponseTemplate::new(200).set_body_json(body),
            None => ResponseTemplate::new(404).set_body_json(serde_json::json!({
                "type": format!("{}{}", problems::BASE, problems::PAIRING_REFUSED),
                "status": 404,
            })),
        };
        let json = |value| serde_json::to_value(value).expect("JSON");
        let path = request.url.path().strip_prefix(paths::BEAM_PREFIX);
        match path.expect("a peer operation") {
            paths::LOOK_UP_PAIRING => {
                let asked = request.body_json().expect("a lookup");
                answer(self.look_up(&asked).map(json))
            }
            paths::REDEEM_PAIRING => {
                let asked = request.body_json().expect("a redemption");
                answer(
                    self.redeem(&asked)
                        .map(|found| serde_json::to_value(found).expect("JSON")),
                )
            }
            paths::END_LINK => {
                let asked: EndLink = request.body_json().expect("an end");
                self.with(|state| state.ended.push(asked.link));
                ResponseTemplate::new(204)
            }
            other => panic!("Beam has no operation {other}"),
        }
    }
}
