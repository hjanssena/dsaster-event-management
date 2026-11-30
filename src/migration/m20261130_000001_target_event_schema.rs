use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

const UP_SQL: &str = r#"
DROP TABLE IF EXISTS event_seats;
DROP TABLE IF EXISTS event_media;
DROP TABLE IF EXISTS event_sales;
DROP TABLE IF EXISTS event_schedules;
DROP TABLE IF EXISTS event_pricing_tiers;
DROP TABLE IF EXISTS events;
DROP TABLE IF EXISTS partners;

CREATE TABLE events (
    id UUID PRIMARY KEY,
    organizer_id UUID NOT NULL,
    venue_id UUID NULL,
    venue_map_version INTEGER NULL CHECK (venue_map_version IS NULL OR venue_map_version >= 1),
    name VARCHAR(200) NOT NULL CHECK (btrim(name) <> ''),
    artist VARCHAR(200) NULL CHECK (artist IS NULL OR btrim(artist) <> ''),
    tour VARCHAR(200) NULL CHECK (tour IS NULL OR btrim(tour) <> ''),
    support_acts TEXT[] NOT NULL DEFAULT '{}' CHECK (cardinality(support_acts) <= 20),
    description TEXT NULL CHECK (description IS NULL OR char_length(description) <= 5000),
    poster_url VARCHAR(2048) NULL CHECK (poster_url IS NULL OR poster_url LIKE 'https://%'),
    event_starts_at TIMESTAMPTZ NULL,
    doors_open_at TIMESTAMPTZ NULL,
    sale_starts_at TIMESTAMPTZ NULL,
    sale_ends_at TIMESTAMPTZ NULL,
    status VARCHAR(20) NOT NULL DEFAULT 'Draft' CHECK (status IN ('Draft', 'Scheduled')),
    version INTEGER NOT NULL DEFAULT 1 CHECK (version >= 1),
    published_at TIMESTAMPTZ NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT chk_events_venue_pair
        CHECK ((venue_id IS NULL) = (venue_map_version IS NULL)),
    CONSTRAINT chk_events_doors_order
        CHECK (doors_open_at IS NULL OR event_starts_at IS NULL OR doors_open_at <= event_starts_at),
    CONSTRAINT chk_events_sales_window_pair
        CHECK (
            (sale_starts_at IS NULL AND sale_ends_at IS NULL)
            OR (sale_starts_at IS NOT NULL AND sale_ends_at IS NOT NULL AND sale_starts_at < sale_ends_at)
        ),
    CONSTRAINT chk_events_sales_before_show
        CHECK (sale_ends_at IS NULL OR event_starts_at IS NULL OR sale_ends_at <= event_starts_at),
    CONSTRAINT chk_events_scheduled_completeness
        CHECK (
            status <> 'Scheduled' OR (
                artist IS NOT NULL
                AND venue_id IS NOT NULL
                AND venue_map_version IS NOT NULL
                AND event_starts_at IS NOT NULL
                AND sale_starts_at IS NOT NULL
                AND sale_ends_at IS NOT NULL
            )
        ),
    CONSTRAINT chk_events_published_only_when_scheduled
        CHECK (published_at IS NULL OR status = 'Scheduled')
);

CREATE INDEX idx_events_public_listing
    ON events (event_starts_at ASC, id ASC)
    WHERE published_at IS NOT NULL;

CREATE INDEX idx_events_organizer
    ON events (organizer_id, updated_at DESC, id DESC);

CREATE INDEX idx_events_venue
    ON events (venue_id)
    WHERE venue_id IS NOT NULL;

CREATE INDEX idx_events_pending_publish
    ON events (sale_starts_at ASC, id ASC)
    WHERE status = 'Scheduled' AND published_at IS NULL;

