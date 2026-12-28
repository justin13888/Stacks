//! SeaORM entities — one module per table (plus the `entry_progress` view).
//!
//! The schema itself lives in the migrations (`core/migration/src/`); these
//! types mirror it.

pub mod anime_choice;
pub mod anime_lookup;
pub mod anime_season;
pub mod beam_event;
pub mod beam_link;
pub mod beam_link_sync;
pub mod beam_outbox;
pub mod beam_pairing;
pub mod blocklist;
pub mod entry_event;
pub mod entry_progress;
pub mod entry_tag;
pub mod enums;
pub mod episode;
pub mod import;
pub mod import_item;
pub mod job;
pub mod library_entry;
pub mod list;
pub mod list_item;
pub mod media;
pub mod media_ref;
pub mod notification_batch;
pub mod notification_preference;
pub mod oidc_login_state;
pub mod peer_nonce;
pub mod peer_status;
pub mod play;
pub mod resume_position;
pub mod season;
pub mod session;
pub mod tag;
pub mod user;
pub mod watch_run;
