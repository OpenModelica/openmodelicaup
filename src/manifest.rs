//! The manifest of a zip, which `openmodelicaup manifest` writes, and the
//! channel index that lists the manifests.

use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zip::CompressionMethod;

use crate::elf::{self, Versions};

pub const FORMAT: u32 = 1;
/// The format of the channel index.
pub const INDEX_FORMAT: u32 = 2;
/// The file at the root of a zip that lists, one path per line, the symbolic
/// links of the zip that stand for hard links. It is not installed.
pub const HARDLINKS: &str = ".hardlinks";

#[derive(Serialize, Deserialize)]
pub struct Manifest {
    pub format: u32,
    pub created: String,
    /// The version of the build, which names its install directory.
    pub version: String,
    /// The URL of the zip, relative to that of the manifest.
    pub zip: String,
    pub zip_size: u64,
    pub files: Vec<Entry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<Link>,
    /// By architecture, the highest versions of glibc and libstdc++ that the
    /// ELF files need.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub requires: BTreeMap<String, Versions>,
}

#[derive(Serialize, Deserialize)]
pub struct Entry {
    pub path: String,
    pub size: u64,
    pub sha256: String,
    pub method: Method,
    /// The position of the compressed data in the zip.
    pub offset: u64,
    pub length: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exec: bool,
}

#[derive(Serialize, Deserialize)]
pub struct Link {
    pub path: String,
    pub target: String,
    /// The link stands for a tree of hard links to the files of its target.
    /// Only the zip says so (HARDLINKS); any other link stays symbolic.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hardlink: bool,
}

/// What a link with `hardlink` stands for, with paths from the root of the tree.
pub struct Copies<'a> {
    /// The file to link to, and the path of the hard link.
    pub files: Vec<(&'a Entry, String)>,
    /// The symbolic links below the target: their new paths, and their targets.
    pub links: Vec<(String, &'a str)>,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Method {
    Stored,
    Deflate,
}

/// Channel, then platform (with `-cli` for the build without GUI), then the
/// build.
#[derive(Deserialize)]
pub struct Index {
    pub format: u32,
    pub channels: BTreeMap<String, BTreeMap<String, Build>>,
}

/// A build in the index: its manifest, relative to the index, and what a
/// client needs to know whether it has the build without fetching it.
#[derive(Deserialize)]
pub struct Build {
    pub manifest: String,
    pub sha256: String,
    pub version: String,
    /// The requires of the manifest.
    #[serde(default)]
    pub requires: BTreeMap<String, Versions>,
    /// The older builds of the channel that the server keeps, newest first.
    #[serde(default)]
    pub older: Vec<Build>,
}

impl Build {
    /// The glibc and libstdc++ versions of `requires` for this computer that
    /// `system` does not have; none when `system` is not known.
    pub fn unmet<'a>(&'a self, system: &Versions) -> Vec<(&'a str, &'a str)> {
        match self.requires.get(std::env::consts::ARCH) {
            Some(needed) if !system.is_empty() => elf::unmet(needed, system),
            _ => Vec::new(),
        }
    }
}

impl Index {
    pub fn parse(bytes: &[u8]) -> Result<Index> {
        let index: Index = serde_json::from_slice(bytes).context("invalid channel index")?;
        if index.format != INDEX_FORMAT {
            bail!(
                "channel index format {} is not supported; update openmodelicaup",
                index.format
            );
        }
        Ok(index)
    }
}

/// Resolves `url` against `base`, as a browser would for a link without `..`.
pub fn join_url(base: &str, url: &str) -> String {
    if url.contains("://") {
        return url.to_owned();
    }
    let authority = base.find("://").map_or(0, |i| i + 3);
    if let Some(path) = url.strip_prefix('/') {
        let origin = base[authority..].find('/').map_or(base.len(), |i| authority + i);
        return format!("{}/{path}", &base[..origin]);
    }
    let dir = base
        .rfind('/')
        .filter(|&i| i >= authority)
        .map_or(base.len(), |i| i + 1);
    let sep = if dir == base.len() { "/" } else { "" };
    format!("{}{sep}{url}", &base[..dir])
}

impl Manifest {
    pub fn parse(bytes: &[u8]) -> Result<Manifest> {
        let m: Manifest = serde_json::from_slice(bytes).context("invalid manifest")?;
        m.check()?;
        Ok(m)
    }

