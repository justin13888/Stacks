//! Stacks' own AniList GraphQL queries, for what cameo's details lack: the
//! extras a title's detail call adds and a show's episode count, both of
//! which need AniList's `nextAiringEpisode`, and the dates and relations of a
//! show's entries. Each runs under
//! [`call`](CameoProvider::call), like cameo's, and is classified by
//! [`anilist_graphql`](CameoProvider::anilist_graphql).

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::header::{HeaderMap, RETRY_AFTER};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::message::{sanitize, transport_kind};
use super::{CameoProvider, SeasonDetails, status_kind};
use crate::media::anilist::{
    self, AniListEntry, AniListEpisodes, AniListExtras, AnimeEntry, MediaData, PageData,
};
use crate::media::error::{MetadataError, MetadataErrorKind, Operation};
use crate::media::id::{MediaId, Provider};
use crate::media::pacer::Reported;

impl CameoProvider {
    /// Stacks' own AniList query for what cameo's details lack: the MAL id,
    /// the next episode to air, and the cast and crew. One request for all,
    /// where cameo would take one for the MAL id and up to 20 for the credits,
    /// and has none for the next episode (justin13888/cameo#192,
    /// justin13888/cameo#193).
    pub(super) async fn anilist_extras(
        &self,
        numeric: i32,
    ) -> Result<AniListExtras, MetadataErrorKind> {
        const QUERY: &str = concat!(
            "query StacksMediaExtras($id: Int) { Media(id: $id, type: ANIME) { ",
            "idMal nextAiringEpisode { episode } ",
            anilist::credits_selection!(),
            " } }",
        );
        self.anilist_graphql(
            QUERY,
            serde_json::json!({ "id": numeric }),
            |d: MediaData<AniListExtras>| d.media,
        )
        .await?
        .ok_or(MetadataErrorKind::NotFound)
    }

    /// Send one of Stacks' own GraphQL queries to AniList and classify the
    /// response. `field` picks the queried root field out of `data`; the
    /// response is accepted only when that field is present. A missing or
    /// `null` field is classified by the GraphQL `errors` first, then by the
    /// HTTP status, so a partial-error reply or a 5xx is never mistaken for
    /// an empty result. `Ok(None)` is a successful response that holds
    /// neither the field nor an error. The rate limit its headers report is
    /// passed on to AniList's limiter. Run it only under
    /// [`call`](Self::call), which takes the slot this request spends.
    async fn anilist_graphql<D: DeserializeOwned, T>(
        &self,
        query: &str,
        variables: serde_json::Value,
        field: impl FnOnce(D) -> Option<T>,
    ) -> Result<Option<T>, MetadataErrorKind> {
        #[derive(Deserialize)]
        struct Envelope<D> {
            data: Option<D>,
            #[serde(default)]
            errors: Vec<GqlError>,
        }
        #[derive(Deserialize)]
        struct GqlError {
            message: Option<String>,
            status: Option<i64>,
        }

        let resp = self
            .extras_http
            .post(&self.anilist_url)
            .json(&serde_json::json!({ "query": query, "variables": variables }))
            .send()
            .await
            .map_err(transport_kind)?;
        let status = resp.status().as_u16();
        self.upstream(Provider::AniList)
            .observe(reported(resp.headers(), status));
        let retry_after = retry_after(resp.headers(), SystemTime::now());
        let body = resp.text().await.map_err(transport_kind)?;
        if status == 429 {
            return Err(MetadataErrorKind::RateLimited { retry_after });
        }
        let envelope: Envelope<D> = match serde_json::from_str(&body) {
            Ok(e) => e,
            Err(e) => {
                return Err(match status_kind(status) {
                    Some(kind) => kind,
                    None => MetadataErrorKind::BadUpstreamResponse(sanitize(&format!(
                        "{e}; body: {body}"
                    ))),
                });
            }
        };
        if envelope.errors.iter().any(|e| e.status == Some(404)) {
            return Err(MetadataErrorKind::NotFound);
        }
        if envelope.errors.iter().any(|e| e.status == Some(429)) {
            return Err(MetadataErrorKind::RateLimited { retry_after });
        }
        match envelope.data.and_then(field) {
            Some(value) => Ok(Some(value)),
            None if !envelope.errors.is_empty() => {
                let messages: Vec<&str> = envelope
                    .errors
                    .iter()
                    .filter_map(|e| e.message.as_deref())
                    .collect();
                Err(MetadataErrorKind::BadUpstreamResponse(sanitize(&format!(
                    "GraphQL errors: {}",
                    messages.join("; ")
                ))))
            }
            None => status_kind(status).map_or(Ok(None), Err),
        }
    }

