//! Win64 only. NxModApi in runtime/include/nxrt/mod_api.h O:180–290,
//! F:132–228, E:142–248. O, F and E are defined in docs/DLL_MODS.md.
//! Every pointer and function address occupies one machine word. Keep
//! unmodified words (including null slots) as received, never read past v6.
use fateloom::{
    dllmerge::{self, Plan},
    host::Kind,
};
use std::{
    ffi::{c_char, CStr, CString},
    fs::{File, OpenOptions},
    io::Write,
    mem::transmute,
    os::windows::ffi::OsStrExt,
    path::Path,
    ptr,
    sync::{
        atomic::{AtomicBool, AtomicU8, Ordering::*},
        Mutex, OnceLock,
    },
};

#[path = "chain.rs"]
mod chain;
#[path = "edit.rs"]
mod edit;

#[derive(Clone, Copy)]
#[repr(C)]
pub struct Api {
    version: u32,
    size: u32,
    game: usize,
    base: u64,
    log: usize,
    inline: usize,
    mid: usize,
    entry: usize,
    remove: usize,
    guest: usize,
    mapped: usize,
    frame: usize,
    is_fn: usize,
    make: usize,
    writable: usize,
    edit: usize,
    count: usize,
    folder: usize,
    read: usize,
    write: usize,
    decode: usize,
    encode: usize,
    alloc: usize,
    free: usize,
    panel: usize,
    visible: usize,
    interface: usize,
    notice: usize,
}

extern "system" {
    fn LoadLibraryExW(path: *const u16, file: usize, flags: u32) -> usize;
    fn GetModuleHandleExW(flags: u32, address: usize, module: *mut usize) -> i32;
    fn GetProcAddress(module: usize, name: *const c_char) -> usize;
}
extern "C" {
    fn start_child(f: usize, api: *const Api, dir: *const c_char, rc: &mut i32) -> bool;
    fn stop_child(f: usize) -> bool;
    fn visit_frame(f: usize, ctx: usize, user: usize) -> bool;
    fn visit_panel(f: usize, ui: usize, user: usize) -> bool;
}
const WAITING: u8 = 0;
const EARLY: u8 = 1;
const ACTIVE: u8 = 2;
const OFF: u8 = 3;

struct Child {
    name: String,
    dir: CString,
    api: Api,
    phase: AtomicU8,
    init: OnceLock<usize>,
    shutdown: OnceLock<usize>,

    edited: AtomicBool,
}
struct Host {
    original: usize,
    plan: Plan,
    children: Vec<Child>,
    folders: Vec<usize>,
    log: Mutex<Option<File>>,
    stopping: AtomicBool,
    directory: std::path::PathBuf,
    panels: Mutex<Vec<(usize, CString, usize, usize)>>,
    notices: Mutex<std::collections::VecDeque<(usize, i32, String)>>,
    ready: AtomicBool,
    next_notice: Mutex<Option<std::time::Instant>>,
}

static HOST: OnceLock<Host> = OnceLock::new();
fn host() -> &'static Host {
    HOST.get().expect("host installed before any child call")
}
fn child(i: usize) -> &'static Child {
    &host().children[i]
}
fn real() -> &'static Api {
    // The original may have only 208 bytes. The zero-extended copy of the
    // unchanged table is used for function lookups, never as runtime identity.
    ORIGINAL.get().unwrap()
}
static ORIGINAL: OnceLock<Api> = OnceLock::new();
fn alive(i: usize) -> bool {
    child(i).phase.load(Acquire) != OFF && !host().stopping.load(Acquire)
}

