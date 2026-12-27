"""Export last UTC calendar month's retained history as JSON bytes.

The API has a since filter but no until filter. Filter ended_at locally. Refuse
a possibly truncated 10,000-record answer rather than claim a complete export.
"""
from datetime import datetime, timedelta, timezone
import json


def run(client, *, printer=None, now=None):
    now = now or datetime.now(timezone.utc)
    if now.tzinfo is None:
        raise ValueError('Supply a time with an explicit UTC offset.')
    end = now.astimezone(timezone.utc).replace(day=1, hour=0, minute=0, second=0, microsecond=0)
    start = (end - timedelta(days=1)).replace(day=1)
    rows = client.history(printer=printer, since=start.isoformat(), limit=10000)
    if len(rows) >= 10000:
        raise ValueError('History reached the API limit. Narrow the export by printer or retain history elsewhere.')
    rows = [row for row in rows if start <= datetime.fromisoformat(row['ended_at'].replace('Z', '+00:00')) < end]
    return (json.dumps(rows, ensure_ascii=False, allow_nan=False) + '\n').encode('utf-8')
