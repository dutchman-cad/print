"""Review and send Stop once. The callback must show the entire question."""
def run(client, printer, approve):
    review = client.review('stop', printer)
    # approve returns the exact displayed text, or None when declined.
    text = approve(review.summary)
    if text is None:
        return None
    return client.stop(review, text)
