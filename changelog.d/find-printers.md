### Command line and install

- Add `dutchman-print find`, which lists OctoPrint and Moonraker printers that announce themselves
  on the local network, with the `init` command for each. It sends only the standard multicast DNS
  question and never connects to a device. `--json` gives the same list.
