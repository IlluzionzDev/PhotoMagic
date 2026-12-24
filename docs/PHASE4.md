# Phase 4 results: masking and retouching

Measured 24 December 2026 on a MacBook with an M1 and 16 GB. Made on the branch `phase-4`.

**The goal is met:** with ten masks on a 45 MP photo, every slider takes 12 to 13 ms, against a target of 16. The slowest 5% stay under 15 ms.

## What works

- **Masks:** brush, linear and radial gradients, luminance and colour ranges. Each further shape is added, subtracted or intersected. Up to 32 masks a photo, each with 17 sliders, an amount, and its own name.
- **Healing:** heal, clone and red-eye, on spots or along a painted line. The source is found for you, and can be moved or swapped for the next best.
- **Dust view:** faint spots stand out in black and white.
- **On the photo:** handles, pins, a brush ring, and five ways to show what a mask covers. All of it works on turned, cropped and straightened photos, and by keyboard.
- **Presets:** gradients, brushes and luminance ranges in Lightroom presets are kept.
- **Pens** paint more strongly the harder they press, on macOS and Windows.

## Against the targets

Ten masks on top of a strong edit, on a 45 MP photo that fills 2560x1600 pixels. Each is the middle of three runs of 80 frames.

| | Typical | Slowest 5% | Target |
|---|---|---|---|
| Exposure, amount or texture of a mask | 12.0 to 12.1 ms | 12.8 to 13.2 ms | 16 ms |
| The same at 100% | 12.6 to 12.7 ms | 13.4 to 13.7 ms | 16 ms |
| Exposure of the whole photo | 12.0 ms | 12.8 ms | 16 ms |
| Moving a gradient | 14.7 ms | 15.7 ms | 16 ms |
| Painting | 16.5 ms | **17.8 ms** | 16 ms |
| Moving a healed spot, with 61 on the photo | **22.4 ms** | **25.1 ms** | 16 ms |
| Panning at 100% | **41.8 ms** | **44.2 ms** | 16 ms |

- **There is no 45 MP file here,** so a 24 MP photo was enlarged.
- **In the real window,** with a 24 MP photo and the panels open, painting takes 10 to 13 ms and a slider of a mask 8 to 10 ms, from the event until the graphics chip is done.
- **Healing a spot** takes 0.12 s, including finding its source.
- **Memory** is the same as in Phase 3 at every point both could be compared. Masking and healing add about 20 MB.
- **The last change made every photo faster,** with masks or without: the exposure of a strong edit went from 10.9 to 8.9 ms.

## Known gaps

- **Not tried by hand or with a real pen.** Input is simulated in the self-test. Windows and Linux builds are only checked by the compiler, not run.
- **Panning at 100% is slower** with many masks or healed spots, as the table shows.
- **Exports against the screen:** one very detailed photo misses the limits of `pm check` by a hair. Its usual edit is at 8.1 against 8.0, as in Phase 3. With masks and repairs, one value in four million is off by 3 of 255 rather than 2, and the average is 1.03 against 1.0.
- **Lightroom's masks are read from published examples,** as the format is not documented.
  - Masks that use AI, depth or a colour range are left out whole and reported.
  - Presets do not say what shape their photo had, so ellipses and brushes assume 3:2.
  - How Lightroom fades an ellipse, and which way it turns one, could not be compared.
- **No automatic edge detection** for the brush. AI masks come in Phase 6.

## How edits are stored

Two new settings, `masks` and `spots`, in the crates' usual `Settings`. Each has its own group for copying and presets, and neither is ticked by default.

- **Places** are fractions of the photo as it was taken, before lens corrections, perspective, crop and extra turns. Masks and spots then stay on what they were drawn on. **Lengths** are in halves of the photo's diagonal.
- **Mask:** name, on, inverted, amount, a list of parts, and its adjustments. A **part** is a brush, linear gradient, radial gradient, luminance range or colour range, and is added, subtracted or intersected.
- **Stroke:** size, feather, flow, density, erase and a path. Paths are simplified, stored as short text and shared between undo steps.
- **Spot:** heal, clone or red-eye, with a path, size, feather, opacity and the offset of its source.
- **Saved history** refers back to masks and strokes that did not change, so it grows with what is new.
- **A preset's amount** scales the amount of its masks. Spots do not scale.

## How they are drawn

| Step | What it does | Runs again when |
|---|---|---|
| Geometry | As before | Crop, zoom |
| Repairs | Only if there are spots, and only near them. Measures how the surroundings of a spot and its source differ, and blends that in | Spots, crop, zoom |
| Brush maps | Paints strokes into a map fixed to the photo, only where they changed | Strokes change |
| Covers | How much each mask covers each pixel, one byte each, kept for every four masks | Shapes, crop, zoom |
| Noise, tone, effects | Add up the adjustments of the masks at each pixel | Any slider |

**Different from the plan and the first design:**

- **No summed map of adjustments.** Adding them up inside the tone step reads one byte per mask and pixel, and a map of 16 adjustments would take 32. There is still one tone step however many masks there are. It skips adjustments that no mask uses.
- **Texture joined the tone step.** The noise step only works out what Texture would do, so moving it in a mask does not repeat the noise step.
- **Repairs have a step of their own.** Inside the geometry step they slowed down photos that had none.
- **Repairs build on each other.** A source may lie in an earlier repair, a few levels deep.
