use std::sync::Arc;
use tracing::{Level, error, info};
use tracing_subscriber::FmtSubscriber;

use eventManagement_api::{
    AppState, api,
    config::AppConfig,
    db,
    migration::{Migrator, MigratorTrait},
    repository::{PropagationRepository, SeaOrmEventRepository},
    service::{
        EventService, Hs256TokenVerifier, HttpVenueClient, TokenVerifier, VenueClient,
        event_publisher::KafkaPublisher, outbox_relay, publish_job, resilience::Resilience,
    },
};

#[tokio::main]
async fn main() {
    // 1. Inicializar Logs (Tracing)
    let subscriber = FmtSubscriber::builder()
        .with_max_level(Level::INFO)
        .finish();
    tracing::subscriber::set_global_default(subscriber).expect("Falló al configurar tracing");

    // 2. Cargar Configuración (.env)
    let config = AppConfig::from_env();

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

    // 4. Inicializar Repositorios y Servicios (Inyección de Dependencias)
    let repo = Arc::new(SeaOrmEventRepository::new(event_db.clone()));

    // Venue Service, behind retries and a circuit breaker (ADR-008)
    let venue_client: Arc<dyn VenueClient> = Arc::new(HttpVenueClient::new(
        config.venue.base_url.clone(),
        config.venue.timeout,
        Resilience::new(
            "venue-service",
            config.retry.clone(),
            config.breaker.clone(),
        ),
    ));
    let event_service = Arc::new(EventService::new(
        repo,
        config.pagination,
        config.publish_job.visibility_lead_days,
        config.idempotency.key_ttl,
        venue_client,
    ));

    // Auth Service tokens are verified locally with JWT_SECRET (ADR-007)
    let token_verifier: Arc<dyn TokenVerifier> =
        Arc::new(Hs256TokenVerifier::new(&config.auth.jwt_secret));

    let state = AppState {
        db: event_db,
        event_service,
        token_verifier,
        ticket_db: None,
        search_db: None,
    };

    // Background propagation (C6): the publish job (ADR-003)
    publish_job::spawn(
        PropagationRepository::new(state.db.clone()),
        config.publish_job.clone(),
        config.idempotency.clone(),
    );
    // ...and the outbox relay to Kafka (ADR-009). Creating the producer does not
    // contact Kafka; messages wait in the outbox while it is down.
    match KafkaPublisher::new(&config.kafka) {
        Ok(publisher) => {
            outbox_relay::spawn(
                PropagationRepository::new(state.db.clone()),
                Arc::new(publisher),
                config.outbox.clone(),
            );
        }
        Err(err) => error!("Outbox relay not started: {err}"),
    }

    // 5. Router with the request guard, tracing and CORS (shared with the tests)
    let app = api::build_router(state, &config.http);

    info!("EventAPI escuchando peticiones en {}", config.server_addr);
    let listener = tokio::net::TcpListener::bind(&config.server_addr)
        .await
        .unwrap();

    axum::serve(listener, app).await.unwrap();
}
