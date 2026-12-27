"""Read every queue entry with available human-readable details."""
def run(client, emit=print):
    rows = client.queue(details=True)
    for row in rows:
        emit(row)
    return rows
