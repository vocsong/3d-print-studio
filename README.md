# Vocs 3D Studio

A private browser workspace for model discovery, versioned editing, slicing, and supervised P2S print preparation. **Development build. Not yet approved to control a real printer.**

## Run on the development host

Prerequisites: CPython **3.13**, [uv](https://docs.astral.sh/uv/), Node **22.12+** and npm. From the project root:

```sh
uv sync --locked
npm --prefix apps/web ci --include=dev --no-audit --no-fund
npm --prefix apps/web run build
uv run --locked python -m services.api.cli serve
```

Open `http://127.0.0.1:8000` and create the first owner account. Development is authenticated and loopback-only. `bash scripts/dev` also builds and serves the app. To test printer workflows with **no hardware**, set `STUDIO_SIMULATOR=1` and explicitly add a simulator on the Printer page. External services are off until configured; none is needed to import or edit. Choose a snapshot of a **locally verified** profile in Prepare. At present only the pinned Windows Bambu build is verified. Do not use unrelated user models as test fixtures.

On Windows PowerShell, set ` $env:STUDIO_SIMULATOR = '1' ` before the `serve` command when testing with the simulator. `uv run --locked python scripts/check-environment --json` inventories the current host without contacting a printer or provider.

## Rust desktop app (in progress)

A Rust desktop app for Windows and macOS is being built in `rust/` to replace this version. So far it imports models, files them in a searchable library and shows them in 3D. You can move, turn, resize, copy and arrange parts, make new ones from dimensions, text or a picture, and cut, drill, join, repair and simplify them, with undo. Parts get filaments, and you can paint them with a brush or from the picture that came with a model. **Check** looks a plate over for things that often go wrong, such as overlapping parts, walls thinner than a printed line, and faces that hang in the air. **Measure** tells how far apart two places are, how wide a hole is and how large a side is. **Slice** turns a plate into a file for the printer, and tells how long the print takes, how much filament it needs and what it costs. Then you can look at it layer by layer in 3D. Slicing uses Bambu Studio 2.9.1, which has to be installed, and only works on Windows so far. **Printers** has a queue for each printer, starts prints once you've looked at the plate, and can pause and stop them. For now that only works with a simulated printer. A Bambu Lab P2S can be watched: Studio shows what it's doing, and can't send anything to it. That hasn't been tried with a real one yet. **Find a model** searches six model sites with a search service of your choice, keeps links, and remembers where an imported file came from. It never takes files from a site. It can also have a model made by Meshy from words or a picture, for credits that you buy there. With **Ask**, you say in your own words what should change, and a language model of your choice suggests an edit; you see what it would do before you apply it. **Settings** makes a backup of the whole library in one file and restores it, also on the other system; the library from before is kept. It also deletes stored files that nothing uses, and makes a report for somebody who helps you, without names or keys. **History** lists what was imported, sliced and printed, and keeps sliced files from elsewhere. You can export 3MF, STL, STEP and GLB files. A 3MF opens in Bambu Studio, and gives back the plates and parts when you open it here again. **Export** can also save the whole project with all its versions, to open it in Studio on another computer. See [how to install it](docs/runbooks/install.md). To build it yourself, install [rustup](https://rustup.rs) and a C++ compiler, then run `cargo run` from `rust/`. The first time, it asks where your library should be; the usual place is `%LOCALAPPDATA%\Vocs 3D Studio` on Windows and `~/Library/Application Support/Vocs 3D Studio` on a Mac. **Settings** can move it to another drive later. If `STUDIO_DATA_FOLDER` is set, that folder is used instead, and `STUDIO_SLICER_FOLDER` if Bambu Studio isn't in its usual place; you can also choose its folder under **Settings**. See the [spec](docs/specs/2026-12-23-rust-desktop-app.md).

## Supported workflows and boundaries

- **Library and editor:** STL, STEP, standard/selected vendor 3MF, and self-contained GLB/glTF. Search and filter saved projects across bounded pages, including older projects outside the recent list. Keep originals; review preservation, edit previews and revision history. Reopen completed drafts from History without rerunning them. Edit selected geometry, build deterministic templates, assign logical filaments, or export a project, 3MF or selected geometry.
- **Slicing:** validated native Bambu Studio **02.09.01.70** on Windows x64, P2S 0.4 mm nozzle, Textured PEI, separate approved PLA and PETG profiles. Review actual layer paths and estimated material/time. One logical filament per selected plate. Unsupported slicer inputs block local slicing. Orca and macOS slicing remain unverified. See [engine evidence](docs/compatibility/slicer.md).
- **Printer:** simulator exercises explicit preflight, attempts, controls, history, camera snapshot and maintenance. Live P2S is an unverified passive LAN telemetry candidate, not an upload/start/control integration. No firmware writes or cloud impersonation. Use the vendor's verified workflow manually when needed. See [printer evidence](docs/compatibility/printer.md).
- **Discovery and cloud:** assisted import for all six sources, with optional documented search connections. OpenAI-compatible edit proposals and Meshy generation are opt-in with owner credentials, explicit review and cost controls. Live accounts are not required or used by CI. See [provider evidence](docs/compatibility/providers.md).
- **Operations:** private state, durable job/event history, backups and safe restore. [macOS installation](docs/runbooks/macos.md) requires target validation. [Backup/recovery](docs/runbooks/recovery.md) and [printer verification](docs/runbooks/p2s-verification.md) describe what needs an owner action and what remains unverified.

## Checks

```sh
uv run --locked ruff check services tests/integration
uv run --locked pytest -q
uv run --locked python scripts/generate-contracts
npm --prefix apps/web run contracts
npm --prefix apps/web run build
```

See [browser tests](tests/e2e/README.md) and `scripts/run-fixtures` for offline test modes. Native-engine cases are opt-in or skipped when the pinned installation is unavailable; confirm the collected cases before claiming compatibility. Tests never start a physical printer or create any paid remote task.

[Implementation plan](docs/vocs-3d-studio-implementation-plan.md) · [Progress and release gates](docs/progress.md)
