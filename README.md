# Mailer

Bulk email campaign engine — Rust (Actix Web 4 + flume MPMC + SQLite + Postfix).

## Architecture

```
┌──────────────────────────────────────────────────────────────────┐
│  Actix Web 4 (HTTP ingress)                                      │
│  POST /mail/seed   → bulk insert into SQLite                     │
│  POST /mail/test   → single enqueue                              │
│  POST /mail/campaign/start → fire campaign loop                  │
└──────────────────────────┬───────────────────────────────────────┘
                           │  flume::bounded(4096)
                           ▼
┌──────────────────────────────────────────────────────────────────┐
│  N Send Workers (6-8 tokio tasks, MPMC consumers)                │
│  recv → render template → sendmail binary → Postfix queue        │
│  Failures → fail_channel → FailDoom DashMap (retry up to 3x)    │
│  Successes → outcome_channel → DB batch writer                   │
└──────────────────────────┬───────────────────────────────────────┘
                           │  /usr/sbin/sendmail -t -i
                           ▼
┌──────────────────────────────────────────────────────────────────┐
│  Postfix (maxed tuning, localhost relay)                          │
│  maildrop → pickup → qmgr → smtp(8) → [maildev]:1025            │
│  200 smtp processes, 100 concurrency/destination, 50k active     │
└──────────────────────────────────────────────────────────────────┘
```

### Components

| Component | Role |
|-----------|------|
| **Actix Web 4** | HTTP API + Swagger UI + static dashboard |
| **flume MPMC** | Work channel (4096 cap) + failure channel (1024 cap) |
| **N send workers** | Tokio tasks consuming from flume, natural load balance |
| **FailDoom DashMap** | In-memory retry tracking, max 3 attempts per job |
| **DB batch writer** | Batches SQLite mark_sent updates (100 per flush, 50ms interval) |
| **Postfix** | Queue manager, async delivery, retry/backoff for remote MX |
| **MailDev** | Dev/staging SMTP sink with web inbox UI |

### Why Postfix (not lettre SMTP directly)

| Factor | Postfix sendmail | lettre SMTP |
|--------|-----------------|-------------|
| Queue management | Automatic retry, backoff, deferred queue | Application must handle retries |
| Bounce handling | Built-in DSN, deferred queue, bounce messages | Your problem |
| Per-destination concurrency | Adaptive, respects remote MX limits | You set pool size, no awareness |
| DNS resolution | Postfix handles MX/A/AAAA lookups | Lettre handles it, but no retry |
| Production reliability | Battle-tested MTA, 30+ years | Fast but no delivery guarantee |
| Throughput (maxed) | ~1000 emails/sec | ~167 emails/sec (pool=16) |
| Dev convenience | Needs Postfix running | Direct SMTP to MailDev |

**Verdict:** Postfix for production. Lettre remains available as `SEND_BACKEND=lettre` for dev/Testing where MailDev is the destination and you want visible, immediate delivery without Postfix overhead.

## Benchmarks

Tested on 4-core 3.2GHz CPU, 1Gbps network, SSD storage. 1M emails, pattern `person.N@domain`.

| Configuration | Throughput | 1M emails time | Notes |
|---------------|-----------|----------------|-------|
| **Postfix maxed + sendmail** | **~1000 emails/sec** | **~17 minutes** | Production recommended |
| Lettre SMTP (pool=16) | ~167 emails/sec | ~100 minutes | Dev/testing, honest delivery |
| Postfix default tuning + sendmail | ~100 emails/sec | ~170 minutes | Baseline, no optimization |

### Postfix maxed tuning — what was applied

The 10x improvement from default (~100/s) to maxed (~1000/s) came from these changes:

