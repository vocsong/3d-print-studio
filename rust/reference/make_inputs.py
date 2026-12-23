"""Write the small test models that tests/fixtures doesn't cover. Uses only the standard library."""

import base64
import io
import json
import math
import struct
import zipfile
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


def binary_stl(faces, claimed=None, corners=CORNERS):
    body = b"".join(struct.pack("<12fH", 0, 0, 0, *(c for i in face for c in corners[i]), 0) for face in faces)
    return bytes(80) + struct.pack("<I", len(faces) if claimed is None else claimed) + body


def ball(radius=10, rings=8, sides=12):
    """A faceted ball. Rounded, so every computer writes the same numbers."""
    corners = [(0, 0, -radius)]
    for ring in range(1, rings):
        up, around = math.pi * ring / rings, [2 * math.pi * side / sides for side in range(sides)]
        corners += [tuple(round(radius * v, 3) for v in (math.sin(up) * math.cos(a), math.sin(up) * math.sin(a), -math.cos(up))) for a in around]
    corners.append((0, 0, radius))
    top, faces = len(corners) - 1, []
    for side in range(sides):
        a, b = 1 + side, 1 + (side + 1) % sides
        faces.append((0, b, a))
        for ring in range(rings - 2):
            low, high = ring * sides, (ring + 1) * sides
            faces += [(a + low, b + low, b + high), (a + low, b + high, a + high)]
        faces.append((a + (rings - 2) * sides, b + (rings - 2) * sides, top))
    return corners, faces


def damaged_ball():
    """A ball with a three-sided and a four-sided hole, three triangles facing in, one repeated
    triangle, one with no area, and a loose triangle beside it."""
    corners, faces = ball()
    faces = [face[::-1] if i in (20, 21, 90) else face for i, face in enumerate(faces) if i not in (3, 60, 61)]
    loose = len(corners)
    corners += [(20, 0, 0), (21, 0, 0), (20, 1, 0)]
    faces += [faces[40], (faces[50][0], faces[50][1], faces[50][1]), (loose, loose + 1, loose + 2)]
    return binary_stl(faces, corners=corners)


def two_cubes():
    corners = [*CORNERS, *((x + 2, y, z) for x, y, z in CORNERS)]
    return binary_stl([*FACES, *(tuple(i + 8 for i in face) for face in FACES)], corners=corners)


def joined(*shapes):
    """One STL with all of these in it, each a list of corners and one of faces."""
    corners, faces = [], []
    for own_corners, own_faces in shapes:
        faces += [tuple(i + len(corners) for i in face) for face in own_faces]
        corners += own_corners
    return binary_stl(faces, corners=corners)


def block(corner, size):
    return [tuple(c + s * v for c, s, v in zip(corner, size, unit)) for unit in CORNERS], FACES


def spike(tip, down):
    """A pyramid that stands on its tip, or on its base if down is negative."""
    x, y, z = tip
    base = [(x - 3, y - 3, z + down), (x + 3, y - 3, z + down), (x + 3, y + 3, z + down), (x - 3, y + 3, z + down)]
    faces = [(0, 1, 2), (0, 2, 3), (0, 4, 1), (1, 4, 2), (2, 4, 3), (3, 4, 0)]
    return [*base, tip], faces if down > 0 else [face[::-1] for face in faces]


def fin():
    """A block with a rib of a quarter of a millimetre on its back, in one piece."""
    rim = [(0, 0), (20, 0), (20, 10), (10.25, 10), (10.25, 20), (10, 20), (10, 10), (0, 10)]
    cap = [(0, 1, 2), (0, 2, 3), (0, 3, 6), (0, 6, 7), (6, 3, 4), (6, 4, 5)]
    corners = [(x + 40, y + 40, z) for z in (0, 8) for x, y in rim]
    faces = [face[::-1] for face in cap] + [tuple(i + 8 for i in face) for face in cap]
    for a in range(8):
        b = (a + 1) % 8
        faces += [(a, b, b + 8), (a, b + 8, a + 8)]
    return corners, faces


def touching_parts():
    """Three parts: two with a side in common, and one that stands on the first with its tip."""
    cube = f'<object id="1">{mesh_xml(size=10)}</object>'
    corners, faces = spike((5, 5, 10), 6)
    resources = cube + f'<object id="2">{mesh_xml(size=1, corners=corners, faces=faces)}</object>'
    build = ('<item objectid="1" transform="1 0 0 0 1 0 0 0 1 50 50 0"/>'
             '<item objectid="1" transform="1 0 0 0 1 0 0 0 1 60 54 0"/>'
             '<item objectid="2" transform="1 0 0 0 1 0 0 0 1 50 50 0"/>')
    return plain_3mf(resources, build)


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


