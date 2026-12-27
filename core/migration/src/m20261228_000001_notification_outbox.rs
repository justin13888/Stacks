//! Notifications go only through what the administrator configured (#180).
//!
//! The webhook and Apprise channels users made are deleted with the secrets
//! in them. In their place:
//!
//! - `notification_preferences`: a switch per user and event. An event a user
//!   had routed to a channel that was on starts switched on;
//! - `notification_outbox`: every alert owed, one row per user, channel and
//!   event under a unique key. A row stays after it is delivered: it is what
//!   stops the same event being queued again;
//! - `notification_batches`: the message that carries one or more alerts to
//!   one user on one channel, its text fixed before the first attempt. Its id
//!   is the Matrix transaction id and the email's `Message-ID`;
//! - `matrix_rooms`: the direct room the bot opened for a user. A row's id is
//!   the room's alias, so opening it again finds the room already made.
//!
//! `users` gains what the identity provider vouched for at the last sign-in:
//! whether the email address is verified, and the Matrix user id.
//!
//! Queued `notification` jobs are deleted with the job type: they carry
//! deliveries to the channels that no longer exist.

use sea_orm_migration::prelude::*;

pub struct Migration;

impl MigrationName for Migration {
    fn name(&self) -> &str {
        "m20261228_000001_notification_outbox"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.get_connection().execute_unprepared(UP).await?;
        Ok(())
    }

    /// Restores the tables, not what was in them.
    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.get_connection().execute_unprepared(DOWN).await?;
        Ok(())
    }
}

const UP: &str = r#"
ALTER TABLE users
    ADD COLUMN email_verified boolean NOT NULL DEFAULT false,
    ADD COLUMN matrix_id text
        CONSTRAINT users_matrix_id_shape CHECK (matrix_id ~ '^@[^:]+:.+$' AND octet_length(matrix_id) <= 255);

CREATE TABLE notification_preferences (
    id          uuid PRIMARY KEY DEFAULT uuidv7(),
    user_id     uuid NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    event_type  text NOT NULL CHECK (event_type IN ('new_episode', 'import_completed')),
    enabled     boolean NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT notification_preferences_key UNIQUE (user_id, event_type)
);

INSERT INTO notification_preferences (user_id, event_type, enabled)
SELECT DISTINCT s.user_id, s.event_type, true
FROM notification_subscriptions s
JOIN notification_channels c ON c.id = s.channel_id
WHERE s.enabled AND c.enabled;

DROP TABLE notification_subscriptions;
DROP TABLE notification_channels;

DELETE FROM jobs WHERE job_type = 'notification';
ALTER TABLE jobs DROP CONSTRAINT jobs_job_type_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_job_type_check
    CHECK (job_type IN ('import', 'metadata_refresh'));

CREATE TABLE notification_batches (
    id               uuid PRIMARY KEY DEFAULT uuidv7(),
    user_id          uuid NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    channel          text NOT NULL CHECK (channel IN ('matrix', 'email')),
    title            text NOT NULL,
    body             text NOT NULL,
    attempts         integer NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    next_attempt_at  timestamptz NOT NULL,
    last_error       text,
    last_failed_at   timestamptz,
    delivered_at     timestamptz,
    created_at       timestamptz NOT NULL DEFAULT now(),
    updated_at       timestamptz NOT NULL DEFAULT now()
);
-- A user has at most one message on its way per channel; what comes in
-- meanwhile waits for the next one.
CREATE UNIQUE INDEX notification_batches_open_key ON notification_batches (user_id, channel)
    WHERE delivered_at IS NULL;

