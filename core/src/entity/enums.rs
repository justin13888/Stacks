//! The closed vocabularies stored in text columns.
//!
//! Each enum mirrors a CHECK constraint in the migrations, so an
//! invalid value is rejected twice: by the Rust type when it is built, and by
//! the database if anything bypasses the type (raw SQL, a future bug). The
//! `string_value`s here and the CHECK lists there must stay in step; the
//! schema tests in `tests/schema.rs` insert every variant to prove it.

use sea_orm::entity::prelude::*;
use serde::{Deserialize, Serialize};

/// Generates a text-backed `DeriveActiveEnum` with a matching serde form.
macro_rules! text_enum {
    (
        $(#[$meta:meta])*
        $name:ident { $( $(#[$vmeta:meta])* $variant:ident = $value:literal ),+ $(,)? }
    ) => {
        $(#[$meta])*
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, Hash, EnumIter, DeriveActiveEnum, Serialize,
            Deserialize, schemars::JsonSchema,
        )]
        #[sea_orm(rs_type = "String", db_type = "Text")]
        pub enum $name {
            $(
                $(#[$vmeta])*
                #[sea_orm(string_value = $value)]
                #[serde(rename = $value)]
                $variant,
            )+
        }

        impl $name {
            /// The stored / wire token.
            pub fn as_str(self) -> &'static str {
                match self {
                    $( $name::$variant => $value, )+
                }
            }

            /// Parse a stored / wire token.
            pub fn parse(s: &str) -> Option<Self> {
                match s {
                    $( $value => Some($name::$variant), )+
                    _ => None,
                }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

text_enum! {
    /// A user's role.
    Role { User = "user", Admin = "admin" }
}

text_enum! {
    /// Whether a title is a single film or an episodic show.
    MediaKind { Movie = "movie", Show = "show" }
}

text_enum! {
    /// The release format of a title (AniList's vocabulary, which subsumes TMDB's).
    MediaFormat {
        Tv = "tv",
        TvShort = "tv_short",
        Movie = "movie",
        Ova = "ova",
        Ona = "ona",
        Special = "special",
        Miniseries = "miniseries",
    }
}

text_enum! {
    /// The browsing category, derived from provider, format, origin and genre
    /// by [`crate::media::category::derive_category`].
    Category {
        Movie = "movie",
        Series = "series",
        Anime = "anime",
        KDrama = "k-drama",
        JDrama = "j-drama",
        CDrama = "c-drama",
        TwDrama = "tw-drama",
        ThDrama = "th-drama",
    }
}

text_enum! {
    /// Normalised release status across providers.
    ReleaseStatus {
        Upcoming = "upcoming",
        Releasing = "releasing",
        Finished = "finished",
        Cancelled = "cancelled",
        Hiatus = "hiatus",
    }
}

text_enum! {
    /// A provider an external id belongs to.
    RefProvider {
        Tmdb = "tmdb",
        Anilist = "anilist",
        Mal = "mal",
        Imdb = "imdb",
        Tvdb = "tvdb",
    }
}

text_enum! {
    /// Where a library entry stands.
    EntryStatus {
        Planning = "planning",
        Watching = "watching",
        Completed = "completed",
        Paused = "paused",
        Dropped = "dropped",
    }
}

text_enum! {
    /// How precisely a run's start or completion date is known.
    DatePrecision { Day = "day", Month = "month", Year = "year" }
}

text_enum! {
    /// How a play was recorded.
    PlaySource { Manual = "manual", Bulk = "bulk", Import = "import", Beam = "beam" }
}

text_enum! {
    /// What an `entry_events` row records.
    EntryEventKind {
        EntryCreated = "entry_created",
        EntryUpdated = "entry_updated",
        EntryDeleted = "entry_deleted",
        EntryRestored = "entry_restored",
        RunStarted = "run_started",
        RunUpdated = "run_updated",
        PlayLogged = "play_logged",
        PlayVoided = "play_voided",
        PlayRestored = "play_restored",
    }
}

text_enum! {
    /// A supported import file format.
    ImportSource {
        MalXml = "mal_xml",
        MalJson = "mal_json",
        TmdbJson = "tmdb_json",
        MdlPaste = "mdl_paste",
    }
}

text_enum! {
    /// Lifecycle of an import. Only adopting one changes the library.
    ImportStatus {
        /// Queued for the import job, or waiting for its next run.
        Pending = "pending",
        /// Its rows are being matched.
        Running = "running",
        /// Every row is read; the plan waits for its owner.
        Planned = "planned",
        /// The plan was applied to the library.
        Adopted = "adopted",
        /// The owner turned the plan down.
        Discarded = "discarded",
        Failed = "failed",
    }
}

text_enum! {
    /// What happened to one row of an import.
    ImportOutcome {
        Pending = "pending",
        /// The metadata provider was unavailable; the import job retries it.
        PendingRetry = "pending_retry",
        /// It has a title, and the plan says what adopting it does.
        Matched = "matched",
        Unmatched = "unmatched",
        /// The owner left it out; it keeps the title it had, if any.
        SetAside = "set_aside",
        Failed = "failed",
        /// It was matched, and its plan was adopted.
        Applied = "applied",
    }
}

text_enum! {
    /// How an import row's title was found
    /// ([`crate::import_export::import::matching`]).
    MatchMethod {
        /// The catalog already links one of the row's ids to the title.
        CatalogLink = "catalog_link",
        /// The user's earlier import matched the same id to it.
        EarlierImport = "earlier_import",
        /// The row's TMDB id names it.
        TmdbId = "tmdb_id",
        /// AniList links the row's MyAnimeList id to it.
        MalLink = "mal_link",
        /// A search for the row's title.
        Title = "title",
        /// The user chose it.
        Hand = "hand",
    }
}

text_enum! {
    /// A background job's type.
    JobType {
        Import = "import",
        MetadataRefresh = "metadata_refresh",
        LinkEnd = "link_end",
        LinkMerge = "link_merge",
    }
}

text_enum! {
    /// Whether a link with a Beam server is in use.
    LinkState { Active = "active", Ended = "ended" }
}

text_enum! {
    /// What a change shared with a Beam server says of a movie or an episode.
    WatchChangeKind {
        Play = "play",
        Unwatched = "unwatched",
        /// Where to resume it changed, or was cleared.
        Progress = "progress",
    }
}

text_enum! {
    /// What became of an event a Beam server sent.
    BeamEventOutcome {
        Applied = "applied",
        /// It changed nothing: the title is in the trash, or the play is
        /// there already.
        Ignored = "ignored",
        /// Its title matches nothing exactly, so it waits.
        Held = "held",
    }
}

text_enum! {
    /// Why an event's title matches nothing exactly.
    HeldReason {
        /// No id the event has names a title.
        NoMatch = "no_match",
        /// Its ids name different titles.
        SeveralMatches = "several_matches",
        /// The title is known, but numbers its episodes in another way.
        Numbering = "numbering",
        /// Nobody says when the episode aired, which alone could tell.
        NoAirDate = "no_air_date",
        /// Its season has yet to be looked up.
        Waiting = "waiting",
    }
}

text_enum! {
    /// A background job's lifecycle.
    JobStatus {
        Pending = "pending",
        Running = "running",
        Completed = "completed",
        Failed = "failed",
    }
}

text_enum! {
    /// A way to reach a user, which the administrator configures.
    ChannelType { Matrix = "matrix", Email = "email" }
}

text_enum! {
    /// A notification event a user can switch on.
    NotificationEventType {
        NewEpisode = "new_episode",
        ImportCompleted = "import_completed",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sea_orm::Iterable;

    #[test]
    fn every_variant_round_trips_through_its_token() {
        fn check<E: Iterable + Copy + PartialEq + std::fmt::Debug>(
            as_str: fn(E) -> &'static str,
            parse: fn(&str) -> Option<E>,
        ) {
            for v in E::iter() {
                assert_eq!(parse(as_str(v)), Some(v));
            }
            assert_eq!(parse("not-a-token"), None);
        }
        check(EntryStatus::as_str, EntryStatus::parse);
        check(Category::as_str, Category::parse);
        check(RefProvider::as_str, RefProvider::parse);
        check(EntryEventKind::as_str, EntryEventKind::parse);
    }

    #[test]
    fn serde_uses_the_stored_token() {
        assert_eq!(
            serde_json::to_value(Category::KDrama).unwrap(),
            serde_json::json!("k-drama")
        );
        assert_eq!(
            serde_json::from_value::<EntryStatus>(serde_json::json!("paused")).unwrap(),
            EntryStatus::Paused
        );
    }
}
