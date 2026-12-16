### Command line and install

- JSON commands return one document on failure, including invalid options.
- Return JSON `null` when confirmation is declined.
- Remove terminal control codes from displayed names and messages; keep text escaped in JSON.
- API and command line JSON errors include `"sent": false` when nothing was sent to the
  printer, including queue commands.
- Configuration and Orca profile errors name the setting and next step without exposing
  credentials or private addresses, even with short passwords.
- Refuse profile names starting with a hyphen.
- Require simulated failure delays to be between 1 and 31,536,000 seconds.
- Show setting and Orca profile names without doubled backslashes.
- `status --server URL` says when the service last failed to save its state; `--json` keeps
  `last_save_failed_at`.
- Error replies are capped at 64 KiB; a very long message is shortened and keeps
  `"sent": false`.
- Cap plain-text errors and status messages with the shared 64 KiB budget, and remove
  control characters from queue confirmation summaries. See docs/print.md.
