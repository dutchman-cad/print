Dutchman Print

Open Dutchman Print from the Start menu to start the local service and open your
print farm in your default browser. Use dutchman-print in a new terminal for the
command line. Slicers are installed separately.

Settings: %APPDATA%\dutchman-print
App job data: %LOCALAPPDATA%\dutchman-print (or the data folder you chose).
Command line jobs may use %TEMP%\dutchman-print or --data-dir.
Upgrading or uninstalling Print leaves these folders alone.

Before upgrading or uninstalling, Print asks to close its local programs.
Prints already running on printers go on. Reopen Print afterward to monitor them.
For an unattended upgrade or uninstall, use /CLOSEPRINT to allow this; otherwise
a running Print blocks setup (exit 7) or uninstall (exit 1).

Install an upgrade over the existing version. Older installers cannot replace
a newer version. Uninstall first if you need to install an older version.

https://github.com/dutchman-cad/print
Publisher: Dutchman CAD. License: Apache-2.0. See LICENSE and the included notices.
