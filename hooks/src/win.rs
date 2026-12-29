//! Getting between the runtime and the other mods' DLLs, in memory only.
//!
//! `nxmod_early` runs while our DLL loads, before the runtime loads the next mod (mods_dll.cpp load_dll_mods, load_one). It registers
//! for Windows' own "a DLL was loaded" notice (LdrRegisterDllNotification), which comes before that DLL's code has run and before
//! the runtime looks up `nxmod_init`. The DLL's exports `nxmod_init` and `nxmod_early` then point at small stubs that pass our
//! function the DLL's `Slot`. No file is written and nothing is loaded early.
use crate::chain::{self, Entry, Kind, SiteFn};
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

type Ptr = *mut c_void;
type InlineFn = unsafe extern "C-unwind" fn(Ptr, u64, Ptr);
type MappedFn = unsafe extern "C-unwind" fn(u64, u64) -> i32;
type ShutdownFn = unsafe extern "C-unwind" fn();
type InitFn = unsafe extern "C-unwind" fn(*const Api, *const c_char) -> i32;

/// The start of the recomps' NxModApi (runtime/include/nxrt/mod_api.h): the same in ObeliskChamber, fefw-recomp and EmblemWeave
/// from version 1 on. Later members are left alone.
#[repr(C)]
struct Api {
    version: u32,
    size: u32,
    game_id: *const c_char,
    main_base: u64,
    log: unsafe extern "C-unwind" fn(*const Api, i32, *const c_char),
    hook_inline: unsafe extern "C-unwind" fn(u64, InlineFn, Ptr) -> u32,
    hook_mid: unsafe extern "C-unwind" fn(u64, SiteFn, Ptr) -> u32,
    hook_entry: unsafe extern "C-unwind" fn(u64, SiteFn, Ptr) -> u32,
    hook_remove: unsafe extern "C-unwind" fn(u32) -> i32,
    call_guest: Option<unsafe extern "C-unwind" fn(Ptr, u64, *const u64, i32) -> u64>,
    is_mapped: Option<MappedFn>,
    on_frame: unsafe extern "C-unwind" fn(unsafe extern "C-unwind" fn(Ptr, Ptr), Ptr),
}

/// The runtime's own hook functions, the same for every mod.
#[derive(Clone, Copy)]
struct Real {
    inline: unsafe extern "C-unwind" fn(u64, InlineFn, Ptr) -> u32,
    mid: unsafe extern "C-unwind" fn(u64, SiteFn, Ptr) -> u32,
    entry: unsafe extern "C-unwind" fn(u64, SiteFn, Ptr) -> u32,
    remove: unsafe extern "C-unwind" fn(u32) -> i32,
}

/// One mod DLL.
struct Slot {
    file: String,
    init: Option<InitFn>,
    early: Option<InitFn>,
    shutdown: Option<ShutdownFn>,
    /// Its place in the load order.
    at: usize,
    /// `<mod folder>/<DLL>`, known when the runtime first calls it.
    name: OnceLock<String>,
    real: OnceLock<Real>,
    /// Runtime ids of its hooks at places that can clash.
    ids: Mutex<HashMap<u32, &'static Entry>>,
    stubs: OnceLock<Stubs>,
}

#[derive(Clone, Copy)]
struct Stubs {
    init: usize,
    early: usize,
    shutdown: usize,
    inline: usize,
    mid: usize,
    entry: usize,
    remove: usize,
}

static MAPPED: OnceLock<MappedFn> = OnceLock::new();
static OUT: OnceLock<PathBuf> = OnceLock::new();
static ON: AtomicBool = AtomicBool::new(false);
static LOADED: AtomicUsize = AtomicUsize::new(0);
/// The mod whose start has not come back. Mods start one after another, so when the next thing happens and one is still here, it threw.
static STARTING: Mutex<Option<&'static Slot>> = Mutex::new(None);
/// Held from a hook's place in our order to its registration with the runtime, so both have the same order.
static ADDING: Mutex<()> = Mutex::new(());
static WROTE: Mutex<Option<Instant>> = Mutex::new(None);

