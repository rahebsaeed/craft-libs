//! Picture bullets (`w:numPicBullet` + `w:lvlPicBulletId`, ISO/IEC 29500-1 §17.9.25): the image
//! a list level draws in place of its label text. Hand-written fixtures and documents built from
//! the model, no files produced by Word.

use std::collections::BTreeMap;
use std::io::Read;
use std::sync::Arc;

use craft_wordmodel::numbering::{ListKind, PicBullet};
use craft_wordmodel::props::{CharProps, NumRef};
use craft_wordmodel::{Document, Paragraph, para_block};

const W_NS: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture""#;

const ROOT_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;

fn unzip(bytes: &[u8]) -> BTreeMap<String, Vec<u8>> {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut out = BTreeMap::new();
    for i in 0..z.len() {
        let mut f = z.by_index(i).unwrap();
        let mut b = Vec::new();
        f.read_to_end(&mut b).unwrap();
        assert!(out.insert(f.name().unwrap().to_string(), b).is_none(), "duplicate part {}", f.name().unwrap());
    }
    out
}

fn text(files: &BTreeMap<String, Vec<u8>>, name: &str) -> String {
    String::from_utf8(files.get(name).unwrap_or_else(|| panic!("no {name} in {:?}", files.keys())).clone()).unwrap()
}

