# Feature map — Vocs 3D Studio

Paths match against `git diff --name-only $(git merge-base origin/develop HEAD)`. Clear every required layer for every matched area; you may add layers, never drop one.

On Windows PowerShell use `.venv/Scripts/{python,pytest,ruff}.exe` as shown below; on macOS/Linux/CI use `.venv/bin/{python,pytest,ruff}` or `uv run --locked` (see `.github/workflows/check.yml`).

## Areas

| Area | Paths | Layers | Commands |
| --- | --- | --- | --- |
| Any Python code or tests | `services/**`, `scripts/**`, `tests/integration/**`, `pyproject.toml` | L0 | `.venv/Scripts/ruff.exe check services tests/integration` |
| Any Web or E2E code | `apps/web/**`, `tests/e2e/**`, `tests/unit/**` | L0 | `npm --prefix apps/web run build`; `node apps/web/node_modules/typescript/bin/tsc -p tests/e2e/tsconfig.json` |
| API contracts & OpenAPI | `services/api/app.py`, `services/api/contracts.py`, `services/api/routes/**`, `packages/contracts/**` | L0 L1 | `.venv/Scripts/python.exe scripts/generate-contracts`; `npm --prefix apps/web run contracts`; `git diff --exit-code -- packages/contracts/openapi.json apps/web/src/generated.ts`; `.venv/Scripts/pytest.exe -q tests/integration/test_studio.py` |
| Core API, auth, library & SSE | `services/api/auth.py`, `services/api/core.py`, `services/api/state_gate.py`, `services/api/domain/studio.py`, `services/api/domain/jobs.py`, `services/api/domain/event_retention.py`, `services/api/error_guidance.py` | L0 L1 L2 | `.venv/Scripts/pytest.exe -q tests/integration/test_studio.py tests/integration/test_library_pages.py tests/integration/test_job_history.py tests/integration/test_job_restart_limits.py tests/integration/test_event_retention.py tests/integration/test_error_guidance.py`; E2E: `library-pages.spec.ts event-resync.spec.ts job-feedback.spec.ts` |
| Geometry & printability workers | `services/workers/**`, `services/api/domain/printability.py`, `services/api/domain/horizontal_review.py`, `services/api/domain/solid_measurement.py`, `services/api/domain/computation.py` | L0 L1 L2 | `.venv/Scripts/pytest.exe -q tests/integration/test_geometry_formats.py tests/integration/test_geometry_edits.py tests/integration/test_printability_*.py tests/integration/test_mesh_*.py`; E2E: `mesh-detail.spec.ts horizontal-centroid.spec.ts section-separation.spec.ts` |
| Slicer adapters & profiles | `profiles/**`, `services/api/adapters/slicers/**`, `services/api/domain/slice_integration.py`, `services/api/domain/local_slice_retry.py`, `services/api/domain/print_archive.py` | L0 L1 L2 | `.venv/Scripts/pytest.exe -q tests/integration/test_slicer.py tests/integration/test_slice_profile_review.py tests/integration/test_slice_publication.py tests/integration/test_local_slice_retry.py tests/integration/test_print_archive.py`; E2E: `prepare-slice-binding.spec.ts slice-diagnostics.spec.ts toolpath-preview.spec.ts` |
| Printer, AMS & maintenance | `services/api/adapters/printers/**`, `services/api/domain/printer*.py`, `services/api/routes/printer.py` | L0 L1 L2 | `.venv/Scripts/pytest.exe -q tests/integration/test_printer_workflows.py tests/integration/test_printer_p2s.py tests/integration/test_queued_slice.py tests/integration/test_completed_print_slice.py tests/integration/test_completed_print_remap.py`; E2E: `queued-slice.spec.ts completed-print-slice.spec.ts completed-print-remap.spec.ts maintenance.spec.ts` |
| Discovery, AI & external egress | `services/api/adapters/ai/**`, `services/api/adapters/sources/**`, `services/api/routes/ai.py`, `services/api/routes/discovery.py`, `services/api/domain/source_attribution.py`, `services/api/domain/conversation_history.py` | L0 L1 L2 | `.venv/Scripts/pytest.exe -q tests/integration/test_external.py tests/integration/test_external_egress.py tests/integration/test_progressive_search.py tests/integration/test_source_attribution_privacy.py tests/integration/test_original_attribution.py tests/integration/test_generated_print_workflow.py`; E2E: `discover.spec.ts assistant-consent.spec.ts generation-review.spec.ts` |
| Migrations, backup & storage ops | `migrations/**`, `services/api/cli.py`, `scripts/backup`, `scripts/restore`, `services/api/domain/portability.py`, `services/api/domain/cleanup_storage.py`, `services/api/domain/interrupted_staging.py`, `services/api/domain/unregistered_assets.py`, `services/api/runtime_diagnostics.py`, `services/api/service_timing.py`, `services/api/routes/operations.py` | L0 L1 L2 | `.venv/Scripts/pytest.exe -q tests/integration/test_backup_limits.py tests/integration/test_backup_cleanup.py tests/integration/test_storage_cleanup.py tests/integration/test_state_maintenance.py tests/integration/test_interrupted_staging.py tests/integration/test_runtime_diagnostics.py tests/integration/test_service_timing.py`; E2E: `service-timing.spec.ts` |
| Web SPA & preview helpers | `apps/web/src/**`, `tests/unit/*.test.mjs` | L0 L1 L2 | `node --experimental-strip-types --test tests/unit/electricity-estimate.test.mjs tests/unit/layer-gap.test.mjs tests/unit/toolpath-feature-ranges.test.mjs`; E2E: `$env:STUDIO_E2E_CHANNEL = 'chrome'; node apps/web/node_modules/playwright/cli.js test --config tests/e2e/playwright.config.ts --project=desktop --project=phone --retries=0 workspace.spec.ts prepare-slice-binding.spec.ts horizontal-centroid.spec.ts` (plus any spec for the changed view) |
| Docs, CI & playbooks | `docs/**`, `.github/**`, `.vocs/playbooks/**`, `README.md` | L0 | `git diff --check origin/develop...HEAD`; `.venv/Scripts/ruff.exe check services tests/integration`; `npm --prefix apps/web run build`; `node apps/web/node_modules/typescript/bin/tsc -p tests/e2e/tsconfig.json` (when `.vocs/playbooks/**` changes, also run the `Web SPA & preview helpers` L1 + L2 commands end to end) |

