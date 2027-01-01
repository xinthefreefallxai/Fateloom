//! Offline installer. Inspect PE data, never load an input DLL.
use crate::{
    folder::Dump,
    host::Kind,
    record::{self, move_new, plain},
    zbic::sha256,
};
use object::{read::pe::PeFile64, Object};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Error, ErrorKind},
    path::{Path, PathBuf},
};

pub const FOLDER: &str = "00-Fateloom DLLs";
pub const HOST: &str = "fateloom_dllhost.dll";
pub const LIMIT: usize = 128;
pub(crate) const MARK: &str = "fateloom_dlls.txt";
const STAGE: &str = "_Fateloom DLLs.pending";
const OFF: &str = ".fateloom-off";
const MAGIC: &str = "Fateloom DLLs 2";

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct Choices {
    pub first: BTreeMap<(String, u64), Vec<String>>,
    pub cells: BTreeMap<String, String>,
}
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct Plan {
    pub port: Kind,
    pub dlls: Vec<String>,
    pub choices: Choices,
    pub notes: Vec<String>,
    pub native: Vec<String>,
    pub game: BTreeMap<String, String>,
    // The reviewed DLLs whose own check matches the game's table.
    accepted: BTreeSet<(String, String)>,
    pub overlays: BTreeMap<String, String>,
    missing_game: bool,
    pub sources: BTreeMap<String, String>,
    files: BTreeMap<String, String>,
    runtime: Option<PathBuf>,
    game_roots: Vec<PathBuf>,
    originals: BTreeMap<String, PathBuf>,
}
fn invalid(why: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidData, why.into())
}
pub fn digest(bytes: &[u8]) -> String {
    sha256(bytes).iter().map(|b| format!("{b:02x}")).collect()
}
pub fn edit_key(path: &str) -> String {
    path.replace('\\', "/")
        .trim_start_matches('/')
        .to_ascii_lowercase()
}
fn safe(name: &str) -> bool {
    !name.is_empty()
        && !name.ends_with(['.', ' '])
        && !name.contains(['\\', '/', ':', '\0', '\n', '\r', '\t'])
}
fn checked(root: &Path, name: &str) -> io::Result<PathBuf> {
    let mut p = root.to_owned();
    plain(root)?;
    for part in name.split('/') {
        if !safe(part) {
            return Err(invalid("Invalid path in the DLL record."));
        }
        p.push(part);
        plain(&p)?;
    }
    Ok(p)
}
fn children(d: &Path) -> io::Result<Vec<String>> {
    list_children(d, None)
}
fn list_children(d: &Path, mut notes: Option<&mut Vec<String>>) -> io::Result<Vec<String>> {
    plain(d)?;
    let mut list = vec![];
    for entry in fs::read_dir(d)? {
        let name = entry?
            .file_name()
            .into_string()
            .map_err(|_| invalid(format!("Unreadable name in {}", d.display())))?;
        if !safe(&name) {
            if let Some(notes) = notes.as_deref_mut() {
                notes.push(format!(
                    "Skipped '{}'. Rename it without the final space or dot.",
                    d.join(&name).display()
                ));
                continue;
            }
            return Err(invalid(format!("Unsupported name in {}", d.display())));
        }
        list.push(name)
    }
    list.sort_by(|a: &String, b: &String| a.encode_utf16().cmp(b.encode_utf16()));
    Ok(list)
}
fn folder(name: &str) -> &str {
    name.rsplit_once("/exefs/").unwrap().0
}
fn basename(name: &str) -> String {
    name.rsplit('/').next().unwrap().to_ascii_lowercase()
}
fn is_off(name: &str) -> bool {
    name.split('/').any(|n| n.starts_with(['-', '_', '.']))
}
fn title(name: &str) -> bool {
    name.split('/')
        .any(|n| n.len() == 16 && n.bytes().all(|b| b.is_ascii_hexdigit()))
}

// ObeliskChamber abade846 runtime/src/services/common.cpp:481-536,681-694.
// Only a missing file defaults to on. The last assignment wins.
fn enabled(dir: &Path, port: Kind) -> bool {
    if port != Kind::ObeliskChamber {
        return true;
    }
    let path = dir.join("mod.ini");
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) => return e.kind() == ErrorKind::NotFound,
    };
    let mut on = true;
    for line in bytes
        .strip_prefix(b"\xef\xbb\xbf")
        .unwrap_or(&bytes)
        .split(|&b| b == b'\n')
    {
        let word: Vec<_> = line
            .iter()
            .take_while(|&&b| b != b'#' && b != b';')
            .filter(|b| !b.is_ascii_whitespace() && **b != 11)
            .map(u8::to_ascii_lowercase)
            .collect();
        if let Some(mut value) = word.strip_prefix(b"exefs=") {
            if value.len() >= 2 && matches!(value[0], b'\'' | b'"') && value.last() == value.first()
            {
                value = &value[1..value.len() - 1]
            }
            on = !matches!(value, b"0" | b"off" | b"false" | b"no");
        }
    }
    on
}

// EmblemWeave 77351cc5 mod_info.cpp:411-466,704-776. A launcher
// description without identity, requirements or conflicts needs no owner.
fn needs_loader(dir: &Path) -> bool {
    if dir.join("lib").exists() || dir.join("plugin.json").exists() {
        return true;
    }
    let manifest = dir.join("emblemweave.json");
    let bytes = match fs::read(manifest) {
        Ok(b) => b,
        Err(e) => return e.kind() != ErrorKind::NotFound,
    };
    let Ok(serde_json::Value::Object(obj)) =
        serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
    else {
        return true;
    };
    obj.iter().any(|(k, v)| {
        matches!(
            k.as_str(),
            "id" | "mod_id"
                | "dependencies"
                | "conflicts"
                | "supported_api_versions"
                | "supported_api_version"
                | "required_runtime"
                | "required_runtimes"
                | "supported_game_version"
                | "supported_game_versions"
                | "required_capabilities"
                | "requires_capabilities"
        ) && !v.is_null()
            && !v.as_str().is_some_and(|s| s.trim().is_empty())
            && !v.as_array().is_some_and(|a| a.is_empty())
    })
}

fn companions(name: &str) -> &'static [&'static str] {
    match name {
        "f8_compat.dll" => &["nativeappearance.dll"],
        "char_loader.dll" => &["trinity.dll", "fefw_runtime_patcher.dll"],
        _ => &[],
    }
}

// EmblemWeave 77351cc5 runtime/src/services/mod_info.cpp:411-466,
// 669-690 and 744-776. Even a data-only mod can block a DLL by name.
#[derive(Default)]
struct Manifest {
    aliases: Vec<String>,
    conflicts: Vec<String>,
}
impl Manifest {
    fn read(dir: &Path, rel: &str) -> Self {
        let mut m = Self::default();
        let mut title = None;
        let mut id = None;
        for file in ["emblemweave.json", "plugin.json"] {
            let Ok(bytes) = checked(dir, file).and_then(fs::read) else {
                continue;
            };
            let Ok(serde_json::Value::Object(obj)) =
                serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
            else {
                continue;
            };
            let field = |a: &str, b: &str| {
                obj.get(a)
                    .or_else(|| obj.get(b))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_ascii_lowercase)
            };
            title = title.or_else(|| field("title", "name"));
            id = id.or_else(|| field("id", "mod_id"));
            if m.conflicts.is_empty() {
                if let Some(v) = obj.get("conflicts") {
                    for t in v
                        .as_array()
                        .map(Vec::as_slice)
                        .unwrap_or(std::slice::from_ref(v))
                    {
                        if let Some(s) = t.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                            m.conflicts.push(s.to_ascii_lowercase());
                        }
                    }
                }
            }
        }
        m.aliases.extend(title);
        m.aliases.extend(id);
        m.aliases.push(basename(rel).trim().into());
        m.aliases.push(rel.trim().to_ascii_lowercase());
        let full = dir.to_string_lossy();
        let full = full.trim_start_matches(r"\\?\").to_ascii_lowercase();
        m.aliases.push(full.replace('\\', "/"));
        m.aliases.push(full);
        m
    }
}

// D in docs/DLL_MODS.md: O 677-785, F 472-511, E 1333-1426.
// A PE export/import check is not a prediction of DllMain or computed lookups.
fn screen(bytes: &[u8], dir: &Path, port: Kind, runtime: Option<&Path>) -> Result<(), String> {
    use object::{pe, read::pe::ImageThunkData, LittleEndian as LE};
    let bad = |_| "the Windows DLL headers cannot be read".to_owned();
    let binary = PeFile64::parse(bytes).map_err(bad)?;
    if binary.architecture() != object::Architecture::X86_64
        || binary.kind() != object::ObjectKind::Dynamic
    {
        return Err("this is not a 64-bit Windows mod DLL".into());
    }
    let exports = binary.exports().map_err(bad)?;
    if !exports.iter().any(|e| e.name() == b"nxmod_init") {
        return Err("no mod start function".into());
    }
    let data = port == Kind::EmblemWeave && dir.join("romfs").is_dir();
    // E fs.cpp:549-561, mods_dll.cpp:1567-1589. It must be able to
    // withdraw the overlay on an early decline or unresolved import.
    if data && exports.iter().any(|e| e.name() == b"nxmod_early") {
        return Err("EmblemWeave must switch this mod's data off if it declines early".into());
    }
    if port == Kind::EmblemWeave
        && bytes.split(|&b| b == 0).any(|s| {
            matches!(
                s,
                b"emblemweave.storage"
                    | b"emblemweave.events"
                    | b"emblemweave.mods"
                    | b"emblemweave.services"
            )
        })
    {
        return Err("uses a private EmblemWeave service".into());
    }
    if binary
        .data_directory(pe::IMAGE_DIRECTORY_ENTRY_DELAY_IMPORT)
        .is_some()
    {
        return Err("uses delayed DLL imports that need the original folder".into());
    }
    if let Some(imports) = binary.import_table().map_err(bad)? {
        let mut descriptors = imports.descriptors().map_err(bad)?;
        while let Some(desc) = descriptors.next().map_err(bad)? {
            let name = std::str::from_utf8(imports.name(desc.name.get(LE)).map_err(bad)?)
                .map_err(|_| "unreadable import name")?
                .to_ascii_lowercase();
            if !safe(&name) {
                return Err("depends on a file path".into());
            }
            let rt = name == "fefw_rt.dll";
            if !rt && dir.join("exefs").join(&name).exists() {
                return Err(format!("needs {name} beside the DLL"));
            }
            if !rt && !data {
                continue;
            }
            // Windows 10+ forwards the Universal CRT API sets to ucrtbase.
            let system = std::env::var_os("SystemRoot").map(|s| {
                PathBuf::from(s).join("System32").join(
                    if name.starts_with("api-ms-win-crt-") && name.ends_with("-l1-1-0.dll") {
                        "ucrtbase.dll"
                    } else {
                        &name
                    },
                )
            });
            let file = if rt {
                runtime.map(|r| r.join(&name))
            } else {
                system
            };
            let missing = || {
                if rt {
                    "Fateloom could not check fefw_rt.dll. Choose the PC recompilation's folder and check that it contains the matching file".into()
                } else {
                    format!("could not check {name} in the selected installation")
                }
            };
            let lib = fs::read(file.ok_or_else(missing)?).map_err(|_| missing())?;
            let lib = PeFile64::parse(lib.as_slice()).map_err(bad)?;
            let exports = lib.export_table().map_err(bad)?.ok_or_else(missing)?;
            let mut thunk = desc.original_first_thunk.get(LE);
            if thunk == 0 {
                thunk = desc.first_thunk.get(LE)
            }
            let mut thunks = imports.thunks(thunk).map_err(bad)?;
            while let Some(t) = thunks.next::<pe::ImageNtHeaders64>().map_err(bad)? {
                if t.is_ordinal() {
                    return Err(missing());
                }
                let (_, function) = imports.hint_name(t.address()).map_err(bad)?;
                if rt
                    && !matches!(
                        function,
                        b"call_indirect" | b"guest_trap" | b"nx_site_midhook"
                    )
                {
                    return Err("calls the runtime directly outside the mod API".into());
                }
                if !exports
                    .name_iter()
                    .any(|(ptr, _)| exports.name_from_pointer(ptr) == Ok(function))
                {
                    return Err(missing());
                }
            }
        }
    }
    Ok(())
}