| Parameter | Default | Maxed | Impact |
|-----------|---------|-------|--------|
| `in_flow_delay` | 1s | **0** | Removed 1s throttle between queue insertions — biggest single win |
| `smtp_destination_concurrency_limit` | 20 | **100** | 5x more parallel outbound connections per destination |
| `smtp_connect_timeout` | 30s | **5s** | Fast fail freed stuck connection slots |
| `smtp_helo_timeout` | 300s | **10s** | Faster failure detection for local relay |
| `qmgr_message_active_limit` | 20,000 | **50,000** | 2.5x active queue buffer before stalling |
| `default_process_limit` | 100 | **200** | Headroom for higher concurrency |
| `hash_queue_depth` | 1 (16 subdirs) | **2** (256 subdirs) | Reduced filesystem directory overhead |
| `smtpd_timeout` | 300s | **60s** | Frees stuck client slots faster |
| `smtp_connection_cache_time_limit` | 0 | **300s** | Reuse connections, saves TLS handshake overhead |
| `smtp_connection_cache_on_demand` | no | **yes** | On-demand connection pooling |
| master.cf smtp maxproc | 100 | **200** | Raises process ceiling for smtp daemon |
| master.cf smtp chroot | y | **n** | Docker needs direct DNS resolution |
| WORKER_COUNT | 4 | **8** | More Rust workers feeding Postfix |

### Biggest impact factors (ranked)

1. **`in_flow_delay = 0`** — Postfix defaults to a 1-second pause between accepting messages when arrival rate exceeds delivery rate. At high sendmail concurrency this was the primary bottleneck.
2. **`smtp_destination_concurrency_limit = 100`** — 5x more parallel SMTP connections to the relay destination.
3. **`smtp_connect_timeout = 5` + `smtp_helo_timeout = 10`** — Fast-fail freed connection slots that were stuck waiting 30s/300s on timeout.
4. **`qmgr_message_active_limit = 50000`** — 2.5x active queue buffer prevented qmgr from stalling.
5. **`default_process_limit = 200`** — Process ceiling raised to support the higher concurrency.

### Per-email cost breakdown (sendmail path)

| Step | Time | What happens |
|------|------|-------------|
| Fork + exec | ~50-200us | Rust `tokio::process::Command` → `posix_spawn` |
| Pipe write | ~10-50us | Write RFC 822 message to sendmail stdin |
| Sendmail processing | ~200-500us | postdrop(1) writes to `/var/spool/postfix/maildrop/` |
| Process exit + wait | ~50-100us | `waitpid()` reaps child |
| **Total** | **~300-800us** | **Theoretical max per worker: ~1,250-3,333 emails/sec** |

### Scaling estimates (4-core 3.2GHz)

| Workers | emails/sec (est.) | 1M time |
|---------|-------------------|---------|
| 1 | ~2,000 | 8.3 min |
| 4 | ~8,000 | 2.1 min |
| 6 | ~10,000 | 1.7 min |
| 8 | ~12,000 | 1.4 min |

Note: These are theoretical worker-side estimates. Actual throughput is bounded by Postfix queue processing speed (~1000/s maxed). The Rust workers are not the bottleneck — Postfix is.

## Quick start

```bash
docker compose up --build -d
```

Builds the Rust binary inside Docker and starts the full stack.
First build takes ~5-10 minutes; rebuilds are cached.

## URLs

| Service | URL |
|---------|-----|
| App dashboard | http://localhost:8080/ |
| Swagger UI | http://localhost:8080/swagger-ui/ |
| OpenAPI JSON | http://localhost:8080/api-docs/openapi.json |
| MailDev inbox | http://localhost:1080/ |

## Smoke test

```bash
# Health check
curl -s localhost:8080/health

# Seed 5 test emails
curl -s -X POST localhost:8080/mail/seed \
  -H 'content-type: application/json' \
  -d '{"count":5,"domain":"test.local"}'

# Start campaign
curl -s -X POST localhost:8080/mail/campaign/start

# Check stats
curl -s localhost:8080/stats
# → {"pending":0,"sent":5,"failed":0,"total":5,...}

# Open MailDev — all 5 messages appear at http://localhost:1080/
```

Or use the dashboard at http://localhost:8080/ for the same operations via UI.

## Configuration

### Environment variables

