# flint

SSH and SFTP client for desktop. Terminal and file manager in one window, and your hosts and keys are stored in encrypted file on your disk. I made it for myself because I hate Electron.

It is written in Rust with [GPUI](https://www.gpui.rs/), the UI framework from Zed.

![list of hosts](docs/hosts.png)

![file manager and terminal](docs/session.png)

![local and remote files over a terminal](docs/split.png)

It works for me, but there are bugs for sure and many things are not done yet.

## Download

https://flint.mouse.pw

- macOS, Apple silicon only. Signed and notarized.
- Windows x64. Not signed, so Windows will show a warning. I tested it much less than the Mac version.

For Linux and Intel Mac you need to build it yourself for now.

## What works

- SSH with password, private key (also with a certificate signed by a CA, `id_ed25519-cert.pub`) or ssh agent: the system's, or another one like 1Password or Secretive. 2FA prompts work too, and flint can fill in the one-time code itself.
- Always open a host in tmux, so programs go on when the connection drops.
- Jump hosts, SOCKS5 and HTTP proxy, and `ProxyCommand` (also read from `~/.ssh/config`).
- Agent forwarding, turned on per host.
- X11 forwarding, turned on per host: a program with a window, started on a server, opens on your computer. Needs XQuartz on macOS or VcXsrv on Windows.
- Old routers and servers that only know SHA-1 key exchange and CBC ciphers, turned on per host.
- Terminal text in KOI8-R, Windows-1251, GBK and other old encodings, chosen per host.
- New ed25519 keys made in the app, in the same format `ssh-keygen` writes.
- Add a key to a host's `authorized_keys` from Settings, over the sign-in the host already has.
- Port forwarding: local, remote and dynamic.
- Docker and Podman containers, systemd services with their logs, processes, open ports and tmux sessions of a server, in the Tools tab of the side panel. A port can be forwarded with one click.
- Terminal with tabs and search, also by regular expression. It can suggest commands from shell history of the server.
- Color words or regular expressions in the terminal, such as "error" in red. Off until you add some in Settings > Terminal.
- Save the output of a terminal to a text file, from its right-click menu.
- Record what servers print in the terminal to text files. Off by default, the files are not encrypted.
- Jump to the previous or next command with Cmd+Up and Cmd+Down (Ctrl+Up and Ctrl+Down on Windows and Linux), copy the output of one command, and see which one failed, when the shell marks its commands (OSC 133). Right-click a terminal on a server to set this up for bash or zsh, or take the line from Settings > Terminal.
- With these marks the tab shows a running, finished or failed command, and a notification tells when a long one ends while flint is in the background.
- Several terminals in one tab: Cmd+D splits the active one, Cmd+J shows one again (Ctrl+Shift+D and Ctrl+Shift+J on Windows and Linux).
- A grid of terminals from all open hosts: Cmd+G (Ctrl+Shift+G on Windows and Linux). Switch tiles on to type into several of them at once.
- A terminal on your own computer too: Option+Cmd+T (Ctrl+Alt+Shift+T on Windows and Linux), or "Local terminal" in the command palette. On Windows it is PowerShell.
- A local terminal next to a server's, in the same tab: Shift+Cmd+D (Ctrl+Alt+Shift+D on Windows and Linux), or the laptop button by the terminal tabs.
- Powerline and Nerd Font icons in prompts and status bars (starship, Zellij, tmux) show without installing a font.
- Two-panel file manager, local and remote, or two servers. Drag and drop works.
- SFTP tab with as many panes as you need, each with this computer or any server. Copy between any two of them.
- Termius-like layout, with tabs along the top, hosts as cards and one field to search or connect. Pick it at the first start or in Settings, Appearance. The terminal starts right under the tabs, all terminals side by side are a Workspace tab, and Cmd+K or Cmd+T opens the search (Ctrl+Shift+K or Ctrl+Shift+T on Windows and Linux).
- Port forwards of all hosts on one page. Start and stop them from there.
- Pause and resume an upload or download, also after a lost connection or a restart of the app.
- Files as root over `sudo`, when the host has `sftp-server`.
- The file manager also works on servers without SFTP, such as OpenWrt routers, through their shell.
- Go to the terminal's folder in the file pane, when the shell tells it (OSC 7 or the window title).
- Open a remote file in your local editor, it uploads back when you save (macOS and Windows).
- A color for a host, so you see which one is production.
- Snippets.
- Import from `~/.ssh/config`, with jump hosts, port forwards and remote commands, and from PuTTY on Windows with its `.ppk` keys. Also from files of MobaXterm, Xshell and SecureCRT, and from CSV. The passwords in these are not read. A `.ppk` key can also be added in Settings.
- Claude Code and other AI agents can run commands and read and write files on the hosts you choose (`flint mcp`). Off by default, asks before each call or allows a host, and never gives them a password or key.
- Features you do not use can be hidden, in Settings, Sidebar & panels.
- Interface in ten languages: English, Russian, German, Spanish, French, Portuguese (Brazil), Hindi, Chinese (simplified), Japanese and Korean.
- Everything is kept in a vault with master password and a 24-word recovery phrase.
- The vault can lock by itself after 5, 15 or 60 minutes without keys or mouse, and when the computer sleeps. Both are off until you turn them on in settings.
- Export of your own hosts, keys and snippets to one encrypted file, and import from it.
- Deleted hosts, keys and snippets can be restored for 30 days on the same computer.
- Updates install from the app, then it restarts. The app checks that the build is signed with my key before it installs it.

## Sync and teams

This part is optional. The app is local-first and works without any account.

If you sign in with GitHub, your hosts sync between your devices. The data is encrypted on your machine before upload, so the server can't read it. Teams let you share hosts with other people by invite link.

I made the server for myself and my friends, so it is easier for us to keep hosts on all devices. The server code is not open and I run it myself. So here you have to trust me, or just don't use sync. If people start to use the app, I will make a self-hosted version of the server. What the server can see is described in [SECURITY.md](SECURITY.md).

Sync of your own hosts is free. Teams are free now too. But if a lot of people start to use the app, Teams will become paid. Only the owner of a team will pay, and only for the team itself. Members will not pay anything.

## Build

You need [rustup](https://rustup.rs/). The right toolchain installs itself on first build.

The SSH, terminal and vault code is in [flint-core](https://github.com/mousEHEHE/flint-core). The build takes it from the folder next to this one, so clone both:

```sh
git clone https://github.com/mousEHEHE/flint-core
git clone https://github.com/mousEHEHE/flint-gpui
cd flint-gpui
cargo build --release --locked
```

Please keep `--locked`. Without it gpui can update and the build will break.

On Linux you also need some packages (names for Debian and Ubuntu):

```sh
sudo apt install build-essential clang cmake pkg-config \
  libfontconfig-dev libfreetype-dev libwayland-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libx11-xcb-dev libxcb1-dev libvulkan1
```

## What is missing

- Files in the SFTP tab open as a preview only. To edit them, use the files of the server's own tab.
- A paused file transfer does not survive closing its tab.
- Linux build is almost not tested.
- Nobody did a security audit of it.

Probably a lot of other things too. If something is broken, please open an [issue](https://github.com/mousEHEHE/flint-gpui/issues).

## Network

flint connects to `flint.mouse.pw` to check for updates, if you allow it when it asks (you can change it in settings), and for sync, if you use it. There is no telemetry.

## License

GPL-3.0. gpui uses some GPL code from Zed, so flint has to be GPL too. Other licenses are listed in [THIRD-PARTY.md](THIRD-PARTY.md).

If you found a security problem, please don't open a public issue, see [SECURITY.md](SECURITY.md).
