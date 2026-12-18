// SPDX-License-Identifier: GPL-2.0-or-later
#![no_std]
#![deny(unsafe_op_in_unsafe_fn)]

//! Ferrum Kernel crate root.
//!
//! WP-01 establishes the normalized Boot Contract and private Limine adapter.

pub mod arch;
pub mod boot;
pub mod diag;
pub mod init_state;
pub mod irq;
pub mod pmm;
pub mod time;
pub mod vmm;
