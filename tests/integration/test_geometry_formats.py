"""T01, T06, T07: synthetic, local interchange fixtures and the format boundary."""

import base64
import io
import json
import stat
import struct
import zipfile
from xml.etree import ElementTree as ET

import cadquery as cq
import numpy as np
import pytest
import trimesh
from PIL import Image, PngImagePlugin

from services.workers.geometry import GeometryError, edit_scene, import_model, validate_slice_scene, write_3mf
from services.workers.geometry._core import pack_glb
from services.workers.geometry._three_mf import CORE, MAT, MODEL_PART, MREL, OWN_META, PROD, REL


def staged(scene, out):
    return {k: out / v for k, v in scene["_files"].items()}


def binary_box_glb():
    # Independent writer fed with glTF positions in metres, Y up. Include a
    # hierarchy and STRIDED positions so the unit check exercises more than IO.
    tm = trimesh.creation.box(extents=[25.4, 50.8, 76.2])
    v = tm.vertices[:, [0, 2, 1]] * [0.001, 0.001, -0.001]
    interleaved = np.column_stack([v, np.ones(len(v))]).astype("<f4").tobytes()
    ix = tm.faces.astype("<u2").tobytes()
    doc = {
        "asset": {"version": "2.0"},
        "buffers": [{"byteLength": len(interleaved + ix)}],
        "bufferViews": [{"buffer": 0, "byteOffset": 0, "byteLength": len(interleaved), "byteStride": 16},
                        {"buffer": 0, "byteOffset": len(interleaved), "byteLength": len(ix)}],
        "accessors": [{"bufferView": 0, "componentType": 5126, "type": "VEC3", "count": len(v)},
                      {"bufferView": 1, "componentType": 5123, "type": "SCALAR", "count": len(tm.faces) * 3}],
        "meshes": [{"primitives": [{"indices": 1, "attributes": {"POSITION": 0}}]}],
        "nodes": [{"children": [1], "translation": [0.01, 0.02, 0.03]}, {"mesh": 0, "translation": [0, 0, 0.01]}],
        "scenes": [{"nodes": [0]}], "scene": 0,
    }
    return doc, interleaved + ix


def positions_from_display(data):
    n, = struct.unpack_from("<I", data, 12)
    doc = json.loads(data[20:20 + n])
    ref = doc["meshes"][0]["primitives"][0]["attributes"]["POSITION"]
    acc = doc["accessors"][ref]
    v = doc["bufferViews"][acc["bufferView"]]
    return np.frombuffer(data, dtype="<f4", count=acc["count"] * 3, offset=28 + n + v.get("byteOffset", 0)).reshape(-1, 3)


def test_equivalent_units_and_local_preview_frame(tmp_path):
    stl = tmp_path / "box.stl"
    stl.write_bytes(trimesh.creation.box(extents=[1, 2, 3]).export(file_type="stl"))
    step = tmp_path / "box.step"
    shape = cq.Workplane("XY").box(25.4, 50.8, 76.2).val()
    shape.exportStep(str(step), unit="MM", outputUnit="INCH")
    glb = tmp_path / "box.glb"
    glb.write_bytes(pack_glb(*binary_box_glb()))
    for source, unit in ((stl, "in"), (step, "mm"), (glb, "mm")):
        out = tmp_path / (source.suffix[1:] + "-assets")
        result = import_model(source, source.name, out, unit)
        assert result["schemaVersion"] == 1
        assert len(result["objects"]) == 1
        obj, = result["objects"]
        assert result["plates"][0]["objectIds"] == [obj["objectId"]]
        assert obj["dimensions"] == pytest.approx([25.4, 50.8, 76.2], abs=1e-4)
        assert obj["geometryReport"]["watertight"]
        files = staged(result, out)
        v = positions_from_display(files[obj["previewAssetId"]].read_bytes())
        assert np.ptp(v, axis=0) == pytest.approx([0.0254, 0.0762, 0.0508], abs=1e-6)
        assert np.asarray(obj["matrix"]).reshape(4, 4)[:3, 3].tolist() == pytest.approx(
            [10, -40, 20] if source == glb else [0, 0, 0], abs=1e-7)
        authoritative = trimesh.load(files[obj["meshAssetId"]], force="mesh", process=False)
        assert authoritative.extents == pytest.approx(obj["dimensions"], abs=1e-4)
        assert len(v) == 3 * len(authoritative.faces)
        project_v = v[:, [0, 2, 1]].astype(float) * [1000, -1000, 1000]
        np.testing.assert_allclose(project_v, authoritative.triangles.reshape(-1, 3), atol=5e-6)
        if source == step:
            assert obj["kind"] == "imported_solid"
            assert files[obj["solidAssetId"]].suffix == ".brep"
    assert (tmp_path / "box.stl").read_bytes() == stl.read_bytes()


