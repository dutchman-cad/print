### Command line and install

- `dutchman-print init --add` writes the first `[slicer]` table when the file has no slicer and the
  new printer uses PrusaSlicer or OrcaSlicer, for example after starting with a monitoring-only
  printer. It refuses, with their ids, if other printers would start using that slicer.
- `init --add` names the slicer table it added and the slicer it is for.
