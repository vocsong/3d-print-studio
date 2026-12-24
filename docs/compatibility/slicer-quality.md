# Stock process comparison: Windows fixture only

> Written for the Python version, which the Rust app replaced on 2026-12-24. What this says about Bambu Studio still holds. Code and tests that it names are in [the last version that had them](https://github.com/vocsong/3d-print-studio/tree/6bf9e44bf4ef4f3530152ccad66cca2b04f1b775). [The spec](../specs/2026-12-23-rust-desktop-app.md) says what Studio does differently now.

**The additional process is not advertised in Studio.** A test-only catalog entry compared `0.20mm High Quality @BBL P2S` against `0.20mm Standard @BBL P2S` on one synthetic cube. A separate fixture exercised the candidate through the supervised worker on an unequal-height two-object PLA plate. Neither result qualifies overrides, PETG High Quality, GUI parity, a Mac service session, or a printer.

## Reproduce

On the already-pinned Windows x64 installation, from the repository root:

```bash
VOCS_RUN_STOCK_QUALITY=1 .venv/Scripts/python.exe -B -m pytest -q -rs -s -p no:cacheprovider \
  tests/integration/test_stock_quality_probe.py tests/integration/test_stock_quality_worker.py
```

The test verifies the engine/resource fingerprints and resolves the exact candidate leaf with the existing pinned parents/includes. Its leaf, resolved process and [geometry-only input](https://github.com/vocsong/3d-print-studio/blob/6bf9e44bf4ef4f3530152ccad66cca2b04f1b775/tests/fixtures/slicer-parity-geometry.3mf) hashes are in the test. Machine, filament and stock macros are unchanged. The test-only entry is installed in the pytest catalog view and, for the worker test, in a disposable catalog beside a byte-for-byte copy of the child sources. The checked-in catalog retains its two Standard profiles. The probe uses the production `run_slice` path in fresh zero-network `windows-appcontainer-v1` invocations with no owner profile, and removes its temporary outputs. Neither artifact is transmitted. Without `VOCS_RUN_STOCK_QUALITY=1`, both native cases skip and the catalog exclusion checks still run.

## Evidence

Bambu Studio `02.09.01.70`, P2S 0.4 mm, Textured PEI, PLA Basic `GFA00`, 20 × 20 × 20 mm at `[118, 118, 0]`. Both runs validated one unchanged 12-triangle object with 100 deposited layers at 0.20 mm and logical filament 1 on `T0`. Both had identical deposition extents from `[118.21, 118.21, 0.20]` to `[137.79, 137.79, 20.00]` mm, exit zero, no visible window and matching archive/preview digests on readback.

| Fixture observation | Standard | Stock High Quality |
|---|---:|---:|
| Depositing moves (before rendering arcs as chords) | 3,876 | 19,572 |
| CLI estimated time | 953.97 s | 1,043.97 s |
| CLI estimated mass | 3.6255 g | 3.4753 g |
| Rounded values in the archive | 953 s / 3.63 g | 1,043 s / 3.48 g |

All 13 changed effective process fields echoed exactly. The only other applied setting that changed was the process ID. For example, sparse infill changed from grid to gyroid and the nominal outer-wall speed vector changed from `[200, 500, 500]` to `[60, 60, 60]`. Echoed speeds are not achieved speeds; the prime-tower fields also differed but neither recipe printed a tower. The values above are fixture estimates, not measured time, use, strength, or quality.

The adapter now requires each of the 13 applied-setting echoes from the selected pinned effective process. `test_slicer_parity.py` verifies a valid synthetic archive and report, then changes each field independently without changing the preset name, or removes an echo. Before the guard, all 14 modified archives passed the validator; now each is refused with `effective_settings_mismatch`. Pinned Standard PLA/PETG and the test-only High Quality cube still pass. This checks native scalar/vector fields, not every setting in the archive, and does not make speeds editable.

### Representative plate through the service worker

`test_stock_quality_worker.py` uses authenticated ASGI HTTP requests and disposable state. The checked-in catalog refuses the candidate. With the temporary catalog, a stale revision, variant or effective hash also returns 409, with no slice row or worker launch. One accepted job keeps the exact revision 2 plate even after an empty revision 3 becomes current. The normal supervisor launches the production Python worker and pinned zero-network AppContainer once for that slice.

| Object (separate XY regions) | Depositing 0.20 mm layers | Deposited preview segments |
|---|---:|---:|
| 16 × 12 × 8 mm | 40 | 4,010 |
| 20 × 16 × 14 mm | 70 | 10,694 |

Both 12-triangle placed meshes retain their bounds, and both deposit only on logical slot 1 (tool `T0`). Output read back through HTTP matches both stored digests; reparsing the archived G-code reproduces the preview digest. The archive echoes the exact process ID and all 13 changed settings. `-s` prints only aggregates and digests for the synthetic fixture. State and archives are removed after the run.

The candidate stays excluded under [ADR-004](../adr/architecture-decisions.md#adr-004--select-slicers-by-pinned-verified-recipe). Same-build GUI, service-session, PETG High Quality, multi-material, supports and hardware evidence remain separate gates.

## One-field wall-count rehearsal (test only)

A separate 2026-11-28 Windows experiment resolved the pinned Standard PLA snapshot and changed only the fully resolved process's native string `wall_loops: "2" → "3"`. Machine, filament, process ID, geometry, and macro inputs did not change. A private one-process profile shim supplied the variant only to an explicit fixture run. The two real slices used the unchanged network-denied AppContainer, CLI and artifact validators. The complete archive settings maps differed only at `wall_loops`; both outputs kept the same 12-face cube, 100 layers at 0.20 mm and one logical filament. Archive, settings, G-code and preview digests matched readback; reparsing the archived member reproduced each preview digest.

At layers 25, 50 and 75 (Z 5, 10 and 15 mm), both XY bisectors met one outer and one inner deposited preview track on each side for stock, and one outer plus two inner tracks for the fixture. Distances from the square's centre along either axis were **9.790 / 9.398 mm**, plus **8.991 mm** in the three-wall slice. These are centreline locations in the emitted paths, not wall widths, strength, physical print quality, or all-layer coverage. Wall roles are resolved through the v1 preview legend; the first stock-only attempt treated numeric role IDs as labels and stopped before launching the alternate. This was not a CLI refusal.

The unpatched adapter refused the fixture ID and direct custom options. The scoped probe also refused the stock hash on the fixture variant, and the archive validator rejected a reverted, numeric or omitted wall-count echo. No service was started or printer command sent; the fixture archives were deleted. The private experiment remains in `%TEMP%/studio-ci13.kkc9JK/wall-count-{rehearsal.py,rehearsal.json,inputs.json}`. This is not a shipped preset or editable setting; production profile, GUI, service-session and device gates are unchanged.

### Reproduce the maintained wall-count test

```bash
VOCS_RUN_WALL_COUNT=0 bash scripts/run-fixtures tests/integration/test_slicer_wall_count_probe.py
VOCS_RUN_WALL_COUNT=1 bash scripts/run-fixtures --native -s \
  tests/integration/test_slicer_wall_count_probe.py::test_pinned_pla_cube_wall_count_pair
```

The first command runs the offline controls and skips native slicing. The second requires the pinned Windows installation and unchanged sandbox; it runs only the stock/three-wall pair. Both test arms revalidate the exact profile and placed cuboid. The test rejects missing, duplicate, near-duplicate, unattributed or wrong-object tracks, and doesn't count travel. It refuses motion and position/tool-mode changes nested in lexical `M622`/`M623` blocks in the body. The guard follows the production parser's UTF-8 token boundaries: a synthetic spacing test passed the motion through the initial bytes-only guard and is now rejected. This is not evaluation of firmware branches or proof that the printer would execute the sampled preview.

The final focused set passed **23 offline tests** in this module, plus **7 adjacent checks**. The opt-in native test passed separately, retaining the prior rehearsal's settings, G-code and preview hashes and all sampled track positions. The checked-in catalog and production source were unchanged. Only the final digests and measurements were kept in `%TEMP%/studio-wall-count-test.RWXp8R` (`final-offline.xml`, `final-native.xml`, `final-inputs.json`, `final-native-evidence.json`, `spacing-before.xml`).

### Bind a fixture calibration through the real queue

The separate check-in 14 proof uses the same one-field change. `tests/fixtures/wall_calibration.py` derives two receipts from the exact pinned Standard PLA base. Both have the same effective three-wall settings but different calibration receipt hashes and profile identities. The fixture exists only in explicitly opted-in disposable processes; the checked-in catalog, public request shape, and supported production profiles are unchanged.

```bash
VOCS_RUN_WALL_CALIBRATION=1 bash scripts/run-fixtures --native -s tests/integration/test_wall_calibration_worker.py
STUDIO_E2E_CHANNEL=chrome STUDIO_E2E_NATIVE_WALL_CALIBRATION=1 node apps/web/node_modules/playwright/cli.js test \
  --config tests/e2e/playwright.config.ts --project=native --grep 'rejects stale wall calibration' --retries=0
```

- The real Chrome Prepare flow shows three read-only perimeters. Reissuing the calibration while the initial POST is held causes the real API to return `409 SLICE_PROFILE_CHANGED`. It queues nothing, clears the acknowledgement, and does not resubmit. An explicit new request with the reissued hash is accepted. Browser readback verifies the exact profile and asset digests and the third track at both centre cuts of layer 50.
- The authenticated API/SQLite test admits the exact reviewed snapshot and launches real supervised children. A reissued calibration, an incorrect claimed base hash, and altered provenance with the same effective settings and profile hash are all refused before the native invocation boundary. No slice artifacts or printer rows appear. The exact accepted snapshot produces one validated archive/preview pair. Settings, G-code and preview digests retain the direct fixture's three-wall values, with tracks at layers 25, 50 and 75.
- The service derives an internal full-snapshot digest from the saved job, so it also works for previously queued jobs. It is never accepted from the client. The parent requires the same JSON types at publication. Negative controls that substituted a boolean in the saved profile or replaced integer plate/logical filament IDs with equal-valued booleans or floats can no longer publish. This check does not enable calibration import or apply, change engine isolation, or authorize printing. Neither calibration test contacts a printer or provider.
