# Feature map: Vocs 3D Studio

Paths match against `git diff --name-only $(git merge-base origin/develop HEAD)`. Every row that matches has to be cleared, with every layer it names. All commands run in `rust/`.

| Area | Paths | Layers | Commands |
| --- | --- | --- | --- |
| Desktop app | `rust/**` | L0 L1 L2 | From `rust/`: `cargo fmt --check` (without `--all`, which would also format `vendor`); `cargo clippy --locked --all-targets -- -D warnings`; `cargo test --locked` (`launch.rs` starts the real window and is the L2 proof that it opens; CI must pass on Windows and macOS) |
| CAD solids | `rust/crates/cad/**` | L0 L1 | From `rust/`: `cargo fmt --check`; `cargo clippy --locked -p studio-cad --all-targets -- -D warnings`; `cargo test --locked -p studio-cad`; when `rust/vendor/cadrum/**` changes, also build once with a tampered OCCT archive and confirm it is refused |
| Storage, jobs and secrets | `rust/crates/core/**` | L0 L1 | From `rust/`: `cargo fmt --check`; `cargo clippy --locked -p studio-core --all-targets -- -D warnings`; `cargo test --locked -p studio-core` |
| Meshes | `rust/crates/mesh/**`, `rust/vendor/manifold/**` | L0 L1 | From `rust/`: `cargo fmt --check`; `cargo clippy --locked -p studio-mesh --all-targets -- -D warnings`; `cargo test --locked -p studio-mesh` |
| Edits | `rust/crates/edit/**` | L0 L1 L2 | From `rust/`: `cargo fmt --check`; `cargo clippy --locked -p studio-edit --all-targets -- -D warnings`; `cargo test --locked -p studio-edit`; `cargo test --locked -p studio-app --test window --test tools --test paint` |
| Importing, saved scenes and the helper process | `rust/crates/import/**`, `rust/crates/scene/**`, `rust/crates/worker/**` | L0 L1 L2 | From `rust/`: `cargo fmt --check`; `cargo clippy --locked -p studio-import -p studio-scene -p studio-worker --all-targets -- -D warnings`; `cargo test --locked -p studio-import -p studio-scene`; `cargo test --locked -p studio-app --test import` (the real app reads models in a second copy of itself) |
| Exporting | `rust/crates/export/**` | L0 L1 L2 | From `rust/`: `cargo fmt --check`; `cargo clippy --locked -p studio-export --all-targets -- -D warnings`; `cargo test --locked -p studio-export`; `cargo test --locked -p studio-app --test export`. When what's in a file changes, also set `STUDIO_EXPORTS` to a folder for the first test and open the files from there in the programs they're for |
| Plate checks and measuring | `rust/crates/inspect/**` | L0 L1 L2 | From `rust/`: `cargo fmt --check`; `cargo clippy --locked -p studio-inspect --all-targets -- -D warnings`; `cargo test --locked -p studio-inspect`; `cargo test --locked -p studio-app --test checks --test measure` |
| Slicing | `rust/crates/slicer/**`, `profiles/slicer-capabilities.json` | L0 L1 L2 | From `rust/`: `cargo fmt --check`; `cargo clippy --locked -p studio-slicer --all-targets -- -D warnings`; `cargo test --locked -p studio-slicer`; `cargo test --locked -p studio-app --test slice --test layers`. On Windows with Bambu Studio 2.9.1 also the tests that really slice: `cargo test --locked -p studio-slicer --test slicer -- --ignored`; `cargo test --locked -p studio-app --test slice -- --ignored` |
| Printers | `rust/crates/printer/**` | L0 L1 L2 | From `rust/`: `cargo fmt --check`; `cargo clippy --locked -p studio-printer --all-targets -- -D warnings`; `cargo test --locked -p studio-printer`; `cargo test --locked -p studio-app --test printers`. Never against a real printer. When what may be sent, or when, changes: break the rule on purpose and see that a test fails |
| Services on the web | `rust/crates/providers/**` | L0 L1 L2 | From `rust/`: `cargo fmt --check`; `cargo clippy --locked -p studio-providers --all-targets -- -D warnings`; `cargo test --locked -p studio-providers`; `cargo test --locked -p studio-app --test discover --test ask --test made`. Never with a real key, and nothing is ever ordered. When what may be sent, or when, changes: break the rule on purpose and see that a test fails |
| Backups, project files and deleting | `rust/crates/ops/**` | L0 L1 L2 | From `rust/`: `cargo fmt --check`; `cargo clippy --locked -p studio-ops --all-targets -- -D warnings`; `cargo test --locked -p studio-ops`; `cargo test --locked -p studio-app --test backup --test export --test bin` |
| Setup program, disk image, opening files and messages | `rust/packaging/**`, `rust/app/build.rs`, `rust/app/icon/**`, `rust/app/src/main.rs`, `rust/app/src/mac.rs`, `rust/app/src/tell.rs`, `.github/workflows/package.yml` | L0 L2 | From `rust/`: `cargo fmt --check`; `cargo clippy --locked -p studio-packaging --all-targets -- -D warnings`; `cargo test --locked -p studio-packaging`. **Package Studio** has to pass on Windows and macOS: it installs what it made, opens it and a file with it, shows a message, and removes it again. After changing the drawing, run `cargo run -p studio-packaging -- icons` and look at the icons |
| Test models and Python's answers | `rust/reference/**` | L0 L1 | `cargo test --locked -p studio-reference`, and every test that compares with them: `cargo test --locked -p studio-mesh -p studio-import -p studio-edit -p studio-inspect -p studio-providers`. The answers never change. A new model needs tests of its own |
| Docs, checks and playbooks | `docs/**`, `.github/**`, `.vocs/playbooks/**`, `README.md` | L0 | `git diff --check origin/develop...HEAD`. When `.github/**` or `.vocs/playbooks/**` changes, also everything in the first row |

## Tests that only run by hand

These never run on GitHub. Don't say they pass if they were skipped.

- **With Bambu Studio 2.9.1 on Windows:** `cargo test --locked -p studio-slicer --test slicer -- --ignored` and `cargo test --locked -p studio-app --test slice -- --ignored`.
- **How smooth the 3D view is**, on a computer with nothing else going on: `cargo test --locked --release -p studio-app --lib -- --ignored`.
- **A real P2S, the Mac mini and paid services** aren't tested at all until the owner agrees. See [a first look at a real P2S](../../docs/runbooks/p2s-verification.md).

## Pictures of the screens

Set `STUDIO_SHOTS` to a folder before running the tests of `studio-app`. They save a picture of each screen there. Look at them after changing how something looks.
