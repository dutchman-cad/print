"""Prepare file bytes and queue them; sends no Start."""
def run(client, printer, content, *, name='part.3mf', content_type='model/3mf'):
    job = client.prepare(printer, content, name=name, content_type=content_type)
    return client.queue_add(job['id'], printer)
