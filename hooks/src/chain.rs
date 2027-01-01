//! The hooks at each place, and the order they run in. No Windows here, so the tests run anywhere.
//!
//! Three things a hook can turn out to be, seen from its answers:
//! - *wraps*: it answered "handled" after running the game's function itself (`call_guest`), which came back through this place and
//!   so ran the other hooks too. Goes first: everything else runs once, inside it.
//! - *watches*: it has only ever answered "carry on" (or has not been called yet). Goes next.
//! - *takes over*: it answered "handled" without the other hooks having had a turn. Goes last, so it hides nobody but another hook
//!   that takes over; between those, the player's choice goes first, then the load order.
//!
//! Where two mods take over one call, both are asked, each with the registers the game called with, and `join::pick` decides whose
//! answer counts. That is done by itself for a function that only reads (`reads`), and elsewhere only where the player said so
//! (`both`): two replacements of a function that changes the game would each make the change.
//!
//! A mod's own hooks at one place keep the order it made them in. What was learned is kept for the next start (`learned_text`).
//!
//! A midhook that runs the rest of the function does not come back through the place (the lifter gives the site's own function no
//! callout, recomp/nxrecomp/program.py lift_function `pc != entry`), so there it counts as taking over.
use crate::{join, reads};
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicU8, Ordering::*};
use std::sync::{Mutex, OnceLock};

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
/// Called at least once.
const CALLED: u8 = 4;
/// Reached this place again and still let the game carry on: what it ran was another call, not the game's own turn of this one.
const ELSEWHERE: u8 = 8;

/// What one mod's hooks at one place have been seen to do (a mask of the above).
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
    /// Order of registration, the order the runtime calls them in.
    seq: u64,
    /// It threw where the runtime catches that (EmblemWeave): it runs from its own registration only, so the runtime counts its
    /// exceptions against the right mod.
    own_turn: AtomicBool,
}
unsafe impl Sync for Entry {}
unsafe impl Send for Entry {}

pub struct Site {
    kind: Kind,
    addr: u64,
    now: AtomicPtr<Chain>,
    /// The player wants every mod that takes over here to run.
    both: AtomicBool,
    /// Two mods gave the game different changes of one answer.
    differed: AtomicBool,
    /// The addresses of the function's code, when it only reads.
    reads: OnceLock<Option<Vec<u64>>>,
    /// `HOOKS` when `asks` was worked out, plus 1.
    asked: AtomicU64,
    /// No other hook is inside that code, so the game's own version can be run once more without anyone noticing.
    asks: AtomicBool,
}

/// What this needs of the runtime.
pub struct Game {
    pub call: unsafe extern "C-unwind" fn(*mut c_void, u64, *const u64, i32) -> u64,
    /// One instruction of the game's code.
    pub read: fn(u64) -> Option<u32>,
}
static GAME: OnceLock<Game> = OnceLock::new();
pub fn set_game(g: Game) {
    let _ = GAME.set(g);
}
/// Hooks made so far, inline ones too.
static HOOKS: AtomicU64 = AtomicU64::new(0);

/// One state of a place, never changed once published and never freed (a guest thread may still be reading it; there is a new one
/// only when a hook comes, goes or shows something new).
struct Chain {
    /// In the order the runtime calls them.
    registered: Vec<&'static Entry>,
    /// In the order they run; empty while one mod has the place to itself.
    run: Vec<&'static Entry>,
}

const DEPTH: usize = 16;

/// A hook that `lead` is running.
#[derive(Clone, Copy)]
struct Frame {
    /// Address of a local of the running `lead`: frames below the current one are left over from an exception that passed through.
    sp: usize,
    hook: *const Entry,
    /// The hooks that had their turn before it (`lead`'s list, which outlives the hook's run).
    done: *const &'static Entry,
    n: usize,
    entered: bool,
}
const NO_FRAME: Frame = Frame { sp: 0, hook: std::ptr::null(), done: std::ptr::null(), n: 0, entered: false };

impl Frame {
    fn hook(&self) -> &'static Entry {
        unsafe { &*self.hook }
    }
}

/// How far the runtime is with one call at a shared place. It goes through the registrations in order, so one that is not further
/// on than the last belongs to a new call.
#[derive(Clone, Copy)]
struct Pass {
    site: *const Site,
    seq: u64,
    /// `lead` has not returned.
    running: bool,
}
const NO_PASS: Pass = Pass { site: std::ptr::null(), seq: 0, running: false };

thread_local! {
    static FRAMES: Cell<[Frame; DEPTH]> = const { Cell::new([NO_FRAME; DEPTH]) };
    static USED: Cell<usize> = const { Cell::new(0) };
    static PASS: Cell<Pass> = const { Cell::new(NO_PASS) };
    /// The hook `lead` called last and has not come back from.
    static RUNNING: Cell<*const Entry> = const { Cell::new(std::ptr::null()) };
    /// The hook that threw in this pass.
    static THREW: Cell<*const Entry> = const { Cell::new(std::ptr::null()) };
    /// The answer another mod gave this call before the hook that is running, in case that one throws.
    static KEPT: Cell<Option<(*const Entry, i32, join::Regs)>> = const { Cell::new(None) };
    /// The place whose own function is being run for its answer, and the last registration passed over there: no hook has a turn.
    static OWN: Cell<(*const Site, u64)> = const { Cell::new((std::ptr::null(), 0)) };
}

