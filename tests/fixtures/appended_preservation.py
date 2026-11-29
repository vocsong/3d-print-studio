"""Synthetic 3MF for the Add files preservation regression; no executable content."""

import io
import json
import sys
import zipfile

SOURCE_NAME = 'appended-preservation.3mf'
ORIGINAL_ONLY = 'SYNTHETIC_ORIGINAL_ONLY_SENTINEL'


def fixture_3mf(*, layer_height='0.28', paint=False):
    # Closed tetrahedron on the bed. Paint, when requested, is inert triangle metadata.
    seam = ' paint_seam="A1"' if paint else ''
    model = f'''<model xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02" unit="millimeter">
      <resources><object id="1" name="Fixture spacer" type="model"><mesh><vertices>
        <vertex x="0" y="0" z="0"/><vertex x="10" y="0" z="0"/>
        <vertex x="0" y="20" z="0"/><vertex x="0" y="0" z="30"/>
      </vertices><triangles>
        <triangle v1="0" v2="2" v3="1"{seam}/><triangle v1="0" v2="1" v3="3"/>
        <triangle v1="1" v2="2" v3="3"/><triangle v1="2" v2="0" v3="3"/>
      </triangles></mesh></object></resources>
      <build><item objectid="1" transform="1 0 0 0 1 0 0 0 1 65 65 0"/></build>
    </model>'''
    data = io.BytesIO()
    with zipfile.ZipFile(data, 'w') as archive:
        archive.writestr('3D/3dmodel.model', model)
        archive.writestr('Metadata/project_settings.config', json.dumps({
            'layer_height': layer_height, 'wall_loops': '3', 'machine_start_gcode': ORIGINAL_ONLY,
        }))
        archive.writestr('Metadata/opaque.vendor', 'synthetic opaque bytes')
    return data.getvalue()


if __name__ == '__main__':
    sys.stdout.buffer.write(fixture_3mf())
