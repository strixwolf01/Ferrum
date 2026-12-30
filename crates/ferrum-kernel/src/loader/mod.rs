// SPDX-License-Identifier: GPL-2.0-or-later

//! Constrained static ELF64 loader (`WP-10-DESIGN.md` §10).

pub mod elf64;
pub mod process_loader;
#[cfg(test)]
mod tests;

pub use elf64::{
    ElfError, LoadSegment, MAX_USER_ELF_PHDRS, MAX_USER_ELF_SIZE, MAX_USER_LOAD_SEGMENTS,
    PAGE_SIZE, PF_R, PF_W, PF_X, USER_MAX_VADDR, USER_MIN_VADDR, ValidatedElf64,
    validate_static_elf64,
};
pub use process_loader::{
    CleanupFailures, DEFAULT_USER_BOOT_INFO_VA, DEFAULT_USER_STACK_BASE, DEFAULT_USER_STACK_PAGES,
    LoadError, LoadFailure, LoadUserParams, LoadedUserProcess, MAX_UNRESOLVED_EXTENTS,
    UnresolvedExtent, load_and_spawn_user_process, load_and_spawn_user_process_checked,
};