## How to run L2 (Playwright E2E)

See [`tests/e2e/README.md`](../../tests/e2e/README.md) for full details and egress fences.

- **Targeted run (desktop + emulated Pixel 7):**
  ```powershell
  $env:STUDIO_E2E_CHANNEL = 'chrome'
  node apps/web/node_modules/playwright/cli.js test --config tests/e2e/playwright.config.ts --project=desktop --project=phone --retries=0 <spec-files>
  ```
- **App launch (manual inspection only):** `npm --prefix apps/web run build`, then `$env:STUDIO_SIMULATOR = '1'; .venv/Scripts/python.exe -m services.api.cli serve` at `http://127.0.0.1:8000` (see [`README.md`](../../README.md)).
- **Artifacts:** Playwright stores traces and failure screenshots in `tests/e2e/test-results/` and HTML reports in `tests/e2e/playwright-report/` (both gitignored).

## Opt-in native, hardware & benchmark checks

These are **not** run in default CI and must never be claimed as passing when skipped:

- **Pinned Windows Bambu Studio presets / native slicer:** Set `VOCS_RUN_NATIVE_SLICER=1` (and `STUDIO_REQUIRE_NATIVE=1` when native proof is required). Requires an interactive Windows session where `windows-appcontainer-v1` is available; note `sandbox_unavailable` as `INCONCLUSIVE` if run inside a restricted shell. See [`docs/compatibility/slicer.md`](../../docs/compatibility/slicer.md).
- **Native Playwright flow:** Add `--project=native` (and `STUDIO_E2E_NATIVE_OBJECT_FILTERS=1` / `STUDIO_E2E_NATIVE_WALL_CALIBRATION=1` when testing slicer preview/calibration).
- **Performance benchmarks (O03):** Run serially with no competing load using `scripts/benchmark-fixtures`, `scripts/benchmark-service`, `scripts/benchmark-slicer --native`, and opt-in `viewport-benchmark.spec.ts` (see [`docs/compatibility/benchmarks.md`](../../docs/compatibility/benchmarks.md) and `vverify/benchmark.md`).
- **Physical P2S / Mac mini / live paid providers:** Explicitly blocked until target hardware/credentials are authorized; see [`docs/runbooks/macos.md`](../../docs/runbooks/macos.md), [`docs/runbooks/p2s-verification.md`](../../docs/runbooks/p2s-verification.md), and [`docs/compatibility/providers.md`](../../docs/compatibility/providers.md).

## L3 formal-check candidates

Areas nominated for future `vformal` model-based stateful tests (Python Hypothesis / TypeScript `fast-check`), not yet required until registered in `.vocs/playbooks/formal/`:

1. **Printer preflight, submission, control & maintenance-hold state machine** (`services/api/domain/printer*.py`, `services/api/adapters/printers/**`) — e.g., an approval never executes after state drift, stale revision, or maintenance hold; ambiguous start never auto-retries.
2. **Durable job queue, restart limits, idempotent slice retry & paid-create ambiguity fence** (`services/api/domain/jobs.py`, `services/api/domain/local_slice_retry.py`, `services/api/adapters/ai/generation.py`) — e.g., interrupted jobs never exceed retry cap or publish partial assets; ambiguous paid create reconciles rather than double-charging.
3. **Backup, restore & storage cleanup state gate** (`services/api/domain/portability.py`, `services/api/domain/cleanup_storage.py`, `services/api/state_gate.py`) — e.g., restore/cleanup never runs while a live service or staged upload holds the gate, and corrupted/oversized streams never publish an archive.
