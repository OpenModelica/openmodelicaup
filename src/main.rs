mod elf;
mod fetch;
mod gui;
mod manifest;
mod menu;
mod report;
mod settings;
mod store;
mod sys;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

use manifest::{Build, Index, Manifest};
use report::Stderr;
use settings::Settings;
use store::{Kind, Store};

const INDEX: &str = "https://build.openmodelica.org/omc/builds/channels.json";
/// Where self update, install.sh and install.ps1 find the newest release;
/// $OPENMODELICAUP_DOWNLOAD replaces it.
const RELEASES: &str = "https://github.com/OpenModelica/openmodelicaup/releases/latest/download";

const USAGE: &str = "\
usage: openmodelicaup [--root DIR] [--index URL] COMMAND

Installs OpenModelica builds side by side below DIR and keeps the link
DIR/current to one of them: the one that default chose, else the newest
release. A new build writes only the files that differ from the installed
builds. DIR/bin has a launcher for each program: NAME-CHANNEL, e.g.
omc-latest, runs the newest version of CHANNEL that has the program, and
NAME the current version.

commands:
  update [CHANNEL [VERSION]] [--cli | --gui] [--keep N] [--force]
      Install the newest build of CHANNEL, e.g. latest or 1.27, or its
      build VERSION, which channels CHANNEL lists. --cli
      selects the build without the GUI clients, which is also used when
      the channel has no other for this computer, or when on Linux only
      that one finds the glibc and libstdc++ versions that it needs.
      --force installs the build without that check. Without CHANNEL,
      update the channel of the current version (latest if none), of the
      same kind; --gui selects the build with the GUI clients instead of
      the one without. Delete the older versions of the channel but the N
      newest (default: keep in the settings file, else 3), but not with
      VERSION.
  list
      List the installed versions; * marks the current one.
  gui
      Open a window to install, update, remove and start the versions.
  default NAME | default --unset
      Make version NAME current, or the newest version of channel NAME, also
      after updates. --unset goes back to the newest release (a version of
      numbers only, as v1.27.2), or the newest build if there is none.
  remove NAME
      Delete version NAME, or all versions of channel NAME.
  channels [CHANNEL]
      List the channels that have a build for this computer, or the
      builds of CHANNEL that the server keeps, newest first. A build that
      needs newer glibc or libstdc++ versions than this computer has says
      so, in red on a terminal.
  self install
      Copy this program to DIR/bin, next to the launchers, and add gui to
      the menu of the desktop (Linux) or the Start menu (Windows).
      install.sh and install.ps1 of the releases use it.
  self update
      Replace this program with the one of the newest release, if they
      differ.
  settings [KEY VALUE | KEY --unset]
      Show the settings, or change one in the settings file: root, index
      or keep.
  manifest ZIP [--zip-url URL] [--build-version VERSION] [-o FILE]
      Write the manifest of ZIP to FILE (default ZIP.manifest.json). URL is
      where the zip is served, relative to the manifest (default: its name).
      VERSION names the install directory (default: the time). The file
      .hardlinks in the zip lists the symbolic links that get installed as
      hard links, one path per line.

options:
  --root DIR   default: $OPENMODELICAUP_HOME, else root in the settings file,
               else %LOCALAPPDATA%\\Programs\\OpenModelica (Windows),
               ~/Library/Application Support/OpenModelica (macOS) or
               ~/.local/share/OpenModelica
  --index URL  the channel index; default: $OPENMODELICAUP_INDEX, else index in
               the settings file, else
               https://build.openmodelica.org/omc/builds/channels.json

The settings file is $OPENMODELICAUP_SETTINGS, else openmodelicaup\\settings.json
in %APPDATA% (Windows), ~/Library/Application Support (macOS) or ~/.config.
";

/// The names of this computer's platform in the channel index, best first.
pub fn platforms() -> Vec<String> {
    let arch = std::env::consts::ARCH;
    match std::env::consts::OS {
        "macos" => vec!["macos-universal".to_owned(), format!("{arch}-macos")],
        os => vec![format!("{arch}-{os}")],
    }
}

