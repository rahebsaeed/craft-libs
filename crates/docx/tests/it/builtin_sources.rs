//! The built-in source manager's package contract: `customXml/item1.xml` carries the
//! package's `application/xml` type and the bibliography schema declared by the itemProps
//! part is attached in `settings.xml` as `w:attachedSchema`. The writer once guessed an
//! unregistered `…customXml+xml` type and never attached the schema, so every
//! sources document failed package validation (CT-MISMATCH plus a coverage note).

use craft_docx::{read, write};
use craft_wordmodel::{Document, Source};
use std::io::Read;

const BIB_SCHEMA: &str = "http://schemas.openxmlformats.org/officeDocument/2006/bibliography";

fn part(docx: &[u8], name: &str) -> String {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(docx)).unwrap();
    let mut s = String::new();
    z.by_name(name).unwrap().read_to_string(&mut s).unwrap();
    s
}

#[test]
fn sources_document_declares_xml_type_and_attaches_schema() {
    let mut d = Document::from_text("Cites one source.");
    d.sources.push(Source {
        tag: "Smi24".into(),
        kind: "book".into(),
        author: "Smith, John".into(),
        title: "Deep Work in Practice".into(),
        year: "2024".into(),
        ..Default::default()
    });
    let out = write(&d).unwrap();

    // The item store is a plain `.xml` part: the package Default is `application/xml`, and
    // no override may guess anything else.
    let types = part(&out, "[Content_Types].xml");
    assert!(!types.contains("application/vnd.openxmlformats-officedocument.customXml+xml"), "the item1.xml override must not guess a type: {types}");
    assert!(types.contains(r#"<Default Extension="xml" ContentType="application/xml"/>"#), "the package declares xml as application/xml: {types}");
    assert!(!types.contains(r#"PartName="/customXml/item1.xml""#), "item1.xml uses the package's xml default, with no override: {types}");

    // The schema the itemProps part declares is attached in settings.xml, in schema order:
    // after compat/mathPr and before themeFontLang when either is written.
    let settings = part(&out, "word/settings.xml");
    let needle = format!(r#"<w:attachedSchema w:val="{BIB_SCHEMA}"/>"#);
    let at = settings.find(&needle).unwrap_or_else(|| panic!("bibliography schema attached: {settings}"));
    for earlier in ["</w:compat>", "<m:mathPr"] {
        if let Some(pos) = settings.find(earlier) {
            assert!(at > pos, "`w:attachedSchema` stays after {earlier}: {settings}");
        }
    }
    if let Some(pos) = settings.find("<w:themeFontLang") {
        assert!(at < pos, "`w:attachedSchema` stays before `w:themeFontLang`: {settings}");
    }

    // The two declarations cannot drift: itemProps names the same schema.
    let props = part(&out, "customXml/itemProps1.xml");
    assert!(props.contains(BIB_SCHEMA), "itemProps declares the schema: {props}");

    // And the document still round-trips with its source.
    let back = read(&out).unwrap();
    assert_eq!(back.sources.len(), 1);
    assert_eq!(back.sources[0].tag, "Smi24");
}

fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zw = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, bytes) in entries {
        zw.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        std::io::Write::write_all(&mut zw, bytes).unwrap();
    }
    zw.finish().unwrap().into_inner()
}

/// A Word-origin package: settings the model doesn't own (`w:rsids`) force the merge path on
/// save, and `customXml/item1.xml` carries the sources the reader loads.
fn word_origin(settings: &str) -> Vec<u8> {
    let w_ns = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    let pkg_rel = "http://schemas.openxmlformats.org/package/2006/relationships";
    let doc_rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/";
    let document = format!(r#"<w:document xmlns:w="{w_ns}"><w:body><w:p><w:r><w:t>Cites one source.</w:t></w:r></w:p></w:body></w:document>"#);
    let root_rels = format!(
        r#"<Relationships xmlns="{pkg_rel}"><Relationship Id="rId1" Type="{doc_rel}officeDocument" Target="word/document.xml"/></Relationships>"#
    );
    let doc_rels = format!(
        r#"<Relationships xmlns="{pkg_rel}"><Relationship Id="rId1" Type="{doc_rel}settings" Target="settings.xml"/><Relationship Id="rId2" Type="{doc_rel}customXml" Target="../customXml/item1.xml"/></Relationships>"#
    );
    let types = r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/customXml/itemProps1.xml" ContentType="application/vnd.openxmlformats-officedocument.customXmlProperties+xml"/></Types>"#.to_string();
    let sources = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><b:Sources xmlns:b="http://schemas.openxmlformats.org/officeDocument/2006/bibliography"><b:Source><b:Tag>Smi24</b:Tag><b:SourceType>Book</b:SourceType><b:Author><b:Author><b:NameList><b:Person><b:Last>Smith</b:Last><b:First>John</b:First></b:Person></b:NameList></b:Author></b:Author><b:Title>Deep Work in Practice</b:Title><b:Year>2024</b:Year></b:Source></b:Sources>"#.to_string();
    let props = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><ds:datastoreItem xmlns:ds="http://schemas.openxmlformats.org/officeDocument/2006/customXml" ds:itemID="{3315B9A8-2323-4554-B8B2-1234567890AB}"><ds:schemaRefs><ds:schemaRef ds:uri="http://schemas.openxmlformats.org/officeDocument/2006/bibliography"/></ds:schemaRefs></ds:datastoreItem>"#;
    zip(&[
        ("[Content_Types].xml", types.as_bytes()),
        ("_rels/.rels", root_rels.as_bytes()),
        ("word/document.xml", document.as_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes()),
        ("word/settings.xml", settings.as_bytes()),
        ("customXml/item1.xml", sources.as_bytes()),
        ("customXml/itemProps1.xml", props.as_bytes()),
    ])
}

/// The merge path must attach the schema too: an original `w:attachedSchema` is kept byte for
/// byte (never regenerated into a duplicate), and one the original lacks is inserted at its
/// CT_Settings position after `w:rsids`.
#[test]
fn merge_path_attaches_the_schema_without_dropping_an_original() {
    let ns = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;
    let with_rsids = format!(r#"<w:settings {ns}><w:defaultTabStop w:val="720"/><w:rsids><w:rsidRoot w:val="00112233"/></w:rsids></w:settings>"#);
    let out = write(&read(&word_origin(&with_rsids)).unwrap()).unwrap();
    let settings = part(&out, "word/settings.xml");
    let attached = format!(r#"<w:attachedSchema w:val="{BIB_SCHEMA}"/>"#);
    let at = settings.find(&attached).unwrap_or_else(|| panic!("schema attached on the merge path: {settings}"));
    assert!(
        settings.find("</w:rsids>").is_some_and(|rsids| at > rsids),
        "merged settings keep the original's `w:rsids` with the schema after it: {settings}"
    );
    assert_eq!(settings.matches("<w:attachedSchema").count(), 1, "{settings}");
    assert_eq!(read(&out).unwrap().sources.len(), 1);

    // An original of the file's own survives byte for byte, in place of the generated one.
    let original_form = format!(r#"<w:attachedSchema w:val="{BIB_SCHEMA}"></w:attachedSchema>"#);
    let with_schema =
        format!(r#"<w:settings {ns}><w:defaultTabStop w:val="720"/><w:rsids><w:rsidRoot w:val="00112233"/></w:rsids>{original_form}</w:settings>"#);
    let out = write(&read(&word_origin(&with_schema)).unwrap()).unwrap();
    let settings = part(&out, "word/settings.xml");
    assert!(settings.contains(&original_form), "the original bytes are kept: {settings}");
    assert_eq!(settings.matches("<w:attachedSchema").count(), 1, "never a duplicate: {settings}");
}
