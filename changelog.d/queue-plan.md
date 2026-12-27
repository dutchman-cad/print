### Command line and install

- Add a read-only queue completion forecast and optional order suggestions through `queue plan` and `/api/v1/queue/plan`.
- Keep forecast matching outside the queue lock, cap entry-printer combinations, and still answer when a printer is switched off.
- Account for attended bed clearing after away hours, including daylight saving changes, and explain missing estimates and printer/material mismatches in each job's text line.
