//! What differs between the operating systems.

use std::fs;
use std::io;
use std::path::Path;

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

#[cfg(target_os = "macos")]
pub fn in_use(dir: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(dir) = fs::canonicalize(dir) else { return false };
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    let mut pids = vec![0 as libc::pid_t; count.max(0) as usize + 64];
    let size = (pids.len() * size_of::<libc::pid_t>()) as libc::c_int;
    let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size) };
    pids.truncate(count.max(0) as usize);
    pids.into_iter().any(|pid| {
        let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        let len = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
        len > 0 && Path::new(std::ffi::OsStr::from_bytes(&path[..len as usize])).starts_with(&dir)
    })
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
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

#[cfg(test)]
mod tests {
    #[test]
    fn finds_running_programs() {
        let exe = std::env::current_exe().unwrap();
        assert!(super::in_use(exe.parent().unwrap()));
        assert!(!super::in_use(tempfile::tempdir().unwrap().path()));
    }
}
