use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

// ── Request DTOs ──────────────────────────────────────────────

/// Parameters for seeding test emails into the database.
#[derive(Debug, Deserialize, ToSchema)]
pub struct SeedReq {
    /// Number of emails to insert (defaults to `SEED_COUNT` env or 1000).
    #[schema(example = 5)]
    pub count: Option<u64>,
    /// Recipient domain (defaults to `SEED_DOMAIN` env or "example.com").
    #[schema(example = "test.local")]
    pub domain: Option<String>,
    /// Sender address (defaults to `MAIL_FROM` env or "mailer@localhost").
    #[schema(example = "mailer@localhost")]
    pub sender: Option<String>,
}

/// Parameters for sending a single ad-hoc test email.
#[derive(Debug, Deserialize, ToSchema)]
pub struct TestMailReq {
    /// Recipient email address.
    #[schema(example = "alice@example.com")]
    pub to: String,
    /// Email subject line.
    #[schema(example = "Hello from mailer")]
    pub subject: String,
    /// Plain text body content.
    #[schema(example = "This is a test email.")]
    pub body: String,
}

// ── Response DTOs ─────────────────────────────────────────────

/// Health check response with live engine counters.
#[derive(Debug, Serialize, ToSchema)]
pub struct HealthResponse {
    /// Service status.
    #[schema(example = "ok")]
    pub status: String,
    /// Whether a campaign is currently running.
    #[schema(example = false)]
    pub campaign_running: bool,
    /// Number of jobs in the FailDoom retry queue.
    #[schema(example = 0)]
    pub faildoom: usize,
    /// Number of jobs currently being processed by workers.
    #[schema(example = 0)]
    pub pending_in_flight: usize,
}

/// Email statistics from the database and live counters.
#[derive(Debug, Serialize, ToSchema)]
pub struct StatsResponse {
    /// Emails with status "pending" in the database.
    #[schema(example = 0)]
    pub pending: u64,
    /// Emails successfully sent.
    #[schema(example = 5)]
    pub sent: u64,
    /// Emails permanently failed.
    #[schema(example = 0)]
    pub failed: u64,
    /// Total emails in the database.
    #[schema(example = 5)]
    pub total: u64,
    /// Jobs currently in the FailDoom retry queue.
    #[schema(example = 0)]
    pub faildoom_queue: usize,
    /// Emails sent since last stats reset (live counter).
    #[schema(example = 5)]
    pub live_sent: usize,
    /// Soft failures since last stats reset (live counter).
    #[schema(example = 0)]
    pub live_failed_soft: usize,
    /// Jobs currently being processed by send workers.
    #[schema(example = 0)]
    pub in_flight: usize,
}

/// Response after seeding emails.
#[derive(Debug, Serialize, ToSchema)]
pub struct SeedResponse {
    /// Operation status.
    #[schema(example = "ok")]
    pub status: String,
    /// Number of emails inserted.
    #[schema(example = 5)]
    pub inserted: u64,
    /// Domain used for recipient addresses.
    #[schema(example = "test.local")]
    pub domain: String,
}

/// Generic status response for async operations.
#[derive(Debug, Serialize, ToSchema)]
pub struct StatusResponse {
    /// Operation status.
    #[schema(example = "queued")]
    pub status: String,
}

/// Error response body.
#[derive(Debug, Serialize, ToSchema)]
pub struct ErrorResponse {
    /// Human-readable error message.
    #[schema(example = "something went wrong")]
    pub error: String,
}
