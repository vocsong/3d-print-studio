"""No-network native Windows runner; never fall back to an ordinary launch.

The handle list, AppContainer token and pre-resume Job Object assignment are
intentional. subprocess cannot create a process with these token attributes.
"""

import ctypes as c
from ctypes import wintypes as w
import os
from pathlib import Path
import subprocess
import time
from uuid import uuid4

from .errors import SliceError

_LOG_LIMIT = 512 * 1024
_MEMORY_LIMIT = 2 * 1024**3
STAGE_PREFIX = "v3s-"
_MAX_BASE_LENGTH = 90  # leave room for Bambu's AppContainer known-folder/backup suffix


class _SecurityCapabilities(c.Structure):
    _fields_ = [("sid", c.c_void_p), ("capabilities", c.c_void_p),
                ("count", w.DWORD), ("reserved", w.DWORD)]


class _StartupInfo(c.Structure):
    _fields_ = [("cb", w.DWORD), ("reserved", w.LPWSTR), ("desktop", w.LPWSTR),
                ("title", w.LPWSTR), ("x", w.DWORD), ("y", w.DWORD),
                ("x_size", w.DWORD), ("y_size", w.DWORD), ("x_count", w.DWORD),
                ("y_count", w.DWORD), ("fill", w.DWORD), ("flags", w.DWORD),
                ("show", w.WORD), ("reserved_count", w.WORD), ("reserved_ptr", c.c_void_p),
                ("stdin", w.HANDLE), ("stdout", w.HANDLE), ("stderr", w.HANDLE)]


class _StartupInfoEx(c.Structure):
    _fields_ = [("info", _StartupInfo), ("attributes", c.c_void_p)]


class _ProcessInfo(c.Structure):
    _fields_ = [("process", w.HANDLE), ("thread", w.HANDLE), ("pid", w.DWORD), ("tid", w.DWORD)]


class _BasicLimit(c.Structure):
    _fields_ = [("process_time", c.c_int64), ("job_time", c.c_int64), ("flags", w.DWORD),
                ("min_working_set", c.c_size_t), ("max_working_set", c.c_size_t),
                ("active_processes", w.DWORD), ("affinity", c.c_size_t),
                ("priority", w.DWORD), ("scheduling_class", w.DWORD)]


class _ExtendedLimit(c.Structure):
    _fields_ = [("basic", _BasicLimit), ("io_counters", c.c_uint64 * 6),
                ("process_memory", c.c_size_t), ("job_memory", c.c_size_t),
                ("peak_process_memory", c.c_size_t), ("peak_job_memory", c.c_size_t)]


def _api(dll, name, result, *args):
    fn = getattr(dll, name)
    fn.restype, fn.argtypes = result, args
    return fn


def _checked(ok):
    if not ok:
        raise c.WinError(c.get_last_error())


def scratch_base(work: Path) -> Path:
    """Keep the pinned engine's legacy MAX_PATH backup directories under their limit."""
    if len(str(work)) <= _MAX_BASE_LENGTH:
        return work
    # The worker redirects even USERPROFILE/LOCALAPPDATA to its job directory.
    # Obtain the OS profile directory from the process token, not that environment.
    # We use only its Temp directory, never any installed application's data directory.
    from .catalog import local_windows_path

    try:
        k = c.WinDLL("kernel32", use_last_error=True, winmode=0x0800)
        a = c.WinDLL("advapi32", use_last_error=True, winmode=0x0800)
        u = c.WinDLL("userenv", use_last_error=True, winmode=0x0800)
        process = _api(k, "GetCurrentProcess", w.HANDLE)
        close = _api(k, "CloseHandle", w.BOOL, w.HANDLE)
        open_token = _api(a, "OpenProcessToken", w.BOOL, w.HANDLE, w.DWORD, c.POINTER(w.HANDLE))
        profile_dir = _api(u, "GetUserProfileDirectoryW", w.BOOL, w.HANDLE, w.LPWSTR, c.POINTER(w.DWORD))
        token = w.HANDLE()
        _checked(open_token(process(), 0x0008, c.byref(token)))  # TOKEN_QUERY
        try:
            path = c.create_unicode_buffer(32768)
            length = w.DWORD(len(path))
            _checked(profile_dir(token, path, c.byref(length)))
        finally:
            close(token)
        base = local_windows_path(Path(path.value) / "AppData" / "Local" / "Temp")
        if len(str(base)) > _MAX_BASE_LENGTH or not base.is_dir():
            raise OSError("No short local temporary storage")
        return base
    except (OSError, ValueError) as exc:
        raise SliceError("sandbox_path", "Bambu requires a shorter local job path or usable Windows Temp directory.") from exc


