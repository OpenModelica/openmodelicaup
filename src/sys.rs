//! What differs between the operating systems.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Points `link` at the directory `target`: a junction on Windows, which needs
/// no privilege, and a relative symbolic link elsewhere.
#[cfg(unix)]
pub fn replace_link(link: &Path, target: &Path) -> io::Result<()> {
    let target = link
        .parent()
        .and_then(|p| target.strip_prefix(p).ok())
        .unwrap_or(target);
    let tmp = link.with_extension("new");
    let _ = fs::remove_file(&tmp);
    std::os::unix::fs::symlink(target, &tmp)?;
    fs::rename(&tmp, link)
}

#[cfg(windows)]
pub fn replace_link(link: &Path, target: &Path) -> io::Result<()> {
    match fs::remove_dir(link) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    fs::create_dir(link)?;
    junction(link, target).inspect_err(|_| {
        let _ = fs::remove_dir(link);
    })
}

/// Deletes the link that replace_link made.
pub fn remove_link(link: &Path) -> io::Result<()> {
    if cfg!(windows) {
        fs::remove_dir(link)
    } else {
        fs::remove_file(link)
    }
}

/// Makes the empty directory `link` a junction to the absolute `target`.
#[cfg(windows)]
fn junction(link: &Path, target: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT;
    use windows_sys::Win32::System::SystemServices::IO_REPARSE_TAG_MOUNT_POINT;

    let target = target.as_os_str().to_string_lossy();
    let target = target.strip_prefix(r"\\?\").unwrap_or(&target);
    let print: Vec<u16> = target.encode_utf16().collect();
    let substitute: Vec<u16> = r"\??\".encode_utf16().chain(print.iter().copied()).collect();
    let len = |n: usize| u16::try_from(n).map_err(|_| io::Error::other("junction target too long"));
    let names = 2 * (substitute.len() + 1 + print.len() + 1);
    // REPARSE_DATA_BUFFER with a MountPointReparseBuffer.
    let header = [
        len(8 + names)?,
        0,
        0,
        len(2 * substitute.len())?,
        len(2 * (substitute.len() + 1))?,
        len(2 * print.len())?,
    ];
    let mut buffer = IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes().to_vec();
    for &v in header.iter().chain(&substitute).chain(&[0]).chain(&print).chain(&[0]) {
        buffer.extend(v.to_le_bytes());
    }

    let wide: Vec<u16> = link.as_os_str().encode_wide().chain([0]).collect();
    let flags = FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS;
    let raw = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_WRITE,
            0,
            std::ptr::null(),
            OPEN_EXISTING,
            flags,
            std::ptr::null_mut(),
        )
    };
    if raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut returned = 0;
    let ok = unsafe {
        DeviceIoControl(
            handle.as_raw_handle(),
            FSCTL_SET_REPARSE_POINT,
            buffer.as_ptr().cast(),
            buffer.len() as u32,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Whether a running program was started from below `dir`, also through a
/// link: Windows names the program file with junctions resolved.
#[cfg(windows)]
pub fn in_use(dir: &Path) -> bool {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::ProcessStatus::EnumProcesses;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };

    let prefix = format!("{}\\", dir.display()).to_lowercase();
    let mut pids = vec![0u32; 1024];
    loop {
        let size = (4 * pids.len()) as u32;
        let mut used = 0;
        if unsafe { EnumProcesses(pids.as_mut_ptr(), size, &mut used) } == 0 {
            return false;
        }
        if used < size {
            pids.truncate(used as usize / 4);
            break;
        }
        pids.resize(2 * pids.len(), 0);
    }
    pids.into_iter().any(|pid| {
        let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if raw.is_null() {
            return false;
        }
        let process = unsafe { OwnedHandle::from_raw_handle(raw) };
        let mut name = vec![0u16; 32768];
        let mut len = name.len() as u32;
        let ok = unsafe {
            QueryFullProcessImageNameW(process.as_raw_handle(), PROCESS_NAME_WIN32, name.as_mut_ptr(), &mut len)
        };
        ok != 0
            && String::from_utf16_lossy(&name[..len as usize])
                .to_lowercase()
                .starts_with(&prefix)
    })
}

#[cfg(target_os = "linux")]
pub fn in_use(dir: &Path) -> bool {
    let (Ok(dir), Ok(processes)) = (fs::canonicalize(dir), fs::read_dir("/proc")) else {
        return false;
    };
    processes
        .flatten()
        .any(|p| fs::read_link(p.path().join("exe")).is_ok_and(|exe| exe.starts_with(&dir)))
}

/// The path that process `pid` was started with, as it was given.
#[cfg(target_os = "macos")]
fn started_as(pid: libc::pid_t) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let mut name = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    // The number of arguments, the path and a NUL, then the arguments and the
    // environment. A buffer that is too small gets the end of that.
    let mut max: libc::c_int = 0;
    let mut size = size_of_val(&max);
    let (argmax, buffer) = (&mut [libc::CTL_KERN, libc::KERN_ARGMAX], (&raw mut max).cast());
    if unsafe { libc::sysctl(argmax.as_mut_ptr(), 2, buffer, &mut size, std::ptr::null_mut(), 0) } != 0 {
        return None;
    }
    let mut args = vec![0u8; usize::try_from(max).ok()?];
    let mut size = args.len();
    let (len, buffer) = (name.len() as libc::c_uint, args.as_mut_ptr().cast());
    if unsafe { libc::sysctl(name.as_mut_ptr(), len, buffer, &mut size, std::ptr::null_mut(), 0) } != 0 {
        return None;
    }
    let path = args.get(size_of::<libc::c_int>()..size)?;
    let path = &path[..path.iter().position(|&b| b == 0)?];
    Some(std::ffi::OsString::from_vec(path.to_vec()).into())
}

