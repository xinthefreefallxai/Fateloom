//! Only group listeners for a player pick. Otherwise leave the snapshot to O/F/E runtime/src/core/hooks.cpp
//! 254–292 / 212–250 / 412–450 with one fresh snapshot per actual dispatch.
use super::*;
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, RwLock},
};

extern "C" {
    fn visit_site(f: usize, ctx: usize, pc: u64, user: usize, result: &mut i32) -> bool;
    fn visit_inline(f: usize, ctx: usize, pc: u64, user: usize) -> bool;
}

struct Hook {
    id: u32,
    callback: Callback,
    rank: usize,
}
type Chain = RwLock<Arc<Vec<Arc<Hook>>>>;
#[derive(Default)]
struct Registry {
    next: u32,
    chains: HashMap<(usize, u64), (u32, &'static Chain)>,
    direct: std::collections::BTreeMap<u32, (usize, u64, &'static Hook)>,
    last: HashMap<(usize, u64), Vec<usize>>,
}
static REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(Default::default);

pub(super) unsafe extern "C" fn add<const I: usize, const K: usize>(
    pc: u64,
    f: usize,
    user: usize,
) -> u32 {
    if f == 0 || !alive(I) {
        return 0;
    }
    let mut registry = REGISTRY.lock().unwrap();
    if !alive(I) || registry.next == u32::MAX {
        return 0;
    }
    let kind = ["inline", "midhook", "entryhook"][K];
    let priority = host().plan.choices.first.get(&(kind.into(), pc));
    let api = real();
    let register: unsafe extern "C" fn(u64, usize, usize) -> u32 =
        transmute([api.inline, api.mid, api.entry][K]);
    // A port snapshot may outlive removal. Keep published arguments as
    // long as the port keeps its lists. No lock or Arc on the direct path.
    let key = (K, pc);
    let (id, owners) = if let Some(names) = priority {
        let chain = match registry.chains.get(&key) {
            Some(&(_, chain)) => chain,
            None => {
                let chain = Box::new(Chain::default());
                let listener = if K == 0 {
                    inline as *const ()
                } else {
                    site as *const ()
                };
                let handle = register(pc, listener as usize, ptr::from_ref(&*chain) as usize);
                if handle == 0 {
                    return 0;
                }
                let chain: &'static Chain = Box::leak(chain);
                registry.chains.insert(key, (handle, chain));
                chain
            }
        };
        // Reserve descending numbers for members without their own runtime id.
        registry.next += 1;
        let id = u32::MAX - registry.next + 1;
        let rank = names
            .iter()
            .position(|n| *n == child(I).name)
            .unwrap_or(usize::MAX);
        let mut snapshot = chain.write().unwrap();
        let list = Arc::make_mut(&mut *snapshot);
        let at = list.partition_point(|h| h.rank <= rank);
        list.insert(
            at,
            Arc::new(Hook {
                id,
                rank,
                callback: Callback::new(I, f, user),
            }),
        );
        (
            id,
            list.iter().map(|h| h.callback.owner).collect::<Vec<_>>(),
        )
    } else {
        let listener = if K == 0 {
            direct_inline as *const ()
        } else {
            direct_site as *const ()
        };
        let hook = Box::new(Hook {
            id: 0,
            rank: 0,
            callback: Callback::new(I, f, user),
        });
        let id = register(pc, listener as usize, ptr::from_ref(&*hook) as usize);
        if id == 0 {
            return 0;
        }
        registry.direct.insert(id, (K, pc, Box::leak(hook)));
        (
            id,
            registry
                .direct
                .values()
                .filter(|(k, p, _)| (*k, *p) == key)
                .map(|(_, _, h)| h.callback.owner)
                .collect(),
        )
    };
    if owners.len() > 1 && registry.last.get(&key) != Some(&owners) {
        registry.last.insert(key, owners.clone());
        drop(registry);
        report(&format!(
            "{kind} {pc:x} order: {}",
            owners
                .iter()
                .map(|&n| child(n).name.as_str())
                .collect::<Vec<_>>()
                .join(" -> ")
        ));
    }
    id
}
fn retire(matches: impl Fn(u32, &Hook) -> bool) -> bool {
    let mut registry = REGISTRY.lock().unwrap();
    let unregister: unsafe extern "C" fn(u32) -> i32 = unsafe { transmute(real().remove) };
    let mut found = false;
    registry.direct.retain(|&id, (_, _, hook)| {
        if !matches(id, hook) {
            return true;
        }
        found |= unsafe { unregister(id) != 0 };
        false
    });
    registry.chains.retain(|_, (id, chain)| {
        let mut snapshot = chain.write().unwrap();
        if !snapshot.iter().any(|h| matches(h.id, h)) {
            return true;
        }
        found = true;
        Arc::make_mut(&mut *snapshot).retain(|h| !matches(h.id, h));
        if !snapshot.is_empty() {
            return true;
        }
        unsafe {
            unregister(*id);
        }
        false
    });
    found
}
pub(super) extern "C" fn remove(id: u32) -> i32 {
    if retire(|i, _| i == id) {
        return 1;
    }
    let unregister: unsafe extern "C" fn(u32) -> i32 = unsafe { transmute(real().remove) };
    unsafe { unregister(id) }
}
pub(super) fn withdraw(owner: usize) {
    retire(|_, h| h.callback.owner == owner);
}

unsafe extern "C" fn direct_inline(ctx: usize, pc: u64, hook: &Hook) {
    invoke(ctx, pc, hook, true);
}
unsafe extern "C" fn direct_site(ctx: usize, pc: u64, hook: &Hook) -> i32 {
    invoke(ctx, pc, hook, false)
}
unsafe extern "C" fn inline(ctx: usize, pc: u64, chain: *const Chain) {
    dispatch(ctx, pc, &*chain, true);
}
unsafe extern "C" fn site(ctx: usize, pc: u64, chain: *const Chain) -> i32 {
    dispatch(ctx, pc, &*chain, false)
}
unsafe fn dispatch(ctx: usize, pc: u64, chain: &Chain, inline: bool) -> i32 {
    let snapshot = chain.read().unwrap().clone();
    for hook in snapshot.iter() {
        if invoke(ctx, pc, hook, inline) != 0 {
            return 1;
        }
    }
    0
}
unsafe fn invoke(ctx: usize, pc: u64, hook: &Hook, inline: bool) -> i32 {
    let cb = &hook.callback;
    if !cb.live() {
        return 0;
    }
    let mut handled = 0;
    let ok = if inline {
        visit_inline(cb.f, ctx, pc, cb.user)
    } else {
        visit_site(cb.f, ctx, pc, cb.user, &mut handled)
    };
    if !ok {
        cb.fault("a hook");
        if cb.failures.load(Acquire) >= 3 {
            retire(|_, h| ptr::eq(h, hook));
        }
        return 0;
    }
    (handled != 0) as i32
}