#[derive(Default)]
struct Inventory {
    active: Vec<String>,
    off: Vec<String>,
    hosts: Vec<PathBuf>,
    manifests: BTreeMap<String, Manifest>,
    notes: Vec<String>,
}
// Discovery stops at a mod. In particular, the host's private copies are
// never another layer of mods. O/F/E common.cpp:544-581 / 398-420 / 468-494,
// mods_dll.cpp:923-932 / 713-724 / 1748-1784.
impl Inventory {
    fn conflicts(&self) -> BTreeMap<String, String> {
        let mut reasons = BTreeMap::new();
        for (other, m) in &self.manifests {
            for token in &m.conflicts {
                for (rel, target) in &self.manifests {
                    if target.aliases.contains(token) {
                        reasons.insert(
                            rel.clone(),
                            format!("{other} lists {rel} as a conflict in EmblemWeave"),
                        );
                    }
                }
            }
        }
        reasons
    }
    fn read(root: &Path, port: Kind, recover: bool) -> io::Result<Self> {
        plain(root)?;
        let mut inv = Self::default();
        inv.walk(root, "", 0, port, recover)?;
        Ok(inv)
    }
    fn walk(
        &mut self,
        root: &Path,
        rel: &str,
        depth: u8,
        port: Kind,
        recover: bool,
    ) -> io::Result<()> {
        let dir = root.join(rel);
        if depth > 0 {
            if dir.join(MARK).exists()
                || rel == STAGE
                || (rel == FOLDER && dir.join("exefs").join(HOST).is_file())
            {
                self.hosts.push(dir);
                return Ok(());
            }
            let ex = dir.join("exefs");
            // E common.cpp:436-453,468-482 also stops at Linux code
            // packages. They can declare conflicts with Windows DLL mods.
            let library = !recover
                && port == Kind::EmblemWeave
                && children(&dir.join("lib")).is_ok_and(|names| {
                    names.iter().any(|name| {
                        use std::io::Read;
                        if !name.to_ascii_lowercase().ends_with(".so") {
                            return false;
                        }
                        let Ok(file) =
                            checked(&dir, &format!("lib/{name}")).and_then(fs::File::open)
                        else {
                            return false;
                        };
                        let mut data = Vec::new();
                        file.take(8 * 1024 * 1024).read_to_end(&mut data).is_ok()
                            && data.windows(10).any(|w| w == b"nxmod_init")
                    })
                });
            if !recover
                && port == Kind::EmblemWeave
                && !is_off(rel)
                && (library || ex.is_dir() || dir.join("romfs").is_dir())
            {
                self.manifests
                    .insert(rel.to_owned(), Manifest::read(&dir, rel));
            }
            if ex.is_dir() {
                for name in children(&ex)? {
                    let path = format!("{rel}/exefs/{name}");
                    if name
                        .strip_suffix(OFF)
                        .is_some_and(|s| s.to_ascii_lowercase().ends_with(".dll"))
                    {
                        self.off.push(path);
                    } else if name.to_ascii_lowercase().ends_with(".dll") && ex.join(name).is_file()
                    {
                        self.active.push(path);
                    }
                }
                if !recover {
                    return Ok(());
                }
            }
            if !recover
                && (library
                    || dir.join("romfs").is_dir()
                    || (port == Kind::ObeliskChamber
                        && ["romfslite", "romfs_ext"]
                            .iter()
                            .any(|f| dir.join(f).is_dir())))
            {
                return Ok(());
            }
        }
        if depth >= 4 {
            return Ok(());
        }
        for name in list_children(&dir, Some(&mut self.notes))? {
            if recover
                && depth > 0
                && ["romfs", "exefs", "romfs_ext", "romfslite"]
                    .iter()
                    .any(|s| s.eq_ignore_ascii_case(&name))
            {
                continue;
            }
            let p = dir.join(&name);
            let sub = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            match plain(&p) {
                Ok(m) if m.is_dir() => {
                    if let Err(e) = self.walk(root, &sub, depth + 1, port, recover) {
                        self.notes
                            .push(format!("{sub} could not be checked ({e})."))
                    }
                }
                Err(e) => self.notes.push(format!("{sub} was left alone ({e}).")),
                _ => (),
            }
        }
        Ok(())
    }
}

fn order(paths: &mut [String], sources: &BTreeMap<String, String>) {
    paths.sort_by_key(|p| folder(sources.get(p).unwrap_or(p)).to_ascii_lowercase());
}
pub fn inspect(root: &Path, port: Kind, choices: Choices) -> io::Result<Plan> {
    inspect_with(root, port, choices, None, None)
}
pub fn inspect_with(
    root: &Path,
    port: Kind,
    choices: Choices,
    runtime: Option<&Path>,
    dump: Option<&Dump>,
) -> io::Result<Plan> {
    if !matches!(
        port,
        Kind::ObeliskChamber | Kind::FefwRecomp | Kind::EmblemWeave
    ) {
        return Err(invalid("DLL mods run only on PC recompilations."));
    }
    let root = &root.canonicalize()?;
    let inv = Inventory::read(root, port, false)?;
    if !inv.hosts.is_empty()
        || root.join(FOLDER).try_exists()?
        || record::path(root, "dlls")?.try_exists()?
    {
        return Err(invalid(
            "A merged DLL folder or recovery record is present. Undo it first.",
        ));
    }
    let mut reasons = inv.conflicts();
    let mut plan = Plan {
        port,
        choices,
        runtime: runtime.map(Path::to_owned),
        game_roots: dump.map(|d| d.roots.clone()).unwrap_or_default(),
        notes: inv.notes,
        ..Plan::default()
    };
    let mut groups = BTreeMap::<String, Vec<String>>::new();
    let mut hashes = BTreeMap::new();
    let mut filenames = BTreeMap::new();
    let mut disk = BTreeSet::new();
    for path in inv.active {
        let rel = folder(&path).to_owned();
        let dir = root.join(&rel);
        if is_off(&rel) || !enabled(&dir, port) {
            plan.notes.push(format!("{rel} is switched off."));
            continue;
        }
        let name = basename(&path);
        if name == HOST || name == "fateloom_hooks.dll" {
            return Err(invalid(format!(
                "Remove the existing hook helper or host in {rel} before merging DLLs."
            )));
        }
        groups.entry(rel.clone()).or_default().push(path.clone());
        if let Some(other) = filenames.insert(name.clone(), rel.clone()) {
            for folder in [other, rel.clone()] {
                reasons.insert(folder, format!("more than one mod supplies {name}"));
            }
        }
        // Lookup by original file path cannot coexist with the port scanning it.
        disk.extend(companions(&name).iter().copied());
        if !companions(&name).is_empty() || name == "g0.dll" {
            reasons.insert(
                rel.clone(),
                format!("{name} may check DLLs in their original folders"),
            );
        }
        if title(&rel) {
            reasons.insert(rel, "the launcher selects this title folder".into());
            continue;
        }
        if root.join(format!("{path}{OFF}")).exists() {
            reasons.insert(rel, "an earlier disabled copy still exists".into());
            continue;
        }
        if port == Kind::EmblemWeave && needs_loader(&dir) {
            reasons.insert(
                rel,
                "EmblemWeave must check its manifest or libraries".into(),
            );
            continue;
        }
        let bytes = match checked(root, &path).and_then(fs::read) {
            Ok(b) => b,
            Err(e) => {
                reasons.insert(rel, e.to_string());
                continue;
            }
        };
        let hash = digest(&bytes);
        if let Some(other) = hashes.insert(hash.clone(), rel.clone()) {
            for name in [other, rel.clone()] {
                reasons.insert(name, "the same DLL is installed twice".into());
            }
        }
        if let Err(why) = screen(&bytes, &dir, port, runtime) {
            reasons.insert(rel, why);
        }
        plan.files.insert(path, hash);
    }
    for (rel, paths) in groups {
        let why = reasons.remove(&rel).or_else(|| {
            if paths.iter().any(|p| disk.contains(basename(p).as_str())) {
                Some("a companion needs the original DLL path".into())
            } else if plan.dlls.len() + paths.len() > LIMIT {
                Some(format!("the merged mod already has {LIMIT} DLLs"))
            } else {
                None
            }
        });
        if let Some(why) = why {
            plan.notes
                .push(format!("{rel} stays with the PC port because {why}."));
            for p in paths {
                plan.files.remove(&p);
                plan.native.push(p);
            }
        } else {
            plan.dlls.extend(paths);
        }
    }
    order(&mut plan.dlls, &plan.sources);
    order(&mut plan.native, &plan.sources);
    if !plan.native.is_empty() {
        plan.notes.push(mixed_order(FOLDER, &plan));
    }
    for ((kind, pc), names) in &plan.choices.first {
        if kind == "entryhook" && matches!(*pc, FRAME | 0x710005d170) {
            plan.notes.push(FRAME_NOTE.into());
            continue;
        }
        if !matches!(kind.as_str(), "entryhook" | "midhook" | "inline")
            || names.is_empty()
            || names.iter().any(|n| !plan.dlls.contains(n))
            || names.iter().collect::<BTreeSet<_>>().len() != names.len()
        {
            return Err(invalid(
                "Check the hook order. A mod is missing, repeated or handled by the PC port.",
            ));
        }
    }
    plan.collect_tables(root, dump)?;
    let away = crate::own::transaction::read_away(root, "dlls", false, &mut plan.notes)?;
    for off in inv.off {
        let name = off.strip_suffix(OFF).unwrap();
        if away.iter().any(|(p, h)| basename(p) == basename(name) && same(root, &off, h)) {
            plan.notes.push(format!("{off} is a remembered DLL. Undo or reinstall the DLL merge to restore it."));
            continue;
        }
        plan.notes.push(format!(
            "{off} is disabled without a recovery record. To use this mod again, remove .fateloom-off from the end of the file name."
        ));
    }
    Ok(plan)
}
/// Notes that only describe a sound merge. Nothing needs fixing.
pub(crate) fn describes_only(note: &str) -> bool {
    note == FRAME_NOTE || note.starts_with("Load order for ")
}
fn mixed_order(host: &str, plan: &Plan) -> String {
    let (mut before, after): (Vec<_>, Vec<_>) = plan
        .native
        .iter()
        .cloned()
        .partition(|n| folder(n).to_ascii_lowercase() < host.to_ascii_lowercase());
    before.extend(plan.dlls.iter().cloned());
    before.extend(after);
    format!("Load order for shared hooks, table edits, pointers and DLL lookups (early calls first, then start calls). Only merged hooks can be reordered. {}",before.join(" -> "))
}