#[derive(Default)]
struct Book {
    sites: BTreeMap<(Kind, u64), &'static Site>,
    seen: BTreeMap<(Kind, u64, String), &'static Seen>,
    /// The mod the player wants to go first among those that take over.
    first: HashMap<(Kind, u64), String>,
    /// Where the player wants all of those to run.
    both: std::collections::BTreeSet<(Kind, u64)>,
    /// Where an earlier run saw two different answers.
    differed: std::collections::BTreeSet<(Kind, u64)>,
    /// Inline hooks all run, so they need nothing; listed for the report.
    inline: BTreeMap<u64, Vec<String>>,
    /// Hooks made so far.
    made: u64,
}

static BOOK: Mutex<Option<Book>> = Mutex::new(None);
static NEWS: AtomicBool = AtomicBool::new(false);

fn book<R>(f: impl FnOnce(&mut Book) -> R) -> R {
    let mut g = BOOK.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(Book::default))
}

impl Book {
    fn seen(&mut self, kind: Kind, addr: u64, name: &str) -> &'static Seen {
        self.seen.entry((kind, addr, stable(name))).or_insert_with(|| Box::leak(Box::new(Seen { mask: AtomicU8::new(0) })))
    }

    fn publish(&self, site: &'static Site, registered: Vec<&'static Entry>) {
        let mut run = Vec::new();
        if registered.iter().any(|e| e.mod_at != registered[0].mod_at) {
            let first = self.first.get(&(site.kind, site.addr)).map(String::as_str);
            run = registered.clone();
            run.sort_by_key(|e| {
                let m = e.seen.mask.load(Relaxed);
                let class = if m & TAKES_OVER != 0 { 2 } else if m & WRAPS != 0 { 0 } else { 1 };
                (class, class == 2 && first != Some(stable(&e.mod_name).as_str()), e.mod_at)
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

    /// The function here only reads and can be run for its own answer.
    fn only_reads(&self) -> bool {
        let Some(game) = GAME.get().filter(|_| self.kind == Kind::Entry) else { return false };
        let code = self.reads.get_or_init(|| {
            NEWS.store(true, Relaxed);
            reads::only_reads(self.addr, &game.read)
        });
        let Some(code) = code else { return false };
        let now = HOOKS.load(Acquire) + 1;
        if self.asked.load(Acquire) != now {
            let inside = |a: u64| code.binary_search(&a).is_ok();
            let free = book(|b| !b.sites.iter().any(|((k, a), s)| (*k, *a) != (self.kind, self.addr) && inside(*a) && !s.chain().registered.is_empty()) && !b.inline.iter().any(|(a, m)| inside(*a) && !m.is_empty()));
            self.asks.store(free, Relaxed);
            self.asked.store(now, Release);
            NEWS.store(true, Relaxed);
        }
        self.asks.load(Relaxed)
    }
}

/// A mod's name without the number a launcher put before its folder to order it (`03-Better Shops/x.dll`: ObeliskChamber's
/// mods.rs strip_order_prefix), so a new order keeps what is known about it. core/src/hookmod.rs has the same.
fn stable(name: &str) -> String {
    match name.split_once(['-', '_']) {
        Some((n, rest)) if n.len() >= 2 && n.bytes().all(|d| d.is_ascii_digit()) && !rest.is_empty() => rest,
        _ => name,
    }.to_string()
}

/// A new hook of mod DLL number `mod_at` (in load order), called `mod_name`. The caller registers `call` with the runtime, passing
/// the returned entry as `user`, before it adds the next, and drops it again (`remove`) when the runtime refuses.
pub fn add(mod_name: &str, mod_at: usize, kind: Kind, addr: u64, f: SiteFn, user: *mut c_void) -> &'static Entry {
    book(|b| {
        let site = *b.sites.entry((kind, addr)).or_insert_with(|| {
            let none = Box::leak(Box::new(Chain { registered: Vec::new(), run: Vec::new() }));
            let both = AtomicBool::new(b.both.contains(&(kind, addr)));
            let differed = AtomicBool::new(b.differed.contains(&(kind, addr)));
            Box::leak(Box::new(Site {
                kind,
                addr,
                now: AtomicPtr::new(none),
                both,
                differed,
                reads: OnceLock::new(),
                asked: AtomicU64::new(0),
                asks: AtomicBool::new(false),
            }))
        });
        b.made += 1;
        HOOKS.fetch_add(1, Release);
        let seen = b.seen(kind, addr, mod_name);
        let e: &'static Entry =
            Box::leak(Box::new(Entry { site, mod_name: mod_name.to_string(), mod_at, call: f, user, seen, live: AtomicBool::new(true), seq: b.made, own_turn: AtomicBool::new(false) }));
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
            HOOKS.fetch_add(1, Release);
        }
    })
}

fn learn(e: &'static Entry, what: u8) {
    if e.seen.mask.load(Relaxed) & what != what {
        e.seen.mask.fetch_or(what, Relaxed);
        book(|b| b.publish(e.site, e.site.chain().registered.clone()));
    }
}

/// The game reached `site`. When a hook there is running and this is the first time since, that hook is running the game's function
/// itself: the hooks before it have had their turn for this call and must not get a second one. Returns those.
fn enter(site: *const Site, sp: usize) -> &'static [&'static Entry] {
    let mut used = USED.get();
    let mut fr = FRAMES.get();
    while used > 0 && fr[used - 1].sp <= sp {
        used -= 1;
    }
    USED.set(used);
    let Some(f) = fr[..used].iter_mut().rev().find(|f| std::ptr::eq(f.hook().site, site)) else { return &[] };
    if f.entered {
        return &[];
    }
    f.entered = true;
    let f = *f;
    FRAMES.set(fr);
    if f.hook().seen.mask.load(Relaxed) & ELSEWHERE != 0 {
        return &[];
    }
    unsafe { std::slice::from_raw_parts(f.done, f.n) }
}

