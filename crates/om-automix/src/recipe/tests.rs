use super::*;

const ALL_THERE: Situation = Situation {
    tempo_ok: true,
    key_ok: Some(true),
    both_stems: true,
    echo_free: true,
};

fn chosen(requested: Style, at: Situation) -> (Style, Option<Fallback>) {
    let (recipe, reason) = select(requested, &AutoPolicy::default(), at);
    (recipe.style, reason)
}

#[test]
fn every_style_but_auto_has_one_recipe() {
    for style in Style::ALL.into_iter().filter(|s| *s != Style::Auto) {
        assert_eq!(recipe(style).style, style);
    }
    assert_eq!(RECIPES.len() + 1, Style::ALL.len());
}

#[test]
fn a_recipe_with_its_needs_met_is_used_as_asked() {
    for r in RECIPES {
        assert_eq!(chosen(r.style, ALL_THERE), (r.style, None));
    }
}

#[test]
fn missing_stems_or_echo_fall_back_with_the_reason() {
    let at = Situation {
        both_stems: false,
        echo_free: false,
        ..ALL_THERE
    };
    let crossfade_for = |reason| (Style::Crossfade, Some(reason));
    assert_eq!(
        chosen(Style::BassSwap, at),
        crossfade_for(Fallback::NoStems)
    );
    assert_eq!(
        chosen(Style::StemBridge, at),
        crossfade_for(Fallback::NoStems)
    );
    assert_eq!(
        chosen(Style::EchoOut, at),
        crossfade_for(Fallback::NoEchoUnit)
    );
    assert_eq!(chosen(Style::Cut, at), (Style::Cut, None));
}

#[test]
fn auto_follows_the_policy() {
    let gap = Situation {
        tempo_ok: false,
        ..ALL_THERE
    };
    assert_eq!(
        chosen(Style::Auto, gap),
        (Style::Cut, Some(Fallback::TempoGap))
    );
    let clash = Situation {
        key_ok: Some(false),
        ..ALL_THERE
    };
    assert_eq!(chosen(Style::Auto, clash).0, Style::EchoOut);
    assert_eq!(chosen(Style::Auto, ALL_THERE).0, Style::BassSwap);
    let unknown = Situation {
        key_ok: None,
        ..ALL_THERE
    };
    assert_eq!(chosen(Style::Auto, unknown).0, Style::Crossfade);
    let policy = AutoPolicy {
        key_clash: Style::Cut,
        ..AutoPolicy::default()
    };
    assert_eq!(select(Style::Auto, &policy, clash).0.style, Style::Cut);
}

#[test]
fn an_explicit_beat_matched_style_is_not_swapped_over_a_tempo_gap() {
    let gap = Situation {
        tempo_ok: false,
        both_stems: false,
        ..ALL_THERE
    };
    assert_eq!(chosen(Style::BassSwap, gap), (Style::BassSwap, None));
}
