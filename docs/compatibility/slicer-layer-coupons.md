# Windows layer coupons: observed feature labels

> Written for the Python version, which the Rust app replaced on 2026-12-24. What this says about Bambu Studio still holds. Code and tests that it names are in [the last version that had them](https://github.com/vocsong/3d-print-studio/tree/6bf9e44bf4ef4f3530152ccad66cca2b04f1b775). [The spec](../specs/2026-12-23-rust-desktop-app.md) says what Studio does differently now.

This is **saved-preview evidence**, not a determination of support needs, physical islands, bead footprints, or print quality. No physical printer or vendor GUI was involved. The supported catalog is unchanged.

## Reproduce

On the pinned Windows x64 development installation with both Standard profiles available:

```bash
VOCS_RUN_LAYER_COUPONS=1 .venv/Scripts/python.exe -B -m pytest -q -rs -s -p no:cacheprovider tests/integration/test_slicer_bridge_overhang.py
```

Seventeen offline cases check deterministic geometry-only fixtures and the bounded audit. The explicit flag runs four native combinations through the production `run_slice` path and fresh zero-network AppContainers, with output only in disposable scratch. Without the flag the four native cases skip. With it, a missing or changed pin fails; no other engine is invoked. Receipts report build and profile hashes, approved input and digests of read-back artifacts, preview, settings and G-code, and fixed aggregate statistics, never raw member contents. Archive hashes identify individual runs, not golden bytes.

## Observations on Bambu Studio 02.09.01.70

P2S 0.4 mm, Textured PEI, PLA Basic and PETG HF Standard. Each plate has one closed normal part, unchanged placed bounds and 40 layers at 0.20 mm. All four validated archives used one logical filament on tool `T0`; each reported `support_used=false` and `used_for_support=false`. Both profiles agreed on the exact labels and recorded layers:

| Geometry-only fixture | `Bridge` · layer (Z mm) | `Overhang wall` · layer (Z mm) |
|---|---|---|
| Lintel at Z 6 over a 20 mm clear span | 31 (6.2), 36 (7.2) | 31 (6.2) |
| Cantilever steps at Z 4 and 6, each extending 3 mm | 21 (4.2), 31 (6.2), 36 (7.2) | 21 (4.2), 31 (6.2) |

The bridge control deposits only on its two legs at layer 30. On layer 31, 27 `Bridge` preview segments cross the span and four `Overhang wall` segments lie inside it. At the cantilever's step layers, 11 `Bridge` and six `Overhang wall` segments lie wholly in each new extension. `Floating vertical shell` occurs as its own label, not as evidence for either category. These are not mutually exclusive geometry classifications.

**Prepare and History** use only the saved, hash- and schema-verified v1 preview. The optional feature-layer index is limited to the exact saved build, recipe and two verified Standard profile hashes. It lists contiguous one-based ranges of layers containing deposited paths with the two exact labels. It ignores travel, preserves gaps between ranges, pages long lists, and jumps to a range start without changing filters or estimates. The findings are read-only. A missing label is not support clearance. Old or unqualified identities show the feature index as unavailable without changing ordinary preview or print review eligibility.

## Width and motion stay unqualified

The observation test audits at most 512 KiB of the generated member. It counts only allowlisted opcodes in startup, without using startup to initialize the body analysis, and does not inspect shutdown. For each material the bridge contains 161 `LINE_WIDTH` notes across 224 feature blocks; the cantilever contains 105 across 135. All `Bridge` blocks had width notes, but only two of four `Overhang wall` blocks on either fixture did. Each run emits 40 layer-header height notes and one different, later feature height in bridge layer 36. Width notes are not per-segment bead widths, and the later feature height is not the recorded layer thickness.

Each body uses relative extrusion. The positive-E XY/arc command count agrees with the validated deposition count (2,400 bridge / 1,404 cantilever per material). Every candidate followed an F-only command in the same named feature, but none carried inline `F`. That tally doesn't establish the feed state at deposition.

The stricter text audit links an `F` word only within an uninterrupted run of `G1` commands outside `M622`/`M623` brackets. Other opcodes clear the association; only a new local write restores it. Synthetic checks cover startup exclusion, rapid commands, control resets and bracketed commands. No firmware branch is evaluated.

| Fixture | Linked candidates | Unassociated | Unassociated with `M623` as last barrier |
|---|---:|---:|---:|
| Bridge · PLA | 1,592 | 808 | 88 |
| Bridge · PETG | 1,593 | 807 | 87 |
| Cantilever · PLA | 1,019 | 385 | 101 |
| Cantilever · PETG | 847 | 557 | 96 |

Each body emits one `G21` (metric length), but neither startup nor body explicitly selects a feed-time mode. All body conditional pairs were balanced, each opener followed `M1002`, and none contained a `G0`–`G3`. Those observations do not prove what the guarded vendor commands do. Before showing even nominal deposition feed, verify the emitter's time basis and modal behavior through travel, arcs and control barriers. Actual speed, flow, bead footprints and support requirements are separate. No movement values are added to the v1 preview.
