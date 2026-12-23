"""Write the small STEP test models. Needs the Python version's environment.

Run from the repository root: python rust/reference/make_step_inputs.py
"""

import re
from pathlib import Path

import cadquery as cq

OUT = Path(__file__).resolve().parent / "inputs"


def main():
    # The outside of a box as a surface. It looks solid, but the file doesn't say that it is.
    surface = cq.Solid.makeBox(10, 10, 10).Shells()[0]
    mixed = cq.Compound.makeCompound([cq.Solid.makeBox(10, 10, 10), cq.Solid.makeBox(5, 5, 5, cq.Vector(30, 0, 0)).Shells()[0]])
    for name, shape in {"refused-surface-only.step": surface, "solid-and-surface.step": mixed}.items():
        path = OUT / name
        shape.exportStep(str(path))
        text = path.read_text(encoding="ascii")
        # OCCT writes the time and a running count.
        text = re.sub(r"'\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d[^']*'", "'2000-01-01T00:00:00'", text, count=1)
        text = re.sub(r"'Open CASCADE STEP translator [0-9. ]+'", "'Test model'", text)
        text = re.sub(r" +$", "", text, flags=re.MULTILINE)
        path.write_text(text, encoding="ascii", newline="\n")


if __name__ == "__main__":
    main()
