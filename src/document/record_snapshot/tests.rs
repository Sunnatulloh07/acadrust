use crate::entities::attribute_definition::MTextFlag;
use crate::entities::{
    AttributeDefinition, AttributeEntity, Dimension, DimensionLinear, EntityType, Insert, Line,
    MText, Polyline3D, Table, TableCell,
};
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

fn assert_captured(doc: &CadDocument) {
    let current = doc.record_values();
    let keep = doc.unchanged_raw_records(doc.version);
    assert!(!doc.raw_records.is_empty());
    let mut missing = BTreeSet::new();
    for (&h, (code, _)) in &doc.raw_records {
        let owner = doc.raw_record_owners.get(&h).copied().unwrap_or(h);
        if !doc.record_snapshots.contains_key(&owner)
            || doc.record_snapshots.get(&owner) != current.get(&owner)
            || !keep.contains(&h)
        {
            missing.insert((h, *code, owner));
        }
    }
    assert!(missing.is_empty(), "changed after read (handle, type, owner): {missing:X?}");
}

fn multiline(version: DxfVersion) -> (CadDocument, Handle, Handle) {
    let mut doc = CadDocument::with_version(version);
    let mut block = crate::tables::BlockRecord::new("LABEL");
    block.handle = doc.allocate_handle();
    block.block_entity_handle = doc.allocate_handle();
    block.block_end_handle = doc.allocate_handle();
    doc.block_records.add(block).unwrap();
    let mut def = AttributeDefinition::simple("TITLE");
    def.is_multiline = true;
    def.mtext_flag = MTextFlag::MultiLine;
    def.default_value = "Default\\Psecond".into();
    let mut text = MText::with_value(&def.default_value, Vector3::ZERO);
    text.rectangle_width = 12.0;
    text.extents_width = 8.5;
    text.extents_height = 3.25;
    text.line_spacing_factor = 1.25;
    text.rectangle_height = Some(6.5);
    def.embedded_mtext = Some(Box::new(text));
    let att = AttributeEntity::from_definition(&def, Some("Value\\Psecond".into()));
    let mut insert = Insert::new("LABEL", Vector3::UNIT_X);
    insert.attributes.push(att);
    let d = doc.add_entity_to_block(EntityType::AttributeDefinition(def), "LABEL").unwrap();
    let i = doc.add_entity(EntityType::Insert(insert)).unwrap();
    (doc, d, i)
}

fn check_multiline(doc: &CadDocument, d: Handle, i: Handle) {
    let EntityType::AttributeDefinition(def) = doc.get_entity(d).unwrap() else { panic!() };
    let EntityType::Insert(insert) = doc.get_entity(i).unwrap() else { panic!() };
    assert_eq!(insert.attributes.len(), 1);
    assert_eq!(def.mtext_flag, MTextFlag::ConstantMultiLine);
    assert_eq!(insert.attributes[0].mtext_flag, MTextFlag::MultiLine);
    for (text, expected) in [
        (&def.embedded_mtext, "Default\\Psecond"),
        (&insert.attributes[0].embedded_mtext, "Value\\Psecond"),
    ] {
        let m = text.as_ref().expect("embedded MTEXT");
        assert_eq!(m.value, expected);
        assert_eq!(m.extents_width, 8.5, "42");
        assert_eq!(m.extents_height, 3.25, "43");
        assert_eq!(m.line_spacing_factor, 1.25, "44");
        assert_eq!(m.rectangle_height, Some(6.5), "46");
    }
}

#[test]
fn multiline_nan_extents_still_copy_until_edited() {
    let (mut doc, d, i) = multiline(DxfVersion::AC1032);
    let EntityType::AttributeDefinition(def) = doc.get_entity_mut(d).unwrap() else { panic!() };
    def.embedded_mtext.as_mut().unwrap().extents_height = f64::NAN;
    let EntityType::Insert(insert) = doc.get_entity_mut(i).unwrap() else { panic!() };
    insert.attributes[0].embedded_mtext.as_mut().unwrap().extents_width = f64::NAN;
    let mut decoded = read(DwgWriter::write_to_vec(&doc).unwrap());
    assert_captured(&decoded);
    assert_changes(&decoded, &save(&decoded), &[]);
    let EntityType::Insert(insert) = decoded.get_entity_mut(i).unwrap() else { panic!() };
    let child = insert.attributes[0].common.handle;
    insert.attributes[0].set_value("edited\\Psecond");
    let keep = decoded.unchanged_raw_records(decoded.version);
    assert!(keep.contains(&d.value()));
    assert!(!keep.contains(&i.value()));
    assert!(!keep.contains(&child.value()));
    let edited = save(&decoded);
    let EntityType::Insert(insert) = edited.get_entity(i).unwrap() else { panic!() };
    let att = &insert.attributes[0];
    assert_eq!(att.single_line_value.as_deref(), Some("edited"));
    assert_eq!(att.embedded_mtext.as_ref().unwrap().value, "edited\\Psecond");
    assert!(att.embedded_mtext.as_ref().unwrap().extents_width.is_nan());
}

#[test]
fn native_multiline_flag_writes_an_embedded_object() {
    let (mut doc, d, i) = multiline(DxfVersion::AC1032);
    let EntityType::AttributeDefinition(def) = doc.get_entity_mut(d).unwrap() else { panic!() };
    def.embedded_mtext = None;
    def.is_multiline = false;
    let EntityType::Insert(insert) = doc.get_entity_mut(i).unwrap() else { panic!() };
    insert.attributes[0].embedded_mtext = None;
    insert.attributes[0].is_multiline = false;
    let decoded = read(DwgWriter::write_to_vec(&doc).unwrap());
    let EntityType::AttributeDefinition(def) = decoded.get_entity(d).unwrap() else { panic!() };
    let EntityType::Insert(insert) = decoded.get_entity(i).unwrap() else { panic!() };
    assert_eq!(def.embedded_mtext.as_ref().unwrap().value, "Default\\Psecond");
    assert_eq!(insert.attributes[0].embedded_mtext.as_ref().unwrap().value, "Value\\Psecond");
}

#[test]
fn native_multiline_attributes_keep_separate_plain_text() {
    let (mut doc, d, i) = multiline(DxfVersion::AC1032);
    let EntityType::AttributeDefinition(def) = doc.get_entity_mut(d).unwrap() else { panic!() };
    def.single_line_value = Some("plain default".into());
    let EntityType::Insert(insert) = doc.get_entity_mut(i).unwrap() else { panic!() };
    insert.attributes[0].single_line_value = Some("plain value".into());
    let decoded = read(DwgWriter::write_to_vec(&doc).unwrap());
    check_multiline(&decoded, d, i);
    let EntityType::AttributeDefinition(def) = decoded.get_entity(d).unwrap() else { panic!() };
    let EntityType::Insert(insert) = decoded.get_entity(i).unwrap() else { panic!() };
    assert_eq!(def.single_line_value.as_deref(), Some("plain default"));
    assert_eq!(insert.attributes[0].single_line_value.as_deref(), Some("plain value"));
}

#[test]
fn multiline_attributes_encode_without_raw_records() {
    for version in [DxfVersion::AC1032, DxfVersion::AC1027, DxfVersion::AC1024, DxfVersion::AC1021, DxfVersion::AC1018, DxfVersion::AC1015] {
        let (doc, d, i) = multiline(version);
        let decoded = read(DwgWriter::write_to_vec(&doc).unwrap());
        check_multiline(&decoded, d, i);
        assert_captured(&decoded);
    }
}

#[test]
fn multiline_attributes_preserve_source_records() {
    for version in [DxfVersion::AC1027, DxfVersion::AC1032] {
        let (mut doc, d, i) = multiline(version);
        if version < DxfVersion::AC1032 {
            crate::io::dxf::multiline_attributes::split(&mut doc);
        }
        let decoded = read(DwgWriter::write_to_vec(&doc).unwrap());
        assert_captured(&decoded);
        assert_changes(&decoded, &save(&decoded), &[]);
        check_multiline(&decoded, d, i);
    }
}

