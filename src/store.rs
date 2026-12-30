//! The installed versions below the root directory:
//!
//!   versions/<name>/      an install tree
//!   versions/<name>.json  its state; a tree without one is incomplete
//!   current               the link to the current version
//!   default               the version or channel that `default` chose
//!   bin/                  launchers of the programs of the versions
//!
//! The trees share the files they have in common as hard links, so that a
//! new version writes only what changed and any tree can be deleted.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result, bail};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::elf;
use crate::fetch::{self, Job};
use crate::manifest::{Build, Copies, Index, Manifest, join_url};
use crate::menu;
use crate::report::Report;
use crate::sys;

#[derive(Serialize, Deserialize)]
struct State {
    channel: String,
    cli: bool,
    #[serde(default)]
    version: String,
    created: String,
    manifest_sha256: String,
    files: Vec<StateFile>,
}

#[derive(Clone, Serialize, Deserialize)]
struct StateFile {
    path: String,
    size: u64,
    sha256: String,
    #[serde(default)]
    exec: bool,
    /// The modification time after install, in nanoseconds since 1970.
    mtime: u64,
}

/// Whether `state` has the files of `manifest`, as for a manifest made again
/// for the same zip.
fn same_files(state: &State, manifest: &Manifest) -> bool {
    let have: HashSet<(&str, &str, bool)> = (state.files.iter())
        .map(|f| (f.path.as_str(), f.sha256.as_str(), f.exec))
        .collect();
    state.version == manifest.version
        && state.files.len() == manifest.files.len()
        && (manifest.files.iter()).all(|e| have.contains(&(e.path.as_str(), e.sha256.as_str(), e.exec)))
}

/// Which build of a channel update installs.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    /// The build with the GUI clients; without a channel, the kind of the
    /// current version.
    Usual,
    /// The build without the GUI clients (--cli).
    Cli,
    /// The build with the GUI clients, also instead of a current version
    /// without them (--gui).
    Gui,
}

pub struct Updated {
    pub name: String,
    pub linked: usize,
    pub fetched: usize,
}

/// An installed version, for `list` and `gui`.
pub struct Installed {
    pub name: String,
    pub channel: String,
    pub version: String,
    /// Without the GUI clients.
    pub cli: bool,
    pub home: PathBuf,
    pub current: bool,
}

pub struct Store<'r> {
    root: PathBuf,
    versions: PathBuf,
    _lock: File,
    report: &'r dyn Report,
    /// Where the menu entries of the current version go.
    menu: Option<PathBuf>,
}

/// A version as `git describe` gives it, in the order of SemVer and then of the
/// commits since the tag: v2.0.0-dev-99-gabc < v2.0.0-dev-115-gdef,
/// v1.27.0-dev.beta.3 < v1.27.0 < v1.27.0-2-gabc.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    core: Vec<u64>,
    release: bool,
    pre: Vec<Ident>,
    commits: u64,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Ident {
    Number(u64),
    Text(String),
}

impl Version {
    pub fn parse(version: &str) -> Option<Version> {
        let v = version.strip_prefix('v').unwrap_or(version);
        let (tag, commits) = match v.rsplit_once("-g") {
            Some((rest, hash)) if !hash.is_empty() && hash.bytes().all(|b| b.is_ascii_hexdigit()) => {
                let (tag, n) = rest.rsplit_once('-')?;
                (tag, n.parse().ok()?)
            }
            _ => (v, 0),
        };
        let (core, pre) = tag.split_once('-').map_or((tag, None), |(c, p)| (c, Some(p)));
        let core = core.split('.').map(|n| n.parse().ok()).collect::<Option<_>>()?;
        let ident = |i: &str| i.parse().map_or_else(|_| Ident::Text(i.to_owned()), Ident::Number);
        Some(Version {
            core,
            release: pre.is_none(),
            pre: pre.map_or(Vec::new(), |p| p.split('.').map(ident).collect()),
            commits,
        })
    }

    /// Not a build between releases (v1.28.0-dev-2214-g86199a88e7, v1.28.0-beta.1).
    fn is_release(&self) -> bool {
        self.release && self.commits == 0
    }
}

/// The version of `name`; older states have it only in the name.
fn version_of(name: &str, state: &State) -> String {
    if !state.version.is_empty() {
        return state.version.clone();
    }
    let rest = (name.strip_prefix(&format!("{}-cli-", state.channel)))
        .or_else(|| name.strip_prefix(&format!("{}-", state.channel)))
        .unwrap_or(name);
    rest.strip_suffix(&format!("-{}", state.created))
        .unwrap_or(rest)
        .to_owned()
}

fn mtime(md: &fs::Metadata) -> u64 {
    md.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos() as u64)
}

fn tree_path(dir: &Path, path: &str) -> PathBuf {
    let mut p = dir.to_owned();
    p.extend(path.split('/'));
    p
}

/// Hard-links (or else copies) the first candidate that is unchanged since its install.
fn link_one(candidates: &[(PathBuf, u64)], size: u64, dest: &Path) -> bool {
    candidates.iter().any(|(src, installed)| {
        // Not the metadata of a directory listing: NTFS updates it only in the
        // entry of the hard link that a change went through.
        fs::metadata(src).is_ok_and(|md| md.len() == size && mtime(&md) == *installed)
            && (fs::hard_link(src, dest).is_ok() || fs::copy(src, dest).is_ok())
    })
}

/// Makes the hard links (or else copies) and the symbolic links of `copies` in
/// the tree `dir`, which has the files.
fn copy_tree(dir: &Path, copies: &Copies) -> Result<()> {
    let paths = copies
        .files
        .iter()
        .map(|(_, p)| p)
        .chain(copies.links.iter().map(|(p, _)| p));
    let parents: BTreeSet<PathBuf> = paths
        .filter_map(|p| Some(tree_path(dir, p).parent()?.to_owned()))
        .collect();
    for parent in parents {
        fs::create_dir_all(&parent).with_context(|| format!("cannot create {}", parent.display()))?;
    }
    copies.files.par_iter().try_for_each(|(entry, path)| {
        let (src, dest) = (tree_path(dir, &entry.path), tree_path(dir, path));
        fs::hard_link(&src, &dest)
            .or_else(|_| fs::copy(&src, &dest).map(drop))
            .with_context(|| format!("cannot link {}", dest.display()))
    })?;
    for (path, target) in &copies.links {
        let dest = tree_path(dir, path);
        sys::symlink(target, &dest).with_context(|| format!("cannot create {}", dest.display()))?;
    }
    Ok(())
}

