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
        description = r#"Read published events, and your own events as an organizer.

### Try a request

1. Expand an endpoint and select **Try it out**.
2. Fill in its parameters.
3. Select **Execute**. Swagger sends a real request to this service.
4. Read the response status and body below the form.

### What each endpoint shows

- **GET /api/v1/events** lists published events whose show has not started, soonest first. Filter by `venue_id` or `organizer_id`. No token needed.
- **GET /api/v1/events/{id}** returns one event. A published event is visible to anyone. A draft, or a scheduled event that is not public yet, is visible only to its owner: authorize with the owner's organizer token. Everyone else gets 404.
- **GET /api/v1/events/mine** lists your own events in any state, most recently updated first. Filter by `status` (`Draft` or `Scheduled`). Requires an organizer token.

Prices are integers in thousandths of a US dollar (`65000` is $65.00). Times are UTC in RFC 3339, such as `2099-07-15T20:00:00Z`.

### Authenticate

1. Select **Authorize** at the top of this page.
2. In the `bearer_auth` value, enter your token **without the `Bearer ` prefix**.
3. Select **Authorize**, then **Close**. Swagger adds `Authorization: Bearer <token>` to requests.
4. To switch accounts, open **Authorize**, select **Logout**, and enter another token.

**Getting a token:** this service accepts only `HS256` tokens issued by Auth Service and signed with the shared `JWT_SECRET`. There is no login endpoint in this service. Either log in to Auth Service as an organizer and use its `accessToken`, or, locally, sign one with your `JWT_SECRET`:

`cargo run --bin dev_token`

It prints an organizer token for `11111111-1111-1111-1111-111111111111`, valid for 8 hours. To try a role rejection (HTTP 403), use `cargo run --bin dev_token -- --role VENUE_OWNER`. Add `--sub <uuid>` to act as another organizer.

### Understand the fields

Select **Schema** beside **Example Value** to read each response field description. You can also expand a model under **Schemas** at the bottom of this page. Fields that are not set yet are `null`.

### Understand errors

- **400:** a malformed path or query value, such as a bad UUID, a non-numeric page, or a status other than `Draft` or `Scheduled`.
- **401:** authorize with an unexpired token signed with this service's `JWT_SECRET`.
- **403:** use a token whose role is `ORGANIZER`.
- **404:** the event does not exist, or it is not public and you are not its owner.
- **503:** the request timed out or the database is unavailable; retry after `Retry-After` seconds.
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
        crate::api::event_api::set_sales_window,
        crate::api::event_api::schedule_event,
    ),
    components(
        schemas(
            crate::model::dtos::EventDto,
            crate::model::dtos::CreateEventRequest,
            crate::model::dtos::PatchEventRequest,
            crate::model::dtos::SalesWindowRequest,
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
        (name = "events", description = "Event reads"),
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
