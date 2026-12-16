### Command line and install

- Add OctoPrint and Moonraker (Klipper) monitoring, G-code uploads, Start, pause, resume, and
  Cancel, with verified HTTPS, nozzle checks, and reconciliation when command outcomes are
  uncertain.
- Add standalone Duet (RepRapFirmware) and `duet-sbc` (Duet Software Framework) monitoring and
  guarded G-code printing, including pause, resume, Cancel, and Stop. Pause before cancelling
  or stopping, check the configured nozzle size, and clean up staged files.
- Add Repetier-Server monitoring and guarded G-code printing by printer slug. Cancel applies
  only to jobs started by this companion; stopping other jobs, pause, and resume are not
  supported yet.
