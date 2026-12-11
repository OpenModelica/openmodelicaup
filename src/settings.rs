use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<String>,
    /// The versions of a channel that update keeps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep: Option<usize>,
}

pub const KEYS: [&str; 3] = ["root", "index", "keep"];

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").filter(|h| !h.is_empty()).map(PathBuf::from)
}

fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|d| !d.is_empty()).map(PathBuf::from)
}

/// `$OPENMODELICAUP_SETTINGS`, else settings.json in the user's settings directory.
pub fn path() -> Option<PathBuf> {
    if let Some(path) = env_dir("OPENMODELICAUP_SETTINGS") {
        return Some(path);
    }
    let dir = match std::env::consts::OS {
        "windows" => env_dir("APPDATA"),
        "macos" => home().map(|h| h.join("Library").join("Application Support")),
        _ => env_dir("XDG_CONFIG_HOME").or_else(|| home().map(|h| h.join(".config"))),
    };
    Some(dir?.join("openmodelicaup").join("settings.json"))
}

pub fn default_root() -> Result<PathBuf> {
    let base = match std::env::consts::OS {
        "windows" => env_dir("LOCALAPPDATA").map(|d| d.join("Programs")),
        "macos" => home().map(|h| h.join("Library").join("Application Support")),
        _ => env_dir("XDG_DATA_HOME").or_else(|| home().map(|h| h.join(".local").join("share"))),
    };
    Ok(base
        .context("cannot find the user's data directory; use --root")?
        .join("OpenModelica"))
}

impl Settings {
    /// No file means no settings.
    pub fn load(path: Option<&Path>) -> Result<Settings> {
        let Some(path) = path else {
            return Ok(Settings::default());
        };
        let data = match std::fs::read(path) {
            Ok(data) => data,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Settings::default()),
            Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
        };
        let settings: Settings =
            serde_json::from_slice(&data).with_context(|| format!("{} is not valid", path.display()))?;
        if let Some(root) = &settings.root
            && !root.is_absolute()
        {
            bail!("root in {} is not an absolute path: {}", path.display(), root.display());
        }
        Ok(settings)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let dir = path.parent().context("the settings file has no directory")?;
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self)? + "\n")
            .with_context(|| format!("cannot write {}", tmp.display()))?;
        std::fs::rename(&tmp, path).with_context(|| format!("cannot write {}", path.display()))
    }

    /// Sets key to value, or removes it for None.
    pub fn set(&mut self, key: &str, value: Option<&str>) -> Result<()> {
        match key {
            "root" => self.root = value.map(std::path::absolute).transpose()?,
            "index" => {
                if let Some(url) = value
                    && !(url.starts_with("https://") || url.starts_with("http://"))
                {
                    bail!("index must be an http or https URL: {url}");
                }
                self.index = value.map(str::to_owned)
            }
            "keep" => {
                let number = |v: &str| v.parse().with_context(|| format!("keep must be a number: {v}"));
                self.keep = value.map(number).transpose()?
            }
            _ => bail!("unknown setting {key}; the settings are {}", KEYS.join(", ")),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_and_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("settings.json");
        assert_eq!(Settings::load(Some(&path)).unwrap(), Settings::default());
        let mut s = Settings::default();
        s.set("root", Some("rel")).unwrap();
        assert!(s.root.as_ref().unwrap().is_absolute());
        s.set("index", Some("https://example.org/channels.json")).unwrap();
        s.set("keep", Some("5")).unwrap();
        assert!(s.set("keep", Some("five")).is_err());
        s.save(&path).unwrap();
        assert_eq!(Settings::load(Some(&path)).unwrap(), s);
        s.set("index", None).unwrap();
        s.save(&path).unwrap();
        assert!(!std::fs::read_to_string(&path).unwrap().contains("index"));
        assert!(s.set("roots", Some("x")).is_err());
        assert!(s.set("index", Some("example.org")).is_err());
    }

    #[test]
    fn rejects() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        for bad in [r#"{"root": "relative"}"#, r#"{"rot": "/x"}"#, "{"] {
            std::fs::write(&path, bad).unwrap();
            assert!(Settings::load(Some(&path)).is_err(), "{bad}");
        }
    }
}
