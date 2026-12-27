"""Render the Homebrew formula from verified release archives."""

import argparse
import hashlib
from pathlib import Path
import re


TARGETS = {
    "macos": {"arm": "aarch64-apple-darwin", "intel": "x86_64-apple-darwin"},
    "linux": {
        "arm": "aarch64-unknown-linux-gnu",
        "intel": "x86_64-unknown-linux-gnu",
    },
}


def verified_digest(directory, archive):
    expected, filename = (directory / f"{archive}.sha256").read_text().split()
    if filename != archive or re.fullmatch(r"[a-f0-9]{64}", expected) is None:
        raise ValueError(f"Invalid checksum metadata for {archive}")
    digest = hashlib.sha256()
    with (directory / archive).open("rb") as source:
        for block in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(block)
    if digest.hexdigest() != expected:
        raise ValueError(f"Checksum mismatch for {archive}")
    return expected


def render(directory, repository, tag, local):
    if not re.fullmatch(r"[\w.-]+/[\w.-]+", repository):
        raise ValueError("Expected an owner/repository name")
    if not re.fullmatch(r"v\d+\.\d+\.\d+(?:-[A-Za-z0-9.-]+)?", tag):
        raise ValueError("Expected a version tag such as v1.0.0")
    homepage = f"https://github.com/{repository}"
    base_url = directory.resolve().as_uri() if local else f"{homepage}/releases/download/{tag}"
    lines = [
        "class Ember < Formula",
        '  desc "Local LLM prompt-cache proxy"',
        f'  homepage "{homepage}"',
        f'  version "{tag[1:]}"',
        '  license "MIT"',
        "",
    ]
    for platform, architectures in TARGETS.items():
        lines.append(f"  on_{platform} do")
        for architecture, target in architectures.items():
            archive = f"ember-{target}.tar.gz"
            digest = verified_digest(directory, archive)
            lines.extend([
                f"    on_{architecture} do",
                f'      url "{base_url}/{archive}"',
                f'      sha256 "{digest}"',
                "    end",
            ])
        lines.extend(["  end", ""])
    lines.extend([
        "  def install",
        '    bin.install "ember"',
        "  end",
        "",
        "  test do",
        '    assert_match "ember", shell_output("#{bin}/ember --version")',
        "  end",
        "end",
        "",
    ])
    return "\n".join(lines)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archives", type=Path)
    parser.add_argument("repository")
    parser.add_argument("tag")
    parser.add_argument("--local", action="store_true", help="Use local archives for an installation smoke test")
    args = parser.parse_args()
    print(render(args.archives, args.repository, args.tag, args.local), end="")