fn report(msg: &str) {
    if let Some(file) = host().log.lock().unwrap().as_mut() {
        let _ = writeln!(file, "{}", msg.replace(['\r', '\n'], " "));
    }
}
type Message = unsafe extern "C" fn(usize, i32, *const c_char);
fn tell(api: usize, f: usize, severity: i32, text: &str) {
    if f != 0 {
        if let Ok(s) = CString::new(text) {
            unsafe { transmute::<usize, Message>(f)(api, severity, s.as_ptr()) }
        }
    }
}
fn warning(msg: &str) {
    report(msg);
    tell(host().original, real().log, 1, msg);
    let mut warnings = WARNINGS.lock().unwrap();
    if warnings.len() < 128 {
        warnings.push(msg.to_owned());
    }
    drop(warnings);
    if host().ready.load(Acquire) {
        tell(host().original, real().notice, 1, msg);
        unsafe { add_warning_panel(real()) }
    }
}
static PANEL_ADDED: AtomicBool = AtomicBool::new(false);
unsafe fn add_warning_panel(raw: &Api) {
    if raw.panel != 0 && !PANEL_ADDED.swap(true, AcqRel) {
        transmute::<usize, Panel>(raw.panel)(
            c"Fateloom - check DLL mods".as_ptr() as usize,
            warning_panel as *const () as usize,
            0,
        );
    }
}
// O/E mod_notice.h:21-32. Flush accepted children in registration order.
// The API has no queue acknowledgement. Pace overflow on the frame thread.
static WARNINGS: Mutex<Vec<String>> = Mutex::new(Vec::new());
#[repr(C)]
struct Ui {
    size: u32,
    text: unsafe extern "C" fn(*const c_char),
}
unsafe extern "C" fn warning_panel(ui: *const Ui, _: usize) {
    if ui.is_null() {
        return;
    }
    let messages = WARNINGS.lock().unwrap().clone();
    for msg in messages {
        if let Ok(c) = CString::new(msg) {
            ((*ui).text)(c.as_ptr())
        }
    }
}
unsafe fn show_warnings(api: usize, raw: &Api) {
    let messages = WARNINGS.lock().unwrap().clone();
    if messages.is_empty() {
        return;
    }
    tell(
        api,
        raw.notice,
        0,
        &format!(
            "Fateloom: {} Check the Fateloom panel in Mods.",
            messages[0]
        ),
    );
    add_warning_panel(raw)
}
unsafe extern "C" fn next_notice(_: usize, _: usize) {
    let mut next = host().next_notice.lock().unwrap();
    if next.is_some_and(|time| std::time::Instant::now() < time) {
        return;
    }
    *next = Some(std::time::Instant::now() + std::time::Duration::from_secs(9));
    drop(next);
    let item = host().notices.lock().unwrap().pop_front();
    if let Some((owner, level, msg)) = item {
        if child(owner).phase.load(Acquire) == ACTIVE {
            tell(host().original, real().notice, level, &msg)
        }
    }
}
unsafe fn publish() {
    let mut panels = std::mem::take(&mut *host().panels.lock().unwrap());
    panels.retain(|(i, ..)| child(*i).phase.load(Acquire) == ACTIVE);
    for (i, title, f, u) in &panels {
        let mut label = title.clone();
        if panels.iter().filter(|(_, t, ..)| t == title).count() > 1 {
            label =
                CString::new(format!("{} ({})", title.to_string_lossy(), child(*i).name)).unwrap();
        }
        publish_panel(*i, &label, *f, *u);
    }
    let mut pending = host().notices.lock().unwrap();
    pending.retain(|(i, ..)| child(*i).phase.load(Acquire) == ACTIVE);
    host().ready.store(true, Release);
    let count = pending.len().min(if WARNINGS.lock().unwrap().is_empty() {
        8
    } else {
        7
    });
    let batch: Vec<_> = pending.drain(..count).collect();
    let more = !pending.is_empty();
    drop(pending);
    show_warnings(host().original, real());
    for (_, severity, text) in batch {
        tell(host().original, real().notice, severity, &text)
    }
    if more && real().frame != 0 {
        *host().next_notice.lock().unwrap() =
            Some(std::time::Instant::now() + std::time::Duration::from_secs(9));
        let add: unsafe extern "C" fn(unsafe extern "C" fn(usize, usize), usize) =
            transmute(real().frame);
        add(next_notice, 0)
    }
}
unsafe fn message(i: usize, f: usize, severity: i32, s: *const c_char) {
    if s.is_null() {
        return;
    }
    let msg = format!(
        "{} — {}",
        child(i).name,
        CStr::from_ptr(s).to_string_lossy()
    );
    if f == real().notice {
        let mut pending = host().notices.lock().unwrap();
        if !host().ready.load(Acquire) {
            if pending.iter().filter(|(owner, ..)| *owner == i).count() < 8 {
                pending.push_back((i, severity, msg));
            }
            return;
        }
        if !alive(i) {
            return;
        }
    }
    tell(host().original, f, severity, &msg);
}

// E runtime/src/services/mod_interfaces.cpp:95–101,124–139,158–160.
// nxp.nxmod returns the caller's own table. An unbound child cannot
// use another mod's storage, events, identity or services.
unsafe extern "C" fn interface(api: usize, name: *const c_char, version: u32) -> usize {
    if name.is_null() || CStr::from_ptr(name).to_bytes().starts_with(b"emblemweave.") {
        return 0;
    }
    let get: unsafe extern "C" fn(usize, *const c_char, u32) -> usize = transmute(real().interface);
    get(api, name, version)
}
extern "C" fn count() -> u32 {
    host().folders.len() as u32
}
extern "C" fn folder(i: u32) -> usize {
    host().folders.get(i as usize).copied().unwrap_or(0)
}

