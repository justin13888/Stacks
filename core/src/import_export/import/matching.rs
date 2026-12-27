//! Finding the title an import row is.
//!
//! In order, the first that answers wins:
//!
//! 1. **A known external id**: a `media_refs` row already links the row's
//!    MAL, IMDb or TVDB id to a catalog title. Only a provider writes these
//!    links (a fetched title's own ids, AniList's `idMal`), so they hold
//!    for every account.
//! 2. **The user's own earlier match**: a row of one of this user's earlier
//!    imports with the same MAL id, matched on its own or by hand, names the
//!    title again with the confidence it had then, whatever became of that
//!    import's plan. A MyDramaList row is the same by its id there, or, where
//!    either copy had none, by its title, year, country and kind. A match one
//!    user makes is never applied to another user's rows.
//! 3. **A TMDB id**: `tmdb:<kind>:<id>` names the title outright (the kind
//!    comes from the row, or from asking TMDB which it is).
//! 4. **A MAL id**: AniList's own link (`idMal`), through
//!    [`MetadataProvider::anilist_by_mal_id`].
//! 5. **The title**: a search of the row's provider (AniList for MAL rows,
//!    TMDB for TMDB and MyDramaList rows), each result scored for
//!    [`confidence`]. The best one is matched when it reaches [`AUTO_MATCH`]
//!    and no other comes within [`MARGIN`] of it; otherwise the row is
//!    unmatched and keeps the best [`CANDIDATES`] results for matching it by
//!    hand. A match below [`REVIEW_BELOW`] keeps them too, so another can be
//!    picked instead. A MyDramaList row is never matched to a title it contradicts, nor to the
//!    show it is a later season of ([`is_later_season`]): that is asked.
//!
//! Matching writes to the shared catalog and the import's own rows, never to
//! the library. Each match says how it was found ([`MatchMethod`]).
//!
//! A title matched by AniList's link records the row's MAL id as one of its
//! `media_refs`, so the next import of it, by anyone, is step 1. A title
//! matched by search or by hand is a judgement, not a provider's link: it
//! stays with the user's import rows, and their next import of it is step 2.
//!
//! A provider that is down or rate-limiting makes the row
//! [`Resolution::Retry`], never unmatched or failed: the import job comes
//! back to it. A title a row names outright is stored as a placeholder while
//! the provider is down, but never because of its rate limit.

use std::sync::Arc;
use std::time::Duration;

use sea_orm::sea_query::{Expr, Query};
use sea_orm::{
    ColumnTrait, Condition, DatabaseConnection, EntityTrait, ExprTrait, Order, QueryFilter,
    QueryOrder,
};
use serde::{Deserialize, Serialize};

use crate::entity::enums::{ImportOutcome, MatchMethod, MediaKind, RefProvider};
use crate::entity::{import, import_item, media};
use crate::import_export::models::ImportEntry;
use crate::media::models::MediaWithUserState;
use crate::media::{
    MediaError, MediaId, MediaService, MetadataError, MetadataErrorKind, MetadataProvider,
    Provider, catalog,
};
use uuid::Uuid;

mod score;
mod season;

use score::contradicts;
pub use score::{Detail, confidence};
pub use season::{Known, is_later_season};

/// The confidence at or above which a title search matches on its own: an
/// exact title needs at least one fact (kind, year, episode count) to agree
/// and none to disagree.
pub const AUTO_MATCH: f32 = 0.88;

/// How far ahead of the runner-up the best result must be to match.
pub const MARGIN: f32 = 0.03;

/// How many results an unmatched row keeps as candidates.
pub const CANDIDATES: usize = 5;

/// The confidence below which a title search's match keeps its candidates,
/// so it can be checked and re-pointed by hand: under it, at least two of
/// the facts were unknown, or the titles differ.
pub const REVIEW_BELOW: f32 = 0.95;

/// A title an unmatched row might be.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    /// The title's public id (`anilist:show:21`).
    #[serde(rename = "ref")]
    pub reference: String,
    pub title: String,
    pub year: Option<i32>,
    pub kind: MediaKind,
    /// 0–1.
    pub confidence: f32,
    /// The poster the search result carried; absent from candidates stored
    /// before posters were kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poster_url: Option<String>,
}

