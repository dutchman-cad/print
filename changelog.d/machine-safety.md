### Command line and install

- Require fresh, single-use confirmation and a recently cleared bed before Start, including
  on simulated printers.
- Command line bed clearance and Start must happen in the same run; PrusaLink READY counts as
  clearance.
- Check nozzle sizes and saved jobs before Start, repeat checks after waiting, and never
  resend an uncertain Start.
- Keep status and confirmation review available while uploads and commands are pending.
- Keep Stop and Cancel available during startup, pending Start, pause, resume, and slow Start
  saves.
- Bambu, Duet, Elegoo, and PrusaLink Stop and Cancel bypass busy queues, slow requests, and
  stalled connections.
- A Moonraker or Snapmaker U1 status poll no longer holds back a Stop while it reads the
  printer's job history.
- A confirmed Stop, or Cancel of a running job, goes out within four seconds or not at all,
  and says so, instead of waiting without limit behind another command; saving and cleanup
  afterwards always finish. One that ran out of time, or was refused before sending because the
  job changed or the printer cannot do it, is not recorded as stopped and does not ask for a new
  bed check.
- Send a waiting Elegoo Stop once after reconnecting at once if the same print is still
  running.
- Finish answering Stop and Cancel before disconnecting printers during service shutdown.
- Stop and Cancel confirmations no longer wait for a Start that is saving, and read the
  printer for at most four seconds instead of up to a minute.
- Add confirmed Stop, including for jobs started elsewhere where supported, and remove staged
  files when jobs end.
