### Command line and install

- Add Bambu LAN monitoring with verified MQTT/TLS, certificate fingerprint enrollment, print
  stages, and dual-extruder temperatures.
- Enable experimental Bambu uploads and controls with `lan_control = true` and a configured
  start profile. Upload over verified FTPS with AMS mappings; check alerts, nozzle size,
  filament, and SD-card availability first. Bed leveling is enabled by default.
- After reconnecting, Bambu Start waits for fresh ready status, and Pause and Resume wait for
  the running job to be reported again. Stop remains available immediately.
- Keep showing why a Bambu printer is offline while Print retries the connection.
