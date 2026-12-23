"""Records the README's animations from real runs in a headless sway: the pictures of its screen, with a pointer drawn
where the mouse was, a caption, and a strip with what was pressed and what came of it.

Usage (in the container): demo/record.py [region|latency ...]    They go to out/.
"""

import os
import shutil
import subprocess
import sys
import tempfile
import time
from bisect import bisect_right
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw, ImageFilter, ImageFont

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from bench import screens  # noqa: E402
from lab import PRINT, Lab, Watch, now, until  # noqa: E402

HERE = Path(__file__).resolve().parent
OUT = Path("/out")
FPS = 25
BG, TEXT, MUTED, ACCENT = (16, 17, 23), (236, 238, 244), (128, 133, 152), (189, 147, 249)
MARGIN = 28


def font(size, name="NotoSans-Medium", folder="noto"):
    return ImageFont.truetype(f"/usr/share/fonts/{folder}/{name}.ttf", size)


MONO = ("DejaVuSansMono", "TTF")


def ease(x):
    x = min(max(x, 0.0), 1.0)
    return x * x * (3 - 2 * x)


class Film:
    def __init__(self, watch):
        self.watch = watch
        self.frames = watch.stop()
        self.times = [frame[0] for frame in self.frames]

    def at(self, t):
        return self.watch.picture(self.frames[max(bisect_right(self.times, t) - 1, 0)])


def last(events, t):
    found = [event for event in events if event[0] <= t]
    return found[-1] if found else None


def pointer(picture, at, cross):
    big = 4
    layer = Image.new("RGBA", (40 * big, 40 * big), (0, 0, 0, 0))
    d = ImageDraw.Draw(layer)
    if cross:
        for width, color in ((5, (0, 0, 0, 255)), (2, (255, 255, 255, 255))):
            more = (width - 2) / 2
            d.line((20 * big, (9 - more) * big, 20 * big, (31 + more) * big), fill=color, width=width * big)
            d.line(((9 - more) * big, 20 * big, (31 + more) * big, 20 * big), fill=color, width=width * big)
        corner = (20, 20)
    else:
        shape = [(4, 4), (4, 25), (9, 20.5), (12.5, 28), (16, 26.5), (12.6, 19.3), (19.5, 19)]
        d.polygon([(x * big, y * big) for x, y in shape], fill=(20, 20, 24, 255))
        d.line([(x * big, y * big) for x, y in [*shape, shape[0], shape[1]]], fill=(255, 255, 255, 255),
               width=int(1.6 * big), joint="curve")
        corner = (4, 4)
    layer = layer.resize((40, 40), Image.LANCZOS)
    picture.paste(layer, (round(at[0] - corner[0]), round(at[1] - corner[1])), layer)


def rounded(size, radius):
    mask = Image.new("L", (size[0] * 2, size[1] * 2), 0)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, size[0] * 2 - 1, size[1] * 2 - 1), radius * 2, fill=255)
    return mask.resize(size, Image.LANCZOS)


def framed(out, picture, at, radius=14, outline=(58, 62, 80)):
    out.paste(picture, at, rounded(picture.size, radius))
    ImageDraw.Draw(out).rounded_rectangle((*at, at[0] + picture.width - 1, at[1] + picture.height - 1), radius,
                                          outline=outline)


def shaded(out, rect, radius, strength=150, blur=18):
    shadow = Image.new("L", out.size, 0)
    x0, y0, x1, y1 = rect
    ImageDraw.Draw(shadow).rounded_rectangle((x0, y0 + 10, x1, y1 + 10), radius, fill=strength)
    out.paste((0, 0, 0), mask=shadow.filter(ImageFilter.GaussianBlur(blur)))


def pill(out, text, y, alpha):
    layer = Image.new("RGBA", out.size, (0, 0, 0, 0))
    d = ImageDraw.Draw(layer)
    w = d.textlength(text, font=font(22)) + 48
    x = (out.width - w) / 2
    d.rounded_rectangle((x, y, x + w, y + 50), 25, fill=(28, 30, 39, 255), outline=(58, 63, 82, 255))
    d.text((x + 24, y + 25), text, font=font(22), fill=(*TEXT, 255), anchor="lm")
    layer.putalpha(layer.getchannel("A").point(lambda v: int(v * alpha)))
    out.paste(layer, (0, 0), layer)


