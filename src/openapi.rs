use utoipa::openapi::security::{Http, HttpAuthScheme, SecurityScheme};
use utoipa::{Modify, OpenApi};
use utoipa_swagger_ui::SwaggerUi;

/// Serves Swagger UI and the same generated specification used by generate_openapi.
pub fn swagger_ui() -> SwaggerUi {
    SwaggerUi::new("/swagger-ui").url("/api-docs/openapi.json", ApiDoc::openapi())
}

#[derive(OpenApi)]
#[openapi(
    info(
        title = "Event Management API",
        description = r#"Browse published events and manage organizer events.

### Authenticate

`GET /api/v1/events` and `/health` are public. `GET /api/v1/events/{id}` is public for published events and returns unpublished events only to the owning organizer's token. `GET /api/v1/events/mine` and write endpoints require an `HS256` bearer token signed with `JWT_SECRET`.

1. Select **Authorize** at the top of this page.
2. In the `bearer_auth` value, enter your token **without the `Bearer ` prefix**.
3. Select **Authorize**, then **Close**.

**Getting a token locally:** `cargo run --bin dev_token` prints an organizer token valid for 8 hours. Use `--role VENUE_OWNER` to test `403` responses, or `--sub <uuid>` to act as another organizer.

### Data conventions

- Prices are integer thousandths of a US dollar (`65500` = $65.50), with `"currency": "USD"`.
- Timestamps are RFC 3339 in UTC (`Z`). Requests sending timestamps must include a timezone offset.
- Application and request parsing errors return `{"error": "<message>"}`.
"#
    ),
    paths(
        crate::api::health_api::health_check,
        crate::api::event_api::get_events,
        crate::api::event_api::get_my_events,
        crate::api::event_api::get_event_by_id,
        crate::api::event_api::create_event,
        crate::api::event_api::update_event,
    ),
    components(
        schemas(
            crate::model::dtos::CreateEventRequestDto,
            crate::model::dtos::UpdateEventRequestDto,
            crate::model::dtos::EventConfirmationDto,
            crate::model::dtos::EventResponseDto,
            crate::model::dtos::EventZoneDto,
            crate::model::dtos::SalesWindowDto,
            crate::model::dtos::PublicEventSummaryDto,
            crate::model::dtos::OrganizerEventSummaryDto,
            crate::model::dtos::PaginatedPublicEventsResponse,
            crate::model::dtos::PaginatedOrganizerEventsResponse,
            crate::core::error::ErrorResponseDto,
        )
    ),
    modifiers(&BearerAuth),
    tags(
        (name = "events", description = "Event discovery and organizer management endpoints"),
        (name = "health", description = "Service liveness and readiness checks")
    )
)]
pub struct ApiDoc;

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
