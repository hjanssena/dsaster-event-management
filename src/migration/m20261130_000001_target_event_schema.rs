//! Replaces the initial schema with the target data model
//! (docs/architecture/data-model.md). No environment holds live data, so the
//! legacy tables are dropped, not converted.
//!
//! The SQL mirrors the data model's table specifications, constraint names and
//! index names, so the two can be compared line by line.

use sea_orm_migration::prelude::*;

use super::m20260101_000001_create_initial_tables;

#[derive(DeriveMigrationName)]
pub struct Migration;

const DROP_LEGACY: &str = r#"
DROP TABLE IF EXISTS event_seats CASCADE;
DROP TABLE IF EXISTS event_media CASCADE;
DROP TABLE IF EXISTS event_sales CASCADE;
DROP TABLE IF EXISTS event_schedules CASCADE;
DROP TABLE IF EXISTS event_pricing_tiers CASCADE;
DROP TABLE IF EXISTS events CASCADE;
DROP TABLE IF EXISTS partners CASCADE;
"#;

const CREATE_TARGET: &str = r#"
CREATE TABLE events (
    id                UUID PRIMARY KEY,
    organizer_id      UUID NOT NULL,
    venue_id          UUID NULL,
    venue_map_version INTEGER NULL
        CONSTRAINT chk_events_venue_map_version CHECK (venue_map_version IS NULL OR venue_map_version >= 1),
    name              VARCHAR(200) NOT NULL
        CONSTRAINT chk_events_name CHECK (btrim(name) <> ''),
    artist            VARCHAR(200) NULL
        CONSTRAINT chk_events_artist CHECK (artist IS NULL OR btrim(artist) <> ''),
    tour              VARCHAR(200) NULL
        CONSTRAINT chk_events_tour CHECK (tour IS NULL OR btrim(tour) <> ''),
    support_acts      TEXT[] NOT NULL DEFAULT '{}'
        CONSTRAINT chk_events_support_acts CHECK (cardinality(support_acts) <= 20),
    description       TEXT NULL
        CONSTRAINT chk_events_description CHECK (description IS NULL OR char_length(description) <= 5000),
    poster_url        VARCHAR(2048) NULL
        CONSTRAINT chk_events_poster_url CHECK (poster_url IS NULL OR poster_url LIKE 'https://%'),
    event_starts_at   TIMESTAMPTZ NULL,
    doors_open_at     TIMESTAMPTZ NULL,
    sale_starts_at    TIMESTAMPTZ NULL,
    sale_ends_at      TIMESTAMPTZ NULL,
    status            VARCHAR(20) NOT NULL DEFAULT 'Draft'
        CONSTRAINT chk_events_status CHECK (status IN ('Draft', 'Scheduled')),
    version           INTEGER NOT NULL DEFAULT 1
        CONSTRAINT chk_events_version CHECK (version >= 1),
    published_at      TIMESTAMPTZ NULL,
    created_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at        TIMESTAMPTZ NOT NULL DEFAULT now(),

    CONSTRAINT chk_events_venue_pair
        CHECK ((venue_id IS NULL) = (venue_map_version IS NULL)),
    CONSTRAINT chk_events_doors_order
        CHECK (doors_open_at IS NULL OR event_starts_at IS NULL OR doors_open_at <= event_starts_at),
    CONSTRAINT chk_events_sales_window_pair
        CHECK ((sale_starts_at IS NULL AND sale_ends_at IS NULL)
            OR (sale_starts_at IS NOT NULL AND sale_ends_at IS NOT NULL AND sale_starts_at < sale_ends_at)),
    CONSTRAINT chk_events_sales_before_show
        CHECK (sale_ends_at IS NULL OR event_starts_at IS NULL OR sale_ends_at <= event_starts_at),
    CONSTRAINT chk_events_scheduled_completeness
        CHECK (status <> 'Scheduled' OR (
            artist IS NOT NULL
            AND venue_id IS NOT NULL
            AND venue_map_version IS NOT NULL
            AND event_starts_at IS NOT NULL
            AND sale_starts_at IS NOT NULL
            AND sale_ends_at IS NOT NULL
        )),
    CONSTRAINT chk_events_published_only_when_scheduled
        CHECK (published_at IS NULL OR status = 'Scheduled')
);