/// What finding a row's title came to.
#[derive(Debug)]
pub enum Resolution {
    Matched {
        media: Box<media::Model>,
        /// 1 for an id match; the search score otherwise.
        confidence: f32,
        by: MatchMethod,
        /// For a search match below [`REVIEW_BELOW`], the results it was
        /// chosen from, best first; empty otherwise.
        candidates: Vec<Candidate>,
    },
    /// No title is certain; the candidates are the best guesses, best first.
    Unmatched(Vec<Candidate>),
    /// The provider could not answer now; try the row again later.
    Retry {
        why: String,
        /// How long the provider asks to wait, when it is only its rate
        /// limit; `None` when it is down.
        limited: Option<Duration>,
    },
    /// The row cannot be matched for a reason retrying will not change.
    Failed(String),
}

/// A metadata failure worth retrying: the provider is down, slow or
/// rate-limiting.
fn transient(e: &MetadataError) -> bool {
    matches!(
        e.kind,
        MetadataErrorKind::Unavailable(_) | MetadataErrorKind::RateLimited { .. }
    )
}

/// How long to leave a rate limit that names no time.
const UNNAMED_WAIT: Duration = Duration::from_secs(30);

/// The row waits for a [`transient`] failure to pass.
fn retry(e: &MetadataError) -> Resolution {
    let limited = match e.kind {
        MetadataErrorKind::RateLimited { retry_after } => Some(retry_after.unwrap_or(UNNAMED_WAIT)),
        _ => None,
    };
    Resolution::Retry {
        why: e.to_string(),
        limited,
    }
}

/// Matches the rows of one user's imports.
pub struct Matcher {
    db: DatabaseConnection,
    metadata: Arc<dyn MetadataProvider>,
    user_id: Uuid,
}

impl Matcher {
    pub fn new(db: DatabaseConnection, metadata: Arc<dyn MetadataProvider>, user_id: Uuid) -> Self {
        Self {
            db,
            metadata,
            user_id,
        }
    }

    fn media(&self) -> MediaService {
        MediaService::new(self.db.clone(), self.metadata.clone())
    }

    pub async fn resolve(&self, entry: &ImportEntry) -> Resolution {
        match self.resolve_inner(entry).await {
            Ok(r) => r,
            Err(e) => Resolution::Failed(e),
        }
    }

