### Command line and install

- `dutchman-print jobs` and `GET /api/v1/jobs` list the files the running service has prepared and
  not started, so an upload can be found again. `queue add --job ID` queues one by its id.
- An upload that breaks off no longer leaves a folder behind in the data folder.
