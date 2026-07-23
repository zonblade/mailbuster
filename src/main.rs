mod api;
mod modules;
mod services;

use std::sync::Arc;

use actix_web::{web, App, HttpServer};
use utoipa_swagger_ui::SwaggerUi;

use modules::db::Db;
use modules::smtp::SendBackend;
use services::engine::{EngineConfig, EngineState, LiveStats};
use services::job::MailJob;

use api::openapi::ApiDoc;
use api::handlers::*;
use utoipa::OpenApi;

#[actix_web::main]
async fn main() -> std::io::Result<()> {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt().with_target(false).init();

    // DB
    let db_path = std::env::var("DATABASE_PATH").unwrap_or_else(|_| "./data/mailer.db".into());
    let db = Db::open(&db_path).expect("failed to open database");
    db.migrate().expect("failed to migrate database");
    tracing::info!(path = %db_path, "database opened");

    // SMTP
    let backend = SendBackend::from_env();

    // Engine config
    let burst_size: usize = std::env::var("BURST_SIZE")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(500);
    let burst_pause_ms: u64 = std::env::var("BURST_PAUSE_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1000);
    let max_retries: u8 = std::env::var("MAX_RETRIES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3);

    // Channels
    let work_cap: usize = std::env::var("WORK_CHANNEL_CAP")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(4096);
    let fail_cap: usize = std::env::var("FAIL_CHANNEL_CAP")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1024);

    let (work_tx, work_rx) = flume::bounded::<MailJob>(work_cap);
    let (fail_tx, fail_rx) = flume::bounded::<(MailJob, String)>(fail_cap);
    let (out_tx, out_rx) = flume::bounded::<services::job::JobOutcome>(work_cap);

    // Engine state
    let state = Arc::new(EngineState {
        work_tx,
        fail_tx,
        out_tx,
        pending: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        faildoom: Arc::new(dashmap::DashMap::new()),
        campaign_running: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        live: Arc::new(LiveStats {
            sent: std::sync::atomic::AtomicUsize::new(0),
            failed_soft: std::sync::atomic::AtomicUsize::new(0),
        }),
        db: Arc::new(tokio::sync::Mutex::new(db)),
        backend,
        cfg: EngineConfig {
            burst_size,
            burst_pause_ms,
            max_retries,
        },
    });

    // Start engine (workers + collector + db writer)
    services::engine::start(state.clone(), work_rx, fail_rx, out_rx);

    tracing::info!(
        workers = std::env::var("WORKER_COUNT").ok().and_then(|v| v.parse().ok()).unwrap_or(6_usize),
        burst_size,
        burst_pause_ms,
        max_retries,
        "engine configured"
    );

    // HTTP
    let bind = std::env::var("HTTP_BIND").unwrap_or_else(|_| "127.0.0.1:8080".into());
    let workers: usize = std::env::var("HTTP_WORKERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(4);
    tracing::info!(addr = %bind, workers = workers, "starting server");

    HttpServer::new(move || {
        App::new()
            .app_data(web::Data::new(state.clone()))
            // UI
            .service(ui_index)
            .service(ui_static)
            // System
            .service(health)
            .service(stats)
            // Mail
            .service(mail_seed)
            .service(mail_test)
            .service(campaign_start)
            // Swagger UI
            .service(
                SwaggerUi::new("/swagger-ui/{_:.*}")
                    .url("/api-docs/openapi.json", ApiDoc::openapi()),
            )
    })
    .workers(workers)
    .bind(&bind)?
    .run()
    .await
}
