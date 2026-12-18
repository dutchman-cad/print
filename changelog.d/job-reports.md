### Reports

- Printer JSON lists supported controls and distinguishes printers needing attention from busy
  printers. Unsupported actions are refused before reading status; job reports can show an
  unknown outcome.
- Prepare jobs despite missing or damaged previews, trying later G-code thumbnails if an
  earlier one is damaged. Accept 3MF filenames longer than 200 characters and shorten displayed
  names while keeping the ending.
- Keep previews inside job folders and refuse invalid job identifiers before accessing files.
  Do not save HTTP status or history containing configured credentials or Duet session keys.
