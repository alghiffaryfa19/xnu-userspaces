// SPDX-License-Identifier: MIT
//! Wire protocol for forwarding Wayland pointer, touch, and keyboard events to xnuhost/XnuInput.

#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputKind {
    TouchDown = 1,
    TouchMotion = 2,
    TouchUp = 3,
    PointerMove = 4,
    PointerButton = 5,
    PointerScroll = 6,
    Key = 7,
}

/// Fixed 24-byte little-endian input packet sent over SOCK_SEQPACKET / SOCK_DGRAM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputEvent {
    pub kind: InputKind,
    pub flags: u16,
    pub id: u32,
    pub x: i32,
    pub y: i32,
    pub value: i32,
    pub extra: u32,
}

impl InputEvent {
    pub const BYTES: usize = 24;

    pub fn to_bytes(&self) -> [u8; Self::BYTES] {
        let mut buf = [0u8; Self::BYTES];
        buf[0..2].copy_from_slice(&(self.kind as u16).to_le_bytes());
        buf[2..4].copy_from_slice(&self.flags.to_le_bytes());
        buf[4..8].copy_from_slice(&self.id.to_le_bytes());
        buf[8..12].copy_from_slice(&self.x.to_le_bytes());
        buf[12..16].copy_from_slice(&self.y.to_le_bytes());
        buf[16..20].copy_from_slice(&self.value.to_le_bytes());
        buf[20..24].copy_from_slice(&self.extra.to_le_bytes());
        buf
    }

    pub fn from_bytes(buf: &[u8]) -> Option<Self> {
        if buf.len() != Self::BYTES {
            return None;
        }
        let kind = match u16::from_le_bytes([buf[0], buf[1]]) {
            1 => InputKind::TouchDown,
            2 => InputKind::TouchMotion,
            3 => InputKind::TouchUp,
            4 => InputKind::PointerMove,
            5 => InputKind::PointerButton,
            6 => InputKind::PointerScroll,
            7 => InputKind::Key,
            _ => return None,
        };
        Some(Self {
            kind,
            flags: u16::from_le_bytes([buf[2], buf[3]]),
            id: u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]),
            x: i32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]),
            y: i32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]),
            value: i32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]),
            extra: u32::from_le_bytes([buf[20], buf[21], buf[22], buf[23]]),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_input_event() {
        let ev = InputEvent {
            kind: InputKind::TouchDown,
            flags: 1,
            id: 42,
            x: 1524,
            y: 1016,
            value: 1,
            extra: 999,
        };
        let bytes = ev.to_bytes();
        assert_eq!(InputEvent::from_bytes(&bytes), Some(ev));
        assert_eq!(InputEvent::from_bytes(&bytes[..12]), None);
    }
}
