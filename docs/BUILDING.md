# Building Fateloom

You need Rust (stable, from https://rustup.rs). The repo is a Cargo workspace:

| Folder | Crate | What it builds |
|---|---|---|
| `core/` | `fateloom` | the library and `fateloom-cli` |
| `app/` | `fateloom-app` | `Fateloom` (the window app, egui) |
| `dllhost/` | `fateloom-dllhost` | `fateloom_dllhost.dll`, the Windows host for One DLL mod |
| `hooks/` | `fateloom-hooks` | `fateloom_hooks.dll`, the older Windows hook helper, no longer shipped |

```sh
cargo test --release                      # all tests
cargo build --release                     # target/release/Fateloom and fateloom-cli
cargo run --release -p fateloom --example demo_mods -- /tmp/fdemo   # a made-up mod set to try the app on
```

The demo set (`core/examples/demo_mods.rs`) writes a small made-up RomFS and six mods (two clashing tables, a file that
can't be merged, two DLL mods with `hooks.txt`). It only replaces a folder it made itself.

## Windows

On Windows, `cargo build --release` gives `Fateloom.exe` with its icon and version info (`app/build.rs` compiles
`app/assets/fateloom.rc`). From Linux, cross-build with the GNU target:

```sh
rustup target add x86_64-pc-windows-gnu
sudo apt install gcc-mingw-w64-x86-64
cargo build --release --target x86_64-pc-windows-gnu
```

The Windows archive keeps `fateloom_dllhost.dll` beside the two programs. Leave it there when installing a local build.
Fateloom copies `fateloom_dllhost.dll` into the merged DLL mod when you choose Make. The original mods must
stay installed. Remove the old helper before doing this.
The old helper's Windows test needs the Windows target: `cargo test -p fateloom-hooks` on Windows, or under Wine from Linux with
`CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER=wine64 cargo test -p fateloom-hooks --target x86_64-pc-windows-gnu`.

## Linux

The window app needs the X11/Wayland and OpenGL libraries most desktops have. On a bare system: `libxkbcommon-x11-0`,
`libgl1`, `libgtk-3-0` (for the file dialogs).

## Rules for changes

- Nothing from the game in the repo: tests build their own small files. A PC port's own hook list is read from the player's
  install, never copied here.
- When you change how a program's mod folder is read, cite where its rule comes from (`core/src/host.rs`, `docs/HOW_IT_WORKS.md`).

## Logo

`app/assets/logo_gen.py` draws the logo (the four obelisk colours woven into a crest) as SVG. Render with `rsvg-convert` and
build the `.ico` with ImageMagick.
