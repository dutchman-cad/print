### Command line and install

- Slice with a Flatpak PrusaSlicer or OrcaSlicer from any data folder, including the default one, which the
  Flatpak could not see. When PrusaSlicer refuses a preset or a model, or writes nothing because
  the model does not fit on the bed, say so and what to do next.
- With PrusaSlicer, a 3MF from a CAD program is put in the middle of the bed. PrusaSlicer leaves out
  a part that is off the bed, and OrcaSlicer one that fits on no plate, without saying so. Print now
  refuses such a job or, for a project saved by a slicer, says it in the question.
- Files from PrusaSlicer have a layer count, and a slicer that crashed is no longer called a problem
  with its profiles.
- Print G-code and binary G-code sliced from a model whose file name has accents, such as
  `Würfel.stl`.
- `init` suggests the filament preset `Generic PLA` for a MINI. The earlier suggestion does not
  exist in PrusaSlicer 2.9.8.
