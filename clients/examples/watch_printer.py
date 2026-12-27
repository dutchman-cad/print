"""Read one printer repeatedly; bounded, read-only monitoring."""
import time


def run(client, printer, emit=print, *, samples=30, interval=2):
    if not 1 <= samples <= 1000 or not 0.1 <= interval <= 60:
        raise ValueError('Use 1–1000 samples and a 0.1–60 second interval.')
    for sample in range(samples):
        report = next((p for p in client.list() if p['id'] == printer), None)
        if report is None:
            raise ValueError('Printer was not found. Read the printer list.')
        emit(report)
        if sample + 1 < samples:
            time.sleep(interval)
