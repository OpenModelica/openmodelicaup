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
use crate::menu;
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
    (Button::Start, "Start"),
];

pub const TITLE: &str = "openmodelicaup";

/// The sign before a channel or a build: a green check for a channel whose
/// newest build is installed and for an installed build, a yellow warning
/// for a channel with only older builds installed.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mark {
    None,
    Check,
    Warning,
}

/// The widgets of a front end.
pub trait View {
    /// The line in bold above the versions.
    fn set_current(&self, text: &str);
    /// The names of the versions; a star and bold mark the current one.
    fn set_versions(&self, rows: &[String], current: Option<usize>, selected: Option<usize>);
    /// The programs of the selected version, with their icons.
    fn set_programs(&self, programs: &[menu::Entry]);
    fn selected_program(&self) -> Option<usize>;
    fn set_channels(&self, rows: &[(String, Mark)], selected: Option<usize>);
    /// The builds of the selected channel, newest first; not to choose from
    /// when there is one.
    fn set_builds(&self, rows: &[(String, Mark)], selected: Option<usize>);
    fn selected_build(&self) -> Option<usize>;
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
    Channels(Vec<Channel>, Option<String>),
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
    /// The version whose programs the view shows, and those programs.
    programs: Option<(String, Vec<menu::Entry>)>,
    channels: Vec<Channel>,
    /// The channel whose builds the view shows.
    builds_of: Option<usize>,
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

struct Channel {
    name: String,
    label: String,
    /// The versions that the server keeps, newest first.
    builds: Vec<String>,
}

/// The channels with a build for this computer, newest first. A channel
/// whose builds do not run here says what they need.
fn channels(index: &Index) -> Vec<Channel> {
    let system = elf::system();
    let mut out: Vec<Channel> = (crate::builds_here(index).into_iter())
        .map(|(channel, builds)| {
            let label = match builds.iter().all(|(_, b)| !b.unmet(&system).is_empty()) {
                true => {
                    let needs = builds[0].1.unmet(&system);
                    let needs: Vec<String> = needs.iter().map(|(prefix, v)| format!("{prefix} {v}")).collect();
                    format!("{channel} (needs {})", needs.join(", "))
                }
                false => channel.to_owned(),
            };
            let mut versions: Vec<String> = (builds.iter())
                .flat_map(|(_, b)| std::iter::once(*b).chain(&b.older))
                .map(|b| b.version.clone())
                .collect();
            versions.sort_by_cached_key(|v| std::cmp::Reverse(crate::store::Version::parse(v)));
            versions.dedup();
            Channel {
                name: channel.to_owned(),
                label,
                builds: versions,
            }
        })
        .collect();
    out.sort_by_cached_key(|c| release(&c.name).map(std::cmp::Reverse));
    out
}

/// The numbers of a release channel such as 1.27.
fn release(channel: &str) -> Option<Vec<u32>> {
    channel.split('.').map(|n| n.parse().ok()).collect()
}

/// The programs of `home` that start without a terminal; on Windows, a
/// console program gets a console of its own.
fn programs(home: &Path) -> Vec<menu::Entry> {
    let mut entries = menu::entries(home);
    entries.retain(|e| cfg!(windows) || !e.terminal);
    entries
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
            programs: None,
            channels: Vec::new(),
            builds_of: None,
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
        self.view.enable(Button::Start, self.view.selected_program().is_some());
    }

    /// The versions of `channel` that are installed.
    fn installed(&self, channel: &str) -> Vec<String> {
        (self.versions.iter())
            .filter(|v| v.channel == channel)
            .map(|v| v.version.clone())
            .collect()
    }

    /// Shows the channels with their marks, with `selected` selected.
    fn show_channels(&mut self, selected: Option<usize>) {
        let build = (self.view.selected_channel() == selected)
            .then(|| self.view.selected_build())
            .flatten();
        let rows: Vec<(String, Mark)> = (self.channels.iter())
            .map(|c| {
                let installed = self.installed(&c.name);
                let mark = match c.builds.first() {
                    Some(newest) if installed.contains(newest) => Mark::Check,
                    _ if !installed.is_empty() => Mark::Warning,
                    _ => Mark::None,
                };
                (c.label.clone(), mark)
            })
            .collect();
        self.view.set_channels(&rows, selected);
        self.show_builds(build);
    }

