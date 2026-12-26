Dutchman Print prepares and sends print jobs from SolidCraft to your own printers. It is for
people who design in SolidCraft and print on machines on their own network, whether that is one
printer or a small farm. It also takes files that your slicer has already sliced.
Start with [Install](https://github.com/dutchman-cad/print/blob/main/README.md#install) and the
[guide](https://github.com/dutchman-cad/print/blob/main/docs/print.md).

**Printer control is new and hasn't been proven on real printers yet.** It has been tested
against simulated printers. Stay beside the printer, and work through the
[hardware checklist](https://github.com/dutchman-cad/print/blob/main/docs/hardware-checklist.md)
before you rely on it.

| Printer or system | Monitor | Start | Pause and resume | Stop | Notes |
| --- | --- | --- | --- | --- | --- |
| Prusa with PrusaLink | Yes | Yes | Yes | Yes | |
| OctoPrint | Yes | Yes | Yes | Yes | |
| Klipper with Moonraker | Yes | Yes | Yes | Yes | Resume is off until you turn it on in the config |
| Snapmaker U1 | Yes | Yes | Yes | Yes | One tool per job; resume is off until you turn it on in the config |
| Duet | Yes | Yes | Yes | Yes | Standalone or with an attached computer; Stop pauses a running job first |
| Bambu Lab in LAN mode | Yes | Experimental | Experimental | Experimental | Control is off until you turn it on in the config |
| Repetier-Server | Yes | Yes | No | No | You can cancel jobs that Print started |
| Elegoo resin printers | Yes | No | No | Yes | |
| Elegoo Centauri Carbon | Yes | No | No | No | |
| Snapmaker 2.0 | Yes | No | No | No | Approve the connection on its touchscreen |
| Snapmaker J1 and Artisan | Partly | No | No | No | Shows modules and firmware, not print progress |
| Simulated printers | Yes | Yes | Yes | Yes | Try everything without a printer |
