//! Which display the output window belongs on, as displays come and go. Pure: it sees lists of
//! displays and answers where to put the window, so unplugging is testable without hardware.
//!
//! The rule that matters on a gig: when the display the output is on disappears, the window drops
//! to a normal window on the primary display, so it never covers the DJ's screen in fullscreen.
//! When the display comes back, the output returns to it.

/// One display as the window system reports it, in physical pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Display {
    /// `name@x,y`; stable while the arrangement stays the same.
    pub id: String,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
}

impl Display {
    pub fn new(name: &str, x: i32, y: i32, width: u32, height: u32, primary: bool) -> Self {
        Self {
            id: format!("{name}@{x},{y}"),
            name: name.to_owned(),
            x,
            y,
            width,
            height,
            primary,
        }
    }
}

/// Where the window should go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placement {
    pub display: Display,
    pub fullscreen: bool,
}

/// The user's choice and where that put the window.
#[derive(Debug, Default)]
pub struct Follower {
    /// A display id; empty is automatic (the first display that is not the primary).
    wanted: String,
    fullscreen: bool,
    /// The display the output belongs on.
    home: String,
    /// `home` is not connected, so the window is parked on the primary display.
    waiting: bool,
    /// Displays that have stayed connected since the window was parked; anything else is new.
    beside: Vec<String>,
    placed: Option<Placement>,
}

impl Follower {
    /// The user opened the output or changed its display or fullscreen setting.
    pub fn choose(
        &mut self,
        wanted: &str,
        fullscreen: bool,
        displays: &[Display],
    ) -> Option<Placement> {
        wanted.clone_into(&mut self.wanted);
        self.fullscreen = fullscreen;
        let target = if wanted.is_empty() {
            automatic(displays)
        } else {
            find(displays, wanted)
        };
        match target {
            Some(display) => Some(self.settle(display, fullscreen, false)),
            None => {
                let fallback = primary(displays)?;
                wanted.clone_into(&mut self.home);
                Some(self.park(fallback, displays))
            }
        }
    }

    /// The connected displays as they are now; `Some` only when the window has to move.
    pub fn displays_changed(&mut self, displays: &[Display]) -> Option<Placement> {
        if self.home.is_empty() {
            return None;
        }
        self.beside
            .retain(|id| displays.iter().any(|d| d.id == *id));
        let back = find(displays, &self.home);
        // Automatic moves to a projector plugged in after the output opened on the only screen.
        let upgrade = (self.wanted.is_empty() && !self.waiting)
            .then(|| automatic(displays))
            .flatten()
            .filter(|d| !d.primary && back.is_some_and(|b| b.primary));
        // A different projector in place of the unplugged one is taken too, but never a screen
        // that was already there: that may well be the DJ's second monitor.
        let replacement = (self.wanted.is_empty() && self.waiting && back.is_none())
            .then(|| {
                displays
                    .iter()
                    .find(|d| !d.primary && !self.beside.contains(&d.id))
            })
            .flatten();
        match (back, upgrade.or(replacement)) {
            (_, Some(better)) => Some(self.settle(better, self.fullscreen, false)),
            (Some(display), None) => {
                let moved =
                    self.waiting || self.placed.as_ref().is_none_or(|p| p.display != *display);
                moved.then(|| self.settle(display, self.fullscreen, false))
            }
            (None, None) if self.waiting => None,
            (None, None) => primary(displays).map(|fallback| self.park(fallback, displays)),
        }
    }

    /// The display the output is waiting for has gone and not come back.
    pub fn waiting(&self) -> bool {
        self.waiting
    }

    /// Where the window was last put.
    pub fn placed(&self) -> Option<&Placement> {
        self.placed.as_ref()
    }

    fn settle(&mut self, display: &Display, fullscreen: bool, waiting: bool) -> Placement {
        if !waiting {
            self.home.clone_from(&display.id);
        }
        self.waiting = waiting;
        let placement = Placement {
            display: display.clone(),
            fullscreen,
        };
        self.placed = Some(placement.clone());
        placement
    }

    fn park(&mut self, fallback: &Display, displays: &[Display]) -> Placement {
        self.beside = displays.iter().map(|d| d.id.clone()).collect();
        self.settle(fallback, false, true)
    }
}

fn primary(displays: &[Display]) -> Option<&Display> {
    displays.iter().find(|d| d.primary).or(displays.first())
}

fn automatic(displays: &[Display]) -> Option<&Display> {
    let primary = primary(displays)?;
    displays
        .iter()
        .find(|d| d.id != primary.id)
        .or(Some(primary))
}