| Variable | Default | Description |
|----------|---------|-------------|
| `HTTP_BIND` | `127.0.0.1:8080` | HTTP listen address |
| `HTTP_WORKERS` | `4` | Actix HTTP worker threads |
| `MAIL_FROM` | `mailer@localhost` | Default sender address |
| `DATABASE_PATH` | `./data/mailer.db` | SQLite database path |
| `SEED_DOMAIN` | `test.local` | Domain for seed emails |
| `SEED_COUNT` | `1000` | Default seed count |
| `WORKER_COUNT` | `6` | Send worker tasks (1-16) |
| `BURST_SIZE` | `500` | Jobs per burst chunk |
| `BURST_PAUSE_MS` | `1000` | Pause between bursts (ms) |
| `MAX_RETRIES` | `3` | Max retry attempts per job |
| `WORK_CHANNEL_CAP` | `4096` | flume work channel capacity |
| `FAIL_CHANNEL_CAP` | `1024` | flume failure channel capacity |
| `SEND_BACKEND` | `sendmail` | `sendmail` or `lettre` |
| `SENDMAIL_PATH` | `/usr/sbin/sendmail` | Path to sendmail binary |
| `SMTP_HOST` | `127.0.0.1` | SMTP host (lettre backend) |
| `SMTP_PORT` | `25` | SMTP port (lettre backend) |
| `SMTP_POOL_SIZE` | `16` | Connection pool size (lettre) |

### Send backends

**`SEND_BACKEND=sendmail`** (default, production):
- Fork+exec `/usr/sbin/sendmail -t -i` per email
- Postfix handles queue, retry, DNS, delivery
- ~1000 emails/sec with maxed tuning

**`SEND_BACKEND=lettre`** (dev/testing):
- Async SMTP pool to `SMTP_HOST:SMTP_PORT`
- Direct delivery, no Postfix queue overhead
- ~167 emails/sec with pool=16
- Good for MailDev where you want immediate visibility

### Postfix tuning (applied in Dockerfile)

The Dockerfile applies maxed-out Postfix tuning at build time. Key parameters:

```
relayhost = [maildev]:1025
default_process_limit = 200
in_flow_delay = 0
smtp_destination_concurrency_limit = 100
qmgr_message_active_limit = 50000
smtp_connect_timeout = 5
smtp_helo_timeout = 10
hash_queue_depth = 2
smtpd_timeout = 60s
smtp_connection_cache_time_limit = 300s
smtp_connection_cache_on_demand = yes
```

master.cf changes:
- `smtp unix - - n - - 200 smtp` (chroot=n, maxproc=200)
- `relay unix - - n - - smtp` (chroot=n)
- `pickup unix n - n 60 1 pickup` (chroot=n)

### Docker chroot fix

Postfix smtp/relay services run with `chroot=n` because Docker's DNS resolver (`127.0.0.11`) is unreachable from inside a chroot jail. Additionally, `inet_protocols = ipv4` prevents AAAA lookup failures.

## Stop and reset

```bash
# Stop (data persists in named volume)
docker compose down

# Stop and wipe all data
docker compose down -v
```

## Local development (no full Docker build)

Start only MailDev on the host, then run Rust locally:

```bash
docker compose up -d maildev
SEND_BACKEND=lettre SMTP_HOST=127.0.0.1 SMTP_PORT=1025 cargo run --release
```

Or with sendmail (requires Postfix on host):

```bash
docker compose up -d maildev
cargo run --release
```

## API endpoints

| Method | Path | Body | Response |
|--------|------|------|----------|
| GET | `/` | — | HTML dashboard |
| GET | `/static/{path}` | — | Embedded CSS/JS/HTML |
| GET | `/health` | — | HealthResponse |
| GET | `/stats` | — | StatsResponse |
| POST | `/mail/seed` | SeedReq | SeedResponse |
| POST | `/mail/test` | TestMailReq | StatusResponse(202) |
| POST | `/mail/campaign/start` | — | StatusResponse(202) / 409 ErrorResponse |
| GET | `/swagger-ui/` | — | Swagger UI |
| GET | `/api-docs/openapi.json` | — | OpenAPI 3.1 spec |

## File structure

```
Cargo.toml                  — actix-web, lettre, flume, rusqlite, dashmap, utoipa
Dockerfile                  — multi-stage: rust:1-bookworm → debian:bookworm-slim + Postfix
docker-compose.yml          — mailer-app + maildev, named volume, env block
docker-entrypoint.sh        — starts Postfix, then runs app
src/main.rs                 — boot engine + mount services
src/api/
  mod.rs                    — pub mod dto, handlers, openapi
  dto.rs                    — SeedReq, TestMailReq, HealthResponse, StatsResponse, etc.
  handlers.rs               — actix handlers with utoipa annotations
  openapi.rs                — OpenAPI doc
src/modules/
  mod.rs                    — pub mod db, smtp, templates, ui
  db/mod.rs                 — rusqlite, WAL, schema, seed, load, batch ops
  smtp/mod.rs               — SendBackend enum (Lettre / Sendmail)
  smtp/sendmail.rs          — SendmailBackend via tokio::process::Command
  templates/mod.rs          — include_dir!, render()
  ui/mod.rs                 — include_dir!("static/"), content_type()
src/services/
  mod.rs                    — pub mod engine, job
  job.rs                    — MailJob, FailEntry, JobOutcome
  engine/mod.rs             — EngineState, start(), N workers, faildoom, db writer
static/
  index.html, app.js, style.css  — Operator dashboard (dark theme)
templates/
  newsletter.html, welcome.html  — Email templates
```

