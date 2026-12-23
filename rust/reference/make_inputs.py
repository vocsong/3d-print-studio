"""Write the small test models that tests/fixtures doesn't cover. Uses only the standard library."""

import base64
import json
import struct
import zlib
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


def png(width, height, pixels):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    rows = b"".join(b"\0" + bytes(c for pixel in pixels[y * width:(y + 1) * width] for c in pixel) for y in range(height))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">2I5B", width, height, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


def assembly():
    """Nested, turned, stretched and mirrored parts, with painted corners and a texture."""
    data, views, accessors = b"", [], []

    def add(raw, stride=None):
        nonlocal data
        data += bytes(-len(data) % 4)
        views.append({"buffer": 0, "byteOffset": len(data), "byteLength": len(raw), **({"byteStride": stride} if stride else {})})
        data += raw
        return len(views) - 1

    def table(view, component, count, kind, **more):
        accessors.append({"bufferView": view, "componentType": component, "count": count, "type": kind, **more})
        return len(accessors) - 1

    # Positions and colours share a view, 16 bytes per corner.
    colours = [(255, 0, 0, 255), (0, 255, 0, 255), (0, 0, 255, 255), (255, 255, 255, 128)] * 2
    mixed = add(b"".join(struct.pack("<3f4B", *(0.01 * c for c in p), *colour) for p, colour in zip(CORNERS, colours)), 16)
    positions = table(mixed, 5126, 8, "VEC3")
    painted = table(mixed, 5121, 8, "VEC4", byteOffset=12, normalized=True)
    small = table(add(bytes(i for face in FACES for i in face)), 5121, 36, "SCALAR")
    # A plain pyramid without an index list, and its places on the image.
    base, top = [(0, 0, 0), (0.02, 0, 0), (0.02, 0, 0.02), (0, 0, 0.02)], (0.01, 0.03, 0.01)
    corners = [c for i in range(4) for c in (base[(i + 1) % 4], base[i], top)] + [base[i] for i in (0, 1, 2, 0, 2, 3)]
    pyramid = table(add(b"".join(struct.pack("<3f", *c) for c in corners)), 5126, 18, "VEC3")
    places = table(add(b"".join(struct.pack("<2H", i * 3000, 65535 - i * 3000) for i in range(18))), 5123, 18, "VEC2", normalized=True)
    image = add(png(2, 2, [(255, 0, 0), (0, 255, 0), (0, 0, 255), (10, 20, 30)]))
    unused = add(png(1, 1, [(1, 2, 3)]))
    half = 0.5 ** 0.5
    doc = {
        "asset": {"version": "2.0"}, "extensionsUsed": ["KHR_materials_unlit"], "scene": 1,
        "scenes": [{"nodes": [4]}, {"nodes": [0, 3]}],
        "nodes": [
            {"name": "Frame", "translation": [0.1, 0.2, 0.3], "rotation": [0, 0, half, half], "children": [1, 2]},
            {"name": "Painted\u200b block", "mesh": 0, "scale": [1, 2, 3]},
            {"mesh": 1, "matrix": [-1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0.05, 0, 0, 1]},
            {"name": "Both", "mesh": 2, "translation": [0, -0.05, 0]},
            {"name": "Hidden", "mesh": 0},
        ],
        "meshes": [
            {"primitives": [{"attributes": {"POSITION": positions, "COLOR_0": painted}, "indices": small, "material": 0}]},
            {"primitives": [{"attributes": {"POSITION": pyramid, "TEXCOORD_1": places}, "material": 1}]},
            {"primitives": [{"attributes": {"POSITION": positions}, "indices": small},
                            {"attributes": {"POSITION": pyramid}, "material": 0, "mode": 4}]},
        ],
        "materials": [
            {"pbrMetallicRoughness": {"baseColorFactor": [0.5, 0.25, 1, 0.5]}, "alphaMode": "BLEND"},
            {"pbrMetallicRoughness": {"baseColorTexture": {"index": 0, "texCoord": 1}}},
        ],
        "textures": [{"source": 0, "sampler": 0}],
        "samplers": [{"magFilter": 9728, "wrapS": 33071}],
        "images": [{"mimeType": "image/png", "bufferView": image}, {"mimeType": "image/png", "bufferView": unused}],
        "buffers": [{"byteLength": len(data)}], "bufferViews": views, "accessors": accessors,
    }
    return glb(doc, data)


def glb(doc=None, binary=None):
    if doc is None:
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
        "assembly.glb": assembly(),
        "cube.glb": glb(),
        "cube-embedded.gltf": json.dumps(gltf("")[0], indent=1).encode(),
        "refused-empty.stl": b"",
        "refused-truncated.stl": binary_stl(FACES)[:-10],
        "refused-too-many-claimed.stl": binary_stl(FACES, claimed=4_000_000_000),
        "refused-not-a-number.stl": ascii_stl(FACES, [("nan", 0, 0), *CORNERS[1:]]),
        "refused-flat.stl": ascii_stl([(0, 0, 1)]),
        "refused-outside-file.gltf": json.dumps(gltf("other.bin")[0], indent=1).encode(),
        "refused-truncated.glb": glb()[:-20],
        "refused-animated.glb": glb({**gltf()[0], "animations": [{}]}, gltf()[1]),
        "refused-same-name-twice.gltf": json.dumps(gltf("")[0]).replace('"scene": 0', '"scene": 0, "scene": 0').encode(),
        "refused-not-a-zip.3mf": b"PK\x03\x04 this is not a 3MF file",
        "refused-not-step.step": b"ISO-10303-21;\nHEADER;\n",
    }
    for name, data in models.items():
        (OUT / name).write_bytes(data)
    print(f"{len(models)} models")


if __name__ == "__main__":
    main()