def textured():
    """Three wavy sheets with the same picture. Each repeats it past its edges in another way."""
    side = 12
    colours = [(225, 35, 30), (30, 190, 70), (35, 60, 205), (120, 120, 118)]
    pixels = [tuple(max(0, c - (x * 5 + y * 3) % 17) for c in colours[(x // 6 + y // 8) % 4]) for y in range(16) for x in range(24)]
    corners = [(0.1 * i / side, 0.004 * ((i * i + 3 * j) % 5), 0.1 * j / side) for j in range(side + 1) for i in range(side + 1)]
    places = [(3.1 * i / side - 1.2, 2.6 * j / side - 0.9) for j in range(side + 1) for i in range(side + 1)]
    at = [(j * (side + 1) + i, j * (side + 1) + i + 1, (j + 1) * (side + 1) + i, (j + 1) * (side + 1) + i + 1) for j in range(side) for i in range(side)]
    index = [n for a, b, c, d in at for n in (a, c, b, b, c, d)]
    parts = [b"".join(struct.pack("<3f", *c) for c in corners), b"".join(struct.pack("<2f", *p) for p in places),
             struct.pack(f"<{len(index)}H", *index), png(24, 16, pixels)]
    data, views = b"", []
    for part in parts:
        data += bytes(-len(data) % 4)
        views.append({"buffer": 0, "byteOffset": len(data), "byteLength": len(part)})
        data += part
    wraps = [{}, {"wrapS": 33648, "wrapT": 33648}, {"wrapS": 33071, "wrapT": 33071}]
    doc = {
        "asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": [0, 1, 2]}],
        "nodes": [{"name": name, "mesh": n, "translation": [0.12 * n, 0, 0]} for n, name in enumerate(("Repeated", "Mirrored", "Stretched"))],
        "meshes": [{"primitives": [{"attributes": {"POSITION": 0, "TEXCOORD_0": 1}, "indices": 2, "material": n}]} for n in range(3)],
        "materials": [{"pbrMetallicRoughness": {"baseColorTexture": {"index": n}}} for n in range(3)],
        "textures": [{"source": 0, "sampler": n} for n in range(3)],
        "samplers": wraps, "images": [{"mimeType": "image/png", "bufferView": 3}],
        "buffers": [{"byteLength": len(data)}], "bufferViews": views,
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": len(corners), "type": "VEC3"},
            {"bufferView": 1, "componentType": 5126, "count": len(places), "type": "VEC2"},
            {"bufferView": 2, "componentType": 5123, "count": len(index), "type": "SCALAR"},
        ],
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


CORE = "http://schemas.microsoft.com/3dmanufacturing/core/2015/02"
OPC = "http://schemas.openxmlformats.org/package/2006"
MODEL_LINK = "http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"


def package(parts, compress=False):
    """A zip with fixed dates, so the same parts always give the same bytes."""
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w") as archive:
        for name, text in parts.items():
            info = zipfile.ZipInfo(name)
            info.create_system = 0
            info.compress_type = zipfile.ZIP_DEFLATED if compress else zipfile.ZIP_STORED
            archive.writestr(info, text)
    return out.getvalue()


def links(target="/3D/3dmodel.model", kind=MODEL_LINK, extra=""):
    return f'<Relationships xmlns="{OPC}/relationships"><Relationship Id="r1" Type="{kind}" Target="{target}"{extra}/></Relationships>'


def mesh_xml(paint=None, size=10, corners=CORNERS, faces=FACES):
    vertices = "".join('<vertex x="%g" y="%g" z="%g"/>' % tuple(size * c for c in corner) for corner in corners)
    triangles = "".join(f'<triangle v1="{a}" v2="{b}" v3="{c}"{(paint or {}).get(i, "")}/>' for i, (a, b, c) in enumerate(faces))
    return f"<mesh><vertices>{vertices}</vertices><triangles>{triangles}</triangles></mesh>"


def model_xml(resources, build, attributes=""):
    return (f'<?xml version="1.0" encoding="UTF-8"?>\n<model xmlns="{CORE}" {attributes}>'
            f"<resources>{resources}</resources><build>{build}</build></model>")


ONE_CUBE = f'<object id="1">{mesh_xml()}</object>', '<item objectid="1"/>'


def plain_3mf(resources=ONE_CUBE[0], build=ONE_CUBE[1], attributes="", **more):
    return package({"_rels/.rels": links(), "3D/3dmodel.model": model_xml(resources, build, attributes), **more})


def bambu_project():
    """Two plates, parts kept in a second file, painting, a cut-out, and settings that must be ignored."""
    production = "http://schemas.microsoft.com/3dmanufacturing/production/2015/06"
    material = "http://schemas.microsoft.com/3dmanufacturing/material/2015/02"
    colours = "".join(f'<m:color color="{c}"/>' for c in ("#ff0000", "#00FF00FF", "#0000FF80"))
    parts = (
        '<basematerials id="1"><base name="Red PLA Basic" displaycolor="#D32F2F"/><base name="Clear PETG" displaycolor="#FFFFFF40"/></basematerials>'
        f'<m:colorgroup id="2">{colours}</m:colorgroup>'
        f'<object id="3" name="Body" pid="1" pindex="0">{mesh_xml({0: " p1=" + chr(34) + "1" + chr(34), 1: " paint_color=" + chr(34) + "1C0" + chr(34), 2: " slic3rpe:mmu_segmentation=" + chr(34) + "4" + chr(34), 3: " unknown=" + chr(34) + "x" + chr(34)})}</object>'
        f'<object id="4" type="other">{mesh_xml(size=4)}</object>'
        f'<object id="5" name="Badge" pid="2" pindex="2">{mesh_xml({5: " pid=" + chr(34) + "2" + chr(34) + " p1=" + chr(34) + "0" + chr(34) + " p2=" + chr(34) + "1" + chr(34) + " p3=" + chr(34) + "2" + chr(34)}, 6)}</object>'
    )
    group = ('<object id="8" name="Lamp" type="model"><components>'
             '<component p:path="/3D/Objects/parts.model" objectid="3"/>'
             '<component p:path="/3D/Objects/parts.model" objectid="4" transform="0 1 0 -1 0 0 0 0 1 5 5 5"/></components></object>'
             '<object id="9"><components><component objectid="8" transform="-1 0 0 0 1 0 0 0 2 0 0 0"/></components></object>')
    build = ('<item objectid="8" transform="1 0 0 0 1 0 0 0 1 50 60 0"/><item objectid="8" transform="1 0 0 0 1 0 0 0 1 90 60 0" printable="0"/>'
             '<item objectid="9" transform="1 0 0 0 1 0 0 0 1 20 20 0"/><item p:path="/3D/Objects/parts.model" objectid="5"/>')
    layout = """<?xml version="1.0" encoding="UTF-8"?>
<config>
  <object id="8">
    <metadata key="name" value="Desk lamp"/><metadata key="extruder" value="2"/>
    <part id="3" subtype="normal_part"><metadata key="name" value="Shade"/><metadata key="matrix" value="1 0 0 0"/></part>
    <part id="4" subtype="negative_part"><metadata key="name" value="Cable hole"/><metadata key="extruder" value="0"/></part>
  </object>
  <object id="5"><metadata key="name" value="Logo"/><metadata key="extruder" value="3"/></object>
  <plate>
    <metadata key="plater_id" value="1"/><metadata key="plater_name" value="Lamp"/>
    <model_instance><metadata key="object_id" value="8"/><metadata key="instance_id" value="0"/></model_instance>
    <model_instance><metadata key="object_id" value="5"/></model_instance>
  </plate>
  <plate>
    <metadata key="plater_id" value="4"/><metadata key="plater_name" value=""/>
    <model_instance><metadata key="object_id" value="8"/><metadata key="instance_id" value="1"/></model_instance>
  </plate>
</config>"""
    settings = {"layer_height": "0.2", "initial_layer_print_height": 0.25, "wall_loops": "3", "sparse_infill_density": "15%",
                "enable_support": "2", "brim_width": "5%", "machine_start_gcode": "G28 ; home", "filament_colour": ["#00AE42", "#F5F5F5FF", "blue"],
                "filament_type": ["PLA", "PETG-CF", "ABS"], "printer_model": "Bambu Lab P2S"}
    types = (f'<Types xmlns="{OPC}/content-types"><Default Extension="model" ContentType="application/xml"/>'
             '<Override PartName="/3D/Objects/parts.model" ContentType="application/xml"/></Types>')
    root = f'xmlns:p="{production}" unit="millimeter" requiredextensions="p"'
    part_root = f'xmlns:m="{material}" xmlns:slic3rpe="http://schemas.slic3r.org/3mf/2017/06" unit="millimeter"'
    return package({
        "[Content_Types].xml": types, "_rels/.rels": links(),
        "3D/3dmodel.model": model_xml(group, build, root).replace("<resources>", '<metadata name="Application">Test</metadata><resources>'),
        "3D/Objects/parts.model": model_xml(parts, "", part_root),
        "3D/_rels/3dmodel.model.rels": links("/3D/Objects/parts.model"),
        "Metadata/model_settings.config": layout, "Metadata/project_settings.config": json.dumps(settings),
        "Metadata/plate_1.png": png(1, 1, [(0, 0, 0)]),
    }, compress=True)


def overlapping_parts():
    """A turned cube and a mirrored, stretched ball that overlap, and a cube away from both."""
    corners, faces = ball()
    resources = (f'<object id="1">{mesh_xml(size=20)}</object><object id="2">{mesh_xml(size=1, corners=corners, faces=faces)}</object>')
    build = ('<item objectid="1" transform="0.8 0.6 0 -0.6 0.8 0 0 0 1 5 3 0"/>'
             '<item objectid="2" transform="-1 0 0 0 1.25 0 0 0 1 8.5 14.25 19.5"/>'
             '<item objectid="1" transform="1 0 0 0 1 0 0 0 1 100 0 0"/>')
    return plain_3mf(resources, build)


def main():
    triangle = '<triangle v1="0" v2="1" v3="3"/>'
    loop = '<object id="{0}"><components><component objectid="{1}"/></components></object>'
    models = {
        "bambu-project.3mf": bambu_project(),
        "cube-inches.3mf": package({"3D/3dmodel.model": model_xml(*ONE_CUBE, 'unit="inch"')}),
        "refused-loop.3mf": plain_3mf(loop.format(1, 2) + loop.format(2, 1)),
        "refused-outside-path.3mf": plain_3mf(**{"../evil.txt": "x"}),
        "refused-outside-link.3mf": package({"_rels/.rels": links("http://example.com/a.model", extra=' TargetMode="External"'), "3D/3dmodel.model": model_xml(*ONE_CUBE)}),
        "refused-definitions.3mf": package({"_rels/.rels": links(), "3D/3dmodel.model": model_xml(*ONE_CUBE).replace("<model", '<!DOCTYPE m [<!ENTITY a "b">]><model', 1)}),
        "refused-sliced.3mf": plain_3mf(**{"Metadata/plate_1.gcode": "G28"}),
        "refused-bomb.3mf": package({"_rels/.rels": links(), "3D/3dmodel.model": model_xml(*ONE_CUBE), "Metadata/big.txt": bytes(8 * 1024 * 1024)}, compress=True),
        "refused-missing-corner.3mf": plain_3mf(ONE_CUBE[0].replace(triangle, '<triangle v1="0" v2="1" v3="8"/>')),
        "refused-same-number-twice.3mf": plain_3mf(ONE_CUBE[0] * 2),
        "refused-extension.3mf": plain_3mf(attributes='xmlns:b="http://schemas.microsoft.com/3dmanufacturing/beamlattice/2017/02" requiredextensions="b"'),
        "overlapping-parts.3mf": overlapping_parts(),
        "ball-damaged.stl": damaged_ball(),
        "cube-inside-out.stl": binary_stl([face[::-1] for face in FACES]),
        "two-cubes.stl": two_cubes(),
        "touching-parts.3mf": touching_parts(),
        "pieces-crossing.stl": joined(block((40, 40, 0), (10, 10, 10)), block((47.5, 42.5, 2.5), (10, 10, 10))),
        "pieces-side-by-side.stl": joined(block((40, 40, 0), (10, 10, 10)), block((50, 45, 2.5), (10, 10, 10))),
        "pieces-edge-to-edge.stl": joined(block((40, 40, 0), (10, 10, 10)), block((50, 50, 2.5), (10, 10, 10))),
        "pieces-tip-on-top.stl": joined(block((40, 40, 0), (10, 10, 10)), spike((44, 45, 10), 6)),
        "pieces-one-raised.stl": joined(block((40, 40, 0), (10, 10, 10)), block((60, 40, 5), (10, 10, 10))),
        "thin-rib.stl": joined(fin()),
        "thin-wall.stl": joined(block((40, 40, 0), (0.25, 10, 8))),
        "tilted-roof.stl": joined(spike((60, 60, 0), 12)),
        "cube-inches.stl": ascii_stl(FACES),
        "cube-binary.stl": binary_stl(FACES),
        "cube-open.stl": binary_stl(FACES[1:]),
        "cube-one-face-reversed.stl": binary_stl([FACES[0][::-1], *FACES[1:]]),
        "assembly.glb": assembly(),
        "textured.glb": textured(),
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
