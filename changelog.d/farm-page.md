### Command line and install

- `dutchman-print serve` shows the farm in a browser at its address: printers with progress, time left,
  and preview, what each queue entry waits for, and the last ten history entries. The page only
  shows; it cannot change anything. Turn it off with `farm_page = false` under `[server]`.
- The printer list of the job API gains `tracked_job_id`, the service's own id for a running job.
