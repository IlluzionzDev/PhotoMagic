# PhotoMagic

A fast, cross-platform RAW photo editor and library, written in Rust with GPU rendering. Edits never touch your original files.

**Status: early prototype.** It opens RAW photos, adjusts them live and browses a folder. It cannot save edits or export yet. See [the plan](docs/PLAN.md) for what comes next.

## Run it

You need [Rust](https://rustup.rs) 1.95 or newer.

```sh
cargo run --release -p pm-app -- /path/to/a/folder/of/raws
```

You can also start it without a folder and press Cmd+O, or drop a folder onto the window.

| Key | Action |
|---|---|
| G / D | Library grid / Develop |
| ← / → | Previous / next photo |
| Z, Space or double-click | Fit / 100% |
| Drag or scroll | Pan at 100%, scroll the grid |
| Double-click a slider | Reset it |
| Cmd+Shift+R | Reset all adjustments |
| T | Colour chart: sRGB on the left, your display's full range on the right |

On Windows and Linux, use Ctrl instead of Cmd.

## Tools

```sh
cargo run --release -p pm-cli -- render photo.cr3 out.png   # render without a window
cargo run --release -p pm-cli -- bench all photo.cr3        # measure performance
cargo test --workspace                                      # run the tests
```

## Licence

PhotoMagic is [MIT licensed](LICENSE). Two dependencies have terms of their own that apply if you distribute a build:

- [Slint](https://slint.dev), the interface toolkit, is used under its royalty-free licence, which asks for attribution.
- [rawler](https://github.com/dnglab/dnglab), the RAW decoder, is LGPL-2.1.
