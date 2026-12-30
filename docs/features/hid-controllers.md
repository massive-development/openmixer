# HID controllers

USB HID input and LED output, in `om_controllers::hid`. It shares modes, learn and LED behaviour with MIDI (`om_controllers::mapping`).

**Not verified on hardware.** Everything is tested against `MockHidBackend`; no real device has been read or lit, and no map for a named device ships. The first capture session (Kontrol S3) is still to do.

## Writing a map from your own hardware

Follow [ADR 0006](../adr/0006-controller-map-provenance.md) and the note template in [docs/controllers](../controllers/README.md).

1. `openmixer --hid-list` prints `vendor:product:interface`, usage page and name of every HID interface.
2. `openmixer --hid-capture=VID:PID:INTERFACE --hid-capture-out=s.log` records the report descriptor and every input report until Ctrl-C. Before moving a control, type its name and press Enter: it is logged as a `mark`. Reports after the first name the bytes that changed.
3. Write the map (below) from the log and put it in the `hid-maps` folder beside `preferences.json`. Keep the log in `fixtures/controllers/hid/`; `CaptureLog::parse` reads it back and a test can replay it through `HidMapper`.

On Linux the user needs read and write access to the device node, for example `/etc/udev/rules.d/70-openmixer-hid.rules`, then replug:

```
KERNEL=="hidraw*", ATTRS{idVendor}=="1234", ATTRS{idProduct}=="0001", TAG+="uaccess"
```

The MIDI settings page has a **HID controllers** section: the devices in use, maps that did not load, and devices that would not open (with the udev hint on Linux).

## Report map

One JSON file per device; [fixtures/controllers/hid/test_map.json](../../fixtures/controllers/hid/test_map.json) is a complete synthetic example. Unknown keys are rejected.

| Key | Content |
|-----|---------|
| `version` | 1 |
| `name` | free text |
| `device` | `vendorId`, `productId` (number or `"0x1234"`), optional `interface`, `usagePage` |
| `inputs[]` | `id` (0 = unnumbered), `length`, `controls[]` |
| `controls[]` | `name`, `type` (`button`, `axis`, `encoder`), `byte`, `bit`, `bits`, `min`, `max` |
| `mappings[]` | `control`, `target`, `mode`, `min`, `max`, `step`, `initial`, `invert` |
| `outputs[]` | `id`, `length` of each LED report |
| `lights[]` | `name`, `report`, `byte`, optional `bit`, `source`, `on` (255), `off` (0), `mode` (`bool`, `level`), `threshold`, `min`, `max`, `blink` (`on`, `off`), `blinkMs` |

- `length` is the whole buffer, including the report id byte when `id` is not 0; `byte` counts from its start. Fields are little-endian and `bit` 0 is the least significant.
- Modes by control type: button `button` (default) or `toggle`; axis `absolute`; encoder `relative`. An encoder is a counter that wraps at `bits` bits; the shorter way round gives the direction.
- The first report from a device sets the baseline: a held button counts as a press, faders and encoders wait for their first move.

## Runtime

- `HidHub` checks for hot-plug once a second and opens only devices a map names, so keyboards and mice are never opened. Each open device has one thread for reads and LED writes (about 30 Hz, only changed reports).
- The app starts HID only on a real run (not `--mock-device` or demos) and only when `hid-maps` holds a map. Maps are read at start-up.
- `HidMapper::arm_learn` binds the next operated control with the same rules as MIDI learn. No page in the window drives it yet, and learned bindings are not written back to the map file.
- Unplugging a device releases the buttons it still held.
- `record.*` and `broadcast.*` fire on a rising edge only. For `deck.<d>.jog` and `library.browse` bind an encoder with `min` -127, `max` 127 and `step` 1. HID maps have no shift layer or soft takeover.
- A device that needs a vendor handshake before it reports is not supported (ADR 0006 rule 4).

## Dependency

`hidapi` (MIT; it can bundle the C hidapi library, used under its BSD licence on macOS). On Linux and Windows the crate's own Rust backends are used (`linux-native-basic-udev`, `windows-native`), so there is no new system package.
