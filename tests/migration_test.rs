mod common;

use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement};
use uuid::Uuid;

use eventManagement_api::migration::{Migrator, MigratorTrait};

async fn table_exists(conn: &DatabaseConnection, name: &str) -> bool {
    conn.query_one(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT 1 AS found FROM information_schema.tables \
         WHERE table_schema = 'public' AND table_name = $1",
        [name.into()],
    ))
    .await
    .unwrap()
    .is_some()
}

async fn index_exists(conn: &DatabaseConnection, name: &str) -> bool {
    conn.query_one(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT 1 AS found FROM pg_indexes WHERE schemaname = 'public' AND indexname = $1",
        [name.into()],
    ))
    .await
    .unwrap()
    .is_some()
}

async fn constraint_exists(conn: &DatabaseConnection, name: &str) -> bool {
    conn.query_one(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT 1 AS found FROM pg_constraint WHERE conname = $1",
        [name.into()],
    ))
    .await
    .unwrap()
    .is_some()
}

#[tokio::test]
async fn legacy_tables_are_dropped_and_target_tables_and_indexes_exist() {
    let db = common::db::TestDb::new().await;

    for legacy in [
        "partners",
        "event_schedules",
        "event_sales",
        "event_media",
        "event_seats",
    ] {
        assert!(
            !table_exists(&db.conn, legacy).await,
            "{legacy} must not exist"
        );
    }

    for target in [
        "events",
        "event_pricing_tiers",
        "outbox",
        "idempotency_keys",
    ] {
        assert!(table_exists(&db.conn, target).await, "{target} must exist");
    }

    for index in [
        "idx_events_public_listing",
        "idx_events_organizer",
        "idx_events_venue",
        "idx_events_pending_publish",
        "uq_event_pricing_tiers_active_zone",
        "idx_outbox_unsent",
        "idx_outbox_event_id",
        "idx_idempotency_keys_created_at",
    ] {
        assert!(index_exists(&db.conn, index).await, "{index} must exist");
    }

    for constraint in [
        "chk_events_venue_pair",
        "chk_events_doors_order",
        "chk_events_sales_window_pair",
        "chk_events_sales_before_show",
        "chk_events_scheduled_completeness",
        "chk_events_published_only_when_scheduled",
    ] {
        assert!(
            constraint_exists(&db.conn, constraint).await,
            "{constraint} must exist"
        );
    }
}

#[tokio::test]
async fn target_migration_rolls_back_and_reapplies_cleanly() {
    let db = common::db::TestDb::new().await;

    Migrator::down(&db.conn, Some(1)).await.unwrap();
    assert!(table_exists(&db.conn, "partners").await);
    assert!(table_exists(&db.conn, "event_schedules").await);
    assert!(!table_exists(&db.conn, "outbox").await);
    assert!(!table_exists(&db.conn, "idempotency_keys").await);

    Migrator::down(&db.conn, None).await.unwrap();
    assert!(!table_exists(&db.conn, "events").await);
    assert!(!table_exists(&db.conn, "partners").await);

    Migrator::up(&db.conn, None).await.unwrap();
    assert!(table_exists(&db.conn, "events").await);
    assert!(table_exists(&db.conn, "outbox").await);
    assert!(table_exists(&db.conn, "idempotency_keys").await);
    assert!(!table_exists(&db.conn, "partners").await);
}

