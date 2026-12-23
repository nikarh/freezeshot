"""How long a screenshot takes with freezeshot and with the tools it stands in for, seen from outside: when the overlay
to select on is on every screen, and when the file is there after the button is let go.

Two 4K screens and a laptop's, in a headless sway, with a wallpaper and nothing that moves. The ways take turns, so what
else the machine does hits all alike.

Usage (in the container): bench.py [--hz 60] [--runs 5]
"""

import argparse
import statistics
import time

from lab import PRINT, Lab, Watch, now, until
from run import paper

GRIM = 'grim -g "$(slurp -d)" $FILE'
WAYS = {
    "slurp, grim": GRIM,
    "wayfreeze, slurp, grim": f"wayfreeze --hide-cursor --after-freeze-cmd '{GRIM}; killall wayfreeze'",
    # `serve` only does what is saved to its own folder
    "freezeshot": "freezeshot save $OTHER",
    "freezeshot, with serve": "freezeshot save $DIR",
}


def screens(hz):
    return [(3840, 2160, f"1.2 mode --custom 3840x2160@{hz}Hz", 0),
            (3840, 2160, f"1.2 mode --custom 3840x2160@{hz}Hz", 3200),
            (2560, 1600, f"1.4 mode --custom 2560x1600@{hz}Hz", 6400)]


def once(lab, command):
    other = lab.run / "other"
    other.mkdir(exist_ok=True)
    for file in lab.files() + lab.files(other):
        file.unlink()
    script = lab.run / "shot.sh"
    script.write_text(f"FILE={lab.shots}/shot.png\nDIR={lab.shots}\nOTHER={other}\nexport FILE\n{command}\n")
    lab.do("move 2000 1500")
    watches = [Watch(lab, f"HEADLESS-{i + 1}", (16, 900, 8, 8)) for i in range(3)]
    before = [watch.picture(watch.frames[0]).getpixel((4, 4)) for watch in watches]
    time.sleep(0.15)
    pressed = lab.tap(PRINT)
    time.sleep(0.5)
    shown = []
    for watch, old in zip(watches, before):
        film = [round(value * 0.75 + 64) for value in old]
        frames = watch.stop()
        shown.append(next(frame[0] for frame in frames if frame[0] > pressed and all(
            abs(a - b) <= 3 for a, b in zip(film, watch.picture(frame).getpixel((4, 4))))))
    released = lab.do("move 400 300", "down", "move 700 500", "move 1200 900", "sleep 50", "up")[-1]

    def whole():
        files = lab.files() + lab.files(other)
        return files and files[0].read_bytes().endswith(b"IEND\xaeB`\x82")
    until(whole, what="the file")
    saved = now()
    time.sleep(0.25)
    return max(shown) - pressed, saved - released


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--hz", type=int, default=60)
    parser.add_argument("--runs", type=int, default=5)
    args = parser.parse_args()
    results = {way: [] for way in WAYS}
    with Lab(screens(args.hz), command="sh $XDG_RUNTIME_DIR/shot.sh") as lab:
        paper(lab)
        for run in range(args.runs + 1):
            for way, command in WAYS.items():
                measured = once(lab, command)
                if run:  # The first reads the programs from the disk, and sway gets to know the memory of `serve`
                    results[way].append(measured)
    print(f"\n{args.hz} Hz, {args.runs} runs, median (fastest to slowest) in ms\n")
    print("| | overlay on every screen | saved after letting go |\n|---|---|---|")
    for way, runs in results.items():
        cells = [f"{statistics.median(column):.0f} ({min(column):.0f} to {max(column):.0f})" for column in zip(*runs)]
        print(f"| {way} | " + " | ".join(cells) + " |")


if __name__ == "__main__":
    main()
