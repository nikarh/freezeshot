"""The window in the recordings: a list of a trip's days, with a menu"""

import gi

gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, Gio, Gtk  # noqa: E402

CSS = """
window { background: #1e1f29; color: #e6e8ef; border-radius: 14px; font: 15px "Noto Sans"; }
.bar { background: #262835; padding: 10px 14px; border-radius: 14px 14px 0 0; }
.bar .title { font-weight: 600; }
.bar button { background: #343748; color: #e6e8ef; border: none; box-shadow: none; border-radius: 8px; padding: 6px 14px; }
.row { padding: 15px 22px; border-bottom: 1px solid #2a2c3a; }
.day { color: #bd93f9; font-weight: 600; }
.note { color: #9297ad; }
.done { background: #2f4a3c; color: #7ee0a4; border-radius: 9px; padding: 3px 12px; font-size: 13px; }
.open { background: #4a3f2c; color: #f0c674; border-radius: 9px; padding: 3px 12px; font-size: 13px; }
popover > contents { background: #2b2e3d; color: #e6e8ef; border-radius: 12px; border: 1px solid #454a61; padding: 6px; }
popover modelbutton { padding: 9px 16px; border-radius: 7px; min-width: 190px; }
popover modelbutton:hover { background: #44475a; }
"""
ROWS = [
    ("Mon", "Ferry to Hiiumaa", "Cabin 214, leaves 08:30", "Booked"),
    ("Tue", "Kõpu lighthouse", "Open from ten, 36 m up", "Booked"),
    ("Wed", "Cycling to Sõru", "28 km along the coast", "Open"),
    ("Thu", "Boat to the islets", "Only if the wind is below 8 m/s", "Open"),
    ("Fri", "Kärdla and home", "Bus 14:10, ferry 16:00", "Booked"),
]


def label(text, name, **more):
    return Gtk.Label(label=text, css_classes=[name], xalign=0, **more)


def activate(app):
    style = Gtk.CssProvider()
    style.load_from_string(CSS)
    Gtk.StyleContext.add_provider_for_display(Gdk.Display.get_default(), style, 800)
    window = Gtk.ApplicationWindow(application=app, title="Trip", decorated=False,
                                   default_width=760, default_height=480)
    menu = Gio.Menu()
    for text in ("Share the plan…", "Copy as text", "Print", "Duplicate", "Move to archive"):
        menu.append(text, "app.none")
    bar = Gtk.Box(css_classes=["bar"])
    bar.append(label("Five days on the islands", "title", hexpand=True))
    bar.append(Gtk.MenuButton(label="Menu", menu_model=menu, always_show_arrow=False))
    box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
    box.append(bar)
    for day, what, note, state in ROWS:
        row = Gtk.Box(css_classes=["row"], spacing=20)
        row.append(label(day, "day", width_chars=4))
        texts = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, hexpand=True, spacing=2)
        texts.append(label(what, "what"))
        texts.append(label(note, "note"))
        row.append(texts)
        row.append(label(state, "done" if state == "Booked" else "open", valign=Gtk.Align.CENTER))
        box.append(row)
    window.set_child(box)
    window.present()


app = Gtk.Application(application_id="net.example.trip", flags=Gio.ApplicationFlags.NON_UNIQUE)
app.connect("startup", lambda app: app.add_action(Gio.SimpleAction(name="none")))
app.connect("activate", activate)
app.run()