CREATE TABLE notification_outbox (
    id            uuid PRIMARY KEY DEFAULT uuidv7(),
    user_id       uuid NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    channel       text NOT NULL CHECK (channel IN ('matrix', 'email')),
    event_type    text NOT NULL CHECK (event_type IN ('new_episode', 'import_completed')),
    event_key     text NOT NULL CHECK (length(event_key) > 0),
    title         text NOT NULL,
    body          text NOT NULL,
    batch_id      uuid REFERENCES notification_batches (id) ON DELETE RESTRICT,
    delivered_at  timestamptz,
    created_at    timestamptz NOT NULL DEFAULT now(),
    updated_at    timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT notification_outbox_key UNIQUE (user_id, channel, event_type, event_key),
    CONSTRAINT notification_outbox_delivered_in_batch CHECK (delivered_at IS NULL OR batch_id IS NOT NULL)
);
CREATE INDEX notification_outbox_waiting_idx ON notification_outbox (channel, created_at)
    WHERE delivered_at IS NULL;
CREATE INDEX notification_outbox_batch_id_idx ON notification_outbox (batch_id);

CREATE TABLE matrix_rooms (
    id          uuid PRIMARY KEY DEFAULT uuidv7(),
    user_id     uuid NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    bot_id      text NOT NULL,
    matrix_id   text NOT NULL,
    room_id     text,
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT matrix_rooms_key UNIQUE (user_id, bot_id, matrix_id)
);

CREATE TRIGGER notification_preferences_set_updated_at BEFORE UPDATE ON notification_preferences
    FOR EACH ROW EXECUTE FUNCTION stacks_set_updated_at();
CREATE TRIGGER notification_batches_set_updated_at BEFORE UPDATE ON notification_batches
    FOR EACH ROW EXECUTE FUNCTION stacks_set_updated_at();
CREATE TRIGGER notification_outbox_set_updated_at BEFORE UPDATE ON notification_outbox
    FOR EACH ROW EXECUTE FUNCTION stacks_set_updated_at();
CREATE TRIGGER matrix_rooms_set_updated_at BEFORE UPDATE ON matrix_rooms
    FOR EACH ROW EXECUTE FUNCTION stacks_set_updated_at();
"#;

const DOWN: &str = r#"
DROP TABLE matrix_rooms;
DROP TABLE notification_outbox;
DROP TABLE notification_batches;
DROP TABLE notification_preferences;

ALTER TABLE jobs DROP CONSTRAINT jobs_job_type_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_job_type_check
    CHECK (job_type IN ('import', 'notification', 'metadata_refresh'));

CREATE TABLE notification_channels (
    id            uuid PRIMARY KEY DEFAULT uuidv7(),
    user_id       uuid NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    channel_type  text NOT NULL CHECK (channel_type IN ('webhook', 'apprise')),
    name          text NOT NULL CHECK (length(btrim(name)) > 0),
    config        jsonb NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(config) = 'object'),
    enabled       boolean NOT NULL DEFAULT true,
    created_at    timestamptz NOT NULL DEFAULT now(),
    updated_at    timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX notification_channels_user_id_idx ON notification_channels (user_id);

CREATE TABLE notification_subscriptions (
    id          uuid PRIMARY KEY DEFAULT uuidv7(),
    user_id     uuid NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    channel_id  uuid NOT NULL REFERENCES notification_channels (id) ON DELETE RESTRICT,
    event_type  text NOT NULL CHECK (event_type IN ('new_episode', 'import_completed')),
    enabled     boolean NOT NULL DEFAULT true,
    config      jsonb CHECK (config IS NULL OR jsonb_typeof(config) = 'object'),
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT notification_subscriptions_key UNIQUE (user_id, event_type, channel_id)
);
CREATE TRIGGER notification_channels_set_updated_at BEFORE UPDATE ON notification_channels
    FOR EACH ROW EXECUTE FUNCTION stacks_set_updated_at();
CREATE TRIGGER notification_subscriptions_set_updated_at BEFORE UPDATE ON notification_subscriptions
    FOR EACH ROW EXECUTE FUNCTION stacks_set_updated_at();

ALTER TABLE users DROP COLUMN matrix_id, DROP COLUMN email_verified;
"#;
