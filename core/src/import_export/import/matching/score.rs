//! Scoring a title search's results against an import row.

use crate::import_export::models::ImportEntry;
use crate::media::models::MediaWithUserState;

/// How sure a search result is the row's title, 0–1.
///
/// The title counts for 70% (the best normalised similarity against the
/// result's title and original title); agreement on the year, the kind and
/// the episode count for 10% each. What either side does not know counts
/// half, so a perfect title with nothing else known is 0.85 and is not
/// matched on its own.
pub fn confidence(entry: &ImportEntry, item: &MediaWithUserState, episodes: Option<i32>) -> f32 {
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
            .zip(episodes.filter(|n| *n > 0))
            .map(|(a, b)| a == b),
    );
    0.7 * title + 0.1 * year + 0.1 * kind + 0.1 * eps
}

/// Lower-case, every run of non-alphanumerics one space, trimmed.
fn normalise(s: &str) -> String {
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
    use crate::entity::enums::Category;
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
            Some(26),
        );
        assert!(c >= AUTO_MATCH, "{c}");
        // Unknown year and episodes: still enough with the kind agreeing.
        let r = row("Cowboy Bebop", None, Some(MediaKind::Show), None);
        assert!(confidence(&r, &item("Cowboy Bebop", None, MediaKind::Show), None) >= AUTO_MATCH);
    }

    #[test]
    fn disagreement_keeps_a_row_unmatched() {
        let r = row("Cowboy Bebop", None, Some(MediaKind::Show), Some(26));
        // The movie of the same name.
        let c = confidence(
            &r,
            &item("Cowboy Bebop", Some(2001), MediaKind::Movie),
            Some(1),
        );
        assert!(c < AUTO_MATCH, "{c}");
        // A different title.
        let c = confidence(&r, &item("Trigun", None, MediaKind::Show), Some(26));
        assert!(c < 0.6, "{c}");
        // Nothing but the title known.
        let bare = row("Cowboy Bebop", None, None, None);
        let c = confidence(&bare, &item("Cowboy Bebop", None, MediaKind::Show), None);
        assert!(c < AUTO_MATCH, "{c}");
    }

    #[test]
    fn the_original_title_counts_too() {
        let r = row("Shingeki no Kyojin", None, Some(MediaKind::Show), None);
        let mut i = item("Attack on Titan", None, MediaKind::Show);
        i.original_title = Some("Shingeki no Kyojin".into());
        assert!(confidence(&r, &i, None) >= AUTO_MATCH);
    }
}
