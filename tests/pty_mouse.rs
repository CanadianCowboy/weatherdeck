//! Runs the real binary in a pseudo-terminal and drives it with SGR mouse
//! escape sequences (see `tests/pty_mouse.py` for the full scenario).

use std::process::Command;

#[test]
fn pty_mouse_session_with_real_sgr_sequences() {
    let manifest = env!("CARGO_MANIFEST_DIR");
    let bin = env!("CARGO_BIN_EXE_weather-tui");
    let script = format!("{manifest}/tests/pty_mouse.py");
    let out = Command::new("python3")
        .arg(&script)
        .env("WEATHER_TUI_BIN", bin)
        .output()
        .expect("python3 is required for the PTY mouse test");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    println!("{stdout}");
    if !out.status.success() {
        panic!("PTY mouse test failed\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}");
    }
    assert!(stdout.contains("all PTY mouse checks passed"), "{stdout}");
}
