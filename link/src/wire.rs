//! The operations: their paths, problem types and bodies.
//!
//! `docs/peer-protocol.md` says what each one means. Unknown fields are
//! ignored everywhere, so either server may start sending one first. Every
//! type is named for this protocol, because a server's OpenAPI document holds
//! these next to its own.
//!
//! An optional member without a value is left out, and `null` reads the same.

pub mod event;
pub mod library;
pub mod pairing;
pub mod title;

pub use event::{
    LinkChange, LinkEvent, LinkEventBatch, LinkPlay, LinkPosition, LinkProgress, LinkUnwatched,
};
pub use library::{
    AvailabilityQuery, AvailableEpisode, AvailableTitle, AvailableTitles, LinkListItem,
    LinkListKind, LinkListPage, LinkListQuery, WatchState, WatchStateQuery, WatchStates,
};
pub use pairing::{
    ConfirmPairing, EndLink, LinkAccount, LookUpPairing, PairingRequest, RedeemPairing,
    RedeemedPairing,
};
pub use title::{LinkTitle, LinkTitleIds};

/// The most titles one request may ask about.
pub const MAX_TITLES: usize = 100;
/// The most events one batch may hold.
pub const MAX_EVENTS: usize = 100;

/// Where each operation lives, after the server's own prefix.
pub mod paths {
    /// Stacks' operations start with this.
    pub const STACKS_PREFIX: &str = "/api/v1/peer";
    /// Beam's operations start with this.
    pub const BEAM_PREFIX: &str = "/v1/peer";

    /// Both, `GET`, unsigned.
    pub const KEY: &str = "/key";
    /// Both, `POST`.
    pub const EVENTS: &str = "/events";
    /// Both, `POST`.
    pub const END_LINK: &str = "/links/end";
    /// Beam, `POST`.
    pub const LOOK_UP_PAIRING: &str = "/pairings/lookup";
    /// Beam, `POST`.
    pub const REDEEM_PAIRING: &str = "/pairings/redeem";
    /// Beam, `POST`.
    pub const AVAILABILITY: &str = "/availability";
    /// Stacks, `POST`.
    pub const CONFIRM_PAIRING: &str = "/pairings/confirm";
    /// Stacks, `POST`.
    pub const WATCH_STATES: &str = "/watch-states";
    /// Stacks, `GET`.
    pub const LIST: &str = "/list";
}

/// The RFC 9457 problem types a caller acts on. Any other is a plain refusal.
pub mod problems {
    /// What every slug below follows.
    pub const BASE: &str =
        "https://github.com/justin13888/Stacks/blob/master/docs/peer-protocol.md#";
    /// 401: the signature was not accepted.
    pub const SIGNATURE_REFUSED: &str = "signature-refused";
    /// 410: the link was ended, or never was this peer's. The caller ends its
    /// own side.
    pub const LINK_ENDED: &str = "link-ended";
    /// 403: the link exists, but its account is disabled for now. The caller
    /// keeps its events and tries again later.
    pub const LINK_SUSPENDED: &str = "link-suspended";
    /// 409: the link was redeemed but not yet confirmed here. The caller keeps
    /// its events and tries again soon.
    pub const LINK_PENDING: &str = "link-pending";
    /// 404: the code or confirmation is unknown, expired or used.
    pub const PAIRING_REFUSED: &str = "pairing-refused";
}

#[cfg(test)]
mod tests;
