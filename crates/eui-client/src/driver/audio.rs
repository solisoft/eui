use std::sync::Arc;

use eui_proto::Value;

use crate::assets::Hash;
use crate::driver::Control;

/// An `audio` node as [`super::Driver::sync_audio`] found it.
pub(super) struct Sounding {
    pub(super) id: u32,
    /// The fetched file, or the MIDI file written from `notes`.
    pub(super) asset: Hash,
    /// What its decoded sound is held under.
    pub(super) key: Hash,
    pub(super) bank: Option<Arc<eui_audio::midi::Bank>>,
    /// The parts of its `soundfont`, in order.
    pub(super) font: Vec<Hash>,
    pub(super) control: Control,
    pub(super) position: Option<i64>,
    /// `notes_seq`, for a player of commands.
    pub(super) seq: Option<i64>,
}

/// What a bank is known by: the hash of its parts' hashes, in order.
pub(super) fn bank_key(parts: &[Hash]) -> Hash {
    let mut h = blake3::Hasher::new();
    for part in parts {
        h.update(part);
    }
    *h.finalize().as_bytes()
}

/// A node's `notes` as a MIDI file (03 §7): `None` when an entry is not
/// four integers or the list is past what a client plays.
pub(super) fn notes_file(list: &[Value]) -> Option<Vec<u8>> {
    let mut events = Vec::with_capacity(list.len());
    for entry in list {
        let Value::List(fields) = entry else { return None };
        let mut out = [0i64; 4];
        if fields.len() != 4 {
            return None;
        }
        for (slot, v) in out.iter_mut().zip(fields) {
            let Value::Int(n) = v else { return None };
            *slot = *n;
        }
        events.push(out);
    }
    eui_audio::midi::notes_to_midi(&events).ok()
}
