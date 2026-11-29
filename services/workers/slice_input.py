"""Convert exactly one reviewed plate to the verified local engine's data-only subset."""

from xml.etree import ElementTree as ET
from zipfile import ZIP_DEFLATED, ZipFile

from services.api.adapters.slicers.errors import SliceError
from services.api.adapters.slicers.package import CORE, CT, MODEL, MODEL_REL, MODEL_TYPE, REL, RELS_TYPE, ROOT_RELS, TYPES
from services.workers.geometry._core import matrix, mesh_asset


def write_slice_input(scene, paths, destination, plate_id):
    plate = next((p for p in scene['plates'] if p['id'] == plate_id), None)
    ids = set(plate['objectIds']) if plate else set()
    selected = [obj for obj in scene['objects'] if obj['objectId'] in ids]
    if not selected or len(selected) != len(ids):
        raise SliceError('EMPTY_PLATE', 'The selected plate has no complete set of objects.')
    root = ET.Element('model', xmlns=CORE[1:-1], unit='millimeter')
    resources, build = ET.SubElement(root, 'resources'), ET.SubElement(root, 'build')
    total = 0
    for index, obj in enumerate(selected, 1):
        if obj.get('printable') is False or obj.get('objectType', 'model') != 'model' or obj.get('vendorPartRole', 'normal_part') not in ('normal_part', 'normal', 'model'):
            raise SliceError('UNSUPPORTED_PART_ROLE', 'The active engine cannot slice a modifier or hidden role in this plate.')
        model = mesh_asset(obj, paths).world(matrix(obj['matrix']))
        total += len(model.faces)
        if total > 250_000:
            raise SliceError('SLICE_GEOMETRY_LIMIT', 'This verified recipe accepts at most 250,000 placed triangles.')
        node = ET.SubElement(resources, 'object', id=str(index), type='model', name=obj['name'][:120])
        mesh = ET.SubElement(node, 'mesh')
        vertices, triangles = ET.SubElement(mesh, 'vertices'), ET.SubElement(mesh, 'triangles')
        for vertex in model.vertices:
            ET.SubElement(vertices, 'vertex', {k: format(v, '.9g') for k, v in zip('xyz', vertex)})
        for a, b, c in model.faces:
            ET.SubElement(triangles, 'triangle', v1=str(a), v2=str(b), v3=str(c))
        ET.SubElement(build, 'item', objectid=str(index))
    ct = ET.Element('Types', xmlns=TYPES[1:-1])
    for name, mime in [('rels', RELS_TYPE), ('model', MODEL_TYPE)]:
        ET.SubElement(ct, 'Default', Extension=name, ContentType=mime)
    rel = ET.Element('Relationships', xmlns=REL[1:-1])
    ET.SubElement(rel, 'Relationship', Id='model', Type=MODEL_REL, Target='/' + MODEL)
    with ZipFile(destination, 'x', compression=ZIP_DEFLATED) as archive:
        for name, data in [(CT, ct), (ROOT_RELS, rel), (MODEL, root)]:
            archive.writestr(name, ET.tostring(data, encoding='utf-8', xml_declaration=True))
