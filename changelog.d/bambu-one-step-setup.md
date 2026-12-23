### Command line and install

- `dutchman-print init --read-certificate` sets up a Bambu printer in one go: it reads the
  printer's certificate, shows its fingerprint, and saves it only after you accept it. It works
  with `--add` too, and on a terminal `init` offers it. No access code is sent.
- Scripts add `--accept-certificate SHA256`; if the printer shows another certificate, nothing is
  written.