/// Every hook of a shared place, in order (those behind `after`, when given); the answer for the runtime.
#[inline(never)]
unsafe fn lead(chain: &'static Chain, site: &'static Site, after: Option<&Entry>, c: *mut c_void, addr: u64) -> i32 {
    let mark = 0u8;
    let sp = std::hint::black_box(&mark) as *const u8 as usize;
    let had = if after.is_none() { enter(site, sp) } else { &[] };
    let from = after.and_then(|a| chain.run.iter().position(|e| std::ptr::eq(*e, a))).map_or(0, |i| i + 1);
    if USED.get() == 0 {
        RUNNING.set(std::ptr::null()); // left over from an exception that passed through
    }
    let outer = RUNNING.get();
    let up = |e: &Entry| e.live.load(Relaxed) && !e.own_turn.load(Relaxed);
    // two mods may take over this call: each is asked with the registers it came with
    let takers: Vec<usize> = (from..chain.run.len()).filter(|i| up(chain.run[*i]) && chain.run[*i].seen.mask.load(Relaxed) & TAKES_OVER != 0).collect();
    let two = takers.iter().any(|i| chain.run[*i].mod_at != chain.run[takers[0]].mod_at);
    let looks = two && site.only_reads();
    let ask = looks || (two && site.both.load(Relaxed));
    let mut order: Vec<usize> = (from..chain.run.len()).collect();
    // where they change the game, the one that counts goes last, so what it writes stays (they are at the end of `run`)
    let backwards = ask && !looks;
    if backwards {
        order[takers[0] - from..].reverse();
    }
    // the hooks that have had their turn for this call; one that runs the game's function itself hands them to `enter`
    let mut done: Vec<&'static Entry> = had.to_vec();
    let mut answers: Vec<(usize, i32, join::Regs)> = Vec::new();
    for i in order {
        let e = chain.run[i];
        if !up(e) || done.iter().any(|h| std::ptr::eq(*h, e)) || answers.iter().any(|a| a.0 == e.mod_at) {
            continue; // the last: a mod's first hook that handles the call ends it for this mod, as without us
        }
        // hooks that only watch may change the registers for those behind them; one that takes over may not
        let before = ask.then(|| join::save(c));
        // for `call`, should this one throw where the runtime catches that
        KEPT.set(if backwards { answers.last() } else { answers.first() }.map(|a| (e as *const Entry, a.1, a.2)));
        let at = USED.get();
        if at < DEPTH {
            let mut fr = FRAMES.get();
            fr[at] = Frame { sp, hook: e, done: done.as_ptr(), n: done.len(), entered: false };
            FRAMES.set(fr);
            USED.set(at + 1);
        }
        RUNNING.set(e);
        let r = (e.call)(c, addr, e.user);
        RUNNING.set(outer);
        KEPT.set(None);
        let entered = at < DEPTH && FRAMES.get()[at].entered;
        USED.set(at);
        done.push(e);
        // with the frame list full nothing is known about this answer
        let what = match (r != 0, entered) {
            _ if at >= DEPTH => 0,
            (true, true) => WRAPS,
            (true, false) => TAKES_OVER,
            (false, true) => ELSEWHERE,
            (false, false) => 0,
        };
        learn(e, CALLED | what);
        match before {
            Some(b) if r != 0 && !(entered && answers.is_empty()) => {
                answers.push((e.mod_at, r, join::save(c)));
                join::load(c, &b);
                if entered {
                    break; // it ran the game's function, and with it everyone still to come
                }
            }
            Some(b) if !answers.is_empty() => join::load(c, &b),
            _ if r != 0 => return r,
            _ => {}
        }
    }
    if answers.is_empty() {
        return 0;
    }
    if backwards {
        answers.reverse();
    }
    let given: Vec<join::Regs> = answers.iter().map(|a| a.2).collect();
    let (at, hides) = join::pick(&join::save(c), &given, || looks.then(|| own_answer(site, c)));
    if hides && !site.differed.swap(true, Relaxed) {
        NEWS.store(true, Relaxed);
    }
    join::load(c, &given[at]);
    answers[at].1
}

