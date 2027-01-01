// SPDX-License-Identifier: GPL-2.0-or-later
#![no_std]
#![deny(unsafe_op_in_unsafe_fn)]

//! Ferrum Kernel crate root.
//!
//! WP-01 establishes the normalized Boot Contract and private Limine adapter.

#[cfg(test)]
extern crate std;

pub mod arch;
pub mod boot;
pub mod cap;
pub mod console;
pub mod diag;
pub mod domain;
#[cfg(test)]
mod fuzz_targets;
pub mod init_state;
pub mod ipc;
pub mod irq;
pub mod loader;
pub mod platform;
pub mod pmm;
pub mod proc;
#[cfg(all(target_arch = "x86_64", target_os = "none", feature = "kernel-image"))]
pub mod runtime;
pub mod sched;
pub mod sync;
pub mod syscall;
pub mod thread;
pub mod time;
pub mod vmm;
