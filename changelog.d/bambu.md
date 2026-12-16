### Command line and install

- Add Bambu Lab LAN monitoring over verified MQTT/TLS with certificate fingerprint enrollment,
  print stages, and dual-extruder temperatures.
- Add experimental Bambu LAN control, enabled only with `lan_control = true` and a configured
  start profile, with verified FTPS uploads, AMS mappings, pause, resume, and Stop. Check
  printer alerts, nozzle size, filament, and SD-card availability before upload; bed leveling
  is enabled by default.
- Add confirmed printer Stop for supported printers, including jobs started elsewhere where
  supported, and remove staged files after terminal outcomes.