def stl_ascii(coordinate="1"):
    return f"solid sample\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex {coordinate} 0 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid\n".encode("ascii")


def test_ascii_stl_defects_units_and_distinct_ids(tmp_path):
    p = tmp_path / "triangle.stl"
    p.write_bytes(stl_ascii())
    a = import_model(p, "triangle.stl", tmp_path / "a", units="cm")
    b = import_model(p, "triangle.stl", tmp_path / "b", units="mm")
    assert a["objects"][0]["dimensions"] == [10, 10, 0]
    assert not a["objects"][0]["geometryReport"]["watertight"]
    assert a["preservation"]["unitsAssumed"]
    assert a["objects"][0]["objectId"] != b["objects"][0]["objectId"]
    assert a["objects"][0]["objectId"] == import_model(p, p.name, tmp_path / "again", units="cm")["objects"][0]["objectId"]


TETRA = '''<vertices><vertex x="0" y="0" z="0"/><vertex x="10" y="0" z="0"/>
  <vertex x="0" y="20" z="0"/><vertex x="0" y="0" z="30"/></vertices>
  <triangles><triangle v1="0" v2="2" v3="1" pid="8" p1="1" paint_seam="A1"/>
  <triangle v1="0" v2="1" v3="3" pid="9" p1="0" p2="1" p3="2"/>
  <triangle v1="1" v2="2" v3="3"/><triangle v1="2" v2="0" v3="3"/></triangles>'''


def write_zip(path, members, compression=zipfile.ZIP_DEFLATED):
    with zipfile.ZipFile(path, "w", compression=compression) as z:
        for key, value in members.items():
            z.writestr(key, value)


def project_fixture():
    return {
        "_rels/.rels": f'<Relationships xmlns="{REL}"><Relationship Id="model" Type="{MREL}" Target="/{MODEL_PART}"/></Relationships>',
        MODEL_PART: f'<model xmlns="{CORE}" xmlns:p="{PROD}" requiredextensions="p" unit="inch"><resources>'
        '<object id="1" name="Assembly"><components><component objectid="2" transform="1 0 0 0 1 0 0 0 1 .5 0 0"/></components></object>'
        '<object id="2" name="Bracket"><components><component objectid="7" p:path="/3D/Objects/part.model" transform="0 1 0 -1 0 0 0 0 1 0 0 1"/></components></object>'
        '</resources><build><item objectid="1" transform="1 0 0 0 1 0 0 0 1 1 2 0"/>'
        '<item objectid="1" transform="1 0 0 0 1 0 0 0 1 2 3 0"/></build></model>',
        "3D/Objects/part.model": f'<model xmlns="{CORE}" xmlns:m="{MAT}" unit="millimeter"><resources>'
        '<basematerials id="8"><base name="White PLA" displaycolor="#FFFFFF"/><base name="Blue PETG" displaycolor="#132DFE80"/></basematerials>'
        '<m:colorgroup id="9"><m:color color="#FF0000"/><m:color color="#00FF00"/><m:color color="#0000FF"/></m:colorgroup>'
        f'<object id="7" name="Tetra" pid="8" pindex="0"><mesh>{TETRA}</mesh></object></resources><build/></model>',
        "Metadata/model_settings.config": '<config><object id="1"><part id="7" subtype="normal_part"><metadata key="name" value="Named part"/></part></object>'
        '<plate><metadata key="plater_id" value="1"/><metadata key="plater_name" value="First"/><model_instance><metadata key="object_id" value="1"/>'
        '<metadata key="instance_id" value="0"/></model_instance></plate><plate><metadata key="plater_id" value="2"/><model_instance>'
        '<metadata key="object_id" value="1"/><metadata key="instance_id" value="1"/></model_instance></plate></config>',
        "Metadata/project_settings.config": json.dumps({"layer_height": "0.2", "wall_loops": "3", "sparse_infill_density": "15%",
                                                        "machine_start_gcode": "UNTRUSTED_SCRIPT_SENTINEL", "printer_settings_id": "Untrusted"}),
        "Metadata/unknown.vendor": "original-only opaque bytes",
    }