#[test]
fn captured_records_match_immediately_after_read() {
    let (mut doc, _, _) = multiline(DxfVersion::AC1032);
    let mut table = Table::new(Vector3::ZERO, 1, 1);
    table.rows[0].cells[0] = TableCell::text("Name");
    let dimension = Dimension::Linear(DimensionLinear::new(Vector3::ZERO, Vector3::UNIT_X));
    let mut handles = vec![];
    let (a, b, c, d) = (Vector3::ZERO, Vector3::UNIT_X, Vector3::UNIT_Y, Vector3::UNIT_Z);
    for entity in vec![
        EntityType::Point(Default::default()),
        EntityType::Line(Default::default()),
        EntityType::Circle(Default::default()),
        EntityType::Arc(Default::default()),
        EntityType::Ellipse(Default::default()),
        EntityType::Polyline(Default::default()),
        EntityType::Polyline2D(Default::default()),
        EntityType::Polyline3D(Polyline3D::from_points(vec![a, b, c])),
        EntityType::LwPolyline(Default::default()),
        EntityType::Text(Default::default()),
        EntityType::Spline(Default::default()),
        EntityType::Helix(Default::default()),
        EntityType::Hatch(Default::default()),
        EntityType::Solid(crate::entities::Solid::new(a, b, c, d)),
        EntityType::Face3D(crate::entities::Face3D::new(a, b, c, d)),
        EntityType::Ray(Default::default()),
        EntityType::XLine(Default::default()),
        EntityType::Viewport(Default::default()),
        EntityType::Leader(Default::default()),
        EntityType::MultiLeader(Default::default()),
        EntityType::MLine(Default::default()),
        EntityType::Mesh(Default::default()),
        EntityType::RasterImage(Default::default()),
        EntityType::Solid3D(Default::default()),
        EntityType::Region(Default::default()),
        EntityType::Body(Default::default()),
        EntityType::Surface(Box::new(crate::entities::Surface::new(Default::default()))),
        EntityType::Tolerance(Default::default()),
        EntityType::PolyfaceMesh(Default::default()),
        EntityType::Wipeout(Default::default()),
        EntityType::Shape(Default::default()),
        EntityType::Underlay(Default::default()),
        EntityType::Ole2Frame(Default::default()),
        EntityType::PolygonMesh(Default::default()),
        EntityType::Light(Default::default()),
        EntityType::SectionSymbol(Default::default()),
        EntityType::ViewBorder(Default::default()),
        EntityType::MText(Box::new(MText::with_value("One\\PTwo", Vector3::ZERO))),
        EntityType::Dimension(Box::new(dimension)),
        EntityType::Table(Box::new(table)),
    ] {
        handles.push(doc.add_entity(entity).unwrap());
    }
    for (name, class) in [("FIELD", "AcDbField"), ("FIELDLIST", "AcDbFieldList")] {
        doc.classes.add_or_update(crate::classes::DxfClass::new(name, class));
    }
    for mut object in vec![
        ObjectType::XRecord(Default::default()),
        ObjectType::MLineStyle(Default::default()),
        ObjectType::ImageDefinition(Default::default()),
        ObjectType::UnderlayDefinition(Default::default()),
        ObjectType::PlotSettings(Default::default()),
        ObjectType::MultiLeaderStyle(Default::default()),
        ObjectType::TableStyle(Default::default()),
        ObjectType::TableContent(Box::new(Table::new(a, 1, 1))),
        ObjectType::TableTemplate(Box::new(Table::new(a, 1, 1))),
        ObjectType::Scale(Default::default()),
        ObjectType::DictionaryVariable(Default::default()),
        ObjectType::VisualStyle(Default::default()),
        ObjectType::Material(Default::default()),
        ObjectType::ImageDefinitionReactor(crate::objects::ImageDefinitionReactor::new(handles[0])),
        ObjectType::GeoData(Default::default()),
        ObjectType::SpatialFilter(Default::default()),
        ObjectType::RasterVariables(Default::default()),
        ObjectType::BookColor(Default::default()),
        ObjectType::PlaceHolder(Default::default()),
        ObjectType::DictionaryWithDefault(Default::default()),
        ObjectType::WipeoutVariables(Default::default()),
        ObjectType::BlockVisibilityParameter(Default::default()),
        ObjectType::ClassObject(crate::objects::ClassObject::new(
            crate::objects::ClassObjectData::SectionManager(Default::default()),
        )),
        ObjectType::DataObject(Default::default()),
        ObjectType::Field(Default::default()),
        ObjectType::FieldList(Default::default()),
    ] {
        let h = doc.allocate_handle();
        object.set_handle(h);
        doc.objects.insert(h, object);
        handles.push(h);
    }
    doc.create_group("geometry", &handles[..3]).unwrap();
    let decoded = read(DwgWriter::write_to_vec(&doc).unwrap());
    for h in handles {
        assert!(decoded.raw_records.contains_key(&h.value()), "{h:?} {:?}", doc.objects.get(&h));
    }
    assert_captured(&decoded);
}

#[test]
fn nan_in_object_table_and_xdata_copy_until_edited() {
    use crate::objects::{XRecord, XRecordEntry};
    use crate::tables::View;
    use crate::xdata::{ExtendedDataRecord, XDataValue};

    let mut doc = CadDocument::with_version(DxfVersion::AC1032);
    let mut xr = XRecord::named("NAN_TEST");
    let xr_h = doc.allocate_handle();
    xr.handle = xr_h;
    xr.entries.push(XRecordEntry::double(40, f64::NAN));
    doc.objects.insert(xr_h, ObjectType::XRecord(xr));

    let mut view = View::new("NAN_VIEW");
    let view_h = doc.allocate_handle();
    view.handle = view_h;
    view.height = f64::NAN;
    doc.views.add(view).unwrap();

    let mut xd = crate::xdata::ExtendedData::new();
    let mut rec = ExtendedDataRecord::new("ACAD");
    rec.values.push(XDataValue::Real(f64::NAN));
    xd.add_record(rec);
    let layer_h = doc.layers.get("0").unwrap().handle;
    doc.object_xdata.insert(layer_h, xd);

    let mut decoded = read(DwgWriter::write_to_vec(&doc).unwrap());
    assert_captured(&decoded);
    assert_changes(&decoded, &save(&decoded), &[]);

    let ObjectType::XRecord(xr) = decoded.objects.get_mut(&xr_h).unwrap() else {
        panic!()
    };
    xr.entries[0] = XRecordEntry::double(40, 2.5);
    assert_changes(&decoded, &save(&decoded), &[xr_h]);
}

#[test]
fn editing_pre_r2018_multiline_attribute_preserves_other_and_keeps_mtext() {
    let (mut doc, d, i) = multiline(DxfVersion::AC1027);
    crate::io::dxf::multiline_attributes::split(&mut doc);
    let mut decoded = read(DwgWriter::write_to_vec(&doc).unwrap());
    assert_captured(&decoded);
    let EntityType::Insert(insert) = decoded.get_entity_mut(i).unwrap() else {
        panic!()
    };
    insert.attributes[0].set_value("Edited\\Psecond");
    let keep = decoded.unchanged_raw_records(decoded.version);
    assert!(keep.contains(&d.value()));
    assert!(!keep.contains(&i.value()));
    let saved = save(&decoded);
    assert_eq!(saved.raw_records[&d.value()], decoded.raw_records[&d.value()]);
    let EntityType::Insert(insert) = saved.get_entity(i).unwrap() else {
        panic!()
    };
    assert_eq!(insert.attributes.len(), 1);
    let m = insert.attributes[0].embedded_mtext.as_ref().expect("embedded MTEXT");
    assert_eq!(m.value, "Edited\\Psecond");
    assert_eq!(m.extents_width, 8.5, "42");
    assert_eq!(m.extents_height, 3.25, "43");
    assert_eq!(m.line_spacing_factor, 1.25, "44");
    assert_eq!(m.rectangle_height, Some(6.5), "46");
}

