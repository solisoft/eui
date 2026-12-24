/// The last segment of what a file dialog called a file, on either
/// separator. Spec 06 §3: a path is the person's business, and the server
/// is told the name it picked, not where it lives.
pub(super) fn basename(name: &str) -> &str {
    name.rsplit(['/', '\\']).next().unwrap_or(name)
}

// ------------------------------------------------------------- consent

/// What the person is being asked, and what they have said so far.
///
/// Spec 01 §2.1: a client grants the intersection of what a manifest asks
/// for with what the person allowed, and reports it in `Hello.granted`. So
/// the answer has to exist *before* the socket opens — this stands in
/// front of a session rather than over one, and there is no protocol for
/// changing its mind afterwards.
#[derive(Debug, Clone)]
pub(super) struct Consent {
    /// What the manifest wants that the command line did not already give.
    pub(super) asked: u32,
    /// What is still ticked. Everything, until somebody unticks something.
    pub(super) chosen: u32,
    /// What the manifest calls the application.
    pub(super) name: String,
}

/// The first row's node id. The rows run upward from here in bit order, so
/// a row's distance from this names the capability it stands for.
pub(super) const CONSENT_ROW: u32 = 100;
/// Added to a row's or a button's id for the label inside it.
pub(super) const CONSENT_TEXT: u32 = 1_000;
/// Added to a row's id for the `[x]` beside its label.
pub(super) const CONSENT_MARK: u32 = 2_000;
/// The two answers.
pub(super) const CONSENT_ALLOW: u32 = 10;
pub(super) const CONSENT_DENY: u32 = 11;

/// Atoms the sheet defines for itself. Ids in a session of this client's
/// own making, so they collide with nothing a server ever sent.
pub(super) const ATOM_ROLE: u32 = 1;
pub(super) const ATOM_LABEL: u32 = 2;
pub(super) const ATOM_EVENT: u32 = 3;

/// What a capability lets an application do, said to the person who has to
/// decide about it.
///
/// Not the name from 01 §2.1. `fs.pick` is a line in a specification;
/// "open files you choose" is a thing somebody can agree to or not, and a
/// permission sheet that shows the former is asking a question it knows
/// the reader cannot answer.
pub(super) fn cap_in_words(name: &str) -> &'static str {
    match name {
        "camera" => "Take photographs with the camera",
        "microphone" => "Make recordings with the microphone",
        "clipboard.read" => "Read what you have copied",
        "clipboard.write" => "Put things on your clipboard",
        "net.open" => "Open web addresses in your browser, when you click one",
        "notifications" => "Show you notifications",
        "location" => "Read roughly where you are",
        "fs.pick" => "Open files you choose or drop on it",
        "fs.save" => "Save files where you say",
        "nfc" => "Read a tag you hold against the machine",
        "scene" => "Draw with a graphics program of its own",
        "midi" => "Hear the MIDI keyboard you play, while its window is in front",
        // Every name in `caps::NAMES` is above, and the sheet only ever
        // shows rows for those. A row rather than none all the same: a
        // capability this build cannot name is still one nobody should be
        // granted without being shown a line about it.
        _ => "Something this build has no words for",
    }
}

/// A peak as the wire carries it, `0..=100`.
///
/// `round`, not truncation: truncating puts everything below exactly full
/// scale at 99, so a sound that pegs the meter never looks like it did —
/// which is the one reading a meter exists to show. Clamped first because
/// a decoded sound is not normalised, and because a NaN saturates to 0,
/// which is the right answer for a sample that went bad.
pub(super) fn level_pct(v: f32) -> i64 {
    (v.clamp(0.0, 1.0) * 100.0).round() as i64
}

/// One line of a notification, as a platform may be handed it.
///
/// A notifier takes its arguments as text and draws them; what it must not
/// be handed is a control character, which is how a title becomes two
/// lines on one platform, a stray escape on another, and an argument the
/// next one reads as a flag. `\n` survives in a body, where a server may
/// reasonably want a second line, and nowhere else.
///
/// Whitespace is trimmed at both ends so that a title of spaces is the
/// empty title it already was, and not a notification that looks broken.
pub(super) fn one_line(s: &str, keep_newlines: bool) -> String {
    s.chars()
        .map(|c| {
            if c == '\n' && keep_newlines {
                c
            } else if c.is_control() {
                ' '
            } else {
                c
            }
        })
        .collect::<String>()
        .trim()
        .to_owned()
}

