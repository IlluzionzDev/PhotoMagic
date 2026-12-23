# Phase 3: library

Started 24 December 2026 on the branch `phase-3`. **In progress.**

**Done when:** a 50,000-photo catalog meets its targets, and force-quitting
during import or editing loses no committed work.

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
as the original.

**XMP sidecars** use Adobe's naming (`IMG_0001.xmp`). Only our own fields are
replaced; everything else in the file stays as it was, byte for byte. Files named
`IMG_0001.CR3.xmp`, as darktable writes them, are read but never changed.

**Backups** are made in the background with an integrity check, at most once a
day and only after changes. A damaged catalog is set aside and the newest good
backup takes its place.

## Differences from the plan

- No full-text index in the database. Searching memory is faster at this size.
- No `volumes` table. Folders keep their full path, and "Find Missing Folder"
  gives a moved or renamed folder its new place.

## To do

- [ ] Catalog: database, library in memory, writer, undo, backups
- [ ] Filters, sorting, smart collections
- [ ] Adding folders, import, XMP, carrying over Phase 2 edits
- [ ] Preview cache, edited thumbnails, filmstrip, smart previews
- [ ] App: views, culling, panels, filter bar, import screen, dialogs
- [ ] Tests: 50,000 photos, force-quitting, self-test
- [ ] Results, README, plan
