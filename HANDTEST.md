# Hand test on the Yoga

What the unit tests and the headless GUI tests cannot judge: pen feel and
touch targets. Run `cargo run --features gui` (use `SNOTES_ROOT=/some/folder`
to try it on a copy of your notes).

## Navigator

1. Start the app. Old pages from `Inbox/Lectures` and `Inbox/Exercises` appear
   under a notebook called Inbox. Nothing moved on disk.
2. Open the notebook switcher at the top of the sidebar, choose New notebook…,
   type a name, press OK or Enter. It appears last in the list, with a General
   section, and becomes the current notebook.
3. In the switcher menu: Rename…, Change colour…, and drag a notebook up or
   down the list. Folders keep their names; the order survives a restart.
4. Section row: right-click, long-press or ⋯, then Rename. Use "+ New section"
   at the end of the list.
5. the + on a section header, then Import PDF: the page appears in that
   section, titled after the file, and opens.
6. the section + then Blank exercise page: same, as a free page.
7. Page menu, then Rename, while that page is open. The list updates; write
   something and wait for "Saved": the title stays.
8. Page menu, then Move to… another section, while open. It reopens there.
9. Page menu, then Delete, while open. The canvas empties, a toast offers Undo.
   Press Undo: the page is back in the list. Delete it again and use Trash at
   the foot of the sidebar, then Restore.
10. Drag a page row within its section, then onto another section. Drag a
    section among sections. The order changes and survives a restart.
11. Ctrl+B and the header button hide and show the sidebar. Restart: the page
    that was open reopens, folded sections stay folded, and the sidebar is as
    you left it.
12. Is the ⋯ target easy to hit with the pen? Is long-press easy to trigger?

## Pages

13. Import a lecture PDF: slides are large, rows are slide plus margin.
14. Write in the margin down into the bottom of a row. The row grows without
    anything jumping under the pen; ink reaching past the line stays with its slide.
15. Undo and redo around a growth. Move to the next row: empty extra space above
    collapses.
16. On an exercise page: Ctrl+V pastes at the pen, the image is outlined, drag to
    move it with the Image tool, Delete removes it, Undo brings back each step.
