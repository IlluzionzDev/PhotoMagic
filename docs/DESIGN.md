# How PhotoMagic looks and works

The rules behind the interface, and how it was judged. Written on 26 December 2026 with the redesign on the branch `interface`. The values live in [`theme.slint`](../crates/pm-app/ui/theme.slint), the parts in [`controls.slint`](../crates/pm-app/ui/controls.slint) and the icons in [`icons.slint`](../crates/pm-app/ui/icons.slint).

## Principles

1. **The photo comes first.** Everything around it is a neutral grey, as a tint next to a photo changes how its colours look. Panels are quieter than the photo, and Tab hides them.
2. **One accent, with one meaning.** Amber marks the main button, what is chosen and what is going on. Nothing is amber for decoration. A dialog has one amber button at most.
3. **One photo or a thousand, the same action.** Every action works on whatever is selected, and says how many photos that is before you press it.
4. **Nothing blocks.** Work on many photos goes on in the background. It says how far it is, and can be paused and stopped.
5. **Everything can be taken back in one step,** however many photos and steps it was. That is why there are hardly any questions beforehand.
6. **Your hand wins.** What you change yourself while a bulk edit is running is never overwritten by it.
7. **Say what will happen.** "Save and run on 5 photos", not "OK". If a button cannot do anything, the reason is next to it.

## Where things are

| Place | What it is for |
|---|---|
| Top bar | Where you are, the search for everything, activity, import and export |
| Left | What you work on and with: Library, Presets, Actions, History |
| Middle | The photos. With several selected, a bar with the usual bulk actions floats over them |
| Right | The photo itself: histogram and exposure, then the sliders, or the tools for crop, healing and masks |
| Bottom bar | Name and place of the photo, its marks, and how it is shown |
| Activity (Cmd+J) | What is going on and what has ended, with pause, stop and undo |

## Working on many photos

Four ways that lead to the same actions, from the least to the most prepared:

- **The bar** over the grid has the most common ones: auto tone, denoise, match light, paste, preset, workflow and export.
- **The Actions panel** has all of them, and the workflows below.
- **The search** (Cmd+Shift+P) finds every action, preset and workflow by a part of its name. Each also has a shortcut.
- **A workflow** does several in a row, with one key (Cmd+1 to 5), or by itself after an import.

What needs no look at the photo, such as pasting or marking, happens at once. What does, such as auto tone, runs three photos at a time. What needs a trained model runs one photo at a time, and always lets the photo on screen go first.

## Values

| | |
|---|---|
| Text | 11, 12 and 14 px. Weight and grey make the difference, rather than size |
| Heights | Top bar 44, bottom bar 34, sections 34, buttons 24 to 28 |
| Panels | 236 on the left, 300 on the right |
| Corners | 6 for buttons and fields, 10 for what floats |
| Shadow | Only under what floats |
| Icons | 20 × 20, drawn with lines of 1.35. All are our own |
| Movement | 110 ms, and only as an answer to the pointer. Nothing moves by itself |

A test measures the contrast of every kind of text in both themes. It is at least 4.5 to 1, and 4 to 1 for the second line of something that is chosen.

## Scores

The self-test takes a picture of every screen and dialog, 37 in all:

```sh
PHOTOMAGIC_TEST=looks target/release/photomagic --self-test <results> <folder of photos>
```

Those were looked at one by one, before the redesign and after each round. The scores are the judgement of whoever made it, out of 10, so take them as a list of what to look at rather than as proof. Nobody else has tried it yet.

| | Before | Round 1 | Now | What made the difference |
|---|---:|---:|---:|---|
| The photo comes first | 7 | 8 | 9 | Selected photos were bright grey slabs. Now they have a thin ring, and a fitted photo has a margin |
| Clear what matters most | 4 | 8 | 9 | One main button, one accent, headings and quiet text |
| The same everywhere | 5 | 8 | 9 | One set of buttons, fields, menus and dialogs |
| Easy to read | 7 | 8 | 9 | Measured contrast. Exposure details on every screen |
| Easy to find | 5 | 8 | 9 | Icons with names, search in the top bar, shortcuts shown as they are on the keyboard |
| Many photos at once | 3 | 9 | 9 | The bar, the Actions panel, noise by ISO, matching light |
| Workflows | 0 | 8 | 9 | New. In round 1, "First look" had a step that changed nothing |
| Knowing what goes on | 4 | 9 | 9 | The activity list, instead of one line of text |
| Working quickly by hand | 7 | 7 | 9 | Holding a number key changes a slider without looking for it |
| Empty, wrong or impossible | 5 | 7 | 8 | Says why, and what to do about it |
| **Of 100** | **47** | **80** | **89** | |

## What could still be better

- **Presets** are a list of names. Resting on one shows it on the photo, and Browse shows all as pictures, but the list itself has none.
- **Workflows** cannot take a mask or slider values of their own. Save those as a preset and use that as a step.
- **Quick develop** moves sliders by steps, and does not say where they are, as that differs from photo to photo.
- **Trackpads** glide on for a moment after scrolling, so holding a number key is more exact with a mouse wheel or by dragging.
- **Windows and Linux** use the same interface, but nobody has looked at it there.