/// The display with this id, else the only secondary one with its name (a moved or re-plugged
/// display). Never the primary by name: alike monitors share a name, and the output must not
/// jump onto the DJ's screen when its own is unplugged.
fn find<'a>(displays: &'a [Display], id: &str) -> Option<&'a Display> {
    displays.iter().find(|d| d.id == id).or_else(|| {
        let name = id.rsplit_once('@').map_or(id, |(name, _)| name);
        let mut named = displays.iter().filter(|d| !d.primary && d.name == name);
        named.next().filter(|_| named.next().is_none())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn laptop() -> Display {
        Display::new("eDP-1", 0, 0, 1920, 1080, true)
    }

    fn projector() -> Display {
        Display::new("HDMI-1", 1920, 0, 1280, 720, false)
    }

    fn at(display: Display, fullscreen: bool) -> Placement {
        Placement {
            display,
            fullscreen,
        }
    }

    #[test]
    fn automatic_takes_the_second_screen_and_the_only_one_otherwise() {
        let both = [laptop(), projector()];
        assert_eq!(
            Follower::default().choose("", true, &both),
            Some(at(projector(), true))
        );
        assert_eq!(
            Follower::default().choose("", false, &[laptop()]),
            Some(at(laptop(), false))
        );
        assert_eq!(Follower::default().choose("", true, &[]), None);
    }

    #[test]
    fn unplugging_parks_a_window_on_the_primary_and_replugging_restores_it() {
        let mut follower = Follower::default();
        let both = [laptop(), projector()];
        follower.choose(&projector().id, true, &both);
        assert_eq!(follower.displays_changed(&both), None);
        assert_eq!(
            follower.displays_changed(&[laptop()]),
            Some(at(laptop(), false)),
            "never fullscreen over the DJ's screen"
        );
        assert!(follower.waiting());
        assert_eq!(follower.displays_changed(&[laptop()]), None);
        assert_eq!(
            follower.displays_changed(&both),
            Some(at(projector(), true))
        );
        assert!(!follower.waiting());
    }

    #[test]
    fn a_projector_that_returns_elsewhere_is_found_by_name() {
        let mut follower = Follower::default();
        follower.choose(&projector().id, true, &[laptop(), projector()]);
        follower.displays_changed(&[laptop()]);
        let moved = Display::new("HDMI-1", -1280, 0, 1280, 720, false);
        assert_eq!(
            follower.displays_changed(&[laptop(), moved.clone()]),
            Some(at(moved, true))
        );
    }

    #[test]
    fn a_chosen_display_that_is_absent_is_waited_for() {
        let mut follower = Follower::default();
        assert_eq!(
            follower.choose(&projector().id, true, &[laptop()]),
            Some(at(laptop(), false))
        );
        assert!(follower.waiting());
        assert_eq!(
            follower.displays_changed(&[laptop(), projector()]),
            Some(at(projector(), true))
        );
    }

    #[test]
    fn automatic_moves_to_a_projector_plugged_in_later() {
        let mut follower = Follower::default();
        follower.choose("", true, &[laptop()]);
        assert_eq!(
            follower.displays_changed(&[laptop(), projector()]),
            Some(at(projector(), true))
        );
        // And parks again when it goes.
        assert_eq!(
            follower.displays_changed(&[laptop()]),
            Some(at(laptop(), false))
        );
    }

    #[test]
    fn automatic_takes_a_different_projector_that_replaces_the_unplugged_one() {
        let mut follower = Follower::default();
        follower.choose("", true, &[laptop(), projector()]);
        follower.displays_changed(&[laptop()]);
        let other = Display::new("DP-2", 1920, 0, 1920, 1080, false);
        assert_eq!(
            follower.displays_changed(&[laptop(), other.clone()]),
            Some(at(other, true))
        );
        assert!(!follower.waiting());
    }

    #[test]
    fn automatic_never_jumps_to_a_screen_that_was_already_there() {
        let second = Display::new("DP-1", -1920, 0, 1920, 1080, false);
        let mut follower = Follower::default();
        follower.choose("", true, &[laptop(), projector(), second.clone()]);
        let left = [laptop(), second.clone()];
        assert_eq!(follower.displays_changed(&left), Some(at(laptop(), false)));
        assert_eq!(follower.displays_changed(&left), None);
        assert!(follower.waiting());
        // Unplugged and plugged in again, it counts as new.
        follower.displays_changed(&[laptop()]);
        assert_eq!(follower.displays_changed(&left), Some(at(second, true)));
    }

    #[test]
    fn a_chosen_display_is_not_replaced_by_another() {
        let mut follower = Follower::default();
        follower.choose(&projector().id, true, &[laptop(), projector()]);
        follower.displays_changed(&[laptop()]);
        let other = Display::new("DP-2", 1920, 0, 1920, 1080, false);
        assert_eq!(follower.displays_changed(&[laptop(), other]), None);
        assert!(follower.waiting());
    }

    #[test]
    fn a_resolution_change_refits_the_window() {
        let mut follower = Follower::default();
        follower.choose(&projector().id, true, &[laptop(), projector()]);
        let bigger = Display::new("HDMI-1", 1920, 0, 1920, 1080, false);
        assert_eq!(
            follower.displays_changed(&[laptop(), bigger.clone()]),
            Some(at(bigger, true))
        );
    }

    #[test]
    fn two_alike_displays_are_told_apart_by_position_only() {
        let left = Display::new("DP", -100, 0, 800, 600, false);
        let right = Display::new("DP", 100, 0, 800, 600, false);
        let all = [laptop(), left.clone(), right.clone()];
        assert_eq!(find(&all, &right.id), Some(&right));
        // Neither position matches and the name is ambiguous.
        assert_eq!(find(&all, "DP@5,5"), None);
    }

    #[test]
    fn unplugging_one_of_two_alike_monitors_spares_the_primary() {
        let main = Display::new("U2415", 0, 0, 1920, 1200, true);
        let other = Display::new("U2415", 1920, 0, 1920, 1200, false);
        let mut follower = Follower::default();
        follower.choose(&other.id.clone(), true, &[main.clone(), other]);
        assert_eq!(
            follower.displays_changed(std::slice::from_ref(&main)),
            Some(at(main, false))
        );
        assert!(follower.waiting());
    }

    #[test]
    fn nothing_moves_before_the_output_was_ever_placed() {
        assert_eq!(Follower::default().displays_changed(&[laptop()]), None);
    }
}
