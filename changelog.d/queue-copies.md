### Command line and install

- Queue up to 100 copies of a part with one upload: `queue add --copies 20`, or `copies` in the
  queue API. Either all copies are added or none. Each copy has its own queue entry, Start
  review, bed check, and history record, and `queue list` numbers them, such as
  `bracket.3mf, 3 of 20`.
- Remove the copies that were not started with `queue remove ENTRY_ID --unstarted-copies`.
- Simulated jobs stay available for as long as they are queued, also after an hour.
