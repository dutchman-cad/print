### Reports

- Printer JSON lists supported machine controls and distinguishes attention and busy states;
  jobs can end with an unknown outcome. Unsupported actions are refused before reading printer
  status.
- Preparing a job tolerates missing, broken, or oversized preview images and can use a valid
  G-code thumbnail after a damaged one. Accept 3MF filenames longer than 200 characters and
  shorten their displayed names while keeping the ending.
- Keep previews within the job folder, validate job identifiers before using them as paths,
  and reject HTTP telemetry containing configured credentials or Duet session keys before it
  enters status or history.
