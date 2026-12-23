"""The end-to-end tests: each case has a headless sway of its own, and they run side by side. A case is run with
`freezeshot serve` and without it, where it matters.

Usage (in the container): run.py [case ...]
"""

import concurrent.futures
import io
import os
import re
import shutil
import sys
import time
import traceback
import wave
from pathlib import Path

from PIL import Image, ImageChops, ImageStat

from lab import COMPOSITORS, ESC, GPU, PRINT, SHIFT, SPACE, STAGEHAND, Lab, Nested, Watch, now, stopwatch, until

FOUR_K = (3840, 2160, 1.2, 0)
LAPTOP = (2560, 1600, 1.4, 3200)
CASES = {}


def case(*variants):
    def add(test):
        for variant in variants or [()]:
            name = "-".join([test.__name__, *map(str, variant)]).replace(" ", "")
            CASES[name] = (test, variant)
        return test
    return add


def with_and_without_serve(test):
    return case(("serve",), ("alone",))(test)


def paper(lab):
    """A wallpaper with something else at every place, so a picture that is off by a pixel shows"""
    path = lab.run / "paper.png"
    noise = Image.frombytes("RGB", (160, 100), os.urandom(160 * 100 * 3))
    noise.resize((3840, 2400), Image.BICUBIC).save(path, compress_level=1)
    plain = lab.corners()
    lab.swaymsg(f"output * bg {path} fill")
    until(lambda: all(old != new for old, new in zip(plain, lab.corners())), what="the wallpaper")


def screen(lab, output="HEADLESS-1"):
    """The pixels of a screen as they are, which grim doesn't give at a scale that doesn't divide it"""
    watch = Watch(lab, output, (0, 0, 0, 0))
    return watch.picture(watch.stop()[-1])


def same(got, expected):
    assert got.size == expected.size, f"{got.size} instead of {expected.size}"
    off = max(ImageStat.Stat(ImageChops.difference(got, expected)).mean)
    assert off <= 0.05, f"the pixels are off by {off:.3f}"


@with_and_without_serve
def click(serve):
    """The whole of the screen that is clicked, in its own pixels"""
    with Lab([FOUR_K, LAPTOP], serve=serve == "serve") as lab:
        paper(lab)
        expected = screen(lab)
        lab.do("move 1000 700")
        lab.frozen()
        lab.do("move 1100 720", "down", "up")
        same(lab.file(), expected)


@with_and_without_serve
def click_with_a_still_mouse(serve):
    """The mouse has not moved since before the key"""
    with Lab([FOUR_K, LAPTOP], serve=serve == "serve") as lab:
        paper(lab)
        expected = screen(lab, "HEADLESS-2")
        lab.do("move 4000 700")
        lab.frozen()
        lab.do("down", "up")
        same(lab.file(), expected)


@case()
def click_with_a_shaky_hand():
    with Lab([FOUR_K]) as lab:
        lab.do("move 1000 700")
        lab.frozen()
        lab.do("down", "move 1001 700", "move 1001 701", "up")
        assert lab.file().size == (3840, 2160)


@with_and_without_serve
def drag(serve):
    with Lab([FOUR_K, LAPTOP], serve=serve == "serve") as lab:
        paper(lab)
        expected = screen(lab).crop((120, 240, 120 + 601, 240 + 481))
        lab.frozen()
        lab.do("move 600 600", "down", "move 300 300", "move 100 200", "up")
        same(lab.file(), expected)


@case()
def drag_over_the_edge():
    """A region stays on the screen it was started on"""
    with Lab([FOUR_K, LAPTOP]) as lab:
        paper(lab)
        expected = screen(lab)
        lab.frozen()
        lab.do("move 3000 1000", "down", "move 3190 1050", "move 3700 1100", "up")
        got = lab.file()
        assert abs(got.size[0] - 240) <= 2, got.size
        same(got, expected.crop((3840 - got.size[0], 1200, 3840, 1200 + 121)))


