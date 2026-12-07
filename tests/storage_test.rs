//! Database guarantees of the target schema (`event-storage` spec, data model).
//! Each test writes raw SQL to its own database and checks what Postgres accepts.

mod common;

use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, DbErr, Statement};
use uuid::Uuid;

use eventManagement_api::migration::{Migrator, MigratorTrait};

use common::db::TestDb;

async fn exec(conn: &DatabaseConnection, sql: &str) -> Result<(), DbErr> {
    conn.execute_unprepared(sql).await.map(|_| ())
}

async fn table_exists(conn: &DatabaseConnection, table: &str) -> bool {
    conn.query_one(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT 1 AS found FROM information_schema.tables \
         WHERE table_schema = 'public' AND table_name = $1",
        [table.into()],
    ))
    .await
    .unwrap()
    .is_some()
}

async fn count(conn: &DatabaseConnection, sql: &str) -> i64 {
    conn.query_one(Statement::from_string(DbBackend::Postgres, sql.to_string()))
        .await
        .unwrap()
        .unwrap()
        .try_get_by_index::<i64>(0)
        .unwrap()
}

/// A draft with only the required columns.
async fn insert_draft(conn: &DatabaseConnection) -> Uuid {
    let id = Uuid::new_v4();
    exec(
        conn,
        &format!(
            "INSERT INTO events (id, organizer_id, name) VALUES ('{id}', '{}', 'Draft')",
            Uuid::new_v4()
        ),
    )
    .await
    .unwrap();
    id
}

async fn insert_zone(
    conn: &DatabaseConnection,
    event_id: Uuid,
    venue_zone_id: &str,
    price: &str,
    currency: &str,
) -> Result<(), DbErr> {
    exec(
        conn,
        &format!(
            "INSERT INTO event_pricing_tiers (id, event_id, venue_zone_id, name, price, currency) \
             VALUES ('{}', '{event_id}', '{venue_zone_id}', 'Zone', {price}, '{currency}')",
            Uuid::new_v4()
        ),
    )
    .await
}

/// Inserts an event with every column given as SQL, on top of valid defaults for
/// a scheduled, published event.
async fn insert_event_with(
    conn: &DatabaseConnection,
    overrides: &[(&str, &str)],
) -> Result<(), DbErr> {
    let mut columns: Vec<(&str, String)> = vec![
        ("id", format!("'{}'", Uuid::new_v4())),
        ("organizer_id", format!("'{}'", Uuid::new_v4())),
        ("name", "'Show'".to_string()),
        ("artist", "'Artist'".to_string()),
        ("venue_id", format!("'{}'", Uuid::new_v4())),
        ("venue_map_version", "1".to_string()),
        ("event_starts_at", "now() + interval '30 days'".to_string()),
        ("sale_starts_at", "now() + interval '5 days'".to_string()),
        ("sale_ends_at", "now() + interval '29 days'".to_string()),
        ("status", "'Scheduled'".to_string()),
        ("published_at", "now()".to_string()),
    ];
    for (name, value) in overrides {
        match columns.iter_mut().find(|(column, _)| column == name) {
            Some(column) => column.1 = value.to_string(),
            None => columns.push((name, value.to_string())),
        }
    }
    let names: Vec<&str> = columns.iter().map(|(name, _)| *name).collect();
    let values: Vec<&str> = columns.iter().map(|(_, value)| value.as_str()).collect();
    exec(
        conn,
        &format!(
            "INSERT INTO events ({}) VALUES ({})",
            names.join(", "),
            values.join(", ")
        ),
    )
    .await
}

// --- Target schema from one migration ------------------------------------------

#[tokio::test]
async fn migrated_database_has_the_target_tables_only() {
    let db = TestDb::new().await;
    for table in [
        "events",
        "event_pricing_tiers",
        "outbox",
        "idempotency_keys",
    ] {
        assert!(table_exists(&db.conn, table).await, "{table} missing");
    }
    for table in [
        "partners",
        "event_schedules",
        "event_sales",
        "event_media",
        "event_seats",
    ] {
        assert!(!table_exists(&db.conn, table).await, "{table} still there");
    }
}

#[tokio::test]
async fn rollback_restores_the_initial_tables_and_reapplies() {
    let db = TestDb::new().await;
    insert_draft(&db.conn).await;

    // The trace context migration, then the target schema migration.
    Migrator::down(&db.conn, Some(2)).await.unwrap();
    for table in [
        "partners",
        "events",
        "event_schedules",
        "event_sales",
        "event_media",
        "event_pricing_tiers",
        "event_seats",
    ] {
        assert!(table_exists(&db.conn, table).await, "{table} missing");
    }
    assert!(!table_exists(&db.conn, "outbox").await);
    assert_eq!(count(&db.conn, "SELECT count(*) FROM events").await, 0);
    assert_eq!(count(&db.conn, "SELECT count(*) FROM partners").await, 0);
    assert_eq!(
        count(
            &db.conn,
            "SELECT count(*) FROM pg_constraint WHERE conname = 'fk_events_organizer_id'"
        )
        .await,
        0
    );

    Migrator::up(&db.conn, None).await.unwrap();
    assert!(table_exists(&db.conn, "outbox").await);
    assert!(!table_exists(&db.conn, "partners").await);
}

// --- Outbox rows have a trace context column ----------------------------------

