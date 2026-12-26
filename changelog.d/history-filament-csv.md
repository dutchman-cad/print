### History

- `history --summary` and the API's history summary add the estimated filament of finished jobs
  per printer and in total, and say how many of those jobs had an estimate. Failed, stopped, and
  cancelled jobs are left out, because the amount they used is unknown.
- CSV history puts a single quote in front of names that a spreadsheet would run as a formula,
  such as `=part`. Scripts that need exact names can use the JSON output.
