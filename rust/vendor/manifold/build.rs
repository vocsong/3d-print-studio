//! Builds the copied Manifold source with the options its own CMake file uses for a release,
//! without threads and without the 2D part, which needs another library.

use std::fs;

fn main() {
    let mut sources: Vec<_> = fs::read_dir("cpp/src")
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|kind| kind == "cpp"))
        .collect();
    sources.sort();

    cxx_build::bridge("src/lib.rs")
        .file("src/shim.cpp")
        .files(sources)
        .include("cpp/include")
        .include("cpp/src")
        .std("c++17")
        .opt_level(3)
        .warnings(false)
        .define("MANIFOLD_PAR", "-1")
        .define("NDEBUG", None)
        .define("NOMINMAX", None)
        // Fused or extra-precise arithmetic would give different answers on different computers.
        .flag_if_supported("-ffp-contract=off")
        .flag_if_supported("-fexcess-precision=standard")
        .flag_if_supported("/fp:precise")
        .flag_if_supported("/bigobj")
        .flag_if_supported("/EHsc")
        .compile("studio-manifold");

    for path in ["build.rs", "cpp", "src"] {
        println!("cargo:rerun-if-changed={path}");
    }
}
