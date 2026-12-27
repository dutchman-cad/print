### Command line and install

- Show reported AMS slots, the external spool and backend tool identities in the JSON printer reports and with `printers --slots`; unreported filament attributes remain unknown.
- Review sliced filament requirements against reported slots, with advisory matches and a saved explicit Bambu `--slot-map` option that is checked again before Start.
- Bind Start confirmation to the saved review and observed slot contents while keeping Stop and Cancel independent of slot data.
