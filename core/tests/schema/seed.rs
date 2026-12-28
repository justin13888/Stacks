//! One valid row in every table.

use sea_orm::{ConnectionTrait, DatabaseConnection};

pub const U: &str = "00000000-0000-7000-8000-000000000001";
pub const M: &str = "00000000-0000-7000-8000-000000000002";
pub const S: &str = "00000000-0000-7000-8000-000000000003";
pub const E: &str = "00000000-0000-7000-8000-000000000004";
pub const I: &str = "00000000-0000-7000-8000-000000000005";
pub const LE: &str = "00000000-0000-7000-8000-000000000006";
pub const R: &str = "00000000-0000-7000-8000-000000000007";
pub const L: &str = "00000000-0000-7000-8000-000000000008";
pub const T: &str = "00000000-0000-7000-8000-000000000009";
pub const B: &str = "00000000-0000-7000-8000-00000000000a";
pub const P: &str = "00000000-0000-7000-8000-00000000000b";
pub const BL: &str = "00000000-0000-7000-8000-00000000000d";
pub const BE: &str = "00000000-0000-7000-8000-00000000000e";
pub const EV: &str = "00000000-0000-7000-8000-00000000000c";

/// One valid row in every table.
pub async fn seed(db: &DatabaseConnection) {
    let sql = format!(
        r#"
        INSERT INTO users (id, oidc_issuer, oidc_subject, display_name) VALUES ('{U}', 'iss', 'sub', 'u');
        INSERT INTO sessions (user_id, token_hash, expires_at) VALUES ('{U}', repeat('a', 64), now() + interval '1 day');
        INSERT INTO oidc_login_states (state, nonce, pkce_verifier, expires_at) VALUES ('st', 'n', 'v', now());
        INSERT INTO media (id, kind, category, title) VALUES ('{M}', 'show', 'series', 'T');
        INSERT INTO media_refs (media_id, provider, kind, external_id, is_primary) VALUES ('{M}', 'tmdb', 'show', '1', true);
        INSERT INTO seasons (id, media_id, number) VALUES ('{S}', '{M}', 1);
        INSERT INTO episodes (id, media_id, season_id, number) VALUES ('{E}', '{M}', '{S}', 1);
        INSERT INTO imports (id, user_id, source, original_size) VALUES ('{I}', '{U}', 'mal_xml', 0);
        INSERT INTO import_items (import_id, row_number, raw) VALUES ('{I}', 1, '{{}}');
        INSERT INTO library_entries (id, user_id, media_id, status) VALUES ('{LE}', '{U}', '{M}', 'planning');
        INSERT INTO watch_runs (id, entry_id, run_number) VALUES ('{R}', '{LE}', 1);
        INSERT INTO plays (id, run_id, episode_id, source) VALUES ('{P}', '{R}', '{E}', 'manual');
        INSERT INTO entry_events (id, entry_id, user_id, kind) VALUES ('{EV}', '{LE}', '{U}', 'entry_created');
        INSERT INTO lists (id, user_id, name) VALUES ('{L}', '{U}', 'l');
        INSERT INTO list_items (list_id, media_id, position) VALUES ('{L}', '{M}', 'V');
        INSERT INTO tags (id, user_id, name) VALUES ('{T}', '{U}', 'x');
        INSERT INTO entry_tags (entry_id, tag_id) VALUES ('{LE}', '{T}');
        INSERT INTO blocklist (user_id, media_id) VALUES ('{U}', '{M}');
        INSERT INTO jobs (job_type) VALUES ('import');
        INSERT INTO notification_preferences (user_id, event_type, enabled) VALUES ('{U}', 'new_episode', true);
        INSERT INTO notification_batches (id, user_id, channel, title, body, next_attempt_at)
            VALUES ('{B}', '{U}', 'matrix', 't', 'b', now());
        INSERT INTO notification_outbox (user_id, channel, event_type, event_key, title, body, batch_id)
            VALUES ('{U}', 'matrix', 'new_episode', 'k', 't', 'b', '{B}');
        INSERT INTO matrix_rooms (user_id, bot_id, matrix_id) VALUES ('{U}', '@bot:x', '@u:x');
        INSERT INTO peer_nonces (fingerprint, nonce, keep_until) VALUES ('sha256:' || repeat('a', 64), 'n', now());
        INSERT INTO peer_status (name) VALUES ('Den');
        INSERT INTO beam_links (id, user_id, peer, beam_account_id, beam_account_name) VALUES ('{BL}', '{U}', 'Den', '1', 'u');
        INSERT INTO beam_pairings (user_id, peer, code_hash, expires_at) VALUES ('{U}', 'Den', repeat('a', 64), now());
        INSERT INTO beam_events (id, link_id, event_id, kind, at) VALUES ('{BE}', '{BL}', '{BE}', 'play', now());
        INSERT INTO plays (id, run_id, episode_id, source, beam_event_id) VALUES (uuidv7(), '{R}', '{E}', 'beam', '{BE}');
        INSERT INTO beam_outbox (link_id, kind, media_id, at) VALUES ('{BL}', 'play', '{M}', now());
        INSERT INTO resume_positions (user_id, media_id, episode_id, position_ms, duration_ms, changed_at, link_id)
            VALUES ('{U}', '{M}', '{E}', 1, 2, now(), '{BL}');
        INSERT INTO beam_link_sync (link_id) VALUES ('{BL}');
        INSERT INTO anime_seasons (media_id, season) VALUES ('{M}', 1);
        INSERT INTO anime_lookups (media_id) VALUES ('{M}');
        INSERT INTO anime_choices
            (user_id, provider, kind, external_id, season, from_episode, media_id, target_season, target_episode)
            VALUES ('{U}', 'tmdb', 'show', '1', 1, 1, '{M}', 1, 1);
        "#
    );
    db.execute_unprepared(&sql).await.expect("seed every table");
}
