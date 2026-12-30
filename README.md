# openmodelicaup

Keeps OpenModelica installs in sync with the nightly builds on
<https://build.openmodelica.org/omc/builds/>, on Windows, Linux, macOS and
FreeBSD.

## Installing

These install openmodelicaup in `bin` below the root (see below), next to the
launchers of OpenModelica, or update it there:

```sh
curl -fsSL https://github.com/OpenModelica/openmodelicaup/releases/latest/download/install.sh | sh
```

On FreeBSD, whose base system has no curl:

```sh
fetch -o - https://github.com/OpenModelica/openmodelicaup/releases/latest/download/install.sh | sh
```

On Windows:

```powershell
irm https://github.com/OpenModelica/openmodelicaup/releases/latest/download/install.ps1 | iex
```

The script checks the program against `SHA256SUMS` of the release and then
runs `openmodelicaup self install`, which finds the root as the other commands
do. `install.sh` then runs openmodelicaup with the arguments it got, for
example `sh -s -- update latest`. `openmodelicaup self update` replaces the
program with the one of the newest release, also on Windows, where it moves
the running program aside.

## Using

```sh
openmodelicaup channels           # the channels with a build for this computer
openmodelicaup channels latest    # the builds of channel latest that the server keeps
openmodelicaup update latest      # --cli for the build without GUI clients
openmodelicaup update 1.27
openmodelicaup update latest v2.0.0-dev-99-g2696ee5c4a   # an older build; deletes nothing
openmodelicaup update             # the channel of the current version, of the same kind
openmodelicaup update --gui       # ... but with the GUI clients
openmodelicaup list
openmodelicaup default latest     # a channel, or one version from the list
openmodelicaup default --unset    # back to the newest release
openmodelicaup remove latest-v1.28.0-dev-2190-g0a1b2c3d4e
openmodelicaup remove 1.16        # all versions of channel 1.16
openmodelicaup gui                # the same in a window
```

Each build is a directory `versions/<channel>-<version>` below the root (a
new build of an installed version adds `-<time>`). `current` links to the
version that `default` chose, or to the newest version of the channel that it
chose. Without a choice, it links to the newest release (a version of numbers
only, such as v1.27.2), or to the newest build if no release is installed.
Installing a version does not make it current. `current` is a junction on
Windows and a symbolic link elsewhere.

Newest is by version: in the order of SemVer, then of the commits after the
tag (`git describe`), so v2.0.0-dev-99-g2696ee5c4a comes before
v2.0.0-dev-115-g75134f7cf8 and v1.27.0-dev.beta.3 before v1.27.0. Only
builds of the same version go by the `created` time of their manifest.

`bin` below the root has a launcher for each program of the versions, those
in `bin` of a version or in its app bundles (macOS):
`omc-1.27` runs the newest version of channel 1.27 that has `omc`, and `omc`
the current version. Add `bin` to `PATH`: until it is there, `update` and
`default` print the commands for it. A launcher starts the program by
its real path. On Windows, it also sets `OPENMODELICAHOME`, which the installer
sets for all programs, and starts a GUI program such as OMEdit without waiting
for it, so that no console window stays open.

The root is `%LOCALAPPDATA%\Programs\OpenModelica` on Windows,
`~/Library/Application Support/OpenModelica` on macOS and
`~/.local/share/OpenModelica` elsewhere.

## The window

`openmodelicaup gui` opens a window with the current version, the installed
versions and the channels. In it you can:

- install the newest build of a channel, or an older build that the server
  keeps, which deletes no version; with or without the GUI clients
  ("Command-line tools only");
- remove a version;
- start the programs of a version (its menu entries, see below);
- make a version current: the channel of the version when it is the newest
  of its channel, so that the updates of the channel follow, else the
  version;
- change the settings (see below).

A green check marks a channel whose newest build is installed, and an
installed build; a yellow warning marks a channel with only older builds
installed.

The window uses the controls of the system: Win32 on Windows, AppKit on macOS
and GTK 3 on Linux and FreeBSD. openmodelicaup loads GTK only when the window opens, so
the commands also run where GTK is not installed. Without `WAYLAND_DISPLAY`,
the window uses the X server of `DISPLAY`, as Qt programs do. `self install` adds the
window to the menu of the desktop on Linux and FreeBSD
(`~/.local/share/applications/openmodelicaup.desktop`) and to the Start menu on
Windows.