const LEARNED: &str = "hooks_seen.tsv";
const FIRST: &str = "hooks_first.tsv";

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleA(name: *const c_char) -> Ptr;
    fn GetProcAddress(m: Ptr, name: *const c_char) -> Ptr;
    fn VirtualAlloc(at: Ptr, size: usize, kind: u32, protect: u32) -> Ptr;
    fn VirtualProtect(at: Ptr, size: usize, protect: u32, old: *mut u32) -> i32;
    fn VirtualQuery(at: *const c_void, info: *mut MemInfo, size: usize) -> usize;
    fn FlushInstructionCache(process: Ptr, at: *const c_void, size: usize) -> i32;
    fn GetCurrentProcess() -> Ptr;
}

#[repr(C)]
struct MemInfo {
    base: usize,
    alloc_base: usize,
    alloc_protect: u32,
    partition: u16,
    size: usize,
    state: u32,
    protect: u32,
    kind: u32,
}

const COMMIT_RESERVE: u32 = 0x3000;
const MEM_FREE: u32 = 0x10000;
const RW: u32 = 4;
const RX: u32 = 0x20;

#[repr(C)]
struct UnicodeString {
    len: u16,
    max: u16,
    text: *const u16,
}
#[repr(C)]
struct Loaded {
    flags: u32,
    full: *const UnicodeString,
    base_name: *const UnicodeString,
    base: *mut u8,
    size: u32,
}

/// The export table's slot for `name`: where its RVA is stored.
unsafe fn export(base: *mut u8, name: &str) -> Option<*mut u32> {
    let u32_at = |rva: usize| base.add(rva).cast::<u32>().read_unaligned();
    let pe = u32_at(0x3c) as usize;
    if base.cast::<u16>().read() != 0x5a4d || u32_at(pe) != 0x4550 || base.add(pe + 24).cast::<u16>().read_unaligned() != 0x20b {
        return None;
    }
    let dir = u32_at(pe + 24 + 112) as usize;
    let dir_size = u32_at(pe + 24 + 116) as usize;
    if dir == 0 {
        return None;
    }
    let (funcs, names, ords) = (u32_at(dir + 28) as usize, u32_at(dir + 32) as usize, u32_at(dir + 36) as usize);
    for i in 0..u32_at(dir + 24) as usize {
        if CStr::from_ptr(base.add(u32_at(names + 4 * i) as usize).cast()).to_bytes() == name.as_bytes() {
            let ord = base.add(ords + 2 * i).cast::<u16>().read_unaligned() as usize;
            let at = base.add(funcs + 4 * ord).cast::<u32>();
            let rva = at.read_unaligned() as usize;
            // a forwarder (its RVA is a text inside the export table) is another DLL's function
            return (rva != 0 && !(dir..dir + dir_size).contains(&rva)).then_some(at);
        }
    }
    None
}

/// A page above `base` and within an RVA's reach of it.
unsafe fn page_near(base: *mut u8, image: usize) -> Option<*mut u8> {
    const STEP: usize = 0x10000;
    let mut at = (base as usize + image + STEP - 1) & !(STEP - 1);
    let end = base as usize + 0xf000_0000;
    while at < end {
        let mut mi: MemInfo = std::mem::zeroed();
        if VirtualQuery(at as *const c_void, &mut mi, size_of::<MemInfo>()) == 0 {
            return None;
        }
        let next = mi.base + mi.size;
        if mi.state == MEM_FREE && next >= at + STEP {
            let p = VirtualAlloc(at as Ptr, 0x1000, COMMIT_RESERVE, RW);
            if !p.is_null() {
                return Some(p.cast());
            }
        }
        at = (next.max(at + 1) + STEP - 1) & !(STEP - 1);
    }
    None
}

