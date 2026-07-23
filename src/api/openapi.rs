use utoipa::OpenApi;

use super::dto::*;
use super::handlers;

#[derive(OpenApi)]
#[openapi(
    info(
        title = "Mailer API",
        version = "0.1.0",
        description = "Bulk mail campaign engine with flume workers, SQLite persistence, and async lettre SMTP."
    ),
    paths(
        handlers::health,
        handlers::stats,
        handlers::mail_seed,
        handlers::mail_test,
        handlers::campaign_start,
    ),
    components(schemas(
        HealthResponse,
        StatsResponse,
        SeedReq,
        SeedResponse,
        TestMailReq,
        StatusResponse,
        ErrorResponse,
    )),
    tags(
        (name = "system", description = "Health and statistics"),
        (name = "mail", description = "Seed, test send, and campaign control"),
    )
)]
pub struct ApiDoc;
