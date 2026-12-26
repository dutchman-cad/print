### Command line and install

- `dutchman-print serve --log-file PATH` also keeps the service's messages in a private file,
  with the time in UTC and without keys, passwords, access codes, or serial numbers. It uses
  at most two files of 5 MB, and a full or slow disk never delays Stop.
- `dutchman-print service-file --log-file PATH` adds the option to the systemd, launchd, or
  Windows task file and shows how to read the messages.
- `serve` now also writes a message for each printer Stop, and says when the printer did not
  confirm it (`action=stop-not-confirmed`).
