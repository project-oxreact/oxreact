// SPDX-License-Identifier: MIT
//! Typed string pools (roadmap M6: SVG paths, CSS declarations and static
//! paint resources, each measured on its own).
//!
//! A pool entry is constant text in the module. A sender that finds a batch
//! string equal to an entry, at an operand of the entry's kind, names the
//! entry instead of sending the text (see [`super::encode_compact`]). The
//! receiver puts the text back, so the mirror sees the same batch. Which
//! operands each kind may name:
//!
//! | Kind | Operand |
//! | --- | --- |
//! | SVG path | SET_ATTR `d` |
//! | Declaration | SET_STYLE value of the entry's property |
//! | Declaration list | SET_ATTR `style` |
//! | Stylesheet | SHEET_INSERT rule text |
//! | Font face | FONT_FACE descriptor |
//! | URL | SET_ATTR `src`, `href`, `srcset`, `poster`, `xlink:href` |
//!
//! Strings shorter than [`MIN_UNITS`] are never pooled: a reference costs
//! eight bytes.

use std::collections::HashMap;

use oxreact_types::journal::{AtomKind, Opcode, Record};
use oxreact_types::uiir::{
    Module, NO_NAME, PoolCategory, PoolEntry, PoolKind, UiirError, ValidModule,
};

use crate::StringTable;

/// Strings shorter than this many UTF-16 units are not worth a reference.
pub const MIN_UNITS: usize = 5;

/// Which pool categories a sender uses. Each can be switched on alone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PoolCategories {
    pub svg_paths: bool,
    pub styles: bool,
    pub resources: bool,
}

impl PoolCategories {
    pub const NONE: Self = Self {
        svg_paths: false,
        styles: false,
        resources: false,
    };
    pub const ALL: Self = Self {
        svg_paths: true,
        styles: true,
        resources: true,
    };

    pub fn only(category: PoolCategory) -> Self {
        let mut set = Self::NONE;
        set.set(category, true);
        set
    }

    pub fn contains(self, category: PoolCategory) -> bool {
        match category {
            PoolCategory::SvgPaths => self.svg_paths,
            PoolCategory::Styles => self.styles,
            PoolCategory::Resources => self.resources,
        }
    }

    pub fn set(&mut self, category: PoolCategory, on: bool) {
        match category {
            PoolCategory::SvgPaths => self.svg_paths = on,
            PoolCategory::Styles => self.styles = on,
            PoolCategory::Resources => self.resources = on,
        }
    }

    pub fn any(self) -> bool {
        self.svg_paths || self.styles || self.resources
    }
}

/// Counts for one category.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PoolCounts {
    /// Strings at an operand of this category, long enough to pool.
    pub candidates: u64,
    pub candidate_units: u64,
    /// Strings sent by reference.
    pub pooled: u64,
    pub pooled_units: u64,
}

/// Counts per category, in [`PoolCategory`] order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PoolStats {
    pub categories: [PoolCounts; 3],
}

impl PoolStats {
    pub fn get(&self, category: PoolCategory) -> &PoolCounts {
        &self.categories[category as usize]
    }

    fn get_mut(&mut self, category: PoolCategory) -> &mut PoolCounts {
        &mut self.categories[category as usize]
    }

    pub fn add(&mut self, other: &PoolStats) {
        for (a, b) in self.categories.iter_mut().zip(&other.categories) {
            a.candidates += b.candidates;
            a.candidate_units += b.candidate_units;
            a.pooled += b.pooled;
            a.pooled_units += b.pooled_units;
        }
    }
}

/// A filter before an exact comparison: FNV-1a over the length and at most
/// the first and last 32 units, so a long stylesheet costs no more to look
/// up than a short value.
fn hash(units: &[[u8; 2]]) -> u64 {
    const SAMPLE: usize = 32;
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |value: u64| {
        h ^= value;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    };
    mix(units.len() as u64);
    let (head, tail) = if units.len() <= 2 * SAMPLE {
        (units, &[][..])
    } else {
        (&units[..SAMPLE], &units[units.len() - SAMPLE..])
    };
    for unit in head.iter().chain(tail) {
        mix(u64::from(u16::from_le_bytes(*unit)));
    }
    h
}

