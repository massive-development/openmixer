//! What is playing, as it reaches the server: tags in the header of a chained Ogg stream.
//! Icecast refuses URL metadata updates for Ogg mounts, so this is the only way in.

use opus_pure::OpusTags;

const MAX_CHARS: usize = 256;

/// Title and artist of the track on air; empty fields are not sent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrackTags {
    pub title: String,
    pub artist: String,
}

/// Library text is untrusted: no control characters, bounded length.
fn clean(text: &str) -> String {
    let text: String = text
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_CHARS)
        .collect();
    text.trim().to_owned()
}

impl TrackTags {
    pub fn new(title: &str, artist: &str) -> Self {
        Self {
            title: clean(title),
            artist: clean(artist),
        }
    }

    pub(crate) fn opus_tags(&self) -> Result<OpusTags, opus_pure::Error> {
        let mut tags = OpusTags::new();
        for (name, value) in [("TITLE", &self.title), ("ARTIST", &self.artist)] {
            if !value.is_empty() {
                tags.push(name, value)?;
            }
        }
        Ok(tags)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_cleaned_and_empty_fields_are_left_out() {
        let tags = TrackTags::new(" So\r\nng ", &"a".repeat(1000));
        assert_eq!(tags.title, "Song");
        assert_eq!(tags.artist.chars().count(), MAX_CHARS);
        let opus = TrackTags::new("", "X").opus_tags().unwrap();
        assert_eq!(opus.get("TITLE"), None);
        assert_eq!(opus.get("ARTIST"), Some("X"));
    }
}
