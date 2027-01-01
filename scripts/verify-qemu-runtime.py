#!/usr/bin/env python3
"""Reproducible QEMU/OVMF runtime verification for Ferrum WP-02."""

from __future__ import annotations

import os
import re
import socket
import struct
import subprocess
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


def read_elf_symbols(elf_path: Path) -> dict[str, tuple[int, int]]:
    data = elf_path.read_bytes()
    e_shoff = struct.unpack_from("<Q", data, 40)[0]
    e_shentsize, e_shnum = struct.unpack_from("<HH", data, 58)
    symbols: dict[str, tuple[int, int]] = {}
    for idx in range(e_shnum):
        sh_off = e_shoff + idx * e_shentsize
        _name, sh_type, _flags, _addr, offset, size, link, _info, _align, entsize = (
            struct.unpack_from("<IIQQQQIIQQ", data, sh_off)
        )
        if sh_type != 2:  # SHT_SYMTAB
            continue
        str_off, str_size = struct.unpack_from("<QQ", data, e_shoff + link * e_shentsize + 24)
        strings = data[str_off : str_off + str_size]
        for pos in range(offset, offset + size, entsize):
            name_off, _info, _other, _shndx, value, sym_size = struct.unpack_from(
                "<IBBHQQ", data, pos
            )
            if name_off >= len(strings):
                continue
            end = strings.find(b"\0", name_off)
            if end < 0:
                continue
            name = strings[name_off:end].decode("ascii", errors="ignore")
            if name:
                symbols[name] = (value, sym_size)
    return symbols


def build_image(features: str, cmdline: str | None = None) -> tuple[Path, dict[str, tuple[int, int]]]:
    env = os.environ.copy()
    env["FERRUM_KERNEL_FEATURES"] = features
    if cmdline is not None:
        env["FERRUM_CMDLINE"] = cmdline
    else:
        env.pop("FERRUM_CMDLINE", None)
    subprocess.run(
        ["bash", str(REPO_ROOT / "scripts" / "build-uefi-image.sh"), "debug"],
        cwd=REPO_ROOT,
        env=env,
        check=True,
    )
    elf_path = REPO_ROOT / "target" / "x86_64-unknown-none" / "debug" / "kernel"
    return REPO_ROOT / "target" / "uefi" / "ferrum-esp.img", read_elf_symbols(elf_path)


def verify_ppm_has_rendered_text(ppm_path: Path) -> tuple[int, int, int]:
    """Parses a binary P6 PPM screendump and confirms foreground pixels exist."""
    raw = ppm_path.read_bytes()
    idx = 0
    tokens: list[bytes] = []
    while len(tokens) < 4:
        while idx < len(raw) and raw[idx] in b" \t\r\n":
            idx += 1
        if raw[idx : idx + 1] == b"#":
            while idx < len(raw) and raw[idx] != ord("\n"):
                idx += 1
            continue
        start = idx
        while idx < len(raw) and raw[idx] not in b" \t\r\n":
            idx += 1
        tokens.append(raw[start:idx])
    magic, w_b, h_b, max_b = tokens
    if magic != b"P6" or int(max_b) != 255:
        raise SystemExit(f"unexpected PPM header in {ppm_path}: {tokens!r}")
    width, height = int(w_b), int(h_b)
    # Skip single whitespace byte before pixel data.
    pixels = raw[idx + 1 :]
    expected = width * height * 3
    if len(pixels) < expected:
        raise SystemExit(f"truncated PPM pixel payload: {len(pixels)} < {expected}")
    bg = pixels[0:3]
    non_bg = 0
    for pos in range(0, expected, 3):
        if pixels[pos : pos + 3] != bg:
            non_bg += 1
    if non_bg < 50:
        raise SystemExit(
            f"GOP screendump {ppm_path} ({width}x{height}) has too few rendered pixels: {non_bg}"
        )
    return width, height, non_bg


