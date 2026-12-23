"""A headless sway with a mouse, a keyboard and freezeshot in it, for the tests, the benchmark and the recordings"""

import io
import json
import os
import re
import shutil
import signal
import subprocess
import tempfile
import threading
import time
from pathlib import Path

from PIL import Image

BIN = Path("/src/target/release")
STAGEHAND = str(BIN / "examples/stagehand")
PRINT, ESC, SHIFT, SPACE = 99, 1, 42, 57
GPU = any(Path("/dev/dri").glob("renderD*")) if Path("/dev/dri").exists() else False


def now():
    """Milliseconds, on the clock stagehand uses"""
    return time.clock_gettime(time.CLOCK_MONOTONIC) * 1e3


def until(condition, seconds=10, what="it"):
    end = time.monotonic() + seconds
    while True:
        if result := condition():
            return result
        if time.monotonic() > end:
            raise TimeoutError(f"waited {seconds} s for {what}")
        time.sleep(0.005)


class Lab:
    """`outputs`: (width, height, scale, x, more) each, `config`: more of sway's"""

    def __init__(self, outputs, config="", command=None, serve=True, env=None, settings=None):
        self.run = Path(tempfile.mkdtemp(prefix="freezeshot-", dir="/tmp"))
        self.run.chmod(0o700)
        self.shots = self.run / "shots"
        self.shots.mkdir()
        lines = [f"bindsym Print exec {command or f'freezeshot save {self.shots}'}", "default_border none",
                 "focus_follows_mouse no", "xwayland disable"]
        self.outputs = outputs
        for i, (width, height, scale, x, *more) in enumerate(outputs, 1):
            lines.append(f"output HEADLESS-{i} mode --custom {width}x{height} position {x} 0 scale {scale} "
                         + " ".join(more))
        (self.run / "sway.conf").write_text("\n".join(lines) + "\n" + config + "\n")
        self.env = {k: v for k, v in os.environ.items() if k not in ("WAYLAND_DISPLAY", "DISPLAY", "SWAYSOCK")} | {
            "XDG_RUNTIME_DIR": str(self.run), "XDG_CONFIG_HOME": str(self.run / "config"), "WLR_BACKENDS": "headless", "WLR_HEADLESS_OUTPUTS": str(len(outputs)),
            "WLR_RENDERER": "gles2" if GPU else "pixman", "PATH": f"{BIN}:{os.environ['PATH']}"} | (env or {})
        if GPU:
            self.env["WLR_RENDER_DRM_DEVICE"] = str(next(Path("/dev/dri").glob("renderD*")))
        (self.run / "config/freezeshot").mkdir(parents=True)
        if settings:
            self.configure(settings)
        self.procs = []
        self.spawn(["sway", "-c", str(self.run / "sway.conf")], log="sway.log")
        self.env["SWAYSOCK"] = str(until(lambda: next(self.run.glob("sway-ipc.*"), None), what="sway"))
        self.env["WAYLAND_DISPLAY"] = until(
            lambda: next((p.name for p in self.run.glob("wayland-*") if p.suffix != ".lock"), None), what="sway")
        until(lambda: self.swaymsg("-t", "get_version", check=False), what="sway")
        if serve:
            self.serve()
        size = [0, 0]
        for width, height, _, x in self.outputs_now():
            size = [max(size[0], x + width), max(size[1], height)]
        self.hands = self.spawn([STAGEHAND, "input", *map(str, size)], stdin=subprocess.PIPE,
                                stdout=subprocess.PIPE, text=True, log="hands.log")
        assert self.hands.stdout.readline().endswith("ready\n")
        # On the first screen: once frozen, a jump to another one would be held at the edge
        self.do("move 100 100")

    def __enter__(self):
        return self

    def __exit__(self, *_):
        for proc in reversed(self.procs):
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            proc.wait()
        shutil.rmtree(self.run, ignore_errors=True)

    def spawn(self, argv, log="log", env=None, **more):
        more.setdefault("stdout", subprocess.DEVNULL)
        proc = subprocess.Popen(argv, env=self.env | (env or {}), stderr=open(self.run / log, "a"),
                                start_new_session=True, **more)
        self.procs.append(proc)
        return proc

    def configure(self, settings):
        """freezeshot's config.toml. RUN in it is the folder of this session"""
        (self.run / "config/freezeshot/config.toml").write_text(settings.replace("RUN", str(self.run)))

    def output(self, *argv):
        return subprocess.run(argv, env=self.env, capture_output=True, check=True).stdout

    def swaymsg(self, *args, check=True):
        done = subprocess.run(["swaymsg", *args], env=self.env, capture_output=True, text=True)
        if check and done.returncode:
            raise RuntimeError(done.stdout + done.stderr)
        return done.returncode == 0 and done.stdout

    def serve(self, folder=None, env=None, options=()):
        self.spawn(["freezeshot", "serve", *options, str(folder or self.shots)], log="serve.log", env=env)
        until(lambda: next(self.run.glob("freezeshot-*.sock"), None), what="freezeshot serve")
        time.sleep(0.4)  # It captures the screens once for the memory

    def windows(self):
        found, stack = {}, [json.loads(self.swaymsg("-t", "get_tree"))]
        while stack:
            node = stack.pop()
            if node.get("pid"):
                found[node["pid"]] = node["rect"]
            stack += node.get("nodes", []) + node.get("floating_nodes", [])
        return found

    def open(self, argv, **more):
        proc = self.spawn(argv, **more)
        until(lambda: proc.pid in self.windows(), what=argv[0])
        return proc

    def do(self, *commands):
        """Mouse and keyboard, a command each (see stagehand). When each was done"""
        self.hands.stdin.write("".join(f"{command}\n" for command in commands))
        self.hands.stdin.flush()
        return [float(self.hands.stdout.readline().split()[0]) for _ in commands]

    def tap(self, key):
        return self.do(f"key {key} 1", f"key {key} 0")[0]

    def corners(self):
        """A bit of the lower left corner of each screen, where nothing else ever is. Not its edge, which grim blends at
        a scale that doesn't divide the screen"""
        found = []
        for width, height, scale, x, *_ in self.outputs_now():
            place = f"{x + 16},{height - 32} 8x8"
            ppm = self.output("grim", "-t", "ppm", "-s", "1", "-g", place, "-")
            found.append(Image.open(io.BytesIO(ppm)).convert("RGB").tobytes())
        return found

    def outputs_now(self):
        for output in json.loads(self.swaymsg("-t", "get_outputs")):
            rect = output["rect"]
            yield rect["width"], rect["height"], output["scale"], rect["x"]

    def filmed(self):
        """Whether every screen has the film over it, once"""
        def film(live):
            return [round(value * 0.75 + 64) for value in live]
        return all(max(abs(a - b) for a, b in zip(film(old), new)) <= 3 for old, new in zip(self.before, self.corners()))

    def frozen(self, *press):
        """Presses Print, or what is given instead, and waits until the screens are frozen"""
        time.sleep(0.05)
        self.before = self.corners()
        pressed = self.do(*press)[0] if press else self.tap(PRINT)
        until(self.filmed, what="the frozen screens")
        time.sleep(0.1)
        return pressed

    def live(self):
        until(lambda: self.corners() == self.before, what="the live screens")

    def files(self, folder=None):
        return sorted((folder or self.shots).glob("*.png"))

    def file(self, folder=None):
        """The one screenshot there is"""
        self.live()

        def whole():
            files = self.files(folder)
            return files and files[0].read_bytes().endswith(b"IEND\xaeB`\x82") and files
        files = until(whole, what="the file")
        time.sleep(0.2)
        assert len(self.files(folder)) == 1, f"{len(files)} files"
        return Image.open(files[0]).convert("RGB")


