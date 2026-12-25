"""Offline transport safety checks; simulated-service coverage is separate."""
import io
import importlib.util
import json
from pathlib import Path
import sys
import threading
import unittest
from unittest.mock import patch
from urllib.error import HTTPError, URLError

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'clients/python'))
from dutchman_print import ApiError, Client, segment


class Reply(io.BytesIO):
    code = 200


class Opener:
    def __init__(self, replies):
        self.replies = iter(replies)
        self.calls = []

    def open(self, request, timeout):
        self.calls.append(request)
        reply = next(self.replies)
        if isinstance(reply, Exception):
            raise reply
        return Reply(json.dumps(reply).encode())


def challenge(action='start'):
    return {'id':'challenge', 'summary':'Review this exact text?', 'action':action,
            'printer':'a /?#', 'job':'opaque' if action in {'start','cancel'} else None, 'expires_at':123}


class Safety(unittest.TestCase):
    def test_start_requires_exact_text_and_same_client_review(self):
        opener = Opener([challenge(), {'state':'printing'}])
        with patch('dutchman_print.request.build_opener', return_value=opener):
            c = Client('http://127.0.0.1:8730')
            review = c.review('start', 'a /?#', 'opaque')
            for wrong in ['', True, review.summary + ' ']:
                with self.assertRaises(ValueError):
                    c.start(review, wrong)
            with self.assertRaises(ValueError):
                Client(c.base).start(review, review.summary)
            self.assertEqual(len(opener.calls), 1)
            c.start(review, review.summary)
            header = opener.calls[-1].get_header('Plugin-confirmation')
            self.assertRegex(header, r'^[0-9a-f]{64}$')
            with self.assertRaises(ValueError):
                c.start(review, review.summary)
            self.assertEqual(len(opener.calls), 2)

    def test_incomplete_or_mismatched_review_cannot_authorize_start(self):
        for body in [{k:v for k,v in challenge().items() if k != 'summary'},
                     {**challenge(), 'summary':''}, {**challenge(), 'printer':'other'},
                     {**challenge(), 'id':[]}, {**challenge(), 'job':None}]:
            opener = Opener([body])
            with patch('dutchman_print.request.build_opener', return_value=opener):
                with self.assertRaises(ApiError):
                    Client('http://127.0.0.1').review('start', 'a /?#', 'opaque')
                self.assertEqual(len(opener.calls), 1)

    def test_uncertain_action_is_never_retried_or_reusable(self):
        opener = Opener([challenge(), URLError('synthetic disconnect')])
        with patch('dutchman_print.request.build_opener', return_value=opener):
            c = Client('http://127.0.0.1:8730')
            r = c.review('start', 'a /?#', 'opaque')
            with self.assertRaises(ApiError) as raised:
                c.start(r, r.summary)
            self.assertIsNone(raised.exception.sent)
            with self.assertRaises(ValueError):
                c.start(r, r.summary)
            self.assertEqual(len(opener.calls), 2)

    def test_stop_is_available_after_an_unanswered_start(self):
        opener = Opener([challenge(), URLError('synthetic'), challenge('stop'), {'state':'idle'}])
        with patch('dutchman_print.request.build_opener', return_value=opener):
            c = Client('http://127.0.0.1:8730')
            r = c.review('start', 'a /?#', 'opaque')
            with self.assertRaises(ApiError):
                c.start(r, r.summary)
            r = c.review('stop', 'a /?#')
            c.stop(r, r.summary)
            self.assertTrue(opener.calls[-1].full_url.endswith('/a%20%2F%3F%23/stop'))

    def test_stop_can_complete_while_start_has_no_answer(self):
        entered = threading.Event()
        release = threading.Event()
        results = []
        class ConcurrentOpener:
            def open(self, req, timeout):
                if req.full_url.endswith('/confirmations'):
                    action = json.loads(req.data)['action']
                    return Reply(json.dumps(challenge(action)).encode())
                if req.full_url.endswith('/start'):
                    entered.set()
                    if not release.wait(5):
                        raise URLError('Synthetic timeout')
                    return Reply(b'{"state":"printing"}')
                return Reply(b'{"state":"idle"}')
        with patch('dutchman_print.request.build_opener', return_value=ConcurrentOpener()):
            c = Client('http://127.0.0.1')
            r = c.review('start', 'a /?#', 'opaque')
            worker = threading.Thread(target=lambda: results.append(c.start(r, r.summary)))
            worker.start()
            try:
                self.assertTrue(entered.wait(2))
                stop = c.review('stop', 'a /?#')
                self.assertEqual(c.stop(stop, stop.summary)['state'], 'idle')
            finally:
                release.set()
                worker.join(6)
            self.assertFalse(worker.is_alive())
            self.assertEqual(results, [{'state':'printing'}])

    def test_sent_false_and_redirect_are_not_retried(self):
        for status, payload in [(409, b'{"error":"Not sent.","sent":false}'), (307, b'')]:
            failure = HTTPError('http://127.0.0.1', status, 'synthetic', {}, io.BytesIO(payload))
            opener = Opener([failure])
            with patch('dutchman_print.request.build_opener', return_value=opener):
                with self.assertRaises(ApiError) as raised:
                    Client('http://127.0.0.1').queue_remove('opaque')
                self.assertEqual(raised.exception.sent, False if status == 409 else None)
                self.assertEqual(len(opener.calls), 1)

    def test_request_and_response_limits_and_opaque_ids(self):
        self.assertEqual(segment('a /?#'), 'a%20%2F%3F%23')
        for value in ['', '.', '..']:
            with self.assertRaises(ValueError):
                segment(value)
        with self.assertRaises(ValueError):
            Client('http://127.0.0.1').queue_add('x'*5000, 'a')
        opener = Opener([{'oversized':'x'*100}])
        with patch('dutchman_print.request.build_opener', return_value=opener), patch('dutchman_print.MAX_RESPONSE', 10):
            with self.assertRaises(ApiError):
                Client('http://127.0.0.1').list()

    def test_truncated_response_is_an_uncertain_failure(self):
        from http.client import IncompleteRead
        class Broken(Reply):
            def read1(self, size):
                raise IncompleteRead(b'partial')
        class BrokenOpener:
            def open(self, req, timeout):
                return Broken(b'')
        with patch('dutchman_print.request.build_opener', return_value=BrokenOpener()):
            with self.assertRaises(ApiError) as raised:
                Client('http://127.0.0.1').list()
            self.assertIsNone(raised.exception.sent)
            self.assertIn('No complete answer', str(raised.exception))

    def test_last_month_export_uses_calendar_boundaries_and_refuses_truncation(self):
        from datetime import datetime, timezone
        spec = importlib.util.spec_from_file_location('export_history', ROOT / 'clients/examples/export_history.py')
        export = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(export)
        rows = [{'ended_at': value} for value in ['2026-10-31T23:59:59Z', '2026-11-01T00:00:00Z',
                                                '2026-11-30T23:59:59Z', '2026-12-01T00:00:00Z']]
        class History:
            def history(self, **query):
                self.query = query
                return rows
        client = History()
        now = datetime(2026, 12, 25, tzinfo=timezone.utc)
        self.assertEqual(json.loads(export.run(client, now=now)), rows[1:3])
        self.assertEqual(client.query['since'], '2026-11-01T00:00:00+00:00')
        rows[:] = [{'ended_at':'2026-11-01T00:00:00Z'}] * 10000
        with self.assertRaisesRegex(ValueError, 'limit'):
            export.run(client, now=now)

    def test_wait_only_polls_and_has_a_deadline(self):
        opener = Opener([{'state':'printing'}, {'state':'done'}])
        with patch('dutchman_print.request.build_opener', return_value=opener), patch('dutchman_print.time.sleep'):
            self.assertEqual(Client('http://127.0.0.1').wait('opaque')['state'], 'done')
        self.assertEqual([r.method for r in opener.calls], ['GET','GET'])


if __name__ == '__main__':
    unittest.main()
