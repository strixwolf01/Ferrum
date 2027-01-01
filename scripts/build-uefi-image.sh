#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

LIMINE_TAG="v8.7.0-binary"
LIMINE_EFI_URL="https://raw.githubusercontent.com/limine-bootloader/limine/${LIMINE_TAG}/BOOTX64.EFI"
LIMINE_EFI_SHA256="51ca2b20ed14bbc678a396cdfb0c1d941acbc155cabebc9bfafabe4cdae1be73"

# D4: Reject conflicting RUSTFLAGS environment overrides before any build.
for var in RUSTFLAGS CARGO_ENCODED_RUSTFLAGS CARGO_TARGET_X86_64_UNKNOWN_NONE_RUSTFLAGS CARGO_BUILD_RUSTFLAGS; do
    if [[ -n "${!var+x}" ]]; then
        echo "error: conflicting env var $var is set" >&2
        exit 1
    fi
done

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
if [[ "$FEATURES" == "kernel-image" || "$FEATURES" == *"test-wp10-user"* || "$FEATURES" == *"test-wp13-fpu"* ]]; then
    python3 scripts/check-kernel-no-mmx.py --expected-llvm-major "${FERRUM_EXPECTED_LLVM_MAJOR:-23}" "$KERNEL_ELF"
else
    python3 scripts/check-kernel-no-mmx.py --allow-absent-allowlist --expected-llvm-major "${FERRUM_EXPECTED_LLVM_MAJOR:-23}" "$KERNEL_ELF"
fi

OUT_DIR="$repo_root/target/uefi"
CACHE_EFI="$OUT_DIR/BOOTX64-${LIMINE_TAG}.EFI"
ESP_IMG="$OUT_DIR/ferrum-esp.img"
mkdir -p "$OUT_DIR"

if [[ ! -f "$CACHE_EFI" ]]; then
    if [[ -f "/tmp/BOOTX64.EFI" ]]; then
        cp "/tmp/BOOTX64.EFI" "$CACHE_EFI"
    else
        tmp_efi="${CACHE_EFI}.tmp.$$"
        rm -f "$tmp_efi"
        curl -fsSL --retry 5 --retry-delay 2 --retry-connrefused "$LIMINE_EFI_URL" -o "$tmp_efi"
        mv -f "$tmp_efi" "$CACHE_EFI"
    fi
fi

echo "${LIMINE_EFI_SHA256}  ${CACHE_EFI}" | sha256sum -c -

rm -f "$ESP_IMG"
truncate -s 64M "$ESP_IMG"
mformat -i "$ESP_IMG" -F ::
mmd -i "$ESP_IMG" ::/EFI ::/EFI/BOOT ::/boot ::/boot/limine
mcopy -i "$ESP_IMG" "$CACHE_EFI" ::/EFI/BOOT/BOOTX64.EFI
# D4: Explicit Userspace build flags (never silently inherit Kernel-only code-model=kernel,
# and always preserve static relocation + no-redzone).
USER_RUSTFLAGS="-C link-arg=-T${repo_root}/crates/ferrum-rt/user.ld -C relocation-model=static -C no-redzone=yes"
if [[ "$FEATURES" == *"test-wp10-user"* || "$FEATURES" == *"test-wp13-fpu"* ]]; then
    RUSTFLAGS="$USER_RUSTFLAGS" cargo build --package ferrum-rt --bin ring3-integration-test --features user-bin --target x86_64-unknown-none --release --locked
    USER_ELF="$repo_root/target/x86_64-unknown-none/release/ring3-integration-test"
    python3 scripts/check-kernel-no-mmx.py --expected-llvm-major "${FERRUM_EXPECTED_LLVM_MAJOR:-23}" "$USER_ELF"
    mcopy -i "$ESP_IMG" "$USER_ELF" ::/boot/ring3-integration-test.elf
    LIMINE_TMP="$OUT_DIR/limine-wp10.conf"
    printf 'timeout: 0\n\n/Ferrum Kernel\n    protocol: limine\n    path: boot():/boot/kernel\n    module_path: boot():/boot/ring3-integration-test.elf\n' > "$LIMINE_TMP"
    mcopy -i "$ESP_IMG" "$LIMINE_TMP" ::/boot/limine/limine.conf
else
    RUSTFLAGS="$USER_RUSTFLAGS" cargo build --package ferrum-rt --bin diag-service --features user-bin --target x86_64-unknown-none --release --locked
    SVC_ELF="$repo_root/target/x86_64-unknown-none/release/diag-service"
    python3 scripts/check-kernel-no-mmx.py --expected-llvm-major "${FERRUM_EXPECTED_LLVM_MAJOR:-23}" "$SVC_ELF"
    mcopy -i "$ESP_IMG" "$SVC_ELF" ::/boot/diag-service.elf

    RUSTFLAGS="$USER_RUSTFLAGS" cargo build --package ferrum-rt --bin ferrum-shell --features user-bin --target x86_64-unknown-none --release --locked
    SHELL_ELF="$repo_root/target/x86_64-unknown-none/release/ferrum-shell"
    python3 scripts/check-kernel-no-mmx.py --expected-llvm-major "${FERRUM_EXPECTED_LLVM_MAJOR:-23}" "$SHELL_ELF"
    mcopy -i "$ESP_IMG" "$SHELL_ELF" ::/boot/ferrum-shell.elf

    if [[ -n "${FERRUM_CMDLINE:-}" ]]; then
        LIMINE_TMP="$OUT_DIR/limine-wp15.conf"
        printf 'timeout: 0\n\n/Ferrum Kernel\n    protocol: limine\n    path: boot():/boot/kernel\n    cmdline: %s\n    module_path: boot():/boot/diag-service.elf\n    module_path: boot():/boot/ferrum-shell.elf\n' "$FERRUM_CMDLINE" > "$LIMINE_TMP"
        mcopy -i "$ESP_IMG" "$LIMINE_TMP" ::/boot/limine/limine.conf
    else
        mcopy -i "$ESP_IMG" "$repo_root/boot/limine.conf" ::/boot/limine/limine.conf
    fi
fi
mcopy -i "$ESP_IMG" "$KERNEL_ELF" ::/boot/kernel

echo "UEFI ESP image built: $ESP_IMG"
sha256sum "$KERNEL_ELF" "$ESP_IMG"
