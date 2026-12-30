use super::*;
use std::cell::RefCell;

/// A window system that records what it was asked to do.
struct Fake {
    displays: RefCell<Vec<Display>>,
    log: RefCell<Vec<String>>,
    fail_create: bool,
    wayland: bool,
}

impl Fake {
    fn new() -> Self {
        Self {
            displays: RefCell::new(vec![laptop(), projector()]),
            log: RefCell::default(),
            fail_create: false,
            wayland: false,
        }
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut self.log.borrow_mut())
    }
}

impl Screen for Fake {
    fn displays(&self) -> Vec<Display> {
        self.displays.borrow().clone()
    }

    fn create(&self) -> Result<(), String> {
        if self.fail_create {
            return Err("no window".into());
        }
        self.log.borrow_mut().push("create".into());
        Ok(())
    }

    fn place(&self, p: &Placement) -> Result<(), String> {
        let full = if p.fullscreen { "fullscreen" } else { "window" };
        self.log
            .borrow_mut()
            .push(format!("{full} {}", p.display.name));
        Ok(())
    }

    fn destroy(&self) {
        self.log.borrow_mut().push("destroy".into());
    }

    fn places_windows_itself(&self) -> bool {
        self.wayland
    }
}

fn laptop() -> Display {
    Display::new("eDP-1", 0, 0, 1920, 1080, true)
}

fn projector() -> Display {
    Display::new("HDMI-1", 1920, 0, 1280, 720, false)
}

#[test]
fn opening_creates_once_places_and_closing_stops_the_watcher() {
    let (output, screen) = (VideoOutput::default(), Fake::new());
    let generation = output.open(&screen, "", true).unwrap().expect("created");
    assert_eq!(screen.take(), ["create", "fullscreen HDMI-1"]);
    assert_eq!(output.open(&screen, "", false).unwrap(), None);
    assert_eq!(screen.take(), ["window HDMI-1"]);
    assert!(output.poll(&screen, generation));
    assert!(screen.take().is_empty(), "nothing changed");
    output.close(&screen);
    assert_eq!(screen.take(), ["destroy"]);
    assert!(!output.poll(&screen, generation));
    assert!(!output.status(&screen).open);
}

#[test]
fn unplugging_and_replugging_moves_the_window() {
    let (output, screen) = (VideoOutput::default(), Fake::new());
    let generation = output
        .open(&screen, &projector().id, true)
        .unwrap()
        .unwrap();
    screen.take();
    screen.displays.borrow_mut().pop();
    assert!(output.poll(&screen, generation));
    assert_eq!(screen.take(), ["window eDP-1"]);
    let status = output.status(&screen);
    assert!(status.open && status.waiting && !status.fullscreen);
    screen.displays.borrow_mut().push(projector());
    output.poll(&screen, generation);
    assert_eq!(screen.take(), ["fullscreen HDMI-1"]);
    let status = output.status(&screen);
    assert!(!status.waiting && status.fullscreen);
    assert_eq!(status.display, "HDMI-1 (1280×720)");
    assert_eq!(status.displays[0].label, "eDP-1 (1920×1080, primary)");
}

#[test]
fn a_window_closed_by_the_user_can_be_opened_again_with_a_new_watcher() {
    let (output, screen) = (VideoOutput::default(), Fake::new());
    let first = output.open(&screen, "", true).unwrap().unwrap();
    output.closed();
    let second = output.open(&screen, "", true).unwrap().unwrap();
    assert_ne!(first, second);
    assert!(!output.poll(&screen, first), "the old watcher ends");
    assert!(output.poll(&screen, second));
}

#[test]
fn settings_changes_do_nothing_while_closed_and_a_failed_create_stays_closed() {
    let (output, mut screen) = (VideoOutput::default(), Fake::new());
    output.apply(&screen, "", true).unwrap();
    assert!(screen.take().is_empty());
    screen.fail_create = true;
    assert_eq!(output.open(&screen, "", true), Err("no window".to_owned()));
    assert!(!output.status(&screen).open);
}

#[test]
fn the_status_says_when_the_desktop_places_windows() {
    let (output, mut screen) = (VideoOutput::default(), Fake::new());
    assert!(!output.status(&screen).fixed_position);
    assert!(!output.is_open());
    screen.wayland = true;
    output.open(&screen, "", false).unwrap();
    assert!(output.status(&screen).fixed_position);
    assert!(output.is_open());
}

#[test]
fn packets_carry_a_frame_once_and_clear_when_video_stops() {
    let pixels = [1, 2, 3, 255, 4, 5, 6, 255];
    let frame = Some((2, 1, 7, pixels.as_slice()));
    let packet = video_packet(frame, 0);
    assert_eq!(packet.len(), PACKET_HEADER_LEN + 8);
    assert_eq!(packet[..4], 2u32.to_le_bytes());
    assert_eq!(packet[4..8], 1u32.to_le_bytes());
    assert_eq!(packet[8..16], 7u64.to_le_bytes());
    assert_eq!(packet[16..], pixels);
    assert!(video_packet(frame, 7).is_empty());
    assert_eq!(video_packet(None, 7), vec![0; PACKET_HEADER_LEN]);
    assert!(video_packet(None, 0).is_empty());
}
