# Guide section audit

Every pre-existing section heading is retained. Counts below compare original nonblank lines with the final whole guide so moved text is distinguished from replacement. TOML fences remain TOML.

## origin/wip/print-stack-slots

| Original section | Nonblank lines | Retained somewhere | Disposition |
|---|---:|---:|---|
| Introduction | 0 | 0 | All lines retained. |
| # Dutchman Print | 22 | 22 | All lines retained. |
| ## When something doesn't work | 79 | 78 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ### A doctor report for a bug report | 9 | 9 | All lines retained. |
| ## Words used here | 8 | 8 | All lines retained. |
| ## Stop: read this first | 63 | 63 | All lines retained. |
| ## Config | 57 | 57 | All lines retained. |
| ## Slicer | 10 | 10 | All lines retained. |
| # path = "/path/to/prusa-slicer" | 0 | 0 | All lines retained. |
| # datadir = "/path/to/PrusaSlicer" | 72 | 72 | All lines retained. |
| # No printer_profile, print_profile, or filament_profile: Cura uses the files above. | 63 | 63 | All lines retained. |
| ### What OrcaSlicer's command line needs | 34 | 34 | All lines retained. |
| ### Models from SolidCraft | 25 | 25 | All lines retained. |
| ### STL files | 38 | 38 | All lines retained. |
| ### Build volume | 45 | 45 | All lines retained. |
| ### Already sliced files | 103 | 103 | All lines retained. |
| ### Upload from a slicer | 51 | 51 | All lines retained. |
| ### Estimates and previews | 32 | 32 | All lines retained. |
| ## Filament left | 55 | 55 | All lines retained. |
| ### Preset names | 35 | 35 | All lines retained. |
| ## Find and start a waiting job | 23 | 23 | All lines retained. |
| ## Filament slots | 61 | 61 | All lines retained. |
| ## Commands | 227 | 227 | All lines retained. |
| ### Set up CuraEngine during init | 14 | 14 | All lines retained. |
| ### Set up a printer without a slicer | 21 | 21 | All lines retained. |
| ### Read a Bambu certificate during init | 18 | 18 | All lines retained. |
| ### Find printers on your network | 62 | 62 | All lines retained. |
| ### Look for printers during init | 17 | 17 | All lines retained. |
| ### Add another printer | 34 | 34 | All lines retained. |
| ### Simulated scenarios | 40 | 40 | All lines retained. |
| ### Saved service state | 50 | 50 | All lines retained. |
| ### Unfinished uploads | 5 | 5 | All lines retained. |
| ### Private job paths | 5 | 5 | All lines retained. |
| ### Damaged private state | 17 | 17 | All lines retained. |
| #### Save limits | 53 | 53 | All lines retained. |
| ### Why a printer is offline | 14 | 14 | All lines retained. |
| ## Print history | 26 | 26 | All lines retained. |
| ### Summary and CSV | 89 | 89 | All lines retained. |
| ## Plugin API | 116 | 116 | All lines retained. |
| ## Farm page | 30 | 30 | All lines retained. |
| ## Service shutdown | 32 | 32 | All lines retained. |
| ## Run the service in the background | 28 | 28 | All lines retained. |
| ### Background service file | 40 | 40 | All lines retained. |
| #### Service password | 13 | 13 | All lines retained. |
| ### Log file | 24 | 24 | All lines retained. |
| #### What to attach to a bug report | 7 | 7 | All lines retained. |
| ### Linux: systemd user unit | 9 | 9 | All lines retained. |
| # To ask for a password, remove the # below and create the file: | 0 | 0 | All lines retained. |
| # EnvironmentFile=%h/.config/dutchman-print/serve.env | 20 | 20 | All lines retained. |
| ### macOS: launchd agent | 44 | 44 | All lines retained. |
| ### Windows: Task Scheduler | 22 | 22 | All lines retained. |
| ### Turn off automatic starting | 8 | 8 | All lines retained. |
| ## Move, back up or remove an install | 7 | 7 | All lines retained. |
| ### Back up | 9 | 0 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ### Move to another computer | 13 | 0 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ### Go back to an older version | 2 | 2 | All lines retained. |
| ### Remove Print | 9 | 9 | All lines retained. |
| ## Server settings and hardening | 43 | 43 | All lines retained. |
| ### Flatpak manual check | 46 | 46 | All lines retained. |
| ## PrusaLink | 17 | 17 | All lines retained. |
| # path = "/path/to/prusa-slicer" | 7 | 7 | All lines retained. |
| # build_volume = [180, 180, 180] # refuse files that extrude outside it | 18 | 18 | All lines retained. |
| # storage = "local" # needed only when automatic selection is ambiguous | 103 | 103 | All lines retained. |
| ## OctoPrint | 10 | 10 | All lines retained. |
| # path = "/path/to/prusa-slicer" | 77 | 77 | All lines retained. |
| ## Bambu Lab LAN control (experimental) | 24 | 24 | All lines retained. |
| # path = "/path/to/prusa-slicer" | 2 | 2 | All lines retained. |
| # path = "/path/to/orca-slicer" | 0 | 0 | All lines retained. |
| # datadir = "/path/to/OrcaSlicer" | 19 | 19 | All lines retained. |
| # port = 8883 # Optional MQTT TLS port; defaults to 8883. | 0 | 0 | All lines retained. |
| # ftps_port = 990 # Optional implicit FTPS port. | 4 | 4 | All lines retained. |
| # Alternatively remove ca_file and set cert_sha256 to 64 hexadecimal digits. | 98 | 98 | All lines retained. |
| # Map every project filament, numbered from 1, to a zero-based global AMS slot. | 0 | 0 | All lines retained. |
| # ams_mapping = { "1" = 3, "2" = 0 } | 27 | 27 | All lines retained. |
| ## Moonraker (Klipper) | 10 | 10 | All lines retained. |
| # path = "/path/to/prusa-slicer" | 82 | 82 | All lines retained. |
| ## Snapmaker U1 | 37 | 37 | All lines retained. |
| ## Duet (RepRapFirmware standalone) | 96 | 96 | All lines retained. |
| ### Duet with SBC (Duet Software Framework) | 29 | 29 | All lines retained. |
| ## Repetier-Server | 38 | 38 | All lines retained. |
| ### Status | 19 | 19 | All lines retained. |
| ### Preparation and Start | 29 | 29 | All lines retained. |
| ### Cancel, Stop, pause, and resume | 18 | 18 | All lines retained. |
| ### What needs a real server | 11 | 11 | All lines retained. |
| ## Elegoo (SDCP) | 25 | 25 | All lines retained. |
| # port = 3030 # Optional; resin defaults to 3030. | 0 | 0 | All lines retained. |
| # mainboard_id = "000000000001d354" # Optional; refuse reports from any other mainboard. | 16 | 16 | All lines retained. |
| ### Connection and freshness | 21 | 21 | All lines retained. |
| ### Resin status | 18 | 18 | All lines retained. |
| ### Centauri status | 14 | 14 | All lines retained. |
| ### What Print can do | 26 | 26 | All lines retained. |
| ## Snapmaker 2.0 and J1/Artisan | 19 | 19 | All lines retained. |
| # port = 8080 # Optional; defaults to 8080. | 6 | 6 | All lines retained. |
| # port = 8888 # Optional; defaults to 8888. | 6 | 6 | All lines retained. |
| ### Snapmaker 2.0 | 27 | 27 | All lines retained. |
| ### Snapmaker J1 and Artisan | 30 | 30 | All lines retained. |
| ### Why there is no control | 6 | 6 | All lines retained. |
| ### What needs a real printer | 11 | 11 | All lines retained. |
| ## Stop a printer and clean staged files | 24 | 24 | All lines retained. |
| ## Releasing | 41 | 41 | All lines retained. |
| ### Package managers | 22 | 22 | All lines retained. |
| ### Release checks | 8 | 8 | All lines retained. |
| ## Print farm queue | 115 | 115 | All lines retained. |
| ### Queue completion forecast | 25 | 25 | All lines retained. |
| ### Fuzzing | 6 | 6 | All lines retained. |
| ## Notifications | 56 | 56 | All lines retained. |
| ## Read-only checklist command | 28 | 28 | All lines retained. |
| ## Camera | 54 | 54 | All lines retained. |
| ## Forward proxies for printers | 27 | 27 | All lines retained. |
| ## Test coverage | 28 | 28 | All lines retained. |
| ## Documentation link checks | 10 | 10 | All lines retained. |
| ## Exit codes | 30 | 30 | All lines retained. |
| ## Look into a print file | 91 | 91 | All lines retained. |
| ## Cost configuration | 77 | 77 | All lines retained. |
| ## Terminal watch and shell tools | 75 | 75 | All lines retained. |
| ## Printer care | 55 | 55 | All lines retained. |
| ## Statistics | 45 | 45 | All lines retained. |
| ## Home Assistant and MQTT | 60 | 60 | All lines retained. |
| ## Messages on your phone | 26 | 26 | All lines retained. |
| # File contents: https://discord.com/api/webhooks/your-id/your-secret | 85 | 85 | All lines retained. |
| ## Several parts on one plate | 75 | 75 | All lines retained. |
| ## Print something again | 67 | 67 | All lines retained. |
| ## Projects | 69 | 69 | All lines retained. |
| ### Start checks for project parts and chosen slots | 21 | 21 | All lines retained. |