const DANCER: &str = "a535ab45ab0d2f273ce36eae98a183fc0c800dda6ff4578a936775c42e5e8d25";
const CARRY: &str = "d3912cdd8649fb86f7fa8af969d46e1d15879439619b205107bdf4948f14edfa";
const APPEARANCE: &str = "64109bb10e44cd886270b7db7813fd7c81640f7e5f8cfd2bf6b729a964c5847b";
// Builds whose editors were reviewed, by the DLL's own full digest, and the
// tables each of them edits. See docs/DLL_MODS.md.
fn reviewed(build: &str, key: &str) -> bool {
    matches!(
        (build, key),
        (DANCER | CARRY, "gamedata/skill.bin")
            | (DANCER, "gamedata/job.bin" | "gamedata/animset.bin")
            | (DANCER | APPEARANCE, "gamedata/assettable.bin")
    )
}
/// Is this the table the reviewed DLL was made for? The DLL says so itself:
/// it holds the digest, or the size and FNV-1a 64, of the file it accepts.
/// NativeAppearance checks the size alone. No digest of a game file is here.
fn made_for(build: &str, dll: &[u8], key: &str, table: &[u8]) -> bool {
    if !reviewed(build, key) || table.is_empty() {
        return false;
    }
    if build == APPEARANCE {
        let size = (table.len() as u32).to_le_bytes();
        return dll.windows(4).any(|w| w == size);
    }
    let mut own = Signatures::default();
    own.add(key, table);
    !own.find(dll).is_empty()
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    })
}
// Index prefixes once so the search is linear in total DLL data, even
// with hundreds of originals. A prefix alone never triggers a note.
#[derive(Default)]
struct Signatures {
    by_prefix: std::collections::HashMap<[u8; 8], Vec<(String, Vec<u8>, Option<[u8; 4]>)>>,
}
impl Signatures {
    fn add(&mut self, name: &str, data: &[u8]) {
        let sha = sha256(data);
        let hex = sha.iter().map(|b| format!("{b:02x}")).collect::<String>();
        for (pattern, size) in [
            (sha.to_vec(), None),
            (hex.as_bytes().to_vec(), None),
            (hex.to_ascii_uppercase().into_bytes(), None),
            (
                fnv(data).to_le_bytes().to_vec(),
                Some((data.len() as u32).to_le_bytes()),
            ),
        ] {
            self.by_prefix
                .entry(pattern[..8].try_into().unwrap())
                .or_default()
                .push((name.into(), pattern, size));
        }
    }
    fn find(&self, dll: &[u8]) -> BTreeSet<&str> {
        use object::{ObjectSection, SectionKind};
        let mut found = BTreeSet::new();
        let Ok(pe) = PeFile64::parse(dll) else {
            return found;
        };
        let sections: Vec<_> = pe
            .sections()
            .filter(|s| matches!(s.kind(), SectionKind::Data | SectionKind::ReadOnlyData))
            .filter_map(|s| s.data().ok())
            .collect();
        for data in &sections {
            for (i, prefix) in data.windows(8).enumerate() {
                let Some(possible) = self.by_prefix.get(prefix) else {
                    continue;
                };
                for (name, pattern, size) in possible {
                    if data[i..].starts_with(pattern)
                        && size
                            .is_none_or(|n| sections.iter().any(|s| s.windows(4).any(|p| p == n)))
                    {
                        found.insert(name.as_str());
                    }
                }
            }
        }
        found
    }
}

const FRAME: u64 = 0x5d170;
const FRAME_NOTE:&str="The PC port needs its own order to update mods every frame. Fateloom ignored the choice for that function.";
impl Plan {
    // O runtime/games/ObeliskChamber/ObeliskChamber_game.cpp:96,
    // F and E runtime/games/fefw/fefw_game.cpp:94. D:937 / 728 / 1822
    // installs the port's own entry hook between early and init.
    pub fn keep_frame_order(&mut self, base: u64) {
        if let Some(pc) = base.checked_add(FRAME) {
            if self
                .choices
                .first
                .remove(&("entryhook".to_string(), pc))
                .is_some()
            {
                self.notes.push(FRAME_NOTE.into());
            }
        }
    }
    pub fn exact(&self, name: &str, key: &str) -> bool {
        self.game.contains_key(key) && self.accepted.contains(&(name.into(), key.into()))
    }
    /// Use current bytes whenever this build already accepts them. Compressed
    /// messages and textures always pass through to the DLL, which checks
    /// the expanded content itself. BattleDancer records at file offset
    /// 0xc00, stride 56, variants 2 and 5 (size, FNV-1a 64).
    pub fn accepts(&self, name: &str, key: &str, current: &[u8]) -> bool {
        let Some(build) = self.files.get(name) else {
            return false;
        };
        if build == DANCER {
            let alternate = match key {
                "gamedata/assettable.bin" => Some((3_583_874, 0xeb4872ee6d2cb83d)),
                "gamedata/skill.bin" => Some((3_003_712, 0x6e24a9a0a7acf00c)),
                _ => None,
            };
            if alternate.is_some_and(|(n, h)| current.len() == n && fnv(current) == h) {
                return true;
            }
        }
        self.exact(name, key) && self.game.get(key).is_some_and(|h| digest(current) == *h)
    }
    fn collect_tables(&mut self, root: &Path, dump: Option<&Dump>) -> io::Result<()> {
        let mut wanted = BTreeSet::new();
        fn tables(dir: &Path, prefix: &str, out: &mut BTreeSet<String>) -> io::Result<()> {
            if !dir.is_dir() {
                return Ok(());
            }
            for name in children(dir)? {
                let key = format!("{prefix}/{name}");
                let p = dir.join(&name);
                if plain(&p)?.is_dir() {
                    tables(&p, &key, out)?
                } else if name.to_ascii_lowercase().ends_with(".bin") {
                    out.insert(key);
                }
            }
            Ok(())
        }
        // Inventory already reported unsupported mod names.
        for name in list_children(root, Some(&mut vec![]))? {
            let dir = root.join(&name);
            if !is_off(&name)
                && plain(&dir).is_ok_and(|m| m.is_dir())
                && dir.join(crate::folder::MARKER).is_file()
            {
                if !dir.join("romfs").is_dir() {
                    continue;
                }
                plain(&dir.join("romfs"))?;
                let mut merged = BTreeSet::new();
                tables(&dir.join("romfs/GameData"), "GameData", &mut merged)?;
                for path in merged {
                    let key = edit_key(&path);
                    let bytes = fs::read(dir.join("romfs").join(&path))?;
                    if self.overlays.insert(key, digest(&bytes)).is_some() {
                        return Err(invalid(format!(
                            "Two merged table folders contain {path}. Keep one and merge again."
                        )));
                    }
                    wanted.insert(path);
                }
            }
        }
        for table in ["Skill", "Job", "AnimSet", "AssetTable"] {
            let path = format!("GameData/{table}.bin");
            if self
                .files
                .values()
                .any(|h| reviewed(h, &edit_key(&path)))
            {
                wanted.insert(path);
            }
        }
        if let Some(dump) = dump {
            let mut all = BTreeSet::new();
            for romfs in &dump.roots {
                if let Err(e) = tables(&romfs.join("GameData"), "GameData", &mut all) {
                    self.notes.push(format!(
                        "Could not check all game tables for DLL requirements ({e})."
                    ));
                }
            }
            // Exact editors need the same per-sheet order as loose tables.
            let siblings: BTreeSet<_> = wanted.iter().flat_map(|p| crate::order::siblings(p).map(|(_,p)|p)).collect();
            wanted.extend(all.iter().filter(|p| siblings.contains(&edit_key(p))).cloned());
            let mut signatures = Signatures::default();
            for name in all {
                if let Some(data) = dump.find(&name).and_then(|path| fs::read(path).ok()) {
                    if !data.is_empty() {
                        signatures.add(&name, &data);
                    }
                }
            }
            for dll in self.dlls.iter().chain(&self.native) {
                let Ok(bytes) = checked(root, dll).and_then(fs::read) else {
                    continue;
                };
                let hash = digest(&bytes);
                if matches!(hash.as_str(), DANCER | CARRY | APPEARANCE) {
                    continue;
                }
                for name in signatures.find(&bytes) {
                    self.notes.push(format!("{dll} may only work with the unchanged {name}. Check the mod's requirements."));
                }
            }
        }
        let editors: Vec<_> = self
            .files
            .iter()
            .filter(|(_, h)| matches!(h.as_str(), DANCER | CARRY | APPEARANCE))
            .filter_map(|(dll, h)| {
                let bytes = checked(root, dll).and_then(fs::read).ok()?;
                (digest(&bytes) == *h).then(|| (dll.clone(), h.clone(), bytes))
            })
            .collect();
        for name in wanted {
            let key = edit_key(&name);
            let Some(dump) = dump else {
                self.missing_game = true;
                self.notes.push(format!("Choose the game's RomFS to check {name} and combine edits that require the original file."));
                continue;
            };
            let Some(path) = dump.find(&name) else {
                self.notes.push(format!("The game folder has no {name}. Its DLL edits will run in order without comparing against the game."));
                continue;
            };
            let table = fs::read(&path)
                .map_err(|e| invalid(format!("Could not read {} ({e}).", path.display())))?;
            let hash = digest(&table);
            for (dll, build, bytes) in &editors {
                if made_for(build, bytes, &key, &table) {
                    self.accepted.insert((dll.clone(), key.clone()));
                } else if reviewed(build, &key) {
                    self.notes.push(format!("{dll} needs a different version of {name}. Its editor will see the normal input. Check the game version."));
                }
            }
            self.game.insert(key.clone(), hash);
            self.originals.insert(key, path);
        }
        Ok(())
    }
    fn record(&self, host_hash: &str) -> String {
        let mut out = format!("{MAGIC}\n{:?}\n{host_hash}\n", self.port);
        for (kind, map) in [
            ("file", &self.files),
            ("game", &self.game),
            ("overlay", &self.overlays),
            ("cell", &self.choices.cells),
        ] {
            for (name, value) in map {
                out.push_str(&format!("{kind}\t{name}\t{value}\n"))
            }
        }
        for ((kind, pc), names) in &self.choices.first {
            for name in names {
                out.push_str(&format!("first\t{kind}\t{pc:x}\t{name}\n"))
            }
        }
        for (name, key) in &self.accepted {
            out.push_str(&format!("accepts\t{name}\t{key}\n"))
        }
        out.push_str(&format!("end\t{}\n", digest(out.as_bytes())));
        out
    }
    fn parse(text: &str) -> io::Result<(Self, &str)> {
        let bad = || {
            invalid("The DLL record is incomplete or changed. Use Undo to restore the originals.")
        };
        let mut lines = text.lines();
        if lines.next() != Some(MAGIC) {
            return Err(bad());
        }
        let port = match lines.next() {
            Some("ObeliskChamber") => Kind::ObeliskChamber,
            Some("FefwRecomp") => Kind::FefwRecomp,
            Some("EmblemWeave") => Kind::EmblemWeave,
            _ => return Err(bad()),
        };
        let host = lines.next().ok_or_else(bad)?;
        let mut plan = Plan {
            port,
            ..Plan::default()
        };
        for line in lines {
            let fields: Vec<_> = line.split('\t').collect();
            match fields.as_slice() {
                ["file", name, h]
                    if (3..=6).contains(&name.split('/').count())
                        && name.split('/').all(safe)
                        && name.contains("/exefs/")
                        && basename(name).ends_with(".dll") =>
                {
                    plan.files.insert(name.to_string(), h.to_string());
                }
                ["game", key, h]
                    if key.starts_with("gamedata/")
                        && key.ends_with(".bin")
                        && key.split('/').all(safe) =>
                {
                    plan.game.insert(key.to_string(), h.to_string());
                }
                ["overlay", key, h] => {
                    plan.overlays.insert(key.to_string(), h.to_string());
                }
                ["cell", key, winner] => {
                    plan.choices
                        .cells
                        .insert(key.to_string(), winner.to_string());
                }
                ["first", kind, pc, name] => plan
                    .choices
                    .first
                    .entry((
                        kind.to_string(),
                        u64::from_str_radix(pc, 16).map_err(|_| bad())?,
                    ))
                    .or_default()
                    .push(name.to_string()),
                ["accepts", name, key]
                    if plan.files.get(*name).is_some_and(|h| reviewed(h, key)) =>
                {
                    plan.accepted.insert((name.to_string(), key.to_string()));
                }
                ["end", _] => (),
                _ => return Err(bad()),
            }
        }
        if plan.files.is_empty() || plan.files.len() > LIMIT || plan.record(host) != text {
            return Err(bad());
        }
        Ok((plan, host))
    }
}