struct Callback {
    owner: usize,
    f: usize,
    user: usize,
    failures: AtomicU8,
}
impl Callback {
    fn new(owner: usize, f: usize, user: usize) -> Self {
        Self {
            owner,
            f,
            user,
            failures: AtomicU8::new(0),
        }
    }
    fn live(&self) -> bool {
        child(self.owner).phase.load(Acquire) != OFF && self.failures.load(Acquire) < 3
    }
    fn fault(&self, which: &str) {
        self.failures
            .try_update(AcqRel, Acquire, |n| Some(n.saturating_add(1)))
            .ok();
        warning(&format!(
            "{} failed during {which}. Check this mod before playing again.",
            child(self.owner).name
        ));
    }
    // The runtime may retain callbacks even after the mod declines. Keep
    // their argument alive like the module and its API for the entire run.
    fn keep(self) -> usize {
        Box::into_raw(Box::new(self)) as usize
    }
}
unsafe extern "C" fn frame(ctx: usize, p: usize) {
    let cb = &*(p as *const Callback);
    if cb.live() && !visit_frame(cb.f, ctx, cb.user) {
        cb.fault("a frame update")
    }
}
unsafe extern "C" fn thunk(ctx: usize, p: usize) {
    let cb = &*(p as *const Callback);
    if cb.live() {
        if visit_frame(cb.f, ctx, cb.user) {
            return;
        }
        cb.fault("a game callback");
    }
    // recomp/include/nxrecomp/ctx.h:60–61, runtime/src/services/mods_dll.cpp
    // F:269–277, E:756–795. Ctx starts with the integer registers.
    *(ctx as *mut u64) = 0;
}
unsafe extern "C" fn draw(ui: usize, p: usize) {
    let cb = &*(p as *const Callback);
    if cb.live() && !visit_panel(cb.f, ui, cb.user) {
        cb.fault("drawing a panel")
    }
}
type Panel = unsafe extern "C" fn(usize, usize, usize) -> i32;
unsafe fn publish_panel(i: usize, title: &CStr, f: usize, user: usize) -> i32 {
    let add: Panel = transmute(real().panel);
    add(
        title.as_ptr() as usize,
        draw as *const () as usize,
        Callback::new(i, f, user).keep(),
    )
}

unsafe fn panel(i: usize, a: usize, b: usize, c: usize) -> i32 {
    if !alive(i) {
        return 0;
    }
    // O/F/E D:475-482 / 653-669 / 918-945. Defer only panel functions
    // inside loaded modules (FROM_ADDRESS | UNCHANGED_REFCOUNT).
    // Pass game addresses straight to the port's shared open_list slot.
    let mut module = 0;
    let mut pending = host().panels.lock().unwrap();
    if child(i).phase.load(Acquire) == ACTIVE
        || b == 0
        || GetModuleHandleExW(6, b, &mut module) == 0
    {
        drop(pending);
        return transmute::<usize, Panel>(real().panel)(a, b, c);
    }
    if a == 0 {
        return 0;
    }
    let title = CStr::from_ptr(a as *const c_char);
    if title.is_empty() {
        return 0;
    }
    pending.push((i, title.to_owned(), b, c));
    1
}

fn bind<const I: usize>(a: &mut Api) {
    unsafe extern "C" fn log<const I: usize>(_: usize, l: i32, s: *const c_char) {
        message(I, real().log, l, s)
    }
    unsafe extern "C" fn notice<const I: usize>(_: usize, l: i32, s: *const c_char) {
        message(I, real().notice, l, s)
    }
    unsafe extern "C" fn on_frame<const I: usize>(f: usize, u: usize) {
        if f != 0 && alive(I) {
            let register: unsafe extern "C" fn(unsafe extern "C" fn(usize, usize), usize) =
                transmute(real().frame);
            register(frame, Callback::new(I, f, u).keep());
        }
    }
    unsafe extern "C" fn make<const I: usize>(f: usize, u: usize) -> u64 {
        if f == 0 || !alive(I) {
            return 0;
        }
        let register: unsafe extern "C" fn(unsafe extern "C" fn(usize, usize), usize) -> u64 =
            transmute(real().make);
        register(thunk, Callback::new(I, f, u).keep())
    }
    unsafe extern "C" fn add_panel<const I: usize>(a: usize, b: usize, c: usize) -> i32 {
        panel(I, a, b, c)
    }
    macro_rules! wrap {
        ($slot:ident,$f:expr) => {
            if a.$slot != 0 {
                a.$slot = $f as *const () as usize;
            }
        };
    }
    wrap!(log, log::<I>);
    wrap!(notice, notice::<I>);
    wrap!(inline, chain::add::<I, 0>);
    wrap!(mid, chain::add::<I, 1>);
    wrap!(entry, chain::add::<I, 2>);
    wrap!(remove, chain::remove);
    wrap!(frame, on_frame::<I>);
    wrap!(make, make::<I>);
    wrap!(edit, edit::register::<I>);
    wrap!(panel, add_panel::<I>);
    wrap!(count, count);
    wrap!(folder, folder);
    wrap!(interface, interface);
}
const BIND: [fn(&mut Api); dllmerge::LIMIT] = include!(concat!(env!("OUT_DIR"), "/slots.rs"));

