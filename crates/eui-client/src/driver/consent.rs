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