/// What the game's own function answers (x0), with the registers in `c`; they are the same afterwards (mod_api.h call_guest).
unsafe fn own_answer(site: &'static Site, c: *mut c_void) -> u64 {
    let args: [u64; 8] = std::array::from_fn(|i| c.cast::<u64>().add(i).read());
    let (own, pass) = (OWN.replace((site, 0)), PASS.get());
    let x0 = (GAME.get().unwrap().call)(c, site.addr, args.as_ptr(), 8);
    OWN.set(own);
    PASS.set(pass);
    x0
}

/// What the runtime calls for every registration: `user` is the `Entry`. The first one it calls at a shared place runs all the
/// hooks there; the others then answer "carry on".
///
/// EmblemWeave catches a C++ exception out of a hook, goes on with the next registration and drops the one it had called at the
/// third (its hooks.cpp invoke_site_hook). The next one here goes on behind the hook that threw, which from then on runs from its
/// own registration. The other ports let the exception pass.
pub unsafe extern "C-unwind" fn call(c: *mut c_void, addr: u64, user: *mut c_void) -> i32 {
    let e: &'static Entry = &*(user as *const Entry);
    let site: *const Site = e.site;
    let own = OWN.get();
    if own.0 == site {
        if e.seq > own.1 {
            OWN.set((site, e.seq));
            return 0;
        }
        OWN.set((std::ptr::null(), 0)); // the function calls itself: a call like any other
    }
    let pass = PASS.get();
    let mut after = None;
    // the hook that was running here, when this call follows an exception out of it
    let left = || {
        let t = RUNNING.get();
        (!t.is_null() && std::ptr::eq((*t).site, site)).then(|| &*t)
    };
    let ahead = || e.site.chain().registered.iter().take_while(|x| x.seq < e.seq).copied();
    let same = pass.site == site && e.seq > pass.seq;
    if same && !pass.running {
        PASS.set(Pass { seq: e.seq, ..pass });
        let mine = e.own_turn.load(Relaxed) && e.live.load(Relaxed) && !std::ptr::eq(THREW.get(), e);
        return if mine { own_turn(e, c, addr) } else { 0 };
    } else if let Some(t) = left().filter(|_| same || ahead().next().is_some()) {
        RUNNING.set(std::ptr::null());
        THREW.set(t);
        if let Some((_, r, regs)) = KEPT.take().filter(|k| std::ptr::eq(k.0, t)) {
            t.own_turn.store(true, Relaxed);
            PASS.set(NO_PASS);
            join::load(c, &regs);
            return r;
        }
        if t.own_turn.swap(true, Relaxed) {
            PASS.set(Pass { site, seq: e.seq, running: false }); // it was on its own turn: the others have had theirs
            return 0;
        }
        after = Some(t);
    } else {
        if !e.live.load(Relaxed) {
            return 0; // on its way out: removed here, not yet by the runtime
        }
        THREW.set(std::ptr::null());
        // the runtime starts with the first it has: it no longer has those ahead of this one
        ahead().collect::<Vec<_>>().into_iter().for_each(remove);
    }
    let chain = e.site.chain();
    if chain.run.is_empty() {
        return if after.is_none() { (e.call)(c, addr, e.user) } else { 0 };
    }
    PASS.set(Pass { site, seq: e.seq, running: true });
    let r = lead(chain, e.site, after, c, addr);
    PASS.set(if r == 0 { Pass { site, seq: e.seq, running: false } } else { NO_PASS });
    if r == 0 && e.own_turn.load(Relaxed) && !std::ptr::eq(THREW.get(), e) {
        return own_turn(e, c, addr);
    }
    r
}

unsafe fn own_turn(e: &'static Entry, c: *mut c_void, addr: u64) -> i32 {
    let outer = RUNNING.replace(e);
    let r = (e.call)(c, addr, e.user);
    RUNNING.set(outer);
    PASS.set(if r == 0 { Pass { site: e.site, seq: e.seq, running: false } } else { NO_PASS });
    r
}

pub fn note_inline(mod_name: &str, addr: u64) {
    book(|b| {
        HOOKS.fetch_add(1, Release);
        let v = b.inline.entry(addr).or_default();
        if !v.iter().any(|m| m == mod_name) {
            v.push(mod_name.to_string());
            NEWS.store(true, Relaxed);
        }
    })
}

/// A mod that declined to start has no hooks.
pub fn forget_inline(mod_name: &str) {
    book(|b| b.inline.values_mut().for_each(|v| v.retain(|m| m != mod_name)));
    HOOKS.fetch_add(1, Release);
}

/// Something in the report changed since the last call.
pub fn news() -> bool {
    NEWS.swap(false, Relaxed)
}