    async fn resolve_inner(&self, entry: &ImportEntry) -> Result<Resolution, String> {
        let ids = &entry.external_ids;
        // 1. An id the catalog already links.
        for (provider, raw) in [
            (RefProvider::Mal, ids.mal_id.as_deref()),
            (RefProvider::Imdb, ids.imdb_id.as_deref()),
            (RefProvider::Tvdb, ids.tvdb_id.as_deref()),
        ] {
            if let Some(raw) = raw
                && let Some(found) = catalog::find_by_external(&self.db, provider, raw)
                    .await
                    .map_err(|e| e.to_string())?
            {
                return Ok(Resolution::Matched {
                    media: Box::new(found),
                    confidence: 1.0,
                    by: MatchMethod::CatalogLink,
                    candidates: Vec::new(),
                });
            }
        }

        // 2. The user's own earlier match of this title.
        if let Some(same) = same_title(entry)
            && let Some((found, confidence, candidates)) =
                self.earlier_match(same).await.map_err(|e| e.to_string())?
        {
            return Ok(Resolution::Matched {
                media: Box::new(found),
                confidence,
                by: MatchMethod::EarlierImport,
                candidates,
            });
        }

        // 3. A TMDB id.
        if let Some(tmdb_id) = ids.tmdb_id.as_deref().and_then(|s| s.parse::<i32>().ok()) {
            let kind = match entry.kind {
                Some(k) => k,
                None => match self.probe_tmdb_kind(tmdb_id).await {
                    Ok(Some(k)) => k,
                    Ok(None) => return Ok(Resolution::Unmatched(Vec::new())),
                    Err(e) if transient(&e) => return Ok(retry(&e)),
                    Err(e) => return Err(e.to_string()),
                },
            };
            return self
                .catalog(
                    &MediaId::new(Provider::Tmdb, kind, tmdb_id),
                    MatchMethod::TmdbId,
                )
                .await;
        }

        // 4. A MAL id, through AniList's link.
        if let Some(mal) = ids.mal_id.as_deref().and_then(|s| s.parse::<i64>().ok()) {
            match self.metadata.anilist_by_mal_id(mal).await {
                Ok(id) => {
                    let resolution = self.catalog(&id, MatchMethod::MalLink).await?;
                    if let Resolution::Matched { media, .. } = &resolution {
                        self.link_mal(entry, media).await?;
                    }
                    return Ok(resolution);
                }
                Err(e) if transient(&e) => return Ok(retry(&e)),
                // Not linked, or the provider cannot look it up: try the title.
                Err(e) => tracing::debug!(mal, error = %e, "no AniList link for a MAL id"),
            }
        }

        // 5. The title.
        let Some(title) = entry.title.as_deref().filter(|t| !t.trim().is_empty()) else {
            return Ok(Resolution::Unmatched(Vec::new()));
        };
        let provider = if matches!(entry.source.as_str(), "tmdb" | "mdl") {
            Provider::Tmdb
        } else {
            Provider::AniList
        };
        let mut found = match self.metadata.search(provider, title, 1).await {
            Ok(p) => p.items,
            Err(e) if transient(&e) => return Ok(retry(&e)),
            Err(e) => return Err(e.to_string()),
        };
        if let Some(show) = season::show_to_find(entry, &found) {
            match self.metadata.search(provider, &show, 1).await {
                Ok(p) => {
                    let new = |item: &MediaWithUserState| {
                        !found
                            .iter()
                            .any(|f| f.cameo_media_id == item.cameo_media_id)
                    };
                    let more: Vec<_> = p.items.into_iter().filter(new).collect();
                    found.extend(more);
                }
                Err(e) if transient(&e) => return Ok(retry(&e)),
                Err(e) => return Err(e.to_string()),
            }
        }
        let mut scored: Vec<(f32, MediaWithUserState)> = found
            .into_iter()
            .map(|item| (confidence(entry, &item, &Detail::default()), item))
            .collect();
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        let candidates = |scored: &[(f32, MediaWithUserState)]| -> Vec<Candidate> {
            scored
                .iter()
                .take(CANDIDATES)
                .map(|(c, item)| Candidate {
                    reference: item.cameo_media_id.clone(),
                    title: item.title.clone(),
                    year: item.year,
                    kind: item.kind,
                    confidence: *c,
                    poster_url: item.poster_url.clone(),
                })
                .collect()
        };
        let Some((best, item)) = scored.first() else {
            return Ok(Resolution::Unmatched(Vec::new()));
        };
        let runner_up = scored.get(1).map_or(0.0, |s| s.0);
        // The episode count is only in the title's detail, so only a result
        // that could match is fetched to check it.
        if *best + 0.05 < AUTO_MATCH
            || *best - runner_up < MARGIN
            || contradicts(entry, item, &Detail::default())
            || is_later_season(entry, &Known::found(item))
        {
            return Ok(Resolution::Unmatched(candidates(&scored)));
        }
        let id = MediaId::parse(&item.cameo_media_id).map_err(|e| e.to_string())?;
        let row = match self.media().ensure_unless_limited(&id).await {
            Ok(row) => row,
            Err(MediaError::Metadata(e)) if transient(&e) => return Ok(retry(&e)),
            Err(MediaError::NotFound(_)) => return Ok(Resolution::Unmatched(candidates(&scored))),
            Err(e) => return Err(e.to_string()),
        };
        let detail = Detail {
            episodes: row.episode_count,
            countries: row.origin_countries.clone(),
        };
        let fin = confidence(entry, item, &detail);
        let unsure =
            contradicts(entry, item, &detail) || is_later_season(entry, &Known::catalog(&row));
        scored[0].0 = fin;
        if unsure || fin < AUTO_MATCH || fin - runner_up < MARGIN {
            scored.sort_by(|a, b| b.0.total_cmp(&a.0));
            return Ok(Resolution::Unmatched(candidates(&scored)));
        }
        Ok(Resolution::Matched {
            media: Box::new(row),
            confidence: fin,
            by: MatchMethod::Title,
            candidates: if fin < REVIEW_BELOW {
                candidates(&scored)
            } else {
                Vec::new()
            },
        })
    }

