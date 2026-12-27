/** Print job API v1, Node 18+ and same-origin browsers. No dependencies.
 * No retries, redirects, shared request queue, or hidden machine actions.
 * Display review.summary verbatim; return that exact text only after approval.
 */
export class ApiError extends Error {
  constructor(status, message, sent = null) {
    super(message);
    this.status = status;
    this.sent = sent === false ? false : null;
  }
}
const MAX_RESPONSE = 16 * 1024 * 1024;
const MAX_UPLOAD = 200 * 1024 * 1024;
const terminal = new Set(['done', 'cancelled', 'failed', 'ended']);
export function segment(value) {
  if (typeof value !== 'string' || !value || value === '.' || value === '..') {
    throw new TypeError('Use a nonempty opaque id, not a dot path segment.');
  }
  return encodeURIComponent(value);
}

export class Client {
  #pending = new Map();
  constructor(baseURL, { authorization = null, timeout = 15000 } = {}) {
    const base = new URL(baseURL);
    if (!['http:', 'https:'].includes(base.protocol) || base.username || base.password || base.search || base.hash) {
      throw new TypeError('Use an HTTP(S) base URL without credentials, query or fragment.');
    }
    if (!Number.isFinite(timeout) || timeout <= 0 || timeout > 300000) {
      throw new RangeError('Choose a timeout above 0 and at most 300000 milliseconds.');
    }
    this.base = base.href.replace(/\/$/, '');
    this.authorization = authorization;
    this.timeout = timeout;
  }
  async request(method, path, { query, body, contentType, headers = {}, raw = false } = {}) {
    const url = new URL(this.base + path);
    for (const [key, value] of Object.entries(query || {})) {
      if (value !== null && value !== undefined) url.searchParams.set(key, String(value));
    }
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), this.timeout);
    try {
      const reply = await fetch(url, {
        method, body, redirect: 'error', signal: controller.signal,
        headers: { Accept: 'application/json', ...(this.authorization ? { Authorization: this.authorization } : {}),
          ...(contentType ? { 'Content-Type': contentType } : {}), ...headers },
      });
      // Stream with a cap, rather than calling arrayBuffer() on an unbounded peer.
      let bytes = new Uint8Array(65536);
      let size = 0;
      if (reply.body) {
        const reader = reply.body.getReader();
        try {
          while (true) {
            const { value, done } = await reader.read();
            if (done) break;
            size += value.byteLength;
            if (size > MAX_RESPONSE) {
              await reader.cancel();
              throw new ApiError(reply.status, 'Service answer exceeded the client limit. Read fresh status.');
            }
            if (size > bytes.byteLength) {
              const grown = new Uint8Array(Math.min(MAX_RESPONSE, Math.max(size, bytes.byteLength * 2)));
              grown.set(bytes);
              bytes = grown;
            }
            bytes.set(value, size - value.byteLength);
          }
        } finally { reader.releaseLock(); }
      }
      const text = new TextDecoder().decode(bytes.subarray(0, size));
      if (!reply.ok) {
        let detail = {};
        try { detail = JSON.parse(text) || {}; } catch { /* fixed fallback */ }
        throw new ApiError(reply.status, detail.error || 'Service refused the request. Read fresh status.', detail.sent);
      }
      if (raw) return bytes.slice(0, size);
      if (reply.status === 204) return null;
      try { return JSON.parse(text); }
      catch { throw new ApiError(reply.status, 'Service answer was not JSON. Read fresh status before another action.'); }
    } catch (error) {
      if (error instanceof ApiError) throw error;
      throw new ApiError(null, 'No answer from the service. Read fresh status and check the printer before another action.');
    } finally { clearTimeout(timer); }
  }
  json(method, path, value, options = {}) {
    const body = JSON.stringify(value);
    if (new TextEncoder().encode(body).length > 4096) throw new RangeError('Use a JSON request of at most 4096 bytes.');
    return this.request(method, path, { ...options, body, contentType: 'application/json' });
  }
  list() { return this.request('GET', '/api/v1/printers'); }
  prepare(printer, content, { contentType = 'model/3mf', ...fields } = {}) {
    if (Object.keys(fields).some(k => !['name', 'printer_profile', 'print_profile', 'filament_profile', 'plate'].includes(k))) {
      throw new TypeError('Use documented preparation fields.');
    }
    if (!(content instanceof Uint8Array) || !content.byteLength || content.byteLength > MAX_UPLOAD) {
      throw new RangeError('Supply between 1 byte and 200 MiB as a Uint8Array.');
    }
    return this.request('POST', '/api/v1/jobs', { query: { printer, ...fields }, body: content, contentType });
  }
  job(id) { return this.request('GET', '/api/v1/jobs/' + segment(id)); }
  jobs(printer = null) { return this.request('GET', '/api/v1/jobs', { query: { printer } }); }
  async wait(id, { seconds = 300, interval = 1 } = {}) {
    if (!Number.isFinite(seconds) || seconds <= 0 || seconds > 3600 || !Number.isFinite(interval) || interval < 0.1 || interval > 60) {
      throw new RangeError('Choose 0–3600 seconds and a 0.1–60 second polling interval.');
    }
    const deadline = performance.now() + seconds * 1000;
    while (true) {
      const job = await this.job(id);
      if (!job || typeof job.state !== 'string') throw new ApiError(null, 'Service job answer was incomplete. Read fresh status.');
      if (terminal.has(job.state)) return job;
      const remaining = deadline - performance.now();
      if (remaining <= 0) throw new Error('Job is still pending. Read fresh status; no action was sent by wait.');
      await new Promise(resolve => setTimeout(resolve, Math.min(interval * 1000, remaining)));
    }
  }
  async #review(path, intent, target) {
    const c = await this.json('POST', path, intent);
    if (!c || typeof c !== 'object' || ['id', 'summary', 'action', 'printer'].some(key => typeof c[key] !== 'string' || !c[key]) ||
        c.id.length > 256 || c.summary.length > 65536 || !Number.isSafeInteger(c.expires_at) || c.expires_at < 0 || !Object.hasOwn(c, 'job')) {
      throw new ApiError(null, 'Service review was incomplete. Read fresh status and request a new review.');
    }
    if (['start', 'cancel'].includes(c.action) && (typeof c.job !== 'string' || !c.job)) {
      throw new ApiError(null, 'Service review did not name a job. Prepare and review the job again.');
    }
    if (c.action !== (intent.action || 'start') || c.printer !== intent.printer || (intent.job != null && c.job !== intent.job)) {
      throw new ApiError(null, 'Service review did not match the requested action. Read fresh status.');
    }
    const review = Object.freeze({ id: c.id, summary: c.summary, action: c.action, printer: c.printer, job: c.job, expires_at: c.expires_at });
    target ||= ['start', 'cancel'].includes(c.action) ? `/api/v1/jobs/${segment(c.job)}/${c.action}` : `/api/v1/printers/${segment(c.printer)}/${c.action}`;
    if (this.#pending.size >= 128) this.#pending.delete(this.#pending.keys().next().value);
    this.#pending.set(review, target);
    return review;
  }
  review(action, printer, job = null) {
    if (!['start', 'cancel', 'stop', 'pause', 'resume', 'clear'].includes(action) || ['start', 'cancel'].includes(action) !== (job !== null)) {
      throw new TypeError('Use a supported action; supply a job for Start or Cancel only.');
    }
    return this.#review('/api/v1/confirmations', { action, printer, job });
  }
  async confirm(review, reviewedText) {
    if (!this.#pending.has(review) || typeof reviewedText !== 'string' || reviewedText !== review.summary) {
      throw new TypeError('Display and approve a fresh review, then return its exact summary text.');
    }
    const path = this.#pending.get(review);
    this.#pending.delete(review); // Even a failed or uncertain request cannot be retried.
    // Web Crypto is built in on current Node and in secure browser contexts.
    const random = globalThis.crypto || (await import('node:crypto')).webcrypto;
    const header = Array.from(random.getRandomValues(new Uint8Array(32)), n => n.toString(16).padStart(2, '0')).join('');
    return this.json('POST', path, { confirmation: review.id }, { headers: { 'Plugin-Confirmation': header } });
  }
  start(review, reviewedText) {
    if (review.action !== 'start') throw new TypeError('Request a Start review for this job first.');
    return this.confirm(review, reviewedText);
  }
  stop(review, reviewedText) {
    if (review.action !== 'stop') throw new TypeError('Request a Stop review for this printer first.');
    return this.confirm(review, reviewedText);
  }
  queue({ details = false } = {}) { return this.request('GET', '/api/v1/queue', { query: { details } }); }
  queueAdd(job, target, { profile = null, kind = null, copies } = {}) {
    return this.json('POST', '/api/v1/queue', { job, target, profile, kind, ...(copies === undefined ? {} : { copies }) });
  }
  queueMove(id, position) { return this.json('POST', `/api/v1/queue/${segment(id)}/move`, { position }); }
  queueRemove(id, { unstartedCopies = false } = {}) {
    return this.request('DELETE', '/api/v1/queue/' + segment(id), { query: unstartedCopies ? { copies: 'unstarted' } : {} });
  }
  proposals({ details = false } = {}) { return this.request('GET', '/api/v1/queue/proposals', { query: { details } }); }
  queueReview(id, printer) {
    const prefix = '/api/v1/queue/' + segment(id);
    return this.#review(prefix + '/confirmations', { printer }, prefix + '/dispatch');
  }
  history({ printer, outcome, since, limit = 100, csv = false } = {}) {
    return this.request('GET', '/api/v1/history', { query: { printer, outcome, since, limit, format: csv ? 'csv' : 'json' }, raw: csv });
  }
  historySummary({ printer, since } = {}) { return this.request('GET', '/api/v1/history/summary', { query: { printer, since } }); }
}
