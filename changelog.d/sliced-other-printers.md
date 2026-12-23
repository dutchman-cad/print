### Command line and install

- Queue an already sliced file for every printer it was sliced for: `queue add part.gcode --printer
  mini --target any`. It is proposed only to printers of the same kind whose model, nozzle, tool, and
  plate match, and each one prepares and checks the file again before its Start question.
- Refuse another target for a sliced file that names no printer model, and say what to do.
- Describe sliced files on several printers in the farm guide, and the new `file_model` entry field in
  the job API.
