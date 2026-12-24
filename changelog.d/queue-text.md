### Command line and install

- `queue` commands print readable text. `queue list` shows position, part, target, state,
  estimated time and entry id, with totals; `queue proposals` gives the exact dispatch command.
  Scripts that read their JSON output must now add `--json`, which prints it unchanged.
- The queue API adds part names, estimated times and needed bed checks to each entry and
  proposal with `?details=true`.
