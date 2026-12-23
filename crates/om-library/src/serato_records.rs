//! The record layout shared by Serato's `database V2` and `.crate` files: a 4-byte tag, a 4-byte
//! big-endian length, then the data. Text is UTF-16 big-endian. Every length is checked against the
//! bytes that are there, and nothing is copied before that.

/// Longer text is junk; no title or path comes near it.
const MAX_TEXT_BYTES: usize = 32 * 1024;
const HEADER_BYTES: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Record<'a> {
    pub tag: [u8; 4],
    pub data: &'a [u8],
}

/// The data ended inside a record; what follows cannot be found.
#[derive(Debug, PartialEq, Eq)]
pub struct Truncated;

pub struct Records<'a> {
    rest: &'a [u8],
}

pub fn records(data: &[u8]) -> Records<'_> {
    Records { rest: data }
}

impl<'a> Records<'a> {
    fn take_record(&mut self) -> Option<Record<'a>> {
        let (header, body) = self.rest.split_first_chunk::<HEADER_BYTES>()?;
        let [a, b, c, d, length @ ..] = *header;
        let length = usize::try_from(u32::from_be_bytes(length)).ok()?;
        let (data, rest) = body.split_at_checked(length)?;
        self.rest = rest;
        Some(Record {
            tag: [a, b, c, d],
            data,
        })
    }
}

impl<'a> Iterator for Records<'a> {
    type Item = Result<Record<'a>, Truncated>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.rest.is_empty() {
            return None;
        }
        let record = self.take_record();
        if record.is_none() {
            self.rest = &[];
        }
        Some(record.ok_or(Truncated))
    }
}

/// The text without trailing NULs; `None` when it is implausibly long.
pub fn utf16_text(data: &[u8]) -> Option<String> {
    (data.len() <= MAX_TEXT_BYTES).then(|| decode_utf16(data))
}

/// Unpaired surrogates become U+FFFD and an odd last byte is dropped. The caller bounds the size.
pub fn decode_utf16(data: &[u8]) -> String {
    let units = data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| u16::from_be_bytes(*b));
    let text: String = char::decode_utf16(units)
        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect();
    text.trim_end_matches('\0').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_records_until_the_data_ends() {
        let data = b"abcd\0\0\0\x02hiefgh\0\0\0\0";
        let found: Vec<_> = records(data).map(|r| r.unwrap()).collect();
        assert_eq!(found[0].data, b"hi");
        assert_eq!((found[1].tag, found[1].data.len()), (*b"efgh", 0));
        assert_eq!(found.len(), 2);
    }

    #[test]
    fn a_length_past_the_end_stops_the_reader_once() {
        for data in [&b"abcd\xff\xff\xff\xffhi"[..], b"abcd\0\0", b"x"] {
            let found: Vec<_> = records(data).collect();
            assert_eq!(found, vec![Err(Truncated)]);
        }
    }

    #[test]
    fn text_is_big_endian_and_bounded() {
        assert_eq!(utf16_text(&[0, b'H', 0, 0xe9, 0, 0]).unwrap(), "H\u{e9}");
        assert_eq!(utf16_text(&[0xd8, 0, 0, b'a', 7]).unwrap(), "\u{fffd}a");
        assert_eq!(utf16_text(&vec![0; MAX_TEXT_BYTES + 2]), None);
    }
}
