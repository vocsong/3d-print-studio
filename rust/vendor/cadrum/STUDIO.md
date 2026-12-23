# Studio's copy of cadrum

Source: [cadrum 0.9.3](https://crates.io/crates/cadrum/0.9.3) (MIT). Crate archive SHA-256: `8d25d0d8f2fcd2f86064379c799ba260c82cf873a248b916282ea952282acc9e`.

It links OCCT 8.0.2 (LGPL-2.1 with the OCCT exception), downloaded at build time from cadrum's GitHub releases.

## Changes from upstream

- `build.rs`: refuses an OCCT download unless its SHA-256 matches the pinned value for the target, and replaces any unpacked OCCT that didn't come from a checked download. `OCCT_ROOT` is refused. Upstream checks none of this. It doesn't protect against someone who can edit files in `rust/target`.
- `src/ffi.h`, `src/ffi.cpp`, `src/ffi.rs`, `src/occt/solid.rs`: add `Solid::is_valid` and `Solid::exact_bounds`. Both return OCCT exceptions as errors.
- `src/ffi.cpp`: `read_step` returns only the solids in the file. Upstream also sews loose faces and open shells into new solids without saying so.
- `Cargo.toml`: drops examples, tests and dev-dependencies, turns off the default `png` feature and adds `sha2`.

`examples/`, `tests/`, `docs/`, the makefile, the changelog and contributor files aren't copied.

## Updating

1. Download the new crate archive and compare it with the checksum on crates.io.
2. Copy the files over and reapply the changes above.
3. If the OCCT version or build revision changed, download each archive, compute its SHA-256 and update `OCCT_SHA256` in `build.rs`.
4. Run the `studio-cad` tests on Windows and macOS.
