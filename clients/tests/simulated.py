"""Run all six examples and validate real simulated-service responses.

Called by tests/api_description.rs with a loopback-only service URL. No files,
printers, slicers, internet hosts or credentials are used as inputs.
"""
from datetime import datetime, timedelta
import importlib.util
import io
import json
from pathlib import Path
import sys
from urllib import error, parse, request
from unittest.mock import patch
import zipfile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'clients/python'))
from dutchman_print import Client


def load(path):
    spec = importlib.util.spec_from_file_location(path.stem, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


checker = load(ROOT / 'scripts/check-openapi.py')
specification = checker.read_json(ROOT / 'docs/openapi.json')
seen = set()


def validate(method, path, status, value, media='application/json'):
    schema = checker.response_schema(specification, method, path, status, media)
    assert schema is not None, (method, path, status, media)
    checker.validate(specification, schema, value)
    seen.add((method, path, status))


class Observed:
    def __init__(self, reply, req):
        self.reply = reply
        self.method = req.get_method()
        self.path = parse.urlsplit(req.full_url).path
        self.body = bytearray()

    def __getattr__(self, name):
        return getattr(self.reply, name)

    def read1(self, size):
        data = self.reply.read1(size)
        self.body.extend(data)
        return data

    def read(self, size):
        data = self.reply.read(size)
        self.body.extend(data)
        return data

    def __enter__(self):
        self.reply.__enter__()
        return self

    def __exit__(self, kind, value, traceback):
        try:
            # This test-only route is the synthetic webhook, not a Print API route.
            if self.path != '/completed':
                status = self.reply.code
                media = self.reply.headers.get_content_type()
                assert self.reply.headers['Cache-Control'] == 'no-store'
                if self.method == 'HEAD' or status == 204:
                    assert not self.body
                    assert checker.response_schema(specification, self.method, self.path, status, media) is None
                else:
                    body = json.loads(self.body) if media == 'application/json' else self.body.decode()
                    validate(self.method, self.path, status, body, media)
        finally:
            self.reply.__exit__(kind, value, traceback)


build_opener = request.build_opener


def recording_opener(*handlers):
    inner = build_opener(*handlers)
    class Recorder:
        def open(self, req, data=None, timeout=15):
            try:
                reply = inner.open(req, data=data, timeout=timeout)
            except error.HTTPError as failure:
                reply = failure
            return Observed(reply, req)
    return Recorder()


def raw(base, method, path, *, payload=None, headers=None, expected=200):
    req = request.Request(base + path, data=payload, headers=headers or {}, method=method)
    try:
        reply = request.urlopen(req, timeout=10)
    except error.HTTPError as problem:
        reply = problem
    with reply:
        data = reply.read(16 * 1024 * 1024 + 1)
        assert len(data) <= 16 * 1024 * 1024
        assert reply.status == expected, (path, reply.status, data)
        assert reply.headers['Cache-Control'] == 'no-store'
        media = reply.headers.get_content_type()
        if method == 'HEAD':
            assert not data
            assert checker.response_schema(specification, method, parse.urlsplit(path).path, expected) is None
        else:
            value = json.loads(data) if media == 'application/json' else data.decode()
            validate(method, parse.urlsplit(path).path, expected, value, media)
        if expected == 405:
            assert 'GET' in reply.headers['Allow']
        if expected == 401:
            assert reply.headers['WWW-Authenticate'].startswith('Basic ')
        if path == '/slicer/api/files/local' and expected == 201:
            assert reply.headers['Location'].startswith('/api/v1/jobs/')
        return data


def fixture():
    output = io.BytesIO()
    with zipfile.ZipFile(output, 'w') as archive:
        archive.writestr('3D/synthetic.model', '<model/>')
        archive.writestr('[Content_Types].xml', '<Types/>')
    return output.getvalue()


def run(base):
    assert parse.urlsplit(base).hostname == '127.0.0.1'
    client = Client(base)
    examples = {name: load(ROOT / 'clients/examples' / (name + '.py')) for name in
                ['stop_printer','watch_printer','add_to_queue','export_history','show_queue','post_when_done']}
    client.list()
    # Stop the simulated external print; decline first, then explicitly approve.
    assert examples['stop_printer'].run(client, 'outside', lambda text: None) is None
    stopped = examples['stop_printer'].run(client, 'outside', lambda text: text)
    assert stopped['state'] == 'idle'
    observed = []
    examples['watch_printer'].run(client, 'demo', observed.append, samples=2, interval=0.1)
    assert len(observed) == 2
    entry = examples['add_to_queue'].run(client, 'demo', fixture())
    rows = examples['show_queue'].run(client, lambda row: None)
    assert rows[0]['id'] == entry['id']
    client.jobs('demo')
    client.queue_move(entry['id'], 0)
    client.proposals(details=True)
    clear = client.review('clear', 'demo')
    client.confirm(clear, clear.summary)
    client.proposals()
    review = client.queue_review(entry['id'], 'demo')
    started = client.start(review, review.summary)
    assert started['state'] == 'printing'
    for action in ['pause', 'resume']:
        r = client.review(action, 'demo')
        client.confirm(r, r.summary)
    # Cancel with a fresh job review; wait reads only and returns a terminal job.
    r = client.review('cancel', 'demo', started['id'])
    client.confirm(r, r.summary)
    assert client.wait(started['id'], seconds=2)['state'] == 'cancelled'
    # Copies return an array even when copies=1; exercise copy metadata/removal.
    job = client.prepare('demo', fixture(), name='copies.3mf')
    copies = client.queue_add(job['id'], 'demo', copies=2)
    assert copies[0]['copy']['of'] == 2
    assert len(client.queue_remove(copies[0]['id'], unstarted_copies=True)) == 2
    job = client.prepare('demo', fixture())
    row = client.queue_add(job['id'], 'demo')
    assert client.queue_remove(row['id']) is None
    # A short sliced job completes without changing the service clock or auto-starting.
    gcode = b'; estimated printing time (normal mode) = 1s\n; nozzle_diameter = 0.4\nG1 X0\n'
    job = client.prepare('demo', gcode, content_type='text/x.gcode')
    r = client.review('clear', 'demo')
    client.confirm(r, r.summary)
    r = client.review('start', 'demo', job['id'])
    try:
        client.start(r, 'not the reviewed text')
        raise AssertionError('Unreviewed Start was accepted')
    except ValueError:
        pass
    client.start(r, r.summary)
    # A separate loopback mock webhook is provided by the Rust test harness.
    status = examples['post_when_done'].run(client, job['id'], base + '/completed', seconds=10)
    assert status == 204
    history = client.history(limit=10000)
    assert any(row['outcome'] == 'done' for row in history)
    finished = next(row for row in history if row['outcome'] == 'done')
    month = datetime.fromisoformat(finished['ended_at'].replace('Z', '+00:00')).replace(day=1, hour=0, minute=0, second=0, microsecond=0)
    next_month = (month + timedelta(days=32)).replace(day=1)
    exported = json.loads(examples['export_history'].run(client, now=next_month))
    assert any(row['outcome'] == 'done' for row in exported)
    assert exported == [row for row in history if month <= datetime.fromisoformat(row['ended_at'].replace('Z', '+00:00')) < next_month]
    assert client.history(csv=True).startswith(b'printer,printer_kind,')
    client.history_summary()
    raw(base, 'GET', '/healthz')
    for path in ['/', '/farm', '/farm.js', '/farm.css', '/api/v1/printers', '/healthz']:
        raw(base, 'HEAD', path)
    for path in ['/', '/farm', '/farm.js', '/farm.css', '/api/v1/printers/demo/check']:
        raw(base, 'GET', path)
    # Both error variants are checked as the exact raw objects from the wire.
    raw(base, 'GET', '/api/v1/jobs/missing', expected=404)
    raw(base, 'GET', '/api/v1/jobs/' + job['id'] + '/preview.png', expected=404)
    raw(base, 'POST', '/api/v1/printers/demo/stop', payload=b'{}', headers={'Content-Type':'application/json'}, expected=403)
    raw(base, 'POST', '/api/v1/confirmations', payload=b'{"action":"stop","printer":"demo"}', headers={'Content-Type':'application/json'}, expected=409)
    raw(base, 'POST', '/api/v1/confirmations', payload=b'{}', headers={'Content-Type':'application/json'}, expected=422)
    raw(base, 'POST', '/api/v1/confirmations', payload=b'not-json', headers={'Content-Type':'text/plain'}, expected=415)
    raw(base, 'POST', '/api/v1/confirmations', payload=b'x'*4097, headers={'Content-Type':'application/json'}, expected=413)
    raw(base, 'POST', '/api/v1/confirmations', payload=b'{', headers={'Content-Type':'application/json'}, expected=400)
    raw(base, 'GET', '/slicer/api/version', headers={'X-Api-Key':'synthetic-upload-key'}, expected=200)
    raw(base, 'GET', '/slicer/api/version', expected=403)
    raw(base, 'HEAD', '/slicer/api/version', expected=404)
    boundary = 'synthetic-boundary'
    multipart = b'--synthetic-boundary\r\nContent-Disposition: form-data; name="file"; filename="synthetic.gcode"\r\nContent-Type: text/x.gcode\r\n\r\n' + gcode + b'\r\n--synthetic-boundary--\r\n'
    raw(base, 'POST', '/slicer/api/files/local', payload=multipart, headers={'X-Api-Key':'synthetic-upload-key','Content-Type':'multipart/form-data; boundary='+boundary}, expected=201)
    assert len(seen) >= 25, seen
    print('Six examples, client lifecycle and real simulated-service JSON schemas exercised.')


if __name__ == '__main__':
    with patch('dutchman_print.request.build_opener', side_effect=recording_opener):
        run(sys.argv[1])
