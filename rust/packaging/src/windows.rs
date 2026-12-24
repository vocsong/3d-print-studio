//! The setup program for Windows, made with Inno Setup.

use crate::{Build, NAME, Problem, libraries::needed, run, try_it};
use std::{
    collections::BTreeSet,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    thread::sleep,
    time::{Duration, Instant},
};

/// How it's known to Windows. This never changes, or a new version would be installed next to the
/// old one.
const ID: &str = "6E0B8C52-6B0C-4F0E-9A0B-3D5709F1C7A4";

/// Libraries that are a part of every Windows 10 and 11.
const SYSTEM: [&str; 42] = [
    "advapi32.dll",
    "bcrypt.dll",
    "bcryptprimitives.dll",
    "cfgmgr32.dll",
    "combase.dll",
    "comctl32.dll",
    "comdlg32.dll",
    "crypt32.dll",
    "d3d11.dll",
    "d3d12.dll",
    "d3dcompiler_47.dll",
    "dbghelp.dll",
    "dcomp.dll",
    "dwmapi.dll",
    "dwrite.dll",
    "dxgi.dll",
    "gdi32.dll",
    "imm32.dll",
    "iphlpapi.dll",
    "kernel32.dll",
    "ncrypt.dll",
    "ntdll.dll",
    "ole32.dll",
    "oleaut32.dll",
    "opengl32.dll",
    "powrprof.dll",
    "propsys.dll",
    "psapi.dll",
    "rpcrt4.dll",
    "secur32.dll",
    "setupapi.dll",
    "shcore.dll",
    "shell32.dll",
    "shlwapi.dll",
    "ucrtbase.dll",
    "uiautomationcore.dll",
    "user32.dll",
    "userenv.dll",
    "uxtheme.dll",
    "version.dll",
    "winmm.dll",
    "ws2_32.dll",
];

/// Newer files first.
fn folders_in(folder: &Path) -> Vec<PathBuf> {
    let found = fs::read_dir(folder).into_iter().flatten().flatten();
    let mut found: Vec<_> = found
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    found.sort();
    found.reverse();
    found
}

/// Where the compiler has the libraries that its programs need. Microsoft's come with Visual
/// Studio, and others are next to the compiler itself.
fn runtimes() -> Vec<PathBuf> {
    let mut found = Vec::new();
    let studios = Path::new(r"C:\Program Files\Microsoft Visual Studio");
    for edition in folders_in(studios).iter().flat_map(|year| folders_in(year)) {
        for version in folders_in(&edition.join(r"VC\Redist\MSVC")) {
            let parts = folders_in(&version.join("x64")).into_iter();
            found.extend(parts.filter(|part| part.to_string_lossy().ends_with(".CRT")));
        }
    }
    let path = env::var_os("PATH").unwrap_or_default();
    // Other programs bring some along too, and those don't fit.
    let compilers = env::split_paths(&path).filter(|folder| folder.join("g++.exe").exists());
    found.extend(compilers);
    found
}

/// Copies every library that the program needs and that Windows doesn't have.
fn add_libraries(program: &Path, stage: &Path) -> Result<(), Problem> {
    let runtimes = runtimes();
    let (mut todo, mut there) = (vec![program.to_owned()], BTreeSet::new());
    while let Some(file) = todo.pop() {
        let names = needed(&fs::read(&file)?);
        for name in names.ok_or(format!("{} isn't a program", file.display()))? {
            let system = SYSTEM.contains(&&name[..]) || name.starts_with("api-ms-win-");
            if system || !there.insert(name.clone()) {
                continue;
            }
            let found = runtimes.iter().map(|folder| folder.join(&name));
            let found = found.filter(|path| path.exists()).find(|_| true);
            let found =
                found.ok_or(format!("{} needs {name}, which isn't here", file.display()))?;
            fs::copy(&found, stage.join(&name))?;
            println!("{name} goes along, from {}", found.display());
            todo.push(found);
        }
    }
    Ok(())
}

fn find_inno() -> Option<PathBuf> {
    let given = env::var_os("INNO_SETUP").map(PathBuf::from);
    let usual = [
        r"C:\Program Files (x86)\Inno Setup 6",
        r"C:\Program Files\Inno Setup 6",
    ];
    let folders = given.into_iter().chain(usual.map(PathBuf::from));
    folders
        .map(|folder| folder.join("ISCC.exe"))
        .find(|path| path.is_file())
}

/// Puts it together. With `folder`, only a folder with everything in it.
pub fn package(build: &Build, folder: bool) -> Result<PathBuf, Problem> {
    let stage = build.out.join(NAME);
    fs::create_dir_all(&stage)?;
    let program = stage.join(format!("{NAME}.exe"));
    fs::copy(&build.program, &program)?;
    fs::copy(&build.notices, stage.join("Notices.txt"))?;
    add_libraries(&program, &stage)?;
    if folder {
        return Ok(program);
    }
    let version = env!("CARGO_PKG_VERSION");
    let script = include_str!("../windows.iss")
        .replace("@NAME@", NAME)
        .replace("@ID@", ID)
        .replace("@VERSION@", version)
        .replace("@STAGE@", &stage.display().to_string())
        .replace(
            "@ICON@",
            &build
                .root
                .join(r"app\icon\windows.ico")
                .display()
                .to_string(),
        )
        .replace("@OUT@", &build.out.display().to_string());
    let path = build.out.join("setup.iss");
    // Inno Setup takes a file without this for one in the system's old encoding.
    fs::write(&path, format!("\u{feff}{script}"))?;
    let inno = find_inno().ok_or("Inno Setup 6 isn't here. Set INNO_SETUP to its folder.")?;
    run(Command::new(inno).arg("/Q").arg(&path))?;
    Ok(build
        .out
        .join(format!("Vocs-3D-Studio-{version}-setup.exe")))
}

/// Installs it for this user, opens it, and removes it again.
pub fn install_and_remove(setup: &Path) -> Result<(), Problem> {
    let place = tempfile::tempdir()?;
    // A space, because people have those too.
    let folder = place.path().join("installed here");
    let menu = env::var_os("APPDATA").ok_or("there's no folder for the menu")?;
    let menu = Path::new(&menu).join(r"Microsoft\Windows\Start Menu\Programs");
    let shortcut = menu.join(format!("{NAME}.lnk"));
    let mut install = Command::new(setup);
    install.args([
        "/VERYSILENT",
        "/SUPPRESSMSGBOXES",
        "/NORESTART",
        "/CURRENTUSER",
    ]);
    install.arg(format!("/DIR={}", folder.display()));
    run(&mut install)?;
    if !shortcut.exists() {
        return Err("it isn't in the menu".into());
    }
    try_it(&folder.join(format!("{NAME}.exe")))?;
    let remove = folder.join("unins000.exe");
    run(Command::new(remove).args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"]))?;
    // It goes on for a moment in a copy of itself, because a program can't delete itself.
    let started = Instant::now();
    while folder.exists() || shortcut.exists() {
        if started.elapsed() > Duration::from_secs(60) {
            return Err("something stays after it's removed".into());
        }
        sleep(Duration::from_millis(200));
    }
    println!("nothing is left after removing it");
    Ok(())
}
