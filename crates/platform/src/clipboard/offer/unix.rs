//! The offer on Linux and the BSDs.
//!
//! Wayland when `WAYLAND_DISPLAY` is set and the compositor has a data-control protocol, else
//! X11: the order arboard picks its own backend in. On Wayland a write is one offer from
//! `wl_clipboard_rs::copy` with SVG, PDF, the PNG of a bitmap and the owner marker in it; on X11
//! this process owns the selection itself — a hidden window that serves every target a reader
//! asks the copy by, `STRING` and `text/plain` included, which arboard's own owner refused by
//! exact format match — and a file list goes to arboard.

use std::io::Read;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use wl_clipboard_rs::copy::{self, MimeSource, Options, Source};
use wl_clipboard_rs::paste::{self, ClipboardType, Seat, get_contents, get_mime_types_ordered};

use super::{Plan, Primary, arboard_write};
use crate::clipboard::reopen::{Asker, Reopen};
use crate::clipboard::types::{
    BITMAP, ClipboardError, ClipboardImage, EMF, EPS, GNOME_COPIED_FILES, HTML, MATHML, PDF, PNG, RGBA8, RTF, SVG, TEXT, URI_LIST,
};

/// The Wayland text type the copy's text goes under.
const UTF8_TEXT: &str = "text/plain;charset=utf-8";
/// The plain-text names a Wayland offer serves its text under. The offer lists them itself:
/// wl-clipboard-rs would fill them from the first type it counts as text, which can be HTML or
/// SVG markup (any type ending in `xml`).
const TEXT_ALIASES: [&str; 5] = [UTF8_TEXT, "text/plain", "UTF8_STRING", "STRING", "TEXT"];
/// The X11 targets a plain-text copy serves its bytes under: `UTF8_STRING` for readers that
/// prefer UTF-8, the `text/plain` names a compositor's bridge reads a Wayland client's paste
/// from — mutter maps `text/plain` to `STRING` when the owner offers it, and otherwise requests
/// the literal `text/plain` atom, neither of which arboard stored, so a browser pasted an empty
/// box — and `TEXT` for ICCCM readers.
const X11_TEXT_TARGETS: [&str; 6] = ["UTF8_STRING", "text/plain;charset=utf-8", "text/plain;charset=UTF-8", "text/plain", "STRING", "TEXT"];
/// The MIME type of the owner marker in a Wayland offer.
const OWNER_MIME: &str = "application/x-craft-clipboard-owner";
/// RTF types a clipboard may offer, best first.
const RTF_MIMES: [&str; 3] = ["text/rtf", "application/rtf", "text/richtext"];
/// Most formats looked at, so a hostile owner's list can't make the app allocate without end.
const MAX_TYPES: usize = 128;

/// How this process's last write can be recognised later.
#[derive(Clone, Copy)]
enum Mark {
    /// Nothing this process wrote is on offer.
    Nothing,
    /// A write that carries no marker and recorded no selection owner, so ownership can't be told.
    Unmarked,
    /// An X11 write; the window that owned the selection after it.
    X11(u32),
}

/// Whether an outage of the X11 connection for `TARGETS` has been logged and not yet followed by
/// "available again".
static X11_LOGGED: AtomicBool = AtomicBool::new(false);

/// The cached X11 connection for `TARGETS` and the selection owner, and how the last write
/// can be recognised.
pub(super) struct State {
    x11: Reopen<x11::Targets>,
    mark: Mark,
    /// This process's own X11 selection owner, started the first write that needs it.
    owner: Option<x11::Owner>,
}

impl State {
    pub(super) fn new() -> Self {
        Self { x11: Reopen::new(&X11_LOGGED).named("the X11 connection for the clipboard's formats"), mark: Mark::Nothing, owner: None }
    }

    /// Nothing this process wrote is on offer any more.
    pub(super) fn forget(&mut self) {
        self.mark = Mark::Nothing;
        if let Some(owner) = &self.owner {
            owner.clear();
        }
    }

    /// The selection claimed with `offered` and served by this process's own owner; `false`
    /// when it can't run — no X11 display — so the write falls back to arboard.
    fn serve(&mut self, offered: WaylandOffer) -> bool {
        if self.owner.is_none() {
            self.owner = x11::Owner::start();
        }
        self.owner.as_ref().is_some_and(|owner| owner.write(offered))
    }

    /// The connection, opened again after a failure only once its wait is over: the paste probe
    /// ([`probe_formats`]) waits the growing wait, a Copy or Paste a second at most.
    fn targets_for(&mut self, asker: Asker) -> Option<&x11::Targets> {
        let open = || x11::Targets::connect().ok_or_else(|| "no X11 display".to_string());
        self.x11.get(asker, Instant::now, open, |_| "X11").map(|targets| &*targets)
    }

    fn targets(&mut self) -> Option<&x11::Targets> {
        self.targets_for(Asker::User)
    }
}

