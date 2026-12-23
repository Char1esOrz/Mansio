"""Sign the exact release metadata consumed by the macOS updater."""
import base64
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

version = sys.argv[1]
notes = sys.stdin.read().strip()
dist = Path("dist")
packages = {}
for arch in ("arm64", "x86_64"):
    path = dist / f"Mansio-{version}-macos-{arch}.zip"
    packages[arch] = {
        "size": path.stat().st_size,
        "sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
    }

payload = json.dumps(
    {"version": version, "notes": notes, "packages": packages},
    ensure_ascii=False, separators=(",", ":"),
).encode()
openssl = os.environ.get("OPENSSL", "openssl")
secret = os.environ.pop("MANSIO_UPDATE_KEY", None)
with tempfile.TemporaryDirectory() as tmp:
    message = Path(tmp) / "manifest"
    message.write_bytes(payload)
    if secret:
        key = Path(tmp) / "signing.pem"
        key.write_text(secret)
    else:
        key = Path.home() / ".config/mansio-release/update.pem"
    signature = Path(tmp) / "signature"
    args = [openssl, "pkeyutl", "-rawin", "-in", str(message)]
    subprocess.run(args + ["-sign", "-inkey", str(key), "-out", str(signature)], check=True)
    subprocess.run(args + ["-verify", "-pubin", "-inkey", "assets/update-public.pem",
                           "-sigfile", str(signature)], check=True)
    envelope = {"payload": payload.decode(), "signature": base64.b64encode(signature.read_bytes()).decode()}
    (dist / "Mansio-update.json").write_text(json.dumps(envelope, ensure_ascii=False))
