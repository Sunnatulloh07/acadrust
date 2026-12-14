use crate::entities::{EntityType, Line, Polyline3D};
use crate::objects::{ObjectType, SortEntitiesTable};
use crate::{
    CadDocument, DwgReadOptions, DwgReader, DwgWriteOptions, DwgWriter, DxfVersion, Handle, Vector3,
};
use std::collections::BTreeSet;
use std::io::Cursor;

fn read(bytes: Vec<u8>) -> CadDocument {
    DwgReader::from_stream_with_options(
        Cursor::new(bytes),
        DwgReadOptions {
            capture_raw_records: true,
            ..Default::default()
        },
    )
    .read()
    .unwrap()
}

fn save(doc: &CadDocument) -> CadDocument {
    let options = DwgWriteOptions {
        preserve_unchanged_records: true,
    };
    let saved = read(DwgWriter::write_to_vec_with_options(doc, &options).unwrap());
    assert!(saved
        .raw_records
        .keys()
        .all(|&h| h < saved.header.handle_seed));
    saved
}

fn line(doc: &mut CadDocument, y: f64) -> Handle {
    doc.add_entity(EntityType::Line(Line::from_points(
        Vector3::new(0.0, y, 0.0),
        Vector3::new(10.0, y, 0.0),
    )))
    .unwrap()
}

fn drawing(version: DxfVersion) -> (CadDocument, [Handle; 5]) {
    let mut doc = CadDocument::with_version(version);
    let first = line(&mut doc, 1.0);
    let second = line(&mut doc, 2.0);
    let group = doc.create_group("lines", &[first, second]).unwrap();
    let model = doc.block_records.get("*Model_Space").unwrap().handle;
    let mut table = SortEntitiesTable::for_block(model);
    let sort = doc.allocate_handle();
    table.handle = sort;
    table.owner_handle = doc.ensure_extension_dictionary(model);
    table.add_entry(first, second);
    table.add_entry(second, first);
    doc.objects
        .insert(sort, ObjectType::SortEntitiesTable(table));
    let poly = doc
        .add_entity(EntityType::Polyline3D(Polyline3D::from_points(vec![
            Vector3::new(1.0, 2.0, 3.0),
            Vector3::new(4.0, 5.0, 6.0),
        ])))
        .unwrap();
    let doc = read(DwgWriter::write_to_vec(&doc).unwrap());
    let handles = [first, second, group, sort, poly];
    for h in handles {
        assert!(doc.raw_records.contains_key(&h.value()), "{h:?}");
    }
    assert_eq!(doc.raw_record_owners.len(), 3);
    (doc, handles)
}

// Compare the complete handle inventory, type codes, payloads and handle-stream sizes.
fn assert_changes(before: &CadDocument, after: &CadDocument, expected: &[Handle]) {
    let changed: BTreeSet<_> = before
        .raw_records
        .keys()
        .chain(after.raw_records.keys())
        .filter(|h| before.raw_records.get(h) != after.raw_records.get(h))
        .copied()
        .collect();
    assert_eq!(changed, expected.iter().map(|h| h.value()).collect());
}

#[test]
fn untouched_records_roundtrip_across_file_formats() {
    for version in [
        DxfVersion::AC1015,
        DxfVersion::AC1018,
        DxfVersion::AC1021,
        DxfVersion::AC1032,
    ] {
        let (mut doc, [first, ..]) = drawing(version);
        // Mutable access drops the entity's byte cache without changing its value.
        doc.get_entity_mut(first).unwrap();
        assert_changes(&doc, &save(&doc), &[]);
        assert!(doc.unchanged_raw_records(DxfVersion::AC1024).is_empty());
    }
}

#[test]
fn edit_only_one_line() {
    let (mut doc, [first, ..]) = drawing(DxfVersion::AC1032);
    let EntityType::Line(line) = doc.get_entity_mut(first).unwrap() else {
        panic!()
    };
    line.end.x = 42.0;
    let saved = save(&doc);
    assert_changes(&doc, &saved, &[first]);
    assert!(matches!(saved.get_entity(first), Some(EntityType::Line(l)) if l.end.x == 42.0));
}

