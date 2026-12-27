#!/bin/sh
set -eu

REPO="${EMBER_REPO:-ayoubzulfiqar/ember}"
VERSION="${EMBER_VERSION:-latest}"
INSTALL_DIR="${EMBER_INSTALL_DIR:-/usr/local/bin}"

OS="$(uname -s)"
ARCH="$(uname -m)"

case "$OS" in
  Linux)
    case "$ARCH" in
      x86_64|amd64) TARGET="x86_64-unknown-linux-gnu" ;;
      aarch64|arm64) TARGET="aarch64-unknown-linux-gnu" ;;
      *) echo "Unsupported Linux architecture: $ARCH" >&2; exit 1 ;;
    esac
    ;;
  Darwin)
    case "$ARCH" in
      x86_64|amd64) TARGET="x86_64-apple-darwin" ;;
      arm64|aarch64) TARGET="aarch64-apple-darwin" ;;
      *) echo "Unsupported macOS architecture: $ARCH" >&2; exit 1 ;;
    esac
    ;;
  *)
    echo "Unsupported OS: $OS (download binaries directly from GitHub Releases)" >&2
    exit 1
    ;;
esac

if [ "$VERSION" = "latest" ]; then
  BASE_URL="https://github.com/${REPO}/releases/latest/download"
else
  BASE_URL="https://github.com/${REPO}/releases/download/${VERSION}"
fi

ARCHIVE="ember-${TARGET}.tar.gz"
TMPDIR="$(mktemp -d)"
trap 'rm -rf "$TMPDIR"' EXIT

echo "Downloading ${ARCHIVE}..."
curl -fsSL "${BASE_URL}/${ARCHIVE}" -o "${TMPDIR}/${ARCHIVE}"
curl -fsSL "${BASE_URL}/${ARCHIVE}.sha256" -o "${TMPDIR}/${ARCHIVE}.sha256"

echo "Verifying checksum..."
(
  cd "$TMPDIR"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum -c "${ARCHIVE}.sha256"
  else
    shasum -a 256 -c "${ARCHIVE}.sha256"
  fi
)

tar -C "$TMPDIR" -xzf "${TMPDIR}/${ARCHIVE}"
if [ -w "$INSTALL_DIR" ]; then
  install -m 0755 "${TMPDIR}/ember" "${INSTALL_DIR}/ember"
else
  sudo install -m 0755 "${TMPDIR}/ember" "${INSTALL_DIR}/ember"
fi

echo ""
echo "Installed ember to ${INSTALL_DIR}/ember"
echo "Next steps:"
echo "  ember init"
echo "  ember serve"
echo "  ember doctor"
