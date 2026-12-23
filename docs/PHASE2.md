# Phase 2 results

Measured 24 December 2026 on a MacBook with an M1 and 16 GB, using Canon EOS M50 Mark II CR3 files (24 MP).

**The goal is met:** you can edit a whole shoot with presets and shortcuts, and presets made for Lightroom import. Two adjustments are slower than the target.

## What works

- **Every global adjustment:** curves, colour mixer, point colour, colour grading, calibration, black and white, texture, clarity, dehaze, sharpening, noise reduction, lens corrections, Transform and Upright, vignette and grain.
- **Profiles:** built-in looks, `.cube` LUTs and `.dcp` camera profiles.
- **Presets.** Rest on one to see it, click to use it, then make it weaker or stronger. There are favourites, search, a browser with pictures, a default for each camera, and presets that adapt to the ISO.
- **Many photos at once:** copy, paste, sync and auto sync. One undo takes a change back from every photo.
- **History and snapshots,** kept with the photo after you close the app.
- **Comparing:** before, side by side, and a reference photo next to the one you are editing.
- **Command palette,** shortcuts you can change, and a lighter theme.
- **Command line:** `pm render` and `pm export` accept any preset, ours or Lightroom's.

## Importing Lightroom presets

Tried with 767 presets from four public collections. All of them import, in half a second or less per collection. Five more files were refused, because each held only a "404: Not Found" message.

| Left out | How often |
|---|---|
| A third-party profile that the preset names but does not contain | About 166 |
| Auto tone | 20 |
| A few rare settings | A handful |

The app lists these after an import. Fifteen presets were also drawn on three real photos. The looks matched their names and skin tones held up. There is no Lightroom here to compare with, so **no result has been checked against Lightroom's own.**

## Does the export match the screen?

`pm check` compared six real photos, unedited and with a strong edit that uses every stage:

| View | Difference, out of 255 |
|---|---|
| 100% | At most 1, at any pixel |
| Fitted to the window | 0.3 to 0.8 on average, over blocks of 8 by 8 pixels. 99% of blocks within 7 |

## Against the targets

The benchmark draws 2560 by 1600 pixels. In the app, the photo area is smaller. "p95" means 95% of attempts were at least this fast.

| Action | Target | Median | p95 | Result |
|---|---|---|---|---|
| Exposure, in the real window | 16 ms | 5.6 ms | 7.7 ms | Met |
| Texture, in the real window | 16 ms | 13.1 ms | 15.8 ms | Met |
| Exposure, benchmark, fit | 16 ms | 8.3 ms | 9.3 ms | Met |
| Vignette, benchmark, fit | 16 ms | 4.6 ms | 5.4 ms | Met |
| Noise reduction, benchmark, fit | 16 ms | 19.8 ms | 21.2 ms | **Missed** |
| Perspective, benchmark, fit | 16 ms | 28.1 ms | 30.1 ms | **Missed** |
| Open: full RAW ready, benchmark | 400 ms | 166 to 172 ms | 197 to 246 ms | Met |
| Export a full 24 MP JPEG | 1 s | 0.48 s | 0.54 s | Met |
| Memory, library view | 300 MB | about 390 MB | | **Missed,** as in Phase 1 |

These have no target:

| Action | Time |
|---|---|
| Preset under the pointer appears on the photo | 11 to 13 ms |
| First screen of the preset browser | 0.1 s, also with 500 presets |
| Import 500 presets | 0.2 s |
| Paste settings to 447 photos | 0.5 s |
| Memory while editing, once settled | 650 to 750 MB, or about 855 MB zoomed in with the next photos loaded |

Every adjustment after the slow two stays quick, because their results are kept. Perspective is slow since moving it means drawing every later stage again.

In the library, 106 MB is the selected photo, kept so that Develop opens at once. Phase 3 stores edited previews, which removes the need.

## Checks

| Check | Result |
|---|---|
| Unit and picture tests | All 172 pass |
| Self-test in the real window, on folders of 164 and 447 photos | Passes, and now covers everything above |
| Lint for macOS, Windows and Linux | Clean |
| Windows and Linux | Type-checked from this Mac only. Never run |

The self-test simulates its input. Pinching, menu clicks, folder dialogs, dropping files on the window and Option+number shortcuts have not been tried by hand.

## What changed along the way

- **Blown-out highlights take the colour around them.** They used to turn neutral, which left a grey patch in a sunset when a preset pulled the highlights down.
- **Imported presets no longer switch lens corrections off.** Of 40 that mention them, 35 say "off" only because that is Lightroom's default.
- **Undoing a change to several photos** first undid older work on photos the change had not touched. Now it only takes back that change.
- **Escape in the crop tool** put back every setting. Now it only puts back the crop and rotation.

## Known gaps

- **Library thumbnails** show the camera's picture, not your edit, until Phase 3.
- **Applying a preset while importing photos** waits for importing itself, in Phase 3.
- **Masks inside presets** are skipped until Phase 4.
- **Adobe's `.lcp` lens profiles** are not read. Lens corrections come from Lensfun instead.