#[tokio::test]
async fn events_check_constraints_reject_invalid_rows() {
    let db = common::db::TestDb::new().await;
    let org = Uuid::new_v4();
    let venue = Uuid::new_v4();

    let invalid_statements = [
        (
            "blank name",
            format!(
                "INSERT INTO events (id, organizer_id, name) VALUES ('{}', '{org}', '   ')",
                Uuid::new_v4()
            ),
        ),
        (
            "venue_id without venue_map_version",
            format!(
                "INSERT INTO events (id, organizer_id, venue_id, name) \
                 VALUES ('{}', '{org}', '{venue}', 'Show')",
                Uuid::new_v4()
            ),
        ),
        (
            "venue_map_version without venue_id",
            format!(
                "INSERT INTO events (id, organizer_id, venue_map_version, name) \
                 VALUES ('{}', '{org}', 1, 'Show')",
                Uuid::new_v4()
            ),
        ),
        (
            "venue_map_version < 1",
            format!(
                "INSERT INTO events (id, organizer_id, venue_id, venue_map_version, name) \
                 VALUES ('{}', '{org}', '{venue}', 0, 'Show')",
                Uuid::new_v4()
            ),
        ),
        (
            "doors_open_at after event_starts_at",
            format!(
                "INSERT INTO events (id, organizer_id, name, event_starts_at, doors_open_at) \
                 VALUES ('{}', '{org}', 'Show', '2099-06-10T20:00:00Z', '2099-06-10T21:00:00Z')",
                Uuid::new_v4()
            ),
        ),
        (
            "sale_starts_at without sale_ends_at",
            format!(
                "INSERT INTO events (id, organizer_id, name, sale_starts_at) \
                 VALUES ('{}', '{org}', 'Show', '2099-06-01T10:00:00Z')",
                Uuid::new_v4()
            ),
        ),
        (
            "sale_ends_at not after sale_starts_at",
            format!(
                "INSERT INTO events (id, organizer_id, name, sale_starts_at, sale_ends_at) \
                 VALUES ('{}', '{org}', 'Show', '2099-06-05T10:00:00Z', '2099-06-05T10:00:00Z')",
                Uuid::new_v4()
            ),
        ),
        (
            "sale_ends_at after event_starts_at",
            format!(
                "INSERT INTO events (id, organizer_id, name, event_starts_at, sale_starts_at, sale_ends_at) \
                 VALUES ('{}', '{org}', 'Show', '2099-06-10T20:00:00Z', '2099-06-01T10:00:00Z', '2099-06-11T00:00:00Z')",
                Uuid::new_v4()
            ),
        ),
        (
            "scheduled event missing required fields",
            format!(
                "INSERT INTO events (id, organizer_id, name, status) \
                 VALUES ('{}', '{org}', 'Show', 'Scheduled')",
                Uuid::new_v4()
            ),
        ),
        (
            "published draft rejected",
            format!(
                "INSERT INTO events (id, organizer_id, name, status, published_at) \
                 VALUES ('{}', '{org}', 'Show', 'Draft', now())",
                Uuid::new_v4()
            ),
        ),
        (
            "more than 20 support acts",
            format!(
                "INSERT INTO events (id, organizer_id, name, support_acts) \
                 VALUES ('{}', '{org}', 'Show', ARRAY['a','b','c','d','e','f','g','h','i','j','k','l','m','n','o','p','q','r','s','t','u'])",
                Uuid::new_v4()
            ),
        ),
        (
            "non-https poster_url",
            format!(
                "INSERT INTO events (id, organizer_id, name, poster_url) \
                 VALUES ('{}', '{org}', 'Show', 'http://example.com/poster.png')",
                Uuid::new_v4()
            ),
        ),
        (
            "invalid status",
            format!(
                "INSERT INTO events (id, organizer_id, name, status) \
                 VALUES ('{}', '{org}', 'Show', 'Cancelled')",
                Uuid::new_v4()
            ),
        ),
        (
            "version < 1",
            format!(
                "INSERT INTO events (id, organizer_id, name, version) \
                 VALUES ('{}', '{org}', 'Show', 0)",
                Uuid::new_v4()
            ),
        ),
    ];

    for (label, sql) in invalid_statements {
        assert!(
            db.conn.execute_unprepared(&sql).await.is_err(),
            "expected constraint failure for {label}"
        );
    }
}