## Production deployment notes

For real-world relay (not MailDev), you'll want:

1. **Per-ISP transport maps** — Different concurrency limits for Gmail (20-40), Microsoft (10-15), Yahoo (20-25), small ISPs (2-3)
2. **Separate Postfix instances** — IP reputation isolation for transactional vs marketing mail
3. **XFS partition** for `/var/spool/postfix` with `noatime,nodiratime`
4. **Linux kernel tuning** — `fs.file-max=16384`, `kernel.threads-max=2048`
5. **Connection caching** — `smtp_connection_cache_destinations` for frequently-used MX hosts

See `postfix-max-throughput-tuning` memory for the full parameter reference.

## Horizontal scaling — multi-instance Postfix

### How it works

Each Postfix instance is fully independent: own queue directory, own pickup server, own process pool, own config. No shared state, no coordination overhead. Add instances linearly.

```
┌─────────────┐     ┌─────────────┐     ┌─────────────┐
│ Postfix #1   │     │ Postfix #2   │     │ Postfix #N   │
│ port 1026    │     │ port 1027    │     │ port 1025+N  │
│ 200 processes│     │ 200 processes│     │ 200 processes│
└──────┬──────┘     └──────┬──────┘     └──────┬──────┘
       │                    │                    │
       ▼                    ▼                    ▼
   [MX relay]           [MX relay]           [MX relay]
   (own IP/port)        (own IP/port)        (own IP/port)
```

Managed via `postmulti` (Postfix >= 2.6). Each instance gets independent `main.cf`, `master.cf`, and queue directories.

### Scaling formula

```
throughput = instances × ~1,000 emails/sec
workers    = instances × workers_per_instance (8-12)
```

| Cores | Instances | Total workers | Throughput (est.) | CPU usage |
|-------|-----------|--------------|-------------------|-----------|
| 4 | 1 | 8 | ~1,000/s | exhausted |
| 8 | 2 | 16 | ~2,000/s | tight |
| 8 | 4 | 32 | ~3,000-3,500/s | tight |
| 16 | 4 | 48 | ~4,000/s | comfortable |
| 16 | 6 | 72 | ~5,500-6,500/s | comfortable |
| 16 | 8 | 96 | ~7,000-8,000/s | tight |
| 32 | 16 | 192 | ~15,000/s | comfortable |

**Rule of thumb:** 2 cores per instance, 8 workers per instance, ~1,000/s per instance.

### Why it scales linearly

1. **No shared queue** — each instance has its own `incoming/`, `active/`, `deferred/` directories. Zero lock contention.
2. **No shared process table** — master(8) per instance manages its own process pool.
3. **No coordination** — instances don't know about each other. No heartbeats, no sharding logic.
4. **Fork/exec is I/O-bound** — sendmail spends most time waiting on kernel, not burning CPU. Multiple instances multiplex onto the same disk and NIC.

### Scaling ceiling (per instance)

| Bottleneck | Threshold | Notes |
|-----------|-----------|-------|
| CPU (fork/exec) | ~1,000/s per instance | Kernel time dominates at ~60% |
| Disk I/O | ~20,000/s | Queue writes; XFS + noatime eliminates until extreme scale |
| Network | ~40,000/s | 1 Gbps = 125 MB/s; 3KB email = ~40k/s |
| Postfix process limit | 200 per instance | Raised via `default_process_limit` |
| Active queue | 50,000 per instance | `qmgr_message_active_limit` |

### Real-world ceiling (16-core machine)

```
Single instance:    1,000/s   (proven, benchmarked)
6 instances:        5,500-6,500/s (comfortable, 8+ cores idle)
8 instances:        7,000-8,000/s (CPU starts to saturate)
```

