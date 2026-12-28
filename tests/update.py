"""Exercise an update in a disposable HOME using only a local fake release."""
import hashlib
import io
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import tarfile
import tempfile

with tempfile.TemporaryDirectory() as root:
    home = Path(root)
    # macOS can return /var for an executable under /private/var.
    # Exercise an aliased parent directory on all platforms.
    alias = home / "alias"
    alias.symlink_to(home, target_is_directory=True)
    dest = alias / ".local/bin/labencio"
    dest.parent.mkdir(parents=True)
    shutil.copy2("target/release/labencio", dest)
    env = dict(os.environ, HOME=root, PATH=root + os.pathsep + os.environ["PATH"])
    for program, body in {"curl": """
case "$*" in
  *releases/latest) cat "$HOME/latest" ;;
  *) cat "$HOME/release.tar.gz" ;;
esac
""", "systemctl": "exit 0"}.items():
        stub = home / program
        stub.write_text("#!/bin/sh\n" + body)
        stub.chmod(0o755)
    arch = platform.machine().replace("arm64", "aarch64")
    target = arch + ("-apple-darwin" if platform.system() == "Darwin" else "-unknown-linux-gnu")
    prefix = "labencio-desktop" if os.environ.get("EDITION") == "desktop" else "labencio"
    name = f"{prefix}-v99.0.0-{target}"
    original = dest.read_bytes()

    def run(*args, ok=True):
        result = subprocess.run([dest, "update", *args], env=env, capture_output=True, timeout=15)
        assert (result.returncode == 0) == ok, result
        return result.stdout

    def prepare(version):
        archive = home / "release.tar.gz"
        with tarfile.open(archive, "w:gz") as tar:
            info = tarfile.TarInfo(name + "/labencio")
            body = f"#!/bin/sh\necho labencio {version}\n".encode()
            info.size = len(body)
            tar.addfile(info, io.BytesIO(body))
        digest = hashlib.sha256(archive.read_bytes()).hexdigest()
        asset = dict(name=name + ".tar.gz", digest="sha256:" + digest)
        (home / "latest").write_text(json.dumps(dict(
            tag_name="v99.0.0", draft=False, prerelease=False, assets=[asset])))
        return archive

    archive = prepare("99.0.0")
    assert b"99.0.0" in run("--check")
    assert dest.read_bytes() == original
    archive.write_bytes(b"bad download")
    run(ok=False)
    assert dest.read_bytes() == original
    prepare("98.0.0")
    run(ok=False)
    assert dest.read_bytes() == original
    prepare("99.0.0")
    assert b"Installed" in run()
    assert subprocess.check_output([dest, "--version"]).strip() == b"labencio 99.0.0"
