### Command line and install

- Start, pause, resume, Cancel, and Stop: PrusaLink, OctoPrint, Moonraker (Klipper), Snapmaker
  U1, and Duet, standalone or with an attached computer (`duet-sbc`). Resume on Moonraker and
  the U1 is off until you set `resume_commissioned = true`. Duet pauses a running job before
  stopping it.
- Bambu Lab in LAN mode: monitoring. Printing and controls are experimental and off until you
  set `lan_control = true` and a start profile. After a reconnect, Start, Pause, and Resume
  wait for fresh reports from the printer; Stop does not wait for the job to be reported again.
- Repetier-Server: Start, and Cancel for jobs Print started. Pause, resume, and stopping other
  jobs are not supported yet.
- Elegoo resin printers: monitoring and Stop. Preparing, starting, pausing, and resuming jobs
  are not supported yet.
- Elegoo Centauri Carbon, Snapmaker 2.0, J1, and Artisan: monitoring only. Snapmaker 2.0 asks
  you to approve the connection on its touchscreen.
- Print checks that the sliced nozzle size matches the printer's before starting. Snapmaker U1
  jobs can use only one tool; jobs using several tools are not supported yet.