/// Whether the target or MIME names in `offered` contain a format that can be read as `mime`.
/// Text includes the X11 text targets; a bitmap is `image/png`, the only bitmap arboard reads
/// on Linux.
pub(super) fn offered_has(offered: &[String], mime: &str) -> bool {
    let any = |names: &[&str]| offered.iter().any(|offer| names.iter().any(|name| offer.eq_ignore_ascii_case(name)));
    match mime {
        TEXT => any(&["text/plain", UTF8_TEXT, "UTF8_STRING", "STRING", "TEXT"]),
        HTML => any(&[HTML]),
        RTF => rtf_target(offered).is_some(),
        MATHML => any(&[MATHML]),
        SVG => any(&[SVG]),
        PDF => any(&[PDF]),
        EMF => any(&[EMF]),
        EPS => any(&[EPS]),
        BITMAP | RGBA8 | PNG => any(&[PNG]),
        // GNOME Files' own list reads as copied files too.
        URI_LIST => any(&[URI_LIST, GNOME_COPIED_FILES]),
        _ => false,
    }
}

/// The target that carries RTF among `offered`.
pub(super) fn rtf_target(offered: &[String]) -> Option<&'static str> {
    RTF_MIMES.into_iter().find(|mime| offered.iter().any(|offer| offer == mime))
}

/// Whether a read of `len` bytes with `remaining` left under `cap` is complete.
pub(super) fn complete(len: usize, remaining: usize, cap: usize) -> bool {
    remaining == 0 && len <= cap
}

/// What one piece of an X11 transfer sent in pieces (INCR) does to the bytes read so far.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Piece {
    /// The piece was added; the next one follows.
    More,
    /// An empty piece: the transfer is whole.
    Done,
    /// The piece, with the `remaining` bytes not yet read from it, would pass the cap.
    TooLarge,
}

/// Adds `piece`, with `remaining` bytes of it left unread, to `out`, which may hold at most `cap`
/// bytes in all.
pub(super) fn add_piece(out: &mut Vec<u8>, piece: &[u8], remaining: usize, cap: usize) -> Piece {
    if piece.is_empty() && remaining == 0 {
        return Piece::Done;
    }
    if out.len().saturating_add(piece.len()).saturating_add(remaining) > cap {
        return Piece::TooLarge;
    }
    out.extend_from_slice(piece);
    Piece::More
}

/// The Wayland offer's MIME types, best first; `None` outside Wayland or without a data-control
/// protocol, where X11 answers.
fn wayland_types() -> Option<Vec<String>> {
    std::env::var_os("WAYLAND_DISPLAY")?;
    match get_mime_types_ordered(ClipboardType::Regular, Seat::Unspecified) {
        Ok(types) => Some(limit_types(types)),
        // Nothing is copied.
        Err(paste::Error::NoSeats | paste::Error::ClipboardEmpty | paste::Error::NoMimeType) => Some(Vec::new()),
        Err(error) => {
            log::debug!("no Wayland data control for the clipboard, using X11: {error}");
            None
        }
    }
}

/// The first [`MAX_TYPES`] of a Wayland offer's `types`, followed by the file-list types
/// ([`URI_LIST`] and [`GNOME_COPIED_FILES`], in any letter case) the offer lists after them.
pub(super) fn limit_types(mut types: Vec<String>) -> Vec<String> {
    let later: Vec<String> = types
        .iter()
        .skip(MAX_TYPES)
        .filter(|name| [URI_LIST, GNOME_COPIED_FILES].iter().any(|mime| name.eq_ignore_ascii_case(mime)))
        .take(2)
        .cloned()
        .collect();
    types.truncate(MAX_TYPES);
    types.extend(later);
    types
}

/// One Wayland MIME type's bytes, at most `limit` of them.
fn wayland_read(mime: &str, limit: u64) -> Result<Option<Vec<u8>>, ClipboardError> {
    let (pipe, _) = match get_contents(ClipboardType::Regular, Seat::Unspecified, paste::MimeType::Specific(mime)) {
        Ok(contents) => contents,
        Err(paste::Error::NoSeats | paste::Error::ClipboardEmpty | paste::Error::NoMimeType) => return Ok(None),
        Err(error) => return Err(ClipboardError::Other(error.to_string())),
    };
    let mut out = Vec::new();
    pipe.take(limit.saturating_add(1)).read_to_end(&mut out).map_err(|error| ClipboardError::Other(error.to_string()))?;
    if out.len() as u64 > limit {
        return Err(ClipboardError::TooLarge { limit });
    }
    Ok(Some(out))
}

/// `pixels` as PNG bytes, for a Wayland offer whose copy gave its bitmap as pixels only.
fn encode_png(pixels: &ClipboardImage) -> Result<Vec<u8>, ClipboardError> {
    let mut png = Vec::new();
    craft_png::write_8bit(&mut png, pixels.width, pixels.height, craft_png::Layout::Rgba, &pixels.rgba).map_err(|error| match error {
        craft_png::EncodeError::Dimensions(..) | craft_png::EncodeError::SampleLength { .. } => ClipboardError::BadImage,
        craft_png::EncodeError::Png(error) => ClipboardError::Other(error.to_string()),
    })?;
    Ok(png)
}

