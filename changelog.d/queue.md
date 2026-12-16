### Command line and install

- Add a saved farm queue with jobs taken in the order they were added, manual reordering, and
  suggested printers. Listing and adding jobs no longer wait for slow printer checks. Old
  refusal reasons clear when a printer becomes ready or the job is dispatched.
- Reserve printers while sending confirmed queue jobs, apply Start checks, and block queued
  starts while Stop is going out. Never automatically retry a Start after attempting to send
  it. If nothing was sent, the job stays queued and frees its printer; confirm again to send
  it.
- Require a new bed check after Stop, cancellation of a started job, or service restart.
  Printer suggestions explain why another bed check is needed.