@case()
def shift_keeps_it_square():
    with Lab([FOUR_K]) as lab:
        lab.frozen()
        lab.do("move 100 100", "down", f"key {SHIFT} 1", "move 700 300", "up", f"key {SHIFT} 0")
        width, height = lab.file().size
        assert abs(width - height) <= 1 and width > 200, (width, height)


@case()
def space_moves_the_region():
    with Lab([FOUR_K]) as lab:
        paper(lab)
        expected = screen(lab).crop((600, 360, 600 + 601, 360 + 481))
        lab.frozen()
        lab.do("move 100 100", "down", "move 600 500", f"key {SPACE} 1", "move 800 600", "move 1000 700",
               f"key {SPACE} 0", "up")
        same(lab.file(), expected)


@case()
def space_keeps_the_size_at_the_edges():
    """The region stops in the corner as it is, however far the mouse goes"""
    with Lab([FOUR_K]) as lab:
        paper(lab)
        expected = screen(lab)
        lab.frozen()
        lab.do("move 1000 700", "down", "move 600 500", f"key {SPACE} 1", "move 1500 900", "move 3100 1700",
               f"key {SPACE} 0", "up")
        got = lab.file()
        assert all(abs(side - logical * 1.2) <= 2 for side, logical in zip(got.size, (401, 201))), got.size
        same(got, expected.crop((3840 - got.size[0], 2160 - got.size[1], 3840, 2160)))


@with_and_without_serve
def sticky_edge(serve):
    """The mouse goes a bit too far, and a region still begins in the last column, on either screen"""
    with Lab([FOUR_K, LAPTOP], serve=serve == "serve") as lab:
        paper(lab)
        left, right = screen(lab), screen(lab, "HEADLESS-2")
        lab.do("move 3100 1000")
        lab.frozen()
        lab.do(*["by 20 0"] * 12, "down", *["by -20 10"] * 10, "up")
        got = lab.file()
        assert abs(got.size[0] - 201 * 1.2) <= 2, got.size
        same(got, left.crop((3840 - got.size[0], 1200, 3840, 1200 + got.size[1])))
        lab.files()[0].unlink()

        lab.do("move 3300 1000")
        lab.frozen()
        lab.do(*["by -20 0"] * 12, "down", *["by 20 10"] * 10, "up")
        got = lab.file()
        same(got, right.crop((0, 1400, got.size[0], 1400 + got.size[1])))


@case()
def pushed_over_the_edge():
    """It isn't held against someone who wants to get to the next screen, there and back again"""
    with Lab([FOUR_K, LAPTOP]) as lab:
        paper(lab)
        left, right = screen(lab), screen(lab, "HEADLESS-2")
        lab.do("move 3100 1000")
        for way, expected in ((20, right), (-20, left)):
            lab.frozen()
            # To the edge, against it, and away from it on the other side
            lab.do(*[f"by {way} 0"] * 30, "sleep 50", *[f"by {way} 0"] * 10, "down", "up")
            same(lab.file(), expected)
            lab.files()[0].unlink()
            lab.do(f"move {3300 if way > 0 else 3100} 1000")


@case(("far", "distance = 700", 1), ("off", "enabled = false", 2), ("near", "distance = 30", 2),
      ("paused", "pause = 0.02", 1))
def sticky_edge_settings(_, setting, ends_on):
    """100 to the edge and 500 more, with a rest after each 100: over it or not"""
    with Lab([FOUR_K, LAPTOP], settings=f"[sticky-edges]\n{setting}") as lab:
        lab.do("move 3100 1000")
        lab.frozen()
        lab.do(*[*["by 20 0"] * 5, "sleep 60"] * 6, "down", "up")
        assert lab.file().size == [(3840, 2160), (2560, 1600)][ends_on - 1]


