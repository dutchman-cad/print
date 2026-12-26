### Safety

- Every machine action needs a fresh confirmation that works once. Confirmations expire, and a
  service restart cancels them.
- Start also needs a recent check that the bed is clear. After a Stop, a canceled print, or a
  service restart, check the bed again.
- Start is never sent again once it may have reached the printer. If the outcome is uncertain,
  look at the printer before doing anything else.
- "Nothing was sent" means exactly that: the command did not reach the printer and will not be
  sent later. When Print cannot be sure, it says so.
- Stop ends the running job, even one started elsewhere, on printers that support it. It stays
  available while another command is waiting, when the printer is slow, and when saved files are
  damaged. Read [Stop: read this first](https://github.com/dutchman-cad/print/blob/main/docs/print.md#stop-read-this-first).
- Preparing a job or reading status never starts, pauses, or stops a print. Shutting down the
  service leaves prints running.
- HTTPS and Bambu connections always verify the printer's certificate. Messages leave out
  credentials and private printer addresses.
- The service listens only on this computer unless you choose another address. Set a password before
  you do; without one, Print warns you and the farm page stays off for other computers.