/// `mov r9, slot; mov rax, target; jmp rax`: calls `target` with the slot as its fourth argument (no function here has four).
unsafe fn stub(page: *mut u8, i: usize, slot: *const Slot, target: usize) -> usize {
    let p = page.add(32 * i);
    let mut b = vec![0x49, 0xb9];
    b.extend((slot as u64).to_le_bytes());
    b.extend([0x48, 0xb8]);
    b.extend((target as u64).to_le_bytes());
    b.extend([0xff, 0xe0]);
    p.copy_from_nonoverlapping(b.as_ptr(), b.len());
    p as usize
}

unsafe fn point_at(at: *mut u32, base: *mut u8, target: usize) -> bool {
    let mut old = 0;
    if VirtualProtect(at.cast(), 4, RW, &mut old) == 0 {
        return false;
    }
    at.write_unaligned((target - base as usize) as u32);
    VirtualProtect(at.cast(), 4, old, &mut old);
    true
}

/// Windows: a DLL is mapped and about to be initialized. Runs under the loader's lock, so it may not load or look up modules.
unsafe extern "system" fn on_dll(reason: u32, d: *const Loaded, _: Ptr) {
    if reason != 1 || d.is_null() {
        return;
    }
    let d = &*d;
    let Some(init_at) = export(d.base, "nxmod_init") else { return };
    let early_at = export(d.base, "nxmod_early");
    let shutdown_at = export(d.base, "nxmod_shutdown");
    let real = |at: *mut u32| std::mem::transmute::<*mut u8, InitFn>(d.base.add(at.read_unaligned() as usize));
    let file = String::from_utf16_lossy(std::slice::from_raw_parts((*d.base_name).text, (*d.base_name).len as usize / 2));
    let Some(page) = page_near(d.base, d.size as usize) else { return };
    let slot: &'static Slot = Box::leak(Box::new(Slot {
        file,
        init: Some(real(init_at)),
        early: early_at.map(real),
        shutdown: shutdown_at.map(|at| std::mem::transmute::<InitFn, ShutdownFn>(real(at))),
        at: LOADED.fetch_add(1, Relaxed),
        name: OnceLock::new(),
        real: OnceLock::new(),
        ids: Mutex::default(),
        stubs: OnceLock::new(),
    }));
    let s = Stubs {
        init: stub(page, 0, slot, our_init as *const () as usize),
        early: stub(page, 1, slot, our_early as *const () as usize),
        inline: stub(page, 2, slot, our_inline as *const () as usize),
        mid: stub(page, 3, slot, our_mid as *const () as usize),
        entry: stub(page, 4, slot, our_entry as *const () as usize),
        remove: stub(page, 5, slot, our_remove as *const () as usize),
        shutdown: stub(page, 6, slot, our_shutdown as *const () as usize),
    };
    let _ = slot.stubs.set(s);
    let mut old = 0;
    if VirtualProtect(page.cast(), 0x1000, RX, &mut old) == 0 {
        return;
    }
    FlushInstructionCache(GetCurrentProcess(), page.cast(), 0x1000);
    if point_at(init_at, d.base, s.init) {
        if let Some(at) = early_at {
            point_at(at, d.base, s.early);
        }
        if let Some(at) = shutdown_at {
            point_at(at, d.base, s.shutdown);
        }
    }
}

/// A table with every member read here (a null one can't even be looked at as a function).
unsafe fn usable(api: *const Api) -> bool {
    let word = |i: usize| api.cast::<usize>().add(i).read();
    !api.is_null() && (*api.cast::<[u32; 2]>())[1] as usize >= size_of::<Api>() && (3..=7).all(|i| word(i) != 0) && word(10) != 0
}

