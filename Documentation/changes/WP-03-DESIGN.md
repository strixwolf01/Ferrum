# WP-03 Design — Interrupts, Timer, and Early Diagnostics

**Status:** Implemented for review (`dev`); awaiting independent review and owner acceptance.  
**Normative baseline:** [AC-06](../architecture/docs/CONTRACTS/06-boot-platform-scheduler.md), [FREEZE-01](../architecture/docs/CONTRACTS/FREEZE-01-kernel-core.md), [WP-02 Design](WP-02-DESIGN.md).  
**Target:** Single-core `x86_64`, UEFI/Limine, QEMU `q35` / OVMF (`-cpu qemu64`).

---

## 1. Hardware and Timer Selection Rationale

AC-06 leaves interrupt-controller and timer selection open. For Ferrum's first single-core virtual-first slice (before VMM page-table allocation in WP-05 and before ACPI MADT/HPET parsing), the Kernel selects:

- **Interrupt Controller:** Dual **8259A PIC** (`0x20/0x21` master, `0xA0/0xA1` slave).
- **Timer / Clocksource:** **8254 PIT Channel 0** (`0x40..0x43`) at nominal `100 Hz` (`divisor = 11_932` rounded to nearest integer; actual PIT rate `1_193_182 / 11_932 ≈ 99.9985 Hz`; `10_000_000 ns` nominal per tick).

### Alternatives Evaluated

| Option | Why selected / deferred |
|---|---|
| **Dual 8259A PIC + 8254 PIT** | **Selected.** Pure legacy I/O ports (`in`/`out`), zero MMIO mapping required, zero VMM/ACPI dependency, deterministic periodic IRQ0 under QEMU `q35` + OVMF + `-cpu qemu64`, explicit IMR readback verification and PIT counter verification. |
| **xAPIC (`0xFEE0_0000`) + IOAPIC** | Deferred to ACPI/VMM milestones: requires MADT/IOAPIC discovery and uncacheable MMIO mapping (not guaranteed by HHDM before VMM). |
| **x2APIC** | Deferred: baseline `-cpu qemu64` does not guarantee `CPUID.01H:ECX[21]` (x2APIC). |
| **HPET** | Deferred: requires ACPI HPET table parsing and MMIO mapping. |
| **TSC** | Deferred: requires verified invariant-TSC (`CPUID.8000_0007:EDX[8]`) and calibrated frequency across virtual CPUs before use as primary clocksource. |

**Tested limitation:** Only single-core QEMU `q35` (`-cpu qemu64`) with OVMF and legacy 8259A/8254 emulation is runtime-verified in WP-03. Physical hardware and APIC-only systems are not claimed.

---

## 2. Interrupt-Controller Architecture & IRQ Vector Policy

- **Vectors `0..31` (`0x00..=0x1F`):** Architectural CPU exceptions (`#DE`..`#SX`, `#DF` on `IST1`, `NMI` on `IST2`, `#MC` on `IST3`). Never allocated to external IRQs.
- **Vectors `32..47` (`0x20..=0x2F`):** External 8259A PIC IRQ lines (`IRQ0..=IRQ15` mapped to `0x20 + irq`):
  - `0x20` (32): `IRQ0` — PIT Channel 0 periodic timer (`IrqSource::TimerTick`).
  - `0x27` (39): `IRQ7` — Master PIC spurious check vector.
  - `0x2F` (47): `IRQ15` — Slave PIC spurious check vector.
- **Vectors `48..255` (`0x30..=0xFF`):** Unallocated/reserved; remain wired to `_exception_common` (`ferrum_exception_fatal`) so unexpected external vectors fail closed with a bounded fatal diagnostic.

`VectorTable` (`crates/ferrum-kernel/src/irq/mod.rs`) explicitly separates vector numbers from `IrqSource` ownership (`IRQ-002`) and rejects exception-range vectors or duplicate line claims.

---

## 3. Interrupt Entry, Return, and EOI Contract

- All external PIC stubs (`_isr_stub_0x20.._isr_stub_0x2f`) push a synthetic error code `0` and their vector number, then branch to `_irq_common` in `crates/ferrum-kernel/src/arch/x86_64/exceptions.S`.
- `_irq_common` executes `cld` (CPU already cleared `IF` via 64-bit Interrupt Gate `0x8E`), saves all 15 GPRs matching `ExceptionFrame`, aligns `RSP` to 16 bytes (preserving original `RSP` in callee-saved `rbp`), calls `ferrum_irq_dispatch(frame)`, restores `RSP`, pops all 15 GPRs, skips `(vector, error_code)`, and executes `iretq` (restoring interrupted `RFLAGS.IF`).
- **Spurious & EOI protocol:**
  - `IRQ7` checks Master ISR bit 7 (`OCW3 = 0x0B`); if clear, it is spurious and **no EOI** is sent.
  - `IRQ15` checks Slave ISR bit 7; if clear, it is spurious (EOI sent to Master cascade IRQ2 only, **not** Slave).
  - Non-spurious IRQs acknowledge Slave (`0xA0 <- 0x20`) if `irq >= 8`, then Master (`0x20 <- 0x20`).

