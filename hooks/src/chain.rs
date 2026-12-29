//! The hooks at each place, and the order they run in. No Windows here, so the tests run anywhere.
//!
//! Three things a hook can turn out to be, seen from its answers:
//! - *wraps*: it answered "handled" after running the game's function itself (`call_guest`), which came back through this place and
//!   so ran the other hooks too. Goes first: everything else runs once, inside it.
//! - *watches*: it has only ever answered "carry on" (or has not been called yet). Goes next.
//! - *takes over*: it answered "handled" without the other hooks having had a turn. Goes last, so it hides nobody but another hook
//!   that takes over; between those, the player's choice goes first, then the load order.
//!
//! A mod's own hooks at one place keep the order it made them in. What was learned is kept for the next start (`learned_text`).
//!
//! A midhook that runs the rest of the function does not come back through the place (the lifter gives the site's own function no
//! callout, recomp/nxrecomp/program.py lift_function `pc != entry`), so there it counts as taking over.
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU8, Ordering::*};
use std::sync::Mutex;

/// `int fn(Ctx* c, uint64_t addr, void* user)`. "C-unwind": a C++ exception of the game may pass through.
pub type SiteFn = unsafe extern "C-unwind" fn(*mut c_void, u64, *mut c_void) -> i32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Mid,
    Entry,
}

impl Kind {
    /// As `.sites` files write it.
    pub fn word(self) -> &'static str {
        match self {
            Kind::Mid => "midhook",
            Kind::Entry => "entryhook",
        }
    }
    fn parse(s: &str) -> Option<Kind> {
        [Kind::Mid, Kind::Entry].into_iter().find(|k| k.word() == s)
    }
}

const WRAPS: u8 = 1;
const TAKES_OVER: u8 = 2;

/// What one mod's hooks at one place have been seen to do (a mask of WRAPS and TAKES_OVER).
struct Seen {
    mask: AtomicU8,
}

/// One registered hook: the `user` pointer of its registration with the runtime. Never freed: another thread may be inside it.
pub struct Entry {
    site: &'static Site,
    mod_name: String,
    mod_at: usize,
    call: SiteFn,
    user: *mut c_void,
    seen: &'static Seen,
    live: AtomicBool,
    /// The runtime no longer calls this registration (it dropped it by itself); the hook still runs, from another's.
    dropped: AtomicBool,
    /// Out after three exceptions; its registration still counts, as others may run from it.
    muted: AtomicBool,
    /// Times an exception left it.
    threw: AtomicU32,
}
unsafe impl Sync for Entry {}
unsafe impl Send for Entry {}

pub struct Site {
    kind: Kind,
    addr: u64,
    now: AtomicPtr<Chain>,
    /// An exception left one of its hooks at some time.
    threw: AtomicBool,
}

/// One state of a place, never changed once published and never freed (a guest thread may still be reading it; there is a new one
/// only when a hook comes, goes or shows something new).
struct Chain {
    /// In the order the runtime calls them.
    registered: Vec<&'static Entry>,
    /// In the order they run; empty while one mod has the place to itself.
    run: Vec<&'static Entry>,
}

const DEPTH: usize = 16;

#[derive(Clone, Copy)]
struct Frame {
    /// Address of a local of the running `lead`: frames below the current one are left over from an exception that passed through.
    sp: usize,
    hook: *const Entry,
    entered: bool,
}

thread_local! {
    static FRAMES: Cell<[Frame; DEPTH]> = const { Cell::new([Frame { sp: 0, hook: std::ptr::null(), entered: false }; DEPTH]) };
    static USED: Cell<usize> = const { Cell::new(0) };
    /// The place whose hooks have all run for the call the runtime is making now; its other registrations have nothing left to do.
    static PASSED: Cell<*const Site> = const { Cell::new(std::ptr::null()) };
}

#[derive(Default)]
struct Book {
    sites: BTreeMap<(Kind, u64), &'static Site>,
    seen: BTreeMap<(Kind, u64, String), &'static Seen>,
    /// The mod the player wants to go first among those that take over.
    first: HashMap<(Kind, u64), String>,
    /// Inline hooks all run, so they need nothing; listed for the report.
    inline: BTreeMap<u64, Vec<String>>,
    mods: Vec<String>,
}

static BOOK: Mutex<Option<Book>> = Mutex::new(None);
static NEWS: AtomicBool = AtomicBool::new(false);

fn book<R>(f: impl FnOnce(&mut Book) -> R) -> R {
    let mut g = BOOK.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(Book::default))
}