fn le(text: &[u16]) -> Box<[[u8; 2]]> {
    text.iter().map(|u| u.to_le_bytes()).collect()
}

/// The pool kind an operand position may name, from the record and the
/// text of its atom operand. Returns the operand index and the kind.
pub fn pool_operand(record: &Record, atom: Option<&[u16]>) -> Option<(usize, PoolKind)> {
    let name_is =
        |name: &str| atom.is_some_and(|text| text.iter().copied().eq(name.encode_utf16()));
    match record.op {
        Opcode::SetAttr => {
            if name_is("d") {
                Some((2, PoolKind::SvgPath))
            } else if name_is("style") {
                Some((2, PoolKind::DeclarationList))
            } else if ["src", "href", "srcset", "poster", "xlink:href"]
                .iter()
                .any(|name| name_is(name))
                || atom.is_some_and(qualified_href)
            {
                Some((2, PoolKind::Url))
            } else {
                None
            }
        }
        Opcode::SetStyle => Some((2, PoolKind::Declaration)),
        Opcode::SheetInsert => Some((2, PoolKind::StyleSheet)),
        Opcode::FontFace => Some((2, PoolKind::FontFace)),
        _ => None,
    }
}

/// A qualified attribute whose local name is `href`, such as `xlink:href`.
fn qualified_href(text: &[u16]) -> bool {
    text.iter().rposition(|&u| u == 0).is_some_and(|zero| {
        let local = &text[zero + 1..];
        let name = local
            .iter()
            .rposition(|&u| u == u16::from(b':'))
            .map_or(local, |colon| &local[colon + 1..]);
        name.iter().copied().eq("href".encode_utf16())
    })
}

/// The atom kind and text of an atom id in the batch's document.
pub type AtomText<'a> = &'a dyn Fn(u32) -> Option<(AtomKind, &'a [u16])>;

/// A sender's per-document cache of each attribute or property atom's pool
/// operand kind, so a record costs one lookup. Only eligibility depends on
/// it: a string is sent by reference only when its text equals the entry.
#[derive(Debug, Default)]
pub struct PoolScratch {
    /// By atom id: 0 unknown, 1 no pool, otherwise 2 + PoolKind.
    kinds: Vec<u8>,
}

const CACHED_ATOMS: usize = 1 << 16;

impl PoolScratch {
    fn kind(&mut self, record: &Record, atom: AtomText<'_>) -> Option<(usize, PoolKind)> {
        if !matches!(record.op, Opcode::SetAttr | Opcode::SetStyle) {
            return pool_operand(record, None);
        }
        let id = record.b as usize;
        if let Some(&cached) = self.kinds.get(id)
            && cached != 0
        {
            return PoolKind::from_raw(u16::from(cached) - 2).map(|kind| (2, kind));
        }
        let found = pool_operand(record, atom(record.b).map(|(_, text)| text));
        if id < CACHED_ATOMS {
            if self.kinds.len() <= id {
                self.kinds.resize(id + 1, 0);
            }
            self.kinds[id] = found.map_or(1, |(_, kind)| 2 + kind as u8);
        }
        found
    }
}

/// One pool entry in a [`PoolIndex`].
#[derive(Debug)]
struct IndexEntry {
    string: u32,
    kind: PoolKind,
    property: Option<Box<[u16]>>,
}

/// A candidate pool entry: a kind, a declaration's property, and the text.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PoolCandidate {
    pub kind: PoolKind,
    pub property: Option<Vec<u16>>,
    pub text: Vec<u16>,
}

/// A candidate [`add_pools`] left out, with the syntax check's reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RejectedEntry {
    pub kind: PoolKind,
    /// The text that failed, lossily decoded, for a report.
    pub text: String,
    pub reason: &'static str,
}

/// A module's pools, indexed for a sender.
#[derive(Debug, Default)]
pub struct PoolIndex {
    /// Text hash to (module string, kind, property text).
    entries: HashMap<u64, Vec<IndexEntry>>,
    /// Every entry's length in units: most strings fail this before hashing.
    lengths: std::collections::HashSet<usize>,
    strings_le: Vec<Box<[[u8; 2]]>>,
}