fn channels(index_url: &str, channel: Option<&str>) -> Result<()> {
    use std::io::IsTerminal;
    let index = Index::parse(&fetch::get(&fetch::agent(), index_url)?)?;
    let system = elf::system();
    let color = std::io::stdout().is_terminal() && env("NO_COLOR").is_none();
    let (lines, unmet) = match channel {
        Some(channel) => build_lines(&index, channel, &system, color)?,
        None => channel_lines(&index, &system, color),
    };
    for line in lines {
        println!("{line}");
    }
    if unmet {
        let have: Vec<String> = system.iter().map(|(prefix, v)| format!("{prefix} {v}")).collect();
        eprintln!(
            "The builds that need more do not run on this computer, which has {}; update --force installs them anyway.",
            have.join(", ")
        );
    }
    Ok(())
}

/// The channels with builds for this computer, and those builds.
pub fn builds_here(index: &Index) -> Vec<(&str, Vec<(&str, &Build)>)> {
    let platforms = platforms();
    let here = |key: &&String| platforms.iter().any(|p| key.strip_suffix("-cli").unwrap_or(key) == p);
    (index.channels.iter())
        .map(|(channel, builds)| {
            let mine = builds.iter().filter(|(key, _)| here(key));
            (
                channel.as_str(),
                mine.map(|(key, build)| (key.as_str(), build)).collect::<Vec<_>>(),
            )
        })
        .filter(|(_, builds)| !builds.is_empty())
        .collect()
}

/// `text` for `build`, with what it needs that `system` does not have, in
/// red with `color`; and whether it needs something.
fn needs(text: String, build: &Build, system: &elf::Versions, color: bool) -> (String, bool) {
    let unmet = build.unmet(system);
    if unmet.is_empty() {
        return (text, false);
    }
    let needs: Vec<String> = unmet.iter().map(|(prefix, v)| format!("{prefix} {v}")).collect();
    let text = format!("{text} (needs {})", needs.join(", "));
    (if color { format!("\x1b[31m{text}\x1b[0m") } else { text }, true)
}

/// A line for each channel with the builds for this computer, and whether a
/// build needs glibc or libstdc++ versions that `system` does not have. Such
/// a build says what it needs, in red with `color`.
fn channel_lines(index: &Index, system: &elf::Versions, color: bool) -> (Vec<String>, bool) {
    let (mut lines, mut any) = (Vec::new(), false);
    for (channel, builds) in builds_here(index) {
        let mut mine = Vec::new();
        for (key, build) in builds {
            let (text, unmet) = needs(format!("{key} {}", build.version), build, system, color);
            any |= unmet;
            mine.push(text);
        }
        lines.push(format!("{channel}: {}", mine.join(", ")));
    }
    (lines, any)
}

/// A line for each version of `channel` that the server keeps, newest
/// first, with its builds for this computer, as channel_lines.
fn build_lines(index: &Index, channel: &str, system: &elf::Versions, color: bool) -> Result<(Vec<String>, bool)> {
    let builds = (builds_here(index).into_iter())
        .find(|(c, _)| *c == channel)
        .with_context(|| format!("channel {channel} has no build for this computer"))?
        .1;
    let (mut versions, mut any): (Vec<(&str, Vec<String>)>, bool) = (Vec::new(), false);
    for (key, build) in builds {
        for b in std::iter::once(build).chain(&build.older) {
            let (text, unmet) = needs(key.to_owned(), b, system, color);
            any |= unmet;
            match versions.iter_mut().find(|(v, _)| *v == b.version) {
                Some((_, keys)) => keys.push(text),
                None => versions.push((&b.version, vec![text])),
            }
        }
    }
    versions.sort_by_cached_key(|(v, _)| std::cmp::Reverse(store::Version::parse(v)));
    let lines = (versions.into_iter())
        .map(|(v, keys)| format!("{v}: {}", keys.join(", ")))
        .collect();
    Ok((lines, any))
}

