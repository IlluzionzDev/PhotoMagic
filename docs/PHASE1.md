# Phase 1 results

Measured 23 December 2026 on a MacBook with an M1 and 16 GB, using Canon EOS M50 Mark II CR3 files (24 MP).

**The goal is met:** you can open a folder, edit a RAW and export a JPEG that matches the screen.

## What works

- **Light, white balance and curve.** Drag, type, or use the keyboard. White balance is in Kelvin, with a picker.
- **Crop and straighten,** with common shapes, quarter turns and handles.
- **Undo and redo** for every photo, for as long as the app is open.
- **Autosave** each time a change is finished. The last folder and photo reopen at the next start.
- **Folder browsing,** with a mark on edited photos in the library.
- **Histogram and clipping warnings.**
- **JPEG export** of one photo or every edited photo in the folder, while you keep working. Size, quality, sRGB or Display P3, and optional camera details. It never overwrites a file, and never includes location, serial number or owner name.
- **Command line:** `pm export`, `pm check` and `pm bench`.

## Does the export match the screen?

`pm check` compared five real photos, unedited and with a strong edit:

| View | Difference, out of 255 |
|---|---|
| 100% | At most 1, at any pixel |
| Fitted to the window | 0.3 to 0.8 on average, over blocks of 8 by 8 pixels. 99% of blocks within 7 |

A fitted view is shrunk before editing, and an export after it. The finest texture therefore differs slightly, as in most editors. Zoom to 100% to judge detail.

## Against the targets

"p95" means 95% of attempts were at least this fast.

| Action | Target | Median | p95 | Result |
|---|---|---|---|---|
| Slider, fit view, 24 MP, in the real window | 16 ms | 4.1 ms | 6.5 ms | Met |
| Slider, 45 MP, benchmark, fit and 100% | 16 ms | 3.8 ms | 4.5 ms | Met |
| Slider, 100%, straightened, 45 MP, benchmark | 16 ms | 4.7 ms | 5.2 ms | Met |
| Open: first image, in the app at launch | 50 ms | 59 ms | 77 ms, worst of 12 | **Just missed** |
| Open: first image, photos after that | 50 ms | 14 ms | 34 ms, worst of 12 | Met |
| Open: full RAW ready, in the app | 400 ms | 250 ms | 274 ms, worst of 12 | Met |
| Next or previous photo, preloaded | 50 ms | 9 ms | 14 ms, worst of 5 | Met. The worst in any run was 42 ms |
| Scroll 50,000 cells, in the real window | 16 ms | 2.8 ms | 3.4 ms | Met, no blank cells |
| Launch to first frame | 1 s | 0.24 s | 0.32 s, worst of 8 | Met. 1.2 s at worst on a very busy machine |
| Export a full 24 MP JPEG | 1 s | 0.5 s | | Met, average of 10 in a row |
| Memory, library view | 300 MB | about 380 MB | | **Missed,** but half of Phase 0 |
| Memory, editing 24 MP photos | none set | 690 to 770 MB | | Was 1.0 to 1.7 GB |
| Memory, editing a 45 MP file | 1.5 GB | 0.85 GB with one photo | | Not tested in the app: no such file here |

The library keeps the selected photo decoded (106 MB) so that Develop opens at once with its edit applied. Phase 3 stores edited previews, which removes the need.

## Checks

| Check | Result |
|---|---|
| Unit and picture tests | All 81 pass |
| Self-test in the real window, on both folders | Passes: sliders, typing, undo, picker, crop, export, library, folders and autosave |
| Lint for macOS, Windows and Linux | Clean |
| Windows and Linux | Type-checked from this Mac only. Never run |
| CI | Written, but never run, because nothing has been pushed |

The self-test simulates its input. Trackpad pinching, the system's folder dialogs, menu clicks and dropping folders onto the window have not been tried by hand.

## What changed along the way

- **Portrait photos opened sideways in Develop.** The decoder library leaves the orientation unset. It now comes from the file's own metadata.
- **The default look is fitted to the camera's JPEGs.** Over 25 photos, average brightness is within 1 level of Canon's, though single photos vary by about 4.
- **Full-size detail is sharper and cleaner.** A directional method from a 2007 paper halves false colour and is slightly faster than the old one.
- **Loaded photos have a fixed memory budget** of 800 MB. Neighbours are loaded ahead only if they fit.

## Known gaps

- **Library thumbnails show the camera's picture,** not your edit. A dot marks edited photos. Edited thumbnails arrive with the preview store in Phase 3.
- **Undo history ends when the app closes.** The edit itself is kept.
- **A folder is read once, when you open it.** Reopen it to see new files.
- **The clipping warnings use the display's colours.** On a P3 screen, an sRGB export can clip slightly earlier.
- **Lens distortion and vignetting** are not corrected until Phase 2.
- **Chinese, Japanese and Korean input,** and a menu bar on Windows and Linux, are still missing.
- **Only standard Bayer sensors.** Fujifilm X-Trans files are refused with a message.