#[tokio::test]
async fn pricing_tiers_enforce_zone_id_price_currency_and_partial_uniqueness() {
    let db = common::db::TestDb::new().await;
    let event_id = Uuid::new_v4();
    let org = Uuid::new_v4();

    db.conn
        .execute_unprepared(&format!(
            "INSERT INTO events (id, organizer_id, name) VALUES ('{event_id}', '{org}', 'Draft Show')"
        ))
        .await
        .unwrap();

    // Soft-deleted row allows a new active row with the same venue_zone_id.
    db.conn
        .execute_unprepared(&format!(
            "INSERT INTO event_pricing_tiers (id, event_id, venue_zone_id, name, price, deleted_at) \
             VALUES ('{}', '{event_id}', 'z-pit', 'Old Pit', 45000, now())",
            Uuid::new_v4()
        ))
        .await
        .unwrap();

    db.conn
        .execute_unprepared(&format!(
            "INSERT INTO event_pricing_tiers (id, event_id, venue_zone_id, name, price) \
             VALUES ('{}', '{event_id}', 'z-pit', 'New Pit', 65000)",
            Uuid::new_v4()
        ))
        .await
        .unwrap();

    // Second active row for the same (event_id, venue_zone_id) fails the partial unique index.
    let duplicate_active = db
        .conn
        .execute_unprepared(&format!(
            "INSERT INTO event_pricing_tiers (id, event_id, venue_zone_id, name, price) \
             VALUES ('{}', '{event_id}', 'z-pit', 'Duplicate Pit', 70000)",
            Uuid::new_v4()
        ))
        .await;
    assert!(duplicate_active.is_err());

    for (label, sql) in [
        (
            "invalid venue_zone_id",
            format!(
                "INSERT INTO event_pricing_tiers (id, event_id, venue_zone_id, name, price) \
                 VALUES ('{}', '{event_id}', 'bad zone!', 'Zone', 1000)",
                Uuid::new_v4()
            ),
        ),
        (
            "zero price",
            format!(
                "INSERT INTO event_pricing_tiers (id, event_id, venue_zone_id, name, price) \
                 VALUES ('{}', '{event_id}', 'z-free', 'Zone', 0)",
                Uuid::new_v4()
            ),
        ),
        (
            "negative price",
            format!(
                "INSERT INTO event_pricing_tiers (id, event_id, venue_zone_id, name, price) \
                 VALUES ('{}', '{event_id}', 'z-neg', 'Zone', -500)",
                Uuid::new_v4()
            ),
        ),
        (
            "non-USD currency",
            format!(
                "INSERT INTO event_pricing_tiers (id, event_id, venue_zone_id, name, price, currency) \
                 VALUES ('{}', '{event_id}', 'z-mxn', 'Zone', 1000, 'MXN')",
                Uuid::new_v4()
            ),
        ),
    ] {
        assert!(
            db.conn.execute_unprepared(&sql).await.is_err(),
            "expected constraint failure for {label}"
        );
    }
}

#[tokio::test]
async fn outbox_restricts_event_delete_and_idempotency_keys_enforce_composite_pk() {
    let db = common::db::TestDb::new().await;
    let event_id = Uuid::new_v4();
    let org = Uuid::new_v4();
    let key = Uuid::new_v4();

    db.conn
        .execute_unprepared(&format!(
            "INSERT INTO events (id, organizer_id, name) VALUES ('{event_id}', '{org}', 'Draft Show')"
        ))
        .await
        .unwrap();

    db.conn
        .execute_unprepared(&format!(
            "INSERT INTO outbox (event_id, type, version, payload) \
             VALUES ('{event_id}', 'EventPublished', 1, '{{\"event_id\":\"{event_id}\"}}'::jsonb)"
        ))
        .await
        .unwrap();

    assert!(
        db.conn
            .execute_unprepared(&format!("DELETE FROM events WHERE id = '{event_id}'"))
            .await
            .is_err(),
        "ON DELETE RESTRICT must block deleting an event with outbox rows"
    );

    assert!(
        db.conn
            .execute_unprepared(&format!(
                "INSERT INTO outbox (event_id, type, version, payload) \
                 VALUES ('{event_id}', 'InvalidType', 1, '{{}}'::jsonb)"
            ))
            .await
            .is_err()
    );

    db.conn
        .execute_unprepared(&format!(
            "INSERT INTO idempotency_keys (organizer_id, key, request_hash) \
             VALUES ('{org}', '{key}', 'abc123')"
        ))
        .await
        .unwrap();

    assert!(
        db.conn
            .execute_unprepared(&format!(
                "INSERT INTO idempotency_keys (organizer_id, key, request_hash) \
                 VALUES ('{org}', '{key}', 'abc123')"
            ))
            .await
            .is_err(),
        "duplicate (organizer_id, key) must violate composite primary key"
    );
}
