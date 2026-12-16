### Command line and install

- Require fresh, single-use confirmation and a recently cleared bed before Start, including
  on simulated printers.
- Command line bed clearance and Start must happen in the same run; PrusaLink READY counts as
  clearance.
- Check nozzle sizes and saved jobs before Start, and repeat checks after waiting.
- Never resend a Start whose outcome is uncertain.
- Keep status and confirmation review available while uploads and commands are pending.
- Keep Stop and Cancel available during startup and while Start, pause, or resume is pending,
  including while saving Start results.
- Bambu, Duet, Elegoo, and PrusaLink Stop and Cancel bypass busy queues, slow requests, and
  stalled connections.
- Moonraker and Snapmaker U1 status polls no longer delay Stop while reading job history.
- Allow four seconds to begin sending a confirmed Stop, Cancel of a running job, Pause or
  Resume. If time runs out before sending, report that nothing was sent and require fresh
  confirmation.
- When a printer refuses the connection or login before a command is written, the reply says
  nothing was sent.
- Keep saving results and cleaning up files after the Stop send deadline passes.
- Do not record a Stop that was not sent, because time ran out or the job changed first, as a
  stopped job or request a new bed check for it.
- After reconnecting, send a waiting Elegoo Stop once if the same print is still running.
- Finish answering Stop and Cancel before disconnecting printers during service shutdown.
- Stop and Cancel confirmations read printer status for at most four seconds.
- Add confirmed Stop, including for jobs started elsewhere where supported.
- Remove staged files when jobs end.
- PrusaLink deletes its staged print file after Stop, Cancel, Pause or Resume even when the
  four seconds ran out after the command went out.
- Withdraw only the refused Cancel’s own cancellation mark when nothing was sent, so
  status reads do not cancel the job later; preserve concurrent Cancels. See docs/print.md
  and docs/print-api.md for refusal and retry behavior.
