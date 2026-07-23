#!/bin/bash
set -e

# Start Postfix — relay is configured via postconf in Dockerfile
postfix start 2>/dev/null || true

# Brief settle for pickup daemon
sleep 0.5

# Postfix watchdog — restarts Postfix if the mail system silently dies under load.
# Postfix master(8) can stop spawning smtp(8) processes after sustained high throughput,
# leaving the queue stuck while the daemon is technically alive.
(
  while true; do
    sleep 10
    if ! postfix status > /dev/null 2>&1; then
      echo "[watchdog] Postfix down - restarting"
      postfix stop 2>/dev/null || true
      sleep 2
      postfix start 2>/dev/null || true
      postqueue -f 2>/dev/null || true
      echo "[watchdog] Postfix restarted, queue flushed"
    fi
  done
) &

exec "$@"
