//! An AppContainer without any permissions, in a job that ends with this process.
//!
//! The order matters: the program starts stopped, goes into the job, and is checked before it runs.
//! If any of that fails, it never runs. There's no other way to start it.

#![allow(unsafe_code)]

use super::{Ended, Limits, Trouble};
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    fs::{self, File},
    io, iter, mem,
    os::windows::{ffi::OsStrExt as _, io::AsRawHandle as _, process::CommandExt as _},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    ptr,
    time::Instant,
};
use windows_sys::{
    Win32::{
        Foundation::{
            CloseHandle, HANDLE, HANDLE_FLAG_INHERIT, HWND, LPARAM, LocalFree,
            SetHandleInformation, WAIT_OBJECT_0, WAIT_TIMEOUT,
        },
        Security::{
            Authorization::ConvertSidToStringSidW,
            EqualSid, FreeSid, GetTokenInformation,
            Isolation::{CreateAppContainerProfile, DeleteAppContainerProfile},
            PSID, SECURITY_CAPABILITIES, TOKEN_APPCONTAINER_INFORMATION, TOKEN_GROUPS,
            TOKEN_INFORMATION_CLASS, TOKEN_QUERY, TokenAppContainerSid, TokenCapabilities,
            TokenIsAppContainer,
        },
        System::{
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
                SetInformationJobObject,
            },
            Threading::{
                CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
                DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess,
                InitializeProcThreadAttributeList, OpenProcessToken,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
                PROCESS_INFORMATION, ResumeThread, STARTF_USESHOWWINDOW, STARTF_USESTDHANDLES,
                STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
            },
        },
        UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, IsWindowVisible},
    },
    core::BOOL,
};

/// How long to wait before looking again whether it ended, in milliseconds.
const PATIENCE: u32 = 25;

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

fn check(ok: BOOL) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

struct Handle(HANDLE);

impl Handle {
    fn new(handle: HANDLE) -> io::Result<Self> {
        if handle.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(handle))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: this is the only owner, and the handle is open.
        unsafe { CloseHandle(self.0) };
    }
}

/// An identity for one run. It has no permissions at all.
struct Container {
    name: Vec<u16>,
    sid: PSID,
}

impl Container {
    fn new(name: &str) -> io::Result<Self> {
        let (name, title) = (wide(name), wide("Vocs 3D Studio slicer"));
        let mut sid = ptr::null_mut();
        // SAFETY: the texts are zero-terminated and outlive the call. `sid` receives a new
        // identity, which `drop` frees.
        let result = unsafe {
            CreateAppContainerProfile(
                name.as_ptr(),
                title.as_ptr(),
                title.as_ptr(),
                ptr::null(),
                0,
                &mut sid,
            )
        };
        if result != 0 || sid.is_null() {
            return Err(io::Error::from_raw_os_error(result));
        }
        Ok(Self { name, sid })
    }

    /// Such as `S-1-15-2-…`.
    fn text(&self) -> io::Result<String> {
        let mut text = ptr::null_mut();
        // SAFETY: `sid` is valid for as long as `self`. On success `text` is a zero-terminated
        // string that has to be freed with `LocalFree`.
        unsafe {
            check(ConvertSidToStringSidW(self.sid, &mut text))?;
            let length = (0..).take_while(|at| *text.add(*at) != 0).count();
            let copy = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
            LocalFree(text.cast());
            Ok(copy)
        }
    }
}

impl Drop for Container {
    fn drop(&mut self) {
        // SAFETY: both were made by `new`, and nothing uses them any more.
        unsafe {
            FreeSid(self.sid);
            DeleteAppContainerProfile(self.name.as_ptr());
        }
    }
}

/// Removes what's left of a run that was stopped halfway. Does nothing if it isn't there.
pub fn remove_container(name: &str) {
    let name = wide(name);
    // SAFETY: the name is zero-terminated and outlives the call.
    unsafe { DeleteAppContainerProfile(name.as_ptr()) };
}

/// Options for starting a program that the usual functions don't have.
struct Options {
    /// Windows says how large it has to be. It wants it aligned like a pointer.
    list: Vec<usize>,
}

impl Options {
    fn new(count: u32) -> io::Result<Self> {
        let mut size = 0;
        // SAFETY: without a list this only reports the size, and always "fails".
        unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), count, 0, &mut size) };
        let mut list = vec![0_usize; size.div_ceil(mem::size_of::<usize>()).max(1)];
        // SAFETY: the list is as large as Windows asked for.
        check(unsafe {
            InitializeProcThreadAttributeList(list.as_mut_ptr().cast(), count, 0, &mut size)
        })?;
        Ok(Self { list })
    }

    /// `value` has to stay where it is until the program was started.
    fn set<T>(&mut self, option: u32, value: &[T]) -> io::Result<()> {
        // SAFETY: the list was made for this many options, and the caller keeps `value`.
        check(unsafe {
            UpdateProcThreadAttribute(
                self.list.as_mut_ptr().cast(),
                0,
                option as usize,
                value.as_ptr().cast(),
                mem::size_of_val(value),
                ptr::null_mut(),
                ptr::null(),
            )
        })
    }
}