## origin/wip/print-backup-limits

| Original section | Nonblank lines | Retained somewhere | Disposition |
|---|---:|---:|---|
| Introduction | 0 | 0 | All lines retained. |
| # Dutchman Print | 22 | 22 | All lines retained. |
| ## Words used here | 8 | 8 | All lines retained. |
| ## Stop: read this first | 63 | 63 | All lines retained. |
| ## Config | 54 | 54 | All lines retained. |
| ## Slicer | 10 | 10 | All lines retained. |
| # path = "/path/to/prusa-slicer" | 0 | 0 | All lines retained. |
| # datadir = "/path/to/PrusaSlicer" | 72 | 72 | All lines retained. |
| # No printer_profile, print_profile, or filament_profile: Cura uses the files above. | 63 | 63 | All lines retained. |
| ### What OrcaSlicer's command line needs | 34 | 34 | All lines retained. |
| ### Models from SolidCraft | 25 | 25 | All lines retained. |
| ### STL files | 38 | 38 | All lines retained. |
| ### Build volume | 45 | 45 | All lines retained. |
| ### Already sliced files | 103 | 103 | All lines retained. |
| ### Upload from a slicer | 51 | 51 | All lines retained. |
| ### Estimates and previews | 32 | 32 | All lines retained. |
| ### Preset names | 35 | 35 | All lines retained. |
| ## Find and start a waiting job | 23 | 23 | All lines retained. |
| ## Commands | 224 | 223 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ### Set up CuraEngine during init | 14 | 14 | All lines retained. |
| ### Set up a printer without a slicer | 21 | 21 | All lines retained. |
| ### Read a Bambu certificate during init | 18 | 18 | All lines retained. |
| ### Find printers on your network | 62 | 62 | All lines retained. |
| ### Look for printers during init | 17 | 17 | All lines retained. |
| ### Add another printer | 34 | 34 | All lines retained. |
| ### Simulated scenarios | 40 | 40 | All lines retained. |
| ### Saved service state | 46 | 46 | All lines retained. |
| ### Unfinished uploads | 5 | 5 | All lines retained. |
| ### Private job paths | 5 | 5 | All lines retained. |
| ### Damaged private state | 17 | 17 | All lines retained. |
| #### Save limits | 53 | 53 | All lines retained. |
| ### Why a printer is offline | 14 | 14 | All lines retained. |
| ## Print history | 26 | 26 | All lines retained. |
| ### Summary and CSV | 87 | 86 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ## Plugin API | 116 | 115 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ## Farm page | 30 | 30 | All lines retained. |
| ## Service shutdown | 32 | 32 | All lines retained. |
| ## Run the service in the background | 28 | 28 | All lines retained. |
| ### Background service file | 40 | 40 | All lines retained. |
| #### Service password | 13 | 13 | All lines retained. |
| ### Log file | 24 | 24 | All lines retained. |
| #### What to attach to a bug report | 5 | 5 | All lines retained. |
| ### Linux: systemd user unit | 9 | 9 | All lines retained. |
| # To ask for a password, remove the # below and create the file: | 0 | 0 | All lines retained. |
| # EnvironmentFile=%h/.config/dutchman-print/serve.env | 20 | 20 | All lines retained. |
| ### macOS: launchd agent | 44 | 44 | All lines retained. |
| ### Windows: Task Scheduler | 22 | 22 | All lines retained. |
| ### Turn off automatic starting | 8 | 8 | All lines retained. |
| ## Move, back up or remove an install | 7 | 7 | All lines retained. |
| ### Back up | 63 | 63 | All lines retained. |
| ### Move to another computer | 30 | 30 | All lines retained. |
| ### Go back to an older version | 2 | 2 | All lines retained. |
| ### Remove Print | 9 | 9 | All lines retained. |
| ## Server settings and hardening | 43 | 43 | All lines retained. |
| ### Flatpak manual check | 46 | 46 | All lines retained. |
| ## PrusaLink | 17 | 17 | All lines retained. |
| # path = "/path/to/prusa-slicer" | 7 | 7 | All lines retained. |
| # build_volume = [180, 180, 180] # refuse files that extrude outside it | 18 | 18 | All lines retained. |
| # storage = "local" # needed only when automatic selection is ambiguous | 103 | 103 | All lines retained. |
| ## OctoPrint | 10 | 10 | All lines retained. |
| # path = "/path/to/prusa-slicer" | 77 | 77 | All lines retained. |
| ## Bambu Lab LAN control (experimental) | 21 | 21 | All lines retained. |
| # path = "/path/to/prusa-slicer" | 2 | 2 | All lines retained. |
| # path = "/path/to/orca-slicer" | 0 | 0 | All lines retained. |
| # datadir = "/path/to/OrcaSlicer" | 19 | 19 | All lines retained. |
| # port = 8883 # Optional MQTT TLS port; defaults to 8883. | 0 | 0 | All lines retained. |
| # ftps_port = 990 # Optional implicit FTPS port. | 4 | 4 | All lines retained. |
| # Alternatively remove ca_file and set cert_sha256 to 64 hexadecimal digits. | 98 | 98 | All lines retained. |
| # Map every project filament, numbered from 1, to a zero-based global AMS slot. | 0 | 0 | All lines retained. |
| # ams_mapping = { "1" = 3, "2" = 0 } | 27 | 27 | All lines retained. |
| ## Moonraker (Klipper) | 10 | 10 | All lines retained. |
| # path = "/path/to/prusa-slicer" | 82 | 82 | All lines retained. |
| ## Snapmaker U1 | 37 | 37 | All lines retained. |
| ## Duet (RepRapFirmware standalone) | 96 | 96 | All lines retained. |
| ### Duet with SBC (Duet Software Framework) | 29 | 29 | All lines retained. |
| ## Repetier-Server | 38 | 38 | All lines retained. |
| ### Status | 19 | 19 | All lines retained. |
| ### Preparation and Start | 29 | 29 | All lines retained. |
| ### Cancel, Stop, pause, and resume | 18 | 18 | All lines retained. |
| ### What needs a real server | 11 | 11 | All lines retained. |
| ## Elegoo (SDCP) | 25 | 25 | All lines retained. |
| # port = 3030 # Optional; resin defaults to 3030. | 0 | 0 | All lines retained. |
| # mainboard_id = "000000000001d354" # Optional; refuse reports from any other mainboard. | 16 | 16 | All lines retained. |
| ### Connection and freshness | 21 | 21 | All lines retained. |
| ### Resin status | 18 | 18 | All lines retained. |
| ### Centauri status | 14 | 14 | All lines retained. |
| ### What Print can do | 26 | 26 | All lines retained. |
| ## Snapmaker 2.0 and J1/Artisan | 19 | 19 | All lines retained. |
| # port = 8080 # Optional; defaults to 8080. | 6 | 6 | All lines retained. |
| # port = 8888 # Optional; defaults to 8888. | 6 | 6 | All lines retained. |
| ### Snapmaker 2.0 | 27 | 27 | All lines retained. |
| ### Snapmaker J1 and Artisan | 30 | 30 | All lines retained. |
| ### Why there is no control | 6 | 6 | All lines retained. |
| ### What needs a real printer | 11 | 11 | All lines retained. |
| ## Stop a printer and clean staged files | 24 | 24 | All lines retained. |
| ## Releasing | 49 | 49 | All lines retained. |
| ## Print farm queue | 113 | 112 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ### Fuzzing | 6 | 6 | All lines retained. |
| ## Notifications | 56 | 56 | All lines retained. |
| ## Read-only checklist command | 28 | 28 | All lines retained. |
| ## Forward proxies for printers | 27 | 27 | All lines retained. |
| ## Test coverage | 28 | 28 | All lines retained. |
| ## Documentation link checks | 10 | 10 | All lines retained. |
| ## Exit codes | 30 | 30 | All lines retained. |