17. Export PDF for both kinds and open the files.
18. Close and reopen: ink, row heights and images are as left.
18a. Row grip (the small bar at the right end of each row's line): drag it
    down with the pen, then with the mouse. A blue line follows; on release
    the rows below move once. Drag it up past your ink: it stops above the
    ink. Undo puts the row back in one step. Write in the next row: the
    dragged-open space stays. Check the grip doesn't catch strokes you meant
    to write near the right edge, and whether it's easy to hit with the pen.

## Look and layout (new UI)

- [ ] At 1200 px with the sidebar open, check the navigation bar and the full pen palette. Drag the dotted handle across the page with the pen, then resize the window and open Ask notes. Check the palette stays reachable. The active tool, colour and width should stay selected.
- [ ] Restart after moving the palette. Check it returns to the same spot. Double-click its grip, then resize the window. On wide canvases it should sit at the upper right and on smaller ones above the zoom controls.
- [ ] Open three pages. Check the tab tooltips show the notebook and section. Middle-click an inactive tab to close it, then close the active tab and reopen its page to check the last stroke was saved.
- [ ] Narrow window (about 600 px): the colour dots fold into one button, the sidebar becomes an overlay, nothing scrolls sideways.
- [ ] Every tool (pen, highlighter, eraser, lasso, image) and the shapes popover (line, arrow, rectangle, ellipse, axes, axes (one quadrant), 3D axes, grid): tap and use each with the pen and with a finger. None is hard to hit; the shapes icon shows the last shape picked.
- [ ] Tap the width number and choose 1.5, 3, 5 and 10 in turn. Check the popover closes on tap, the size updates, and the pen colour stays the same.
- [ ] Row ⋯ menus and the section + menu stay open until you choose something or click away; they do not close by themselves.
- [ ] Long-press a row with the pen, then with a finger: the row menu opens.
- [ ] Drag a row to reorder it. Drag a page onto another section: it moves there.
- [ ] The three dialogs (Rename, Move to…, notebook Change colour…) look right and are readable in light and in dark.
- [ ] Dark mode: paper is dark, the chip, zoom pill and sidebar are readable. White is the selected colour at start. White ink on paper is visible; switch to black by hand over a white slide.
- [ ] Open both dark-mode exports in a PDF viewer. "Export PDF (white paper)…": white ink on paper is black, ink over a slide is unchanged, coloured ink is unchanged. "Export PDF (as shown)…": dark paper, ink as written. In the light scheme there is one "Export PDF…".
- [ ] The highlighter is see-through: text under it stays readable.
- [ ] Scroll a deck with two fingers on the trackpad. Check that small motions move the page smoothly and that the mouse wheel still scrolls normally.
- [ ] With touch drawing off, drag the row grip with a finger. Lift to resize, then undo once. Drag away from the grip to pan and pinch to zoom.
- [ ] Drag the sidebar edge and restart to check the saved width. Double-click the edge to reset it.
- [ ] Mouse: left-drag pans the page. The pen draws. Pinch zoom still works.
- [ ] Main menu "Draw with mouse and touch" on: the mouse draws, one finger draws, pinch still zooms. Off: the mouse and one finger pan. The switch survives a restart.
- [ ] Image tool never draws: the pen does nothing outside an image, the mouse pans, images still select and move.
- [ ] Zoom pill (bottom-right): out, fit and in work; strokes started right next to it are not swallowed.
- [ ] Status chip (bottom-left) shows Saved and similar, and does not cover the writing area.
- [ ] Appearance (System, Light, Dark) in the main menu changes the look at once and survives a restart.
- [ ] Graph shapes: draw each of arrow, axes, one-quadrant axes, 3D axes with one pen drag, and the grid with one drag: the box you drag out fills with square cells about 25 units wide, and the grid's outer edge is your box (the live preview is a plain rectangle). Each looks right, and you can then sketch a curve on the axes by hand. Undo removes a whole shape at once, and for the grid it leaves no rectangle behind.
- [ ] Close and reopen the page: all the graph shapes are still there, the arrow keeps its head.
- [ ] Export the page to PDF: the graph shapes appear, arrowheads included.
- [ ] Export is portrait A4. A page with only slides fits them to the paper width. Write something far to the right of a slide (or paste a wide image): the whole export zooms out so it reaches the right edge with a small margin, on every page, and nothing is cut off.
- [ ] Second pen button: hold it and drag around some ink (the eraser button still erases). The ink is selected, nothing is drawn, and the toolbar's highlighted tool does not change. Drag the selection with the plain pen tip; tap outside it to let go, then the pen writes again. If nothing happens, start with `SNOTES_LOG_PEN=1` and send what it prints for the button (lines with `button=` and `modifiers=`).
- [ ] Exercise page: the "Paste an image" hint is gone after the first stroke or image, and is back when the page is empty again (undo everything).

## Pen presets, custom colour, squared paper

- [ ] Tap each of the four presets (three pens, yellow highlighter): the tool pill, the colour dots and the width number all change to match, and the preset is marked. Write a stroke with each.
- [ ] After a preset, change the colour, the width or the tool by hand: the preset mark goes away. Pick the same tool again: it stays.
- [ ] Long press a preset with the pen, then with a finger (and right-click with the mouse): a small menu opens. "Save current pen here" stores the current pen (change colour and width first); "Reset" restores the default. The tap that ends the long press must not also select the preset.
- [ ] Quit and restart: the saved presets and the custom colour are still there. Switch between light and dark: the default pens (no saved colour) flip between black and white.
- [ ] Custom colour: tap the rainbow swatch, pick a colour; it becomes the pen colour and fills the swatch. Tap it again: same colour. Long press it: the dialog reopens. Do all of this in the wide palette and in the folded form (canvas narrower than 910 px: one button opens presets above the dots).
- [ ] Is the unfolded palette clipped anywhere at canvas widths from 910 to 1400 px with the sidebar open?
- [ ] Menu, Paper, Squared: both page kinds show thin squares in light and in dark. They are quiet enough to write over, stay put while you pan and zoom, are not left of the page edge, and are covered by slides and pasted images. Zoom far out: lines thin out instead of turning into grey. Plain turns them off; the choice survives a restart.
- [ ] Export a squared page to PDF: no squares in the file (view setting only).


## Selection

- [ ] Lasso tool: draw a freehand loop around some ink. The ink is selected (frame with resize and rotate nodes) and a small bar appears above it. Same with the pen's second button held, from any tool, which keeps the toolbar's tool.
- [ ] Drag the selection with the pen tip, resize it by a corner and rotate it by the round node. The bar disappears while the pen is down and comes back at pen-up, on the new place. Tap outside: the selection and the bar go away and the pen writes again.
- [ ] The bar does not swallow strokes: write right beside it and under it. Near the top of the page it sits below the selection instead; a selection that fills the screen puts it over the top edge.
- [ ] Bar buttons, each at least finger sized with a tooltip: Colour (six presets, plus the custom colour if set; a highlighter stays see-through), Thinner and Thicker (each press scales by 0.8 and 1.25), Duplicate, Copy, Cut, Delete.
- [ ] A width or colour change takes two undos (known limit): one brings back the old strokes, the next removes the new ones. Check the page is right after each.
- [ ] Duplicate a highlighter stroke: the copy is translucent but sits in the pen layer (over text, not under).
- [ ] Copy on one page, open another page, Ctrl+V: the ink lands at the pen or cursor and is selected with the bar on it. Menu "Paste" lands it near where it was copied. Copy from a lecture page and paste on an exercise page and back.
- [ ] Lecture page: paste or duplicate ink so it ends in the bottom 50 units of a row: the row grows like after a normal stroke, and the page autosaves ("Saved").
- [ ] If the Rnote app is installed: copy strokes in Rnote, paste in SnoteS; and the other way round.
- [ ] Ctrl+C, Ctrl+X, Ctrl+V, Ctrl+D and Delete (or BackSpace) with ink selected. With the sidebar search box focused, Ctrl+C, Ctrl+V and BackSpace edit the text and leave the page alone.
- [ ] With a pasted image selected (Image tool) and no ink selection, Delete still removes the image. Ctrl+V with an image on the clipboard still pastes it on exercise pages.
- [ ] Undo and redo after each action bring the selection and the ink back in step. Escape releases the selection and the toolbar's tool draws again at once (with the Lasso tool, the lasso stays).
- [ ] With ink selected, resize the window (or tile it): the bar stays above the selection and inside the canvas.

## Ink polish

Settings are in the main menu under Pen; each survives a restart and is per machine.

- [ ] Fresh state (or an old `state.json`): Pen pressure is Normal, Smooth strokes is on, Eraser is Whole strokes, Second pen button is Select. Writing feels exactly as before.
- [ ] Pen pressure: write the same word with a light and a firm hand under Light touch, Normal and Firm touch. Light touch gives thick lines with little pressure, Firm touch needs a hard press for a thick line. Which one suits the Yoga's pen?
- [ ] Close and reopen a page written with Light touch and with Firm touch, and export it to PDF: the strokes look the same as when written (the curve is stored in the points).
- [ ] Mouse and finger drawing ("Draw with mouse and touch" on) ignore the pressure setting: the same width under Light touch, Normal and Firm touch.
- [ ] Smooth strokes off: fast handwriting and small letters (e.g. "e", "s", digits) look rawer and follow the pen more closely, with no lag at the stroke's end. On: as before. Which is better on the Yoga? Reopen the page: both kinds look as written.
- [ ] Eraser, Partial: rub across the middle of a long stroke with the eraser end, and with the Eraser tool. Only the part under the eraser goes; both ends stay. Undo brings the whole stroke back in one step; redo erases again.
- [ ] Partial eraser on a deck page: erase part of a stroke near the bottom of a row, then write in the row's 50-unit band: the row still grows. Move to another row: empty space still collapses. "Saved" appears after the erase.
- [ ] Partial eraser across shapes (line, rectangle, axes, grid lines): shapes are removed whole (rnote only splits pen strokes).
- [ ] Partial eraser on an exercise page with pasted images: erase over and next to an image. The image stays, does not move; undo and redo still bring back image moves and pastes in the right order.
- [ ] Partial eraser hard against the left page edge, zoomed far out, with rows above and below: row heights do not change; close and reopen, the rows are as before.
- [ ] Erase part of a stroke that crosses a row's bottom line, then grow a row above it: note whether the lower piece moves with the row below (a split piece belongs to the row its first point is in).
- [ ] Whole strokes: as before, one touch removes the whole stroke.
- [ ] Second pen button, Select: as before (lasso). Erase: hold the button and touch ink; it erases with the current eraser mode, the toolbar's tool does not change, and the pen writes again when the button is released. Nothing: the pen writes with the button held. The eraser end erases in all three.
- [ ] Fast-stroke check: start with `SNOTES_LOG_PEN=1 cargo run --features gui`, write fast scribbles and long fast lines. After each stroke a line `stroke points=… duration_ms=… max_gap_ms=… max_step_px=…` appears. Note typical values; a `max_gap_ms` well above ~10 ms or a `max_step_px` much larger than the rest on a fast stroke means dropped points. Send a few lines.

## Transcription

Needs a real key: `export OPENROUTER_API_KEY=…` before starting SnoteS (put a spending limit on the key). The model is `google/gemini-2.5-flash` unless `SNOTES_TRANSCRIBE_MODEL` names another.

- [ ] Fresh state (or an old `state.json`): main menu "Transcribe handwriting" is off, and no `transcript.md` appears anywhere however much you write.
- [ ] Start without the key, switch it on: one toast says the key is missing. Switch off and on again: no second toast. Restart with the switch on and no key: the toast shows once at start.
- [ ] With the key and the switch on: write on two slides of a lecture page, then rest the pen. About 15 s after "Saved", the status chip shows "Transcribing…" briefly, then "Saved". `transcript.md` in the page folder has a `## Slide n` section per row with ink, in the right order. Is the text right (Norwegian, maths as `$…$`, `[illegible]`)?
- [ ] Keep writing within 15 s of each save: nothing is sent until you stop. Write again while "Transcribing…" shows: one more run follows, not several.
- [ ] Edit one row only: on the next run only that row is sent (check with `snotes transcribe-page <page folder>`, which prints "unchanged, kept" or "transcribed" per block), the others keep their text. Grow a row above it (it moves down): the moved rows are not sent again.
- [ ] Exercise page: write three groups with a clear gap (two or three lines of empty space) between them: three `## Block n` sections. Write between two groups to close the gap: they become one block.
- [ ] Ink written in white on dark paper is transcribed too (it is rendered dark on white).
- [ ] Switch to another page within 15 s of writing: the page you left is transcribed right away.
- [ ] Wi-Fi off, edit a row, rest the pen: no error appears in the window (a line on stderr only), the old text of that row stays in `transcript.md`, nothing like an error message is in the file. Wi-Fi on, edit anything on the page: the row is sent again.
- [ ] `transcript.md` reads well in a Markdown viewer (Obsidian): title, headings, text; the `snotes-block` comments are hidden.
- [ ] Phase 0 test: run `snotes transcribe-page` on 10 real pages with two or three models (`SNOTES_TRANSCRIBE_MODEL=…`; delete `transcript.md` between models, or every block is "unchanged, kept"). Note misreadings.
- [ ] Syncthing: `transcript.md` syncs like the page; if both machines transcribe the same page, a `.sync-conflict` copy may appear (known gap).

## Search in slides and handwriting

- [ ] Type a word from a slide into the sidebar search: under the title hits, "N places in slides and handwriting" lists the page, "Slide N · slide text" and a snippet. Tap it: the page opens scrolled to that slide.
- [ ] With transcription on and a transcribed page: search a handwritten word. The hit says "handwriting"; tapping it opens the page there and marks the ink with a yellow box for a moment.
- [ ] Search Norwegian words with æ, ø, å, and in upper case: they are found.
- [ ] The first search after a start on a big library: "Searching slides and handwriting…" shows briefly, the window does not freeze. Later searches are quick (slide text is cached in `.cache/slides`).
