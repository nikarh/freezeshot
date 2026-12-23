# freezeshot

[![CI](https://github.com/nikarh/freezeshot/actions/workflows/ci.yml/badge.svg)](https://github.com/nikarh/freezeshot/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/nikarh/freezeshot)](https://github.com/nikarh/freezeshot/releases/latest)

[wayfreeze](https://github.com/Jappie3/wayfreeze), [slurp](https://github.com/emersion/slurp) and
[grim](https://gitlab.freedesktop.org/emersion/grim) in a single binary, with as little latency as possible: the screen
is frozen and ready to select on **32 ms after the key instead of 255**, and the picture is saved **16 ms after letting go
instead of 328** ([measured](#how-fast-it-is) with three screens). For sway, Hyprland, COSMIC and
[others](#compositors).

<p align="center"><img src="docs/media/region.webp" alt="Print freezes the screen with an open menu on it, a drag takes the region around the menu, and a click takes the whole screen" width="800"></p>

- The screens freeze as the key is pressed, with tooltips and open menus on them.
- **A click takes the whole screen, a drag a region**, in the screen's own pixels at any scale. While dragging, Space
  moves the region and Shift keeps it square. Escape cancels.
- **Sticky edges** between screens: the mouse stays on its screen until it is pushed on for a bit, so a region is easy to
  begin at the very edge ([configurable](#configuration)).
- There is only ever one: more keys, or one that is held, do nothing until it is done.
- If you want, a preview in a corner, a shutter sound, and a command of your own after each ([configuration](#configuration)).

## Installation

Download an archive from the [releases](https://github.com/nikarh/freezeshot/releases):
`freezeshot-<arch>-linux-gnu.tar.gz` needs glibc 2.28 or later, `freezeshot-<arch>-linux-musl.tar.gz` is static.
`<arch>` is `x86_64` or `aarch64`. The [`latest`](https://github.com/nikarh/freezeshot/releases/tag/latest) pre-release
is built from `main` on every change.

```sh
curl -fL https://github.com/nikarh/freezeshot/releases/latest/download/freezeshot-x86_64-linux-gnu.tar.gz | tar xz freezeshot
```

Or build it: `cargo install --locked --git https://github.com/nikarh/freezeshot`.

`freezeshot copy` needs [wl-clipboard](https://github.com/bugaevc/wl-clipboard), and the size next to the selection is
written in the font that [fontconfig](https://www.freedesktop.org/wiki/Software/fontconfig/) finds.

### Verify downloads

`SHA256SUMS` is signed with the release key "freezeshot releases" (ed25519,
`9AFA B27F 16A1 C1DA DCB0  75B6 6A3C 5D9F 80E1 DA06`, valid until 2029-12-22):

```sh
base=https://github.com/nikarh/freezeshot/releases/latest/download
curl -fLO "$base/freezeshot-x86_64-linux-gnu.tar.gz" -fLO "$base/SHA256SUMS" -fLO "$base/SHA256SUMS.asc"
curl -fL https://raw.githubusercontent.com/nikarh/freezeshot/main/docs/signing-key.asc | gpg --import
gpg --verify SHA256SUMS.asc SHA256SUMS
sha256sum --check --ignore-missing SHA256SUMS
```

Each archive also has a GitHub attestation of where it was built, and of its SBOM:
`gh attestation verify freezeshot-x86_64-linux-gnu.tar.gz --repo nikarh/freezeshot`.

## Usage

In sway's config:

```
exec freezeshot serve ~/Screenshots
bindsym --no-repeat Print exec freezeshot copy
bindsym --no-repeat Control+Print exec freezeshot save ~/Screenshots
```

`copy` puts the picture on the clipboard, `save` into a folder, named by the time, as `2026-12-23_18-59-34.png`.

`serve` is optional: without it `copy` and `save` do the same by themselves, a screen refresh later. It keeps the memory for
the frames ready, 33 MB for a 4K screen, and makes it anew when the screens change. It only saves to the folder it was
started with: another one makes `save` do the work itself.

## Configuration

The settings are in `~/.config/freezeshot/config.toml`. Without it the sticky edges are as below, and all the rest is off.
Changes count from the next screenshot on: `serve` is told of them by the kernel, and reads the file only then. While
there is a mistake in it, the settings stay as they were. `freezeshot config` checks the file and prints all settings, and
`freezeshot serve --no-reload` reads it only when it starts.

```toml
# The mouse stays on its screen while you select, until it is pushed on
[sticky-edges]
enabled = true
distance = 200              # how far to push against the edge to get to the next screen
pause = 0.2                 # seconds without a push after which that begins again

# The picture in a corner of its screen for a while. Needs `freezeshot serve`. It is never on the next screenshot
[preview]
enabled = true
seconds = 4.0
corner = "bottom-right"     # top-left, top-right, bottom-left
width = 320                 # the most room it gets
height = 240
margin = 24                 # from the edges of the screen
border = 8
border-color = "#f0f1f6"    # or #rrggbbaa
radius = 12
shadow = 20
click = "xdg-open \"$FREEZESHOT_FILE\""   # what a click on it runs, before it goes

[sound]
enabled = true
file = "/usr/share/sounds/freedesktop/stereo/camera-shutter.oga"   # or one next to config.toml: "shutter.wav"
player = "pw-play"          # is given the file
wake-output = false         # true if the sound is sometimes missing, see below

# Run by the shell after each screenshot, for a preview, an upload or a notification of your own
[hook]
command = "notify-send -i \"$FREEZESHOT_FILE\" Screenshot \"$FREEZESHOT_WIDTH × $FREEZESHOT_HEIGHT\""
```

The hook and `click` get the PNG as their input, and in their environment `FREEZESHOT_FILE` (not set for `copy`),
`FREEZESHOT_WIDTH`, `FREEZESHOT_HEIGHT` and `FREEZESHOT_OUTPUT`, the screen's name.

### The sound is sometimes missing

This happens with Bluetooth headphones. WirePlumber suspends an output after 5 seconds without sound, whether the computer
is on battery or not. The Bluetooth link then takes a while to come back, 0.2 to 0.6 s with the headphones this was
measured with, and PipeWire doesn't wait for it: what it plays meanwhile is lost. That can be all of a short sound.

There are two ways around it:

- **In freezeshot**: `wake-output = true` in `[sound]`. It plays silence from the key until the sound is over, so the
  headphones wake up while you select. A click right after the key can still be too early.
- **In WirePlumber**: never suspend Bluetooth outputs. This helps the short sounds of all programs, such as notifications.
  But the link stays busy as long as the headphones are connected, which takes some of their battery, and may keep
  headphones that are connected to a phone too from switching to it. Put this into
  `~/.config/wireplumber/wireplumber.conf.d/bluetooth-stay-awake.conf`, then `systemctl --user restart wireplumber`:

  ```
  monitor.bluez.rules = [
    {
      matches = [ { node.name = "~bluez_output.*" } ]
      actions = { update-props = { session.suspend-timeout-seconds = 0 } }
    }
  ]
  ```

## How fast it is

The usual chain is wayfreeze to freeze the screen, slurp to select and grim to take the picture. Many leave out the
freezing.

<p align="center"><img src="docs/media/latency.webp" alt="The old chain and freezeshot side by side, ten times slower: freezeshot's overlay is there while the chain is still starting" width="800"></p>

Two 4K screens and a laptop's at 60 Hz in a headless sway on an Intel laptop's GPU, median of 8 runs:

| | from the key to the overlay on every screen | from letting go of the button to the file |
|---|---|---|
| slurp, grim (nothing is frozen) | 194 ms | 331 ms |
| wayfreeze, slurp, grim | 255 ms | 328 ms |
| freezeshot | 49 ms | 21 ms |
| freezeshot with `serve` | 32 ms | 16 ms |

This is what someone looking at the screen sees, so it includes waiting for its next refresh, up to 17 ms each time.
`serve` hands its overlay to sway 3 to 7 ms after the key. The animation shows one of the screens. `mise run bench`
measures it again.

Why it is faster:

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
`wp-cursor-shape-v1`, and where there are any `wp-alpha-modifier-v1`, `pointer-constraints-unstable-v1` and
`relative-pointer-unstable-v1`; the crates
[wayland-rs](https://github.com/Smithay/wayland-rs), [rustix](https://github.com/bytecodealliance/rustix),
[png](https://github.com/image-rs/image-png), [swash](https://github.com/dfrg/swash),
[toml](https://github.com/toml-rs/toml), [serde](https://github.com/serde-rs/serde) and
[jiff](https://github.com/BurntSushi/jiff).

## Compositors

| | |
|---|---|
| sway 1.12, Hyprland 0.57, COSMIC 1.12, labwc 0.20, Wayfire 0.11, River classic 0.3 | Work, each has its end-to-end test |
| River 0.5 | Up to its window manager, which has to manage layer surfaces |
| niri 26.04 | No: it has neither `ext-image-copy-capture-v1` nor `wp-single-pixel-buffer-v1` |
| KDE Plasma 6.8 | No: programs can't capture the screen with a Wayland protocol |
| GNOME | No: it has no layer shell |

freezeshot says which protocol is missing where it can't run. Without `wp-alpha-modifier-v1`, as in Wayfire, the preview
comes and goes at once instead of fading. Hyprland animates every layer that opens: the frozen screen takes half a
second to fade in. With this in `hyprland.lua` it is there at once:

```lua
hl.layer_rule({ match = { namespace = "freezeshot.*" }, no_anim = true })
```

## Tests

`cargo test`, and `mise run e2e`: `tests/e2e/run.py` in an Arch container (podman or docker). Each case has a headless
sway of its own with one or two screens at fractional scales, and a mouse and a keyboard. It presses the key, clicks or
drags, and compares every pixel of the picture with what was on the screen. The cases also cover a held key, many
presses, turned and mirrored screens, a change of mode, the clipboard, and that Escape leaves the windows behind alone.
The other compositors run full screen inside that sway, so the same mouse and the same comparison work for all of them.
Hyprland needs a GPU, so CI leaves it out.

## License

MIT or Apache-2.0, at your option.
