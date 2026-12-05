mod fetch;
mod manifest;
mod settings;
mod store;
mod sys;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};

use manifest::{Index, Manifest};
use settings::Settings;
use store::Store;

const INDEX: &str = "https://build.openmodelica.org/omc/builds/channels.json";

const USAGE: &str = "\
usage: openmodelicaup [--root DIR] [--index URL] COMMAND

Installs OpenModelica builds side by side below DIR and keeps the link
DIR/current to one of them. A new build writes only the files that differ
from the installed builds.

commands:
  update [CHANNEL [--cli]] [--keep N]
      Install the newest build of CHANNEL, e.g. latest, and make it current.
      --cli selects the build without the GUI clients. Without CHANNEL, update
      the channel of the current version (latest if none). Delete the older
      versions of the channel but the N newest (default 3).
  list
      List the installed versions; * marks the current one.
  default NAME
      Make version NAME current.
  remove NAME
      Delete version NAME.
  channels
      List the channels that have a build for this computer.
  settings [KEY VALUE | KEY --unset]
      Show the settings, or change one in the settings file: root or index.
  manifest ZIP [--zip-url URL] [--build-version VERSION] [-o FILE]
      Write the manifest of ZIP to FILE (default ZIP.manifest.json). URL is
      where the zip is served, relative to the manifest (default: its name).
      VERSION names the install directory (default: the time).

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

fn channels(index_url: &str) -> Result<()> {
    let index = Index::parse(&fetch::get(&fetch::agent(), index_url)?)?;
    let platforms = platforms();
    for (channel, builds) in &index.channels {
        let mine: Vec<&str> = builds
            .keys()
            .filter(|k| platforms.iter().any(|p| k.strip_suffix("-cli").unwrap_or(k) == p))
            .map(String::as_str)
            .collect();
        if !mine.is_empty() {
            println!("{channel}: {}", mine.join(", "));
        }
    }
    Ok(())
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

fn pick<T>(values: [(Option<T>, &'static str); 3], default: impl FnOnce() -> Result<T>) -> Result<Picked<T>> {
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

struct Options {
    root: Option<PathBuf>,
    index: Option<String>,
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

    fn show(&self, path: Option<&Path>, s: &Settings) -> Result<()> {
        match path {
            Some(path) => println!("settings file: {}", path.display()),
            None => println!("settings file: none (no HOME or APPDATA)"),
        }
        let (root, index) = (self.root(s)?, self.index(s)?);
        println!("root = {} ({})", root.value.display(), root.from);
        println!("index = {} ({})", index.value, index.from);
        Ok(())
    }
}

/// The store at root, which only update creates.
fn installed(root: &Path) -> Result<Store> {
    if !root.join("versions").is_dir() {
        bail!("nothing is installed in {}", root.display());
    }
    Store::open(root)
}

fn run() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let mut o = Options {
        root: None,
        index: None,
    };
    let (mut cli, mut keep, mut unset, mut words) = (false, 3, false, Vec::new());
    let (mut zip_url, mut build_version, mut out) = (None, None, None);
    while let Some(arg) = args.next() {
        let mut value = |what: &str| args.next().with_context(|| format!("{arg} needs {what}"));
        match arg.as_str() {
            "--root" => o.root = Some(PathBuf::from(value("a directory")?)),
            "--index" => o.index = Some(value("a URL")?),
            "--cli" => cli = true,
            "--keep" => keep = value("a number")?.parse().context("--keep needs a number")?,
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
                println!("The versions in {} stay there.", old.display());
            }
        }
        (["update", ..], false) if words.len() <= 2 => {
            let root = o.root(&s)?.value;
            let u = Store::open(&root)?.update(&o.index(&s)?.value, words.get(1).copied(), cli, keep)?;
            if u.linked + u.fetched == 0 {
                println!("{} is up to date", u.name);
            }
            println!("{} is current: {}", u.name, root.join("current").display());
        }
        (["list"], false) => installed(&o.root(&s)?.value)?.list()?,
        (["default", name], false) => installed(&o.root(&s)?.value)?.set_default(name)?,
        (["remove", name], false) => installed(&o.root(&s)?.value)?.remove(name)?,
        (["channels"], false) => channels(&o.index(&s)?.value)?,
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
