"""Sign a reviewed x64 installer on the signing host with Python 3 and OpenSSL 3."""
import argparse
import base64
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("version", help="Stable release number without a leading v")
    parser.add_argument("installer", type=Path)
    parser.add_argument("--key", type=Path, required=True, help="Local Ed25519 PEM file")
    parser.add_argument("--sha256", required=True, help="SHA-256 recorded by the build host")
    args = parser.parse_args()
    version = args.version
    if not re.fullmatch(r"(?:0|[1-9][0-9]{0,4})(?:\.(?:0|[1-9][0-9]{0,4})){2}", version):
        parser.error("Use a stable version such as 1.2.3")
    if any(int(n) > 65535 for n in version.split(".")):
        parser.error("Each version field must fit in 16 bits")
    setup = args.installer
    if setup.name != "ZP-control-Setup.exe" or not setup.is_file():
        parser.error("Expected ZP-control-Setup.exe")
    size = setup.stat().st_size
    if not 0 < size <= 256 * 1024 * 1024:
        parser.error("Unexpected installer size")
    digest = hashlib.sha256()
    with setup.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    sha256 = digest.hexdigest()
    if sha256 != args.sha256.lower():
        parser.error("The installer checksum does not match the reviewed build")

    statement = f"ZP-control/windows-x64/setup\n{version}\n{size}\n{sha256}\n"
    with tempfile.TemporaryDirectory() as work:
        payload = Path(work) / "statement"
        payload.write_bytes(statement.encode("ascii"))
        signature = subprocess.check_output([
            "openssl", "pkeyutl", "-sign", "-rawin", "-inkey", str(args.key), "-in", str(payload)
        ])
    if len(signature) != 64:
        parser.error("Expected an Ed25519 signature")
    manifest = dict(version=version, size=size, sha256=sha256,
                    signature=base64.b64encode(signature).decode("ascii"))
    with setup.with_name("update.json").open("xb") as file:
        file.write((json.dumps(manifest, indent=2) + "\n").encode("ascii"))


if __name__ == "__main__":
    main()
