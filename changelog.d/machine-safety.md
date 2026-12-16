### Command line and install

- Require fresh, single-use confirmations and bed-clear acknowledgement before Start,
  including on simulated printers. Bed clearance expires; command line clearance and Start
  must happen in the same run. PrusaLink READY counts as printer-side clearance.
- Check sliced and installed nozzle sizes and reconcile saved jobs after restart. Serialize
  Start attempts per printer, repeat safety checks after waiting, and never resend an
  uncertain Start.
- Keep status, confirmation review, and Stop available while uploads and command outcomes are
  pending. Stop and Cancel can overtake a pending Start, pause, or resume.
- Add confirmed printer Stop for supported printers, including jobs started elsewhere where
  supported, and remove staged files after a job ends.
