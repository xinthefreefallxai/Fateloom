//! O/F/E runtime/src/services/mods_dll.cpp 364–383,489–501,859–884 /
//! 302–321,394–406,626–650 / 822–845,954–966,1619–1668.
use super::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    slice,
};
#[path = "tables.rs"]
mod tables;
#[derive(Default)]
struct History {
    audit: tables::Audit,
    seen: BTreeSet<String>,
    stale: bool,
    previous: Option<String>,
}
impl History {
    fn begin(
        &mut self,
        owner: &str,
        input: &str,
        game: Option<&String>,
        overlay: Option<&String>,
        exact: bool,
        accepted: bool,
    ) -> bool {
        // Only the first editor sees the port's initial file. A stored copy
        // must never be substituted for a different version's input.
        if self.seen.is_empty()
            && game.is_some()
            && game.map(String::as_str) != Some(input)
            && overlay.map(String::as_str) != Some(input)
            && !accepted
        {
            self.stale = true;
        }
        let first = self.seen.insert(owner.into());
        first && !self.stale && exact && !accepted
    }
}
static AUDITS: Mutex<BTreeMap<String, History>> = Mutex::new(BTreeMap::new());
// Registrations outlive the image build. Use the last live callback to
// settle a value once, including when the final editor returns no bytes.
static EDITORS: Mutex<BTreeMap<String, Vec<(usize, usize)>>> = Mutex::new(BTreeMap::new());

#[repr(C)]
struct ModFile {
    path: *const c_char,
    data: *const u8,
    size: u64,
    replace: unsafe extern "C" fn(*const ModFile, *const u8, u64),
}
#[repr(C)]
struct Call {
    file: ModFile,
    next: Option<Vec<u8>>,
}
extern "C" {
    fn visit_editor(f: usize, file: *const ModFile, user: usize) -> bool;
}

unsafe extern "C" fn replace(file: *const ModFile, data: *const u8, size: u64) {
    if file.is_null() || (size > 0 && data.is_null()) || size > isize::MAX as u64 {
        return;
    }
    let bytes = if size == 0 {
        vec![]
    } else {
        slice::from_raw_parts(data, size as usize).to_vec()
    };
    (*(file as *mut Call)).next = Some(bytes);
}

struct Editor {
    cb: Callback,
    path: CString,
    key: String,
}

pub(super) unsafe extern "C" fn register<const I: usize>(
    path: *const c_char,
    f: usize,
    user: usize,
) -> i32 {
    if path.is_null() || f == 0 || !alive(I) {
        return 0;
    }
    let path = CStr::from_ptr(path).to_owned();
    let key = dllmerge::edit_key(&path.to_string_lossy());
    let e = Box::into_raw(Box::new(Editor {
        cb: Callback::new(I, f, user),
        path,
        key,
    }));

    type Register = unsafe extern "C" fn(
        *const c_char,
        unsafe extern "C" fn(*const ModFile, *const Editor),
        *const Editor,
    ) -> i32;
    let add: Register = transmute(real().edit);
    // Ask for each registration, even on a previously accepted path. This
    // preserves the runtime's exact image-closure boundary and its result.
    let ok = add((*e).path.as_ptr(), run, e);
    if ok == 0 {
        drop(Box::from_raw(e));
    } else {
        EDITORS
            .lock()
            .unwrap()
            .entry((*e).key.clone())
            .or_default()
            .push((e as usize, I));
    }
    ok
}

unsafe fn invoke(e: &Editor, data: &[u8]) -> Option<Vec<u8>> {
    if !e.cb.live() {
        return None;
    }
    let file = ModFile {
        path: e.path.as_ptr(),
        data: data.as_ptr(),
        size: data.len() as u64,
        replace,
    };
    let mut call = Call { file, next: None };
    if !visit_editor(e.cb.f, ptr::from_mut(&mut call).cast(), e.cb.user) {
        e.cb.fault("a file edit");
        return None;
    }
    call.next
}