def test_project_3mf_multiplate_components_colours_vendor_roundtrip(tmp_path):
    source = tmp_path / "project.3mf"
    write_zip(source, project_fixture())
    original = source.read_bytes()
    result = import_model(source, source.name, tmp_path / "assets")
    assert [p["id"] for p in result["plates"]] == ["1", "2"]
    assert all(len(p["objectIds"]) == 1 for p in result["plates"])
    one, two = result["objects"]
    assert one["name"] == two["name"] == "Named part"
    assert one["geometryRevision"] == two["geometryRevision"]
    assert one["meshAssetId"] == two["meshAssetId"]
    assert len(one["assembly"]["path"]) == 2
    assert one["dimensions"] == pytest.approx([20, 10, 30])
    assert one["bounds"][0] == pytest.approx([18.1, 50.8, 25.4])
    filaments = {f["material"]: f for f in result["filaments"]}
    assert one["filamentId"] == filaments["PLA"]["id"]
    assert filaments["PETG"]["opacity"] == 128
    assert one["annotations"]["faceFilaments"] == {"f:0": filaments["PETG"]["id"]}
    assert one["annotations"]["displayColors"] == {"f:1": ["#FF0000FF", "#00FF00FF", "#0000FFFF"]}
    assert one["annotations"]["vendor"] == {"f:0": {"paint_seam": "A1"}}
    assert result["importedSettings"] == {"layer_height": 0.2, "wall_loops": 3, "sparse_infill_density": 15.0}
    assert result["preservation"]["originalOnlyParts"] == ["Metadata/unknown.vendor"]
    assert any(f["status"] == "unsupported" for f in result["preservation"]["features"])
    with pytest.raises(GeometryError, match="face assignments or paint"):
        validate_slice_scene(result, "1")

    export = tmp_path / "derived.3mf"
    files = staged(result, tmp_path / "assets")
    write_3mf(result, files, export)
    again = tmp_path / "again.3mf"
    write_3mf(result, files, again)
    assert export.read_bytes() == again.read_bytes()
    with zipfile.ZipFile(export) as z:
        assert set(z.namelist()) == {"[Content_Types].xml", "_rels/.rels", MODEL_PART, OWN_META}
        assert b"UNTRUSTED_SCRIPT_SENTINEL" not in b"".join(z.read(n) for n in z.namelist())
        tree = ET.fromstring(z.read(MODEL_PART))
        assert len(tree.findall(f".//{{{CORE}}}components")) == 2
        items = tree.findall(f".//{{{CORE}}}item")
        assert len(items) == 2 and items[0].get("objectid") == items[1].get("objectid")
    rt = import_model(export, export.name, tmp_path / "rt")
    assert [p["id"] for p in rt["plates"]] == ["1", "2"]
    assert rt["filaments"] == result["filaments"]
    assert rt["importedSettings"] == result["importedSettings"]
    for expected, actual in zip(result["objects"], rt["objects"]):
        for key in ("name", "geometryRevision", "annotations", "meshAssetId", "matrix", "filamentId"):
            assert expected[key] == actual[key]
    write_3mf(result, files, tmp_path / "plate.3mf", "2")
    only = import_model(tmp_path / "plate.3mf", "plate.3mf", tmp_path / "only")
    assert [p["id"] for p in only["plates"]] == ["2"]
    assert only["objects"][0]["matrix"] == two["matrix"]
    assert source.read_bytes() == original