/// A Wayland offer's MIME types with their bytes, in the order offered.
type WaylandOffer = Vec<(&'static str, Vec<u8>)>;

/// The plan as one Wayland offer with the owner marker, and the index of the first flavour
/// written. A bitmap given as pixels only is encoded as PNG here, and a failed encoding is the
/// write's error. The plain-text names ([`TEXT_ALIASES`]) hold the copy's text, or without text
/// its HTML, RTF or MathML, the first of them the copy has; a copy with none of these offers no
/// plain text. `None` when the plan needs arboard (a file list) or offers nothing.
pub(super) fn wayland_offer(plan: &Plan<'_>, owner: &[u8]) -> Result<Option<(usize, WaylandOffer)>, ClipboardError> {
    let text = |part: &Option<super::Part<'_>>, mime: &'static str| part.as_ref().map(|part| (part.index, mime, part.text.as_bytes().to_vec()));
    let parts: Vec<(usize, &'static str, Vec<u8>)> = match plan.primary() {
        Some(Primary::Picture) => {
            let Some(picture) = plan.picture.as_ref() else { return Ok(None) };
            let png = match picture.png {
                Some(png) => png.to_vec(),
                None => encode_png(&picture.pixels)?,
            };
            [Some((picture.index, PNG, png)), text(&plan.text, UTF8_TEXT), text(&plan.html, HTML)].into_iter().flatten().collect()
        }
        // arboard offers a file list with the names file managers read (`text/uri-list` and GNOME's own).
        Some(Primary::Files) => return Ok(None),
        _ => [text(&plan.text, UTF8_TEXT), text(&plan.html, HTML), text(&plan.rtf, RTF), text(&plan.mathml, MATHML)].into_iter().flatten().collect(),
    };
    let Some(first) = parts.iter().map(|&(index, _, _)| index).min() else { return Ok(None) };
    let plain = [&plan.text, &plan.html, &plan.rtf, &plan.mathml].into_iter().flatten().next().map(|part| part.text.as_bytes().to_vec());
    let mut offer: WaylandOffer = parts.into_iter().map(|(_, mime, data)| (mime, data)).collect();
    if let Some(plain) = plain {
        for alias in TEXT_ALIASES {
            if !offer.iter().any(|&(mime, _)| mime == alias) {
                offer.push((alias, plain.clone()));
            }
        }
    }
    // SVG and PDF go beside the bitmap or the text, after them.
    offer.extend(plan.encoded.iter().map(|encoded| (encoded.mime, encoded.data.to_vec())));
    offer.push((OWNER_MIME, owner.to_vec()));
    Ok(Some((first, offer)))
}

/// The plan written as one Wayland offer ([`wayland_offer`]), with no plain-text names added by
/// wl-clipboard-rs; `None` when the plan needs arboard.
fn wayland_write(plan: &Plan<'_>, owner: &[u8]) -> Result<Option<usize>, ClipboardError> {
    let Some((first, offer)) = wayland_offer(plan, owner)? else { return Ok(None) };
    let sources = offer
        .into_iter()
        .map(|(mime, data)| MimeSource { source: Source::Bytes(data.into()), mime_type: copy::MimeType::Specific(mime.into()) })
        .collect();
    let mut options = Options::new();
    options.omit_additional_text_mime_types(true);
    options.copy_multi(sources).map_err(|error| ClipboardError::Other(error.to_string()))?;
    Ok(Some(first))
}

/// The plan as the X11 targets this process serves itself, and the index of the first flavour
/// written: `None` when the plan needs arboard (a file list).
///
/// arboard stored only `UTF8_STRING` and `text/html` and answered a request by exact format
/// match, so a reader asking for `STRING` or `text/plain` — what a compositor's bridge maps a
/// Wayland `text/plain` paste read to — was refused and the paste came back empty in a
/// browser. The plain text therefore goes out under every name a reader asks a plain-text copy
/// by, with the HTML or the bitmap beside it that arboard alone used to carry.
pub(super) fn x11_offered(plan: &Plan<'_>) -> Result<Option<(usize, WaylandOffer)>, ClipboardError> {
    let primary = plan.primary().ok_or(ClipboardError::NoFormat)?;
    let (index, offered) = match primary {
        Primary::Picture => {
            let picture = plan.picture.as_ref().ok_or(ClipboardError::NoFormat)?;
            let png = match picture.png {
                Some(png) => png.to_vec(),
                None => encode_png(&picture.pixels)?,
            };
            (picture.index, vec![(PNG, png)])
        }
        Primary::Rich => match (&plan.html, &plan.text) {
            (Some(html), alt) => {
                let mut offered = vec![(HTML, html.text.as_bytes().to_vec())];
                if let Some(text) = alt {
                    offered.extend(X11_TEXT_TARGETS.map(|target| (target, text.text.as_bytes().to_vec())));
                }
                (html.index, offered)
            }
            (None, Some(text)) => (text.index, X11_TEXT_TARGETS.map(|target| (target, text.text.as_bytes().to_vec())).into()),
            (None, None) => return Err(ClipboardError::NoFormat),
        },
        Primary::Files => return Ok(None),
    };
    Ok(Some((index, offered)))
}

pub(super) fn write(handle: &mut arboard::Clipboard, state: &mut State, plan: &Plan<'_>, owner: &[u8]) -> Result<usize, ClipboardError> {
    let wayland = wayland_types().is_some();
    if wayland && let Some(index) = wayland_write(plan, owner)? {
        state.forget();
        return Ok(index);
    }
    // On X11 this process serves the formats arboard refused, so a plain-text copy also answers
    // `STRING` and `text/plain`; a file list stays with arboard.
    if !wayland
        && let Some((index, offered)) = x11_offered(plan)?
        && state.serve(offered)
    {
        let recorded = state.targets().and_then(x11::Targets::owner);
        state.mark = recorded.map_or(Mark::Unmarked, Mark::X11);
        return Ok(index);
    }
    let (index, _) = arboard_write(handle, plan)?;
    // On Wayland arboard's offer carries no marker, and on X11 the owner may be unreadable:
    // `owns` can't tell then, and the caller compares content.
    let recorded = if wayland { None } else { state.targets().and_then(x11::Targets::owner) };
    state.mark = recorded.map_or(Mark::Unmarked, Mark::X11);
    Ok(index)
}

pub(super) fn rtf(state: &mut State, limit: u64) -> Result<Option<Vec<u8>>, ClipboardError> {
    if let Some(types) = wayland_types() {
        return match rtf_target(&types) {
            Some(mime) => wayland_read(mime, limit),
            None => Ok(None),
        };
    }
    let offered = state.targets().map(x11::Targets::offered).unwrap_or_default();
    match rtf_target(&offered) {
        Some(target) => x11::read(target, limit),
        None => Ok(None),
    }
}

/// The name in `offered` that matches `mime` in any letter case, as [`offered_has`] matches it,
/// spelled as the source offers it.
pub(super) fn offered_name<'a>(offered: &'a [String], mime: &str) -> Option<&'a str> {
    offered.iter().find(|offer| offer.eq_ignore_ascii_case(mime)).map(String::as_str)
}

