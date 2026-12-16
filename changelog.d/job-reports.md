### Reports

- Printer JSON lists supported controls and distinguishes attention and busy states; jobs can
  have unknown outcomes.
- Refuse unsupported actions before reading printer status.
- Prepare jobs despite missing or damaged previews, and try later G-code thumbnails if an
  earlier one is damaged.
- Accept 3MF filenames longer than 200 characters and shorten displayed names while keeping
  the ending.
- Keep previews inside job folders and reject invalid job identifiers before using them as
  paths.
- Reject HTTP telemetry containing configured credentials or Duet session keys before saving
  status or history.
