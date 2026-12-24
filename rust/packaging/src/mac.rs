//! The app for a Mac, in a disk image.

use crate::{Build, MODELS, NAME, OWN_FILES, Problem, run, show_a_message, try_it};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    thread::sleep,
    time::{Duration, Instant},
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
         {}\t<key>NSHighResolutionCapable</key>\n\t<true/>\n</dict>\n</plist>\n",
        texts.concat(),
        file_types()
    )
}

/// What the system needs to know to open files with Studio. Its own files open with it. For models,
/// it's only one of the programs under "Open With".
fn file_types() -> String {
    let text = |key: &str, text: &str| format!("<key>{key}</key><string>{text}</string>");
    let list = |key: &str, all: &[&str]| {
        let all = all.iter().map(|one| format!("<string>{one}</string>"));
        format!("<key>{key}</key><array>{}</array>", all.collect::<String>())
    };
    let (mut opened, mut own) = (String::new(), String::new());
    for (ending, name) in OWN_FILES {
        let id = format!("org.vocs.3d-studio.{ending}");
        opened += &format!(
            "<dict>{}{}{}{}</dict>",
            text("CFBundleTypeName", name),
            text("CFBundleTypeRole", "Editor"),
            text("LSHandlerRank", "Owner"),
            list("LSItemContentTypes", &[&id])
        );
        own += &format!(
            "<dict>{}{}{}<key>UTTypeTagSpecification</key><dict>{}</dict></dict>",
            text("UTTypeIdentifier", &id),
            text("UTTypeDescription", name),
            list("UTTypeConformsTo", &["public.data"]),
            list("public.filename-extension", &[ending])
        );
    }
    opened += &format!(
        "<dict>{}{}{}{}</dict>",
        text("CFBundleTypeName", "3D model"),
        text("CFBundleTypeRole", "Viewer"),
        text("LSHandlerRank", "Alternate"),
        list("CFBundleTypeExtensions", &MODELS)
    );
    format!(
        "\t<key>CFBundleDocumentTypes</key>\n\t<array>{opened}</array>\n\
         \t<key>UTExportedTypeDeclarations</key>\n\t<array>{own}</array>\n"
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
    let program = app.join("Contents/MacOS").join(NAME);
    try_it(&program)?;
    show_a_message(&program)?;
    let done = open_files(&app);
    let mut end = Command::new("pkill");
    let _ = end.arg("-f").arg(&app).status();
    done
}

/// Opens files the way a double-click does: one that starts the app, and one while it runs. The
/// system tells it about both in messages of its own.
fn open_files(app: &Path) -> Result<(), Problem> {
    let library = tempfile::tempdir()?;
    let models = Path::new(env!("CARGO_MANIFEST_DIR")).join("../reference/inputs");
    for name in ["window.step", "cube.glb"] {
        let model = models.join(name).canonicalize()?;
        let folder = format!("STUDIO_DATA_FOLDER={}", library.path().display());
        let mut open = Command::new("open");
        open.arg("-a").arg(app).args(["--env", &folder]);
        run(open.arg(&model))?;
        let content = fs::read(&model)?;
        let started = Instant::now();
        while !has(library.path(), &content) {
            if started.elapsed() > Duration::from_secs(60) {
                return Err(format!("{name} doesn't open with it").into());
            }
            sleep(Duration::from_millis(100));
        }
        println!("{name} opens with it");
    }
    Ok(())
}

/// Whether a library has a file with this content.
fn has(library: &Path, content: &[u8]) -> bool {
    let inside = |folder: &Path| -> Vec<_> {
        let all = fs::read_dir(folder).into_iter().flatten().flatten();
        all.map(|entry| entry.path()).collect()
    };
    let folders = inside(&library.join("assets"));
    let mut files = folders.iter().flat_map(|folder| inside(folder));
    files.any(|file| fs::read(file).is_ok_and(|found| found == content))
}
