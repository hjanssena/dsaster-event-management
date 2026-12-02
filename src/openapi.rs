use axum::Router;
use axum::http::{HeaderValue, header};
use axum::response::Response;
use utoipa::openapi::Server;
use utoipa::openapi::security::{Http, HttpAuthScheme, SecurityScheme};
use utoipa::{Modify, OpenApi};
use utoipa_swagger_ui::{Config, SwaggerUi};

/// Swagger UI at `/swagger-ui/` and the generated specification at
/// `/api-docs/openapi.json`.
///
/// `base_path` (`PUBLIC_BASE_PATH`, empty for none) is the prefix a gateway
/// serves the service under and strips before forwarding. Routes stay
/// unprefixed; only the URLs handed to the browser carry it: the spec URL in
/// the Swagger UI config, the served spec's `servers` (so "Try it out" goes
/// through the gateway) and the `/swagger-ui` redirect. `generate_openapi`
/// uses `ApiDoc::openapi()` directly, so `openapi.yml` has no `servers`.
pub fn swagger_ui<S>(base_path: &str) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    let mut spec = ApiDoc::openapi();
    if !base_path.is_empty() {
        spec.servers = Some(vec![Server::new(base_path)]);
    }
    let ui = SwaggerUi::new("/swagger-ui")
        .url("/api-docs/openapi.json", spec)
        .config(Config::from(format!("{base_path}/api-docs/openapi.json")));

    // The library redirects `/swagger-ui` to the absolute `/swagger-ui/` and
    // owns that route, so its Location is rewritten to keep the prefix.
    let location = HeaderValue::from_str(&format!("{base_path}/swagger-ui/")).ok();
    Router::from(ui).layer(axum::middleware::map_response(
        move |mut response: Response| {
            let location = location.clone();
            async move {
                let is_ui_redirect = response
                    .headers()
                    .get(header::LOCATION)
                    .is_some_and(|value| value == "/swagger-ui/");
                if let (true, Some(location)) = (is_ui_redirect, location) {
                    response.headers_mut().insert(header::LOCATION, location);
                }
                response
            }
        },
    ))
}

