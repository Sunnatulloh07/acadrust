//! Read-time snapshot of every DWG record, for saving an edited drawing
//! without re-encoding the records that were not touched.
//!
//! With [`crate::DwgReadOptions::capture_raw_records`] the reader keeps each
//! record's source bytes (`raw_records`) and, here, the semantic value the
//! record decoded to. A save with
//! [`crate::DwgWriteOptions::preserve_unchanged_records`] copies a record's
//! bytes only when its value now equals that snapshot, so an edit changes the
//! records it touches and nothing else.
use super::{CadDocument, SeededMap};
use crate::entities::EntityType;
use crate::objects::ObjectType;
use crate::tables::{
    AppId, BlockRecord, DimStyle, Layer, LineType, TextStyle, Ucs, VPort, View, VxTableRecord,
};
use crate::types::{DxfVersion, Handle};
use std::collections::HashSet;
use std::sync::Arc;

#[cfg(test)]
mod tests;

/// Mutable entity access detaches the Arc. While it is shared, even a
/// non-reflexive field (e.g. a NaN MTEXT extent) is guaranteed unchanged.
#[derive(Debug, Clone)]
pub(crate) struct SnapshotEntity(Arc<EntityType>);

impl PartialEq for SnapshotEntity {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0 == other.0
    }
}

/// The value one record decoded to.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum RecordValue {
    Entity(SnapshotEntity),
    Object(Box<ObjectType>),
    Layer(Box<Layer>),
    TextStyle(Box<TextStyle>),
    LineType(Box<LineType>),
    View(Box<View>),
    Ucs(Box<Ucs>),
    VPort(Box<VPort>),
    Vx(Box<VxTableRecord>),
    AppId(Box<AppId>),
    DimStyle(Box<DimStyle>),
    BlockRecord(Box<BlockRecord>),
    /// BLOCK and ENDBLK each depend on the owner and their own marker data.
    Marker(Handle, Option<String>, Option<SnapshotEntity>),
    /// A table control record: the handles of the entries it lists.
    Control(Vec<u64>),
}

/// What a record carries that the document keeps outside the value itself.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct RecordSide {
    eed: Option<Vec<(u64, Vec<u8>)>>,
    xdata: Option<crate::xdata::ExtendedData>,
    xdictionary: Option<Handle>,
    reactors: Option<Vec<Handle>>,
    // R13–R2000 store neighboring handles in each entity record.
    links: Option<(Handle, Handle)>,
}

#[derive(Debug, Clone)]
pub(crate) struct RecordSnapshot(RecordValue, RecordSide);

fn reflexive_eq<T: PartialEq + std::fmt::Debug>(a: &T, b: &T) -> bool {
    if a == b {
        return true;
    }
    // A NaN in an object, table record, or side-car XDATA makes `==`
    // non-reflexive even when untouched; compare formatted snapshots only when
    // `a` itself is non-reflexive.
    #[expect(clippy::eq_op, reason = "detects NaN fields in an unchanged snapshot")]
    let non_reflexive = a != a;
    non_reflexive && format!("{a:?}") == format!("{b:?}")
}

fn format_value_for_reflexive_eq(value: &RecordValue) -> String {
    let strip = |entity: &EntityType| {
        let mut copy = entity.clone();
        copy.common_mut().raw_record = None;
        if let EntityType::Insert(insert) = &mut copy {
            for att in &mut insert.attributes {
                att.common.raw_record = None;
            }
        }
        copy
    };
    match value {
        RecordValue::Entity(SnapshotEntity(entity)) => format!("{:?}", strip(entity)),
        RecordValue::Marker(owner, name, Some(SnapshotEntity(entity))) => {
            format!("Marker({owner:?}, {name:?}, {:?})", strip(entity))
        }
        other => format!("{other:?}"),
    }
}

