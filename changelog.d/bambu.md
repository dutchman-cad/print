### Command line and install

- Add Bambu LAN monitoring with verified MQTT/TLS, certificate fingerprint enrollment, print
  stages, and dual-extruder temperatures.
- Enable experimental Bambu uploads and controls with `lan_control = true` and a configured
  start profile.
- Check Bambu alerts, nozzle size, filament, and SD-card availability before uploads.
- Upload over verified FTPS with AMS mappings.
- Enable Bambu bed leveling by default.
- After reconnecting, Bambu Start waits for a fresh ready status.
- After reconnecting, Bambu Pause and Resume wait for the running job to be reported again.
- Bambu Stop remains available immediately after reconnecting.
