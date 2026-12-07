use std::sync::Arc;
use tracing::{error, info, warn};

use eventManagement_api::{
    AppState, api,
    config::AppConfig,
    db, metrics,
    migration::{Migrator, MigratorTrait},
    repository::{PropagationRepository, SeaOrmEventRepository},
    service::{
        EventService, Hs256TokenVerifier, HttpVenueClient, TokenVerifier, VenueClient,
        event_publisher::KafkaPublisher, outbox_relay, publish_job, resilience::Resilience,
    },
    telemetry,
};

#[tokio::main]
async fn main() {
    // 1. Configuration (.env). A refusal is printed before logging exists.
    let config = AppConfig::from_env();

    // 2. Logs on stdout, trace context and span export (ADR-012), kept for the
    //    whole process and shut down last
    let telemetry = telemetry::init(&config.log, &config.trace_export, &config.retry);

    info!("Conectando a la base de datos principal...");
    let event_db = db::connect(&config.database_url, &config.db)
        .await
        .expect("Error al conectar con la base de datos principal");

    // 3. Ejecutar migraciones automáticas de SeaORM
    info!("Ejecutando migraciones automáticas de SeaORM en la base de datos...");
    Migrator::up(&event_db, None)
        .await
        .expect("Error al ejecutar las migraciones de SeaORM");
    info!("Migraciones de SeaORM completadas con éxito.");

    // 4. Metrics over OTLP/HTTP (ADR-012), initialized before services so every
    //    component gets its lightweight handle (all no-ops when endpoint is unset).
    let metrics = metrics::init(
        &config.metrics_export,
        &config.retry,
        PropagationRepository::new(event_db.clone()),
        config.publish_job.visibility_lead_days,
    );

    // 5. Inicializar Repositorios y Servicios (Inyección de Dependencias)
    let repo = Arc::new(SeaOrmEventRepository::new(event_db.clone()));

    // Venue Service, behind retries and a circuit breaker (ADR-008)
    let venue_client: Arc<dyn VenueClient> = Arc::new(HttpVenueClient::new(
        config.venue.base_url.clone(),
        config.venue.timeout,
        Resilience::with_metrics(
            "venue-service",
            config.retry.clone(),
            config.breaker.clone(),
            metrics.resilience_handle(),
        ),
    ));
    let event_service = Arc::new(EventService::with_metrics(
        repo,
        config.pagination,
        config.publish_job.visibility_lead_days,
        config.idempotency.key_ttl,
        venue_client,
        metrics.event_handle(),
        metrics.db_handle(),
    ));

    // Auth Service tokens are verified locally with JWT_SECRET (ADR-007)
    let token_verifier: Arc<dyn TokenVerifier> = Arc::new(Hs256TokenVerifier::with_metrics(
        &config.auth.jwt_secret,
        metrics.auth_handle(),
    ));

    let state = AppState {
        db: event_db,
        event_service,
        token_verifier,
        auth_metrics: metrics.auth_handle(),
        ticket_db: None,
        search_db: None,
    };

    // Background propagation (C6): the publish job (ADR-003)
    let propagation = PropagationRepository::with_metrics(state.db.clone(), metrics.db_handle());
    publish_job::spawn(
        propagation.clone(),
        config.publish_job.clone(),
        config.idempotency.clone(),
        metrics.publish_handle(),
    );
    // ...and the outbox relay to Kafka (ADR-009). Creating the producer does not
    // contact Kafka; messages wait in the outbox while it is down.
    match KafkaPublisher::new(&config.kafka) {
        Ok(publisher) => {
            outbox_relay::spawn(propagation, Arc::new(publisher), config.outbox.clone());
        }
        Err(err) => error!("Outbox relay not started: {err}"),
    }

    // 5. Router with the request guard, tracing and CORS (shared with the tests)
    let app = api::build_router(state, &config.http);

    info!("EventAPI escuchando peticiones en {}", config.server_addr);
    let listener = tokio::net::TcpListener::bind(&config.server_addr)
        .await
        .unwrap();

    // 6. Serve until SIGTERM or Ctrl-C, then let requests in progress finish
    api::serve(listener, app, shutdown_signal())
        .await
        .expect("the HTTP server failed");

    // 7. Flush pending metrics and spans, each waiting at most
    //    OTEL_EXPORTER_OTLP_TIMEOUT_MS. The publish job and the outbox relay
    //    stop with the process: each run is one transaction, so a cut run rolls
    //    back and runs again on the next start.
    match tokio::task::spawn_blocking(move || metrics.shutdown()).await {
        Ok(Ok(())) => {}
        Ok(Err(err)) => warn!(error = %err, "stopped without sending every metric"),
        Err(err) => warn!(error = %err, "stopped without sending every metric"),
    }
    match tokio::task::spawn_blocking(move || telemetry.shutdown()).await {
        Ok(Ok(())) => info!("stopped"),
        Ok(Err(err)) => warn!(error = %err, "stopped without sending every span"),
        Err(err) => warn!(error = %err, "stopped without sending every span"),
    }
}

/// Completes on Ctrl-C or, on Unix, SIGTERM (what the platform sends on a deploy).
async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to listen for Ctrl-C");
    };
    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to listen for SIGTERM")
            .recv()
            .await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
    info!("shutting down: no new connections, finishing the requests in progress");
}
