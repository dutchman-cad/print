### Command line and install

- Bambu Stop and Cancel take priority over queued commands and telemetry on the existing MQTT connection, wait for queue space instead of refusing, and interrupt reconnect backoff.
- docs/print.md and docs/print-api.md describe priority and the retained execution checks.
