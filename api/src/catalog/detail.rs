//! Everything the title page shows about one title.

use kynos::prelude::*;
use serde::{Deserialize, Serialize};
use stacks_core::media::credits::CreditedPerson as CorePerson;
use stacks_core::media::models::MediaDetails;

use super::{Format, Freshness, TitleSummary};

/// A person credited on a title.
#[derive(Clone, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
pub struct CreditedPerson {
    pub name: String,
    /// The characters they play or voice, or the jobs they did. Empty when
    /// the provider names none.
    pub roles: Vec<String>,
    pub photo_url: Option<String>,
}

impl From<CorePerson> for CreditedPerson {
    fn from(p: CorePerson) -> Self {
        Self {
            name: p.name,
            roles: p.roles,
            photo_url: p.photo_url,
        }
    }
}

/// Everything known about one title.
#[derive(Clone, Debug, PartialEq, Schema, Serialize, Deserialize)]
pub struct TitleDetail {
    #[serde(flatten)]
    pub summary: TitleSummary,
    /// How the title was released, when known.
    pub format: Option<Format>,
    pub tagline: Option<String>,
    /// The film's runtime, or a show's typical episode runtime, in minutes.
    pub runtime_minutes: Option<u32>,
    /// The release status, as the provider words it.
    pub release_status: Option<String>,
    pub homepage: Option<String>,
    pub imdb_id: Option<String>,
    /// Shows only.
    pub season_count: Option<u32>,
    /// Shows only: whether new episodes are still being made.
    pub in_production: Option<bool>,
    /// The production companies, or an anime's main studios.
    pub companies: Vec<String>,
    /// The leading cast, in billing order. Empty when unknown.
    pub cast: Vec<CreditedPerson>,
    /// The key crew, such as the creators and directors. Empty when unknown.
    pub crew: Vec<CreditedPerson>,
    pub freshness: Freshness,
}

impl TitleDetail {
    pub(super) fn from_details(d: MediaDetails) -> Option<Self> {
        Some(Self {
            summary: TitleSummary::from_media(d.media)?,
            format: d.format.map(Into::into),
            tagline: d.tagline,
            runtime_minutes: d.runtime_minutes,
            release_status: d.status,
            homepage: d.homepage,
            imdb_id: d.imdb_id,
            season_count: d.number_of_seasons,
            in_production: d.in_production,
            companies: d.companies,
            cast: d.credits.cast.into_iter().map(Into::into).collect(),
            crew: d.credits.crew.into_iter().map(Into::into).collect(),
            freshness: d.freshness.into(),
        })
    }
}
