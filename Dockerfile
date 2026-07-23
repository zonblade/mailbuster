# ── Stage 1: build ────────────────────────────────────────────
FROM rust:1-bookworm AS builder

WORKDIR /src

COPY Cargo.toml Cargo.lock ./
COPY src/ src/
COPY templates/ templates/
COPY static/ static/

RUN cargo build --release

# ── Stage 2: runtime ─────────────────────────────────────────
FROM debian:bookworm-slim

ENV DEBIAN_FRONTEND=noninteractive

# Preseed Postfix to avoid interactive prompts during install
RUN echo "postfix postfix/mailname string mailer" | debconf-set-selections \
    && echo "postfix postfix/main_mailer_type string 'Local only'" | debconf-set-selections \
    && apt-get update \
    && apt-get install -y --no-install-recommends \
       ca-certificates curl postfix \
    && rm -rf /var/lib/apt/lists/*

# Postfix: relay all outbound mail to MailDev container on port 1025
# Maxed-out tuning for high throughput:
RUN postconf -e "relayhost = [maildev]:1025" \
    && postconf -e "myhostname = mailer" \
    && postconf -e "mydomain = mailer.local" \
    && postconf -e "myorigin = mydomain" \
    && postconf -e "mydestination = localhost" \
    && postconf -e "mynetworks = 127.0.0.0/8 [::ffff:127.0.0.0]/104 [::1]/128" \
    && postconf -e "inet_interfaces = loopback-only" \
    && postconf -e "inet_protocols = ipv4" \
    && postconf -e "mailbox_size_limit = 0" \
    && postconf -e "message_size_limit = 0" \
    && postconf -e "compatibility_level = 3.6" \
    \
    && echo "# ── Maxed throughput tuning ──" \
    && postconf -e "default_process_limit = 200" \
    && postconf -e "in_flow_delay = 0" \
    && postconf -e "smtp_connect_timeout = 5" \
    && postconf -e "smtp_helo_timeout = 10" \
    && postconf -e "smtp_destination_concurrency_limit = 100" \
    && postconf -e "initial_destination_concurrency = 20" \
    && postconf -e "qmgr_message_active_limit = 50000" \
    && postconf -e "hash_queue_depth = 2" \
    && postconf -e "smtp_connection_cache_time_limit = 300s" \
    && postconf -e "smtp_connection_cache_on_demand = yes" \
    && postconf -e "minimal_backoff_time = 300s" \
    && postconf -e "maximal_backoff_time = 4000s" \
    && postconf -e "smtpd_timeout = 60s" \
    \
    && echo "# ── master.cf: disable chroot for smtp/relay/pickup (Docker needs DNS) ──" \
    && sed -i 's/^smtp      unix  -       -       y       -       -       smtp$/smtp      unix  -       -       n       -       -       smtp/' /etc/postfix/master.cf \
    && sed -i 's/^relay     unix  -       -       y       -       -       smtp$/relay     unix  -       -       n       -       -       smtp/' /etc/postfix/master.cf \
    && sed -i 's/^pickup    unix  n       -       y       60      1       pickup$/pickup    unix  n       -       n       60      1       pickup/' /etc/postfix/master.cf \
    \
    && echo "# ── master.cf: raise smtp maxproc to 200 ──" \
    && sed -i '/^smtp      unix  -       -       n       -       -       smtp$/s/  -       -       smtp$/  200     -       smtp/' /etc/postfix/master.cf

COPY --from=builder /src/target/release/mailer /app/mailer
COPY docker-entrypoint.sh /docker-entrypoint.sh
RUN chmod +x /docker-entrypoint.sh

RUN mkdir -p /data && chmod 777 /data

ENV DATABASE_PATH=/data/mailer.db
ENV HTTP_BIND=0.0.0.0:8080
ENV SEND_BACKEND=sendmail
ENV SENDMAIL_PATH=/usr/sbin/sendmail

EXPOSE 8080

HEALTHCHECK --interval=10s --timeout=3s --start-period=10s --retries=3 \
    CMD curl -fsS http://127.0.0.1:8080/health || exit 1

ENTRYPOINT ["/docker-entrypoint.sh"]
CMD ["/app/mailer"]
