//! Rank additions only within a gap. Equal rows join their donors' order
//! constraints. Taking the lowest available rank is the running maximum
//! along each donor, including through shared rows.
use super::{
    compatible,
    looks::{rank, section, SHEET},
    Body, Entry, Parts, Sheet, Sheets,
};
use std::collections::{BTreeSet, HashMap};

#[derive(Clone)]
pub(crate) struct Border {
    rank: Option<u8>,
    section: Option<BTreeSet<String>>,
}
impl Border {
    fn of(r: Entry) -> Self {
        Self {
            rank: rank(r),
            section: section(r),
        }
    }
}
pub(crate) type Neighbours = Vec<(u16, Border)>;

pub(crate) fn neighbours(parts: &Parts, base: &Sheets, sheet: &Sheet) -> Neighbours {
    if sheet.name != SHEET || !parts.sorted(sheet) {
        return vec![];
    }
    parts
        .loaded(base, sheet)
        .rows
        .into_iter()
        .filter_map(|r| {
            let (file, table) = parts.siblings.iter().find(|(f, _)| *f == r.source.file)?;
            let Body::Rows(rows) = &table.sheets.iter().find(|s| compatible(sheet, s))?.body else {
                return None;
            };
            let line = r.line.checked_add(u16::from(*file > parts.file))?;
            Some((line, Border::of(Entry::R(&rows[r.source.index]))))
        })
        .collect()
}

pub(crate) fn ordered(
    base: &[Entry],
    anchor: Option<usize>,
    run: &[(usize, Entry)],
    copies: &[(usize, Entry)],
    parts: &Neighbours,
) -> Result<Vec<usize>, String> {
    let mut result = Vec::with_capacity(run.len());
    let mut start = 0;
    while start < run.len() {
        let line = run[start].1.line();
        let end = start + run[start..].partition_point(|(_, r)| r.line() == line);
        let rows = &run[start..end];
        let prev = anchor.map(|i| base[i]);
        let next = base.get(anchor.map_or(0, |i| i + 1)).copied();
        let above = parts
            .iter()
            .rev()
            .find(|(l, _)| *l <= line && prev.is_none_or(|r| *l > r.line()))
            .map(|p| p.1.clone())
            .or_else(|| prev.map(Border::of));
        let below = parts
            .iter()
            .find(|(l, _)| *l > line && next.is_none_or(|r| *l <= r.line()))
            .map(|p| p.1.clone())
            .or_else(|| next.map(Border::of));
        let mut keys: Vec<_> = rows.iter().map(|x| rank(x.1).unwrap_or(0)).collect();
        if let (Some(a), Some(b)) = (above, below) {
            match (a.rank, b.rank) {
                (Some(3), Some(2)) => {
                    for k in &mut keys {
                        *k = [0, 1, 3, 2][*k as usize];
                    }
                }
                (Some(x), Some(y)) if x > y => {
                    keys.fill(0);
                    if a.section.is_some() && b.section.is_some() && a.section != b.section {
                        for (i, (_, r)) in rows.iter().enumerate() {
                            if rank(*r).is_none() {
                                continue;
                            }
                            let s = section(*r);
                            if s == b.section {
                                keys[i] = 1;
                            } else if s != a.section {
                                keys.fill(0);
                                break;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        // Match the nth occurrence within each input to the nth output
        // occurrence. The winning copy supplies its header and tie order.
        let mut slots = HashMap::new();
        for (i, (_, r)) in rows.iter().enumerate() {
            slots.entry(r.data()).or_insert_with(Vec::new).push(i);
        }
        let mut counts = HashMap::new();
        let mut tail = HashMap::new();
        let mut edges = vec![Vec::<usize>::new(); rows.len()];
        let mut degree = vec![0; rows.len()];
        let mut links = Vec::new();
        for &(owner, r) in copies.iter().filter(|x| x.1.line() == line) {
            let n = counts.entry((owner, r.data())).or_insert(0usize);
            let Some(&i) = slots.get(&r.data()).and_then(|v| v.get(*n)) else {
                continue;
            };
            *n += 1;
            if let Some(p) = tail.insert(owner, i) {
                links.push((owner, p, i));
            }
        }
        for (_, p, i) in agreed(rows.len(), links) {
            edges[p].push(i);
            degree[i] += 1;
        }
        let mut ready: BTreeSet<_> = (0..rows.len())
            .filter(|&i| degree[i] == 0)
            .map(|i| (keys[i], i))
            .collect();
        while let Some((k, i)) = ready.pop_first() {
            result.push(start + i);
            for &j in &edges[i] {
                keys[j] = keys[j].max(k);
                degree[j] -= 1;
                if degree[j] == 0 {
                    ready.insert((keys[j], j));
                }
            }
        }
        if result.len() != end {
            return Err("Some added looks could not be put in order.".into());
        }
        start = end;
    }
    Ok(result)
}

/// Every link if they fit together. Two mods can add the same looks in
/// opposite orders. Then take the links from the winner down and leave out
/// those that contradict the ones before. The check says whose order gave way.
fn agreed(n: usize, mut links: Vec<(usize, usize, usize)>) -> Vec<(usize, usize, usize)> {
    let mut next = vec![vec![]; n];
    let mut degree = vec![0; n];
    for &(_, a, b) in &links {
        next[a].push(b);
        degree[b] += 1;
    }
    let mut ready: Vec<_> = (0..n).filter(|&i| degree[i] == 0).collect();
    let mut placed = 0;
    while let Some(i) = ready.pop() {
        placed += 1;
        for &j in &next[i] {
            degree[j] -= 1;
            if degree[j] == 0 {
                ready.push(j);
            }
        }
    }
    if placed == n {
        return links;
    }
    links.sort_by_key(|x| x.0);
    let mut next = vec![vec![]; n];
    links.retain(|&(_, a, b)| {
        let mut seen = vec![false; n];
        let mut todo = vec![b];
        while let Some(i) = todo.pop() {
            if i == a {
                return false;
            }
            if !std::mem::replace(&mut seen[i], true) {
                todo.extend(&next[i]);
            }
        }
        next[a].push(b);
        true
    });
    links
}
