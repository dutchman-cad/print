### Command line and install

- `dutchman-print find --identify` also finds PrusaLink and Duet printers. It sends at most two
  plain GET requests, without a key, to each device on the local network that announced a web page,
  and lists only clear answers. Tested with simulated devices only
  ([docs/print.md](docs/print.md#find-printers-on-your-network)).
- `dutchman-print init` offers the same search for PrusaLink and Duet printers, and says what it
  sends before you answer.
- `dutchman-print find` counts the other devices with a web page that answered.
