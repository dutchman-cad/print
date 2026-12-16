### Command line and install

- Add PrusaLink monitoring, job preparation, upload, Start, pause, resume, and Cancel with
  API-key or Digest authentication. Support embedded and Pi-hosted printers, configured nozzle
  sizes, and explicit storage selection.
- Connect to PrusaLink over HTTP or verified HTTPS, directly or through a configured proxy.
- PrusaLink uploads and controls use fresh connections. Requests refused because a Digest login
  challenge expired are retried once with a fresh challenge; uncertain commands are not
  repeated.
