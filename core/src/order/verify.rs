//! Replay the table with all its siblings. The cell audit already proved
//! which input supplied each row. Here we track original occurrences through
//! the loader, including repeated rows, replacement slots and group joins.
use super::*;
use crate::sheet::Row;
use std::collections::BTreeSet;

fn track(
    a: &[Row],
    b: &[Row],
    file: usize,
    old: Option<usize>,
    new: Option<usize>,
    stable: &mut HashMap<Source, Source>,
    added: &mut HashSet<Source>,
    origins: Option<&Vec<Option<usize>>>,
) {
    // Never rematch a merged edit to a nearby identical insertion. Use
    // the independent audit's original slots when it has them.
    let map = origins.cloned().unwrap_or_else(|| {
        crate::check::alignment(
            &a.iter().map(Entry::R).collect::<Vec<_>>(),
            &b.iter().map(Entry::R).collect::<Vec<_>>(),
        )
    });
    let fixed = stationary(&map);
    for (j, x) in map.into_iter().enumerate() {
        let here = Source {
            file,
            group: new,
            index: j,
        };
        if let Some(i) = x {
            if fixed[j] {
                stable.insert(
                    here,
                    Source {
                        file,
                        group: old,
                        index: i,
                    },
                );
            }
        } else {
            added.insert(here);
        }
    }
}

fn all(l: &Loaded) -> impl Iterator<Item = &LoadedRow> {
    l.rows.iter().chain(l.groups.iter().flat_map(|g| &g.rows))
}

impl Parts {
    pub fn verify(&self, base: &Sheets, output: &Sheets) -> Result<(), String> {
        self.verify_mapped(base, output, &[])
    }

    pub(crate) fn verify_mapped(
        &self,
        base: &Sheets,
        output: &Sheets,
        origins: &[Vec<Option<usize>>],
    ) -> Result<(), String> {
        for (si, (s, t)) in base.sheets.iter().zip(&output.sheets).enumerate() {
            if s.body == t.body || !self.sorted(s) {
                continue;
            }
            let before = self.loaded(base, s);
            let after = self.loaded(output, t);
            let mut stable = HashMap::new();
            let mut added = HashSet::new();
            let error = || {
                format!("A row of {} would disappear or change position when the game loads its parts. Check the mods that edit this table together.",s.name)
            };
            match (&s.body, &t.body) {
                (Body::Rows(a), Body::Rows(b)) => {
                    if !b.iter().map(|r| r.line).is_sorted() {
                        return Err(error());
                    }
                    track(
                        a,
                        b,
                        self.file,
                        None,
                        None,
                        &mut stable,
                        &mut added,
                        origins.get(si),
                    );
                }
                (Body::Groups(a), Body::Groups(b)) => {
                    if !b.iter().map(|g| g.line).is_sorted() {
                        return Err(error());
                    }
                    let map = crate::check::alignment(
                        &a.iter().map(Entry::G).collect::<Vec<_>>(),
                        &b.iter().map(Entry::G).collect::<Vec<_>>(),
                    );
                    let fixed = stationary(&map);
                    for (j, (x, g)) in map.into_iter().zip(b).enumerate() {
                        if !g.rows.iter().map(|r| r.line).is_sorted() {
                            return Err(error());
                        }
                        if x.is_some() && !fixed[j] {
                            continue;
                        }
                        let old = x.map_or(&[][..], |i| a[i].rows.as_slice());
                        track(
                            old,
                            &g.rows,
                            self.file,
                            x,
                            Some(j),
                            &mut stable,
                            &mut added,
                            None,
                        );
                    }
                }
                _ => return Err(error()),
            }
            let project = |p: Source| {
                if p.file == self.file {
                    stable.get(&p).copied()
                } else {
                    Some(p)
                }
            };
            let originals: HashSet<_> = stable.values().copied().collect();
            let kept = |p: &Source| p.file != self.file || originals.contains(p);
            let expected = all(&before)
                .filter(|r| kept(&r.source))
                .map(|r| (r.source, r.line));
            let actual = all(&after).filter_map(|r| Some((project(r.source)?, r.line)));
            if !expected.eq(actual) {
                return Err(error());
            }
            for r in all(&after) {
                added.remove(&r.source);
            }
            if !added.is_empty() {
                return Err(error());
            }
            // A new part may intentionally replace a named row. It must
            // never consume an unrelated neighbour with the same line.
            for (lost, by) in &after.replacements {
                if let (Some(a), Some(b)) = (project(*lost), project(*by)) {
                    if !before.replacements.contains(&(a, b)) {
                        return Err(error());
                    }
                }
            }
        }
        Ok(())
    }
}

