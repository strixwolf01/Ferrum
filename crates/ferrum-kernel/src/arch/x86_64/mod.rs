// SPDX-License-Identifier: GPL-2.0-or-later

//! x86_64 architecture initialization, descriptor validation, and CPU-local state.

pub mod context;
pub mod cpu;
pub mod cpu_local;
pub mod fpu;
pub mod gdt_tss;
pub mod idt;
