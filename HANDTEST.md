# Hand test on the Yoga

What the unit tests and the headless GUI tests cannot judge: pen feel and
touch targets. Run `cargo run --features gui` (use `SNOTES_ROOT=/some/folder`
to try it on a copy of your notes).

## Navigator

1. Start the app. Old pages from `Inbox/Lectures` and `Inbox/Exercises` appear
   under a notebook called Inbox. Nothing moved on disk.
2. `+ Notebook`: type a name, press OK or Enter. It appears last, with a General
   section.
3. Notebook ⋯ then New section; section ⋯ then Rename. Folders keep their names.
4. `+ New page` then Import PDF: the page appears in the selected section, titled
   after the file, and opens.
5. `+ New page` then Blank exercise page: same, as a free page.
6. Page ⋯ then Rename, while that page is open. The list updates; write
   something and wait for "saved": the title stays.
7. Page ⋯ then Move to… another section, while open. It reopens there.
8. Page ⋯ then Delete, while open. The canvas empties, a toast offers Undo.
   Press Undo: the page is back in the list. Delete it again and use Trash then
   Restore.
9. Drag the ≡ handle of a page, section and notebook onto a neighbour. The order
   changes and survives a restart.
10. ☰ or Ctrl+B hides and shows the sidebar. Restart: the page that was open
    reopens, and the sidebar is as you left it.
11. Are the ⋯ and ≡ targets easy to hit with the pen? Anything too small?

## Pages

12. Import a lecture PDF: slides are large, rows are slide plus margin.
13. Write in the margin down into the bottom of a row. The row grows without
    anything jumping under the pen; ink reaching past the line stays with its slide.
14. Undo and redo around a growth. Move to the next row: empty extra space above
    collapses.
15. On an exercise page: Ctrl+V pastes at the pen, the image is outlined, drag to
    move it with the Image tool, Delete removes it, Undo brings back each step.
16. Export PDF for both kinds and open the files.
17. Close and reopen: ink, row heights and images are as left.

## Look and layout (style.css)

- [ ] One toolbar: sidebar, tools, colours, width, undo, redo, fit, status and the File menu fit at 1200 px without scrolling.
- [ ] Tap every top-row and tool button with the pen and with a finger; none is hard to hit.
- [ ] File menu (☰): Zoom in and out, Import PDF, New exercise page, Paste image, Open page folder, Export PDF all work.
- [ ] Sidebar: notebook names are readable, each notebook has its own stripe colour, selected section and page share one tint.
- [ ] The ⋯ and ≡ controls are visible but quiet, and still work by touch.
