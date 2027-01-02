use mail_parser::Encoding;

pub(crate) enum Unpacker {
    Plain,
    Base64 { bits: u32, count: u8 },
    Quoted(Quoted),
}

pub(crate) enum Quoted {
    Text,
    Escape,
    Return,
    Digit(u8),
}

impl Unpacker {
    pub(crate) fn new(encoding: Encoding) -> Self {
        match encoding {
            Encoding::Base64 => Self::Base64 { bits: 0, count: 0 },
            Encoding::QuotedPrintable => Self::Quoted(Quoted::Text),
            _ => Self::Plain,
        }
    }

    pub(crate) fn take(&mut self, piece: Vec<u8>) -> Vec<u8> {
        let mut out = Vec::with_capacity(piece.len());
        match self {
            Self::Plain => return piece,
            Self::Base64 { bits, count } => {
                for byte in piece {
                    match sextet(byte) {
                        Some(value) => {
                            *bits = *bits << 6 | u32::from(value);
                            *count += 1;
                            if *count == 4 {
                                out.extend_from_slice(&bits.to_be_bytes()[1..]);
                                (*bits, *count) = (0, 0);
                            }
                        }
                        None if byte == b'=' => rest(bits, count, &mut out),
                        None => {}
                    }
                }
            }
            Self::Quoted(state) => {
                for byte in piece {
                    *state = state.after(byte, &mut out);
                }
            }
        }
        out
    }

    pub(crate) fn finish(&mut self, out: &mut Vec<u8>) {
        match self {
            Self::Base64 { bits, count } => rest(bits, count, out),
            Self::Quoted(Quoted::Digit(first)) => out.extend_from_slice(&[b'=', *first]),
            _ => {}
        }
    }
}

fn rest(bits: &mut u32, count: &mut u8, out: &mut Vec<u8>) {
    let whole = (*bits << (6 * (4 - u32::from(*count)))).to_be_bytes();
    let length = usize::from(count.saturating_sub(1));
    out.extend_from_slice(&whole[1..=length]);
    (*bits, *count) = (0, 0);
}

fn sextet(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

impl Quoted {
    fn after(&self, byte: u8, out: &mut Vec<u8>) -> Self {
        match (self, byte) {
            (Self::Escape, b'\r') => return Self::Return,
            (Self::Escape | Self::Return, b'\n') => return Self::Text,
            (Self::Escape, _) if digit(byte).is_some() => return Self::Digit(byte),
            (Self::Escape, _) => out.push(b'='),
            (Self::Digit(first), _) => {
                if let (Some(high), Some(low)) = (digit(*first), digit(byte)) {
                    out.push(high << 4 | low);
                    return Self::Text;
                }
                out.extend_from_slice(&[b'=', *first]);
            }
            _ => {}
        }
        if byte == b'=' {
            return Self::Escape;
        }
        out.push(byte);
        Self::Text
    }
}

fn digit(byte: u8) -> Option<u8> {
    let value = char::from(byte).to_digit(16)?;
    u8::try_from(value).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unpacked(encoding: Encoding, sent: &[u8], step: usize) -> Vec<u8> {
        let mut unpacker = Unpacker::new(encoding);
        let mut out = Vec::new();
        for piece in sent.chunks(step) {
            out.extend(unpacker.take(piece.to_vec()));
        }
        unpacker.finish(&mut out);
        out
    }

    #[test]
    fn a_part_is_unpacked_the_same_however_it_is_cut() {
        for (encoding, sent, wanted) in [
            (Encoding::None, &b"a=3D\r\n"[..], &b"a=3D\r\n"[..]),
            (Encoding::Base64, b"SGVs\r\nbG8h", b"Hello!"),
            (Encoding::Base64, b"SGVsbG8=", b"Hello"),
            (Encoding::Base64, b"SGVsbA==SGk=", b"HellHi"),
            (Encoding::Base64, b"SGVsbA", b"Hell"),
            (Encoding::Base64, b"S", b""),
            (Encoding::Base64, b"====", b""),
            (Encoding::QuotedPrintable, b"a=3Db=\r\nc=\nd", b"a=bcd"),
            (Encoding::QuotedPrintable, b"=ff=FF\r\n", b"\xff\xff\r\n"),
            (Encoding::QuotedPrintable, b"==3D=zz=4", b"===zz=4"),
            (Encoding::QuotedPrintable, b"a=", b"a"),
        ] {
            for step in [1, 2, 3, 100] {
                let shown = unpacked(encoding, sent, step);
                assert_eq!(shown, wanted, "{} by {step}", sent.escape_ascii());
            }
        }
    }
}
