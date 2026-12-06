//! The symbol versions of glibc and libstdc++ that the ELF files of a build
//! need (.gnu.version_r), and those that the libraries of this computer have
//! (.gnu.version_d). A Linux build takes these two libraries from the system,
//! so their versions decide on which distributions it runs.

use std::collections::BTreeMap;

/// Version prefix (GLIBC, GLIBCXX or CXXABI) to the highest version, e.g.
/// "2.34".
pub type Versions = BTreeMap<String, String>;

const CHECKED: [&str; 3] = ["GLIBC", "GLIBCXX", "CXXABI"];
const SHT_GNU_VERDEF: usize = 0x6fff_fffd;
const SHT_GNU_VERNEED: usize = 0x6fff_fffe;

struct Elf<'a> {
    data: &'a [u8],
    is64: bool,
    le: bool,
}

struct Section {
    kind: usize,
    offset: usize,
    size: usize,
    link: usize,
    info: usize,
}

impl Elf<'_> {
    fn parse(data: &[u8]) -> Option<Elf<'_>> {
        if !data.starts_with(b"\x7fELF") {
            return None;
        }
        let is64 = *data.get(4)? == 2;
        let le = *data.get(5)? == 1;
        Some(Elf { data, is64, le })
    }

    fn bytes<const N: usize>(&self, at: usize) -> Option<[u8; N]> {
        let mut b: [u8; N] = self.data.get(at..at.checked_add(N)?)?.try_into().ok()?;
        if !self.le {
            b.reverse();
        }
        Some(b)
    }

    fn u16(&self, at: usize) -> Option<usize> {
        Some(u16::from_le_bytes(self.bytes(at)?) as usize)
    }

    fn u32(&self, at: usize) -> Option<usize> {
        Some(u32::from_le_bytes(self.bytes(at)?) as usize)
    }

    /// An address or offset: 8 bytes in a 64-bit file, else 4.
    fn word(&self, at: usize) -> Option<usize> {
        if self.is64 {
            usize::try_from(u64::from_le_bytes(self.bytes(at)?)).ok()
        } else {
            self.u32(at)
        }
    }

    fn arch(&self) -> Option<&'static str> {
        match self.u16(18)? {
            62 => Some("x86_64"),
            183 => Some("aarch64"),
            _ => None,
        }
    }

    fn sections(&self) -> Option<Vec<Section>> {
        let (shoff, entsize, num) = if self.is64 {
            (self.word(0x28)?, self.u16(0x3a)?, self.u16(0x3c)?)
        } else {
            (self.word(0x20)?, self.u16(0x2e)?, self.u16(0x30)?)
        };
        (0..num)
            .map(|i| {
                let at = shoff.checked_add(i.checked_mul(entsize)?)?;
                let (offset, size, link) = if self.is64 {
                    (0x18, 0x20, 0x28)
                } else {
                    (0x10, 0x14, 0x18)
                };
                Some(Section {
                    kind: self.u32(at + 4)?,
                    offset: self.word(at + offset)?,
                    size: self.word(at + size)?,
                    link: self.u32(at + link)?,
                    info: self.u32(at + link + 4)?,
                })
            })
            .collect()
    }

    /// The version names of the section of `kind`: the needed or the defined
    /// versions.
    fn version_names(&self, kind: usize) -> Option<Vec<String>> {
        let sections = self.sections()?;
        let Some(section) = sections.iter().find(|s| s.kind == kind) else {
            return Some(Vec::new());
        };
        let strings = sections.get(section.link)?;
        let strings = self
            .data
            .get(strings.offset..strings.offset.checked_add(strings.size)?)?;
        let name = |at: usize| -> Option<String> {
            let s = strings.get(at..)?;
            let end = s.iter().position(|&b| b == 0)?;
            Some(String::from_utf8_lossy(&s[..end]).into_owned())
        };
        // Verneed: vn_cnt at 2, vn_aux at 8, vn_next at 12; Vernaux:
        // vna_name at 8, vna_next at 12. Verdef: vd_cnt at 6, vd_aux at 12,
        // vd_next at 16; Verdaux: vda_name at 0, vda_next at 4.
        let (cnt, aux, next, aux_name, aux_next) = if kind == SHT_GNU_VERNEED {
            (2, 8, 12, 8, 12)
        } else {
            (6, 12, 16, 0, 4)
        };
        let mut names = Vec::new();
        let mut at = section.offset;
        for _ in 0..section.info {
            let mut a = at.checked_add(self.u32(at + aux)?)?;
            for _ in 0..self.u16(at + cnt)? {
                names.push(name(self.u32(a + aux_name)?)?);
                a = a.checked_add(self.u32(a + aux_next)?)?;
            }
            at = at.checked_add(self.u32(at + next)?)?;
        }
        Some(names)
    }
}

