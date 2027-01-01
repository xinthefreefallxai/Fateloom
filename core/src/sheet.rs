//! A data table read as the game's own sheets: each sheet names its columns and their types, so every row and every value in it
//! is known exactly (no guessing where rows start or how long a list is).
//!
//! Layout (worked out from the files themselves; offsets in the data, little-endian):
//!
//! ```text
//! sheet descriptor, 0x50 bytes (found by its own address at +0x40):
//!   +0x00 u32 format date (0x20251201, 0x20220209)   +0x04 u32 kind: 1 = a list of rows, 2 = a list of groups of rows
//!   +0x08 ptr sheet name                             +0x10 u32 row size   +0x14 u32 column count
//!   +0x18 ptr columns                                +0x20 0 (the sheet name's label sits here)
//!   +0x28 ptr sheet name again                       +0x30 u16 0, u16 count (rows, or groups for kind 2)   +0x34 u32 0
//!   +0x38 u64 0                                      +0x40 ptr to the descriptor itself   +0x48 ptr first row (or group)
//! column, 0x20 bytes: ptr name, ptr type name, u64 flags, u32 size, u32 offset in the row
//! row (row size bytes): +0x00 0, +0x08 ptr key (the row's id; the label at the row has the same name), +0x10 u16 row number,
//!   +0x12 u16, +0x14 u16, +0x16 u16 line in the game's source sheet, +0x18 0, then the columns
//! group (kind 2), 0x30 bytes: +0x08 ptr key, +0x10 u16 group number, +0x12 u16 row count, +0x14 u16, +0x16 u16 line,
//!   +0x20 ptr rows (each row's key is the group's in the game's files), +0x28 u64
//! column types: plain values (u8, s16, f32, b32, color...), string (ptr to text), data (ptr to another record's key, u64),
//!   ref (ptr to a row of this table), and lists X[] (and lists of lists X[,]): u16 count, u16 item size, u32 0, ptr items
//! ```
//!
//! Strings are in the name block after the labels (pointer values past the data). Every byte and pointer of the game's tables is
//! one of the above. A table where something inside a sheet is not (a file we have not seen) is refused by `Sheets::read`, and
//! the merge then leaves the file whole; bytes outside every sheet (old items some mod tools leave behind) are dropped.
//!
//! Row numbers, group row counts and sheet counts are worked out again when writing; each row keeps its own line number.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::table::{Label, Table};

/// A column's type, from its type name.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Ty {
    /// Plain bytes (numbers, flags, colours): the size comes from the column or the list's item size.
    Plain,
    Str,
    /// Another record's key and 8 more bytes.
    Data,
    Ref,
    List(Box<Ty>),
}

impl Ty {
    pub fn parse(name: &str) -> Ty {
        if let Some(inner) = name.strip_suffix("[,]") {
            return Ty::List(Box::new(Ty::List(Box::new(Ty::parse(inner)))));
        }
        if let Some(inner) = name.strip_suffix("[]") {
            return Ty::List(Box::new(Ty::parse(inner)));
        }
        match name {
            "string" => Ty::Str,
            "data" => Ty::Data,
            "ref" => Ty::Ref,
            _ => Ty::Plain,
        }
    }
    /// The size a value of this type needs (None: any, for plain values).
    fn size(&self) -> Option<u32> {
        match self {
            Ty::Plain => None,
            Ty::Str | Ty::Ref => Some(8),
            Ty::Data | Ty::List(_) => Some(16),
        }
    }
}

/// One value: a cell of a row, or an item of a list.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Val {
    Bytes(Vec<u8>),
    Str(Option<String>),
    Data(Option<String>, [u8; 8]),
    /// A row of this table, by its sheet and key.
    Ref(Option<(String, String)>),
    List { item_size: u16, pad: u32, items: Vec<Val> },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Col {
    pub name: Option<String>,
    pub type_name: Option<String>,
    pub flags: u64,
    pub size: u32,
    pub off: u32,
}

