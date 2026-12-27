//! Scoring a title search's results against an import row.

use crate::entity::enums::Category;
use crate::import_export::models::ImportEntry;
use crate::media::models::MediaWithUserState;

/// How sure a search result is the row's title, 0–1.
///
/// The title counts for 70% (the best normalised similarity against the
/// result's title and original title); agreement on the year, the kind and
/// the episode count for 10% each. What either side does not know counts
/// half, so a perfect title with nothing else known is 0.85 and is not
/// matched on its own. A row that says which country its title is from has
/// that as a fourth fact, and each of them counts for 7.5%.
pub fn confidence(entry: &ImportEntry, item: &MediaWithUserState, detail: &Detail) -> f32 {
    let wanted = entry.title.as_deref().map(normalise).unwrap_or_default();
    let title = [Some(item.title.as_str()), item.original_title.as_deref()]
        .into_iter()
        .flatten()
        .map(|t| similarity(&wanted, &normalise(t)))
        .fold(0.0_f32, f32::max);
    let agree = |known: Option<bool>| match known {
        Some(true) => 1.0,
        Some(false) => 0.0,
        None => 0.5,
    };
    let year = match (entry.year, item.year) {
        (Some(a), Some(b)) if a == b => 1.0,
        (Some(a), Some(b)) if (a - b).abs() == 1 => 0.5,
        (Some(_), Some(_)) => 0.0,
        _ => 0.5,
    };
    let kind = agree(entry.kind.map(|k| k == item.kind));
    let eps = agree(
        entry
            .total_episodes
            .zip(detail.episodes.filter(|n| *n > 0))
            .map(|(a, b)| a == b),
    );
    match &entry.country {
        None => 0.7 * title + 0.1 * (year + kind + eps),
        Some(country) => {
            0.7 * title + 0.075 * (year + kind + eps + agree(from(country, item, detail)))
        }
    }
}

/// What a search result does not say about a title, and its detail does.
#[derive(Debug, Clone, Default)]
pub struct Detail {
    pub episodes: Option<i32>,
    /// ISO 3166-1 codes.
    pub countries: Vec<String>,
}

/// Whether the title is from `country`, when that is known. A search result
/// says it only by being that country's kind of drama.
fn from(country: &str, item: &MediaWithUserState, detail: &Detail) -> Option<bool> {
    if !detail.countries.is_empty() {
        return Some(detail.countries.iter().any(|c| c == country));
    }
    let countries: &[&str] = match item.category {
        Category::KDrama => &["KR"],
        Category::JDrama => &["JP"],
        Category::CDrama => &["CN", "HK"],
        Category::TwDrama => &["TW"],
        Category::ThDrama => &["TH"],
        _ => return None,
    };
    Some(countries.contains(&country))
}

/// Whether what a MyDramaList row says about its title contradicts one, so
/// that the match is asked about however alike the names are. Its rows have
/// no id to match by, and dramas share names across years and countries.
pub fn contradicts(entry: &ImportEntry, item: &MediaWithUserState, detail: &Detail) -> bool {
    if entry.source != "mdl" {
        return false;
    }
    let year = entry.year.zip(item.year);
    year.is_some_and(|(a, b)| (a - b).abs() > 1)
        || entry.kind.is_some_and(|k| k != item.kind)
        || entry
            .country
            .as_deref()
            .is_some_and(|c| from(c, item, detail) == Some(false))
}

/// Lower-case, every run of non-alphanumerics one space, trimmed.
pub(super) fn normalise(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut gap = false;
    for c in s.chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() {
            if gap && !out.is_empty() {
                out.push(' ');
            }
            out.push(c);
            gap = false;
        } else {
            gap = true;
        }
    }
    out
}

