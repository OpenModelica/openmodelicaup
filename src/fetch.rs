//! Downloads members of a zip with HTTP range requests.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, BufWriter, IsTerminal, Read, Write};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use flate2::write::DeflateDecoder;
use sha2::{Digest, Sha256};
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig};

use crate::manifest::{Entry, Method};

const WORKERS: usize = 4;
/// Windows Defender scans a new file while it is closed, which blocks the thread that closes it.
const CLOSERS: usize = 8;
/// Members closer together than this are fetched in one request.
const GAP: u64 = 256 << 10;
/// The shortest request that a run of members is split into.
const MIN_RANGE: u64 = 1 << 20;

pub struct Job<'a> {
    pub entry: &'a Entry,
    pub dest: &'a Path,
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn agent() -> Agent {
    Agent::config_builder()
        .tls_config(TlsConfig::builder().root_certs(RootCerts::PlatformVerifier).build())
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_per_read(Some(Duration::from_secs(60)))
        .user_agent(concat!("openmodelicaup/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

pub fn get(agent: &Agent, url: &str) -> Result<Vec<u8>> {
    let read = || -> Result<Vec<u8>, ureq::Error> {
        agent
            .get(url)
            .call()?
            .body_mut()
            .with_config()
            .limit(256 << 20)
            .read_to_vec()
    };
    read().with_context(|| format!("cannot download {url}"))
}

struct Range<'a> {
    start: u64,
    end: u64,
    jobs: Vec<&'a Job<'a>>,
}

/// The requests for the jobs. Members less than GAP apart share a request, and
/// a request ends once it has a quarter of all the bytes, so that the workers
/// share a download of the whole zip in WORKERS requests.
fn ranges<'a>(jobs: &'a [Job<'a>]) -> Result<Vec<Range<'a>>> {
    let mut sorted: Vec<&Job> = jobs.iter().collect();
    sorted.sort_by_key(|j| j.entry.offset);
    let mut total = 0;
    for pair in sorted.windows(2) {
        let (prev, job) = (pair[0], pair[1]);
        let end = prev.entry.offset + prev.entry.length;
        if job.entry.offset < end {
            bail!("{} overlaps another member of the zip", job.entry.path);
        }
        let gap = job.entry.offset - end;
        if gap <= GAP {
            total += gap;
        }
    }
    total += sorted.iter().map(|j| j.entry.length).sum::<u64>();
    let limit = total.div_ceil(WORKERS as u64).max(MIN_RANGE);
    let mut out: Vec<Range> = Vec::new();
    for job in sorted {
        let (start, end) = (job.entry.offset, job.entry.offset + job.entry.length);
        if let Some(r) = out.last_mut()
            && start - r.end <= GAP
            && r.end - r.start < limit
        {
            r.end = end;
            r.jobs.push(job);
            continue;
        }
        out.push(Range {
            start,
            end,
            jobs: vec![job],
        });
    }
    Ok(out)
}

struct Hashing {
    file: BufWriter<File>,
    sha256: Sha256,
    size: u64,
}

impl Write for Hashing {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.file.write(buf)?;
        self.sha256.update(&buf[..n]);
        self.size += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

enum Writer {
    Stored(Hashing),
    Deflate(DeflateDecoder<Hashing>),
}

struct Output<'a> {
    job: &'a Job<'a>,
    left: u64,
    writer: Writer,
}

impl<'a> Output<'a> {
    fn create(job: &'a Job<'a>) -> Result<Output<'a>> {
        let file = File::create(job.dest).with_context(|| format!("cannot create {}", job.dest.display()))?;
        let hashing = Hashing {
            file: BufWriter::with_capacity(1 << 18, file),
            sha256: Sha256::new(),
            size: 0,
        };
        let writer = match job.entry.method {
            Method::Stored => Writer::Stored(hashing),
            Method::Deflate => Writer::Deflate(DeflateDecoder::new(hashing)),
        };
        Ok(Output {
            job,
            left: job.entry.length,
            writer,
        })
    }

    fn write(&mut self, data: &[u8]) -> io::Result<()> {
        match &mut self.writer {
            Writer::Stored(w) => w.write_all(data),
            Writer::Deflate(w) => w.write_all(data),
        }
    }

    fn finish(self) -> Result<File> {
        let entry = self.job.entry;
        let context = || format!("cannot write {}", self.job.dest.display());
        let hashing = match self.writer {
            Writer::Stored(w) => w,
            Writer::Deflate(w) => w.finish().with_context(context)?,
        };
        if hashing.size != entry.size || hex(&hashing.sha256.finalize()) != entry.sha256 {
            bail!(
                "{} does not match the manifest; the build on the server may have changed, try again later",
                entry.path
            );
        }
        let file = hashing
            .file
            .into_inner()
            .map_err(|e| e.into_error())
            .with_context(context)?;
        #[cfg(unix)]
        if entry.exec {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o755))
                .with_context(context)?;
        }
        Ok(file)
    }
}

