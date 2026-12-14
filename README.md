# SnoteS

A Linux handwriting notes app: OneNote-style notebooks and lecture-PDF annotation with a writing margin beside each slide, with handwriting-to-text and chat to come. Built in Rust on Rnote's ink engine. Aimed at Wayland (Hyprland) on Arch with a pen.

Licence: GPL-3.0-or-later. Plan and decisions: `docs/PLAN.md`.

## Run from source

```
cargo run --features gui
```

Needs GTK 4 (4.18 or newer), libadwaita, poppler-glib and alsa-lib. `snotes lecture.pdf` imports a PDF into the selected section.

## Install

Package for Arch (builds this checkout, installs with pacman):

```
cd packaging && makepkg -si
```

Or for your user only, without a package or sudo:

```
packaging/install-user.sh      # to ~/.local
packaging/uninstall-user.sh
```

The library lives in `$SNOTES_ROOT` or `~/Documents/SnoteS`.

## Handwriting to text (optional)

Turn on "Transcribe handwriting" in the main menu and set `OPENROUTER_API_KEY`. Each page then gets a `transcript.md` next to its ink, written in the background; only changed rows are sent again. Choose the model with `SNOTES_TRANSCRIBE_MODEL`. `snotes transcribe-page <page folder>` does the same for one page from the shell. The sidebar search finds words in slides and in transcribed handwriting.
