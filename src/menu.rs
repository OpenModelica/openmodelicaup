//! The programs of a version that have a menu entry, and the entries of the
//! current version in the menu of the desktop. On Linux and Windows they are
//! the desktop entries in share/applications of the tree, which become
//! desktop entries in ~/.local/share/applications or shortcuts in the Start
//! menu; on macOS the .app bundles of the tree, linked into ~/Applications.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub struct Entry {
    /// The name of the desktop entry file, or of the bundle.
    pub file: String,
    pub name: String,
    pub program: PathBuf,
    /// The arguments of Exec, with its field codes such as %f.
    pub args: Vec<String>,
    pub terminal: bool,
    #[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
    pub icon: Option<PathBuf>,
    #[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
    lines: Vec<String>,
}

/// The GUI clients of the trees that have no desktop entries.
const CLIENTS: [&str; 3] = ["OMEdit", "OMNotebook", "OMShell"];

/// The programs of the tree `home` with a menu entry.
pub fn entries(home: &Path) -> Vec<Entry> {
    if cfg!(target_os = "macos") {
        return bundles(home);
    }
    let dir = home.join("share").join("applications");
    let mut files: Vec<(String, String)> = fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let file = e.file_name().into_string().ok()?;
            let text = fs::read_to_string(e.path()).ok()?;
            file.ends_with(".desktop").then_some((file, text))
        })
        .collect();
    if files.is_empty() {
        files = (CLIENTS.iter())
            .map(|c| {
                let text = format!("[Desktop Entry]\nType=Application\nName={c}\nExec={c}\nTerminal=false\n");
                (format!("openmodelica-{}.desktop", c.to_lowercase()), text)
            })
            .collect();
    }
    files.sort();
    files
        .iter()
        .filter_map(|(file, text)| parse(home, file, text))
        .collect()
}

fn parse(home: &Path, file: &str, text: &str) -> Option<Entry> {
    let mut values = HashMap::new();
    let mut group = "";
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            group = line;
        } else if group == "[Desktop Entry]"
            && let Some((key, value)) = line.split_once('=')
        {
            values.insert(key.trim(), value.trim());
        }
    }
    let is = |key: &str, value: &str| values.get(key) == Some(&value);
    if !is("Type", "Application") || is("NoDisplay", "true") || is("Hidden", "true") {
        return None;
    }
    let mut exec = values.get("Exec")?.split_whitespace();
    let program = (home.join("bin")).join(format!("{}{}", exec.next()?, std::env::consts::EXE_SUFFIX));
    if !program.is_file() {
        return None;
    }
    let icon = values.get("Icon").and_then(|name| {
        let pixmaps = home.join("share").join("pixmaps");
        let mut found = ["png", "svg", "xpm"].map(|ext| pixmaps.join(format!("{name}.{ext}")));
        found.iter_mut().find(|p| p.is_file()).map(std::mem::take)
    });
    Some(Entry {
        file: file.to_owned(),
        name: values.get("Name")?.to_string(),
        program,
        args: exec.map(str::to_owned).collect(),
        terminal: is("Terminal", "true"),
        icon,
        lines: text.lines().map(str::to_owned).collect(),
    })
}

fn bundles(home: &Path) -> Vec<Entry> {
    let mut out: Vec<Entry> = (fs::read_dir(home).into_iter().flatten().flatten())
        .filter_map(|e| {
            let file = e.file_name().into_string().ok()?;
            let name = file.strip_suffix(".app")?.to_owned();
            Some(Entry {
                file,
                name,
                program: e.path(),
                args: Vec::new(),
                terminal: false,
                icon: None,
                lines: Vec::new(),
            })
        })
        .collect();
    out.sort_by(|a, b| a.file.cmp(&b.file));
    out
}

