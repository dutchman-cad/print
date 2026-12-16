### Command line and install

- Connect HTTPS OctoPrint, Moonraker, Duet, and Repetier-Server printers through an HTTP
  CONNECT proxy.
- Encrypt proxy connections and credentials when using an HTTPS proxy address.
- Monitor Moonraker and Snapmaker U1 over WebSocket, with increasing delays between reconnect
  attempts and HTTP status checks when WebSocket status is stale.
- On shutdown, release connections and finish history writes within three seconds, retaining
  saved jobs and safety state.