## origin/wip/print-inbox-hiccups

| Original section | Nonblank lines | Retained somewhere | Disposition |
|---|---:|---:|---|
| Introduction | 0 | 0 | All lines retained. |
| # Dutchman Print | 22 | 22 | All lines retained. |
| ## Words used here | 8 | 8 | All lines retained. |
| ## Stop: read this first | 63 | 63 | All lines retained. |
| ## Config | 54 | 54 | All lines retained. |
| ## Slicer | 10 | 10 | All lines retained. |
| # path = "/path/to/prusa-slicer" | 0 | 0 | All lines retained. |
| # datadir = "/path/to/PrusaSlicer" | 72 | 72 | All lines retained. |
| # No printer_profile, print_profile, or filament_profile: Cura uses the files above. | 63 | 63 | All lines retained. |
| ### What OrcaSlicer's command line needs | 34 | 34 | All lines retained. |
| ### Models from SolidCraft | 25 | 25 | All lines retained. |
| ### STL files | 38 | 38 | All lines retained. |
| ### Build volume | 45 | 45 | All lines retained. |
| ### Already sliced files | 103 | 103 | All lines retained. |
| ### Upload from a slicer | 51 | 51 | All lines retained. |
| ### Estimates and previews | 32 | 32 | All lines retained. |
| ### Preset names | 35 | 35 | All lines retained. |
| ## Find and start a waiting job | 23 | 23 | All lines retained. |
| ## Commands | 224 | 223 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ### Set up CuraEngine during init | 14 | 14 | All lines retained. |
| ### Set up a printer without a slicer | 21 | 21 | All lines retained. |
| ### Read a Bambu certificate during init | 18 | 18 | All lines retained. |
| ### Find printers on your network | 62 | 62 | All lines retained. |
| ### Look for printers during init | 17 | 17 | All lines retained. |
| ### Add another printer | 34 | 34 | All lines retained. |
| ### Simulated scenarios | 40 | 40 | All lines retained. |
| ### Saved service state | 46 | 46 | All lines retained. |
| ### Unfinished uploads | 5 | 5 | All lines retained. |
| ### Private job paths | 5 | 5 | All lines retained. |
| ### Damaged private state | 17 | 17 | All lines retained. |
| #### Save limits | 53 | 53 | All lines retained. |
| ### Why a printer is offline | 14 | 14 | All lines retained. |
| ## Print history | 26 | 26 | All lines retained. |
| ### Summary and CSV | 87 | 86 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ## Plugin API | 116 | 115 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ## Farm page | 30 | 30 | All lines retained. |
| ## Service shutdown | 32 | 32 | All lines retained. |
| ## Run the service in the background | 28 | 28 | All lines retained. |
| ### Background service file | 40 | 40 | All lines retained. |
| #### Service password | 13 | 13 | All lines retained. |
| ### Log file | 24 | 24 | All lines retained. |
| #### What to attach to a bug report | 5 | 5 | All lines retained. |
| ### Linux: systemd user unit | 9 | 9 | All lines retained. |
| # To ask for a password, remove the # below and create the file: | 0 | 0 | All lines retained. |
| # EnvironmentFile=%h/.config/dutchman-print/serve.env | 20 | 20 | All lines retained. |
| ### macOS: launchd agent | 44 | 44 | All lines retained. |
| ### Windows: Task Scheduler | 22 | 22 | All lines retained. |
| ### Turn off automatic starting | 8 | 8 | All lines retained. |
| ## Move, back up or remove an install | 7 | 7 | All lines retained. |
| ### Back up | 9 | 0 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ### Move to another computer | 13 | 0 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ### Go back to an older version | 2 | 2 | All lines retained. |
| ### Remove Print | 9 | 9 | All lines retained. |
| ## Server settings and hardening | 43 | 43 | All lines retained. |
| ### Flatpak manual check | 46 | 46 | All lines retained. |
| ## PrusaLink | 17 | 17 | All lines retained. |
| # path = "/path/to/prusa-slicer" | 7 | 7 | All lines retained. |
| # build_volume = [180, 180, 180] # refuse files that extrude outside it | 18 | 18 | All lines retained. |
| # storage = "local" # needed only when automatic selection is ambiguous | 103 | 103 | All lines retained. |
| ## OctoPrint | 10 | 10 | All lines retained. |
| # path = "/path/to/prusa-slicer" | 77 | 77 | All lines retained. |
| ## Bambu Lab LAN control (experimental) | 21 | 21 | All lines retained. |
| # path = "/path/to/prusa-slicer" | 2 | 2 | All lines retained. |
| # path = "/path/to/orca-slicer" | 0 | 0 | All lines retained. |
| # datadir = "/path/to/OrcaSlicer" | 19 | 19 | All lines retained. |
| # port = 8883 # Optional MQTT TLS port; defaults to 8883. | 0 | 0 | All lines retained. |
| # ftps_port = 990 # Optional implicit FTPS port. | 4 | 4 | All lines retained. |
| # Alternatively remove ca_file and set cert_sha256 to 64 hexadecimal digits. | 98 | 98 | All lines retained. |
| # Map every project filament, numbered from 1, to a zero-based global AMS slot. | 0 | 0 | All lines retained. |
| # ams_mapping = { "1" = 3, "2" = 0 } | 27 | 27 | All lines retained. |
| ## Moonraker (Klipper) | 10 | 10 | All lines retained. |
| # path = "/path/to/prusa-slicer" | 82 | 82 | All lines retained. |
| ## Snapmaker U1 | 37 | 37 | All lines retained. |
| ## Duet (RepRapFirmware standalone) | 96 | 96 | All lines retained. |
| ### Duet with SBC (Duet Software Framework) | 29 | 29 | All lines retained. |
| ## Repetier-Server | 38 | 38 | All lines retained. |
| ### Status | 19 | 19 | All lines retained. |
| ### Preparation and Start | 29 | 29 | All lines retained. |
| ### Cancel, Stop, pause, and resume | 18 | 18 | All lines retained. |
| ### What needs a real server | 11 | 11 | All lines retained. |
| ## Elegoo (SDCP) | 25 | 25 | All lines retained. |
| # port = 3030 # Optional; resin defaults to 3030. | 0 | 0 | All lines retained. |
| # mainboard_id = "000000000001d354" # Optional; refuse reports from any other mainboard. | 16 | 16 | All lines retained. |
| ### Connection and freshness | 21 | 21 | All lines retained. |
| ### Resin status | 18 | 18 | All lines retained. |
| ### Centauri status | 14 | 14 | All lines retained. |
| ### What Print can do | 26 | 26 | All lines retained. |
| ## Snapmaker 2.0 and J1/Artisan | 19 | 19 | All lines retained. |
| # port = 8080 # Optional; defaults to 8080. | 6 | 6 | All lines retained. |
| # port = 8888 # Optional; defaults to 8888. | 6 | 6 | All lines retained. |
| ### Snapmaker 2.0 | 27 | 27 | All lines retained. |
| ### Snapmaker J1 and Artisan | 30 | 30 | All lines retained. |
| ### Why there is no control | 6 | 6 | All lines retained. |
| ### What needs a real printer | 11 | 11 | All lines retained. |
| ## Stop a printer and clean staged files | 24 | 24 | All lines retained. |
| ## Releasing | 41 | 41 | All lines retained. |
| ### Package managers | 22 | 22 | All lines retained. |
| ### Release checks | 8 | 8 | All lines retained. |
| ## Print farm queue | 113 | 112 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ### Fuzzing | 6 | 6 | All lines retained. |
| ## Notifications | 56 | 56 | All lines retained. |
| ## Read-only checklist command | 28 | 28 | All lines retained. |
| ## Forward proxies for printers | 27 | 27 | All lines retained. |
| ## Test coverage | 28 | 28 | All lines retained. |
| ## Documentation link checks | 10 | 10 | All lines retained. |
| ## Exit codes | 30 | 30 | All lines retained. |
| ## Watched folders | 27 | 27 | All lines retained. |