def wallpaper(lab):
    wall = Image.new("RGB", (3840, 2400), (52, 60, 92))
    d = ImageDraw.Draw(wall)
    for i, color in enumerate(((62, 76, 112), (72, 96, 128), (92, 122, 142))):
        top = 420 + i * 120
        d.polygon([(x * 3, y * 3) for x, y in (
            (0, 800), (0, top + 60), (300 - i * 90, top - 30), (720 + i * 60, top + 90), (1050 - i * 40, top - 10),
            (1280, top + 50), (1280, 800))], fill=color)
    wall.save(lab.run / "paper.png", compress_level=1)
    plain = lab.corners()
    lab.swaymsg(f"output * bg {lab.run / 'paper.png'} fill")
    until(lambda: all(old != new for old, new in zip(plain, lab.corners())), what="the wallpaper")


def app(lab, x, y):
    window = lab.open(["python3", str(HERE / "app.py")], env={"GTK_THEME": "Adwaita:dark", "GSK_RENDERER": "cairo"})
    lab.swaymsg(f"[pid={window.pid}] floating enable")
    until(lambda: lab.windows()[window.pid]["width"] == 760, what="the window's size")
    lab.swaymsg(f"[pid={window.pid}] move absolute position {x} {y}")
    time.sleep(1)


# A region with the menu in it, then a click for the whole screen --------------------------------------------------


def region():
    size = (1280, 800)
    captions, places, crosses, commands, cards = [], [], [], [], []
    with Lab([(*size, 1, 0)], "seat * hide_cursor 0") as lab:
        wallpaper(lab)
        app(lab, 260, 130)
        spot = [640, 560]

        def move(x, y, seconds):
            x0, y0 = spot
            start = now()
            while (k := (now() - start) / 1e3 / seconds) < 1:
                at = (x0 + (x - x0) * ease(k), y0 + (y - y0) * ease(k))
                places.append((lab.do(f"move {round(at[0])} {round(at[1])}")[0], at))
                time.sleep(1 / 90)
            places.append((lab.do(f"move {x} {y}")[0], (x, y)))
            spot[:] = x, y

        def caption(text):
            captions.append((now(), text))

        def shoot():
            before = set(lab.files())
            pressed = lab.tap(PRINT)
            commands.append([pressed, "Print", "freezeshot save ~/Screenshots", None])
            crosses.append((pressed + 30, True))
            return before

        def done(before):
            released = lab.do("up")[0]
            crosses.append((released + 15, False))
            file = until(lambda: next(iter(set(lab.files()) - before), None), what="the file")
            until(lambda: file.read_bytes().endswith(b"IEND\xaeB`\x82"))
            picture = Image.open(file).convert("RGB")
            commands[-1][3] = (now(), f"{file.name}, {picture.width} × {picture.height}")
            cards.append((now() + 80, picture))

        lab.do("move 640 560")
        places.append((now(), (640, 560)))
        watch = Watch(lab, "HEADLESS-1", (0, 0, 0, 0))
        caption("Open a menu")
        start = now()
        time.sleep(0.3)
        move(972, 157, 0.6)
        lab.do("down", "up")
        time.sleep(1.0)
        caption("Print freezes the screen, with the menu on it")
        time.sleep(0.5)
        before = shoot()
        time.sleep(0.9)
        move(790, 118, 0.5)
        caption("Drag for a region")
        time.sleep(0.2)
        lab.do("down")
        move(1098, 464, 1.1)
        time.sleep(0.6)
        done(before)
        time.sleep(1.7)
        caption("Click for the whole screen")
        cards.append((now(), None))
        move(420, 560, 0.5)
        before = shoot()
        time.sleep(0.7)
        lab.do("down")
        done(before)
        time.sleep(1.6)
        end = now()
        film = Film(watch)

        strip, row = 104, 78
        canvas = (size[0] + 2 * MARGIN, MARGIN + size[1] + row + strip)
        back = Image.new("RGB", canvas, BG)
        shaded(back, (MARGIN, MARGIN, MARGIN + size[0], MARGIN + size[1]), 14)
        frames, t = [], start
        while t <= end:
            screen = film.at(t)
            pointer(screen, last(places, t)[1], (last(crosses, t) or (0, False))[1])
            card = last(cards, t)
            if card and card[1]:
                show_card(screen, card[1], ease((t - card[0]) / 250))
            out = back.copy()
            framed(out, screen, (MARGIN, MARGIN))
            at, text = last(captions, t)
            pill(out, text, MARGIN + size[1] + 14, ease((t - at) / 200))
            d = ImageDraw.Draw(out)
            y = canvas[1] - strip
            d.rectangle((0, y, *canvas), fill=(11, 12, 16))
            d.line((0, y, canvas[0], y), fill=(42, 45, 58))
            shown = [command for command in commands if command[0] <= t][-2:]
            for n, (_, key, command, reply) in enumerate(shown):
                new = n == len(shown) - 1
                line = y + 32 + n * 38
                w = d.textlength(key, font=font(16)) + 22
                d.rounded_rectangle((MARGIN, line - 14, MARGIN + w, line + 14), 6, fill=(38, 41, 53),
                                    outline=ACCENT if new else (70, 74, 92))
                d.text((MARGIN + w / 2, line), key, font=font(16), fill=TEXT if new else MUTED, anchor="mm")
                d.text((MARGIN + w + 16, line), command, font=font(17, *MONO), fill=TEXT if new else MUTED, anchor="lm")
                if reply and reply[0] <= t:
                    d.text((canvas[0] - MARGIN, line), "→ " + reply[1], font=font(16, *MONO),
                           fill=ACCENT if new else MUTED, anchor="rm")
            frames.append(out)
            t += 1000 / FPS
    save(frames, OUT / "region.webp")