@with_and_without_serve
def held_key(serve):
    """sway repeats the key's command for as long as it is held: there is one screenshot all the same"""
    with Lab([FOUR_K], "input type:keyboard {\nrepeat_delay 150\nrepeat_rate 60\n}", serve=serve == "serve") as lab:
        lab.do("move 1000 700")
        lab.frozen(f"key {PRINT} 1", "sleep 900", f"key {PRINT} 0")
        lab.do("sleep 300")
        assert lab.filmed(), "there is more than one film"
        lab.do("down", "up")
        assert lab.file().size == (3840, 2160)
        time.sleep(0.5)
        lab.live()


@with_and_without_serve
def many_presses(serve):
    with Lab([FOUR_K], serve=serve == "serve") as lab:
        lab.do("move 1000 700")
        lab.frozen(*[f"key {PRINT} {i % 2}" for i in range(1, 11)])
        lab.do("sleep 500")
        assert lab.filmed(), "there is more than one film"
        lab.do("down", "up")
        assert lab.file().size == (3840, 2160)
        time.sleep(0.5)
        lab.live()


@case(("serve", 0), ("alone", 0), ("serve", 304), ("alone", 304))
def escape(serve, overlap):
    """No file, and the windows behind are left alone: none is told another scale on the way, not even one that is on
    two screens"""
    with Lab([(2560, 1600, 1.2, 0), (2560, 1440, 1, 2133 - overlap)], serve=serve == "serve") as lab:
        paper(lab)
        window = lab.open([STAGEHAND, "stopwatch"], log="window.log", env={"WAYLAND_DEBUG": "client"},
                          stdin=-1)
        lab.swaymsg(f"[pid={window.pid}] floating enable, move absolute position 1900 300")
        time.sleep(0.5)
        assert lab.windows()[window.pid]["x"] == 1900, "the window is not on both screens"
        log = lab.run / "window.log"
        seen = len(log.read_text())
        for _ in range(3):
            lab.frozen()
            lab.tap(ESC)
            lab.live()
            time.sleep(0.2)
        told = re.findall(r"preferred_buffer_scale.*|wl_surface.*\.(?:enter|leave).*", log.read_text()[seen:])
        assert not told, told
        assert not lab.files(), "there is a file"


@with_and_without_serve
def frozen_picture(serve):
    """The picture is of the moment of the key, not of the click"""
    with Lab([(2560, 1440, 1, 0)], serve=serve == "serve") as lab:
        window = lab.open([STAGEHAND, "stopwatch", "bars"], stdin=-1)
        lab.swaymsg(f"[pid={window.pid}] floating enable, move absolute position 200 200")
        start = now()
        window.stdin.write(f"{start}\n".encode())
        window.stdin.flush()
        time.sleep(0.3)
        pressed = lab.frozen()
        lab.do("move 1000 700", "sleep 500", "down", "up")
        late = stopwatch(lab.file(), lab.windows()[window.pid], 1) - (pressed - start)
        assert -40 < late < (60 if GPU else 400), f"{late:.0f} ms after the key"


@case(*[(turn,) for turn in ("90", "180", "270", "flipped", "flipped-90", "flipped-180", "flipped-270")])
def turned(turn):
    with Lab([(2560, 1440, 1, 0, f"transform {turn}")]) as lab:
        paper(lab)
        expected = Image.open(io.BytesIO(lab.output("grim", "-t", "ppm", "-"))).convert("RGB")  # The right way up
        lab.frozen()
        lab.do("move 1000 700", "down", "up")
        same(lab.file(), expected)


@case()
def another_mode():
    """The memory `serve` keeps doesn't fit any more"""
    with Lab([(2560, 1440, 1, 0)]) as lab:
        lab.swaymsg("output HEADLESS-1 mode --custom 3840x2160 scale 1.5")
        paper(lab)
        for again in (False, True):
            expected = screen(lab)
            lab.frozen()
            lab.do("move 1000 700", "down", "up")
            same(lab.file(), expected)
            lab.files()[0].unlink()
            time.sleep(0 if again else 1.5)