/// The host of an `https:` URL, or `None` if it is not one.
///
/// Deliberately not a URL parser. A platform opener dispatches on scheme,
/// so what matters is that the string starts with exactly `https://`, has
/// a host, and contains nothing that could end the argument early or be
/// read as anything but a URL. Everything else -- paths, queries,
/// fragments, percent escapes -- is the browser's to interpret, and the
/// browser is much better at it than this would be.
pub(super) fn https_host(url: &str) -> Option<&str> {
    const SCHEME: &str = "https://";
    let rest = url.strip_prefix(SCHEME)?;
    // A control character, a space or a quote has no business in an
    // address and is how an argument becomes two.
    if url.len() > 2048 || url.chars().any(|c| c.is_control() || c.is_whitespace() || c == '"' || c == '\'' || c == '\\') {
        return None;
    }
    // No credentials: `https://evil.test@bank.test/` reads as the bank to
    // a person and resolves to the attacker.
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    // A host is letters, digits, dots, hyphens, and a port.
    let host = authority.split(':').next().unwrap_or_default();
    if host.is_empty() || !host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') {
        return None;
    }
    Some(authority)
}

#[cfg(test)]
mod open_tests {
    use super::https_host;

    #[test]
    fn only_https_addresses_with_a_plain_host_are_opened() {
        assert_eq!(https_host("https://github.com/solisoft/eui"), Some("github.com"));
        assert_eq!(https_host("https://docs.example.test:8443/a?b=1#c"), Some("docs.example.test:8443"));
        // The schemes that make a platform opener dangerous.
        assert_eq!(https_host("file:///etc/passwd"), None);
        assert_eq!(https_host("smb://host/share"), None);
        assert_eq!(https_host("ms-msdt:/id PCWDiagnostic"), None);
        assert_eq!(https_host("mailto:someone@example.test"), None);
        assert_eq!(https_host("http://example.test"), None, "plain http is not one of ours either");
        assert_eq!(https_host("HTTPS://example.test"), None, "the check is a comparison, not a parse");
        // Credentials read as one host and resolve to another.
        assert_eq!(https_host("https://github.com@evil.test/"), None);
        // Nothing that could end an argument early.
        assert_eq!(https_host("https://example.test/a b"), None);
        assert_eq!(https_host("https://example.test/\na"), None);
        assert_eq!(https_host("https://exa\"mple.test/"), None);
        assert_eq!(https_host("https://"), None);
        assert_eq!(https_host("https:///path"), None);
    }
}

mod methods {
    use super::super::*;

    impl Driver {
        // -------------------------------------------------------- consent

        /// Spec 01 §2.1: ask what this application may do, before it is dialled.
        ///
        /// `asked` is what the manifest wants and the command line did not
        /// already grant; `name` is what the manifest calls itself. Every row
        /// starts chosen, and each one can be turned off on its own: an
        /// application that wants a camera and a file picker must not be able
        /// to make somebody grant the camera to drop a CSV on it.
        ///
        /// The sheet is a tree this client mounts itself, the same way
        /// [`Self::show_stopped`] mounts its notice, and for the same reason: a
        /// window opened straight onto a URL has no chrome to put a question
        /// in, and a phone has no chrome at all.
        pub fn ask_consent(&mut self, asked: u32, name: &str) {
            let asked = asked & caps::ALL;
            if asked == 0 {
                self.consent_said = Some(0);
                return;
            }
            self.consent = Some(Consent { asked, chosen: asked, name: name.to_owned() });
            self.show_consent();
        }

        /// The answer, once there is one. Taken, so the window asks on every
        /// pass and acts once.
        pub fn take_consent(&mut self) -> Option<u32> {
            self.consent_said.take()
        }

        /// True while the sheet is up and the session has not been dialled.
        pub fn asking_consent(&self) -> bool {
            self.consent.is_some()
        }

