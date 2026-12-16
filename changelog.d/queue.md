### Command line and install

- Add a saved farm queue with FIFO ordering, reordering, and printer proposals.
- Reserve printers during confirmed queue dispatch, apply Start checks, and never retry an
  attempted dispatch automatically.
- Block queued starts while Stop is going out.
- Require a new bed check after Stop, cancellation of a started job, or service restart, and
  explain why, including in queue proposals.