    fn check(&self) -> Result<()> {
        if self.format != FORMAT {
            bail!(
                "manifest format {} is not supported; update openmodelicaup",
                self.format
            );
        }
        if self.created.is_empty() || !self.created.bytes().all(|b| b.is_ascii_alphanumeric()) {
            bail!("invalid creation time {:?} in manifest", self.created);
        }
        if self.version.is_empty()
            || self.version.len() > 100
            || self.version.starts_with(['.', '-'])
            || !self
                .version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._+~-".contains(&b))
        {
            bail!("invalid version {:?} in manifest", self.version);
        }
        if self.zip.is_empty() {
            bail!("the manifest names no zip");
        }
        // Windows and macOS file systems ignore case.
        let mut seen = HashSet::new();
        let paths = self
            .files
            .iter()
            .map(|e| &e.path)
            .chain(self.links.iter().map(|l| &l.path));
        for path in paths.clone() {
            check_path(path)?;
            if !seen.insert(path.to_lowercase()) {
                bail!("{path} is twice in the manifest");
            }
        }
        let links: HashSet<String> = self.links.iter().map(|l| l.path.to_lowercase()).collect();
        for path in paths {
            let lower = path.to_lowercase();
            let mut prefixes = lower.match_indices('/').map(|(i, _)| &lower[..i]);
            if let Some(link) = prefixes.find(|p| links.contains(*p)) {
                bail!("{path} is below the symbolic link {link}");
            }
        }
        for e in &self.files {
            if e.sha256.len() != 64 || !e.sha256.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
                bail!("invalid SHA-256 for {} in manifest", e.path);
            }
            if e.offset.checked_add(e.length).is_none_or(|end| end > self.zip_size) {
                bail!("{} is outside the zip", e.path);
            }
        }
        for l in &self.links {
            check_link(&l.path, &l.target)?;
        }
        for l in self.links.iter().filter(|l| l.hardlink) {
            self.copies(l)?;
        }
        Ok(())
    }

    /// The hard links that `link` stands for. The symbolic links below its
    /// target stay symbolic, so they must not leave the target.
    pub fn copies(&self, link: &Link) -> Result<Copies<'_>> {
        let target = resolve(&link.path, &link.target);
        // The path below the target; empty for the target itself.
        let below = |path: &'_ str| -> Option<usize> {
            let rest = path.strip_prefix(target.as_str())?;
            (rest.is_empty() || rest.starts_with('/')).then_some(target.len())
        };
        let files: Vec<(&Entry, String)> = (self.files.iter())
            .filter_map(|e| Some((e, format!("{}{}", link.path, &e.path[below(&e.path)?..]))))
            .collect();
        if files.is_empty() {
            bail!("the hard link {} has no files at {target:?}", link.path);
        }
        let mut links = Vec::new();
        for l in &self.links {
            let Some(at) = below(&l.path) else { continue };
            if l.hardlink {
                bail!("the hard link {} is below the target of {}", l.path, link.path);
            }
            let rest = &l.path[at..];
            check_link(rest.trim_start_matches('/'), &l.target)
                .with_context(|| format!("cannot hard-link {target} as {}", link.path))?;
            links.push((format!("{}{rest}", link.path), l.target.as_str()));
        }
        Ok(Copies { files, links })
    }

    /// The manifest of the zip at `path`, which will be served at `zip_url`.
    /// The version defaults to the creation time.
    pub fn of_zip(path: &Path, zip_url: &str, version: Option<&str>) -> Result<Manifest> {
        let file = File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
        let zip_size = file.metadata()?.len();
        let mut archive = zip::ZipArchive::new(BufReader::new(file))?;
        let (mut files, mut links, mut requires) = (Vec::new(), Vec::<Link>::new(), BTreeMap::new());
        let mut hardlinks = String::new();
        for i in 0..archive.len() {
            let mut f = archive.by_index(i)?;
            let path = f.name().to_owned();
            if f.is_dir() {
                continue;
            }
            if f.is_symlink() {
                let mut target = String::new();
                f.read_to_string(&mut target)?;
                links.push(Link {
                    path,
                    target,
                    hardlink: false,
                });
                continue;
            }
            if path == HARDLINKS {
                f.read_to_string(&mut hardlinks)
                    .with_context(|| format!("cannot read {HARDLINKS}"))?;
                continue;
            }
            let method = match f.compression() {
                CompressionMethod::Stored => Method::Stored,
                CompressionMethod::Deflated => Method::Deflate,
                m => bail!("{path} is compressed with {m}; only stored and deflate are supported"),
            };
            let offset = f.data_start().with_context(|| format!("no data offset for {path}"))?;
            let (size, length) = (f.size(), f.compressed_size());
            let exec = f.unix_mode().is_some_and(|m| m & 0o111 != 0);
            let mut data = Vec::with_capacity(size.try_into().unwrap_or(0));
            f.read_to_end(&mut data)
                .with_context(|| format!("cannot read {path}"))?;
            let sha256 = crate::fetch::hex(&Sha256::digest(&data));
            if let Some((arch, needed)) = elf::needs(&data) {
                elf::merge(requires.entry(arch.to_owned()).or_default(), needed);
            }
            files.push(Entry {
                path,
                size,
                sha256,
                method,
                offset,
                length,
                exec,
            });
        }
        for path in hardlinks.lines().filter(|l| !l.is_empty()) {
            let Some(link) = links.iter_mut().find(|l| l.path == path) else {
                bail!("{HARDLINKS} lists {path}, which is not a symbolic link in the zip");
            };
            link.hardlink = true;
        }
        let created = created();
        let m = Manifest {
            format: FORMAT,
            version: version.unwrap_or(&created).to_owned(),
            created,
            zip: zip_url.to_owned(),
            zip_size,
            files,
            links,
            requires,
        };
        m.check()?;
        Ok(m)
    }
}