fn manifest(zip: &Path, zip_url: Option<&str>, version: Option<&str>, out: Option<PathBuf>) -> Result<()> {
    let zip_url = match zip_url {
        Some(url) => url,
        None => zip
            .file_name()
            .and_then(|n| n.to_str())
            .context("the zip has no file name")?,
    };
    let manifest = Manifest::of_zip(zip, zip_url, version)?;
    let out = out.unwrap_or_else(|| PathBuf::from(format!("{}.manifest.json", zip.display())));
    std::fs::write(&out, serde_json::to_vec(&manifest)?).with_context(|| format!("cannot write {}", out.display()))
}

/// A setting: the first of the values that is set, else the default.
struct Picked<T> {
    value: T,
    from: &'static str,
}

fn pick<T, const N: usize>(
    values: [(Option<T>, &'static str); N],
    default: impl FnOnce() -> Result<T>,
) -> Result<Picked<T>> {
    for (value, from) in values {
        if let Some(value) = value {
            return Ok(Picked { value, from });
        }
    }
    Ok(Picked {
        value: default()?,
        from: "default",
    })
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

#[derive(Clone)]
struct Options {
    root: Option<PathBuf>,
    index: Option<String>,
    keep: Option<usize>,
}

impl Options {
    fn root(&self, s: &Settings) -> Result<Picked<PathBuf>> {
        let values = [
            (self.root.clone(), "--root"),
            (env("OPENMODELICAUP_HOME").map(PathBuf::from), "$OPENMODELICAUP_HOME"),
            (s.root.clone(), "settings file"),
        ];
        let mut root = pick(values, settings::default_root)?;
        root.value = std::path::absolute(&root.value)?;
        Ok(root)
    }

    fn index(&self, s: &Settings) -> Result<Picked<String>> {
        let values = [
            (self.index.clone(), "--index"),
            (env("OPENMODELICAUP_INDEX"), "$OPENMODELICAUP_INDEX"),
            (s.index.clone(), "settings file"),
        ];
        pick(values, || Ok(INDEX.to_owned()))
    }

    fn keep(&self, s: &Settings) -> Result<Picked<usize>> {
        pick([(self.keep, "--keep"), (s.keep, "settings file")], || Ok(3))
    }

    fn show(&self, path: Option<&Path>, s: &Settings) -> Result<()> {
        match path {
            Some(path) => println!("settings file: {}", path.display()),
            None => println!("settings file: none (no HOME or APPDATA)"),
        }
        let (root, index, keep) = (self.root(s)?, self.index(s)?, self.keep(s)?);
        println!("root = {} ({})", root.value.display(), root.from);
        println!("index = {} ({})", index.value, index.from);
        println!("keep = {} ({})", keep.value, keep.from);
        Ok(())
    }
}

/// Says how to run the launchers, if their directory is not on the PATH.
fn path_hint(root: &Path) {
    let bin = root.join("bin");
    let Ok(real) = std::fs::canonicalize(&bin) else {
        return;
    };
    let on_path = std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| std::fs::canonicalize(d).is_ok_and(|d| d == real)));
    if on_path {
        return;
    }
    eprintln!(
        "Add {} to PATH to run openmodelicaup, omc, omc-<channel> and the other programs:",
        bin.display()
    );
    let home = std::env::var("HOME").unwrap_or_default();
    let shell = std::env::var("SHELL").unwrap_or_default();
    for command in path_commands(&bin, &home, &shell) {
        eprintln!("  {command}");
    }
}

/// The commands that put `bin` on the PATH, for good and in this shell.
#[cfg(windows)]
fn path_commands(bin: &Path, _home: &str, _shell: &str) -> Vec<String> {
    let bin = bin.display().to_string().replace('\'', "''");
    vec![
        format!(
            "[Environment]::SetEnvironmentVariable('Path', [Environment]::GetEnvironmentVariable('Path', 'User') + ';{bin}', 'User')"
        ),
        format!("$env:Path += ';{bin}'"),
    ]
}

#[cfg(unix)]
fn path_commands(bin: &Path, home: &str, shell: &str) -> Vec<String> {
    let Some(bin) = bin.to_str().filter(|b| !b.contains(['\'', '"', '$', '`', '\\'])) else {
        return Vec::new();
    };
    let bin = match bin.strip_prefix(home) {
        Some(rest) if !home.is_empty() && rest.starts_with('/') => format!("$HOME{rest}"),
        _ => bin.to_owned(),
    };
    let profile = match Path::new(shell).file_name().and_then(|n| n.to_str()) {
        Some("fish") => return vec![format!("fish_add_path \"{bin}\"")],
        Some("bash") if cfg!(target_os = "macos") => "~/.bash_profile",
        Some("bash") => "~/.bashrc",
        Some("zsh") => "~/.zshrc",
        _ => "~/.profile",
    };
    let export = format!("export PATH=\"{bin}:$PATH\"");
    vec![format!("echo '{export}' >> {profile}"), export]
}

/// Copies the program `exe` to `root`/bin through a rename, so that the
/// installed program is never half written.
fn install_self(exe: &Path, root: &Path) -> Result<PathBuf> {
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).with_context(|| format!("cannot create {}", bin.display()))?;
    let name = format!("openmodelicaup{}", std::env::consts::EXE_SUFFIX);
    let dest = bin.join(&name);
    if dest.exists() && std::fs::canonicalize(exe)? == std::fs::canonicalize(&dest)? {
        return Ok(dest);
    }
    let tmp = bin.join(format!(".{name}.tmp"));
    std::fs::copy(exe, &tmp).with_context(|| format!("cannot write {}", tmp.display()))?;
    std::fs::rename(&tmp, &dest).with_context(|| format!("cannot replace {}", dest.display()))?;
    Ok(dest)
}

