//! The schema's own guarantees, tested against PostgreSQL 18:
//! up/down, CHECK constraints, no cascades, append-only plays and events,
//! and undeletable user data.

mod common;

use migration::MigratorTrait;
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DbBackend, Iterable, Statement, TransactionTrait,
};
use stacks_core::entity::enums::*;

const U: &str = "00000000-0000-7000-8000-000000000001";
const M: &str = "00000000-0000-7000-8000-000000000002";
const S: &str = "00000000-0000-7000-8000-000000000003";
const E: &str = "00000000-0000-7000-8000-000000000004";
const I: &str = "00000000-0000-7000-8000-000000000005";
const LE: &str = "00000000-0000-7000-8000-000000000006";
const R: &str = "00000000-0000-7000-8000-000000000007";
const L: &str = "00000000-0000-7000-8000-000000000008";
const T: &str = "00000000-0000-7000-8000-000000000009";
const B: &str = "00000000-0000-7000-8000-00000000000a";
const P: &str = "00000000-0000-7000-8000-00000000000b";
const EV: &str = "00000000-0000-7000-8000-00000000000c";

/// One valid row in every table.
async fn seed(db: &DatabaseConnection) {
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
        INSERT INTO beam_links (user_id, peer, beam_account_id, beam_account_name) VALUES ('{U}', 'Den', '1', 'u');
        INSERT INTO beam_pairings (user_id, peer, code_hash, expires_at) VALUES ('{U}', 'Den', repeat('a', 64), now());
        "#
    );
    db.execute_unprepared(&sql).await.expect("seed every table");
}

/// Run `sql` in a transaction that is always rolled back; return its error.
async fn try_sql(db: &DatabaseConnection, sql: &str) -> Result<(), String> {
    let txn = db.begin().await.unwrap();
    let res = txn.execute_unprepared(sql).await.map(|_| ());
    txn.rollback().await.unwrap();
    res.map_err(|e| e.to_string())
}

async fn assert_rejected_by_check(db: &DatabaseConnection, sql: &str) {
    let err = try_sql(db, sql)
        .await
        .expect_err(&format!("the database must reject: {sql}"));
    assert!(
        err.contains("check constraint"),
        "expected a CHECK violation for `{sql}`, got: {err}"
    );
}