/// The versions share unchanged programs as hard links, and macOS names the
/// program of a process by any of its links: the last one that was looked up.
/// So the path that the process was started with decides, if it is below the
/// directory of the versions. Otherwise, e.g. through the link `current`, each
/// version that shares the program counts.
#[cfg(target_os = "macos")]
pub fn in_use(dir: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    use std::path::Component;

    let given = dir;
    let Ok(dir) = fs::canonicalize(given) else { return false };
    let (Some(versions), Some(name)) = (dir.parent(), dir.file_name()) else {
        return false;
    };
    let version = |path: &Path| {
        let below = (path.strip_prefix(versions).ok()).or_else(|| path.strip_prefix(given.parent()?).ok())?;
        let mut parts = below.components();
        let Component::Normal(first) = parts.next()? else {
            return None;
        };
        (parts.all(|c| matches!(c, Component::Normal(_))) && !versions.join(first).is_symlink())
            .then(|| first.to_owned())
    };
    let same_file = |a: &Path, b: &Path| match (fs::metadata(a), fs::metadata(b)) {
        (Ok(a), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
        _ => false,
    };
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    let mut pids = vec![0 as libc::pid_t; count.max(0) as usize + 64];
    let size = (pids.len() * size_of::<libc::pid_t>()) as libc::c_int;
    let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size) };
    pids.truncate(count.max(0) as usize);
    pids.into_iter().any(|pid| {
        let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        let len = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
        if len <= 0 {
            return false;
        }
        let path = Path::new(std::ffi::OsStr::from_bytes(&path[..len as usize]));
        let Ok(below) = path.strip_prefix(versions) else {
            return false;
        };
        if let Some(version) = started_as(pid).and_then(|p| version(&p)) {
            return version == name;
        }
        let mut parts = below.components();
        parts.next().is_some_and(|v| v.as_os_str() == name) || same_file(path, &dir.join(parts.as_path()))
    })
}

