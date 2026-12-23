# Phase 2: in progress

Paused on 23 December 2026. Work is on the local branch `phase-2`. Nothing has been pushed.

**The code is written and works in the real window. Phase 2 is not signed off yet:** the checks under "Still to do" are open.

## Done

- **Every global adjustment:** curves, colour mixer, point colour, grading, calibration, black and white, texture, clarity, dehaze, sharpening, noise reduction, lens corrections, Transform and Upright, vignette and grain.
- **Profiles:** built-in looks, `.cube` LUTs and `.dcp` camera profiles.
- **Presets:** preview on hover, Amount, favourites, search, a browser with pictures, camera defaults, ISO-adaptive values, and import of `.xmp` and `.lrtemplate`.
- **Working on many photos:** copy, paste, sync and auto sync. One undo takes a change back from every photo.
- **History, snapshots,** before and after, side by side, and a reference photo.
- **Command palette,** shortcuts that can be changed, and a lighter theme.
- **README** covers all of the above.

## Checks so far

| Check | Result |
|---|---|
| Tests of every crate | Pass |
| Lint for macOS, Windows and Linux | Clean |
| Self-test in the real window, one folder of 164 photos | Passed, **but before the last small fixes** (see below) |
| Export matches the screen, 4 photos, `pm check` | Within 1 level of 255 at 100%. Fitted: 0.4 to 0.7 on average |

## Speed

MacBook with an M1, 2560 by 1600, 24 MP. The target for sliders is 16 ms.

| Action | Median | p95 | Result |
|---|---|---|---|
| Exposure, benchmark, fit | 8.3 ms | 9.4 ms | Met |
| Vignette, benchmark, fit | 4.6 ms | 5.3 ms | Met |
| Noise reduction, benchmark, fit | 19.8 ms | 21.4 ms | **Missed** |
| Perspective, benchmark, fit | 28.0 ms | 30.1 ms | **Missed** |
| Exposure, in the app | 5.6 ms | 7.1 ms | Met |
| Texture, in the app | 13.0 ms | 14.7 ms | Met |
| Open: full RAW ready, benchmark | 167 ms | 182 ms | Met (400 ms) |
| Export a full-size JPEG, benchmark | 484 ms | 536 ms | Met (1 s) |
| Paste settings to 164 photos, in the app | 176 ms | | One run |

Memory in the app: about 795 MB in Develop, 911 MB zoomed in with the next photos loaded, and 408 MB in the library. The library target of 300 MB is still missed, and all three are a little higher than in Phase 1.

## Still to do

1. Run the self-test again, on both photo folders. Since it last passed, these changed: Escape in the crop tool now restores only the crop and rotation, the Undo button disappears once a change is undone, and some types were tidied for the linter.
2. Try imported Lightroom presets on real photos in the app. So far the import itself has been tested, not how the results look.
3. See whether memory can come back down.
4. Turn this file into the final results, and update the status in the plan.

To run the self-test: `cargo build --release -p pm-app`, then `target/release/photomagic --self-test <folder for screenshots> <folder of photos>`. It takes about half a minute.

## Known gaps

- Library thumbnails show the camera's picture, not your edit, until Phase 3.
- "Apply a preset on import" waits for importing itself, in Phase 3.
- Masks inside presets are skipped until Phase 4. Adobe's `.lcp` lens profiles are not read.
- Not yet tried by hand: pinching, menu clicks, folder dialogs, dropping files on the window, and Option+number shortcuts.
