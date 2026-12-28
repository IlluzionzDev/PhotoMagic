# PhotoMagic: implementation plan

Written 23 December 2026. Status: Phases 0 to 6 are done. Phase 7 is built, but a real Windows computer and outside testers are still to come. Results are in [PHASE0.md](PHASE0.md), [PHASE1.md](PHASE1.md), [PHASE2.md](PHASE2.md), [PHASE3.md](PHASE3.md), [PHASE4.md](PHASE4.md), [PHASE5.md](PHASE5.md), [PHASE6.md](PHASE6.md) and [PHASE7.md](PHASE7.md).

PhotoMagic is a fast, cross-platform RAW editor and photo library in the style of Lightroom Classic. Rust does the work, the GPU renders the photo, and edits never touch the original file.

**Contents**

1. [Decisions at a glance](#1-decisions-at-a-glance)
2. [Build, fork or contribute?](#2-build-fork-or-contribute)
3. [Performance targets](#3-performance-targets)
4. [Architecture](#4-architecture)
5. [Image engine](#5-image-engine)
6. [Edits, history and files](#6-edits-history-and-files)
7. [Library and catalog](#7-library-and-catalog)
8. [Presets](#8-presets)
9. [Interface and shortcuts](#9-interface-and-shortcuts)
10. [Export](#10-export)
11. [AI features](#11-ai-features)
12. [Lightroom feature map](#12-lightroom-feature-map)
13. [Build phases](#13-build-phases)
14. [Testing](#14-testing)
15. [Risks](#15-risks)
16. [Open questions](#16-open-questions)
17. [Sources](#17-sources)

---

## 1. Decisions at a glance

| Area | Choice | Why |
|---|---|---|
| Language | Rust, 1.95 or newer | Required by current Slint and egui. |
| GPU | `wgpu` 30 with WGSL shaders | One codebase for Metal, DirectX 12 and Vulkan. Version 30 added wide-gamut and HDR window surfaces. wgpu 31 is out, but released Slint supports 30, so the two are pinned and upgraded together. |
| Interface | Slint, drawn into a texture our engine composites | Native, no browser engine, declarative UI files. See [4.2](#42-why-the-engine-owns-the-window). |
| Interface fallback | egui | Uses the same engine-owned window, so switching would not touch the engine. Decided at the end of Phase 0. |
| RAW decoding | `rawler` first, LibRaw as a second backend | rawler is pure Rust with wide camera support. LibRaw covers gaps such as Nikon High Efficiency files. |
| Colour | Linear ProPhoto (D50), 16-bit float, DCP camera profiles | Matches the space DCP profiles are defined in, so Adobe-style profiles work directly. |
| Catalog | SQLite (`rusqlite`) | Fast, proven, a single file to back up. |
| Lens corrections | Own reader for the Lensfun database | Avoids a C library. The database is CC BY-SA 3.0 and needs attribution. |
| AI models | ONNX Runtime through `ort`, downloaded on demand | Keeps the installer small. `ort` has no stable release yet, so it stays behind our own interface. |

**Not in scope:** cloud sync, mobile apps, video editing, and the Book, Web and Slideshow modules.

## 2. Build, fork or contribute?

[RapidRAW](https://github.com/CyberTimon/RapidRAW) is an open-source Lightroom alternative built with Rust, wgpu, Tauri and React. It is very active: about 11,600 stars, and v1.7.4 was released on 17 December 2026. It already has masking, presets, tethering, AI tools and, since this month, a photo library.

**Try it for an hour before Phase 1.** If it does most of what you want, forking or contributing is far less work than this plan.

Reasons to build PhotoMagic anyway:

- **Lighter and more consistent.** RapidRAW's interface runs in a web view. Its README describes slower live preview on Linux and web view crashes there, and highly recommends 16 GB of RAM.
- **Your own design.** Catalog-first, Lightroom-compatible shortcuts, and presets as a central feature.
- **Your own licence.** RapidRAW is AGPL-3.0. A fork must stay AGPL.

**Rule:** no code or shaders are copied from RapidRAW, darktable, RawTherapee or other GPL/AGPL projects unless PhotoMagic adopts a compatible licence. Published papers are fine as references.

## 3. Performance targets

These are targets, not measurements. Phase 0 tests them on your M1 with 16 GB, which becomes the baseline machine.

| Action | Target |
|---|---|
| Slider movement to updated photo, fit view | Under 16 ms of render time (95th percentile), so it tracks at 60 fps |
| Slider movement at 100% zoom | Under 16 ms for the visible area |
| Open a photo: first image on screen | Under 50 ms, from the embedded preview |
| Open a photo: full RAW ready (24 MP) | Under 400 ms |
| Next or previous photo, preloaded | Under 50 ms |
| Scroll a grid of 50,000 photos | 60 fps with no blank cells at normal speed |
| Hover a preset to preview it | Under 30 ms |
| Launch to usable window | Under 1 second |
| Memory, library view | Under 300 MB |
| Memory, editing a 45 MP file | Under 1.5 GB |
| Export a 24 MP JPEG | Under 1 second per photo in a batch |
| Installer, without AI models | Under 60 MB |

**What makes the slider target reachable:** we render only what is visible. A full-screen 2560×1600 view is about 4 million pixels, or 33 MB per pass at 16-bit float. Each pass must read and write that, so memory bandwidth is the limit on an M1, not arithmetic. The design therefore merges work into few passes and caches everything a slider does not affect.

## 4. Architecture

### 4.1 Workspace layout

```
crates/
  pm-edit      Edit settings, presets, history, XMP mapping. No GPU, no I/O.
  pm-raw       Decoder interface; rawler and LibRaw backends
  pm-color     Camera profiles (DCP), ICC, gamut mapping
  pm-engine    wgpu pipeline, caching, scheduling, histogram
  pm-catalog   SQLite, import, previews, search
  pm-export    Encoders, resizing, metadata, export queue
  pm-ai        Optional model runtime
  pm-cli       Headless render and export; also drives the tests
  pm-app       Window, Slint UI, commands, shortcuts
shaders/       WGSL
testdata/      Download script for freely licensed RAW samples
```

`pm-engine` knows nothing about the UI. That keeps the interface toolkit replaceable and makes the engine testable from the command line.

### 4.2 Why the engine owns the window

The normal way to show GPU content in Slint is to hand it a texture. In Slint 1.19.1 that has two limits, both confirmed in its source:

- It accepts only 8-bit textures.
- It configures an 8-bit window surface and never sets a colour space.

A P3 display would be limited to sRGB and HDR would be impossible. That is not acceptable in a photo editor. Slint can instead render its interface into a texture we provide, so:

```
 RAW photo ──► engine pipeline ──► photo texture (16-bit float) ─┐
                                                                 ├─► final pass ──► window surface
 Slint UI ───► FemtoVGWGPURenderer ──► UI texture (transparent) ─┘    display colour      (P3 / HDR)
                                                                      transform
```

Benefits: the photo, crop handles and mask overlays always land in the same frame, there are no copies between CPU and GPU, and an unchanged UI does not need redrawing while a slider moves the photo.

Cost: we write the window layer ourselves on `winit`. That includes input forwarding, native menus (`muda`), file drag and drop, popups and accessibility hooks. Phase 0 confirms this is manageable.

### 4.3 Threads

| Thread | Job |
|---|---|
| UI | Input and layout. Never waits on disk, decoding or the GPU. |
| Render | Owns the GPU queue. Always renders the newest settings and drops stale requests. |
| Decode pool | RAW decoding and preview extraction, prioritised by what is on screen |
| Catalog | The single database writer; readers run in parallel |
| Export | Background queue at lower priority, so editing stays smooth |

## 5. Image engine

### 5.1 Pipeline

Each stage is cached. Moving a slider re-runs only its own stage and those after it.

| # | Stage | Contents | Re-runs when |
|---|---|---|---|
| 1 | Decode (CPU) | Unpack sensor data, black and white levels, metadata. Measure the level at which each colour of the sensor is really full, and mend stuck pixels | Photo changes |
| 2 | Base | Demosaic, with every sample marked by how full it was | Photo or profile changes |
| 3 | Repair | AI denoise result, heal and clone | Retouching changes |
| 4 | Geometry | Lens distortion, colour fringing, lens vignette, perspective, crop and rotation in one resample. Highlight reconstruction | Crop, zoom or pan |
| 5 | Local analysis | Edge-aware base and detail layers, haze estimate | Geometry or white balance changes |
| 6 | Masks | Every mask's adjustments summed into one per-pixel map | A mask changes |
| 7 | Tone and colour | White balance, exposure, contrast, highlights, shadows, whites, blacks, texture, clarity, dehaze, curves, HSL, point colour, colour grading, profile look | Most sliders |
| 8 | Detail | Noise reduction, sharpening | Stage 7 or detail sliders |
| 9 | Finish | Vignette, grain, display or export colour transform with colours eased into its range, dithering | Anything above |
| 10 | Scopes | Histogram, clipping warnings | After each settled frame |

Design points that matter for speed:

- **Stage 7 is one merged shader.** Per-pixel adjustments run together instead of as a dozen passes.
- **Masks do not multiply cost.** Ten masks still mean one tone pass, because it reads the summed map from stage 6.
- **Exposure does not trigger stage 5.** The base and detail split works on the logarithm of brightness, where exposure is only an offset.
- **White balance does not re-run demosaic.** It is applied after stage 2 as a colour transform.

Design points that matter for what comes out:

- **Light counts up to where the sensor is full.** The white level that a file names is often lower: on the Canon M50 Mark II by 0.2 to 0.45 stops, depending on ISO. The decoder measures the real level of each colour from the photo itself and keeps what lies between.
- **Stuck pixels are mended in the mosaic**, before anything is filled in around them. A sample is stuck if it stands out from all its neighbours of the same colour by more than detail of one pixel can. `pm check pixels` lists them, and which are in many photos.
- **Blown highlights keep what was measured.** Where one or two colours of a pixel are full, the others are still measurements. The full ones are rebuilt from them and from the colour around the blown area, never below what the sensor counted, and fade to white as the last colour fills up.
- **Colours too vivid for the screen or the file are eased in, not cut off.** All three channels move towards the brightest by one amount, starting at nine tenths of the way to the edge, so hue and shading survive. This runs once into the widest space and once more into sRGB when that is the screen.
- **Colour tables are read through four of their entries,** those on the way from the lowest corner of the cell to the highest. Greys between entries then get no tint from the colours beside them.
- **Rounding to 8 or 10 bits gets noise of half a step either way first,** in the window as in files, so areas keep their light exactly and smooth skies show no bands.
- **Between half and full size, the window averages what each of its pixels covers** with four reads, where one would turn fine patterns into coarser ones.

### 5.2 Demosaicing

| Sensor | Fit view | 100% view and export |
|---|---|---|
| Bayer | Half-size binning | Green along the row or the column, chosen by which leaves smoother colour and by how the mosaic itself changes; red and blue from their difference to green. `pm check demosaic` measures it |
| Fujifilm X-Trans | Binned | Markesteijn, 3-pass |
| Linear DNG, JPEG, TIFF, HEIC | Not needed | Not needed |

### 5.3 Rendering while you drag

1. Each input event replaces the pending settings. One frame is in flight at a time.
2. If a frame exceeds its budget, the drag continues at reduced resolution.
3. When you pause, a full-quality frame replaces it.
4. The next and previous photos are decoded in the background, within a memory cap.

A 45 MP image at 16-bit float is about 360 MB, so full-resolution data is held in tiles with a fixed memory budget that evicts the least recently used.

### 5.4 Colour

- **Camera profiles:** read DCP files, including dual-illuminant matrices, hue/saturation tables, look tables and tone curves.
- **Adobe profiles:** used only if found on the user's machine, for example from Adobe DNG Converter. They are not bundled. We ship our own neutral default based on the decoder's camera matrices.
- **Display:** each monitor's ICC profile becomes a 3D lookup table applied in the final pass, and is re-read when the window changes monitor.
- **Preview equals export:** both use the same shaders. Export runs them at full size in overlapping tiles.

### 5.5 How close can it look to Lightroom?

The sliders can share names, ranges and general behaviour. They will not be pixel-identical, because Adobe does not publish its Highlights, Shadows, Clarity, Texture or Dehaze maths. We have no Lightroom to compare against, so the references are the camera's own JPEG, which every CR3 contains, and DCP profiles. Sliders are tuned by eye.

## 6. Edits, history and files

- **Originals are never modified.** Edits are a small settings record.
- **Sparse settings.** Only values that differ from default are stored, which makes presets, copy/paste and sync the same operation on the same data.
- **Process version.** Every edit records the engine version it was made with. Later changes to the maths never alter old photos unless you choose to update them.
- **No save button.** Each change is committed when you release the control. A crash loses at most the drag in progress.
- **History.** Every step is listed and clickable, and one drag is one step. History survives restarts. Undo also covers library actions.
- **Snapshots and virtual copies.** Named states, plus multiple independent edits of one file.
- **XMP sidecars (optional).** Ratings, labels, keywords and captions use the standard fields so other apps can read them. Our edits go in a PhotoMagic namespace. Existing Adobe edit fields are read for import and always left intact.

## 7. Library and catalog

### 7.1 Data model

| Table | Holds |
|---|---|
| `volumes`, `folders` | Drives and folders, including offline drives |
| `photos` | File identity, content hash, capture metadata, rating, flag, label, stack |
| `edits` | One row per version (master or virtual copy), with settings and process version |
| `history`, `snapshots` | Steps and named states per edit |
| `collections`, `collection_items` | Manual collections; smart collections store their rules |
| `keywords`, `photo_keywords` | Hierarchical keywords with synonyms |
| `search` | Full-text index of filenames, captions, keywords, camera and lens |
| `import_sessions` | What came in, when, and from where |
| `exported` | Which file was made of which photo, with which settings and which kind of export. This is how the app knows what has changed since it was exported, and makes the same file again |

Previews live in a separate cache database, so the catalog stays small to back up and the cache can be deleted safely. The catalog is backed up on a schedule, with an integrity check.

### 7.2 Import

Add in place, copy, or move. Options: folder template by date, rename template, second-copy backup, duplicate detection, a preset and metadata applied on import, and collection assignment. The grid fills from embedded previews straight away, so culling can begin before the copy finishes.

### 7.3 Browsing

- **Grid** thumbnails are drawn by the engine as one batched draw, not as thousands of UI elements.
- **Views:** Grid, Loupe, Compare and Survey.
- **Culling:** flags, stars, labels, auto-advance, and preloading in both directions.
- **Filtering:** text, attributes, and camera, lens, date, ISO, aperture and keyword columns.
- **Smart previews:** compact lossy files that allow editing while the original drive is unplugged.

## 8. Presets

Presets are a headline feature.

**Storage:** one readable JSON file per preset, in ordinary folders that act as groups. That makes them easy to back up, share, sync and version. The catalog only indexes them.

**Using them**

- Hover to preview on the main photo, click to apply, Escape to cancel.
- A preset browser shows your current photo rendered with every preset at once.
- An Amount slider from 0 to 200% scales an applied preset.
- Favourites, groups, search, and shortcuts for your top nine.
- Apply to one photo, a selection, or automatically on import.

**Saving them**

- "Create preset" lists every setting group and pre-ticks the ones you changed.
- Update an existing preset from the current photo.
- Presets can include masks. AI masks are recalculated for each photo.
- ISO-adaptive values, for example stronger noise reduction at higher ISO.
- Default presets per camera model.

**Importing them:** Lightroom `.xmp` presets first, then older `.lrtemplate` files, plus `.cube` LUTs. An import report lists any setting we do not support. Imported presets will look similar rather than identical, for the reason in [5.5](#55-how-close-can-it-look-to-lightroom).

**Related tools:** copy and paste chosen settings, paste from previous, Sync, and Auto Sync across a selection.

## 9. Interface and shortcuts

### 9.1 Layout

Two workspaces, Library and Develop, that share selection and filmstrip. [DESIGN.md](DESIGN.md) has the rules for how it looks.

```
┌──────────────────────────────────────────────────────────────────────┐
│ Grid Photo Compare Survey │ Develop   [ search ]  ↶ ↷ ∿ Import Export│
├────────────────────┬─────────────────────────────────┬───────────────┤
│ Library   Presets  │                                 │ Histogram     │
│ Actions   History  │                                 │ 55 mm f/4.5 … │
│ 12 photos        ✕ │                                 │ Adjust Crop   │
│ Auto tone Straight.│             Photo               │ Heal   Masks  │
│ Match     B&W      │                                 │ ▾ Light       │
│ Denoise   Cull     │                                 │ ▸ Presence    │
│ Workflows          │                                 │ ▸ Curve       │
│  First look     ⌘1 │                                 │ ▸ Detail      │
│  Portrait finish ⌘3│                                 │ ▸ …           │
│                    ├─────────────────────────────────┤               │
│                    │ Filmstrip                       │ Auto … Reset  │
├────────────────────┴─────────────────────────────────┴───────────────┤
│ IMG_2643.CR3  2 of 164          ★★★☆☆  ⚑ ✕  ■■■■■    before/after Fit│
└──────────────────────────────────────────────────────────────────────┘
```

### 9.2 Principles

- **Neutral grey surroundings.** No tinted colour next to the photo, because it skews colour judgement. A lighter theme is also available.
- **Nothing blocks.** Import, export, bulk edits and AI run in the background, and are listed under Activity. There are no modal progress bars.
- **One photo or many.** Every action works on whatever is selected, and is one step to undo.
- **Rejected photos are left out** of everything that takes time or changes settings, and the app says how many that were. They are included if only rejected ones are selected. Marks, keywords and collections go to all.
- **Stopped is not lost.** What was stopped, or cut short by quitting or a crash, waits in the Activity list and goes on from there, as one step to undo.
- **Consistent sliders.** Drag, type a number, use the arrow keys (Shift for coarse steps), double-click to reset. Scrolling always moves the panel, never a value. Hold Alt on Exposure, Whites, Blacks or Sharpening to see the clipping or mask view.
- **Everything is undoable,** so confirmation dialogs are rare. Deleting files from disk is the exception.
- **Discoverable.** A searchable command palette covers every action, and tooltips show the shortcut.
- **Accessible.** Full keyboard use, visible focus, scalable text, reduced motion.

### 9.3 Default shortcuts

These follow Adobe's published Lightroom Classic list, so existing habits carry over. Every shortcut can be changed, with conflict warnings. On Windows and Linux, Cmd becomes Ctrl.

| Action | Key | Action | Key |
|---|---|---|---|
| Grid / Loupe | G / E | Develop | D |
| Compare / Survey | C / N | Previous / next photo | ← / → |
| Star rating | 1–5, 0 clears | Colour label | 6–9 |
| Pick / reject / unflag | P / X / U | Rate or flag, then advance | Shift + key |
| Before only | \ | Before and after, side by side | Y |
| Crop | R | Heal and clone | Q |
| Masking panel | Shift+W | Brush mask | K |
| Linear gradient | M | Radial gradient | Shift+M |
| Luminance range | Shift+Q | Colour range | Shift+J |
| Show mask overlay | O | Brush size | [ and ] |
| White balance picker | W | Auto tone | Cmd+U |
| Black and white | V | Clipping warnings | J |
| Select next / previous slider | . and , | Adjust selected slider | ↑ / ↓ |
| Copy / paste settings | Cmd+Shift+C / V | Paste from previous | Cmd+Option+V |
| Sync settings | Cmd+Shift+S | Reset photo | Cmd+Shift+R |
| New preset | Cmd+Shift+N | New snapshot | Cmd+N |
| Virtual copy | Cmd+' | Add to the target collection | B |
| Zoom to 100% and back | Z or Space | Full screen | F |
| Hide side panels / all panels | Tab / Shift+Tab | Undo / redo | Cmd+Z / Cmd+Shift+Z |
| Import | Cmd+Shift+I | Export | Cmd+Shift+E |
| Export with last settings | Cmd+Option+Shift+E | Soft proof | S |

Additions beyond Lightroom:

- **Command palette:** Cmd+Shift+P.
- **Speed edit:** hold a number key and scroll or drag over the photo to change a slider, for example 1 for Exposure. A tap still gives stars. It can be turned off in the settings.
- **Workflows:** Cmd+1 to 5 run the first five, Option+W makes a new one, and Cmd+Shift+D does the last action again.
- **Activity:** Cmd+J.
- **Favourite presets:** Option+1 to 9 in Develop.

## 10. Export

| Group | Options |
|---|---|
| Formats | JPEG, TIFF 8/16-bit, PNG, DNG, JPEG XL, AVIF, original with sidecar. HEIC on macOS and Windows using the system encoder. |
| Colour | sRGB, Display P3, Adobe RGB, ProPhoto, Rec. 2020, or a custom ICC profile |
| Size | Long or short edge, width and height, megapixels, percentage; "don't enlarge"; resolution |
| Quality | Quality slider, or a maximum file size |
| Sharpening | Screen, matte or glossy, at three strengths |
| Metadata | All, copyright only, or none; option to strip location and people |
| Naming | Templates with date, sequence, original name, camera and custom text |
| Watermark | Text or image, with position, size and opacity |
| Conflicts | Ask, rename, overwrite or skip |
| Afterwards | Show in Finder or Explorer, or open in another app |

Settings can be saved as export presets, and several can run at once, for example full-size TIFF plus web JPEG. Exports queue in the background and can be paused. One failed file never stops a batch and is reported at the end. Files are written under a temporary name and renamed when complete, so a partial export never looks finished.

HDR export uses gain maps so files still look right on ordinary screens.

## 11. AI features

All run locally. Models download the first time a feature is used, and the app is fully usable without them.

| Feature | Approach | Chosen in Phase 6 |
|---|---|---|
| Subject and background masks | Segmentation, refined at edges | D-FINE and MediaPipe find things and people, SAM 2.1 cuts them out |
| Click or box to select an object | Promptable segmentation | SAM 2.1 tiny |
| Sky and people masks | Dedicated segmentation models | A U²-Net for skies; D-FINE and MediaPipe for people |
| Depth range mask, lens blur | Depth estimation | Depth Anything V2 Small |
| Denoise | Runs on RAW data, result cached. What the model changes over areas of 32 pixels is put back, so only noise goes | TreeNet from RawForge |
| Object removal | Local inpainting | LaMa |
| Assisted culling | Focus, eyes open, similar-shot grouping | YuNet and OCEC for faces and eyes, the rest without a model |

[PHASE6.md](PHASE6.md) lists the licences, and what is still open about the data that some models were trained on.

**Check licences before shipping any model.** Training data can restrict the weights even when the code is permissive. Two denoisers found during research show this: a RawNIND Bayer model is listed as GPL-3.0, and Nagi Denoise has Apache-2.0 code but non-commercial weights.

Large-scale generative fill of the kind Adobe runs in its cloud is out of scope.

## 12. Lightroom feature map

Number = the phase that delivers it. "Later" = after 1.0. "No" = not planned.

| Library | Phase | Develop | Phase | Output and other | Phase |
|---|---|---|---|---|---|
| Folders, basic browsing | 1 | Light panel, white balance | 1 | JPEG export | 1 |
| Import with templates | 3 | Histogram, clipping | 1 | Full export options | 5 |
| Grid, Loupe | 3 | Crop and straighten | 1 | Export presets, batch queue | 5 |
| Compare, Survey | 3 | Tone curve (all channels) | 2 | Watermarks | 5 |
| Ratings, flags, labels | 3 | HSL and point colour | 2 | Soft proofing | 5 |
| Collections, smart collections | 3 | Colour grading, calibration | 2 | HDR editing and export | 5 |
| Keywords, metadata editing | 3 | Black and white mix | 2 | Edit in Photoshop or another app | 5 |
| Filters and search | 3 | Texture, clarity, dehaze | 2 | HDR merge | 5 |
| Stacks, virtual copies | 3 | Sharpening, noise reduction | 2 | Panorama merge | 5 |
| Smart previews | 3 | Lens corrections, defringe | 2 | Lightroom catalog import | 5 |
| XMP sidecars | 3 | Transform and Upright | 2 | Second display | 7 |
| Quick Develop | 3 | Vignette, grain | 2 | Tethered capture | Later |
| Assisted culling | 6 | Profiles, LUTs | 2 | Print | Later |
| People view | Later | Presets, copy, sync | 2 | Map | Later |
| Cloud sync, mobile | No | History, snapshots | 2 | Plug-in system | Later |
| | | Before/after, reference view | 2 | Book, Web, Slideshow | No |
| | | Brush, gradient, range masks | 4 | | |
| | | Mask add, subtract, intersect | 4 | | |
| | | Heal, clone, red-eye, dust | 4 | | |
| | | AI masks, denoise, remove | 6 | | |
| | | Lens blur | 6 | | |

## 13. Build phases

Each phase ends with something usable and a clear test for "done". Sizes are rough estimates of finished code, for comparing phases.

### Phase 0: prove the risky parts (about 3k lines, mostly disposable)

1. Decode a RAW, demosaic on the GPU and draw it in our own window.
2. Composite a Slint UI over it with ten sliders, a tone curve and a histogram.
3. Show a P3 test image on this Mac's built-in display and confirm it is not limited to sRGB.
4. Measure slider latency, open time and memory against [section 3](#3-performance-targets).
5. Scroll a synthetic 50,000-cell grid.
6. Build on Windows and Linux in CI.

**Done when:** slider rendering is under 16 ms at fit view, P3 colour is correct, and text input, popups and menus work in our window layer. If the Slint window layer fails these, switch to egui here.

### Phase 1: first real edit (about 8k lines)

Workspace, CI, decoder interface, stages 1, 2, 4, 7 and 9 of the pipeline, Light panel, white balance, crop, histogram, zoom and pan, folder browsing, undo, autosave, JPEG export, command-line renderer.

**Done when:** you can open a folder, edit a RAW and export a JPEG that matches the preview.

### Phase 2: full global editing and presets (about 12k lines)

Every remaining non-mask adjustment, camera profiles, lens corrections, history, snapshots, before/after, the whole of [section 8](#8-presets), copy/paste/sync, remappable shortcuts and the command palette.

**Done when:** you can edit a full shoot using presets and shortcuts alone, and your Lightroom presets import.

### Phase 3: library (about 14k lines)

Catalog, import, preview cache, all views, culling, collections, keywords, search, virtual copies, stacks, smart previews, XMP, backups.

**Done when:** a 50,000-photo catalog meets its targets, and force-quitting during import or editing loses no committed work. **From here it should be usable as your daily editor.**

### Phase 4: masking and retouching (about 9k lines)

Brush with pressure support, linear and radial gradients, colour and luminance ranges, combining masks, per-mask adjustments, heal, clone, red-eye, dust view.

**Done when:** ten masks on a 45 MP file still meet the slider target.

### Phase 5: professional output (about 9k lines)

All of [section 10](#10-export), soft proofing, HDR, external editors, HDR merge, panorama, Lightroom catalog import, LibRaw backend.

**Done when:** a 500-photo mixed batch exports correctly, unattended, while you keep editing.

LibRaw stays here because the main camera, a Canon EOS M50 Mark II, is fully supported by rawler.

### Phase 6: AI tools (about 6k lines)

Model manager, AI masks, denoise, object removal, lens blur, assisted culling.

**Done when:** each works offline after download on all three systems, with a CPU fallback.

### Phase 7: release (about 4k lines)

Packages for each system, a notice when there is a new version, crash reports, onboarding, help, second display, accessibility pass, beta.

Packages are not signed, as PhotoMagic is open source and people install or build it themselves. For that reason it only announces new versions and does not replace itself. Crash reports stay on the computer until someone chooses to send one.

**Done when:** a clean machine on each system can install, update and uninstall, and beta testers report no data-loss bugs.

### What sets the pace

Writing code is not the slow part. These are:

- Tuning how the sliders feel and look, which needs your eye.
- Testing on real Windows and Linux machines with different GPUs.
- Collecting sample files for cameras you do not own.

## 14. Testing

| Kind | What it checks |
|---|---|
| Golden images | Known RAWs render within a small colour tolerance, per process version |
| Preview against export | The same edit matches at the same size |
| Decoder corpus | Freely licensed samples across brands, plus damaged files that must fail cleanly |
| Speed | Benchmarks against section 3 on this Mac; a regression blocks the change |
| Catalog safety | Force-quit during writes, full disk, unplugged drive, moved files |
| Round trips | Settings, presets and XMP survive save and load unchanged |
| Platforms | CI on macOS, Windows and Linux; manual GPU checks before each release |

## 15. Risks

| Risk | Impact | Response |
|---|---|---|
| Owning the window layer proves costly | Slows the UI | Tested in Phase 0, with egui as the fallback |
| Slint's wgpu support is marked unstable | Breakage on upgrade | Pin exact versions and upgrade deliberately |
| A camera or format is unsupported | Cannot open files | The M50 Mark II works. Others may not: rawler rejects Nikon High Efficiency NEFs. LibRaw's November 2026 snapshot supports them, though only for the Z6 III, Z8, Z9 and Zf, and it is a snapshot rather than a stable release. |
| Users expect an exact Lightroom match | Disappointment | Say so plainly in the app; match the camera's own look; support DCP profiles |
| GPU driver differences | Wrong colours or crashes | Golden images per GPU maker; on failure, restart rendering and keep the edit |
| Catalog corruption | Loss of trust | One writer, write-ahead logging, scheduled verified backups, optional sidecars |
| Library licences | Limits on distribution | PhotoMagic's own code is MIT. rawler is LGPL-2.1 and Slint's royalty-free licence requires attribution, and both terms carry over to anyone who distributes a build. The README says so. |
| Scope | Never finishing | Phase 3 is the first usable release; AI and extras come after |

## 16. Open questions

**Settled**

- **Camera:** Canon EOS M50 Mark II (CR3).
- **Licence:** MIT, open source on GitHub, built for personal use. This rules out copying any GPL or AGPL code.
- **Lightroom references:** not available. See [5.5](#55-how-close-can-it-look-to-lightroom).

**Still open**

1. **Do you have Windows and Linux machines with real GPUs?** CI can build but cannot judge speed or colour.
2. **Is "PhotoMagic" the final name?** Check trademarks before any release.

## 17. Sources

Checked on 23 December 2026.

- RapidRAW: [README](https://github.com/CyberTimon/RapidRAW)
- RapidRAW's [technical reference](https://www.getrapidraw.com/docs/technical/pipeline), read on 26 December 2026 and compared with our pipeline stage by stage. What we took from it are lessons, written anew from the descriptions and from published papers and tuned on our own measurements: no code or shaders were copied, as RapidRAW is under the AGPL
- rawler and dnglab: [supported cameras](https://github.com/dnglab/dnglab/blob/main/SUPPORTED_CAMERAS.md), [NEF decoder](https://github.com/dnglab/dnglab/blob/main/rawler/src/decoders/nef.rs)
- LibRaw: [changelog](https://github.com/LibRaw/LibRaw/blob/master/Changelog.txt)
- Slint 1.19.1: [wgpu texture import](https://github.com/slint-ui/slint/blob/v1.19.1/internal/core/graphics/wgpu_30.rs), [wgpu renderer](https://github.com/slint-ui/slint/blob/v1.19.1/internal/renderers/femtovg/wgpu.rs), [royalty-free licence](https://github.com/slint-ui/slint/blob/master/LICENSES/LicenseRef-Slint-Royalty-free-2.0.md)
- wgpu: [changelog](https://github.com/gfx-rs/wgpu/blob/trunk/CHANGELOG.md)
- Lensfun: [licences](https://github.com/lensfun/lensfun/blob/master/README.md)
- Adobe: [Lightroom Classic shortcuts](https://helpx.adobe.com/lightroom-classic/help/keyboard-shortcuts.html), [what's new](https://helpx.adobe.com/en/lightroom-classic/help/whats-new.html)
- Camera profiles: [RawPedia](https://rawpedia.rawtherapee.com/Getting_LCP_lens_profiles)
- Denoise model licences: [RawLab models](https://huggingface.co/AyedaOk/rawlab-models), [Nagi Denoise](https://huggingface.co/uniuyuni/nagi_denoise)

The AI models in section 11 were chosen in Phase 6. [PHASE6.md](PHASE6.md) has their sources and licences.
