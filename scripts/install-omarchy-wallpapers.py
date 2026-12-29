"""Install the pinned Omarchy stills and a non-executable copy of the Linux sources."""

import hashlib
import json
import os
import subprocess
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from urllib.parse import quote


ROOT = Path.home() / "Library/Application Support/starter/wallpapers"
STILLS = "omarchy-themes-backgrounds"
REVISIONS = {
    STILLS: "dd7df777f360f78b803f7e5ca1c1bab36f773ddd",
    "omarchy": "ef1aa4b3645df75e92495aab53cd36d6dfdc2004",
}


def fetch(url):
    return subprocess.check_output([
        "curl", "--http1.1", "--fail", "--silent", "--show-error", "--location",
        "--retry", "3", "--connect-timeout", "15", "--max-time", "120", url,
    ])


def files():
    for repo, revision in REVISIONS.items():
        tree = json.loads(fetch(
            f"https://api.github.com/repos/omacom/{repo}/git/trees/{revision}?recursive=1"
        ))
        if tree["truncated"] or tree["sha"] != revision:
            raise RuntimeError(f"Incomplete or unexpected repository tree for {repo}")
        for item in tree["tree"]:
            name = item["path"]
            if item["type"] != "blob":
                continue
            if repo == STILLS:
                if name not in ("LICENSE", "README.md") and not name.endswith((".jpg", ".webp")):
                    continue
                folder = ROOT / "omarchy"
            else:
                if name not in (
                    "LICENSE", "manual/zh-CN/40-backgrounds.md",
                    "shell/Ui/BackgroundMedia.qml", "shell/services/BackgroundSwitch.qml",
                ) and not name.startswith(("bin/omarchy-theme-bg-", "shell/plugins/background/")):
                    continue
                folder = ROOT / ".upstream/omarchy"
            url = f"https://raw.githubusercontent.com/omacom/{repo}/{revision}/{quote(name)}"
            yield folder / name, url, item["sha"]


def install(entry):
    dest, url, expected = entry
    if not dest.resolve().is_relative_to(ROOT.resolve()):
        raise ValueError(f"Unexpected destination: {dest}")
    exists = dest.exists()
    data = dest.read_bytes() if exists else fetch(url)
    digest = hashlib.sha1(f"blob {len(data)}\0".encode() + data).hexdigest()
    if digest != expected:
        raise RuntimeError(f"Checksum mismatch, leaving {dest} untouched")
    if not exists:
        dest.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.NamedTemporaryFile(dir=dest.parent) as temp:
            temp.write(data)
            temp.flush()
            os.link(temp.name, dest)
    return dest.suffix in (".jpg", ".webp")


if __name__ == "__main__":
    with ThreadPoolExecutor(max_workers=6) as pool:
        count = sum(pool.map(install, files()))
    print(f"Verified {count} Omarchy wallpapers in {ROOT / 'omarchy'}")