## Menu entries

The menu entries of the current version go into the menu of the desktop,
and change with the current version:

- Linux and FreeBSD: the desktop entries in `share/applications` of the version, as
  `openmodelicaup-<name>.desktop` in `~/.local/share/applications`
  (`$XDG_DATA_HOME`), with the paths of the version.
- Windows: the same entries, as shortcuts in the Start menu folder
  `OpenModelica (openmodelicaup)`, which PowerShell writes.
- macOS: the app bundles of the version, linked into `~/Applications`. A
  bundle there that is not such a link stays.

A build without desktop entries (the releases before 2.0) gets entries for
OMEdit, OMNotebook and OMShell, if it has them.

## Settings

Where programs may run only from some directories, set another root:

```sh
openmodelicaup settings root 'D:\Tools\OpenModelica'
openmodelicaup settings                     # the settings and where each comes from
openmodelicaup settings root --unset
```

The settings file is `openmodelicaup/settings.json` in `%APPDATA%` (Windows),
`~/Library/Application Support` (macOS) or `$XDG_CONFIG_HOME` (`~/.config`),
or `$OPENMODELICAUP_SETTINGS`:

```json
{
  "root": "D:\\Tools\\OpenModelica",
  "index": "https://build.openmodelica.org/omc/builds/channels.json",
  "keep": 3
}
```

`keep` is how many versions of a channel `update` keeps (3 without it).

`--root` and `$OPENMODELICAUP_HOME` take priority over `root`, `--index` and
`$OPENMODELICAUP_INDEX` over `index`, `--keep` over `keep`. The versions below the old root stay
when the root changes.

In the window, Settings… changes `root`, `index` and `keep`. An empty field removes
the setting, and shows the default in grey. A setting that an option or an
environment variable decides cannot be changed there.

## How a build gets installed

A new build writes only the files that changed:

- A file that an installed version has unchanged becomes a hard link to it.
  The versions share no other state, so any directory below `versions` can be
  deleted.
- The other files come from the build's zip, through HTTP range requests.
  They are written by parallel threads, because closing a new file on Windows
  waits for the virus scanner.
- Each file is checked against the SHA-256 in the manifest.
- `update` keeps the 3 newest versions of the channel (`--keep`) and the
  current one, and never deletes a version while a program started from it
  runs.

## Publishing builds

`openmodelicaup manifest ZIP --build-version VERSION -o FILE` writes the
manifest of a zip. The zip must use only the stored and deflate methods;
`zip -r -9 -y` keeps symbolic links, which must stay inside the tree.

A zip cannot store hard links. Where a directory or file should be one, as
for the parts that the macOS app bundles share, put a symbolic link in the zip
and its path in the file `.hardlinks` at the root of the zip, one per line:

```
OMShell.app/Contents/Frameworks
OMShell.app/Contents/PlugIns
```

A client then makes the directory, with a hard link to each file below the
target. Symbolic links that are not in `.hardlinks` always stay symbolic links,
also those below the target (`QtCore.framework/Versions/Current`), which must
not lead out of it. `manifest` fails for a path that is not a symbolic link in
the zip. `.hardlinks` itself is not installed.

A client may read the manifest of one build and the zip of the next, so the
zip of each version has a name of its own. Publish each build in this order:

1. Upload the zip under a name of its own, for example
   `OpenModelica-v1.28.0-dev-2214-g86199a88e7-x86_64-windows.zip`, and write
   the manifest with that name as its `zip` (the default).
2. Hard-link the zip to its usual name, for those who download it by hand,
   and replace the manifest, each through a rename of a temporary file. Also
   write the manifest under the name of the version
   (`OpenModelica-v1.28.0-dev-2214-g86199a88e7-x86_64-windows.zip.manifest.json`),
   for the older builds of the channel index.
3. Delete the zips of older builds once no manifest names them and a client
   has had the time to finish. For the OpenModelica nightly,
   `nightly-retention.py` of the LINUX_BUILDS job does this: it keeps the
   builds of the last 30 days and the first build of each month for 6 months.

A build of the same version again replaces its zip. A client that is in the
middle of reading it fails the size or SHA-256 check and keeps its installed
version; its next update gets the new build.