/// For each enum-backed column: every Rust variant is accepted by the
/// database, and an invalid value is rejected by the database itself.
#[tokio::test]
async fn every_enum_column_has_a_check_constraint() {
    let t = test_db!();
    let db = &t.db;
    seed(db).await;

    // (values, statement template with `{v}`)
    let cases: Vec<(Vec<&'static str>, String)> = vec![
        (
            Role::iter().map(Role::as_str).collect(),
            "UPDATE users SET role = '{v}'".into(),
        ),
        (
            MediaKind::iter().map(MediaKind::as_str).collect(),
            "UPDATE media SET kind = '{v}'".into(),
        ),
        (
            MediaFormat::iter().map(MediaFormat::as_str).collect(),
            "UPDATE media SET format = '{v}'".into(),
        ),
        (
            Category::iter().map(Category::as_str).collect(),
            "UPDATE media SET category = '{v}'".into(),
        ),
        (
            ReleaseStatus::iter().map(ReleaseStatus::as_str).collect(),
            "UPDATE media SET status = '{v}'".into(),
        ),
        (
            RefProvider::iter().map(RefProvider::as_str).collect(),
            "UPDATE media_refs SET provider = '{v}'".into(),
        ),
        (
            MediaKind::iter().map(MediaKind::as_str).collect(),
            "UPDATE media_refs SET kind = '{v}'".into(),
        ),
        (
            EntryStatus::iter().map(EntryStatus::as_str).collect(),
            "UPDATE library_entries SET status = '{v}'".into(),
        ),
        (
            DatePrecision::iter().map(DatePrecision::as_str).collect(),
            "UPDATE watch_runs SET started_on = '2020-01-01', started_precision = '{v}'".into(),
        ),
        (
            DatePrecision::iter().map(DatePrecision::as_str).collect(),
            "UPDATE watch_runs SET completed_on = '2020-01-01', completed_precision = '{v}'".into(),
        ),
        (
            PlaySource::iter().map(PlaySource::as_str).collect(),
            format!("INSERT INTO plays (run_id, source) VALUES ('{R}', '{{v}}')"),
        ),
        (
            EntryEventKind::iter().map(EntryEventKind::as_str).collect(),
            format!(
                "INSERT INTO entry_events (entry_id, user_id, kind) VALUES ('{LE}', '{U}', '{{v}}')"
            ),
        ),
        (
            ImportSource::iter().map(ImportSource::as_str).collect(),
            "UPDATE imports SET source = '{v}'".into(),
        ),
        (
            ImportStatus::iter().map(ImportStatus::as_str).collect(),
            "UPDATE imports SET status = '{v}'".into(),
        ),
        (
            MatchMethod::iter().map(MatchMethod::as_str).collect(),
            "UPDATE import_items SET matched_by = '{v}'".into(),
        ),
        (
            ImportOutcome::iter().map(ImportOutcome::as_str).collect(),
            "UPDATE import_items SET outcome = '{v}'".into(),
        ),
        (
            JobType::iter().map(JobType::as_str).collect(),
            "UPDATE jobs SET job_type = '{v}'".into(),
        ),
        (
            JobStatus::iter().map(JobStatus::as_str).collect(),
            "UPDATE jobs SET status = '{v}'".into(),
        ),
        (
            ChannelType::iter().map(ChannelType::as_str).collect(),
            "UPDATE notification_batches SET channel = '{v}'".into(),
        ),
        (
            LinkState::iter().map(LinkState::as_str).collect(),
            "UPDATE beam_links SET state = '{v}', \
             ended_at = CASE WHEN '{v}' = 'ended' THEN now() END"
                .into(),
        ),
        (
            ChannelType::iter().map(ChannelType::as_str).collect(),
            "UPDATE notification_outbox SET channel = '{v}'".into(),
        ),
        (
            NotificationEventType::iter()
                .map(NotificationEventType::as_str)
                .collect(),
            "UPDATE notification_preferences SET event_type = '{v}'".into(),
        ),
        (
            NotificationEventType::iter()
                .map(NotificationEventType::as_str)
                .collect(),
            "UPDATE notification_outbox SET event_type = '{v}'".into(),
        ),
    ];

    for (values, template) in &cases {
        for v in values {
            let sql = template.replace("{v}", v);
            try_sql(db, &sql)
                .await
                .unwrap_or_else(|e| panic!("valid value rejected: {sql}: {e}"));
        }
        assert_rejected_by_check(db, &template.replace("{v}", "not-a-valid-value")).await;
    }

    // Constraints that are not a single enum but still guard user data.
    for sql in [
        "UPDATE library_entries SET score = 101",
        "UPDATE library_entries SET score = -1",
        "UPDATE watch_runs SET started_on = '2020-01-01'", // date without precision
        "UPDATE users SET settings = '{\"theme\": \"neon\"}'",
        "UPDATE users SET settings = '{\"score_format\": \"stars\"}'",
        "UPDATE users SET settings = '{\"title_language\": \"klingon\"}'",
        "UPDATE users SET settings = '{\"spoilers\": \"maybe\"}'",
        "UPDATE users SET settings = '[]'",
        "UPDATE list_items SET position = 'V0'",
        "UPDATE list_items SET position = ''",
        "UPDATE media SET refresh_failures = -1",
        "UPDATE users SET display_name = '  '",
        "UPDATE users SET matrix_id = 'ada@example.org'",
        // An alert is delivered by a batch, never on its own.
        "UPDATE notification_outbox SET delivered_at = now(), batch_id = NULL",
        "UPDATE imports SET findings = '{}', no_place_count = 0, unexpected_count = 0",
        "UPDATE imports SET findings = '[]', no_place_count = -1, unexpected_count = 0",
        "UPDATE imports SET findings = '[]'", // findings without their counts
        "UPDATE peer_nonces SET fingerprint = 'aa'",
        "UPDATE peer_status SET reachable = true", // without when it was checked
        "UPDATE peer_status SET last_error = 'x'", // without when it failed
        "UPDATE beam_links SET ended_at = now()",  // while it is active
        "UPDATE beam_pairings SET code_hash = 'a'",
        "UPDATE beam_pairings SET confirmation_hash = repeat('b', 64)", // without the account
        "UPDATE beam_pairings SET confirmed_at = now()",                // without a confirmation
    ] {
        assert_rejected_by_check(db, sql).await;
    }
}