@pytest.mark.parametrize("case", ["traversal", "absolute", "backslash", "relationship", "zipbomb", "tooMany", "symlink",
                                  "executable", "gcode", "entities", "badFace", "badMaterial", "unresolvedPart", "cycle"])
def test_bad_3mf_stops_before_artifacts(tmp_path, case):
    path = tmp_path / "invalid.3mf"
    files = project_fixture()
    if case == "traversal":
        files["../outside.model"] = "synthetic"
    elif case == "absolute":
        files["/outside.model"] = "synthetic"
    elif case == "backslash":
        files["3D/outside.model"] = "synthetic"
    elif case == "relationship":
        files["_rels/.rels"] = files["_rels/.rels"].replace('Id="model"', 'Id="model" TargetMode="External"')
    elif case == "zipbomb":
        files["Metadata/inert.txt"] = b"0" * (1024 * 1024)
    elif case == "tooMany":
        files.update({f"Metadata/part{n}.txt": "data" for n in range(256)})
    elif case == "symlink":
        link = zipfile.ZipInfo("Metadata/ref.model")
        link.create_system = 3
        link.external_attr = (stat.S_IFLNK | 0o777) << 16
        files[link] = "other.model"
    elif case == "executable":
        files["Metadata/unknown.ps1"] = "not executable here"
    elif case == "gcode":
        files["Metadata/plate_1.gcode.gz"] = "not a model"
    elif case == "entities":
        files[MODEL_PART] = '<!DOCTYPE model [<!ENTITY fixture SYSTEM "file:///not-a-real-file">]>' + files[MODEL_PART]
    elif case == "badFace":
        files["3D/Objects/part.model"] = files["3D/Objects/part.model"].replace('v2="2"', 'v2="99999"')
    elif case == "badMaterial":
        files["3D/Objects/part.model"] = files["3D/Objects/part.model"].replace('p1="1"', 'p1="99"')
    elif case == "unresolvedPart":
        del files["3D/Objects/part.model"]
    else:
        files[MODEL_PART] = files[MODEL_PART].replace('objectid="7" p:path="/3D/Objects/part.model"', 'objectid="1"')
    write_zip(path, files)
    if case == "backslash":
        # zipfile on Windows normalizes the filename when writing it.
        path.write_bytes(path.read_bytes().replace(b"3D/outside.model", b"3D\\outside.model"))
    with pytest.raises(GeometryError):
        import_model(path, path.name, tmp_path / "out")
    assert not (tmp_path / "out").exists()
    assert not (tmp_path / "outside.model").exists()


@pytest.mark.parametrize("case", ["uri", "accessor", "indices", "cycle", "nonfinite"])
def test_bad_glb_is_rejected(tmp_path, case):
    doc, binary = binary_box_glb()
    if case == "uri":
        doc["buffers"][0]["uri"] = "file:///not-a-real-file.bin"
    elif case == "accessor":
        doc["accessors"][0]["count"] *= 2
    elif case == "indices":
        i = doc["bufferViews"][1]["byteOffset"]
        binary = binary[:i] + b"\xff\xff" + binary[i + 2:]
    elif case == "cycle":
        doc["nodes"][1]["children"] = [0]
    else:
        binary = struct.pack("<f", float("nan")) + binary[4:]
    p = tmp_path / "invalid.glb"
    p.write_bytes(pack_glb(doc, binary))
    with pytest.raises(GeometryError):
        import_model(p, p.name, tmp_path / "out")
    assert not (tmp_path / "out").exists()


