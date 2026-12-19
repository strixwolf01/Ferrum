#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

LIMINE_TAG="v8.7.0-binary"
LIMINE_EFI_URL="https://raw.githubusercontent.com/limine-bootloader/limine/${LIMINE_TAG}/BOOTX64.EFI"
LIMINE_EFI_SHA256="51ca2b20ed14bbc678a396cdfb0c1d941acbc155cabebc9bfafabe4cdae1be73"

PROFILE="${1:-debug}"
FEATURES="${FERRUM_KERNEL_FEATURES:-kernel-image}"
if [[ "$PROFILE" == "release" ]]; then
    cargo build --package ferrum-kernel --bin kernel --features "$FEATURES" --target x86_64-unknown-none --release --locked
    KERNEL_ELF="$repo_root/target/x86_64-unknown-none/release/kernel"
else
    cargo build --package ferrum-kernel --bin kernel --features "$FEATURES" --target x86_64-unknown-none --locked
    KERNEL_ELF="$repo_root/target/x86_64-unknown-none/debug/kernel"
fi

python3 scripts/check-kernel-elf.py "$KERNEL_ELF"

OUT_DIR="$repo_root/target/uefi"
CACHE_EFI="$OUT_DIR/BOOTX64-${LIMINE_TAG}.EFI"
ESP_IMG="$OUT_DIR/ferrum-esp.img"
mkdir -p "$OUT_DIR"

if [[ ! -f "$CACHE_EFI" ]]; then
    if [[ -f "/tmp/BOOTX64.EFI" ]]; then
        cp "/tmp/BOOTX64.EFI" "$CACHE_EFI"
    else
        curl -fsSL "$LIMINE_EFI_URL" -o "$CACHE_EFI"
    fi
fi

echo "${LIMINE_EFI_SHA256}  ${CACHE_EFI}" | sha256sum -c -

rm -f "$ESP_IMG"
truncate -s 64M "$ESP_IMG"
mformat -i "$ESP_IMG" -F ::
mmd -i "$ESP_IMG" ::/EFI ::/EFI/BOOT ::/boot ::/boot/limine
mcopy -i "$ESP_IMG" "$CACHE_EFI" ::/EFI/BOOT/BOOTX64.EFI
if [[ "$FEATURES" == *"test-wp10-user"* ]]; then
    USER_RUSTFLAGS="-C link-arg=-T${repo_root}/crates/ferrum-rt/user.ld -C relocation-model=static"
    if [[ "$PROFILE" == "release" ]]; then
        RUSTFLAGS="$USER_RUSTFLAGS" cargo build --package ferrum-rt --bin wp10-user --features user-bin --target x86_64-unknown-none --release --locked
        USER_ELF="$repo_root/target/x86_64-unknown-none/release/wp10-user"
    else
        RUSTFLAGS="$USER_RUSTFLAGS" cargo build --package ferrum-rt --bin wp10-user --features user-bin --target x86_64-unknown-none --locked
        USER_ELF="$repo_root/target/x86_64-unknown-none/debug/wp10-user"
    fi
    mcopy -i "$ESP_IMG" "$USER_ELF" ::/boot/wp10-user.elf
    LIMINE_TMP="$OUT_DIR/limine-wp10.conf"
    cp "$repo_root/boot/limine.conf" "$LIMINE_TMP"
    printf '\n    module_path: boot():/boot/wp10-user.elf\n' >> "$LIMINE_TMP"
    mcopy -i "$ESP_IMG" "$LIMINE_TMP" ::/boot/limine/limine.conf
else
    mcopy -i "$ESP_IMG" "$repo_root/boot/limine.conf" ::/boot/limine/limine.conf
fi
mcopy -i "$ESP_IMG" "$KERNEL_ELF" ::/boot/kernel

echo "UEFI ESP image built: $ESP_IMG"
sha256sum "$KERNEL_ELF" "$ESP_IMG"