#[test]
fn autocad_line_edit_preserves_other_source_records() {
    let mut doc = read(
        include_bytes!("../../../tests/fixtures/associative/dimassoc-perpendicular.dwg").to_vec(),
    );
    let handle = Handle::new(0x2C1);
    let EntityType::Line(line) = doc.get_entity_mut(handle).unwrap() else {
        panic!()
    };
    line.end.x = 123.0;
    let saved = save(&doc);
    let changed: BTreeSet<_> = doc
        .raw_records
        .iter()
        .filter(|(h, record)| saved.raw_records.get(h) != Some(*record))
        .map(|(&h, (code, _))| (h, *code))
        .collect();
    assert_eq!(
        changed,
        BTreeSet::from([(handle.value(), doc.raw_records[&handle.value()].0)])
    );
    assert!(matches!(saved.get_entity(handle), Some(EntityType::Line(l)) if l.end.x == 123.0));
}

#[test]
fn delete_updates_group_draw_order_and_owning_block() {
    let (mut doc, [first, second, group, sort, _]) = drawing(DxfVersion::AC1032);
    let model = doc.block_records.get("*Model_Space").unwrap().handle;
    doc.remove_entity(first).unwrap();
    let saved = save(&doc);
    assert_changes(&doc, &saved, &[first, group, sort, model]);
    assert!(!saved.raw_records.contains_key(&first.value()));
    assert_eq!(saved.get_group_by_handle(group).unwrap().entities, [second]);
    let ObjectType::SortEntitiesTable(table) = &saved.objects[&sort] else {
        panic!()
    };
    assert_eq!(
        table.entries().map(|e| e.entity_handle).collect::<Vec<_>>(),
        [second]
    );
}

#[test]
fn dictionary_drops_deleted_object() {
    let (mut doc, [_, _, group, ..]) = drawing(DxfVersion::AC1032);
    let owner = doc.get_group_by_handle(group).unwrap().owner;
    doc.objects.remove(&group).unwrap();
    let saved = save(&doc);
    assert!(!saved.raw_records.contains_key(&group.value()));
    assert_ne!(
        doc.raw_records[&owner.value()],
        saved.raw_records[&owner.value()]
    );
    let ObjectType::Dictionary(dict) = &saved.objects[&owner] else {
        panic!()
    };
    assert_eq!(dict.get("lines"), None);
}

#[test]
fn deleting_compound_removes_children_and_repairs_legacy_links() {
    let (mut doc, [first, second, _, _, poly]) = drawing(DxfVersion::AC1015);
    doc.remove_entity(poly).unwrap();
    let keep = doc.unchanged_raw_records(doc.version);
    assert!(keep.contains(&first.value()));
    assert!(!keep.contains(&second.value()));
    let saved = save(&doc);
    assert!(!saved.raw_records.contains_key(&poly.value()));
    assert!(doc
        .raw_record_owners
        .keys()
        .all(|h| !saved.raw_records.contains_key(h)));
}

#[test]
fn add_line_updates_owning_block_and_seed() {
    let (mut doc, _) = drawing(DxfVersion::AC1032);
    let model = doc.block_records.get("*Model_Space").unwrap().handle;
    let added = line(&mut doc, 3.0);
    doc.header.handle_seed = 1;
    let saved = save(&doc);
    assert_changes(&doc, &saved, &[model, added]);
    assert!(saved.get_entity(added).is_some());
}

#[test]
fn edit_only_layer() {
    let (mut doc, _) = drawing(DxfVersion::AC1032);
    let layer = doc.layers.get_mut("0").unwrap();
    layer.flags.frozen = true;
    let handle = layer.handle;
    let saved = save(&doc);
    assert_changes(&doc, &saved, &[handle]);
    assert!(saved.layers.get("0").unwrap().flags.frozen);
}

#[test]
fn vertex_edit_replaces_the_whole_compound() {
    let (mut doc, [.., poly]) = drawing(DxfVersion::AC1032);
    let EntityType::Polyline3D(p) = doc.get_entity_mut(poly).unwrap() else {
        panic!()
    };
    p.vertices[0].position.x = 12.0;
    let keep = doc.unchanged_raw_records(doc.version);
    assert!(!keep.contains(&poly.value()));
    assert!(doc.raw_record_owners.keys().all(|h| !keep.contains(h)));
    let saved = save(&doc);
    assert_eq!(saved.raw_record_owners.len(), 3);
    let EntityType::Polyline3D(p) = saved.get_entity(poly).unwrap() else {
        panic!()
    };
    assert_eq!(p.vertices[0].position.x, 12.0);
}