/// Writes the members of one range as its bytes arrive.
struct Sink<'a, 's> {
    pos: u64,
    jobs: &'a [&'a Job<'a>],
    next: usize,
    out: Option<Output<'a>>,
    closer: &'s Sender<File>,
}

impl<'a, 's> Sink<'a, 's> {
    fn new(range: &'a Range<'a>, closer: &'s Sender<File>) -> Sink<'a, 's> {
        Sink {
            pos: range.start,
            jobs: &range.jobs,
            next: 0,
            out: None,
            closer,
        }
    }

    fn feed(&mut self, mut data: &[u8]) -> Result<()> {
        loop {
            if self.out.is_none() {
                let Some(job) = self.jobs.get(self.next) else {
                    return Ok(());
                };
                let skip = usize::try_from(job.entry.offset - self.pos)
                    .unwrap_or(usize::MAX)
                    .min(data.len());
                data = &data[skip..];
                self.pos += skip as u64;
                if self.pos < job.entry.offset {
                    return Ok(());
                }
                self.out = Some(Output::create(job)?);
            }
            let out = self.out.as_mut().unwrap();
            let n = usize::try_from(out.left).unwrap_or(usize::MAX).min(data.len());
            out.write(&data[..n])
                .with_context(|| format!("cannot write {}", out.job.dest.display()))?;
            out.left -= n as u64;
            self.pos += n as u64;
            data = &data[n..];
            if out.left > 0 {
                return Ok(());
            }
            let file = self.out.take().unwrap().finish()?;
            let _ = self.closer.send(file);
            self.next += 1;
        }
    }

    fn end(mut self) -> Result<()> {
        self.feed(&[])?;
        if self.next < self.jobs.len() {
            bail!("the server sent less data than requested");
        }
        Ok(())
    }
}

struct Shared<'a> {
    agent: &'a Agent,
    url: &'a str,
    zip_size: u64,
    queue: Mutex<VecDeque<Range<'a>>>,
    failed: AtomicBool,
    error: Mutex<Option<anyhow::Error>>,
    received: AtomicU64,
}

fn fetch_range(shared: &Shared, range: &Range, closer: &Sender<File>) -> Result<()> {
    let mut sink = Sink::new(range, closer);
    if range.end > range.start {
        let context = || format!("cannot download {}", shared.url);
        let last = range.end - 1;
        let response = shared
            .agent
            .get(shared.url)
            .header("Range", format!("bytes={}-{last}", range.start))
            .call();
        let response = response.with_context(context)?;
        let expected = format!("bytes {}-{last}/{}", range.start, shared.zip_size);
        let got = response.headers().get("content-range").and_then(|v| v.to_str().ok());
        if response.status() != 206 || got != Some(expected.as_str()) {
            bail!("{} did not answer with {expected}; did the build change?", shared.url);
        }
        let mut body = response.into_body().into_reader();
        let mut buffer = vec![0; 1 << 16];
        while !shared.failed.load(Relaxed) {
            let n = body.read(&mut buffer).with_context(context)?;
            if n == 0 {
                break;
            }
            sink.feed(&buffer[..n])?;
            shared.received.fetch_add(n as u64, Relaxed);
        }
    }
    sink.end()
}