    /// The title one of this user's earlier import rows that is the `same`
    /// was matched or resolved to, most recent first, and the confidence it
    /// was matched with, and — below [`REVIEW_BELOW`] — the candidates that
    /// row kept.
    async fn earlier_match(
        &self,
        same: Condition,
    ) -> Result<Option<(media::Model, f32, Vec<Candidate>)>, sea_orm::DbErr> {
        let earlier = import_item::Entity::find()
            .filter(
                import_item::Column::ImportId.in_subquery(
                    Query::select()
                        .column(import::Column::Id)
                        .from(import::Entity)
                        .and_where(import::Column::UserId.eq(self.user_id))
                        .to_owned(),
                ),
            )
            .filter(same)
            .filter(import_item::Column::Outcome.is_in([
                ImportOutcome::Matched,
                ImportOutcome::Applied,
                ImportOutcome::SetAside,
            ]))
            .filter(import_item::Column::MatchedMediaId.is_not_null())
            .order_by(import_item::Column::UpdatedAt, Order::Desc)
            .one(&self.db)
            .await?;
        let Some(earlier) = earlier else {
            return Ok(None);
        };
        let Some(media_id) = earlier.matched_media_id else {
            return Ok(None);
        };
        let confidence = earlier.confidence.unwrap_or(1.0);
        let candidates = if confidence < REVIEW_BELOW {
            stored_candidates(earlier.candidates)
        } else {
            Vec::new()
        };
        Ok(media::Entity::find_by_id(media_id)
            .one(&self.db)
            .await?
            .map(|m| (m, confidence, candidates)))
    }

    /// The catalog row for an id the row names, `by` which it was found.
    async fn catalog(&self, id: &MediaId, by: MatchMethod) -> Result<Resolution, String> {
        match self.media().ensure_unless_limited(id).await {
            Err(MediaError::Metadata(e)) if transient(&e) => Ok(retry(&e)),
            Ok(row) => Ok(Resolution::Matched {
                media: Box::new(row),
                confidence: 1.0,
                by,
                candidates: Vec::new(),
            }),
            // The provider has no such title: nothing to resolve by id.
            Err(MediaError::NotFound(_)) => Ok(Resolution::Unmatched(Vec::new())),
            Err(e) => Err(e.to_string()),
        }
    }

    /// Record the row's MAL id against the title AniList links it to. An id
    /// already linked to any title is left as it is.
    async fn link_mal(&self, entry: &ImportEntry, row: &media::Model) -> Result<(), String> {
        if let Some(mal) = entry.external_ids.mal_id.as_deref() {
            catalog::insert_extra_ref(&self.db, row.id, RefProvider::Mal, row.kind, mal)
                .await
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Whether a bare TMDB id is a movie or a show: movie first, then show.
    /// `Ok(None)` when TMDB has neither.
    async fn probe_tmdb_kind(&self, tmdb_id: i32) -> Result<Option<MediaKind>, MetadataError> {
        for kind in [MediaKind::Movie, MediaKind::Show] {
            let id = MediaId::new(Provider::Tmdb, kind, tmdb_id);
            match self.metadata.details(&id).await {
                Ok(_) => return Ok(Some(kind)),
                Err(e) if e.kind == MetadataErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(None)
    }
}

/// Which import rows are of the title `entry` is of, as their source tells
/// titles apart; `None` for one that does not say.
fn same_title(entry: &ImportEntry) -> Option<Condition> {
    let stored = |path: &'static str| Expr::cust(path);
    if entry.source != "mdl" {
        let mal = entry.external_ids.mal_id.as_deref()?;
        return Some(Condition::all().add(stored("raw -> 'external_ids' ->> 'mal_id'").eq(mal)));
    }
    let id = || stored("raw -> 'external_ids' ->> 'mdl_id'");
    // A year, a country or a kind that is not given is the same as none.
    let text = |value: Option<String>| value.unwrap_or_default();
    let by_name = Condition::all()
        .add(stored("raw ->> 'title'").eq(entry.title.as_deref()?))
        .add(stored("coalesce(raw ->> 'year', '')").eq(text(entry.year.map(|y| y.to_string()))))
        .add(stored("coalesce(raw ->> 'country', '')").eq(text(entry.country.clone())))
        .add(
            stored("coalesce(raw ->> 'kind', '')")
                .eq(text(entry.kind.map(|k| k.as_str().to_owned()))),
        );
    let same = match entry.external_ids.mdl_id.as_deref() {
        // The names only count where the other copy had no id.
        Some(mdl) => Condition::any()
            .add(id().eq(mdl))
            .add(by_name.add(id().is_null())),
        None => by_name,
    };
    Some(
        Condition::all()
            .add(stored("raw ->> 'source'").eq("mdl"))
            .add(same),
    )
}

/// The candidates an import row stored; none for a row that stored none, or
/// whose stored value no longer reads.
pub fn stored_candidates(stored: Option<serde_json::Value>) -> Vec<Candidate> {
    stored
        .and_then(|c| serde_json::from_value(c).ok())
        .unwrap_or_default()
}
