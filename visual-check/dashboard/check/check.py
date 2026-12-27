"""Compares the built screens with the samples: python3 check.py [--samples-only]

Needs: `cargo build --release` in the repository, PTEST_SO (the ptest extension), NODE_PATH (a directory that
has playwright-core), CHROME (a Chromium executable). Writes ../evidence/. Projects go under target/.
"""
import json
import os
from pathlib import Path
import subprocess
import sys

import projects

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
WORK = ROOT / "target/dashboard-check"
PTEST = ROOT / "target/release/ptest"


def main():
    names = ["list-dir", "list-top", "list-filter", "list-huge", "list-huge-dir", "file-nothing-selected",
             "file-mutants-on", "file-mutants-off", "file-line-selected", "file-stale"]
    urls, servers = dict.fromkeys(names), []
    try:
        if "--samples-only" not in sys.argv:
            subprocess.run(["cargo", "build", "--release", "--manifest-path", HERE / "mutants/Cargo.toml",
                            "--target-dir", WORK / "tool"], check=True)
            tool = WORK / "tool/release/dashboard-check-mutants"
            real = {path: tuple(n) for path, n in json.loads((HERE / "files.json").read_text()).items()}
            extension = Path(os.environ["PTEST_SO"]).resolve()
            base = {}
            for name, files, stale in (("real", real, False), ("stale", real, True), ("huge", None, False)):
                root = WORK / name
                if "--reuse" not in sys.argv or not root.exists():
                    projects.make(root, files or projects.synthetic(), extension, PTEST, tool, stale)
                server = subprocess.Popen([PTEST, "dashboard"], cwd=root, stdout=subprocess.PIPE, text=True)
                servers.append(server)
                base[name] = server.stdout.readline().removeprefix("Dashboard: ").strip()
            file = "file?path=" + projects.SHOWN
            urls = {
                "list-dir": base["real"],
                "list-top": base["real"] + "?dir=app/Services",
                "list-filter": base["real"] + "?dir=app&filter=controllers/",
                "list-huge": base["huge"],
                "list-huge-dir": base["huge"] + "?dir=app/Entities",
                **{name: base["real"] + file for name in names if name.startswith("file-")},
                "file-stale": base["stale"] + file,
            }
        subprocess.run(["node", HERE / "shoot.mjs", HERE.parent / "evidence", HERE.parent / "sample",
                        json.dumps(urls)], check=True)
    finally:
        for server in servers:
            server.terminate()


main()