### The channel index

The client knows one URL, the channel index
(<https://build.openmodelica.org/omc/builds/channels.json>, `--index` or
`OPENMODELICAUP_INDEX`):

```json
{
  "format": 2,
  "channels": {
    "latest": {
      "x86_64-windows": {
        "manifest": "windows/openmodelicaup/latest/OpenModelica-latest-x86_64-windows.zip.manifest.json",
        "sha256": "…",
        "version": "v2.0.0-dev-97-g4bd561c1ff"
      },
      "x86_64-linux-cli": {
        "manifest": "linux/openmodelicaup/latest/OpenModelica-CLI-latest-x86_64-linux.zip.manifest.json",
        "sha256": "…",
        "version": "v2.0.0-dev-97-g4bd561c1ff",
        "requires": {"x86_64": {"CXXABI": "1.3.11", "GLIBC": "2.28", "GLIBCXX": "3.4.22"}}
      }
    },
    "1.27": {
      "x86_64-linux-cli": {
        "manifest": "linux/openmodelicaup/1.27/OpenModelica-CLI-1.27-x86_64-linux.zip.manifest.json",
        "sha256": "…",
        "version": "v1.27.2"
      }
    }
  }
}
```

The keys are `<arch>-<os>` as Rust names them (`macos-universal` for a
build of both architectures), with `-cli` for the build without GUI clients.
The manifest URLs are relative to the index. `sha256` is that of the
manifest: a client that has installed the build does not fetch the manifest.
`requires` is that of the manifest (see below), so that a client can choose a
build without fetching the manifests. `older` lists the older builds that the
server keeps, newest first, each with `manifest`, `sha256`, `version` and
`requires`: `channels CHANNEL` lists them and `update CHANNEL VERSION`
installs one.

### The manifest

```json
{
  "format": 1,
  "created": "20261205T035353Z",
  "version": "v1.28.0-dev-2214-g86199a88e7",
  "zip": "OpenModelica-v1.28.0-dev-2214-g86199a88e7-x86_64-windows.zip",
  "zip_size": 349467799,
  "files": [
    {"path": "bin/omc.exe", "size": 467088, "sha256": "…", "method": "deflate",
     "offset": 135, "length": 112469, "exec": true}
  ],
  "links": [{"path": "lib/libblas.so", "target": "libblas.so.3"}],
  "requires": {"x86_64": {"CXXABI": "1.3.13", "GLIBC": "2.34", "GLIBCXX": "3.4.29"}}
}
```

`requires` has, by architecture, the highest versions of glibc and libstdc++
that the ELF files of the zip need: those that a Linux build takes from the
system. On Linux, `update` compares them with the versions that `libc.so.6`
and `libstdc++.so.6` of the computer define. It takes the build without the
GUI clients when only that one runs, and refuses a build that does not run;
`update --force` installs it anyway, and `channels` marks it, in red on a
terminal. A manifest without `requires` is not checked.

A link with `"hardlink": true` was in `.hardlinks` of the zip (see above). A
client that does not know the field makes the symbolic link.

`offset` and `length` are the compressed data of the file in the zip; `zip`
is relative to the manifest. A client refuses a format it does not know, so a
change that old clients cannot read gets a new `format`; old clients ignore a
new field. The manifests of the zips on the server can then be written again
with the new `openmodelicaup manifest`. A client that has installed a zip
takes the new manifest of the same files as that of the installed build.

## Building

```sh
cargo build --release
```

The Linux releases are linked against glibc 2.17, which is older than the
glibc of any distribution that the builds of OpenModelica run on, with zig 0.16
and cargo-zigbuild 0.23.3:

```sh
cargo zigbuild --release --target x86_64-unknown-linux-gnu.2.17
```

From Linux, for FreeBSD 14 and later with the same tools:

```sh
cargo zigbuild --release --target x86_64-unknown-freebsd
```

From Linux, for macOS (as the OpenModelica CI does, with zig 0.16 and
cargo-zigbuild 0.23.3):

```sh
SDKROOT=/path/to/MacOSX.sdk cargo zigbuild --release --target universal2-apple-darwin
```

## License

BSD 3-Clause, see [LICENSE](LICENSE).
