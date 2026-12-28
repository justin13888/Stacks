//! Anime seasons matched between TMDB and AniList (#223):
//!
//! - `anime_seasons`: which AniList entry each episode of a TMDB season is
//!   in, shared by every account and read from the providers alone;
//! - `anime_lookups`: the AniList entries whose TMDB show was looked for;
//! - `anime_choices`: what one user decided about a title that matched
//!   nothing exactly;
//! - two more reasons for an event to be held.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.get_connection().execute_unprepared(UP).await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.get_connection().execute_unprepared(DOWN).await?;
        Ok(())
    }
}

const UP: &str = r#"
CREATE TABLE anime_seasons (
    id          uuid PRIMARY KEY DEFAULT uuidv7(),
    -- The TMDB show.
    media_id    uuid NOT NULL REFERENCES media (id) ON DELETE RESTRICT,
    season      integer NOT NULL CHECK (season >= 0),
    -- The AniList id a Beam server gave the show. What it leads to is kept
    -- apart from what the providers alone lead to.
    exact       integer,
    -- Its episodes in ranges, each with its AniList entry or why it has none.
    parts       jsonb NOT NULL DEFAULT '[]' CHECK (jsonb_typeof(parts) = 'array'),
    -- Every AniList entry that was considered.
    entries     integer[] NOT NULL DEFAULT '{}',
    -- NULL until the providers have answered once.
    checked_at  timestamptz,
    -- To be checked by the next refresh job.
    due         boolean NOT NULL DEFAULT true,
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT anime_seasons_season_key UNIQUE NULLS NOT DISTINCT (media_id, season, exact),
    CONSTRAINT anime_seasons_checked CHECK (due OR checked_at IS NOT NULL)
);
CREATE INDEX anime_seasons_due_idx ON anime_seasons (id) WHERE due;
CREATE INDEX anime_seasons_parts_idx ON anime_seasons USING gin (parts jsonb_path_ops)
    WHERE exact IS NULL;
CREATE TRIGGER anime_seasons_set_updated_at BEFORE UPDATE ON anime_seasons
    FOR EACH ROW EXECUTE FUNCTION stacks_set_updated_at();

CREATE TABLE anime_lookups (
    -- The AniList title.
    media_id    uuid PRIMARY KEY REFERENCES media (id) ON DELETE RESTRICT,
    checked_at  timestamptz,
    due         boolean NOT NULL DEFAULT true,
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT anime_lookups_checked CHECK (due OR checked_at IS NOT NULL)
);
CREATE INDEX anime_lookups_due_idx ON anime_lookups (media_id) WHERE due;
CREATE TRIGGER anime_lookups_set_updated_at BEFORE UPDATE ON anime_lookups
    FOR EACH ROW EXECUTE FUNCTION stacks_set_updated_at();

CREATE TABLE anime_choices (
    id              uuid PRIMARY KEY DEFAULT uuidv7(),
    user_id         uuid NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    -- The title as the Beam server names it.
    provider        text NOT NULL CHECK (provider IN ('tmdb', 'anilist', 'imdb', 'tvdb')),
    kind            text NOT NULL CHECK (kind IN ('movie', 'show')),
    external_id     text NOT NULL,
    -- The episode the choice starts with; NULL for a movie.
    season          integer CHECK (season >= 0),
    from_episode    integer CHECK (from_episode >= 0),
    -- What it is here, or NULL when it was dismissed.
    media_id        uuid REFERENCES media (id) ON DELETE RESTRICT,
    target_season   integer CHECK (target_season >= 0),
    target_episode  integer CHECK (target_episode >= 0),
    created_at      timestamptz NOT NULL DEFAULT now(),
    updated_at      timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT anime_choices_key UNIQUE NULLS NOT DISTINCT
        (user_id, provider, kind, external_id, season, from_episode),
    CONSTRAINT anime_choices_source CHECK (
        (kind = 'show') = (season IS NOT NULL) AND (kind = 'show') = (from_episode IS NOT NULL)),
    CONSTRAINT anime_choices_target CHECK (
        (target_season IS NOT NULL) = (kind = 'show' AND media_id IS NOT NULL)
        AND (target_episode IS NOT NULL) = (kind = 'show' AND media_id IS NOT NULL))
);
CREATE TRIGGER anime_choices_set_updated_at BEFORE UPDATE ON anime_choices
    FOR EACH ROW EXECUTE FUNCTION stacks_set_updated_at();

ALTER TABLE beam_events DROP CONSTRAINT beam_events_held_reason_check;
ALTER TABLE beam_events ADD CONSTRAINT beam_events_held_reason_check CHECK (held_reason IN
    ('no_match', 'several_matches', 'numbering', 'no_air_date', 'waiting'));
CREATE INDEX beam_events_held_idx ON beam_events (link_id, id) WHERE outcome = 'held';
"#;

const DOWN: &str = r#"
DROP INDEX beam_events_held_idx;
UPDATE beam_events SET held_reason = 'no_match' WHERE held_reason IN ('no_air_date', 'waiting');
ALTER TABLE beam_events DROP CONSTRAINT beam_events_held_reason_check;
ALTER TABLE beam_events ADD CONSTRAINT beam_events_held_reason_check
    CHECK (held_reason IN ('no_match', 'several_matches', 'numbering'));
DROP TABLE anime_choices;
DROP TABLE anime_lookups;
DROP TABLE anime_seasons;
"#;
