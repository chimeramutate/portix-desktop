# Portix

Portix is an SSH client for the desktop: terminals and SFTP files for your servers, in one native app written in Rust. The UI is drawn on the GPU, and the same app runs on macOS, Linux and Windows.

## What it does

**Servers**
- Saves servers as profiles, shown as a grid or a list, with a form to add or edit them.
- Connects through jump hosts.
- Checks host keys before trusting a server.
- Saves passwords in the system's secret store: Keychain on macOS, the Secret Service (GNOME Keyring, KWallet) on Linux, Credential Manager on Windows.
- Exports and imports profiles. An imported file is treated as untrusted.

**Terminals**
- Split a tab into 2, 3 or 4 panes, and type into all of them at once.
- Color themes (Dracula and others) and a see-through background.
- Find in the output and zoom.
- While logs keep running you can still scroll back and select text: by word, by line or as a rectangle.

**Files (SFTP)**
- Browse, upload, download, rename and change permissions, with a queue of transfers.
- Open a remote file in a local app. When the connection ends, the local copy is deleted and its folder locked, so an app can't save it back.

**Extensions**
- Install tools and themes from the Store, in the style of Zed's extensions. [Kubernetes](https://github.com/chimeramutate/portix-kubernetes) is the first: pods and their logs, read-only, through your own `kubectl`.
- An extension runs as WebAssembly in a sandbox. It gets no files, network or programs unless you accept the permission it asks for when you install it. It never runs over your SSH sessions.
- Anyone can write one with [portix-extension](https://github.com/chimeramutate/portix-extension). The Store's list is [portix-extensions](https://github.com/chimeramutate/portix-extensions).

**Demo mode**
`portix --demo` runs the whole app on sample servers. It uses no network, no saved passwords and none of your files.

Profiles live in `~/.portix/profiles.json`, readable by you only.

## Install

Download the file for your system from [Releases](https://github.com/chimeramutate/portix-desktop/releases):

| System | File |
|---|---|
| macOS 12 or later, Apple silicon (M1 and later) | `Portix-<version>-macos-apple-silicon.dmg` |
| macOS 12 or later, Intel | `Portix-<version>-macos-intel.dmg` |
| Ubuntu 22.04+, Debian 12+ | `portix_<version>_amd64.deb` / `_arm64.deb` |
| Fedora, RHEL, openSUSE | `portix-<version>-1.x86_64.rpm` / `.aarch64.rpm` |
| Other Linux | `Portix-<version>-linux-x86_64.AppImage` / `-aarch64.AppImage` |
| Windows 10 and 11 (x64) | `Portix-<version>-windows-x64-setup.exe` |

```sh
sudo apt install ./portix_*_amd64.deb      # Debian, Ubuntu
sudo dnf install ./portix-*.x86_64.rpm     # Fedora
chmod +x Portix-*.AppImage && ./Portix-*.AppImage   # any other
```

The builds are not signed with a paid certificate yet:
- **macOS:** the first time, right-click Portix.app and choose Open.
- **Windows:** SmartScreen may ask you to confirm under "More info".

On Linux, saving passwords needs `secret-tool`. The packages recommend it (`libsecret-tools` on Debian and Ubuntu, `libsecret` on Fedora).

## Build from source

You need Rust 1.95 or later.

```sh
cargo run              # the app
cargo run -- --demo    # with sample data
cargo test
```

On Linux, install the libraries the UI needs first. On Debian or Ubuntu:

```sh
sudo apt install pkg-config cmake libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev \
  libx11-xcb-dev libxcb1-dev libfontconfig-dev libfreetype-dev libvulkan-dev libzstd-dev libssl-dev
```

Web pages inside views also need `libwebkit2gtk-4.1-dev libgtk-3-dev` (on Fedora, `webkit2gtk4.1-devel gtk3-devel`); they show inline on X11 only. `--no-default-features` builds without them, as the AppImage is.

Packages are built the same way CI builds them:
- **macOS:** `scripts/bundle-macos.sh`
- **Linux:** `cargo deb`, `cargo generate-rpm`
- **Windows:** Inno Setup with `packaging/windows/portix.iss`

The full steps are in [.github/workflows/build.yml](.github/workflows/build.yml).

## How it is put together

Portix is split into a few repositories:

| Repository | What it is |
|---|---|
| [portix-desktop](https://github.com/chimeramutate/portix-desktop) | This app |
| [portix-ssh](https://github.com/chimeramutate/portix-ssh) | SSH and SFTP sessions, host keys, jump hosts |
| [portix-terminal](https://github.com/chimeramutate/portix-terminal) | The terminal: a fork of alacritty_terminal with a gpui view |
| [portix-ui](https://github.com/chimeramutate/portix-ui) | Shared widgets and colors |
| [portix-gpui](https://github.com/chimeramutate/portix-gpui) | A fork of gpui, the UI framework |
| [portix-extension](https://github.com/chimeramutate/portix-extension) | The kit and command-line tool for writing extensions |
| [portix-extensions](https://github.com/chimeramutate/portix-extensions) | The Store's list of extensions |

Inside this repository, from the inside out:
- `src/domain`: the rules, as plain data and functions.
- `src/infra`: disk, network, the secret store and local apps.
- `src/ui`: shared widgets.
- `src/features`: the Profiles, Terminals and Files screens.
- `src/workspace` and `src/app`: the window and startup.

## Thanks

Portix stands on other people's open source work. Two parts are forks, kept with their original licenses and credited here:

- **[gpui](https://github.com/zed-industries/zed/tree/main/crates/gpui)** by Zed Industries, the GPU-accelerated UI framework of the [Zed](https://zed.dev) editor. [portix-gpui](https://github.com/chimeramutate/portix-gpui) is forked from gpui 0.2.2 (Apache-2.0).
- **[alacritty_terminal](https://github.com/alacritty/alacritty)** by the Alacritty project, the terminal emulator core of Alacritty. [portix-terminal](https://github.com/chimeramutate/portix-terminal) is forked from alacritty_terminal 0.26.0 (Apache-2.0). Its FORK.md lists what changed.

Thanks also to the crates Portix is built on:
- [russh](https://github.com/Eugeny/russh) and russh-sftp for SSH and SFTP;
- [tokio](https://tokio.rs) for async I/O;
- [serde](https://serde.rs), [chrono](https://github.com/chronotope/chrono) and [zeroize](https://github.com/RustCrypto/utils);
- [Wasmtime](https://wasmtime.dev) for the extension sandbox, [ureq](https://github.com/algesten/ureq) and [toml](https://github.com/toml-rs/toml) for the Store;
- [security-framework](https://github.com/kornelski/rust-security-framework) for the macOS Keychain, and [windows-sys](https://github.com/microsoft/windows-rs) for the Windows Credential Manager;
- [cargo-deb](https://github.com/kornelski/cargo-deb), [cargo-generate-rpm](https://github.com/cat-in-136/cargo-generate-rpm) and [Inno Setup](https://jrsoftware.org/isinfo.php) for the packages.

## License

Apache-2.0. See [LICENSE](LICENSE). The forked parts keep their upstream copyright notices.
