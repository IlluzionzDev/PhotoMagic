# Phase 4: masking and retouching

**Status: in progress** on the branch `phase-4`. This page holds the design; results replace it at the end.

**Done when:** ten masks on a 45 MP file still meet the slider target (16 ms).

## How edits are stored

Two new settings, `masks` and `spots`, in the crates' usual `Settings`. Each has its own group for copying and presets, and neither is ticked by default.

- **Places** are fractions of the photo as it was taken, before lens corrections, perspective, crop and extra turns. Masks and spots then stay on what they were drawn on. **Lengths** are in halves of the photo's diagonal.
- **Mask:** name, on, inverted, amount, a list of parts, and its adjustments. A **part** is a brush, linear gradient, radial gradient, luminance range or colour range, and is added, subtracted or intersected.
- **Stroke:** size, feather, flow, density, erase and a path. Paths are simplified, stored as short text and shared between undo steps.
- **Spot:** heal, clone or red-eye, with a path, size, feather, opacity and the offset of its source.
- **Saved history** refers back to masks and strokes that did not change, so it grows with what is new.

## How they are drawn

| Step | What it does | Runs again when |
|---|---|---|
| Edges | Measures how each healed spot's surroundings differ from its source's | Spots change |
| Geometry | As before, and reads the source instead inside a spot. No copy of the photo is made | Spots, crop, zoom |
| Brush maps | Paints strokes into a map fixed to the photo, only where they changed | Strokes change |
| Covers | How much each mask covers each pixel, one byte each | Shapes, crop, zoom |
| Noise, tone, effects | Add up the adjustments of the masks at each pixel | Any slider |

**Different from the plan:** there is no summed map of adjustments. Adding them up inside the tone step reads one byte per mask and pixel, and a map of 16 adjustments would take 32. There is still one tone step however many masks there are.

## To do

- [ ] Edit model and its tests
- [ ] Masks in the engine
- [ ] Spots in the engine
- [ ] Mask panel, tools, handles, brush, pressure
- [ ] Healing panel, dust view, red-eye
- [ ] Masks in Lightroom presets
- [ ] Benchmark, self-test, results
