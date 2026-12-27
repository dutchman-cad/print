### Command line and install
- Save, check, and restore the private data folder with `backup create`, `backup check`,
  and `backup restore`. Optional config inclusion removes credentials and lists what to enter again.
- Restored farms retain their queue, tracked jobs, history and uncertain Start marks;
  bed checks and action confirmations must be made again.
- Back up ordinary 200 MiB uploads and busy data folders using storage limits and streaming
  copies. Restore through parent folder aliases, recognize result, folder, and care records,
  and warn to check jobs that became waiting again after restore.