def run(argv: list[str], stage: Path, *, timeout: float) -> dict:
    """Run an already verified command. `stage` must be a fresh private NTFS directory."""
    if os.name != "nt":
        raise SliceError("engine_unsupported", "The verified Windows runner is unavailable.")
    try:
        return _run(argv, stage, timeout)
    except (OSError, ValueError, subprocess.SubprocessError) as exc:
        detail = {"osCode": getattr(exc, "winerror", None)}
        raise SliceError("sandbox_unavailable", "Could not run the slicer in the required Windows sandbox.",
                         diagnostics=detail) from exc


def _run(argv, stage, timeout):
    import msvcrt

    k = c.WinDLL("kernel32", use_last_error=True, winmode=0x0800)
    a = c.WinDLL("advapi32", use_last_error=True, winmode=0x0800)
    u = c.WinDLL("userenv", use_last_error=True, winmode=0x0800)
    gui = c.WinDLL("user32", use_last_error=True, winmode=0x0800)
    ptr, size, dword, handle = c.c_void_p, c.c_size_t, w.DWORD, w.HANDLE
    get_sys_dir = _api(k, "GetSystemDirectoryW", w.UINT, w.LPWSTR, w.UINT)
    sys_dir = c.create_unicode_buffer(32768)
    _checked(0 < get_sys_dir(sys_dir, len(sys_dir)) < len(sys_dir))
    windows_dir = Path(sys_dir.value).parent

    work_env = {"SystemRoot": str(windows_dir), "WINDIR": str(windows_dir), "PATH": sys_dir.value}
    for var, name in (("APPDATA", "roaming"), ("LOCALAPPDATA", "local"), ("USERPROFILE", "home"),
                      ("HOME", "home"), ("TEMP", "tmp"), ("TMP", "tmp")):
        folder = stage / name
        folder.mkdir(exist_ok=True)
        work_env[var] = str(folder)
    drive, home = os.path.splitdrive(work_env["HOME"])
    work_env.update(HOMEDRIVE=drive, HOMEPATH=home)
    env = c.create_unicode_buffer("\0".join(f"{key}={work_env[key]}" for key in sorted(work_env, key=str.upper)) + "\0")

    create_profile = _api(u, "CreateAppContainerProfile", c.c_long, w.LPCWSTR, w.LPCWSTR,
                          w.LPCWSTR, ptr, dword, c.POINTER(ptr))
    delete_profile = _api(u, "DeleteAppContainerProfile", c.c_long, w.LPCWSTR)
    free_sid = _api(a, "FreeSid", ptr, ptr)
    sid_string = _api(a, "ConvertSidToStringSidW", w.BOOL, ptr, c.POINTER(w.LPWSTR))
    local_free = _api(k, "LocalFree", ptr, ptr)
    sid, sid_text = ptr(), w.LPWSTR()
    # An ephemeral identity is required by CreateProcess on the supported Windows host.
    profile_name = f"vocs.slice.{uuid4().hex}"
    if create_profile(profile_name, "Local slicer job", "Disposable local slice", None, 0, c.byref(sid)) != 0 or not sid:
        raise OSError("Could not create temporary AppContainer profile")
    try:
        _checked(sid_string(sid, c.byref(sid_text)))
        # Keep known-folder backup I/O under the private AppContainer environment.
        (stage / "local" / "Packages" / profile_name / "AC" / "Temp").mkdir(parents=True)
        # Change ACLs only on this new disposable staging directory and its staged inputs.
        for acl in (("/grant", f"*{sid_text.value}:(OI)(CI)M"), ("/setintegritylevel", "(OI)(CI)L")):
            subprocess.run([str(Path(sys_dir.value) / "icacls.exe"), str(stage), *acl, "/T", "/Q"],
                           cwd=stage, env=work_env, shell=False, check=True, timeout=10,
                           creationflags=subprocess.CREATE_NO_WINDOW, stdin=subprocess.DEVNULL,
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        create = _api(k, "CreateProcessW", w.BOOL, w.LPCWSTR, w.LPWSTR, ptr, ptr,
                      w.BOOL, dword, ptr, w.LPCWSTR, c.POINTER(_StartupInfoEx), c.POINTER(_ProcessInfo))
        init_attrs = _api(k, "InitializeProcThreadAttributeList", w.BOOL, ptr, dword, dword, c.POINTER(size))
        update = _api(k, "UpdateProcThreadAttribute", w.BOOL, ptr, dword, size, ptr, size, ptr, ptr)
        delete_attrs = _api(k, "DeleteProcThreadAttributeList", None, ptr)
        close_handle = _api(k, "CloseHandle", w.BOOL, handle)
        create_job = _api(k, "CreateJobObjectW", handle, ptr, w.LPCWSTR)
        set_job = _api(k, "SetInformationJobObject", w.BOOL, handle, c.c_int, ptr, dword)
        assign = _api(k, "AssignProcessToJobObject", w.BOOL, handle, handle)
        wait = _api(k, "WaitForSingleObject", dword, handle, dword)
        resume = _api(k, "ResumeThread", dword, handle)
        terminate = _api(k, "TerminateProcess", w.BOOL, handle, w.UINT)
        exit_code = _api(k, "GetExitCodeProcess", w.BOOL, handle, c.POINTER(dword))
        open_token = _api(a, "OpenProcessToken", w.BOOL, handle, dword, c.POINTER(handle))
        get_token = _api(a, "GetTokenInformation", w.BOOL, handle, c.c_int, ptr, dword, c.POINTER(dword))
        equal_sid = _api(a, "EqualSid", w.BOOL, ptr, ptr)
        callback_type = c.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
        enum_windows = _api(gui, "EnumWindows", w.BOOL, callback_type, w.LPARAM)
        is_visible = _api(gui, "IsWindowVisible", w.BOOL, w.HWND)
        owner = _api(gui, "GetWindowThreadProcessId", dword, w.HWND, c.POINTER(dword))

        caps = _SecurityCapabilities(sid, None, 0, 0)  # No internetClient/privateNetwork capabilities.
        n = size()
        init_attrs(None, 2, 0, c.byref(n))
        attrs = c.create_string_buffer(n.value)
        _checked(init_attrs(attrs, 2, 0, c.byref(n)))
        job = None
        proc = _ProcessInfo()
        stdout, stderr = stage / "stdout.log", stage / "stderr.log"
        try:
            _checked(update(attrs, 0, 0x00020009, c.byref(caps), c.sizeof(caps), None, None))
            job = create_job(None, None)
            _checked(job)
            limits = _ExtendedLimit()
            limits.basic.flags = 0x2000 | 0x0100 | 0x0008  # kill-on-close, process memory, active process count
            limits.basic.active_processes = 1
            limits.process_memory = _MEMORY_LIMIT
            _checked(set_job(job, 9, c.byref(limits), c.sizeof(limits)))
            with (stage / "stdin.empty").open("x+b", buffering=0) as i, stdout.open("xb", buffering=0) as o, stderr.open("xb", buffering=0) as e:
                handles = (handle * 3)(*(msvcrt.get_osfhandle(f.fileno()) for f in (i, o, e)))
                for value in handles:
                    os.set_handle_inheritable(value, True)
                try:
                    _checked(update(attrs, 0, 0x00020002, handles, c.sizeof(handles), None, None))
                    si = _StartupInfoEx()
                    si.info.cb = c.sizeof(si)
                    si.info.flags = 0x0101  # STARTF_USESTDHANDLES | STARTF_USESHOWWINDOW (SW_HIDE)
                    si.info.stdin, si.info.stdout, si.info.stderr = handles
                    si.attributes = c.cast(attrs, ptr)
                    # Windows' native argv is one UTF-16 command line; use CRT quoting, not a shell.
                    cmd = c.create_unicode_buffer(subprocess.list2cmdline(argv))
                    flags = 0x00080000 | 0x00000400 | 0x00000004 | subprocess.CREATE_NO_WINDOW
                    _checked(create(argv[0], cmd, None, None, True, flags, env, str(stage), c.byref(si), c.byref(proc)))
                finally:
                    for value in handles:
                        os.set_handle_inheritable(value, False)
                _checked(assign(job, proc.process))
                token, returned = handle(), dword()
                _checked(open_token(proc.process, 0x0008, c.byref(token)))  # TOKEN_QUERY
                try:
                    is_container, token_sid = dword(), ptr()
                    _checked(get_token(token, 29, c.byref(is_container), c.sizeof(is_container), c.byref(returned)))
                    sid_bytes = c.create_string_buffer(128)
                    _checked(get_token(token, 31, sid_bytes, len(sid_bytes), c.byref(returned)))
                    token_sid = c.cast(sid_bytes, c.POINTER(ptr))[0]
                    get_token(token, 30, None, 0, c.byref(returned))
                    if not 4 <= returned.value <= 4096:
                        raise OSError("Unexpected AppContainer capability buffer size")
                    groups = c.create_string_buffer(returned.value)
                    _checked(get_token(token, 30, groups, len(groups), c.byref(returned)))
                    if not is_container.value or not token_sid or not equal_sid(token_sid, sid) or c.cast(groups, c.POINTER(dword))[0]:
                        raise OSError("Slicer did not receive an isolated token without network capabilities")
                finally:
                    close_handle(token)
                _checked(resume(proc.thread) != 0xFFFFFFFF)
                visible = False

                @callback_type
                def check_window(hwnd, _):
                    nonlocal visible
                    pid = dword()
                    owner(hwnd, c.byref(pid))
                    if pid.value == proc.pid and is_visible(hwnd):
                        visible = True
                    return True

                end = time.monotonic() + timeout
                while True:
                    result = wait(proc.process, 25)
                    if stdout.stat().st_size + stderr.stat().st_size > _LOG_LIMIT:
                        raise SliceError("diagnostic_limit", "Slicer output exceeded its diagnostic limit.")
                    _checked(result in (0, 258))
                    _checked(enum_windows(check_window, 0))
                    if visible:
                        raise SliceError("unexpected_gui", "The slicer opened a visible window instead of running headlessly.")
                    if result == 0:
                        break
                    if time.monotonic() >= end:
                        raise SliceError("slice_timeout", "The slicer did not exit within its time limit.")
                code = dword()
                _checked(exit_code(proc.process, c.byref(code)))
            return {"exitCode": code.value, "stdout": stdout.read_bytes().decode("utf-8", "replace"),
                    "stderr": stderr.read_bytes().decode("utf-8", "replace"), "visibleWindow": False}
        finally:
            if job:
                close_handle(job)
            if proc.process:
                if wait(proc.process, 0) != 0:
                    # Also covers failed Job Object assignment before the process was resumed.
                    terminate(proc.process, 1)
                    wait(proc.process, 5000)
                close_handle(proc.thread)
                close_handle(proc.process)
            delete_attrs(attrs)
    finally:
        if sid_text:
            local_free(c.cast(sid_text, ptr))
        free_sid(sid)
        if delete_profile(profile_name) != 0:
            raise OSError("Could not clean up temporary AppContainer profile")
