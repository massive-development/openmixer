//! Finding a device again. Names repeat (ALSA lists one card under several), so the id decides;
//! ids can move (ALSA numbers cards in plug order), so the name backs it up.

/// Which of the `listed` (id, name) entries a wanted id and name mean. Without an id, as stored by
/// earlier versions, the first of that name.
pub fn match_device(listed: &[(&str, &str)], id: Option<&str>, name: &str) -> Option<usize> {
    let named = || {
        let entries = listed.iter().enumerate();
        entries.filter(|(_, (_, other))| *other == name)
    };
    let Some(id) = id else {
        return named().next().map(|(index, _)| index);
    };
    named()
        .find(|(_, (other, _))| *other == id)
        .or_else(|| named().find(|(_, (other, _))| way_in(other) == way_in(id)))
        .or_else(|| named().next())
        .map(|(index, _)| index)
        // A renamed device keeps its id, unless the id is only a card's place in the list.
        .or_else(|| {
            let renamed = |(other, _): &(&str, &str)| *other == id && !id.contains("CARD=");
            listed.iter().position(renamed)
        })
}

/// An id without its card: `alsa:hw:` of `alsa:hw:CARD=1,DEV=0`.
fn way_in(id: &str) -> &str {
    id.split("CARD=").next().unwrap_or(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CARDS: [(&str, &str); 4] = [
        ("alsa:hw:CARD=0,DEV=0", "Onboard"),
        ("alsa:plughw:CARD=2,DEV=0", "DJ"),
        ("alsa:hw:CARD=2,DEV=0", "DJ"),
        ("wasapi:{a}", "Speakers"),
    ];

    #[test]
    fn the_id_picks_among_repeated_names() {
        let found = match_device(&CARDS, Some("alsa:hw:CARD=2,DEV=0"), "DJ");
        assert_eq!(found, Some(2));
    }

    #[test]
    fn a_name_alone_takes_the_first() {
        assert_eq!(match_device(&CARDS, None, "DJ"), Some(1));
        assert_eq!(match_device(&CARDS, None, "Gone"), None);
    }

    #[test]
    fn a_renumbered_card_is_found_the_same_way_in() {
        let found = match_device(&CARDS, Some("alsa:hw:CARD=1,DEV=0"), "DJ");
        assert_eq!(found, Some(2));
    }

    #[test]
    fn a_card_number_taken_by_another_card_is_not_it() {
        let found = match_device(&CARDS, Some("alsa:hw:CARD=0,DEV=0"), "Gone");
        assert_eq!(found, None);
    }

    #[test]
    fn a_renamed_device_is_found_by_its_lasting_id() {
        let found = match_device(&CARDS, Some("wasapi:{a}"), "Old name");
        assert_eq!(found, Some(3));
    }
}
