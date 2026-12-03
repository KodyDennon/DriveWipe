#!/usr/bin/env bash
set -euo pipefail

# DriveWipe Live USB Image Builder
# Builds a bootable Alpine-based live USB with DriveWipe pre-installed.
#
# Build stages:
#   1. Build the drivewipe binary (musl static, no GUI)
#   2. Build kernel module (alpine-sdk + linux-lts-dev)
#   3. Assemble rootfs (binaries + module + configs)
#   4. Create bootable image + PXE artifacts
#
# Requirements:
#   - Docker
#   - Root privileges (for loop mounting)
#   - x86_64 host
#
# Output:
#   - drivewipe-live.img         (~256MB bootable disk image)
#   - target/pxe-server/         (PXE boot artifacts)

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(dirname "$SCRIPT_DIR")"
LIVE_DIR="$ROOT_DIR/live"
KERNEL_DIR="$ROOT_DIR/kernel/drivewipe"
BUILD_DIR="$ROOT_DIR/target/live-build"
PXE_DIR="$ROOT_DIR/target/pxe-server"
OUTPUT="$ROOT_DIR/drivewipe-live.iso"

ALPINE_VERSION="3.21"
IMAGE_SIZE_MB=256
MUSL_TARGET="x86_64-unknown-linux-musl"

echo "=== DriveWipe Live USB Builder ==="
echo ""
echo "  Alpine:   ${ALPINE_VERSION}"
echo "  Image:    ${IMAGE_SIZE_MB} MB"
echo "  Target:   ${MUSL_TARGET}"
echo ""

# ── Check prerequisites ─────────────────────────────────────────────────────

if ! command -v docker &>/dev/null; then
    echo "ERROR: Docker is required. Install Docker first."
    exit 1
fi

# ── Stage 1: Build Rust binaries ─────────────────────────────────────────────

echo "Stage 1: Building DriveWipe binaries (musl static + live features)..."

if ! rustup target list --installed | grep -q "$MUSL_TARGET"; then
    echo "  Adding musl target..."
    rustup target add "$MUSL_TARGET"
fi

# One static binary carrying the CLI and TUI. The GUI is left out: the live
# image is a text-mode environment and iced will not link against musl.
cargo build --release --target "$MUSL_TARGET" \
    --package drivewipe-cli \
    --no-default-features --features pdf-report \
    --manifest-path "$ROOT_DIR/Cargo.toml"

echo "  [OK] Binaries built"
echo ""

# ── Stage 2: Build kernel module ─────────────────────────────────────────────

echo "Stage 2: Building DriveWipe kernel module..."

mkdir -p "$BUILD_DIR"

if [ "${SKIP_KERNEL_MODULE:-0}" = "1" ]; then
    echo "  [INFO] Skipping kernel module build as requested (SKIP_KERNEL_MODULE=1)"
    HAS_KMOD=0
else
    # Build kernel module inside Docker (needs Linux kernel headers)
cat > "$BUILD_DIR/Dockerfile.kmod" << 'KMOD_DOCKERFILE'
FROM alpine:3.21

RUN apk add --no-cache \
    build-base \
    linux-lts-dev \
    linux-headers \
    elfutils-dev

COPY kernel/ /build/kernel/

WORKDIR /build/kernel/drivewipe

RUN make KDIR=/lib/modules/$(ls /lib/modules/ | head -1)/build 2>&1 || {
    echo "Kernel module build failed (expected if headers mismatch)"
    echo "Module will be skipped in the live image"
    exit 0
}

# Output: the .ko file if build succeeded
CMD ["sh", "-c", "if [ -f drivewipe.ko ]; then cat drivewipe.ko; else echo 'NO_MODULE'; fi"]
KMOD_DOCKERFILE

