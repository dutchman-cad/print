### Command line and install

- Add a saved farm queue with jobs taken in the order they were added, manual reordering,
  and suggested printers.
- Reserve printers during confirmed queue dispatch and apply Start checks.
- Never automatically retry a queue dispatch after attempting to start the job.
- Block queued starts while Stop is going out.
- Require a new bed check after Stop, cancellation of a started job, or service restart.
- Explain why a new bed check is needed, including when suggesting printers for queued jobs.
- A queued Start that was refused before anything was sent stays queued and frees its printer;
  dispatch it again after a fresh confirmation. Queue command JSON errors include `"sent": false`.