CREATE TABLE event_pricing_tiers (
    id UUID PRIMARY KEY,
    event_id UUID NOT NULL REFERENCES events(id) ON DELETE CASCADE,
    venue_zone_id VARCHAR(64) NOT NULL CHECK (venue_zone_id ~ '^[A-Za-z0-9_-]{1,64}$'),
    name VARCHAR(255) NOT NULL,
    price BIGINT NULL CHECK (price IS NULL OR price > 0),
    currency VARCHAR(3) NOT NULL DEFAULT 'USD' CHECK (currency = 'USD'),
    deleted_at TIMESTAMPTZ NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX uq_event_pricing_tiers_active_zone
    ON event_pricing_tiers (event_id, venue_zone_id)
    WHERE deleted_at IS NULL;

CREATE TABLE outbox (
    id BIGSERIAL PRIMARY KEY,
    event_id UUID NOT NULL REFERENCES events(id) ON DELETE RESTRICT,
    type VARCHAR(32) NOT NULL CHECK (type IN ('EventPublished', 'EventUpdated')),
    version INTEGER NOT NULL CHECK (version >= 1),
    payload JSONB NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    sent_at TIMESTAMPTZ NULL
);

CREATE INDEX idx_outbox_unsent
    ON outbox (id ASC)
    WHERE sent_at IS NULL;

CREATE INDEX idx_outbox_event_id
    ON outbox (event_id);

CREATE TABLE idempotency_keys (
    organizer_id UUID NOT NULL,
    key UUID NOT NULL,
    request_hash VARCHAR(64) NOT NULL,
    response_status SMALLINT NULL,
    response_body JSONB NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (organizer_id, key)
);

CREATE INDEX idx_idempotency_keys_created_at
    ON idempotency_keys (created_at ASC);
"#;

const DOWN_SQL: &str = r#"
DROP TABLE IF EXISTS idempotency_keys;
DROP TABLE IF EXISTS outbox;
DROP TABLE IF EXISTS event_pricing_tiers;
DROP TABLE IF EXISTS events;

CREATE TABLE partners (
    id UUID PRIMARY KEY,
    username VARCHAR(255) NOT NULL UNIQUE,
    role VARCHAR(20) NOT NULL,
    created_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);

CREATE TABLE events (
    id UUID PRIMARY KEY,
    organizer_id UUID NOT NULL,
    venue_id UUID NOT NULL,
    name VARCHAR(255) NOT NULL,
    description TEXT NULL,
    event_type VARCHAR(50) NOT NULL,
    age_policy VARCHAR(50) NOT NULL,
    status VARCHAR(50) NOT NULL,
    terms TEXT NULL,
    artist VARCHAR(255) NULL,
    created_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);

CREATE TABLE event_schedules (
    id UUID PRIMARY KEY,
    event_id UUID NOT NULL,
    starts_at TIMESTAMPTZ NOT NULL,
    ends_at TIMESTAMPTZ NULL,
    created_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    CONSTRAINT fk_event_schedules_event_id
        FOREIGN KEY (event_id) REFERENCES events(id)
        ON DELETE CASCADE ON UPDATE CASCADE
);

CREATE TABLE event_pricing_tiers (
    id UUID PRIMARY KEY,
    event_id UUID NOT NULL,
    name VARCHAR(100) NOT NULL,
    description TEXT NULL,
    price DECIMAL(12, 2) NOT NULL,
    currency VARCHAR(10) NOT NULL,
    created_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    CONSTRAINT fk_event_pricing_tiers_event_id
        FOREIGN KEY (event_id) REFERENCES events(id)
        ON DELETE CASCADE ON UPDATE CASCADE
);

CREATE TABLE event_sales (
    id UUID PRIMARY KEY,
    event_id UUID NOT NULL,
    starts_at TIMESTAMPTZ NOT NULL,
    ends_at TIMESTAMPTZ NULL,
    created_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    CONSTRAINT fk_event_sales_event_id
        FOREIGN KEY (event_id) REFERENCES events(id)
        ON DELETE CASCADE ON UPDATE CASCADE
);

CREATE TABLE event_media (
    id UUID PRIMARY KEY,
    event_id UUID NOT NULL,
    media_type VARCHAR(50) NOT NULL,
    url VARCHAR(1024) NOT NULL,
    created_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    CONSTRAINT fk_event_media_event_id
        FOREIGN KEY (event_id) REFERENCES events(id)
        ON DELETE CASCADE ON UPDATE CASCADE
);

CREATE TABLE event_seats (
    id UUID PRIMARY KEY,
    event_id UUID NOT NULL,
    venue_seat_id UUID NOT NULL,
    pricing_tier_id UUID NOT NULL,
    created_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    CONSTRAINT fk_event_seats_event_id
        FOREIGN KEY (event_id) REFERENCES events(id)
        ON DELETE CASCADE ON UPDATE CASCADE,
    CONSTRAINT fk_event_seats_pricing_tier_id
        FOREIGN KEY (pricing_tier_id) REFERENCES event_pricing_tiers(id)
        ON DELETE CASCADE ON UPDATE CASCADE
);
"#;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.get_connection().execute_unprepared(UP_SQL).await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(DOWN_SQL)
            .await?;
        Ok(())
    }
}
