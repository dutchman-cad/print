### Command line and install

- Keep Stop and Cancel available when the data folder is full or read-only, and prevent
  stalled disk operations from holding them up. The service still offers Stop when saved state
  cannot be read, names the file to repair, and reloads repaired files without restarting.
- Errors for damaged saved jobs, confirmations, simulated jobs, queue, safety, and history
  files name the file and recovery steps. Preserve damaged pending history before starting a
  new history file. Save failures distinguish actions that were sent from those refused before
  sending.
- Restart after a power cut or killed command without manually removing a stale lock. Command
  line Stop remains available while another command is running.
