# Phase 5: professional output

**Status: in progress** on the branch `phase-5`. This page holds the design; results replace it at the end.

**Done when:** a 500-photo mixed batch exports correctly, unattended, while you keep editing.

## Order of work

1. **Photos that are not Bayer RAW:** JPEG, PNG, TIFF and linear DNG. Everything after this needs them.
2. **Export:** formats, colour, size, sharpening, metadata, names, watermark, presets, queue.
3. **Soft proofing.**
4. **HDR:** editing on HDR screens, gain-map JPEG and HDR AVIF.
5. **External editors.**
6. **HDR merge and panorama.**
7. **Lightroom catalogues.**
8. **LibRaw** as a second decoder.
9. The 500-photo batch, results.

## Photos that are not Bayer RAW

A photo is one of three kinds:

| Kind | Holds | Drawn by |
|---|---|---|
| Mosaic | One colour per pixel, as today | Demosaicing |
| Light | Three colours, linear, in the camera's own space | The same steps, without demosaicing |
| Finished | A picture someone already developed, in Display P3 | The tone curve run backwards first |

Running the curve backwards means an untouched JPEG looks exactly as it did, and every slider still works on light. Finished pictures start without sharpening, noise reduction and lens corrections.

For measuring and smart previews, the other two kinds are turned into a mosaic. The code for those then serves all three.

## Export

- The engine hands over 16-bit float pixels. Resizing, sharpening, watermark, colour profile and rounding follow in that order, on the processor.
- sRGB and Display P3 come straight from the engine, as before, so a full-size file still matches the screen. Other spaces and custom ICC profiles are converted from Display P3.
- JPEG XL is lossless only. The encoders that can do more are under the AGPL or GPL.

## Merging

Both merges produce a linear DNG that other apps can read as well. Photos are matched by their corners, then lined up with a homography. A panorama is limited to 16,384 pixels a side, the largest picture an M1 can draw.
