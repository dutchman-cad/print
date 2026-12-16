### Reports

- Add `check <printer>` and `GET /api/v1/printers/{id}/check` for two timed, read-only status
  checks. The command also supports local preparation, JSON summaries, and redacted status
  files; text summaries show temperatures or "not reported".
- Offline reports for OctoPrint, Moonraker, PrusaLink, Repetier-Server, and Duet identify
  connection, hostname, timeout, and invalid-reply problems when possible. HTTPS certificate
  and proxy failures give specific recovery advice without exposing credentials.
- Bambu status reads finish within four seconds, including connection worker cleanup.
- When the service cannot save its state, health and printer status show when it last failed,
  until a save succeeds.