def run_qemu_interactive(
    esp_img: Path,
    ovmf: str,
    serial_log: Path,
    wait_marker: str,
    commands: list[bytes],
    symbols: dict[str, tuple[int, int]],
    label: str,
    headless: bool = False,
    screendump_path: Path | None = None,
    inject_nmi: bool = False,
    timeout_s: float = 60.0,
) -> tuple[str, tuple[int, int], tuple[int, int] | None]:
    with tempfile.TemporaryDirectory() as tmp:
        mon_sock = Path(tmp) / "hmp.sock"
        ser_sock = Path(tmp) / "ser.sock"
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
            "-chardev",
            f"socket,id=ser0,path={ser_sock},server=on,wait=off",
            "-serial",
            "chardev:ser0",
            "-monitor",
            f"unix:{mon_sock},server,nowait",
            "-display",
            "none",
            "-no-reboot",
        ]
        if headless:
            cmd.extend(["-vga", "none"])
        proc = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        buf = bytearray()
        ser_conn: socket.socket | None = None
        try:
            deadline = time.monotonic() + timeout_s
            while time.monotonic() < deadline and not ser_sock.exists():
                if proc.poll() is not None:
                    raise SystemExit(f"{label}: QEMU exited early with {proc.returncode}")
                time.sleep(0.05)
            ser_conn = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            ser_conn.connect(str(ser_sock))
            ser_conn.settimeout(0.05)

            cmd_idx = 0
            prompts_handled = 0
            prompt_bytes = b"ferrum> "
            while time.monotonic() < deadline:
                if proc.poll() is not None:
                    raise SystemExit(f"{label}: QEMU exited early with {proc.returncode}")
                try:
                    chunk = ser_conn.recv(4096)
                    if chunk:
                        buf.extend(chunk)
                except OSError:
                    pass

                if cmd_idx < len(commands):
                    prompt_count = buf.count(prompt_bytes)
                    if prompt_count > prompts_handled:
                        prompts_handled = prompt_count
                        payload = commands[cmd_idx]
                        cmd_idx += 1
                        # Feed in small chunks so QEMU's 16-byte COM1 FIFO never overruns.
                        for pos in range(0, len(payload), 8):
                            ser_conn.sendall(payload[pos : pos + 8])
                            time.sleep(0.03)
                text = buf.decode(errors="replace")
                if wait_marker in text:
                    time.sleep(0.25)
                    try:
                        while True:
                            extra = ser_conn.recv(4096)
                            if not extra:
                                break
                            buf.extend(extra)
                    except OSError:
                        pass
                    break
            else:
                text = buf.decode(errors="replace")
                serial_log.write_text(text)
                raise SystemExit(f"{label}: timed out waiting for {wait_marker!r}. Serial:\n{text}")

            text = buf.decode(errors="replace")
            serial_log.write_text(text)
            if screendump_path is not None:
                screendump_path.unlink(missing_ok=True)
                hmp_cmd(mon_sock, f"screendump {screendump_path}")
                time.sleep(0.2)
            regs1 = hmp_cmd(mon_sock, "info registers")
            time.sleep(0.2)
            regs2 = hmp_cmd(mon_sock, "info registers")
            pos0 = assert_terminal_halt_loop_signature(
                mon_sock, regs1, regs2, symbols, "__entry_stack_bottom", "__entry_stack_top", label
            )
            nmi_pos = None
            if inject_nmi:
                hmp_cmd(mon_sock, "nmi")
                time.sleep(0.3)
                nmi_regs1 = hmp_cmd(mon_sock, "info registers")
                time.sleep(0.2)
                nmi_regs2 = hmp_cmd(mon_sock, "info registers")
                nmi_pos = assert_terminal_halt_loop_signature(
                    mon_sock,
                    nmi_regs1,
                    nmi_regs2,
                    symbols,
                    "__nmi_ist_bottom",
                    "__nmi_ist_top",
                    f"{label} NMI IST2",
                )
            return text, pos0, nmi_pos
        finally:
            if ser_conn is not None:
                try:
                    ser_conn.close()
                except OSError:
                    pass
            proc.terminate()
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()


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


def parse_regs(regs: str, label: str) -> tuple[int, int, int]:
    m_rip = re.search(r"RIP=([0-9a-fA-F]{16})", regs)
    m_rsp = re.search(r"RSP=([0-9a-fA-F]{16})", regs)
    m_rfl = re.search(r"RFL=([0-9a-fA-F]+)", regs)
    if not (m_rip and m_rsp and m_rfl):
        raise SystemExit(f"{label}: could not parse registers:\n{regs}")
    return int(m_rip.group(1), 16), int(m_rsp.group(1), 16), int(m_rfl.group(1), 16)


