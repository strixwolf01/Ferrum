#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
ESP_IMG="$repo_root/target/uefi/ferrum-esp.img"

if ! command -v qemu-system-x86_64 >/dev/null 2>&1; then
    echo "ERROR: qemu-system-x86_64 is not installed on this host." >&2
    exit 1
fi

OVMF_CODE=""
for candidate in \
    /usr/share/OVMF/OVMF_CODE.fd \
    /usr/share/OVMF/OVMF_CODE_4M.fd \
    /usr/share/edk2/ovmf/OVMF_CODE.fd \
    /usr/share/qemu/OVMF.fd; do
    if [[ -f "$candidate" ]]; then
        OVMF_CODE="$candidate"
        break
    fi
done

if [[ -z "$OVMF_CODE" ]]; then
    echo "ERROR: OVMF firmware (OVMF_CODE.fd) not found on this host." >&2
    exit 1
fi

if [[ ! -f "$ESP_IMG" ]]; then
    bash "$repo_root/scripts/build-uefi-image.sh"
fi

echo "QEMU: $(qemu-system-x86_64 --version | head -n 1)"
echo "OVMF: $OVMF_CODE"

exec qemu-system-x86_64 \
    -machine q35 \
    -cpu qemu64 \
    -m 256M \
    -drive if=pflash,format=raw,readonly=on,file="$OVMF_CODE" \
    -drive format=raw,file="$ESP_IMG" \
    -serial stdio \
    -display none \
    -no-reboot
