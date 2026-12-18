### Command line and install

- JSON commands return one document on failure, including invalid options, and `null` when
  confirmation is declined. When a command did not reach the printer, API and command line
  JSON errors include `"sent": false`, even if a long error is shortened. This includes queue
  errors and expired or already used confirmations, including those from before a restart.
  The command line also says "Nothing was sent to the printer.", with or without `--json`.
- Limit error replies and plain-text status lines to 64 KiB. Remove terminal control codes from
  displayed names and messages, show control characters as spaces in queue confirmation
  summaries, and keep JSON text escaped.
- Configuration and Orca profile errors name the setting and next step without exposing
  credentials or private addresses, even with short passwords. Show setting and profile names
  without doubled backslashes. Profile names starting with a hyphen are refused; simulated
  failure delays must be between 1 and 31,536,000 seconds.