impl PoolIndex {
    pub fn new(module: &ValidModule) -> Self {
        let strings = &module.module().strings;
        let mut entries: HashMap<u64, Vec<_>> = HashMap::new();
        let mut lengths = std::collections::HashSet::new();
        for pool in module.pools() {
            let text = &strings[pool.string as usize];
            let property = (pool.property != NO_NAME)
                .then(|| strings[pool.property as usize].clone().into_boxed_slice());
            entries
                .entry(hash(&le(text)))
                .or_default()
                .push(IndexEntry {
                    string: pool.string,
                    kind: pool.kind,
                    property,
                });
            lengths.insert(text.len());
        }
        Self {
            entries,
            lengths,
            strings_le: strings.iter().map(|s| le(s)).collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Finds the batch strings this sender may send by reference: `(batch
    /// string index, module string index)` in ascending order, each once.
    #[allow(clippy::too_many_arguments)]
    pub fn assign(
        &self,
        records: &[Record],
        strings: StringTable<'_>,
        atom: AtomText<'_>,
        enabled: PoolCategories,
        scratch: &mut PoolScratch,
        stats: &mut PoolStats,
        out: &mut Vec<(u32, u32)>,
    ) {
        out.clear();
        if !enabled.any() || self.entries.is_empty() {
            return;
        }
        for record in records {
            let Some((operand, kind)) = scratch.kind(record, atom) else {
                continue;
            };
            let category = kind.category();
            if !enabled.contains(category) {
                continue;
            }
            let index = [record.a, record.b, record.c][operand];
            let Some(text) = strings.get(index) else {
                continue;
            };
            let units = text.le_units();
            if units.len() < MIN_UNITS {
                continue;
            }
            let counts = stats.get_mut(category);
            counts.candidates += 1;
            counts.candidate_units += units.len() as u64;
            if !self.lengths.contains(&units.len()) {
                continue;
            }
            let Some(candidates) = self.entries.get(&hash(units)) else {
                continue;
            };
            let found = candidates.iter().find(|entry| {
                entry.kind == kind
                    && *self.strings_le[entry.string as usize] == *units
                    && match &entry.property {
                        None => true,
                        Some(property) => {
                            atom(record.b).is_some_and(|(_, name)| **property == *name)
                        }
                    }
            });
            if let Some(entry) = found {
                counts.pooled += 1;
                counts.pooled_units += units.len() as u64;
                out.push((index, entry.string));
            }
        }
        out.sort_unstable();
        out.dedup_by_key(|(index, _)| *index);
    }
}

/// Collects pool candidates from training traces: strings at pool operands
/// that repeat, and constants found in the app's build output.
#[derive(Debug, Default)]
pub struct PoolTrainer {
    seen: HashMap<PoolCandidate, u32>,
}

impl PoolTrainer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Learns one validated batch. `atom` resolves the batch's atom ids.
    pub fn add_batch(&mut self, records: &[Record], strings: StringTable<'_>, atom: AtomText<'_>) {
        for record in records {
            let name = match record.op {
                Opcode::SetAttr | Opcode::SetStyle => atom(record.b).map(|(_, text)| text),
                _ => None,
            };
            let Some((operand, kind)) = pool_operand(record, name) else {
                continue;
            };
            let index = [record.a, record.b, record.c][operand];
            let Some(text) = strings.get(index) else {
                continue;
            };
            if text.le_units().len() < MIN_UNITS {
                continue;
            }
            let property = (kind == PoolKind::Declaration).then(|| name.unwrap_or(&[]).to_vec());
            *self
                .seen
                .entry(PoolCandidate {
                    kind,
                    property,
                    text: text.units().collect(),
                })
                .or_default() += 1;
        }
    }

    /// Adds a candidate found at build time, such as an SVG path literal in
    /// the app's code, as if it had been seen `count` times.
    pub fn add_static(&mut self, kind: PoolKind, text: &[u16], count: u32) {
        if text.len() >= MIN_UNITS {
            *self
                .seen
                .entry(PoolCandidate {
                    kind,
                    property: None,
                    text: text.to_vec(),
                })
                .or_default() += count;
        }
    }

    /// Candidates seen at least `min_count(kind)` times, in categories
    /// `enabled`, up to `max_units` of text, most valuable (count × length)
    /// first. A kind an app loads once per launch, such as a font face or a
    /// stylesheet, can be pooled after one sighting: a held-out trace then
    /// shows whether it is the same in every launch.
    pub fn candidates(
        &self,
        min_count: impl Fn(PoolKind) -> u32,
        max_units: usize,
        enabled: PoolCategories,
    ) -> Vec<PoolCandidate> {
        let mut list: Vec<(&PoolCandidate, u32)> = self
            .seen
            .iter()
            .filter(|(candidate, count)| {
                **count >= min_count(candidate.kind).max(1)
                    && enabled.contains(candidate.kind.category())
            })
            .map(|(candidate, count)| (candidate, *count))
            .collect();
        let value = |(candidate, count): &(&PoolCandidate, u32)| {
            u64::from(*count) * candidate.text.len() as u64
        };
        list.sort_by(|a, b| value(b).cmp(&value(a)).then_with(|| a.0.cmp(b.0)));
        let mut units = 0;
        let mut out = Vec::new();
        for (candidate, _) in list {
            if units + candidate.text.len() > max_units {
                continue;
            }
            units += candidate.text.len();
            out.push(candidate.clone());
        }
        out
    }
}

/// Adds pool entries to a module. Entries whose text fails its kind's syntax
/// are left out and returned with the reason.
pub fn add_pools(
    module: ValidModule,
    entries: &[PoolCandidate],
) -> Result<(ValidModule, Vec<RejectedEntry>), UiirError> {
    let mut module: Module = module.into_module();
    let mut index: HashMap<Vec<u16>, u32> = module
        .strings
        .iter()
        .enumerate()
        .map(|(i, s)| (s.clone(), i as u32))
        .collect();
    let mut intern = |module: &mut Module, text: &[u16]| {
        *index.entry(text.to_vec()).or_insert_with(|| {
            module.strings.push(text.to_vec());
            module.strings.len() as u32 - 1
        })
    };
    let mut rejected = Vec::new();
    for PoolCandidate {
        kind,
        property,
        text,
    } in entries
    {
        let reject = |text: &[u16], reason| RejectedEntry {
            kind: *kind,
            text: String::from_utf16_lossy(text),
            reason,
        };
        if let Err(reason) = kind.check(text) {
            rejected.push(reject(text, reason));
            continue;
        }
        if let Some(name) = property
            && let Err(reason) = oxreact_types::uiir::syntax::css_property(name)
        {
            rejected.push(reject(name, reason));
            continue;
        }
        let string = intern(&mut module, text);
        let property = property
            .as_ref()
            .map_or(NO_NAME, |name| intern(&mut module, name));
        let entry = PoolEntry {
            kind: *kind,
            string,
            property,
        };
        if !module.pools.contains(&entry) {
            module.pools.push(entry);
        }
    }
    Ok((module.validate()?, rejected))
}

/// SVG path data written as string literals in built JavaScript: the
/// compile-time source of the SVG path pool. Scans `'…'`, `"…"` and
/// template literals without substitutions, and keeps those that parse as
/// path data with at least two commands.
pub fn scan_svg_paths(js: &str) -> Vec<Vec<u16>> {
    let bytes = js.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let quote = bytes[i];
        if !matches!(quote, b'"' | b'\'' | b'`') {
            i += 1;
            continue;
        }
        let start = i + 1;
        let mut j = start;
        let mut plain = true;
        while j < bytes.len() && bytes[j] != quote {
            match bytes[j] {
                b'\\' => {
                    plain = false;
                    j += 1;
                }
                b'\n' if quote != b'`' => break,
                b'$' if quote == b'`' && bytes.get(j + 1) == Some(&b'{') => plain = false,
                _ => {}
            }
            j += 1;
        }
        if j >= bytes.len() || bytes[j] != quote {
            i = start;
            continue;
        }
        let literal = &js[start..j];
        if plain
            && literal.len() >= 8
            && literal.starts_with(['M', 'm'])
            && literal
                .bytes()
                .all(|b| b.is_ascii_digit() || b" ,.-+eEMmZzLlHhVvCcSsQqTtAa\n\t".contains(&b))
        {
            let units: Vec<u16> = literal.encode_utf16().collect();
            if oxreact_types::uiir::syntax::svg_path(&units).is_ok_and(|commands| commands >= 2) {
                out.push(units);
            }
        }
        i = j + 1;
    }
    out.sort_unstable();
    out.dedup();
    out
}
