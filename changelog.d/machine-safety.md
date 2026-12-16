### Command line and install

- Require fresh, single-use confirmation and a recently cleared bed before Start, including on
  simulated printers.
- Command line bed clearance and Start must happen in the same run.
- Treat PrusaLink READY status as bed clearance.
- Check nozzle sizes and saved jobs before Start, and repeat checks after waiting.
- Never resend a Start whose outcome is uncertain.
- Keep status and confirmation review available while uploads and commands are pending.
- Keep Stop and Cancel available during startup and while Start, Pause, or Resume is pending,
  including while saving Start results.
- Bambu, Duet, Elegoo, and PrusaLink Stop and Cancel bypass busy queues, slow requests, and
  stalled connections.
- Moonraker and Snapmaker U1 status polls no longer delay Stop while reading job history.
- Allow four seconds to begin sending a confirmed Stop, Cancel of a running job, Pause, or
  Resume. If time runs out before sending, report that nothing was sent and require fresh
  confirmation.
- When a printer refuses the connection or login before a command is written, the reply says
  nothing was sent.
- Keep saving results and cleaning up files after the Stop send deadline passes.
- Do not mark a job as stopped or require a new bed check when Stop was not sent because time
  ran out or the running job changed.
- After reconnecting, send a waiting Elegoo Stop once if the same print is still running.
- Finish answering Stop and Cancel before disconnecting printers during service shutdown.
- Stop and Cancel confirmations read printer status for at most four seconds.
- Add confirmed Stop, including for jobs started elsewhere where supported.
- Remove temporary print files from the printer after Stop or Cancel, or when a finished job is
  forgotten or expires. Reading status never sends anything to a printer.
- PrusaLink also removes these files after Stop, Cancel, Pause, or Resume when the command went
  out but its four-second deadline passed.
- A Cancel that was not sent no longer leaves the job marked for cancelling, so a later status
  read cannot cancel it without a confirmation.
- A Start refused before anything was sent keeps a recent bed check and adds no start time to
  history.
- During service shutdown, a confirmed Stop or Cancel keeps its full four seconds to go out;
  shutdown now takes up to six seconds.
- A Duet Stop whose pause already went out is no longer reported as "nothing was sent" when
  its four seconds run out, and PrusaLink no longer says so after a failed follow-up read.
- When Print cannot connect to a printer to send Stop, Cancel, Pause, Resume or Start, the
  reply now says nothing was sent. Status reads from an offline printer are unchanged.
