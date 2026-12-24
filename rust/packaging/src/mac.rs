//! The app for a Mac, in a disk image.

use crate::{Build, NAME, Problem, run, try_it};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// What the system knows about the app. See Apple's list of these keys.
fn about() -> String {
    let version = env!("CARGO_PKG_VERSION");
    let texts = [
        ("CFBundleName", NAME),
        ("CFBundleDisplayName", NAME),
        ("CFBundleIdentifier", "org.vocs.3d-studio"),
        ("CFBundleExecutable", NAME),
        ("CFBundleIconFile", "Icon"),
        ("CFBundlePackageType", "APPL"),
        ("CFBundleShortVersionString", version),
        ("CFBundleVersion", version),
        ("LSMinimumSystemVersion", OLDEST),
        (
            "LSApplicationCategoryType",
            "public.app-category.graphics-design",
        ),
        (
            "NSLocalNetworkUsageDescription",
            "Studio shows what a printer in your network is doing, once you've added it.",
        ),
    ];
    let texts = texts.map(|(key, text)| format!("\t<key>{key}</key>\n\t<string>{text}</string>\n"));
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n{}\
         \t<key>NSHighResolutionCapable</key>\n\t<true/>\n</dict>\n</plist>\n",
        texts.concat()
    )
}

/// The oldest macOS that it's built for. `package.yml` says the same to the compiler.
const OLDEST: &str = "13.0";

/// The program may only use what every Mac has, and has to run on the oldest one.
fn check_program(program: &Path) -> Result<(), Problem> {
    let said = run(Command::new("vtool").arg("-show-build").arg(program))?;
    let oldest = said
        .lines()
        .find_map(|line| line.trim().strip_prefix("minos "));
    if oldest != Some(OLDEST) {
        let text = format!("it's built for {oldest:?}. Set MACOSX_DEPLOYMENT_TARGET to {OLDEST}.");
        return Err(text.into());
    }
    let said = run(Command::new("otool").arg("-L").arg(program))?;
    let needed = said
        .lines()
        .skip(1)
        .filter_map(|line| line.split_whitespace().next());
    for library in needed {
        if !library.starts_with("/usr/lib/") && !library.starts_with("/System/Library/") {
            return Err(format!("it needs {library}, which not every Mac has").into());
        }
    }
    Ok(())
}

/// Puts it together. With `folder`, only the app itself.
pub fn package(build: &Build, folder: bool) -> Result<PathBuf, Problem> {
    let stage = build.out.join("image");
    let app = stage.join(format!("{NAME}.app"));
    let contents = app.join("Contents");
    let (programs, resources) = (contents.join("MacOS"), contents.join("Resources"));
    fs::create_dir_all(&programs)?;
    fs::create_dir_all(&resources)?;
    check_program(&build.program)?;
    fs::copy(&build.program, programs.join(NAME))?;
    fs::copy(
        build.root.join("app/icon/mac.icns"),
        resources.join("Icon.icns"),
    )?;
    fs::copy(&build.notices, resources.join("Notices.txt"))?;
    fs::write(contents.join("Info.plist"), about())?;
    run(Command::new("plutil")
        .arg("-lint")
        .arg(contents.join("Info.plist")))?;
    // A Mac only runs what's signed. Without an account at Apple, this says nothing about by whom.
    run(Command::new("codesign")
        .args(["--force", "--sign", "-"])
        .arg(&app))?;
    run(Command::new("codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(&app))?;
    if folder {
        return Ok(app);
    }
    // So that it can be dragged there.
    std::os::unix::fs::symlink("/Applications", stage.join("Applications"))?;
    let image = build
        .out
        .join(format!("Vocs-3D-Studio-{}.dmg", env!("CARGO_PKG_VERSION")));
    let mut make = Command::new("hdiutil");
    make.args([
        "create",
        "-fs",
        "HFS+",
        "-format",
        "UDZO",
        "-volname",
        NAME,
        "-srcfolder",
    ]);
    run(make.arg(&stage).arg(&image))?;
    Ok(image)
}

/// Copies the app out of the image, the way people do, and opens it.
pub fn install_and_remove(image: &Path) -> Result<(), Problem> {
    let place = tempfile::tempdir()?;
    let (mounted, installed) = (
        place.path().join("image"),
        place.path().join("installed here"),
    );
    fs::create_dir_all(&mounted)?;
    fs::create_dir_all(&installed)?;
    let mut mount = Command::new("hdiutil");
    mount.args(["attach", "-nobrowse", "-readonly", "-mountpoint"]);
    run(mount.arg(&mounted).arg(image))?;
    let name = format!("{NAME}.app");
    let copied = run(Command::new("cp")
        .arg("-R")
        .arg(mounted.join(&name))
        .arg(&installed));
    let there = mounted.join("Applications").exists();
    run(Command::new("hdiutil").arg("detach").arg(&mounted))?;
    copied?;
    if !there {
        return Err("the image doesn't show where to drag the app".into());
    }
    let app = installed.join(name);
    run(Command::new("codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(&app))?;
    try_it(&app.join("Contents/MacOS").join(NAME))
}