@pytest.mark.parametrize("data, message", [(b"", "empty"), (stl_ascii("NaN"), "finite"),
                                            (b"\0" * 80 + struct.pack("<I", 1_000_000), "binary STL"),
                                            (stl_ascii("1000001"), "bounds")])
def test_bad_stl_is_rejected(tmp_path, data, message):
    path = tmp_path / "invalid.stl"
    path.write_bytes(data)
    with pytest.raises(GeometryError, match=message):
        import_model(path, path.name, tmp_path / "out")


@pytest.mark.parametrize("record", ["#1=EXTERNAL_SOURCE('missing.step');", "#1=PRODUCT_DEFINITION('component',#2);",
                                     "#1=CARTESIAN_POINT('file:///not-a-real-file',(0.,0.,0.));"])
def test_step_validation_precedes_native_loading(tmp_path, monkeypatch, record):
    from services.workers.geometry import _step

    def fail():
        pytest.fail("Unverified STEP reached the native reader")

    monkeypatch.setattr(_step, "cadquery", fail)
    p = tmp_path / "invalid.step"
    p.write_text("ISO-10303-21;HEADER;FILE_DESCRIPTION(('fixture'),'2;1');FILE_NAME('fixture','','','','','','');"
                 f"FILE_SCHEMA(('AUTOMOTIVE_DESIGN'));ENDSEC;DATA;{record}ENDSEC;END-ISO-10303-21;", encoding="ascii")
    with pytest.raises(GeometryError):
        import_model(p, p.name, tmp_path / "out")