fn check_path(path: &str) -> Result<()> {
    let safe = path
        .split('/')
        .all(|c| !c.is_empty() && c != "." && c != ".." && !c.contains(['\\', ':', '\0']));
    if !safe {
        bail!("unsafe path {path:?} in manifest");
    }
    Ok(())
}

/// The path from the root of the tree that `target` of the link at `path` names.
fn resolve(path: &str, target: &str) -> String {
    let mut parts: Vec<&str> = path.split('/').collect();
    parts.pop();
    for c in target.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(c),
        }
    }
    parts.join("/")
}

/// A link may point anywhere inside the tree, but not out of it.
fn check_link(path: &str, target: &str) -> Result<()> {
    let mut depth = path.matches('/').count();
    let ok = !target.is_empty()
        && !target.starts_with('/')
        && !target.contains(['\\', '\0'])
        && target.split('/').all(|c| match c {
            "" | "." => true,
            ".." if depth == 0 => false,
            ".." => {
                depth -= 1;
                true
            }
            _ => {
                depth += 1;
                true
            }
        });
    if !ok {
        bail!("the symbolic link {path} points out of the tree, to {target:?}");
    }
    Ok(())
}

/// The UTC time, or that of `SOURCE_DATE_EPOCH`, as YYYYMMDDTHHMMSSZ.
fn created() -> String {
    let secs = std::env::var("SOURCE_DATE_EPOCH")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()));
    stamp(secs)
}

