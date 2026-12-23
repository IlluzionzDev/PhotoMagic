# PhotoMagic

A fast, cross-platform RAW photo editor and library, written in Rust with GPU rendering. Edits never touch your original files.

**Status: usable for editing a whole shoot.** You can open a folder of RAW photos, edit them with every global adjustment you would expect, build and import presets, and export JPEGs that match the screen. Edits save themselves. There are no masks, ratings or searchable catalogue yet. See [the plan](docs/PLAN.md) for what comes next.

## Run it

You need [Rust](https://rustup.rs) 1.95 or newer.

```sh
cargo run --release -p pm-app
```

Press Cmd+O to open a folder, or drop one onto the window. Next time it reopens where you left off.

Press Cmd+Shift+P to find any command, slider, preset or profile by typing part of its name. Every shortcut below can be changed under Cmd+/.

| Key | Action |
|---|---|
| G / D | Library grid / Develop |
| ← / → | Previous / next photo |
| Z, Space or double-click | Fit / 100% |
| Cmd + scroll, pinch, Cmd+= and Cmd+- | Zoom in steps or smoothly |
| . and , | Select the next or previous slider |
| ↑ / ↓ | Change the selected slider. Shift makes bigger steps |
| ; | Reset the selected slider |
| R | Crop and straighten. Return finishes, Esc cancels, X swaps the shape |
| W | White balance picker: click something grey |
| Cmd+U | Auto tone |
| V | Black and white |
| Shift+T | Draw lines that should be upright or level |
| \\ | Show the photo before your edits |
| Y | Before and after, side by side |
| Shift+R | Keep this photo beside the others as a reference |
| J | Show clipped highlights in red and shadows in blue |
| Option+1 to Option+9 | Apply a favourite preset |
| Cmd+Shift+B | See the photo with every preset |
| Cmd+Shift+N / Cmd+N | New preset / new snapshot |
| Cmd+Shift+C / Cmd+Shift+V | Copy / paste chosen settings |
| Cmd+Option+V | Paste everything from the previous photo |
| Cmd+Shift+S | Sync chosen settings to the selected photos |
| Cmd+Z / Cmd+Shift+Z | Undo / redo |
| Cmd+[ / Cmd+] | Rotate left / right |
| Cmd+Shift+R | Reset all edits |
| Tab / Shift+Tab | Hide the side panels / everything but the photo |
| F | Full screen |
| Cmd+Shift+E | Export |
| Cmd+Option+Shift+E | Export this photo with the last settings |

Double-click a slider to reset it, or click its number to type a value. Hold Option while dragging Exposure, Whites, Blacks or Sharpening to see exactly what it affects. On Windows and Linux, use Ctrl instead of Cmd and Alt instead of Option.

## Presets and profiles

Rest the pointer on a preset to see it on your photo, and click to use it. The Amount slider then makes it weaker or stronger, from 0 to 200%. Click the star to give a preset one of the nine shortcuts.

**To import,** drop files or folders onto the window, or choose File > Import Presets and Profiles.

| File | Becomes |
|---|---|
| `.xmp`, `.lrtemplate` | A preset. Lightroom's presets keep their groups |
| `.cube` | A profile, for film looks and other LUTs |
| `.dcp` | A camera profile |
| `.json` | A preset made by PhotoMagic |

After an import, PhotoMagic lists any setting it had to leave out. Masks inside presets are skipped until Phase 4.

Your own presets are readable files in the `presets` folder, next to `edits` below. Each folder inside is a group, so you can copy, share or back them up as you like.

## Where your edits are

Each edited photo has one small, readable file in PhotoMagic's data folder. Your originals are never changed.

| System | Folder |
|---|---|
| macOS | `~/Library/Application Support/PhotoMagic/edits` |
| Windows | `%APPDATA%\PhotoMagic\edits` |
| Linux | `~/.local/share/PhotoMagic/edits` |

An edit includes its history and snapshots. It is tied to the photo's contents, so it survives renaming or moving the file. Phase 3 of the plan moves edits into a catalogue and adds XMP files next to the photos.

## Tools

```sh
cargo build --release -p pm-cli
target/release/pm export photo.cr3 --to folder   # export with your saved edits, without a window
target/release/pm export *.cr3 --to folder --settings look.xmp   # or with any preset
target/release/pm render photo.cr3 out.png       # draw one photo to a PNG
target/release/pm presets folder                 # try an import and list what is not supported
target/release/pm check photo.cr3                # confirm that exports match the screen
target/release/pm bench all photo.cr3            # measure performance
cargo test --workspace                           # run the tests
```

## Licence

PhotoMagic is [MIT licensed](LICENSE). Two dependencies have terms of their own that apply if you distribute a build:

- [Slint](https://slint.dev), the interface toolkit, is used under its royalty-free licence, which asks for attribution.
- [rawler](https://github.com/dnglab/dnglab), the RAW decoder, is LGPL-2.1.

Lens corrections use the database of the [Lensfun](https://lensfun.github.io) project, in [`assets/lensfun`](assets/lensfun). That file is licensed under [CC BY-SA 3.0](https://creativecommons.org/licenses/by-sa/3.0/), not MIT.
