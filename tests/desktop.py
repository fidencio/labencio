"""Offline smoke tests for a release build with the wallpaper feature."""
import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile
import xml.etree.ElementTree as ET

with tempfile.TemporaryDirectory() as work:
    home = Path(work)
    for name in ("config", "desktop", "inventory", "networks"):
        (home / (name + ".toml")).write_bytes(Path(name + ".example.toml").read_bytes())
    folder = home / "lab & maps"
    env = dict(os.environ, HOME=work, PATH=work, LABENCIO_CONFIG=str(home / "config.toml"))

    def render(ok=True):
        result = subprocess.run(
            ["target/release/labencio", "wallpaper", "--preview", folder],
            env=env, timeout=15, capture_output=True,
        )
        assert (result.returncode == 0) == ok, result.stderr
        data = json.loads((folder / "status.json").read_bytes())
        assert not data["online"]
        return {device["name"]: device for device in data["devices"]}

    devices = render()
    assert set(devices) == {"node", "router", "studio", "rack", "workstation"}
    assert all(d["rect"] and d["ping"] is None and not d["ssh"] for d in devices.values())
    # The topology, port table and local computer occupy separate click regions.
    def hits(name, x, y):
        left, top, right, bottom = devices[name]["rect"]
        return left <= x <= right and top <= y <= bottom

    assert hits("router", 1190, 151)
    assert hits("rack", 2160, 220)
    assert hits("studio", 1200, 313)
    assert hits("node", 427, 531)
    assert hits("workstation", 427, 1760)
    assert devices["node"]["port"] == 2
    assert devices["node"]["model"] == "Example server"
    frames = [Path(tag.text) for tag in ET.parse(folder / "live.xml").iter("from")]
    assert len(frames) == 2 and frames[0].read_bytes() != frames[1].read_bytes()
    for path in frames:
        assert struct.unpack(">II", path.read_bytes()[16:24]) == (3072, 1920)
    with (home / "inventory.toml").open("a") as out:
        out.write('\n[hosts.extra]\nip="10.52.0.12"\nuser="operator"\n')
    assert render()["extra"]["rect"]
    (home / "desktop.toml").write_text("refresh_seconds = 0")
    render(ok=False)
