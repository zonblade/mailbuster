use std::sync::Arc;

use actix_web::{get, post, web, HttpResponse, Responder};

use crate::services::engine::EngineState;
use crate::services::job::MailJob;

use super::dto::*;

// ── UI routes (served by this module to keep main.rs clean) ───

#[get("/")]
async fn ui_index() -> impl Responder {
    match crate::modules::ui::get("index.html") {
        Some(bytes) => HttpResponse::Ok()
            .content_type("text/html; charset=utf-8")
            .body(bytes),
        None => HttpResponse::NotFound().body("index.html not found"),
    }
}

#[get("/static/{filename:.*}")]
async fn ui_static(path: web::Path<String>) -> impl Responder {
    let filename = path.into_inner();
    match crate::modules::ui::get(&filename) {
        Some(bytes) => {
            let ct = crate::modules::ui::content_type(&filename);
            HttpResponse::Ok().content_type(ct).body(bytes)
        }
        None => HttpResponse::NotFound().body(format!("asset not found: {filename}")),
    }
}

// ── System routes ─────────────────────────────────────────────

/// Get service health and live engine counters.
#[utoipa::path(
    get,
    path = "/health",
    tag = "system",
    responses(
        (status = 200, description = "Service healthy", body = HealthResponse)
    )
)]
#[get("/health")]
async fn health(data: web::Data<Arc<EngineState>>) -> impl Responder {
    HttpResponse::Ok().json(HealthResponse {
        status: "ok".into(),
        campaign_running: data.is_running(),
        faildoom: data.faildoom_count(),
        pending_in_flight: data.pending.load(std::sync::atomic::Ordering::SeqCst),
    })
}

/// Get email campaign statistics.
#[utoipa::path(
    get,
    path = "/stats",
    tag = "system",
    responses(
        (status = 200, description = "Campaign statistics", body = StatsResponse),
        (status = 500, description = "Database error", body = ErrorResponse)
    )
)]
#[get("/stats")]
async fn stats(data: web::Data<Arc<EngineState>>) -> impl Responder {
    match data.db_stats().await {
        Ok(s) => HttpResponse::Ok().json(StatsResponse {
            pending: s.pending,
            sent: s.sent,
            failed: s.failed,
            total: s.total,
            faildoom_queue: data.faildoom_count(),
            live_sent: data
                .live
                .sent
                .load(std::sync::atomic::Ordering::Relaxed),
            live_failed_soft: data
                .live
                .failed_soft
                .load(std::sync::atomic::Ordering::Relaxed),
            in_flight: data
                .pending
                .load(std::sync::atomic::Ordering::SeqCst),
        }),
        Err(e) => HttpResponse::InternalServerError().json(ErrorResponse { error: e }),
    }
}

// ── Mail routes ───────────────────────────────────────────────

/// Seed test emails into the database for campaign testing.
#[utoipa::path(
    post,
    path = "/mail/seed",
    tag = "mail",
    request_body = SeedReq,
    responses(
        (status = 200, description = "Emails seeded", body = SeedResponse),
        (status = 500, description = "Database error", body = ErrorResponse)
    )
)]
#[post("/mail/seed")]
async fn mail_seed(
    data: web::Data<Arc<EngineState>>,
    payload: web::Json<SeedReq>,
) -> impl Responder {
    let count = payload.count.unwrap_or_else(|| {
        std::env::var("SEED_COUNT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1000)
    });
    let domain = payload
        .domain
        .clone()
        .or_else(|| std::env::var("SEED_DOMAIN").ok())
        .unwrap_or_else(|| "example.com".into());
    let sender = payload
        .sender
        .clone()
        .or_else(|| std::env::var("MAIL_FROM").ok())
        .unwrap_or_else(|| "mailer@localhost".into());

    let db = data.db.lock().await;
    match db.seed(&domain, count, &sender) {
        Ok(n) => {
            tracing::info!(count = n, domain = %domain, "seeded emails");
            HttpResponse::Ok().json(SeedResponse {
                status: "ok".into(),
                inserted: n,
                domain,
            })
        }
        Err(e) => {
            tracing::error!(error = %e, "seed failed");
            HttpResponse::InternalServerError().json(ErrorResponse { error: e })
        }
    }
}

/// Send a single ad-hoc test email.
#[utoipa::path(
    post,
    path = "/mail/test",
    tag = "mail",
    request_body = TestMailReq,
    responses(
        (status = 202, description = "Test email queued", body = StatusResponse),
        (status = 503, description = "Work channel full", body = ErrorResponse)
    )
)]
#[post("/mail/test")]
async fn mail_test(
    data: web::Data<Arc<EngineState>>,
    payload: web::Json<TestMailReq>,
) -> impl Responder {
    let name = payload
        .to
        .split('@')
        .next()
        .unwrap_or("user")
        .replace('.', " ");

    // For test mails, use a simple insert to track in DB
    {
        let db = data.db.lock().await;
        let _ = db.seed(
            &payload.to.split('@').nth(1).unwrap_or("test"),
            1,
            &data.backend_from(),
        );
    }

    let job = MailJob {
        id: 0,
        to: payload.to.clone(),
        from: "mailer@localhost".into(),
        subject: payload.subject.clone(),
        template: "newsletter.html".into(),
        vars: vec![("name".into(), name), ("n".into(), "test".into())],
        body: Some(payload.body.clone()),
        attempts: 0,
    };

    data.pending
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    match data.work_tx.send_async(job).await {
        Ok(()) => {
            tracing::info!(to = %payload.to, subject = %payload.subject, "test mail queued");
            HttpResponse::Accepted().json(StatusResponse {
                status: "queued".into(),
            })
        }
        Err(e) => {
            data.pending
                .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            tracing::error!(error = %e, "failed to queue test mail");
            HttpResponse::ServiceUnavailable().json(ErrorResponse {
                error: e.to_string(),
            })
        }
    }
}

/// Start an async bulk email campaign.
#[utoipa::path(
    post,
    path = "/mail/campaign/start",
    tag = "mail",
    responses(
        (status = 202, description = "Campaign started", body = StatusResponse),
        (status = 409, description = "Campaign already running", body = ErrorResponse)
    )
)]
#[post("/mail/campaign/start")]
async fn campaign_start(data: web::Data<Arc<EngineState>>) -> impl Responder {
    if data.is_running() {
        return HttpResponse::Conflict().json(ErrorResponse {
            error: "campaign already running".into(),
        });
    }

    let state = Arc::clone(&data);
    tokio::spawn(async move {
        match state.run_campaign().await {
            Ok(msg) => tracing::info!(result = %msg, "campaign finished"),
            Err(e) => tracing::error!(error = %e, "campaign failed"),
        }
    });

    HttpResponse::Accepted().json(StatusResponse {
        status: "started".into(),
    })
}
