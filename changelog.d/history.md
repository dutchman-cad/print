### History

- Print keeps the newest 10,000 finished jobs and bed checks, across restarts and power cuts.
  History problems never delay a printer action.
- `dutchman-print history` filters by printer, outcome, and date, exports CSV, and summarizes
  success rates, print times, and estimated filament.
- A print that is running when Print restarts keeps its record. Its outcome is saved once the
  printer answers; a result that cannot be established is shown as unresolved instead of guessed.
