### History

- Retry saturated history tasks on later polls and keep the newest pending snapshot when its writer is busy, without waiting on history disk writes during machine actions.
- docs/print.md and docs/print-api.md describe bounded retries and restart recovery.