## origin/wip/print-results-lasting

| Original section | Nonblank lines | Retained somewhere | Disposition |
|---|---:|---:|---|
| Introduction | 0 | 0 | All lines retained. |
| # Dutchman Print | 22 | 22 | All lines retained. |
| ## Words used here | 8 | 8 | All lines retained. |
| ## Stop: read this first | 63 | 63 | All lines retained. |
| ## Config | 54 | 54 | All lines retained. |
| ## Slicer | 10 | 10 | All lines retained. |
| # path = "/path/to/prusa-slicer" | 0 | 0 | All lines retained. |
| # datadir = "/path/to/PrusaSlicer" | 72 | 72 | All lines retained. |
| # No printer_profile, print_profile, or filament_profile: Cura uses the files above. | 63 | 63 | All lines retained. |
| ### What OrcaSlicer's command line needs | 34 | 34 | All lines retained. |
| ### Models from SolidCraft | 25 | 25 | All lines retained. |
| ### STL files | 38 | 38 | All lines retained. |
| ### Build volume | 45 | 45 | All lines retained. |
| ### Already sliced files | 103 | 103 | All lines retained. |
| ### Upload from a slicer | 51 | 51 | All lines retained. |
| ### Estimates and previews | 32 | 32 | All lines retained. |
| ### Preset names | 35 | 35 | All lines retained. |
| ## Find and start a waiting job | 23 | 23 | All lines retained. |
| ## Commands | 224 | 223 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ### Set up CuraEngine during init | 14 | 14 | All lines retained. |
| ### Set up a printer without a slicer | 21 | 21 | All lines retained. |
| ### Read a Bambu certificate during init | 18 | 18 | All lines retained. |
| ### Find printers on your network | 62 | 62 | All lines retained. |
| ### Look for printers during init | 17 | 17 | All lines retained. |
| ### Add another printer | 34 | 34 | All lines retained. |
| ### Simulated scenarios | 40 | 40 | All lines retained. |
| ### Saved service state | 50 | 50 | All lines retained. |
| ### Unfinished uploads | 5 | 5 | All lines retained. |
| ### Private job paths | 5 | 5 | All lines retained. |
| ### Damaged private state | 17 | 17 | All lines retained. |
| #### Save limits | 53 | 53 | All lines retained. |
| ### Why a printer is offline | 14 | 14 | All lines retained. |
| ## Print history | 26 | 26 | All lines retained. |
| ### Summary and CSV | 87 | 86 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ## Plugin API | 116 | 115 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ## Farm page | 30 | 30 | All lines retained. |
| ## Service shutdown | 32 | 32 | All lines retained. |
| ## Run the service in the background | 28 | 28 | All lines retained. |
| ### Background service file | 40 | 40 | All lines retained. |
| #### Service password | 13 | 13 | All lines retained. |
| ### Log file | 24 | 24 | All lines retained. |
| #### What to attach to a bug report | 5 | 5 | All lines retained. |
| ### Linux: systemd user unit | 9 | 9 | All lines retained. |
| # To ask for a password, remove the # below and create the file: | 0 | 0 | All lines retained. |
| # EnvironmentFile=%h/.config/dutchman-print/serve.env | 20 | 20 | All lines retained. |
| ### macOS: launchd agent | 44 | 44 | All lines retained. |
| ### Windows: Task Scheduler | 22 | 22 | All lines retained. |
| ### Turn off automatic starting | 8 | 8 | All lines retained. |
| ## Move, back up or remove an install | 7 | 7 | All lines retained. |
| ### Back up | 9 | 0 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ### Move to another computer | 13 | 0 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ### Go back to an older version | 2 | 2 | All lines retained. |
| ### Remove Print | 9 | 9 | All lines retained. |
| ## Server settings and hardening | 43 | 43 | All lines retained. |
| ### Flatpak manual check | 46 | 46 | All lines retained. |
| ## PrusaLink | 17 | 17 | All lines retained. |
| # path = "/path/to/prusa-slicer" | 7 | 7 | All lines retained. |
| # build_volume = [180, 180, 180] # refuse files that extrude outside it | 18 | 18 | All lines retained. |
| # storage = "local" # needed only when automatic selection is ambiguous | 103 | 103 | All lines retained. |
| ## OctoPrint | 10 | 10 | All lines retained. |
| # path = "/path/to/prusa-slicer" | 77 | 77 | All lines retained. |
| ## Bambu Lab LAN control (experimental) | 21 | 21 | All lines retained. |
| # path = "/path/to/prusa-slicer" | 2 | 2 | All lines retained. |
| # path = "/path/to/orca-slicer" | 0 | 0 | All lines retained. |
| # datadir = "/path/to/OrcaSlicer" | 19 | 19 | All lines retained. |
| # port = 8883 # Optional MQTT TLS port; defaults to 8883. | 0 | 0 | All lines retained. |
| # ftps_port = 990 # Optional implicit FTPS port. | 4 | 4 | All lines retained. |
| # Alternatively remove ca_file and set cert_sha256 to 64 hexadecimal digits. | 98 | 98 | All lines retained. |
| # Map every project filament, numbered from 1, to a zero-based global AMS slot. | 0 | 0 | All lines retained. |
| # ams_mapping = { "1" = 3, "2" = 0 } | 27 | 27 | All lines retained. |
| ## Moonraker (Klipper) | 10 | 10 | All lines retained. |
| # path = "/path/to/prusa-slicer" | 82 | 82 | All lines retained. |
| ## Snapmaker U1 | 37 | 37 | All lines retained. |
| ## Duet (RepRapFirmware standalone) | 96 | 96 | All lines retained. |
| ### Duet with SBC (Duet Software Framework) | 29 | 29 | All lines retained. |
| ## Repetier-Server | 38 | 38 | All lines retained. |
| ### Status | 19 | 19 | All lines retained. |
| ### Preparation and Start | 29 | 29 | All lines retained. |
| ### Cancel, Stop, pause, and resume | 18 | 18 | All lines retained. |
| ### What needs a real server | 11 | 11 | All lines retained. |
| ## Elegoo (SDCP) | 25 | 25 | All lines retained. |
| # port = 3030 # Optional; resin defaults to 3030. | 0 | 0 | All lines retained. |
| # mainboard_id = "000000000001d354" # Optional; refuse reports from any other mainboard. | 16 | 16 | All lines retained. |
| ### Connection and freshness | 21 | 21 | All lines retained. |
| ### Resin status | 18 | 18 | All lines retained. |
| ### Centauri status | 14 | 14 | All lines retained. |
| ### What Print can do | 26 | 26 | All lines retained. |
| ## Snapmaker 2.0 and J1/Artisan | 19 | 19 | All lines retained. |
| # port = 8080 # Optional; defaults to 8080. | 6 | 6 | All lines retained. |
| # port = 8888 # Optional; defaults to 8888. | 6 | 6 | All lines retained. |
| ### Snapmaker 2.0 | 27 | 27 | All lines retained. |
| ### Snapmaker J1 and Artisan | 30 | 30 | All lines retained. |
| ### Why there is no control | 6 | 6 | All lines retained. |
| ### What needs a real printer | 11 | 11 | All lines retained. |
| ## Stop a printer and clean staged files | 24 | 24 | All lines retained. |
| ## Releasing | 49 | 49 | All lines retained. |
| ## Print farm queue | 113 | 112 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ### Fuzzing | 6 | 6 | All lines retained. |
| ## Notifications | 56 | 56 | All lines retained. |
| ## Read-only checklist command | 28 | 28 | All lines retained. |
| ## Forward proxies for printers | 27 | 27 | All lines retained. |
| ## Test coverage | 28 | 28 | All lines retained. |
| ## Documentation link checks | 10 | 10 | All lines retained. |
| ## Exit codes | 30 | 30 | All lines retained. |
| ## Judge finished parts | 79 | 79 | All lines retained. |

