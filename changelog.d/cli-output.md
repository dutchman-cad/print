### Command line and install

- JSON commands return one document on failure, including invalid options, and `null` when
  confirmation is declined. API and command line JSON errors, including queue errors, include
  `"sent": false` when nothing was sent to the printer, even if a long error is shortened.
- Limit error replies and plain-text status lines to 64 KiB. Remove terminal control codes from
  displayed names and messages, show control characters as spaces in queue confirmation
  summaries, and keep JSON text escaped.
- Configuration and Orca profile errors name the setting and next step without exposing
  credentials or private addresses, even with short passwords. Show setting and profile names
  without doubled backslashes. Profile names starting with a hyphen are refused; simulated
  failure delays must be between 1 and 31,536,000 seconds.
- When a command is known not to have reached the printer, the command line adds
  "Nothing was sent to the printer." to its error, with or without `--json`.