        /// A click landed while the sheet is up. `true` if it was the sheet's.
        ///
        /// `ix` is whatever was under the pointer, which for a button is the
        /// label inside it — so the handler is resolved the same way a click
        /// resolves one, by walking out to the node that declared it.
        pub(in crate::driver) fn consent_click(&mut self, ix: NodeIx) -> bool {
            if self.consent.is_none() {
                return false;
            }
            let Some((ix, _)) = self.target(ix, EventKind::Click) else { return false };
            let Some(c) = self.consent.as_mut() else { return false };
            let Some(id) = self.session.node(ix).map(|n| n.id) else { return false };
            match id {
                CONSENT_ALLOW => {
                    let said = c.chosen;
                    self.consent = None;
                    self.consent_said = Some(said);
                    self.done_asking();
                }
                CONSENT_DENY => {
                    // Close leaves things as they were, which is what the word
                    // says. Answering `0` would have been right while the button
                    // read "Don't allow" and the sheet was only ever seen once;
                    // it is a silent revocation now that the padlock reopens it
                    // on an application that has already been granted something.
                    // On a first question nothing is granted yet, so this is the
                    // same `0` it always was.
                    let keep = self.granted & c.asked;
                    self.consent = None;
                    self.consent_said = Some(keep);
                    self.done_asking();
                }
                id if id >= CONSENT_ROW => {
                    // The rows are in bit order, so the row's distance from the
                    // first names the bit it stands for.
                    let Some(nth) = id.checked_sub(CONSENT_ROW) else { return false };
                    let Some(&(_, bit)) = caps::NAMES.iter().filter(|(_, b)| c.asked & b != 0).nth(nth as usize) else {
                        return false;
                    };
                    c.chosen ^= bit;
                    self.show_consent();
                }
                _ => return false,
            }
            self.touched = true;
            self.redraw = true;
            true
        }

        /// The sheet is answered: take its tree back out of the session.
        ///
        /// The sheet is mounted into `self.session` like any other tree, with
        /// ids, styles and atoms of its own — and nothing was removing it. The
        /// window then dialled, and the application's first batch arrived on a
        /// session that still held the sheet: refused, resynced, refused again,
        /// and the session closed with "resync refused". So answering the
        /// question was what broke the session it was asked for, which is why
        /// `--allow` appeared to work — with nothing to ask, nothing was ever
        /// mounted.
        ///
        /// `start_over` and not a surgical removal: everything it clears — the
        /// tree, focus, the edits, the verified chunks — belongs to a session
        /// that does not exist yet. There is nothing here worth keeping, and a
        /// partial teardown is how this happened in the first place.
        pub(in crate::driver) fn done_asking(&mut self) {
            self.start_over();
            self.redraw = true;
        }