pub fn child_path(dir: &Path, name: &str) -> PathBuf {
    dir.join("dlls").join(name)
}
pub fn game_copy(dir: &Path, plan: &Plan, key: &str) -> io::Result<Vec<u8>> {
    let expected = plan
        .game
        .get(key)
        .ok_or_else(|| invalid("Missing game table."))?;
    let data = fs::read(checked(dir, &format!("game/{key}"))?)?;
    if digest(&data) != *expected {
        return Err(invalid(format!("The local copy of {key} changed.")));
    }
    Ok(data)
}

pub fn install(root: &Path, plan: &Plan, host: &[u8]) -> io::Result<()> {
    let root = &root.canonicalize()?;
    let guard = crate::own::transaction::begin(root)?;
    // A disabled original can return after a completed Undo. Restore
    // it before rechecking the proposed selection under the same lock.
    let mut notices = vec![];
    if !crate::own::transaction::read_away(root, "dlls", false, &mut notices)?.is_empty()
        && !record::path(root, "dlls")?.exists()
    {
        let inventory = Inventory::read(root, plan.port, true)?;
        if inventory.hosts.is_empty() {
            let mut notes = remove_locked(root, guard.try_clone()?)?;
            let mut restored = vec![];
            for off in inventory.off {
                if !root.join(&off).try_exists()? {
                    restored.push(off.strip_suffix(OFF).unwrap().to_owned());
                }
            }
            if !restored.is_empty() {
                notes.extend(crate::own::saved_files(root));
                return Err(invalid(format!(
                    "Restored {}. Check your DLL choices again and reinstall the merge. {}",
                    restored.join(", "), notes.join(" ")
                )));
            }
        }
    }
    if plan.missing_game {
        return Err(invalid("Choose the game's RomFS with --romfs so Fateloom can compare and combine the table edits."));
    }
    if host.is_empty() || plan.dlls.is_empty() {
        return Err(invalid(
            "There are no DLLs to merge or the host is missing.",
        ));
    }
    if &inspect_with(
        root,
        plan.port,
        plan.choices.clone(),
        plan.runtime.as_deref(),
        (!plan.game_roots.is_empty()).then_some(&Dump {
            roots: plan.game_roots.clone(),
            older: None,
        }),
    )? != plan
    {
        return Err(invalid("The mods changed. Check them again."));
    }
    // A pre-existing twin cannot be distinguished from a moved original
    // after a stop. Refuse before writing the receipt or renaming anything.
    for off in Inventory::read(root, plan.port, true)?.off {
        let name = off.strip_suffix(OFF).unwrap();
        if plan
            .files
            .iter()
            .any(|(p, h)| basename(p) == basename(name) && same(root, &off, h))
        {
            return Err(invalid(format!("A switched-off copy already exists at {off}. Move it somewhere safe before merging DLLs.")));
        }
    }
    if !notices.is_empty() {
        // The rechecked plan names the free destination before installation.
        crate::own::transaction::read_away(root, "dlls", true, &mut vec![])?;
    }
    let mut tx = crate::own::transaction::Transaction::locked(root, "dlls", guard)?;
    let stage = tx.stage(FOLDER)?;
    let text = plan.record(&digest(host));
    Plan::parse(&text)?;
    let backup = record::path(root, "dlls")?;
    tx.publish_record(&backup, &text)?;
    let result = (|| {
        let write = |p: PathBuf, bytes: &[u8]| crate::own::staging::put(&stage, &p, bytes);
        write(stage.join(MARK), text.as_bytes())?;
        write(stage.join("exefs").join(HOST), host)?;
        for (path, hash) in &plan.files {
            let bytes = fs::read(checked(root, path)?)?;
            if digest(&bytes) != *hash {
                return Err(invalid(format!("{path} changed. Check it again.")));
            }
            write(child_path(&stage, path), &bytes)?;
        }
        for (key, path) in &plan.originals {
            let bytes = fs::read(path)?;
            if digest(&bytes) != plan.game[key] {
                return Err(invalid(format!(
                    "{key} changed. Check the game files again."
                )));
            }
            write(stage.join("game").join(key), &bytes)?;
        }
        // Publish first. During either sequence of moves each file is
        // either loaded by the port or eligible for hosting, never both.
        move_new(&stage, &root.join(FOLDER))?;
        for path in &plan.dlls {
            move_new(&checked(root, path)?, &root.join(format!("{path}{OFF}"))).map_err(|e| {
                invalid(format!(
                    "Could not switch off {path} ({e}). Close the game and check the path length."
                ))
            })?;
        }
        let actual = verify(&root.join(FOLDER))?;
        if actual.dlls != plan.dlls {
            return Err(invalid(format!(
                "The mods changed while installing. {}",
                actual.notes.join(" ")
            )));
        }
        Ok(())
    })();
    if let Err(e) = result {
        return match remove_locked(root, tx.guard()?) {
            Ok(_) => Err(e),
            Err(why) => Err(invalid(format!("{e} Undo needs attention. {why}"))),
        };
    }
    Ok(())
}

// Keep even a non-UTF-8 outer record comparable during repair or Undo.
// A damaged record never supplies ownership evidence.
fn outer_record(path: &Path) -> io::Result<Vec<u8>> {
    plain(path)?;
    retry(|| fs::read(path))
}
fn read_record(path: &Path) -> io::Result<String> {
    plain(path)?;
    fs::read_to_string(path)
}
fn same(root: &Path, name: &str, hash: &str) -> bool {
    checked(root, name)
        .and_then(fs::read)
        .is_ok_and(|b| digest(&b) == hash)
}
// A swap can strand disabled files from *both* installs. Keep the older
// verified rosters for Undo even if a start repairs the outer record first.
// Inner markers always remain a single checked roster.
const ALSO: &str = "\n--- Also restore ---\n";
fn repair(root: &Path, text: &str) -> io::Result<bool> {
    let backup = record::path(root, "dlls")?;
    match outer_record(&backup) {
        Ok(bytes) => {
            let old = std::str::from_utf8(&bytes).unwrap_or_default();
            if old.split(ALSO).next() == Some(text) {
                return Ok(false);
            }
            let mut combined = text.to_owned();
            for previous in old
                .split(ALSO)
                .filter(|p| *p != text && Plan::parse(p).is_ok())
            {
                combined.push_str(ALSO);
                combined.push_str(previous);
            }
            let tmp = backup.with_extension(format!("new-{}", std::process::id()));
            record::publish(&tmp, &combined)?;
            let result = (|| {
                if outer_record(&backup)? != bytes {
                    return Err(invalid("The record changed during the check."));
                }
                fs::rename(&tmp, &backup)
            })();
            if result.is_err() {
                let _ = fs::remove_file(&tmp);
            }
            result?;
        }
        Err(e) if e.kind() == ErrorKind::NotFound => record::publish(&backup, text)?,
        Err(e) => return Err(e),
    }
    Ok(true)
}

pub fn verify(dir: &Path) -> io::Result<Plan> {
    check_installed(dir, true)
}

/// Folder status is read-only. The DLL loader may also repair its backup.
pub(crate) fn check_installed(dir: &Path, repair_backup: bool) -> io::Result<Plan> {
    plain(dir)?;
    let root = &dir
        .parent()
        .ok_or_else(|| invalid("Missing mods folder."))?
        .canonicalize()?;
    let dir = &root.join(
        dir.file_name()
            .ok_or_else(|| invalid("Choose the merged DLL folder."))?,
    );
    let text = read_record(&dir.join(MARK)).map_err(|e| {
        invalid(format!(
            "Could not read the merged DLL folder's record ({e}). Undo and merge again."
        ))
    })?;
    let (mut plan, host) = Plan::parse(&text)?;
    if !same(dir, &format!("exefs/{HOST}"), host) {
        return Err(invalid(
            "The host or its choices changed. Undo the merge and make it again.",
        ));
    }
    let inv = Inventory::read(root, plan.port, false)?;
    if inv
        .hosts
        .iter()
        .filter(|p| {
            p.strip_prefix(root)
                .is_ok_and(|r| !is_off(&r.to_string_lossy().replace('\\', "/")))
                && enabled(p, plan.port)
                && p.join("exefs").join(HOST).is_file()
        })
        .count()
        > 1
    {
        return Err(invalid(
            "There is more than one active merged DLL folder. Use Undo before playing.",
        ));
    }
    let conflicts = inv.conflicts();
    plan.notes = inv.notes;
    plan.keep_frame_order(0);
    plan.keep_frame_order(0x7100000000);
    if repair_backup { match repair(root,&text) {
        Ok(false)=>(),
        Ok(true)=>plan.notes.push("The recovery record beside the mods folder was missing or different. Fateloom wrote it again.".into()),
        Err(e)=>plan.notes.push(format!("Could not update the recovery record beside the mods folder ({e}). Keep the merged DLL folder until Undo.")),
    } }
    let mut active = BTreeSet::new();
    for path in inv.active {
        let rel = folder(&path);
        if is_off(rel) || !enabled(&root.join(rel), plan.port) {
            continue;
        }
        if let Ok(bytes) = checked(root, &path).and_then(fs::read) {
            active.insert(digest(&bytes));
        }
        plan.native.push(path);
    }
    let mut originals = BTreeMap::<String, Vec<&String>>::new();
    for path in &inv.off {
        let current = path.strip_suffix(OFF).unwrap();
        if is_off(folder(current)) || !enabled(&root.join(folder(current)), plan.port) {
            continue;
        }
        if let Ok(bytes) = checked(root, path).and_then(fs::read) {
            originals.entry(digest(&bytes)).or_default().push(path);
        }
    }
    for (name, hash) in &plan.files {
        let matches: Vec<_> = originals
            .get(hash)
            .into_iter()
            .flatten()
            .filter(|p| basename(p.strip_suffix(OFF).unwrap()) == basename(name))
            .copied()
            .collect();
        let skip = |why: &str| {
            format!("{name} was left out because {why}. Check this mod and merge again.")
        };
        if active.contains(hash) {
            plan.notes.push(skip("the PC port already has a copy"));
            continue;
        }
        let [item] = matches.as_slice() else {
            plan.notes
                .push(skip("the original is missing, changed or repeated"));
            continue;
        };
        let current = item.strip_suffix(OFF).unwrap();
        let rel = folder(current);
        let base = root.join(rel);
        if let Some(reason) = conflicts.get(rel) {
            plan.notes.push(skip(reason));
            continue;
        }
        let why = if is_off(rel) || title(rel) || !enabled(&base, plan.port) {
            Some("it is switched off or in a title folder")
        } else if root.join(current).exists()
            || basename(current) != basename(name)
            || plan.native.iter().any(|n| basename(n) == basename(name))
        {
            Some("the DLL was updated or another copy is active")
        } else if !same(dir, &format!("dlls/{name}"), hash) {
            Some("the private copy is missing or changed")
        } else if plan.port == Kind::EmblemWeave && needs_loader(&base) {
            Some("its EmblemWeave requirements changed")
        } else {
            None
        };
        if let Some(why) = why {
            plan.notes.push(skip(why));
            continue;
        }
        plan.sources.insert(name.clone(), current.to_owned());
        plan.dlls.push(name.clone());
    }
    order(&mut plan.dlls, &plan.sources);
    order(&mut plan.native, &plan.sources);
    for native in &plan.native {
        for hosted in &plan.dlls {
            if companions(&basename(native)).contains(&basename(hosted).as_str()) {
                plan.notes.push(format!(
                    "{native} may need {hosted} in its original folder. Undo and merge again."
                ));
            }
        }
    }
    if !plan.native.is_empty() {
        plan.notes.push(mixed_order(
            &dir.file_name().unwrap().to_string_lossy(),
            &plan,
        ));
    }
    Ok(plan)
}

