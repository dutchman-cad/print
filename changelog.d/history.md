### History

- Keep the newest 10,000 finished-job and bed-clear records across restarts and expiry without
  delaying printer actions.
- Filter history in the command line and API.
- Mark job outcomes that cannot be established after restart as unresolved.
- Add history summaries with outcome counts, success rates, print times, and last finished
  jobs.
- Export filtered history as CSV with `history --csv` or `GET /api/v1/history?format=csv`.
- Retry delayed history writes on the next poll when many jobs finish at once.
- Keep records of stopped jobs after the jobs expire.
- Record jobs stopped from the command line in history even while the service is running.