/// The programs of the tree `home` that get a launcher, by name: those in
/// bin/, else those in its macOS app bundles, from the bundle of the same name
/// if that has the program.
fn programs(home: &Path) -> BTreeMap<String, PathBuf> {
    let list = |dir: &Path| -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = (fs::read_dir(dir).into_iter().flatten().flatten())
            .map(|e| e.path())
            .collect();
        paths.sort();
        paths
    };
    let mut out = BTreeMap::new();
    for path in list(&home.join("bin")) {
        if let Some(program) = sys::program(&path) {
            out.insert(program, path);
        }
    }
    let bundles = list(home)
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "app"));
    let (mut own, mut others) = (Vec::new(), Vec::new());
    for bundle in bundles {
        for path in list(&bundle.join("Contents").join("MacOS")) {
            let Some(program) = sys::program(&path) else { continue };
            let same = bundle.file_stem().is_some_and(|s| s == program.as_str());
            if same { &mut own } else { &mut others }.push((program, path));
        }
    }
    for (program, path) in own.into_iter().chain(others) {
        out.entry(program).or_insert(path);
    }
    out
}

/// The build of `channel` for this machine, and the URL of its manifest.
/// The manifest URL of the build of `channel` for this computer, and whether
/// it is the build without the GUI clients. That one also stands in for a
/// build with them that the channel does not have, or that needs newer glibc
/// or libstdc++ versions than `system` has (empty: not known).
pub fn find_build<'a>(
    index_url: &str,
    index: &'a Index,
    channel: &str,
    cli: bool,
    system: &elf::Versions,
    report: &dyn Report,
) -> Result<(String, &'a Build, bool)> {
    let builds = index
        .channels
        .get(channel)
        .with_context(|| format!("there is no channel {channel}"))?;
    let platforms = crate::platforms();
    let keys = |cli: bool| -> Vec<String> {
        platforms
            .iter()
            .map(|p| if cli { format!("{p}-cli") } else { p.clone() })
            .collect()
    };
    let find = |cli: bool| keys(cli).iter().find_map(|key| builds.get(key));
    let missing = |build: &Build| elf::describe(&build.unmet(system), system);
    let found = |build: &'a Build, cli| Ok((join_url(index_url, &build.manifest), build, cli));
    if !cli && let Some(build) = find(false) {
        let needs = missing(build);
        if needs.is_empty() {
            return found(build, false);
        }
        return match find(true) {
            Some(b) if missing(b).is_empty() => {
                report.note(&format!(
                    "channel {channel}: the build with the GUI clients needs {needs}; installing the command-line tools (--force installs it anyway)"
                ));
                found(b, true)
            }
            Some(b) => bail!("channel {channel} needs {}; --force installs it anyway", missing(b)),
            None => bail!("channel {channel} needs {needs}; --force installs it anyway"),
        };
    }
    if let Some(build) = find(true) {
        let needs = missing(build);
        if !needs.is_empty() {
            bail!("channel {channel} needs {needs}; --force installs it anyway");
        }
        if !cli {
            report.note(&format!(
                "channel {channel} has only the command-line tools for this computer"
            ));
        }
        return found(build, true);
    }
    let searched = if cli {
        keys(true)
    } else {
        [keys(false), keys(true)].concat()
    };
    let others: Vec<&str> = builds.keys().map(String::as_str).collect();
    bail!(
        "channel {channel} has no build for {}; it has {}",
        searched.join(" or "),
        others.join(", ")
    );
}

/// The manifest URL of `version` of a channel whose build is `build`: that
/// build or one of its older builds.
fn build_version<'a>(
    index_url: &str,
    build: &'a Build,
    channel: &str,
    version: &str,
    system: &elf::Versions,
) -> Result<(String, &'a Build)> {
    let wanted = version.trim_start_matches('v');
    let found = (std::iter::once(build).chain(&build.older))
        .find(|b| b.version.trim_start_matches('v') == wanted)
        .with_context(|| format!("channel {channel} has no build {version}; see openmodelicaup channels {channel}"))?;
    let needs = elf::describe(&found.unmet(system), system);
    if !needs.is_empty() {
        bail!("{} needs {needs}; --force installs it anyway", found.version);
    }
    Ok((join_url(index_url, &found.manifest), found))
}

impl<'r> Store<'r> {
    pub fn open(root: &Path, report: &'r dyn Report) -> Result<Store<'r>> {
        let versions = root.join("versions");
        fs::create_dir_all(&versions).with_context(|| format!("cannot create {}", versions.display()))?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(root.join("lock"))?;
        if let Err(e) = lock.try_lock() {
            match e {
                fs::TryLockError::WouldBlock => bail!("another openmodelicaup is using {}", root.display()),
                fs::TryLockError::Error(e) => return Err(e.into()),
            }
        }
        Ok(Store {
            root: root.to_owned(),
            versions,
            _lock: lock,
            report,
            menu: if cfg!(test) { None } else { menu::dir() },
        })
    }

    fn state_path(&self, name: &str) -> PathBuf {
        self.versions.join(format!("{name}.json"))
    }

    /// The complete versions, oldest first.
    fn installed(&self) -> Result<Vec<(String, State)>> {
        let mut out: Vec<(String, State)> = Vec::new();
        for entry in fs::read_dir(&self.versions)? {
            let path = entry?.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()?.strip_suffix(".json")) else {
                continue;
            };
            if !self.versions.join(name).is_dir() {
                continue;
            }
            match fs::read(&path)
                .map_err(anyhow::Error::from)
                .and_then(|b| Ok(serde_json::from_slice(&b)?))
            {
                Ok(state) => out.push((name.to_owned(), state)),
                Err(e) => self.report.note(&format!("warning: ignoring {}: {e}", path.display())),
            }
        }
        out.sort_by_cached_key(|(n, s)| (Version::parse(&version_of(n, s)), s.created.clone(), n.clone()));
        Ok(out)
    }

    pub fn current(&self) -> Option<String> {
        let target = fs::read_link(self.root.join("current")).ok()?;
        Some(target.file_name()?.to_str()?.to_owned())
    }

    fn set_current(&self, name: &str) -> Result<()> {
        let link = self.root.join("current");
        sys::replace_link(&link, &self.versions.join(name)).with_context(|| format!("cannot link {}", link.display()))
    }

    /// The version or channel that `default` chose.
    pub fn chosen(&self) -> Option<String> {
        let chosen = fs::read_to_string(self.root.join("default")).ok()?;
        Some(chosen.trim().to_owned()).filter(|c| !c.is_empty())
    }

    /// The version that should be current: the one that `default` chose, or
    /// the newest of the channel it chose; else the newest release, else the
    /// newest build.
    fn wanted(&self, installed: &[(String, State)]) -> Option<String> {
        if let Some(chosen) = self.chosen()
            && let Some((name, _)) = (installed.iter().rev()).find(|(n, s)| *n == chosen || s.channel == chosen)
        {
            return Some(name.clone());
        }
        let release = |(n, s): &&(String, State)| Version::parse(&version_of(n, s)).is_some_and(|v| v.is_release());
        let newest = installed.iter().rev().find(release).or(installed.last());
        newest.map(|(n, _)| n.clone())
    }

    /// Points `current` at the version that should be current.
    fn select_current(&self) -> Result<()> {
        match self.wanted(&self.installed()?) {
            Some(name) if self.current().as_ref() != Some(&name) => self.set_current(&name),
            _ => Ok(()),
        }
    }

