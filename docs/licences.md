# Licences

What Studio is made with, and under which conditions. This isn't legal advice. Studio's own code has no licence yet. The owner has to choose one before giving Studio to anybody else.

## What Studio is made with

Source: `cargo metadata --locked` for [`rust/Cargo.lock`](../rust/Cargo.lock), inspected on **2026-12-24** for Windows x64 and Apple Silicon. This reads declared metadata only and includes test and build dependencies.

| Direct dependency | Declared licence |
| --- | --- |
| `eframe@0.38.1`, `egui_system_font_provider@0.38.1`, `egui_kittest@0.38.1` (dev) | `MIT OR Apache-2.0` |
| `rfd@0.18`, the system's "open file" window | MIT |
| `glam@0.34`, the maths for the 3D view | `MIT OR Apache-2.0` |
| `keyring@4`, `md-5@0.11`, `memory-stats@1`, `serde_json@1`, `sha2@0.11`, `tempfile@3` | `MIT OR Apache-2.0` |
| `base64@0.22`, `crc32fast@1`, `flate2@1`, `image@0.25` (JPEG and PNG only), `roxmltree@0.21`, `serde@1` | `MIT OR Apache-2.0` |
| `clipper2-rust@2.0`, the outlines of level cuts | BSL-1.0 |
| `robust@1.2`, exact geometry; `num-bigint@0.5` (dev) | `MIT OR Apache-2.0` |
| `rustls@0.23` with `aws-lc-rs@1`, encrypted connections to a printer and to services on the web | `Apache-2.0 OR ISC OR MIT`; `ISC AND (Apache-2.0 OR ISC)`. The code that `aws-lc-sys` compiles also carries MIT and BSD-3-Clause notices, which must be included when sharing a build. |
| `httparse@1`, which reads the head of an answer from the web | `MIT OR Apache-2.0` |
| `webpki-roots@1`, the authorities whose certificates count on the web | CDLA-Permissive-2.0, whose text must be included when sharing a build |
| `rusqlite@0.44`, which compiles SQLite into the app | MIT; SQLite is public domain |
| `cadrum@0.9.3`, copied into [`rust/vendor/cadrum`](../rust/vendor/cadrum/STUDIO.md) with changes | MIT; its `LICENSE` is kept |
| OCCT 8.0.2, downloaded by `cadrum` at build time and linked statically | LGPL-2.1 with the OCCT exception. Both texts are in `Notices.txt`, with a link to its source and to Studio's, so anyone can link Studio with their own OCCT. |
| Manifold 3.4.1, copied into [`rust/vendor/manifold`](../rust/vendor/manifold/STUDIO.md) and compiled into the app | Apache-2.0; its `LICENSE` is kept. Some files carry MIT, zlib, Sun or public-domain notices, which must be included when sharing a build. |
| `cxx@1`, which connects both of the above to Rust | `MIT OR Apache-2.0` |
| `winresource@0.1` (build), which gives the program for Windows its icon | MIT |
| `windows@0.62`, `windows-sys@0.61`, `rustix@1`, which call what the systems offer | `MIT OR Apache-2.0` |
| `objc2@0.6`, `block2@0.6`, `objc2-app-kit@0.3`, `objc2-foundation@0.3`, `objc2-user-notifications@0.3`, the same for a Mac | MIT |

All 318 packages from crates.io offer a permissive licence. `epaint_default_fonts` also carries `OFL-1.1` and `Ubuntu-font-1.0` for its bundled fonts, and some packages carry `Unicode-3.0`, so their notices have to go along. `self_cell` is `Apache-2.0 OR GPL-2.0-only`; use it under Apache-2.0. `ring` and a few other packages are only used by `cadrum`'s build script to download OCCT.

`cargo run -p studio-packaging` writes `Notices.txt`, which comes with every setup program and disk image. It has the licence texts of OCCT, Manifold, `cadrum` and every package whose code gets into the program for that system. If a package has no text and no licence that's the same for everybody, it fails.

## Engines, protocol references and services