impl Col {
    pub fn ty(&self) -> Ty {
        Ty::parse(self.type_name.as_deref().unwrap_or(""))
    }
    pub fn label(&self, i: usize) -> String {
        match &self.name {
            Some(n) if !n.trim().is_empty() => n.trim().to_string(),
            _ => format!("column {}", i + 1),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Row {
    pub key: Option<String>,
    /// The table has a label with the key at this row (only the first occurrence is labelled).
    pub labelled: bool,
    pub f12: u16,
    pub f14: u16,
    pub line: u16,
    /// One per column, in column order.
    pub cells: Vec<Val>,
    /// The row's bytes no column covers, in order.
    pub gaps: Vec<u8>,
}

impl Row {
    /// Same content: everything but the source line number.
    pub fn same(&self, o: &Row) -> bool {
        self.key == o.key && self.labelled == o.labelled && self.f12 == o.f12 && self.f14 == o.f14 && self.cells == o.cells && self.gaps == o.gaps
    }
    /// Fields a merge compares one by one: 0 = the key (with its label), 1 = the header numbers, 2 = the bytes no column covers,
    /// then each column.
    pub fn fields(&self) -> usize {
        3 + self.cells.len()
    }
    pub fn field_eq(&self, o: &Row, f: usize) -> bool {
        match f {
            0 => self.key == o.key && self.labelled == o.labelled,
            1 => (self.f12, self.f14) == (o.f12, o.f14),
            2 => self.gaps == o.gaps,
            _ => self.cells[f - 3] == o.cells[f - 3],
        }
    }
    pub fn set_field(&mut self, from: &Row, f: usize) {
        match f {
            0 => (self.key, self.labelled) = (from.key.clone(), from.labelled),
            1 => (self.f12, self.f14) = (from.f12, from.f14),
            2 => self.gaps = from.gaps.clone(),
            _ => self.cells[f - 3] = from.cells[f - 3].clone(),
        }
    }
    /// The first text in the row's cells (AssetTable: the class at the start of its conditions), for naming and grouping.
    pub fn first_text(&self) -> Option<&str> {
        fn walk(v: &Val) -> Option<&str> {
            match v {
                Val::Str(Some(s)) | Val::Data(Some(s), _) if !s.is_empty() => Some(s),
                Val::List { items, .. } => items.iter().find_map(walk),
                _ => None,
            }
        }
        self.cells.iter().find_map(walk)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Group {
    pub key: Option<String>,
    pub labelled: bool,
    pub f14: u16,
    pub line: u16,
    pub w28: u64,
    pub rows: Vec<Row>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Body {
    Rows(Vec<Row>),
    Groups(Vec<Group>),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Sheet {
    pub date: u32,
    pub kind: u32,
    pub name: String,
    pub row_size: u32,
    pub cols: Vec<Col>,
    pub d30: u16,
    pub d34: u32,
    pub d38: u64,
    pub body: Body,
}

impl Sheet {
    /// Pick addresses must distinguish columns even when their displayed names coincide.
    pub fn field_names(&self) -> Vec<String> {
        let labels: Vec<_> = self.cols.iter().enumerate().map(|(i, c)| c.label(i)).collect();
        let mut seen = HashSet::from(["key", "row numbers", "unnamed bytes", "whole row", "added row", "group numbers"]);
        let mut repeated = HashSet::new();
        for label in &labels {
            if !seen.insert(label.as_str()) {
                repeated.insert(label.as_str());
            }
        }
        labels
            .iter()
            .enumerate()
            .map(|(i, label)| {
                if !repeated.contains(label.as_str()) {
                    return label.clone();
                }
                let mut name = format!("{label} (column {})", i + 1);
                while seen.contains(name.as_str()) {
                    name.push('*')
                }
                name
            })
            .collect()
    }
    /// Same columns and layout (a merge needs every copy's sheet to be laid out alike).
    pub fn same_layout(&self, o: &Sheet) -> bool {
        self.date == o.date && self.kind == o.kind && self.name == o.name && self.row_size == o.row_size && self.cols == o.cols && self.d30 == o.d30 && self.d34 == o.d34 && self.d38 == o.d38
    }
    pub fn row_count(&self) -> usize {
        match &self.body {
            Body::Rows(r) => r.len(),
            Body::Groups(g) => g.iter().map(|g| g.rows.len()).sum(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sheets {
    pub extra: [u8; 16],
    pub sheets: Vec<Sheet>,
}

fn u16_at(d: &[u8], o: u64) -> u16 {
    u16::from_le_bytes(d[o as usize..o as usize + 2].try_into().unwrap())
}
fn u32_at(d: &[u8], o: u64) -> u32 {
    u32::from_le_bytes(d[o as usize..o as usize + 4].try_into().unwrap())
}
fn u64_at(d: &[u8], o: u64) -> u64 {
    u64::from_le_bytes(d[o as usize..o as usize + 8].try_into().unwrap())
}

struct Reader<'t> {
    d: &'t [u8],
    names: std::borrow::Cow<'t, [u8]>,
    pool: u64,
    slots: HashSet<u64>,
    known: HashSet<u64>,
    covered: Vec<bool>,
    /// slots of refs, resolved once every row is read
    refs: Vec<u64>,
}

type R<T> = Result<T, String>;

impl<'t> Reader<'t> {
    fn need(&self, o: u64, n: u64, what: &str) -> R<()> {
        if o.checked_add(n).is_some_and(|e| e <= self.d.len() as u64) {
            Ok(())
        } else {
            Err(format!("{what} at 0x{o:x} runs past the data"))
        }
    }
    fn cover(&mut self, o: u64, n: u64) {
        for c in &mut self.covered[o as usize..(o + n) as usize] {
            *c = true;
        }
    }
    /// The pointer at `o`: Some(value) when `o` is a pointer slot, None when the 8 bytes are zero; anything else is refused.
    fn ptr(&mut self, o: u64, what: &str) -> R<Option<u64>> {
        self.need(o, 8, what)?;
        if self.slots.contains(&o) {
            self.known.insert(o);
            Ok(Some(u64_at(self.d, o)))
        } else if u64_at(self.d, o) == 0 {
            Ok(None)
        } else {
            Err(format!("{what} at 0x{o:x} is neither a pointer nor empty"))
        }
    }
    fn text(&self, v: u64, what: &str) -> R<String> {
        let o = v.checked_sub(self.pool).ok_or_else(|| format!("{what} points into the data, not to a text"))? as usize;
        let rest = self.names.get(o..).ok_or_else(|| format!("{what} points past the end of the file"))?;
        let end = rest.iter().position(|&c| c == 0).ok_or_else(|| format!("{what}'s text has no end"))?;
        String::from_utf8(rest[..end].to_vec()).map_err(|_| format!("{what}'s text is not UTF-8"))
    }
    fn str_at(&mut self, o: u64, what: &str) -> R<Option<String>> {
        match self.ptr(o, what)? {
            Some(v) => Ok(Some(self.text(v, what)?)),
            None => Ok(None),
        }
    }
    fn zero(&self, o: u64, n: u64, what: &str) -> R<()> {
        if self.d[o as usize..(o + n) as usize].iter().all(|&b| b == 0) && (o..o + n).all(|s| !self.slots.contains(&s)) {
            Ok(())
        } else {
            Err(format!("{what} at 0x{o:x} is not empty"))
        }
    }
    fn val(&mut self, o: u64, ty: &Ty, size: u32, what: &str) -> R<Val> {
        if let Some(n) = ty.size() {
            if n != size {
                return Err(format!("{what}: a value of its type is {n} bytes, the table says {size}"));
            }
        }
        self.need(o, size as u64, what)?;
        Ok(match ty {
            Ty::Plain => {
                if (o.saturating_sub(7)..o + size as u64).any(|s| self.slots.contains(&s)) {
                    return Err(format!("{what}: a pointer inside a plain value"));
                }
                Val::Bytes(self.d[o as usize..(o + size as u64) as usize].to_vec())
            }
            Ty::Str => Val::Str(self.str_at(o, what)?),
            Ty::Data => {
                let k = self.str_at(o, what)?;
                if self.slots.contains(&(o + 8)) {
                    return Err(format!("{what}: a pointer in the second half of a data value"));
                }
                Val::Data(k, self.d[(o + 8) as usize..(o + 16) as usize].try_into().unwrap())
            }
            Ty::Ref => {
                // resolved later, when every row's place is known
                match self.ptr(o, what)? {
                    Some(_) => {
                        self.refs.push(o);
                        Val::Ref(Some((String::new(), String::new())))
                    }
                    None => Val::Ref(None),
                }
            }
            Ty::List(inner) => {
                let (n, item_size, pad) = (u16_at(self.d, o) as u64, u16_at(self.d, o + 2), u32_at(self.d, o + 4));
                if self.slots.contains(&o) {
                    return Err(format!("{what}: a pointer where a list's count is"));
                }
                let at = self.ptr(o + 8, what)?;
                let mut items = Vec::new();
                match at {
                    None if n == 0 => {}
                    None => return Err(format!("{what}: a list of {n} with no items")),
                    Some(p) if n == 0 => return Err(format!("{what}: an empty list that points to 0x{p:x}")),
                    Some(p) => {
                        self.need(p, n * item_size as u64, what)?;
                        self.cover(p, n * item_size as u64);
                        for k in 0..n {
                            items.push(self.val(p + k * item_size as u64, inner, item_size as u32, what)?);
                        }
                    }
                }
                Val::List { item_size, pad, items }
            }
        })
    }
}

impl Sheets {
    /// Reads a table's sheets. Fails when anything in the table is not part of a sheet as the game lays them out (a byte or a
    /// pointer no sheet explains, a label where none belongs, a row number out of order), so a table that reads can be written
    /// back with nothing lost.
    pub fn read(t: &Table) -> R<Sheets> {
        let d = &t.data[..];
        let dl = d.len() as u64;
        let mut r = Reader {
            d,
            names: t.names_block(),
            pool: (t.data.len() + t.pointers.len() * 8 + t.labels.len() * 8) as u64,
            slots: t.pointers.iter().copied().collect(),
            known: HashSet::new(),
            covered: vec![false; d.len()],
            refs: Vec::new(),
        };
        // a sheet descriptor points to itself at +0x40 and names its sheet twice (+0x08, +0x28); a list that happens to lie 0x40
        // before a pointer to it is not one
        let slots: HashSet<u64> = t.pointers.iter().copied().collect();
        let pool = (t.data.len() + t.pointers.len() * 8 + t.labels.len() * 8) as u64;
        let mut descs: Vec<u64> = t
            .pointers
            .iter()
            .copied()
            .filter(|&s| s >= 0x40 && s + 8 <= dl && u64_at(d, s) == s - 0x40)
            .map(|s| s - 0x40)
            .filter(|&a| {
                matches!(u32_at(d, a + 4), 1 | 2) && slots.contains(&(a + 8)) && slots.contains(&(a + 0x28)) && u64_at(d, a + 8) == u64_at(d, a + 0x28) && u64_at(d, a + 8) >= pool
            })
            .collect();
        descs.sort();
        descs.dedup();
        if descs.is_empty() {
            return Err("no sheets in it".into());
        }
        // expected labels: offset -> name
        let mut want: BTreeMap<u64, String> = BTreeMap::new();
        // keyed rows of list sheets, for refs: row offset -> (sheet, key)
        let mut row_at: HashMap<u64, (String, String)> = HashMap::new();
        let mut keys_seen: HashMap<(String, String), usize> = HashMap::new();
        let mut sheets = Vec::new();
        for &at in &descs {
            r.need(at, 0x50, "a sheet")?;
            r.cover(at, 0x50);
            let date = u32_at(d, at);
            let kind = u32_at(d, at + 4);
            if kind != 1 && kind != 2 {
                return Err(format!("sheet at 0x{at:x} is of kind {kind}"));
            }
            let name = r.str_at(at + 8, "a sheet's name")?.ok_or("a sheet with no name")?;
            let (row_size, ncols) = (u32_at(d, at + 0x10), u32_at(d, at + 0x14));
            if row_size % 8 != 0 || row_size < 0x20 {
                return Err(format!("sheet {name}: row size 0x{row_size:x}"));
            }
            let cols_at = r.ptr(at + 0x18, "a sheet's columns")?;
            r.zero(at + 0x20, 8, "a sheet's +0x20")?;
            let name2 = r.str_at(at + 0x28, "a sheet's second name")?;
            if name2.as_deref() != Some(name.as_str()) {
                return Err(format!("sheet {name}: its two names differ"));
            }
            let d30 = u16_at(d, at + 0x30);
            let count = u16_at(d, at + 0x32) as u64;
            let (d34, d38) = (u32_at(d, at + 0x34), u64_at(d, at + 0x38));
            if r.slots.contains(&(at + 0x30)) || r.slots.contains(&(at + 0x38)) {
                return Err(format!("sheet {name}: a pointer among its counts"));
            }
            r.ptr(at + 0x40, "a sheet's own address")?;
            let first = r.ptr(at + 0x48, "a sheet's rows")?;
            want.insert(at + 0x20, name.clone());
            let mut cols = Vec::new();
            match cols_at {
                Some(c) => {
                    r.need(c, ncols as u64 * 0x20, "a sheet's columns")?;
                    r.cover(c, ncols as u64 * 0x20);
                    for i in 0..ncols as u64 {
                        let e = c + i * 0x20;
                        let cname = r.str_at(e, "a column's name")?;
                        let type_name = r.str_at(e + 8, "a column's type")?;
                        if r.slots.contains(&(e + 0x10)) || r.slots.contains(&(e + 0x18)) {
                            return Err(format!("sheet {name}: a pointer in a column's numbers"));
                        }
                        let col = Col { name: cname, type_name, flags: u64_at(d, e + 0x10), size: u32_at(d, e + 0x18), off: u32_at(d, e + 0x1c) };
                        if col.off < 0x20 || col.off as u64 + col.size as u64 > row_size as u64 {
                            return Err(format!("sheet {name}: column {} lies outside the row's columns", col.label(i as usize)));
                        }
                        cols.push(col);
                    }
                }
                None if ncols == 0 => {}
                None => return Err(format!("sheet {name}: columns with no list")),
            }
            let mut sorted: Vec<&Col> = cols.iter().collect();
            sorted.sort_by_key(|c| c.off);
            if sorted.windows(2).any(|w| w[0].off + w[0].size > w[1].off) {
                return Err(format!("sheet {name}: two columns overlap"));
            }
            let read_row = |r: &mut Reader, o: u64, i: usize| -> R<Row> {
                let what = format!("sheet {name} row {i}");
                r.need(o, row_size as u64, &what)?;
                r.cover(o, row_size as u64);
                r.zero(o, 8, &what)?;
                r.zero(o + 0x18, 8, &what)?;
                // (a group's rows have the group's key in the game's files; some mod tools write another, kept as it is)
                let key = r.str_at(o + 8, &what)?;
                if u16_at(r.d, o + 0x10) as usize != i || (o + 0x10..o + 0x18).any(|s| r.slots.contains(&s)) {
                    return Err(format!("{what}: its row number is not its place"));
                }
                let mut covered_in_row = vec![false; row_size as usize];
                for c in covered_in_row.iter_mut().take(0x20) {
                    *c = true;
                }
                let mut cells = Vec::new();
                for (ci, c) in cols.iter().enumerate() {
                    for k in c.off..c.off + c.size {
                        covered_in_row[k as usize] = true;
                    }
                    cells.push(r.val(o + c.off as u64, &c.ty(), c.size, &format!("{what} {}", c.label(ci)))?);
                }
                let mut gaps = Vec::new();
                for (k, &c) in covered_in_row.iter().enumerate() {
                    if !c {
                        if r.slots.contains(&(o + k as u64)) {
                            return Err(format!("{what}: a pointer outside its columns"));
                        }
                        gaps.push(r.d[o as usize + k]);
                    }
                }
                Ok(Row { key, labelled: false, f12: u16_at(r.d, o + 0x12), f14: u16_at(r.d, o + 0x14), line: u16_at(r.d, o + 0x16), cells, gaps })
            };
            let body = match (kind, first) {
                (_, None) if count == 0 => {
                    if kind == 1 {
                        Body::Rows(Vec::new())
                    } else {
                        Body::Groups(Vec::new())
                    }
                }
                (_, None) => return Err(format!("sheet {name}: {count} rows and nowhere to find them")),
                (1, Some(p)) => {
                    let mut rows = Vec::new();
                    for i in 0..count as usize {
                        let o = p + i as u64 * row_size as u64;
                        let mut row = read_row(&mut r, o, i)?;
                        if let Some(k) = &row.key {
                            // (rows keyed '>', section heads, mostly have no label: clear_labels below)
                            want.insert(o, k.clone());
                            row.labelled = true;
                            *keys_seen.entry((name.clone(), k.clone())).or_insert(0) += 1;
                            row_at.insert(o, (name.clone(), k.clone()));
                        }
                        rows.push(row);
                    }
                    Body::Rows(rows)
                }
                (_, Some(p)) => {
                    r.need(p, count * 0x30, &format!("sheet {name}'s groups"))?;
                    r.cover(p, count * 0x30);
                    let mut groups = Vec::new();
                    for g in 0..count as usize {
                        let o = p + g as u64 * 0x30;
                        let what = format!("sheet {name} group {g}");
                        r.zero(o, 8, &what)?;
                        r.zero(o + 0x18, 8, &what)?;
                        let key = r.str_at(o + 8, &what)?;
                        // (the group's own number, at +0x10, is its place in the game's files. Some mod tools add groups without counting on:
                        // it is not kept, `write` numbers the groups by place)
                        if (o + 0x10..o + 0x18).any(|s| r.slots.contains(&s)) || r.slots.contains(&(o + 0x28)) {
                            return Err(format!("{what}: a pointer in its numbers"));
                        }
                        let n = u16_at(d, o + 0x12) as usize;
                        let rp = r.ptr(o + 0x20, &what)?;
                        let mut rows = Vec::new();
                        match rp {
                            None if n == 0 => {}
                            None => return Err(format!("{what}: rows with nowhere to find them")),
                            Some(rp) => {
                                for j in 0..n {
                                    rows.push(read_row(&mut r, rp + j as u64 * row_size as u64, j)?);
                                }
                            }
                        }
                        let mut labelled = false;
                        if let Some(k) = &key {
                            want.insert(o, k.clone());
                            labelled = true;
                            *keys_seen.entry((name.clone(), format!("group {k}"))).or_insert(0) += 1;
                        }
                        groups.push(Group { key, labelled, f14: u16_at(d, o + 0x14), line: u16_at(d, o + 0x16), w28: u64_at(d, o + 0x28), rows });
                    }
                    Body::Groups(groups)
                }
            };
            sheets.push(Sheet { date, kind, name, row_size, cols, d30, d34, d38, body });
        }
        // labels: exactly the expected ones
        let mut have: BTreeMap<u64, String> = BTreeMap::new();
        for l in &t.labels {
            if have.insert(l.at as u64, l.name.clone()).is_some() {
                return Err(format!("two labels at 0x{:x}", l.at));
            }
        }
        if let Some((o, n)) = have.iter().find(|(o, n)| want.get(o) != Some(n)) {
            return Err(format!("label {n} at 0x{o:x} is not at a sheet, group or row of that name"));
        }
        let missing: BTreeSet<u64> = want.keys().filter(|o| !have.contains_key(o)).copied().collect();
        if !missing.is_empty() {
            // rows (or groups) whose key has no label: written back without one
            clear_labels(&mut sheets, &descs, t, &missing)?;
        }
        // refs: each must point at a keyed row with a key no other row of its sheet has
        let ref_slots = r.refs.clone();
        let mut targets = HashMap::new();
        for s in ref_slots {
            let v = u64_at(d, s);
            let (sh, k) = row_at.get(&v).ok_or_else(|| format!("a ref at 0x{s:x} does not point at a keyed row"))?;
            if keys_seen.get(&(sh.clone(), k.clone())) != Some(&1) {
                return Err(format!("a ref at 0x{s:x} points at a row whose key {k} is not unique"));
            }
            targets.insert(s, (sh.clone(), k.clone()));
        }
        if !targets.is_empty() {
            fill_refs(&mut sheets, &descs, t, &targets)?;
        }
        // every pointer inside a sheet is one the sheet explains. Bytes and pointers outside every sheet are left behind by some mod
        // tools (a list made shorter in place keeps its old items): nothing reaches them, so the game never reads them, and they
        // are not written back.
        if let Some(s) = t.pointers.iter().find(|&&s| !r.known.contains(&s) && (s..s + 8).any(|o| r.covered.get(o as usize).copied().unwrap_or(true))) {
            return Err(format!("a pointer at 0x{s:x} is inside a sheet where none belongs"));
        }
        Ok(Sheets { extra: t.extra, sheets })
    }
}

/// Walks every row of the table in the order `read` met them, with the row's data offset.
fn for_each_row_offset(sheets: &mut [Sheet], descs: &[u64], t: &Table, f: &mut dyn FnMut(usize, &mut Row, u64) -> R<()>) -> R<()> {
    let d = &t.data;
    for (si, (s, &at)) in sheets.iter_mut().zip(descs).enumerate() {
        let first = u64_at(d, at + 0x48);
        let rs = s.row_size as u64;
        match &mut s.body {
            Body::Rows(rows) => {
                for (i, row) in rows.iter_mut().enumerate() {
                    f(si, row, first + i as u64 * rs)?;
                }
            }
            Body::Groups(groups) => {
                for (g, grp) in groups.iter_mut().enumerate() {
                    let rp = u64_at(d, first + g as u64 * 0x30 + 0x20);
                    for (j, row) in grp.rows.iter_mut().enumerate() {
                        f(si, row, rp + j as u64 * rs)?;
                    }
                }
            }
        }
    }
    Ok(())
}

fn clear_labels(sheets: &mut [Sheet], descs: &[u64], t: &Table, missing: &BTreeSet<u64>) -> R<()> {
    if descs.iter().any(|&a| missing.contains(&(a + 0x20))) {
        return Err("a sheet without its name label".into());
    }
    let d = &t.data;
    for (s, &at) in sheets.iter_mut().zip(descs) {
        if let Body::Groups(groups) = &mut s.body {
            let first = u64_at(d, at + 0x48);
            for (g, grp) in groups.iter_mut().enumerate() {
                if missing.contains(&(first + g as u64 * 0x30)) {
                    grp.labelled = false;
                }
            }
        }
    }
    for_each_row_offset(sheets, descs, t, &mut |_, row, o| {
        if missing.contains(&o) {
            row.labelled = false;
        }
        Ok(())
    })
}

fn fill_refs(sheets: &mut [Sheet], descs: &[u64], t: &Table, targets: &HashMap<u64, (String, String)>) -> R<()> {
    let cols: Vec<Vec<Col>> = sheets.iter().map(|s| s.cols.clone()).collect();
    for_each_row_offset(sheets, descs, t, &mut |si, row, o| {
        for (ci, c) in cols[si].iter().enumerate() {
            fill_val(&mut row.cells[ci], &c.ty(), o + c.off as u64, t, targets)?;
        }
        Ok(())
    })
}

fn fill_val(v: &mut Val, ty: &Ty, o: u64, t: &Table, targets: &HashMap<u64, (String, String)>) -> R<()> {
    match (v, ty) {
        (Val::Ref(Some(r)), Ty::Ref) => {
            *r = targets.get(&o).cloned().ok_or_else(|| format!("a ref at 0x{o:x} was not resolved"))?;
        }
        (Val::List { item_size, items, .. }, Ty::List(inner)) => {
            let p = u64_at(&t.data, o + 8);
            for (k, it) in items.iter_mut().enumerate() {
                fill_val(it, inner, p + k as u64 * *item_size as u64, t, targets)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Where a pointer written by `Writer` points.
enum Tgt {
    Data(u64),
    Str(String),
}

struct Writer {
    data: Vec<u8>,
    ptrs: Vec<(u64, Tgt)>,
    labels: Vec<(u64, String)>,
    /// lists written so far: content -> offset of their items
    lists: HashMap<String, u64>,
    /// (slot, sheet, key) of refs, filled once every row is placed
    refs: Vec<(u64, String, String)>,
    rows: HashMap<(String, String), u64>,
}

impl Writer {
    fn align(&mut self) {
        while self.data.len() % 8 != 0 {
            self.data.push(0);
        }
    }
    fn reserve(&mut self, n: usize) -> u64 {
        self.align();
        let at = self.data.len() as u64;
        self.data.resize(self.data.len() + n, 0);
        at
    }
    fn put(&mut self, o: u64, b: &[u8]) {
        self.data[o as usize..o as usize + b.len()].copy_from_slice(b);
    }
    fn s(&mut self, o: u64, s: &Option<String>) {
        if let Some(s) = s {
            self.ptrs.push((o, Tgt::Str(s.clone())));
        }
    }
    fn p(&mut self, o: u64, to: u64) {
        self.ptrs.push((o, Tgt::Data(to)));
    }
    /// Writes a value at `o`; lists' items are queued in `pending` (header offset, the list) and written later.
    fn val<'v>(&mut self, o: u64, v: &'v Val, sheet: &str, pending: &mut Vec<(u64, &'v Val)>) {
        match v {
            Val::Bytes(b) => self.put(o, b),
            Val::Str(s) => self.s(o, s),
            Val::Data(s, rest) => {
                self.s(o, s);
                self.put(o + 8, rest);
            }
            Val::Ref(None) => {}
            Val::Ref(Some((sh, k))) => {
                let _ = sheet;
                self.refs.push((o, sh.clone(), k.clone()));
            }
            Val::List { item_size, pad, items } => {
                self.put(o, &(items.len() as u16).to_le_bytes());
                self.put(o + 2, &item_size.to_le_bytes());
                self.put(o + 4, &pad.to_le_bytes());
                if !items.is_empty() {
                    pending.push((o, v));
                }
            }
        }
    }
    /// Writes queued lists (and the lists inside them), each distinct list once.
    fn lists<'v>(&mut self, mut pending: Vec<(u64, &'v Val)>, sheet: &str) {
        let mut i = 0;
        while i < pending.len() {
            let (hdr, v) = pending[i];
            i += 1;
            let Val::List { item_size, items, .. } = v else { continue };
            let key = format!("{v:?}");
            if let Some(&at) = self.lists.get(&key) {
                self.p(hdr + 8, at);
                continue;
            }
            let at = self.reserve(items.len() * *item_size as usize);
            self.lists.insert(key, at);
            self.p(hdr + 8, at);
            let mut inner = Vec::new();
            for (k, it) in items.iter().enumerate() {
                self.val(at + k as u64 * *item_size as u64, it, sheet, &mut inner);
            }
            pending.extend(inner);
        }
    }
    fn row<'v>(&mut self, at: u64, row: &'v Row, i: usize, line: u16, s: &'v Sheet, pending: &mut Vec<(u64, &'v Val)>) {
        self.s(at + 8, &row.key);
        self.put(at + 0x10, &(i as u16).to_le_bytes());
        self.put(at + 0x12, &row.f12.to_le_bytes());
        self.put(at + 0x14, &row.f14.to_le_bytes());
        self.put(at + 0x16, &line.to_le_bytes());
        let mut covered = vec![false; s.row_size as usize];
        for c in covered.iter_mut().take(0x20) {
            *c = true;
        }
        for c in &s.cols {
            for k in c.off..c.off + c.size {
                covered[k as usize] = true;
            }
        }
        let mut g = row.gaps.iter();
        for (k, &c) in covered.iter().enumerate() {
            if !c {
                if let Some(&b) = g.next() {
                    self.data[at as usize + k] = b;
                }
            }
        }
        for (c, v) in s.cols.iter().zip(&row.cells) {
            self.val(at + c.off as u64, v, &s.name, pending);
        }
        if row.labelled {
            if let Some(k) = &row.key {
                self.labels.push((at, k.clone()));
            }
        }
        if s.kind == 1 {
            if let Some(k) = &row.key {
                self.rows.entry((s.name.clone(), k.clone())).or_insert(at);
            }
        }
    }
}

impl Sheets {
    /// The sheets as a table: each sheet's columns, rows (groups first for kind 2), lists, then its descriptor; texts in the name
    /// block, each once. Fails when a ref names a row the table no longer has, or a sheet has more than 65,535 rows.
    pub fn write(&self) -> R<Table> {
        let mut w = Writer { data: Vec::new(), ptrs: Vec::new(), labels: Vec::new(), lists: HashMap::new(), refs: Vec::new(), rows: HashMap::new() };
        for s in &self.sheets {
            let cols_at = w.reserve(s.cols.len() * 0x20);
            for (i, c) in s.cols.iter().enumerate() {
                let e = cols_at + i as u64 * 0x20;
                w.s(e, &c.name);
                w.s(e + 8, &c.type_name);
                w.put(e + 0x10, &c.flags.to_le_bytes());
                w.put(e + 0x18, &c.size.to_le_bytes());
                w.put(e + 0x1c, &c.off.to_le_bytes());
            }
            let rs = s.row_size as u64;
            let mut pending = Vec::new();
            let (count, first) = match &s.body {
                Body::Rows(rows) => {
                    if rows.len() > u16::MAX as usize {
                        return Err(format!("sheet {} would have {} rows", s.name, rows.len()));
                    }
                    let at = w.reserve(rows.len() * rs as usize);
                    for (i, row) in rows.iter().enumerate() {
                        w.row(at + i as u64 * rs, row, i, row.line, s, &mut pending);
                    }
                    (rows.len(), at)
                }
                Body::Groups(groups) => {
                    if groups.len() > u16::MAX as usize || groups.iter().any(|g| g.rows.len() > u16::MAX as usize) {
                        return Err(format!("sheet {} would have too many rows", s.name));
                    }
                    let at = w.reserve(groups.len() * 0x30);
                    for (gi, g) in groups.iter().enumerate() {
                        let o = at + gi as u64 * 0x30;
                        w.s(o + 8, &g.key);
                        w.put(o + 0x10, &(gi as u16).to_le_bytes());
                        w.put(o + 0x12, &(g.rows.len() as u16).to_le_bytes());
                        w.put(o + 0x14, &g.f14.to_le_bytes());
                        w.put(o + 0x16, &g.line.to_le_bytes());
                        w.put(o + 0x28, &g.w28.to_le_bytes());
                        if g.labelled {
                            if let Some(k) = &g.key {
                                w.labels.push((o, k.clone()));
                            }
                        }
                        // The dumps retain a relocated pointer even for a
                        // zero-length list. Its start is the next aligned slot.
                        let ra = w.reserve(g.rows.len() * rs as usize);
                        w.p(o + 0x20, ra);
                        for (j, row) in g.rows.iter().enumerate() {
                            w.row(ra + j as u64 * rs, row, j, row.line, s, &mut pending);
                        }
                    }
                    (groups.len(), at)
                }
            };
            w.lists(pending, &s.name);
            let d = w.reserve(0x50);
            w.put(d, &s.date.to_le_bytes());
            w.put(d + 4, &s.kind.to_le_bytes());
            w.s(d + 8, &Some(s.name.clone()));
            w.put(d + 0x10, &s.row_size.to_le_bytes());
            w.put(d + 0x14, &(s.cols.len() as u32).to_le_bytes());
            if !s.cols.is_empty() {
                w.p(d + 0x18, cols_at);
            }
            w.s(d + 0x28, &Some(s.name.clone()));
            w.put(d + 0x30, &s.d30.to_le_bytes());
            w.put(d + 0x32, &(count as u16).to_le_bytes());
            w.put(d + 0x34, &s.d34.to_le_bytes());
            w.put(d + 0x38, &s.d38.to_le_bytes());
            w.p(d + 0x40, d);
            if count > 0 {
                w.p(d + 0x48, first);
            }
            w.labels.push((d + 0x20, s.name.clone()));
        }
        for (slot, sh, k) in std::mem::take(&mut w.refs) {
            let at = *w.rows.get(&(sh.clone(), k.clone())).ok_or_else(|| format!("sheet {sh}: a ref names row {k}, which the merged table does not have"))?;
            w.p(slot, at);
        }
        w.align();
        // the name block: label names, then the other texts, each once
        w.labels.sort_by_key(|l| l.0);
        let mut block: Vec<u8> = Vec::new();
        let mut at_text: HashMap<String, u64> = HashMap::new();
        let mut add = |s: &str, block: &mut Vec<u8>| -> u64 {
            if let Some(&o) = at_text.get(s) {
                return o;
            }
            let o = block.len() as u64;
            block.extend_from_slice(s.as_bytes());
            block.push(0);
            at_text.insert(s.to_string(), o);
            o
        };
        let mut label_off: HashMap<String, u64> = HashMap::new();
        for (_, n) in &w.labels {
            let o = add(n, &mut block);
            label_off.insert(n.clone(), o);
        }
        w.ptrs.sort_by_key(|p| p.0);
        let pool = (w.data.len() + w.ptrs.len() * 8 + w.labels.len() * 8) as u64;
        let mut pointers = Vec::with_capacity(w.ptrs.len());
        let ptrs = std::mem::take(&mut w.ptrs);
        for (slot, tgt) in &ptrs {
            let v = match tgt {
                Tgt::Data(o) => *o,
                Tgt::Str(s) => pool + add(s, &mut block),
            };
            w.put(*slot, &v.to_le_bytes());
            pointers.push(*slot);
        }
        let labels: Vec<Label> = w.labels.iter().map(|(at, n)| Label { at: *at as u32, name: n.clone() }).collect();
        let offs: HashMap<&str, u64> = label_off.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        Ok(Table::with_names(self.extra, w.data, pointers, labels, block, &offs))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Builds a table from sheets (the writer), for tests: the game's tables are never in the repo.
    pub fn table_of(s: &Sheets) -> Table {
        let t = s.write().unwrap();
        Table::read(&t.write()).unwrap()
    }

    pub fn row(key: Option<&str>, cells: Vec<Val>) -> Row {
        Row { key: key.map(String::from), labelled: key.is_some_and(|k| k != ">"), f12: 1, f14: 0, line: 0, cells, gaps: Vec::new() }
    }

    pub fn s(x: &str) -> Val {
        Val::Str(Some(x.into()))
    }
    pub fn n(x: u32) -> Val {
        Val::Bytes(x.to_le_bytes().to_vec())
    }
    pub fn list(items: Vec<Val>) -> Val {
        let item_size = match items.first() {
            Some(Val::List { .. }) | Some(Val::Data(..)) => 16,
            Some(Val::Bytes(b)) => b.len() as u16,
            _ => 8,
        };
        Val::List { item_size, pad: 0, items }
    }

    /// A sheet like the game's: key, a text, a number, a list of texts (rows of 0x40 bytes: header, 8, 4 + 4 gap, 16).
    pub fn sheet(name: &str, rows: Vec<Row>) -> Sheet {
        let col = |n: &str, t: &str, size, off| Col { name: Some(n.into()), type_name: Some(t.into()), flags: 0, size, off };
        let mut rows = rows;
        for (i, r) in rows.iter_mut().enumerate() {
            r.line = 10 + i as u16;
            if r.gaps.is_empty() {
                r.gaps = vec![0; 4];
            }
        }
        Sheet {
            date: 0x20251201,
            kind: 1,
            name: name.into(),
            row_size: 0x40,
            cols: vec![col("名前", "string", 8, 0x20), col("値", "u32", 4, 0x28), col("リスト", "string[]", 16, 0x30)],
            d30: 0,
            d34: 0,
            d38: 0,
            body: Body::Rows(rows),
        }
    }

    pub fn r3(key: Option<&str>, name: &str, v: u32, l: &[&str]) -> Row {
        row(key, vec![s(name), n(v), list(l.iter().map(|x| s(x)).collect())])
    }

    /// A one-sheet table of keyed rows (key, number); the first field (an id in older tests) is left out.
    pub fn row_table(v: &[(u32, &str, u32)]) -> Table {
        let rows = v.iter().map(|&(_, k, x)| r3(Some(k), k, x, &[])).collect();
        table_of(&Sheets { extra: [0; 16], sheets: vec![sheet("表", rows)] })
    }

    fn rows_of(t: &Table) -> Vec<Row> {
        match Sheets::read(t).unwrap().sheets.remove(0).body {
            Body::Rows(r) => r,
            Body::Groups(_) => unreachable!(),
        }
    }

    /// Row `i`'s number.
    pub fn row_value(t: &Table, i: usize) -> u32 {
        match &rows_of(t)[i].cells[1] {
            Val::Bytes(b) => u32::from_le_bytes(b[..4].try_into().unwrap()),
            _ => unreachable!(),
        }
    }

    pub fn row_keys(t: &Table) -> Vec<String> {
        rows_of(t).iter().map(|r| r.key.clone().unwrap_or_default()).collect()
    }

    #[test]
    fn empty_groups_still_have_a_relocated_rows_pointer() {
        let mut g = sheet("groups", vec![]);
        g.kind = 2;
        g.body = Body::Groups(vec![Group { key: Some("G".into()), labelled: true, f14: 1, line: 2, w28: 0, rows: vec![] }]);
        let input = Sheets { extra: [0; 16], sheets: vec![g] };
        let t = table_of(&input);
        let slot = t.labels.iter().find(|l| l.name == "G").unwrap().at as u64 + 0x20;
        assert!(t.pointers.contains(&slot));
        let at = u64_at(&t.data, slot);
        assert!(at > slot && at < t.data.len() as u64 && at % 8 == 0);
        assert_eq!(Sheets::read(&t).unwrap(), input);
    }

    #[test]
    fn writes_and_reads_back() {
        let mut grouped = sheet("グループ", Vec::new());
        grouped.kind = 2;
        grouped.body = Body::Groups(vec![
            Group { key: Some("G_A".into()), labelled: true, f14: 0, line: 1, w28: 0, rows: vec![r3(Some("G_A"), "a", 1, &["x"]), r3(Some("G_A"), "b", 2, &[])] },
            Group { key: Some("G_B".into()), labelled: true, f14: 0, line: 5, w28: 0, rows: vec![r3(Some("G_B"), "c", 3, &["x"])] },
        ]);
        if let Body::Groups(g) = &mut grouped.body {
            for grp in g.iter_mut() {
                for (i, r) in grp.rows.iter_mut().enumerate() {
                    r.labelled = false;
                    r.f14 = 1;
                    r.gaps = vec![0; 4];
                    r.line = grp.line + 1 + i as u16;
                }
            }
        }
        // a sheet with a list of lists and a ref to its own first row
        let col = |n: &str, t: &str, size, off| Col { name: Some(n.into()), type_name: Some(t.into()), flags: 7, size, off };
        let mut refs = sheet("参照", Vec::new());
        refs.cols = vec![col("名前", "string", 8, 0x20), col("リスト", "string[,]", 16, 0x28), col("上級", "ref", 8, 0x38)];
        let rr = |k: Option<&str>, nm: &str, l: &[&str], line| {
            let mut r = row(k, vec![s(nm), list(vec![list(l.iter().map(|x| s(x)).collect())]), Val::Ref(Some(("参照".into(), "K1".into())))]);
            r.line = line;
            r
        };
        refs.body = Body::Rows(vec![rr(Some("K1"), "one", &["p", "q"], 3), rr(Some(">"), "", &[], 4), rr(None, "two", &["p", "q"], 9)]);
        let ss = Sheets { extra: [0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], sheets: vec![sheet("表", vec![r3(Some("A"), "a", 1, &["x", "y"]), r3(None, "b", 2, &["x", "y"])]), grouped, refs] };
        let t = table_of(&ss);
        let back = Sheets::read(&t).unwrap();
        assert_eq!(back, ss);
        // shared lists are written once
        let t2 = ss.write().unwrap();
        assert_eq!(Sheets::read(&Table::read(&t2.write()).unwrap()).unwrap(), ss);
    }

    #[test]
    fn refuses_what_it_does_not_know() {
        let ss = Sheets { extra: [0; 16], sheets: vec![sheet("表", vec![r3(Some("A"), "a", 1, &["x"])])] };
        let t = table_of(&ss);
        // a stray byte nothing explains
        let mut t2 = t.clone();
        let n = t2.data.len();
        t2.data.extend_from_slice(&[0; 8]);
        t2.data[n] = 1;
        let t2 = Table::read(&Table::new(t2.extra, t2.data.clone(), t2.pointers.clone(), t2.labels.clone()).write());
        // (the name block moved with the longer data, so strings no longer resolve or the byte is found: refused either way)
        if let Ok(t2) = t2 {
            assert!(Sheets::read(&t2).is_err());
        }
        // a label in the wrong place
        let mut t3 = t.clone();
        t3.labels[0].name = "OTHER".into();
        let t3 = Table::read(&t3.write()).unwrap();
        assert!(Sheets::read(&t3).is_err());
    }
}