fn rels(list: &[(&str, &str, &str)]) -> String {
    let mut s =
        String::from(r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#);
    for (id, ty, target) in list {
        s.push_str(&format!(
            r#"<Relationship Id="{id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{ty}" Target="{target}"/>"#
        ));
    }
    s.push_str("</Relationships>");
    s
}

/// A package with `body` as the document body and extra (path, bytes) parts.
fn package(body: &str, doc_rels: &[(&str, &str, &str)], extra: &[(&str, &[u8])]) -> Vec<u8> {
    let doc = format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document {W_NS}><w:body>{body}</w:body></w:document>"#);
    let r = rels(doc_rels);
    let mut entries: Vec<(&str, &[u8])> =
        vec![("_rels/.rels", ROOT_RELS.as_bytes()), ("word/document.xml", doc.as_bytes()), ("word/_rels/document.xml.rels", r.as_bytes())];
    entries.extend_from_slice(extra);
    super::fixtures::zip(&entries)
}

fn tiny_png() -> Vec<u8> {
    let img = image::RgbaImage::from_fn(3, 2, |x, y| image::Rgba([x as u8 * 80, y as u8 * 120, 200, 255]));
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

/// A document with one bulleted list whose level 0 draws picture bullet `1` instead of text.
fn picture_bullet_doc() -> (Document, String, Vec<u8>) {
    let mut d = Document::new();
    let png = tiny_png();
    let key = d.add_media(png.clone(), "png");
    let num = Arc::make_mut(&mut d.numbering).add_list(ListKind::Bullet);
    Arc::make_mut(&mut d.numbering).pic_bullets.push(PicBullet { id: 1, media: key.clone(), w: 12.0, h: 10.0 });
    let abs = d.numbering.nums.iter().find(|n| n.id == num).expect("the num").abstract_id;
    let lvl = Arc::make_mut(&mut d.numbering).abstracts.iter_mut().find(|a| a.id == abs).expect("the abstract").levels.get_mut(0).expect("level 0");
    lvl.pic = Some(1);
    lvl.text = String::new();
    let mut p = Paragraph::with_text("item", CharProps::default());
    p.props.numbering = Some(NumRef { num, level: 0 });
    d.body = vec![para_block(p)];
    (d, key, png)
}

/// A picture bullet saves and comes back: the picture's id, image key and extent, the level's
/// `w:lvlPicBulletId` with its emptied text, and the image bytes in the package.
#[test]
fn picture_bullets_round_trip() {
    let (d, key, png) = picture_bullet_doc();
    let bytes = craft_docx::write(&d).expect("write");
    let r = craft_docx::read(&bytes).expect("read");
    assert_eq!(r.numbering, d.numbering, "the numbering part round-trips whole");
    assert_eq!(r.media.get(&key).map(|b| b.as_slice()), Some(png.as_slice()), "the picture's bytes come back");
}

/// The markup a picture bullet saves: `w:numPicBullet` first in CT_Numbering, the level's
/// `w:lvlPicBulletId` between `w:lvlText` and `w:lvlJc` (CT_Lvl's sequence), the image related
/// from the numbering part's own relationships, and its bytes among the package's media.
#[test]
fn picture_bullets_write_their_markup_and_relationships() {
    let (d, _, _) = picture_bullet_doc();
    let bytes = craft_docx::write(&d).expect("write");
    let files = unzip(&bytes);
    let numbering = text(&files, "word/numbering.xml");
    let first_pb = numbering.find("<w:numPicBullet").expect("a numPicBullet");
    let first_abs = numbering.find("<w:abstractNum").expect("an abstractNum");
    assert!(first_pb < first_abs, "numPicBullet opens CT_Numbering: {numbering}");
    assert!(numbering.contains(r#"<w:numPicBullet w:numPicBulletId="1">"#), "{numbering}");
    assert!(numbering.contains(r#"<w:lvlPicBulletId w:val="1"/>"#), "{numbering}");
    let lvl_text = numbering.find("<w:lvlText").expect("a lvlText");
    let pic_id = numbering.find("<w:lvlPicBulletId").expect("a lvlPicBulletId");
    let lvl_jc = numbering.find("<w:lvlJc").expect("a lvlJc");
    assert!(lvl_text < pic_id && pic_id < lvl_jc, "CT_Lvl order: {numbering}");
    let rels = text(&files, "word/_rels/numbering.xml.rels");
    assert!(rels.contains(r#"Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image""#), "{rels}");
    assert!(rels.contains(r#"Target="media/"#), "{rels}");
    assert!(files.keys().any(|k| k.starts_with("word/media/")), "the picture's bytes are in the package: {:?}", files.keys());
    // A document without picture bullets gains no relationships part for its numbering.
    let plain = craft_docx::write(&Document::new()).expect("write");
    assert!(!unzip(&plain).contains_key("word/_rels/numbering.xml.rels"));
}

/// A hand-written `w:numPicBullet` (spec shape, from §17.9.25) reads into the model: the id, the
/// extent converted from EMU to points, the image through the numbering part's relationships, and
/// the level's reference with its emptied text.
#[test]
fn a_hand_written_picture_bullet_reads() {
    let png = tiny_png();
    let numbering = format!(
        r#"<w:numbering {W_NS}><w:numPicBullet w:numPicBulletId="7"><w:drawing><wp:inline distT="0" distB="0" distL="0" distR="0"><wp:extent cx="152400" cy="127000"/><wp:effectExtent l="0" t="0" r="0" b="0"/><wp:docPr id="7" name="Picture Bullet 7"/><wp:cNvGraphicFramePr/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="0" name="image1.png"/><pic:cNvPicPr><a:picLocks noChangeAspect="1" noChangeArrowheads="1"/></pic:cNvPicPr></pic:nvPicPr><pic:blipFill><a:blip r:embed="rId9"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="152400" cy="127000"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:numPicBullet><w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="bullet"/><w:lvlText w:val=""/><w:lvlPicBulletId w:val="7"/><w:lvlJc w:val="left"/></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
    );
    let body = r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>Item</w:t></w:r></w:p>"#;
    let numbering_rels = r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId9" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/image1.png"/></Relationships>"#;
    let bytes = package(
        body,
        &[("rId1", "numbering", "numbering.xml")],
        &[
            ("word/numbering.xml", numbering.as_bytes()),
            ("word/_rels/numbering.xml.rels", numbering_rels.as_bytes()),
            ("word/media/image1.png", &png),
        ],
    );
    let d = craft_docx::read(&bytes).expect("read");
    assert_eq!(d.numbering.pic_bullets, vec![PicBullet { id: 7, media: "image1.png".into(), w: 12.0, h: 10.0 }]);
    let lvl = d.numbering.level(1, 0).expect("the list's level 0");
    assert_eq!(lvl.pic, Some(7), "the level points at the picture");
    assert_eq!(lvl.text, "", "the picture replaces the text");
    assert_eq!(d.media.get("image1.png").map(|b| b.as_slice()), Some(png.as_slice()), "the bytes loaded");
}

/// A `w:lvlPicBulletId` no `w:numPicBullet` defines stays set and resolves to nothing: the level
/// falls back to its text rather than failing the file.
#[test]
fn a_level_pointing_at_no_picture_still_reads() {
    let numbering = format!(
        r#"<w:numbering {W_NS}><w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="bullet"/><w:lvlText w:val="•"/><w:lvlPicBulletId w:val="99"/><w:lvlJc w:val="left"/></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
    );
    let body = r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>Item</w:t></w:r></w:p>"#;
    let bytes = package(body, &[("rId1", "numbering", "numbering.xml")], &[("word/numbering.xml", numbering.as_bytes())]);
    let d = craft_docx::read(&bytes).expect("read");
    assert!(d.numbering.pic_bullets.is_empty(), "no picture bullet is registered");
    assert_eq!(d.numbering.level(1, 0).expect("the level").pic, Some(99), "the reference is kept");
}
