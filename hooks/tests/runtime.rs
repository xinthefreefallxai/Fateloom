//! The built DLL between a made-up runtime and made-up mods, on real Windows calls. The runtime loads and starts mods in the steps
//! of the recomps' mods_dll.cpp (load_dll_mods, load_one, start_all) and runs hooks by the rules of hooks.cpp (registration order,
//! the first "handled" ends it).
#![cfg(all(windows, target_arch = "x86_64"))]
use std::ffi::{c_char, c_void, CStr, CString};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

type Ptr = *mut c_void;
type SiteFn = unsafe extern "C-unwind" fn(Ptr, u64, Ptr) -> i32;
type FrameFn = unsafe extern "C-unwind" fn(Ptr, Ptr);
type InitFn = unsafe extern "C-unwind" fn(*const Api, *const c_char) -> i32;

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryExW(name: *const u16, file: Ptr, flags: u32) -> Ptr;
    fn VirtualAlloc(at: Ptr, size: usize, kind: u32, protect: u32) -> Ptr;
    fn GetProcAddress(m: Ptr, name: *const c_char) -> Option<InitFn>;
}

#[repr(C)]
struct Api {
    version: u32,
    size: u32,
    game_id: *const c_char,
    main_base: u64,
    log: unsafe extern "C-unwind" fn(*const Api, i32, *const c_char),
    hook_inline: unsafe extern "C-unwind" fn(u64, Ptr, Ptr) -> u32,
    hook_mid: unsafe extern "C-unwind" fn(u64, SiteFn, Ptr) -> u32,
    hook_entry: unsafe extern "C-unwind" fn(u64, SiteFn, Ptr) -> u32,
    hook_remove: unsafe extern "C-unwind" fn(u32) -> i32,
    call_guest: unsafe extern "C-unwind" fn(Ptr, u64, *const u64, i32) -> u64,
    is_mapped: unsafe extern "C-unwind" fn(u64, u64) -> i32,
    on_frame: unsafe extern "C-unwind" fn(FrameFn, Ptr),
}

#[derive(Default)]
struct Runtime {
    next: u32,
    /// (id, midhook, address, function, user)
    hooks: Vec<(u32, bool, u64, usize, usize)>,
    starting: Vec<u32>,
    frame: Vec<usize>,
    /// (api, mod)
    names: Vec<(usize, String)>,
    said: Vec<String>,
}
static RT: Mutex<Option<Runtime>> = Mutex::new(None);
fn rt<R>(f: impl FnOnce(&mut Runtime) -> R) -> R {
    f(RT.lock().unwrap().get_or_insert_with(Runtime::default))
}

unsafe extern "C-unwind" fn log(api: *const Api, _: i32, t: *const c_char) {
    let t = CStr::from_ptr(t).to_string_lossy().into_owned();
    rt(|r| {
        // the runtime knows a mod by its table's address
        let who = r.names.iter().find(|n| n.0 == api as usize).unwrap().1.clone();
        r.said.push(if t == ")" { t } else { format!("{who}{t}") });
    })
}
fn add(mid: bool, addr: u64, f: SiteFn, user: Ptr) -> u32 {
    rt(|r| {
        r.next += 1;
        r.hooks.push((r.next, mid, addr, f as usize, user as usize));
        r.starting.push(r.next);
        r.next
    })
}
unsafe extern "C-unwind" fn hook_inline(_: u64, _: Ptr, _: Ptr) -> u32 {
    0
}
unsafe extern "C-unwind" fn hook_mid(a: u64, f: SiteFn, u: Ptr) -> u32 {
    add(true, a, f, u)
}
unsafe extern "C-unwind" fn hook_entry(a: u64, f: SiteFn, u: Ptr) -> u32 {
    add(false, a, f, u)
}
unsafe extern "C-unwind" fn hook_remove(id: u32) -> i32 {
    rt(|r| {
        let n = r.hooks.len();
        r.hooks.retain(|h| h.0 != id);
        (r.hooks.len() < n) as i32
    })
}
/// A made-up game function that only reads, in a page of its own: mov w0, #5; ret.
const LOOKUP: u64 = 0x71_0000_0000;
unsafe extern "C-unwind" fn call_guest(c: Ptr, addr: u64, _: *const u64, _: i32) -> u64 {
    if addr == LOOKUP {
        let saved = c.cast::<[u64; 96]>().read();
        let x0 = lookup(c);
        c.cast::<[u64; 96]>().write(saved);
        return x0;
    }
    if addr == 0x2000 {
        rt(|r| r.said.push("rest".into())) // the site's own function has no callout
    } else {
        game(addr)
    }
    0
}
unsafe extern "C-unwind" fn is_mapped(a: u64, _: u64) -> i32 {
    (a == LOOKUP) as i32
}
unsafe extern "C-unwind" fn on_frame(f: FrameFn, _: Ptr) {
    rt(|r| r.frame.push(f as usize))
}

fn game(addr: u64) {
    let now: Vec<_> = rt(|r| r.hooks.iter().filter(|h| h.2 == addr).copied().collect());
    for h in now {
        let f: SiteFn = unsafe { std::mem::transmute(h.3) };
        if unsafe { f(std::ptr::null_mut(), addr, h.4 as Ptr) } != 0 {
            return;
        }
    }
    rt(|r| r.said.push("game".into()))
}
unsafe fn lookup(c: Ptr) -> u64 {
    let now: Vec<_> = rt(|r| r.hooks.iter().filter(|h| h.2 == LOOKUP).copied().collect());
    for h in now {
        if std::mem::transmute::<usize, SiteFn>(h.3)(c, LOOKUP, h.4 as Ptr) != 0 {
            return c.cast::<u64>().read();
        }
    }
    c.cast::<u64>().write(5);
    5
}
/// The answer for x0 = 1000, x1 = `case`.
fn ask(case: u64) -> u64 {
    let mut regs = [0u64; 96];
    (regs[0], regs[1]) = (1000, case);
    unsafe { lookup(regs.as_mut_ptr().cast()) }
}
fn play(addr: u64) -> String {
    rt(|r| r.said.clear());
    game(addr);
    rt(|r| r.said.join(" "))
}

