### History

- Keep the newest 10,000 finished-job and bed-clear records across restarts and expiry
  without delaying printer actions.
- Filter history in the command line and API, with explicit unresolved outcomes after
  restart.
- Add history summaries with outcome counts, success rates, print times, and last finished
  jobs.
- Export filtered history as CSV with `history --csv` or `GET /api/v1/history?format=csv`.
- Write history delayed by many jobs ending at once on the next poll instead of dropping it.
- Keep stopped-job records after expiry, and do not record a refused Stop as a stopped job.
- A Stop sent from the command line beside a running service is recorded as stopped.
