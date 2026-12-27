# PhotoMagic

A fast, cross-platform RAW photo editor and library, written in Rust with GPU rendering. Edits never touch your original files.

**Status: usable as an everyday editor.** You can import and organise RAW photos, JPEGs, PNGs and TIFFs, find and rate them, edit them with every global adjustment you would expect, change only parts of them with masks, remove spots and larger things, take out noise, blur the background, build and import presets, merge exposures and panoramas, and export in eight formats that match the screen. Everything saves itself. See [the plan](docs/PLAN.md) for what comes next.

## Install it

There are no downloads yet. With [Rust](https://rustup.rs) 1.95 or newer, one command makes a package for your system in `target/packages`:

```sh
cargo run --release -p pm-pack
```

[INSTALL.md](docs/INSTALL.md) explains how to install, update and uninstall it on macOS, Windows and Linux. To try PhotoMagic without installing it:

```sh
cargo run --release -p pm-app
```

So far it is well tested on macOS only. See [what was tried where](docs/PHASE7.md#where-it-was-tried).

## First steps

Press Cmd+O to open a folder, or drop one onto the window. Its photos join the library and stay where they are. To copy photos from a card, press Cmd+Shift+I. They can get new names on the way, such as the name of a job and a number, and the next card of that job goes on with the next number. Next time PhotoMagic reopens where you left off.

Press F1 for help, and Cmd+Shift+P to find any command, workflow, slider, preset or profile by typing part of its name. Every shortcut below can be changed under Cmd+/.

| Key | Action |
|---|---|
| G / E / D | Grid / one photo / Develop |
| C / N | Compare two photos / survey all selected photos |
| / in the survey | Take the current photo out, until the best one is left |
| 0 to 5 | Stars |
| P / X / U | Pick / reject / remove the flag |
| 6 to 9 | Red, yellow, green or blue label |
| Shift with any of those | Mark the photo, then go to the next |
| Option+A | Always go to the next after marking a photo |
| B | Add to the target collection, or take out. At first that is the quick collection |
| Cmd+K | Add keywords |
| Cmd+F / Cmd+L | Search / turn filters on or off |
| Cmd+G / S | Stack the selected photos / open or close a stack |
| Cmd+' | Make a virtual copy |
| ← / → | Previous / next photo |
| Z, Space or double-click | Fit / 100% |
| Cmd + scroll, pinch, Cmd+= and Cmd+- | Zoom in steps or smoothly |
| . and , | Select the next or previous slider |
| ↑ / ↓ | Change the selected slider. Shift makes bigger steps |
| ; | Reset the selected slider |
| Hold 1 to 9 or 0, and scroll or drag | Change a slider in Develop: Exposure, Contrast, Highlights, Shadows, Whites, Blacks, Temperature, Tint, Clarity, Vibrance |
| R | Crop and straighten. Return finishes, Esc cancels, X swaps the shape |
| Q | Heal, clone and red-eye |
| Shift+W | Masks. K starts a brush, M a linear and Shift+M a radial gradient |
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
| Cmd+C / Cmd+V | Copy / paste settings |
| Cmd+Shift+C | Choose what to copy |
| Cmd+Option+V | Paste everything from the previous photo |
| Cmd+Shift+S | Sync chosen settings to the selected photos |
| Cmd+Option+Shift+A | Edit all selected photos together |
| Cmd+Shift+A | Select the same photos again |
| Cmd+Z / Cmd+Shift+Z | Undo / redo |
| Cmd+[ / Cmd+] | Rotate left / right |
| Cmd+Shift+R | Reset all edits |
| Tab / Shift+Tab | Hide the side panels / everything but the photo |
| F | Full screen |
| F11 | Second window, for another display |
| Cmd+Option+= / Cmd+Option+- | Larger / smaller interface |
| F7 | Reach every control with Tab |
| Cmd+Shift+E | Export |
| Cmd+Option+Shift+E | Export with the last settings |
| Cmd+E | Edit in another app |
| S in Develop | Soft proof: see the photo in the colours of a printer or file |
| Cmd+Shift+H / Cmd+Shift+M | Merge the selected photos to HDR / to a panorama |
| Cmd+Shift+U | Cull: find soft photos, closed eyes and repeats |
| Cmd+1 to Cmd+5 | Run a workflow on the selected photos |
| Cmd+Shift+D | Do the last action again, to whatever is selected now |
| Cmd+J | Activity: what is going on, with pause, stop and undo |

Double-click a slider to reset it, or click its number to type a value. Hold Option while dragging Exposure, Whites, Blacks or Sharpening to see exactly what it affects. On Windows and Linux, use Ctrl instead of Cmd and Alt instead of Option.

## Editing many photos at once

Select several photos in the grid, and a bar with the usual actions appears over them. The **Actions** panel on the left has all of them, for one photo or a thousand:

| Action | Key |
|---|---|
| Auto tone: the light of each photo by itself | Cmd+U |
| Match light: all as bright as the current photo | Cmd+Option+Shift+M |
| Straighten | Option+R |
| Remove noise, more of it where the ISO was higher | Option+N |
| Lift the subject, deepen the sky, blur the background | Option+S, Option+K, Option+B |
| Fix the lens, where that was turned off | Option+L |

A **workflow** does several of these in a row, along with presets, stars, labels, keywords and an export. Four are there to start with. Option+W makes a new one, and the import screen can run one on all new photos.

Everything runs in the background while you go on working, and one Undo takes a whole job back. What you change by hand in the meantime is kept. A job that was stopped offers to do the rest, or to take back what it did. If you quit in the middle, PhotoMagic offers to go on with the rest the next time.

Rejected photos are left out of whatever takes long, and of settings that are given to several photos at once, unless only rejected ones are selected. The message at the end says how many that were. Stars, labels, keywords and collections go to all of them.

## Masks and healing

A mask limits its own set of sliders to part of the photo. It is made of one or more shapes: a brush, a linear or radial gradient, a range of brightness or a range of colours. Each further shape is added, subtracted or intersected, so "this gradient, but only where the sky is bright" takes two.

| Key | Action |
|---|---|
| K, M, Shift+M | New brush, linear or radial gradient |
| Shift+Q, Shift+J | New luminance or colour range |
| [ and ], or Option + scroll | Smaller or larger brush. With Shift, harder or softer |
| Option while painting | Erase |
| Shift while drawing | Straight strokes, level gradients and circles |
| O, Shift+O | Show what the mask covers, and in which colour |
| ' | Invert the mask |
| H | Hide the handles |
| Q | Heal: click a spot, or paint over something larger |
| / | Take the repair from another place |
| A | Show dust: faint spots stand out in black and white |
| Delete | Delete the selected spot or shape |
| Space + drag | Move the photo while a tool is open |
| Return, Esc | Close the tool. Esc first calls off what you are doing |

On macOS and Windows, pressing harder with a pen paints a mask more strongly. Hold Option while dragging the slider of a range or feather to see only the mask.

## Tools that use AI

Some tools need a trained model. The first time you use one, PhotoMagic asks before it downloads the model. After that it works without the internet. Everything runs on your computer, and your photos never leave it. Everything else works without any model.

| Tool | Where | Download |
|---|---|---|
| Denoise, for RAW photos | Detail > Noise, or Actions | 10 MB |
| Masks for the subject or the background | Masks | the two below for people and objects |
| Masks for the sky | Masks | 176 MB |
| Masks for people, or only their skin, hair or clothes | Masks | 32 MB |
| Masks for any object: click it or draw a box around it | Masks | 156 MB |
| Masks by distance, and Lens Blur | Masks, Lens Blur | 99 MB |
| Remove: paint over something to make it disappear | Heal (Q) | 208 MB |
| Cull | Actions | 2 MB |

AI masks can be copied to other photos and saved in presets. They are worked out again for each photo.

**Cull** looks at the selected photos, or at all on show, and finds those that are out of focus, where someone's eyes are closed, or that repeat a shot. It only suggests: you choose whether to select, stack or reject them. Photos that you have picked, rated or edited are left alone.

The “…” menu at the top right has AI Models. It lists all models, who made them and their licences, and can delete them again. If removing noise gives strange results, start PhotoMagic with `PHOTOMAGIC_NO_CHIP=1` to do it without the graphics chip.

## Presets and profiles

Rest the pointer on a preset to see it on your photo, and click to use it. The Amount slider then makes it weaker or stronger, from 0 to 200%. Click the star to give a preset one of the nine shortcuts.

**To import,** drop files or folders onto the window, or choose File > Import Presets and Profiles.

| File | Becomes |
|---|---|
| `.xmp`, `.lrtemplate` | A preset. Lightroom's presets keep their groups |
| `.cube` | A profile, for film looks and other LUTs |
| `.dcp` | A camera profile |
| `.json` | A preset made by PhotoMagic |

After an import, PhotoMagic lists any setting it had to leave out. Gradients, brushes and brightness ranges inside presets are kept. A mask that uses AI, depth or a colour range is left out.

Your own presets are readable files in the `presets` folder, next to `edits` below. Each folder inside is a group, so you can copy, share or back them up as you like.

## Export

Cmd+Shift+E exports the selected photos as JPEG, TIFF, PNG, AVIF, JPEG XL, HEIC (on a Mac), linear DNG, or as copies of the originals with their edits in an XMP file. With "Use several", ticked presets make several files of each photo. Exports run in the background, can be paused, and carry on past photos that fail. If you stop one, or quit, it can go on later with the files that are missing. With the filter "State" the grid shows which photos were exported, which were not, and which have changed since. The export window can make just the files again whose photos have changed, at the same place and with the same settings. It keeps files that you have retouched in another app.

Photos with an HDR amount above 0 shine on screens that can show it. As JPEG they get a gain map, so they also look right everywhere else.

## Coming from Lightroom Classic

Close Lightroom, then choose File > Import from Lightroom and pick your `.lrcat` file. It is only read, never changed, and your photos stay where they are. If they have moved since, you can point out the new place.

Photos keep their edits, crops, ratings, flags, labels, keywords, collections, stacks, virtual copies and snapshots. At the end you get a list of what could not be brought along, such as healing, edit history and masks made by AI.

## Where your work is kept

Your ratings, keywords, collections and edits are in one catalogue. Your originals are never changed.

| System | Folder |
|---|---|
| macOS | `~/Library/Application Support/PhotoMagic` |
| Windows | `%APPDATA%\PhotoMagic` |
| Linux | `~/.local/share/PhotoMagic` |

- **`catalog.db`** is the catalogue. An edit in it includes its history and snapshots.
- **`Backups`** gets a checked copy once a day when you use the app. If the catalogue is ever damaged, the newest good copy takes its place.
- **`edits`** is from versions before the catalogue. Those edits are taken over when their photos join the library, and the files stay as they are.

To keep your notes and edits next to the photos too, turn on XMP files under Cmd+, or save them once with Cmd+S. Other apps can read the ratings, keywords and descriptions.

If the originals are on a drive that is not always connected, choose File > Make Smart Previews. You can then edit and export those photos without it, at up to 3840 pixels.

## Tools

```sh
cargo build --release -p pm-cli
target/release/pm export photo.cr3 --to folder   # export with your saved edits, without a window
target/release/pm export *.cr3 --to folder --settings look.xmp   # or with any preset
target/release/pm render photo.cr3 out.png       # draw one photo to a PNG
target/release/pm hdr a.cr3 b.cr3 c.cr3           # merge exposures into a DNG
target/release/pm panorama *.cr3                 # join photos taken side by side
target/release/pm assess *.cr3                   # how sharp photos are, and whose eyes are closed
target/release/pm models download all            # get the models for the AI tools
target/release/pm presets folder                 # try an import and list what is not supported
target/release/pm check photo.cr3                # confirm that exports match the screen
target/release/pm check demosaic *.cr3           # measure how well missing colours are filled in
target/release/pm check pixels *.cr3             # list the stuck pixels that are mended, and the sensor's own
target/release/pm bench all photo.cr3            # measure performance
cargo test --workspace                           # run the tests
```

### More RAW formats

A few cameras need LibRaw as a second decoder. It is C++, so it is left out unless you ask for it with `--features libraw` when building. That takes a C++ compiler and libclang, and does not work with Microsoft's compiler.

## Licence

PhotoMagic is [MIT licensed](LICENSE). Two dependencies have terms of their own that apply if you distribute a build:

- [Slint](https://slint.dev), the interface toolkit, is used under its royalty-free licence, which asks for attribution.
- [rawler](https://github.com/dnglab/dnglab), the RAW decoder, is LGPL-2.1. So is [`crates/pm-crx`](crates/pm-crx), a quicker decoder for Canon's lossless photos that is worked out from rawler's: it is the one part of this repository that is not MIT.

Builds with `--features libraw` also contain [LibRaw](https://www.libraw.org), under the LGPL-2.1 or CDDL-1.0.

Lens corrections use the database of the [Lensfun](https://lensfun.github.io) project, in [`assets/lensfun`](assets/lensfun). That file is licensed under [CC BY-SA 3.0](https://creativecommons.org/licenses/by-sa/3.0/), not MIT.