    /// Moves the tree of `name` aside, so that it goes at once, and deletes it.
    fn discard(&self, name: &str) -> bool {
        let trash = self.versions.join(format!(".trash-{name}"));
        let _ = fs::remove_dir_all(&trash);
        if fs::rename(self.versions.join(name), &trash).is_err() {
            return false;
        }
        let _ = fs::remove_dir_all(&trash);
        true
    }

    /// False if a program from the version runs, or it cannot be moved.
    fn delete(&self, name: &str) -> bool {
        !sys::in_use(&self.versions.join(name)) && self.discard(name) && fs::remove_file(self.state_path(name)).is_ok()
    }

    /// Removes what interrupted runs left behind.
    fn clean(&self) -> Result<()> {
        for entry in fs::read_dir(&self.versions)? {
            let path = entry?.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.starts_with(".trash-") {
                let _ = fs::remove_dir_all(&path);
            } else if name.ends_with(".tmp") {
                let _ = fs::remove_file(&path);
            } else if path.is_dir() && !self.state_path(name).exists() {
                self.discard(name);
            } else if let Some(stem) = name.strip_suffix(".json")
                && !self.versions.join(stem).is_dir()
            {
                let _ = fs::remove_file(&path);
            }
        }
        Ok(())
    }

    /// Installs the newest build of `channel` of `kind`. Without a channel,
    /// follows the current version. With `force`, without checking the glibc
    /// and libstdc++ versions.
    pub fn update(
        &self,
        index_url: &str,
        channel: Option<&str>,
        kind: Kind,
        keep: usize,
        force: bool,
    ) -> Result<Updated> {
        self.get(index_url, channel, None, kind, Some(keep), force)
    }

    /// Installs `version` of `channel`, the newest build or an older one that
    /// the server keeps, and deletes no version.
    pub fn update_to(&self, index_url: &str, channel: &str, version: &str, kind: Kind, force: bool) -> Result<Updated> {
        self.get(index_url, Some(channel), Some(version), kind, None, force)
    }