fn load(mods: &Path) {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(mods).unwrap().flatten().map(|e| e.path()).collect();
    dirs.sort();
    let mut start: Vec<(InitFn, &'static Api, CString)> = Vec::new();
    for d in dirs {
        let dll = std::fs::read_dir(d.join("exefs")).unwrap().flatten().next().unwrap().path();
        let wide: Vec<u16> = dll.as_os_str().encode_wide().chain([0]).collect();
        let h = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), 0x100 | 0x1000) };
        assert!(!h.is_null(), "{}: {}", dll.display(), std::io::Error::last_os_error());
        let init = unsafe { GetProcAddress(h, c"nxmod_init".as_ptr()) }.unwrap();
        let api: &'static Api = Box::leak(Box::new(Api {
            version: 6, size: size_of::<Api>() as u32, game_id: c"test".as_ptr(), main_base: 0, log, hook_inline,
            hook_mid, hook_entry, hook_remove, call_guest, is_mapped, on_frame,
        }));
        rt(|r| r.names.push((api as *const Api as usize, d.file_name().unwrap().to_string_lossy()[..1].to_string())));
        let dir = CString::new(d.to_string_lossy().into_owned()).unwrap();
        if let Some(early) = unsafe { GetProcAddress(h, c"nxmod_early".as_ptr()) } {
            assert_eq!(unsafe { early(api, dir.as_ptr()) }, 0);
        }
        start.push((init, api, dir));
    }
    for (init, api, dir) in start {
        rt(|r| r.starting.clear());
        if unsafe { init(api, dir.as_ptr()) } != 0 {
            for id in rt(|r| std::mem::take(&mut r.starting)) {
                unsafe { hook_remove(id) };
            }
        }
    }
}

#[test]
fn mods_that_hook_the_same_place_all_run() {
    // where cargo puts them below target/<profile> differs between its versions
    let exe = std::env::current_exe().unwrap();
    let built = |names: &[&str]| exe.ancestors().skip(1).flat_map(|d| names.iter().map(move |n| d.join(n))).find(|p| p.is_file()).unwrap_or_else(|| panic!("{names:?} not found above {}", exe.display()));
    let mods = std::env::temp_dir().join(format!("fateloom_hooks_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&mods);
    let put = |name: &str, from: PathBuf| {
        std::fs::create_dir_all(mods.join(name).join("exefs")).unwrap();
        std::fs::copy(&from, mods.join(name).join("exefs").join(from.file_name().unwrap())).unwrap_or_else(|e| panic!("{}: {e}", from.display()));
    };
    put("00-Fateloom hooks", built(&["fateloom_hooks.dll", "deps/fateloom_hooks.dll"]));
    let made_up = built(&["examples/made_up_mod.dll"]);
    for m in ["a takes", "b watches", "c wraps", "d declines", "e takes"] {
        put(m, made_up.clone());
    }
    std::fs::write(mods.join("00-Fateloom hooks/hooks_first.tsv"), "entryhook\t0x1000\te takes/made_up_mod.dll\n").unwrap();
    unsafe {
        let code = VirtualAlloc(LOOKUP as Ptr, 0x1000, 0x3000, 4).cast::<u32>();
        assert_eq!(code as u64, LOOKUP);
        code.write(0x5280_00a0);
        code.add(1).write(0xd65f_03c0);
    }
    load(&mods);

    // the first call is the runtime's own order; then every mod gets its turn and the chosen one of the two that take over wins
    assert_eq!(play(0x1000), "a");
    (0..4).for_each(|_| drop(play(0x1000)));
    assert_eq!(play(0x1000), "c( b e )");
    assert_eq!(play(0x2000), "a");
    (0..4).for_each(|_| drop(play(0x2000)));
    assert_eq!(play(0x2000), "b a");

    // a and e both replace the lookup: a changes case 1, e case 2, both of them case 3 (e was not chosen there, so a goes first)
    (0..3).for_each(|_| _ = ask(0));
    assert_eq!([0, 1, 2, 3].map(ask), [5, u64::from(b'a'), u64::from(b'e'), u64::from(b'a')]);

    let frames = rt(|r| r.frame.clone());
    assert_eq!(frames.len(), 1);
    unsafe { std::mem::transmute::<usize, FrameFn>(frames[0])(std::ptr::null_mut(), std::ptr::null_mut()) };
    let seen = std::fs::read_to_string(mods.join("00-Fateloom hooks/hooks_seen.tsv")).unwrap();
    let at: Vec<&str> = seen.lines().filter(|l| l.contains("\t0x1000\t")).collect();
    assert_eq!(at, [
        "entryhook\t0x1000\twraps\tc wraps/made_up_mod.dll",
        "entryhook\t0x1000\twatches\tb watches/made_up_mod.dll",
        "entryhook\t0x1000\ttakes over\te takes/made_up_mod.dll",
        "entryhook\t0x1000\ttakes over\ta takes/made_up_mod.dll",
        "together\tentryhook\t0x1000\tone",
    ]);
    assert!(seen.contains(&format!("together\tentryhook\t{LOOKUP:#x}\tdiffer\n")), "{seen}");
    // (the DLLs stay loaded, so their folder can't be removed)
}
