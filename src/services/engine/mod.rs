use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use dashmap::DashMap;
use tokio::sync::Mutex;
use tokio::time::sleep;

use crate::modules::db::{Db, Stats};
use crate::modules::smtp::SendBackend;
use crate::modules::templates;
use crate::services::job::{FailEntry, JobOutcome, MailJob};

pub struct LiveStats {
    pub sent: AtomicUsize,
    pub failed_soft: AtomicUsize,
}

pub struct EngineConfig {
    pub burst_size: usize,
    pub burst_pause_ms: u64,
    pub max_retries: u8,
}

pub struct EngineState {
    pub work_tx: flume::Sender<MailJob>,
    pub fail_tx: flume::Sender<(MailJob, String)>,
    pub out_tx: flume::Sender<JobOutcome>,
    pub pending: Arc<AtomicUsize>,
    pub faildoom: Arc<DashMap<i64, FailEntry>>,
    pub campaign_running: Arc<AtomicBool>,
    pub live: Arc<LiveStats>,
    pub db: Arc<Mutex<Db>>,
    pub backend: SendBackend,
    pub cfg: EngineConfig,
}

pub fn start(
    state: Arc<EngineState>,
    work_rx: flume::Receiver<MailJob>,
    fail_rx: flume::Receiver<(MailJob, String)>,
    out_rx: flume::Receiver<JobOutcome>,
) {
    let worker_count = std::env::var("WORKER_COUNT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(6)
        .clamp(1, 16);

    // Spawn N send workers — each gets a clone of the Arc
    for i in 0..worker_count {
        let rx = work_rx.clone();
        let state = state.clone();

        tokio::spawn(async move {
            tracing::info!(worker = i, "send worker started");
            loop {
                match rx.recv_async().await {
                    Ok(job) => {
                        let rendered = if let Some(ref body) = job.body {
                            body.clone()
                        } else {
                            let pairs: Vec<(&str, &str)> =
                                job.vars.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
                            match templates::render(&job.template, &pairs) {
                                Ok(r) => r,
                                Err(e) => {
                                    tracing::error!(worker = i, job_id = job.id, error = %e, "render failed");
                                    let _ = state.fail_tx.send_async((job, e)).await;
                                    state.pending.fetch_sub(1, Ordering::SeqCst);
                                    continue;
                                }
                            }
                        };

                        match state.backend.send(&job.from, &job.to, &job.subject, &rendered).await {
                            Ok(()) => {
                                state.live.sent.fetch_add(1, Ordering::Relaxed);
                                let _ = state.out_tx.send_async(JobOutcome::Sent { id: job.id }).await;
                            }
                            Err(e) => {
                                state.live.failed_soft.fetch_add(1, Ordering::Relaxed);
                                let _ = state.fail_tx.send_async((job, e)).await;
                            }
                        }
                        state.pending.fetch_sub(1, Ordering::SeqCst);
                    }
                    Err(_) => {
                        tracing::info!(worker = i, "work channel closed, worker exiting");
                        break;
                    }
                }
            }
        });
    }

    // FailDoom collector
    let faildoom = state.faildoom.clone();
    let fail_rx_c = fail_rx.clone();
    tokio::spawn(async move {
        tracing::info!("faildoom collector started");
        loop {
            match fail_rx_c.recv_async().await {
                Ok((job, err)) => {
                    let id = job.id;
                    let mut entry = faildoom.entry(id).or_insert_with(|| FailEntry {
                        job: job.clone(),
                        retries: 0,
                        last_error: err.clone(),
                    });
                    entry.retries = entry.retries.saturating_add(1);
                    entry.last_error = err;
                    entry.job.attempts = entry.job.attempts.saturating_add(1);
                }
                Err(_) => {
                    tracing::info!("fail channel closed, collector exiting");
                    break;
                }
            }
        }
    });

    // Outcome / DB writer — batches sent updates
    let out_rx_c = out_rx.clone();
    let db_writer = state.db.clone();
    let batch_cap = 100;
    tokio::spawn(async move {
        tracing::info!("db writer started");
        let mut buf: Vec<i64> = Vec::with_capacity(batch_cap);
        let mut interval = tokio::time::interval(Duration::from_millis(50));
        loop {
            tokio::select! {
                recv = out_rx_c.recv_async() => {
                    match recv {
                        Ok(JobOutcome::Sent { id }) => {
                            buf.push(id);
                            if buf.len() >= batch_cap {
                                let ids: Vec<i64> = buf.drain(..).collect();
                                let db = db_writer.lock().await;
                                if let Err(e) = db.mark_sent_batch(&ids) {
                                    tracing::error!(error = %e, "batch mark_sent failed");
                                }
                            }
                        }
                        Ok(JobOutcome::Failed { .. }) => {
                            // failures handled by faildoom collector via fail_tx
                        }
                        Err(_) => {
                            // flush remaining
                            if !buf.is_empty() {
                                let ids: Vec<i64> = buf.drain(..).collect();
                                let db = db_writer.lock().await;
                                if let Err(e) = db.mark_sent_batch(&ids) {
                                    tracing::error!(error = %e, "final mark_sent failed");
                                }
                            }
                            tracing::info!("outcome channel closed, db writer exiting");
                            break;
                        }
                    }
                }
                _ = interval.tick() => {
                    if !buf.is_empty() {
                        let ids: Vec<i64> = buf.drain(..).collect();
                        let db = db_writer.lock().await;
                        if let Err(e) = db.mark_sent_batch(&ids) {
                            tracing::error!(error = %e, "periodic mark_sent failed");
                        }
                    }
                }
            }
        }
    });

    tracing::info!(workers = worker_count, "engine started");
}

impl EngineState {
    pub async fn run_campaign(self: &Arc<Self>) -> Result<String, String> {
        // Single-flight guard
        if self.campaign_running.swap(true, Ordering::SeqCst) {
            return Err("campaign already running".into());
        }

        let max_retries = self.cfg.max_retries;
        let burst_size = self.cfg.burst_size;
        let burst_pause = Duration::from_millis(self.cfg.burst_pause_ms);

        let result = self.run_inner(max_retries, burst_size, burst_pause).await;

        self.campaign_running.store(false, Ordering::SeqCst);

        result
    }

    async fn run_inner(
        &self,
        max_retries: u8,
        burst_size: usize,
        burst_pause: Duration,
    ) -> Result<String, String> {
        // Load pending into memory
        let jobs = {
            let db = self.db.lock().await;
            db.load_pending(max_retries)
                .map_err(|e| format!("load pending: {e}"))?
        };

        let total = jobs.len();
        tracing::info!(total = total, "campaign: starting main pass");

        // Main pass — burst chunks
        for chunk in jobs.chunks(burst_size) {
            for job in chunk {
                self.pending.fetch_add(1, Ordering::SeqCst);
                if let Err(e) = self.work_tx.send_async(job.clone()).await {
                    tracing::error!(error = %e, "work channel closed during campaign");
                    self.pending.fetch_sub(1, Ordering::SeqCst);
                    break;
                }
            }
            // Wait for in-flight to drain
            while self.pending.load(Ordering::SeqCst) > 0 {
                sleep(Duration::from_millis(10)).await;
            }
            // Breath
            sleep(burst_pause).await;
        }

        // Collect counts from live stats
        let sent_count = self.live.sent.swap(0, Ordering::Relaxed);
        let fail_count = self.live.failed_soft.swap(0, Ordering::Relaxed);

        tracing::info!(
            sent = sent_count,
            failed = fail_count,
            "campaign: main pass complete"
        );

        // Retry pass
        let mut retry_round = 0u8;
        loop {
            let retry_jobs: Vec<MailJob> = self
                .faildoom
                .iter()
                .filter(|e| e.retries() < max_retries)
                .map(|e| e.value().job.clone())
                .collect();

            if retry_jobs.is_empty() {
                break;
            }

            retry_round += 1;
            tracing::info!(
                retry_round = retry_round,
                count = retry_jobs.len(),
                "retry pass"
            );

            // Remove entries from faildoom before requeue
            let retry_ids: Vec<i64> = retry_jobs.iter().map(|j| j.id).collect();
            for id in &retry_ids {
                self.faildoom.remove(id);
            }

            // Bump attempts in DB
            {
                let db = self.db.lock().await;
                if let Err(e) = db.bump_attempts_batch(&retry_ids) {
                    tracing::error!(error = %e, "bump attempts failed");
                }
            }

            // Feed retry jobs in smaller bursts
            for chunk in retry_jobs.chunks(100.min(burst_size)) {
                for job in chunk {
                    self.pending.fetch_add(1, Ordering::SeqCst);
                    if let Err(e) = self.work_tx.send_async(job.clone()).await {
                        tracing::error!(error = %e, "work channel closed during retry");
                        self.pending.fetch_sub(1, Ordering::SeqCst);
                        break;
                    }
                }
                while self.pending.load(Ordering::SeqCst) > 0 {
                    sleep(Duration::from_millis(10)).await;
                }
                sleep(burst_pause).await;
            }

            if retry_round >= 10 {
                tracing::warn!("retry round limit reached, stopping");
                break;
            }
        }

        // Mark permanently failed — collect owned data to avoid borrow issues
        let permanent_failures: Vec<(i64, String)> = self
            .faildoom
            .iter()
            .filter(|e| e.retries() >= max_retries)
            .map(|e| (e.job.id, e.last_error.clone()))
            .collect();

        if !permanent_failures.is_empty() {
            let count = permanent_failures.len();
            let db = self.db.lock().await;
            let failure_refs: Vec<(i64, &str)> = permanent_failures
                .iter()
                .map(|(id, err)| (*id, err.as_str()))
                .collect();
            if let Err(e) = db.mark_failed_batch(&failure_refs) {
                tracing::error!(error = %e, "mark permanent failures failed");
            }
            tracing::info!(count = count, "permanently failed jobs marked");
        }

        // Clean up permanent failures from map
        let permanent_ids: Vec<i64> = self
            .faildoom
            .iter()
            .filter(|e| e.retries() >= max_retries)
            .map(|e| e.job.id)
            .collect();
        for id in permanent_ids {
            self.faildoom.remove(&id);
        }

        Ok(format!(
            "campaign complete: {total} jobs, {sent_count} sent, {fail_count} soft failures"
        ))
    }

    pub fn backend_from(&self) -> String {
        "mailer@localhost".into()
    }

    pub fn is_running(&self) -> bool {
        self.campaign_running.load(Ordering::SeqCst)
    }

    pub fn faildoom_count(&self) -> usize {
        self.faildoom.len()
    }

    pub async fn db_stats(&self) -> Result<Stats, String> {
        let db = self.db.lock().await;
        db.stats()
    }
}
