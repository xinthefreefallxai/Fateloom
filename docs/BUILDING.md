# Building Fateloom

You need Rust (stable, from https://rustup.rs). The repo is a Cargo workspace:

| Folder | Crate | What it builds |
|---|---|---|
| `core/` | `fateloom` | the library and `fateloom-cli` |
| `app/` | `fateloom-app` | `Fateloom` (the window app, egui) |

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

## Linux

The window app needs the X11/Wayland and OpenGL libraries most desktops have. On a bare system: `libxkbcommon-x11-0`,
`libgl1`, `libgtk-3-0` (for the file dialogs).

## Rules for changes

- Nothing from the game in the repo: tests build their own small files. The only game-derived data is ObeliskChamber's list
  of its own hook places (`core/data/obeliskchamber/`), copied from the ObeliskChamber repo.
- When you change how a program's mod folder is read, cite where its rule comes from (`core/src/host.rs`, `docs/HOW_IT_WORKS.md`).

## Logo

`app/assets/logo_gen.py` draws the logo (the four obelisk colours woven into a crest) as SVG. Render with `rsvg-convert` and
build the `.ico` with ImageMagick.