    /// An AniList show's one season, from Stacks' own episode-count query
    /// (see [`anilist`]). Any other season is not found, and
    /// nothing is sent for it.
    pub(super) async fn anilist_season(
        &self,
        id: &MediaId,
        season: u32,
    ) -> Result<SeasonDetails, MetadataError> {
        if season != anilist::SEASON {
            let err =
                MetadataError::new(id.provider, Operation::Season, MetadataErrorKind::NotFound);
            return Err(err);
        }
        let found = self
            .call(id.provider, Operation::Season, || async {
                self.anilist_graphql(
                    anilist::EPISODES_QUERY,
                    serde_json::json!({ "id": id.numeric }),
                    |d: MediaData<AniListEpisodes>| d.media,
                )
                .await?
                .ok_or(MetadataErrorKind::NotFound)
            })
            .await?;
        Ok(found.season())
    }

    /// The AniList entries with these ids, for
    /// [`anime_match`](crate::media::anime_match).
    pub(super) async fn anilist_entries(
        &self,
        ids: &[i32],
    ) -> Result<Vec<AnimeEntry>, MetadataError> {
        let found = self
            .call(Provider::AniList, Operation::Extras, || async {
                self.anilist_graphql(
                    anilist::ENTRIES_QUERY,
                    serde_json::json!({ "ids": ids }),
                    |d: PageData<AniListEntry>| d.page.map(|p| p.media),
                )
                .await?
                .ok_or(MetadataErrorKind::NotFound)
            })
            .await?;
        Ok(found.into_iter().flatten().map(AnimeEntry::from).collect())
    }
}

fn number<T: std::str::FromStr>(headers: &HeaderMap, name: &str) -> Option<T> {
    headers.get(name)?.to_str().ok()?.trim().parse().ok()
}

/// The rate limit AniList reports. A refusal's remainder is left out: its
/// deadline says more.
fn reported(headers: &HeaderMap, status: u16) -> Reported {
    Reported {
        limit: number(headers, "x-ratelimit-limit"),
        remaining: number(headers, "x-ratelimit-remaining").filter(|_| status != 429),
    }
}

/// How long a refusal asks to wait: `Retry-After` in seconds, else until the
/// Unix time in `X-RateLimit-Reset`.
fn retry_after(headers: &HeaderMap, now: SystemTime) -> Option<Duration> {
    number(headers, RETRY_AFTER.as_str())
        .map(Duration::from_secs)
        .or_else(|| {
            let reset = UNIX_EPOCH + Duration::from_secs(number(headers, "x-ratelimit-reset")?);
            reset.duration_since(now).ok()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|(k, v)| {
                (
                    reqwest::header::HeaderName::from_static(k),
                    reqwest::header::HeaderValue::from_static(v),
                )
            })
            .collect()
    }

    #[test]
    fn rate_limit_headers_are_read() {
        let h = headers(&[("x-ratelimit-limit", "30"), ("x-ratelimit-remaining", "4")]);
        let limit = Some(30);
        let remaining = Some(4);
        assert_eq!(reported(&h, 200), Reported { limit, remaining });
        let refused = Reported {
            limit,
            remaining: None,
        };
        assert_eq!(reported(&h, 429), refused);
        assert_eq!(reported(&HeaderMap::new(), 200), Reported::default());
    }

    #[test]
    fn a_refusal_waits_for_retry_after_else_the_reset() {
        let now = UNIX_EPOCH + Duration::from_secs(1000);
        let reset = ("x-ratelimit-reset", "1040");
        for (pairs, want) in [
            (&[("retry-after", "7"), reset][..], Some(7)),
            (&[reset], Some(40)),
            (&[("x-ratelimit-reset", "900")], None),
            (&[("retry-after", "soon")], None),
            (&[], None),
        ] {
            let want = want.map(Duration::from_secs);
            assert_eq!(retry_after(&headers(pairs), now), want, "{pairs:?}");
        }
    }
}
