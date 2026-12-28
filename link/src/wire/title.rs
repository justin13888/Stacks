use jiff::civil::Date;
use serde::{Deserialize, Serialize};

/// A title, named by what it is and every external id the sender knows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(kynos::Schema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LinkTitle {
    Movie {
        ids: LinkTitleIds,
    },
    Show {
        ids: LinkTitleIds,
    },
    Episode {
        /// The show's ids, not the episode's.
        show: LinkTitleIds,
        /// 0 holds the specials.
        season: u32,
        number: u32,
        /// When it first aired, which tells apart two numberings of a season.
        #[serde(skip_serializing_if = "Option::is_none")]
        air_date: Option<Date>,
    },
}

/// The ids of one movie or show. A receiver matches by any it knows, exactly;
/// with none the title matches nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(kynos::Schema))]
pub struct LinkTitleIds {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tmdb: Option<u64>,
    /// With its prefix, e.g. `tt0137523`.
    #[cfg_attr(feature = "schema", schema(max_length = 16))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub imdb: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tvdb: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anilist: Option<u64>,
}
