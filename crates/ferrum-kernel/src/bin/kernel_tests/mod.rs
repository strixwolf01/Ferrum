// SPDX-License-Identifier: GPL-2.0-or-later

//! Compile-time feature guard and QEMU integration test harness hub (separated from `bin/kernel.rs`).

pub const ACTIVE_TEST_FEATURES: usize = cfg!(feature = "test-fault-ud2") as usize
    + cfg!(feature = "test-fault-gp") as usize
    + cfg!(feature = "test-fault-df") as usize
    + cfg!(feature = "test-wp03-queue-overflow") as usize
    + cfg!(feature = "test-wp03-storm") as usize
    + cfg!(feature = "test-wp03-timer-fail") as usize
    + cfg!(feature = "test-wp04-pmm") as usize
    + cfg!(feature = "test-wp05-vmm") as usize
    + cfg!(feature = "test-wp05-pf") as usize
    + cfg!(feature = "test-wp05-nx") as usize
    + cfg!(feature = "test-wp05-ro-write") as usize
    + cfg!(feature = "test-wp06-sync") as usize
    + cfg!(feature = "test-wp07-cap") as usize
    + cfg!(feature = "test-wp08-sched") as usize
    + cfg!(feature = "test-wp09-ipc") as usize
    + cfg!(feature = "test-wp10-user") as usize
    + cfg!(feature = "test-wp13-fpu") as usize
    + cfg!(feature = "test-wp14-platform") as usize
    + cfg!(feature = "test-wp15-console") as usize;

const _: () = assert!(
    matches!(ACTIVE_TEST_FEATURES, 0 | 1),
    "Enable at most one QEMU test-* feature at a time"
);

#[cfg(any(
    feature = "test-wp04-pmm",
    feature = "test-wp05-vmm",
    feature = "test-wp05-pf",
    feature = "test-wp05-nx",
    feature = "test-wp05-ro-write",
))]
pub mod wp04_05;

#[cfg(any(feature = "test-wp06-sync", feature = "test-wp07-cap"))]
pub mod wp06_07;

#[cfg(any(feature = "test-wp08-sched", feature = "test-wp09-ipc"))]
pub mod wp08_09;

#[cfg(any(feature = "test-wp10-user", feature = "test-wp13-fpu"))]
pub mod wp10_13;

#[cfg(feature = "test-wp14-platform")]
pub mod wp14;