impl Book {
    fn seen(&mut self, kind: Kind, addr: u64, name: &str) -> &'static Seen {
        self.seen.entry((kind, addr, name.to_string())).or_insert_with(|| Box::leak(Box::new(Seen { mask: AtomicU8::new(0) })))
    }

    fn publish(&self, site: &'static Site, registered: Vec<&'static Entry>) {
        let mut run = Vec::new();
        if registered.iter().any(|e| e.mod_name != registered[0].mod_name) {
            let first = self.first.get(&(site.kind, site.addr));
            run = registered.clone();
            run.sort_by_key(|e| {
                let m = e.seen.mask.load(Relaxed);
                let class = if m & TAKES_OVER != 0 { 2 } else if m & WRAPS != 0 { 0 } else { 1 };
                (class, class == 2 && first != Some(&e.mod_name), e.mod_at)
            });
        }
        site.now.store(Box::leak(Box::new(Chain { registered, run })), Release);
        NEWS.store(true, Relaxed);
    }
}

impl Site {
    fn chain(&self) -> &'static Chain {
        unsafe { &*self.now.load(Acquire) }
    }
}

/// A new hook of `mod_name`. The caller registers `call` with the runtime, passing the returned entry as `user`, and drops it again
/// (`remove`) when the runtime refuses.
pub fn add(mod_name: &str, kind: Kind, addr: u64, f: SiteFn, user: *mut c_void) -> &'static Entry {
    book(|b| {
        let site = *b.sites.entry((kind, addr)).or_insert_with(|| {
            let none = Box::leak(Box::new(Chain { registered: Vec::new(), run: Vec::new() }));
            Box::leak(Box::new(Site { kind, addr, now: AtomicPtr::new(none), threw: AtomicBool::new(false) }))
        });
        let mod_at = b.mods.iter().position(|m| m == mod_name).unwrap_or_else(|| {
            b.mods.push(mod_name.to_string());
            b.mods.len() - 1
        });
        let seen = b.seen(kind, addr, mod_name);
        let e: &'static Entry =
            Box::leak(Box::new(Entry { site, mod_name: mod_name.to_string(), mod_at, call: f, user, seen, live: AtomicBool::new(true), dropped: AtomicBool::new(false), muted: AtomicBool::new(false), threw: AtomicU32::new(0) }));
        let mut all = site.chain().registered.clone();
        all.push(e);
        b.publish(site, all);
        e
    })
}

pub fn remove(e: &'static Entry) {
    book(|b| {
        if e.live.swap(false, Relaxed) {
            let all = e.site.chain().registered.iter().copied().filter(|x| !std::ptr::eq(*x, e)).collect();
            b.publish(e.site, all);
        }
    })
}

/// The game reached `site` again: whoever is running there let it through. Returns the hook of this place an exception has just
/// left, if any.
fn mark_entered(site: *const Site, sp: usize) -> Option<&'static Entry> {
    let mut threw = None;
    let mut used = USED.get();
    let mut fr = FRAMES.get();
    while used > 0 && fr[used - 1].sp <= sp {
        used -= 1;
        let e: &'static Entry = unsafe { &*fr[used].hook };
        e.threw.fetch_add(1, Relaxed);
        e.site.threw.store(true, Relaxed);
        if std::ptr::eq(e.site, site) {
            threw = Some(e);
        }
    }
    USED.set(used);
    if let Some(f) = fr[..used].iter_mut().rev().find(|f| std::ptr::eq(unsafe { &*f.hook }.site, site)) {
        f.entered = true;
        FRAMES.set(fr);
    }
    threw
}

/// Every hook of a shared place, in order (those behind `after`, when given); the answer for the runtime.
unsafe fn lead(site: &'static Site, chain: &'static Chain, after: Option<&Entry>, c: *mut c_void, addr: u64) -> i32 {
    let mark = 0u8;
    let sp = std::hint::black_box(&mark) as *const u8 as usize;
    if after.is_none() {
        mark_entered(site, sp);
    }
    let from = after.and_then(|a| chain.run.iter().position(|e| std::ptr::eq(*e, a))).map_or(0, |i| i + 1);
    for e in &chain.run[from..] {
        if !e.live.load(Relaxed) || e.muted.load(Relaxed) {
            continue;
        }
        let at = USED.get();
        if at < DEPTH {
            let mut fr = FRAMES.get();
            fr[at] = Frame { sp, hook: *e, entered: false };
            FRAMES.set(fr);
            USED.set(at + 1);
        }
        let r = (e.call)(c, addr, e.user);
        let entered = at < DEPTH && FRAMES.get()[at].entered;
        USED.set(at);
        if r != 0 {
            // with the frame list full nothing is known about this answer
            let what = if at >= DEPTH { 0 } else if entered { WRAPS } else { TAKES_OVER };
            if e.seen.mask.load(Relaxed) & what != what {
                e.seen.mask.fetch_or(what, Relaxed);
                book(|b| b.publish(site, site.chain().registered.clone()));
            }
            return r;
        }
    }
    0
}