@with_and_without_serve
def clipboard(serve):
    with Lab([FOUR_K], command="freezeshot copy", serve=serve == "serve") as lab:
        paper(lab)
        expected = screen(lab)
        lab.frozen()
        lab.do("move 1000 700", "down", "up")
        lab.live()
        until(lambda: b"image/png" in lab.output("sh", "-c", "wl-paste -l || true"), what="the clipboard")
        same(Image.open(io.BytesIO(lab.output("wl-paste", "-t", "image/png"))).convert("RGB"), expected)


@case()
def folder_of_its_own():
    """`serve` writes only to the folder it was started for. Another one is `save`'s own business"""
    with Lab([FOUR_K], serve=False) as lab:
        other = lab.run / "other"
        other.mkdir()
        lab.serve(other)
        lab.frozen()
        lab.do("move 1000 700", "down", "up")
        assert lab.file().size == (3840, 2160)
        assert not lab.files(other), "it is in the wrong folder"


PREVIEW = """
[preview]
enabled = true
seconds = 1.5
corner = "bottom-right"
width = 300
height = 200
margin = 30
border = 10
border-color = "#ff0000"
radius = 0
shadow = 0
click = "echo clicked $FREEZESHOT_FILE > RUN/clicked"
"""


def on_border(lab, output="HEADLESS-1"):
    """Whether the left border of a preview of a whole 4K screen is there: 30 from the edges, 300 wide and 169 high in a
    border of 10"""
    picture = screen(lab, output)
    x, y = (round(value * 1.2) for value in (3199 - 30 - 320 + 5, 1799 - 30 - 95))
    return picture.getpixel((x, y)) == (255, 0, 0)


@case()
def preview():
    """It comes, isn't on the next picture although it is still there then, and goes"""
    with Lab([FOUR_K], settings=PREVIEW) as lab:
        paper(lab)
        expected = screen(lab)
        for _ in range(2):
            lab.frozen()
            lab.do("move 1000 700", "down", "up")
            same(lab.file(), expected)
            until(lambda: on_border(lab), what="the preview")
            lab.files()[0].unlink()
        until(lambda: screen(lab).tobytes() == expected.tobytes(), what="the end of the preview")
        assert not (lab.run / "clicked").exists()


@case()
def preview_is_clicked():
    with Lab([LAPTOP[:3] + (0,), FOUR_K[:3] + (1829,)], settings=PREVIEW.replace("1.5", "60")) as lab:
        paper(lab)
        expected = screen(lab, "HEADLESS-2")
        lab.do("move 2900 700")
        lab.frozen()
        lab.do("move 3000 700", "down", "up")
        same(lab.file(), expected)
        until(lambda: on_border(lab, "HEADLESS-2"), what="the preview")
        lab.do(f"move {1829 + 3199 - 200} {1799 - 100}", "sleep 50", "down", "up")
        until(lambda: (lab.run / "clicked").exists() and (lab.run / "clicked").read_text(), what="the command")
        assert (lab.run / "clicked").read_text() == f"clicked {lab.files()[0]}\n"
        until(lambda: screen(lab, "HEADLESS-2").tobytes() == expected.tobytes(), what="the end of the preview")
        assert len(lab.files()) == 1, "the click took another screenshot"


