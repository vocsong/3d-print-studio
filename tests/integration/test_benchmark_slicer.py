"""Offline checks for the opt-in native benchmark wrapper."""

import json
from pathlib import Path
import platform
from runpy import run_path
import sys

import pytest

from services.api.adapters.slicers import SliceError
from services.api.adapters.slicers.package import CT, MODEL, ROOT_RELS, Package, meshes

SCRIPT = Path(__file__).resolve().parents[2] / "scripts/benchmark-slicer"
WINDOWS = pytest.mark.skipif(sys.platform != "win32" or platform.machine().upper() != "AMD64",
                            reason="Windows x64 local destination checks")


@pytest.fixture
def wrapper(monkeypatch):
    main = run_path(str(SCRIPT))["main"]

    def no_benchmark():
        pytest.fail("The benchmark must not start for this input")

    monkeypatch.setitem(main.__globals__, "benchmark", no_benchmark)
    return main.__globals__


@pytest.mark.parametrize("args", [[], ["--nat"]])
def test_explicit_native_flag_required(wrapper, args, capsys):
    with pytest.raises(SystemExit) as error:
        wrapper["main"](args)
    assert error.value.code == 2
    assert "--native" in capsys.readouterr().err


def test_geometry_only_cube_is_reproducible(wrapper, tmp_path):
    first, second = tmp_path / "one.3mf", tmp_path / "two.3mf"
    report = wrapper["make_cube"](first)
    assert wrapper["make_cube"](second) == report
    data = first.read_bytes()
    assert data == second.read_bytes()
    if sys.platform == "win32":
        assert report["inputSha256"] == wrapper["INPUT_SHA256"]
    starter = SCRIPT.parents[1] / "tests/fixtures/slicer-parity-geometry.3mf"
    assert wrapper["file_hash"](starter) == wrapper["INPUT_SHA256"]
    with Package(data) as package, Package(starter.read_bytes()) as reference:
        assert package.names == reference.names == {CT, MODEL, ROOT_RELS}
        package.check_root(input_only=True)
        reference.check_root(input_only=True)
        # ZipInfo's originating OS byte can differ; all geometry parts must match.
        assert all(package.read(name) == reference.read(name) for name in reference.names)
        mesh, = meshes(reference, input_only=True)
    assert (mesh.faces, mesh.low, mesh.high) == (12, (118, 118, 0), (138, 138, 20))


@WINDOWS
def test_refuses_existing_report_before_benchmark(wrapper, tmp_path, capsys):
    output = tmp_path / "report.json"
    output.write_bytes(b"keep original bytes")
    assert wrapper["main"](["--native", "--output", str(output)]) == 1
    assert json.loads(capsys.readouterr().err)["code"] == "destination_exists"
    assert output.read_bytes() == b"keep original bytes"


@WINDOWS
def test_validation_failure_writes_no_report(wrapper, tmp_path, monkeypatch, capsys):
    def fail_validation():
        raise SliceError("toolpath_invalid", "A raw path or log must not be copied into benchmark output.")

    monkeypatch.setitem(wrapper, "benchmark", fail_validation)
    output = tmp_path / "report.json"
    assert wrapper["main"](["--native", "--output", str(output)]) == 1
    out, err = capsys.readouterr()
    assert not output.exists() and not out
    assert json.loads(err) == {"status": "unproven", "code": "toolpath_invalid"}