        /// Draw the sheet, from scratch, for what is currently chosen.
        ///
        /// Remounted on every toggle rather than patched. The tree is a dozen
        /// nodes and this runs when a finger moves, not when a frame does; a
        /// diff here would be more code to be wrong in than the whole sheet.
        pub(in crate::driver) fn show_consent(&mut self) {
            let Some(c) = self.consent.clone() else { return };
            let role = |r: eui_theme::Role| ColorRef::role(r.id());
            let page = StyleRecord {
                display: Display::Column,
                // Not `Justify::Center`, tempting as it is on a page this
                // small. Eleven capabilities on a short phone is a column taller
                // than the window, and centred content that overflows puts its
                // top above the origin where no scroll offset can reach it —
                // which on *this* page means an answer nobody can give.
                justify: Justify::Start,
                align_items: AlignItems::Center,
                // And the other half of that: past the bottom of the window the
                // rows are still gettable to.
                overflow: eui_proto::Overflow::Scroll,
                gap: 4,
                padding: [6, 6, 6, 6],
                bg: role(eui_theme::Role::SurfaceBase),
                ..Default::default()
            };
            let heading = StyleRecord { font_size: 3, font_weight: FontWeight::Bold, fg: role(eui_theme::Role::TextDefault), text_align: TextAlign::Center, ..Default::default() };
            let hint = StyleRecord { font_size: 0, fg: role(eui_theme::Role::TextMuted), text_align: TextAlign::Center, max_width: Dim::Px(460), ..Default::default() };
            let list = StyleRecord { display: Display::Column, gap: 2, max_width: Dim::Px(460), width: Dim::Percent(10_000), ..Default::default() };
            let row = |on: bool| StyleRecord {
                display: Display::Row,
                align_items: AlignItems::Center,
                gap: 3,
                padding: [2, 3, 2, 3],
                radius: 2,
                border_width: [1, 1, 1, 1],
                border_color: role(if on { eui_theme::Role::AccentBase } else { eui_theme::Role::BorderSubtle }),
                bg: role(eui_theme::Role::SurfaceRaised),
                fg: role(if on { eui_theme::Role::TextDefault } else { eui_theme::Role::TextMuted }),
                cursor: Cursor::Pointer,
                ..Default::default()
            };
            let mark = StyleRecord { font_family: eui_proto::FontFamily::Mono, font_size: 1, ..Default::default() };
            let buttons = StyleRecord { display: Display::Row, gap: 3, justify: Justify::Center, ..Default::default() };
            let button = |accent: bool| StyleRecord {
                display: Display::Row,
                align_items: AlignItems::Center,
                justify: Justify::Center,
                padding: [2, 4, 2, 4],
                radius: 2,
                bg: role(if accent { eui_theme::Role::AccentBase } else { eui_theme::Role::SurfaceRaised }),
                fg: role(if accent { eui_theme::Role::AccentOn } else { eui_theme::Role::TextDefault }),
                border_width: [1, 1, 1, 1],
                border_color: role(if accent { eui_theme::Role::AccentBase } else { eui_theme::Role::BorderSubtle }),
                cursor: Cursor::Pointer,
                font_weight: FontWeight::Bold,
                ..Default::default()
            };

            // Styles 1..=6 are fixed; a row takes 7 when it is on and 8 when it
            // is off, so a toggle is a different style and not a new record.
            let mut ops = vec![
                Op::DefStyle { id: 1, record: page },
                Op::DefStyle { id: 2, record: heading },
                Op::DefStyle { id: 3, record: hint },
                Op::DefStyle { id: 4, record: list },
                Op::DefStyle { id: 5, record: buttons },
                Op::DefStyle { id: 6, record: mark },
                Op::DefStyle { id: 7, record: row(true) },
                Op::DefStyle { id: 8, record: row(false) },
                Op::DefStyle { id: 9, record: button(true) },
                Op::DefStyle { id: 10, record: button(false) },
                Op::DefAtom { id: ATOM_ROLE, value: "role".into() },
                Op::DefAtom { id: ATOM_LABEL, value: "label".into() },
                Op::DefAtom { id: ATOM_EVENT, value: "consent".into() },
            ];

            let wanted: Vec<(&str, u32)> = caps::NAMES.iter().copied().filter(|(_, b)| c.asked & b != 0).collect();
            let mut tree = Subtree::default();
            let button_node = |tree: &mut Subtree, id: u32, style: u32, text: &str| {
                let h = u32::try_from(tree.handlers.len()).unwrap_or(0);
                tree.handlers.push((EventKind::Click, Handler::Server(ATOM_EVENT)));
                let pr = u32::try_from(tree.props.len()).unwrap_or(0);
                tree.props.push((ATOM_ROLE, Value::Str("button".into())));
                tree.props.push((ATOM_LABEL, Value::Str(text.to_owned())));
                tree.nodes.push(FlatNode { kind: NodeKind::Box, id, style, key: 0, text: None, props: (pr, 2), handlers: (h, 1), child_count: 1 });
                tree.nodes.push(FlatNode {
                    kind: NodeKind::Text,
                    id: id.saturating_add(CONSENT_TEXT),
                    style: 0,
                    key: 0,
                    text: Some(TextRef::Inline(text.to_owned())),
                    props: (0, 0),
                    handlers: (0, 0),
                    child_count: 0,
                });
            };

            // The page: a heading, a line saying what a grant is, the rows, and
            // the two answers.
            tree.nodes.push(FlatNode { kind: NodeKind::Box, id: 1, style: 1, key: 0, text: None, props: (0, 0), handlers: (0, 0), child_count: 4 });
            let who = if c.name.is_empty() { "This application".to_owned() } else { c.name.clone() };
            tree.nodes.push(FlatNode { kind: NodeKind::Text, id: 2, style: 2, key: 0, text: Some(TextRef::Inline(format!("{who} is asking for:"))), props: (0, 0), handlers: (0, 0), child_count: 0 });
            tree.nodes.push(FlatNode {
                kind: NodeKind::Text,
                id: 3,
                style: 3,
                key: 0,
                // Said plainly, because the alternative is a list of words from
                // a specification: what is turned off here is refused for the
                // whole session, and the application is told nothing about it.
                text: Some(TextRef::Inline("Anything you turn off is simply not there for it.".into())),
                props: (0, 0),
                handlers: (0, 0),
                child_count: 0,
            });
            // The rows.
            let rows = u32::try_from(wanted.len()).unwrap_or(0);
            tree.nodes.push(FlatNode { kind: NodeKind::Box, id: 4, style: 4, key: 0, text: None, props: (0, 0), handlers: (0, 0), child_count: rows });
            for (nth, (name, bit)) in wanted.iter().enumerate() {
                let on = c.chosen & bit != 0;
                let id = CONSENT_ROW.saturating_add(u32::try_from(nth).unwrap_or(0));
                let said = cap_in_words(name);
                let h = u32::try_from(tree.handlers.len()).unwrap_or(0);
                tree.handlers.push((EventKind::Click, Handler::Server(ATOM_EVENT)));
                let pr = u32::try_from(tree.props.len()).unwrap_or(0);
                tree.props.push((ATOM_ROLE, Value::Str("checkbox".into())));
                tree.props.push((ATOM_LABEL, Value::Str(said.to_owned())));
                tree.nodes.push(FlatNode { kind: NodeKind::Box, id, style: if on { 7 } else { 8 }, key: 0, text: None, props: (pr, 2), handlers: (h, 1), child_count: 2 });
                // A mark and not a glyph from an icon font: this tree is mounted
                // before any asset has been fetched, and a box that draws
                // nothing is a row nobody can tell the state of.
                tree.nodes.push(FlatNode {
                    kind: NodeKind::Text,
                    id: id.saturating_add(CONSENT_MARK),
                    style: 6,
                    key: 0,
                    text: Some(TextRef::Inline(if on { "[x]".into() } else { "[ ]".into() })),
                    props: (0, 0),
                    handlers: (0, 0),
                    child_count: 0,
                });
                tree.nodes.push(FlatNode {
                    kind: NodeKind::Text,
                    id: id.saturating_add(CONSENT_TEXT),
                    style: 0,
                    key: 0,
                    text: Some(TextRef::Inline(said.to_owned())),
                    props: (0, 0),
                    handlers: (0, 0),
                    child_count: 0,
                });
            }
            // The two answers.
            tree.nodes.push(FlatNode { kind: NodeKind::Box, id: 5, style: 5, key: 0, text: None, props: (0, 0), handlers: (0, 0), child_count: 2 });
            // "Save" and "Close" rather than "Allow" and "Don't allow". The rows
            // are the decision — each one turns off on its own — so the buttons
            // are what happens to it, not a second, coarser answer beside it.
            // "Don't allow" also read as a verdict on the application when what
            // it did was discard the choices above it.
            button_node(&mut tree, CONSENT_ALLOW, 9, "Save");
            button_node(&mut tree, CONSENT_DENY, 10, "Close");

            ops.push(Op::Mount(tree));
            // A fresh session, as `show_stopped` does: the ids below are this
            // client's and must not collide with any a server has defined.
            // The faces go back to the client's own with it: a question about
            // what an application may do is the client speaking, and it is not
            // typeset by the application it is asking about.
            self.session = Session::new();
            self.text.clear_roles();
            self.focused = None;
            self.pointer = Pointer::default();
            if self.session.apply(Batch { seq: 1, ops }).is_err() {
                // The sheet is this client's own tree, so this cannot happen
                // from anything a server sent — but a question nobody can see
                // is worse than none, and refusing is the safe answer.
                self.consent = None;
                self.consent_said = Some(0);
                return;
            }
            self.invalidate();
            self.redraw = true;
        }

