//! Prototype only. The public contract and limitations are in docs/DLL_MODS.md.
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod win;