/// The mod's table is the runtime's, made for this mod alone, and stays where it is: `log` and `get_interface` know the mod by it.
unsafe fn take_table(slot: &'static Slot, api: *const Api, dir: *const c_char) {
    if !usable(api) || slot.real.get().is_some() {
        return;
    }
    let folder = if dir.is_null() { String::new() } else { CStr::from_ptr(dir).to_string_lossy().into_owned() };
    let folder = folder.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or("").to_string();
    let _ = slot.name.set(format!("{folder}/{}", slot.file));
    let a = &mut *(api as *mut Api);
    let _ = slot.real.set(Real { inline: a.hook_inline, mid: a.hook_mid, entry: a.hook_entry, remove: a.hook_remove });
    let s = slot.stubs.get().unwrap();
    a.hook_inline = std::mem::transmute::<usize, unsafe extern "C-unwind" fn(u64, InlineFn, Ptr) -> u32>(s.inline);
    a.hook_mid = std::mem::transmute::<usize, unsafe extern "C-unwind" fn(u64, SiteFn, Ptr) -> u32>(s.mid);
    a.hook_entry = std::mem::transmute::<usize, unsafe extern "C-unwind" fn(u64, SiteFn, Ptr) -> u32>(s.entry);
    a.hook_remove = std::mem::transmute::<usize, unsafe extern "C-unwind" fn(u32) -> i32>(s.remove);
}

unsafe fn start(slot: &'static Slot, f: Option<InitFn>, api: *const Api, dir: *const c_char) -> i32 {
    take_table(slot, api, dir);
    settle();
    *STARTING.lock().unwrap() = Some(slot);
    let rc = f.map_or(0, |f| f(api, dir));
    *STARTING.lock().unwrap() = None;
    if rc != 0 {
        drop_all(slot);
    }
    rc
}

/// The runtime takes the hooks of a mod away itself when it declines, throws or shuts down; here they go too.
fn drop_all(slot: &'static Slot) {
    let ids = std::mem::take(&mut *slot.ids.lock().unwrap());
    ids.into_values().for_each(chain::remove);
    if let Some(n) = slot.name.get() {
        chain::forget_inline(n);
    }
}

/// A mod whose start threw (EmblemWeave catches that, mods_dll.cpp) never came back to `start`.
fn settle() {
    let threw = STARTING.lock().unwrap().take();
    if let Some(slot) = threw {
        drop_all(slot);
    }
}

/// EmblemWeave: a mod's own clean-up when play ends (mod_api.h NxModShutdownFn). Its hooks may not run after it.
unsafe extern "C-unwind" fn our_shutdown(_: usize, _: usize, _: usize, slot: &'static Slot) {
    drop_all(slot);
    if let Some(f) = slot.shutdown {
        f();
    }
}

unsafe extern "C-unwind" fn our_init(api: *const Api, dir: *const c_char, _: usize, slot: &'static Slot) -> i32 {
    start(slot, slot.init, api, dir)
}
unsafe extern "C-unwind" fn our_early(api: *const Api, dir: *const c_char, _: usize, slot: &'static Slot) -> i32 {
    start(slot, slot.early, api, dir)
}

unsafe extern "C-unwind" fn our_inline(addr: u64, f: InlineFn, user: Ptr, slot: &'static Slot) -> u32 {
    let id = (slot.real.get().unwrap().inline)(addr, f, user);
    if id != 0 {
        chain::note_inline(slot.name.get().unwrap(), addr);
    }
    id
}
unsafe extern "C-unwind" fn our_mid(addr: u64, f: Option<SiteFn>, user: Ptr, slot: &'static Slot) -> u32 {
    site_hook(Kind::Mid, addr, f, user, slot)
}
unsafe extern "C-unwind" fn our_entry(addr: u64, f: Option<SiteFn>, user: Ptr, slot: &'static Slot) -> u32 {
    site_hook(Kind::Entry, addr, f, user, slot)
}
unsafe fn site_hook(kind: Kind, addr: u64, f: Option<SiteFn>, user: Ptr, slot: &'static Slot) -> u32 {
    let Some(f) = f else { return 0 }; // as the runtime answers it
    let real = slot.real.get().unwrap();
    let _order = ADDING.lock().unwrap();
    let e = chain::add(slot.name.get().unwrap(), slot.at, kind, addr, f, user);
    let id = (if kind == Kind::Mid { real.mid } else { real.entry })(addr, chain::call, e as *const Entry as Ptr);
    if id == 0 {
        chain::remove(e);
    } else {
        slot.ids.lock().unwrap().insert(id, e);
    }
    id
}
unsafe extern "C-unwind" fn our_remove(id: u32, _: usize, _: usize, slot: &'static Slot) -> i32 {
    let e = slot.ids.lock().unwrap().remove(&id);
    if let Some(e) = e {
        chain::remove(e);
    }
    (slot.real.get().unwrap().remove)(id)
}

