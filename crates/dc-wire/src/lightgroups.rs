//! The world's light groups on or off (DSV-742). Our own design, no 2009 counterpart.
//!
//! **What.** A world's light group (its lights baked into the lightmaps and the model light grid as a separate layer)
//! is switched by the world's statements (`msg <group> on|off`: a room's light switch, a blackout). The server keeps
//! each group's state (DSV-683); no 2009 message is known that switches a group on the clients (the 2009 engine's
//! client message table has no such id, SPEC: UDP_SESSION_2009_B.md §8), so a client drew every group on (REN-9).
//!
//! **Carrier.** A shell message (`S2C_SHELL_MSG`, engine id 13) with our own shell id **0xf7**, an id no stage of the
//! 2009 shell dispatch handles (dropped silently by the 2009 client, SPEC: GAME_MESSAGES_2009_S2C.md §7.2).
//!
//! ```text
//! [13][0xf7][count:u8] count x { [len:u8][name: len bytes][on:u8] }   (bit stream)
//! ```
//!
//! `name` is the group's name as the world file writes it (compared without case), `on` 1 or 0. One message carries
//! every group of the world (reliable); a client gets it when it enters the world and after each change.
// DC-DEFAULT: DSV-742 (proposed) the light groups' states and their carrier

use crate::udp::{BitReader, BitWriter};

/// Our shell id (not a 2009 id).
pub const SHELL_ID: u8 = 0xf7;

/// Most groups in one message; longest name.
pub const MAX_GROUPS: usize = 255;
pub const MAX_NAME: usize = 255;

/// The message body after the shell id (the first [`MAX_GROUPS`] of `groups`, names cut at [`MAX_NAME`] bytes).
pub fn write_body(w: &mut BitWriter, groups: &[(Vec<u8>, bool)]) {
    let n = groups.len().min(MAX_GROUPS);
    w.write_u8(n as u8);
    for (name, on) in &groups[..n] {
        let name = &name[..name.len().min(MAX_NAME)];
        w.write_u8(name.len() as u8);
        for b in name {
            w.write_u8(*b);
        }
        w.write_u8(u8::from(*on));
    }
}

/// Reads a body written by [`write_body`]; `None` when it is cut short.
pub fn read_body(r: &mut BitReader<'_>) -> Option<Vec<(Vec<u8>, bool)>> {
    if r.remaining_bits() < 8 {
        return None;
    }
    let n = r.read_u8() as usize;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        if r.remaining_bits() < 8 {
            return None;
        }
        let len = r.read_u8() as usize;
        if r.remaining_bits() < (len + 1) * 8 {
            return None;
        }
        let name = (0..len).map(|_| r.read_u8()).collect();
        out.push((name, r.read_u8() != 0));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_body_round_trips_and_a_cut_body_is_refused() {
        let gs = vec![(b"room.Group0".to_vec(), true), (b"g".to_vec(), false)];
        let mut w = BitWriter::new();
        write_body(&mut w, &gs);
        let bytes = w.as_bytes().to_vec();
        assert_eq!(read_body(&mut BitReader::new(&bytes)), Some(gs));
        assert_eq!(
            read_body(&mut BitReader::new(&bytes[..bytes.len() - 1])),
            None
        );
    }
}