    fn get(
        &self,
        index_url: &str,
        channel: Option<&str>,
        version: Option<&str>,
        kind: Kind,
        keep: Option<usize>,
        force: bool,
    ) -> Result<Updated> {
        self.clean()?;
        let installed = self.installed()?;
        let current = self.current();
        let current = installed
            .iter()
            .find(|(n, _)| Some(n) == current.as_ref())
            .map(|(_, s)| s);
        let cli = kind == Kind::Cli;
        let (channel, cli) = match (channel, current) {
            (Some(c), _) => (c, cli),
            (None, Some(s)) => (s.channel.as_str(), cli || (kind == Kind::Usual && s.cli)),
            (None, None) => ("latest", cli),
        };
        if channel.starts_with('.')
            || !channel
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            bail!("invalid channel {channel:?}");
        }
        let agent = fetch::agent();
        let index = Index::parse(&fetch::get(&agent, index_url)?)?;
        let system = if force { elf::Versions::new() } else { elf::system() };
        let (manifest_url, build, cli) = find_build(index_url, &index, channel, cli, &system, self.report)?;
        let (manifest_url, build) = match version {
            Some(v) => build_version(index_url, build, channel, v, &system)?,
            None => (manifest_url, build),
        };
        // The index names the manifest of the build, so an installed build
        // needs no download.
        let updated = match installed.iter().find(|(_, s)| s.manifest_sha256 == build.sha256) {
            Some((name, _)) => Updated {
                name: name.clone(),
                linked: 0,
                fetched: 0,
            },
            None => self.fetch_build(&agent, &manifest_url, channel, cli, &installed)?,
        };
        self.select_current()?;
        if let Some(keep) = keep {
            self.prune(channel, cli, keep)?;
        }
        self.launchers()?;
        Ok(updated)
    }

    /// Installs the build whose manifest is at `manifest_url`, unless it is
    /// installed: the index may be older than the manifest.
    fn fetch_build(
        &self,
        agent: &ureq::Agent,
        manifest_url: &str,
        channel: &str,
        cli: bool,
        installed: &[(String, State)],
    ) -> Result<Updated> {
        let bytes = fetch::get(agent, manifest_url)?;
        let manifest_sha256 = fetch::hex(&Sha256::digest(&bytes));
        let manifest = Manifest::parse(&bytes)?;
        // A new build of an installed version goes beside it, so that its files
        // can still be linked.
        let taken = |name: &str| self.versions.join(name).exists() || self.state_path(name).exists();
        let mut name = format!("{channel}{}-{}", if cli { "-cli" } else { "" }, manifest.version);
        if taken(&name) {
            name = format!("{name}-{}", manifest.created);
        }
        let mut updated = Updated {
            name,
            linked: 0,
            fetched: 0,
        };
        if let Some((name, _)) = installed.iter().find(|(_, s)| s.manifest_sha256 == manifest_sha256) {
            updated.name = name.clone();
            return Ok(updated);
        }
        // A manifest made again for the zip of an installed build, e.g. by a
        // newer openmodelicaup, only replaces the one in its state.
        let same = installed
            .iter()
            .find(|(_, s)| s.channel == channel && s.cli == cli && same_files(s, &manifest));
        let files = match same {
            Some((name, state)) => {
                updated.name = name.clone();
                state.files.clone()
            }
            None => {
                let name = &updated.name;
                if taken(name) && !self.delete(name) {
                    bail!("cannot replace {name}: a program from it runs");
                }
                let zip = join_url(manifest_url, &manifest.zip);
                self.install(agent, &zip, &manifest, installed, &mut updated)
                    .inspect_err(|_| {
                        self.discard(&updated.name);
                    })?
            }
        };
        let state = State {
            channel: channel.to_owned(),
            cli,
            version: manifest.version.clone(),
            created: manifest.created.clone(),
            manifest_sha256,
            files,
        };
        let path = self.state_path(&updated.name);
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_vec(&state)?).and_then(|()| fs::rename(&tmp, &path))?;
        Ok(updated)
    }

    fn install(
        &self,
        agent: &ureq::Agent,
        zip: &str,
        manifest: &Manifest,
        installed: &[(String, State)],
        updated: &mut Updated,
    ) -> Result<Vec<StateFile>> {
        let dir = self.versions.join(&updated.name);
        let mut sources: HashMap<(&str, bool), Vec<(PathBuf, u64)>> = HashMap::new();
        for (name, state) in installed.iter().rev() {
            let tree = self.versions.join(name);
            for f in &state.files {
                sources
                    .entry((&f.sha256, f.exec))
                    .or_default()
                    .push((tree_path(&tree, &f.path), f.mtime));
            }
        }
        let dests: Vec<PathBuf> = manifest.files.iter().map(|e| tree_path(&dir, &e.path)).collect();
        let links: Vec<PathBuf> = manifest.links.iter().map(|l| tree_path(&dir, &l.path)).collect();
        for parent in dests
            .iter()
            .chain(&links)
            .filter_map(|d| d.parent())
            .collect::<BTreeSet<_>>()
        {
            fs::create_dir_all(parent).with_context(|| format!("cannot create {}", parent.display()))?;
        }
        let linked: Vec<bool> = (manifest.files.par_iter().zip(&dests))
            .map(|(e, dest)| {
                sources
                    .get(&(e.sha256.as_str(), e.exec))
                    .is_some_and(|c| link_one(c, e.size, dest))
            })
            .collect();
        let jobs: Vec<Job> = (manifest.files.iter().zip(&dests).zip(&linked))
            .filter(|(_, linked)| !**linked)
            .map(|((entry, dest), _)| Job { entry, dest })
            .collect();
        updated.linked = manifest.files.len() - jobs.len();
        updated.fetched = jobs.len();
        let mb = jobs.iter().map(|j| j.entry.length).sum::<u64>() as f64 / 1e6;
        self.report.note(&format!(
            "{}: {} files are installed already, {} to download ({mb:.1} MB)",
            updated.name, updated.linked, updated.fetched
        ));
        fetch::fetch(agent, zip, manifest.zip_size, &jobs, self.report)?;
        for (link, dest) in manifest.links.iter().zip(&links) {
            if link.hardlink {
                copy_tree(&dir, &manifest.copies(link)?)?;
            } else {
                sys::symlink(&link.target, dest).with_context(|| format!("cannot create {}", dest.display()))?;
            }
        }
        (manifest.files.par_iter().zip(&dests))
            .map(|(e, dest)| {
                let md = fs::metadata(dest).with_context(|| format!("cannot read {}", dest.display()))?;
                if md.len() != e.size {
                    bail!("{} has the wrong size", dest.display());
                }
                Ok(StateFile {
                    path: e.path.clone(),
                    size: e.size,
                    sha256: e.sha256.clone(),
                    exec: e.exec,
                    mtime: mtime(&md),
                })
            })
            .collect()
    }

    /// Deletes the versions of the channel but the `keep` newest and the current one.
    fn prune(&self, channel: &str, cli: bool, keep: usize) -> Result<()> {
        let current = self.current();
        let installed = self.installed()?;
        let same = installed
            .iter()
            .rev()
            .filter(|(_, s)| s.channel == channel && s.cli == cli);
        for (name, _) in same.skip(keep) {
            if Some(name) != current.as_ref() && !self.delete(name) {
                self.report.note(&format!("kept {name}: a program from it runs"));
            }
        }
        Ok(())
    }

    /// The installed versions, oldest first.
    pub fn list(&self) -> Result<Vec<Installed>> {
        let current = self.current();
        Ok((self.installed()?.into_iter())
            .map(|(name, state)| Installed {
                home: self.versions.join(&name),
                current: current.as_ref() == Some(&name),
                version: version_of(&name, &state),
                cli: state.cli,
                channel: state.channel,
                name,
            })
            .collect())
    }

    /// Chooses the version or the channel that is current; None goes back to
    /// the newest release.
    pub fn set_default(&self, name: Option<&str>) -> Result<()> {
        let path = self.root.join("default");
        match name {
            Some(name) => {
                if !self.installed()?.iter().any(|(n, s)| n == name || s.channel == name) {
                    bail!("no installed version or channel is {name}; see openmodelicaup list");
                }
                let tmp = path.with_extension("tmp");
                fs::write(&tmp, format!("{name}\n")).and_then(|()| fs::rename(&tmp, &path))?;
            }
            None => match fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            },
        }
        self.select_current()?;
        self.launchers()
    }

    /// Deletes version `name`, or all versions of channel `name`.
    pub fn remove(&self, name: &str) -> Result<()> {
        let installed = self.installed()?;
        let names: Vec<String> = match installed.iter().find(|(n, _)| n == name) {
            Some((n, _)) => vec![n.clone()],
            None => (installed.iter())
                .filter(|(_, s)| s.channel == name)
                .map(|(n, _)| n.clone())
                .collect(),
        };
        if names.is_empty() {
            bail!("no installed version or channel is {name}; see openmodelicaup list");
        }
        let rest: Vec<(String, State)> = installed.into_iter().filter(|(n, _)| !names.contains(n)).collect();
        if let Some(chosen) = self.chosen()
            && !rest.iter().any(|(n, s)| *n == chosen || s.channel == chosen)
        {
            bail!("{chosen} is the default; choose another with openmodelicaup default");
        }
        if self.current().is_some_and(|c| names.contains(&c)) {
            match self.wanted(&rest) {
                Some(other) => self.set_current(&other)?,
                None => sys::remove_link(&self.root.join("current"))?,
            }
        }
        let mut running = Vec::new();
        for n in &names {
            if self.delete(n) {
                self.report.note(&format!("removed {n}"));
            } else {
                running.push(n.as_str());
            }
        }
        if !running.is_empty() {
            self.select_current()?;
            self.launchers()?;
            bail!("cannot remove {}: a program from it runs", running.join(", "));
        }
        self.launchers()
    }

    fn menu_entries(&self) {
        let Some(dir) = &self.menu else { return };
        let current = self.current().map(|c| self.versions.join(c));
        let entries = current.as_deref().map(menu::entries).unwrap_or_default();
        if let Err(e) = menu::install(dir, &entries, &self.root) {
            let dir = dir.display();
            self.report
                .note(&format!("warning: cannot write the menu entries in {dir}: {e}"));
        }
    }

    /// Writes a launcher in bin/ for each program of the versions:
    /// <program>-<channel> runs the newest version of the channel that has the
    /// program, <program> the current version. Deletes the launchers that
    /// nothing needs any more; leaves the other files. Also puts the menu
    /// entries of the current version into the menu.
    fn launchers(&self) -> Result<()> {
        self.menu_entries();
        let bin = self.root.join("bin");
        let current = self.current();
        let mut wanted = BTreeMap::new();
        for (name, state) in self.installed()? {
            let home = self.versions.join(&name);
            for (program, path) in programs(&home) {
                let mut names = vec![format!("{program}-{}", state.channel)];
                if current.as_ref() == Some(&name) {
                    names.push(program);
                }
                for launcher in names.iter().filter_map(|n| sys::launcher(n, &home, &path)) {
                    wanted.insert(launcher.0, launcher.1);
                }
            }
        }
        let ours = |path: &Path| {
            fs::read_to_string(path).is_ok_and(|t| t.lines().nth(1).is_some_and(|l| l.ends_with(sys::LAUNCHER)))
        };
        if let Ok(entries) = fs::read_dir(&bin) {
            for path in entries.flatten().map(|e| e.path()) {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
                if !wanted.contains_key(name) && ours(&path) {
                    fs::remove_file(&path).with_context(|| format!("cannot delete {}", path.display()))?;
                }
            }
        }
        if wanted.is_empty() {
            return Ok(());
        }
        fs::create_dir_all(&bin).with_context(|| format!("cannot create {}", bin.display()))?;
        for (name, text) in &wanted {
            let path = bin.join(name);
            if fs::read_to_string(&path).ok().as_ref() == Some(text) {
                continue;
            }
            if path.exists() && !ours(&path) {
                self.report
                    .note(&format!("kept {}: it is not a launcher", path.display()));
                continue;
            }
            sys::write_launcher(&path, text).with_context(|| format!("cannot write {}", path.display()))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fetch::tests::{Item, write_zip};
    use crate::report::Stderr;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    /// The served files by the last part of their URL.
    type Files = Arc<Mutex<HashMap<String, Vec<u8>>>>;

    /// An HTTP server for `files`, with range requests.
    fn serve(files: Files) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut lines = Vec::new();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    lines.push(line.trim().to_owned());
                }
                let files = files.lock().unwrap();
                let name = lines[0].split(' ').nth(1).unwrap().rsplit('/').next().unwrap();
                let range = lines.iter().find_map(|l| {
                    let (k, v) = l.split_once(": ")?;
                    k.eq_ignore_ascii_case("range")
                        .then(|| v.strip_prefix("bytes=")?.split_once('-'))
                        .flatten()
                });
                let (status, extra, body) = match (files.get(name), range) {
                    (None, _) => ("404 Not Found", String::new(), &[][..]),
                    (Some(data), Some((a, b))) => {
                        let (a, b): (usize, usize) = (a.parse().unwrap(), b.parse().unwrap());
                        let extra = format!("Content-Range: bytes {a}-{b}/{}\r\n", data.len());
                        ("206 Partial Content", extra, &data[a..=b])
                    }
                    (Some(data), None) => ("200 OK", String::new(), &data[..]),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n",
                    body.len()
                );
                stream.write_all(head.as_bytes()).unwrap();
                stream.write_all(body).unwrap();
            }
        });
        url
    }

    /// Publishes a build of `items` in `channel` the way CI does: an immutable
    /// zip and a manifest that names it.
    fn publish(files: &Files, channel: &str, items: &[Item], version: &str, created: &str) {
        let dir = tempfile::tempdir().unwrap();
        let name = format!("om-{channel}-{created}.zip");
        let zip = dir.path().join(&name);
        write_zip(&zip, items);
        let mut manifest = Manifest::of_zip(&zip, &name, Some(version)).unwrap();
        manifest.created = created.to_owned();
        let mut files = files.lock().unwrap();
        files.insert(name, fs::read(&zip).unwrap());
        files.insert(
            format!("{channel}.manifest.json"),
            serde_json::to_vec(&manifest).unwrap(),
        );
        let platform = crate::platforms().pop().unwrap();
        let channels: Vec<String> = (files.iter())
            .filter_map(|(k, bytes)| Some((k.strip_suffix(".manifest.json")?, bytes)))
            .map(|(c, bytes)| {
                let (sha256, version) = (
                    fetch::hex(&Sha256::digest(bytes)),
                    Manifest::parse(bytes).unwrap().version,
                );
                let build = format!(
                    r#"{{"manifest":"builds/{c}/{c}.manifest.json","sha256":"{sha256}","version":"{version}"}}"#
                );
                format!(r#""{c}":{{"{platform}":{build}}}"#)
            })
            .collect();
        let index = format!(r#"{{"format":2,"channels":{{{}}}}}"#, channels.join(","));
        files.insert("channels.json".into(), index.into_bytes());
    }

    fn tree(store: &Store, name: &str) -> Vec<(String, Vec<u8>)> {
        let state: State = serde_json::from_slice(&fs::read(store.state_path(name)).unwrap()).unwrap();
        let dir = store.versions.join(name);
        state
            .files
            .iter()
            .map(|f| (f.path.clone(), fs::read(tree_path(&dir, &f.path)).unwrap()))
            .collect()
    }

    fn files(items: &[Item]) -> Vec<(String, Vec<u8>)> {
        let files = items.iter().filter_map(|i| {
            if let Item::File(p, d, _) = i {
                Some((p, d))
            } else {
                None
            }
        });
        files.map(|(p, d)| (p.to_string(), d.to_vec())).collect()
    }

    #[test]
    fn updates_only_what_changed() {
        let root = tempfile::tempdir().unwrap();
        let big: Vec<u8> = (0..300_000u32).map(|i| (i % 253) as u8).collect();
        let v1 = [
            Item::File("bin/omc", b"omc 1", true),
            Item::File("include/x.h", b"x", false),
            Item::File("empty", b"", false),
            Item::File("lib/big", &big, false),
        ];
        let served = Files::default();
        publish(&served, "latest", &v1, "v1", "1000");
        let index = format!("{}/channels.json", serve(served.clone()));
        let store = Store::open(root.path(), &Stderr).unwrap();

        let u = store.update(&index, None, Kind::Usual, 2, false).unwrap();
        assert_eq!((u.name.as_str(), u.linked, u.fetched), ("latest-v1", 0, 4));
        assert_eq!(tree(&store, &u.name), files(&v1));

        let v2 = [
            Item::File("bin/omc", b"omc 2", true),
            Item::File("include/x.h", b"x", false),
            Item::File("empty", b"", false),
            Item::File("lib/big", &big, false),
        ];
        publish(&served, "latest", &v2, "v2", "2000");
        let u = store.update(&index, None, Kind::Usual, 2, false).unwrap();
        assert_eq!((u.name.as_str(), u.linked, u.fetched), ("latest-v2", 3, 1));
        assert_eq!(tree(&store, &u.name), files(&v2));
        assert_eq!(tree(&store, "latest-v1"), files(&v1));
        assert_eq!(store.current().as_deref(), Some("latest-v2"));

        let u = store.update(&index, None, Kind::Usual, 2, false).unwrap();
        assert_eq!((u.name.as_str(), u.linked, u.fetched), ("latest-v2", 0, 0));
        // The index names the installed build: the manifest is not needed.
        let manifest = served.lock().unwrap().remove("latest.manifest.json").unwrap();
        let u = store.update(&index, None, Kind::Usual, 2, false).unwrap();
        assert_eq!((u.name.as_str(), u.linked, u.fetched), ("latest-v2", 0, 0));
        served.lock().unwrap().insert("latest.manifest.json".into(), manifest);

        // A new build of the same version.
        let v2b = [
            Item::File("bin/omc", b"omc 2", true),
            Item::File("include/x.h", b"x 2", false),
            Item::File("empty", b"", false),
            Item::File("lib/big", &big, false),
        ];
        publish(&served, "latest", &v2b, "v2", "3000");
        let u = store.update(&index, None, Kind::Usual, 2, false).unwrap();
        assert_eq!((u.name.as_str(), u.linked, u.fetched), ("latest-v2-3000", 3, 1));
        assert_eq!(tree(&store, &u.name), files(&v2b));
        // The manifest made again for the same files names the same build.
        publish(&served, "latest", &v2b, "v2", "4000");
        let u = store.update(&index, None, Kind::Usual, 2, false).unwrap();
        assert_eq!((u.name.as_str(), u.linked, u.fetched), ("latest-v2-3000", 0, 0));
        let names: Vec<String> = store.installed().unwrap().into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["latest-v2", "latest-v2-3000"]);

        store.set_default(Some("latest-v2")).unwrap();
        assert!(store.remove("latest-v2").is_err());
        store.remove("latest-v2-3000").unwrap();
        assert!(store.update(&index, Some("../x"), Kind::Usual, 2, false).is_err());
        let error = store
            .update(&index, Some("latest"), Kind::Cli, 2, false)
            .err()
            .unwrap()
            .to_string();
        let wanted: Vec<String> = crate::platforms().iter().map(|p| format!("{p}-cli")).collect();
        assert!(
            error.contains(&format!("has no build for {};", wanted.join(" or "))),
            "{error}"
        );
    }

    #[test]
    fn checks_the_glibc_version() {
        let (arch, platform) = (std::env::consts::ARCH, crate::platforms().remove(0));
        let build = |glibc: &str| {
            format!(r#"{{"manifest":"m","sha256":"s","version":"v","requires":{{"{arch}":{{"GLIBC":"{glibc}"}}}}}}"#)
        };
        let index = format!(
            r#"{{"format":2,"channels":{{"latest":{{"{platform}":{},"{platform}-cli":{}}}}}}}"#,
            build("2.34"),
            build("2.28")
        );
        let index = Index::parse(index.as_bytes()).unwrap();
        let system = |glibc: &str| elf::Versions::from([("GLIBC".to_owned(), glibc.to_owned())]);
        let cli = |glibc: &str| {
            find_build(
                "http://x/channels.json",
                &index,
                "latest",
                false,
                &system(glibc),
                &Stderr,
            )
            .map(|b| b.2)
        };
        assert!(!cli("2.39").unwrap());
        assert!(cli("2.28").unwrap());
        let error = cli("2.17").unwrap_err().to_string();
        assert!(error.contains("GLIBC 2.28 (this computer has 2.17)"), "{error}");
        let unknown = find_build(
            "http://x/channels.json",
            &index,
            "latest",
            false,
            &elf::Versions::new(),
            &Stderr,
        );
        assert!(!unknown.unwrap().2);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn force_skips_the_check() {
        let root = tempfile::tempdir().unwrap();
        let served = Files::default();
        publish(&served, "latest", &[Item::File("bin/omc", b"omc", true)], "v1", "1000");
        {
            let mut files = served.lock().unwrap();
            let index = String::from_utf8(files["channels.json"].clone()).unwrap();
            let requires = format!(r#","requires":{{"{}":{{"GLIBC":"99.0"}}}}}}"#, std::env::consts::ARCH);
            let index = index.replacen(r#""version":"v1"}"#, &format!(r#""version":"v1"{requires}"#), 1);
            files.insert("channels.json".into(), index.into_bytes());
        }
        let index = format!("{}/channels.json", serve(served.clone()));
        let store = Store::open(root.path(), &Stderr).unwrap();
        let error = store
            .update(&index, None, Kind::Usual, 2, false)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("GLIBC 99.0") && error.contains("--force"), "{error}");
        let u = store.update(&index, None, Kind::Usual, 2, true).unwrap();
        assert_eq!(u.name, "latest-v1");
    }

    #[test]
    fn installs_an_older_build() {
        let root = tempfile::tempdir().unwrap();
        let served = Files::default();
        let omc = |text: &'static [u8]| [Item::File("bin/omc", text, true)];
        publish(&served, "latest", &omc(b"omc 1"), "v2.0.0-dev-1-gabc", "1000");
        let old = served.lock().unwrap()["latest.manifest.json"].clone();
        publish(&served, "latest", &omc(b"omc 2"), "v2.0.0-dev-2-gdef", "2000");
        {
            let mut files = served.lock().unwrap();
            files.insert("old.json".into(), old.clone());
            let sha256 = fetch::hex(&Sha256::digest(&old));
            let index = String::from_utf8(files["channels.json"].clone()).unwrap();
            let newest = r#""version":"v2.0.0-dev-2-gdef""#;
            let older = format!(
                r#"{newest},"older":[{{"manifest":"builds/latest/old.json","sha256":"{sha256}","version":"v2.0.0-dev-1-gabc"}}]"#
            );
            files.insert("channels.json".into(), index.replace(newest, &older).into_bytes());
        }
        let index = format!("{}/channels.json", serve(served.clone()));
        let store = Store::open(root.path(), &Stderr).unwrap();
        store.update(&index, Some("latest"), Kind::Usual, 1, false).unwrap();
        let u = store
            .update_to(&index, "latest", "2.0.0-dev-1-gabc", Kind::Usual, false)
            .unwrap();
        assert_eq!(u.name, "latest-v2.0.0-dev-1-gabc");
        assert_eq!(
            fs::read(root.path().join("versions").join(&u.name).join("bin/omc")).unwrap(),
            b"omc 1"
        );
        let names: Vec<String> = store.installed().unwrap().into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["latest-v2.0.0-dev-1-gabc", "latest-v2.0.0-dev-2-gdef"]);
        assert_eq!(store.current().unwrap(), "latest-v2.0.0-dev-2-gdef");
        let error = store
            .update_to(&index, "latest", "v2.0.0-dev-3-g123", Kind::Usual, false)
            .err()
            .unwrap();
        assert!(error.to_string().contains("has no build"), "{error}");
    }

    #[test]
    fn switches_to_the_gui_build() {
        let root = tempfile::tempdir().unwrap();
        let served = Files::default();
        let omc = Item::File("bin/omc", b"omc", true);
        publish(&served, "cli", std::slice::from_ref(&omc), "v1.27.2", "1000");
        publish(
            &served,
            "gui",
            &[omc, Item::File("bin/OMEdit", b"OMEdit", true)],
            "v1.27.2",
            "1000",
        );
        let platform = crate::platforms().pop().unwrap();
        {
            let mut files = served.lock().unwrap();
            let index: serde_json::Value = serde_json::from_slice(&files["channels.json"]).unwrap();
            let mut builds = serde_json::Map::new();
            builds.insert(platform.clone(), index["channels"]["gui"][&platform].clone());
            builds.insert(format!("{platform}-cli"), index["channels"]["cli"][&platform].clone());
            let index = serde_json::json!({"format": 2, "channels": {"1.27": builds}});
            files.insert("channels.json".into(), serde_json::to_vec(&index).unwrap());
        }
        let index = format!("{}/channels.json", serve(served.clone()));
        let store = Store::open(root.path(), &Stderr).unwrap();
        let name = |kind| store.update(&index, None, kind, 2, false).unwrap().name;
        assert_eq!(
            store.update(&index, Some("1.27"), Kind::Cli, 2, false).unwrap().name,
            "1.27-cli-v1.27.2"
        );
        assert_eq!(name(Kind::Usual), "1.27-cli-v1.27.2");
        assert_eq!(name(Kind::Gui), "1.27-v1.27.2");
    }

    #[test]
    fn falls_back_to_the_cli_build() {
        let root = tempfile::tempdir().unwrap();
        let served = Files::default();
        publish(
            &served,
            "1.27",
            &[Item::File("bin/omc", b"omc", true)],
            "v1.27.2",
            "1000",
        );
        let platform = crate::platforms().pop().unwrap();
        {
            let mut files = served.lock().unwrap();
            let index = String::from_utf8(files["channels.json"].clone()).unwrap();
            let index = index.replace(&format!("\"{platform}\":"), &format!("\"{platform}-cli\":"));
            files.insert("channels.json".into(), index.into_bytes());
        }
        let index = format!("{}/channels.json", serve(served.clone()));
        let store = Store::open(root.path(), &Stderr).unwrap();
        let u = store.update(&index, Some("1.27"), Kind::Usual, 2, false).unwrap();
        assert_eq!(u.name, "1.27-cli-v1.27.2");
        let u = store.update(&index, None, Kind::Usual, 2, false).unwrap();
        assert_eq!((u.name.as_str(), u.fetched), ("1.27-cli-v1.27.2", 0));
    }

    #[cfg(unix)]
    #[test]
    fn installs_links_and_modes() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let items = [
            Item::File("lib/libx.so.1", b"elf", false),
            Item::Link("lib/libx.so", "libx.so.1"),
            Item::File("bin/omc", b"#!", true),
            Item::Link("A.framework/Versions/Current", "A"),
            Item::File("A.framework/Versions/A/A", b"macho", true),
        ];
        let served = Files::default();
        publish(&served, "latest", &items, "v1", "1000");
        let index = format!("{}/channels.json", serve(served.clone()));
        let store = Store::open(root.path(), &Stderr).unwrap();
        store.update(&index, None, Kind::Usual, 2, false).unwrap();
        let current = root.path().join("current");
        assert_eq!(
            fs::read_link(current.join("lib/libx.so")).unwrap(),
            Path::new("libx.so.1")
        );
        assert_eq!(
            fs::read(current.join("A.framework/Versions/Current/A")).unwrap(),
            b"macho"
        );
        let mode = |p: &str| fs::metadata(current.join(p)).unwrap().permissions().mode() & 0o111;
        assert_eq!((mode("bin/omc"), mode("lib/libx.so.1")), (0o111, 0));

        publish(&served, "latest", &items, "v2", "2000");
        let u = store.update(&index, None, Kind::Usual, 2, false).unwrap();
        assert_eq!((u.linked, u.fetched), (3, 0));
        assert_eq!(
            fs::read_link(current.join("lib/libx.so")).unwrap(),
            Path::new("libx.so.1")
        );
    }

    /// The launchers in bin/, without .cmd.
    fn launchers(root: &Path) -> Vec<String> {
        let mut names: Vec<String> = (fs::read_dir(root.join("bin")).unwrap().flatten())
            .map(|e| e.file_name().into_string().unwrap())
            .map(|n| n.strip_suffix(".cmd").map_or(n.clone(), str::to_owned))
            .collect();
        names.sort();
        names
    }

    /// A stand-in program that prints its home: a script that prints the
    /// directory above its own, or cmd.exe run as `cmd /c set OPENMODELICAHOME`.
    fn stand_in() -> Vec<u8> {
        if cfg!(windows) {
            fs::read(r"C:\Windows\System32\cmd.exe").unwrap()
        } else {
            b"#!/bin/sh\necho \"$(dirname \"$(dirname \"$0\")\")\" \"$@\"\n".to_vec()
        }
    }

    /// The home of the program that a launcher runs.
    fn run(root: &Path, launcher: &str) -> String {
        let bin = root.join("bin");
        let out = if cfg!(windows) {
            let mut c = std::process::Command::new(bin.join(format!("{launcher}.cmd")));
            c.args(["/c", "set", "OPENMODELICAHOME"]).output().unwrap()
        } else {
            std::process::Command::new(bin.join(launcher))
                .arg("x y")
                .output()
                .unwrap()
        };
        assert!(out.status.success());
        let out = String::from_utf8(out.stdout).unwrap();
        let out = out.trim_end();
        let home = out.strip_prefix("OPENMODELICAHOME=").or(out.strip_suffix(" x y"));
        home.unwrap().to_owned()
    }

    #[test]
    fn writes_launchers() {
        let root = tempfile::tempdir().unwrap();
        let home = |name: &str| root.path().join("versions").join(name).to_str().unwrap().to_owned();
        let exe = if cfg!(windows) { ".exe" } else { "" };
        let (omc, oms) = (format!("bin/omc{exe}"), format!("bin/OMSimulator{exe}"));
        let script = &stand_in()[..];
        let served = Files::default();
        publish(
            &served,
            "latest",
            &[Item::File(&omc, script, true)],
            "v2.0.0-dev-1-gabc",
            "1000",
        );
        let index = format!("{}/channels.json", serve(served.clone()));
        let store = Store::open(root.path(), &Stderr).unwrap();
        fs::create_dir_all(root.path().join("bin")).unwrap();
        fs::write(root.path().join("bin").join("mine"), "#!/bin/sh\n# mine\n").unwrap();

        store.update(&index, None, Kind::Usual, 2, false).unwrap();
        assert_eq!(launchers(root.path()), ["mine", "omc", "omc-latest"]);
        assert_eq!(run(root.path(), "omc"), home("latest-v2.0.0-dev-1-gabc"));

        let items = [Item::File(&omc, script, true), Item::File(&oms, script, true)];
        publish(&served, "1.27", &items, "v1.27.2", "2000");
        store.update(&index, Some("1.27"), Kind::Usual, 2, false).unwrap();
        assert_eq!(
            launchers(root.path()),
            [
                "OMSimulator",
                "OMSimulator-1.27",
                "mine",
                "omc",
                "omc-1.27",
                "omc-latest"
            ]
        );
        assert_eq!(run(root.path(), "omc"), home("1.27-v1.27.2"));
        assert_eq!(run(root.path(), "OMSimulator-1.27"), home("1.27-v1.27.2"));
        assert_eq!(run(root.path(), "omc-latest"), home("latest-v2.0.0-dev-1-gabc"));

        store.set_default(Some("latest")).unwrap();
        assert_eq!(
            launchers(root.path()),
            ["OMSimulator-1.27", "mine", "omc", "omc-1.27", "omc-latest"]
        );
        assert_eq!(run(root.path(), "omc"), home("latest-v2.0.0-dev-1-gabc"));

        store.remove("1.27-v1.27.2").unwrap();
        assert_eq!(launchers(root.path()), ["mine", "omc", "omc-latest"]);
    }

    #[cfg(unix)]
    #[test]
    fn installs_bundles() {
        use std::os::unix::fs::MetadataExt;
        let root = tempfile::tempdir().unwrap();
        let script = &stand_in()[..];
        let items = [
            Item::File("OMEdit.app/Contents/MacOS/OMEdit", script, true),
            Item::File("OMEdit.app/Contents/MacOS/OMShell", script, true),
            Item::File("OMEdit.app/Contents/MacOS/omc", script, true),
            Item::File("OMEdit.app/Contents/MacOS/ls/server", script, true),
            Item::File(
                "OMEdit.app/Contents/Frameworks/Q.framework/Versions/A/Q",
                b"macho",
                true,
            ),
            Item::Link("OMEdit.app/Contents/Frameworks/Q.framework/Versions/Current", "A"),
            Item::Link("OMEdit.app/Contents/Frameworks/Q.framework/Q", "Versions/Current/Q"),
            Item::Link(
                "OMShell.app/Contents/Frameworks",
                "../../OMEdit.app/Contents/Frameworks",
            ),
            Item::Link(
                "OMShell.app/Contents/MacOS/OMShell",
                "../../../OMEdit.app/Contents/MacOS/OMShell",
            ),
            // Not in the list, so it stays symbolic.
            Item::Link("OMShell.app/Contents/Other", "../../OMEdit.app/Contents/Frameworks"),
            Item::File(
                ".hardlinks",
                b"OMShell.app/Contents/Frameworks\nOMShell.app/Contents/MacOS/OMShell\n",
                false,
            ),
        ];
        let served = Files::default();
        publish(&served, "latest", &items, "v1", "1000");
        let index = format!("{}/channels.json", serve(served.clone()));
        let store = Store::open(root.path(), &Stderr).unwrap();
        let u = store.update(&index, None, Kind::Usual, 2, false).unwrap();
        assert_eq!((u.linked, u.fetched), (0, 5));

        let check = |name: &str| {
            let home = root.path().join("versions").join(name);
            let (edit, shell) = (home.join("OMEdit.app/Contents"), home.join("OMShell.app/Contents"));
            let q = "Frameworks/Q.framework";
            for file in [&format!("{q}/Versions/A/Q"), "MacOS/OMShell"] {
                let (a, b) = (edit.join(file), shell.join(file));
                assert!(b.symlink_metadata().unwrap().is_file(), "{file}");
                assert_eq!(a.metadata().unwrap().ino(), b.metadata().unwrap().ino(), "{file}");
            }
            assert!(shell.join("Frameworks").symlink_metadata().unwrap().is_dir());
            for app in [&edit, &shell] {
                let link = |p: &str| fs::read_link(app.join(q).join(p)).unwrap();
                assert_eq!(link("Versions/Current"), Path::new("A"));
                assert_eq!(link("Q"), Path::new("Versions/Current/Q"));
            }
            assert!(fs::read_link(shell.join("Other")).is_ok());
            assert!(!home.join(".hardlinks").exists());
        };
        check("latest-v1");
        let expected = [
            "OMEdit",
            "OMEdit-latest",
            "OMShell",
            "OMShell-latest",
            "omc",
            "omc-latest",
        ];
        assert_eq!(launchers(root.path()), expected);
        let contents = |app: &str, v: &str| {
            let home = root.path().join("versions").join(format!("latest-{v}"));
            home.join(app).join("Contents").to_str().unwrap().to_owned()
        };
        assert_eq!(run(root.path(), "omc"), contents("OMEdit.app", "v1"));
        assert_eq!(run(root.path(), "OMShell"), contents("OMShell.app", "v1"));

        publish(&served, "latest", &items, "v2", "2000");
        let u = store.update(&index, None, Kind::Usual, 1, false).unwrap();
        assert_eq!((u.linked, u.fetched), (5, 0));
        check("latest-v2");
        assert_eq!(run(root.path(), "omc-latest"), contents("OMEdit.app", "v2"));
    }

    #[test]
    fn rejects_a_hard_link_that_is_no_link() {
        let dir = tempfile::tempdir().unwrap();
        let zip = dir.path().join("a.zip");
        let items = [Item::File("a", b"a", false), Item::File(".hardlinks", b"a\n", false)];
        write_zip(&zip, &items);
        let error = Manifest::of_zip(&zip, "a.zip", Some("v1")).err().unwrap();
        assert!(error.to_string().contains("not a symbolic link"), "{error}");
    }

    #[test]
    fn orders_versions() {
        let order = [
            "v1.26.9",
            "v1.27.0-dev",
            "v1.27.0-dev.beta.1",
            "v1.27.0-dev.beta.3",
            "v1.27.0",
            "v1.27.0-2-gabc",
            "v1.28.0-dev-2214-g86199a88e7",
            "v1.28.0-dev.beta.1-16-g09ba9553f1",
            "v2.0.0-dev-99-g2696ee5c4a",
            "v2.0.0-dev-115-g75134f7cf8",
        ];
        let versions: Vec<Version> = order.iter().map(|v| Version::parse(v).unwrap()).collect();
        for (i, w) in versions.windows(2).enumerate() {
            assert!(w[0] < w[1], "{} < {}", order[i], order[i + 1]);
        }
        assert!(Version::parse("v1.27.2").unwrap().is_release());
        assert!(!Version::parse("v1.28.0-beta.1").unwrap().is_release());
        assert!(!Version::parse("v1.27.0-2-gabc").unwrap().is_release());
        assert!(Version::parse("20261205T035353Z").is_none());
    }

    #[test]
    fn chooses_the_default() {
        let root = tempfile::tempdir().unwrap();
        let served = Files::default();
        let items = [Item::File("bin/x", b"x", false)];
        let index = format!("{}/channels.json", serve(served.clone()));
        let store = Store::open(root.path(), &Stderr).unwrap();
        let update = |channel: &str, version: &str, created: &str| {
            publish(&served, channel, &items, version, created);
            store.update(&index, Some(channel), Kind::Usual, 2, false).unwrap();
            store.current().unwrap()
        };
        // The newest release, whatever was installed last.
        assert_eq!(
            update("latest", "v2.0.0-dev-1-gabc", "1000"),
            "latest-v2.0.0-dev-1-gabc"
        );
        assert_eq!(update("1.27", "v1.27.2", "2000"), "1.27-v1.27.2");
        assert_eq!(update("1.24", "v1.24.5", "3000"), "1.27-v1.27.2");
        assert_eq!(update("rust-1.28", "v1.28.0-beta.1-3-ge1eef71", "4000"), "1.27-v1.27.2");

        // A channel follows its updates.
        store.set_default(Some("latest")).unwrap();
        assert_eq!(store.current().unwrap(), "latest-v2.0.0-dev-1-gabc");
        assert_eq!(
            update("latest", "v2.0.0-dev-2-gdef", "5000"),
            "latest-v2.0.0-dev-2-gdef"
        );
        assert_eq!(
            update("latest", "v2.0.0-dev-10-g123", "5000"),
            "latest-v2.0.0-dev-10-g123"
        );

        store.set_default(Some("1.24-v1.24.5")).unwrap();
        assert_eq!(update("1.27", "v1.27.3", "6000"), "1.24-v1.24.5");
        assert!(store.remove("1.24-v1.24.5").is_err());
        assert!(store.set_default(Some("1.99")).is_err());

        store.set_default(None).unwrap();
        assert_eq!(store.current().unwrap(), "1.27-v1.27.3");
        store.remove("1.27-v1.27.3").unwrap();
        assert_eq!(store.current().unwrap(), "1.27-v1.27.2");

        // A channel: all its versions, but not the channel of the default.
        store.set_default(Some("latest")).unwrap();
        assert!(store.remove("latest").is_err());
        store.set_default(None).unwrap();
        store.remove("1.27").unwrap();
        assert_eq!(store.current().unwrap(), "1.24-v1.24.5");
        let names: Vec<String> = store.installed().unwrap().into_iter().map(|(n, _)| n).collect();
        assert!(!names.iter().any(|n| n.starts_with("1.27-")), "{names:?}");
        assert!(store.remove("1.27").is_err());
    }
}