unsafe fn say(api: *const Api, level: i32, text: &str) {
    if let Ok(t) = std::ffi::CString::new(text) {
        ((*api).log)(api, level, t.as_ptr());
    }
}

/// One instruction of the game's code: guest addresses are host addresses (mod_api.h).
fn game_code(addr: u64) -> Option<u32> {
    thread_local!(static PAGE: std::cell::Cell<u64> = const { std::cell::Cell::new(u64::MAX) });
    let page = addr >> 12;
    if addr & 3 != 0 || (PAGE.get() != page && unsafe { MAPPED.get()?(addr, 4) } == 0) {
        return None;
    }
    PAGE.set(page);
    Some(unsafe { (addr as *const u32).read() })
}

/// The runtime loads us: listen for the mods that load after us.
#[no_mangle]
unsafe extern "C-unwind" fn nxmod_early(api: *const Api, dir: *const c_char) -> i32 {
    if !usable(api) || dir.is_null() || ON.swap(true, Relaxed) {
        return 0;
    }
    let dir = PathBuf::from(CStr::from_ptr(dir).to_string_lossy().into_owned());
    chain::read_first(&std::fs::read_to_string(dir.join(FIRST)).unwrap_or_default());
    chain::read_learned(&std::fs::read_to_string(dir.join(LEARNED)).unwrap_or_default());
    let _ = OUT.set(dir);
    if let (Some(call), Some(mapped)) = ((*api).call_guest, (*api).is_mapped) {
        let _ = MAPPED.set(mapped);
        chain::set_game(chain::Game { call, read: game_code });
    }
    let reg = GetProcAddress(GetModuleHandleA(c"ntdll.dll".as_ptr()), c"LdrRegisterDllNotification".as_ptr());
    let mut cookie: Ptr = std::ptr::null_mut();
    let ok = !reg.is_null() && {
        type Register = unsafe extern "system" fn(u32, unsafe extern "system" fn(u32, *const Loaded, Ptr), Ptr, *mut Ptr) -> i32;
        std::mem::transmute::<Ptr, Register>(reg)(0, on_dll, std::ptr::null_mut(), &mut cookie) == 0
    };
    if ok {
        say(api, 2, "ready: mods that hook the same place will all get their turn");
    } else {
        say(api, 1, "Windows gives no notice of loaded DLLs here: mods that hook the same place stay as they are");
    }
    0
}

#[no_mangle]
unsafe extern "C-unwind" fn nxmod_init(api: *const Api, _: *const c_char) -> i32 {
    if usable(api) {
        ((*api).on_frame)(on_frame, std::ptr::null_mut());
    }
    0
}

/// Writes what was learned, at most every five seconds.
unsafe extern "C-unwind" fn on_frame(_: Ptr, _: Ptr) {
    settle();
    let mut last = WROTE.lock().unwrap();
    if last.is_some_and(|t| t.elapsed() < Duration::from_secs(5)) || !chain::news() {
        return;
    }
    *last = Some(Instant::now());
    if let Some(dir) = OUT.get() {
        write(&dir.join(LEARNED), &chain::learned_text());
    }
}

fn write(to: &Path, text: &str) {
    if std::fs::read_to_string(to).is_ok_and(|t| t == text) {
        return;
    }
    let tmp = to.with_extension("tmp");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, to);
    }
}
