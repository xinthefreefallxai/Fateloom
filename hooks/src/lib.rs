//! `fateloom_hooks.dll`: a code mod Fateloom puts into the mods folder of a recomp (ObeliskChamber, fefw-recomp, EmblemWeave), so
//! that DLL mods hooking the same place in the game all get their turn. Nothing in the recomp or in the other mods' files changes.
//!
//! The clash: at one place the runtime calls entry hooks and midhooks in the order they were registered (mod folder name order) and
//! stops at the first that answers "handled" (runtime/src/core/hooks.cpp run_chain, include/nxrt/hooks.h). The hooks behind it never
//! run and nothing says so. Which hook answers "handled" is only known while the game runs, so this DLL watches the answers and
//! orders each place by what the hooks there really do (`chain`).
//!
//! How it gets between: its folder sorts first, so it loads before the other mods. It asks Windows to be told about every DLL that
//! loads (`win`), and in one that exports `nxmod_init` points that export (and `nxmod_early`) at its own function, in memory. The
//! runtime then calls that one; it swaps the hook functions in the mod's own NxModApi table for ours and calls the real one. Every
//! hook is still registered with the runtime under the mod that made it, one to one, so ids, removal and "declined to start" work
//! as before.
pub mod chain;
pub mod join;
pub mod reads;
#[cfg(all(windows, target_arch = "x86_64"))]
mod win;
