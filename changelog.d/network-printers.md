### Command line and install

- Add OctoPrint and Moonraker (Klipper) monitoring, G-code uploads, Start, pause, resume, and
  Cancel, with verified HTTPS and nozzle checks.
- Check printer status after an uncertain OctoPrint or Moonraker command to find out what
  happened.
- Add standalone Duet (RepRapFirmware) and `duet-sbc` (Duet Software Framework) monitoring and
  guarded G-code printing, including pause, resume, Cancel, and Stop. Pause before canceling
  or stopping and check the configured nozzle size.
- Add Repetier-Server monitoring and guarded G-code printing by printer slug. Cancel applies
  only to jobs started by this companion; stopping other jobs, pause, and resume are not
  supported yet.
- Elegoo resin Pause and Resume refusals say plainly that Stop is the one control Print can send.