impl Drop for Options {
    fn drop(&mut self) {
        // SAFETY: `new` prepared the list.
        unsafe { DeleteProcThreadAttributeList(self.list.as_mut_ptr().cast()) };
    }
}

/// A program that was started. It never keeps running after this is gone.
struct Program {
    process: Handle,
    thread: Handle,
    number: u32,
}

impl Drop for Program {
    fn drop(&mut self) {
        // SAFETY: the handle is open. Ending a program that already ended does nothing.
        unsafe {
            if WaitForSingleObject(self.process.0, 0) != WAIT_OBJECT_0 {
                TerminateProcess(self.process.0, 1);
                WaitForSingleObject(self.process.0, 5000);
            }
        }
    }
}

/// One command line, which the program takes apart again the way C programs do.
fn command_line(program: &Path, arguments: &[&str]) -> Vec<u16> {
    let mut line = OsString::new();
    let words = iter::once(program.as_os_str()).chain(arguments.iter().map(OsStr::new));
    for (position, word) in words.enumerate() {
        if position > 0 {
            line.push(" ");
        }
        let word = word.to_string_lossy();
        let (mut quoted, mut slashes) = (String::new(), 0);
        for letter in word.chars() {
            match letter {
                '\\' => slashes += 1,
                '"' => {
                    // Slashes before a quote count double, and one more keeps the quote.
                    quoted.extend(iter::repeat_n('\\', slashes + 1));
                    slashes = 0;
                }
                _ => slashes = 0,
            }
            quoted.push(letter);
        }
        if word.is_empty() || word.contains([' ', '\t']) {
            quoted.extend(iter::repeat_n('\\', slashes));
            quoted = format!("\"{quoted}\"");
        }
        line.push(quoted);
    }
    wide(line)
}

/// The Windows folder, as this process knows it.
fn windows_folder() -> io::Result<PathBuf> {
    let folder = std::env::var_os("SystemRoot").map(PathBuf::from);
    folder
        .filter(|folder| folder.is_absolute() && folder.is_dir())
        .ok_or_else(|| io::ErrorKind::NotFound.into())
}

/// Everything the program may think it knows. All its folders are inside `stage`.
fn surroundings(stage: &Path, windows: &Path) -> io::Result<BTreeMap<&'static str, OsString>> {
    let mut known = BTreeMap::from([
        ("PATH", windows.join("System32").into_os_string()),
        ("SystemRoot", windows.as_os_str().to_owned()),
        ("WINDIR", windows.as_os_str().to_owned()),
    ]);
    for (name, folder) in [
        ("APPDATA", "roaming"),
        ("HOME", "home"),
        ("LOCALAPPDATA", "local"),
        ("TEMP", "tmp"),
        ("TMP", "tmp"),
        ("USERPROFILE", "home"),
    ] {
        let folder = stage.join(folder);
        fs::create_dir_all(&folder)?;
        known.insert(name, folder.into_os_string());
    }
    let home = stage.join("home").to_string_lossy().into_owned();
    if let Some((drive, path)) = home.split_once(':') {
        known.insert("HOMEDRIVE", format!("{drive}:").into());
        known.insert("HOMEPATH", path.into());
    }
    Ok(known)
}

/// Lets the program use `stage`, and marks everything there as not to be trusted.
fn open_stage(stage: &Path, sid: &str, windows: &Path) -> io::Result<()> {
    let grant = format!("*{sid}:(OI)(CI)M");
    for change in [
        // Its owner. Only they may set the mark below, and on a second drive not even they may unless
        // it says so.
        ["/grant", "*S-1-3-4:(OI)(CI)F"],
        ["/grant", &grant],
        ["/setintegritylevel", "(OI)(CI)L"],
    ] {
        let status = Command::new(windows.join("System32").join("icacls.exe"))
            .arg(stage)
            .args(change)
            .args(["/T", "/Q"])
            .current_dir(stage)
            .env_clear()
            .env("SystemRoot", windows)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        if !status.success() {
            return Err(io::Error::other(
                "the folder couldn't be prepared, which needs a drive with the NTFS format",
            ));
        }
    }
    Ok(())
}

