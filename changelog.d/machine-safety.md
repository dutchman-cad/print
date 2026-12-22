### Command line and install

- Require fresh, single-use confirmation and a recently cleared bed before Start, including on
  simulated printers. Command line bed clearance and Start must happen in the same run;
  PrusaLink READY status counts as clearance. Check nozzle sizes and saved jobs before Start
  and again after waiting. Never automatically resend Start after attempting to send it,
  including from the farm queue.
- Add confirmed Stop, including for jobs started elsewhere where supported. Keep Stop and
  Cancel available during startup, pending Start, Pause, or Resume, slow or stalled printer
  requests, unreadable saved state, and failed or stalled disk operations. Command line Stop
  remains available while another command runs, including while Start results are saved;
  Moonraker and Snapmaker U1 history reads no longer delay it. Status and confirmation review
  remain available during uploads and commands.
- Stop and Cancel confirmations read status for at most four seconds. After confirmation, allow
  four seconds to begin sending Stop, Cancel of a running job, Pause, or Resume. If nothing was
  sent before the deadline, read fresh status and confirm again. After reconnecting, a waiting
  Elegoo Stop is sent once if the same print is still running and the deadline has not passed.
- Connection or login failures before sending Start, Stop, Cancel, Pause, or Resume report that
  nothing was sent, including when Bambu or Elegoo cannot find or connect to the printer or
  verify its certificate. Offline status reads are unchanged. If Duet already received the
  pause before Stop, or PrusaLink received a command but its next status check failed, Print no
  longer incorrectly reports that nothing was sent.
- If Stop was not sent because time ran out or the running job changed, do not mark the job
  stopped or require a new bed check. A Cancel that was not sent cannot trigger cancellation on
  a later status read without confirmation. A Start refused before sending keeps a recent bed
  check and adds no start time to history.
- Remove temporary printer files after Stop or Cancel, or when a finished job is forgotten or
  expires. Saving results and cleanup continue after the send deadline; PrusaLink also cleans
  up after Stop, Cancel, Pause, or Resume was sent but exceeded its deadline. Reading status
  never sends a printer command.
- On service shutdown, finish answering Stop and Cancel before disconnecting printers,
  preserving their full four seconds to go out. Shutdown takes up to six seconds, releases
  connections, finishes history writes, and retains saved jobs and safety state. This also
  holds for a stop signal sent the moment the service starts.
- Refusals for Start, Stop, Pause, Resume, Cancel and bed clear say in a short sentence what happened
  and what to do next, and say "nothing was sent" only when that is known.