CREATE INDEX idx_events_public_listing ON events (event_starts_at ASC, id ASC) WHERE published_at IS NOT NULL;
CREATE INDEX idx_events_organizer ON events (organizer_id, updated_at DESC, id DESC);
CREATE INDEX idx_events_venue ON events (venue_id) WHERE venue_id IS NOT NULL;
CREATE INDEX idx_events_pending_publish ON events (sale_starts_at ASC, id ASC)
    WHERE status = 'Scheduled' AND published_at IS NULL;

CREATE TABLE event_pricing_tiers (
    id            UUID PRIMARY KEY,
    event_id      UUID NOT NULL REFERENCES events (id) ON DELETE CASCADE,
    venue_zone_id VARCHAR(64) NOT NULL
        CONSTRAINT chk_event_pricing_tiers_venue_zone_id CHECK (venue_zone_id ~ '^[A-Za-z0-9_-]{1,64}$'),
    name          VARCHAR(255) NOT NULL,
    price         BIGINT NULL
        CONSTRAINT chk_event_pricing_tiers_price CHECK (price IS NULL OR price > 0),
    currency      VARCHAR(3) NOT NULL DEFAULT 'USD'
        CONSTRAINT chk_event_pricing_tiers_currency CHECK (currency = 'USD'),
    deleted_at    TIMESTAMPTZ NULL,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX uq_event_pricing_tiers_active_zone
    ON event_pricing_tiers (event_id, venue_zone_id) WHERE deleted_at IS NULL;

CREATE TABLE outbox (
    id         BIGSERIAL PRIMARY KEY,
    event_id   UUID NOT NULL REFERENCES events (id) ON DELETE RESTRICT,
    type       VARCHAR(32) NOT NULL
        CONSTRAINT chk_outbox_type CHECK (type IN ('EventPublished', 'EventUpdated')),
    version    INTEGER NOT NULL
        CONSTRAINT chk_outbox_version CHECK (version >= 1),
    payload    JSONB NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    sent_at    TIMESTAMPTZ NULL
);

CREATE INDEX idx_outbox_unsent ON outbox (id ASC) WHERE sent_at IS NULL;
CREATE INDEX idx_outbox_event_id ON outbox (event_id);

CREATE TABLE idempotency_keys (
    organizer_id    UUID NOT NULL,
    key             UUID NOT NULL,
    request_hash    VARCHAR(64) NOT NULL,
    response_status SMALLINT NULL,
    response_body   JSONB NULL,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (organizer_id, key)
);

CREATE INDEX idx_idempotency_keys_created_at ON idempotency_keys (created_at ASC);
"#;

const DROP_TARGET: &str = r#"
DROP TABLE IF EXISTS idempotency_keys;
DROP TABLE IF EXISTS outbox;
DROP TABLE IF EXISTS event_pricing_tiers;
DROP TABLE IF EXISTS events;
"#;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        db.execute_unprepared(DROP_LEGACY).await?;
        db.execute_unprepared(CREATE_TARGET).await?;
        Ok(())
    }

    /// Restores the state after `m20261129_000001`: the initial tables, empty and
    /// without the organizer foreign key.
    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(DROP_TARGET)
            .await?;
        m20260101_000001_create_initial_tables::Migration
            .up(manager)
            .await?;
        manager
            .get_connection()
            .execute_unprepared(
                "ALTER TABLE events DROP CONSTRAINT IF EXISTS fk_events_organizer_id",
            )
            .await?;
        Ok(())
    }
}