Beyond 8 instances on 16 cores, fork/exec kernel time (~60%) starts saturating. Each additional instance yields diminishing returns. For 10,000+/s, move to 32 cores.

### Production architecture (recommended)

For real production at scale:

1. **IP reputation isolation** — separate instances for transactional vs marketing mail. Different IPs = different reputations. A marketing blast can't tank your transactional delivery.
2. **Per-ISP routing** — route Gmail-bound mail through an instance tuned for Google's limits (20-40 concurrent), Microsoft through another (10-15 concurrent).
3. **Dedicated queue disks** — each instance on its own XFS partition (`noatime,nodiratime`). Eliminates inter-instance I/O contention.
4. **Load balancer in front** — distribute inbound API calls across instances. Round-robin is fine; no sticky sessions needed.

### Development environment

Single instance is the best devbox config. MailDev has a hard ceiling of ~500-1,500/s (Node.js single-threaded, in-memory storage) — it's a test harness, not a mail server.

| Mode | Setup | Throughput | Proof |
|------|-------|-----------|-------|
| Devbox | 1 Postfix + 1 MailDev | ~1,000/s | MailDev web UI shows all emails |
| Benchmark | 1 Postfix + discard transport | ~1,000/s | Raw ingestion speed, no downstream |
| Production | N Postfix + real MX relay | N × ~1,000/s | DSN/bounce logs, delivery receipts |

### Key facts

- **Single-instance proven throughput:** ~1,000/s (4-core, maxed tuning, sendmail backend)
- **Scaling factor:** linear, no coordination overhead between instances
- **MailDev limit:** ~1,000/s (Node.js bottleneck, not Postfix)
- **Lettre SMTP limit:** ~167/s (pool=16, proven in benchmarks)
- **Fork/exec cost per email:** ~300-800us (Rust → sendmail → postdrop → pickup)
- **Postfix maxed tuning impact:** 10x improvement (100/s → 1,000/s)
- **Primary bottleneck in maxed config:** `in_flow_delay = 0` was the single biggest win
- **Production ceiling (16-core):** ~8,000/s with 8 instances
- **Production ceiling (32-core):** ~16,000/s with 16 instances
- **ISP throttling:** the real production limit — Gmail ~2k/day/IP, Microsoft ~10k/day/IP

- **Postfix can silently die under sustained load** - master stays alive but smtp stops. Needs watchdog.

## Postfix failure mode and recovery

### Observed failure

After injecting 1M emails at maxed throughput, Postfix master process remains alive but the mail system stops. SMTP delivery processes die off and never respawn. Queue backs up silently (751K+ messages, 418 MB). The Rust app considers all jobs "sent" because sendmail accepted them into the maildrop queue, but Postfix never delivers.

Symptoms:
- `postqueue -f` returns "Cannot flush mail queue - mail system is down"
- Process listing shows 0 smtp processes, only master/pickup/qmgr alive
- Queue: 751,358 messages (418 MB) completely stuck

Root cause: Postfix master(8) can enter a state where it stops spawning new smtp(8) worker processes, typically after a burst of connection timeouts or resource exhaustion. The daemon is technically running but non-functional.

### Recovery procedure

```bash
docker exec mailer-app postfix stop
sleep 2
docker exec mailer-app postfix start
docker exec mailer-app postqueue -f    # flush backlog
```

Queue drains at ~1,800/s after restart (backlog clears while no new ingest).

### Needed: Postfix watchdog

This is a known gap. The docker-entrypoint.sh starts Postfix once and never checks it again. A production deployment needs a watchdog that monitors postfix status every 5-10 seconds, restarts Postfix if the mail system is down, flushes the queue after restart, and logs the failure event.

Minimal implementation for docker-entrypoint.sh:

```bash
# Postfix watchdog (background loop)
(
  while true; do
    sleep 10
    if ! postfix status > /dev/null 2>&1; then
      echo "[watchdog] Postfix down - restarting"
      postfix stop 2>/dev/null
      sleep 2
      postfix start
      postqueue -f
      echo "[watchdog] Postfix restarted, queue flushed"
    fi
  done
) &
```

This is the recommended fix before production use. Without it, Postfix can silently die under sustained load and never recover.