fn free(root: &Path, prefix: &str) -> io::Result<PathBuf> {
    for n in 0..10000 {
        let p = if n == 0 {
            root.join(prefix)
        } else {
            root.join(format!("{prefix}.{n}"))
        };
        match fs::symlink_metadata(&p) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(p),
            Err(e) => return Err(e),
            Ok(_) => (),
        }
    }
    Err(invalid(format!("No free name for {prefix}.")))
}
// A launcher or file scanner can hold a just-closed DLL briefly.
pub(crate) fn retry<T>(mut op: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    for delay in [20, 40, 80, 160, 320] {
        match op() {
            Err(e) if matches!(e.raw_os_error(), Some(5 | 32 | 33)) => {
                std::thread::sleep(std::time::Duration::from_millis(delay))
            }
            other => return other,
        }
    }
    op()
}
fn drop_empty(dir: &Path) {
    if plain(dir).is_ok_and(|m| m.is_dir()) {
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            drop_empty(&e.path());
        }
        let _ = fs::remove_dir(dir);
    }
}
fn cleanup(
    root: &Path,
    dir: &Path,
    plan: &Plan,
    host: &str,
    notes: &mut Vec<String>,
) -> io::Result<()> {
    // Keep unknown contents, including any settings a mod created beside
    // its module. Never recursively delete a generated directory.
    let archive = free(root, "_Fateloom saved files")?;
    retry(|| move_new(dir, &archive))?;
    let mut owned = vec![(format!("exefs/{HOST}"), host)];
    owned.extend(
        plan.files
            .iter()
            .map(|(n, h)| (format!("dlls/{n}"), h.as_str())),
    );
    owned.extend(
        plan.game
            .iter()
            .map(|(n, h)| (format!("game/{n}"), h.as_str())),
    );
    for (name, hash) in owned {
        if !same(&archive, &name, hash) {
            continue;
        }
        let p = archive.join(name);
        retry(|| fs::remove_file(&p))?;
        for parent in p.ancestors().skip(1).take_while(|p| *p != archive) {
            if fs::remove_dir(parent).is_err() {
                break;
            }
        }
    }
    for name in children(&archive)? {
        let from = archive.join(&name);
        if name.starts_with("run-")
            && name.ends_with(".log")
            && plain(&from).is_ok_and(|m| m.is_file())
        {
            move_new(&from, &free(root, &format!("Fateloom-{name}"))?)?;
        }
    }
    if let Ok(text) = read_record(&archive.join(MARK)) {
        if Plan::parse(&text).is_ok() {
            retry(|| fs::remove_file(archive.join(MARK)))?;
        } else {
            move_new(&archive.join(MARK), &free(&archive, "damaged-record.txt")?)?;
        }
    }
    drop_empty(&archive);
    if archive.exists() {
        notes.push(format!("Kept extra files from {} at {}.", dir.display(), archive.display()))
    }
    Ok(())
}

/// Restore every independently verifiable source, even when others are
/// missing. Never overwrite an update, follow a junction or trust a suffix.
pub fn remove(root: &Path) -> io::Result<Vec<String>> {
    let root = &root.canonicalize()?;
    let _lock = crate::own::transaction::begin(root)?;
    let mut notes = vec![];
    crate::own::staging::clean_staging(root, &mut notes)?;
    notes.extend(remove_locked(root, _lock.try_clone()?)?);
    notes.extend(crate::own::saved_files(root));
    Ok(notes)
}