/// No foreign key anywhere cascades a delete, and every one restricts.
#[tokio::test]
async fn no_foreign_key_cascades() {
    let t = test_db!();
    let rows =
        t.db.query_all_raw(Statement::from_string(
            DbBackend::Postgres,
            "SELECT conrelid::regclass::text AS tbl, conname, confdeltype::text AS del \
             FROM pg_constraint WHERE contype = 'f'",
        ))
        .await
        .unwrap();
    assert!(!rows.is_empty());
    for row in rows {
        let tbl: String = row.try_get("", "tbl").unwrap();
        let name: String = row.try_get("", "conname").unwrap();
        let del: String = row.try_get("", "del").unwrap();
        // 'r' = RESTRICT
        assert_eq!(del, "r", "{tbl}.{name} must be ON DELETE RESTRICT");
    }
}

/// Every table's primary key is a single `uuid` column.
#[tokio::test]
async fn every_primary_key_is_a_uuid() {
    let t = test_db!();
    let rows =
        t.db.query_all_raw(Statement::from_string(
            DbBackend::Postgres,
            "SELECT c.relname AS tbl, \
                    array_length(i.indkey, 1) AS cols, \
                    format_type(a.atttypid, a.atttypmod) AS typ \
             FROM pg_index i \
             JOIN pg_class c ON c.oid = i.indrelid \
             JOIN pg_namespace n ON n.oid = c.relnamespace \
             JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum = i.indkey[0] \
             WHERE i.indisprimary AND n.nspname = 'public' AND c.relname <> 'seaql_migrations'",
        ))
        .await
        .unwrap();
    assert!(rows.len() >= 20, "expected every table, got {}", rows.len());
    for row in rows {
        let tbl: String = row.try_get("", "tbl").unwrap();
        let cols: i32 = row.try_get("", "cols").unwrap();
        let typ: String = row.try_get("", "typ").unwrap();
        assert_eq!((cols, typ.as_str()), (1, "uuid"), "{tbl}");
    }
}

/// Plays may only be voided and restored; events never change; neither (nor
/// users, entries, runs, lists) can be deleted.
#[tokio::test]
async fn append_only_and_undeletable_tables() {
    let t = test_db!();
    let db = &t.db;
    seed(db).await;

    for sql in [
        "DELETE FROM plays".to_string(),
        "DELETE FROM entry_events".to_string(),
        "DELETE FROM users".to_string(),
        "DELETE FROM library_entries".to_string(),
        "DELETE FROM watch_runs".to_string(),
        "DELETE FROM lists".to_string(),
        "UPDATE entry_events SET kind = 'entry_updated'".to_string(),
        "UPDATE entry_events SET after = '{}'".to_string(),
        "UPDATE plays SET watched_at = now()".to_string(),
        "UPDATE plays SET episode_id = NULL".to_string(),
        format!("UPDATE plays SET run_id = run_id, source = 'bulk' WHERE id = '{P}'"),
    ] {
        let err = try_sql(db, &sql)
            .await
            .expect_err(&format!("must be refused: {sql}"));
        assert!(
            err.contains("cannot be deleted")
                || err.contains("immutable")
                || err.contains("append-only"),
            "`{sql}` refused for the wrong reason: {err}"
        );
    }

    // A play can be voided, and restored, but a void's time is kept.
    try_sql(db, "UPDATE plays SET voided_at = now()")
        .await
        .expect("a play can be voided");
    db.execute_unprepared("UPDATE plays SET voided_at = '2026-01-01T00:00:00Z'")
        .await
        .unwrap();
    let err = try_sql(db, "UPDATE plays SET voided_at = '2026-02-01T00:00:00Z'")
        .await
        .expect_err("rewriting a void's time is refused");
    assert!(err.contains("never rewritten"), "{err}");
    try_sql(db, "UPDATE plays SET voided_at = voided_at")
        .await
        .expect("an unchanged void is no change");
    db.execute_unprepared("UPDATE plays SET voided_at = NULL")
        .await
        .expect("a voided play can be restored");
    try_sql(db, "UPDATE plays SET voided_at = now()")
        .await
        .expect("a restored play can be voided again");
}