    /// Shows the builds of the selected channel, with `selected` (else the
    /// newest) selected.
    fn show_builds(&mut self, selected: Option<usize>) {
        self.builds_of = self.view.selected_channel().filter(|&i| i < self.channels.len());
        let (builds, installed) = match self.builds_of {
            Some(i) => (&self.channels[i].builds[..], self.installed(&self.channels[i].name)),
            None => (&[][..], Vec::new()),
        };
        let rows: Vec<(String, Mark)> = (builds.iter().enumerate())
            .map(|(i, v)| {
                let label = if i == 0 { format!("{v} (newest)") } else { v.clone() };
                (label, if installed.contains(v) { Mark::Check } else { Mark::None })
            })
            .collect();
        let selected = selected.filter(|&b| b < rows.len()).or((!rows.is_empty()).then_some(0));
        self.view.set_builds(&rows, selected);
    }

    pub fn selection_changed(&mut self) {
        if self.view.selected_channel().filter(|&i| i < self.channels.len()) != self.builds_of {
            self.show_builds(None);
        }
        let version = self.view.selected_version().and_then(|i| self.versions.get(i));
        if self.programs.as_ref().map(|p| &p.0) != version.map(|v| &v.name) {
            self.programs = version.map(|v| (v.name.clone(), programs(&v.home)));
            self.view.set_programs(self.programs.as_ref().map_or(&[], |p| &p.1));
        }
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
                let Some(channel) = self.view.selected_channel().and_then(|i| self.channels.get(i)) else {
                    return;
                };
                let older = (self.view.selected_build())
                    .filter(|&b| b > 0)
                    .and_then(|b| channel.builds.get(b))
                    .cloned();
                let channel = channel.name.clone();
                let what = match &older {
                    Some(version) => format!("Installing {channel} {version}…"),
                    None => format!("Installing {channel}…"),
                };
                self.spawn(what, move |store, index| {
                    let u = match &older {
                        Some(version) => store.update_to(index, &channel, version, false, false)?,
                        None => store.update(index, Some(&channel), false, 3, false)?,
                    };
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
                let program = (self.programs.as_ref())
                    .filter(|p| p.0 == name)
                    .and_then(|p| p.1.get(self.view.selected_program()?));
                let Some(program) = program else { return };
                let status = match menu::start(&home, program) {
                    Ok(()) => format!("Started {} of {name}", program.name),
                    Err(e) => format!("Cannot start {} of {name}: {e}", program.name),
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
                    let rows: Vec<String> = versions.iter().map(|v| v.name.clone()).collect();
                    let current = versions.iter().position(|v| v.current);
                    let selected = (versions.iter())
                        .position(|v| Some(&v.name) == old.as_ref())
                        .or(current);
                    self.view.set_current(&match versions.iter().find(|v| v.current) {
                        Some(v) => format!("Current version: {}", v.name),
                        None if versions.is_empty() => "No version is installed".to_owned(),
                        None => "No version is current".to_owned(),
                    });
                    self.versions = versions;
                    self.programs = None;
                    self.view.set_programs(&[]);
                    self.view.set_versions(&rows, current, selected);
                    self.show_channels(self.view.selected_channel());
                    self.selection_changed();
                }
                Msg::Versions(Err(e)) => self.view.set_status(&format!("{e:#}")),
                Msg::Channels(channels, current) => {
                    let selected = (channels.iter())
                        .position(|c| Some(&c.name) == current.as_ref())
                        .or_else(|| {
                            (channels.iter()).position(|c| release(&c.name).is_some() && !c.label.contains("(needs"))
                        })
                        .or((!channels.is_empty()).then_some(0));
                    self.channels = channels;
                    self.show_channels(selected);
                    self.selection_changed();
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
        let build =
            |version: &str, older: &str| format!(r#"{{"manifest":"m","sha256":"s","version":"{version}"{older}}}"#);
        let older = format!(
            r#","older":[{},{}]"#,
            build("v2.0.0-dev-5-gb", ""),
            build("v2.0.0-dev-1-ga", "")
        );
        let platform = crate::platforms().remove(0);
        let index = format!(
            r#"{{"format":2,"channels":{{"1.9":{{"{platform}":{}}},"1.27":{{"{platform}-cli":{}}},"latest":{{"{platform}":{},"{platform}-cli":{}}},"other":{{"x":{}}}}}}}"#,
            build("v1.9.6", ""),
            build("v1.27.2", ""),
            build("v2.0.0-dev-9-gc", &older),
            build("v2.0.0-dev-9-gc", ""),
            build("v0", "")
        );
        let index = crate::Index::parse(index.as_bytes()).unwrap();
        let channels = super::channels(&index);
        let names: Vec<&str> = channels.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["latest", "1.27", "1.9"]);
        assert_eq!(channels[1].label, "1.27");
        assert_eq!(
            channels[0].builds,
            ["v2.0.0-dev-9-gc", "v2.0.0-dev-5-gb", "v2.0.0-dev-1-ga"]
        );
        assert_eq!(channels[1].builds, ["v1.27.2"]);
    }
}
