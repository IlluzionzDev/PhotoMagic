# Phase 0 results

Measured 23 December 2026 on a MacBook with an M1 and 16 GB, using Canon EOS M50 Mark II CR3 files (24 MP). Other programs were keeping the machine busy, so treat these as cautious numbers.

**Decision: keep Slint.** The engine owns the window and draws Slint's interface over the photo. Slider speed, popups and typing all passed. One check still needs a person: whether the wide-gamut chart looks right on the real screen.

## Against the targets

"p95" means 95% of attempts were at least this fast.

| Action | Target | Median | p95 | Result |
|---|---|---|---|---|
| Slider, fit view, 24 MP, in the real window | 16 ms | 4.9 ms | 5.3 ms | Met |
| Slider, fit view, 45 MP, benchmark | 16 ms | 3.7 ms | 4.6 ms | Met |
| Slider, 100% zoom, 24 MP, benchmark | 16 ms | 2.4 ms | 4.1 ms | Met |
| Open: first image, benchmark of 38 photos | 50 ms | 9 ms | 16 ms | Met |
| Open: first image, in the app during launch | 50 ms | 72 ms | 159 ms, worst of 12 | **Missed** |
| Open: full RAW ready, benchmark of 38 photos | 400 ms | 294 ms | 373 ms | Met |
| Open: full RAW ready, in the app during launch | 400 ms | 313 ms | 597 ms, worst of 12 | Usually met |
| Next or previous photo, preloaded | 50 ms | 7 ms | 28 ms, worst of 5 | Met |
| Scroll 50,000 cells, in the real window | 16 ms | 2.6 ms | 3.7 ms | Met, no blank cells. The slowest frame of 200 took about 30 ms, and 154 ms in one run |
| Launch to first frame, with a folder | 1 s | 0.4 s | 1.5 s, worst of 8 | Met, except the first run |
| Memory, library view | 300 MB | about 740 MB | | **Missed** |
| Memory, editing three 24 MP photos | none set | 1.2 GB | 1.7 GB, worst of 6 | At risk: see known gaps |
| Memory, editing a 45 MP file | 1.5 GB | 0.8 GB with one photo | | Not tested with neighbours loaded |

The 45 MP photo is a 24 MP one repeated to fill a larger frame, because no real 45 MP file was available. The preset, export and installer targets belong to later phases. The app itself is 28 MB before stripping or packaging.

## Checks

| Check | Result |
|---|---|
| Own CR3 decode, GPU demosaic, own window | Works. Colour is close to the camera's JPEG. Ours is slightly darker, and lens vignetting is not corrected yet |
| Slint over the photo, with sliders, curve and histogram | Works |
| Popups and text input | Work, including accented letters. Typing does not trigger shortcuts |
| Wide gamut | The window surface is 10-bit Display P3. **Not yet confirmed by eye** |
| Windows | Type-checks from this Mac. Never built fully or run |
| Linux | Type-checks from this Mac, with a stand-in for the system font library. Never built fully or run |
| CI | Written, but it has never run because nothing has been pushed |

Input in these checks was simulated inside the app. Nobody has yet used it by hand with a real mouse, keyboard and menu bar.

To check wide gamut, run `cargo run --release -p pm-app -- --chart`. Each row shows sRGB's purest colour on the left and the display's purest on the right. On a P3 screen the right half should look more vivid. If both halves match, wide gamut is not working.

## What changed because of the measurements

- **Photos are shown from a half-size image.** Preparing full resolution for every photo made opening miss its target (392 ms median, 510 ms p95) and made switching take 80 to 110 ms. Full resolution is now built only for the current photo, 150 ms after it appears or as soon as you zoom.
- **The preview is read directly from the CR3 file.** The decoder library unpacked Canon's full-size JPEG instead, which took 66 ms.

## Known gaps

- **The first photo after launch.** It competes with the app's own start-up, mostly while the file is being opened. Later photos are loaded ahead of time, so they are not affected. Repeat this on an idle machine before tuning it.
- **Memory in the library view.** Develop photos stay loaded there. Phase 1 should release them, and shrink the thumbnail store (about 100 MB).
- **Memory while editing.** The same self-test ended anywhere from 1.0 to 1.7 GB, and the reason for the spread is not known. A 45 MP file with its neighbours loaded could pass the 1.5 GB target. Phase 1 needs a fixed memory budget for loaded photos.
- **First screen of thumbnails.** Usually 0.2 to 0.6 s. It took 4.1 s once in six runs, while the Mac was low on memory. The cause is not known.
- **Chinese, Japanese and Korean input.** Composing text needs parts of Slint that are not public. This needs a solution before release.
- **Copy and paste in text fields** is not connected yet.
- **No menu bar on Windows or Linux.** Shortcuts and the in-window buttons work without it.
- **Only standard Bayer sensors.** Fujifilm X-Trans files are refused with a message.
- **Edits are not saved,** and there is no export. Both are Phase 1.