unsafe extern "C" fn run(file: *const ModFile, arg: *const Editor) {
    let e = &*arg;
    let data = if (*file).size == 0 {
        &[][..]
    } else {
        slice::from_raw_parts((*file).data, (*file).size as usize)
    };
    if !e.cb.live() {
        return;
    }
    let plan = &host().plan;
    let owner = &child(e.cb.owner).name;
    let key = &e.key;
    let table = key.starts_with("gamedata/") && key.ends_with(".bin");
    if !table {
        // In particular BattleDancer checks multiple expanded Skill texts
        // itself. Always leave its compressed files byte-for-byte native.
        if let Some(bytes) = invoke(e, data) {
            child(e.cb.owner).edited.store(true, Release);
            ((*file).replace)(file, bytes.as_ptr(), bytes.len() as u64);
        }
        return;
    }
    let last = EDITORS
        .lock()
        .unwrap()
        .get(key)
        .and_then(|list| list.iter().rev().find(|(_, i)| alive(*i)))
        .is_none_or(|(id, _)| *id == arg as usize);
    let mut history = AUDITS.lock().unwrap().remove(key).unwrap_or_default();
    let input = dllmerge::digest(data);
    let overlay = plan.overlays.get(key);
    let first = history.seen.is_empty();
    let use_original = history.begin(
        owner,
        &input,
        plan.game.get(key),
        overlay,
        plan.exact(owner, key),
        plan.accepts(owner, key, data),
    );
    if first && history.stale {
        warning(&format!("{owner} on {key}: the game's files changed since the merge. Merge again. Using the current file in order."));
    }
    if first && !history.stale {
        match fateloom::order::Parts::read(key, |other| {
            if let Some(hash) = plan.overlays.get(other) {
                let root = host().directory.parent().ok_or("Missing mods folder")?;
                for entry in std::fs::read_dir(root)
                    .map_err(|e| e.to_string())?
                    .flatten()
                {
                    let dir = entry.path();
                    if dir.join(fateloom::folder::MARKER).is_file() {
                        if let Ok(data) = std::fs::read(dir.join("romfs").join(other)) {
                            if dllmerge::digest(&data) == *hash {
                                return Ok(Some(data));
                            }
                        }
                    }
                }
                return Err(format!("The merged copy of {other} changed."));
            }
            plan.game
                .contains_key(other)
                .then(|| {
                    dllmerge::game_copy(&host().directory, plan, other).map_err(|e| e.to_string())
                })
                .transpose()
        }) {
            Ok(parts) => history.audit.parts = parts,
            Err(why) => {
                history.stale = true;
                warning(&format!(
                    "Could not check the other files for {key}. {why} Merge again."
                ));
            }
        }
    }
    let game = if !history.stale && plan.game.contains_key(key) && (first || use_original) {
        match dllmerge::game_copy(&host().directory, plan, key) {
            Ok(bytes) => Some(bytes),
            Err(why) => {
                warning(&format!(
                    "{owner} will see the normal input. {why} Merge again."
                ));
                None
            }
        }
    } else {
        None
    };
    let original = game.as_deref().filter(|_| use_original && !history.stale);
    report(&format!("Before {owner} on {key} {input}"));
    // No host lock across the editor and no second attempt on any failure.
    let mut result = invoke(e, original.unwrap_or(data));
    if let (Some(base), Some(bytes)) = (original, &result) {
        result = match std::panic::catch_unwind(|| {
            tables::combine_in(base, data, bytes, owner, &history.audit.parts)
        })
        .unwrap_or_else(|_| Err("the table could not be read".into()))
        {
            Ok(merged) => Some(merged),
            Err(why) => {
                let earlier = history
                    .previous
                    .as_deref()
                    .unwrap_or("the merged table mod");
                warning(&format!("{owner} could not combine {key} with {earlier} because {why}. Kept the earlier edits. Choose one version of this table and merge again."));
                None
            }
        };
    }
    if result.as_deref().is_some_and(|bytes| bytes != data) {
        history.previous = Some(owner.clone());
    }
    if result.is_some() || last || first {
        let compared = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            history.audit.observe(
                key,
                owner,
                game.as_deref(),
                overlay,
                data,
                result.as_deref().unwrap_or(data),
                &plan.choices,
                last,
                |s| report(&s),
            )
        }))
        .unwrap_or_else(|_| Err("the table could not be read".into()));
        match compared {
            Ok(Some(bytes)) => result = Some(bytes),
            Ok(None) => (),
            Err(why) => report(&format!(
                "Fateloom could not compare {key} after {owner} ({why}). Kept this editor's bytes."
            )),
        }
    }
    if !last {
        AUDITS.lock().unwrap().insert(key.clone(), history);
    }
    if let Some(bytes) = result {
        report(&format!(
            "After {owner} on {key} {}",
            dllmerge::digest(&bytes)
        ));
        child(e.cb.owner).edited.store(true, Release);
        ((*file).replace)(file, bytes.as_ptr(), bytes.len() as u64)
    } else {
        report(&format!("After {owner} on {key} unchanged"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_input_is_selected_once_per_dll_and_only_for_this_version() {
        let mut h = History::default();
        let game = String::from("game");
        let overlay = String::from("overlay");
        let mut send = |name: &str, input: &str, accepted: bool| {
            h.begin(name, input, Some(&game), Some(&overlay), true, accepted)
        };
        assert!(!send("A", "overlay", true));
        assert!(send("B", "A's result", false));
        assert!(!send("B", "B's result", false));
        assert!(send("C", "B's result", false));
        let mut h = History::default();
        assert!(!h.begin("A", "new game", Some(&game), None, true, false));
        assert!(h.stale);
        assert!(!h.begin("B", "more edits", Some(&game), None, true, false));
    }
}
