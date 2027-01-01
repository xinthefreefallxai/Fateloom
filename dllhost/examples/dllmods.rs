//! Experimental command. Never maps a DLL.
use fateloom::{
    dllmerge::{self, Choices},
    folder::Dump,
    host::Kind,
};
use std::{env, fs, path::PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let usage="dllmods inspect|install|check|remove MODS [O|F|E [HOST_DLL [CHOICES]] [--romfs ROMFS [--patch UPDATE_ROMFS]] [--runtime DIR]]";
    let action = args.next().ok_or(usage)?;
    let dir = PathBuf::from(args.next().ok_or(usage)?);
    if action == "remove" {
        for note in dllmerge::remove(&dir)? {
            println!("{note}")
        }
        return Ok(());
    }
    if action == "check" {
        let plan = dllmerge::verify(&dir)?;
        println!("{} DLLs ready.", plan.dlls.len());
        for note in plan.notes {
            println!("{note}")
        }
        return Ok(());
    }
    let port = match args.next().as_deref() {
        Some("O") => Kind::ObeliskChamber,
        Some("F") => Kind::FefwRecomp,
        Some("E") => Kind::EmblemWeave,
        _ => return Err(usage.into()),
    };
    let binary = if action == "install" {
        Some(args.next().ok_or(usage)?)
    } else {
        None
    };
    let (mut romfs, mut runtime) = (None, None);
    let mut patch = None;
    let mut choices = Choices::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--romfs" => romfs = Some(PathBuf::from(args.next().ok_or(usage)?)),
            "--patch" => patch = Some(PathBuf::from(args.next().ok_or(usage)?)),
            "--runtime" => runtime = Some(PathBuf::from(args.next().ok_or(usage)?)),
            _ => {
                for line in fs::read_to_string(arg)?.lines() {
                    match line.split('\t').collect::<Vec<_>>().as_slice() {
                        ["cell", key, winner]
                            if key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()) =>
                        {
                            choices.cells.insert(key.to_string(), winner.to_string());
                        }
                        ["first", kind, pc, owner] => choices
                            .first
                            .entry((kind.to_string(), u64::from_str_radix(pc, 16)?))
                            .or_default()
                            .push(owner.to_string()),
                        _ => return Err(format!("Bad choice {line}").into()),
                    }
                }
            }
        }
    }
    if patch.is_some() && romfs.is_none() {
        return Err(usage.into());
    }
    let dump = romfs.map(|root| Dump::new(&root, patch.as_deref()));
    let plan = dllmerge::inspect_with(&dir, port, choices, runtime.as_deref(), dump.as_ref())?;
    println!(
        "{} DLLs selected. {} left to the PC port.",
        plan.dlls.len(),
        plan.native.len()
    );
    for name in &plan.dlls {
        println!("Selected {name}")
    }
    for note in &plan.notes {
        println!("{note}")
    }
    match action.as_str() {
        "inspect" => (),
        "install" => dllmerge::install(&dir, &plan, &fs::read(binary.unwrap())?)?,
        _ => return Err(usage.into()),
    }
    Ok(())
}