fn stamp(secs: u64) -> String {
    // civil_from_days of https://howardhinnant.github.io/date_algorithms.html
    let z = (secs / 86400) as i64 + 719468;
    let (era, doe) = (z.div_euclid(146097), z.rem_euclid(146097));
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    let t = secs % 86400;
    format!("{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z", t / 3600, t / 60 % 60, t % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn records_the_glibc_version() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.zip");
        let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("bin/omc", options).unwrap();
        zip.write_all(&std::fs::read(std::env::current_exe().unwrap()).unwrap())
            .unwrap();
        zip.start_file("README", options).unwrap();
        zip.write_all(b"text").unwrap();
        zip.finish().unwrap();
        let m = Manifest::of_zip(&path, "a.zip", Some("v1")).unwrap();
        let glibc = &m.requires[std::env::consts::ARCH]["GLIBC"];
        assert!(glibc.starts_with("2."), "{glibc}");
        let json = serde_json::to_string(&m).unwrap();
        assert!(Manifest::parse(json.as_bytes()).unwrap().requires == m.requires);
    }

    fn manifest(files: &str, links: &str) -> Result<Manifest> {
        let json = format!(
            r#"{{"format":1,"created":"20261205T035353Z","version":"v1.28.0-dev-1-gabc","zip":"a.zip","zip_size":100,"files":[{files}],"links":[{links}]}}"#
        );
        Manifest::parse(json.as_bytes())
    }

    fn file(path: &str, offset: u64, length: u64) -> String {
        format!(
            r#"{{"path":"{path}","size":1,"sha256":"{}","method":"deflate","offset":{offset},"length":{length}}}"#,
            "0".repeat(64)
        )
    }

    fn link(path: &str, target: &str) -> String {
        format!(r#"{{"path":"{path}","target":"{target}"}}"#)
    }

    #[test]
    fn paths() {
        for ok in ["bin/omc.exe", "a", "share/omc/x.y"] {
            assert!(check_path(ok).is_ok(), "{ok}");
        }
        for bad in ["", "/a", "a/", "a//b", "../a", "a/../b", "./a", "a\\b", "C:a", "a:b"] {
            assert!(check_path(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn links() {
        for (path, target) in [
            ("lib/a.so", "a.so.1"),
            ("a/b/c", "../../d"),
            ("A/Current", "./A"),
            ("x", "y/../z"),
        ] {
            assert!(check_link(path, target).is_ok(), "{path} -> {target}");
        }
        for (path, target) in [
            ("lib/a", "/etc/passwd"),
            ("a", "../b"),
            ("a/b", "../../c"),
            ("a", ""),
            ("a", "b\\c"),
        ] {
            assert!(check_link(path, target).is_err(), "{path} -> {target}");
        }
    }

    #[test]
    fn parses() {
        let m = manifest(
            &[file("bin/a", 0, 10), file("bin/b", 10, 90)].join(","),
            &link("bin/c", "a"),
        )
        .unwrap();
        assert_eq!(m.files.len(), 2);
        assert_eq!(m.files[1].method, Method::Deflate);
        assert!(!m.files[0].exec);
        assert_eq!(m.links[0].target, "a");
    }

    #[test]
    fn hard_links() {
        let hard = |path: &str, target: &str| format!(r#"{{"path":"{path}","target":"{target}","hardlink":true}}"#);
        let files = [file("A/F/V/1/x", 0, 1), file("A/F2/y", 1, 1)].join(",");
        let current = link("A/F/V/Current", "1");
        let m = manifest(&files, &[current.clone(), hard("B/F", "../A/F")].join(",")).unwrap();
        assert!(!m.links[0].hardlink);
        let c = m.copies(&m.links[1]).unwrap();
        let paths: Vec<_> = (c.files.iter()).map(|(e, p)| (e.path.as_str(), p.as_str())).collect();
        assert_eq!(paths, [("A/F/V/1/x", "B/F/V/1/x")]);
        assert_eq!(c.links, [("B/F/V/Current".to_owned(), "1")]);
        let m = manifest(&files, &hard("B/y", "../A/F2/y")).unwrap();
        assert_eq!(m.copies(&m.links[0]).unwrap().files[0].1, "B/y");

        for links in [
            // Nothing there, only through a symbolic link, or itself below its target.
            hard("B/F", "../A/G"),
            [current, hard("B/F", "../A/F/V/Current")].join(","),
            hard("A/G", "../A"),
            // A symbolic link out of the target means another file elsewhere.
            [link("A/F/up", "../F2/y"), hard("B/F", "../A/F")].join(","),
        ] {
            assert!(manifest(&files, &links).is_err(), "{links}");
        }
    }

    #[test]
    fn rejects() {
        assert!(manifest(&[file("bin/a", 0, 1), file("BIN/A", 1, 1)].join(","), "").is_err());
        assert!(manifest(&file("bin/a", 90, 11), "").is_err());
        assert!(manifest(&file("../a", 0, 1), "").is_err());
        assert!(manifest(&file("lib/a/b", 0, 1), &link("lib/a", "x")).is_err());
        assert!(manifest(&file("lib/a", 0, 1), &link("lib/A", "x")).is_err());
        assert!(manifest("", &link("lib/a", "../../x")).is_err());
        let empty = |format, created, version| {
            format!(
                r#"{{"format":{format},"created":"{created}","version":"{version}","zip":"a","zip_size":0,"files":[]}}"#
            )
        };
        assert!(Manifest::parse(empty(1, "1", "1.28.0~dev+1").as_bytes()).is_ok());
        assert!(Manifest::parse(empty(2, "1", "1").as_bytes()).is_err());
        assert!(Manifest::parse(empty(1, "../x", "1").as_bytes()).is_err());
        for bad in ["", "../x", "a/b", ".x", "-x", "a b", "a\\b"] {
            assert!(Manifest::parse(empty(1, "1", bad).as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn stamps() {
        assert_eq!(stamp(0), "19700101T000000Z");
        assert_eq!(stamp(951782400), "20000229T000000Z");
        assert_eq!(stamp(1796507624), "20261205T215344Z");
    }

    #[test]
    fn joins_urls() {
        let index = "https://build.openmodelica.org/omc/builds/channels.json";
        assert_eq!(
            join_url(index, "windows/latest/a.json"),
            "https://build.openmodelica.org/omc/builds/windows/latest/a.json"
        );
        assert_eq!(join_url(index, "/x/y"), "https://build.openmodelica.org/x/y");
        assert_eq!(join_url(index, "http://other/z"), "http://other/z");
        assert_eq!(join_url("http://127.0.0.1:80", "a"), "http://127.0.0.1:80/a");
        assert_eq!(join_url("http://127.0.0.1:80/b", "/a"), "http://127.0.0.1:80/a");
    }
}
