# dmgbuild settings for the drag-to-Applications disk image:
#   uvx dmgbuild==2.0.0 -s installer/macos/dmg_settings.py -D app=path/to/Flint.app Flint out.dmg
# Run from the repo root: dmgbuild gives no __file__, so the art paths are relative to it.
# The art comes from installer/make_art.py; background@2x.png is picked up next to background.png.
import os.path

app = defines["app"]  # noqa: F821, dmgbuild passes -D values in
art = defines.get("art", "installer/macos/art")  # noqa: F821

format = "ULFO"
files = [app]
symlinks = {"Applications": "/Applications"}
icon = os.path.join(art, "Flint.icns")
background = os.path.join(art, "background.png")

show_status_bar = False
show_tab_view = False
show_toolbar = False
show_pathbar = False
show_sidebar = False
window_rect = ((200, 200), (660, 432))  # 400 of background plus the 32pt title bar of macOS 26
default_view = "icon-view"
show_icon_preview = False
arrange_by = None
icon_size = 128
text_size = 13
icon_locations = {
    os.path.basename(app): (170, 172),
    "Applications": (490, 172),
}
