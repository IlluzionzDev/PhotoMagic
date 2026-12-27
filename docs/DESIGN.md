# How PhotoMagic looks and works

The rules behind the interface, and how it was judged. The values live in [`theme.slint`](../crates/pm-app/ui/theme.slint), the parts in [`controls.slint`](../crates/pm-app/ui/controls.slint) and the icons in [`icons.slint`](../crates/pm-app/ui/icons.slint).

## Principles

1. **The photo comes first.** Everything around it is a neutral grey, as a tint next to a photo changes how its colours look. Panels are quieter than the photo, and Tab hides them.
2. **One accent, with one meaning.** Amber marks the main button, what is chosen and what is going on. Nothing is amber for decoration. A dialog has one amber button at most, and while something else has to be finished first, such as a crop, Export is grey.
3. **One photo or a thousand, the same action.** Every action works on whatever is selected, and says how many photos that is before you press it.
4. **Nothing blocks.** Work on many photos goes on in the background. It says how far it is, and can be paused and stopped.
5. **Everything can be taken back in one step,** however many photos and steps it was. That is why there are hardly any questions beforehand.
6. **Your hand wins.** What you change yourself while a bulk edit is running is never overwritten by it.
7. **Say what will happen.** "Save and run on 5 photos", not "OK". If a button cannot do anything, the reason is next to it.

## Where things are

| Place | What it is for |
|---|---|
| Top bar | Where you are, the search for everything, activity, undo, import and export |
| Left | What you work on and with: Library, Presets, Actions, History |
| Middle | The photos. With several selected, a bar with the usual bulk actions floats over them, unless the Actions panel is open and has them all |
| Right | The photo itself: histogram and exposure, then quick steps and notes in the library, or sliders, crop, healing and masks in Develop |
| Bottom bar | Name and place of the photo, its marks, and how it is shown |
| Activity (Cmd+J) | What is going on and what has ended, with pause, stop, undo and whatever can still be done about it |

## Working on many photos

Four ways that lead to the same actions, from the least to the most prepared:

- **The bar** over the grid has the most common ones: auto tone, denoise, match light, paste, preset, workflow and export. In a small window some of them move into its More menu.
- **The Actions panel** has all of them, and the workflows below.
- **The search** (Cmd+Shift+P) finds every action, preset and workflow by a part of its name. Each also has a shortcut.
- **A workflow** does several in a row, with one key (Cmd+1 to 5), or by itself after an import.

What needs no look at the photo, such as pasting or marking, happens at once. What does, such as auto tone, runs three photos at a time. What needs a trained model runs one photo at a time, and always lets the photo on screen go first.

### Rejected photos

- Whatever takes time for each photo leaves them out, and so do settings that go to several photos. If only rejected photos are selected, they are meant.
- Stars, labels, keywords and collections go to all of them.
- A photo that is rejected while a job is running is passed over, and comes back into it if the flag is taken away in time.
- The wording is always the same: "12 photos, 3 rejected left out". A number on a button is that of the photos that really change.

### When something stops

- A job that was stopped, or cut short by quitting, offers to do the rest or to take back what it did. Doing the rest is still the same step for Undo, unless the photos were changed in the meantime.
- What went wrong is listed by photo, with the reason, and can be tried again or selected.
- What needs a model that is not there yet waits for the download, and is offered again once it has arrived.
- If there is no room to keep all denoised photos, the window says how many fit before you start.

## Parts

There is one of each, so that whatever looks the same also works the same:

- **Buttons.** Amber for the one that does what the window is for. A quiet fill for those that stand alone. Only text or an icon for those in a row, with a fill under the pointer.
- **Menus.** One kind for everything, with the shortcut at the right. Long ones have headings.
- **Hints.** The name, the shortcut, and what it is good for, shortly after resting on something. Whatever is only an icon has one.
- **What cannot be used now.** Half of its fill and faint text, and its hint says why if that is not plain.
- **Lists.** A thin bar at the right shows where you are, and the end that hides something fades out.
- **Dialogs.** The title says what it is for, the line below what it is about to change. Escape closes it, Return presses the amber button, and Tab reaches everything.
- **Notes.** One line at the bottom, with a button when there is something to do about it. A short note has no full stop.

## Values

| | |
|---|---|
| Text | 11 px for what is secondary, 12 for everything else, 15 for titles and 18 for what a whole screen has to say |
| Panels | 248 on the left, 300 on the right. In windows below 1100 px 224 and 268, and below 1000 the left one hides |
| Edges | Everything in a panel starts 12 px from its edge. Rows light up to 6 px from it |
| Heights | Buttons and rows 24 to 28 |
| Corners | 4 inside of something else, 6 for buttons and fields, 10 for what floats |
| Shadow | Only under what floats |
| Icons | 20 × 20, drawn with lines of 1.35. All are our own |
| Movement | 90 to 110 ms, and only as an answer to the pointer. In the survey, the finished photo takes 160 ms to replace the picture that the camera made. Nothing else moves by itself |

A test measures the contrast of every kind of text in both themes. It is at least 4.5 to 1, and 4 to 1 for the second line of something that is chosen.

## How it was judged

The self-test takes pictures of every screen and dialog, and of what is seldom seen: open menus, empty lists, small windows, the light theme. That is about a hundred in all:

```sh
PHOTOMAGIC_TEST=looks target/release/photomagic --self-test <results> <folder of photos>
PHOTOMAGIC_TEST=states target/release/photomagic --self-test <results> <folder of photos>
```

After each round, two AI reviewers went through them and through the code. One looked at the design, the other followed what happens to a thousand photos, step by step. Neither had built any of it, and each round began with whether the last findings were really solved. The scores are out of 10. Nobody but its owner has worked with it yet, so take them as a list of what to look at rather than as proof.

| Round | Looks | Consistency | Newcomers | Speed | Many photos | Trust |
|---|---|---|---|---|---|---|
| First with these reviewers | 7 | 6 | 7 | 7 | 6 | 5 |
| After the bulk tools were reworked | 8 | 7 | 7 | 7 | 8 | 7 |
| Two new reviewers, same state | 7.5 | 7 | 6 | 7 | 7 | 6 |
| After stopped work could go on | 8 | 7.5 | 7.5 | 7 | 7 | 7 |
| After undo said what it takes back | 8 | 8 | 7.5 | 6.5 | 7 | 7 |
| After names, files and hints | 8.5 | 8.5 | 8 | 7.5 | 7.5 | 7 |
| After files could be brought up to date | 9 | 8.5 | 8.5 | 8.5 | 8.5 | 8.5 |

They go down as well as up: when a reviewer finds an old fault, the score drops although nothing got worse. The last one for trust depended on one more fault being fixed. That is done and has a test, but nobody has scored it again.

## What could still be better

- **Things that other photo editors have:** flipping a photo, captions that fill in the date or place, RAW and JPEG shown as one photo, a jump to the face at 100 %, renaming many files at once, shifting the capture time, and the place where a photo was taken, read from its XMP file.
- **The smart actions have no strength.** They do the same to every photo, and what is too much has to be turned down by hand.
- **A workflow step that changes something by an amount adds up** if it runs twice, such as "a little warmer". Nothing warns of it.
- **The steps of a workflow** are moved with arrows, not by dragging.
- **Undo for many photos at once** only reaches back to when the app was started. The history of each photo is kept for good.
- **Exports that have begun** still make the files of photos that are rejected in the meantime.
- **The grid** shows the camera's own picture of photos that have not been edited, so they look a little different once they are opened.