/// The player's choices, `<kind> TAB <address> TAB <mod>`: that mod goes first of those that take over there. With `both` before
/// it (the mod may be left empty), all of those run.
pub fn read_first(text: &str) {
    book(|b| {
        for l in text.lines() {
            let l = match l.strip_prefix("both\t") {
                Some(rest) => {
                    if let Some((k, a, _)) = place(rest) {
                        b.both.insert((k, a));
                    }
                    rest
                }
                None => l,
            };
            if let Some((k, a, rest)) = place(l).filter(|p| !p.2.is_empty()) {
                b.first.insert((k, a), stable(rest));
            }
        }
    })
}

/// What an earlier run learned (`learned_text`). Only a place where two mods met is listed there.
pub fn read_learned(text: &str) {
    book(|b| {
        for l in text.lines() {
            if let Some((k, a, "differ")) = l.strip_prefix("together\t").and_then(place) {
                b.differed.insert((k, a));
            }
            let Some((k, a, rest)) = place(l.strip_prefix("kept\t").unwrap_or(l)) else { continue };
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

/// Every place two mods hook, one line for each mod in the order they run: `<kind> TAB <address> TAB <what> TAB <mod>`. Lines with
/// `together` before the place say how two that take over there get on: `<merged|differ|one|all>` (every answer fitted so far; they
/// gave different ones; only the first runs, as the function may change the game; all run there by the player's choice). Lines with `kept` before them are
/// what is known of mods that share no place now (one is switched off), for when they do again.
pub fn learned_text() -> String {
    book(|b| {
        let mut out = String::from("# Written by Fateloom's hook helper while the game runs: places in the game that two or more mods hook,\n# and what each mod was seen to do there, in the order they run.\n");
        let mut now = std::collections::BTreeSet::new();
        for ((k, a), s) in &b.sites {
            let mut last = usize::MAX;
            for e in &s.chain().run {
                if e.mod_at == last {
                    continue;
                }
                last = e.mod_at;
                now.insert((*k, *a, stable(&e.mod_name)));
                let m = e.seen.mask.load(Relaxed);
                let what = if m & TAKES_OVER != 0 { "takes over" } else if m & WRAPS != 0 { "wraps" } else if m & CALLED != 0 { "watches" } else { "not reached" };
                out += &format!("{}\t{a:#x}\t{what}\t{}\n", k.word(), e.mod_name);
            }
            let takes: std::collections::BTreeSet<usize> = s.chain().run.iter().filter(|e| e.seen.mask.load(Relaxed) & TAKES_OVER != 0).map(|e| e.mod_at).collect();
            let tried = s.kind == Kind::Mid || s.both.load(Relaxed) || s.asked.load(Relaxed) != 0 || matches!(s.reads.get(), Some(None));
            if takes.len() > 1 && tried {
                let how = if !s.asks.load(Relaxed) { if s.both.load(Relaxed) { "all" } else { "one" } } else if s.differed.load(Relaxed) { "differ" } else { "merged" };
                out += &format!("together\t{}\t{a:#x}\t{how}\n", k.word());
            }
        }
        for (a, mods) in b.inline.iter().filter(|(_, m)| m.len() > 1) {
            for m in mods {
                out += &format!("inline\t{a:#x}\tall run\t{m}\n");
            }
        }
        for (at, seen) in b.seen.iter().filter(|(at, _)| !now.contains(*at)) {
            let m = seen.mask.load(Relaxed);
            for (bit, what) in [(WRAPS, "wraps"), (TAKES_OVER, "takes over")] {
                if m & bit != 0 {
                    out += &format!("kept\t{}\t{:#x}\t{what}\t{}\n", at.0.word(), at.1, at.2);
                }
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
        blamed: Mutex<Vec<String>>,
    }
    struct Mod {
        game: &'static Game,
        name: &'static str,
        what: char,
        inside: AtomicUsize,
    }
    impl Game {
        fn new(addr: u64) -> &'static Game {
            Box::leak(Box::new(Game { addr, regs: Mutex::default(), ran: Mutex::default(), blamed: Mutex::default() }))
        }
        fn enter(&self) {
            let regs = self.regs.lock().unwrap().clone();
            for e in regs {
                let go = || unsafe { call(std::ptr::null_mut(), self.addr, e as *const Entry as *mut c_void) };
                // EmblemWeave: caught, counted against the registration it called, on to the next (hooks.cpp invoke_site_hook)
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(go)).unwrap_or_else(|_| {
                    self.blamed.lock().unwrap().push(e.mod_name.clone());
                    0
                });
                if r != 0 {
                    return;
                }
            }
            self.ran.lock().unwrap().push("game".into());
        }
        fn hook(&'static self, name: &'static str, what: char) -> &'static Entry {
            let m: &'static Mod = Box::leak(Box::new(Mod { game: self, name, what, inside: AtomicUsize::new(0) }));
            let at = self.regs.lock().unwrap().iter().map(|e| e.mod_at + 1).max().unwrap_or(0);
            let e = add(name, at, Kind::Entry, self.addr, body, m as *const Mod as *mut c_void);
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
            // runs the original every other time, replaces it the rest
            'm' => {
                let n = m.inside.fetch_add(1, Relaxed);
                match n % 3 {
                    0 => {
                        say(&format!("{}(", m.name));
                        m.game.enter();
                        say(")");
                        1
                    }
                    1 => 0,
                    _ => {
                        say(m.name);
                        1
                    }
                }
            }
            'x' => {
                say(m.name);
                std::panic::panic_any(7)
            }
            // takes itself off
            'r' => {
                say(m.name);
                let me = m.game.regs.lock().unwrap().iter().copied().find(|e| e.mod_name == m.name).unwrap();
                remove(me);
                m.game.regs.lock().unwrap().retain(|e| !std::ptr::eq(*e, me));
                0
            }
            // calls the game's function for a purpose of its own, then lets the game carry on
            'e' => {
                if m.inside.swap(1, Relaxed) == 0 {
                    say(&format!("{}[", m.name));
                    m.game.enter();
                    say("]");
                    m.inside.store(0, Relaxed);
                }
                0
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
        assert_eq!(g.play(), "watch wrap( take )");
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

    /// Every mix of up to five mods that watch, wrap or take over: once what they do is known, each watcher and wrapper runs exactly
    /// once a call, and the game or one mod that takes over does the work once.
    #[test]
    fn every_mix_gives_everyone_one_turn() {
        for n in 2..=5u32 {
            for mix in 0..3u32.pow(n) {
                let g = Game::new(0x1_0000 * n as u64 + mix as u64);
                let kinds: Vec<char> = (0..n).map(|i| ['-', 'w', 't'][(mix / 3u32.pow(i) % 3) as usize]).collect();
                const NAMES: [&str; 5] = ["a", "b", "c", "d", "e"];
                kinds.iter().zip(NAMES).for_each(|(k, m)| {
                    g.hook(m, *k);
                });
                for _ in 0..2 * n {
                    g.play();
                }
                let ran = g.play();
                let times = |m: &str| ran.split(' ').filter(|x| x.trim_end_matches('(') == m).count();
                let work: usize = times("game") + kinds.iter().zip(NAMES).filter(|(k, _)| **k == 't').map(|(_, m)| times(m)).sum::<usize>();
                assert_eq!(work, 1, "{kinds:?}: {ran}");
                for (_, m) in kinds.iter().zip(NAMES).filter(|(k, _)| **k != 't') {
                    assert_eq!(times(m), 1, "{kinds:?}: {ran}");
                }
            }
        }
    }

    #[test]
    fn nobody_runs_twice_for_one_call() {
        // mixed sometimes replaces, so it goes behind watch, and still watch gets one turn when mixed runs the original
        let g = Game::new(0x70);
        g.hook("mixed", 'm');
        g.hook("watch", '-');
        for _ in 0..3 {
            g.play();
        }
        assert_eq!([g.play(), g.play()], ["watch mixed", "watch mixed( game )"]);
        // a hook that takes itself off while it runs
        let g = Game::new(0x71);
        g.hook("a", 'r');
        g.hook("b", '-');
        g.hook("c", '-');
        assert_eq!([g.play(), g.play()], ["a b c game", "b c game"]);
        let g = Game::new(0x72);
        g.hook("a", 'r');
        g.hook("b", '-');
        assert_eq!([g.play(), g.play()], ["a b game", "b game"]);
    }

    #[test]
    fn a_call_of_the_hooks_own_is_seen_by_all() {
        let g = Game::new(0x74);
        g.hook("a", '-');
        g.hook("own", 'e');
        g.play(); // not known yet: a misses the inner call once
        assert_eq!(g.play(), "a own[ a game ] game");
    }

    #[test]
    fn a_hook_that_throws_takes_the_blame_itself() {
        let g = Game::new(0x78);
        g.hook("a", '-');
        g.hook("bad", 'x');
        g.hook("c", '-');
        for _ in 0..3 {
            assert_eq!(g.play().replace("a c bad", "a bad c"), "a bad c game");
        }
        assert_eq!(*g.blamed.lock().unwrap(), ["a", "bad", "bad"]);
        // the runtime has dropped it
        g.regs.lock().unwrap().remove(1);
        assert_eq!(g.play(), "a c game");
    }

    #[test]
    fn a_renumbered_folder_is_the_same_mod_and_what_is_known_is_kept() {
        read_learned("kept\tentryhook\t0x80\ttakes over\ta/x.dll\nentryhook\t0x81\twraps\tgone/x.dll\n");
        read_first("entryhook\t0x80\t07-b/x.dll\n");
        let g = Game::new(0x80);
        g.hook("01-a/x.dll", 't');
        g.hook("02-b/x.dll", 't');
        assert_eq!(g.play(), "02-b/x.dll"); // not known to take over yet, so ahead
        assert_eq!(g.play(), "02-b/x.dll");
        assert!(learned_text().contains("kept\tentryhook\t0x81\twraps\tgone/x.dll\n"));
    }

    // ---- two mods that take over one call. Places are the addresses of real (made-up) game functions here.

    const RET: u32 = 0xd65f_03c0;
    static CODE: [u32; 8] = [0x5280_00a0, RET, 0xb900_0001, 0x5280_00a0, RET, 0x5280_00a0, RET, 0]; // mov w0, #5; str w1, [x0]
    static CALLS: Mutex<Vec<(u64, &'static Entry)>> = Mutex::new(Vec::new());
    thread_local!(static GAME_RAN: Cell<u32> = const { Cell::new(0) });

    unsafe extern "C-unwind" fn guest(c: *mut c_void, addr: u64, _: *const u64, _: i32) -> u64 {
        let saved = join::save(c);
        run(c, addr);
        let x0 = c.cast::<u64>().read();
        join::load(c, &saved);
        x0
    }
    unsafe fn run(c: *mut c_void, addr: u64) {
        let regs: Vec<_> = CALLS.lock().unwrap().iter().filter(|r| r.0 == addr).map(|r| r.1).collect();
        for e in regs {
            if call(c, addr, e as *const Entry as *mut c_void) != 0 {
                return;
            }
        }
        GAME_RAN.set(GAME_RAN.get() + 1);
        c.cast::<u64>().write(5);
    }
    fn code(a: u64) -> Option<u32> {
        let at = (a as usize).checked_sub(CODE.as_ptr() as usize)? / 4;
        CODE.get(at).copied()
    }
    /// Answers `user >> 32` where x1 is `user`'s low half, else what the game would (5). x0 must be as the game passed it.
    unsafe extern "C-unwind" fn answers(c: *mut c_void, _: u64, user: *mut c_void) -> i32 {
        let x = c.cast::<u64>();
        assert_eq!(x.read(), 1000, "each mod gets the game's own arguments");
        x.write(if x.add(1).read() == user as u64 & 0xffff_ffff { user as u64 >> 32 } else { 5 });
        1
    }
    fn answering(name: &str, mod_at: usize, addr: u64, case: u64, says: u64) {
        let _ = GAME.set(super::Game { call: guest, read: code });
        let e = add(name, mod_at, Kind::Entry, addr, answers, (says << 32 | case) as *mut c_void);
        CALLS.lock().unwrap().push((addr, e));
    }
    /// The game calls the function with x0 = 1000 and x1 = `case`: its answer, and how often the game's own ran.
    fn ask(addr: u64, case: u64) -> (u64, u32) {
        let mut r: join::Regs = [0; join::WORDS];
        (r[0], r[1]) = (1000, case);
        GAME_RAN.set(0);
        unsafe { run(r.as_mut_ptr().cast(), addr) };
        assert_eq!(r[1], case);
        (r[0], GAME_RAN.get())
    }
    fn together(addr: u64) -> Option<String> {
        learned_text().lines().find_map(|l| Some(l.strip_prefix(&format!("together\tentryhook\t{addr:#x}\t"))?.to_string()))
    }

    #[test]
    fn two_that_replace_a_function_that_only_reads_both_count() {
        let addr = &CODE[0] as *const u32 as u64;
        read_first(&format!("entryhook\t{addr:#x}\tb\n"));
        answering("a", 0, addr, 1, 80);
        answering("b", 1, addr, 2, 95);
        (0..3).for_each(|_| _ = ask(addr, 0));
        assert_eq!([ask(addr, 1).0, ask(addr, 2).0, ask(addr, 3).0], [80, 95, 5]);
        assert_eq!(together(addr).as_deref(), Some("merged"));
        // a third changes what a does: two answers to one question, the chosen or first one counts
        answering("c", 2, addr, 1, 60);
        (0..3).for_each(|_| _ = ask(addr, 0));
        assert_eq!([ask(addr, 1).0, ask(addr, 2).0], [80, 95]);
        assert_eq!(together(addr).as_deref(), Some("differ"));
    }

    #[test]
    fn a_function_that_changes_the_game_runs_one_unless_the_player_says_both() {
        let addr = &CODE[2] as *const u32 as u64;
        answering("a", 0, addr, 1, 80);
        answering("b", 1, addr, 2, 95);
        (0..3).for_each(|_| _ = ask(addr, 0));
        assert_eq!([ask(addr, 1), ask(addr, 2)], [(80, 0), (5, 0)]);
        assert_eq!(together(addr).as_deref(), Some("one"));
    }

    #[test]
    fn a_hook_inside_the_function_keeps_it_from_being_asked() {
        let addr = &CODE[5] as *const u32 as u64;
        answering("a", 0, addr, 1, 80);
        answering("b", 1, addr, 2, 95);
        (0..3).for_each(|_| _ = ask(addr, 0));
        assert_eq!(ask(addr, 2), (95, 1));
        note_inline("other", addr + 4);
        assert_eq!(ask(addr, 2), (5, 0));
    }

    /// `n` mods at the made-up lookup; each answers as its function says.
    fn at(addr: u64, mods: &[(&str, SiteFn)]) {
        let _ = GAME.set(super::Game { call: guest, read: code });
        for (i, (name, f)) in mods.iter().enumerate() {
            let e = add(name, i, Kind::Entry, addr, *f, std::ptr::null_mut());
            CALLS.lock().unwrap().push((addr, e));
        }
    }
    thread_local!(static LOG: Cell<u32> = const { Cell::new(0) });
    fn log(d: u32) {
        LOG.set(LOG.get().wrapping_mul(10) + d);
    }

    #[test]
    fn the_chosen_one_writes_last_and_nobody_runs_twice() {
        const AT: u64 = 0x9100;
        unsafe extern "C-unwind" fn one(_: *mut c_void, _: u64, _: *mut c_void) -> i32 {
            log(1);
            1
        }
        // runs the original on every second call
        unsafe extern "C-unwind" fn two(c: *mut c_void, a: u64, _: *mut c_void) -> i32 {
            thread_local!(static N: Cell<u32> = const { Cell::new(0) });
            thread_local!(static INSIDE: Cell<bool> = const { Cell::new(false) });
            if INSIDE.get() {
                return 0;
            }
            log(2);
            N.set(N.get() + 1);
            if N.get() % 2 == 0 {
                INSIDE.set(true);
                guest(c, a, std::ptr::null(), 0);
                INSIDE.set(false);
            }
            1
        }
        unsafe extern "C-unwind" fn three(_: *mut c_void, _: u64, _: *mut c_void) -> i32 {
            log(3);
            1
        }
        read_first("both\tentryhook\t0x9100\tone\n");
        at(AT, &[("one", one), ("two", two), ("three", three)]);
        (0..6).for_each(|_| _ = ask(AT, 0));
        let play = || {
            LOG.set(0);
            ask(AT, 0);
            LOG.get()
        };
        let mut two_plays = [play(), play()];
        two_plays.sort();
        assert_eq!(two_plays, [321, 321], "each once, the chosen one last");
        assert_eq!(together(AT).as_deref(), Some("all"));
    }

    #[test]
    fn an_answer_is_kept_when_the_next_mod_throws() {
        let addr = &CODE[0] as *const u32 as u64 + 4096 * 1024; // no code there: `both` it is
        unsafe extern "C-unwind" fn good(c: *mut c_void, _: u64, _: *mut c_void) -> i32 {
            c.cast::<u64>().write(80);
            1
        }
        unsafe extern "C-unwind" fn bad(c: *mut c_void, _: u64, _: *mut c_void) -> i32 {
            c.cast::<u64>().write(666);
            if LOG.get() == 99 {
                std::panic::panic_any(7);
            }
            1
        }
        read_first(&format!("both\tentryhook\t{addr:#x}\tbad\n"));
        at(addr, &[("good", good), ("bad", bad)]);
        (0..3).for_each(|_| _ = ask(addr, 0));
        LOG.set(99);
        // as EmblemWeave does it: caught, on to the next registration
        let mut r: join::Regs = [0; join::WORDS];
        let c = r.as_mut_ptr().cast::<c_void>();
        let regs: Vec<_> = CALLS.lock().unwrap().iter().filter(|x| x.0 == addr).map(|x| x.1).collect();
        let mut handled = 0;
        for e in regs {
            let go = || unsafe { call(c, addr, e as *const Entry as *mut c_void) };
            handled = std::panic::catch_unwind(std::panic::AssertUnwindSafe(go)).unwrap_or(0);
            if handled != 0 {
                break;
            }
        }
        assert_eq!((handled, r[0]), (1, 80));
    }

    #[test]
    fn what_did_not_fit_is_remembered_and_midhooks_say_only_one_runs() {
        read_learned("entryhook\t0x9300\ttakes over\ta\nentryhook\t0x9300\ttakes over\tb\ntogether\tentryhook\t0x9300\tdiffer\n");
        assert!(book(|b| b.differed.contains(&(Kind::Entry, 0x9300))));
        read_learned("midhook\t0x9310\ttakes over\ta\nmidhook\t0x9310\ttakes over\tb\n");
        add("a", 0, Kind::Mid, 0x9310, body, std::ptr::null_mut());
        add("b", 1, Kind::Mid, 0x9310, body, std::ptr::null_mut());
        assert!(learned_text().contains("together\tmidhook\t0x9310\tone\n"));
    }

    #[test]
    fn both_run_where_the_player_said_so() {
        unsafe extern "C-unwind" fn acts(c: *mut c_void, _: u64, user: *mut c_void) -> i32 {
            assert_eq!(c.cast::<u64>().read(), 1000);
            (*(user as *const AtomicUsize)).fetch_add(1, Relaxed);
            1
        }
        const AT: u64 = 0x9000;
        read_first("both\tentryhook\t0x9000\t\n");
        let ran: &'static [AtomicUsize; 2] = Box::leak(Box::default());
        for (i, n) in ["a", "b"].into_iter().enumerate() {
            let e = add(n, i, Kind::Entry, AT, acts, &ran[i] as *const AtomicUsize as *mut c_void);
            CALLS.lock().unwrap().push((AT, e));
        }
        (0..3).for_each(|_| _ = ask(AT, 0));
        let before = [0, 1].map(|i| ran[i].load(Relaxed));
        assert_eq!(ask(AT, 0), (1000, 0));
        assert_eq!([0, 1].map(|i| ran[i].load(Relaxed)), before.map(|n| n + 1));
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
