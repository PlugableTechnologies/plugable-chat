"""Validate the complete release set before staging anything for publication."""
import hashlib
import os
from pathlib import Path
import re
import shutil
import subprocess


def expected(tag):
    if not re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+(-rc[0-9]+)?", tag):
        raise ValueError("invalid tag")
    version = tag[1:]
    base = "plugable-chat_" + version
    return {
        "windows": ("SHA256SUMS-windows.txt", {base+"_x64-setup.exe", base+"_x64_en-US.msi"}),
        "macos": ("SHA256SUMS-macos.txt", {base+"_aarch64.dmg"}),
        "linux": ("SHA256SUMS", {base+"_amd64.AppImage", base+"_amd64.deb",
                                 f"plugable-chat-{version}-1.x86_64.rpm"}),
    }


def verify(root, tag, attest):
    verified = []
    for platform, (manifest, packages) in expected(tag).items():
        folder = root / (platform + "-signed")
        names = packages | {manifest}
        if platform != "windows":
            names |= {n+".sigstore.json" for n in names}
        if {p.name for p in folder.iterdir()} != names:
            raise ValueError("wrong or incomplete files for " + platform)
        for name in sorted(names):
            path = folder / name
            if path.is_symlink() or not path.is_file() or not path.stat().st_size:
                raise ValueError("invalid package " + name)
            verified.append(path)
        lines = (folder / manifest).read_text(encoding="ascii").splitlines()
        checks = []
        for name in sorted(packages):
            path = folder / name
            checks.append(hashlib.sha256(path.read_bytes()).hexdigest()+"  "+name)
            attest(path)
        if sorted(lines) != sorted(checks):
            raise ValueError("checksum mismatch for " + platform)
    return verified


if __name__ == "__main__":
    repo = os.environ["GITHUB_REPOSITORY"]

    def provenance(path):
        subprocess.run(["gh", "attestation", "verify", str(path), "--repo", repo,
                        "--signer-workflow", repo+"/.github/workflows/release.yml",
                        "--source-digest", os.environ["GITHUB_SHA"],
                        "--source-ref", os.environ["GITHUB_REF"]], check=True)

    files = verify(Path("signed"), os.environ["GITHUB_REF_NAME"], provenance)
    Path("artifacts").mkdir()
    for file in files:
        shutil.copyfile(file, Path("artifacts") / file.name)
