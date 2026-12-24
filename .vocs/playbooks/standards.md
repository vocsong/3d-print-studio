# Standards: Vocs 3D Studio

## What a reviewer reads first

- [The spec](../../docs/specs/2026-12-23-rust-desktop-app.md): what Studio does, and what it does on purpose differently from other programs.
- [The plan](../../docs/vocs-3d-studio-implementation-plan.md), only **§0 (Read this first)** and **§23.4 (Release evidence)**. The rest describes the earlier Python version.
- [The decisions](../../docs/adr/architecture-decisions.md), above all ADR-004 (slicers), ADR-005 to ADR-007 (printers, keys, and what happens after a crash), ADR-011 and ADR-012.
- [`README.md`](../../README.md), [`check.yml`](../../.github/workflows/check.yml) and [`package.yml`](../../.github/workflows/package.yml).
- What's known about [file formats](../../docs/compatibility/geometry.md), [Bambu Studio](../../docs/compatibility/slicer.md), [the P2S](../../docs/compatibility/printer.md) and [the services](../../docs/compatibility/providers.md).

## Where specs go

`docs/specs/<YYYY-MM-DD>-<slug>.md`, one for each feature, in the first pull request for it or in one of its own.

## Never

1. **Break a rule of the plan's §0 or §23.4.** Read them there instead of relying on a summary.
2. **Push to `main`, or merge into it without a person.** `develop` is where everything comes together. `main` only gets releases that the owner approved.
3. **Reach a real printer or a paid service** in a test or while developing. Never edit [`profiles/slicer-capabilities.json`](../../profiles/slicer-capabilities.json) or offer new slicer settings without having sliced with them and looked at the result, as ADR-004 says.
4. **Add another check for whether something can be printed** without a spec that the owner approved.
5. **Commit a user's own models, files that Bambu Studio wrote, or anything private.** The repository is public.

## Paths where mistakes are expensive

A change to one of these needs a look at everything that depends on it, and waits for a person to merge it (see [`merge.md`](merge.md)).

| What | Paths | What its tests have to show |
| --- | --- | --- |
| Orders to printers | `rust/crates/printer/**` | Old news, a second order, an answer that got lost, and a crash in between. An order that may have arrived is never sent again |
| Slicing | `profiles/**`, `rust/crates/slicer/**` | Another program or changed settings are refused. The program is cut off from everything. A file that fails or is cancelled is never saved |
| The library on the drive | `rust/crates/core/**`, `rust/crates/ops/**` | A library from an older Studio, damage, a full drive, and an end at every step |
| Services and money | `rust/crates/providers/**` | Nothing is sent without consent. A key only goes where it belongs. An order that costs something is sent once |
| Installing | `rust/packaging/**` | **Package Studio** passes on both systems |
| Checks and rules | `.github/**`, `.vocs/playbooks/**` | `git diff --check origin/develop...HEAD`, and the checks on the pull request |
