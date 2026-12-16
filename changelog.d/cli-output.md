### Command line and install

- JSON commands return one JSON document on failure, including invalid options, and `null`
  when confirmation is declined. Terminal output removes control codes from names and
  messages; JSON preserves the text with escaping.
- Configuration errors identify the printer, setting, and next step without repeating
  configured values. Profile names starting with a hyphen and simulated failure delays outside
  1–31536000 seconds are refused.
- Errors show setting and Orca profile names without doubled backslashes.