/// Reads one fact about a program's rights. The result is aligned like a pointer.
fn token_fact(token: &Handle, what: TOKEN_INFORMATION_CLASS) -> io::Result<Vec<usize>> {
    let mut size = 0;
    // SAFETY: without room for an answer this only reports the size.
    unsafe { GetTokenInformation(token.0, what, ptr::null_mut(), 0, &mut size) };
    if !(4..=65_536).contains(&size) {
        return Err(io::Error::last_os_error());
    }
    let mut answer = vec![0_usize; (size as usize).div_ceil(mem::size_of::<usize>())];
    // SAFETY: the answer has as much room as was asked for.
    check(unsafe {
        GetTokenInformation(token.0, what, answer.as_mut_ptr().cast(), size, &mut size)
    })?;
    Ok(answer)
}

/// Makes sure that the program really is cut off, before it does anything.
fn check_isolation(program: &Program, container: &Container) -> io::Result<()> {
    let mut token = ptr::null_mut();
    // SAFETY: the process handle is open, and `token` receives a new handle.
    check(unsafe { OpenProcessToken(program.process.0, TOKEN_QUERY, &mut token) })?;
    let token = Handle::new(token)?;
    let contained = token_fact(&token, TokenIsAppContainer)?;
    let identity = token_fact(&token, TokenAppContainerSid)?;
    let rights = token_fact(&token, TokenCapabilities)?;
    // SAFETY: Windows filled these with the structures that belong to the questions. The answers
    // are aligned for them, and live until the end of this function.
    let isolated = unsafe {
        let contained = *contained.as_ptr().cast::<u32>() != 0;
        let sid = (*identity.as_ptr().cast::<TOKEN_APPCONTAINER_INFORMATION>()).TokenAppContainer;
        let rights = (*rights.as_ptr().cast::<TOKEN_GROUPS>()).GroupCount;
        contained && !sid.is_null() && EqualSid(sid, container.sid) != 0 && rights == 0
    };
    if isolated {
        Ok(())
    } else {
        Err(io::Error::other("the program wasn't cut off"))
    }
}

/// A job that ends every program in it as soon as nobody holds it any more.
fn new_job(memory: usize) -> io::Result<Handle> {
    // SAFETY: a job without a name, for this process only.
    let job = Handle::new(unsafe { CreateJobObjectW(ptr::null(), ptr::null()) })?;
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        | JOB_OBJECT_LIMIT_PROCESS_MEMORY
        | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
    // So it can't start others.
    limits.BasicLimitInformation.ActiveProcessLimit = 1;
    limits.ProcessMemoryLimit = memory;
    // SAFETY: this is the structure that belongs to the question, with its own size.
    check(unsafe {
        SetInformationJobObject(
            job.0,
            JobObjectExtendedLimitInformation,
            ptr::from_ref(&limits).cast(),
            mem::size_of_val(&limits) as u32,
        )
    })?;
    Ok(job)
}

/// Whether the program has a window that can be seen.
fn shows_window(program: u32) -> bool {
    struct Search {
        program: u32,
        found: bool,
    }

    unsafe extern "system" fn look(window: HWND, search: LPARAM) -> BOOL {
        // SAFETY: `EnumWindows` passes on the pointer it was given below, during that call only.
        unsafe {
            let search = &mut *(search as *mut Search);
            let mut owner = 0;
            GetWindowThreadProcessId(window, &mut owner);
            search.found |= owner == search.program && IsWindowVisible(window) != 0;
        }
        1
    }

    let mut search = Search {
        program,
        found: false,
    };
    // SAFETY: `search` outlives the call. If it fails there's no window to see.
    unsafe { EnumWindows(Some(look), ptr::from_mut(&mut search) as LPARAM) };
    search.found
}