/// The X11 target a list of copied files is read by: the name `offered` lists for `mime`, or
/// `mime` itself when `cut` is true: the owner's `TARGETS` reply held more atoms than were read.
pub(super) fn x11_file_list_target<'a>(offered: &'a [String], cut: bool, mime: &'a str) -> Option<&'a str> {
    offered_name(offered, mime).or_else(|| cut.then_some(mime))
}

/// Whether an X11 offer may hold a list of copied files: `offered` names one, or `cut` is true.
pub(super) fn x11_may_hold_file_list(offered: &[String], cut: bool) -> bool {
    [URI_LIST, GNOME_COPIED_FILES].into_iter().any(|mime| x11_file_list_target(offered, cut, mime).is_some())
}

/// A list of copied files under `mime`, read as [`encoded`] reads a type. On X11 the type is
/// also requested when the owner's `TARGETS` list is longer than the part that was read; on
/// Wayland [`limit_types`] keeps the file-list types of the whole offer.
pub(super) fn file_list(state: &mut State, mime: &str, limit: u64) -> Result<Option<Vec<u8>>, ClipboardError> {
    if let Some(types) = wayland_types() {
        return match offered_name(&types, mime) {
            Some(name) => wayland_read(name, limit),
            None => Ok(None),
        };
    }
    let (offered, cut) = state.targets().map(x11::Targets::offered_and_cut).unwrap_or_default();
    match x11_file_list_target(&offered, cut, mime) {
        Some(target) => x11::read(target, limit),
        None => Ok(None),
    }
}

/// The bytes of `mime` on offer, read by the name the source offers it under. On X11 that is the
/// target name; a copy from this process there holds only arboard's targets.
pub(super) fn encoded(state: &mut State, mime: &str, limit: u64) -> Result<Option<Vec<u8>>, ClipboardError> {
    if let Some(types) = wayland_types() {
        return match offered_name(&types, mime) {
            Some(name) => wayland_read(name, limit),
            None => Ok(None),
        };
    }
    let offered = state.targets().map(x11::Targets::offered).unwrap_or_default();
    match offered_name(&offered, mime) {
        Some(target) => x11::read(target, limit),
        None => Ok(None),
    }
}

pub(super) fn formats(state: &mut State) -> Vec<String> {
    if let Some(types) = wayland_types() {
        return types;
    }
    state.targets().map(x11::Targets::offered).unwrap_or_default()
}

