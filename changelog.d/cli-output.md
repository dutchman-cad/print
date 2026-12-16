### Command line and install

- JSON commands return one document on failure, including invalid options, and `null` when
  confirmation is declined.
- Remove control codes from terminal names and messages; preserve escaped text in JSON.
- API error replies include `"sent": false` when nothing was sent to the printer.
- Configuration and Orca profile errors name the setting and next step without exposing
  credentials or private addresses, including short passwords.
- Refuse profile names starting with a hyphen and simulated failure delays outside 1–31536000
  seconds.
- Show setting and Orca profile names without doubled backslashes.
