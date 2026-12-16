### Command line and install

- Connect HTTPS OctoPrint, Moonraker, Duet, and Repetier-Server printers through an HTTP
  CONNECT proxy.
- Encrypt proxy connections and credentials when using an HTTPS proxy address.
- Monitor Moonraker and Snapmaker U1 over WebSocket, with reconnect backoff and HTTP fallback
  for stale status.
- On shutdown, release connections and finish history writes within three seconds, retaining
  saved jobs and safety state.