/// The name of this program in the releases.
fn release_asset() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some("openmodelicaup-x86_64-linux"),
        ("linux", "aarch64") => Some("openmodelicaup-aarch64-linux"),
        ("freebsd", "x86_64") => Some("openmodelicaup-x86_64-freebsd"),
        ("macos", _) => Some("openmodelicaup-macos-universal"),
        ("windows", "x86_64") => Some("openmodelicaup-x86_64-windows.exe"),
        _ => None,
    }
}

/// Replaces this program with the one of the newest release, unless their
/// SHA-256 is the same.
fn self_update() -> Result<()> {
    let asset = release_asset().context("there is no release for this computer")?;
    let url = env("OPENMODELICAUP_DOWNLOAD").unwrap_or_else(|| RELEASES.to_owned());
    let agent = fetch::agent();
    let sums = String::from_utf8(fetch::get(&agent, &format!("{url}/SHA256SUMS"))?)?;
    let expected = sums
        .lines()
        .filter_map(|line| line.split_once(' '))
        .find(|(_, name)| name.trim_start().trim_start_matches('*') == asset)
        .map(|(hash, _)| hash.to_owned())
        .with_context(|| format!("SHA256SUMS has no {asset}"))?;
    let exe = std::env::current_exe().context("cannot find this program")?;
    let old = std::fs::read(&exe).with_context(|| format!("cannot read {}", exe.display()))?;
    if fetch::hex(&Sha256::digest(&old)) == expected {
        eprintln!("openmodelicaup {} is up to date", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let new = fetch::get(&agent, &format!("{url}/{asset}"))?;
    if fetch::hex(&Sha256::digest(&new)) != expected {
        bail!("{asset} does not match SHA256SUMS");
    }
    sys::replace_exe(&exe, &new).with_context(|| format!("cannot replace {}", exe.display()))?;
    let version = std::process::Command::new(&exe).arg("--version").output()?.stdout;
    eprintln!(
        "updated {}: {}",
        exe.display(),
        String::from_utf8_lossy(&version).trim()
    );
    Ok(())
}

/// Adds `openmodelicaup gui` to the menu of the desktop, as `exe` in the
/// desktop entry openmodelicaup.desktop.
#[cfg(all(unix, not(target_os = "macos")))]
fn add_to_menu(exe: &Path) -> Result<Option<PathBuf>> {
    let data = env("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| env("HOME").map(|h| Path::new(&h).join(".local").join("share")));
    let (Some(data), Some(exe)) = (data, exe.to_str()) else {
        return Ok(None);
    };
    if exe.contains(['"', '`', '$', '\\', '%', '\n']) {
        return Ok(None);
    }
    let dir = data.join("applications");
    let path = dir.join("openmodelicaup.desktop");
    let text = format!(
        "[Desktop Entry]\nType=Application\nName=openmodelicaup\nComment=Install and update OpenModelica\n\
         Exec=\"{exe}\" gui\nIcon=system-software-install\nTerminal=false\nCategories=Development;\n"
    );
    std::fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    sys::write_launcher(&path, &text).with_context(|| format!("cannot write {}", path.display()))?;
    Ok(Some(path))
}

/// Adds `openmodelicaup gui` to the Start menu, as a shortcut that
/// PowerShell writes.
#[cfg(windows)]
fn add_to_menu(exe: &Path) -> Result<Option<PathBuf>> {
    let Some(appdata) = env("APPDATA") else {
        return Ok(None);
    };
    let path = Path::new(&appdata).join(r"Microsoft\Windows\Start Menu\Programs\openmodelicaup.lnk");
    let script = "$s = (New-Object -ComObject WScript.Shell).CreateShortcut($env:OPENMODELICAUP_LNK); \
                  $s.TargetPath = $env:OPENMODELICAUP_EXE; $s.Arguments = 'gui'; \
                  $s.Description = 'Install and update OpenModelica'; $s.Save()";
    let status = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("OPENMODELICAUP_LNK", &path)
        .env("OPENMODELICAUP_EXE", exe)
        .stdin(std::process::Stdio::null())
        .status()
        .context("cannot run PowerShell")?;
    if !status.success() {
        bail!("PowerShell could not write {}", path.display());
    }
    Ok(Some(path))
}

#[cfg(target_os = "macos")]
fn add_to_menu(_exe: &Path) -> Result<Option<PathBuf>> {
    Ok(None)
}

/// The store at root, which only update creates.
fn installed(root: &Path) -> Result<Store<'static>> {
    if !root.join("versions").is_dir() {
        bail!("nothing is installed in {}", root.display());
    }
    Store::open(root, &Stderr)
}

fn run() -> Result<()> {
    if let Ok(exe) = std::env::current_exe() {
        sys::remove_old_exe(&exe);
    }
    let mut args = std::env::args().skip(1);
    let mut o = Options {
        root: None,
        index: None,
        keep: None,
    };
    let (mut kind, mut unset, mut force, mut words) = (Kind::Usual, false, false, Vec::new());
    let (mut zip_url, mut build_version, mut out) = (None, None, None);
    while let Some(arg) = args.next() {
        let mut value = |what: &str| args.next().with_context(|| format!("{arg} needs {what}"));
        match arg.as_str() {
            "--root" => o.root = Some(PathBuf::from(value("a directory")?)),
            "--index" => o.index = Some(value("a URL")?),
            "--cli" | "--gui" if kind != Kind::Usual => bail!("use one of --cli and --gui"),
            "--cli" => kind = Kind::Cli,
            "--gui" => kind = Kind::Gui,
            "--keep" => o.keep = Some(value("a number")?.parse().context("--keep needs a number")?),
            "--force" => force = true,
            "--unset" => unset = true,
            "--zip-url" => zip_url = Some(value("a URL")?),
            "--build-version" => build_version = Some(value("a version")?),
            "-o" => out = Some(PathBuf::from(value("a file")?)),
            "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(());
            }
            "-V" | "--version" => {
                println!("openmodelicaup {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            _ if arg.starts_with('-') => bail!("unknown option {arg}\n\n{USAGE}"),
            _ => words.push(arg),
        }
    }
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    if let ["manifest", zip] = words[..] {
        return manifest(Path::new(zip), zip_url.as_deref(), build_version.as_deref(), out);
    }
    let path = settings::path();
    let mut s = Settings::load(path.as_deref())?;
    match (&words[..], unset) {
        (["settings"], false) => o.show(path.as_deref(), &s)?,
        (["settings", key], true) | (["settings", key, _], false) => {
            let path = path.context("cannot find the user's settings directory; set OPENMODELICAUP_SETTINGS")?;
            let old = o.root(&s)?.value;
            s.set(key, words.get(2).copied())?;
            s.save(&path)?;
            o.show(Some(&path), &s)?;
            if o.root(&s)?.value != old && old.join("versions").is_dir() {
                eprintln!("The versions in {} stay there.", old.display());
            }
        }
        (["update", ..], false) if words.len() <= 3 => {
            let root = o.root(&s)?.value;
            let store = Store::open(&root, &Stderr)?;
            let index = o.index(&s)?.value;
            let u = match words[..] {
                [_, channel, version] => store.update_to(&index, channel, version, kind, force)?,
                _ => store.update(&index, words.get(1).copied(), kind, o.keep(&s)?.value, force)?,
            };
            if u.linked + u.fetched == 0 {
                eprintln!("{} is up to date", u.name);
            }
            let current = store.current().unwrap_or_default();
            eprintln!("{current} is current: {}", root.join("current").display());
            path_hint(&root);
        }
        (["list"], false) => {
            let store = installed(&o.root(&s)?.value)?;
            for v in store.list()? {
                println!("{} {}", if v.current { '*' } else { ' ' }, v.name);
            }
            match store.chosen() {
                Some(chosen) => println!("default: {chosen}"),
                None => println!("default: the newest release"),
            }
        }
        (["gui"], false) => gui::run(gui::Config::new(o, path, s)?)?,
        (["default", _], false) | (["default"], true) => {
            let root = o.root(&s)?.value;
            let store = installed(&root)?;
            store.set_default(if unset { None } else { words.get(1).copied() })?;
            let current = store.current().unwrap_or_default();
            eprintln!("{current} is current: {}", root.join("current").display());
            path_hint(&root);
        }
        (["remove", name], false) => installed(&o.root(&s)?.value)?.remove(name)?,
        (["channels"], false) => channels(&o.index(&s)?.value, None)?,
        (["channels", channel], false) => channels(&o.index(&s)?.value, Some(channel))?,
        (["self", "update"], false) => self_update()?,
        (["self", "install"], false) => {
            let root = o.root(&s)?.value;
            let exe = std::env::current_exe().context("cannot find this program")?;
            let installed = install_self(&exe, &root)?;
            eprintln!("installed {}", installed.display());
            match add_to_menu(&installed) {
                Ok(Some(entry)) => eprintln!("added openmodelicaup gui to the menu: {}", entry.display()),
                Ok(None) => {}
                Err(e) => eprintln!("warning: cannot add openmodelicaup gui to the menu: {e:#}"),
            }
            path_hint(&root);
        }
        _ => bail!("{USAGE}"),
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("openmodelicaup: {e:#}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::{channel_lines, install_self, path_commands};
    use std::path::Path;

    #[test]
    fn marks_the_builds_that_do_not_run() {
        let (arch, platform) = (std::env::consts::ARCH, super::platforms().remove(0));
        let build = |glibc: &str| {
            format!(r#"{{"manifest":"m","sha256":"s","version":"v1","requires":{{"{arch}":{{"GLIBC":"{glibc}"}}}}}}"#)
        };
        let index = format!(
            r#"{{"format":2,"channels":{{"latest":{{"{platform}":{},"{platform}-cli":{}}},"other":{{"x":{}}}}}}}"#,
            build("2.34"),
            build("2.28"),
            build("2.28")
        );
        let index = crate::Index::parse(index.as_bytes()).unwrap();
        let system = crate::elf::Versions::from([("GLIBC".to_owned(), "2.28".to_owned())]);
        let (lines, unmet) = channel_lines(&index, &system, false);
        assert!(unmet);
        assert_eq!(
            lines,
            [format!("latest: {platform} v1 (needs GLIBC 2.34), {platform}-cli v1")]
        );
        let (lines, _) = channel_lines(&index, &system, true);
        assert!(lines[0].contains("\x1b[31m"), "{lines:?}");
        let (lines, unmet) = channel_lines(&index, &crate::elf::Versions::new(), true);
        assert!(!unmet && !lines[0].contains('\x1b'));
    }

    #[test]
    fn lists_the_builds_of_a_channel() {
        let (arch, platform) = (std::env::consts::ARCH, super::platforms().remove(0));
        let build = |version: &str, glibc: &str, older: &str| {
            format!(
                r#"{{"manifest":"m","sha256":"s","version":"{version}","requires":{{"{arch}":{{"GLIBC":"{glibc}"}}}}{older}}}"#
            )
        };
        let older = format!(
            r#","older":[{},{}]"#,
            build("v2.0.0-dev-5-gb", "2.34", ""),
            build("v2.0.0-dev-1-ga", "2.28", "")
        );
        let index = format!(
            r#"{{"format":2,"channels":{{"latest":{{"{platform}":{},"{platform}-cli":{}}}}}}}"#,
            build("v2.0.0-dev-9-gc", "2.28", &older),
            build("v2.0.0-dev-9-gc", "2.28", "")
        );
        let index = crate::Index::parse(index.as_bytes()).unwrap();
        let system = crate::elf::Versions::from([("GLIBC".to_owned(), "2.28".to_owned())]);
        let (lines, unmet) = super::build_lines(&index, "latest", &system, false).unwrap();
        assert!(unmet);
        assert_eq!(
            lines,
            [
                format!("v2.0.0-dev-9-gc: {platform}, {platform}-cli"),
                format!("v2.0.0-dev-5-gb: {platform} (needs GLIBC 2.34)"),
                format!("v2.0.0-dev-1-ga: {platform}"),
            ]
        );
        assert!(super::build_lines(&index, "1.27", &system, false).is_err());
    }

    #[test]
    fn installs_itself() {
        let dir = tempfile::tempdir().unwrap();
        let (exe, root) = (dir.path().join("download"), dir.path().join("root"));
        std::fs::write(&exe, "new").unwrap();
        let dest = install_self(&exe, &root).unwrap();
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "new");
        std::fs::write(&exe, "newer").unwrap();
        assert_eq!(install_self(&exe, &root).unwrap(), dest);
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "newer");
        // Run from DIR/bin, it is installed already.
        assert_eq!(install_self(&dest, &root).unwrap(), dest);
        assert_eq!(std::fs::read_dir(root.join("bin")).unwrap().count(), 1);
    }

    #[test]
    fn says_how_to_set_the_path() {
        let bin = Path::new("/home/u/.local/share/OpenModelica/bin");
        let export = r#"export PATH="$HOME/.local/share/OpenModelica/bin:$PATH""#;
        let profile = if cfg!(target_os = "macos") {
            "~/.bash_profile"
        } else {
            "~/.bashrc"
        };
        assert_eq!(
            path_commands(bin, "/home/u", "/bin/bash"),
            [format!("echo '{export}' >> {profile}"), export.to_owned()]
        );
        assert_eq!(
            path_commands(bin, "/home/u", "/usr/bin/fish"),
            [r#"fish_add_path "$HOME/.local/share/OpenModelica/bin""#]
        );
        let commands = path_commands(Path::new("/opt/om/bin"), "/home/u", "/bin/ksh");
        assert_eq!(commands[0], r#"echo 'export PATH="/opt/om/bin:$PATH"' >> ~/.profile"#);
        assert!(path_commands(Path::new("/opt/o'm/bin"), "/home/u", "/bin/sh").is_empty());
    }
}