fn reflexive_value_eq(a: &RecordValue, b: &RecordValue) -> bool {
    if a == b {
        return true;
    }
    // `SnapshotEntity::eq` short-circuits on `Arc::ptr_eq`, so `a != a` would
    // be `false` even when an entity contains NaN; inspect the inner entity
    // directly when the Arc was detached without modifying any value.
    #[expect(clippy::eq_op, reason = "detects NaN fields in an unchanged snapshot")]
    let non_reflexive = match a {
        RecordValue::Entity(SnapshotEntity(entity)) => entity.as_ref() != entity.as_ref(),
        RecordValue::Marker(_, _, Some(SnapshotEntity(entity))) => {
            entity.as_ref() != entity.as_ref()
        }
        other => other != other,
    };
    non_reflexive && format_value_for_reflexive_eq(a) == format_value_for_reflexive_eq(b)
}

impl PartialEq for RecordSnapshot {
    fn eq(&self, other: &Self) -> bool {
        reflexive_value_eq(&self.0, &other.0) && reflexive_eq(&self.1, &other.1)
    }
}

impl CadDocument {
    /// Index INSERT and TABLE references for the block header's reverse links.
    pub(crate) fn build_block_users(&self) -> std::collections::HashMap<Handle, Vec<Handle>> {
        let mut users: std::collections::HashMap<Handle, Vec<Handle>> =
            std::collections::HashMap::new();
        for entity in self.entities() {
            let record = match entity {
                EntityType::Insert(insert) => {
                    self.block_records.get(&insert.block_name).map(|r| r.handle)
                }
                EntityType::Table(table) => table
                    .block_record_handle
                    .or_else(|| self.block_records.get(&table.block_name).map(|r| r.handle)),
                _ => None,
            };
            if let Some(record) = record.filter(|h| !h.is_null()) {
                users
                    .entry(record)
                    .or_default()
                    .push(entity.common().handle);
            }
        }
        #[expect(
            clippy::iter_over_hash_type,
            reason = "each value is changed on its own"
        )]
        for list in users.values_mut() {
            list.sort();
        }
        users
    }

    pub(crate) fn block_insert_handles(
        &self,
        record: &BlockRecord,
        users: &std::collections::HashMap<Handle, Vec<Handle>>,
    ) -> Vec<Handle> {
        let mut out: Vec<Handle> = record
            .insert_handles
            .iter()
            .copied()
            .filter(|h| self.get_entity(*h).is_some())
            .collect();
        for h in users.get(&record.handle).into_iter().flatten() {
            if !out.contains(h) {
                out.push(*h);
            }
        }
        out
    }

    /// The entity handles a block record's header lists: its live entities,
    /// in source order while that still matches the live set. Empty for an
    /// external reference.
    pub(crate) fn block_header_entity_handles(
        &self,
        record: &BlockRecord,
        live: &[Handle],
    ) -> Vec<Handle> {
        if record.flags.is_xref || record.flags.is_xref_overlay {
            return Vec::new();
        }
        match self.block_entity_handles.get(&record.handle) {
            Some(source) => {
                let valid: HashSet<u64> = live.iter().map(|h| h.value()).collect();
                let mut kept: Vec<Handle> = source
                    .iter()
                    .copied()
                    .filter(|h| valid.contains(&h.value()))
                    .collect();
                if kept.len() != live.len() {
                    let in_kept: HashSet<u64> = kept.iter().map(|h| h.value()).collect();
                    for &handle in live {
                        if !in_kept.contains(&handle.value()) {
                            kept.push(handle);
                        }
                    }
                }
                kept
            }
            None => live.to_vec(),
        }
    }

    /// Every record the document would write, by handle, with its value.
    fn record_values(&self) -> SeededMap<u64, RecordSnapshot> {
        let mut out: SeededMap<u64, RecordSnapshot> = SeededMap::default();
        let mut put = |handle: Handle, value: RecordValue| {
            if handle.is_null() {
                return;
            }
            let side = RecordSide {
                eed: self.eed_by_handle.get(&handle).cloned(),
                xdata: self.object_xdata.get(&handle).cloned(),
                xdictionary: self.xdic_by_handle.get(&handle).copied(),
                reactors: self.reactors_by_handle.get(&handle).cloned(),
                links: None,
            };
            out.insert(handle.value(), RecordSnapshot(value, side));
        };
        // Mutable entity access uses Arc::make_mut, so the snapshot can share
        // the existing allocation until the first edit.
        for entity in &self.entities {
            if matches!(
                entity.as_ref(),
                EntityType::Block(_) | EntityType::BlockEnd(_)
            ) {
                continue;
            }
            put(
                entity.common().handle,
                RecordValue::Entity(SnapshotEntity(Arc::clone(entity))),
            );
        }
        #[expect(clippy::iter_over_hash_type, reason = "builds a handle index")]
        for (handle, object) in &self.objects {
            if !self.is_unwritten_object(object) {
                put(*handle, RecordValue::Object(Box::new(object.clone())));
            }
        }
        let control = |mut handles: Vec<u64>| {
            handles.sort_unstable();
            RecordValue::Control(handles)
        };
        macro_rules! table {
            ($table:expr, $variant:ident) => {
                put(
                    $table.handle(),
                    control($table.iter().map(|e| e.handle.value()).collect()),
                );
                for entry in $table.iter() {
                    put(entry.handle, RecordValue::$variant(Box::new(entry.clone())));
                }
            };
        }
        table!(self.layers, Layer);
        table!(self.text_styles, TextStyle);
        table!(self.line_types, LineType);
        table!(self.views, View);
        table!(self.ucss, Ucs);
        table!(self.vports, VPort);
        table!(self.vx_table, Vx);
        table!(self.app_ids, AppId);
        table!(self.dim_styles, DimStyle);
        put(
            self.block_records.handle(),
            control(
                self.block_records
                    .iter()
                    .map(|e| e.handle.value())
                    .collect(),
            ),
        );
        let users = self.build_block_users();
        for record in self.block_records.iter() {
            let mut header = Box::new(record.clone());
            header
                .entity_handles
                .retain(|h| self.entity_index.contains_key(h));
            header.entity_handles =
                self.block_header_entity_handles(record, &header.entity_handles);
            header.insert_handles = self.block_insert_handles(record, &users);
            put(record.handle, RecordValue::BlockRecord(header));
            for (h, name) in [
                (record.block_entity_handle, Some(record.name.clone())),
                (record.block_end_handle, None),
            ] {
                let marker = self
                    .entity_index
                    .get(&h)
                    .map(|&i| SnapshotEntity(Arc::clone(&self.entities[i])));
                put(h, RecordValue::Marker(record.handle, name, marker));
            }
        }
        if self.version < DxfVersion::AC1018 {
            for record in self.block_records.iter() {
                let mut live = record
                    .entity_handles
                    .iter()
                    .copied()
                    .filter(|h| self.entity_index.contains_key(h))
                    .peekable();
                let mut prev = Handle::NULL;
                while let Some(handle) = live.next() {
                    if let Some(RecordSnapshot(_, side)) = out.get_mut(&handle.value()) {
                        let next = live.peek().copied().unwrap_or(Handle::NULL);
                        side.links = Some((prev, next));
                    }
                    prev = handle;
                }
            }
        }
        out
    }

    /// Keep what every record decodes to, for a later
    /// [`unchanged_raw_records`](Self::unchanged_raw_records).
    pub(crate) fn capture_record_snapshots(&mut self) {
        self.record_snapshots = self.record_values();
    }

    /// Handles of the captured records that a save for `target` may copy as
    /// they are: the record was written for `target`, still exists, still
    /// decodes to what it did at read time, and names no record that is gone.
    pub(crate) fn unchanged_raw_records(&self, target: DxfVersion) -> HashSet<u64> {
        self.classify_raw_records(target).0
    }

    /// Partition `self.raw_records` into the handles that can be copied
    /// verbatim for `target` and the reason each excluded handle cannot be.
    pub(crate) fn classify_raw_records(
        &self,
        target: DxfVersion,
    ) -> (
        HashSet<u64>,
        std::collections::HashMap<u64, crate::io::dwg::DwgEncodeReason>,
    ) {
        use crate::io::dwg::DwgEncodeReason;

        let now = self.record_values();
        let gone = |h: &Handle| {
            !h.is_null()
                && self.record_snapshots.contains_key(&h.value())
                && !now.contains_key(&h.value())
        };
        let mut keep = HashSet::new();
        let mut reasons = std::collections::HashMap::new();
        #[expect(clippy::iter_over_hash_type, reason = "builds a set and map")]
        for (&handle, (_, raw)) in &self.raw_records {
            if raw.version != target {
                reasons.insert(handle, DwgEncodeReason::Version);
                continue;
            }
            if self.raw_record_owners.contains_key(&handle) {
                // Folded child records follow their parent below.
                continue;
            }
            let Some(then) = self.record_snapshots.get(&handle) else {
                reasons.insert(handle, DwgEncodeReason::SnapshotChanged);
                continue;
            };
            let Some(current) = now.get(&handle) else {
                // Record was removed or is unwritten; if emitted by some path,
                // mark as snapshot-changed (otherwise it is counted as dropped).
                reasons.insert(handle, DwgEncodeReason::SnapshotChanged);
                continue;
            };
            if then != current {
                reasons.insert(handle, DwgEncodeReason::SnapshotChanged);
                continue;
            }
            let dangling = current.1.reactors.iter().flatten().any(gone)
                || current.1.xdictionary.iter().any(gone)
                || match &current.0 {
                    RecordValue::Entity(SnapshotEntity(e)) => {
                        let common = e.common();
                        gone(&common.owner_handle)
                            || common.reactors.iter().any(gone)
                            || common.xdictionary_handle.iter().any(gone)
                    }
                    RecordValue::Object(o) => references_deleted_record(o, gone),
                    RecordValue::BlockRecord(r) => gone(&r.layout),
                    _ => false,
                };
            if dangling {
                reasons.insert(handle, DwgEncodeReason::ReferencesDeleted);
            } else {
                keep.insert(handle);
            }
        }
        // A child record is folded into its owner: both are copied or neither.
        #[expect(clippy::iter_over_hash_type, reason = "removes owners from a set")]
        for (&child, &owner) in &self.raw_record_owners {
            match self.raw_records.get(&child) {
                None => {
                    if keep.remove(&owner) {
                        reasons.insert(owner, DwgEncodeReason::Compound);
                    }
                }
                Some((_, raw)) if raw.version != target => {
                    reasons.insert(child, DwgEncodeReason::Version);
                    if keep.remove(&owner) {
                        reasons.insert(owner, DwgEncodeReason::Compound);
                    }
                }
                Some(_) => {}
            }
        }
        #[expect(clippy::iter_over_hash_type, reason = "each child has one parent")]
        for (&child, owner) in &self.raw_record_owners {
            if keep.contains(owner) {
                keep.insert(child);
            } else {
                reasons.entry(child).or_insert(DwgEncodeReason::Compound);
            }
        }
        (keep, reasons)
    }
}

/// Sort keys are values, even when they happen to match a deleted handle.
fn references_deleted_record(object: &ObjectType, gone: impl Fn(&Handle) -> bool) -> bool {
    match object {
        ObjectType::Group(g) => g.entities.iter().any(gone),
        ObjectType::Dictionary(d) => d.entries.iter().any(|(_, h)| gone(h)),
        ObjectType::DictionaryWithDefault(d) => {
            gone(&d.default_handle) || d.entries.iter().any(|(_, h)| gone(h))
        }
        ObjectType::SortEntitiesTable(t) => t.entries().any(|e| gone(&e.entity_handle)),
        ObjectType::XRecord(x) => x.object_references.iter().any(|r| gone(&r.handle)),
        _ => false,
    }
}