## origin/wip/print-access-roles

| Original section | Nonblank lines | Retained somewhere | Disposition |
|---|---:|---:|---|
| Introduction | 0 | 0 | All lines retained. |
| # Dutchman Print | 22 | 22 | All lines retained. |
| ## Words used here | 8 | 8 | All lines retained. |
| ## Stop: read this first | 63 | 63 | All lines retained. |
| ## Config | 54 | 54 | All lines retained. |
| ## Slicer | 10 | 10 | All lines retained. |
| # path = "/path/to/prusa-slicer" | 0 | 0 | All lines retained. |
| # datadir = "/path/to/PrusaSlicer" | 72 | 72 | All lines retained. |
| # No printer_profile, print_profile, or filament_profile: Cura uses the files above. | 63 | 63 | All lines retained. |
| ### What OrcaSlicer's command line needs | 34 | 34 | All lines retained. |
| ### Models from SolidCraft | 25 | 25 | All lines retained. |
| ### STL files | 38 | 38 | All lines retained. |
| ### Build volume | 45 | 45 | All lines retained. |
| ### Already sliced files | 103 | 103 | All lines retained. |
| ### Upload from a slicer | 51 | 51 | All lines retained. |
| ### Estimates and previews | 32 | 32 | All lines retained. |
| ### Preset names | 35 | 35 | All lines retained. |
| ## Find and start a waiting job | 23 | 23 | All lines retained. |
| ## Commands | 224 | 223 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ### Set up CuraEngine during init | 14 | 14 | All lines retained. |
| ### Set up a printer without a slicer | 21 | 21 | All lines retained. |
| ### Read a Bambu certificate during init | 18 | 18 | All lines retained. |
| ### Find printers on your network | 62 | 62 | All lines retained. |
| ### Look for printers during init | 17 | 17 | All lines retained. |
| ### Add another printer | 34 | 34 | All lines retained. |
| ### Simulated scenarios | 40 | 40 | All lines retained. |
| ### Saved service state | 46 | 46 | All lines retained. |
| ### Unfinished uploads | 5 | 5 | All lines retained. |
| ### Private job paths | 5 | 5 | All lines retained. |
| ### Damaged private state | 17 | 17 | All lines retained. |
| #### Save limits | 52 | 51 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ### Why a printer is offline | 14 | 14 | All lines retained. |
| ## Print history | 26 | 26 | All lines retained. |
| ### Summary and CSV | 87 | 86 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ## Plugin API | 116 | 115 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ## Farm page | 30 | 30 | All lines retained. |
| ## Service shutdown | 32 | 32 | All lines retained. |
| ## Run the service in the background | 28 | 28 | All lines retained. |
| ### Background service file | 40 | 40 | All lines retained. |
| #### Service password | 13 | 13 | All lines retained. |
| ### Log file | 24 | 24 | All lines retained. |
| #### What to attach to a bug report | 5 | 5 | All lines retained. |
| ### Linux: systemd user unit | 9 | 9 | All lines retained. |
| # To ask for a password, remove the # below and create the file: | 0 | 0 | All lines retained. |
| # EnvironmentFile=%h/.config/dutchman-print/serve.env | 20 | 20 | All lines retained. |
| ### macOS: launchd agent | 44 | 44 | All lines retained. |
| ### Windows: Task Scheduler | 22 | 22 | All lines retained. |
| ### Turn off automatic starting | 8 | 8 | All lines retained. |
| ## Move, back up or remove an install | 7 | 7 | All lines retained. |
| ### Back up | 9 | 0 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ### Move to another computer | 13 | 0 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ### Go back to an older version | 2 | 2 | All lines retained. |
| ### Remove Print | 9 | 9 | All lines retained. |
| ## Server settings and hardening | 43 | 43 | All lines retained. |
| ### Flatpak manual check | 46 | 46 | All lines retained. |
| ## PrusaLink | 17 | 17 | All lines retained. |
| # path = "/path/to/prusa-slicer" | 7 | 7 | All lines retained. |
| # build_volume = [180, 180, 180] # refuse files that extrude outside it | 18 | 18 | All lines retained. |
| # storage = "local" # needed only when automatic selection is ambiguous | 103 | 103 | All lines retained. |
| ## OctoPrint | 10 | 10 | All lines retained. |
| # path = "/path/to/prusa-slicer" | 77 | 77 | All lines retained. |
| ## Bambu Lab LAN control (experimental) | 21 | 21 | All lines retained. |
| # path = "/path/to/prusa-slicer" | 2 | 2 | All lines retained. |
| # path = "/path/to/orca-slicer" | 0 | 0 | All lines retained. |
| # datadir = "/path/to/OrcaSlicer" | 19 | 19 | All lines retained. |
| # port = 8883 # Optional MQTT TLS port; defaults to 8883. | 0 | 0 | All lines retained. |
| # ftps_port = 990 # Optional implicit FTPS port. | 4 | 4 | All lines retained. |
| # Alternatively remove ca_file and set cert_sha256 to 64 hexadecimal digits. | 98 | 98 | All lines retained. |
| # Map every project filament, numbered from 1, to a zero-based global AMS slot. | 0 | 0 | All lines retained. |
| # ams_mapping = { "1" = 3, "2" = 0 } | 27 | 27 | All lines retained. |
| ## Moonraker (Klipper) | 10 | 10 | All lines retained. |
| # path = "/path/to/prusa-slicer" | 82 | 82 | All lines retained. |
| ## Snapmaker U1 | 37 | 37 | All lines retained. |
| ## Duet (RepRapFirmware standalone) | 96 | 96 | All lines retained. |
| ### Duet with SBC (Duet Software Framework) | 29 | 29 | All lines retained. |
| ## Repetier-Server | 38 | 38 | All lines retained. |
| ### Status | 19 | 19 | All lines retained. |
| ### Preparation and Start | 29 | 29 | All lines retained. |
| ### Cancel, Stop, pause, and resume | 18 | 18 | All lines retained. |
| ### What needs a real server | 11 | 11 | All lines retained. |
| ## Elegoo (SDCP) | 25 | 25 | All lines retained. |
| # port = 3030 # Optional; resin defaults to 3030. | 0 | 0 | All lines retained. |
| # mainboard_id = "000000000001d354" # Optional; refuse reports from any other mainboard. | 16 | 16 | All lines retained. |
| ### Connection and freshness | 21 | 21 | All lines retained. |
| ### Resin status | 18 | 18 | All lines retained. |
| ### Centauri status | 14 | 14 | All lines retained. |
| ### What Print can do | 26 | 26 | All lines retained. |
| ## Snapmaker 2.0 and J1/Artisan | 19 | 19 | All lines retained. |
| # port = 8080 # Optional; defaults to 8080. | 6 | 6 | All lines retained. |
| # port = 8888 # Optional; defaults to 8888. | 6 | 6 | All lines retained. |
| ### Snapmaker 2.0 | 27 | 27 | All lines retained. |
| ### Snapmaker J1 and Artisan | 30 | 30 | All lines retained. |
| ### Why there is no control | 6 | 6 | All lines retained. |
| ### What needs a real printer | 11 | 11 | All lines retained. |
| ## Stop a printer and clean staged files | 24 | 24 | All lines retained. |
| ## Releasing | 49 | 49 | All lines retained. |
| ## Print farm queue | 113 | 112 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ### Fuzzing | 6 | 6 | All lines retained. |
| ## Notifications | 56 | 56 | All lines retained. |
| ## Read-only checklist command | 28 | 28 | All lines retained. |
| ## Forward proxies for printers | 27 | 27 | All lines retained. |
| ## Test coverage | 28 | 28 | All lines retained. |
| ## Documentation link checks | 10 | 10 | All lines retained. |
| ## Exit codes | 30 | 30 | All lines retained. |
| ## Who may do what | 66 | 65 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |

