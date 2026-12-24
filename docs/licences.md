# Software and fixture licence inventory

This is a development inventory, **not** clearance to ship, relicense, or redistribute Studio, dependencies, native engines, profiles, model files, or service outputs. It records metadata, not the complete obligations of a built artifact. The current Studio manifests don't declare a public licence for Studio itself. See [ADR-010](adr/architecture-decisions.md#adr-010--defer-distribution-and-hosted-operation).

## Metadata baseline

Inspected on **2026-11-27 UTC** in the Windows AMD64 development checkout: repo `.venv` CPython `3.13.5`, SQLite `3.49.1`, Node.js `22.23.5`, npm `10.9.9`. No network lookup, install or update was needed. Python: compared installed `importlib.metadata` versions with [`uv.lock`](../uv.lock); all 71 locked third-party packages were present and matched, plus `pip` and `uv` tooling. Licence evidence was `License-Expression` where present, otherwise `License`, classifiers and installed licence files (legacy labels are normalized below). Web: compared `node_modules/**/package.json` with [`package-lock.json`](../apps/web/package-lock.json); all 112 installed lock entries matched the version and licence fields, with 51 uninstalled platform-optional entries recorded by the lock only. Reading metadata is not a runtime test of every package.

### Python direct dependencies

Source: [`pyproject.toml`](../pyproject.toml), pinned versions confirmed in the installed `.venv`.

| Package | Observed version | Licence evidence / extent |
| --- | --- | --- |
| CadQuery | 2.8.0 | Apache-2.0 for CadQuery; see OCP and OCCT below. |
| defusedxml | 0.7.1 | PSF-2.0 (installed `LICENSE`). |
| FastAPI | 0.135.1 | MIT. |
| Manifold3D | 3.4.1 | Apache-2.0 (installed `licenses/LICENSE`). |
| NetworkX | 3.6.1 | BSD-3-Clause. |
| NumPy | 2.4.2 | Wheel expression: `BSD-3-Clause AND 0BSD AND MIT AND Zlib AND CC0-1.0`; inspect bundled library notices separately. |
| Paho MQTT | 2.1.0 | `EPL-2.0 OR BSD-3-Clause`. |
| Pillow | 12.1.1 | MIT-CMU; wheel codec/native notices need separate review. |
| psutil | 7.2.2 | BSD-3-Clause. |
| Pydantic | 2.14.4 | MIT; `pydantic_core` is also MIT. |
| python-multipart | 0.0.22 | Apache-2.0. |
| SciPy | 1.17.1 | BSD-3-Clause upstream; Windows wheel contains OpenBLAS and its notices also cover LAPACK and GCC runtimes, including `GPL-3.0-or-later WITH GCC-exception-3.1` where applicable. |
| Trimesh | 4.11.3 | MIT. |
| tzdata | 2026.6 | Wheel reports Apache-2.0; retain applicable upstream data notices when packaging. |
| Uvicorn | 0.41.0 | BSD-3-Clause. |
| HTTPX (dev) | 0.28.1 | BSD-3-Clause. |
| pytest (dev) | 9.0.2 | MIT. |
| Ruff (dev) | 0.15.22 | MIT; keep binary build notices if distributing it. |

### Python transitive dependencies and host tooling

| Observed licence / evidence | Installed third-party packages (versions in `uv.lock`, except tooling as noted) |
| --- | --- |
| Apache-2.0 | `aiosignal`, `cadquery-ocp`, `cadquery-ocp-proxy`, `frozenlist`, `msgpack`, `multidict`, `multimethod`, `propcache`, `trame`, `trame-common`, `trame-components`, `trame-server`, `yarl` |
| Apache-2.0 AND MIT | `aiohttp` (vendored llhttp MIT notice) |
| Apache-2.0 OR BSD-2-Clause | `packaging` |
| BSD-2-Clause | `Pygments` |
| BSD-2-Clause AND Apache-2.0 WITH LLVM-exception | `llvmlite` |
| BSD-3-Clause / modified BSD | `click`, `colorama`, `contourpy`, `cycler`, `httpcore`, `idna`, `kiwisolver`, `numba`, `python-dateutil`, `starlette`, `trame-vtk`, `vtk`, `wslink` (retain bundled notices where present) |
| MIT | `annotated-doc`, `annotated-types`, `anyio`, `attrs`, `ezdxf`, `fonttools`, `h11`, `iniconfig`, `more-itertools`, `nlopt`, `pluggy`, `pydantic_core`, `pyparsing`, `PyYAML`, `runtype`, `trame-client`, `trame-vuetify`, `typing-inspection` |
| LGPL-3.0-or-later (top-level metadata only) | `casadi`; inspect its Windows wheel's `casadi/include/licenses/` and actual bundled plugins individually. The notices include other licences and a legacy METIS notice with use restrictions. Do not infer which plugins can ship from the top-level metadata. |
| MPL-2.0 | `certifi` |
| PSF-2.0 | `aiohappyeyeballs`, `typing_extensions` |
| Matplotlib licence, PSF-derived | `matplotlib`; includes separately licensed fonts and third-party material. |
| Tooling in `.venv`, not in project lock | `pip==25.1.1` (MIT), `uv==0.13.10` (`MIT OR Apache-2.0`) |