fn remove_locked(root: &Path, guard: fs::File) -> io::Result<Vec<String>> {
    let inv = Inventory::read(root, Kind::FefwRecomp, true)?;
    let backup = record::path(root, "dlls")?;
    let mut notes = inv.notes;
    let mut errors = vec![];
    let outer = outer_record(&backup).ok();
    let recovery: Vec<_> = outer
        .iter()
        .filter_map(|b| std::str::from_utf8(b).ok())
        .flat_map(|t| t.split(ALSO))
        .filter_map(|t| Plan::parse(t).ok())
        .collect();
    let mut hosts = vec![];
    for dir in inv.hosts {
        let mark = read_record(&dir.join(MARK)).ok();
        if dir == root.join(STAGE) && mark.as_ref().is_none_or(|s| Plan::parse(s).is_err()) {
            // Pre-journal versions could die after writing the marker
            // but before renaming its temporary file. Require the exact
            // bytes of a valid outside record before discarding one.
            let mut removed = false;
            for name in children(&dir)? {
                if !recovery.is_empty()
                    && name
                        .strip_prefix(&format!("{MARK}.writing-"))
                        .is_some_and(|p| p.parse::<u32>().is_ok())
                {
                    let tmp = dir.join(&name);
                    if outer_record(&tmp).is_ok_and(|b| Some(&b) == outer.as_ref()) {
                        fs::remove_file(&tmp)?;
                        removed = true;
                    }
                }
            }
            if removed && children(&dir)?.is_empty() {
                fs::remove_dir(&dir)?;
            } else {
                notes.push(format!("Left {} alone. It has no verified DLL record. Move it somewhere safe before installing.", dir.display()));
            }
            continue;
        }
        let matches = |h: &str| same(&dir, &format!("exefs/{HOST}"), h);
        let inner = mark.as_deref().and_then(|s| Plan::parse(s).ok());
        let chosen = inner
            .as_ref()
            .filter(|(_, h)| matches(h))
            .or_else(|| recovery.iter().find(|(_, h)| matches(h)))
            // A stopped install can have a marker but no binary yet.
            .or_else(|| {
                inner.as_ref().filter(|_| {
                    dir == root.join(STAGE)
                        || recovery
                            .iter()
                            .any(|(p, _)| Some(p) == inner.as_ref().map(|i| &i.0))
                })
            });
        let Some((plan, host)) = chosen else {
            errors.push(format!(
                "{} has a damaged or different DLL record. If some of your DLLs still end in .fateloom-off, remove that ending. Then move this folder out of the mods folder.",
                dir.display()
            ));
            continue;
        };
        if let Ok(path) = checked(&dir, &format!("exefs/{HOST}")) {
            if retry(|| fs::OpenOptions::new().write(true).open(&path)).is_err() {
                return Err(invalid(format!(
                    "Close the game and check write access to {}, then undo again.",
                    path.display()
                )));
            }
        }
        hosts.push((dir, plan.clone(), host.to_string()));
    }
    let port = hosts
        .iter()
        .find(|(dir, _, _)| {
            dir.strip_prefix(root)
                .is_ok_and(|p| !is_off(&p.to_string_lossy().replace('\\', "/")))
        })
        .map(|(_, p, _)| p.port)
        .or_else(|| recovery.first().map(|(p, _)| p.port))
        .unwrap_or(Kind::FefwRecomp);
    let away = crate::own::transaction::read_away(root, "dlls", true, &mut notes)?;
    let files: BTreeSet<_> = hosts
        .iter()
        .flat_map(|(_, p, _)| p.files.iter())
        .chain(recovery.iter().flat_map(|(p, _)| p.files.iter()))
        .chain(away.iter().map(|(p, h)| (p, h)))
        .collect();
    const HELP: &str = "To use this mod again, remove .fateloom-off from the end of the file name.";
    if files.is_empty() {
        // A suffix without a receipt authorizes no work. Report it even
        // when this Undo only quarantined an unreadable away record.
        notes.extend(
            inv.off.iter().map(|n| {
                format!("{n} is still off. No matching recovery record was found. {HELP}")
            }),
        );
        if backup.exists() {
            errors.push(format!("Move the damaged record {} out of the way too.", record::shown(&backup)))
        }
        return if errors.is_empty() {
            Ok(notes)
        } else {
            notes.extend(errors);
            Err(invalid(notes.join("\n")))
        };
    }
    let expected = files
        .into_iter()
        .map(|(p, h)| (p.clone(), h.clone()))
        .collect();
    let mut disabled = BTreeMap::new();
    for off in &inv.off {
        let name = off.strip_suffix(OFF).unwrap();
        let data = checked(root, off).and_then(fs::read).map_err(|e| {
            invalid(format!(
                "Check {off} and close the game before trying again. {e}"
            ))
        })?;
        disabled.insert(name.to_owned(), digest(&data));
    }
    let matches = record::originals(&expected, &disabled, |p, h| {
        // Only consider previously restored, renamed originals once
        // there is no matching disabled file left to account for.
        same(root, p, h)
            || !disabled
                .iter()
                .any(|(n, hash)| basename(n) == basename(p) && hash == h)
                && inv
                    .active
                    .iter()
                    .filter(|n| {
                        if basename(n) != basename(p) {
                            return false;
                        }
                        if same(root, n, h) && !expected.iter().any(|(other, _)| other == *n) {
                            return true;
                        }
                        let prefix = format!("{}{OFF}.old", basename(n));
                        let dir = format!("{}/exefs", folder(n));
                        children(&root.join(&dir)).is_ok_and(|items| {
                            items.iter().any(|item| {
                                item.to_ascii_lowercase().starts_with(&prefix)
                                    && same(root, &format!("{dir}/{item}"), h)
                            })
                        })
                    })
                    .count()
                    == 1
    });
    let mut restored = Vec::new();
    let mut absent = BTreeSet::new();
    let mut tx = crate::own::transaction::Transaction::locked(root, "dlls-away", guard)?;
    let mut archived = false;
    for ((name, h), item) in &matches {
        let current = match item {
            Ok(record::Original::Off(p)) => p.as_str(),
            Ok(record::Original::Active) => continue,
            Ok(record::Original::Away) => {
                let entry = (name.clone(), h.clone());
                if !away.contains(&entry) {
                    notes.push(record::absent_notice(name));
                }
                absent.insert(entry);
                continue;
            }
            Err(e) => {
                errors.push(e.clone());
                continue;
            }
        };
        disabled.remove(current);
        let off = format!("{current}{OFF}");
        let result = (|| -> io::Result<()> {
            let path = checked(root, &off)?;
            if digest(&fs::read(&path)?) != *h {
                return Err(invalid("its contents do not match the record"));
            }
            let on = root.join(current);
            if on.try_exists()? {
                tx.archive(&path, h)?;
                archived = true;
                notes.push(format!("Kept the update in {current}."));
            } else {
                retry(|| move_new(&path, &on))?;
                if !is_off(folder(current)) && enabled(&root.join(folder(current)), port) {
                    for p in inv
                        .active
                        .iter()
                        .map(String::as_str)
                        .chain(restored.iter().copied())
                    {
                        if !is_off(folder(p))
                            && enabled(&root.join(folder(p)), port)
                            && (basename(p) == basename(current) || same(root, p, h))
                        {
                            notes.push(format!("{current} and {p} are both active. Keep one copy to avoid running the mod twice."));
                        }
                    }
                    restored.push(current);
                }
            }
            Ok(())
        })();
        if let Err(e) = result {
            errors.push(format!(
                "{off} is still off ({e}). Check this file and undo again."
            ))
        }
    }
    for name in disabled.keys() {
        notes.push(format!(
            "Left the unverified file {name}{OFF} switched off. {HELP}"
        ));
    }
    if !errors.is_empty() {
        notes.extend(errors);
        notes.push("DLL Undo is incomplete. Keep the recovery record and run Undo again after restoring the listed files.".into());
        return Err(invalid(notes.join("\n")));
    }
    if archived || absent != away {
        tx.commit(crate::own::transaction::encode_away(&absent))?;
    }
    for (dir, plan, host) in hosts {
        if recovery.iter().any(|(p, h)| p == &plan && h == &host) {
            cleanup(root, &dir, &plan, &host, &mut notes)?;
        } else {
            // A downloaded DLL merge can contain a perfectly consistent
            // record. Keep it intact outside the loader's search path.
            let saved = free(root.parent().unwrap(), "Fateloom saved DLL folder")?;
            retry(|| move_new(&dir, &saved))?;
            notes.push(format!("Kept {} at {}. Check it before deleting it.", dir.display(), saved.display()));
        }
    }
    if backup.try_exists()? {
        if Some(outer_record(&backup)?) != outer {
            return Err(invalid(format!(
                "The originals were restored. Check the different recovery record at {}.",
                backup.display()
            )));
        }
        if recovery.is_empty() {
            let damaged = free(root, "Fateloom damaged DLL record.txt")?;
            move_new(&backup, &damaged)?;
            notes.push(format!(
                "Kept the unreadable record at {}.",
                damaged.display()
            ));
        } else {
            retry(|| fs::remove_file(&backup))?
        }
    }
    Ok(notes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Test(PathBuf);
    impl Test {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let root = std::env::temp_dir().join(format!(
                "dllmerge-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&root).unwrap();
            for name in ["A", "B", "C"] {
                let ex = root.join(name).join("exefs");
                fs::create_dir_all(&ex).unwrap();
                fs::write(ex.join(format!("{name}.dll")), fixture(name)).unwrap();
                fs::write(ex.join("a.sites"), "original").unwrap();
            }
            Self(root)
        }
        fn install(&self, k: Kind) -> Plan {
            let p = inspect(&self.0, k, Choices::default()).unwrap();
            assert_eq!(p.dlls.len(), 3, "{:?}", p.notes);
            install(&self.0, &p, b"host").unwrap();
            p
        }
    }
    impl Drop for Test {
        fn drop(&mut self) {
            let _ = fs::remove_file(record::path(&self.0, "dlls").unwrap());
            fs::remove_dir_all(&self.0).unwrap();
        }
    }
    // Inert PE32+ data with one export and an incidental settings string.
    fn fixture(tag: &str) -> Vec<u8> {
        let mut b = vec![0u8; 1024];
        b[..2].copy_from_slice(b"MZ");
        b[60] = 64;
        b[64..68].copy_from_slice(b"PE\0\0");
        for (offset, value) in [
            (68, 0x8664u16),
            (70, 1),
            (84, 240),
            (86, 0x2022),
            (88, 0x20b),
        ] {
            b[offset..offset + 2].copy_from_slice(&value.to_le_bytes())
        }
        for (offset, value) in [
            (196, 16u32),
            (200, 0x1000),
            (204, 100),
            (336, 512),
            (340, 0x1000),
            (344, 512),
            (348, 512),
            (532, 1),
            (536, 1),
            (540, 0x1030),
            (544, 0x1034),
            (548, 0x1038),
            (560, 0x1100),
            (564, 0x1040),
        ] {
            b[offset..offset + 4].copy_from_slice(&value.to_le_bytes())
        }
        b[576..586].copy_from_slice(b"nxmod_init");
        b.extend(b"EmblemWeave.ini\0fefw_rt.dll\0");
        b.extend(tag.as_bytes());
        b
    }
    #[test]
    fn switched_parts_and_dependencies_are_local() {
        let t = Test::new();
        let r = &t.0;
        fs::write(
            r.join("A/mod.ini"),
            "\u{feff}exefs=on\n E X e F s = ' o F f ' ; later\nexefs",
        )
        .unwrap();
        fs::write(r.join("B/exefs/cache.ini"), "").unwrap();
        fs::write(
            r.join("B/emblemweave.json"),
            r#"{"title":"test","dependencies":[]}"#,
        )
        .unwrap();
        fs::write(r.join("C/emblemweave.json"), r#"{"dependencies":["foo"]}"#).unwrap();
        fs::create_dir_all(r.join("other/exefs")).unwrap();
        fs::write(r.join("other/exefs/custom.ips"), "").unwrap();
        for (k, n) in [
            (Kind::ObeliskChamber, 2),
            (Kind::FefwRecomp, 3),
            (Kind::EmblemWeave, 2),
        ] {
            let plan = inspect(r, k, Choices::default()).unwrap();
            assert_eq!(plan.dlls.len(), n, "{:?}", plan.notes);
        }
        fs::write(r.join("B/exefs/f8_compat.dll"), fixture("D")).unwrap();
        fs::write(r.join("C/exefs/NativeAppearance.dll"), fixture("E")).unwrap();
        let p = inspect(r, Kind::FefwRecomp, Choices::default()).unwrap();
        assert_eq!(p.dlls, ["A/exefs/A.dll"]);
        assert!(p.notes.iter().any(|s| s.contains("Load order")));
        assert!(inspect(r, Kind::YuzuFamily, Choices::default()).is_err());
    }
    #[test]
    fn downloaded_dll_merge_without_an_outside_record_is_kept() {
        let t = Test::new();
        let root = &t.0;
        t.install(Kind::FefwRecomp);
        fs::remove_file(record::path(root, "dlls").unwrap()).unwrap();
        let old = root.join("Great Compilation");
        fs::rename(root.join(FOLDER), &old).unwrap();
        let before = crate::own::transaction::tree(&old).unwrap();
        let notes = remove(root).unwrap().join(" ");
        assert!(notes.contains("Great Compilation"));
        let path = notes.split_once(" at ").unwrap().1.split_once(". Check").unwrap().0;
        assert_eq!(crate::own::transaction::tree(Path::new(path)).unwrap(), before);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn odd_mod_name_is_reported_once_during_dll_selection() {
        let t = Test::new();
        let root = t.0.canonicalize().unwrap();
        fs::create_dir(root.join("Odd. ")).unwrap();
        let p = t.install(Kind::FefwRecomp);
        assert_eq!(p.notes.iter().filter(|s| s.contains("Odd. ")).count(), 1);
        remove(&root).unwrap();
        fs::remove_dir(root.join("Odd. ")).unwrap();
    }
    #[test]
    fn reordered_updated_and_deleted() {
        for k in [Kind::ObeliskChamber, Kind::FefwRecomp, Kind::EmblemWeave] {
            let t = Test::new();
            let r = &t.0;
            let p = t.install(k);
            let dir = r.join("103-host");
            fs::rename(r.join(FOLDER), &dir).unwrap();
            fs::rename(r.join("C"), r.join("01-C")).unwrap();
            fs::write(r.join("B/exefs/new.cache"), "").unwrap();
            fs::write(r.join("B/exefs/a.sites"), "changed").unwrap();
            assert_eq!(verify(&dir).unwrap().dlls[0], p.dlls[2]);
            assert_eq!(children(&dir.join("exefs")).unwrap(), [HOST]);
            assert_eq!(
                fs::read(child_path(&dir, &p.dlls[0])).unwrap(),
                fixture("A")
            );
            fs::write(r.join(&p.dlls[0]), "update").unwrap();
            fs::remove_dir_all(r.join("B")).unwrap();
            assert_eq!(verify(&dir).unwrap().dlls, [p.dlls[2].clone()]);
            fs::remove_dir_all(dir).unwrap();
            let notes = remove(r).unwrap().join(" ");
            assert!(
                notes.contains("B/exefs") && notes.contains("earlier-"),
                "{notes}"
            );
            assert!(!record::path(r, "dlls").unwrap().exists());
            assert!(remove(r).unwrap().iter().all(|m| !m.contains("B/exefs")));
            fs::create_dir_all(r.join("B/exefs")).unwrap();
            fs::write(r.join("B/exefs/B.dll.fateloom-off"), fixture("B")).unwrap();
            remove(r).unwrap();
            assert_eq!(fs::read(r.join("01-C/exefs/C.dll")).unwrap(), fixture("C"));
            assert_eq!(fs::read(r.join(&p.dlls[0])).unwrap(), b"update");
            assert_eq!(inspect(r, k, Choices::default()).unwrap().dlls.len(), 2);
        }
    }
    #[test]
    fn updates_and_switches_only_skip_the_affected_mod() {
        let t = Test::new();
        let r = &t.0;
        let p = t.install(Kind::ObeliskChamber);
        let d = r.join(FOLDER);
        fs::write(r.join("B/mod.ini"), "exefs=off").unwrap();
        fs::create_dir_all(r.join("extra/exefs")).unwrap();
        fs::write(r.join("extra/exefs/update.dll"), fixture("A")).unwrap();
        assert_eq!(verify(&d).unwrap().dlls, ["C/exefs/C.dll"]);
        fs::write(child_path(&d, &p.dlls[2]), "changed").unwrap();
        assert!(verify(&d).unwrap().dlls.is_empty());
        fs::write(d.join("run-1.log"), "new").unwrap();
        fs::write(r.join("Fateloom-run-1.log"), "old").unwrap();
        fs::write(d.join("mod.ini"), "exefs=off").unwrap();
        remove(r).unwrap();
        assert_eq!(fs::read(r.join("Fateloom-run-1.log.1")).unwrap(), b"new");
        assert_eq!(fs::read(r.join("Fateloom-run-1.log")).unwrap(), b"old");
        assert!(r.join("_Fateloom saved files/mod.ini").exists());
    }
    #[test]
    fn partial_moves_and_copies() {
        for n in 0..=3 {
            let t = Test::new();
            let r = &t.0;
            let p = t.install(Kind::FefwRecomp);
            for path in p.dlls.iter().take(n) {
                fs::rename(r.join(format!("{path}{OFF}")), r.join(path)).unwrap()
            }
            assert_eq!(verify(&r.join(FOLDER)).unwrap().dlls.len(), 3 - n);
            fs::create_dir_all(r.join("copy/exefs")).unwrap();
            for name in [MARK, &format!("exefs/{HOST}")] {
                fs::copy(r.join(FOLDER).join(name), r.join("copy").join(name)).unwrap();
            }
            assert!(verify(&r.join(FOLDER)).is_err());
            remove(r).unwrap();
            assert!(!r.join("copy").exists());
            assert_eq!(inspect(r, Kind::FefwRecomp, Choices::default()).unwrap(), p);
        }
    }
    #[test]
    fn stores_only_needed_originals_and_detects_tampering() {
        let t = Test::new();
        let r = &t.0;
        let tables = r.join("Merged");
        let game = r.join("_game");
        fs::create_dir_all(tables.join("romfs/GameData")).unwrap();
        fs::write(tables.join(crate::folder::MARKER), "test").unwrap();
        fs::write(tables.join("romfs/GameData/Test.bin"), "merged").unwrap();
        fs::create_dir_all(game.join("GameData")).unwrap();
        fs::write(game.join("GameData/Test.bin"), "game").unwrap();
        fs::write(game.join("GameData/Test_P2.bin"), "part").unwrap();
        fs::write(game.join("GameData/Other_P2.bin"), "other").unwrap();
        let p = inspect_with(
            r,
            Kind::FefwRecomp,
            Choices::default(),
            None,
            Some(&Dump::one(&game)),
        )
        .unwrap();
        install(r, &p, b"host").unwrap();
        let dir = r.join(FOLDER);
        let check = verify(&dir).unwrap();
        assert_eq!(check.overlays["gamedata/test.bin"], digest(b"merged"));
        assert_eq!(
            game_copy(&dir, &check, "gamedata/test_p2.bin").unwrap(),
            b"part"
        );
        assert!(!check.game.contains_key("gamedata/other_p2.bin"));
        assert_eq!(
            game_copy(&dir, &check, "gamedata/test.bin").unwrap(),
            b"game"
        );
        fs::write(dir.join("game/gamedata/test.bin"), "changed").unwrap();
        assert!(game_copy(&dir, &check, "gamedata/test.bin").is_err());
        fs::write(dir.join(MARK), "cut").unwrap();
        assert!(verify(&dir).is_err());
        remove(r).unwrap();
        assert!(r.join(&p.dlls[0]).exists());
    }
    #[test]
    fn damaged_source_does_not_strand_other_files() {
        let t = Test::new();
        let r = &t.0;
        let p = t.install(Kind::FefwRecomp);
        let off = r.join("A/exefs/A.dll.fateloom-off");
        fs::write(&off, "junk").unwrap();
        assert!(remove(r).unwrap_err().to_string().contains("A.dll"));
        assert!(off.exists() && r.join(&p.dlls[1]).exists() && r.join(&p.dlls[2]).exists());
        fs::write(&off, fixture("A")).unwrap();
        remove(r).unwrap();
        fs::create_dir(r.join(STAGE)).unwrap();
        remove(r).unwrap();
        assert!(r.join(STAGE).exists());
        assert!(checked(r, "../a").is_err());
    }

    #[test]
    fn brief_locks_are_retried_but_other_failures_are_immediate() {
        let mut calls = 0;
        retry(|| {
            calls += 1;
            if calls < 3 {
                Err(Error::from_raw_os_error(32))
            } else {
                Ok(())
            }
        })
        .unwrap();
        assert_eq!(calls, 3);
        assert!(retry(|| {
            calls += 1;
            Err::<(), _>(Error::from_raw_os_error(2))
        })
        .is_err());
        assert_eq!(calls, 4);
    }
    #[test]
    fn outer_record_is_optional_and_repaired() {
        for action in ["missing", "changed", "binary", "blocked"] {
            let t = Test::new();
            let root = &t.0;
            let p = t.install(Kind::FefwRecomp);
            let record = record::path(root, "dlls").unwrap();
            fs::remove_file(&record).unwrap();
            if action == "blocked" {
                fs::create_dir(&record).unwrap()
            }
            if action == "binary" {
                fs::write(&record, [255, 245]).unwrap()
            }
            if action == "changed" {
                fs::write(&record, "damaged").unwrap()
            }
            let actual = verify(&root.join(FOLDER)).unwrap();
            assert_eq!(actual.dlls, p.dlls);
            assert!(!actual.notes.is_empty());
            if action == "blocked" {
                fs::remove_dir(&record).unwrap()
            } else {
                assert_eq!(
                    read_record(&record).unwrap(),
                    read_record(&root.join(FOLDER).join(MARK)).unwrap()
                );
            }
            fs::write(root.join(FOLDER).join("exefs").join(HOST), "wrong").unwrap();
            assert!(verify(&root.join(FOLDER)).is_err());
        }
    }
    #[test]
    fn swapped_records_restore_both_sets_before_and_after_start() {
        for start in [false, true] {
            let t = Test::new();
            let other = Test::new();
            let root = &t.0;
            fs::rename(
                other.0.join("A/exefs/A.dll"),
                other.0.join("A/exefs/Old.dll"),
            )
            .unwrap();
            other.install(Kind::FefwRecomp);
            t.install(Kind::FefwRecomp);
            fs::copy(
                record::path(&other.0, "dlls").unwrap(),
                record::path(root, "dlls").unwrap(),
            )
            .unwrap();
            let old = "A/exefs/Old.dll.fateloom-off";
            fs::copy(other.0.join(old), root.join(old)).unwrap();
            if start {
                assert_eq!(verify(&root.join(FOLDER)).unwrap().dlls.len(), 3);
                verify(&root.join(FOLDER)).unwrap();
            }
            remove(root).unwrap();
            assert!(root.join("A/exefs/Old.dll").exists());
            assert!(root.join("A/exefs/A.dll").exists());
            fs::remove_file(root.join("A/exefs/Old.dll")).unwrap();
            t.install(Kind::FefwRecomp);
        }
    }
    #[test]
    fn inactive_copies_are_ignored() {
        for prefix in ["_", "-", "."] {
            let t = Test::new();
            let root = &t.0;
            let p = t.install(Kind::FefwRecomp);
            for rel in [
                format!("{FOLDER}/exefs/{HOST}"),
                format!("{FOLDER}/{MARK}"),
                format!("A/exefs/A.dll{OFF}"),
            ] {
                let to = root.join(format!("{prefix}backup")).join(&rel);
                fs::create_dir_all(to.parent().unwrap()).unwrap();
                fs::copy(root.join(rel), to).unwrap();
            }
            assert_eq!(verify(&root.join(FOLDER)).unwrap().dlls, p.dlls);
        }
    }
    #[test]
    fn undo_names_duplicates_and_tells_how_to_restore_lost_mods() {
        let t = Test::new();
        let root = &t.0;
        t.install(Kind::FefwRecomp);
        fs::create_dir_all(root.join("second/exefs")).unwrap();
        fs::write(root.join("second/exefs/A.dll"), fixture("A")).unwrap();
        fs::remove_file(root.join(format!("B/exefs/B.dll{OFF}"))).unwrap();
        let note = remove(root).unwrap().join(" ");
        assert!(note.contains("A/exefs") && note.contains("second/exefs"));
        assert!(note.contains("B.dll") && note.contains("Put the mod back"));
        assert!(!record::path(root, "dlls").unwrap().exists());
        assert!(!root.join(FOLDER).exists());
        assert_eq!(
            crate::own::transaction::absent(root, "dlls").unwrap().len(),
            1
        );
        inspect(root, Kind::FefwRecomp, Choices::default()).unwrap();
        fs::write(root.join(format!("B/exefs/B.dll{OFF}")), fixture("B")).unwrap();
        remove(root).unwrap();
        assert!(root.join("B/exefs/B.dll").is_file());
    }

    #[test]
    fn damaged_away_record_does_not_block_dll_undo_or_enable_a_file() {
        let t = Test::new();
        let root = &t.0;
        let off = root.join("B/exefs/B.dll.fateloom-off");
        fs::rename(root.join("B/exefs/B.dll"), &off).unwrap();
        let path = record::path(root, "dlls-away").unwrap();
        fs::write(&path, "{").unwrap();
        let notes = remove(root).unwrap().join(" ");
        assert!(notes.contains("dlls-away-damaged-1") && notes.contains("B.dll.fateloom-off"));
        assert_eq!(fs::read(off).unwrap(), fixture("B"));
        assert!(!path.exists());
        fs::remove_file(record::path(root, "dlls-away-damaged-1").unwrap()).unwrap();
    }

    #[test]
    fn dll_versions_share_one_path_and_damage_is_kept_separately() {
        let t = Test::new();
        let root = &t.0;
        let path = record::path(root, "dlls-away").unwrap();
        let dir = root.join("B");
        for tag in ["B", "new"] {
            fs::create_dir_all(dir.join("exefs")).unwrap();
            fs::write(dir.join("exefs/B.dll"), fixture(tag)).unwrap();
            t.install(Kind::FefwRecomp);
            fs::rename(&dir, root.with_extension(tag)).unwrap();
            remove(root).unwrap();
            if tag == "B" {
                let old = format!(r#"["Fateloom files 1",{{}},{{"B/exefs/B.dll":"{}"}}]"#,digest(&fixture(tag)));
                assert_eq!(fs::read_to_string(&path).unwrap(), old);
                fs::write(&path, old).unwrap();
            }
        }
        assert_eq!(crate::own::transaction::absent(root, "dlls").unwrap().len(), 2);
        let mut notes = vec![];
        assert_eq!(crate::own::still_off(root, &mut notes).unwrap().len(), 1); // both versions: one line
        assert!(notes.is_empty());
        for tag in ["new", "B"] {
            fs::rename(root.with_extension(tag), &dir).unwrap();
            remove(root).unwrap();
            assert_eq!(fs::read(dir.join("exefs/B.dll")).unwrap(), fixture(tag));
            fs::remove_dir_all(&dir).unwrap();
        }
        assert!(!path.exists());
        fs::write(&path, "bad").unwrap();
        // Reading the mods goes on, says so and leaves the record alone.
        assert!(crate::own::still_off(root, &mut notes).unwrap().is_empty());
        assert!(notes.join(" ").contains("dlls-away-damaged-1") && path.exists());
        let plan = inspect(root, Kind::FefwRecomp, Choices::default()).unwrap();
        assert!(plan.notes.join(" ").contains("dlls-away-damaged-1") && path.exists());
        install(root, &plan, b"host").unwrap();
        assert!(!path.exists());
        fs::write(&path, "broken").unwrap();
        assert!(remove(root).unwrap().join(" ").contains("dlls-away-damaged-2"));
        for (i, text) in [(1, "bad"), (2, "broken")] {
            let saved = record::path(root, &format!("dlls-away-damaged-{i}")).unwrap();
            assert_eq!(fs::read_to_string(&saved).unwrap(), text);
            fs::remove_file(saved).unwrap();
        }
    }

    #[test]
    fn returning_dll_is_restored_before_rechecking_the_selection() {
        let t = Test::new();
        let root = &t.0;
        t.install(Kind::FefwRecomp);
        let outside = root.with_extension("returned-mod");
        fs::rename(root.join("B"), &outside).unwrap();
        assert!(remove(root).unwrap().join(" ").contains("Put the mod back"));
        fs::rename(outside, root.join("02-B")).unwrap();
        let p = inspect(root, Kind::FefwRecomp, Choices::default()).unwrap();
        let advice = p.notes.join(" ");
        assert!(advice.contains("remembered") && !advice.contains("without a recovery record"));
        let note = install(root, &p, b"host").unwrap_err().to_string();
        assert!(note.contains("Restored 02-B/exefs/B.dll") && note.contains("reinstall"), "{note}");
        assert!(!note.contains("fateloom-work"), "{note}");
        assert_eq!(fs::read(root.join("02-B/exefs/B.dll")).unwrap(), fixture("B"));
        assert!(crate::own::transaction::absent(root, "dlls").unwrap().is_empty());
        t.install(Kind::FefwRecomp);
        remove(root).unwrap();
    }

    #[test]
    fn player_dll_twin_stays_off_before_and_after_install() {
        for before in [true, false] {
            let t = Test::new();
            let root = &t.0;
            let twin = root.join("Mine/exefs/A.dll.fateloom-off");
            fs::create_dir_all(twin.parent().unwrap()).unwrap();
            if before {
                fs::write(&twin, fixture("A")).unwrap();
            }
            let p = inspect(root, Kind::FefwRecomp, Choices::default()).unwrap();
            let outcome = install(root, &p, b"host");
            if before {
                assert!(outcome.unwrap_err().to_string().contains("Mine"));
                assert!(!record::path(root, "dlls").unwrap().exists());
            } else {
                outcome.unwrap();
                fs::write(&twin, fixture("A")).unwrap();
                remove(root).unwrap();
            }
            assert!(root.join("A/exefs/A.dll").exists());
            assert_eq!(fs::read(twin).unwrap(), fixture("A"));
        }
    }

    #[test]
    fn old_dll_temporary_file_requires_matching_outer_record() {
        let t = Test::new();
        let root = &t.0;
        let p = inspect(root, Kind::FefwRecomp, Choices::default()).unwrap();
        let text = p.record(&digest(b"host"));
        fs::write(record::path(root, "dlls").unwrap(), &text).unwrap();
        fs::create_dir(root.join(STAGE)).unwrap();
        fs::write(root.join(STAGE).join(format!("{MARK}.writing-12")), &text).unwrap();
        remove(root).unwrap();
        assert!(!root.join(STAGE).exists());
        assert!(!root.join("_Fateloom saved files").exists());
    }

    #[test]
    fn unmarked_pending_folder_belongs_to_player() {
        for installed in [true, false] {
            let t = Test::new();
            if installed {
                t.install(Kind::FefwRecomp);
            }
            let stage = t.0.join(STAGE);
            fs::create_dir(&stage).unwrap();
            fs::write(stage.join("mine"), b"keep").unwrap();
            assert!(remove(&t.0).unwrap().join(" ").contains(STAGE));
            assert_eq!(fs::read(stage.join("mine")).unwrap(), b"keep");
        }
    }
    #[test]
    fn conflicts_work_both_ways_even_for_data_mods() {
        let t = Test::new();
        let root = &t.0;
        fs::write(root.join("A/emblemweave.json"), r#"{"title":"First"}"#).unwrap();
        t.install(Kind::EmblemWeave);
        fs::create_dir_all(root.join("data/romfs")).unwrap();
        fs::write(
            root.join("data/plugin.json"),
            r#"{"conflicts":[" first ","b"]}"#,
        )
        .unwrap();
        assert_eq!(verify(&root.join(FOLDER)).unwrap().dlls, ["C/exefs/C.dll"]);
        remove(root).unwrap();
        assert_eq!(
            inspect(root, Kind::EmblemWeave, Choices::default())
                .unwrap()
                .dlls,
            ["C/exefs/C.dll"]
        );
        fs::rename(root.join("data"), root.join("-data")).unwrap();
        t.install(Kind::EmblemWeave);
        remove(root).unwrap();
        fs::create_dir_all(root.join("linux/lib")).unwrap();
        fs::write(root.join("linux/lib/test.so"), b"nxmod_init").unwrap();
        fs::write(root.join("linux/emblemweave.json"), r#"{"conflicts":"C"}"#).unwrap();
        assert_eq!(
            inspect(root, Kind::EmblemWeave, Choices::default())
                .unwrap()
                .dlls
                .len(),
            2
        );
    }
    #[test]
    fn late_companion_and_standalone_reason() {
        let t = Test::new();
        let root = &t.0;
        fs::rename(
            root.join("A/exefs/A.dll"),
            root.join("A/exefs/NativeAppearance.dll"),
        )
        .unwrap();
        t.install(Kind::FefwRecomp);
        fs::create_dir_all(root.join("late/exefs")).unwrap();
        fs::write(root.join("late/exefs/f8_compat.dll"), fixture("D")).unwrap();
        let v = verify(&root.join(FOLDER)).unwrap();
        assert!(v
            .notes
            .iter()
            .any(|m| m.contains("late/") && m.contains("A/exefs") && m.contains("Undo")));
        remove(root).unwrap();
        fs::remove_file(root.join("A/exefs/NativeAppearance.dll")).unwrap();
        let p = inspect(root, Kind::FefwRecomp, Choices::default()).unwrap();
        assert!(!p.notes.iter().any(|s| s.contains("a companion needs")));
    }
    #[cfg(windows)]
    #[test]
    fn linked_root_works_but_linked_mod_is_left_alone() {
        let t = Test::new();
        let other = Test::new();
        let link = other.0.join("junction");
        let sub = t.0.join("nested");
        for (from, to) in [(&link, &t.0), (&sub, &other.0)] {
            assert!(std::process::Command::new("cmd.exe")
                .args(["/C", "mklink", "/J"])
                .arg(from)
                .arg(to)
                .status()
                .unwrap()
                .success());
        }
        let p = inspect(&link, Kind::FefwRecomp, Choices::default()).unwrap();
        assert_eq!(p.dlls.len(), 3);
        install(&link, &p, b"host").unwrap();
        assert_eq!(verify(&link.join(FOLDER)).unwrap().dlls, p.dlls);
        remove(&link).unwrap();
        assert!(other.0.join("A/exefs/A.dll").exists());
        fs::remove_dir(sub).unwrap();
        fs::remove_dir(link).unwrap();
    }

    #[test]
    fn effective_originals_and_new_tables() {
        let t = Test::new();
        let r = &t.0;
        for dir in ["_patch", "_base", "Merged/romfs"] {
            fs::create_dir_all(r.join(dir).join("GameData")).unwrap();
        }
        fs::write(r.join("Merged").join(crate::folder::MARKER), "test").unwrap();
        for name in ["First", "Second", "New"] {
            fs::write(
                r.join(format!("Merged/romfs/GameData/{name}.bin")),
                "overlay",
            )
            .unwrap();
            if name != "New" {
                fs::write(r.join(format!("_base/GameData/{name}.bin")), "base").unwrap()
            }
        }
        fs::write(r.join("_patch/GameData/First.bin"), "update").unwrap();
        let dump = Dump::new(&r.join("_base"), Some(&r.join("_patch")));
        let plan =
            inspect_with(r, Kind::FefwRecomp, Choices::default(), None, Some(&dump)).unwrap();
        assert_eq!(plan.game.len(), 2);
        assert_eq!(plan.game["gamedata/first.bin"], digest(b"update"));
        assert_eq!(plan.game["gamedata/second.bin"], digest(b"base"));
        assert!(plan.notes.iter().any(|s| s.contains("New.bin")));
        install(r, &plan, b"host").unwrap();
        assert_eq!(verify(&r.join(FOLDER)).unwrap().overlays.len(), 3);
    }
    #[test]
    fn a_reviewed_dll_recognizes_its_table_by_its_own_check() {
        let (table, key) = (b"player table example", "gamedata/skill.bin");
        let mut pe = fixture("A");
        pe[364..368].copy_from_slice(&0x40000040u32.to_le_bytes());
        assert!(!made_for(CARRY, &pe, key, table));
        let own = digest(table).into_bytes();
        pe[700..700 + own.len()].copy_from_slice(&own);
        assert!(made_for(CARRY, &pe, key, table));
        assert!(!made_for(CARRY, &pe, key, b"another table of this game"));
        assert!(!made_for(CARRY, &pe, "gamedata/job.bin", table));
        assert!(!made_for("another build", &pe, key, table));
        // This one compares the size alone.
        let looks = "gamedata/assettable.bin";
        let long = vec![7; 0x36a5b3];
        assert!(!made_for(APPEARANCE, &pe, looks, &long));
        pe[800..804].copy_from_slice(&0x36a5b3u32.to_le_bytes());
        assert!(made_for(APPEARANCE, &pe, looks, &long));

        // The record keeps it, and a table changed since is not accepted.
        let name = "Mod/exefs/a.dll".to_string();
        let mut plan = Plan::default();
        plan.files.insert(name.clone(), CARRY.into());
        plan.game.insert(key.into(), digest(table));
        plan.accepted.insert((name.clone(), key.into()));
        let text = plan.record("host");
        let (read, _) = Plan::parse(&text).unwrap();
        assert!(read.exact(&name, key) && read.accepts(&name, key, table));
        assert!(!read.accepts(&name, key, b"edited"));
        let other = text.replace("accepts\tMod/exefs/a.dll\tgamedata/skill", "accepts\tMod/exefs/a.dll\tgamedata/job");
        assert!(Plan::parse(&other).is_err());
    }
    #[test]
    fn signatures_need_the_full_digest_or_size_and_fnv() {
        let data = b"player table example";
        let mut signatures = Signatures::default();
        signatures.add("Example", data);
        for (index, pat) in [
            sha256(data).to_vec(),
            digest(data).into_bytes(),
            digest(data).to_uppercase().into_bytes(),
            fnv(data).to_le_bytes().to_vec(),
        ]
        .into_iter()
        .enumerate()
        {
            let mut pe = fixture("A");
            pe[364..368].copy_from_slice(&0x40000040u32.to_le_bytes());
            pe[700..700 + pat.len()].copy_from_slice(&pat);
            if index == 3 {
                assert!(signatures.find(&pe).is_empty());
                pe[800..804].copy_from_slice(&(data.len() as u32).to_le_bytes());
            }
            assert_eq!(signatures.find(&pe), BTreeSet::from(["Example"]));
            pe[699 + pat.len()] ^= 1;
            assert!(signatures.find(&pe).is_empty());
        }
    }
}
