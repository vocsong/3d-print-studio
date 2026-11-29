"""Deterministic core 3MF solids, with no settings, annotations, or vendor payload."""

from io import BytesIO
from xml.etree import ElementTree as ET
from zipfile import ZipFile, ZipInfo

from services.api.adapters.slicers.package import CORE, CT, MODEL, MODEL_REL, MODEL_TYPE, REL, RELS_TYPE, ROOT_RELS, TYPES


def _prism(xs, zs, cells, ys=(122, 134)):
    """Extrude occupied XZ cells as one shell: cap both ends, skin only exposed edges."""
    indices, triangles = {}, []

    def quad(points):
        a, b, c, d = (indices.setdefault(point, len(indices)) for point in points)
        triangles.extend(((a, b, c), (a, c, d)))

    for i, j in sorted(cells):
        corners = ((xs[i], zs[j]), (xs[i + 1], zs[j]), (xs[i + 1], zs[j + 1]), (xs[i], zs[j + 1]))
        front, back = [tuple((x, y, z) for x, z in corners) for y in ys]
        quad(front)
        quad(reversed(back))
        for k, neighbour in enumerate(((i, j - 1), (i + 1, j), (i, j + 1), (i - 1, j))):
            if neighbour not in cells:
                n = (k + 1) % 4
                quad((front[n], front[k], back[k], back[n]))
    return indices, triangles


def coupon_3mf(kind):
    if kind == "bridge":
        # Two 5 mm legs, a 20 mm clear span (x=118..138), and a 2 mm lintel starting at z=6.
        vertices, faces = _prism((113, 118, 138, 143), (0, 6, 8), {(0, 0), (2, 0), (0, 1), (1, 1), (2, 1)})
    elif kind == "overhang":
        # A single anchored stem; extend the free edge from x=128 to 131 at z=4, then to 134 at z=6.
        vertices, faces = _prism((120, 128, 131, 134), (0, 4, 6, 8), {(0, 0), (0, 1), (1, 1), (0, 2), (1, 2), (2, 2)})
    else:
        raise ValueError("Unknown coupon")

    model = ET.Element("model", xmlns=CORE[1:-1], unit="millimeter")
    obj = ET.SubElement(ET.SubElement(model, "resources"), "object", id="1", type="model")
    mesh = ET.SubElement(obj, "mesh")
    points = ET.SubElement(mesh, "vertices")
    for x, y, z in vertices:
        ET.SubElement(points, "vertex", x=str(x), y=str(y), z=str(z))
    triangles = ET.SubElement(mesh, "triangles")
    for a, b, c in faces:
        ET.SubElement(triangles, "triangle", v1=str(a), v2=str(b), v3=str(c))
    ET.SubElement(ET.SubElement(model, "build"), "item", objectid="1", printable="1")

    types = ET.Element("Types", xmlns=TYPES[1:-1])
    for extension, mime in (("rels", RELS_TYPE), ("model", MODEL_TYPE)):
        ET.SubElement(types, "Default", Extension=extension, ContentType=mime)
    relationships = ET.Element("Relationships", xmlns=REL[1:-1])
    ET.SubElement(relationships, "Relationship", Id="model", Target="/" + MODEL, Type=MODEL_REL)

    data = BytesIO()
    with ZipFile(data, "w") as archive:
        for name, document in ((CT, types), (ROOT_RELS, relationships), (MODEL, model)):
            # Fixed DOS epoch, platform/permissions and stored encoding (no zlib variance).
            entry = ZipInfo(name)
            entry.create_system, entry.external_attr = 3, 0o100644 << 16
            archive.writestr(entry, ET.tostring(document, encoding="utf-8", xml_declaration=True))
    return data.getvalue()
