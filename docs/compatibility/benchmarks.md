# Synthetic geometry, service, slicer, and viewport benchmarks

These Windows development checks for [plan §§6 and 20](../vocs-3d-studio-implementation-plan.md#20-performance-and-resource-targets) measure geometry import/GLB preparation, loopback metadata under worker load, the pinned single-material native adapter, and orbit-triggered WebGL submissions. They do not establish target Mac performance, displayed FPS, or physical-printer performance.

## Reproduce

From the repository root, using the already-installed, locked `.venv`:

```powershell
.\.venv\Scripts\python.exe -B scripts/benchmark-fixtures --output tests/fixtures/benchmarks/local-run.json
```

On macOS, use `./.venv/bin/python -B scripts/benchmark-fixtures --output tests/fixtures/benchmarks/local-run.json`. The JSON path must be new; omit `--output` for the console table alone, or choose `--warm-runs 1..10` (default 3). Run without other heavy tests for comparisons. The command uses no actual model or owner state, network, browser, GPU API, slicer, or printer. It generates fixtures and stages the results in a fresh temporary directory, then removes it. Leave at least 1 GiB free on the temporary volume for the default run (includes the worker's disk preflight headroom).

[Fixture manifest](../../tests/fixtures/benchmarks/fixtures.json) · [Recorded Windows JSON](../../tests/fixtures/benchmarks/windows-amd64.json) · [Licence inventory](../licences.md#fixture-and-content-provenance)

## Windows dev result

Geometry and loopback service were measured serially after check-in 23 verification, with all 297 runnable inputs matched before and after. Those inputs are unchanged in check-in 24. The browser benchmark was refreshed separately against the exact verified CI24 SPA (299 runnable inputs). The pinned native adapter's earlier timing stays tied to its 16 separately matched inputs.

Run recorded **2026-11-29 04:16–04:17 UTC**: Windows build `10.0.26200` AMD64, Intel (20 physical / 28 logical cores), 63.8 GiB RAM, repo `.venv` CPython 3.13.5 with NumPy 2.4.2, defusedxml 0.7.1 and psutil 7.2.2. The JSON records full samples, test inputs and relevant source SHA-256 hashes.

| Fixture | Objects | Placed triangles | Scene size (X × Y × Z mm) | Input / GLBs (MiB) | Worker wall (s) | Import first / warm median (s) | GLB build warm median (s) | Phase peak (MiB) |
| --- | ---: | ---: | --- | ---: | ---: | ---: | ---: | ---: |
| Small | 1 | 12 | 20 × 20 × 20 | 0.002 / 0.002 | 0.218 | 0.0151 / 0.0124 | 0.0007 | 103.7 |
| Medium | 2 | 13,824 | 112 × 60 × 28 | 0.77 / 0.95 | 0.435 | 0.1346 / 0.1273 | 0.0060 | 111.7 |
| Large | 4 | 388,800 | 180 × 172 × 52 | 23.45 / 26.70 | 3.838 | 3.4285 / 3.4237 | 0.1372 | 407.3 |

- **Fixtures:** Original indexed cuboids, one plate per fixture, `12 × subdivisions²` triangles per object. Uncompressed core 3MF with fixed ZIP metadata, millimetre dimensions, translated build items and no vendor parts. No RNG, textures or painting; the large fixture stresses dense parsing/geometry, not all real-world model complexity. The generated geometry data is `CC0-1.0`.
- **Worker wall:** One serial run through the unmodified production `compute` supervisor and `services.workers.runner`: subprocess startup, imports, poll intervals and result envelope included. No HTTP or SQLite job-queue latency. It is a fresh child, **not** a cold filesystem-cache test.
- **Phase timings:** Separate process per fixture; the same import is run once after loading libraries, then three more times with new output paths. Import includes file read, parse/validation, ordered STL and GLB staging. GLB time is a **subset** of import time (`Artifacts.preview`, summed across objects, includes staging writes/hash); don't add the columns. The production and instrumented runs matched scene counts, bounds, and staged STL/GLB IDs; input hashes were unchanged. Checks also validated watertight geometry and one non-indexed GLB triangle for each input triangle. Independent samples can run faster or slower; the large warm runs ranged 3.415–3.457 s.
- **Memory:** Windows process peak working set in the instrumented child across all phase runs, including loaded libraries but excluding the generator and parent. This is not the production supervisor's polled process-tree RSS, a browser allocation, or a minimum RAM requirement.

## Authenticated loopback service

Run separately from other benchmarks or tests, with the locked environment and a new output path:

```powershell
.\.venv\Scripts\python.exe -IB scripts/benchmark-service --output tests/fixtures/benchmarks/local-service.json
```

On macOS use `./.venv/bin/python` instead. The benchmark creates a fresh loopback-only Uvicorn service with SQLite, memory-only credentials and one simulator. It first imports the small fixture, skips three warm-up sweeps, then samples four authenticated GET routes at idle and during the 388,800-triangle import. A running-state sample requires the same live geometry interpreter and the same job attempt on both sides of the sweep. The import must publish a validated project and at least two new fresh simulator observations must be visible in that window; otherwise the report says `not enough overlap` (exit 2).

[Windows 11 AMD64 report](../../tests/fixtures/benchmarks/windows-service.json) records source and fixture hashes, counts, nearest-rank p50/p95 and observation timestamps. It times a single client's round trip through full HTTP body receipt. It excludes JSON decoding, startup/login, multipart upload, browser/GPU work, TLS, real hardware and providers. The one-client results describe the pinned development fixture, not a load SLA or a Mac mini measurement. A `queued` sample count of zero means no sampling sweep was bracketed as queued, not that the queue was bypassed.

The 2026-11-29 04:16 UTC run collected 30 idle and 28 verified-running samples per route. The highest running-route p95 was **20.868 ms** for `GET /api/v1/projects`, below the 500 ms metadata reference for these requests. The last probe was 4.224 s after HTTP acceptance; readback validated the published scene. Eight new simulator observations arrived during a 3.493 s bracketed worker span (largest gap between sampled updates 450 ms). This run used the recent project list, not Library searches. It did not exercise a full edit-preview history, coincide with an hourly retention sweep, or enable production file logging.

### History poll with 100 large saved drafts

A separate Windows loopback check seeded 105 completed local edit receipts in disposable SQLite. Each saved scene had one synthetic object with 30,000 logical-filament annotations (919,807 bytes of scene JSON). It used placeholder assets: no geometry, slice, or print job ran. The scope was one authenticated sequential HTTP client with uncompressed responses, 3 warm-up reads and 30 timed reads per row. Timing ends after the full body arrives, before client JSON decoding.

| Read | Body bytes | p50 | p95 |
| --- | ---: | ---: | ---: |
| Previous History poll, `GET /api/v1/jobs` | 92,041,801 | 971.083 ms | 1,202.702 ms |
| Current History poll, `GET /api/v1/jobs?view=history` | 38,301 | 108.400 ms | 143.261 ms |
| Exact older edit, `GET /api/v1/jobs/{id}` after the change | 920,417 | 16.027 ms | 32.838 ms |

Both list shapes preserved the latest 100. The compact query returns status and action links, not the edit scenes or slice details; a mixed-kind and second-workspace check verified one scoped `SELECT`. The full list contract remains available for existing clients. Exact detail still contains the saved result, even when it has aged out of the list. Private receipts and the fixture script are in `%TEMP%/studio-history-poll.CHD7Ck` (`history-poll.json`, `history-poll-compact.json`, `probe.py`). This is an idle synthetic stress case, not a realistic usage distribution, concurrent load test, browser measurement, or Mac acceptance.

## Pinned Windows native slicer

Run separately from other heavy tasks, using the already-installed build and a new output path:

```powershell
.\.venv\Scripts\python.exe -IB scripts/benchmark-slicer --native --output tests/fixtures/benchmarks/local-slicer.json
```

The [Windows slicer report](../../tests/fixtures/benchmarks/windows-slicer.json) records four serial calls to the production adapter for Bambu Studio `02.09.01.70` at 19:54 UTC with fresh processes and zero-network AppContainers. All used the [same geometry-only 20 mm cube](../../tests/fixtures/slicer-parity-geometry.3mf): one plate, 12 triangles, P2S 0.4 mm Textured PEI. Each timed result passed production validation, including readback of the archive and preview hashes. The command stages and discards files in a temporary directory; the report contains no archives, G-code, logs, or private paths.

| Material preset | First (s) | Subsequent (s) | Verified preview per sample |
| --- | ---: | ---: | --- |
| PLA Basic | 0.919 | 0.898 | 100 layers, 7,842 segments |
| PETG HF | 0.926 | 0.913 | 100 layers, 14,556 segments |

These are adapter wall times including validation, preview generation and native process launch. They exclude HTTP, queue and worker supervisor, readback after timing and outer fixture setup/cleanup. Run order was PLA, PETG, PLA, PETG; first and subsequent are not controlled cache states. Two samples per profile describe this fixture, not throughput or a performance threshold. No separate phase times, peak slice memory, cancellation, GUI parity, Mac service or printer behavior were measured.

## Interactive viewport (software rendering)

The [opt-in browser benchmark](../../tests/e2e/README.viewport-benchmark.md) imports the same medium fixture in Studio, checks both actual GLBs, and counts callbacks that submit all 13,824 triangles during a controlled orbit. The [Windows report](../../tests/fixtures/benchmarks/windows-viewport.json) records 51.50 full-scene submissions/s on desktop and 73.50 in Pixel 7 emulation in the 04:39 UTC serial run, after the complete CI24 browser check. The fixture and both GLB hashes still match the earlier run. Headless Chrome with SwiftShader cannot establish the 30 **displayed** fps target, a hardware GPU result, or real phone performance.

## Limits and acceptance gaps

The Windows run exercised two negative paths: a 250,001-triangle STL returned `GEOMETRY_INVALID` with a triangle-limit message, and the production supervisor stopped at its second cancellation checkpoint on the large input (0.232 s from invocation, no worker result). This is not an HTTP cancel/recovery SLA. The 250 MiB HTTP upload ceiling is **not** an import guarantee: the worker accepts up to 64 MiB input here (48 MiB per 3MF member, 112 MiB expanded, other archive guards apply), 128 objects, 250,000 triangles per object and 500,000 placed triangles. The parent defaults to 200 s and 3 GiB polled process-tree RSS. Other format/staging restrictions are in the [geometry contract](geometry.md#formats-and-limits).

| Follow-up | Status / smallest useful next check |
| --- | --- |
| Intended Mac mini and service account | **Unknown.** Record the hardware/OS and rerun the same hashes in the intended logged-in session, including cancellation. Keep one heavy worker and existing ceilings until broader boundary and load evidence is available. |
| Native slicer and toolpath preview | **Windows single-material adapter wall time measured.** The individual native/preview phases, peak memory, cancellation and intended Mac remain unmeasured. After qualifying the target engine, measure those boundaries under the service account on a supported scene. The 388,800-triangle geometry load exceeds the current native adapter's 250,000-triangle cap. |
| Browser and display GPU | **Software submission rates measured; physical presentation not measured.** Record presented frames and interaction on a documented hardware browser and real phone. Preserve printable geometry and face identity when tuning preview detail. These benchmarks do not justify a GPU purchase. |
| HTTP metadata latency and printer observation under load | **Measured on Windows loopback with the simulator.** Rerun under the intended Mac service account before drawing target conclusions, then separately check passive P2S observation cadence. |
