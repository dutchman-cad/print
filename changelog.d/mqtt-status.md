### Command line and install

- Add optional outbound MQTT farm status and Home Assistant discovery with `mqtt check`; real broker interoperability remains unverified.
- Publish each printer's last good reading time and availability after 60 seconds without
  a good read. Share service status reads, limit idle refreshes to once per minute, and
  reread history only after its file changes. Preserve damaged discovery manifests and
  keep Stop, Cancel and shutdown independent of silent, partial or missing brokers.