/// Runs `program` in `stage`, a new folder that has everything it needs. It may do anything there,
/// and nothing anywhere else. `container` names this run: no two may have the same name at once.
pub fn run(
    program: &Path,
    arguments: &[&str],
    stage: &Path,
    container: &str,
    limits: &Limits,
) -> Result<Ended, Trouble> {
    let windows = windows_folder()?;
    let known = surroundings(stage, &windows)?;
    let identity = Container::new(container)?;
    // Windows would make this one itself, but Bambu Studio looks for it before that.
    let private = stage.join("local").join("Packages").join(container);
    fs::create_dir_all(private.join("AC").join("Temp"))?;
    open_stage(stage, &identity.text()?, &windows)?;

    let make = |name: &str| {
        let mut options = File::options();
        options.read(true).write(true).create_new(true);
        options.open(stage.join(name))
    };
    let (input, output, errors) = (make("input.txt")?, make("output.txt")?, make("errors.txt")?);
    let handles = [&input, &output, &errors].map(|file| file.as_raw_handle() as HANDLE);
    for handle in handles {
        // SAFETY: the files are open. Only this program gets them: see the list below.
        check(unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) })?;
    }
    let rights = [SECURITY_CAPABILITIES {
        AppContainerSid: identity.sid,
        Capabilities: ptr::null_mut(),
        CapabilityCount: 0,
        Reserved: 0,
    }];
    let mut options = Options::new(2)?;
    options.set(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, &rights)?;
    options.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &handles)?;
    let mut start = STARTUPINFOEXW::default();
    start.StartupInfo.cb = mem::size_of::<STARTUPINFOEXW>() as u32;
    // Without showing a window: `wShowWindow` is 0.
    start.StartupInfo.dwFlags = STARTF_USESTDHANDLES | STARTF_USESHOWWINDOW;
    [
        start.StartupInfo.hStdInput,
        start.StartupInfo.hStdOutput,
        start.StartupInfo.hStdError,
    ] = handles;
    start.lpAttributeList = options.list.as_mut_ptr().cast();

    let mut line = command_line(program, arguments);
    let mut block = Vec::new();
    for (name, value) in &known {
        block.extend(OsStr::new(name).encode_wide());
        block.push(u16::from(b'='));
        block.extend(value.encode_wide());
        block.push(0);
    }
    block.push(0);
    let (file, folder) = (wide(program), wide(stage));
    let job = new_job(limits.memory)?;
    let mut started = PROCESS_INFORMATION::default();
    // SAFETY: every text is zero-terminated, the environment ends with two zeros, and all of it
    // outlives the call. `start` is the longer structure that the flag announces.
    check(unsafe {
        CreateProcessW(
            file.as_ptr(),
            line.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            1,
            EXTENDED_STARTUPINFO_PRESENT
                | CREATE_UNICODE_ENVIRONMENT
                | CREATE_SUSPENDED
                | CREATE_NO_WINDOW,
            block.as_ptr().cast(),
            folder.as_ptr(),
            ptr::from_ref(&start.StartupInfo),
            &mut started,
        )
    })?;
    let program = Program {
        process: Handle::new(started.hProcess)?,
        thread: Handle::new(started.hThread)?,
        number: started.dwProcessId,
    };
    // SAFETY: both handles are open.
    check(unsafe { AssignProcessToJobObject(job.0, program.process.0) })?;
    check_isolation(&program, &identity)?;
    let deadline = Instant::now() + limits.time;
    // SAFETY: the thread is the program's first one, and it's waiting for this.
    if unsafe { ResumeThread(program.thread.0) } == u32::MAX {
        return Err(io::Error::last_os_error().into());
    }

    loop {
        // SAFETY: the handle is open.
        let waited = unsafe { WaitForSingleObject(program.process.0, PATIENCE) };
        if output.metadata()?.len() + errors.metadata()?.len() > limits.output {
            return Err(Trouble::TooMuchOutput);
        }
        if shows_window(program.number) {
            return Err(Trouble::Window);
        }
        match waited {
            WAIT_OBJECT_0 => break,
            WAIT_TIMEOUT if Instant::now() < deadline => {}
            WAIT_TIMEOUT => return Err(Trouble::TooLong),
            _ => return Err(io::Error::last_os_error().into()),
        }
    }
    let mut code = 0;
    // SAFETY: the handle is open.
    check(unsafe { GetExitCodeProcess(program.process.0, &mut code) })?;
    let said = |name: &str| -> io::Result<String> {
        let bytes = fs::read(stage.join(name))?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    };
    Ok(Ended {
        code,
        output: said("output.txt")?,
        errors: said("errors.txt")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_line_comes_apart_the_way_it_was_put_together() {
        let line = |arguments: &[&str]| {
            let line = command_line(Path::new(r"C:\Program Files\a.exe"), arguments);
            String::from_utf16(line.strip_suffix(&[0]).unwrap()).unwrap()
        };
        let program = r#""C:\Program Files\a.exe""#;
        assert_eq!(line(&["--slice", "0"]), format!("{program} --slice 0"));
        // Checked with Python's `subprocess.list2cmdline`.
        for (argument, expected) in [
            ("", r#""""#),
            (r"C:\x\", r"C:\x\"),
            (r"C:\x y\", r#""C:\x y\\""#),
            (r#"a"b"#, r#"a\"b"#),
            (r#"a\\"b c"#, r#""a\\\\\"b c""#),
            ("machine.json;process.json", "machine.json;process.json"),
        ] {
            assert_eq!(line(&[argument]), format!("{program} {expected}"));
        }
    }
}
