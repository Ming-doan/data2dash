//! The binary frames: one byte for the kind, 16 bytes for the ID of the request, then the data.

use bytes::{BufMut, Bytes, BytesMut};
use uuid::Uuid;

use crate::message::Violation;

const DATA: u8 = 1;
const LAST_DATA: u8 = 2;
const HEADER_BYTES: usize = 17;

#[derive(Debug, PartialEq, Eq)]
pub struct Chunk {
    pub id: Uuid,
    /// Nothing follows in this direction.
    pub last: bool,
    pub data: Bytes,
}

impl Chunk {
    pub fn encode(&self) -> Bytes {
        let mut frame = BytesMut::with_capacity(HEADER_BYTES + self.data.len());
        frame.put_u8(if self.last { LAST_DATA } else { DATA });
        frame.put_slice(self.id.as_bytes());
        frame.put_slice(&self.data);
        frame.freeze()
    }

    /// `None` is a kind that this version does not know.
    pub fn decode(frame: &[u8]) -> Result<Option<Self>, Violation> {
        let (kind, rest) = frame.split_first().ok_or(Violation::ShortFrame)?;
        let last = match *kind {
            DATA => false,
            LAST_DATA => true,
            _ => return Ok(None),
        };
        let (id, data) = rest
            .split_first_chunk::<16>()
            .ok_or(Violation::ShortFrame)?;
        Ok(Some(Self {
            id: Uuid::from_bytes(*id),
            last,
            // A copy, because a slice would keep the whole read buffer in memory.
            data: Bytes::copy_from_slice(data),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bytes_of_a_frame_are_fixed() {
        let chunk = Chunk {
            id: Uuid::from_u128(0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10),
            last: false,
            data: Bytes::from_static(b"data"),
        };

        let frame = chunk.encode();

        assert_eq!(
            &frame[..],
            b"\x01\x01\x02\x03\x04\x05\x06\x07\x08\x09\x0a\x0b\x0c\x0d\x0e\x0f\x10data"
        );
        assert_eq!(Chunk::decode(&frame), Ok(Some(chunk)));
    }

    #[test]
    fn a_short_frame_is_refused_and_a_new_kind_is_ignored() {
        assert_eq!(Chunk::decode(&[]), Err(Violation::ShortFrame));
        assert_eq!(Chunk::decode(&[DATA; 16]), Err(Violation::ShortFrame));
        assert_eq!(Chunk::decode(&[9]), Ok(None));
    }
}
