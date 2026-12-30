// Each test binary uses its own subset of these helpers.
#![allow(dead_code)]

use std::path::Path;

use om_video::VideoFrame;

/// Writes a solid-colour PNG.
pub fn write_png(path: &Path, width: u32, height: u32, rgba: [u8; 4]) {
    let frame = VideoFrame::solid(width, height, rgba).unwrap();
    std::fs::write(path, frame.to_png().unwrap()).unwrap();
}

/// A stand-in "ffmpeg": a shell script run with the real argument list.
#[cfg(unix)]
pub fn fake_ffmpeg(dir: &Path, body: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    let path = dir.join("fake-ffmpeg");
    let script = format!("#!/bin/sh\n[ \"$1\" = --probe ] && exit 0\n{body}\n");
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    // Another test's fork can briefly hold the script open for writing (ETXTBSY).
    while let Err(e) = Command::new(&path).arg("--probe").status() {
        assert_eq!(e.kind(), std::io::ErrorKind::ExecutableFileBusy, "{e}");
        std::thread::yield_now();
    }
    path
}

/// Validates the arguments, then streams from the requested start. The clip file holds its frame
/// count; frame `i` is opaque grey of level `i + 1`. Each run appends its start frame to `runs.log`.
/// Asked about the file (`-i` with no output), it reports `<clip>.probe` if there is one.
#[cfg(unix)]
pub fn streaming_body(dir: &Path) -> String {
    format!(
        r#"ss=0; input=; fps=; vf=; whitelist=; nostdin=; last=; probe=
while [ $# -gt 0 ]; do
  case "$1" in
    -nostdin) nostdin=1 ;;
    -hide_banner) probe=1 ;;
    -protocol_whitelist) whitelist=$2; shift ;;
    -ss) ss=$2; shift ;;
    -i) input=$2; shift ;;
    -vf) vf=$2; shift ;;
    -r) fps=$2; shift ;;
    *) last=$1 ;;
  esac
  shift
done
if [ "$probe" = 1 ]; then cat "${{input#file:}}.probe" >&2 2>/dev/null; exit 1; fi
[ "$nostdin" = 1 ] && [ "$whitelist" = file ] && [ "$last" = - ] || {{ echo "unsafe arguments" >&2; exit 2; }}
case "$input" in file:*) clip=${{input#file:}} ;; *) echo "input is not file:" >&2; exit 2 ;; esac
[ -f "$clip" ] || {{ echo "no such clip" >&2; exit 2; }}
square="scale=iw*sar:ih,setsar=1,"
case "$vf" in "$square"*) vf=${{vf#"$square"}} ;; *) echo "no square pixels in $vf" >&2; exit 2 ;; esac
size=${{vf#scale=}}; w=${{size%%:*}}; rest=${{size#*:}}; h=${{rest%%:*}}
[ "$vf" = "scale=$w:$h:force_original_aspect_ratio=decrease,pad=$w:$h:(ow-iw)/2:(oh-ih)/2" ] || {{ echo "bad filter $vf" >&2; exit 2; }}
i=$(awk "BEGIN {{ printf \"%d\", $ss * $fps + 0.5 }}")
echo "$i" >> '{log}'
n=$(cat "$clip")
while [ "$i" -lt "$n" ]; do
  LC_ALL=C awk "BEGIN {{ for (k = 0; k < $((w * h)); k++) printf \"%c%c%c%c\", $((i + 1)), $((i + 1)), $((i + 1)), 255 }}" || exit 0
  i=$((i + 1))
done"#,
        log = dir.join("runs.log").display()
    )
}

/// Start frames of every run so far.
#[cfg(unix)]
pub fn runs(dir: &Path) -> Vec<u64> {
    std::fs::read_to_string(dir.join("runs.log"))
        .unwrap_or_default()
        .lines()
        .map(|l| l.parse().unwrap())
        .collect()
}
