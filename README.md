<p align="center">
  <img src="assets/icon/photomagic.png" width="96" alt="">
</p>

<h1 align="center">PhotoMagic</h1>

<p align="center">
  A fast RAW photo editor and library for macOS, Windows and Linux.<br>
  Free, open source, and everything stays on your computer.
</p>

<p align="center">
  <a href="https://github.com/IlluzionzDev/PhotoMagic/actions/workflows/ci.yml"><img src="https://github.com/IlluzionzDev/PhotoMagic/actions/workflows/ci.yml/badge.svg" alt="Tests"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/licence-MIT-blue" alt="Licence: MIT"></a>
</p>

![A photo of a rocky coast with boats, open in PhotoMagic with its presets on the left and sliders on the right](docs/images/develop.webp)

PhotoMagic does what you would use Lightroom Classic for: it keeps your photos in order, develops them, and exports them. It is written in Rust, and the graphics chip draws every photo, so sliders follow your hand. There is no account, no subscription and no cloud. Your original files are never changed.

**Status: version 0.9.** It works as an everyday editor on a Mac. On Windows and Linux it passes all tests, but has hardly been used so far. There are no ready-made downloads yet, so you [build it yourself](#install-it) with one command. [Reports of problems](https://github.com/IlluzionzDev/PhotoMagic/issues) are very welcome.

## What it can do

### Develop

- **All the usual sliders:** light, white balance, curves, colour mixer, point colour, colour grading, clarity, dehaze, sharpening, noise, lens corrections, perspective, vignette and grain.
- **Crop, straighten and heal.** Remove dust, or paint over something larger to make it disappear.
- **Presets and profiles.** Rest the pointer on one to see it on your photo. Presets made for Lightroom (`.xmp`, `.lrtemplate`), LUTs (`.cube`) and camera profiles (`.dcp`) can be imported.
- **HDR and panoramas** are merged into a DNG file that you can go on editing.
- **Undo without end.** Each photo keeps its whole history, and snapshots of versions that you like.

![The same photo of a red rock before and after editing, side by side](docs/images/before-after.webp)

### Masks that find things by themselves

Click once to select the sky, the subject, a person's skin or hair, or any object, and change only that. Brushes, gradients, and ranges of brightness, colour or distance can be added, subtracted or intersected. The models behind it are downloaded when you first need them. They run on your computer, and your photos never leave it.

![The sky of a mountain landscape, found by PhotoMagic and shown in red, with the mask's own sliders on the right](docs/images/masks.webp)

### Keep thousands of photos in order

Stars, flags, colour labels, keywords, collections, smart collections, stacks and virtual copies, all by keyboard. Search and filter by anything, compare photos side by side, or let **Cull** point out those that are out of focus, have closed eyes or repeat a shot. Your Lightroom Classic catalogue can be [taken over](docs/GUIDE.md#coming-from-lightroom-classic), edits included.

![The library with 32 photos in a grid, folders and collections on the left, and a bar with actions for the four selected photos](docs/images/library.webp)

### Edit a whole shoot at once

Every action works on one photo or a thousand: auto tone, match light, straighten, remove noise, lift the subject, deepen the sky, blur the background. **Workflows** do several in a row with one key, or on their own after an import. It all goes on in the background while you keep working, and one Undo takes a whole job back.

![Twelve selected photos getting a deeper sky, with the progress in the Activity list and the Actions panel on the left](docs/images/actions.webp)

### See every look before you choose

Presets show what they do to your own photo, all at once, and their strength can be changed afterwards.

![One photo with sixteen different presets](docs/images/presets.webp)

### Export

JPEG, TIFF, PNG, AVIF, JPEG XL, HEIC (on a Mac) and linear DNG, with sizes, names, watermarks, sharpening and a limit on file size. Several versions of each photo can be made in one go. PhotoMagic remembers what it exported, shows which files are out of date, and makes just those again.

## Install it

You need [Rust](https://rustup.rs) 1.95 or newer, and:

| System | Needs | Before you build |
|---|---|---|
| macOS | 13.4 or newer, and an Apple chip (M1 or later) | `xcode-select --install` |
| Windows | 10 or 11, 64-bit, and DirectX 12 or Vulkan | the [C++ build tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) of Visual Studio |
| Linux | Ubuntu 24.04, Debian 13, Fedora 40 or newer, and Vulkan | on Ubuntu and Debian: `sudo apt install build-essential pkg-config libfontconfig-dev libxkbcommon-dev libwayland-dev` |

Then get the code and make the package for your system:

```sh
git clone https://github.com/IlluzionzDev/PhotoMagic.git
cd PhotoMagic
cargo run --release -p pm-pack
```

It ends up in `target/packages`:

| System | Package | To install it |
|---|---|---|
| macOS | `.dmg` | Open it, and drag PhotoMagic onto Applications |
| Windows | `.zip` | Unpack it where you keep your programs, and start `PhotoMagic.exe` |
| Debian, Ubuntu | `.deb` | `sudo apt install ./target/packages/photomagic_*.deb` |
| Other Linux | `.tar.xz` | Unpack it, and run `./install.sh` in its folder. It needs no password |

The first build takes several minutes and about 5 GB of memory. If it is stopped for lack of it, set `CARGO_BUILD_JOBS=1`. [INSTALL.md](docs/INSTALL.md) has the details, and how to update and uninstall.

To try PhotoMagic without installing it:

```sh
cargo run --release -p pm-app
```

## First steps

1. Press **Cmd+O** and choose a folder, or drop one onto the window. The photos stay where they are. To copy them from a card instead, press **Cmd+Shift+I**.
2. Move with the arrow keys, give stars with **1 to 5**, and pick or reject with **P** and **X**.
3. Press **D** to develop a photo, and **G** to get back to the grid.
4. Press **Cmd+Shift+E** to export.

**Cmd+Shift+P** finds every action, preset and slider by a part of its name, and **F1** opens the help. On Windows and Linux, use Ctrl instead of Cmd. Everything saves itself.

[**The guide**](docs/GUIDE.md) has all shortcuts and explains every tool.

## How fast it is

Measured on a MacBook with an M1 chip and 16 GB of memory, with RAW photos of 24 megapixels:

| | |
|---|---|
| From moving a slider to the finished picture | 6 ms, and 8 ms in the slowest 5% |
| Exporting 500 photos while you keep editing | 0.6 s for each photo |
| Scrolling through a library of 50,000 photos | 4 ms for each frame, and no blank pictures |

## What does not work yet

- **Fujifilm X-Trans sensors,** which most of Fujifilm's X cameras have. The library shows these photos, but they cannot be edited. Its older diagonal Super CCD sensors come out tilted.
- **Cameras in general:** it is tested most with Canon's CR3 files. Most RAW files with an ordinary Bayer sensor should open, thanks to [rawler](https://github.com/dnglab/dnglab/blob/main/SUPPORTED_CAMERAS.md). If yours looks wrong, please [say so](https://github.com/IlluzionzDev/PhotoMagic/issues).
- **Macs with Intel chips** are not supported.
- **Windows without a graphics card,** as in many virtual machines. Windows then draws with software of its own. That is slow, and a fault in it makes PhotoMagic crash as soon as you heal something.
- **Smaller things,** such as flipping a photo, renaming many files at once, or showing RAW and JPEG as one photo. [The list](docs/DESIGN.md#what-could-still-be-better) is in the design notes.

## For developers

```sh
cargo test --workspace                                  # run the tests
cargo clippy --workspace --all-targets -- -D warnings   # checked on GitHub as well
cargo run --release -p pm-cli                           # export and measure without a window
```

| Folder | What is in it |
|---|---|
| [`crates/pm-app`](crates/pm-app), [`pm-ui`](crates/pm-ui) | The app, and its interface in [Slint](https://slint.dev) |
| [`crates/pm-engine`](crates/pm-engine) | Develops photos on the graphics chip, with [wgpu](https://wgpu.rs) |
| [`crates/pm-raw`](crates/pm-raw), [`pm-crx`](crates/pm-crx) | Read RAW files |
| [`crates/pm-catalog`](crates/pm-catalog) | The library, in SQLite |
| [`crates/pm-edit`](crates/pm-edit), [`pm-preset`](crates/pm-preset), [`pm-profile`](crates/pm-profile) | Edits, presets and profiles |
| [`crates/pm-ai`](crates/pm-ai) | Masks, noise and everything else that needs a trained model |
| [`crates/pm-merge`](crates/pm-merge), [`pm-export`](crates/pm-export), [`pm-avif`](crates/pm-avif), [`pm-resize`](crates/pm-resize) | HDR and panoramas, files to share, AVIF files, and other sizes |
| [`crates/pm-cli`](crates/pm-cli), [`pm-pack`](crates/pm-pack) | The command line, and the packages |

[DESIGN.md](docs/DESIGN.md) has the rules behind the interface, and [PLAN.md](docs/PLAN.md) how everything is built and why.

## Licence

PhotoMagic is [MIT licensed](LICENSE). Some of what it is made of has terms of its own, which apply if you distribute a build:

- [Slint](https://slint.dev), the interface toolkit, is used under its royalty-free licence, which asks for attribution.
- [rawler](https://github.com/dnglab/dnglab), the RAW decoder, is LGPL-2.1. So is [`crates/pm-crx`](crates/pm-crx), a quicker decoder for Canon's lossless photos that is worked out from rawler's: it is the one part of this repository's code that is not MIT.
- The lens database of the [Lensfun](https://lensfun.github.io) project, in [`assets/lensfun`](assets/lensfun), is licensed under [CC BY-SA 3.0](https://creativecommons.org/licenses/by-sa/3.0/).
- Builds with `--features libraw` also contain [LibRaw](https://www.libraw.org), under the LGPL-2.1 or CDDL-1.0.

The photos in the pictures above are from [raw.pixls.us](https://raw.pixls.us), where photographers give RAW files to everyone (CC0). [Which ones](docs/images/README.md).
