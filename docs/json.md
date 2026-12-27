# JSON reports

The job API field tables are maintained in [the API specification](print-api.md).
Fields may be added within v1; clients ignore unknown response fields.
Error replies require an `error` string and optionally include `sent: false` only
when nothing was sent to the printer. Absence does not
establish whether anything was sent; see [Errors](print-api.md#errors).

| Report | Field tables |
|---|---|
| Printer care | [Care tasks, usage, and completion JSON](print-api.md#printer-care) |
| Printer | [Printer JSON](print-api.md#printer-json) |
| Job and estimate | [Job JSON and states](print-api.md#job-json-and-states) |
| History records and summary | [Print history](print-api.md#print-history) |
| Confirmation and observation | [Confirmation for machine actions](print-api.md#confirmation-for-machine-actions) |
| Queue entries and proposals (`queue` commands with `--json`) | [Print farm queue](print-api.md#print-farm-queue) |
| Read-only checklist | [Read-only checklist](print-api.md#read-only-checklist) |

For standalone command output, see [Commands](print.md#commands).
