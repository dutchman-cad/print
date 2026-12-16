### Reports

- Add `check <printer>` and `GET /api/v1/printers/{id}/check` for two timed, read-only status
  checks.
- The check command supports local preparation, JSON summaries, and status files with private
  details removed.
- Check command text summaries show temperatures or "not reported".
- Offline reports for OctoPrint, Moonraker, PrusaLink, Repetier-Server, and Duet identify
  connection, hostname, timeout, and invalid-reply problems when possible. HTTPS certificate
  and proxy failures give specific recovery advice without exposing credentials.
- Bambu status checks finish within four seconds, including closing connections.
- When the service cannot save its state, health and printer status show when it last failed,
  until a save succeeds. The same warning appears in `status --server URL`; JSON keeps
  `last_save_failed_at`.
