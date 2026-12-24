# Phase 5 results: professional output

Measured 24 December 2026 on a MacBook with an M1 and 16 GB, while other programs were running. Made on the branch `phase-5`.

**The goal is met:** 0.62 to 0.73 s per photo for a batch of 500 mixed photos, exported while a scripted user kept moving a slider and going from photo to photo. All 497 sound files came out whole, with the right size and capture time. The three damaged ones were reported and stopped nothing.

## What works

- **Photos:** besides Bayer RAW, also JPEG, PNG, TIFF and linear DNG. An untouched JPEG looks exactly as it did, and every slider works on it.
- **Export** to JPEG, TIFF, PNG, AVIF, JPEG XL, HEIC and linear DNG, or as copies of the originals.
  - Size, sharpening for screen or paper, a watermark, name patterns, a limit on file size, and a choice of which details to include.
  - Several presets at once make several files of each photo. The queue can be paused.
  - The computer stays awake until exports, imports and merges are done.
- **Soft proofing** against any export colour space or ICC profile, with paper white, and marks on colours that will be lost.
- **HDR:** up to 4 stops above white on screens that can show it. It is saved as JPEG with a gain map or as 10-bit AVIF.
- **Editing in another app:** Cmd+E hands over a 16-bit TIFF, which joins the photo's stack. PhotoMagic notices when files change outside it.
- **Merging** exposures to HDR and photos to panoramas. The result is a linear DNG that stays fully editable.
- **Lightroom Classic catalogues** can be taken over: edits, crops, ratings, flags, labels, keywords, collections, stacks, virtual copies and snapshots. The catalogue is only read, never changed.
- **LibRaw** as a second decoder, left out unless asked for when building.

## Against the targets

Two full runs, one after the other.

| | Measured | Target |
|---|---|---|
| Export of a 24 MP JPEG in a batch, while editing | 0.62 to 0.73 s | 1 s |
| Slider while exporting, typical | 6.8 to 6.9 ms | 16 ms |
| Slider while exporting, slowest 5% | 15.5 to **18.0 ms** | 16 ms |
| Next photo while exporting, typical | 7 to 10 ms | |
| Memory while exporting and editing 24 MP photos | 1.40 to 1.47 GB | 1.5 GB for 45 MP |
| Memory in the library, with 50,000 photos | **0.40 GB** | 0.30 GB |

- **The batch** held 447 CR3, 33 JPEG, 8 TIFF, 6 PNG and 6 DNG files, three of them damaged. Most had a preset, a crop or a turn. In the second run, one in twelve was compared pixel by pixel with the photo drawn afresh. They were at most 1.9 of 255 apart on average, which is what JPEG costs.
- **Single frames** still took up to 0.2 s. There were 2 over 0.1 s in the first run and 19 in the second, out of more than 10,000 each.
- **On an overloaded machine,** with memory running out, earlier runs took 1 to 3.6 s a photo.
- **Merging** six 24 MP photos to a panorama takes about 8 s, and three exposures to HDR about 4 s.
- **A Lightroom catalogue** with 6,000 photos and 3,000 keywords is taken over in 1.4 s, plus thumbnails.
- **A 16-bit TIFF** of 24 MP, as other apps get it, takes 1.2 to 1.6 s.

## Known gaps

**Not tried**

- **Lightroom import has only seen a made-up catalogue.** The format is not documented and there was no real one here, so some details come from other people's descriptions.
- **Merges** were tried on made-up scenes and on ordinary series from the test photos. There were no bracketed exposures.
- **Real Windows and Linux machines,** and HDR screens on Windows. Those builds are only checked by the compiler.
- **LibRaw** was compared with the usual decoder on Canon CR3 files, where both give the same pixels. No file here needed it. The version it builds is 0.21.3, which does not read Nikon's High Efficiency files. That takes a newer one.

**Limits of the formats**

- **JPEG XL** is lossless only, as the encoders that can do more have licences that do not fit.
- **HEIC** can be written on a Mac only.
- **AVIF and JPEG XL** use Display P3 instead of Adobe RGB, ProPhoto RGB or a custom profile.
- **16-bit files** hold about 12 bits of real precision, as photos are drawn with 16-bit floats.
- **HDR** goes into JPEG and AVIF only. Clipping warnings and the histogram still stop at white.

**Left out**

- **From Lightroom:** healing, edit history, AI masks, the order inside collections, publishing services, corrected capture times, and some rules of smart collections. The import lists what it left behind.
- **Panorama files** do not name the lens, as its corrections are already applied.
- **A JPEG that was cut short** opens with the missing part grey, as in most apps, and is exported like that. RAW files that were cut short are refused.

## Photos that are not Bayer RAW

A photo is one of three kinds:

| Kind | Holds | Drawn by |
|---|---|---|
| Mosaic | One colour per pixel | Demosaicing |
| Light | Three colours, linear, in the camera's own space | The same steps, without demosaicing |
| Finished | A picture someone already developed, in Display P3 | The tone curve run backwards first |

Running the curve backwards is why an untouched JPEG looks as it did. Finished pictures start without sharpening, noise reduction and lens corrections. For measuring and smart previews, the other two kinds are turned into a mosaic, so the code for those serves all three.

## Exporting while someone edits

- **Order of steps:** the engine hands over the photo in tiles. Resizing, sharpening, watermark, colour profile and rounding follow on the processor. One photo is drawn while the one before it is compressed.
- **Short pieces:** the graphics chip does one thing after another, so a frame of the window waits for whatever is ahead of it. Background work comes in pieces of about 10 ms, and each waits for the one before.
- **No long locks:** wgpu, the graphics library, lets nobody else draw while it copies a photo, or while a thread waits for the chip. Photos are therefore copied into memory of their own first, and background threads ask again and again whether the chip is done.
- **Some of the processor is left free** for whoever keeps on editing.

## Merging

Photos are matched by their corners, then lined up with a homography. HDR merges leave out what moved between the exposures. A panorama is limited to 16,384 pixels a side, the largest picture an M1 can draw.

## Trying it

```sh
PHOTOMAGIC_TEST=batch PHOTOMAGIC_MORE=<folder of other photos> \
    target/release/photomagic --self-test <results> <folder of 450 photos or more>
```

`PHOTOMAGIC_COUNT` exports another number of photos. `merge` and `lightroom` instead of `batch` try those parts.
