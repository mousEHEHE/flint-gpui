# Third-party components

## Font

`assets/fonts/CascadiaCode.ttf` is Cascadia Code, © Microsoft Corporation,
SIL Open Font License 1.1. Full text: `assets/fonts/CascadiaCode-LICENSE.txt`.

`assets/fonts/CaskaydiaMonoNerdFontMono.ttf` is CaskaydiaMono Nerd Font Mono
3.4.0 from [Nerd Fonts](https://github.com/ryanoasis/nerd-fonts): Cascadia Mono,
© Microsoft Corporation, with the Nerd Fonts glyphs added, SIL Open Font
License 1.1. Full text: `assets/fonts/CaskaydiaMono-LICENSE.txt`. The terminal
draws Powerline and icon characters with it. The glyphs come from the icon sets
Nerd Fonts lists, each under its own license.

## Icons

The icons in `assets/icons/` are from [Lucide](https://lucide.dev), except
`servers.svg`, which was drawn for flint. Lucide is under the ISC License,
© Lucide Icons and Contributors. Some of its icons come from Feather,
© Cole Bemis, MIT License. Full text: `assets/icons/LUCIDE-LICENSE.txt`.

The marks in `assets/icons/distro/` are from [Simple Icons](https://simpleicons.org),
CC0 1.0. They name the operating system a host runs; the brands belong to
their owners.

`gpui-kit-assets` embeds its own icon set, which is mostly Lucide icons under
the same license.

## Dependencies

- `gpui-pre`, `gpui-pre-platform` (Zed Industries, crates.io snapshots of
  `gpui`): Apache-2.0
- `gpui-kit`, `gpui-component`, `gpui-kit-assets` (Longbridge): Apache-2.0
- `alacritty_terminal`: Apache-2.0
- `tree-sitter` and its grammars (`tree-sitter-bash`, `-css`, `-diff`, `-go`, `-html`, `-javascript`, `-json`, `-language`, `-make`, `-md`, `-php`, `-python`, `-rust`, `-sequel`, `-toml-ng`, `-typescript`, `-yaml`): MIT, with `streaming-iterator`: MIT OR Apache-2.0 (colours in the file preview and editor)
- `russh`, `russh-sftp`: Apache-2.0
- `tokio`: MIT
- `argon2`, `chacha20poly1305`: MIT OR Apache-2.0 (vault encryption)
- `bip39`: CC0-1.0 (recovery phrase)
- `ed25519-dalek`, `x25519-dalek`: BSD-3-Clause (team keys)
- `trash`: MIT (deleting local files to the Trash)
- `ureq`: MIT OR Apache-2.0 (sync and the update check). Its TLS is `rustls`
  (Apache-2.0 OR ISC OR MIT) with `ring` (Apache-2.0 AND ISC),
  `rustls-webpki` (ISC) and `webpki-roots` (CDLA-Permissive-2.0, Mozilla's
  root certificates).

To list every crate with its license:

    cargo tree -e normal,build --prefix none -f '{p} {l}' | sort -u

`assets/fonts/Inter-*.ttf` are Inter 4.001, © The Inter Project Authors, SIL Open
Font License 1.1. Full text: `assets/fonts/Inter-LICENSE.txt`. `Inter-Regular.ttf`
is changed: its outlines and widths are halfway to Medium (about weight 450),
because Regular draws too thin on Windows. It is still named Regular.