# How each is started, in a window of the compositor around it
COMPOSITORS = {
    "labwc": ["labwc", "-C", "RUN/labwc"],
    "river": ["river", "-c", "true"],
    "wayfire": ["wayfire", "-c", "RUN/wayfire.ini"],
    "hyprland": ["Hyprland", "-c", "RUN/hyprland.lua"],
    "cosmic": ["cosmic-comp"],
}


class Nested(Lab):
    """Another compositor on the whole of sway's one screen, and freezeshot in it. Mouse, keyboard and what is on the
    screen are still sway's, so every compositor is used and looked at in the same way, whatever it offers itself"""

    def __init__(self, name, size, scale, settings=None):
        super().__init__([(*size, 1, 0)], "for_window [app_id=.*] fullscreen enable", serve=False, settings=settings)
        self.log = f"{name}.log"
        (self.run / "labwc").mkdir()
        (self.run / "labwc/rc.xml").write_text(
            '<labwc_config><windowRules><windowRule identifier="*"><action name="ToggleFullscreen"/></windowRule>'
            "</windowRules></labwc_config>")
        (self.run / "wayfire.ini").write_text("[core]\nplugins = \nxwayland = false\n")
        (self.run / "hyprland.lua").write_text(f"""
            hl.monitor({{ output = "", mode = "{size[0]}x{size[1]}", position = "0x0", scale = {scale} }})
            hl.config({{ misc = {{ disable_hyprland_logo = true, disable_splash_rendering = true,
                                  disable_watchdog_warning = true }},
                         ecosystem = {{ no_update_news = true, no_donation_nag = true }} }})
        """)
        self.inner = self.env
        # Hyprland asks for a newer xdg-shell than sway has
        for each in (["labwc"] if name == "hyprland" else []) + [name]:
            self.inner = self.inner | {"WAYLAND_DISPLAY": self.nest(each)}
        until(self.randr, what=f"the screen of {name}")

        def scaled():
            subprocess.run(["wlr-randr", "--output", self.randr().split()[0], "--scale", str(scale)], env=self.inner,
                           capture_output=True)
            return re.search(rf"Scale: {scale}0*\n", self.randr())
        until(scaled, what=f"scale {scale}")  # Refused while the window still changes its size
        if name != "hyprland":  # In a window it doesn't tell its size, but the pictures do
            until(lambda: re.search(rf"{size[0]}x{size[1]} px.*current", self.randr()), what="the whole screen")
        self.serve(env=self.inner)

    def nest(self, name):
        there = set(self.run.glob("wayland-*"))
        self.spawn([arg.replace("RUN", str(self.run)) for arg in COMPOSITORS[name]], log=f"{name}.log",
                   env=self.inner | {"WLR_BACKENDS": "wayland", "COSMIC_BACKEND": "winit"})
        return until(lambda: next((path.name for path in set(self.run.glob("wayland-*")) - there
                                   if path.suffix != ".lock"), None), what=name)

    def randr(self):
        return subprocess.run(["wlr-randr"], env=self.inner, capture_output=True, text=True).stdout

    def frozen(self, *press):
        """There are no keys bound: freezeshot is started as the key would"""
        self.before = self.corners()
        self.spawn(["freezeshot", "save", str(self.shots)], env=self.inner, log="freezeshot.log")
        until(self.filmed, what="the frozen screen")
        time.sleep(0.1)


