### Command line and install

- Cancel pending HTTP handlers before service cleanup so a held upload cannot continue toward Start during shutdown.
- Drain history writes alongside backend disconnects within the shared shutdown deadline. See docs/print.md and docs/print-api.md for shutdown and reconciliation behavior.
