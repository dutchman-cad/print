# Print API clients and examples

## Stop first

If a Stop request gets no answer, **check the printer immediately and use its own
controls to stop it**. Read fresh service status before another action. A timeout,
disconnect or error without `sent: false` leaves delivery uncertain. Never retry a
changing request automatically. Stop is a printer action; Cancel targets a tracked
job. Neither is an emergency power cutoff. See the [Stop guide](../docs/print.md#stop-read-this-first).

[stop_printer.py](examples/stop_printer.py) requests a fresh review and sends Stop
once, only after the caller approves the exact displayed summary. Declining sends
nothing. Call Stop or Cancel independently of any upload or wait (a separate thread
in Python, a separate promise in JavaScript); the clients have no shared request queue.

The clients are single files: [Python](python/dutchman_print.py) (3.10+, standard
library) and [JavaScript](javascript/dutchman-print.mjs) (Node 18+ or a modern browser
with fetch and Web Crypto). They use the [OpenAPI description](../docs/openapi.json)
and [v1 contract](../docs/print-api.md). No dependencies or service changes.

```python
from dutchman_print import Client
client = Client('http://127.0.0.1:8730')
print(client.list())
review = client.review('stop', 'workbench')
print(review.summary)  # Show the entire text, verbatim.
if input('Approve? Type yes: ') == 'yes':
    client.stop(review, review.summary)
```

```javascript
import { Client } from './javascript/dutchman-print.mjs';
const client = new Client(location.origin); // In Node pass the service's URL.
const review = await client.review('stop', 'workbench');
if (window.confirm(review.summary)) await client.stop(review, review.summary);
```

Put the Python file on your module path; in a browser serve the JavaScript module
from the service's origin through your application proxy. The Print service does
not serve client files or enable CORS. Browsers must be same-origin (or use your
same-origin proxy); cross-site action requests are refused. Use HTTPS for remote
authentication. Both constructors accept an optional complete `Authorization`
header; keep it out of source files and logs. Browser Basic authentication may
also use the browser's existing same-origin session.

## Prepare, review, then Start

`prepare(printer, bytes)` / `prepare(printer, Uint8Array)` returns a ready job and
never starts it. Set `content_type` / `contentType` for STL or sliced G-code; the
default is 3MF. `jobs()` lists waiting jobs; `job(id)` reads one. `wait(id)` only
polls for a terminal state and has a bounded deadline; it sends no machine action.

Before Start, inspect fresh status, physically check the bed, request a `clear`
review, and approve it separately with `confirm(review, exact_summary)`. Then
request a `start` review with the printer and job id, show its entire summary
(including file warnings), and pass that exact text back to `start(review, text)`.
There is no upload-and-start or approve-without-text helper. These clients cannot
prove that a person read the text; the application must enforce its own review UI.
All other machine actions use `review` and `confirm` the same way. A review belongs
to one client instance, is locally single use, and the server enforces expiry,
identity, digest and bed checks. At most 128 pending reviews are retained per
client; older reviews need to be requested again. On any failure request a fresh
review, and reconcile uncertainty before attempting another action.

Python queue methods use `queue_add`, `queue_move`, `queue_remove`, `queue_review`,
`proposals`; JavaScript uses `queueAdd`, `queueMove`, `queueRemove`, `queueReview`.
A queue review is a Start review; pass it with the approved text to `start`.
Each copy requires its own review. `queue()` / `queue({details:true})` reads entries.
`history()` reads retained records; `history_summary()` / `historySummary()` reads
totals. CSV returns bytes (`csv=True` / `{csv:true}`). Unknown response fields are
left available and should be ignored when unused. Errors expose `status` and
`sent`: only explicit `false` proves nothing was sent. Clients cap responses at
16 MiB, uploads at 200 MiB, JSON requests at 4096 bytes and individual request
socket/fetch timeouts at five minutes (Python also checks a response deadline between
socket reads). Redirects are refused; no POST or DELETE is retried.

## Six examples

Each file exports `run(...)` for an application to call; none contacts anything on
import. Use the same Client instance and pass only data you intend to send.

1. [Stop a printer](examples/stop_printer.py): `run(client, printer, approve)`;
   `approve(summary)` displays the full question and returns that text or `None`.
2. [Watch a printer](examples/watch_printer.py): `run(client, printer, emit=print)`.
3. [Add a file to the queue](examples/add_to_queue.py): `run(client, printer, file_bytes)`;
   defaults to a 3MF named `part.3mf`. Read at most 200 MiB from a selected file.
4. [Export last month's history](examples/export_history.py): `run(client)` returns
   UTF-8 JSON bytes; write them to a private output file. It exports retained data,
   refuses possible truncation, and excludes this month's records using UTC boundaries.
5. [Show the queue](examples/show_queue.py): `run(client, emit=print)`.
6. [Post when a print ends](examples/post_when_done.py): `run(client, job_id, webhook)`;
   posts one terminal outcome (including failure or cancellation), never retries.

The integration test `tests/api_description.rs` launches only this repository's
simulated backend on loopback, runs all six Python examples and the JavaScript
client lifecycle, and validates collected replies against OpenAPI. Python and Node
are required for this test; absence fails explicitly. Sample tests cannot establish
compatibility with real hardware or exhaust all optional vendor telemetry fields.
