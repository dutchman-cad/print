"""Small Print job API v1 client, Python 3.10+, standard library only.

No changing request is retried, including redirects. Each call uses its own
connection so a wait/upload cannot serialize Stop or Cancel in another thread.
The caller displays Review.summary verbatim and returns that exact text after
approval. This client cannot establish that a human actually read it.
"""
from dataclasses import dataclass, field
import json
from http.client import HTTPException
import math
import secrets
import time
from urllib import error, parse, request

MAX_RESPONSE = 16 * 1024 * 1024
MAX_UPLOAD = 200 * 1024 * 1024
TERMINAL = {'done', 'cancelled', 'failed', 'ended'}


class ApiError(Exception):
    def __init__(self, status, message, sent=None):
        super().__init__(message)
        self.status = status
        # Only explicit false proves nothing was sent. None means uncertain.
        self.sent = False if sent is False else None


class _NoRedirect(request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


@dataclass(frozen=True)
class Review:
    id: str
    summary: str
    action: str
    printer: str
    job: str | None
    expires_at: int
    _path: str = field(repr=False)
    _owner: object = field(repr=False, compare=False)


def segment(value):
    if not isinstance(value, str) or not value or value in {'.', '..'}:
        raise ValueError('Use a nonempty opaque id, not a dot path segment.')
    return parse.quote(value, safe='')


class Client:
    def __init__(self, base_url, *, authorization=None, timeout=15):
        base = parse.urlsplit(base_url)
        if base.scheme not in {'http', 'https'} or not base.netloc or base.username or base.password or base.query or base.fragment:
            raise ValueError('Use an HTTP(S) base URL without credentials, query or fragment.')
        if not math.isfinite(timeout) or not 0 < timeout <= 300:
            raise ValueError('Choose a timeout above 0 and at most 300 seconds.')
        self.base = base_url.rstrip('/')
        self.authorization = authorization
        self.timeout = timeout
        self._owner = object()
        self._pending = {}

    def _request(self, method, path, *, query=None, data=None, content_type=None, headers=None, raw=False):
        url = self.base + path
        if query:
            url += '?' + parse.urlencode({k: v for k, v in query.items() if v is not None})
        outgoing = {'Accept': 'application/json', **(headers or {})}
        if self.authorization:
            outgoing['Authorization'] = self.authorization
        if content_type:
            outgoing['Content-Type'] = content_type
        req = request.Request(url, data=data, headers=outgoing, method=method)
        # A new opener has no shared request lock, retries, or automatic redirects.
        opener = request.build_opener(_NoRedirect)
        try:
            reply = opener.open(req, timeout=self.timeout)
        except error.HTTPError as failure:
            reply = failure
        except (OSError, error.URLError, HTTPException) as failure:
            raise ApiError(None, 'No answer from the service. Read fresh status and check the printer before another action.') from failure
        with reply:
            deadline = time.monotonic() + self.timeout
            payload = bytearray()
            size = 0
            try:
                while True:
                    # read1 performs at most one underlying socket read; checking the
                    # deadline per chunk also bounds a peer that drips bytes forever.
                    chunk = reply.read1(min(65536, MAX_RESPONSE + 1 - size))
                    size += len(chunk)
                    if size > MAX_RESPONSE:
                        raise ApiError(reply.code, 'Service answer exceeded the client limit. Read fresh status.')
                    if time.monotonic() > deadline:
                        raise ApiError(None, 'Service answer timed out. Read fresh status and check the printer before another action.')
                    if not chunk:
                        break
                    payload.extend(chunk)
            except (OSError, HTTPException) as failure:
                raise ApiError(None, 'No complete answer from the service. Read fresh status and check the printer before another action.') from failure
            if not 200 <= reply.code < 300:
                try:
                    detail = json.loads(payload)
                except (ValueError, UnicodeError, RecursionError):
                    detail = {}
                if not isinstance(detail, dict):
                    detail = {}
                raise ApiError(reply.code, detail.get('error', 'Service refused the request. Read fresh status.'), detail.get('sent'))
            if raw:
                return bytes(payload)
            if reply.code == 204:
                return None
            try:
                return json.loads(payload)
            except (ValueError, UnicodeError, RecursionError) as failure:
                raise ApiError(reply.code, 'Service answer was not JSON. Read fresh status before another action.') from failure

    def _json(self, method, path, value, **kwargs):
        payload = json.dumps(value, allow_nan=False).encode('utf-8')
        if len(payload) > 4096:
            raise ValueError('Use a JSON request of at most 4096 bytes.')
        return self._request(method, path, data=payload, content_type='application/json', **kwargs)

    def list(self):
        return self._request('GET', '/api/v1/printers')

    def prepare(self, printer, content, *, content_type='model/3mf', **fields):
        if set(fields) - {'name', 'printer_profile', 'print_profile', 'filament_profile', 'plate'}:
            raise ValueError('Use documented preparation fields.')
        if not isinstance(content, bytes) or not 0 < len(content) <= MAX_UPLOAD:
            raise ValueError('Supply between 1 byte and 200 MiB of file bytes.')
        return self._request('POST', '/api/v1/jobs', query={'printer': printer, **fields}, data=content, content_type=content_type)

    def job(self, job):
        return self._request('GET', '/api/v1/jobs/' + segment(job))

    def jobs(self, printer=None):
        return self._request('GET', '/api/v1/jobs', query={'printer': printer})

    def wait(self, job, *, seconds=300, interval=1):
        if not math.isfinite(seconds) or not 0 < seconds <= 3600 or not math.isfinite(interval) or not 0.1 <= interval <= 60:
            raise ValueError('Choose 0–3600 seconds and a 0.1–60 second polling interval.')
        deadline = time.monotonic() + seconds
        while True:
            current = self.job(job)
            if not isinstance(current, dict) or not isinstance(current.get('state'), str):
                raise ApiError(None, 'Service job answer was incomplete. Read fresh status.')
            if current['state'] in TERMINAL:
                return current
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError('Job is still pending. Read fresh status; no action was sent by wait.')
            time.sleep(min(interval, remaining))

    def _review(self, path, intent, target=None):
        c = self._json('POST', path, intent)
        if (not isinstance(c, dict)
                or any(not isinstance(c.get(key), str) or not c[key] for key in ['id', 'summary', 'action', 'printer'])
                or len(c['id']) > 256 or len(c['summary']) > 65536
                or type(c.get('expires_at')) is not int or c['expires_at'] < 0
                or 'job' not in c):
            raise ApiError(None, 'Service review was incomplete. Read fresh status and request a new review.')
        action = c['action']
        if action in {'start', 'cancel'} and (not isinstance(c['job'], str) or not c['job']):
            raise ApiError(None, 'Service review did not name a job. Prepare and review the job again.')
        if action != intent.get('action', 'start') or c['printer'] != intent['printer'] or (intent.get('job') is not None and c['job'] != intent['job']):
            raise ApiError(None, 'Service review did not match the requested action. Read fresh status.')
        target = target or ('/api/v1/jobs/' + segment(c['job']) + '/' + action if action in {'start', 'cancel'}
                            else '/api/v1/printers/' + segment(c['printer']) + '/' + action)
        review = Review(c['id'], c['summary'], action, c['printer'], c['job'], c['expires_at'], target, self._owner)
        # Bound retained challenges; evicting an old one never prevents a new Stop review.
        if len(self._pending) >= 128:
            self._pending.pop(next(iter(self._pending)))
        self._pending[review.id] = review
        return review

    def review(self, action, printer, job=None):
        if action not in {'start', 'cancel', 'stop', 'pause', 'resume', 'clear'}:
            raise ValueError('Use a supported machine action.')
        if (action in {'start', 'cancel'}) != (job is not None):
            raise ValueError('Supply a job for Start or Cancel only.')
        return self._review('/api/v1/confirmations', {'action': action, 'printer': printer, 'job': job})

    def confirm(self, review, reviewed_text):
        if review._owner is not self._owner or not isinstance(reviewed_text, str) or reviewed_text != review.summary or self._pending.get(review.id) is not review:
            raise ValueError('Display and approve a fresh review, then return its exact summary text.')
        self._pending.pop(review.id)
        return self._json('POST', review._path, {'confirmation': review.id}, headers={'Plugin-Confirmation': secrets.token_hex(32)})

    def start(self, review, reviewed_text):
        if review.action != 'start':
            raise ValueError('Request a Start review for this job first.')
        return self.confirm(review, reviewed_text)

    def stop(self, review, reviewed_text):
        if review.action != 'stop':
            raise ValueError('Request a Stop review for this printer first.')
        return self.confirm(review, reviewed_text)

    def queue(self, *, details=False):
        return self._request('GET', '/api/v1/queue', query={'details': str(details).lower()})

    def queue_add(self, job, target, *, profile=None, kind=None, copies=None):
        body = {'job': job, 'target': target, 'profile': profile, 'kind': kind}
        if copies is not None:
            body['copies'] = copies
        return self._json('POST', '/api/v1/queue', body)

    def queue_move(self, entry, position):
        return self._json('POST', '/api/v1/queue/' + segment(entry) + '/move', {'position': position})

    def queue_remove(self, entry, *, unstarted_copies=False):
        return self._request('DELETE', '/api/v1/queue/' + segment(entry), query={'copies': 'unstarted'} if unstarted_copies else None)

    def proposals(self, *, details=False):
        return self._request('GET', '/api/v1/queue/proposals', query={'details': str(details).lower()})

    def queue_review(self, entry, printer):
        prefix = '/api/v1/queue/' + segment(entry)
        return self._review(prefix + '/confirmations', {'printer': printer}, prefix + '/dispatch')

    def history(self, *, printer=None, outcome=None, since=None, limit=100, csv=False):
        return self._request('GET', '/api/v1/history', query={'printer': printer, 'outcome': outcome, 'since': since, 'limit': limit, 'format': 'csv' if csv else 'json'}, raw=csv)

    def history_summary(self, *, printer=None, since=None):
        return self._request('GET', '/api/v1/history/summary', query={'printer': printer, 'since': since})
