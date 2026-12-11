//! `openmodelicaup gui`: a window over the commands, drawn with the toolkit
//! of the system. The commands run on a worker thread, which sends what they
//! report to the thread of the window.

#[cfg(all(unix, not(target_os = "macos")))]
mod gtk;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(windows)]
mod win;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};

use anyhow::Result;

use crate::elf;
use crate::manifest::Index;
use crate::report::Report;
use crate::store::{Installed, Store};

pub fn run(root: PathBuf, index: String) -> Result<()> {
    #[cfg(all(unix, not(target_os = "macos")))]
    return gtk::run(root, index);
    #[cfg(target_os = "macos")]
    return mac::run(root, index);
    #[cfg(windows)]
    return win::run(root, index);
    #[allow(unreachable_code)]
    {
        anyhow::bail!("gui is not available on this system")
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Button {
    Install,
    Default,
    Remove,
    Start,
}

pub const BUTTONS: [(Button, &str); 4] = [
    (Button::Install, "Install or update"),
    (Button::Default, "Make current"),
    (Button::Remove, "Remove"),
    (Button::Start, "Start OMEdit"),
];

pub const TITLE: &str = "openmodelicaup";

/// The widgets of a front end.
pub trait View {
    fn set_versions(&self, rows: &[String], selected: Option<usize>);
    fn set_channels(&self, rows: &[String], selected: Option<usize>);
    fn selected_version(&self) -> Option<usize>;
    fn selected_channel(&self) -> Option<usize>;
    fn enable(&self, button: Button, on: bool);
    fn set_status(&self, text: &str);
    /// None when nothing downloads.
    fn set_progress(&self, fraction: Option<f64>);
}

enum Msg {
    Note(String),
    Progress(u64, u64),
    Versions(Result<Vec<Installed>>),
    Channels(Vec<(String, String)>, Option<String>),
    Done(Result<String>),
}

struct Sink {
    tx: Sender<Msg>,
    wake: fn(),
}

impl Sink {
    fn send(&self, msg: Msg) {
        if self.tx.send(msg).is_ok() {
            (self.wake)();
        }
    }
}

impl Report for Sink {
    fn note(&self, text: &str) {
        self.send(Msg::Note(text.to_owned()));
    }

    fn progress(&self, received: u64, total: u64, _done: bool) {
        self.send(Msg::Progress(received, total));
    }
}

pub struct App {
    view: Box<dyn View>,
    root: PathBuf,
    index: String,
    versions: Vec<Installed>,
    channels: Vec<String>,
    busy: bool,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    wake: fn(),
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Runs `f` on the app, unless it runs already: a toolkit calls back while
/// the app changes a widget.
pub fn with_app<T>(f: impl FnOnce(&mut App) -> T) -> Option<T> {
    APP.with(|app| app.try_borrow_mut().ok()?.as_mut().map(f))
}

/// The versions, without creating the root as Store::open would.
fn list(root: &Path, report: &dyn Report) -> Result<Vec<Installed>> {
    if !root.join("versions").is_dir() {
        return Ok(Vec::new());
    }
    Store::open(root, report)?.list()
}

/// The channels with a build for this computer, newest first, and their
/// labels. A channel whose builds do not run here says what they need.
fn channels(index: &Index) -> Vec<(String, String)> {
    let system = elf::system();
    let mut out: Vec<(String, String)> = (crate::builds_here(index).into_iter())
        .map(|(channel, builds)| {
            let version = &builds[0].1.version;
            let label = match builds.iter().all(|(_, b)| !b.unmet(&system).is_empty()) {
                true => {
                    let needs = builds[0].1.unmet(&system);
                    let needs: Vec<String> = needs.iter().map(|(prefix, v)| format!("{prefix} {v}")).collect();
                    format!("{channel}: {version} (needs {})", needs.join(", "))
                }
                false => format!("{channel}: {version}"),
            };
            (channel.to_owned(), label)
        })
        .collect();
    out.sort_by_cached_key(|(channel, _)| release(channel).map(std::cmp::Reverse));
    out
}

/// The numbers of a release channel such as 1.27.
fn release(channel: &str) -> Option<Vec<u32>> {
    channel.split('.').map(|n| n.parse().ok()).collect()
}

/// OMEdit of the version at `home`.
fn omedit(home: &Path) -> Option<PathBuf> {
    let candidates = [
        home.join("bin").join(format!("OMEdit{}", std::env::consts::EXE_SUFFIX)),
        home.join("OMEdit.app/Contents/MacOS/OMEdit"),
    ];
    candidates.into_iter().find(|p| p.is_file())
}

fn start(home: &Path, program: &Path) -> std::io::Result<()> {
    use std::process::{Command, Stdio};
    let mut command = Command::new(program);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    command.env("OPENMODELICAHOME", home);
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command.spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

impl App {
    /// Shows the app in `view`. `wake` makes the thread of the window call
    /// `wake_up` soon; other threads call it.
    pub fn install(view: Box<dyn View>, root: PathBuf, index: String, wake: fn()) {
        let (tx, rx) = channel();
        let mut app = App {
            view,
            root,
            index,
            versions: Vec::new(),
            channels: Vec::new(),
            busy: true,
            tx,
            rx,
            wake,
        };
        app.load();
        APP.with(|a| *a.borrow_mut() = Some(app));
    }

    fn sink(&self) -> Sink {
        Sink {
            tx: self.tx.clone(),
            wake: self.wake,
        }
    }

    fn load(&mut self) {
        let (sink, root, index) = (self.sink(), self.root.clone(), self.index.clone());
        self.view.set_status("Reading the channels…");
        self.buttons();
        std::thread::spawn(move || {
            let versions = list(&root, &sink);
            let current = (versions.as_ref().ok())
                .and_then(|v| v.iter().find(|i| i.current))
                .map(|i| i.channel.clone());
            sink.send(Msg::Versions(versions));
            let agent = crate::fetch::agent();
            let index = crate::fetch::get(&agent, &index).and_then(|bytes| Index::parse(&bytes));
            match index {
                Ok(index) => {
                    sink.send(Msg::Channels(channels(&index), current));
                    sink.send(Msg::Done(Ok(String::new())));
                }
                Err(e) => sink.send(Msg::Done(Err(e))),
            }
        });
    }

    /// Runs `job` on the store on a worker thread, then lists the versions.
    fn spawn(&mut self, what: String, job: impl FnOnce(&Store, &str) -> Result<String> + Send + 'static) {
        self.busy = true;
        self.view.set_status(&what);
        self.buttons();
        let (sink, root, index) = (self.sink(), self.root.clone(), self.index.clone());
        std::thread::spawn(move || {
            let store = match Store::open(&root, &sink) {
                Ok(store) => store,
                Err(e) => return sink.send(Msg::Done(Err(e))),
            };
            let done = job(&store, &index);
            sink.send(Msg::Versions(store.list()));
            drop(store);
            sink.send(Msg::Done(done));
        });
    }

    fn buttons(&self) {
        let version = self.view.selected_version().and_then(|i| self.versions.get(i));
        let idle = !self.busy;
        let channel = self.view.selected_channel().is_some_and(|i| i < self.channels.len());
        self.view.enable(Button::Install, idle && channel);
        self.view
            .enable(Button::Default, idle && version.is_some_and(|v| !v.current));
        self.view.enable(Button::Remove, idle && version.is_some());
        self.view
            .enable(Button::Start, version.is_some_and(|v| omedit(&v.home).is_some()));
    }

    pub fn selection_changed(&mut self) {
        self.buttons();
    }

    /// The selected version, which Remove would delete.
    pub fn selected(&self) -> Option<String> {
        let i = self.view.selected_version()?;
        Some(self.versions.get(i)?.name.clone())
    }

    pub fn clicked(&mut self, button: Button) {
        if self.busy && button != Button::Start {
            return;
        }
        let version = (self.view.selected_version())
            .and_then(|i| self.versions.get(i))
            .map(|v| (v.name.clone(), v.channel.clone(), v.home.clone()));
        match (button, version) {
            (Button::Install, _) => {
                let Some(channel) = self.view.selected_channel().and_then(|i| self.channels.get(i)).cloned() else {
                    return;
                };
                self.spawn(format!("Installing {channel}…"), move |store, index| {
                    let u = store.update(index, Some(&channel), false, 3, false)?;
                    Ok(match u.linked + u.fetched {
                        0 => format!("{} is up to date", u.name),
                        _ => format!("Installed {}", u.name),
                    })
                });
            }
            (Button::Default, Some((name, channel, _))) => {
                // The newest of its channel follows the channel.
                let newest = self.versions.iter().rev().find(|v| v.channel == channel);
                let chosen = if newest.is_some_and(|v| v.name == name) {
                    channel
                } else {
                    name.clone()
                };
                self.spawn(format!("Making {name} current…"), move |store, _| {
                    store.set_default(Some(&chosen))?;
                    Ok(format!("{} is current", store.current().unwrap_or_default()))
                });
            }
            (Button::Remove, Some((name, _, _))) => {
                self.spawn(format!("Removing {name}…"), move |store, _| {
                    store.remove(&name)?;
                    Ok(format!("Removed {name}"))
                });
            }
            (Button::Start, Some((name, _, home))) => {
                let status = match omedit(&home).map(|p| start(&home, &p)) {
                    Some(Ok(())) => format!("Started OMEdit of {name}"),
                    Some(Err(e)) => format!("Cannot start OMEdit of {name}: {e}"),
                    None => format!("{name} has no OMEdit"),
                };
                self.view.set_status(&status);
            }
            _ => {}
        }
    }

    /// Shows what the worker sent.
    pub fn wake_up(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Note(text) => self.view.set_status(&text),
                Msg::Progress(received, total) => {
                    let fraction = if total == 0 {
                        1.0
                    } else {
                        received as f64 / total as f64
                    };
                    self.view.set_progress(Some(fraction));
                }
                Msg::Versions(Ok(versions)) => {
                    let old = self.selected();
                    let rows: Vec<String> = (versions.iter())
                        .map(|v| match v.current {
                            true => format!("{}  (current)", v.name),
                            false => v.name.clone(),
                        })
                        .collect();
                    let selected = versions.iter().position(|v| Some(&v.name) == old.as_ref());
                    self.versions = versions;
                    self.view.set_versions(&rows, selected);
                }
                Msg::Versions(Err(e)) => self.view.set_status(&format!("{e:#}")),
                Msg::Channels(channels, current) => {
                    let selected = (channels.iter())
                        .position(|(c, _)| Some(c) == current.as_ref())
                        .or_else(|| {
                            channels
                                .iter()
                                .position(|(c, l)| release(c).is_some() && !l.contains("(needs"))
                        })
                        .or((!channels.is_empty()).then_some(0));
                    let labels: Vec<String> = channels.iter().map(|(_, l)| l.clone()).collect();
                    self.channels = channels.into_iter().map(|(c, _)| c).collect();
                    self.view.set_channels(&labels, selected);
                }
                Msg::Done(done) => {
                    self.busy = false;
                    self.view.set_progress(None);
                    match done {
                        Ok(text) => self.view.set_status(&text),
                        Err(e) => self.view.set_status(&format!("{e:#}")),
                    }
                }
            }
        }
        self.buttons();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn orders_the_channels() {
        let build = |version: &str| format!(r#"{{"manifest":"m","sha256":"s","version":"{version}"}}"#);
        let platform = crate::platforms().remove(0);
        let index = format!(
            r#"{{"format":2,"channels":{{"1.9":{{"{platform}":{}}},"1.27":{{"{platform}-cli":{}}},"latest":{{"{platform}":{}}},"other":{{"x":{}}}}}}}"#,
            build("v1.9.6"),
            build("v1.27.2"),
            build("v2.0.0-dev-1-gabc"),
            build("v0")
        );
        let index = crate::Index::parse(index.as_bytes()).unwrap();
        let channels = super::channels(&index);
        let names: Vec<&str> = channels.iter().map(|(c, _)| c.as_str()).collect();
        assert_eq!(names, ["latest", "1.27", "1.9"]);
        assert_eq!(channels[1].1, "1.27: v1.27.2");
    }
}
