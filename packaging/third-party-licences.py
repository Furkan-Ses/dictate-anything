"""Writes the licence texts that must ship with a release binary.

Usage: third-party-licences.py <target> <output file>
"""

import hashlib
import json
import pathlib
import subprocess
import sys
import time
import urllib.request


def download(url):
    for wait in (2, 5, 15, 30, None):
        try:
            with urllib.request.urlopen(url, timeout=60) as response:
                return response.read()
        except OSError:  # GitHub is busy now and then.
            if wait is None:
                raise
            time.sleep(wait)


target, output = sys.argv[1], sys.argv[2]
here = pathlib.Path(__file__).parent
meta = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target]))
used = {node["id"] for node in meta["resolve"]["nodes"]}
out = ["Third-party software in this program\n"]
for package in sorted(meta["packages"], key=lambda p: (p["name"], p["version"])):
    if package["id"] not in used or package["source"] is None:
        continue
    out.append(f"\n{'=' * 72}\n{package['name']} {package['version']}: {package['license']}\n"
               f"{package['repository'] or ''}\n")
    root = pathlib.Path(package["manifest_path"]).parent
    for file in sorted(root.iterdir()):
        if file.is_file() and file.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE")):
            out.append(f"\n--- {file.name}\n{file.read_text(encoding='utf-8', errors='replace')}")
# The speech library and ONNX Runtime are linked into the program; the icons are in the settings page.
# The last entries are for crates whose package has no licence file: dasp_sample, and the objc2 family
# (one text for all its versions; it only links to the MIT text, so that follows).
for line in (here / "native-licences.txt").read_text().splitlines():
    want, url = line.split()
    data = download(url)
    if hashlib.sha256(data).hexdigest() != want:
        sys.exit(f"checksum mismatch for {url}")
    out.append(f"\n{'=' * 72}\n{url}\n\n{data.decode('utf-8', errors='replace')}")
pathlib.Path(output).write_text("".join(out), encoding="utf-8")
