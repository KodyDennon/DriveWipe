#!/usr/bin/env bash
#
# Exercises the NVMe firmware erase paths against QEMU's emulated NVMe
# controller, through the real kernel driver and NVME_IOCTL_ADMIN_CMD.
#
# The unit suite drives a scripted fake controller. This boots a small VM
# (the host's kernel plus a busybox initramfs carrying the drivewipe binary)
# with two emulated NVMe drives, one 512-byte and one 4096-byte formatted, and
# wipes them for real. QEMU implements Format NVM but not Sanitize or
# cryptographic erase, so those must be refused before anything is written.
#
# Needs: qemu-system-x86_64, a static busybox, zstd, cpio, and read access to
# the kernel image (usually root-only under /boot). /dev/kvm makes it fast but
# is optional.
#
#   scripts/test-nvme-qemu.sh [--bin PATH] [--kernel PATH] [--modules DIR]

set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BINARY="${DRIVEWIPE_BIN:-$ROOT_DIR/target/release/drivewipe}"
KVER="$(uname -r)"
KERNEL="/boot/vmlinuz-$KVER"
MODDIR="/lib/modules/$KVER"
NS_MB=64

while [ $# -gt 0 ]; do
    case "$1" in
        --bin)     BINARY="$2"; shift 2 ;;
        --kernel)  KERNEL="$2"; shift 2 ;;
        --modules) MODDIR="$2"; shift 2 ;;
        -h|--help) sed -n '2,17p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "unknown option: $1" >&2; exit 1 ;;
    esac
done

for tool in qemu-system-x86_64 busybox zstd cpio ldd modprobe sha256sum; do
    command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
[ -x "$BINARY" ] || { echo "no drivewipe binary at $BINARY" >&2; exit 1; }
[ -r "$KERNEL" ] || { echo "cannot read kernel $KERNEL (try sudo, or --kernel)" >&2; exit 1; }
BUSYBOX="$(command -v busybox)"
file -L "$BUSYBOX" 2>/dev/null | grep -q "statically linked" \
    || { echo "busybox must be statically linked (install busybox-static)" >&2; exit 1; }

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
R="$WORK/root"
mkdir -p "$R"/{bin,dev,proc,sys,tmp,mods}

# ── Initramfs ───────────────────────────────────────────────────────────────

cp "$BUSYBOX" "$R/bin/busybox"
cp "$BINARY" "$R/bin/drivewipe"
# The binary's shared libraries, at the paths the dynamic loader expects.
ldd "$BINARY" | grep -oE '/[^ ]+' | while read -r lib; do
    cp --parents -L "$lib" "$R/"
done

# The NVMe driver and its dependencies, in load order, decompressed so
# busybox insmod can read them.
: > "$R/mods/order"
# modprobe -d takes the root that contains lib/modules/<version>.
MODBASE="${MODDIR%/lib/modules/*}"
modprobe -S "$(basename "$MODDIR")" -d "${MODBASE:-/}" --show-depends nvme | awk '$1 == "insmod" { print $2 }' | while read -r ko; do
    name="$(basename "$ko")"
    case "$name" in
        *.zst) zstd -qdc "$ko" > "$R/mods/${name%.zst}"; name="${name%.zst}" ;;
        *.xz)  xz -dc "$ko" > "$R/mods/${name%.xz}"; name="${name%.xz}" ;;
        *)     cp "$ko" "$R/mods/$name" ;;
    esac
    echo "$name" >> "$R/mods/order"
done
grep -q '^nvme.ko$' "$R/mods/order" || {
    # Built into the kernel: nothing to load.
    : > "$R/mods/order"
}

cat > "$R/init" <<'INIT'
#!/bin/busybox sh
/bin/busybox --install -s /bin
mount -t proc proc /proc
mount -t sysfs sys /sys
mount -t devtmpfs dev /dev
mount -t tmpfs tmp /tmp
for m in $(cat /mods/order); do insmod "/mods/$m"; done
export HOME=/tmp PATH=/bin

i=0
while [ ! -b /dev/nvme1n1 ] && [ $i -lt 100 ]; do sleep 0.1; i=$((i + 1)); done

pass() { echo "RESULT PASS $1"; }
fail() { echo "RESULT FAIL $1"; }
image() { sha256sum "$1" | cut -d' ' -f1; }
lbs() { cat "/sys/block/$(basename "$1")/queue/logical_block_size"; }
wipe() { drivewipe wipe --device "$1" --method "$2" --force --yes-i-know-what-im-doing > "/tmp/$2.log" 2>&1; }
fill() { dd if=/dev/urandom of="$1" bs=1M status=none 2>/dev/null; sync; }

# The kernel probes NVMe controllers asynchronously, so nvme0 and nvme1 can
# come up in either order. Find each drive by the serial QEMU gave it.
by_serial() {
    for c in /sys/class/nvme/nvme*; do
        if [ "$(tr -d ' ' < "$c/serial")" = "$1" ]; then
            echo "/dev/$(basename "$c")n1"
            return
        fi
    done
}
NS512="$(by_serial DWQEMU512)"
NS4K="$(by_serial DWQEMU4K)"
[ -n "$NS512" ] && [ -n "$NS4K" ] && [ -b "$NS512" ] && [ -b "$NS4K" ] \
    && pass "both emulated NVMe namespaces appeared" \
    || { fail "NVMe namespaces did not appear"; ls /dev; echo RESULT DONE; poweroff -f; }

