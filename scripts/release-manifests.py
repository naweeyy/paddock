#!/usr/bin/env python3
"""Write the files a release needs besides the builds, in the release folder:

- latest.json: the Mac app's update manifest (Tauri updater format);
- agent-windows.json: the Windows agent's, with each file's signature;
- install-mac.sh, install-windows.ps1, uninstall-windows.ps1: the one-command
  installers, pointed at this repository.

    scripts/release-manifests.py <dist> <owner/repo> <tag>
"""

import datetime
import json
import pathlib
import sys


def main() -> None:
    dist, repo, tag = pathlib.Path(sys.argv[1]), sys.argv[2], sys.argv[3]
    version = tag.removeprefix("v")
    base = f"https://github.com/{repo}/releases/download/{tag}"
    now = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")

    def sig(name: str) -> str:
        return (dist / f"{name}.sig").read_text().strip()

    # The app is universal: one archive for both Mac architectures.
    mac = {"signature": sig("paddock-macos.app.tar.gz"), "url": f"{base}/paddock-macos.app.tar.gz"}
    latest = {
        "version": version,
        "notes": f"https://github.com/{repo}/releases/tag/{tag}",
        "pub_date": now,
        "platforms": {"darwin-aarch64": mac, "darwin-x86_64": mac},
    }
    (dist / "latest.json").write_text(json.dumps(latest, indent=2) + "\n")

    agent = {
        "version": version,
        "files": [
            {"name": name, "url": f"{base}/{name}", "signature": sig(name)}
            for name in ("paddock-agent.exe", "paddock-tray.exe")
        ],
    }
    (dist / "agent-windows.json").write_text(json.dumps(agent, indent=2) + "\n")

    for name in ("install-mac.sh", "install-windows.ps1", "uninstall-windows.ps1"):
        script = pathlib.Path(__file__).with_name(name).read_text()
        (dist / name).write_text(script.replace("{{REPO}}", repo))


if __name__ == "__main__":
    main()
