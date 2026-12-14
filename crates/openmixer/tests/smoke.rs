use std::process::Command;

#[test]
fn smoke_flag_exits_zero_and_prints_ok() {
    let output = Command::new(env!("CARGO_BIN_EXE_openmixer"))
        .args(["--headless", "--smoke"])
        .output()
        .expect("failed to run openmixer binary");

    assert!(output.status.success(), "status: {:?}", output.status);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("smoke ok"), "stdout was: {stdout}");
}

#[test]
fn smoke_with_mock_stems_separates_live_on_deck_a() {
    let output = Command::new(env!("CARGO_BIN_EXE_openmixer"))
        .args(["--headless", "--smoke", "--mock-stems"])
        .output()
        .expect("failed to run openmixer binary");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stdout.contains("Live stems ready: full on cpu"),
        "stdout was: {stdout}"
    );
    assert!(stdout.contains("smoke ok"), "stdout was: {stdout}");
    assert!(
        stderr.contains("INFO openmixer::live_stems: live stems: ready"),
        "the tracing subscriber prints library events: {stderr}"
    );
}