#[derive(OpenApi)]
#[openapi(
    info(
        title = "Event Management API",
        description = r#"Build events as an organizer and read published events.

### Try a request

1. Expand an endpoint and select **Try it out**.
2. Fill in its parameters or edit the JSON request body.
3. Select **Execute**. Swagger sends a real request to this service.
4. Read the response status and body below the form.

### Read events

- **GET /api/v1/events** lists published events whose show has not started, soonest first. Filter by `venue_id` or `organizer_id`. No token needed.
- **GET /api/v1/events/{id}** returns one event. A published event is visible to anyone. A draft, or a scheduled event that is not public yet, is visible only to its owner: authorize with the owner's organizer token. Everyone else gets 404.
- **GET /api/v1/events/mine** lists your own events in any state, most recently updated first. Filter by `status` (`Draft` or `Scheduled`). Requires an organizer token.

### Build an event (organizer token)

1. **POST /api/v1/events** creates a draft. Only `name` is required; you can add `artist`, `tour`, `support_acts`, `event_starts_at`, `doors_open_at`, `description` and `poster_url` now or later. Send an `Idempotency-Key` header with a new UUID for each event form, and reuse it if you retry: a repeat returns the first response instead of a second draft.
2. **PATCH /api/v1/events/{id}** changes show details. Fields you leave out stay as they are; `null` clears an optional field.
3. **PUT /api/v1/events/{id}/venue** sets the venue and prices its zones. Every save reads the venue's latest seat map from Venue Service, records its version, and takes zone names from the map. Prices are integers in thousandths of a US dollar. On the same venue, a zone you leave out keeps its price; on a new venue, the previous prices are replaced.
4. **PUT /api/v1/events/{id}/sales-window** sets `starts_at` and `ends_at`. They must satisfy now < `starts_at` < `ends_at` <= `event_starts_at`.
5. **POST /api/v1/events/{id}/schedule** schedules the draft when it has an artist, a show start, a venue with every zone priced, and a sales window that has not opened. If sales open within `EVENT_VISIBILITY_LEAD_DAYS` (10 by default), the event becomes public at once; otherwise it becomes public that many days before sales open.

Every accepted change increases `version` by one. Once a scheduled event's sales open, every change gets 409.

```json
{
  "name": "Summer Night",
  "artist": "The Example Band",
  "support_acts": ["Opening Act"],
  "event_starts_at": "2099-07-15T20:00:00-06:00",
  "doors_open_at": "2099-07-15T18:30:00-06:00",
  "poster_url": "https://cdn.example.com/poster.jpg"
}
```

Prices are integers in thousandths of a US dollar (`65000` is $65.00). Times need a timezone offset and come back in UTC, such as `2099-07-16T02:00:00Z`.

### Authenticate

1. Select **Authorize** at the top of this page.
2. In the `bearer_auth` value, enter your token **without the `Bearer ` prefix**.
3. Select **Authorize**, then **Close**. Swagger adds `Authorization: Bearer <token>` to requests.
4. To switch accounts, open **Authorize**, select **Logout**, and enter another token.

**Getting a token:** this service accepts only `HS256` tokens issued by Auth Service and signed with the shared `JWT_SECRET`. There is no login endpoint in this service. Either log in to Auth Service as an organizer and use its `accessToken`, or, locally, sign one with your `JWT_SECRET`:

`cargo run --bin dev_token`

It prints an organizer token for `11111111-1111-1111-1111-111111111111`, valid for 8 hours. To try a role rejection (HTTP 403), use `cargo run --bin dev_token -- --role VENUE_OWNER`. Add `--sub <uuid>` to act as another organizer.

### Understand the fields

Select **Schema** beside **Example Value** to read each request or response field description. You can also expand a model under **Schemas** at the bottom of this page. Fields that are not set yet are `null`. Sending a field the server owns (`id`, `organizer_id`, `status`, `version`, `published_at`, `created_at`, `updated_at`) or an unknown field gets 400.

### Understand errors

- **400:** malformed JSON, path or query; a missing or malformed `Idempotency-Key`; an empty PATCH; or a server-owned or unknown field.
- **401:** authorize with an unexpired token signed with this service's `JWT_SECRET`.
- **403:** use a token whose role is `ORGANIZER`.
- **404:** the event does not exist, or it is not yours (or, when reading, not public yet).
- **409:** the event is scheduled and its sales have opened, so it can no longer change.
- **422:** a value breaks a rule: a field limit, a time without an offset, an out-of-order sales window, a failed scheduling check, or an `Idempotency-Key` reused with a different request. The `error` message says which.
- **503:** the request timed out, or the database or Venue Service is unavailable; retry after `Retry-After` seconds.
- **500:** the service could not complete the request; check the service logs.

Every error returns a JSON body with an `error` message.
"#
    ),
    paths(
        crate::api::health_api::health_check,
        crate::api::event_api::get_events,
        crate::api::event_api::get_my_events,
        crate::api::event_api::get_event_by_id,
        crate::api::event_api::create_event,
        crate::api::event_api::patch_event,
        crate::api::event_api::set_venue,
        crate::api::event_api::set_sales_window,
        crate::api::event_api::schedule_event,
    ),
    components(
        schemas(
            crate::model::dtos::EventDto,
            crate::model::dtos::CreateEventRequest,
            crate::model::dtos::PatchEventRequest,
            crate::model::dtos::SalesWindowRequest,
            crate::model::dtos::SetVenueRequest,
            crate::model::dtos::ZonePriceRequest,
            crate::model::dtos::ZoneDto,
            crate::model::dtos::SalesWindowDto,
            crate::model::dtos::EventSummaryDto,
            crate::model::dtos::MyEventSummaryDto,
            crate::model::dtos::PaginatedEventSummaryResponse,
            crate::model::dtos::PaginatedMyEventSummaryResponse,
            crate::model::event::EventStatus,
            crate::core::error::ErrorResponseDto,
        )
    ),
    modifiers(&BearerAuth),
    tags(
        (name = "events", description = "Event authoring and reads"),
        (name = "health", description = "Monitoreo y disponibilidad del servicio")
    )
)]
pub struct ApiDoc;

/// Registra el esquema de seguridad Bearer usado por los endpoints de registro
struct BearerAuth;

impl Modify for BearerAuth {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        if let Some(components) = openapi.components.as_mut() {
            components.add_security_scheme(
                "bearer_auth",
                SecurityScheme::Http(Http::new(HttpAuthScheme::Bearer)),
            );
        }
    }
}