#[test]
fn captured_autocad_records_match_immediately_after_read() {
    for path in [
        "associative/dimassoc-perpendicular.dwg",
        "associative/r2010-v2-inline-group.dwg",
        "dynamic-blocks/lookup.dwg",
        "dynamic-blocks/point.dwg",
        "dynamic-blocks/polar.dwg",
        "dynamic-blocks/xy.dwg",
        "issue177/annotative_2018.dwg",
        "issue234/poly_self_intersection.dwg",
        "viewport-status-flags/viewport-status-flags.dwg",
        "legacy_escapes/ac1015_held_0.dwg",
        "legacy_escapes/ac1018_held_0.dwg",
        "../r2004_short_header_trailer.dwg",
        "../anonymous-names.dwg",
        "../mpolygon-fixture.dwg",
        "../datatable/point_object_id.dwg",
    ] {
        assert_captured(&read(std::fs::read(format!("tests/fixtures/{path}")).unwrap()));
    }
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
    assert_captured(&doc);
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

#[test]
fn unmodified_fixtures_write_report_invariant() {
    let opts = DwgWriteOptions {
        preserve_unchanged_records: true,
    };
    let mut failures = Vec::new();
    for path in [
        "associative/dimassoc-perpendicular.dwg",
        "associative/r2010-v2-inline-group.dwg",
        "dynamic-blocks/lookup.dwg",
        "dynamic-blocks/point.dwg",
        "dynamic-blocks/polar.dwg",
        "dynamic-blocks/xy.dwg",
        "issue177/annotative_2018.dwg",
        "issue234/poly_self_intersection.dwg",
        "viewport-status-flags/viewport-status-flags.dwg",
        "legacy_escapes/ac1015_held_0.dwg",
        "legacy_escapes/ac1018_held_0.dwg",
        "../r2004_short_header_trailer.dwg",
        "../anonymous-names.dwg",
        "../mpolygon-fixture.dwg",
        "../datatable/point_object_id.dwg",
    ] {
        let doc = read(std::fs::read(format!("tests/fixtures/{path}")).unwrap());
        let (bytes, report) = DwgWriter::write_to_vec_with_report(&doc, &opts).unwrap();
        let saved = read(bytes);
        if report.encoded_count() != 0 || report.dropped_count() != 0 || doc.header.handle_seed != saved.header.handle_seed {
            failures.push(format!(
                "{path} (ver={:?}, seed={:#X}->{:#X}):\n{report}",
                doc.version, doc.header.handle_seed, saved.header.handle_seed
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn unchanged_table_with_merged_cells_formatting_and_block_reactors_copies_verbatim() {
    use crate::entities::table::{CellRange, CellStyle, CellValue};
    use crate::tables::BlockRecord;
    use crate::types::{Color, LineWeight};

    let mut doc = CadDocument::with_version(DxfVersion::AC1032);
    let mut table_block = BlockRecord::new("*T1");
    table_block.flags.anonymous = true;
    table_block.handle = doc.allocate_handle();
    table_block.block_entity_handle = doc.allocate_handle();
    table_block.block_end_handle = doc.allocate_handle();
    let table_block_handle = table_block.handle;
    doc.block_records.add(table_block).unwrap();

    let mut table = Table::new(Vector3::new(10.0, 20.0, 0.0), 3, 3);
    table.block_record_handle = Some(table_block_handle);
    table.block_name = "*T1".into();
    table.rows[0].cells[0] = TableCell::text("Title");
    table.rows[1].cells[0] = TableCell::text("Item");
    table.rows[1].cells[1] = TableCell::text("Qty");
    table.rows[1].cells[2] = TableCell::text("Note");
    table.rows[2].cells[0] = TableCell::text("Bolt");
    let mut num_cell = TableCell::text("42.5");
    num_cell.contents[0].value = CellValue::number(42.5);
    table.rows[2].cells[1] = num_cell;
    let mut nan_cell = TableCell::text("");
    nan_cell.contents[0].value = CellValue::number(f64::NAN);
    table.rows[2].cells[2] = nan_cell;

    table.merge_cells(CellRange {
        top_row: 0,
        left_col: 0,
        bottom_row: 0,
        right_col: 2,
    });
    let mut style = CellStyle::default();
    style.text_height = 3.5;
    style.alignment = 5;
    style.fill_enabled = true;
    style.background_color = Color::from_index(253);
    style.content_color = Color::from_index(1);
    style.top_border.line_weight = LineWeight::W0_50;
    style.top_border.color = Color::from_index(5);
    style.top_border.invisible = false;
    table.rows[0].cells[0].style = Some(style.clone());
    table.base_style = Some(style);

    let table_h = doc.add_entity(EntityType::Table(Box::new(table))).unwrap();

    // Add LINEs inside the table's *T1 anonymous block with persistent reactors
    // pointing back to the ACAD_TABLE (as AutoCAD creates them).
    let mut block_line_handles = Vec::new();
    for i in 0..4 {
        let mut l = Line::from_points(
            Vector3::new(0.0, i as f64 * 5.0, 0.0),
            Vector3::new(30.0, i as f64 * 5.0, 0.0),
        );
        l.common.reactors.push(table_h);
        block_line_handles.push(doc.add_entity_to_block(EntityType::Line(l), "*T1").unwrap());
    }

    let mut decoded = read(DwgWriter::write_to_vec(&doc).unwrap());
    assert_captured(&decoded);
    let EntityType::Table(decoded_table) = decoded.get_entity(table_h).unwrap() else {
        panic!("expected table");
    };
    let expected_block_name = decoded
        .block_records
        .iter()
        .find(|r| r.handle == table_block_handle)
        .expect("table block record")
        .name
        .clone();
    assert!(!expected_block_name.is_empty());
    assert_eq!(decoded_table.block_name, expected_block_name);
    assert_eq!(decoded_table.merged_ranges.len(), 1);

    let opts = DwgWriteOptions {
        preserve_unchanged_records: true,
    };
    let (bytes, report) = DwgWriter::write_to_vec_with_report(&decoded, &opts).unwrap();
    assert_eq!(report.encoded_count(), 0, "table re-encoded:\n{report}");
    assert_eq!(report.dropped_count(), 0, "records dropped:\n{report}");
    let table_report = report.by_name("ACAD_TABLE").expect("ACAD_TABLE in report");
    assert_eq!(table_report.verbatim, 1);
    assert_eq!(table_report.encoded_total(), 0);

    let saved = read(bytes);
    assert_changes(&decoded, &saved, &[]);
    for line_h in &block_line_handles {
        let line_ent = saved.get_entity(*line_h).expect("block line kept");
        assert!(
            line_ent.common().reactors.contains(&table_h),
            "persistent reactor on *T1 line {line_h:?} lost"
        );
    }

    // Even after detaching the Arc via mutable access without editing (and with
    // a NaN cell value), the table remains reflexively equal and copies verbatim.
    let _ = decoded.get_entity_mut(table_h).unwrap();
    let (_bytes2, report2) = DwgWriter::write_to_vec_with_report(&decoded, &opts).unwrap();
    assert_eq!(report2.encoded_count(), 0, "detached-Arc NaN table re-encoded:\n{report2}");
}

#[test]
fn unchanged_xrecords_every_value_type_and_visual_style_roundtrip_copy_verbatim() {
    use crate::objects::{VisualStyle, XRecordEntry, XRecordValue};

    let opts = DwgWriteOptions {
        preserve_unchanged_records: true,
    };

    // Part 1: AC1032 XRecord containing every XRecordValue variant (including
    // NaN doubles, NaN points, binary chunks, handles, Int64, bytes, bools).
    let mut doc = CadDocument::with_version(DxfVersion::AC1032);
    let target = line(&mut doc, 5.0);
    let xr_h = doc.ensure_xrecord(doc.header.named_objects_dict_handle, "ALL_TYPES");
    if let Some(ObjectType::XRecord(xr)) = doc.objects.get_mut(&xr_h) {
        xr.add_string(1, "hello");
        xr.add_string(300, "world");
        xr.add_double(40, 3.14159);
        xr.add_double(41, -0.0);
        xr.add_double(42, f64::NAN);
        xr.add_double(43, f64::INFINITY);
        xr.add_int16(70, -42);
        xr.add_int32(90, 123_456);
        xr.add_entry(XRecordEntry::new(160, XRecordValue::Int64(9_000_000_000)));
        xr.add_entry(XRecordEntry::new(280, XRecordValue::Byte(7)));
        xr.add_bool(290, true);
        xr.add_bool(291, false);
        xr.add_handle(340, target);
        xr.add_handle(390, target);
        xr.add_point3d(10, 1.0, 2.0, 3.0);
        xr.add_point3d(11, f64::NAN, -0.0, f64::NEG_INFINITY);
        xr.add_entry(XRecordEntry::new(
            310,
            XRecordValue::Chunk(vec![0xDE, 0xAD, 0xBE, 0xEF, 0x01, 0x02]),
        ));
    }

    let decoded = read(DwgWriter::write_to_vec(&doc).unwrap());
    assert_captured(&decoded);
    let (bytes, report) = DwgWriter::write_to_vec_with_report(&decoded, &opts).unwrap();
    assert_eq!(report.encoded_count(), 0, "all-types XRecord re-encoded:\n{report}");
    assert_eq!(report.dropped_count(), 0);
    assert_changes(&decoded, &read(bytes), &[]);

    // Part 2: Pre-R2010 (AC1021 / AC1018) VisualStyle with ACAD_XREC_ROUNDTRIP
    // XRecord in non-canonical AutoCAD ordering must not be rewritten when unchanged.
    for version in [DxfVersion::AC1021, DxfVersion::AC1018] {
        let mut legacy = CadDocument::with_version(version);
        let vs_h = legacy.allocate_handle();
        let mut vs = VisualStyle::new();
        vs.handle = vs_h;
        vs.owner = legacy.header.acad_visualstyle_dict_handle;
        let mut props = vs.core_properties();
        props.extend(vs.extended_properties());
        assert!(props.len() >= 58);
        vs.properties = props;
        legacy.objects.insert(vs_h, ObjectType::VisualStyle(vs));
        if let Some(ObjectType::Dictionary(vs_dict)) =
            legacy.objects.get_mut(&legacy.header.acad_visualstyle_dict_handle)
        {
            vs_dict.add_entry("CustomVS", vs_h);
        }

        let mut raw_doc = read(DwgWriter::write_to_vec(&legacy).unwrap());
        let xrec_h = raw_doc
            .extension_dictionary_handle(vs_h)
            .and_then(|d| match raw_doc.objects.get(&d) {
                Some(ObjectType::Dictionary(dict)) => dict.get("ACAD_XREC_ROUNDTRIP"),
                _ => None,
            })
            .expect("roundtrip XRecord exists in legacy source");
        // Simulate AutoCAD's non-canonical RTVS ordering in the source XRecord.
        if let Some(ObjectType::XRecord(xr)) = raw_doc.objects.get_mut(&xrec_h) {
            xr.entries.insert(0, XRecordEntry::string(102, "RTVSCustomOrder"));
            xr.entries.insert(1, XRecordEntry::int16(70, 1));
        }
        raw_doc.capture_record_snapshots();

        let (_bytes, report) = DwgWriter::write_to_vec_with_report(&raw_doc, &opts).unwrap();
        assert_eq!(
            report.encoded_count(),
            0,
            "{version:?} unchanged VisualStyle XRecord re-encoded:\n{report}"
        );
        assert_eq!(report.dropped_count(), 0);
        let xr_report = report.by_name("XRECORD").expect("XRECORD in report");
        assert_eq!(xr_report.encoded_total(), 0);
        assert!(xr_report.verbatim >= 1);
    }
}

#[test]
fn unchanged_save_adds_no_appid_and_no_new_handle() {
    use crate::tables::DimStyle;
    use crate::types::Transparency;

    let opts = DwgWriteOptions {
        preserve_unchanged_records: true,
    };
    for version in [DxfVersion::AC1032, DxfVersion::AC1018] {
        let mut doc = CadDocument::with_version(version);
        // Strip the 3 optional writer APPIDs (absent from most real AutoCAD DWGs)
        // and replace Standard DIMSTYLE with ISO-25.
        for name in [
            "AcadAnnotative",
            "AcCmTransparency",
            crate::tables::layer::LAYER_DESCRIPTION_APP,
        ] {
            doc.app_ids.remove(name);
        }
        let mut iso = DimStyle::new("ISO-25");
        iso.handle = doc.allocate_handle();
        iso.dimtxsty_handle = doc.header.current_text_style_handle;
        let iso_h = iso.handle;
        doc.dim_styles.clear();
        doc.dim_styles.add(iso).unwrap();
        doc.header.current_dimstyle_handle = iso_h;
        doc.header.current_dimstyle_name = "ISO-25".into();

        // On R2004 (AC1018), strip the R2007+ MLEADERSTYLE dictionary from the
        // synthetic source so the initial write doesn't synthesize ACAD_MLEADERVER.
        if version < DxfVersion::AC1021 {
            if let Some(ObjectType::Dictionary(root)) =
                doc.objects.get_mut(&doc.header.named_objects_dict_handle)
            {
                if let Some(h) = root.remove("ACAD_MLEADERSTYLE") {
                    if let Some(ObjectType::Dictionary(d)) = doc.objects.remove(&h) {
                        for (_, child) in d.entries {
                            doc.objects.remove(&child);
                        }
                    }
                }
            }
        }
        line(&mut doc, 1.0);
        let orig_seed = doc.header.handle_seed + 7;
        doc.header.handle_seed = orig_seed;

        let mut decoded = read(DwgWriter::write_to_vec(&doc).unwrap());
        assert_eq!(
            decoded.app_ids.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
            vec!["ACAD"],
            "{version:?}: DWG read must not inject default APPIDs"
        );
        assert_eq!(
            decoded.header.handle_seed, orig_seed,
            "{version:?}: DWG read must not bump HANDSEED"
        );
        let handles_before: BTreeSet<u64> = decoded.raw_records.keys().copied().collect();

        let (bytes, report) = DwgWriter::write_to_vec_with_report(&decoded, &opts).unwrap();
        assert_eq!(report.encoded_count(), 0, "{version:?} encoded:\n{report}");
        assert_eq!(report.dropped_count(), 0, "{version:?} dropped:\n{report}");

        let saved = read(bytes);
        let handles_after: BTreeSet<u64> = saved.raw_records.keys().copied().collect();
        assert_eq!(handles_after, handles_before, "{version:?}: new handles allocated");
        assert_eq!(saved.header.handle_seed, orig_seed, "{version:?}: HANDSEED moved");
        assert_eq!(
            saved.app_ids.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
            vec!["ACAD"]
        );

        // Editing a layer to require AcCmTransparency registers ONLY that APPID.
        decoded.layers.get_mut("0").unwrap().transparency = Transparency::T_50;
        let (edited_bytes, _) = DwgWriter::write_to_vec_with_report(&decoded, &opts).unwrap();
        let edited = read(edited_bytes);
        assert!(edited.app_ids.get("AcCmTransparency").is_some());
        assert!(edited.app_ids.get("AcadAnnotative").is_none());
        assert!(edited
            .app_ids
            .get(crate::tables::layer::LAYER_DESCRIPTION_APP)
            .is_none());
        assert_eq!(edited.layers.get("0").unwrap().transparency, Transparency::T_50);
    }
}

#[test]
fn unchanged_frozen_layer_viewport_keeps_exact_layer_handles_and_seed() {
    use crate::entities::Viewport;
    use crate::tables::{DimStyle, Layer, TextStyle};

    let opts = DwgWriteOptions {
        preserve_unchanged_records: true,
    };
    for version in [DxfVersion::AC1032, DxfVersion::AC1018] {
        let mut doc = CadDocument::with_version(version);
        // Remove 5 pre-seeded defaults (3 APPIDs + Standard DIMSTYLE + Standard STYLE)
        // so any regression in default-clearing allocates 5 handles and shifts HANDSEED by 5.
        for name in [
            "AcadAnnotative",
            "AcCmTransparency",
            crate::tables::layer::LAYER_DESCRIPTION_APP,
        ] {
            doc.app_ids.remove(name);
        }
        let mut romans = TextStyle::new("ROMANS");
        romans.handle = doc.allocate_handle();
        let romans_h = romans.handle;
        doc.text_styles.clear();
        doc.text_styles.add(romans).unwrap();
        doc.header.current_text_style_handle = romans_h;
        doc.header.current_text_style_name = "ROMANS".into();

        let mut iso = DimStyle::new("ISO-25");
        iso.handle = doc.allocate_handle();
        iso.dimtxsty_handle = romans_h;
        let iso_h = iso.handle;
        doc.dim_styles.clear();
        doc.dim_styles.add(iso).unwrap();
        doc.header.current_dimstyle_handle = iso_h;
        doc.header.current_dimstyle_name = "ISO-25".into();

        let mut frozen1 = Layer::new("FROZEN_A");
        frozen1.handle = doc.allocate_handle();
        let frozen1_h = frozen1.handle;
        doc.layers.add(frozen1).unwrap();

        let mut frozen2 = Layer::new("FROZEN_B");
        frozen2.handle = doc.allocate_handle();
        let frozen2_h = frozen2.handle;
        doc.layers.add(frozen2).unwrap();

        let mut visible = Layer::new("VISIBLE_C");
        visible.handle = doc.allocate_handle();
        doc.layers.add(visible).unwrap();

        let mut vp = Viewport::new();
        vp.id = 2;
        vp.center = Vector3::new(50.0, 50.0, 0.0);
        vp.width = 80.0;
        vp.height = 60.0;
        vp.view_height = 40.0;
        vp.frozen_layers = vec![frozen1_h, frozen2_h];
        let vp_h = doc
            .add_entity_to_block(EntityType::Viewport(Box::new(vp)), "*Paper_Space")
            .unwrap();

        if version < DxfVersion::AC1021 {
            if let Some(ObjectType::Dictionary(root)) =
                doc.objects.get_mut(&doc.header.named_objects_dict_handle)
            {
                if let Some(h) = root.remove("ACAD_MLEADERSTYLE") {
                    if let Some(ObjectType::Dictionary(d)) = doc.objects.remove(&h) {
                        for (_, child) in d.entries {
                            doc.objects.remove(&child);
                        }
                    }
                }
            }
        }
        let orig_seed = doc.header.handle_seed + 10;
        doc.header.handle_seed = orig_seed;

        let decoded = read(DwgWriter::write_to_vec(&doc).unwrap());
        assert_captured(&decoded);
        assert_eq!(
            decoded.header.handle_seed, orig_seed,
            "{version:?}: HANDSEED shifted during read (delta = {})",
            decoded.header.handle_seed as i64 - orig_seed as i64
        );

        let (bytes, report) = DwgWriter::write_to_vec_with_report(&decoded, &opts).unwrap();
        assert_eq!(report.encoded_count(), 0, "{version:?} encoded:\n{report}");
        assert_eq!(report.dropped_count(), 0, "{version:?} dropped:\n{report}");
        let vp_report = report.by_name("VIEWPORT").expect("VIEWPORT in report");
        assert_eq!(vp_report.verbatim, 1);
        assert_eq!(vp_report.encoded_total(), 0);

        let saved = read(bytes);
        assert_changes(&decoded, &saved, &[]);
        assert_eq!(saved.header.handle_seed, orig_seed, "{version:?}: HANDSEED shifted on save");

        let EntityType::Viewport(saved_vp) = saved.get_entity(vp_h).expect("viewport") else {
            panic!("expected viewport");
        };
        assert_eq!(saved_vp.frozen_layers, vec![frozen1_h, frozen2_h]);
        assert_eq!(saved.layers.get("FROZEN_A").unwrap().handle, frozen1_h);
        assert_eq!(saved.layers.get("FROZEN_B").unwrap().handle, frozen2_h);
    }
}

#[test]
fn add_line_preserves_insert_with_single_line_field_attribs_and_plain_inserts() {
    use crate::fields::NewField;
    use crate::tables::BlockRecord;

    let opts = DwgWriteOptions {
        preserve_unchanged_records: true,
    };

    for version in [DxfVersion::AC1024, DxfVersion::AC1018, DxfVersion::AC1032] {
        let mut doc = CadDocument::with_version(version);
        let mut block = BlockRecord::new("TITLEBLK");
        block.handle = doc.allocate_handle();
        block.block_entity_handle = doc.allocate_handle();
        block.block_end_handle = doc.allocate_handle();
        doc.block_records.add(block).unwrap();

        let def1 = AttributeDefinition::simple("DRAWING_NO");
        let def2 = AttributeDefinition::simple("REV");
        let def3 = AttributeDefinition::simple("TITLE");
        doc.add_entity_to_block(EntityType::AttributeDefinition(def1.clone()), "TITLEBLK")
            .unwrap();
        doc.add_entity_to_block(EntityType::AttributeDefinition(def2.clone()), "TITLEBLK")
            .unwrap();
        doc.add_entity_to_block(EntityType::AttributeDefinition(def3.clone()), "TITLEBLK")
            .unwrap();

        // Multiline INSERT (matches real AC1024 drawings mixing multiline
        // attributes, plain single-line ATTRIBs, and single-line FIELD ATTRIBs)
        let mut def_ml = AttributeDefinition::simple("NOTES");
        def_ml.is_multiline = true;
        def_ml.mtext_flag = MTextFlag::MultiLine;
        def_ml.default_value = "Line1\\PLine2".into();
        let mut ml_mtext = MText::with_value(&def_ml.default_value, Vector3::ZERO);
        ml_mtext.rectangle_width = 20.0;
        def_ml.embedded_mtext = Some(Box::new(ml_mtext));
        doc.add_entity_to_block(EntityType::AttributeDefinition(def_ml.clone()), "TITLEBLK")
            .unwrap();
        let mut ml_att = AttributeEntity::from_definition(&def_ml, Some("NoteA\\PNoteB".into()));
        ml_att.common.handle = doc.allocate_handle();
        let mut ins_ml = Insert::new("TITLEBLK", Vector3::new(90.0, 20.0, 0.0));
        ins_ml.attributes.push(ml_att);
        let ins_ml_h = doc.add_entity(EntityType::Insert(ins_ml)).unwrap();

        // Plain INSERT with plain single-line ATTRIBs
        let mut patt1 = AttributeEntity::from_definition(&def1, Some("PLAIN-1".into()));
        patt1.common.handle = doc.allocate_handle();
        let mut patt2 = AttributeEntity::from_definition(&def2, Some("0".into()));
        patt2.common.handle = doc.allocate_handle();
        let mut ins_plain = Insert::new("TITLEBLK", Vector3::new(50.0, 20.0, 0.0));
        ins_plain.attributes.push(patt1);
        ins_plain.attributes.push(patt2);
        let ins_plain_h = doc.add_entity(EntityType::Insert(ins_plain)).unwrap();

        // INSERT with single-line ATTRIBs carrying ACAD_FIELD -> FIELD (and FIELDLIST)
        let mut att1 = AttributeEntity::from_definition(&def1, Some("DWG-001".into()));
        att1.common.handle = doc.allocate_handle();
        let att1_h = att1.common.handle;
        let mut att2 = AttributeEntity::from_definition(&def2, Some("A".into()));
        att2.common.handle = doc.allocate_handle();
        let att2_h = att2.common.handle;
        let mut att3 = AttributeEntity::from_definition(&def3, Some("SITE PLAN".into()));
        att3.common.handle = doc.allocate_handle();
        let mut ins_field = Insert::new("TITLEBLK", Vector3::new(10.0, 20.0, 0.0));
        ins_field.attributes.push(att1);
        ins_field.attributes.push(att2);
        ins_field.attributes.push(att3);
        let ins_field_h = doc.add_entity(EntityType::Insert(ins_field)).unwrap();

        // Attach fields after adding INSERTs so FIELD/FIELDLIST/XDIC sit at the
        // highest handles in the file (above all top-level entities).
        doc.set_text_field(
            att1_h,
            "%<\\_FldIdx 0>%",
            vec![NewField::new("\\AcVar Filename \\f \"%fn2\"", "DWG-001")],
        )
        .expect("set_text_field on single-line ATTRIB 1");
        doc.set_text_field(
            att2_h,
            "%<\\_FldIdx 0>%",
            vec![NewField::new("\\AcVar Author", "A")],
        )
        .expect("set_text_field on single-line ATTRIB 2");

        let mut decoded = read(DwgWriter::write_to_vec(&doc).unwrap());
        assert_captured(&decoded);

        // Unmodified save invariant: encoded 0, dropped 0.
        let (unchanged_bytes, unchanged_report) =
            DwgWriter::write_to_vec_with_report(&decoded, &opts).unwrap();
        assert_eq!(unchanged_report.encoded_count(), 0, "{version:?}:\n{unchanged_report}");
        assert_eq!(unchanged_report.dropped_count(), 0, "{version:?}:\n{unchanged_report}");
        assert_changes(&decoded, &read(unchanged_bytes), &[]);

        // Allocator must start strictly above every record in the file
        // (including FIELD, FIELDLIST, ATTRIB, SEQEND, DICTIONARY).
        let max_source = decoded.raw_records.keys().copied().max().unwrap_or(0);
        assert!(
            decoded.next_handle() > max_source,
            "{version:?}: next_handle ({:#X}) must exceed max source handle ({:#X})",
            decoded.next_handle(),
            max_source
        );

        let ins_handles = |d: &CadDocument, h: Handle| match d.get_entity(h).unwrap() {
            EntityType::Insert(i) => (
                i.attributes.iter().map(|a| a.common.handle).collect::<Vec<_>>(),
                i.seqend_handle,
            ),
            _ => panic!(),
        };
        let before_field_ins = ins_handles(&decoded, ins_field_h);
        let before_plain_ins = ins_handles(&decoded, ins_plain_h);
        let before_ml_ins = ins_handles(&decoded, ins_ml_h);

        // Add ONLY one LINE
        let model = decoded.block_records.get("*Model_Space").unwrap().handle;
        let added = line(&mut decoded, 99.0);
        assert!(
            added.value() > max_source,
            "{version:?}: added LINE handle {added:?} collided with/below max source {max_source:#X}"
        );

        let (bytes, report) = DwgWriter::write_to_vec_with_report(&decoded, &opts).unwrap();
        assert_eq!(report.dropped_count(), 0, "{version:?}: dropped:\n{report}");
        assert_eq!(
            report.by_name("INSERT").unwrap().encoded_total(),
            0,
            "{version:?}: INSERT re-encoded:\n{report}"
        );
        assert_eq!(
            report.by_name("ATTRIB").unwrap().encoded_total(),
            0,
            "{version:?}: ATTRIB re-encoded:\n{report}"
        );
        assert_eq!(
            report.by_name("SEQEND").unwrap().encoded_total(),
            0,
            "{version:?}: SEQEND re-encoded:\n{report}"
        );
        assert_eq!(
            report.by_name("FIELD").unwrap().encoded_total(),
            0,
            "{version:?}: FIELD re-encoded:\n{report}"
        );
        assert_eq!(
            report.by_name("FIELDLIST").unwrap().encoded_total(),
            0,
            "{version:?}: FIELDLIST re-encoded:\n{report}"
        );
        let line_report = report.by_name("LINE").unwrap();
        assert_eq!(line_report.encoded_for(crate::DwgEncodeReason::NoRaw), 1);
        assert_eq!(line_report.encoded_total(), 1);
        let br_report = report.by_name("BLOCK_RECORD").unwrap();
        assert_eq!(br_report.encoded_total(), 1);
        assert_eq!(report.encoded_count(), 2, "{version:?}:\n{report}");

        let saved = read(bytes);
        assert_eq!(ins_handles(&saved, ins_field_h), before_field_ins, "{version:?} field INSERT handles changed");
        assert_eq!(ins_handles(&saved, ins_plain_h), before_plain_ins, "{version:?} plain INSERT handles changed");
        assert_eq!(ins_handles(&saved, ins_ml_h), before_ml_ins, "{version:?} multiline INSERT handles changed");
        assert_changes(&decoded, &saved, &[model, added]);
    }
}

#[test]
fn edited_insert_with_field_attributes_keeps_attrib_and_seqend_handles() {
    use crate::fields::NewField;
    use crate::tables::BlockRecord;

    let opts = DwgWriteOptions {
        preserve_unchanged_records: true,
    };

    for version in [DxfVersion::AC1024, DxfVersion::AC1018, DxfVersion::AC1032] {
        let mut doc = CadDocument::with_version(version);
        let mut block = BlockRecord::new("TAGBLK");
        block.handle = doc.allocate_handle();
        block.block_entity_handle = doc.allocate_handle();
        block.block_end_handle = doc.allocate_handle();
        doc.block_records.add(block).unwrap();

        let def1 = AttributeDefinition::simple("CODE");
        let def2 = AttributeDefinition::simple("NOTE");
        doc.add_entity_to_block(EntityType::AttributeDefinition(def1.clone()), "TAGBLK")
            .unwrap();
        doc.add_entity_to_block(EntityType::AttributeDefinition(def2.clone()), "TAGBLK")
            .unwrap();

        let mut att1 = AttributeEntity::from_definition(&def1, Some("F-1".into()));
        att1.common.handle = doc.allocate_handle();
        let att1_h = att1.common.handle;
        let mut att2 = AttributeEntity::from_definition(&def2, Some("Original".into()));
        att2.common.handle = doc.allocate_handle();
        let att2_h = att2.common.handle;
        let mut ins = Insert::new("TAGBLK", Vector3::new(5.0, 5.0, 0.0));
        ins.attributes.push(att1);
        ins.attributes.push(att2);
        let ins_h = doc.add_entity(EntityType::Insert(ins)).unwrap();
        doc.set_text_field(
            att1_h,
            "%<\\_FldIdx 0>%",
            vec![NewField::new("\\AcVar Filename \\f \"%fn2\"", "F-1")],
        )
        .expect("set_text_field");

        // Second untouched INSERT that must stay completely verbatim.
        let mut other_att = AttributeEntity::from_definition(&def1, Some("UNTOUCHED".into()));
        other_att.common.handle = doc.allocate_handle();
        let mut other_ins = Insert::new("TAGBLK", Vector3::new(30.0, 5.0, 0.0));
        other_ins.attributes.push(other_att);
        let other_ins_h = doc.add_entity(EntityType::Insert(other_ins)).unwrap();

        let mut decoded = read(DwgWriter::write_to_vec(&doc).unwrap());
        assert_captured(&decoded);

        let (orig_att_handles, orig_seqend, orig_xdic) = match decoded.get_entity(ins_h).unwrap() {
            EntityType::Insert(i) => (
                i.attributes.iter().map(|a| a.common.handle).collect::<Vec<_>>(),
                i.seqend_handle.expect("seqend"),
                i.attributes[0].common.xdictionary_handle,
            ),
            _ => panic!(),
        };

        // Legitimately edit the INSERT (move it and update plain attribute value).
        if let Some(EntityType::Insert(i)) = decoded.get_entity_mut(ins_h) {
            i.insert_point.x += 12.0;
            i.attributes[1].value = "Updated".into();
        }

        let (bytes, report) = DwgWriter::write_to_vec_with_report(&decoded, &opts).unwrap();
        assert_eq!(report.dropped_count(), 0, "{version:?}: dropped:\n{report}");
        assert_eq!(report.by_name("INSERT").unwrap().verbatim, 1);
        assert_eq!(report.by_name("INSERT").unwrap().encoded_total(), 1);
        assert_eq!(report.by_name("ATTRIB").unwrap().verbatim, 1);
        assert_eq!(report.by_name("ATTRIB").unwrap().encoded_total(), 2);
        assert_eq!(report.by_name("SEQEND").unwrap().verbatim, 1);
        assert_eq!(report.by_name("SEQEND").unwrap().encoded_total(), 1);
        assert_eq!(report.by_name("FIELD").unwrap().encoded_total(), 0);
        assert_eq!(report.by_name("FIELDLIST").unwrap().encoded_total(), 0);

        let saved = read(bytes);
        let (saved_att_handles, saved_seqend, saved_xdic, saved_val) =
            match saved.get_entity(ins_h).unwrap() {
                EntityType::Insert(i) => (
                    i.attributes.iter().map(|a| a.common.handle).collect::<Vec<_>>(),
                    i.seqend_handle.expect("seqend"),
                    i.attributes[0].common.xdictionary_handle,
                    i.attributes[1].value.clone(),
                ),
                _ => panic!(),
            };
        assert_eq!(saved_att_handles, orig_att_handles, "{version:?}: ATTRIB handles re-allocated");
        assert_eq!(saved_seqend, orig_seqend, "{version:?}: SEQEND handle re-allocated");
        assert_eq!(saved_xdic, orig_xdic, "{version:?}: ATTRIB xdictionary lost");
        assert_eq!(saved_val, "Updated");

        // No records added or dropped; only handles belonging to the edited
        // INSERT group may differ in raw bytes (unchanged att1/seqend may
        // re-encode identically).
        let before_keys: BTreeSet<u64> = decoded.raw_records.keys().copied().collect();
        let after_keys: BTreeSet<u64> = saved.raw_records.keys().copied().collect();
        assert_eq!(before_keys, after_keys, "{version:?}: handle set changed on edit");
        let allowed: BTreeSet<u64> = [ins_h, orig_seqend, att1_h, att2_h]
            .into_iter()
            .map(|h| h.value())
            .collect();
        let changed: BTreeSet<u64> = before_keys
            .iter()
            .copied()
            .filter(|h| decoded.raw_records[h] != saved.raw_records[h])
            .collect();
        assert!(changed.contains(&ins_h.value()), "{version:?}: edited INSERT must change");
        assert!(changed.contains(&att2_h.value()), "{version:?}: edited ATTRIB must change");
        assert!(
            changed.is_subset(&allowed),
            "{version:?}: unexpected records changed: {:?}",
            changed.difference(&allowed).collect::<Vec<_>>()
        );
        assert_eq!(
            decoded.raw_records[&other_ins_h.value()],
            saved.raw_records[&other_ins_h.value()]
        );
    }
}

#[test]
fn add_line_with_table_star_t_entities_above_handseed_keeps_block_verbatim_and_unique_handles() {
    use crate::tables::BlockRecord;

    let opts = DwgWriteOptions {
        preserve_unchanged_records: true,
    };

    for version in [DxfVersion::AC1021, DxfVersion::AC1024, DxfVersion::AC1032] {
        let mut doc = CadDocument::with_version(version);
        let mut table_block = BlockRecord::new("*T1");
        table_block.flags.anonymous = true;
        table_block.handle = doc.allocate_handle();
        table_block.block_entity_handle = doc.allocate_handle();
        table_block.block_end_handle = doc.allocate_handle();
        let table_block_handle = table_block.handle;
        doc.block_records.add(table_block).unwrap();

        let mut table = Table::new(Vector3::new(10.0, 20.0, 0.0), 2, 2);
        table.block_record_handle = Some(table_block_handle);
        table.block_name = "*T1".into();
        table.rows[0].cells[0] = TableCell::text("Header");
        table.rows[1].cells[0] = TableCell::text("Row1");
        let table_h = doc.add_entity(EntityType::Table(Box::new(table))).unwrap();

        // Place the *T1 block's LINEs at explicit handles well above the
        // document's prior HANDSEED, then simulate a stale HANDSEED sitting
        // right at the first *T1 LINE handle.
        let stale_seed = doc.header.handle_seed + 0x40;
        let mut t_line_handles = Vec::new();
        for i in 0..3u64 {
            let mut l = Line::from_points(
                Vector3::new(0.0, i as f64 * 5.0, 0.0),
                Vector3::new(20.0, i as f64 * 5.0, 0.0),
            );
            l.common.handle = Handle::new(stale_seed + i);
            l.common.reactors.push(table_h);
            t_line_handles.push(doc.add_entity_to_block(EntityType::Line(l), "*T1").unwrap());
        }

        let decoded = read(DwgWriter::write_to_vec(&doc).unwrap());
        assert_captured(&decoded);

        // Unmodified save invariant: encoded 0, dropped 0.
        let (unchanged_bytes, unchanged_report) =
            DwgWriter::write_to_vec_with_report(&decoded, &opts).unwrap();
        assert_eq!(unchanged_report.encoded_count(), 0, "{version:?}:\n{unchanged_report}");
        assert_eq!(unchanged_report.dropped_count(), 0, "{version:?}:\n{unchanged_report}");
        assert_changes(&decoded, &read(unchanged_bytes), &[]);

        let model = decoded.block_records.get("*Model_Space").unwrap().handle;
        let max_before = decoded.raw_records.keys().copied().max().unwrap();

        // Simulate a document whose HANDSEED and next_handle sit below the *T1 LINEs.
        let mut stale_doc = decoded.clone();
        stale_doc.next_handle = stale_seed;
        stale_doc.header.handle_seed = stale_seed;

        let added = line(&mut stale_doc, 99.0);
        assert!(
            !t_line_handles.contains(&added),
            "{version:?}: added LINE {added:?} collided with *T1 LINE handles {t_line_handles:?}"
        );
        assert!(
            added.value() > max_before,
            "{version:?}: added LINE {added:?} must sit above max existing handle {max_before:#X}"
        );

        let (bytes, report) = DwgWriter::write_to_vec_with_report(&stale_doc, &opts).unwrap();
        assert_eq!(report.dropped_count(), 0, "{version:?}: dropped:\n{report}");
        assert_eq!(
            report.by_name("ACAD_TABLE").unwrap().encoded_total(),
            0,
            "{version:?}: ACAD_TABLE re-encoded:\n{report}"
        );
        let line_report = report.by_name("LINE").unwrap();
        assert_eq!(
            line_report.verbatim, 3,
            "{version:?}: all 3 *T1 LINEs must stay verbatim:\n{report}"
        );
        assert_eq!(line_report.encoded_for(crate::DwgEncodeReason::NoRaw), 1);
        assert_eq!(line_report.encoded_total(), 1);
        let br_report = report.by_name("BLOCK_RECORD").unwrap();
        assert_eq!(
            br_report.encoded_total(),
            1,
            "{version:?}: only *Model_Space BLOCK_RECORD may encode:\n{report}"
        );
        assert_eq!(report.encoded_count(), 2, "{version:?}:\n{report}");

        let saved = read(bytes);
        assert_changes(&decoded, &saved, &[model, added]);

        // Every *T1 block entity keeps its exact handle, bytes, and reactor; no duplicates.
        let saved_t_block = saved
            .block_records
            .iter()
            .find(|r| r.handle == table_block_handle)
            .expect("*T1 block");
        assert_eq!(saved_t_block.entity_handles, t_line_handles);
        for &lh in &t_line_handles {
            let ent = saved.get_entity(lh).expect("*T1 LINE present");
            assert!(ent.common().reactors.contains(&table_h));
            assert_eq!(decoded.raw_records[&lh.value()], saved.raw_records[&lh.value()]);
        }
        // Check no duplicate handles across entities & objects.
        let mut seen = BTreeSet::new();
        for e in saved.entities() {
            assert!(seen.insert(e.common().handle), "duplicate entity handle {:?}", e.common().handle);
        }
        assert!(saved.header.handle_seed > added.value());
    }
}

#[test]
fn synchronize_handle_allocator_covers_folded_sub_entities() {
    use crate::tables::BlockRecord;

    let mut doc = CadDocument::with_version(DxfVersion::AC1024);
    let mut block = BlockRecord::new("SUBBLK");
    block.handle = doc.allocate_handle();
    block.block_entity_handle = doc.allocate_handle();
    block.block_end_handle = doc.allocate_handle();
    doc.block_records.add(block).unwrap();

    let high_att = Handle::new(doc.header.handle_seed + 0x50);
    let high_seq = Handle::new(doc.header.handle_seed + 0x51);
    let mut att = AttributeEntity::simple("TAG", "VAL");
    att.common.handle = high_att;
    let mut ins = Insert::new("SUBBLK", Vector3::ZERO);
    ins.attributes.push(att);
    ins.seqend_handle = Some(high_seq);
    doc.add_entity(EntityType::Insert(ins)).unwrap();

    // Force next_handle and HANDSEED below the folded ATTRIB/SEQEND handles.
    doc.next_handle = high_att.value() - 2;
    doc.header.handle_seed = high_att.value() - 2;
    doc.synchronize_handle_allocator();
    assert!(
        doc.next_handle() > high_seq.value(),
        "next_handle ({:#X}) must advance past folded ATTRIB/SEQEND ({:#X})",
        doc.next_handle(),
        high_seq.value()
    );
}

#[test]
fn object_writer_alloc_handle_never_collides_with_sub_entities_above_handseed() {
    use crate::tables::BlockRecord;

    let mut doc = CadDocument::with_version(DxfVersion::AC1024);
    let mut block = BlockRecord::new("WBLK");
    block.handle = doc.allocate_handle();
    block.block_entity_handle = doc.allocate_handle();
    block.block_end_handle = doc.allocate_handle();
    doc.block_records.add(block).unwrap();

    // INSERT 1 has a NULL-handle attribute so DwgObjectWriter::write_insert
    // must call alloc_handle() for its ATTRIB and SEQEND.
    let mut ins1 = Insert::new("WBLK", Vector3::ZERO);
    ins1.attributes.push(AttributeEntity::simple("A", "1"));
    let ins1_h = doc.add_entity(EntityType::Insert(ins1)).unwrap();

    // INSERT 2 has ATTRIB and SEQEND sitting right at the stale HANDSEED.
    let stale_seed = doc.header.handle_seed + 0x20;
    let mut att2 = AttributeEntity::simple("B", "2");
    att2.common.handle = Handle::new(stale_seed);
    let mut ins2 = Insert::new("WBLK", Vector3::new(10.0, 0.0, 0.0));
    ins2.attributes.push(att2);
    ins2.seqend_handle = Some(Handle::new(stale_seed + 1));
    let ins2_h = doc.add_entity(EntityType::Insert(ins2)).unwrap();

    // Set HANDSEED right onto INSERT 2's ATTRIB handle so a writer that
    // ignored folded sub-entities when seeding next_alloc_handle would collide.
    doc.header.handle_seed = stale_seed;

    let saved = read(DwgWriter::write_to_vec(&doc).unwrap());
    let (h1_atts, h1_seq) = match saved.get_entity(ins1_h).unwrap() {
        EntityType::Insert(i) => (
            i.attributes.iter().map(|a| a.common.handle).collect::<Vec<_>>(),
            i.seqend_handle.expect("ins1 seqend"),
        ),
        _ => panic!(),
    };
    let (h2_atts, h2_seq) = match saved.get_entity(ins2_h).unwrap() {
        EntityType::Insert(i) => (
            i.attributes.iter().map(|a| a.common.handle).collect::<Vec<_>>(),
            i.seqend_handle.expect("ins2 seqend"),
        ),
        _ => panic!(),
    };
    assert_eq!(h2_atts, vec![Handle::new(stale_seed)]);
    assert_eq!(h2_seq, Handle::new(stale_seed + 1));
    assert!(!h1_atts.contains(&Handle::new(stale_seed)));
    assert!(!h1_atts.contains(&Handle::new(stale_seed + 1)));
    assert_ne!(h1_seq, Handle::new(stale_seed));
    assert_ne!(h1_seq, Handle::new(stale_seed + 1));
}

#[test]
fn block_header_entity_handles_preserves_source_order_on_add() {
    let mut doc = CadDocument::with_version(DxfVersion::AC1024);
    let l1 = line(&mut doc, 1.0);
    let l2 = line(&mut doc, 2.0);
    let l3 = line(&mut doc, 3.0);
    let ms = doc.block_records.get("*Model_Space").unwrap().handle;
    // Simulate a source file whose *Model_Space handle list order differs from
    // record.entity_handles order, then add a new entity.
    doc.block_entity_handles.insert(ms, vec![l3, l1, l2]);
    let l4 = line(&mut doc, 4.0);
    let record = doc.block_records.get("*Model_Space").unwrap();
    let header_handles = doc.block_header_entity_handles(record, &record.entity_handles);
    assert_eq!(header_handles, vec![l3, l1, l2, l4]);
}

#[test]
fn dwg_load_synchronizes_next_handle_above_stale_handseed_objects() {
    use crate::io::dwg::dwg_document_builder::DwgDocumentBuilder;
    use crate::io::dwg::dwg_stream_readers::object_reader::DwgObjectReader;
    use crate::io::dwg::dwg_stream_writers::DwgObjectWriter;
    use crate::objects::XRecord;
    use std::sync::Arc;

    let mut doc = CadDocument::with_version(DxfVersion::AC1024);
    let root = doc.header.named_objects_dict_handle;
    let high_handle = Handle::new(0x500);
    let mut xrec = XRecord::named("HIGH_REC");
    xrec.handle = high_handle;
    xrec.owner = root;
    doc.objects.insert(high_handle, ObjectType::XRecord(xrec));
    if let Some(ObjectType::Dictionary(d)) = doc.objects.get_mut(&root) {
        d.add_entry("HIGH_REC", high_handle);
    }

    let (objects_buf, handle_map, _, _) = DwgObjectWriter::new(&doc).unwrap().write();
    let map: super::SeededMap<u64, i64> = handle_map
        .into_iter()
        .map(|(h, off)| (h, i64::from(off)))
        .collect();
    let obj_reader = DwgObjectReader::with_handle_map(
        Arc::new(objects_buf),
        DxfVersion::AC1024,
        map,
        encoding_rs::WINDOWS_1252,
    )
    .unwrap();

    // Simulate a source DWG whose header HANDSEED is stale (below high_handle).
    let mut loaded = CadDocument::with_version(DxfVersion::AC1024);
    loaded.header.handle_seed = 0x10;
    let mut builder = DwgDocumentBuilder::new(obj_reader);
    builder.set_capture_raw_records(true);
    let _ = builder.build_with_stats(&mut loaded);

    assert!(
        loaded.next_handle() > high_handle.value(),
        "next_handle ({:#X}) must exceed max source record handle ({:#X}) when HANDSEED was stale",
        loaded.next_handle(),
        high_handle.value()
    );
}
