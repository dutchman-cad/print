### History

- Keep the newest 10,000 finished-job and bed-clear records across restarts and job expiry,
  with filtered command line and API history reads and explicit unresolved restart outcomes.
  History writes do not block printer actions.
- Add `history --summary` and `GET /api/v1/history/summary` for per-printer and total outcome
  counts, success rates, print times, and last finished jobs. Export filtered records with
  `history --csv` or `GET /api/v1/history?format=csv`; JSON remains the default.
