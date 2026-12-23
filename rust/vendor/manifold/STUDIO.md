# Studio's copy of Manifold

Source: [Manifold 3.4.1](https://github.com/elalish/manifold/releases/tag/v3.4.1) (Apache-2.0), taken from the `manifold3d` 3.4.1 source package on PyPI. Its SHA-256 is `b517927e2c15dc52169fff0cd12e1949eceb4ca49f3a5b8c0568b1116a561ab1`, the same one `uv.lock` pins.

This is the version the Python app uses, so the two can be compared triangle by triangle.

## What's here

- `cpp/src` and `cpp/include/manifold` are unchanged copies. The CMake files aren't copied. The 2D part (`cross_section`) is left out because it needs another library. Studio only uses the outlines of a level cut, which don't need it.
- `src/shim.h`, `src/shim.cpp` and `src/lib.rs` are Studio's own bridge to Rust. C++ exceptions come back as errors.
- `build.rs` compiles it with the options Manifold's CMake file uses for a release, without threads. Nothing is downloaded.

The published `manifold3d` crate isn't used because its build script clones Manifold from GitHub without checking what it gets, and needs CMake.

Some files carry their own notices, which must stay: `disjoint_sets.h`, `svd.h`, `quickhull.*`, `linalg.h`, and the trigonometry in `impl.cpp`.

## Updating

1. Download the new source package from PyPI and compare it with the SHA-256 listed there.
2. Replace `cpp/src`, `cpp/include/manifold` and `LICENSE`. Leave out `cross_section` and the CMake files.
3. Compare `build.rs` with the flags and source list in the new CMake files.
4. Update the version in `Cargo.toml` and the details above.
5. Run the `studio-mesh` tests on Windows and macOS. A new version may split surfaces into different triangles, so check every changed reference answer.
