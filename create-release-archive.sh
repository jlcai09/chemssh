#!/usr/bin/env bash
set -euo pipefail

# ChemSSH Rust Release Archive Script
# Builds the Rust backend (`chemssh`) and Vue frontend (`frontend/dist`).
# Version is read from Cargo.toml ([workspace.package].version).

VERSION=$(
    sed -n 's/^version[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' Cargo.toml | head -n 1
)

if [ -z "$VERSION" ]; then
    echo "Error: Could not read version from Cargo.toml"
    exit 1
fi

OUTPUT_DIR=${1:-"release"}
RELEASE_NAME="chemssh-${VERSION}"

copy_if_exists() {
    local source=$1
    local target=$2

    if [ -e "$source" ]; then
        cp -R "$source" "$target"
    fi
}

echo "=== Creating ChemSSH Rust Release Archive ==="
echo "Version: ${VERSION} (from Cargo.toml)"
echo ""

if ! command -v zip >/dev/null 2>&1; then
    echo "Error: zip is required to create ${RELEASE_NAME}.zip"
    exit 1
fi

echo "Step 1: Building frontend..."
(
    cd frontend
    if ! command -v pnpm >/dev/null 2>&1; then
        echo "Error: pnpm was not found in PATH (install it from https://pnpm.io/installation)"
        exit 1
    fi
    pnpm install --frozen-lockfile
    pnpm run build
)

if [ ! -f "frontend/dist/index.html" ]; then
    echo "Error: frontend/dist/index.html was not created"
    exit 1
fi

echo ""
echo "Step 2: Building Rust server..."
cargo build --release --bin chemssh

if [ ! -x "target/release/chemssh" ]; then
    echo "Error: target/release/chemssh was not created"
    exit 1
fi

echo ""
echo "Step 3: Staging release files..."
mkdir -p "$OUTPUT_DIR"
OUTPUT_DIR_ABS=$(cd "$OUTPUT_DIR" && pwd)
PACKAGE_DIR="${OUTPUT_DIR_ABS}/${RELEASE_NAME}"

case "$PACKAGE_DIR" in
    "$OUTPUT_DIR_ABS"/chemssh-*)
        rm -rf "$PACKAGE_DIR"
        ;;
    *)
        echo "Error: Refusing to clean unexpected package directory: $PACKAGE_DIR"
        exit 1
        ;;
esac

mkdir -p "$PACKAGE_DIR"

cp target/release/chemssh "$PACKAGE_DIR/chemssh"
cp config.yaml "$PACKAGE_DIR/"
cp README.md "$PACKAGE_DIR/"
cp README.zh-CN.md "$PACKAGE_DIR/"
copy_if_exists LICENSE "$PACKAGE_DIR/"

if [ -d docs ]; then
    mkdir -p "$PACKAGE_DIR/docs"
    find docs -maxdepth 1 -type f -name "*.md" -exec cp {} "$PACKAGE_DIR/docs/" \;
fi

copy_if_exists plugins "$PACKAGE_DIR/"

mkdir -p "$PACKAGE_DIR/frontend"
cp -R frontend/dist "$PACKAGE_DIR/frontend/"

echo ""
echo "Step 4: Creating archives..."
rm -f "${OUTPUT_DIR_ABS}/${RELEASE_NAME}.tar.gz" \
    "${OUTPUT_DIR_ABS}/${RELEASE_NAME}.zip"
tar -czf "${OUTPUT_DIR_ABS}/${RELEASE_NAME}.tar.gz" -C "$OUTPUT_DIR_ABS" "$RELEASE_NAME"
(
    cd "$OUTPUT_DIR_ABS"
    zip -r -q "${RELEASE_NAME}.zip" "$RELEASE_NAME"
)

TAR_SHA=$(sha256sum "${OUTPUT_DIR_ABS}/${RELEASE_NAME}.tar.gz" | awk '{print $1}')
ZIP_SHA=$(sha256sum "${OUTPUT_DIR_ABS}/${RELEASE_NAME}.zip" | awk '{print $1}')

cat > "${OUTPUT_DIR_ABS}/latest.json" <<EOF
{
  "version": "${VERSION}",
  "tag": "v${VERSION}",
  "runtime": "rust",
  "deps_fingerprint": "rust-binary",
  "files": [
    {
      "name": "${RELEASE_NAME}.tar.gz",
      "sha256": "${TAR_SHA}"
    },
    {
      "name": "${RELEASE_NAME}.zip",
      "sha256": "${ZIP_SHA}"
    }
  ]
}
EOF

echo ""
echo "=== Release Archive Created! ==="
du -h "${OUTPUT_DIR_ABS}/${RELEASE_NAME}.tar.gz" "${OUTPUT_DIR_ABS}/${RELEASE_NAME}.zip"