def assert_terminal_halt_loop_signature(
    mon_sock: Path,
    regs1: str,
    regs2: str,
    symbols: dict[str, tuple[int, int]],
    stack_bottom_sym: str,
    stack_top_sym: str,
    label: str,
) -> tuple[int, int]:
    """Verify stable higher-half RIP/RSP samples, IF=0, ELF stack bounds, and
    the `cli; hlt; jmp -2` instruction signature (HMP does not expose internal halted state)."""
    rip1, rsp1, rfl1 = parse_regs(regs1, label)
    rip2, rsp2, rfl2 = parse_regs(regs2, label)
    if rip1 < 0xFFFFFFFF80000000 or rip2 < 0xFFFFFFFF80000000:
        raise SystemExit(f"{label}: RIP not in higher-half Kernel (0x{rip1:016x}, 0x{rip2:016x})")
    if rip1 != rip2 or rsp1 != rsp2:
        raise SystemExit(
            f"{label}: unstable register samples (RIP 0x{rip1:016x}->0x{rip2:016x}, RSP 0x{rsp1:016x}->0x{rsp2:016x})"
        )
    if (rfl1 & (1 << 9)) != 0 or (rfl2 & (1 << 9)) != 0:
        raise SystemExit(f"{label}: RFLAGS.IF is set (RFL=0x{rfl1:x})")

    bot = symbols[stack_bottom_sym][0]
    top = (
        bot + symbols[stack_bottom_sym][1]
        if stack_bottom_sym == stack_top_sym
        else symbols[stack_top_sym][0]
    )
    if not (bot <= rsp1 < top):
        raise SystemExit(
            f"{label}: RSP=0x{rsp1:016x} outside {stack_bottom_sym}..{stack_top_sym} [0x{bot:016x}, 0x{top:016x})"
        )

    # Verify the bytes at [RIP-2..RIP+2] match `cli; hlt; jmp -2` (fa f4 eb fc).
    # Together with stable RIP/RSP and IF=0, this confirms the expected halt-loop
    # signature, though HMP does not directly expose internal CPU halted state.
    mem = hmp_cmd(mon_sock, f"x/4xb 0x{rip1 - 2:016x}")
    bytes_found = re.findall(r"0x([0-9a-fA-F]{2})", mem)
    if [b.lower() for b in bytes_found[-4:]] != ["fa", "f4", "eb", "fc"]:
        raise SystemExit(f"{label}: expected cli;hlt;jmp-2 (fa f4 eb fc) at RIP-2, got:\n{mem}")
    return rip1, rsp1