# Format with user-data erase: supported by QEMU, so it must complete, pass
# marker verification and claim Clear (never Purge).
fill $NS512
if wipe $NS512 nvme-format-user; then
    pass "nvme-format-user completed"
    grep -q "Clear" /tmp/nvme-format-user.log && pass "nvme-format-user reports Clear" \
        || { fail "nvme-format-user did not report Clear"; cat /tmp/nvme-format-user.log; }
    grep -qi "purge" /tmp/nvme-format-user.log && fail "nvme-format-user claimed Purge" \
        || pass "nvme-format-user did not claim Purge"
else
    fail "nvme-format-user failed"; tail -15 /tmp/nvme-format-user.log
fi

# Commands QEMU does not implement must be refused before any write.
for method in nvme-format-crypto nvme-sanitize-block nvme-sanitize-crypto \
              nvme-sanitize-overwrite nist-800-88-purge; do
    fill $NS512
    before=$(image $NS512)
    if wipe $NS512 $method; then
        fail "$method claimed success on a controller that cannot do it"
        tail -15 /tmp/$method.log
    else
        pass "$method refused"
    fi
    [ "$(image $NS512)" = "$before" ] && pass "$method left the drive untouched" \
        || { fail "$method wrote to the drive before refusing"; tail -15 /tmp/$method.log; }
done

# A 4096-byte namespace must keep its format through an NVMe Format.
fill $NS4K
before_lbs=$(lbs $NS4K)
if wipe $NS4K nvme-format-user; then
    pass "nvme-format-user completed on the 4 KiB namespace"
else
    fail "nvme-format-user failed on the 4 KiB namespace"; tail -15 /tmp/nvme-format-user.log
fi
[ "$before_lbs" = 4096 ] && [ "$(lbs $NS4K)" = 4096 ] \
    && pass "4 KiB namespace kept its 4096-byte format" \
    || fail "4 KiB namespace format changed ($before_lbs -> $(lbs $NS4K))"

# Hybrid NVMe method: the drive's sanitize is refused, Format succeeds, the
# overwrite passes run and verify, and the report states Clear.
fill $NS512
if wipe $NS512 drivewipe-secure-nvme; then
    pass "drivewipe-secure-nvme completed"
    grep -q "Clear" /tmp/drivewipe-secure-nvme.log && pass "drivewipe-secure-nvme reports Clear" \
        || { fail "drivewipe-secure-nvme did not report Clear"; tail -20 /tmp/drivewipe-secure-nvme.log; }
else
    fail "drivewipe-secure-nvme failed"; tail -20 /tmp/drivewipe-secure-nvme.log
fi

echo RESULT DONE
poweroff -f
INIT
chmod +x "$R/init"

( cd "$R" && find . | cpio -o -H newc --quiet ) | zstd -q -3 > "$WORK/initramfs.zst"

# ── Emulated drives and VM ──────────────────────────────────────────────────

truncate -s "${NS_MB}M" "$WORK/ns512.img" "$WORK/ns4k.img"

ACCEL=(-accel tcg)
[ -w /dev/kvm ] && ACCEL=(-accel kvm -cpu host)

echo "Booting $KERNEL with two emulated NVMe drives (${NS_MB} MiB each)"
timeout 900 qemu-system-x86_64 "${ACCEL[@]}" -m 1024 -smp 2 -nographic -no-reboot \
    -kernel "$KERNEL" -initrd "$WORK/initramfs.zst" \
    -append "console=ttyS0 panic=-1 rdinit=/init loglevel=3" \
    -drive "file=$WORK/ns512.img,if=none,id=ns512,format=raw" \
    -device "nvme,serial=DWQEMU512,drive=ns512,logical_block_size=512,physical_block_size=512" \
    -drive "file=$WORK/ns4k.img,if=none,id=ns4k,format=raw" \
    -device "nvme,serial=DWQEMU4K,drive=ns4k,logical_block_size=4096,physical_block_size=4096" \
    > "$WORK/console.log" 2>&1 || true

grep -a '^RESULT' "$WORK/console.log" | sed 's/^RESULT //' || true
PASS=$(grep -ac '^RESULT PASS' "$WORK/console.log" || true)
FAIL=$(grep -ac '^RESULT FAIL' "$WORK/console.log" || true)

if ! grep -aq '^RESULT DONE' "$WORK/console.log"; then
    echo "The VM did not finish its tests. Console tail:"
    tail -40 "$WORK/console.log"
    exit 1
fi
# Show what the failing wipes printed.
[ "$FAIL" -eq 0 ] || grep -av '^RESULT' "$WORK/console.log" | tail -60

echo
echo "  $PASS passed, $FAIL failed"
[ "$FAIL" -eq 0 ]
