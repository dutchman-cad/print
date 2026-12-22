### Command line and install

- Commands with JSON output return one JSON document, even on failure. When Print knows nothing
  reached the printer, errors include `"sent": false`. Exit codes are 0 for success, 1 for a
  failure, 2 for invalid arguments, and 130 for Ctrl-C after a job was prepared.
- Messages say what happened and what to do next, without showing credentials or private
  printer addresses.
- Saved jobs, the queue, and history survive a restart or power cut. If a saved file is
  damaged, Print names it and how to recover, and loads the repaired file without a restart.