fn highest(names: &[String]) -> Versions {
    let mut versions = Versions::new();
    for name in names {
        let Some((prefix, v)) = name.rsplit_once('_') else {
            continue;
        };
        if !CHECKED.contains(&prefix) || v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
            continue;
        }
        if versions.get(prefix).is_none_or(|old| parse(v) > parse(old)) {
            versions.insert(prefix.to_owned(), v.to_owned());
        }
    }
    versions
}

fn parse(version: &str) -> Vec<u32> {
    version.split('.').map(|n| n.parse().unwrap_or(0)).collect()
}

/// The architecture of an ELF file and the versions that it needs.
pub fn needs(data: &[u8]) -> Option<(&'static str, Versions)> {
    let elf = Elf::parse(data)?;
    Some((elf.arch()?, highest(&elf.version_names(SHT_GNU_VERNEED)?)))
}

/// Adds `more` to `versions`, keeping the higher version.
pub fn merge(versions: &mut Versions, more: Versions) {
    for (prefix, v) in more {
        if versions.get(&prefix).is_none_or(|old| parse(&v) > parse(old)) {
            versions.insert(prefix, v);
        }
    }
}

/// The versions of glibc and libstdc++ on this computer; empty where they
/// are not found, as on other systems than Linux.
pub fn system() -> Versions {
    let mut versions = Versions::new();
    if !cfg!(target_os = "linux") {
        return versions;
    }
    let arch = std::env::consts::ARCH;
    let multiarch = format!("{arch}-linux-gnu");
    let dirs = [
        "/lib64".to_owned(),
        "/usr/lib64".to_owned(),
        format!("/lib/{multiarch}"),
        format!("/usr/lib/{multiarch}"),
        "/lib".to_owned(),
        "/usr/lib".to_owned(),
    ];
    for lib in ["libc.so.6", "libstdc++.so.6"] {
        let defined = dirs.iter().find_map(|dir| {
            let data = std::fs::read(std::path::Path::new(dir).join(lib)).ok()?;
            let elf = Elf::parse(&data)?;
            (elf.arch() == Some(arch)).then(|| elf.version_names(SHT_GNU_VERDEF))?
        });
        if let Some(names) = defined {
            merge(&mut versions, highest(&names));
        }
    }
    versions
}

/// The prefixes and versions of `needed` that `system` does not have.
pub fn unmet<'a>(needed: &'a Versions, system: &Versions) -> Vec<(&'a str, &'a str)> {
    (needed.iter())
        .filter(|(prefix, v)| system.get(*prefix).is_none_or(|have| parse(have) < parse(v)))
        .map(|(prefix, v)| (prefix.as_str(), v.as_str()))
        .collect()
}

/// `unmet` in a message, e.g. "GLIBC 2.34 (this computer has 2.28)".
pub fn describe(unmet: &[(&str, &str)], system: &Versions) -> String {
    let have = |prefix: &str| system.get(prefix).map_or("none", String::as_str);
    let parts: Vec<String> = (unmet.iter())
        .map(|(prefix, v)| format!("{prefix} {v} (this computer has {})", have(prefix)))
        .collect();
    parts.join(", ")
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    #[test]
    fn reads_the_versions() {
        let exe = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let (arch, needed) = super::needs(&exe).unwrap();
        assert_eq!(arch, std::env::consts::ARCH);
        assert!(needed.contains_key("GLIBC"), "{needed:?}");
        let system = super::system();
        assert!(
            system.contains_key("GLIBC") && system.contains_key("GLIBCXX"),
            "{system:?}"
        );
        assert!(super::unmet(&needed, &system).is_empty());
        let too_new = super::Versions::from([("GLIBC".to_owned(), "99.0".to_owned())]);
        assert_eq!(super::unmet(&too_new, &system), [("GLIBC", "99.0")]);
    }
}
