# Phase 3 results: library

Measured 24 December 2026 on a MacBook with an M1 and 16 GB, using Canon EOS M50 Mark II CR3 files (24 MP). Made on the branch `phase-3`.

**The goal is met:** a catalog of 50,000 photos meets its targets for speed, and force-quitting during an import or while editing loses no committed work. Memory goes over its target after a long editing session.

## What works

- **Library:** grid, single photo, compare and survey, with a filmstrip in Develop. Edited photos show their edits.
- **Choosing:** stars, flags, colour labels, stacks and virtual copies, all by keyboard.
- **Finding:** search, filters, sorting, collections, smart collections and a quick collection.
- **Describing:** keywords inside keywords, titles, captions, creator and copyright, for many photos at once.
- **Quick Develop** for changing many photos from the grid.
- **Import:** copy, move or add, with folders by date, new names, a second copy, a preset, keywords and a collection. It leaves out photos you already have, and carries on after being cut short.
- **Safety:** undo for everything except deleting files, a backup a day, XMP files if you want them, and smart previews for editing and exporting while the originals are away.

## Against the targets

| | Target | Measured |
|---|---|---|
| Launch with 50,000 photos | under 1 s | 0.26 s to the first drawing and 0.31 s with all thumbnails, the median of 8. The slowest took 0.94 s |
| Scrolling 50,000 photos | 60 frames a second (16.7 ms), no blank cells | Usually 3 to 4 ms a frame, no blank cells. One frame of 17.5 ms, in one of several runs |
| Next photo | under 50 ms | Usually 5 to 11 ms in the library, 43 ms at worst. 7 to 44 ms in Develop |
| Memory in the library, 50,000 photos | under 300 MB | 236 to 245 MB. **After a long editing session, 286 to 343 MB** |
| Filter, search or sort 50,000 photos | | 6 to 48 ms |
| Rate all 50,000 at once, or undo it | | 60 to 75 ms |
| Look through a folder of 447 photos to import | | 0.3 s |

- The 50,000 photos were virtual copies of 164 and 447 real ones, with their thumbnails already made. A real library of that size has not been tried.
- **The Mac's screen was locked for the launch measurements,** and perhaps for others. All of them run until the graphics chip has finished drawing, and leave out the time the system takes to show the window.

## Force-quitting

| Test | Result |
|---|---|
| Copying 200 photos, killed 12 times on the way | All 200 arrived once, unchanged |
| Moving 200 photos, killed 4 times on the way | The same, and no photo was ever in neither place |
| Editing and rating without a pause, killed 6 times | Every change the app had reported as saved was there |

The catalog was undamaged each time. These tests kill the app. A power cut has not been tried.

## Edits from Phase 2

Tried on a copy of real Phase 2 data, which held two edits, with 40 more added in the same format. All 42 came across with their settings and snapshots, and the two real ones with their history. The old files are left as they were.

## Known gaps

- **Memory after editing,** as above. About 35 MB of the extra is graphics memory. Letting go of profiles did not help.
- **Smart previews are softer at 100%.** They keep each colour at 1920 pixels. Fitted to the window, their colours are within 0.5 out of 255 of the original.
- **Exports against the screen:** one strongly edited photo misses the limit set for `pm check` by a hair, 8.1 against 8.0. It was the same in Phase 2.
- `pm export` needs the original file. Only the app can export from a smart preview.
- Quick Develop has no white balance, and photos cannot be dragged onto collections.
- Input is simulated in the self-test. Menu clicks, folder dialogs and dropping files have not been tried by hand. Windows and Linux builds are only checked by the compiler, not run.

## How it works

**One catalog, held in memory.** `catalog.db` (SQLite) is the record on disk.
Everything the grid, filters and panels need is read once at launch, about
300 bytes a photo, so listing, sorting and searching never wait for the disk.
Every change is made in memory first and handed to a single writer thread, which
saves whatever is waiting in one transaction. If the disk is full it keeps the
changes and tries again.

**Files and photos are different things.** A *file* is a RAW on disk. A *photo*
is one version of it: the original or a virtual copy, with its own rating, flag,
keywords and edit. The grid shows photos.

**Opening a folder adds it in place.** There is no import step just to look at a
folder. It is checked again whenever it is shown or the window comes back to the
front, so new files appear and missing ones are marked. Import is for copying or
moving from a card, renaming, and applying things on the way in.

**Removing is reversible.** A removed photo is only marked, so undo brings it
back with its edit, and so does adding the same file again later.

**Undo for the library** keeps copies of the rows a change touched and swaps them
back. Cmd+Z takes back whichever happened last: a library change or an edit.

**Thumbnails** come from the camera's own picture until a photo is edited, then
from the engine. They live in `previews.db` in the system's cache folder, keyed
by the photo and a fingerprint of its settings, and can be deleted at any time.

**Smart previews** are a smaller RAW: the four colour planes at up to 1920 pixels
each, stored as JPEG after a square root curve. They go through the same pipeline
as the original. They are kept in the data folder and not with the caches, as
they cannot be made again while the originals are away.

**XMP sidecars** use Adobe's naming (`IMG_0001.xmp`). Only our own fields are
replaced; everything else in the file stays as it was, byte for byte. Files named
`IMG_0001.CR3.xmp`, as darktable writes them, are read but never changed.

**Backups** are made in the background with an integrity check, at most once a
day, and never of an empty catalog. A damaged catalog is set aside, along with
its log of the newest changes, and the newest good backup takes its place.

## Differences from the plan

- No full-text index in the database. Searching memory is faster at this size.
- No `volumes` table. Folders keep their full path, and "Find Missing Folder"
  gives a moved or renamed folder its new place.
