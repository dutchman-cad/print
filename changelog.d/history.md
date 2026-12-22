### History

- Print keeps the newest 10,000 finished jobs and bed checks across restarts. History problems
  never delay a printer action.
- `dutchman-print history` filters by printer, outcome, and date, exports CSV, and summarizes
  outcomes, success rates, and print times. The job API offers history too.
- A job whose result cannot be established, for example after a restart, is shown as unresolved
  instead of guessed.
