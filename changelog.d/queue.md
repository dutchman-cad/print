### Command line and install

- Add a saved farm queue with jobs taken in the order they were added, manual reordering, and
  suggested printers.
- Reserve printers while sending confirmed queue jobs and apply Start checks.
- Never automatically retry a queued Start after attempting to send it.
- Block queued starts while Stop is going out.
- Require a new bed check after Stop, cancellation of a started job, or service restart.
- Printer suggestions for queued jobs explain why a new bed check is needed.
- A queued Start refused before anything was sent stays queued and frees its printer; confirm
  again to send it.
- A queued entry's old refusal reason clears once a printer is ready for it or it is dispatched.
- Listing and adding to the queue no longer wait while a slow printer is being checked.
