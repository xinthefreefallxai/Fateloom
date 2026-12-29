//! A made-up code mod for `tests/runtime.rs`. Its folder's name says what its hooks do: "... wraps", "... takes", "... watches",
//! "... declines" (hooks, then answers that it does not want to start).
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering::*};
use std::sync::OnceLock;

type Ptr = *mut c_void;
type SiteFn = unsafe extern "C-unwind" fn(Ptr, u64, Ptr) -> i32;

/// The start of NxModApi.
#[repr(C)]
pub struct Api {
    version: u32,
    size: u32,
    game_id: *const c_char,
    main_base: u64,
    log: unsafe extern "C-unwind" fn(*const Api, i32, *const c_char),
    hook_inline: Ptr,
    hook_mid: unsafe extern "C-unwind" fn(u64, SiteFn, Ptr) -> u32,
    hook_entry: unsafe extern "C-unwind" fn(u64, SiteFn, Ptr) -> u32,
    hook_remove: unsafe extern "C-unwind" fn(u32) -> i32,
    call_guest: unsafe extern "C-unwind" fn(Ptr, u64, *const u64, i32) -> u64,
}

static API: AtomicPtr<Api> = AtomicPtr::new(std::ptr::null_mut());
static NAME: OnceLock<String> = OnceLock::new();
static INSIDE: AtomicBool = AtomicBool::new(false);

unsafe fn say(t: &str) {
    let api = API.load(Relaxed);
    let t = std::ffi::CString::new(t).unwrap();
    ((*api).log)(api, 2, t.as_ptr());
}

unsafe extern "C-unwind" fn hook(c: Ptr, addr: u64, _: Ptr) -> i32 {
    let name = NAME.get().unwrap();
    if name.ends_with("wraps") {
        if INSIDE.load(Relaxed) {
            return 0;
        }
        INSIDE.store(true, Relaxed);
        say("(");
        ((*API.load(Relaxed)).call_guest)(c, addr, std::ptr::null(), 0);
        say(")");
        INSIDE.store(false, Relaxed);
        return 1;
    }
    say("");
    !name.ends_with("watches") as i32
}

/// Its own version of a lookup: the mod's first letter in the case it changes ("a" 1, "e" 2, both 3), else what the game answers.
unsafe extern "C-unwind" fn answer(c: Ptr, _: u64, _: Ptr) -> i32 {
    let x = c.cast::<u64>();
    assert_eq!(x.read(), 1000);
    let me = std::path::Path::new(NAME.get().unwrap()).file_name().unwrap().to_string_lossy().as_bytes()[0];
    let case = x.add(1).read();
    x.write(if case == 3 || case == if me == b'a' { 1 } else { 2 } { me as u64 } else { 5 });
    1
}

#[no_mangle]
pub unsafe extern "C-unwind" fn nxmod_init(api: *mut Api, dir: *const c_char) -> i32 {
    API.store(api, Relaxed);
    let _ = NAME.set(CStr::from_ptr(dir).to_string_lossy().into_owned());
    ((*api).hook_entry)(0x1000, hook, std::ptr::null_mut());
    let extra = ((*api).hook_entry)(0x1000, hook, std::ptr::null_mut());
    assert_eq!(((*api).hook_remove)(extra), 1);
    ((*api).hook_mid)(0x2000, hook, std::ptr::null_mut());
    if NAME.get().unwrap().ends_with("takes") {
        ((*api).hook_entry)(0x71_0000_0000, answer, std::ptr::null_mut());
    }
    NAME.get().unwrap().ends_with("declines") as i32
}
