//! What each field MyAnimeList writes is to Stacks.

use crate::import_export::import::fields::{Key, Table};

/// `<anime>`, in the XML export.
pub(super) const XML_ANIME: &Table = &[
    ("series_animedb_id", Key::Id),
    ("series_title", Key::Title),
    ("series_type", Key::Kind),
    ("series_episodes", Key::Episodes),
    ("my_id", Key::NoPlace),
    ("my_watched_episodes", Key::Watched),
    ("my_start_date", Key::Started),
    ("my_finish_date", Key::Finished),
    ("my_rated", Key::NoPlace),
    ("my_score", Key::MalScore),
    ("my_storage", Key::NoPlace),
    ("my_storage_value", Key::NoPlace),
    ("my_status", Key::Status),
    ("my_comments", Key::Notes),
    ("my_times_watched", Key::Rewatches),
    ("my_rewatch_value", Key::NoPlace),
    ("my_priority", Key::NoPlace),
    ("my_tags", Key::Tags),
    ("my_rewatching", Key::Rewatching),
    ("my_rewatching_ep", Key::NoPlace),
    ("my_discuss", Key::NoPlace),
    ("my_sns", Key::NoPlace),
    ("update_on_import", Key::NoPlace),
];

/// What `<myinfo>` says beside the export's type and its count of anime.
pub(super) const XML_INFO: &[&str] = &[
    "user_id",
    "user_name",
    "user_total_watching",
    "user_total_completed",
    "user_total_onhold",
    "user_total_dropped",
    "user_total_plantowatch",
];

/// `node`, in the API's list: the anime itself.
pub(super) const API_NODE: &Table = &[
    ("id", Key::Id),
    ("title", Key::Title),
    ("media_type", Key::Kind),
    ("num_episodes", Key::Episodes),
    ("start_date", Key::Released),
    ("main_picture", Key::NoPlace),
    ("alternative_titles", Key::NoPlace),
    ("end_date", Key::NoPlace),
    ("synopsis", Key::NoPlace),
    ("mean", Key::NoPlace),
    ("rank", Key::NoPlace),
    ("popularity", Key::NoPlace),
    ("num_list_users", Key::NoPlace),
    ("num_scoring_users", Key::NoPlace),
    ("nsfw", Key::NoPlace),
    ("genres", Key::NoPlace),
    ("created_at", Key::NoPlace),
    ("updated_at", Key::NoPlace),
    ("status", Key::NoPlace),
    ("my_list_status", Key::NoPlace),
    ("start_season", Key::NoPlace),
    ("broadcast", Key::NoPlace),
    ("source", Key::NoPlace),
    ("average_episode_duration", Key::NoPlace),
    ("rating", Key::NoPlace),
    ("studios", Key::NoPlace),
    ("pictures", Key::NoPlace),
    ("background", Key::NoPlace),
    ("related_anime", Key::NoPlace),
    ("related_manga", Key::NoPlace),
    ("recommendations", Key::NoPlace),
    ("statistics", Key::NoPlace),
];

/// `list_status`, in the API's list: what the user says about the anime.
pub(super) const API_LIST_STATUS: &Table = &[
    ("status", Key::Status),
    ("score", Key::MalScore),
    ("num_episodes_watched", Key::Watched),
    ("is_rewatching", Key::Rewatching),
    ("start_date", Key::Started),
    ("finish_date", Key::Finished),
    ("num_times_rewatched", Key::Rewatches),
    ("comments", Key::Notes),
    ("tags", Key::Tags),
    ("priority", Key::NoPlace),
    ("rewatch_value", Key::NoPlace),
    ("updated_at", Key::NoPlace),
];

/// An entry of the loose array.
pub(super) const LOOSE: &Table = &[
    ("mal_id", Key::Id),
    ("title", Key::Title),
    ("status", Key::Status),
    ("score", Key::MalScore),
    ("episodes_watched", Key::Watched),
    ("started_at", Key::Started),
    ("completed_at", Key::Finished),
];

/// The media types MyAnimeList gives a manga, as
/// [`media_type`](crate::import_export::import::fields::media_type) spells
/// them.
pub(super) const MANGA_TYPES: &[&str] = &[
    "manga",
    "novel",
    "light_novel",
    "one_shot",
    "doujinshi",
    "doujin",
    "manhwa",
    "manhua",
    "oel",
];

/// Members only a manga's `node` or `list_status` has.
pub(super) const MANGA_ONLY: &[&str] = &[
    "num_chapters",
    "num_volumes",
    "num_chapters_read",
    "num_volumes_read",
    "is_rereading",
    "num_times_reread",
    "reread_value",
];
