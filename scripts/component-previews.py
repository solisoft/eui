#!/usr/bin/env python3
"""Check the component catalogue. --render needs a running demo-app and snapshot."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
from textwrap import dedent

root = Path(__file__).resolve().parents[1]
catalogue = root / "www/app/views/home/components.json"
destination = root / "www/public/images/components"
controller = root / "examples/demo-app/app/controllers/showcase_controller.sl"
source = controller.read_text().split('match state["example"] {')[1].split('    _ =>')[0]
cases = dict(re.findall(r'^    "([a-z0-9_]+)" => (.*?),\n(?=    "|$)', source, re.S | re.M))
groups = json.loads(catalogue.read_text())
entries = [entry for group in groups for entry in group["entries"]]
if len(entries) != len(cases) or {e["id"] for e in entries} != cases.keys():
    raise SystemExit("Catalogue and showcase cases differ")

if f"{len(entries)} native examples" not in catalogue.with_name("components.html.slv").read_text():
    raise SystemExit("Incorrect example count in page header")

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--render", metavar="WS_ORIGIN", help="e.g. ws://127.0.0.1:5000")
parser.add_argument("--snapshot", default="snapshot")
parser.add_argument("--update-code", action="store_true")
args = parser.parse_args()
for entry in entries:
    name = entry["id"]
    first, _, tail = cases[name].partition("\n")
    entry["code"] = first + ("\n" + dedent(tail) if tail else "")
    if args.render:
        destination.mkdir(parents=True, exist_ok=True)
        url = f"{args.render}/_eui/session/showcase?example={name}"
        with tempfile.TemporaryDirectory() as output:
            subprocess.run([args.snapshot, output, "--soli", url, name, "400",
                            str(entry.get("height", 216)), "1.5"], check=True, timeout=30,
                           env=dict(os.environ, SNAPSHOT_PNG="1", EUI_ALLOW_INSECURE_LOOPBACK="1"))
            for theme in ("light", "dark"):
                filename = f"{name}-{theme}.png"
                (destination / filename).write_bytes((Path(output) / filename).read_bytes())
    digest = hashlib.sha256()
    for theme in ("light", "dark"):
        path = destination / f"{name}-{theme}.png"
        png = path.read_bytes()
        if png[:8] != b"\x89PNG\r\n\x1a\n" or int.from_bytes(png[20:24], "big") != entry.get("height", 216) * 1.5:
            raise SystemExit(f"Invalid image {path}")
        digest.update(png)
    entry["revision"] = digest.hexdigest()[:10]
data = json.dumps(groups, indent=2, ensure_ascii=False) + "\n"
if args.update_code or args.render:
    catalogue.write_text(data)
elif data != catalogue.read_text():
    raise SystemExit("Stale code examples. Run with --update-code")
print(f"{len(entries)} examples checked")
