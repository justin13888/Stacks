//! The discovery feeds there are.

use crate::entity::enums::Category;

/// A discovery feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscoverCategory {
    /// Trending over the past week.
    Trending,
    /// All-time popular.
    Popular,
    /// Highest rated.
    TopRated,
    /// Currently releasing, most popular first. AniList only.
    Airing,
    /// Scripted shows from one region, most popular first. TMDB shows only.
    RegionalDrama(DramaRegion),
}

/// A region whose scripted shows form a drama feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DramaRegion {
    Korea,
    Japan,
    /// Mainland China and Hong Kong.
    China,
    Taiwan,
    Thailand,
}

impl DramaRegion {
    /// The ISO 3166-1 origin countries the feed covers.
    pub fn origin_countries(self) -> &'static [&'static str] {
        match self {
            Self::Korea => &["KR"],
            Self::Japan => &["JP"],
            Self::China => &["CN", "HK"],
            Self::Taiwan => &["TW"],
            Self::Thailand => &["TH"],
        }
    }

    /// The category every title in the feed carries.
    pub fn category(self) -> Category {
        match self {
            Self::Korea => Category::KDrama,
            Self::Japan => Category::JDrama,
            Self::China => Category::CDrama,
            Self::Taiwan => Category::TwDrama,
            Self::Thailand => Category::ThDrama,
        }
    }
}