| Item | How Studio uses it / review boundary |
| --- | --- |
| Bambu Studio `02.09.01.70` Windows x64 | Operator-installed binary/DLL and local vendor preset tree; [pinned adapter](compatibility/slicer.md) has no network capability. [Upstream source licence](https://github.com/bambulab/BambuStudio/blob/master/LICENSE) is GNU AGPL v3; optional networking components have separate terms. [`profiles/slicer-capabilities.json`](../profiles/slicer-capabilities.json) is an allowlist of identifiers and fingerprints, not a distribution of the installed preset tree. Review executable, profiles, bundled components, marks and any proposed combination. |
| OrcaSlicer | Not enabled or bundled. [Upstream source](https://github.com/OrcaSlicer/OrcaSlicer) is GNU AGPL v3 (plan §24.4); qualify a specific build and its packaged notices before use/distribution. An external process boundary does not decide copyleft or source obligations. |
| Bambuddy and ha-bambulab | [Printer compatibility](compatibility/printer.md) names the Bambuddy observation reference; the plan lists ha-bambulab as a candidate. Neither is a project dependency or imported implementation. Verify exact revision, licence and rights before copying code, fixtures or camera components. |
| Model catalogues, Brave, conversational API and Meshy | Service terms, account scope, API permissions and content/output rights are separate from software licences. [Compatibility](compatibility/providers.md) documents the specific routes. No redistribution, scraping, marketplace, account resale or generated-output rights are inferred. |

## Fixture and content provenance

| Material | Origin / licence scope |
| --- | --- |
| Two-box colour reference starter | [`colour-reference-geometry.3mf`](../rust/reference/inputs/colour-reference-geometry.3mf) comes solely from original numerical cuboids in [`scripts/probe-slicer-colour`](https://github.com/vocsong/3d-print-studio/blob/6bf9e44bf4ef4f3530152ccad66cca2b04f1b775/scripts/probe-slicer-colour). The [probe record](compatibility/slicer-colour.md) records its recipe and SHA-256. It contains no vendor preset, GUI export, owner asset, or slicer output. |
| Single-cube slicer parity starter | [`slicer-parity-geometry.3mf`](../rust/reference/inputs/slicer-parity-geometry.3mf) uses the original `CC0-1.0` small benchmark cube translated to `[118, 118, 0]` by [`scripts/benchmark-slicer`](https://github.com/vocsong/3d-print-studio/blob/6bf9e44bf4ef4f3530152ccad66cca2b04f1b775/scripts/benchmark-slicer). Its digest is in [the native benchmark report](https://github.com/vocsong/3d-print-studio/blob/6bf9e44bf4ef4f3530152ccad66cca2b04f1b775/tests/fixtures/benchmarks/windows-slicer.json). It contains no vendor data or G-code. |
| Nested 3MF part assignment | [`part-assignment.3mf`](../rust/reference/inputs/part-assignment.3mf) is an original 18 × 12 × 6 mm cuboid with 12 triangles. The same leaf appears twice in a nested assembly, with the second occurrence rotated 90° and offset 42 mm. Three builds repeat it across two plates; the stored ZIP contains Core geometry, two synthetic PLA colours, package relationships and layout-only XML. SHA-256 `1c526bba65479cd7072072738bbf4ce2aadc6b585b1a49d71cd509290164c0f9`. No vendor archive, printer settings, G-code or owner model. |
| STEP cylinder for B-rep bounds and cap area | [`solid-bounds-cylinder.step`](../rust/reference/inputs/solid-bounds-cylinder.step) is an original synthetic radius-20 mm, height-35 mm cylinder based at `(4, −3, 8)`, exported from the pinned CadQuery/OCCT primitive. Only generated header timestamp and product labels were normalized. SHA-256 `61e3568f452a9c41c6d03719c8f7e8526b7a97d0bc13c587e1c1300400e47f4d`. No external design, vendor archive, printer instruction, or owner asset. |
| Sampled model-section separation STLs | [`section-separation-raised.stl`](../rust/reference/inputs/section-separation-raised.stl) and [`section-separation-grounded.stl`](../rust/reference/inputs/section-separation-grounded.stl) are original 36-triangle numeric arches, extruded 12 mm along Y. Two 5 mm legs start at Z0 and Z3.5 (or both at Z0), with a full-width lintel from Z6.5 to Z8. Both have bounds `(120,122,0)`–`(143,134,8)` mm. SHA-256 (ASCII, LF): raised `dcdc81f859e8347015edee46e3fad5d81205b72b72399c550c87835c6b9e707b`; grounded `73f5111a283adc33682dae3ae117e7f22aaa0d51f3f99fc8211ca3c7107b042c`. No external design, vendor archive, printer instruction or owner asset. |
| Horizontal face sample STLs | [`horizontal-face-flat.stl`](../rust/reference/inputs/horizontal-face-flat.stl), [`horizontal-face-foot.stl`](../rust/reference/inputs/horizontal-face-foot.stl) and [`horizontal-face-open.stl`](../rust/reference/inputs/horizontal-face-open.stl) are original synthetic `CC0-1.0` binary STL controls (`(0,0,0)`–`(8,3,12)` mm; 28, 28 and 27 triangles). SHA-256: flat `894adb16c7477e9afc49e9060093ef2cbf5c7b99893bbd42e04312ff25716b03`; foot `9db974d2562130c58cd464b846d149479a5e8f21c880498d5c93b5f16eb3d656`; open `89b318fa6f1c4681cf655da7abcb3ded8984888617d579aea7e1df448c46197e`. No external design, vendor archive, printer instruction or owner asset. |
| Sound and damaged B-rep cubes | The five `*.brep.bin` files in [`rust/crates/cad/tests/fixtures`](../rust/crates/cad/tests/fixtures) are original synthetic 20 mm cubes, one sound and four deliberately damaged, written by [`make_fixtures.py`](https://github.com/vocsong/3d-print-studio/blob/6bf9e44bf4ef4f3530152ccad66cca2b04f1b775/rust/crates/cad/tests/fixtures/make_fixtures.py) with the pinned CadQuery/OCCT. No external design, vendor archive, printer instruction or owner asset. |
| Reference models for the Rust app | The files in [`rust/reference/inputs`](../rust/reference/inputs) are original synthetic cubes, faceted balls and deliberately broken files, written by [`make_inputs.py`](https://github.com/vocsong/3d-print-studio/blob/6bf9e44bf4ef4f3530152ccad66cca2b04f1b775/rust/reference/make_inputs.py) with the Python standard library, and by [`make_step_inputs.py`](https://github.com/vocsong/3d-print-studio/blob/6bf9e44bf4ef4f3530152ccad66cca2b04f1b775/rust/reference/make_step_inputs.py) with the pinned CadQuery/OCCT. No external design, vendor archive, printer instruction or owner asset. |
| Owner imports and generated content | Private and provenance-tracked per file, including nullable declared licence, evidence, source and file hash. A bookmark, preview, successful download or access to an account doesn't establish a right to publish. Do not commit these assets as fixtures. |

Before adding a model from elsewhere, write down who made it, its exact licence, where that's written, what was changed, and its SHA-256. Never add a user's own models.