/// `updated_at` is maintained by the database on every update.
#[tokio::test]
async fn updated_at_is_maintained_by_trigger() {
    let t = test_db!();
    let db = &t.db;
    seed(db).await;
    db.execute_unprepared(&format!(
        "UPDATE library_entries SET updated_at = '2000-01-01' WHERE id = '{LE}'; \
         UPDATE library_entries SET notes = 'n' WHERE id = '{LE}';"
    ))
    .await
    .unwrap();
    let row = db
        .query_one_raw(Statement::from_string(
            DbBackend::Postgres,
            format!("SELECT updated_at > now() - interval '1 minute' AS fresh FROM library_entries WHERE id = '{LE}'"),
        ))
        .await
        .unwrap()
        .unwrap();
    assert!(row.try_get::<bool>("", "fresh").unwrap());
}

/// The upgrade that takes notification channels from users deletes them with
/// their secrets, and keeps what each user had chosen to hear about.
#[tokio::test]
async fn the_upgrade_turns_channels_into_switches_and_deletes_them() {
    let t = test_db!();
    let db = &t.db;
    migration::Migrator::down(db, Some(6)).await.expect("down");
    db.execute_unprepared(&format!(
        r#"
        INSERT INTO users (id, oidc_issuer, oidc_subject, display_name, email)
            VALUES ('{U}', 'iss', 'sub', 'u', 'u@example.test');
        INSERT INTO notification_channels (id, user_id, channel_type, name, enabled, config) VALUES
            ('{L}', '{U}', 'webhook', 'on', true, '{{"url": "https://x.example/s3cr3t"}}'),
            ('{T}', '{U}', 'apprise', 'off', false, '{{}}');
        INSERT INTO notification_subscriptions (user_id, channel_id, event_type, enabled) VALUES
            ('{U}', '{L}', 'new_episode', true),
            ('{U}', '{T}', 'import_completed', true);
        INSERT INTO jobs (job_type) VALUES ('notification'), ('import');
        "#
    ))
    .await
    .expect("rows of the release before");
    migration::Migrator::up(db, None).await.expect("up");
    let rows = db
        .query_all_raw(Statement::from_string(
            DbBackend::Postgres,
            "SELECT event_type, enabled, \
                 (SELECT string_agg(job_type, ',') FROM jobs) AS jobs, \
                 (SELECT email_verified FROM users) AS verified \
             FROM notification_preferences",
        ))
        .await
        .unwrap();
    let [row] = rows.as_slice() else {
        panic!("one switch: {rows:?}");
    };
    assert_eq!(
        row.try_get::<String>("", "event_type").unwrap(),
        "new_episode"
    );
    assert!(row.try_get::<bool>("", "enabled").unwrap());
    assert_eq!(row.try_get::<String>("", "jobs").unwrap(), "import");
    // Nobody vouched for the address in this database yet.
    assert!(!row.try_get::<bool>("", "verified").unwrap());
}

