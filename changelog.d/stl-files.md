### Command line and install

- `print`, `check --prepare`, `queue add`, and both upload forms accept binary and text STL
  files as well as 3MF when a slicer is configured. An STL has no units or print settings:
  millimetres are assumed, the settings come from your slicer presets, and the job review
  says so.
- Damaged STL files, files whose contents do not match their name, and STL jobs with a missing
  preset are refused before slicing, with the reason.