/// What the runtime calls for every registration: `user` is the `Entry`. The first registration of a shared place runs them all;
/// the others then answer "carry on".
///
/// EmblemWeave catches a C++ exception out of a hook, goes on with the next registration and drops the one that threw at the third
/// (its hooks.cpp). The next one here then goes on behind the hook that really threw, which is out after its third; and when the
/// runtime no longer calls the first registration, the next one takes its part. The other ports let the exception pass.
pub unsafe extern "C-unwind" fn call(c: *mut c_void, addr: u64, user: *mut c_void) -> i32 {
    let e: &'static Entry = &*(user as *const Entry);
    let chain = e.site.chain();
    if !e.live.load(Relaxed) {
        return 0; // on its way out: removed here, not yet by the runtime
    }
    if chain.run.is_empty() {
        return (e.call)(c, addr, e.user);
    }
    e.dropped.store(false, Relaxed);
    let site: *const Site = e.site;
    let called = || chain.registered.iter().filter(|x| !x.dropped.load(Relaxed));
    let mut after = None;
    if !called().next().is_some_and(|x| std::ptr::eq(*x, e)) {
        if PASSED.get() == site {
            if called().next_back().is_some_and(|x| std::ptr::eq(*x, e)) {
                PASSED.set(std::ptr::null());
            }
            return 0;
        }
        let mark = 0u8;
        after = mark_entered(site, std::hint::black_box(&mark) as *const u8 as usize);
        match after {
            Some(x) if x.threw.load(Relaxed) >= 3 => x.muted.store(true, Relaxed),
            Some(_) => {}
            None => {
                let gone: Vec<_> = called().take_while(|x| !std::ptr::eq(**x, e)).copied().collect();
                gone.iter().for_each(|x| x.dropped.store(true, Relaxed));
                if !e.site.threw.load(Relaxed) {
                    remove(gone[0]); // dropped for a reason of the runtime's own
                }
                return call(c, addr, user);
            }
        }
    }
    let r = lead(e.site, chain, after, c, addr);
    PASSED.set(if r == 0 { site } else { std::ptr::null() });
    r
}

pub fn note_inline(mod_name: &str, addr: u64) {
    book(|b| {
        let v = b.inline.entry(addr).or_default();
        if !v.iter().any(|m| m == mod_name) {
            v.push(mod_name.to_string());
            NEWS.store(true, Relaxed);
        }
    })
}

/// A mod that declined to start has no hooks.
pub fn forget_inline(mod_name: &str) {
    book(|b| b.inline.values_mut().for_each(|v| v.retain(|m| m != mod_name)))
}

/// Something in the report changed since the last call.
pub fn news() -> bool {
    NEWS.swap(false, Relaxed)
}

/// The player's choices, `<kind> TAB <address> TAB <mod>`: that mod goes first of those that take over there.
pub fn read_first(text: &str) {
    book(|b| {
        for l in text.lines() {
            if let Some((k, a, rest)) = place(l) {
                b.first.insert((k, a), rest.to_string());
            }
        }
    })
}

/// What an earlier run learned (`learned_text`). Only a place where two mods met is listed there.
pub fn read_learned(text: &str) {
    book(|b| {
        for l in text.lines() {
            let Some((k, a, rest)) = place(l) else { continue };
            let Some((what, name)) = rest.split_once('\t') else { continue };
            let mask = match what {
                "wraps" => WRAPS,
                "takes over" => TAKES_OVER,
                _ => continue,
            };
            b.seen(k, a, name).mask.fetch_or(mask, Relaxed);
        }
    })
}

fn place(l: &str) -> Option<(Kind, u64, &str)> {
    let mut p = l.trim_end_matches('\r').splitn(3, '\t');
    let k = Kind::parse(p.next()?)?;
    let a = u64::from_str_radix(p.next()?.strip_prefix("0x")?, 16).ok()?;
    Some((k, a, p.next()?))
}

