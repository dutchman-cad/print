### Command line and install

- `dutchman-print serve` can run a program of yours when a print finishes, fails, or is
  stopped, or when a printer needs attention. Add a `[notify]` table to the config to turn it
  on. The program gets the event as JSON, each ended print is announced once, and a slow or
  missing program never delays a print or Stop.
