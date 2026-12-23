"""Write the small test models that tests/fixtures doesn't cover. Uses only the standard library."""

import base64
import json
import struct
from pathlib import Path

OUT = Path(__file__).resolve().parent / "inputs"
CORNERS = [(x, y, z) for x in (0, 1) for y in (0, 1) for z in (0, 1)]
# Two triangles per side, wound so they face outward.
FACES = [(0, 1, 3), (0, 3, 2), (4, 6, 7), (4, 7, 5), (0, 4, 5), (0, 5, 1),
         (2, 3, 7), (2, 7, 6), (0, 2, 6), (0, 6, 4), (1, 5, 7), (1, 7, 3)]


def ascii_stl(faces, corners=CORNERS):
    lines = ["solid cube"]
    for face in faces:
        lines += ["facet normal 0 0 0", "outer loop"]
        lines += ["vertex " + " ".join(str(v) for v in corners[i]) for i in face]
        lines += ["endloop", "endfacet"]
    return ("\n".join([*lines, "endsolid cube"]) + "\n").encode()


def binary_stl(faces, claimed=None):
    body = b"".join(struct.pack("<12fH", 0, 0, 0, *(c for i in face for c in CORNERS[i]), 0) for face in faces)
    return bytes(80) + struct.pack("<I", len(faces) if claimed is None else claimed) + body


def gltf(uri=None):
    """A 20 mm red cube, moved 50 mm along X by its node. glTF uses metres with Y up."""
    points = b"".join(struct.pack("<3f", *(0.02 * c for c in corner)) for corner in CORNERS)
    indices = b"".join(struct.pack("<3H", *face) for face in FACES)
    buffer = {"byteLength": len(points + indices)}
    if uri is not None:
        buffer["uri"] = uri or "data:application/octet-stream;base64," + base64.b64encode(points + indices).decode()
    doc = {
        "asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": [0]}],
        "nodes": [{"mesh": 0, "name": "Red cube", "translation": [0.05, 0, 0]}],
        "meshes": [{"primitives": [{"attributes": {"POSITION": 0}, "indices": 1, "material": 0}]}],
        "materials": [{"pbrMetallicRoughness": {"baseColorFactor": [1, 0, 0, 1]}}],
        "buffers": [buffer],
        "bufferViews": [{"buffer": 0, "byteOffset": 0, "byteLength": len(points)},
                        {"buffer": 0, "byteOffset": len(points), "byteLength": len(indices)}],
        "accessors": [{"bufferView": 0, "componentType": 5126, "count": 8, "type": "VEC3", "min": [0, 0, 0], "max": [0.02] * 3},
                      {"bufferView": 1, "componentType": 5123, "count": 36, "type": "SCALAR"}],
    }
    return doc, points + indices


def glb():
    doc, binary = gltf()
    text = json.dumps(doc, separators=(",", ":")).encode()
    text += b" " * (-len(text) % 4)
    binary += bytes(-len(binary) % 4)
    chunks = struct.pack("<I4s", len(text), b"JSON") + text + struct.pack("<I4s", len(binary), b"BIN\0") + binary
    return struct.pack("<4sII", b"glTF", 2, 12 + len(chunks)) + chunks


def main():
    models = {
        "cube-inches.stl": ascii_stl(FACES),
        "cube-binary.stl": binary_stl(FACES),
        "cube-open.stl": binary_stl(FACES[1:]),
        "cube-one-face-reversed.stl": binary_stl([FACES[0][::-1], *FACES[1:]]),
        "cube.glb": glb(),
        "cube-embedded.gltf": json.dumps(gltf("")[0], indent=1).encode(),
        "refused-empty.stl": b"",
        "refused-truncated.stl": binary_stl(FACES)[:-10],
        "refused-too-many-claimed.stl": binary_stl(FACES, claimed=4_000_000_000),
        "refused-not-a-number.stl": ascii_stl(FACES, [("nan", 0, 0), *CORNERS[1:]]),
        "refused-flat.stl": ascii_stl([(0, 0, 1)]),
        "refused-outside-file.gltf": json.dumps(gltf("other.bin")[0], indent=1).encode(),
        "refused-truncated.glb": glb()[:-20],
        "refused-not-a-zip.3mf": b"PK\x03\x04 this is not a 3MF file",
        "refused-not-step.step": b"ISO-10303-21;\nHEADER;\n",
    }
    for name, data in models.items():
        (OUT / name).write_bytes(data)
    print(f"{len(models)} models")


if __name__ == "__main__":
    main()
