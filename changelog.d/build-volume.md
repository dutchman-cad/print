### Command line and install

- Refuse a file that extrudes outside the printer's build volume, naming the line, the axis, the
  position, and the limit. Set the new `build_volume` for the printer, and `build_volume_origin`
  when its zero is not at the corner of the bed. Without the setting nothing changes.
- Say in the estimate and the Start question whether the file could be compared with it, and show the
  volume in `config-check`.