/// Every place two mods hook, one line for each mod in the order they run: `<kind> TAB <address> TAB <what> TAB <mod>`.
pub fn learned_text() -> String {
    book(|b| {
        let mut out = String::from("# Written by Fateloom's hook helper while the game runs: places in the game that two or more mods hook,\n# and what each mod was seen to do there, in the order they run.\n");
        for ((k, a), s) in &b.sites {
            let mut last = "";
            for e in &s.chain().run {
                if e.mod_name == last {
                    continue;
                }
                last = &e.mod_name;
                let m = e.seen.mask.load(Relaxed);
                let what = if m & TAKES_OVER != 0 { "takes over" } else if m & WRAPS != 0 { "wraps" } else { "watches" };
                out += &format!("{}\t{a:#x}\t{what}\t{}\n", k.word(), e.mod_name);
            }
        }
        for (a, mods) in b.inline.iter().filter(|(_, m)| m.len() > 1) {
            for m in mods {
                out += &format!("inline\t{a:#x}\tall run\t{m}\n");
            }
        }
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// A made-up game function with the runtime's own rules: registration order, stop at the first "handled" (hooks.cpp).
    struct Game {
        addr: u64,
        regs: Mutex<Vec<&'static Entry>>,
        ran: Mutex<Vec<String>>,
    }
    struct Mod {
        game: &'static Game,
        name: &'static str,
        what: char,
        inside: AtomicUsize,
    }
    impl Game {
        fn new(addr: u64) -> &'static Game {
            Box::leak(Box::new(Game { addr, regs: Mutex::default(), ran: Mutex::default() }))
        }
        fn enter(&self) {
            let regs = self.regs.lock().unwrap().clone();
            for e in regs {
                if unsafe { call(std::ptr::null_mut(), self.addr, e as *const Entry as *mut c_void) } != 0 {
                    return;
                }
            }
            self.ran.lock().unwrap().push("game".into());
        }
        fn hook(&'static self, name: &'static str, what: char) -> &'static Entry {
            let m: &'static Mod = Box::leak(Box::new(Mod { game: self, name, what, inside: AtomicUsize::new(0) }));
            let e = add(name, Kind::Entry, self.addr, body, m as *const Mod as *mut c_void);
            self.regs.lock().unwrap().push(e);
            e
        }
        fn play(&self) -> String {
            self.ran.lock().unwrap().clear();
            self.enter();
            self.ran.lock().unwrap().join(" ")
        }
    }
    unsafe extern "C-unwind" fn body(_: *mut c_void, _: u64, user: *mut c_void) -> i32 {
        let m = &*(user as *const Mod);
        let say = |s: &str| m.game.ran.lock().unwrap().push(s.into());
        match m.what {
            'w' => {
                if m.inside.load(Relaxed) != 0 {
                    return 0;
                }
                m.inside.store(1, Relaxed);
                say(&format!("{}(", m.name));
                m.game.enter();
                say(")");
                m.inside.store(0, Relaxed);
                1
            }
            't' => {
                say(m.name);
                1
            }
            _ => {
                say(m.name);
                0
            }
        }
    }

    #[test]
    fn one_mod_runs_as_before() {
        let g = Game::new(0x10);
        g.hook("a", 't');
        assert_eq!(g.play(), "a");
        assert!(!learned_text().contains("0x10\t"));
    }

    #[test]
    fn a_hook_that_takes_over_no_longer_hides_the_others() {
        let g = Game::new(0x20);
        g.hook("take", 't');
        g.hook("watch", '-');
        g.hook("wrap", 'w');
        assert_eq!(g.play(), "take"); // as the runtime alone would do it: nothing is known yet
        assert_eq!(g.play(), "watch wrap( watch take )");
        assert_eq!(g.play(), "wrap( watch take )");
        assert_eq!(g.play(), "wrap( watch take )");
        let t = learned_text();
        let here: Vec<&str> = t.lines().filter(|l| l.contains("\t0x20\t")).collect();
        assert_eq!(here, ["entryhook\t0x20\twraps\twrap", "entryhook\t0x20\twatches\twatch", "entryhook\t0x20\ttakes over\ttake"]);
    }

    #[test]
    fn learned_and_chosen_orders_count_from_the_first_call() {
        read_learned("# x\nentryhook\t0x30\ttakes over\ta\nentryhook\t0x30\ttakes over\tb\r\nentryhook\t0x30\twatches\tc\nrubbish\n");
        read_first("entryhook\t0x30\tb\n");
        let g = Game::new(0x30);
        g.hook("a", 't');
        g.hook("b", 't');
        g.hook("c", '-');
        assert_eq!(g.play(), "c b");
    }

    #[test]
    fn everyone_passes_and_the_game_runs_once() {
        let g = Game::new(0x40);
        g.hook("a", '-');
        g.hook("b", '-');
        g.hook("c", '-');
        assert_eq!(g.play(), "a b c game");
        assert_eq!(g.play(), "a b c game");
    }

    #[test]
    fn removed_hooks_and_a_first_one_the_runtime_dropped() {
        let g = Game::new(0x50);
        let a = g.hook("a", '-');
        g.hook("b", '-');
        g.hook("c", '-');
        assert_eq!(g.play(), "a b c game");
        // the runtime drops a without telling us (EmblemWeave: a hook that threw three times) and nobody was seen to throw
        g.regs.lock().unwrap().remove(0);
        assert_eq!(g.play(), "b c game");
        assert_eq!(g.play(), "b c game");
        remove(a);
        remove(a);
        assert_eq!(g.play(), "b c game");
    }

    #[test]
    fn threads() {
        let g = Game::new(0x60);
        g.hook("t", 't');
        g.hook("w", '-');
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| (0..2000).for_each(|_| g.enter()));
            }
        });
        assert_eq!(g.play(), "w t");
    }
}