@case(("save", "serve"), ("save", "alone"), ("copy", "serve"), ("copy", "alone"))
def hook_and_sound(target, serve):
    """The hook has the picture and what is to know of it, and the player gets the sound"""
    settings = """
        [sound]
        enabled = true
        file = "sound.wav"
        player = "RUN/player"
        [hook]
        command = "cat > RUN/hook.png; env | grep ^FREEZESHOT | sort > RUN/hook.new; mv RUN/hook.new RUN/hook"
    """
    command = {"save": None, "copy": "freezeshot copy"}[target]
    with Lab([FOUR_K, LAPTOP], command=command, serve=serve == "serve", settings=settings) as lab:
        player = lab.run / "player"
        player.write_text(f'#!/bin/sh\necho "$@" > {lab.run}/played\n')
        player.chmod(0o755)
        lab.frozen()
        lab.do("move 100 100", "down", "move 500 300", "up")
        hook = lab.run / "hook"
        until(hook.exists, what="the hook")
        told = dict(line.split("=", 1) for line in hook.read_text().splitlines())
        assert (told["FREEZESHOT_WIDTH"], told["FREEZESHOT_HEIGHT"]) == ("481", "241"), told
        assert told["FREEZESHOT_OUTPUT"] == "HEADLESS-1", told
        assert Image.open(lab.run / "hook.png").size == (481, 241)
        assert told.get("FREEZESHOT_FILE") == (str(lab.files()[0]) if target == "save" else None), told
        assert (lab.run / "played").read_text() == f"{lab.run}/config/freezeshot/sound.wav\n"


@with_and_without_serve
def wake_output(serve):
    """Silence plays from the key on, and ends after the sound, or with Escape"""
    settings = """
        [sound]
        enabled = true
        file = "sound.wav"
        player = "RUN/player"
        wake-output = true
    """
    with Lab([FOUR_K], serve=serve == "serve", settings=settings) as lab:
        silence = lab.run / f"freezeshot-{lab.env['WAYLAND_DISPLAY']}.wav"
        player, played, pid = (lab.run / name for name in ("player", "played", "pid"))
        player.write_text(f"""#!/bin/sh
            echo "$1" >> {played}
            [ "$1" = {silence} ] || exit 0
            echo $$ > {pid}.new; mv {pid}.new {pid}
            exec sleep 60
        """)
        player.chmod(0o755)

        def ended():
            return not Path(f"/proc/{pid.read_text().strip()}").exists()

        for keys, expected in ((["down", "up"], [silence, lab.run / "config/freezeshot/sound.wav"]),
                               ([f"key {ESC} 1", f"key {ESC} 0"], [silence])):
            lab.do("move 1000 700")
            lab.frozen()
            until(pid.exists, what="the silence")
            assert not ended(), "the silence ended before the selection"
            lab.do(*keys)
            until(ended, what="the end of the silence")
            assert played.read_text().split() == list(map(str, expected))
            pid.unlink()
            played.unlink()
        with wave.open(str(silence)) as sound:
            assert (sound.getnchannels(), sound.getsampwidth(), sound.getframerate()) == (1, 2, 48000)
            assert sound.getnframes() == 60 * 48000 and not any(sound.readframes(60 * 48000))
        assert silence.stat().st_blocks * 512 <= 8192, "the silence takes room"


@with_and_without_serve
def mistake_in_the_config(serve):
    """It is told, and costs no screenshot"""
    with Lab([FOUR_K], serve=serve == "serve", settings="[preview]\nenabeld = true") as lab:
        lab.frozen()
        lab.do("move 1000 700", "down", "up")
        assert lab.file().size == (3840, 2160)
        log = "serve.log" if serve == "serve" else "sway.log"
        assert "unknown field `enabeld`" in (lab.run / log).read_text()


