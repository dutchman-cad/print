### History

- Keep the newest 10,000 finished-job and bed-clear records across restarts and expiry without
  delaying printer actions, including jobs stopped from the command line while the service is
  running. Retry delayed writes on the next poll when many jobs finish at once.
- Record a stopped print as "stopped" even when the printer reports it ended before Stop has
  finished; it could be saved as "cancelled".
- Filter history in the command line and API, and export it as CSV with `history --csv` or `GET
  /api/v1/history?format=csv`.
- Add history summaries with outcome counts, success rates, print times, and last finished
  jobs. Mark outcomes that cannot be established after restart as unresolved. The plain-text
  history list and job status also say "unresolved" instead of "ended" for unknown outcomes; JSON and CSV
  keep the `ended` code.
- `--outcome unresolved` and the history API's outcome filter match those jobs too; the old codes
  still work.
