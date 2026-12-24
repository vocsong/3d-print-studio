//! What kind of computer this is, and nothing about whose.

use std::{env, path::Path, thread};

/// Such as `Windows 11 (10.0.26300), x86_64, 16 processors, 32 GB of memory`.
pub fn computer() -> String {
    let mut parts = vec![system(), env::consts::ARCH.to_owned()];
    if let Ok(count) = thread::available_parallelism() {
        parts.push(format!("{count} processors"));
    }
    if let Some(bytes) = memory() {
        let whole = (bytes as f64 / 1_073_741_824.0).round();
        parts.push(format!("{whole} GB of memory"));
    }
    parts.join(", ")
}

/// How many bytes still fit on the drive with this folder.
pub fn free_space(folder: &Path) -> Option<u64> {
    platform::free_space(folder)
}

/// Whether both folders are on the same drive, so that they'd be lost together.
pub fn on_same_drive(one: &Path, other: &Path) -> bool {
    match (platform::drive(one), platform::drive(other)) {
        (Some(one), Some(other)) => one == other,
        _ => false,
    }
}

fn system() -> String {
    platform::system().unwrap_or_else(|| env::consts::OS.to_owned())
}

fn memory() -> Option<u64> {
    platform::memory()
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod platform {
    use std::{
        ffi::OsString,
        mem,
        os::windows::ffi::OsStrExt as _,
        path::{Component, Path},
        ptr,
    };
    use windows_sys::{
        Wdk::System::SystemServices::RtlGetVersion,
        Win32::{
            Storage::FileSystem::GetDiskFreeSpaceExW,
            System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX, OSVERSIONINFOW},
        },
    };

    pub fn system() -> Option<String> {
        let mut found = OSVERSIONINFOW {
            dwOSVersionInfoSize: mem::size_of::<OSVERSIONINFOW>() as u32,
            ..Default::default()
        };
        // SAFETY: it knows its own size, and outlives the call.
        if unsafe { RtlGetVersion(&mut found) } != 0 {
            return None;
        }
        let (major, minor, build) = (
            found.dwMajorVersion,
            found.dwMinorVersion,
            found.dwBuildNumber,
        );
        // Windows 11 still calls itself 10.
        let name = if build >= 22_000 { 11 } else { major };
        Some(format!("Windows {name} ({major}.{minor}.{build})"))
    }

    pub fn memory() -> Option<u64> {
        let mut found = MEMORYSTATUSEX {
            dwLength: mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        // SAFETY: it knows its own size, and outlives the call.
        let worked = unsafe { GlobalMemoryStatusEx(&mut found) };
        (worked != 0).then_some(found.ullTotalPhys)
    }

    /// Its letter, or its name in the network.
    pub fn drive(folder: &Path) -> Option<OsString> {
        let whole = folder.canonicalize().ok()?;
        match whole.components().next()? {
            Component::Prefix(drive) => Some(drive.as_os_str().to_ascii_uppercase()),
            _ => None,
        }
    }

    pub fn free_space(folder: &Path) -> Option<u64> {
        let folder: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
        let mut free = 0;
        // SAFETY: the name ends with a zero and outlives the call, and so does `free`. The others
        // may be left out.
        let worked = unsafe {
            GetDiskFreeSpaceExW(folder.as_ptr(), &mut free, ptr::null_mut(), ptr::null_mut())
        };
        (worked != 0).then_some(free)
    }
}

#[cfg(not(windows))]
mod platform {
    use std::{fs, os::unix::fs::MetadataExt as _, path::Path, process::Command};

    fn said(program: &str, arguments: &[&str]) -> Option<String> {
        let done = Command::new(program).args(arguments).output().ok()?;
        let said = String::from_utf8(done.stdout).ok()?.trim().to_owned();
        (done.status.success() && !said.is_empty()).then_some(said)
    }

    pub fn system() -> Option<String> {
        let version = said("/usr/bin/sw_vers", &["-productVersion"])?;
        Some(format!("macOS {version}"))
    }

    pub fn memory() -> Option<u64> {
        said("/usr/sbin/sysctl", &["-n", "hw.memsize"])?
            .parse()
            .ok()
    }

    /// The system's number for it.
    pub fn drive(folder: &Path) -> Option<u64> {
        Some(fs::metadata(folder).ok()?.dev())
    }

    pub fn free_space(folder: &Path) -> Option<u64> {
        let found = rustix::fs::statvfs(folder).ok()?;
        Some(found.f_bavail * found.f_frsize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_knows_this_computer() {
        let said = computer();
        let system = if cfg!(windows) { "Windows " } else { "macOS " };
        let version = said.strip_prefix(system).expect(&said);
        assert!(version.starts_with(|c: char| c.is_ascii_digit()), "{said}");
        for part in [env::consts::ARCH, " processors", " GB of memory"] {
            assert!(said.contains(part), "{said}");
        }
        assert!(!said.contains(" 0 "), "{said}");
        let folder = tempfile::tempdir().unwrap();
        assert!(free_space(folder.path()).unwrap() > 1_000_000);
        let nowhere = folder.path().join("nowhere");
        assert_eq!(free_space(&nowhere), None);
        let other = tempfile::tempdir().unwrap();
        assert!(on_same_drive(folder.path(), other.path()));
        assert!(!on_same_drive(folder.path(), &nowhere));
    }
}
