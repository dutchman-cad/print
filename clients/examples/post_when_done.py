"""Wait for one known job, then post once to a caller-selected webhook.

No delivery retry. A failed post is uncertain; reconcile it at the receiver.
The webhook can contain job labels; use an endpoint you trust.
"""
import json
from urllib import parse, request


def run(client, job, webhook, *, seconds=300):
    url = parse.urlsplit(webhook)
    if url.scheme not in {'http', 'https'} or not url.netloc or url.username or url.password or url.fragment:
        raise ValueError('Use an HTTP(S) webhook URL without embedded credentials or a fragment.')
    result = client.wait(job, seconds=seconds)
    payload = json.dumps({'job': result['id'], 'printer': result['printer'], 'state': result['state']}).encode()
    # Redirects are refused so the payload never moves to another destination.
    class NoRedirect(request.HTTPRedirectHandler):
        def redirect_request(self, req, fp, code, msg, headers, newurl):
            return None
    req = request.Request(webhook, data=payload, headers={'Content-Type': 'application/json'}, method='POST')
    with request.build_opener(NoRedirect).open(req, timeout=10) as reply:
        return reply.status