fn withdraw(i: usize) {
    child(i).phase.store(OFF, Release);
    chain::withdraw(i);
}

unsafe fn start(i: usize, entry: usize, early: bool) {
    let m = child(i);
    let step = if early { "early" } else { "init" };
    report(&format!("Starting {} ({step})", m.name));
    let mut rc = 0;
    if !start_child(entry, &m.api, m.dir.as_ptr(), &mut rc) || rc != 0 {
        withdraw(i);
        let reason = if rc == 0 {
            "threw an exception".to_string()
        } else {
            format!("declined to start ({rc})")
        };
        let edits = if m.edited.load(Acquire) {
            " Its data changes remain until restart."
        } else {
            ""
        };
        warning(&format!(
            "{} {reason}.{edits} Check the mod's requirements and the DLL report.",
            m.name
        ));
    } else if early {
        m.phase.store(EARLY, Release);
        report(&format!("Finished early start for {}", m.name));
    } else {
        m.phase.store(ACTIVE, Release);
        report(&format!("Started {}", m.name));
    }
}

// O/F/E D:677–785 / 472–511 / 1333–1426. No loader notifications,
// export rewriting or work in DllMain. Never unload a started DLL.
unsafe fn load(i: usize, root: &Path) {
    let m = child(i);
    let path = dllmerge::child_path(root, &m.name);
    let full: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    report(&format!("Loading {}", m.name));
    let module = LoadLibraryExW(full.as_ptr(), 0, 0x1100);
    if module == 0 {
        let error = std::io::Error::last_os_error();
        withdraw(i);
        warning(&format!(
            "{} could not load ({error}). Check its required files.",
            m.name
        ));
        return;
    }
    report(&format!("Loaded {}", m.name));
    let init = GetProcAddress(module, c"nxmod_init".as_ptr());
    if init == 0 {
        withdraw(i);
        warning(&format!(
            "{} has no mod entry point. Check its installation.",
            m.name
        ));
        return;
    }
    let _ = m.init.set(init);
    let _ = m
        .shutdown
        .set(GetProcAddress(module, c"nxmod_shutdown".as_ptr()));
    let early = GetProcAddress(module, c"nxmod_early".as_ptr());
    if early != 0 {
        start(i, early, true)
    }
}