def run_qemu(
    esp_img: Path,
    ovmf: str,
    serial_log: Path | None,
    wait_marker: str | None,
    symbols: dict[str, tuple[int, int]],
    stack_bottom_sym: str,
    stack_top_sym: str,
    label: str,
    timeout_s: float = 20.0,
    inject_nmi: bool = False,
    cpu_model: str = "qemu64",
) -> tuple[str, tuple[int, int], tuple[int, int] | None]:
    with tempfile.TemporaryDirectory() as tmp:
        mon_sock = Path(tmp) / "hmp.sock"
        cmd = [
            "qemu-system-x86_64",
            "-machine",
            "q35",
            "-cpu",
            cpu_model,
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
                        time.sleep(0.25)
                        text = serial_log.read_text(errors="replace")
                        break
                elif wait_marker is None and mon_sock.exists():
                    regs = hmp_cmd(mon_sock, "info registers")
                    m_rip = re.search(r"RIP=([0-9a-fA-F]{16})", regs)
                    if m_rip and int(m_rip.group(1), 16) >= 0xFFFFFFFF80000000:
                        time.sleep(0.25)
                        regs2 = hmp_cmd(mon_sock, "info registers")
                        rip1, rsp1, rfl1 = parse_regs(regs, label)
                        rip2, rsp2, rfl2 = parse_regs(regs2, label)
                        if (
                            rip1 == rip2
                            and rsp1 == rsp2
                            and (rfl1 & (1 << 9)) == 0
                            and (rfl2 & (1 << 9)) == 0
                        ):
                            pos_s = assert_terminal_halt_loop_signature(
                                mon_sock, regs, regs2, symbols, stack_bottom_sym, stack_top_sym, label
                            )
                            return "", pos_s, None
                    time.sleep(0.25)
                    continue
                time.sleep(0.1)
            else:
                raise SystemExit(
                    f"Timed out waiting for {'higher-half terminal halt-loop' if wait_marker is None else repr(wait_marker)}. Serial:\n{text}"
                )

            # Early-stage markers (e.g. DeferredOverflowVerified) can print before Stage 6b
            # finishes GOP clear/init; wait up to 15s for the higher-half IF=0 `cli;hlt;jmp-2` loop.
            halt_deadline = time.monotonic() + 15.0
            regs1 = hmp_cmd(mon_sock, "info registers")
            regs2 = regs1
            while time.monotonic() < halt_deadline:
                time.sleep(0.2)
                regs2 = hmp_cmd(mon_sock, "info registers")
                r1, s1, f1 = parse_regs(regs1, label)
                r2, s2, f2 = parse_regs(regs2, label)
                if (
                    r1 == r2
                    and s1 == s2
                    and r1 >= 0xFFFFFFFF80000000
                    and (f1 & (1 << 9)) == 0
                    and (f2 & (1 << 9)) == 0
                ):
                    mem = hmp_cmd(mon_sock, f"x/4xb 0x{r1 - 2:016x}")
                    bytes_found = re.findall(r"0x([0-9a-fA-F]{2})", mem)
                    if [b.lower() for b in bytes_found[-4:]] == ["fa", "f4", "eb", "fc"]:
                        break
                regs1 = regs2
            if serial_log:
                text = serial_log.read_text(errors="replace")
            pos0 = assert_terminal_halt_loop_signature(
                mon_sock, regs1, regs2, symbols, stack_bottom_sym, stack_top_sym, label
            )
            nmi_pos = None
            text_after = text
            if inject_nmi:
                hmp_cmd(mon_sock, "nmi")
                time.sleep(0.3)
                nmi_regs1 = hmp_cmd(mon_sock, "info registers")
                time.sleep(0.2)
                nmi_regs2 = hmp_cmd(mon_sock, "info registers")
                nmi_pos = assert_terminal_halt_loop_signature(
                    mon_sock, nmi_regs1, nmi_regs2, symbols, "__nmi_ist_bottom", "__nmi_ist_top", "NMI IST2"
                )
                if serial_log:
                    text_after = serial_log.read_text(errors="replace")
                    if text_after != text:
                        raise SystemExit("NMI modified or corrupted committed normal serial log")
            return text_after, pos0, nmi_pos
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()


def main() -> None:
    ovmf = find_ovmf()
    log_dir = REPO_ROOT / "target" / "uefi"
    log_dir.mkdir(parents=True, exist_ok=True)

    # 1. Normal UEFI boot -> ExceptionReady -> WP-03 -> WP-04 -> WP-05 VmmReady -> WP-11 Diag Service + NMI on IST2
    esp, syms = build_image("kernel-image")
    boot_log = log_dir / "boot-serial.log"
    boot_log.unlink(missing_ok=True)
    text, (rip0, rsp0), nmi_pos = run_qemu(
        esp,
        ovmf,
        boot_log,
        "[INFO] Wp11ServiceVerified",
        syms,
        "__entry_stack_bottom",
        "__entry_stack_top",
        "normal boot",
        inject_nmi=True,
    )
    assert nmi_pos is not None
    rip_nmi, rsp_nmi = nmi_pos
    expected_markers = [
        "[INFO] EntryStabilized",
        "[INFO] BootContractValidated",
        "[INFO] ArchitectureInitialized",
        "[INFO] ExceptionReady",
        "[INFO] InterruptControllerReady",
        "[INFO] TimerReady",
        "[INFO] InterruptsActive",
        "[INFO] TimerTick tick=1 ns=",
        "[INFO] TimerTick tick=2 ns=",
        "[INFO] TimerTick tick=3 ns=",
        "[INFO] TimerProgressVerified",
        "[INFO] PmmReady frames=",
        "[INFO] AcpiMadtValidated",
        "[INFO] VmmReady",
        "[INFO] ApicReady",
        "[INFO] ApicTimerCalibrated",
        "[INFO] ApicTimerProgressVerified",
        "[INFO] ConsoleCoreReady",
        "[INFO] Wp11ServiceStarting",
        "[INFO] wp11-diag-service-started",
        "[INFO] wp11-diag-op-ok",
        "[INFO] Wp11DiagWriteOk",
        "[INFO] Wp11AuthDeniedOk",
        "[INFO] Wp11ProtocolRejectOk",
        "[INFO] wp11-diag-service-exiting",
        "[INFO] Wp11ServiceVerified",
    ]
    pos = -1
    for marker in expected_markers:
        idx = text.find(marker)
        if idx <= pos:
            raise SystemExit(f"Missing or out-of-order marker '{marker}' in:\n{text}")
        pos = idx
    ticks_ns = [int(m) for m in re.findall(r"\[INFO\] TimerTick tick=\d+ ns=(\d+)", text)]
    if len(ticks_ns) < 3 or not (0 < ticks_ns[0] < ticks_ns[1] < ticks_ns[2]):
        raise SystemExit(f"Non-monotonic or missing timer tick timestamps: {ticks_ns}\n{text}")
    m_pmm = re.search(r"\[INFO\] PmmReady frames=(\d+) free=(\d+)", text)
    if not m_pmm or int(m_pmm.group(1)) == 0 or m_pmm.group(1) != m_pmm.group(2):
        raise SystemExit(f"Invalid PmmReady line in:\n{text}")
    if "[FATAL]" in text:
        raise SystemExit(f"Unexpected [FATAL] marker in normal boot:\n{text}")
    if text.count("BdsDxe: loading") > 1:
        raise SystemExit(f"Unexpected guest reboot detected:\n{text}")

    print(
        f"Normal boot + WP-03 + WP-04 PMM OK: RIP=0x{rip0:016x} RSP=0x{rsp0:016x} pmm_frames={m_pmm.group(1)} ns={ticks_ns[:3]} (EntryStack, cli;hlt;jmp signature) IF=0"
    )
    print(f"NMI IST2 OK:    RIP=0x{rip_nmi:016x} RSP=0x{rsp_nmi:016x} (IST2, cli;hlt;jmp signature) IF=0")

    # 2. Controlled exception configurations
    cases = [
        (
            "test-fault-ud2",
            "[FATAL] fatal exception vec=006 err=00000000",
            "ud2.log",
            "__entry_stack_bottom",
            "__entry_stack_top",
        ),
        (
            "test-fault-gp",
            "[FATAL] fatal exception vec=013 err=00001230",
            "gp.log",
            "__entry_stack_bottom",
            "__entry_stack_top",
        ),
        (
            "test-fault-df",
            "[FATAL] fatal exception vec=008 err=00000000",
            "df.log",
            "__df_ist_bottom",
            "__df_ist_top",
        ),
        (
            "test-wp03-queue-overflow",
            "[INFO] DeferredOverflowVerified",
            "wp03-overflow.log",
            "__entry_stack_bottom",
            "__entry_stack_top",
        ),
        (
            "test-wp03-storm",
            "[INFO] StormContained",
            "wp03-storm.log",
            "__entry_stack_bottom",
            "__entry_stack_top",
        ),
        (
            "test-wp03-timer-fail",
            "[FATAL] timer delivery failed",
            "wp03-timer-fail.log",
            "__entry_stack_bottom",
            "__entry_stack_top",
        ),
        (
            "test-wp04-pmm",
            "[INFO] Wp04PmmVerified",
            "wp04-pmm.log",
            "__entry_stack_bottom",
            "__entry_stack_top",
        ),
        (
            "test-wp05-vmm",
            "[INFO] Wp05VmmVerified",
            "wp05-vmm.log",
            "__entry_stack_bottom",
            "__entry_stack_top",
        ),
        (
            "test-wp05-pf",
            "[FATAL] page fault class=NotPresent vec=014 err=00000000",
            "wp05-pf.log",
            "__entry_stack_bottom",
            "__entry_stack_top",
        ),
        (
            "test-wp05-nx",
            "[FATAL] page fault class=Protection vec=014 err=00000011",
            "wp05-nx.log",
            "__entry_stack_bottom",
            "__entry_stack_top",
        ),
        (
            "test-wp05-ro-write",
            "[FATAL] page fault class=Protection vec=014 err=00000003",
            "wp05-ro-write.log",
            "__entry_stack_bottom",
            "__entry_stack_top",
        ),
        (
            "test-wp06-sync",
            "[INFO] Wp06SyncVerified",
            "wp06-sync.log",
            "__entry_stack_bottom",
            "__entry_stack_top",
        ),
        (
            "test-wp07-cap",
            "[INFO] Wp07CapVerified",
            "wp07-cap.log",
            "__entry_stack_bottom",
            "__entry_stack_top",
        ),
        (
            "test-wp08-sched",
            "[INFO] Wp08SchedVerified",
            "wp08-sched.log",
            "__entry_stack_bottom",
            "__entry_stack_top",
        ),
        (
            "test-wp09-ipc",
            "[INFO] Wp09IpcVerified",
            "wp09-ipc.log",
            "__entry_stack_bottom",
            "__entry_stack_top",
        ),
        (
            "test-wp10-user",
            "[INFO] Wp10UserVerified",
            "wp10-user.log",
            "__entry_stack_bottom",
            "__entry_stack_top",
        ),
        (
            "test-wp14-platform",
            "[INFO] Wp14PlatformVerified",
            "wp14-platform.log",
            "__entry_stack_bottom",
            "__entry_stack_top",
        ),
    ]
    for feat, expected_fatal, fname, s_bot, s_top in cases:
        esp_f, syms_f = build_image(feat)
        flog = log_dir / fname
        flog.unlink(missing_ok=True)
        ftext, (f_rip, f_rsp), _ = run_qemu(esp_f, ovmf, flog, expected_fatal, syms_f, s_bot, s_top, feat)
        if ftext.count("BdsDxe: loading") > 1:
            raise SystemExit(f"{feat}: guest rebooted instead of halting:\n{ftext}")
        if feat == "test-wp10-user":
            for req_marker in (
                "[INFO] wp10-ring3-ok",
                "[INFO] Wp10WaitBlocked",
                "[INFO] Wp10WaitWoken",
                "[INFO] Wp10WaitResumed",
                "[INFO] Wp10CompWaitBlocked",
                "[INFO] Wp10CompWaitWoken",
                "[INFO] Wp10CompWaitResumed",
                "[INFO] Wp10ThreadExitContinued",
                "[INFO] UserFaultContained vec=6 err=0",
                "[INFO] Wp10UserFaultContinued",
                "[INFO] Wp10UserVerified",
            ):
                if req_marker not in ftext:
                    raise SystemExit(f"{feat}: missing required marker {req_marker!r}:\n{ftext}")
        print(
            f"{feat} OK: {expected_fatal} (RIP=0x{f_rip:016x} RSP=0x{f_rsp:016x} in {s_bot}..{s_top}, cli;hlt;jmp signature)"
        )

    # 3. Serial-unavailable bounded execution
    esp_normal, syms_s = build_image("kernel-image")
    _, (s_rip, s_rsp), _ = run_qemu(
        esp_normal, ovmf, None, None, syms_s, "__entry_stack_bottom", "__entry_stack_top", "serial-unavailable"
    )
    print(
        f"Serial-unavailable OK: RIP=0x{s_rip:016x} RSP=0x{s_rsp:016x} (EntryStack, cli;hlt;jmp signature) IF=0"
    )

    # 4. WP-13 CPU capability, fallback, admission-gate, and two-Thread XMM/YMM matrix.
    wp13_boot_matrix = [
        (
            "T-Q01 qemu64",
            "qemu64",
            "wp13-tq01-qemu64.log",
            "[INFO] FpuReady mode=Fxsave tier=Sse2 xcr0=0 sz=512",
            "[INFO] Wp11ServiceVerified",
            [],
        ),
        (
            "T-Q02 Nehalem",
            "Nehalem",
            "wp13-tq02-nehalem.log",
            "[INFO] FpuReady mode=Fxsave tier=Sse42 xcr0=0 sz=512",
            "[INFO] Wp11ServiceVerified",
            [],
        ),
        (
            "T-Q03 Haswell",
            "Haswell",
            "wp13-tq03-haswell.log",
            "[INFO] FpuReady mode=Xsaveopt tier=Avx2 xcr0=7",
            "[INFO] Wp11ServiceVerified",
            ["avx=1 avx2=1"],
        ),
        (
            "T-Q04 Haswell,-xsave",
            "Haswell,-xsave,-xsaveopt,-avx,-avx2,-fma,-f16c",
            "wp13-tq04-no-xsave.log",
            "[INFO] FpuReady mode=Fxsave tier=Sse42 xcr0=0 sz=512",
            "[INFO] Wp11ServiceVerified",
            ["avx=0 avx2=0"],
        ),
        (
            "T-Q04b EPYC,-xsaveopt",
            "EPYC,-xsaveopt",
            "wp13-tq04b-xsave.log",
            "[INFO] FpuReady mode=Xsave tier=Avx2 xcr0=7",
            "[INFO] Wp11ServiceVerified",
            ["amd=1 avx=1 avx2=1"],
        ),
    ]
    print(
        "NOTE: T-Q08 (qemu64,-fxsr) is not runnable under OVMF UEFI because OVMF itself "
        "enables CR4.OSFXSR=1 and faults with #UD before Limine loads Ferrum. "
        "SaveMode::None (CR0.TS=1, UserAdmissionDenied) is verified by host tests T-H01/T-H10/T-H12."
    )
    for label, cpu_model, fname, expected_fpu, wait_m, extra in wp13_boot_matrix:
        flog = log_dir / fname
        flog.unlink(missing_ok=True)
        mtext, (m_rip, m_rsp), _ = run_qemu(
            esp_normal,
            ovmf,
            flog,
            wait_m,
            syms_s,
            "__entry_stack_bottom",
            "__entry_stack_top",
            label,
            cpu_model=cpu_model,
        )
        if expected_fpu not in mtext:
            raise SystemExit(f"{label}: missing expected {expected_fpu!r} in:\n{mtext}")
        for e in extra:
            if e not in mtext:
                raise SystemExit(f"{label}: missing expected {e!r} in:\n{mtext}")
        if "SaveMode::None" in label:
            if "wp11-diag-service-started" in mtext or "Wp11ServiceVerified" in mtext:
                raise SystemExit(f"{label}: Ring 3 was admitted under SaveMode::None!\n{mtext}")
        print(f"{label} OK: {expected_fpu} (RIP=0x{m_rip:016x} RSP=0x{m_rsp:016x})")

    # 5. WP-13 T-Q05 (two-Thread XMM/YMM isolation), T-Q06 (#XM containment + D5 teardown),
    #    and T-Q09 (AuthenticAMD with missing XSaveErPtr -> amd=1 + FNINIT restore path).
    esp_fpu, syms_fpu = build_image("test-wp13-fpu")
    for label, cpu_model, fname, expected_fpu in (
        ("T-Q05/06 Haswell", "Haswell", "wp13-fpu-haswell.log", "mode=Xsaveopt tier=Avx2 xcr0=7"),
        (
            "T-Q05/06 EPYC,-xsaveopt (Xsave)",
            "EPYC,-xsaveopt",
            "wp13-fpu-xsave.log",
            "mode=Xsave tier=Avx2 xcr0=7",
        ),
        ("T-Q05/06 qemu64", "qemu64", "wp13-fpu-qemu64.log", "mode=Fxsave tier=Sse2 xcr0=0 sz=512"),
        ("T-Q09 EPYC (AMD, no XSaveErPtr)", "EPYC", "wp13-tq09-epyc.log", "mode=Xsaveopt tier=Avx2 xcr0=7"),
    ):
        flog = log_dir / fname
        flog.unlink(missing_ok=True)
        ftext, (f_rip, f_rsp), _ = run_qemu(
            esp_fpu,
            ovmf,
            flog,
            "[INFO] Wp13FpuVerified",
            syms_fpu,
            "__entry_stack_bottom",
            "__entry_stack_top",
            label,
            cpu_model=cpu_model,
        )
        for marker in (
            expected_fpu,
            "[INFO] Wp13KernelFpuGuardOk",
            "[INFO] Wp13TwoThreadIsolationOk",
            "[INFO] Wp13KernelThreadSwitchOk",
            "[INFO] Wp13FaultTeardownOk",
            "[INFO] Wp13ScrubReclaimOk",
            "[INFO] Wp13FpuVerified",
        ):
            if marker not in ftext:
                raise SystemExit(f"{label}: missing marker {marker!r}:\n{ftext}")
        if "[INFO] UserFaultContained vec=19 err=0" in ftext:
            fault_note = "vec=19 (#XM)"
        elif "[INFO] UserFaultContained vec=6 err=0" in ftext:
            fault_note = "vec=6 (#UD; QEMU TCG sets MXCSR.ZE=1/0x1D84 without raising #XM)"
        else:
            raise SystemExit(f"{label}: missing UserFaultContained marker:\n{ftext}")
        if "EPYC" in label and "amd=1" not in ftext:
            raise SystemExit(f"{label}: expected amd=1 (AuthenticAMD, XSaveErPtr=0):\n{ftext}")
        print(f"{label} OK: Wp13FpuVerified [{fault_note}] (RIP=0x{f_rip:016x} RSP=0x{f_rsp:016x})")

    # 6. WP-15 Ferrum Native Console (FNC) & Ferrum Native Shell runtime suite.
    # 6a. GOP-enabled interactive Serial + all 13 commands + negative/boundary/oversize + screendump + NMI IST2
    esp_wp15, syms_wp15 = build_image("test-wp15-console")
    wp15_cmds = [
        b"guide\n",
        b'say "Ferrum WP-15 OK"\n',
        b"about\n",
        b"inspect\n",
        b"inspect console\n",
        b"cpu\n",
        b"ram\n",
        b"threads\n",
        b"tasks\n",
        b"clock\n",
        b"reset-view\n",
        b"verify list\n",
        b"verify console-isolation\n",
        b"verify pmm-fb-exclusion\n",
        b"verify clock-monotonic\n",
        b"verify fpu-ready\n",
        b"restart\n",
        b"poweroff\n",
        b"nonexistent\n",
        b"exe\n",
        b'say "unterminated\n',
        b"about | ram\n",
        (b"a" * 260) + b"\n",
        b"\x04",
    ]
    wp15_ppm = log_dir / "wp15-gop.ppm"
    wp15_text, (w_rip, w_rsp), w_nmi = run_qemu_interactive(
        esp_wp15,
        ovmf,
        log_dir / "wp15-console-gop.log",
        "[INFO] Wp15ConsoleVerified",
        wp15_cmds,
        syms_wp15,
        "wp15-gop-interactive",
        headless=False,
        screendump_path=wp15_ppm,
        inject_nmi=True,
    )
    assert w_nmi is not None
    if "[FATAL]" in wp15_text:
        raise SystemExit(f"wp15-gop-interactive unexpected [FATAL]:\n{wp15_text}")
    for marker in (
        "[INFO] ConsoleCoreReady serial_tx=1 serial_rx=1 gop=1",
        "[INFO] Wp15ShellStarting mode=test",
        "Ferrum Native Shell v1 ready",
        "Ferrum WP-15 OK",
        "os=Ferrum abi=v1",
        "console ver=1 interactive=1 serial_tx=Ready serial_rx=Ready gop=Ready",
        "fb_pages=",
        "view=cleared affected=gop",
        "test=console-isolation pass=1",
        "test=pmm-fb-exclusion pass=1",
        "test=clock-monotonic pass=1",
        "test=fpu-ready pass=1",
        "restart denied: missing SystemPower capability",
        "poweroff denied: missing SystemPower capability",
        "CMD=nonexistent RESULT=UNKNOWN_COMMAND",
        "CMD=exe RESULT=UNKNOWN_COMMAND",
        "UNTERMINATED_QUOTE",
        "UNSUPPORTED_SYNTAX",
        "LINE_TOO_LONG",
        "[FSH] SESSION=CLOSED",
        "[INFO] Wp15ConsoleVerified",
    ):
        if marker not in wp15_text:
            raise SystemExit(f"wp15-gop-interactive missing marker {marker!r}:\n{wp15_text}")
    if "fb_phys=" in wp15_text:
        raise SystemExit(f"wp15-gop-interactive leaked raw framebuffer address fb_phys=:\n{wp15_text}")
    fb_w, fb_h, fb_fg = verify_ppm_has_rendered_text(wp15_ppm)
    print(
        f"wp15-gop-interactive OK: Wp15ConsoleVerified gop={fb_w}x{fb_h} fg_px={fb_fg} "
        f"(RIP=0x{w_rip:016x} RSP=0x{w_rsp:016x}, NMI IST2 OK)"
    )

    # 6b. Headless (-vga none): GOP unavailable, Serial TX+RX interactive continues cleanly.
    hl_text, (hl_rip, hl_rsp), _ = run_qemu_interactive(
        esp_wp15,
        ovmf,
        log_dir / "wp15-console-headless.log",
        "[INFO] Wp15ConsoleVerified",
        [b"about\n", b"inspect console\n", b"reset-view\n", b"verify clock-monotonic\n", b"\x04"],
        syms_wp15,
        "wp15-headless",
        headless=True,
    )
    if "[FATAL]" in hl_text:
        raise SystemExit(f"wp15-headless unexpected [FATAL]:\n{hl_text}")
    for marker in (
        "[INFO] ConsoleCoreReady serial_tx=1 serial_rx=1 gop=0",
        "serial_tx=Ready serial_rx=Ready gop=Unavailable",
        "reset-view status=UNAVAILABLE",
        "test=clock-monotonic pass=1",
        "[INFO] Wp15ConsoleVerified",
    ):
        if marker not in hl_text:
            raise SystemExit(f"wp15-headless missing marker {marker!r}:\n{hl_text}")
    print(f"wp15-headless OK: gop=0, reset-view=UNAVAILABLE (RIP=0x{hl_rip:016x} RSP=0x{hl_rsp:016x})")

    # 6c. Serial RX unavailable (ferrum.rx=off): NO fake prompt allowed.
    esp_norx, syms_norx = build_image("test-wp15-console", cmdline="ferrum.rx=off")
    norx_log = log_dir / "wp15-console-norx.log"
    norx_log.unlink(missing_ok=True)
    norx_text, (nr_rip, nr_rsp), _ = run_qemu(
        esp_norx,
        ovmf,
        norx_log,
        "[INFO] Wp15ConsoleVerified",
        syms_norx,
        "__entry_stack_bottom",
        "__entry_stack_top",
        "wp15-rx-unavailable",
    )
    if "ferrum> " in norx_text:
        raise SystemExit(f"wp15-rx-unavailable emitted fake prompt!\n{norx_text}")
    for marker in (
        "[INFO] ConsoleCoreReady serial_tx=1 serial_rx=0",
        "[FSH] INTERACTIVE=UNAVAILABLE REASON=NO_VERIFIED_INPUT_BACKEND",
        "[INFO] Wp15ConsoleVerified",
    ):
        if marker not in norx_text:
            raise SystemExit(f"wp15-rx-unavailable missing marker {marker!r}:\n{norx_text}")
    print(f"wp15-rx-unavailable OK: no fake prompt (RIP=0x{nr_rip:016x} RSP=0x{nr_rsp:016x})")

    # 6d. Production kernel-image with ferrum.shell=1: `verify` MUST be denied!
    esp_prod_sh, syms_prod_sh = build_image("kernel-image", cmdline="ferrum.shell=1")
    prod_text, (ps_rip, ps_rsp), _ = run_qemu_interactive(
        esp_prod_sh,
        ovmf,
        log_dir / "wp15-prod-shell.log",
        "[INFO] Wp15ProdShellVerified",
        [b"about\n", b"verify console-isolation\n", b"restart\n", b"\x04"],
        syms_prod_sh,
        "wp15-prod-shell",
        headless=False,
    )
    if "[FATAL]" in prod_text:
        raise SystemExit(f"wp15-prod-shell unexpected [FATAL]:\n{prod_text}")
    for marker in (
        "[INFO] Wp11ServiceVerified",
        "[INFO] Wp15ShellStarting mode=prod",
        "test_mode=0",
        "verify denied: test-image gated",
        "restart denied: missing SystemPower capability",
        "[INFO] Wp15ProdShellVerified",
    ):
        if marker not in prod_text:
            raise SystemExit(f"wp15-prod-shell missing marker {marker!r}:\n{prod_text}")
    print(f"wp15-prod-shell OK: verify denied in prod (RIP=0x{ps_rip:016x} RSP=0x{ps_rsp:016x})")


if __name__ == "__main__":
    main()
