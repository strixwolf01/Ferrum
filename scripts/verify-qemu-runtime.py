#!/usr/bin/env python3
"""Reproducible QEMU/OVMF runtime verification for Ferrum WP-02."""

from __future__ import annotations

import os
import re
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
OVMF_CANDIDATES = [
    "/usr/share/OVMF/OVMF_CODE.fd",
    "/usr/share/OVMF/OVMF_CODE_4M.fd",
    "/usr/share/edk2/ovmf/OVMF_CODE.fd",
    "/usr/share/qemu/OVMF.fd",
]


def find_ovmf() -> str:
    for path in OVMF_CANDIDATES:
        if Path(path).is_file():
            return path
    raise SystemExit("OVMF firmware (OVMF_CODE.fd) not found")


def build_image(features: str) -> Path:
    env = os.environ.copy()
    env["FERRUM_KERNEL_FEATURES"] = features
    subprocess.run(
        ["bash", str(REPO_ROOT / "scripts" / "build-uefi-image.sh"), "debug"],
        cwd=REPO_ROOT,
        env=env,
        check=True,
    )
    return REPO_ROOT / "target" / "uefi" / "ferrum-esp.img"


def hmp_cmd(sock_path: Path, cmd: str) -> str:
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
        s.settimeout(3.0)
        s.connect(str(sock_path))
        time.sleep(0.1)
        try:
            s.recv(4096)
        except OSError:
            pass
        s.sendall((cmd + "\n").encode())
        time.sleep(0.2)
        chunks = []
        while True:
            try:
                data = s.recv(4096)
                if not data:
                    break
                chunks.append(data.decode(errors="replace"))
                if "(qemu)" in chunks[-1]:
                    break
            except OSError:
                break
        return "".join(chunks)


def run_qemu(
    esp_img: Path,
    ovmf: str,
    serial_log: Path | None,
    wait_marker: str | None,
    timeout_s: float = 20.0,
    inject_nmi: bool = False,
) -> tuple[str, str, str]:
    with tempfile.TemporaryDirectory() as tmp:
        mon_sock = Path(tmp) / "hmp.sock"
        cmd = [
            "qemu-system-x86_64",
            "-machine",
            "q35",
            "-cpu",
            "qemu64",
            "-m",
            "256M",
            "-drive",
            f"if=pflash,format=raw,readonly=on,file={ovmf}",
            "-drive",
            f"format=raw,file={esp_img}",
            "-serial",
            f"file:{serial_log}" if serial_log else "none",
            "-monitor",
            f"unix:{mon_sock},server,nowait",
            "-display",
            "none",
            "-no-reboot",
        ]
        proc = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        try:
            deadline = time.monotonic() + timeout_s
            text = ""
            while time.monotonic() < deadline:
                if proc.poll() is not None:
                    raise SystemExit(f"QEMU exited prematurely with code {proc.returncode}")
                if serial_log and serial_log.is_file():
                    text = serial_log.read_text(errors="replace")
                    if wait_marker and wait_marker in text:
                        time.sleep(0.2)
                        text = serial_log.read_text(errors="replace")
                        break
                elif wait_marker is None and mon_sock.exists():
                    # Serial-unavailable mode: poll HMP until Kernel reaches higher-half halt.
                    regs = hmp_cmd(mon_sock, "info registers")
                    m_rip = re.search(r"RIP=([0-9a-fA-F]{16})", regs)
                    if m_rip and int(m_rip.group(1), 16) >= 0xFFFFFFFF80000000:
                        return "", regs, ""
                    time.sleep(0.5)
                    continue
                time.sleep(0.1)
            else:
                raise SystemExit(
                    f"Timed out waiting for {'higher-half halt' if wait_marker is None else repr(wait_marker)}. Serial:\n{text}"
                )

            regs_before = hmp_cmd(mon_sock, "info registers")
            regs_after = ""
            if inject_nmi:
                hmp_cmd(mon_sock, "nmi")
                time.sleep(0.3)
                regs_after = hmp_cmd(mon_sock, "info registers")
                if serial_log:
                    text = serial_log.read_text(errors="replace")
            return text, regs_before, regs_after
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()


