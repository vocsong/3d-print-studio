//! Gives the program for Windows its icon, its version, and what Windows should know about it.

fn main() {
    println!("cargo:rerun-if-changed=icon/windows.ico");
    println!("cargo:rerun-if-changed=windows.manifest");
    let system = std::env::var("CARGO_CFG_TARGET_OS");
    if system.as_deref() != Ok("windows") {
        return;
    }
    let mut about = winresource::WindowsResource::new();
    about
        .set_icon("icon/windows.ico")
        .set("ProductName", "Vocs 3D Studio")
        .set("FileDescription", "Vocs 3D Studio");
    // The other compiler for Windows has a manifest of its own, and there can only be one.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        about.set_manifest_file("windows.manifest");
    }
    about
        .compile()
        .expect("the icon and the version should compile");
}
