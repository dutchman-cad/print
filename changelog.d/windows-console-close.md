### Command line and install

- Windows console close, Ctrl-Break, logoff, and shutdown request graceful service shutdown,
  with independent signal registration so one unavailable event leaves the others working.
- docs/print.md explains that Windows can terminate the process before confirmed actions
  and history writes finish within the service's six-second shutdown budget.
