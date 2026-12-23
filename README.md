# freezeshot

[![CI](https://github.com/nikarh/freezeshot/actions/workflows/ci.yml/badge.svg)](https://github.com/nikarh/freezeshot/actions/workflows/ci.yml)

Screenshots of a frozen screen on Wayland, for sway and other wlroots compositors.

- The screens freeze as the key is pressed, with tooltips and open menus on them.
- **A click takes the whole screen, a drag a region**, in the screen's own pixels at any scale. While dragging, Space
  moves the region and Shift keeps it square. Escape cancels.
- There is only ever one: more keys, or one that is held, do nothing until it is done.

## Installation

```sh
cargo install --locked --git https://github.com/nikarh/freezeshot
```

`freezeshot copy` needs [wl-clipboard](https://github.com/bugaevc/wl-clipboard), and the size next to the selection is
written in the font that [fontconfig](https://www.freedesktop.org/wiki/Software/fontconfig/) finds.

## Usage

In sway's config:

```
exec freezeshot serve ~/Screenshots
bindsym --no-repeat Print exec freezeshot copy
bindsym --no-repeat Control+Print exec freezeshot save ~/Screenshots
```

`copy` puts the picture on the clipboard, `save` into a folder, named by the time, as `2026-12-23_18-59-34.png`.

`serve` is optional: without it `copy` and `save` do the same by themselves, some 20 ms later. It keeps the memory for
the frames ready, 33 MB for a 4K screen, and makes it anew when the screens change. It only saves to the folder it was
started with: another one makes `save` do the work itself.

## Why it is fast

The usual chain is [wayfreeze](https://github.com/Jappie3/wayfreeze) to freeze the screen,
[slurp](https://github.com/emersion/slurp) to select and [grim](https://gitlab.freedesktop.org/emersion/grim) to take
the picture, one after the other. From the key to the overlay handed to sway, with two 4K screens and a laptop's in a
headless sway:

| | |
|---|---|
| wayfreeze, then slurp | about 90 ms |
| freezeshot | 33 ms |
| freezeshot with `serve` | 6-9 ms |

The compositor shows it with the screen's next refresh.

- Everything is asked of the compositor at once, not one step after the other.
- The frame stays with the GPU: it is captured into a dmabuf and shown from it. Copying it to the CPU and back took sway
  15 ms for each 4K screen. The dmabuf is plain memory made into one by `/dev/udmabuf`, as loading Mesa to get one takes
  longer than the capture. Where the GPU doesn't take it, it goes through shared memory.
- The kernel clears new memory (8 ms) and the GPU maps it when it first writes there (5 ms a screen). `serve` has that
  done before.
- The film and the outline are single pixels that the compositor scales, so dragging redraws nothing.
- The picture is cut out of the frame that was shown, there is no second capture.

## What it is built on

The protocols `ext-image-copy-capture-v1`, `wlr-layer-shell-v1`, `wp-single-pixel-buffer-v1`, `wp-viewporter`,
`wp-cursor-shape-v1`, and `wp-alpha-modifier-v1` where there is one; the crates
[wayland-rs](https://github.com/Smithay/wayland-rs), [rustix](https://github.com/bytecodealliance/rustix),
[png](https://github.com/image-rs/image-png), [swash](https://github.com/dfrg/swash) and
[jiff](https://github.com/BurntSushi/jiff).

## Tests

`cargo test`, and `mise run e2e`: `tests/e2e/run.py` in an Arch container (podman or docker). Each case has a headless
sway of its own with one or two screens at fractional scales, and a mouse and a keyboard. It presses the key, clicks or
drags, and compares every pixel of the picture with what was on the screen. The cases also cover a held key, many
presses, turned and mirrored screens, a change of mode, the clipboard, and that Escape leaves the windows behind alone.

## License

MIT or Apache-2.0, at your option.