/// [`formats`] for the paste probe, which retries a failed X11 connection after the growing wait.
pub(super) fn probe_formats(state: &mut State) -> Vec<String> {
    if let Some(types) = wayland_types() {
        return types;
    }
    state.targets_for(Asker::Probe).map(x11::Targets::offered).unwrap_or_default()
}

/// `None` for every type but [`URI_LIST`] on X11: [`encoded`] reads only a type that [`formats`]
/// lists, so that list answers for it. A list of copied files on X11 is looked up as [`file_list`]
/// reads it, so one past the targets [`formats`] lists still counts.
pub(super) fn holds_encoded(state: &mut State, mime: &str) -> Option<bool> {
    holds_encoded_for(state, mime, Asker::User)
}

/// [`holds_encoded`] for the paste probe, which retries a failed X11 connection after the growing wait.
pub(super) fn probe_holds_encoded(state: &mut State, mime: &str) -> Option<bool> {
    holds_encoded_for(state, mime, Asker::Probe)
}

fn holds_encoded_for(state: &mut State, mime: &str, asker: Asker) -> Option<bool> {
    if mime != URI_LIST || wayland_types().is_some() {
        return None;
    }
    let (offered, cut) = state.targets_for(asker).map(x11::Targets::offered_and_cut).unwrap_or_default();
    Some(x11_may_hold_file_list(&offered, cut))
}

pub(super) fn owns(state: &mut State, owner: &[u8]) -> Option<bool> {
    if let Some(types) = wayland_types() {
        if matches!(state.mark, Mark::Unmarked) {
            return None;
        }
        if !types.iter().any(|mime| mime == OWNER_MIME) {
            return Some(false);
        }
        return match wayland_read(OWNER_MIME, owner.len() as u64) {
            Ok(marker) => Some(marker.is_some_and(|marker| marker == owner)),
            // A marker longer than ours is another process's.
            Err(ClipboardError::TooLarge { .. }) => Some(false),
            Err(_) => None,
        };
    }
    let recorded = match state.mark {
        Mark::Nothing => return Some(false),
        Mark::Unmarked => return None,
        Mark::X11(recorded) => recorded,
    };
    let current = state.targets()?.owner();
    Some(current == Some(recorded))
}

/// The X11 CLIPBOARD selection: this process's own owner — the hidden window that serves the
/// targets a copy goes out under — beside the reader of another owner's `TARGETS` and content,
/// neither of which arboard offers.
mod x11 {
    use std::time::{Duration, Instant};

    use x11rb::connection::Connection;
    use x11rb::protocol::Event;
    use x11rb::protocol::xproto::{
        Atom, AtomEnum, ConnectionExt, CreateWindowAux, EventMask, GetPropertyReply, PropMode, Property, SELECTION_NOTIFY_EVENT,
        SelectionNotifyEvent, SelectionRequestEvent, Window, WindowClass,
    };
    use x11rb::rust_connection::RustConnection;
    // The `change_property8`/`change_property32` helpers, beside the core `ConnectionExt`.
    use x11rb::wrapper::ConnectionExt as _;
    use x11rb::{COPY_DEPTH_FROM_PARENT, COPY_FROM_PARENT, CURRENT_TIME, NONE};

    use super::WaylandOffer;
    use crate::clipboard::types::ClipboardError;

    /// How long a `TARGETS` request waits for the owner. The probe's worker waits, not the UI.
    const ANSWER_WAIT: Duration = Duration::from_millis(250);
    /// How long a content read waits for the selection's owner to answer, and for each piece of a
    /// transfer sent in pieces.
    const READ_WAIT: Duration = Duration::from_secs(1);
    /// How long a transfer sent in pieces may take in all.
    const PIECES_WAIT: Duration = Duration::from_secs(30);
    /// Most targets looked at: a longer list is cut short, not refused.
    const MAX_TARGETS: u32 = super::MAX_TYPES as u32;

    fn atom(conn: &RustConnection, name: &[u8]) -> Option<Atom> {
        conn.intern_atom(false, name).ok()?.reply().ok().map(|reply| reply.atom)
    }

    /// A connection and a window that receive the clipboard owner's `TARGETS` answer.
    pub(super) struct Targets {
        conn: RustConnection,
        window: Window,
        clipboard: Atom,
        targets: Atom,
        property: Atom,
    }

    impl Targets {
        pub(super) fn connect() -> Option<Self> {
            let (conn, screen) = RustConnection::connect(None).ok()?;
            let root = conn.setup().roots.get(screen)?.root;
            let window = conn.generate_id().ok()?;
            conn.create_window(
                COPY_DEPTH_FROM_PARENT,
                window,
                root,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_OUTPUT,
                0,
                &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
            )
            .ok()?;
            let (clipboard, targets, property) = (atom(&conn, b"CLIPBOARD")?, atom(&conn, b"TARGETS")?, atom(&conn, b"CRAFT_CLIPBOARD_TARGETS")?);
            Some(Self { conn, window, clipboard, targets, property })
        }