/// Starts the program of `entry` of the tree `home`, without waiting for it.
pub fn start(home: &Path, entry: &Entry) -> io::Result<()> {
    use std::process::{Command, Stdio};
    let mut command = if cfg!(target_os = "macos") {
        let mut open = Command::new("open");
        open.arg("-n").arg(&entry.program);
        open
    } else {
        let mut program = Command::new(&entry.program);
        program.args(entry.args.iter().filter(|a| !(a.len() == 2 && a.starts_with('%'))));
        program
    };
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    command.env("OPENMODELICAHOME", home);
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command.spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Where the entries of the current version go.
pub fn dir() -> Option<PathBuf> {
    let env = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    match std::env::consts::OS {
        "windows" => Some(env("APPDATA")?.join(r"Microsoft\Windows\Start Menu\Programs\OpenModelica (openmodelicaup)")),
        "macos" => Some(env("HOME")?.join("Applications")),
        _ => Some(
            env("XDG_DATA_HOME")
                .or_else(|| Some(env("HOME")?.join(".local").join("share")))?
                .join("applications"),
        ),
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
const PREFIX: &str = "openmodelicaup-";

/// Makes `entries` the entries in `dir`: desktop entries that start the
/// programs by their real path, named openmodelicaup-<file>. Deletes the
/// other entries that it wrote.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn install(dir: &Path, entries: &[Entry], _root: &Path) -> io::Result<()> {
    let mut wanted = HashMap::new();
    for e in entries {
        if let Some(text) = desktop_entry(e) {
            wanted.insert(format!("{PREFIX}{}", e.file), text);
        }
    }
    if let Ok(files) = fs::read_dir(dir) {
        for path in files.flatten().map(|f| f.path()) {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            if name.starts_with(PREFIX) && name.ends_with(".desktop") && !wanted.contains_key(name) {
                fs::remove_file(&path)?;
            }
        }
    }
    if wanted.is_empty() {
        return Ok(());
    }
    fs::create_dir_all(dir)?;
    for (name, text) in wanted {
        let path = dir.join(name);
        if fs::read_to_string(&path).is_ok_and(|t| t == text) {
            continue;
        }
        crate::sys::write_launcher(&path, &text)?;
    }
    Ok(())
}

/// The desktop entry of `e` with absolute paths; None for a path that the
/// Exec key cannot quote.
#[cfg(all(unix, not(target_os = "macos")))]
fn desktop_entry(e: &Entry) -> Option<String> {
    let plain = |p: &Path| {
        p.to_str()
            .filter(|s| !s.contains(['"', '`', '$', '\\', '%', '\n']))
            .map(str::to_owned)
    };
    let program = plain(&e.program)?;
    let exec = std::iter::once(format!("\"{program}\"")).chain(e.args.iter().cloned());
    let exec = exec.collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    for line in &e.lines {
        let line = match line.split_once('=').map(|(k, _)| k.trim()) {
            Some("Exec") => format!("Exec={exec}"),
            Some("TryExec") => format!("TryExec={program}"),
            Some("Icon") => match e.icon.as_deref().and_then(plain) {
                Some(icon) => format!("Icon={icon}"),
                None => line.clone(),
            },
            _ => line.clone(),
        };
        out += &line;
        out.push('\n');
    }
    Some(out)
}

/// Makes `entries` the shortcuts in the Start menu folder `dir`, which
/// openmodelicaup owns. PowerShell writes them, only when they change.
#[cfg(windows)]
pub fn install(dir: &Path, entries: &[Entry], root: &Path) -> io::Result<()> {
    let lines: Vec<String> = (entries.iter())
        .map(|e| {
            let args: Vec<&str> = (e.args.iter())
                .map(String::as_str)
                .filter(|a| !(a.len() == 2 && a.starts_with('%')))
                .collect();
            format!(
                "{}|{}|{}",
                e.name.replace(['|', '\\', '/', ':'], " "),
                e.program.display(),
                args.join(" ")
            )
        })
        .collect();
    if lines.is_empty() && !dir.exists() {
        return Ok(());
    }
    let state = root.join("menu");
    let text = lines.join("\n");
    if fs::read_to_string(&state).is_ok_and(|t| t == text) && (lines.is_empty() || dir.is_dir()) {
        return Ok(());
    }
    let script = "$d = $env:OPENMODELICAUP_MENU; \
                  if (Test-Path $d) { Get-ChildItem $d -Filter *.lnk | Remove-Item }; \
                  $l = $env:OPENMODELICAUP_ENTRIES -split \"`n\" | Where-Object { $_ }; \
                  if ($l) { New-Item -ItemType Directory -Force $d | Out-Null } elseif (Test-Path $d) { Remove-Item $d }; \
                  $w = New-Object -ComObject WScript.Shell; \
                  foreach ($e in $l) { $f = $e -split '\\|'; $s = $w.CreateShortcut(\"$d\\$($f[0]).lnk\"); \
                  $s.TargetPath = $f[1]; $s.Arguments = $f[2]; $s.WorkingDirectory = Split-Path $f[1]; $s.Save() }";
    let status = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("OPENMODELICAUP_MENU", dir)
        .env("OPENMODELICAUP_ENTRIES", &text)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .status()?;
    if !status.success() {
        return Err(io::Error::other("PowerShell could not write the shortcuts"));
    }
    fs::write(state, text)
}

/// Makes `entries` the links in `dir` (~/Applications) to the bundles of the
/// current version. A bundle that is not a link into the versions of `root`
/// stays.
#[cfg(target_os = "macos")]
pub fn install(dir: &Path, entries: &[Entry], root: &Path) -> io::Result<()> {
    let versions = root.join("versions");
    let ours = |path: &Path| fs::read_link(path).is_ok_and(|t| t.starts_with(&versions));
    if let Ok(files) = fs::read_dir(dir) {
        for path in files.flatten().map(|f| f.path()) {
            if ours(&path)
                && !entries
                    .iter()
                    .any(|e| fs::read_link(&path).is_ok_and(|t| t == e.program))
            {
                fs::remove_file(&path)?;
            }
        }
    }
    for e in entries {
        let link = dir.join(&e.file);
        if fs::read_link(&link).is_ok_and(|t| t == e.program) {
            continue;
        }
        if link.symlink_metadata().is_ok() && !ours(&link) {
            continue;
        }
        fs::create_dir_all(dir)?;
        let _ = fs::remove_file(&link);
        std::os::unix::fs::symlink(&e.program, &link)?;
    }
    Ok(())
}

#[cfg(all(test, unix, not(target_os = "macos")))]
mod tests {
    use super::*;

    fn tree(entries: &[(&str, &str)]) -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        for dir in ["bin", "share/applications", "share/pixmaps"] {
            fs::create_dir_all(home.path().join(dir)).unwrap();
        }
        for p in ["OMEdit", "OMShell"] {
            fs::write(home.path().join("bin").join(p), "").unwrap();
        }
        fs::write(home.path().join("share/pixmaps/openmodelica-omedit.png"), "").unwrap();
        for (file, text) in entries {
            fs::write(home.path().join("share/applications").join(file), text).unwrap();
        }
        home
    }

    const OMEDIT: &str = "[Desktop Entry]\nType=Application\nName=OMEdit\nTryExec=OMEdit\nExec=OMEdit %f\n\
                          Icon=openmodelica-omedit\nTerminal=false\n";

    #[test]
    fn reads_the_entries() {
        let missing = "[Desktop Entry]\nType=Application\nName=OMNotebook\nExec=OMNotebook %f\n";
        let hidden = "[Desktop Entry]\nType=Application\nName=OMShell\nExec=OMShell\nNoDisplay=true\n";
        let home = tree(&[
            ("openmodelica-omedit.desktop", OMEDIT),
            ("openmodelica-omnotebook.desktop", missing),
            ("openmodelica-omshell.desktop", hidden),
        ]);
        let entries = entries(home.path());
        assert_eq!(entries.len(), 1);
        let e = &entries[0];
        assert_eq!(
            (e.name.as_str(), e.args.as_slice()),
            ("OMEdit", ["%f".to_owned()].as_slice())
        );
        assert_eq!(e.program, home.path().join("bin/OMEdit"));
        assert_eq!(
            e.icon.as_deref(),
            Some(home.path().join("share/pixmaps/openmodelica-omedit.png").as_path())
        );

        let old = tree(&[]);
        let names: Vec<String> = entries_names(old.path());
        assert_eq!(names, ["OMEdit", "OMShell"]);
    }

    fn entries_names(home: &Path) -> Vec<String> {
        entries(home).into_iter().map(|e| e.name).collect()
    }

    #[test]
    fn installs_the_entries() {
        let home = tree(&[("openmodelica-omedit.desktop", OMEDIT)]);
        let menu = tempfile::tempdir().unwrap();
        fs::write(menu.path().join("openmodelicaup.desktop"), "gui").unwrap();
        fs::write(menu.path().join("openmodelicaup-old.desktop"), "old").unwrap();
        install(menu.path(), &entries(home.path()), home.path()).unwrap();
        let text = fs::read_to_string(menu.path().join("openmodelicaup-openmodelica-omedit.desktop")).unwrap();
        let bin = home.path().join("bin/OMEdit");
        assert!(text.contains(&format!("\nExec=\"{}\" %f\n", bin.display())), "{text}");
        assert!(text.contains(&format!("\nTryExec={}\n", bin.display())), "{text}");
        assert!(text.contains("/share/pixmaps/openmodelica-omedit.png\n"), "{text}");
        assert!(menu.path().join("openmodelicaup.desktop").exists());
        assert!(!menu.path().join("openmodelicaup-old.desktop").exists());
        install(menu.path(), &[], home.path()).unwrap();
        assert_eq!(fs::read_dir(menu.path()).unwrap().count(), 1);
    }
}
