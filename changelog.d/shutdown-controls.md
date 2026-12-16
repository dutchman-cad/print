### Command line and install

- Close the send boundary for pending Stop, Cancel, Pause and Resume requests when the
  service begins shutting down, while retaining replies for sends already in flight.
- docs/print.md and docs/print-api.md describe not-sent replies during shutdown.