`cadquery-ocp`/`cadquery-ocp-proxy` report Apache-2.0 for package/wrapper code. [Upstream OCCT](https://dev.opencascade.org/resources/licensing) uses LGPL-2.1 with the OCCT exception; verify the actual platform payload and corresponding notices independently of the wrapper. Likewise inspect wheel-level `LICENSE`, `NOTICE` and native component texts for VTK, NumPy/OpenBLAS, SciPy, Pillow, llvmlite and other native wheels. CPython is a host runtime (PSF licence and bundled notices); the SQLite core used through `sqlite3` is public domain. Node.js is a host/build runtime (MIT core and bundled notices). None of those descriptions covers every part of a redistributed interpreter.

### Web dependencies

Source: [`package.json`](../apps/web/package.json), [`package-lock.json`](../apps/web/package-lock.json), installed npm manifests and cited notices. Versions for transitive/optional entries are indexed by lock path, including nested copies.

| Direct dependencies | Observed licence |
| --- | --- |
| `@tanstack/react-query@5.90.21`, `react@19.2.4`, `react-dom@19.2.4`, `three@0.183.1` | MIT; Three.js includes the GLTFLoader and other addon files used here. |
| `lucide-react@0.562.0` | ISC; installed `LICENSE` also includes MIT for portions derived from Feather. |
| `@playwright/test@1.58.2`, `typescript@5.9.3` (dev) | Apache-2.0; downloaded browser builds are separate artifacts and are not classified by Playwright's npm field. |
| `@types/node@22.19.11`, `@types/react@19.2.14`, `@types/react-dom@19.2.3`, `@types/three@0.183.1`, `@vitejs/plugin-react@5.1.4`, `openapi-typescript@7.13.0`, `vite@7.3.1` (dev) | MIT for each top-level package. Vite's installed `LICENSE.md` includes bundled BSD-2-Clause, CC0-1.0, ISC and MIT notices. |

Installed transitive packages other than MIT: Apache-2.0 (`@dimforge/rapier3d-compat`, `baseline-browser-mapping`, `playwright`, `playwright-core`, `yaml-ast-parser`); BSD-3-Clause (`@webgpu/types`, `source-map-js`); CC-BY-4.0 (`caniuse-lite` browser data); ISC (`electron-to-chromium`, `lru-cache`, `minimatch`, `picocolors`, `semver`, `yallist`, `yargs-parser`); `Python-2.0` (the exact manifest label for `argparse`); and `MIT OR CC0-1.0` (`type-fest`). The remaining installed transitive entries are labelled MIT in the lock. The 51 optional, uninstalled entries (`@esbuild/*`, `@rollup/rollup-*`, and both `fsevents` versions on this host) are lock-labelled MIT; Macintosh/Linux platform binaries and third-party components must be checked from actual artifacts. Build-only presence does not by itself establish which code reaches a browser bundle.

### Rust desktop app dependencies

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

All 317 packages from crates.io offer a permissive licence. `epaint_default_fonts` also carries `OFL-1.1` and `Ubuntu-font-1.0` for its bundled fonts, and some packages carry `Unicode-3.0`, so their notices have to go along. `self_cell` is `Apache-2.0 OR GPL-2.0-only`; use it under Apache-2.0. `ring` and a few other packages are only used by `cadrum`'s build script to download OCCT.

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
| Small/medium/large benchmark models and oversized STL boundary sample | Original procedural numeric cuboids and a repeated triangle, generated by [`scripts/benchmark-fixtures`](../scripts/benchmark-fixtures) from [fixture parameters](../tests/fixtures/benchmarks/fixtures.json) or format limits. `CC0-1.0` applies to the generated geometry fixture data and parameters only, not the Studio code, worker or dependencies. No vendor project, marketplace file, texture, font or owner asset was used. The retained Windows JSON is measurement metadata, not a bundle of models. |
| Two-box colour reference starter | [`colour-reference-geometry.3mf`](../tests/fixtures/colour-reference-geometry.3mf) comes solely from original numerical cuboids in [`scripts/probe-slicer-colour`](../scripts/probe-slicer-colour). The [probe record](compatibility/slicer-colour.md) records its recipe and SHA-256. It contains no vendor preset, GUI export, owner asset, or slicer output. |
| Single-cube slicer parity starter | [`slicer-parity-geometry.3mf`](../tests/fixtures/slicer-parity-geometry.3mf) uses the original `CC0-1.0` small benchmark cube translated to `[118, 118, 0]` by [`scripts/benchmark-slicer`](../scripts/benchmark-slicer). Its digest is in [the native benchmark report](../tests/fixtures/benchmarks/windows-slicer.json). It contains no vendor data or G-code. |
| Nested 3MF part assignment | [`part-assignment.3mf`](../tests/fixtures/part-assignment.3mf) is an original 18 × 12 × 6 mm cuboid with 12 triangles. The same leaf appears twice in a nested assembly, with the second occurrence rotated 90° and offset 42 mm. Three builds repeat it across two plates; the stored ZIP contains Core geometry, two synthetic PLA colours, package relationships and layout-only XML. SHA-256 `1c526bba65479cd7072072738bbf4ce2aadc6b585b1a49d71cd509290164c0f9`. No vendor archive, printer settings, G-code or owner model. |
| STEP cylinder for B-rep bounds and cap area | [`solid-bounds-cylinder.step`](../tests/fixtures/solid-bounds-cylinder.step) is an original synthetic radius-20 mm, height-35 mm cylinder based at `(4, −3, 8)`, exported from the pinned CadQuery/OCCT primitive. Only generated header timestamp and product labels were normalized. SHA-256 `61e3568f452a9c41c6d03719c8f7e8526b7a97d0bc13c587e1c1300400e47f4d`. No external design, vendor archive, printer instruction, or owner asset. |
| Sampled model-section separation STLs | [`section-separation-raised.stl`](../tests/fixtures/section-separation-raised.stl) and [`section-separation-grounded.stl`](../tests/fixtures/section-separation-grounded.stl) are original 36-triangle numeric arches, extruded 12 mm along Y. Two 5 mm legs start at Z0 and Z3.5 (or both at Z0), with a full-width lintel from Z6.5 to Z8. Both have bounds `(120,122,0)`–`(143,134,8)` mm. SHA-256 (ASCII, LF): raised `dcdc81f859e8347015edee46e3fad5d81205b72b72399c550c87835c6b9e707b`; grounded `73f5111a283adc33682dae3ae117e7f22aaa0d51f3f99fc8211ca3c7107b042c`. No external design, vendor archive, printer instruction or owner asset. |
| Horizontal face sample STLs | [`horizontal-face-flat.stl`](../tests/fixtures/horizontal-face-flat.stl), [`horizontal-face-foot.stl`](../tests/fixtures/horizontal-face-foot.stl) and [`horizontal-face-open.stl`](../tests/fixtures/horizontal-face-open.stl) are original synthetic `CC0-1.0` binary STL controls (`(0,0,0)`–`(8,3,12)` mm; 28, 28 and 27 triangles). SHA-256: flat `894adb16c7477e9afc49e9060093ef2cbf5c7b99893bbd42e04312ff25716b03`; foot `9db974d2562130c58cd464b846d149479a5e8f21c880498d5c93b5f16eb3d656`; open `89b318fa6f1c4681cf655da7abcb3ded8984888617d579aea7e1df448c46197e`. No external design, vendor archive, printer instruction or owner asset. |
| Sound and damaged B-rep cubes | The five `*.brep.bin` files in [`rust/crates/cad/tests/fixtures`](../rust/crates/cad/tests/fixtures) are original synthetic 20 mm cubes, one sound and four deliberately damaged, written by [`make_fixtures.py`](../rust/crates/cad/tests/fixtures/make_fixtures.py) with the pinned CadQuery/OCCT. No external design, vendor archive, printer instruction or owner asset. |
| Reference models for the Rust app | The files in [`rust/reference/inputs`](../rust/reference/inputs) are original synthetic cubes, faceted balls and deliberately broken files, written by [`make_inputs.py`](../rust/reference/make_inputs.py) with the Python standard library, and by [`make_step_inputs.py`](../rust/reference/make_step_inputs.py) with the pinned CadQuery/OCCT. No external design, vendor archive, printer instruction or owner asset. |
| Existing integration and browser fixtures | The current [geometry](compatibility/geometry.md), [slicer](compatibility/slicer.md), [printer](compatibility/printer.md) and [provider](compatibility/providers.md) records describe in-test synthetic models, simulated telemetry or stub responses. Generated fixture primitives can use dependencies such as Trimesh/CadQuery under their own terms; this inventory assigns no separate licence to existing test source or proprietary slicer output. |
| Owner imports and generated content | Private and provenance-tracked per file, including nullable declared licence, evidence, source and file hash. A bookmark, preview, successful download or access to an account doesn't establish a right to publish. Do not commit these assets as fixtures. |

For future fixtures, record author/source URL or local recipe, exact licence and evidence, attribution, modifications and hash before adding any external asset. Before distributing a build, regenerate the inventory for the exact shipped OS/architecture and Web bundle, audit binaries and nested notices (including source/exception requirements), choose a Studio licensing policy, and resolve engine/profile, model and service terms rather than treating this dev snapshot as a release notice.
