# PhotoMagic

A fast, cross-platform RAW photo editor and library, written in Rust with GPU rendering. Edits never touch your original files.

**Status: early, but usable for simple edits.** You can open a folder of RAW photos, adjust, crop and straighten them, and export JPEGs that match the screen. Edits save themselves. There are no presets, masks or ratings yet. See [the plan](docs/PLAN.md) for what comes next.

## Run it

You need [Rust](https://rustup.rs) 1.95 or newer.

```sh
cargo run --release -p pm-app
```

Press Cmd+O to open a folder, or drop one onto the window. Next time it reopens where you left off.

| Key | Action |
|---|---|
| G / D | Library grid / Develop |
| ← / → | Previous / next photo |
| Z, Space or double-click | Fit / 100% |
| Cmd + scroll, pinch, Cmd+= and Cmd+- | Zoom in steps or smoothly |
| R | Crop and straighten. Return finishes, Esc cancels, X swaps the shape |
| W | White balance picker: click something grey |
| J | Show clipped highlights in red and shadows in blue |
| . and , | Select the next or previous slider |
| ↑ / ↓ | Change the selected slider. Shift makes bigger steps |
| Cmd+Z / Cmd+Shift+Z | Undo / redo |
| Cmd+[ / Cmd+] | Rotate left / right |
| Cmd+Shift+R | Reset all edits |
| Cmd+Shift+E | Export |
| Cmd+Option+Shift+E | Export this photo with the last settings |

Double-click a slider to reset it, or click its number to type a value. On Windows and Linux, use Ctrl instead of Cmd.

## Where your edits are

Each edited photo has one small, readable file in PhotoMagic's data folder. Your originals are never changed.

| System | Folder |
|---|---|
| macOS | `~/Library/Application Support/PhotoMagic/edits` |
| Windows | `%APPDATA%\PhotoMagic\edits` |
| Linux | `~/.local/share/PhotoMagic/edits` |

An edit is tied to the photo's contents, so it survives renaming or moving the file. Phase 3 of the plan moves edits into a catalogue and adds XMP files next to the photos.

## Tools

```sh
cargo build --release -p pm-cli
target/release/pm export photo.cr3 --to folder   # export with your saved edits, without a window
target/release/pm check photo.cr3                # confirm that exports match the screen
target/release/pm bench all photo.cr3            # measure performance
cargo test --workspace                           # run the tests
```

## Licence

PhotoMagic is [MIT licensed](LICENSE). Two dependencies have terms of their own that apply if you distribute a build:

- [Slint](https://slint.dev), the interface toolkit, is used under its royalty-free licence, which asks for attribution.
- [rawler](https://github.com/dnglab/dnglab), the RAW decoder, is LGPL-2.1.