        /// Spec 01 §4: when a session ends, say so on the glass.
        ///
        /// A window that stopped talking to its application must not look like
        /// one that is merely idle — that is a person clicking at a picture. So
        /// the last tree is replaced, once, by a small one the client mounts
        /// itself: what stopped, and why. The session is a fresh one, so the
        /// notice cannot collide with the ids the server had defined, and what
        /// the old tree was driving — sound, pictures, clocks, focus — goes
        /// with it.
        pub(in crate::driver) fn show_stopped(&mut self) {
            if self.stopped || self.closed.is_none() {
                return;
            }
            self.stopped = true;
            let why = self.closed.as_ref().map(ToString::to_string).unwrap_or_default();
            self.mixer = eui_audio::Mixer::new(48_000);
            self.audio_level.clear();
            self.players.clear();
            // What they were playing goes with them: nothing names it now.
            self.sounds.clear();
            self.movies.clear();
            self.framed.clear();
            self.wakes.clear();
            self.locators.clear();
            self.fix = None;
            self.scans.clear();
            self.nfc_asks.clear();
            self.anims.clear();
            self.edits.clear();
            self.track = None;
            self.windows.clear();
            self.focused = None;
            self.pointer = Pointer::default();
            self.scroll_anim = None;
            self.next_due = None;
            self.session = Session::new();
            // Why the session stopped is the client's sentence, in the client's
            // face — an application does not get to set the type of its own
            // error message.
            self.text.clear_roles();
            let role = |r: eui_theme::Role| ColorRef::role(r.id());
            let page = StyleRecord {
                display: Display::Column,
                justify: Justify::Center,
                align_items: AlignItems::Center,
                gap: 3,
                padding: [6, 6, 6, 6],
                bg: role(eui_theme::Role::SurfaceBase),
                ..Default::default()
            };
            let heading = StyleRecord { font_size: 4, font_weight: FontWeight::Bold, fg: role(eui_theme::Role::TextDefault), ..Default::default() };
            // The reason is a field and not a label, because a label cannot be
            // selected (04: only an editable carries a selection) and this page
            // is very often the only record of what went wrong: an application
            // that will not start has no window of its own to say it in, and a
            // window opened straight onto a URL has no chrome to fall back to.
            // Unselectable, the reason had to be copied off the screen by hand
            // or photographed — which is what it came to.
            //
            // `TextArea` and not `Input`: it wraps. A parser's complaint names
            // a file, a line and a column and does not fit on one.
            let reason = StyleRecord {
                font_size: 1,
                font_family: eui_proto::FontFamily::Mono,
                fg: role(eui_theme::Role::DangerBase),
                bg: role(eui_theme::Role::SurfaceRaised),
                max_width: Dim::Px(560),
                padding: [2, 3, 2, 3],
                radius: 2,
                ..Default::default()
            };
            let hint = StyleRecord { font_size: 0, fg: role(eui_theme::Role::TextMuted), text_align: TextAlign::Center, ..Default::default() };
            // Both modifiers already work — the driver reads control and super
            // as the same bit for an editable — so this only has to name the
            // one the person is holding.
            let keys = if cfg!(target_os = "macos") { "Select it to copy: \u{2318}A, then \u{2318}C." } else { "Select it to copy: Ctrl+A, then Ctrl+C." };
            let mut tree = Subtree::default();
            tree.nodes.push(FlatNode { kind: NodeKind::Box, id: 1, style: 1, key: 0, text: None, props: (0, 0), handlers: (0, 0), child_count: 3 });
            tree.nodes.push(FlatNode { kind: NodeKind::Text, id: 2, style: 2, key: 0, text: Some(TextRef::Inline("The application stopped".into())), props: (0, 0), handlers: (0, 0), child_count: 0 });
            tree.nodes.push(FlatNode { kind: NodeKind::TextArea, id: 3, style: 3, key: 0, text: Some(TextRef::Inline(why)), props: (0, 0), handlers: (0, 0), child_count: 0 });
            tree.nodes.push(FlatNode { kind: NodeKind::Text, id: 4, style: 4, key: 0, text: Some(TextRef::Inline(keys.into())), props: (0, 0), handlers: (0, 0), child_count: 0 });
            let batch = Batch {
                seq: 1,
                ops: vec![Op::DefStyle { id: 1, record: page }, Op::DefStyle { id: 2, record: heading }, Op::DefStyle { id: 3, record: reason }, Op::DefStyle { id: 4, record: hint }, Op::Mount(tree)],
            };
            if self.session.apply(batch).is_err() {
                return;
            }
            // Focused here rather than with an `Op::Focus`: this batch never
            // goes near `handle_frame`, which is what would have read one, and
            // there is no server left to tell about it either way. Without it
            // the two keystrokes the hint names do nothing until the field is
            // found and clicked.
            self.focused = self.session.lookup(3);
            self.invalidate();
            self.redraw = true;
        }
    }
}