        /// The target names the CLIPBOARD owner offers; none when nobody owns it or answers.
        pub(super) fn offered(&self) -> Vec<String> {
            self.offered_and_cut().0
        }

        /// [`offered`](Self::offered), and whether the owner's reply held more targets than
        /// [`MAX_TARGETS`] (the property's `bytes_after`).
        pub(super) fn offered_and_cut(&self) -> (Vec<String>, bool) {
            self.ask().unwrap_or_default()
        }

        /// The window that owns the CLIPBOARD selection; `None` when nobody does.
        pub(super) fn owner(&self) -> Option<Window> {
            let reply = self.conn.get_selection_owner(self.clipboard).ok()?.reply().ok()?;
            (reply.owner != NONE).then_some(reply.owner)
        }

        fn ask(&self) -> Option<(Vec<String>, bool)> {
            self.conn.delete_property(self.window, self.property).ok()?;
            self.conn.convert_selection(self.window, self.clipboard, self.targets, self.property, CURRENT_TIME).ok()?;
            self.conn.flush().ok()?;
            let end = Instant::now() + ANSWER_WAIT;
            while Instant::now() < end {
                match self.conn.poll_for_event().ok()? {
                    Some(Event::SelectionNotify(event)) if event.requestor == self.window && event.selection == self.clipboard => {
                        if event.property == NONE {
                            return None;
                        }
                        let reply = self.conn.get_property(true, self.window, self.property, AtomEnum::ATOM, 0, MAX_TARGETS).ok()?.reply().ok()?;
                        // The name requests go out together; their answers are collected after.
                        let cookies: Vec<_> =
                            reply.value32()?.take(MAX_TARGETS as usize).filter_map(|atom| self.conn.get_atom_name(atom).ok()).collect();
                        let names = cookies
                            .into_iter()
                            .filter_map(|cookie| cookie.reply().ok())
                            .filter_map(|name| String::from_utf8(name.name).ok())
                            .collect();
                        return Some((names, reply.bytes_after > 0));
                    }
                    Some(_) => {}
                    None => std::thread::sleep(Duration::from_millis(1)),
                }
            }
            None
        }
    }

    /// A hidden window the selection's owner writes a conversion into.
    struct Reader {
        conn: RustConnection,
        window: Window,
        clipboard: Atom,
        property: Atom,
        deadline: Instant,
    }

    impl Reader {
        fn new() -> Option<Self> {
            let (conn, screen) = RustConnection::connect(None).ok()?;
            let root = conn.setup().roots.get(screen)?.root;
            let window = conn.generate_id().ok()?;
            conn.create_window(
                COPY_DEPTH_FROM_PARENT,
                window,
                root,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_ONLY,
                COPY_FROM_PARENT,
                // The owner's pieces of an INCR transfer are announced as property changes.
                &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
            )
            .ok()?;
            let (clipboard, property) = (atom(&conn, b"CLIPBOARD")?, atom(&conn, b"CRAFT_CLIPBOARD_PASTE")?);
            Some(Self { conn, window, clipboard, property, deadline: Instant::now() + READ_WAIT })
        }

        /// The selection converted to `target`, read as at most one unit past `cap` bytes so a
        /// larger value shows in its length or `bytes_after`; `None` when the owner refuses or
        /// doesn't answer in time.
        fn convert(&self, target: Atom, cap: usize) -> Option<GetPropertyReply> {
            self.conn.convert_selection(self.window, self.clipboard, target, self.property, CURRENT_TIME).ok()?;
            self.conn.flush().ok()?;
            loop {
                // Checked every time round, so a stream of other events can't keep us here.
                if Instant::now() >= self.deadline {
                    return None;
                }
                match self.conn.poll_for_event().ok()? {
                    Some(Event::SelectionNotify(event)) if event.requestor == self.window => {
                        if event.property == NONE {
                            return None;
                        }
                        break;
                    }
                    Some(_) => {}
                    None => std::thread::sleep(Duration::from_millis(5)),
                }
            }
            // In 32-bit units.
            let units = u32::try_from(cap / 4 + 1).unwrap_or(u32::MAX);
            self.conn.get_property(true, self.window, self.property, AtomEnum::ANY, 0, units).ok()?.reply().ok()
        }

