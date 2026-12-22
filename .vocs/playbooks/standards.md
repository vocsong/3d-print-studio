# Standards — Vocs 3D Studio

## Canonical rules files (Standards reviewer reads these)

- [`docs/vocs-3d-studio-implementation-plan.md`](../../docs/vocs-3d-studio-implementation-plan.md) — especially **§0 (Read this first)** and **§23.4 (Release evidence)**.
- [`docs/adr/architecture-decisions.md`](../../docs/adr/architecture-decisions.md) — ADR-001 through ADR-010 (especially ADR-004 pinned verified slicer recipes).
- [`README.md`](../../README.md) and [`.github/workflows/check.yml`](../../.github/workflows/check.yml) — build, lint, contract-sync, and test invariants.
- Domain boundaries & compatibility contracts: [`docs/compatibility/geometry.md`](../../docs/compatibility/geometry.md), [`docs/compatibility/slicer.md`](../../docs/compatibility/slicer.md), [`docs/compatibility/printer.md`](../../docs/compatibility/printer.md), [`docs/compatibility/providers.md`](../../docs/compatibility/providers.md), and [`docs/progress.md`](../../docs/progress.md).

## Specs location

- Default: `docs/specs/<YYYY-MM-DD>-<slug>.md` (one file per feature, committed with the first slice or its own PR).

## Hard "never do" rules

1. **Follow all rules in [`docs/vocs-3d-studio-implementation-plan.md`](../../docs/vocs-3d-studio-implementation-plan.md) §0 (Read this first — implementation rules that take precedence over convenience) and §23.4 (Release evidence) without exception** — read the source sections directly rather than relying on a summary.
2. **Never push directly to `main` or auto-merge into `main`.** `develop` is the integration branch; `main` is reserved for human-approved releases only.
3. **Never trigger real hardware, live paid APIs, or unverified slicer capabilities** during tests or development runs, and never edit [`profiles/slicer-capabilities.json`](../../profiles/slicer-capabilities.json) or advertise new slicer presets/overrides without matching native receipts per ADR-004.
4. **No speculative offline printability checks.** Do not add new mesh/printability advisory passes or micro-checks without an explicit user-approved spec/grill (`vgrill` → `vspec`).
5. **Keep contracts and docs honest:** Any API schema change must regenerate `packages/contracts/openapi.json` and `apps/web/src/generated.ts` cleanly in the same PR.

## High-risk paths (always-hold + blast-radius proof required)

Every PR touching any path below requires a **blast-radius rung** in `vreview` and is **always held for human merge** (see `merge.md`):

| High-risk area | Paths | Required test shapes |
| --- | --- | --- |
| Printer control, AMS & maintenance | `services/api/adapters/printers/**`, `services/api/domain/printer*.py`, `services/api/routes/printer.py` | Integration state-machine tests covering stale binding (`409`), idempotency, ambiguity/no-replay, maintenance holds + simulator E2E |
| Slicer recipes, profiles & publication | `profiles/**`, `services/api/adapters/slicers/**`, `services/api/domain/slice_integration.py`, `services/api/domain/local_slice_retry.py` | Integration tests for hash/variant drift refusal (`409`), atomic publication on fault/cancel, and refusal of unverified inputs + Prepare/History E2E |
| Migrations, backup, restore & storage cleanup | `migrations/**`, `services/api/cli.py`, `scripts/backup`, `scripts/restore`, `services/api/domain/portability.py`, `services/api/domain/cleanup_storage.py`, `services/api/domain/interrupted_staging.py`, `services/api/domain/unregistered_assets.py` | Older-schema restore control, stream integrity / size-limit fault injection, live-service / staged-upload gate refusal |
| Auth, settings & state gate | `services/api/auth.py`, `services/api/settings.py`, `services/api/state_gate.py` | Unauthenticated/cross-workspace isolation (`401`/`404`), loopback/HTTPS origin enforcement, secret redaction, concurrent lock/gate contention |
| Paid AI & external egress | `services/api/adapters/ai/**`, `services/api/adapters/sources/egress.py`, `services/api/routes/ai.py` | Egress block / `.invalid` host control, consent version fence (`409`), budget reservation & ambiguity no-retry, zero live provider calls |
| Rust equivalents of the areas above | `rust/crates/core/**`, `rust/crates/ops/**`, `rust/crates/printer/**`, `rust/crates/providers/**`, `rust/crates/slicer/**` | The same test shapes as the Python area each one replaces |
| CI & playbook governance | `.github/**`, `.vocs/playbooks/**` | `git diff --check origin/develop...HEAD` + GitHub Actions validation on PR; for `.vocs/playbooks/**`, end-to-end execution of one mapped area |
