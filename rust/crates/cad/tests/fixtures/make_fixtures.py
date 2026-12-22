"""Write one sound and four damaged 20 mm cubes in OCCT's binary B-rep format.

Run with the Python version's environment: python make_fixtures.py OUTPUT_FOLDER
It stops if OCCT disagrees about which cubes are valid.
"""

import sys
from pathlib import Path

import cadquery as cq
from OCP.BinTools import BinTools
from OCP.BRep import BRep_Builder, BRep_Tool
from OCP.BRepCheck import BRepCheck_Analyzer
from OCP.gp import gp_Pnt
from OCP.TopoDS import TopoDS_Shell, TopoDS_Solid

BUILDER = BRep_Builder()


def cube():
    return cq.Solid.makeBox(20, 20, 20)


def solid_of(faces, closed):
    shell, solid = TopoDS_Shell(), TopoDS_Solid()
    BUILDER.MakeShell(shell)
    for face in faces:
        BUILDER.Add(shell, face.wrapped)
    shell.Closed(closed)
    BUILDER.MakeSolid(solid)
    BUILDER.Add(solid, shell)
    return solid


def moved_vertex():
    shape = cube()
    vertex = shape.Vertices()[0].wrapped
    point = BRep_Tool.Pnt_s(vertex)
    BUILDER.UpdateVertex(vertex, gp_Pnt(point.X() + 5, point.Y(), point.Z()), 1e-7)
    return shape.wrapped


def main(output):
    faces = cube().Faces()
    shapes = {
        "good": (cube().wrapped, True),
        "moved-vertex": (moved_vertex(), False),
        "missing-face-open": (solid_of(faces[1:], False), False),
        "missing-face-claims-closed": (solid_of(faces[1:], True), False),
        "repeated-face": (solid_of(faces + faces[:1], True), False),
    }
    for name, (shape, expected) in shapes.items():
        if BRepCheck_Analyzer(shape).IsValid() is not expected:
            raise SystemExit(f"{name}: OCCT disagrees about validity")
        if not BinTools.Write_s(shape, str(output / f"{name}.brep.bin")):
            raise SystemExit(f"{name}: could not write")


if __name__ == "__main__":
    main(Path(sys.argv[1]))