unsafe fn setup(api: *const Api, dir: &Path) -> Result<(), String> {
    let version = ptr::addr_of!((*api).version).read();
    let size = ptr::addr_of!((*api).size).read();
    if !matches!((version, size), (6, 208) | (7, 216)) {
        return Err("Unsupported mod API version or size".into());
    }
    let mut raw: Api = std::mem::zeroed();
    ptr::copy_nonoverlapping(
        api.cast::<u8>(),
        ptr::addr_of_mut!(raw).cast(),
        size as usize,
    );
    let mut plan = dllmerge::verify(dir).map_err(|e| e.to_string())?;
    plan.keep_frame_order(raw.base);
    if (plan.port == Kind::FefwRecomp) != (version == 6) {
        return Err("The PC port changed".into());
    }
    let root = dir.parent().ok_or("Missing mods folder")?;

    // mod_folder is lexically normalized (O/F/E D:384-400 / 322-338 /
    // 846-862), whereas mod_dir can retain a leading . or parent component.
    let host_dir = std::path::absolute(dir).map_err(|e| e.to_string())?;
    let mut folders = Vec::new();
    if raw.count != 0 && raw.folder != 0 {
        let n = transmute::<usize, unsafe extern "C" fn() -> u32>(raw.count)();
        let get: unsafe extern "C" fn(u32) -> *const c_char = transmute(raw.folder);
        for j in 0..n {
            let ptr = get(j);
            if ptr.is_null() {
                return Err("The mod list changed".into());
            }
            let path = Path::new(CStr::from_ptr(ptr).to_str().map_err(|e| e.to_string())?);
            if std::path::absolute(path).map_err(|e| e.to_string())? != host_dir {
                folders.push(ptr as usize)
            }
        }
        if folders.len() + 1 != n as usize {
            return Err("The host folder was missing or repeated in the mod list".into());
        }
    }
    let mut children = Vec::new();
    for (i, name) in plan.dlls.iter().enumerate() {
        let mut copy = raw;
        BIND[i](&mut copy);
        let path = root.join(plan.sources[name].rsplit_once("/exefs/").unwrap().0);
        let dir =
            CString::new(path.to_string_lossy().replace('/', "\\")).map_err(|e| e.to_string())?;
        children.push(Child {
            name: name.clone(),
            dir,
            api: copy,
            phase: AtomicU8::new(WAITING),
            init: OnceLock::new(),
            shutdown: OnceLock::new(),

            edited: AtomicBool::new(false),
        });
    }
    let log = (0..100).find_map(|n| {
        let name = format!("run-{}-{n}.log", std::process::id());
        OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(dir.join(name))
            .ok()
    });
    ORIGINAL.set(raw).map_err(|_| "Already loaded")?;
    HOST.set(Host {
        original: api as usize,
        plan,
        children,
        folders,
        log: Mutex::new(log),
        stopping: AtomicBool::new(false),
        directory: host_dir.clone(),
        panels: Mutex::default(),
        notices: Mutex::default(),
        ready: AtomicBool::new(false),
        next_notice: Mutex::default(),
    })
    .map_err(|_| "Already loaded")?;
    if host().log.lock().unwrap().is_none() {
        warning("Fateloom could not save the DLL report. Check folder permissions.")
    }
    for note in &host().plan.notes {
        if note.starts_with("Load order") {
            report(note)
        } else {
            warning(note)
        }
    }
    for i in 0..host().children.len() {
        load(i, &host_dir)
    }
    Ok(())
}

#[no_mangle]
pub unsafe extern "C" fn nxmod_early(api: *const Api, dir: *const c_char) -> i32 {
    if api.is_null() || dir.is_null() {
        return 1;
    }
    let result = std::panic::catch_unwind(|| {
        let path = CStr::from_ptr(dir).to_str().map_err(|e| e.to_string())?;
        setup(api, Path::new(path))
    })
    .unwrap_or_else(|_| Err("The host failed while starting".into()));
    if let Err(why) = result {
        let msg = format!(
            "Fateloom could not start the DLL mods. {why}. Undo the merge and check the mods."
        );
        let size = ptr::addr_of!((*api).size).read();
        if size >= 32 {
            tell(api as usize, ptr::addr_of!((*api).log).read(), 0, &msg)
        }
        // O/E D:505 / 971 withdraw even the queued warning on decline.
        // Keep an inert host and provide the same warning in F's Mods panel.
        if matches!(
            (ptr::addr_of!((*api).version).read(), size),
            (6, 208) | (7, 216)
        ) {
            let mut raw: Api = std::mem::zeroed();
            ptr::copy_nonoverlapping(
                api.cast::<u8>(),
                ptr::addr_of_mut!(raw).cast(),
                size as usize,
            );
            WARNINGS.lock().unwrap().push(msg);
            show_warnings(api as usize, &raw);
            return 0;
        }
        return 1;
    }
    0
}

#[no_mangle]
pub unsafe extern "C" fn nxmod_init(_: usize, _: usize) -> i32 {
    if HOST.get().is_none() {
        return 0;
    }
    for (i, m) in host().children.iter().enumerate() {
        if m.phase.load(Acquire) < ACTIVE {
            if let Some(&f) = m.init.get() {
                start(i, f, false)
            }
        }
    }
    publish();
    0
}

// E D:1830–1887. Never call a declined child. The code and its API stay valid.
#[no_mangle]
pub unsafe extern "C" fn nxmod_shutdown() {
    let Some(h) = HOST.get() else { return };
    if h.stopping.swap(true, AcqRel) {
        return;
    }
    for (i, m) in h.children.iter().enumerate().rev() {
        if matches!(m.phase.load(Acquire), EARLY | ACTIVE) {
            if let Some(&f) = m.shutdown.get() {
                if f != 0 && !stop_child(f) {
                    warning(&format!("{} failed to stop. Check this mod.", m.name))
                }
            }
        }
        withdraw(i);
    }
}
