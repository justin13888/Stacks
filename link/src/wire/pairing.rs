use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

use crate::client::PeerAddress;
use crate::key::Fingerprint;
use crate::token::Token;

/// How long a pairing code, and the confirmation that answers it, is valid.
pub const PAIRING_LIFETIME_SECS: i64 = 600;

/// The page of the Stacks web app that approves a pairing.
const STACKS_PAGE: &str = "/connect/beam";
/// The page of the Beam web app that completes one.
const BEAM_PAGE: &str = "/connect/stacks";

/// Where Beam sends the browser to have a pairing approved. The secrets are
/// in the fragment, which a browser sends to no server.
pub fn approval_url(stacks: &PeerAddress, beam: &Fingerprint, code: &Token) -> Url {
    page(
        stacks,
        STACKS_PAGE,
        &format!("peer={beam}&code={}", code.expose()),
    )
}

/// Where Stacks sends the browser back to once the user approved. `beam` is
/// the configured address of the peer, never one a request named.
pub fn completion_url(beam: &PeerAddress, confirmation: &Token) -> Url {
    page(
        beam,
        BEAM_PAGE,
        &format!("confirmation={}", confirmation.expose()),
    )
}

/// Where Stacks sends the browser back to when the user cancelled.
pub fn cancellation_url(beam: &PeerAddress) -> Url {
    page(beam, BEAM_PAGE, "cancelled")
}

fn page(server: &PeerAddress, path: &str, fragment: &str) -> Url {
    let mut url = server.as_url().clone();
    url.set_path(path);
    url.set_fragment(Some(fragment));
    url
}

/// An account as its own server names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(kynos::Schema))]
pub struct LinkAccount {
    /// Stable and opaque: it means nothing on the other server.
    #[cfg_attr(feature = "schema", schema(min_length = 1, max_length = 255))]
    pub id: String,
    /// Shown to the user, as text.
    #[cfg_attr(feature = "schema", schema(max_length = 255))]
    pub display_name: String,
}

/// Ask Beam whose pairing code this is. Does not spend it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(kynos::Schema))]
pub struct LookUpPairing {
    pub code: Token,
}

/// The pairing a code stands for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(kynos::Schema))]
pub struct PairingRequest {
    /// The Beam account that asked to be linked.
    pub account: LinkAccount,
    pub expires_at: Timestamp,
}

/// Spend a pairing code, because the user approved it in Stacks. No link
/// exists until Beam confirms it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(kynos::Schema))]
pub struct RedeemPairing {
    pub code: Token,
    /// The id Stacks chose for the link. New and random.
    pub link: Uuid,
    /// The Stacks account that approved.
    pub account: LinkAccount,
}

/// The code was spent for this link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(kynos::Schema))]
pub struct RedeemedPairing {
    /// The Beam account the link will belong to.
    pub account: LinkAccount,
}

/// Tell Stacks that the browser session that began the pairing came back with
/// this confirmation. The link starts now.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(kynos::Schema))]
pub struct ConfirmPairing {
    pub link: Uuid,
    pub confirmation: Token,
}

/// Tell the other server that a link was ended. Succeeds for one that was
/// already ended or never existed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(kynos::Schema))]
pub struct EndLink {
    pub link: Uuid,
}