class Watch:
    """Every picture of a part of a screen, until it is stopped"""

    def __init__(self, lab, output, rect):
        self.raw = lab.run / f"watch-{output}-{rect[0]}-{rect[1]}-{time.monotonic_ns()}.raw"
        self.proc = lab.spawn([STAGEHAND, "watch", output, *map(str, rect), str(self.raw)], stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE, text=True, log="watch.log")
        self.frames = []  # (time, width, height, offset)
        self.offset = 0
        self.reader = threading.Thread(target=self.read, daemon=True)
        self.reader.start()
        until(lambda: self.frames, what="the first picture")

    def read(self):
        for line in self.proc.stdout:
            time_, width, height, stride, format_ = line.split()
            self.order = {"Argb8888": "BGRX", "Xrgb8888": "BGRX", "Abgr8888": "RGBX", "Xbgr8888": "RGBX"}[format_]
            size = int(stride) * int(height)
            self.frames.append((float(time_), int(width), int(height), self.offset))
            self.offset += size

    def stop(self):
        self.proc.stdin.close()
        self.reader.join()
        return self.frames

    def picture(self, frame):
        _, width, height, offset = frame
        with open(self.raw, "rb") as file:
            file.seek(offset)
            return Image.frombytes("RGB", (width, height), file.read(width * height * 4), "raw", self.order)


def stopwatch(picture, window, scale):
    """The time in the bars of a stopwatch whose window is there, in milliseconds"""
    left, top, width = (window["x"] * scale, window["y"] * scale, window["width"] * scale)
    bits = [picture.getpixel((int(left + (bit + 0.5) * width / 14), int(top + 10 * scale)))[0] > 127
            for bit in range(14)]
    return sum(bit << (13 - i) for i, bit in enumerate(bits))
