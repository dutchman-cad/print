### Command line and install

- Moonraker and OctoPrint printers behind a path prefix, such as a reverse proxy, keep the
  four-second Stop deadline, so a Stop that reached the printer is never reported as not sent.
  Stop counts a cancellation the printer confirmed as success, as Cancel does.
- Cancel reports that nothing was sent when the printer cannot be reached or refuses sign-in
  before Cancel goes out. Repetier-Server removes the staged model after Stop or Cancel.
- Ctrl-C at the confirmation prompt after preparing a job always ends the command.
- The farm guide's Stop script no longer passes `--json`, which Stop does not accept.