---

## 4. Deferred-Work Handoff Design (`irq::deferred`)

- **Structure:** Fixed-capacity (`DEFERRED_QUEUE_CAP = 64`) single-core SPSC ring buffer (`DeferredQueue`), no heap allocation, no spinlocks, no blocking.
- **Producer (`enqueue_from_irq`, hard IRQ with `IF=0`):** Reads `tail` (`Relaxed`) and `head` (`Acquire`). If `tail.wrapping_sub(head) >= 64`, increments `overflow_count` (`AcqRel`/`Acquire`) and returns `Err(DeferredQueueError::Full)` without corrupting existing items. Otherwise writes `slots[tail % 64]` and publishes `tail.store(tail.wrapping_add(1), Ordering::Release)`.
- **Consumer (`drain_one`, ordinary Kernel context):** Reads `head` (`Relaxed`) and `tail` (`Acquire`). If `head == tail`, returns `None`. Reads `slots[head % 64]` and advances `head.store(head.wrapping_add(1), Ordering::Release)`.
- **Linearization & Visibility:** `Release` on `tail` happens strictly after writing the slot; `Acquire` on `tail` in the consumer ensures no partially initialized `DeferredWorkItem` is ever observed.

---

## 5. Monotonic Timekeeping (`time::clock`)

- **Representation:** `MonotonicInstant(u64)` representing nanoseconds since timer start (`u64::MAX` ~ 584.9 years).
- **Resolution & Accuracy:** Nominal `10_000_000 ns` (`10 ms` at `100 Hz` PIT). Actual QEMU TCG wall-clock rate may drift slightly; monotonic ordering is strictly preserved.
- **API & Ordering:** `MonotonicClock::advance_tick()` atomically increments `ticks` (`AcqRel`), computes `ticks.saturating_mul(ns_per_tick)`, and updates `last_ns` (`fetch_max` / monotonic clamp) so time never moves backwards. `MonotonicClock::now()` reads `last_ns` with `Ordering::Acquire` safely from ordinary Kernel context without hardware register exposure.

---

## 6. Initialization State Machine and IF Activation

`InitState` extends WP-02 monotonically without altering `ExceptionReady`:

`EntryReceived (0) -> EntryStabilized (1) -> BootContractValidated (2) -> ArchitectureInitialized (3) -> ExceptionReady (4) -> InterruptControllerReady (5) -> TimerReady (6) -> InterruptsActive (7)`

- `IF` stays `0` through `TimerReady` and while unmasking `IRQ0`.
- `sti` executes **only after** `InterruptsActive` is published and all PIC/PIT/IDT invariants are verified.
- After `sti`, Kernel context polls `hlt` in a bounded loop draining `DEFERRED_QUEUE` and verifying monotonic `ticks` advance; on failure (`ticks == 0` within `WAIT_BUDGET`), `INIT_STATE.mark_failed()` and `emit_fatal_and_halt` execute.

---

## 7. Interrupt Storm Containment (`irq::storm`)

- `StormDetector` tracks consecutive un-drained IRQ deliveries per source (`STORM_THRESHOLD = 32` per IRQ line without Kernel-context progress reset).
- Exceeding `STORM_THRESHOLD` marks `storm_detected` for that source, masks **only** that specific IRQ line on the PIC (`mask_irq(irq)`), records a bounded storm notification without touching unrelated IRQ lines, and leaves all other sources intact.

---

## 8. AC-06 Invariant Mapping

| Invariant | Implementation Satisfaction |
|---|---|
| **IRQ-001** (Hard IRQ bounded & non-blocking) | `_irq_common` + `ferrum_irq_dispatch` only ack/EOI, increment atomic clock, check storm bound, and push to fixed 64-slot ring buffer; zero allocation, zero serial I/O, zero blocking. |
| **IRQ-002** (Vector distinct from source ownership) | `VectorTable` binds `IrqSource` explicitly to allocated external vector `0x20..=0x2F`; vector alone confers no authority. |
| **TIME-001** (Monotonic time for deadlines) | `MonotonicClock` / `MonotonicInstant` in nanoseconds, strictly non-decreasing (`fetch_max`), independent of wall-clock time. |
| **PLAT-002** (Narrow non-owning HAL) | `PicPortIo` and `PitPortIo` are minimal port-I/O traits; no generic driver framework or device-family policy. |
