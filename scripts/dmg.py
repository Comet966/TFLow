"""Finder layout for the TFLow installer. Run dmgbuild from the project root."""
from pathlib import Path
import json

config = json.loads(Path("src-tauri/tauri.macos.conf.json").read_text())["bundle"]["macOS"]["dmg"]
files = ["src-tauri/target/release/bundle/macos/TFLow.app"]
symlinks = {"Applications": "/Applications"}
background = str(Path("src-tauri", config["background"]).resolve())
icon = "src-tauri/icons/icon.icns"
icon_locations = {
    name: (config[key]["x"], config[key]["y"])
    for name, key in [("TFLow.app", "appPosition"), ("Applications", "applicationFolderPosition")]
}
window_rect = ((200, 150), (config["windowSize"]["width"], config["windowSize"]["height"]))
icon_size = 110
text_size = 14
show_toolbar = show_sidebar = show_status_bar = show_pathbar = False
format = "UDZO"
