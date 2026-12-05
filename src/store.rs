//! The installed versions below the root directory:
//!
//!   versions/<name>/      an install tree
//!   versions/<name>.json  its state; a tree without one is incomplete
//!   current               the link to the current version
//!
//! The trees share the files they have in common as hard links, so that a
//! new version writes only what changed and any tree can be deleted.

use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result, bail};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::fetch::{self, Job};
use crate::manifest::{Index, Manifest, join_url};
use crate::sys;

#[derive(Serialize, Deserialize)]
struct State {
    channel: String,
    cli: bool,
    created: String,
    manifest_sha256: String,
    files: Vec<StateFile>,
}

#[derive(Serialize, Deserialize)]
struct StateFile {
    path: String,
    size: u64,
    sha256: String,
    #[serde(default)]
    exec: bool,
    /// The modification time after install, in nanoseconds since 1970.
    mtime: u64,
}

pub struct Updated {
    pub name: String,
    pub linked: usize,
    pub fetched: usize,
}

pub struct Store {
    root: PathBuf,
    versions: PathBuf,
    _lock: File,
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

/// The manifest URL of the build of `channel` for this machine.
pub fn find_build(index_url: &str, index: &Index, channel: &str, cli: bool) -> Result<String> {
    let builds = index
        .channels
        .get(channel)
        .with_context(|| format!("there is no channel {channel}"))?;
    let platforms = crate::platforms();
    let wanted = platforms
        .iter()
        .map(|p| if cli { format!("{p}-cli") } else { p.clone() });
    if let Some(url) = wanted.into_iter().find_map(|key| builds.get(&key)) {
        return Ok(join_url(index_url, url));
    }
    let others: Vec<&str> = builds.keys().map(String::as_str).collect();
    bail!(
        "channel {channel} has no build for {}; it has {}",
        platforms.join(" or "),
        others.join(", ")
    );
}

impl Store {
    pub fn open(root: &Path) -> Result<Store> {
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
                Err(e) => eprintln!("warning: ignoring {}: {e}", path.display()),
            }
        }
        out.sort_by(|a, b| a.1.created.cmp(&b.1.created).then_with(|| a.0.cmp(&b.0)));
        Ok(out)
    }

    fn current(&self) -> Option<String> {
        let target = fs::read_link(self.root.join("current")).ok()?;
        Some(target.file_name()?.to_str()?.to_owned())
    }

    fn set_current(&self, name: &str) -> Result<()> {
        let link = self.root.join("current");
        sys::replace_link(&link, &self.versions.join(name)).with_context(|| format!("cannot link {}", link.display()))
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

    /// Installs the newest build of `channel` and makes it current. Without a
    /// channel, follows the current version (with `cli`, its CLI build).
    pub fn update(&self, index_url: &str, channel: Option<&str>, cli: bool, keep: usize) -> Result<Updated> {
        self.clean()?;
        let installed = self.installed()?;
        let current = self.current();
        let current = installed
            .iter()
            .find(|(n, _)| Some(n) == current.as_ref())
            .map(|(_, s)| s);
        let (channel, cli) = match (channel, current) {
            (Some(c), _) => (c, cli),
            (None, Some(s)) => (s.channel.as_str(), s.cli || cli),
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
        let manifest_url = find_build(index_url, &index, channel, cli)?;
        let bytes = fetch::get(&agent, &manifest_url)?;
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
        } else {
            let name = &updated.name;
            if taken(name) && !self.delete(name) {
                bail!("cannot replace {name}: a program from it runs");
            }
            let zip = join_url(&manifest_url, &manifest.zip);
            let files = self
                .install(&agent, &zip, &manifest, &installed, &mut updated)
                .inspect_err(|_| {
                    self.discard(&updated.name);
                })?;
            let state = State {
                channel: channel.to_owned(),
                cli,
                created: manifest.created.clone(),
                manifest_sha256,
                files,
            };
            let path = self.state_path(&updated.name);
            let tmp = path.with_extension("json.tmp");
            fs::write(&tmp, serde_json::to_vec(&state)?).and_then(|()| fs::rename(&tmp, &path))?;
        }
        if self.current().as_ref() != Some(&updated.name) {
            self.set_current(&updated.name)?;
        }
        self.prune(channel, cli, keep)?;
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
        println!(
            "{}: {} files are installed already, {} to download ({mb:.1} MB)",
            updated.name, updated.linked, updated.fetched
        );
        fetch::fetch(agent, zip, manifest.zip_size, &jobs)?;
        for (link, dest) in manifest.links.iter().zip(&links) {
            sys::symlink(&link.target, dest).with_context(|| format!("cannot create {}", dest.display()))?;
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
                println!("kept {name}: a program from it runs");
            }
        }
        Ok(())
    }

    pub fn list(&self) -> Result<()> {
        let current = self.current();
        for (name, _) in self.installed()? {
            println!("{} {name}", if Some(&name) == current.as_ref() { '*' } else { ' ' });
        }
        Ok(())
    }

    fn find(&self, name: &str) -> Result<()> {
        if !self.installed()?.iter().any(|(n, _)| n == name) {
            bail!("{name} is not installed; see openmodelicaup list");
        }
        Ok(())
    }

    pub fn set_default(&self, name: &str) -> Result<()> {
        self.find(name)?;
        self.set_current(name)
    }

    pub fn remove(&self, name: &str) -> Result<()> {
        self.find(name)?;
        if self.current().as_deref() == Some(name) {
            bail!("{name} is the current version");
        }
        if !self.delete(name) {
            bail!("cannot remove {name}: a program from it runs");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fetch::tests::{Item, write_zip};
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

    /// Publishes a build of `items` the way CI does: an immutable zip and a
    /// manifest that names it.
    fn publish(files: &Files, items: &[Item], version: &str, created: &str) {
        let dir = tempfile::tempdir().unwrap();
        let zip = dir.path().join(format!("om-{created}.zip"));
        write_zip(&zip, items);
        let mut manifest = Manifest::of_zip(&zip, &format!("om-{created}.zip"), Some(version)).unwrap();
        manifest.created = created.to_owned();
        let mut files = files.lock().unwrap();
        files.insert(format!("om-{created}.zip"), fs::read(&zip).unwrap());
        files.insert("om.zip.manifest.json".into(), serde_json::to_vec(&manifest).unwrap());
        let platform = crate::platforms().pop().unwrap();
        let index =
            format!(r#"{{"format":1,"channels":{{"latest":{{"{platform}":"builds/latest/om.zip.manifest.json"}}}}}}"#);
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
        publish(&served, &v1, "v1", "1000");
        let index = format!("{}/channels.json", serve(served.clone()));
        let store = Store::open(root.path()).unwrap();

        let u = store.update(&index, None, false, 2).unwrap();
        assert_eq!((u.name.as_str(), u.linked, u.fetched), ("latest-v1", 0, 4));
        assert_eq!(tree(&store, &u.name), files(&v1));

        let v2 = [
            Item::File("bin/omc", b"omc 2", true),
            Item::File("include/x.h", b"x", false),
            Item::File("empty", b"", false),
            Item::File("lib/big", &big, false),
        ];
        publish(&served, &v2, "v2", "2000");
        let u = store.update(&index, None, false, 2).unwrap();
        assert_eq!((u.name.as_str(), u.linked, u.fetched), ("latest-v2", 3, 1));
        assert_eq!(tree(&store, &u.name), files(&v2));
        assert_eq!(tree(&store, "latest-v1"), files(&v1));
        assert_eq!(store.current().as_deref(), Some("latest-v2"));

        let u = store.update(&index, None, false, 2).unwrap();
        assert_eq!((u.name.as_str(), u.linked, u.fetched), ("latest-v2", 0, 0));

        // A new build of the same version.
        fs::write(root.path().join("current").join("include").join("x.h"), "changed").unwrap();
        publish(&served, &v2, "v2", "3000");
        let u = store.update(&index, None, false, 2).unwrap();
        assert_eq!((u.name.as_str(), u.linked, u.fetched), ("latest-v2-3000", 3, 1));
        assert_eq!(tree(&store, &u.name), files(&v2));
        let names: Vec<String> = store.installed().unwrap().into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["latest-v2", "latest-v2-3000"]);

        store.set_default("latest-v2").unwrap();
        assert!(store.remove("latest-v2").is_err());
        store.remove("latest-v2-3000").unwrap();
        assert!(store.update(&index, Some("../x"), false, 2).is_err());
        let error = store.update(&index, Some("latest"), true, 2).err().unwrap().to_string();
        assert!(error.contains("has no build for"), "{error}");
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
        publish(&served, &items, "v1", "1000");
        let index = format!("{}/channels.json", serve(served.clone()));
        let store = Store::open(root.path()).unwrap();
        store.update(&index, None, false, 2).unwrap();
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

        publish(&served, &items, "v2", "2000");
        let u = store.update(&index, None, false, 2).unwrap();
        assert_eq!((u.linked, u.fetched), (3, 0));
        assert_eq!(
            fs::read_link(current.join("lib/libx.so")).unwrap(),
            Path::new("libx.so.1")
        );
    }
}