# Hyprland doesn't start without a GPU
@case(*[(name,) for name in COMPOSITORS if GPU or name != "hyprland"])
def compositor(name):
    """The whole screen, a region, Escape and the preview, at a fractional scale in another compositor"""
    with Nested(name, (1920, 1080), 1.25, settings=PREVIEW) as lab:
        path = lab.run / "paper.png"
        noise = Image.frombytes("RGB", (160, 90), os.urandom(160 * 90 * 3))
        noise.resize((1920, 1080), Image.BICUBIC).save(path)
        plain = lab.corners()
        lab.spawn(["swaybg", "-i", str(path), "-m", "fill"], env=lab.inner)
        until(lambda: lab.corners() != plain, what="the wallpaper")
        # Hyprland fades it in
        until(lambda: screen(lab).tobytes() == (time.sleep(0.3), screen(lab).tobytes())[1], what="a still screen")
        lab.do("move 1700 200")
        expected = screen(lab)

        lab.frozen()
        lab.tap(ESC)
        lab.live()
        assert not lab.files(), "Escape took a screenshot"

        lab.frozen()
        lab.do("move 500 400", "down", "move 700 500", "move 1000 800", "up")
        same(lab.file(), expected.crop((500, 400, 1001, 801)))
        lab.files()[0].unlink()

        lab.frozen()
        lab.do("move 800 700", "down", "up")
        same(lab.file(), expected)
        # 30 from the edges, 300 wide in a border of 10
        border = tuple(round(value * 1.25) for value in (1536 - 30 - 320 + 5, 864 - 30 - 95))
        until(lambda: screen(lab).getpixel(border) == (255, 0, 0), what="the preview")
        until(lambda: screen(lab).tobytes() == expected.tobytes(), what="the end of the preview")


@case(("reload",), ("no-reload",))
def config_changes(way):
    """Each way to change the file counts for the next screenshot, a mistake for none, and with --no-reload nothing does"""
    with Lab([FOUR_K], serve=False) as lab:
        folder, dotfiles = lab.run / "config/freezeshot", lab.run / "dotfiles"
        config, told = folder / "config.toml", lab.run / "told"
        dotfiles.mkdir()

        def hook(word):
            return f'[hook]\ncommand = "echo {word} > {told}"\n'

        def shoot():
            lab.frozen()
            lab.do("move 1000 700", "down", "up")
            lab.file()
            lab.files()[0].unlink()
            found = told.exists() and told.read_text().strip()
            told.unlink(missing_ok=True)
            return found

        def replaced():
            (folder / "new").write_text(hook("replaced"))
            (folder / "new").rename(config)

        def linked():
            (dotfiles / "real").write_text(hook("linked"))
            config.unlink()
            config.symlink_to(dotfiles / "real")

        def folder_anew():
            shutil.rmtree(folder)
            time.sleep(0.05)
            folder.mkdir()
            config.write_text(hook("anew"))

        config.write_text(hook("first"))
        lab.serve(options=["--no-reload"] if way == "no-reload" else [])
        assert shoot() == "first"
        for change, expected in (
            (lambda: config.write_text(hook("written")), "written"),
            (replaced, "replaced"),
            (lambda: config.write_text("[hook]\ncomand = 1"), "replaced"),
            (linked, "linked"),
            (lambda: (dotfiles / "real").write_text(hook("target")), "target"),
            (folder_anew, "anew"),
            (config.unlink, False),
        ):
            change()
            got = shoot()
            assert got == (expected if way == "reload" else "first"), f"{got} instead of {expected}"
        assert ("unknown field `comand`" in (lab.run / "serve.log").read_text()) == (way == "reload")


def run(name):
    test, variant = CASES[name]
    start = time.monotonic()
    try:
        test(*variant)
        return name, time.monotonic() - start, None
    except Exception:
        return name, time.monotonic() - start, traceback.format_exc()


def main():
    names = sys.argv[1:] or list(CASES)
    chosen = [name for name in CASES if any(name == n or name.startswith(f"{n}-") for n in names)]
    print(f"{len(chosen)} cases, {'on the GPU' if GPU else 'without a GPU'}", flush=True)
    failed = 0
    with concurrent.futures.ThreadPoolExecutor(int(os.environ.get("JOBS", max(2, os.cpu_count() // 3)))) as pool:
        for name, seconds, error in pool.map(run, chosen):
            print(f"{'FAIL' if error else 'ok  '} {name} ({seconds:.1f} s)", flush=True)
            if error:
                failed += 1
                print(error, flush=True)
    if failed or not chosen:
        sys.exit(f"{failed} of {len(chosen)} failed")


if __name__ == "__main__":
    main()
