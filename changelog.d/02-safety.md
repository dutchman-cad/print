### Command line and install

- Every machine action needs a fresh confirmation that works once. Expired confirmations, and
  those from before a service restart, are refused.
- Start also needs a recent check that the bed is clear, even on simulated printers. On the
  command line, confirm the bed and Start in the same run. PrusaLink's READY status normally
  counts as the bed check. Stop, canceling a started job, or a service restart always requires
  a new check.
- Start is never re-sent once it may have reached the printer, including from the farm queue.
  The one repeat, for any PrusaLink request, follows a reply that the login challenge expired,
  which means the printer did not act on it.
- Stop ends the running job, including one started elsewhere, on printers that support it. Stop
  and Cancel stay available while a Start, Pause, or Resume is pending, when the printer is
  slow, and when saved files are damaged or the disk fails. Stop also works while another
  command runs.
- After you confirm, Stop, Cancel of a running job, Pause, and Resume have four seconds to
  begin sending. If time runs out, nothing is sent later: read fresh status and confirm again.
- Print says "nothing was sent" only when it knows that. Otherwise the outcome is uncertain:
  check the printer before doing anything else. A Stop that was not sent never marks the job
  stopped, and a Cancel that was not sent never takes effect later.
- Reading status never starts, pauses, resumes, or stops a print. Shutting down the service
  leaves prints running, and lets a Stop or Cancel already confirmed use its full four seconds.