#[cfg(target_os = "freebsd")]
pub fn in_use(dir: &Path) -> bool {
    use libc::{CTL_KERN, KERN_PROC, KERN_PROC_PATHNAME, KERN_PROC_PROC, kinfo_proc};
    use std::os::unix::ffi::OsStrExt;

    fn sysctl<T>(name: &[libc::c_int], out: &mut Vec<T>) -> io::Result<()> {
        let mut size = out.capacity() * size_of::<T>();
        let (len, buffer) = (name.len() as libc::c_uint, out.as_mut_ptr().cast());
        if unsafe { libc::sysctl(name.as_ptr(), len, buffer, &mut size, std::ptr::null(), 0) } != 0 {
            return Err(io::Error::last_os_error());
        }
        unsafe { out.set_len(size / size_of::<T>()) };
        Ok(())
    }

    let Ok(dir) = fs::canonicalize(dir) else { return false };
    let mut processes: Vec<kinfo_proc> = Vec::with_capacity(1024);
    while let Err(e) = sysctl(&[CTL_KERN, KERN_PROC, KERN_PROC_PROC], &mut processes) {
        if e.raw_os_error() != Some(libc::ENOMEM) {
            return false;
        }
        processes.reserve(2 * processes.capacity());
    }
    processes.iter().any(|p| {
        let mut path: Vec<u8> = Vec::with_capacity(libc::PATH_MAX as usize);
        sysctl(&[CTL_KERN, KERN_PROC, KERN_PROC_PATHNAME, p.ki_pid], &mut path).is_ok()
            && Path::new(std::ffi::OsStr::from_bytes(path.strip_suffix(&[0]).unwrap_or(&path))).starts_with(&dir)
    })
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos", target_os = "freebsd")))]
pub fn in_use(_dir: &Path) -> bool {
    false
}

/// Makes the symbolic link `link` to `target` of a tree.
#[cfg(unix)]
pub fn symlink(target: &str, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
pub fn symlink(_target: &str, _link: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "symbolic links are not supported on Windows",
    ))
}

/// The line that marks a launcher, so that only launchers get replaced.
pub const LAUNCHER: &str = "openmodelicaup launcher";

/// The name of the program at `path` if it gets a launcher: an executable file
/// on Unix, an .exe on Windows.
#[cfg(unix)]
pub fn program(path: &Path) -> Option<String> {
    use std::os::unix::fs::PermissionsExt;
    let md = fs::metadata(path).ok()?;
    (md.is_file() && md.permissions().mode() & 0o111 != 0).then_some(path.file_name()?.to_str()?.to_owned())
}

#[cfg(windows)]
pub fn program(path: &Path) -> Option<String> {
    let exe = path.extension()?.eq_ignore_ascii_case("exe") && path.is_file();
    exe.then_some(path.file_stem()?.to_str()?.to_owned())
}

/// The file name and text of the launcher `name`, which runs `program` of
/// the tree `home` by its real path. Scripts rather than links: a program
/// that finds its home from the path it was started as gets its own.
#[cfg(unix)]
pub fn launcher(name: &str, _home: &Path, program: &Path) -> Option<(String, String)> {
    let program = program.to_str()?.replace('\'', r"'\''");
    Some((
        name.to_owned(),
        format!("#!/bin/sh\n# {LAUNCHER}\nexec '{program}' \"$@\"\n"),
    ))
}

/// On Windows, the launcher also sets OPENMODELICAHOME: the installer sets it
/// for all programs, and the C omc of the releases reads it before its path.
/// A batch file waits for a GUI program, and its console stays open with it:
/// `start` does not wait.
#[cfg(windows)]
pub fn launcher(name: &str, home: &Path, program: &Path) -> Option<(String, String)> {
    let quote = |p: &Path| Some(p.to_str()?.replace('%', "%%"));
    let text = format!(
        "@echo off\r\nrem {LAUNCHER}\r\nsetlocal\r\nset \"OPENMODELICAHOME={}\"\r\n{}\"{}\" %*\r\n",
        quote(home)?,
        if gui(program) { "start \"\" " } else { "" },
        quote(program)?
    );
    Some((format!("{name}.cmd"), text))
}

/// Whether the subsystem in the PE header of `exe` is Windows GUI.
#[cfg(windows)]
fn gui(exe: &Path) -> bool {
    use std::io::Read;
    let mut header = Vec::new();
    if fs::File::open(exe)
        .and_then(|f| f.take(4096).read_to_end(&mut header))
        .is_err()
    {
        return false;
    }
    let bytes = |at: usize, n: usize| header.get(at..at + n);
    let Some(pe) = bytes(0x3c, 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize) else {
        return false;
    };
    const IMAGE_SUBSYSTEM_WINDOWS_GUI: u16 = 2;
    bytes(pe, 4) == Some(b"PE\0\0") && bytes(pe + 0x5c, 2) == Some(&IMAGE_SUBSYSTEM_WINDOWS_GUI.to_le_bytes())
}