async fn column_exists(conn: &DatabaseConnection, table: &str, column: &str) -> bool {
    count(
        conn,
        &format!(
            "SELECT count(*) FROM information_schema.columns \
             WHERE table_name = '{table}' AND column_name = '{column}'"
        ),
    )
    .await
        == 1
}

#[tokio::test]
async fn trace_context_migration_round_trip_keeps_the_rows() {
    let db = TestDb::new().await;
    let event_id = insert_draft(&db.conn).await;
    db.conn
        .execute_unprepared(&format!(
            "INSERT INTO outbox (event_id, type, version, payload, trace_context) \
             VALUES ('{event_id}', 'EventUpdated', 2, '{{}}', '{{\"traceparent\":\"x\"}}')"
        ))
        .await
        .unwrap();
    assert!(column_exists(&db.conn, "outbox", "trace_context").await);

    Migrator::down(&db.conn, Some(1)).await.unwrap();
    assert!(!column_exists(&db.conn, "outbox", "trace_context").await);
    assert_eq!(count(&db.conn, "SELECT count(*) FROM outbox").await, 1);

    Migrator::up(&db.conn, None).await.unwrap();
    assert!(column_exists(&db.conn, "outbox", "trace_context").await);
    assert_eq!(
        count(
            &db.conn,
            "SELECT count(*) FROM outbox WHERE trace_context IS NULL"
        )
        .await,
        1
    );
}

// --- Prices are positive integers in US dollars --------------------------------

#[tokio::test]
async fn zero_price_is_rejected() {
    let db = TestDb::new().await;
    let event = insert_draft(&db.conn).await;
    assert!(
        insert_zone(&db.conn, event, "z-pit", "0", "USD")
            .await
            .is_err()
    );
    assert!(
        insert_zone(&db.conn, event, "z-pit", "65000", "USD")
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn other_currency_is_rejected() {
    let db = TestDb::new().await;
    let event = insert_draft(&db.conn).await;
    assert!(
        insert_zone(&db.conn, event, "z-pit", "65000", "EUR")
            .await
            .is_err()
    );
}

// --- One active row per zone -----------------------------------------------------

#[tokio::test]
async fn duplicate_active_zone_is_rejected() {
    let db = TestDb::new().await;
    let event = insert_draft(&db.conn).await;
    insert_zone(&db.conn, event, "z-pit", "NULL", "USD")
        .await
        .unwrap();
    assert!(
        insert_zone(&db.conn, event, "z-pit", "1000", "USD")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn zone_can_return_after_soft_delete() {
    let db = TestDb::new().await;
    let event = insert_draft(&db.conn).await;
    insert_zone(&db.conn, event, "z-pit", "1000", "USD")
        .await
        .unwrap();
    exec(
        &db.conn,
        &format!("UPDATE event_pricing_tiers SET deleted_at = now() WHERE event_id = '{event}'"),
    )
    .await
    .unwrap();
    assert!(
        insert_zone(&db.conn, event, "z-pit", "2000", "USD")
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn malformed_zone_id_is_rejected() {
    let db = TestDb::new().await;
    let event = insert_draft(&db.conn).await;
    assert!(
        insert_zone(&db.conn, event, "z pit", "1000", "USD")
            .await
            .is_err()
    );
}

// --- Lifecycle states stay consistent ----------------------------------------------

#[tokio::test]
async fn valid_published_event_is_accepted() {
    let db = TestDb::new().await;
    insert_event_with(&db.conn, &[]).await.unwrap();
}

#[tokio::test]
async fn incomplete_scheduled_event_is_rejected() {
    let db = TestDb::new().await;
    let result = insert_event_with(
        &db.conn,
        &[
            ("sale_starts_at", "NULL"),
            ("sale_ends_at", "NULL"),
            ("published_at", "NULL"),
        ],
    )
    .await;
    assert!(result.is_err());
}

#[tokio::test]
async fn published_draft_is_rejected() {
    let db = TestDb::new().await;
    assert!(
        insert_event_with(&db.conn, &[("status", "'Draft'")])
            .await
            .is_err()
    );
}

#[tokio::test]
async fn window_after_the_show_is_rejected() {
    let db = TestDb::new().await;
    let result =
        insert_event_with(&db.conn, &[("sale_ends_at", "now() + interval '31 days'")]).await;
    assert!(result.is_err());
}

#[tokio::test]
async fn venue_without_map_version_is_rejected() {
    let db = TestDb::new().await;
    let result = insert_event_with(
        &db.conn,
        &[
            ("status", "'Draft'"),
            ("published_at", "NULL"),
            ("venue_map_version", "NULL"),
        ],
    )
    .await;
    assert!(result.is_err());
}

// --- Event defaults -----------------------------------------------------------------

#[tokio::test]
async fn defaults_are_applied() {
    let db = TestDb::new().await;
    let id = insert_draft(&db.conn).await;
    let row = db
        .conn
        .query_one(Statement::from_string(
            DbBackend::Postgres,
            format!(
                "SELECT status, version, cardinality(support_acts)::bigint AS acts, \
                 published_at IS NULL AS unpublished FROM events WHERE id = '{id}'"
            ),
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.try_get::<String>("", "status").unwrap(), "Draft");
    assert_eq!(row.try_get::<i32>("", "version").unwrap(), 1);
    assert_eq!(row.try_get::<i64>("", "acts").unwrap(), 0);
    assert!(row.try_get::<bool>("", "unpublished").unwrap());
}