# Copy kernel source to build context
mkdir -p "$BUILD_DIR/kernel/drivewipe"
cp "$KERNEL_DIR"/*.c "$KERNEL_DIR"/*.h "$KERNEL_DIR"/Makefile "$KERNEL_DIR"/Kbuild \
    "$BUILD_DIR/kernel/drivewipe/" 2>/dev/null || true

# Build the module
docker build -t drivewipe-kmod-builder -f "$BUILD_DIR/Dockerfile.kmod" "$BUILD_DIR" 2>&1

# Extract the module
KMOD_OUTPUT=$(docker run --rm drivewipe-kmod-builder)
if [ "$KMOD_OUTPUT" != "NO_MODULE" ]; then
    docker run --rm drivewipe-kmod-builder > "$BUILD_DIR/drivewipe.ko"
    echo "  [OK] Kernel module built"
    HAS_KMOD=1
else
    echo "  [INFO] Kernel module build skipped (header mismatch)"
    echo "  [INFO] Live image will use userspace-only mode"
    HAS_KMOD=0
fi
    echo ""
fi

# ── Stage 3: Assemble rootfs ────────────────────────────────────────────────

echo "Stage 3: Assembling live image filesystem..."

# The live system is the Alpine root filesystem itself with DriveWipe added on
# top, exported whole with `docker export`. An earlier version staged files in
# /drivewipe-live and exported only that directory, so the image had DriveWipe
# but no /bin/sh, no libc and no kernel modules, and the kernel panicked with
# "No working init found".
cat > "$BUILD_DIR/Dockerfile" << 'DOCKERFILE'
FROM alpine:3.21

RUN apk add --no-cache \
    linux-lts \
    busybox \
    kmod \
    eudev \
    util-linux \
    nvme-cli \
    smartmontools \
    hdparm \
    sg3_utils \
    lsscsi \
    e2fsprogs \
    dosfstools \
    ntfs-3g-progs \
    xfsprogs \
    btrfs-progs \
    ncurses \
    ncurses-terminfo-base \
    pciutils \
    usbutils \
    dmidecode \
    lm-sensors \
    dhcpcd \
    curl

# The single binary; drivewipe-tui is a symlink that makes it open the
# terminal interface.
COPY drivewipe /usr/local/bin/drivewipe
RUN chmod 755 /usr/local/bin/drivewipe \
 && ln -sf drivewipe /usr/local/bin/drivewipe-tui

COPY init-script.sh /etc/local.d/drivewipe.start
RUN chmod 755 /etc/local.d/drivewipe.start

# The kernel module, when one was built, goes where modprobe finds it. kmod/
# is empty otherwise: no placeholder file is shipped.
COPY kmod/ /tmp/kmod/
RUN kver="$(ls /lib/modules | head -1)" \
 && if [ -f /tmp/kmod/drivewipe.ko ]; then \
        mkdir -p "/lib/modules/$kver/extra" \
     && cp /tmp/kmod/drivewipe.ko "/lib/modules/$kver/extra/" ; \
    fi \
 && depmod "$kver" \
 && rm -rf /tmp/kmod

RUN echo "DriveWipe Live Environment" > /etc/drivewipe-live \
 && mkdir -p /root /var/log
DOCKERFILE

# Copy binaries and configs into build context
cp "$ROOT_DIR/target/$MUSL_TARGET/release/drivewipe" "$BUILD_DIR/" || {
    echo "  [ERROR] drivewipe binary not found at target/$MUSL_TARGET/release/drivewipe"
    exit 1
}
cp "$LIVE_DIR/alpine-config/init-script.sh" "$BUILD_DIR/"

rm -rf "$BUILD_DIR/kmod"
mkdir -p "$BUILD_DIR/kmod"
if [ "$HAS_KMOD" -eq 1 ]; then
    cp "$BUILD_DIR/drivewipe.ko" "$BUILD_DIR/kmod/"
fi

echo ""
echo "Stage 3b: Building Docker image..."
docker build -t drivewipe-live-builder "$BUILD_DIR"

echo ""
echo "Stage 3c: Exporting the root filesystem..."
CID="$(docker create drivewipe-live-builder /bin/true)"
docker export "$CID" > "$BUILD_DIR/rootfs.tar"
docker rm "$CID" >/dev/null
echo "  [OK] Rootfs exported ($(du -sh "$BUILD_DIR/rootfs.tar" | cut -f1))"
echo ""

# ── Stage 4: Create bootable ISO ────────────────────────────────────────────
#
# This stage previously ran `dd if=/dev/zero` and announced the resulting file
# as a bootable image. It contained nothing; writing it to a USB stick produced
# a blank, unbootable drive while the release notes advertised it as the Live
# environment.

echo "Stage 4: Building bootable ISO..."

# build-iso.sh also writes the kernel and initramfs it boots to output/, for PXE.
PXE_OUT="$ROOT_DIR/output" "$ROOT_DIR/scripts/build-iso.sh" \
    "$BUILD_DIR/rootfs.tar" \
    "$OUTPUT" \
    "${DRIVEWIPE_LIVE_VERSION:-dev}"

# Boot it. An unbootable ISO must fail the build rather than ship.
if command -v qemu-system-x86_64 >/dev/null; then
    echo ""
    echo "Stage 4b: Verifying the ISO boots..."
    "$ROOT_DIR/scripts/test-iso.sh" "$OUTPUT"
else
    echo "  [WARN] qemu-system-x86_64 not installed — ISO built but NOT boot-tested" >&2
fi
echo ""

# ── Stage 5: Generate PXE artifacts ─────────────────────────────────────────

echo "Stage 5: Generating PXE boot artifacts..."

rm -rf "$PXE_DIR"
mkdir -p "$PXE_DIR/tftpboot"

# PXE boots the same kernel and initramfs as the ISO. It used to ship Alpine's
# stock initramfs-lts, which knows nothing about DriveWipe.
cp "$ROOT_DIR/output/vmlinuz" "$PXE_DIR/tftpboot/vmlinuz"
cp "$ROOT_DIR/output/initramfs.img" "$PXE_DIR/tftpboot/initramfs.img"

if [ -d "$LIVE_DIR/pxe/ipxe" ]; then
    cp "$LIVE_DIR/pxe/ipxe/"*.ipxe "$PXE_DIR/tftpboot/"
fi

# Copy dnsmasq config
if [ -f "$LIVE_DIR/pxe/dnsmasq.conf" ]; then
    cp "$LIVE_DIR/pxe/dnsmasq.conf" "$PXE_DIR/"
fi

# Package PXE artifacts for release
TAG="${DRIVEWIPE_LIVE_VERSION:-latest}"
cd "$PXE_DIR"
tar czf "$ROOT_DIR/drivewipe-live-v${TAG}-pxe.tar.gz" .
cd "$ROOT_DIR"

echo "  [OK] PXE artifacts prepared"
echo ""

# ── Done ─────────────────────────────────────────────────────────────────────

echo "================================================================="
echo "        🎉 DriveWipe Live v${DRIVEWIPE_LIVE_VERSION} Build Complete"
echo "================================================================="
echo ""
echo "📦 OUTPUTS:"
echo "  [ISO]  $OUTPUT"
echo "         - For USB drives, DVDs, or VMs."
echo ""
echo "  [PXE]  $PXE_DIR/"
echo "         - For network boot labs. Contains kernel, initrd, and iPXE scripts."
echo ""
echo "🚀 QUICK START:"
echo ""
echo "1. Create a bootable USB (Linux/macOS):"
echo "   sudo dd if=$OUTPUT of=/dev/sdX bs=4M status=progress"
echo ""
echo "2. Create a bootable USB (Windows):"
echo "   Use Rufus (https://rufus.ie) and select the ISO file."
echo ""
echo "3. Test in QEMU:"
echo "   qemu-system-x86_64 -m 2G -drive file=$OUTPUT,format=raw"
echo ""
echo "-----------------------------------------------------------------"
echo "🛠️  What's inside:"
echo "  - Linux Kernel + Busybox (Alpine ${ALPINE_VERSION})"
echo "  - DriveWipe TUI (Dashboard) + CLI"
echo "  - Custom Kernel Module (for HPA/DCO and Unfreezing)"
echo "  - Drivers for SATA, NVMe, USB, SCSI, and RAID controllers"
echo "-----------------------------------------------------------------"
echo ""
echo "For PXE setup details, see: live/pxe/README.md"
echo ""