## origin/wip/print-api-description

| Original section | Nonblank lines | Retained somewhere | Disposition |
|---|---:|---:|---|
| Introduction | 0 | 0 | All lines retained. |
| # Dutchman Print | 22 | 22 | All lines retained. |
| ## Words used here | 8 | 8 | All lines retained. |
| ## Stop: read this first | 63 | 63 | All lines retained. |
| ## Config | 54 | 54 | All lines retained. |
| ## Slicer | 10 | 10 | All lines retained. |
| # path = "/path/to/prusa-slicer" | 0 | 0 | All lines retained. |
| # datadir = "/path/to/PrusaSlicer" | 72 | 72 | All lines retained. |
| # No printer_profile, print_profile, or filament_profile: Cura uses the files above. | 63 | 63 | All lines retained. |
| ### What OrcaSlicer's command line needs | 34 | 34 | All lines retained. |
| ### Models from SolidCraft | 25 | 25 | All lines retained. |
| ### STL files | 38 | 38 | All lines retained. |
| ### Build volume | 45 | 45 | All lines retained. |
| ### Already sliced files | 103 | 103 | All lines retained. |
| ### Upload from a slicer | 51 | 51 | All lines retained. |
| ### Estimates and previews | 32 | 32 | All lines retained. |
| ### Preset names | 35 | 35 | All lines retained. |
| ## Find and start a waiting job | 23 | 23 | All lines retained. |
| ## Commands | 224 | 223 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ### Set up CuraEngine during init | 14 | 14 | All lines retained. |
| ### Set up a printer without a slicer | 21 | 21 | All lines retained. |
| ### Read a Bambu certificate during init | 18 | 18 | All lines retained. |
| ### Find printers on your network | 62 | 62 | All lines retained. |
| ### Look for printers during init | 17 | 17 | All lines retained. |
| ### Add another printer | 34 | 34 | All lines retained. |
| ### Simulated scenarios | 40 | 40 | All lines retained. |
| ### Saved service state | 46 | 46 | All lines retained. |
| ### Unfinished uploads | 5 | 5 | All lines retained. |
| ### Private job paths | 5 | 5 | All lines retained. |
| ### Damaged private state | 17 | 17 | All lines retained. |
| #### Save limits | 52 | 51 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ### Why a printer is offline | 14 | 14 | All lines retained. |
| ## Print history | 26 | 26 | All lines retained. |
| ### Summary and CSV | 87 | 86 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ## Plugin API | 116 | 115 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ## Farm page | 30 | 30 | All lines retained. |
| ## Service shutdown | 32 | 32 | All lines retained. |
| ## Run the service in the background | 28 | 28 | All lines retained. |
| ### Background service file | 40 | 40 | All lines retained. |
| #### Service password | 13 | 13 | All lines retained. |
| ### Log file | 24 | 24 | All lines retained. |
| #### What to attach to a bug report | 5 | 5 | All lines retained. |
| ### Linux: systemd user unit | 9 | 9 | All lines retained. |
| # To ask for a password, remove the # below and create the file: | 0 | 0 | All lines retained. |
| # EnvironmentFile=%h/.config/dutchman-print/serve.env | 20 | 20 | All lines retained. |
| ### macOS: launchd agent | 44 | 44 | All lines retained. |
| ### Windows: Task Scheduler | 22 | 22 | All lines retained. |
| ### Turn off automatic starting | 8 | 8 | All lines retained. |
| ## Move, back up or remove an install | 7 | 7 | All lines retained. |
| ### Back up | 9 | 0 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ### Move to another computer | 13 | 0 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ### Go back to an older version | 2 | 2 | All lines retained. |
| ### Remove Print | 9 | 9 | All lines retained. |
| ## Server settings and hardening | 43 | 43 | All lines retained. |
| ### Flatpak manual check | 46 | 46 | All lines retained. |
| ## PrusaLink | 17 | 17 | All lines retained. |
| # path = "/path/to/prusa-slicer" | 7 | 7 | All lines retained. |
| # build_volume = [180, 180, 180] # refuse files that extrude outside it | 18 | 18 | All lines retained. |
| # storage = "local" # needed only when automatic selection is ambiguous | 103 | 103 | All lines retained. |
| ## OctoPrint | 10 | 10 | All lines retained. |
| # path = "/path/to/prusa-slicer" | 77 | 77 | All lines retained. |
| ## Bambu Lab LAN control (experimental) | 21 | 21 | All lines retained. |
| # path = "/path/to/prusa-slicer" | 2 | 2 | All lines retained. |
| # path = "/path/to/orca-slicer" | 0 | 0 | All lines retained. |
| # datadir = "/path/to/OrcaSlicer" | 19 | 19 | All lines retained. |
| # port = 8883 # Optional MQTT TLS port; defaults to 8883. | 0 | 0 | All lines retained. |
| # ftps_port = 990 # Optional implicit FTPS port. | 4 | 4 | All lines retained. |
| # Alternatively remove ca_file and set cert_sha256 to 64 hexadecimal digits. | 98 | 98 | All lines retained. |
| # Map every project filament, numbered from 1, to a zero-based global AMS slot. | 0 | 0 | All lines retained. |
| # ams_mapping = { "1" = 3, "2" = 0 } | 27 | 27 | All lines retained. |
| ## Moonraker (Klipper) | 10 | 10 | All lines retained. |
| # path = "/path/to/prusa-slicer" | 82 | 82 | All lines retained. |
| ## Snapmaker U1 | 37 | 37 | All lines retained. |
| ## Duet (RepRapFirmware standalone) | 96 | 96 | All lines retained. |
| ### Duet with SBC (Duet Software Framework) | 29 | 29 | All lines retained. |
| ## Repetier-Server | 38 | 38 | All lines retained. |
| ### Status | 19 | 19 | All lines retained. |
| ### Preparation and Start | 29 | 29 | All lines retained. |
| ### Cancel, Stop, pause, and resume | 18 | 18 | All lines retained. |
| ### What needs a real server | 11 | 11 | All lines retained. |
| ## Elegoo (SDCP) | 25 | 25 | All lines retained. |
| # port = 3030 # Optional; resin defaults to 3030. | 0 | 0 | All lines retained. |
| # mainboard_id = "000000000001d354" # Optional; refuse reports from any other mainboard. | 16 | 16 | All lines retained. |
| ### Connection and freshness | 21 | 21 | All lines retained. |
| ### Resin status | 18 | 18 | All lines retained. |
| ### Centauri status | 14 | 14 | All lines retained. |
| ### What Print can do | 26 | 26 | All lines retained. |
| ## Snapmaker 2.0 and J1/Artisan | 19 | 19 | All lines retained. |
| # port = 8080 # Optional; defaults to 8080. | 6 | 6 | All lines retained. |
| # port = 8888 # Optional; defaults to 8888. | 6 | 6 | All lines retained. |
| ### Snapmaker 2.0 | 27 | 27 | All lines retained. |
| ### Snapmaker J1 and Artisan | 30 | 30 | All lines retained. |
| ### Why there is no control | 6 | 6 | All lines retained. |
| ### What needs a real printer | 11 | 11 | All lines retained. |
| ## Stop a printer and clean staged files | 24 | 24 | All lines retained. |
| ## Releasing | 49 | 49 | All lines retained. |
| ## Print farm queue | 113 | 112 | Expanded/combined prose; exact changed branch lines are explained in MERGE-LINE-AUDIT.md. |
| ### Fuzzing | 6 | 6 | All lines retained. |
| ## Notifications | 56 | 56 | All lines retained. |
| ## Read-only checklist command | 28 | 28 | All lines retained. |
| ## Forward proxies for printers | 27 | 27 | All lines retained. |
| ## Test coverage | 28 | 28 | All lines retained. |
| ## Documentation link checks | 15 | 15 | All lines retained. |
| ## Exit codes | 30 | 30 | All lines retained. |

