### Command line and install

- Configure a still camera per printer, read its JPEG/PNG picture through the API, or save it
  with `dutchman-print camera PRINTER --output bed.jpg`; `init` and `init --add` accept `--camera-url`.
- Bound and cache camera reads independently of printer controls, return picture age and rotation,
  and keep camera credentials private. A picture never acknowledges bed clearance.