/// Writes the launcher `path` through a rename, so that a launcher never runs
/// half written.
pub fn write_launcher(path: &Path, text: &str) -> io::Result<()> {
    let tmp = path.with_file_name(format!(
        ".{}.tmp",
        path.file_name().unwrap_or_default().to_string_lossy()
    ));
    fs::write(&tmp, text)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755))?;
    }
    fs::rename(&tmp, path)
}

/// Replaces the running program `exe` with `data`. Windows does not let a
/// running program be written or deleted, but it lets it be renamed: the old
/// one moves aside, and remove_old_exe deletes it at the next start.
pub fn replace_exe(exe: &Path, data: &[u8]) -> io::Result<()> {
    let new = aside(exe, "new");
    fs::write(&new, data)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&new, fs::Permissions::from_mode(0o755))?;
    }
    if cfg!(windows) {
        let old = aside(exe, "old");
        let _ = fs::remove_file(&old);
        fs::rename(exe, &old)?;
        if let Err(e) = fs::rename(&new, exe) {
            let _ = fs::rename(&old, exe);
            return Err(e);
        }
        return Ok(());
    }
    fs::rename(&new, exe)
}

fn aside(exe: &Path, what: &str) -> PathBuf {
    exe.with_file_name(format!(".openmodelicaup.{what}{}", std::env::consts::EXE_SUFFIX))
}

/// Deletes the program that replace_exe moved aside.
pub fn remove_old_exe(exe: &Path) {
    if cfg!(windows) {
        let _ = fs::remove_file(aside(exe, "old"));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn finds_running_programs() {
        let exe = std::env::current_exe().unwrap();
        assert!(super::in_use(exe.parent().unwrap()));
        assert!(!super::in_use(tempfile::tempdir().unwrap().path()));
    }

    /// Versions share unchanged programs as hard links.
    #[cfg(unix)]
    #[test]
    fn finds_the_version_of_a_shared_program() {
        use std::fs;
        use std::process::{Child, Command};
        struct Running(Child);
        impl Drop for Running {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let start = |path: &std::path::Path| Running(Command::new(path).arg("60").spawn().unwrap());

        let root = tempfile::tempdir().unwrap();
        let [v1, v2, v3] = ["v1", "v2", "v3"].map(|v| root.path().join(v));
        for v in [&v1, &v2, &v3] {
            fs::create_dir(v).unwrap();
        }
        fs::copy("/bin/sleep", v1.join("p")).unwrap();
        fs::hard_link(v1.join("p"), v2.join("p")).unwrap();
        fs::copy("/bin/sleep", v3.join("p")).unwrap();

        let running = start(&v1.join("p"));
        // macOS then names the program of the process by this path.
        fs::File::open(v2.join("p")).unwrap();
        assert!(super::in_use(&v1));
        assert!(!super::in_use(&v2));
        drop(running);
        assert!(!super::in_use(&v1));

        // Through a link that points elsewhere by now.
        let current = root.path().join("current");
        super::replace_link(&current, &v1).unwrap();
        let _running = start(&current.join("p"));
        super::replace_link(&current, &v3).unwrap();
        fs::File::open(v2.join("p")).unwrap();
        assert!(super::in_use(&v1));
        assert!(!super::in_use(&v3));
    }

    #[test]
    fn replaces_a_program() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir
            .path()
            .join(format!("openmodelicaup{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&exe, "old").unwrap();
        super::replace_exe(&exe, b"new").unwrap();
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "new");
        super::remove_old_exe(&exe);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn starts_gui_programs() {
        let system = std::path::PathBuf::from(std::env::var("SystemRoot").unwrap()).join("System32");
        let text = |exe: &str| super::launcher("p", &system, &system.join(exe)).unwrap().1;
        assert!(text("notepad.exe").contains("start \"\" \""));
        assert!(!text("cmd.exe").contains("start"));
    }
}
