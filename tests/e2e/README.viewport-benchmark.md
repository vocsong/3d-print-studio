# O03 / §20: Studio viewport orbit benchmark

This opt-in development check measures warm **WebGL submissions**, not displayed FPS, in the actual Studio workspace. It uses the `medium` case from [the shared fixture recipe](../fixtures/benchmarks/fixtures.json): two subdivided cuboids on one plate (112 × 60 × 28 mm overall, 13,824 triangles). The normal browser import and geometry worker publish the two full GLB previews (996,948 bytes total in the recorded run). No model, server response, or viewport renderer is substituted.

## Run in isolation

From the repository root in a fresh PowerShell session with the maintained harness dependencies and Chrome already present. Wait for other heavy tests to finish, then run only this spec:

```powershell
$out = Join-Path ([IO.Path]::GetTempPath()) ('studio-viewport-bench-' + [Guid]::NewGuid().ToString('N'))
$env:STUDIO_E2E_VIEWPORT_BENCHMARK = '1'
$env:STUDIO_E2E_CHANNEL = 'chrome'
$env:STUDIO_BAMBU_BIN = Join-Path $out 'no-bambu.exe'
$env:STUDIO_ORCA_BIN = Join-Path $out 'no-orca.exe'
node .\apps\web\node_modules\typescript\bin\tsc -p .\tests\e2e\tsconfig.json
node .\apps\web\node_modules\playwright\cli.js test --config .\tests\e2e\playwright.config.ts --project=desktop --project=phone --workers=1 --reporter=list --output "$out" 'viewport-benchmark\.spec\.ts$'
```

Expect **two passing cases, zero native tests**. Use the `viewport.json` from each case under `$out` only when the run passes, including fixture teardown. The Windows snapshot below combines their shared fields and records fixture, GLB and relevant source hashes. Neither the reports nor the benchmark fixture generator use private models or real printer credentials.

The [maintained browser harness](README.md) supplies a fresh browser context and fresh loopback Studio state in development mode, blocks non-Studio browser requests, and denies Python sockets and name lookups outside numeric loopback. As a backstop, the spec points Chrome's non-loopback HTTP(S) proxy at `127.0.0.1:1`. It requires the reported renderer to be SwiftShader. Each case registers exactly one simulator. The command above points slicer paths at nonexistent files; no slice is requested and no physical printer is accessed.

## What the clock counts

- Wait for both actual workspace GLB responses, validate their triangle counts, and wait for a full-scene draw after **Fit objects**. Hold a trusted mouse or emulated single-touch contact on the canvas. Move it continuously along a fixed two-axis path using in-page synthetic `pointermove` events (8 ms requested timer) through the real orbit controls. This avoids pacing by host-side Playwright round trips; it's not a measurement of native input latency.
- Discard one second of moving warm-up, then count over a fixed four-second `performance.now()` window. Only a `requestAnimationFrame` callback **scheduled by a measured orbit move** that submits both non-indexed 6,912-triangle model draws counts, at most once per rAF timestamp. Idle rAF ticks, grid-only draws and incomplete scenes don't count. A lost context, an incomplete measured orbit callback or a second without any full-scene submission makes the sample invalid.
- Divide the count by four; report nearest-rank p50/p95 inter-submission gaps measured at callback return. Compare descriptively with 30 fps (33.33 ms/frame), not as a pass/fail threshold. The probe does not wait for GL completion or compositor presentation. Import, transfer, parse, screenshots and traces are outside the measured work.

## Recorded Windows development run

[Sanitized JSON](../fixtures/benchmarks/windows-viewport.json) · 2026-11-29 02:22 UTC · Windows 11 Pro `10.0.26200` x64, Intel i7-14700K; headless Chrome `158.0.8127.37`, Playwright `1.58.2`; WebGL2 via ANGLE/Vulkan **SwiftShader software rendering**, not a real GPU benchmark.

| Case | Browser viewport (CSS px) | Canvas buffer (px) | Full-scene submissions in 4 s | Submissions/s vs. 30 | p95 gap |
| --- | ---: | ---: | ---: | ---: | ---: |
| Desktop | 1440 × 900 | 684 × 655 | 198 | 49.50 (+19.50) | 24.4 ms |
| Pixel 7 emulation on the same Windows host | 412 × 839 | 487 × 479 | 286 | 71.50 (+41.50) | 17.3 ms |

Both submission rates were above the numeric 30 fps reference in this one run. The different canvas workloads and headless scheduling mean this isn't a phone-versus-desktop performance comparison. It does not establish physical display FPS, hardware GPU performance, or whether the §20 target is met on the intended Mac mini or any real phone.