def textured_glb(width=2):
    doc, binary = binary_box_glb()
    uv = np.tile(np.array([[0, 0], [1, 0], [1, 1], [0, 1]], dtype="<f4"), (2, 1)).tobytes()
    pixels = Image.new("RGB", (width, 2), "purple")
    meta = PngImagePlugin.PngInfo()
    meta.add_text("Description", "ORIGINAL_IMAGE_METADATA")
    out = io.BytesIO()
    pixels.save(out, format="PNG", pnginfo=meta)
    png = out.getvalue()
    doc["bufferViews"].extend([{"buffer": 0, "byteOffset": len(binary), "byteLength": len(uv)},
                               {"buffer": 0, "byteOffset": len(binary) + len(uv), "byteLength": len(png)}])
    binary += uv + png
    doc["buffers"][0]["byteLength"] = len(binary)
    doc["accessors"].append({"bufferView": 2, "componentType": 5126, "type": "VEC2", "count": 8})
    prim = doc["meshes"][0]["primitives"][0]
    prim["attributes"]["TEXCOORD_0"] = 2
    prim["material"] = 0
    doc["materials"] = [{"pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}}]
    doc["images"] = [{"bufferView": 3, "mimeType": "image/png"}]
    doc["textures"] = [{"source": 0}]
    return pack_glb(doc, binary)


def test_glb_texture_sanitized_and_bound_to_topology(tmp_path):
    p = tmp_path / "fixture.glb"
    p.write_bytes(textured_glb())
    out = tmp_path / "assets"
    s = import_model(p, p.name, out)
    obj, = s["objects"]
    files = staged(s, out)
    preview = files[obj["previewAssetId"]].read_bytes()
    n, = struct.unpack_from("<I", preview, 12)
    doc = json.loads(preview[20:20 + n])
    assert b"ORIGINAL_IMAGE_METADATA" not in preview
    assert obj["textureAssetId"] == obj["previewAssetId"]
    assert "TEXCOORD_0" in doc["meshes"][0]["primitives"][0]["attributes"]
    assert doc["images"][0]["mimeType"] == "image/png"
    assert s["filaments"] == []
    selected = [{"objectId": obj["objectId"], "geometryRevision": obj["geometryRevision"], "kind": "object"}]
    for name, params in (("move", {"offset": [5, 6, 7]}), ("planeCut", {"normal": [0, 0, 1], "point": [0, 0, 20]})):
        derived = edit_scene(s, {"operation": name, "parameters": params, "selections": selected}, files, tmp_path / name)
        if name == "move":
            assert derived["objects"][0]["previewAssetId"] == obj["textureAssetId"]
        else:
            assert f"{obj['objectId']}:texture" in derived["invalidated"]
            assert all("textureAssetId" not in o for o in derived["objects"])
    write_3mf(s, files, tmp_path / "flat.3mf")
    restored = import_model(tmp_path / "flat.3mf", "flat.3mf", tmp_path / "roundtrip")
    assert any(f["feature"] == "embeddedDisplayTexture" and f["status"] == "unsupported" for f in restored["preservation"]["features"])


def test_glb_texture_dimension_budget(tmp_path):
    p = tmp_path / "oversized.glb"
    p.write_bytes(textured_glb(width=2049))
    with pytest.raises(GeometryError, match="pixel limits"):
        import_model(p, p.name, tmp_path / "out")


@pytest.mark.parametrize("invalid", [None, "externalBuffer", "externalImage", "wrongSize", "base64", "imageAsGeometry"])
def test_single_buffer_gltf_embedded_only(tmp_path, invalid):
    raw = textured_glb()
    n, = struct.unpack_from("<I", raw, 12)
    doc = json.loads(raw[20:20+n])
    blob = raw[28+n:]
    view = doc["bufferViews"].pop()
    split = view["byteOffset"]
    doc["buffers"][0] = {"byteLength": split, "uri": "data:application/octet-stream;base64," + base64.b64encode(blob[:split]).decode()}
    png = blob[split:split + view["byteLength"]]
    doc["images"][0] = {"uri": "data:image/png;base64," + base64.b64encode(png).decode()}
    if invalid == "externalBuffer":
        doc["buffers"][0]["uri"] = "../geometry.bin"
    elif invalid == "externalImage":
        doc["images"][0]["uri"] = "file:///not-used.png"
    elif invalid == "wrongSize":
        doc["buffers"][0]["byteLength"] += 1
    elif invalid == "base64":
        doc["images"][0]["uri"] += "!"
    elif invalid == "imageAsGeometry":
        doc["bufferViews"][0]["byteOffset"] = split
    path = tmp_path / "fixture.gltf"
    path.write_text(json.dumps(doc), encoding="utf-8")
    out = tmp_path / "out"
    if invalid is None:
        scene = import_model(path, path.name, out)
        assert scene["preservation"]["format"] == "gltf"
        assert scene["objects"][0]["dimensions"] == pytest.approx([25.4, 50.8, 76.2], abs=1e-4)
        assert scene["objects"][0]["textureAssetId"] in staged(scene, out)
    else:
        with pytest.raises(GeometryError):
            import_model(path, path.name, out)
        assert not out.exists()


def test_input_size_is_checked_before_parser(tmp_path):
    from services.workers.geometry._core import MAX_INPUT

    p = tmp_path / "too-large.stl"
    with p.open("wb") as stream:
        stream.truncate(MAX_INPUT + 1)
    with pytest.raises(GeometryError, match="byte limit"):
        import_model(p, p.name, tmp_path / "out")


def test_painted_metadata_refuses_wrong_revision(tmp_path):
    source = tmp_path / "base.3mf"
    write_zip(source, project_fixture())
    out = tmp_path / "base-assets"
    scene = import_model(source, source.name, out)
    good = tmp_path / "good.3mf"
    write_3mf(scene, staged(scene, out), good)
    with zipfile.ZipFile(io.BytesIO(good.read_bytes())) as z:
        members = {name: z.read(name) for name in z.namelist()}
    meta = json.loads(members[OWN_META])
    meta["items"][0]["leaves"][0]["geometryRevision"] = "0" * 64
    members[OWN_META] = json.dumps(meta)
    stale = tmp_path / "stale.3mf"
    write_zip(stale, members)
    with pytest.raises(GeometryError, match="Stale Vocs 3MF metadata"):
        import_model(stale, stale.name, tmp_path / "out")