def assert_higher_half_halted_if0(regs: str, label: str) -> tuple[int, int]:
    m_rip = re.search(r"RIP=([0-9a-fA-F]{16})", regs)
    m_rsp = re.search(r"RSP=([0-9a-fA-F]{16})", regs)
    m_rfl = re.search(r"RFL=([0-9a-fA-F]+)", regs)
    if not (m_rip and m_rsp and m_rfl):
        raise SystemExit(f"{label}: could not parse registers:\n{regs}")
    rip = int(m_rip.group(1), 16)
    rsp = int(m_rsp.group(1), 16)
    rfl = int(m_rfl.group(1), 16)
    if rip < 0xFFFFFFFF80000000:
        raise SystemExit(f"{label}: RIP=0x{rip:016x} is not in higher-half Kernel")
    if (rfl & (1 << 9)) != 0:
        raise SystemExit(f"{label}: RFLAGS.IF is set (RFL=0x{rfl:x})")
    return rip, rsp


def main() -> None:
    ovmf = find_ovmf()
    log_dir = REPO_ROOT / "target" / "uefi"
    log_dir.mkdir(parents=True, exist_ok=True)

    # 1. Normal UEFI boot -> ExceptionReady + NMI injection
    esp = build_image("kernel-image")
    boot_log = log_dir / "boot-serial.log"
    boot_log.unlink(missing_ok=True)
    text, regs_before, regs_after = run_qemu(
        esp, ovmf, boot_log, "[INFO] ExceptionReady", inject_nmi=True
    )
    expected_markers = [
        "[INFO] EntryStabilized",
        "[INFO] BootContractValidated",
        "[INFO] ArchitectureInitialized",
        "[INFO] ExceptionReady",
    ]
    pos = -1
    for marker in expected_markers:
        idx = text.find(marker)
        if idx <= pos:
            raise SystemExit(f"Missing or out-of-order marker '{marker}' in:\n{text}")
        pos = idx
    if "[FATAL]" in text:
        raise SystemExit(f"Unexpected [FATAL] marker in normal boot:\n{text}")
    if text.count("BdsDxe: loading") > 1:
        raise SystemExit(f"Unexpected guest reboot detected:\n{text}")

    rip0, rsp0 = assert_higher_half_halted_if0(regs_before, "normal boot")
    rip_nmi, rsp_nmi = assert_higher_half_halted_if0(regs_after, "after NMI")
    if rsp_nmi == rsp0:
        raise SystemExit(f"NMI did not switch stack via IST2 (RSP remained 0x{rsp0:016x})")
    print(f"Normal boot OK: RIP=0x{rip0:016x} RSP=0x{rsp0:016x} IF=0")
    print(f"NMI IST2 OK:    RIP=0x{rip_nmi:016x} RSP=0x{rsp_nmi:016x} IF=0")

    # 2. Controlled exception configurations
    cases = [
        ("test-fault-ud2", "[FATAL] fatal exception vec=006 err=00000000", "ud2.log"),
        ("test-fault-gp", "[FATAL] fatal exception vec=013 err=00001230", "gp.log"),
        ("test-fault-df", "[FATAL] fatal exception vec=008 err=00000000", "df.log"),
    ]
    for feat, expected_fatal, fname in cases:
        esp_f = build_image(feat)
        flog = log_dir / fname
        flog.unlink(missing_ok=True)
        ftext, fregs, _ = run_qemu(esp_f, ovmf, flog, expected_fatal)
        if ftext.count("BdsDxe: loading") > 1:
            raise SystemExit(f"{feat}: guest rebooted instead of halting:\n{ftext}")
        f_rip, f_rsp = assert_higher_half_halted_if0(fregs, feat)
        print(f"{feat} OK: {expected_fatal} (RIP=0x{f_rip:016x} RSP=0x{f_rsp:016x})")

    # 3. Serial-unavailable bounded execution
    esp_normal = build_image("kernel-image")
    _, sregs, _ = run_qemu(esp_normal, ovmf, None, None)
    s_rip, s_rsp = assert_higher_half_halted_if0(sregs, "serial-unavailable")
    print(f"Serial-unavailable OK: RIP=0x{s_rip:016x} RSP=0x{s_rsp:016x} IF=0")


if __name__ == "__main__":
    main()