/// 1 − the Levenshtein distance over the longer length, by characters.
fn similarity(a: &str, b: &str) -> f32 {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let longest = a.len().max(b.len());
    if longest == 0 {
        return 0.0;
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    1.0 - prev[b.len()] as f32 / longest as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import_export::import::matching::AUTO_MATCH;
    use crate::media::MediaKind;

    fn item(title: &str, year: Option<i32>, kind: MediaKind) -> MediaWithUserState {
        MediaWithUserState {
            cameo_media_id: "anilist:show:1".into(),
            title: title.into(),
            original_title: None,
            romaji_title: None,
            kind,
            category: Category::Anime,
            year,
            overview: None,
            poster_url: None,
            backdrop_url: None,
            genres: Vec::new(),
            rating: None,
            episode_count: None,
            watch_status: None,
            rewatching: false,
            score: None,
            is_favorite: false,
        }
    }

    fn row(
        title: &str,
        year: Option<i32>,
        kind: Option<MediaKind>,
        eps: Option<i32>,
    ) -> ImportEntry {
        ImportEntry {
            source: "mal".into(),
            title: Some(title.into()),
            year,
            kind,
            total_episodes: eps,
            ..Default::default()
        }
    }

    fn episodes(n: i32) -> Detail {
        Detail {
            episodes: Some(n),
            ..Default::default()
        }
    }

    #[test]
    fn titles_compare_after_normalising() {
        assert_eq!(
            normalise("  Shingeki no Kyojin: Season 2!! "),
            "shingeki no kyojin season 2"
        );
        assert!((similarity("cowboy bebop", "cowboy bebop") - 1.0).abs() < f32::EPSILON);
        assert!(similarity("cowboy bebop", "cowboy bebop tengoku no tobira") < 0.5);
        assert_eq!(similarity("", ""), 0.0);
    }

    #[test]
    fn an_exact_title_with_agreeing_facts_auto_matches() {
        let r = row("Cowboy Bebop", Some(1998), Some(MediaKind::Show), Some(26));
        let c = confidence(
            &r,
            &item("Cowboy Bebop", Some(1998), MediaKind::Show),
            &episodes(26),
        );
        assert!(c >= AUTO_MATCH, "{c}");
        // Unknown year and episodes: still enough with the kind agreeing.
        let r = row("Cowboy Bebop", None, Some(MediaKind::Show), None);
        assert!(
            confidence(
                &r,
                &item("Cowboy Bebop", None, MediaKind::Show),
                &Detail::default()
            ) >= AUTO_MATCH
        );
    }

    #[test]
    fn disagreement_keeps_a_row_unmatched() {
        let r = row("Cowboy Bebop", None, Some(MediaKind::Show), Some(26));
        // The movie of the same name.
        let c = confidence(
            &r,
            &item("Cowboy Bebop", Some(2001), MediaKind::Movie),
            &episodes(1),
        );
        assert!(c < AUTO_MATCH, "{c}");
        // A different title.
        let c = confidence(&r, &item("Trigun", None, MediaKind::Show), &episodes(26));
        assert!(c < 0.6, "{c}");
        // Nothing but the title known.
        let bare = row("Cowboy Bebop", None, None, None);
        let c = confidence(
            &bare,
            &item("Cowboy Bebop", None, MediaKind::Show),
            &Detail::default(),
        );
        assert!(c < AUTO_MATCH, "{c}");
    }

    #[test]
    fn the_original_title_counts_too() {
        let r = row("Shingeki no Kyojin", None, Some(MediaKind::Show), None);
        let mut i = item("Attack on Titan", None, MediaKind::Show);
        i.original_title = Some("Shingeki no Kyojin".into());
        assert!(confidence(&r, &i, &Detail::default()) >= AUTO_MATCH);
    }

    #[test]
    fn a_country_is_a_fact_and_what_contradicts_a_row_is_asked_about() {
        let mut r = row("Signal", Some(2016), Some(MediaKind::Show), Some(16));
        r.source = "mdl".into();
        r.country = Some("KR".into());
        let mut korean = item("Signal", Some(2016), MediaKind::Show);
        korean.category = Category::KDrama;
        assert!(confidence(&r, &korean, &episodes(16)) > 0.99);
        assert!(!contradicts(&r, &korean, &Detail::default()));
        // Not known from the search, so half of it.
        let vague = item("Signal", Some(2016), MediaKind::Show);
        assert!(confidence(&r, &vague, &episodes(16)) < 0.97);
        assert!(!contradicts(&r, &vague, &Detail::default()));

        let from_japan = Detail {
            countries: vec!["JP".into()],
            ..Default::default()
        };
        assert!(contradicts(&r, &vague, &from_japan));
        let remake = item("Signal", Some(2018), MediaKind::Show);
        assert!(contradicts(&r, &remake, &Detail::default()));
        let film = item("Signal", Some(2016), MediaKind::Movie);
        assert!(contradicts(&r, &film, &Detail::default()));
        // Other sources' rows are matched as they were.
        r.source = "tmdb".into();
        assert!(!contradicts(&r, &remake, &from_japan));
    }
}