// Capture donor lines before prepare rewrites them. Compare the number of
// surviving sibling slots before the insertion, directly in loader order.
// A writer that renumbered originals gave us no reliable cross-file lines.
impl Parts {
    pub(crate) fn prepare_checked(&self, base: &Sheets, donor: &mut Sheets) -> Result<(), String> {
        let original: Vec<_> = donor
            .sheets
            .iter()
            .map(|s| match &s.body {
                Body::Rows(rs) if s.name == looks::SHEET && self.sorted(s) => {
                    rs.iter().map(|r| r.line).collect()
                }
                _ => vec![],
            })
            .collect();
        self.prepare(base, donor);
        for ((s, t), lines) in base.sheets.iter().zip(&donor.sheets).zip(original) {
            if lines.is_empty() || !s.same_layout(t) {
                continue;
            }
            let (Body::Rows(a), Body::Rows(b)) = (&s.body, &t.body) else {
                continue;
            };
            let origins = crate::check::alignment(
                &a.iter().map(Entry::R).collect::<Vec<_>>(),
                &b.iter().map(Entry::R).collect::<Vec<_>>(),
            );
            if origins
                .iter()
                .zip(&lines)
                .any(|(old, &l)| old.is_some_and(|i| a[i].line != l))
            {
                continue;
            }
            let slots = self.loaded(base, s);
            for (j, origin) in origins.iter().enumerate() {
                if origin.is_some() {
                    continue;
                }
                let passed = |line| {
                    slots
                        .rows
                        .iter()
                        .filter(|r| {
                            r.source.file != self.file
                                && (r.line, r.source.file) < (line, self.file)
                        })
                        .count()
                };
                if passed(lines[j]) != passed(b[j].line) {
                    return Err(format!("Added look {} would pass a row in another part of the table. Check this mod's row order.",j+1));
                }
            }
        }
        Ok(())
    }
}

