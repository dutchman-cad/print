### Command line and install

- Connect HTTPS OctoPrint, Moonraker, Duet, and Repetier-Server printers through an HTTP
  CONNECT proxy. HTTPS proxy addresses encrypt the connection to the proxy, including proxy
  credentials.
- Monitor Moonraker and Snapmaker U1 through a shared WebSocket connection per printer, with
  reconnect backoff and HTTP fallback when status is unavailable or stale.
- On shutdown, release printer sessions and connections and wait for pending print history
  writes within a shared three-second deadline. Saved jobs and safety state are retained.
