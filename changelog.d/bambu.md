### Command line and install

- Add Bambu LAN monitoring with verified MQTT/TLS, fingerprint enrollment, print stages, and
  dual-extruder temperatures.
- Enable experimental Bambu uploads and controls with `lan_control = true` and a configured
  start profile.
- Check Bambu alerts, nozzle size, filament, and SD-card availability before verified FTPS
  uploads with AMS mappings.
- Enable Bambu bed leveling by default.
- After reconnecting, Bambu Start waits for a fresh ready status, and Pause and Resume for
  the running job to be reported again; Stop works at once.