fn worker(shared: &Shared, closer: Sender<File>) {
    let result = (|| -> Result<()> {
        while !shared.failed.load(Relaxed) {
            let Some(range) = shared.queue.lock().unwrap().pop_front() else {
                break;
            };
            fetch_range(shared, &range, &closer)?;
        }
        Ok(())
    })();
    if let Err(e) = result
        && !shared.failed.swap(true, Relaxed)
    {
        *shared.error.lock().unwrap() = Some(e);
    }
}

/// Downloads each job's member of the zip at `url` to its `dest`.
pub fn fetch(agent: &Agent, url: &str, zip_size: u64, jobs: &[Job]) -> Result<()> {
    let ranges = ranges(jobs)?;
    let total: u64 = ranges.iter().map(|r| r.end - r.start).sum();
    let workers = WORKERS.min(ranges.len());
    let shared = Shared {
        agent,
        url,
        zip_size,
        queue: Mutex::new(ranges.into()),
        failed: AtomicBool::new(false),
        error: Mutex::new(None),
        received: AtomicU64::new(0),
    };
    let shared = &shared;
    let (closer, files) = channel::<File>();
    let files = Mutex::new(files);
    let finished = AtomicBool::new(false);
    std::thread::scope(|s| {
        for _ in 0..CLOSERS {
            s.spawn(|| {
                loop {
                    let file = files.lock().unwrap().recv();
                    let Ok(file) = file else { break };
                    drop(file);
                }
            });
        }
        if io::stderr().is_terminal() {
            s.spawn(|| {
                let show = || {
                    let mb = |n: u64| n as f64 / 1e6;
                    eprint!("\r{:.1} of {:.1} MB", mb(shared.received.load(Relaxed)), mb(total));
                };
                while !finished.load(Relaxed) {
                    show();
                    std::thread::sleep(Duration::from_millis(200));
                }
                show();
                eprintln!();
            });
        }
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                let closer = closer.clone();
                s.spawn(move || worker(shared, closer))
            })
            .collect();
        drop(closer);
        for h in handles {
            let _ = h.join();
        }
        finished.store(true, Relaxed);
    });
    match shared.error.lock().unwrap().take() {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::manifest::Manifest;
    use zip::write::SimpleFileOptions;

    pub enum Item<'a> {
        File(&'a str, &'a [u8], bool),
        #[cfg_attr(windows, allow(dead_code))]
        Link(&'a str, &'a str),
    }

    /// A zip whose files alternate between deflate and stored.
    pub fn write_zip(path: &Path, items: &[Item]) {
        let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
        for (i, item) in items.iter().enumerate() {
            match item {
                Item::File(name, data, exec) => {
                    let method = if i % 2 == 0 {
                        zip::CompressionMethod::Deflated
                    } else {
                        zip::CompressionMethod::Stored
                    };
                    let mode = if *exec { 0o755 } else { 0o644 };
                    zip.start_file(
                        *name,
                        SimpleFileOptions::default()
                            .compression_method(method)
                            .unix_permissions(mode),
                    )
                    .unwrap();
                    zip.write_all(data).unwrap();
                }
                Item::Link(name, target) => zip.add_symlink(*name, *target, SimpleFileOptions::default()).unwrap(),
            }
        }
        zip.finish().unwrap();
    }

    fn feed(zip: &[u8], manifest: &Manifest, dir: &Path, chunk: usize) -> Result<()> {
        let dests: Vec<_> = manifest.files.iter().map(|e| dir.join(&e.path)).collect();
        let jobs: Vec<Job> = manifest
            .files
            .iter()
            .zip(&dests)
            .map(|(entry, dest)| Job { entry, dest })
            .collect();
        let (closer, _files) = channel();
        for range in ranges(&jobs)? {
            let mut sink = Sink::new(&range, &closer);
            for data in zip[range.start as usize..range.end as usize].chunks(chunk) {
                sink.feed(data)?;
            }
            sink.end()?;
        }
        Ok(())
    }

    fn zip_and_manifest(items: &[Item]) -> (Vec<u8>, Manifest) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.zip");
        write_zip(&path, items);
        (
            std::fs::read(&path).unwrap(),
            Manifest::of_zip(&path, "a.zip", None).unwrap(),
        )
    }

    #[test]
    fn writes_members_from_any_chunks() {
        let big: Vec<u8> = (0..100_000u32).map(|i| (i * 7 % 251) as u8).collect();
        let files: [(&str, &[u8]); 4] = [("a", b"alpha"), ("b", b""), ("c", &big), ("d", b"delta")];
        let items: Vec<Item> = files.iter().map(|(p, d)| Item::File(p, d, false)).collect();
        let (zip, manifest) = zip_and_manifest(&items);
        for chunk in [1, 7, 4096, zip.len()] {
            let dir = tempfile::tempdir().unwrap();
            feed(&zip, &manifest, dir.path(), chunk).unwrap();
            for (path, data) in files {
                assert_eq!(
                    std::fs::read(dir.path().join(path)).unwrap(),
                    data,
                    "{path}, chunks of {chunk}"
                );
            }
        }
    }

    #[test]
    fn rejects_changed_data() {
        let (mut zip, manifest) =
            zip_and_manifest(&[Item::File("a", b"alpha", false), Item::File("b", b"bravo", false)]);
        let b = &manifest.files[1];
        zip[b.offset as usize] ^= 1;
        let dir = tempfile::tempdir().unwrap();
        let error = feed(&zip, &manifest, dir.path(), 3).unwrap_err().to_string();
        assert!(error.starts_with("b does not match"), "{error}");
    }

    #[test]
    fn merges_close_members() {
        let entry = |offset, length| Entry {
            path: String::new(),
            size: 0,
            sha256: String::new(),
            method: Method::Stored,
            offset,
            length,
            exec: false,
        };
        let plan = |entries: &[Entry]| -> Result<Vec<(u64, u64, usize)>> {
            let jobs: Vec<Job> = (entries.iter())
                .map(|entry| Job {
                    entry,
                    dest: Path::new(""),
                })
                .collect();
            Ok(ranges(&jobs)?.iter().map(|r| (r.start, r.end, r.jobs.len())).collect())
        };
        let third = 20 + 2 * GAP;
        let r = plan(&[entry(0, 10), entry(10 + GAP, 5), entry(third, 1)]).unwrap();
        assert_eq!(r, [(0, 15 + GAP, 2), (third, third + 1, 1)]);

        // The whole zip: at most WORKERS requests, whatever the sizes.
        let mut whole = Vec::new();
        for (i, n) in [5, 1, 1, 1, 1, 1, 7, 1, 2].into_iter().enumerate() {
            let offset = whole.last().map_or(0, |e: &Entry| e.offset + e.length);
            whole.push(entry(offset + i as u64, n * MIN_RANGE));
        }
        let r = plan(&whole).unwrap();
        assert!(r.len() <= WORKERS, "{r:?}");
        assert_eq!(r.iter().map(|r| r.2).sum::<usize>(), whole.len());
        let r = plan(&(0..8).map(|i| entry(i * MIN_RANGE, MIN_RANGE)).collect::<Vec<_>>()).unwrap();
        assert_eq!(r.iter().map(|r| r.2).collect::<Vec<_>>(), [2, 2, 2, 2]);

        assert!(plan(&[entry(0, 10), entry(5, 10)]).is_err());
    }
}