        /// The pieces of an INCR transfer, at most `cap` bytes in all. Deleting the INCR property
        /// ([`convert`](Self::convert) reads it with delete) asks the owner for the first piece, and
        /// deleting each piece asks for the next; an empty piece ends the transfer. `Ok(None)` when
        /// the owner stops sending.
        fn pieces(&self, cap: usize, limit: u64) -> Result<Option<Vec<u8>>, ClipboardError> {
            let mut out = Vec::new();
            let end = Instant::now() + PIECES_WAIT;
            loop {
                let wait = end.min(Instant::now() + READ_WAIT);
                loop {
                    if Instant::now() >= wait {
                        log::debug!("the clipboard owner stopped sending its content in pieces");
                        return Ok(None);
                    }
                    match self.conn.poll_for_event() {
                        Ok(Some(Event::PropertyNotify(event)))
                            if event.window == self.window && event.atom == self.property && event.state == Property::NEW_VALUE =>
                        {
                            break;
                        }
                        Ok(Some(_)) => {}
                        Ok(None) => std::thread::sleep(Duration::from_millis(5)),
                        Err(_) => return Ok(None),
                    }
                }
                // In 32-bit units, one past what still fits, so a larger piece shows in `bytes_after`.
                let units = u32::try_from(cap.saturating_sub(out.len()) / 4 + 1).unwrap_or(u32::MAX);
                let Some(reply) =
                    self.conn.get_property(true, self.window, self.property, AtomEnum::ANY, 0, units).ok().and_then(|cookie| cookie.reply().ok())
                else {
                    return Ok(None);
                };
                match super::add_piece(&mut out, &reply.value, usize::try_from(reply.bytes_after).unwrap_or(usize::MAX), cap) {
                    super::Piece::More => {}
                    super::Piece::Done => return Ok(Some(out)),
                    super::Piece::TooLarge => return Err(ClipboardError::TooLarge { limit }),
                }
            }
        }
    }

    impl Drop for Reader {
        fn drop(&mut self) {
            let _ = self.conn.destroy_window(self.window);
            let _ = self.conn.flush();
        }
    }

    /// The CLIPBOARD selection as `target`, at most `limit` bytes. Copies too large to send at
    /// once arrive in pieces (INCR), read as [`Reader::pieces`] says.
    pub(super) fn read(target: &str, limit: u64) -> Result<Option<Vec<u8>>, ClipboardError> {
        let cap = usize::try_from(limit).unwrap_or(usize::MAX);
        let Some(reader) = Reader::new() else { return Ok(None) };
        let (Some(target), Some(incr)) = (atom(&reader.conn, target.as_bytes()), atom(&reader.conn, b"INCR")) else { return Ok(None) };
        let Some(reply) = reader.convert(target, cap) else { return Ok(None) };
        if reply.type_ == incr {
            return reader.pieces(cap, limit);
        }
        if !super::complete(reply.value.len(), usize::try_from(reply.bytes_after).unwrap_or(usize::MAX), cap) {
            return Err(ClipboardError::TooLarge { limit });
        }
        Ok(Some(reply.value))
    }

    /// What the offer's owner thread is told.
    enum Command {
        /// These targets on the clipboard; the reply is sent once the selection is claimed.
        Offer(WaylandOffer, std::sync::mpsc::Sender<()>),
        /// Give the selection up and serve nothing.
        Clear,
    }

    /// This process's X11 selection owner: a hidden window that owns CLIPBOARD and answers its
    /// requests, so a copy serves every target a reader asks it by — arboard's `UTF8_STRING`
    /// and `text/html` beside the `STRING` and `text/plain` names a compositor's bridge reads
    /// a browser's paste from, which arboard refused by exact format match.
    pub(super) struct Owner {
        commands: std::sync::mpsc::Sender<Command>,
    }

    impl Owner {
        /// The owner, or `None` without an X11 display to own the selection on.
        pub(super) fn start() -> Option<Self> {
            let (commands, inbox) = std::sync::mpsc::channel();
            let (ready, started) = std::sync::mpsc::channel();
            std::thread::Builder::new().name("craft clipboard offer".to_owned()).spawn(move || serve(inbox, ready)).ok()?;
            started.recv().ok()?.ok()?;
            Some(Self { commands })
        }

        /// The selection claimed with `offered`; `false` when the owner thread is gone, so the
        /// write falls back to arboard.
        pub(super) fn write(&self, offered: WaylandOffer) -> bool {
            let (ack, claimed) = std::sync::mpsc::channel();
            self.commands.send(Command::Offer(offered, ack)).is_ok() && claimed.recv().is_ok()
        }

        /// Nothing of this process's is on offer any more.
        pub(super) fn clear(&self) {
            let _ = self.commands.send(Command::Clear);
        }
    }

    /// The owner's thread: connect, then claim and serve until the connection or the process
    /// ends. `Err` when there is no display to own the selection on.
    fn serve(inbox: std::sync::mpsc::Receiver<Command>, ready: std::sync::mpsc::Sender<Result<(), String>>) {
        let Some(mut server) = Server::open() else {
            let _ = ready.send(Err("no X11 display for the clipboard offer".to_owned()));
            return;
        };
        let _ = ready.send(Ok(()));
        server.run(inbox);
    }

    /// The owner's connection, window and the targets it serves.
    struct Server {
        conn: RustConnection,
        window: Window,
        clipboard: Atom,
        targets: Atom,
        save_targets: Atom,
        /// The clipboard-manager selection a copy is handed to, as arboard handed it.
        manager: Atom,
        /// Where a manager's answer to that handoff lands; its content is never read.
        handoff: Atom,
        offered: Vec<(Atom, Vec<u8>)>,
    }

