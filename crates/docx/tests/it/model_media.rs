//! A 3-D model in the document keeps its own part name and content type through a save and
//! reopen: `word/media/image1.glb` written as `model/gltf-binary`, an `.stl` kept as itself —
//! never re-sniffed into a picture's extension around bytes that are not a picture.

use std::io::Read;

use craft_wordmodel::{Block, Document, InlineObject, Paragraph};

fn image(key: String) -> InlineObject {
    InlineObject::Image {
        media: key,
        w: 216.0,
        h: 216.0,
        alt: "model.glb".into(),
        float: Default::default(),
        crop: [0.0; 4],
        ole: None,
        fx: Default::default(),
    }
}

/// A document holding two models: a GLB (its `glTF` header, as the engine stores it) and an
/// ASCII STL. The writer does not parse either — it keeps what the keys say they are.
fn with_models() -> (Document, Vec<u8>, Vec<u8>) {
    let glb = b"glTF\x02\x00\x00\x00<\x00\x00\x00JSON{\"asset\":{\"version\":\"2.0\"}}".to_vec();
    let stl = b"solid m\nfacet normal 0 0 0\nouter loop\nvertex 0 0 0\nendloop\nendfacet\nendsolid m\n".to_vec();
    let mut d = Document::from_text("A model, then another.");
    let g = d.add_media(glb.clone(), "glb");
    let s = d.add_media(stl.clone(), "stl");
    let mut first = Paragraph::new();
    first.insert_object(0, image(g), &Default::default()).unwrap();
    let mut second = Paragraph::new();
    second.insert_object(0, image(s), &Default::default()).unwrap();
    d.body = vec![std::sync::Arc::new(Block::Para(first)), std::sync::Arc::new(Block::Para(second))];
    (d, glb, stl)
}

#[test]
fn model_parts_keep_their_names_and_content_types() {
    let (d, glb, stl) = with_models();
    let bytes = craft_docx::write(&d).expect("write");
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).expect("zip");
    let names: Vec<String> = z.file_names().map(|n| n.expect("a name").to_string()).collect();
    let media: Vec<&String> = names.iter().filter(|n| n.starts_with("word/media/")).collect();
    assert_eq!(media.len(), 2, "both model parts are written: {media:?}");
    assert!(media.iter().any(|n| n.ends_with("image1.glb")), "the GLB keeps its name: {media:?}");
    assert!(media.iter().any(|n| n.ends_with("image2.stl")), "the STL keeps its name: {media:?}");
    assert!(!media.iter().any(|n| n.ends_with(".bin")), "nothing was re-sniffed as a picture: {media:?}");

    let mut types = String::new();
    z.by_name("[Content_Types].xml").unwrap().read_to_string(&mut types).unwrap();
    assert!(types.contains(r#"Extension="glb""#) && types.contains("model/gltf-binary"), "the GLB's registered type: {types}");
    assert!(types.contains(r#"Extension="stl""#), "the STL keeps a Default of its own: {types}");

    // Reopen: the keys, the bytes and the objects are as saved.
    let back = craft_docx::read(&bytes).expect("read");
    let keys: Vec<String> = back
        .body
        .iter()
        .filter_map(|b| match &**b {
            Block::Para(p) => p.objects.iter().find_map(|o| match o {
                InlineObject::Image { media, .. } => Some(media.clone()),
                _ => None,
            }),
            _ => None,
        })
        .collect();
    assert_eq!(keys.len(), 2, "both boxes reopened");
    assert!(keys[0].ends_with(".glb") && keys[1].ends_with(".stl"), "their keys keep the extensions: {keys:?}");
    assert_eq!(back.media.get(&keys[0]).map(|b| b.as_slice()), Some(&glb[..]), "the GLB bytes are intact");
    assert_eq!(back.media.get(&keys[1]).map(|b| b.as_slice()), Some(&stl[..]), "the STL bytes are intact");
}

/// A key with no extension is still sniffed into a picture's name, as before: the change only
/// trusts an extension a key already carries.
#[test]
fn an_extensionless_media_key_is_still_sniffed() {
    let mut d = Document::from_text("A picture with no name.");
    let png = b"\x89PNG\r\n\x1a\n0000".to_vec();
    let key = d.add_media(png, "");
    let k = key.clone();
    let mut p = Paragraph::new();
    p.insert_object(0, image(k), &Default::default()).unwrap();
    d.body = vec![std::sync::Arc::new(Block::Para(p))];

    let bytes = craft_docx::write(&d).expect("write");
    let z = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).expect("zip");
    let names: Vec<String> = z.file_names().map(|n| n.expect("a name").to_string()).collect();
    assert!(names.iter().any(|n| n.starts_with("word/media/") && n.ends_with(".png")), "sniffed to png: {names:?}");
}