def show_card(screen, picture, k):
    """The file, as a card in the corner"""
    small = picture.copy()
    small.thumbnail((400, 280), Image.LANCZOS)
    pad = 10
    w, h = small.width + 2 * pad, small.height + 2 * pad
    x, y = screen.width - w - 24, screen.height - h - 24
    whole = screen.copy()
    shaded(whole, (x, y, x + w, y + h), 12, 190, 14)
    ImageDraw.Draw(whole).rounded_rectangle((x, y, x + w, y + h), 12, fill=(240, 241, 246))
    whole.paste(small, (x + pad, y + pad))
    screen.paste(Image.blend(screen, whole, k))


# The old way and this one, side by side and slowed down ------------------------------------------------------------

SLOW = 10
CHAIN = "wayfreeze --hide-cursor --after-freeze-cmd 'slurp -d; killall wayfreeze'"


def one(command, serve):
    """The press that took the median time of five, on the benchmark's screens: the pictures of a part of the first
    one, by the time since the key, and when there was something to select on"""
    found = []
    with Lab(screens(60), "seat * hide_cursor 0", command=command, serve=serve) as lab:
        wallpaper(lab)
        app(lab, 120, 70)
        lab.do("move 1200 760")
        for run in range(6):
            time.sleep(0.3)
            watch = Watch(lab, "HEADLESS-1", (0, 0, 1000, 625))
            time.sleep(0.2)
            pressed = lab.do(f"key {PRINT} 1")[0]
            lab.do("sleep 30", f"key {PRINT} 0", "sleep 450")
            film = Film(watch)
            lab.do("down", "sleep 30", "up", "key 1 1", "key 1 0")
            lab.output("sh", "-c", "killall slurp wayfreeze || true")
            corner = (20, 20)
            filmed = [value * 0.75 + 64 for value in film.at(pressed).getpixel(corner)]
            ready = next(t - pressed for t in film.times if t > pressed and all(
                abs(a - b) < 4 for a, b in zip(filmed, film.at(t).getpixel(corner))))
            if run:  # The first reads the programs from the disk
                found.append((ready, pressed, film))
        ready, pressed, film = sorted(found, key=lambda one: one[0])[len(found) // 2]
        return [(t - pressed, film.at(t).resize((640, 400), Image.LANCZOS)) for t in film.times], ready


def latency():
    ways = [("wayfreeze, slurp, grim", *one(CHAIN, False)),
            ("freezeshot", *one("freezeshot save $XDG_RUNTIME_DIR/shots", True))]
    before, after = 60, max(way[2] for way in ways) + 70
    top, strip = 74, 84
    canvas = (2 * 640 + 3 * MARGIN, top + 400 + strip)
    frames = []
    for n in range(int((before + after) * SLOW * FPS / 1000) + 1):
        t = n * 1000 / FPS / SLOW - before
        out = Image.new("RGB", canvas, BG)
        d = ImageDraw.Draw(out)
        for i, (name, film, ready) in enumerate(ways):
            x = MARGIN + i * (640 + MARGIN)
            d.text((x + 4, 40), name, font=font(24), fill=TEXT, anchor="lm")
            spent = min(max(t, 0), ready)
            d.text((x + 636, 40), f"{spent:.0f} ms", font=font(26, *MONO), fill=ACCENT if t >= ready else MUTED, anchor="rm")
            framed(out, last(film, t)[1] if last(film, t) else film[0][1], (x, top))
        y = top + 400 + strip / 2
        text = f"slowed down {SLOW} times, until there is a frozen screen to select on"
        text = f"Print is pressed: {text}" if t >= 0 else text.capitalize()
        d.text((canvas[0] / 2, y), text, font=font(20), fill=MUTED, anchor="mm")
        frames.append(out)
    print({name: round(ready) for name, _, ready in ways})
    save(frames, OUT / "latency.webp")


# WebP -------------------------------------------------------------------------------------------------------------


def save(frames, out):
    """What the eye rests on, a picture shown longer than a step, is lossless. The ones of a movement, each gone after
    40 ms, are lossy. libwebp's own animation encoder compares each with the previous one as given, not as encoded, so
    what a lossy one got wrong would stay on the screen. Here a still one is compared with what the viewer has"""
    folder = tempfile.mkdtemp()
    shown = []
    for frame in frames:
        if shown and frame.tobytes() == shown[-1][0].tobytes():
            shown[-1][1] += 1
        else:
            shown.append([frame, 1])
    shown[-1][1] += 2 * FPS
    screen, previous, parts = None, None, []
    for n, (frame, steps) in enumerate(shown):
        still = steps > 1 or screen is None
        box = (0, 0, *frame.size) if screen is None else \
            ImageChops.difference(screen if still else previous, frame).getbbox()
        previous = frame
        if box is None:
            parts[-1][1] += steps
            continue
        box = (box[0] // 2 * 2, box[1] // 2 * 2, box[2], box[3])  # WebP places frames at even offsets
        png, webp = f"{folder}/{n:05d}.png", f"{folder}/{n:05d}.webp"
        frame.crop(box).save(png, compress_level=1)
        subprocess.run(["cwebp", "-quiet", *(["-lossless", "-z", "6"] if still else ["-q", "92", "-m", "6",
                        "-sharp_yuv"]), png, "-o", webp], check=True)
        if screen is None:
            screen = frame.copy()
        with Image.open(webp) as encoded:
            screen.paste(encoded.convert("RGB"), box[:2])
        parts.append([webp, steps, box[0], box[1]])
    args = []
    for webp, steps, x, y in parts:
        args += ["-frame", webp, f"+{steps * 1000 // FPS}+{x}+{y}+0-b"]
    made = f"{folder}/all.webp"
    subprocess.run(["webpmux", *args, "-loop", "0", "-o", made], check=True, stdout=subprocess.DEVNULL)
    shutil.copyfile(made, out)
    shutil.rmtree(folder)
    print(f"{out.name}: {len(frames)} frames, {frames[0].width}x{frames[0].height}, {os.path.getsize(out) / 1e6:.1f} MB",
          flush=True)


for scene in sys.argv[1:] or ["region", "latency"]:
    {"region": region, "latency": latency}[scene]()
