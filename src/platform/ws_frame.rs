//! The WebSocket frame codec, apart from any socket so the host's tests reach it: one frame read off the front of a buffer, one frame written. Its one user is ferros_ws.rs.

/// One frame off the front of `b` when a whole one is there: (final fragment, kind, payload, the bytes it took). Every length is checked against the bytes in hand and `most` (WHY: the bytes are the network's).
pub fn take(b: &[u8], most: usize) -> Result<Option<(bool, u8, Vec<u8>, usize)>, String> {
    if b.len() < 2 {
        return Ok(None);
    }
    let (fin, op) = (b[0] & 0x80 != 0, b[0] & 0x0F);
    let masked = b[1] & 0x80 != 0;
    let (mut at, len) = match b[1] & 0x7F {
        126 => {
            if b.len() < 4 {
                return Ok(None);
            }
            (4, u16::from_be_bytes([b[2], b[3]]) as u64)
        }
        127 => {
            if b.len() < 10 {
                return Ok(None);
            }
            (10, u64::from_be_bytes([b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9]]))
        }
        short => (2, short as u64),
    };
    if len > most as u64 {
        return Err("a frame larger than the pipe carries".to_string());
    }
    let len = len as usize;
    let mask = if masked {
        if b.len() < at + 4 {
            return Ok(None);
        }
        let m = [b[at], b[at + 1], b[at + 2], b[at + 3]];
        at += 4;
        Some(m)
    } else {
        None
    };
    if b.len() < at + len {
        return Ok(None);
    }
    let mut payload = b[at..at + len].to_vec();
    if let Some(m) = mask {
        for (i, byte) in payload.iter_mut().enumerate() {
            *byte ^= m[i & 3];
        }
    }
    Ok(Some((fin, op, payload, at + len)))
}

/// One final frame of kind `op` under `mask`, as every frame from a client is masked.
pub fn make(op: u8, payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(14 + payload.len());
    frame.push(0x80 | op);
    match payload.len() {
        n if n < 126 => frame.push(0x80 | n as u8),
        n if n < 1 << 16 => {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    frame.extend_from_slice(&mask);
    frame.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i & 3]));
    frame
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame made here reads back whole at each of the three length forms, and a short buffer is no frame yet.
    #[test]
    fn made_frames_read_back() {
        for n in [0usize, 5, 125, 126, 1 << 10, (1 << 16) - 1, 1 << 16, (1 << 16) + 7] {
            let payload: Vec<u8> = (0..n).map(|i| (i * 7) as u8).collect();
            let frame = make(2, &payload, [0x12, 0x34, 0x56, 0x78]);
            for cut in [0, 1, 3, frame.len() - 1] {
                if cut < frame.len() {
                    assert!(take(&frame[..cut], 1 << 20).unwrap().is_none(), "a frame of {n} cut at {cut} read as whole");
                }
            }
            let (fin, op, got, took) = take(&frame, 1 << 20).unwrap().expect("a whole frame");
            assert!(fin);
            assert_eq!(op, 2);
            assert_eq!(got, payload);
            assert_eq!(took, frame.len());
        }
    }

    /// A server's frame comes unmasked, and two frames end to end are taken one at a time.
    #[test]
    fn unmasked_frames_and_two_in_a_row() {
        let mut b = vec![0x82, 3, 1, 2, 3];
        b.extend_from_slice(&[0x89, 0]);
        let (fin, op, got, took) = take(&b, 16).unwrap().unwrap();
        assert_eq!((fin, op, got.as_slice(), took), (true, 2, &[1u8, 2, 3][..], 5));
        let (_, op, got, took) = take(&b[took..], 16).unwrap().unwrap();
        assert_eq!((op, got.len(), took), (9, 0, 2));
    }

    /// A length past the limit is refused from the header alone, before its bytes come.
    #[test]
    fn a_frame_past_the_limit_is_refused() {
        let mut b = vec![0x82, 127];
        b.extend_from_slice(&(1u64 << 40).to_be_bytes());
        assert!(take(&b, 1 << 20).is_err());
    }
}
