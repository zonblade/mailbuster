/* Mailer Console — vanilla JS, zero deps */

const log = document.getElementById('log');
const btn = document.getElementById('btn-campaign');

function appendLog(msg) {
  const ts = new Date().toLocaleTimeString();
  log.textContent = `[${ts}] ${msg}\n` + log.textContent;
}

async function api(method, path, body) {
  const opts = { method, headers: {} };
  if (body) {
    opts.headers['Content-Type'] = 'application/json';
    opts.body = JSON.stringify(body);
  }
  const res = await fetch(path, opts);
  const json = await res.json();
  return { status: res.status, json };
}

// ── Stats polling ──────────────────────────────────────────

async function refreshStats() {
  try {
    const { json } = await api('GET', '/stats');
    document.getElementById('s-pending').textContent = json.pending ?? '-';
    document.getElementById('s-sent').textContent = json.sent ?? '-';
    document.getElementById('s-failed').textContent = json.failed ?? '-';
    document.getElementById('s-total').textContent = json.total ?? '-';
    document.getElementById('s-inflight').textContent = json.in_flight ?? '-';
    document.getElementById('s-faildoom').textContent = json.faildoom_queue ?? '-';

    // Update campaign button state
    if (json.in_flight > 0) {
      btn.disabled = true;
      document.getElementById('campaign-status').textContent = 'running...';
    } else {
      btn.disabled = false;
      document.getElementById('campaign-status').textContent = '';
    }
  } catch {
    document.getElementById('health-badge').className = 'badge badge-err';
    document.getElementById('health-badge').textContent = 'unreachable';
  }
}

// ── Health poll ────────────────────────────────────────────

async function refreshHealth() {
  try {
    const { json } = await api('GET', '/health');
    const badge = document.getElementById('health-badge');
    if (json.status === 'ok' && !json.campaign_running) {
      badge.className = 'badge badge-ok';
      badge.textContent = 'healthy';
    } else if (json.campaign_running) {
      badge.className = 'badge badge-loading';
      badge.textContent = 'campaign running';
    } else {
      badge.className = 'badge badge-err';
      badge.textContent = json.status;
    }
  } catch {
    // handled above
  }
}

// ── Actions ────────────────────────────────────────────────

async function startCampaign() {
  btn.disabled = true;
  document.getElementById('campaign-status').textContent = 'starting...';
  try {
    const { status, json } = await api('POST', '/mail/campaign/start');
    appendLog(`POST /mail/campaign/start → ${status}: ${JSON.stringify(json)}`);
    if (status === 409) {
      btn.disabled = false;
      document.getElementById('campaign-status').textContent = 'already running';
    }
  } catch (e) {
    appendLog(`ERROR: ${e}`);
    btn.disabled = false;
  }
}

async function seedEmails(e) {
  e.preventDefault();
  const body = {
    count: parseInt(document.getElementById('seed-count').value) || 100,
    domain: document.getElementById('seed-domain').value,
    sender: document.getElementById('seed-sender').value,
  };
  try {
    const { status, json } = await api('POST', '/mail/seed', body);
    appendLog(`POST /mail/seed → ${status}: ${JSON.stringify(json)}`);
  } catch (e) {
    appendLog(`ERROR: ${e}`);
  }
  return false;
}

async function sendTest(e) {
  e.preventDefault();
  const body = {
    to: document.getElementById('test-to').value,
    subject: document.getElementById('test-subject').value,
    body: document.getElementById('test-body').value,
  };
  try {
    const { status, json } = await api('POST', '/mail/test', body);
    appendLog(`POST /mail/test → ${status}: ${JSON.stringify(json)}`);
  } catch (e) {
    appendLog(`ERROR: ${e}`);
  }
  return false;
}

// ── Init ───────────────────────────────────────────────────

refreshStats();
refreshHealth();
setInterval(() => { refreshStats(); refreshHealth(); }, 1500);