// Check the expected occurrence order without calling the merge's sorter.
// A row is available only when it is next in every contributing input.
// Prefer the lowest running rank, then the run's original tie order.
// Inputs can hold the same rows in opposite orders. The winner's order stays
// whole. A lower input is cut where it contradicts those above. Also returns
// each input cut this way with the inputs it contradicts.
pub(crate) fn insertion_order(
    base: &[Entry],
    at: Option<usize>,
    run: &[(usize, Entry)],
    inputs: &[(usize, Entry)],
    neighbours: &[(u16, Entry)],
) -> Result<(Vec<usize>, Vec<(usize, BTreeSet<usize>)>), String> {
    let mut order = Vec::new();
    let mut cut = Vec::new();
    let mut start = 0;
    while start < run.len() {
        let line = run[start].1.line();
        let end = run
            .iter()
            .position(|x| x.1.line() > line)
            .unwrap_or(run.len());
        let group = &run[start..end];
        let mut top = at.map(|i| base[i]);
        let mut bottom = base.get(at.map_or(0, |i| i + 1)).copied();
        for &(boundary, row) in neighbours {
            if boundary <= line {
                if at.is_none_or(|i| base[i].line() < boundary) {
                    top = Some(row);
                }
            } else {
                if bottom.is_none_or(|r| boundary <= r.line()) {
                    bottom = Some(row);
                }
                break;
            }
        }
        let mut priority = group
            .iter()
            .map(|x| looks::rank(x.1).unwrap_or_default())
            .collect::<Vec<_>>();
        if let (Some(a), Some(b)) = (top.and_then(looks::rank), bottom.and_then(looks::rank)) {
            if (a, b) == (3, 2) {
                for p in &mut priority {
                    if *p > 1 {
                        *p = 5 - *p;
                    }
                }
            } else if a > b {
                let hi = top.and_then(looks::section);
                let lo = bottom.and_then(looks::section);
                priority.fill(0);
                if hi.is_some() && lo.is_some() && hi != lo {
                    for (k, &(_, r)) in group.iter().enumerate() {
                        if looks::rank(r).is_none() {
                            continue;
                        }
                        let side = looks::section(r);
                        if side != hi && side != lo {
                            priority.fill(0);
                            break;
                        }
                        priority[k] = u8::from(side == lo);
                    }
                }
            }
        }
        let mut owners = vec![Vec::new(); group.len()];
        let mut cursors = HashMap::new();
        let mut assigned = HashMap::new();
        let mut runs = HashMap::<_, Vec<_>>::new();
        for &(owner, r) in inputs.iter().filter(|x| x.1.line() == line) {
            let n = assigned.entry((owner, r.data())).or_insert(0usize);
            let Some(i) = group
                .iter()
                .enumerate()
                .filter(|(_, x)| x.1.data() == r.data())
                .nth(*n)
                .map(|x| x.0)
            else {
                return Err("A shared appearance row is missing.".into());
            };
            *n += 1;
            runs.entry(owner).or_default().push(i);
        }
        let runs = without_contradictions(runs, group.len(), &mut cut);
        for (&name, run) in &runs {
            for &i in run {
                owners[i].push(name);
            }
            cursors.insert(name, (0usize, 0u8));
        }
        for _ in group {
            let mut best = None;
            for (&owner, &(pos, _)) in &cursors {
                let Some(&i) = runs[&owner].get(pos) else {
                    continue;
                };
                let ready = owners[i]
                    .iter()
                    .all(|m| runs[m].get(cursors[m].0) == Some(&i));
                if ready {
                    let rank = owners[i]
                        .iter()
                        .fold(priority[i], |k, m| k.max(cursors[m].1));
                    if best.is_none_or(|x| (rank, i) < x) {
                        best = Some((rank, i));
                    }
                }
            }
            let Some((rank, i)) = best else {
                return Err("A mod's look order would be lost.".into());
            };
            order.push(i + start);
            for m in &owners[i] {
                cursors.insert(*m, (cursors[m].0 + 1, rank));
            }
        }
        start = end;
    }
    Ok((order, cut))
}

/// The runs in pieces, by input and number of the piece. One piece each
/// when all the runs can be followed at once.
fn without_contradictions(
    runs: HashMap<usize, Vec<usize>>,
    len: usize,
    cut: &mut Vec<(usize, BTreeSet<usize>)>,
) -> HashMap<(usize, usize), Vec<usize>> {
    let mut runs: Vec<_> = runs.into_iter().collect();
    runs.sort_unstable();
    let mut after = vec![Vec::<(usize, usize)>::new(); len];
    let mut pieces = HashMap::new();
    for (owner, run) in runs {
        let (mut piece, mut against) = (0, BTreeSet::new());
        for (n, &i) in run.iter().enumerate() {
            if n > 0 {
                let before = run[n - 1];
                // A path back from this row, with the inputs that ask for it.
                let mut from = HashMap::from([(i, None)]);
                let mut todo = std::collections::VecDeque::from([i]);
                while let Some(x) = todo.pop_front().filter(|_| !from.contains_key(&before)) {
                    for &(y, by) in &after[x] {
                        if !from.contains_key(&y) {
                            from.insert(y, Some((x, by)));
                            todo.push_back(y);
                        }
                    }
                }
                if from.contains_key(&before) {
                    let mut x = before;
                    while let Some(Some((y, by))) = from.get(&x) {
                        against.insert(*by);
                        x = *y;
                    }
                    piece += 1;
                } else {
                    after[before].push((i, owner));
                }
            }
            pieces
                .entry((owner, piece))
                .or_insert_with(Vec::new)
                .push(i);
        }
        against.remove(&owner);
        if !against.is_empty() {
            cut.push((owner, against));
        }
    }
    pieces
}