    impl Server {
        fn open() -> Option<Self> {
            let (conn, screen) = RustConnection::connect(None).ok()?;
            let root = conn.setup().roots.get(screen)?.root;
            let window = conn.generate_id().ok()?;
            // Selection events are sent to their window whatever its mask, so nothing is asked
            // for here.
            conn.create_window(
                COPY_DEPTH_FROM_PARENT,
                window,
                root,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_ONLY,
                COPY_FROM_PARENT,
                &CreateWindowAux::new(),
            )
            .ok()?;
            let clipboard = atom(&conn, b"CLIPBOARD")?;
            let targets = atom(&conn, b"TARGETS")?;
            let save_targets = atom(&conn, b"SAVE_TARGETS")?;
            let manager = atom(&conn, b"CLIPBOARD_MANAGER")?;
            let handoff = atom(&conn, b"CRAFT_CLIPBOARD_HANDOFF")?;
            Some(Self { conn, window, clipboard, targets, save_targets, manager, handoff, offered: Vec::new() })
        }

        /// The owner's loop: the commands a write sends first, then whatever the server has.
        fn run(&mut self, inbox: std::sync::mpsc::Receiver<Command>) {
            use std::sync::mpsc::TryRecvError;
            loop {
                loop {
                    match inbox.try_recv() {
                        Ok(Command::Offer(offered, ack)) => {
                            self.claim(offered);
                            let _ = ack.send(());
                        }
                        Ok(Command::Clear) => self.release(),
                        Err(TryRecvError::Empty) => break,
                        // The offer was dropped with the state: nothing is served any more.
                        Err(TryRecvError::Disconnected) => return,
                    }
                }
                match self.conn.poll_for_event() {
                    Ok(Some(event)) => self.handle(event),
                    Ok(None) => std::thread::sleep(Duration::from_millis(2)),
                    Err(_) => return,
                }
            }
        }

        /// These targets on offer, the selection claimed, and the clipboard manager invited to
        /// keep the copy, as arboard invited it after its own write. Without an owner of
        /// `CLIPBOARD_MANAGER` the server answers the invitation at once and nothing comes of
        /// it; a manager that accepted reads the copy back from here as further requests.
        fn claim(&mut self, offered: WaylandOffer) {
            let mut stored = Vec::with_capacity(offered.len());
            for (name, bytes) in offered {
                if let Some(target) = atom(&self.conn, name.as_bytes()) {
                    stored.push((target, bytes));
                }
            }
            self.offered = stored;
            let _ = self.conn.set_selection_owner(self.window, self.clipboard, CURRENT_TIME);
            let _ = self.conn.convert_selection(self.window, self.manager, self.save_targets, self.handoff, CURRENT_TIME);
            let _ = self.conn.flush();
        }

        /// Nothing on offer, and the selection given up.
        fn release(&mut self) {
            self.offered.clear();
            let _ = self.conn.set_selection_owner(NONE, self.clipboard, CURRENT_TIME);
            let _ = self.conn.flush();
        }

        fn handle(&mut self, event: Event) {
            match event {
                Event::SelectionRequest(request) if request.selection == self.clipboard => self.serve_request(&request),
                // Another program copied — its owner answers from now on, and these targets
                // wait for the next write, which claims the selection again. A manager's answer
                // to the handoff lands here too and is of no further use.
                _ => {}
            }
        }

        /// One request answered: the target list, the stored bytes, or a refusal — a name
        /// nothing is stored under, `SAVE_TARGETS` included, which arboard advertised and
        /// refused the same way.
        fn serve_request(&mut self, request: &SelectionRequestEvent) {
            // A requestor that named no property gets the selection atom, as ICCCM allows.
            let property = if request.property == NONE { request.selection } else { request.property };
            let answered = if request.target == self.targets {
                let mut list: Vec<Atom> = self.offered.iter().map(|&(target, _)| target).collect();
                list.extend([self.targets, self.save_targets]);
                self.conn.change_property32(PropMode::REPLACE, request.requestor, property, AtomEnum::ATOM, &list).is_ok()
            } else if let Some((_, bytes)) = self.offered.iter().find(|&&(target, _)| target == request.target) {
                self.conn.change_property8(PropMode::REPLACE, request.requestor, property, request.target, bytes).is_ok()
            } else {
                false
            };
            let _ = self.conn.send_event(
                false,
                request.requestor,
                EventMask::NO_EVENT,
                SelectionNotifyEvent {
                    response_type: SELECTION_NOTIFY_EVENT,
                    sequence: request.sequence,
                    time: request.time,
                    requestor: request.requestor,
                    selection: request.selection,
                    target: request.target,
                    property: if answered { property } else { NONE },
                },
            );
            let _ = self.conn.flush();
        }
    }
}