/// Going back past the MyDramaList source keeps its imports on record as TMDB
/// ones, and fails those nobody adopted.
#[tokio::test]
async fn going_back_relabels_mydramalist_imports_and_fails_open_ones() {
    let t = test_db!();
    let db = &t.db;
    db.execute_unprepared(&format!(
        r#"
        INSERT INTO users (id, oidc_issuer, oidc_subject, display_name)
            VALUES ('{U}', 'iss', 'sub', 'u');
        INSERT INTO imports (id, user_id, source, status, original_size) VALUES
            (uuidv7(), '{U}', 'mdl_paste', 'pending', 1),
            (uuidv7(), '{U}', 'mdl_paste', 'running', 1),
            (uuidv7(), '{U}', 'mdl_paste', 'planned', 1),
            (uuidv7(), '{U}', 'mdl_paste', 'adopted', 1),
            (uuidv7(), '{U}', 'mdl_paste', 'discarded', 1),
            (uuidv7(), '{U}', 'mal_xml', 'planned', 1);
        "#
    ))
    .await
    .expect("imports of every kind");
    migration::Migrator::down(db, Some(4)).await.expect("down");
    let row = db
        .query_one_raw(Statement::from_string(
            DbBackend::Postgres,
            "SELECT string_agg(concat_ws(' ', source, status, error), '; ' ORDER BY id) AS said \
             FROM imports",
        ))
        .await
        .unwrap()
        .unwrap();
    let failed = "tmdb_json failed a MyDramaList list cannot be read";
    assert_eq!(
        row.try_get::<String>("", "said").unwrap(),
        format!(
            "{failed}; {failed}; {failed}; tmdb_json adopted; tmdb_json discarded; mal_xml planned"
        )
    );
    migration::Migrator::up(db, None).await.expect("up");
}

/// The migrations apply to an empty database (the harness does that) and
/// `down` removes every object they created; they then re-apply cleanly.
#[tokio::test]
async fn migration_down_drops_everything_and_reapplies() {
    let t = test_db!();
    let db = &t.db;
    migration::Migrator::down(db, None).await.expect("down");
    let row = db
        .query_one_raw(Statement::from_string(
            DbBackend::Postgres,
            "SELECT \
               (SELECT count(*) FROM information_schema.tables \
                  WHERE table_schema = 'public' AND table_name <> 'seaql_migrations') AS tables, \
               (SELECT count(*) FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace \
                  WHERE n.nspname = 'public' AND p.proname LIKE 'stacks_%') AS functions",
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        row.try_get::<i64>("", "tables").unwrap(),
        0,
        "tables left behind"
    );
    assert_eq!(
        row.try_get::<i64>("", "functions").unwrap(),
        0,
        "functions left behind"
    );
    migration::Migrator::up(db, None).await.expect("re-apply");
    seed(db).await;
}

/// The upgrade that removes API tokens deletes the ones users had, and
/// leaves their sessions alone.
#[tokio::test]
async fn the_upgrade_deletes_api_tokens_and_keeps_sessions() {
    let t = test_db!();
    let db = &t.db;
    migration::Migrator::down(db, Some(3)).await.expect("down");
    db.execute_unprepared(&format!(
        r#"
        INSERT INTO users (id, oidc_issuer, oidc_subject, display_name)
            VALUES ('{U}', 'iss', 'sub', 'u');
        INSERT INTO sessions (user_id, token_hash, expires_at)
            VALUES ('{U}', repeat('a', 64), now() + interval '1 day');
        INSERT INTO api_tokens (user_id, name, token_prefix, lookup_hash, scopes)
            VALUES ('{U}', 't', 'stk_abcd', repeat('b', 64), ARRAY['read']);
        "#
    ))
    .await
    .expect("rows of the release before");
    migration::Migrator::up(db, None).await.expect("up");
    let row = db
        .query_one_raw(Statement::from_string(
            DbBackend::Postgres,
            "SELECT to_regclass('api_tokens') IS NULL AS gone, \
                 (SELECT count(*) FROM sessions) AS sessions",
        ))
        .await
        .unwrap()
        .unwrap();
    assert!(row.try_get::<bool>("", "gone").unwrap());
    assert_eq!(row.try_get::<i64>("", "sessions").unwrap(), 1);
}
