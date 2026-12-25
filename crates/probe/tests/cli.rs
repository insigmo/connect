//! Runs the tool itself, once as each of the two devices, over loopback.

use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Output, Stdio},
};

use serde_json::Value;

const LOOPBACK: [&str; 2] = ["--bind", "127.0.0.1:0"];

fn tool() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_connect-probe"));
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    command
}

/// Starts the listener and returns it with its ticket.
fn listen() -> (Child, String) {
    let mut listener = tool()
        .args(["listen", "--once"])
        .args(LOOPBACK)
        .spawn()
        .unwrap();
    let mut ticket = String::new();
    let stdout = listener.stdout.as_mut().unwrap();
    BufReader::new(stdout).read_line(&mut ticket).unwrap();
    (listener, ticket.trim().to_owned())
}

/// Measures with these arguments and returns the output of both sides.
fn measure(arguments: &[&str]) -> [Output; 2] {
    let (listener, ticket) = listen();
    let dialer = tool()
        .args(["connect", &ticket])
        .args(LOOPBACK)
        .args(arguments)
        .output()
        .unwrap();
    let listener = listener.wait_with_output().unwrap();
    for output in [&dialer, &listener] {
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{errors}");
        let text = String::from_utf8_lossy(&output.stdout);
        for text in [&errors, &text] {
            assert!(!text.contains("127.0.0.1"), "an address in: {text}");
        }
    }
    [dialer, listener]
}

#[test]
fn a_call_is_reported_as_json() {
    let [dialer, listener] = measure(&["--call", "--seconds", "5", "--json"]);
    let report: Value = serde_json::from_slice(&dialer.stdout).unwrap();
    assert_eq!(report["mode"], "call");
    assert_eq!(report["path"], "direct");
    assert_eq!(report["listener_path"], "direct");
    for way in ["to_listener", "from_listener"] {
        let way = &report[way];
        // How much arrives depends on what else the machine does.
        assert!(
            way["audio_delivered_percent"].as_f64().unwrap() > 0.0,
            "{way}"
        );
        for number in ["video_frames", "video_freezes", "keyframes"] {
            assert!(way[number].is_u64(), "{number}: {way}");
        }
        assert_eq!(way["damaged_frames"], 0);
        // The clocks were compared: neither negative nor a random large number.
        let delay = way["audio_delay_ms"][0].as_f64().unwrap();
        assert!((0.0..5000.0).contains(&delay), "{way}");
    }
    let done = String::from_utf8(listener.stderr).unwrap();
    assert!(done.contains("of the sound arrived here"), "{done}");
}

#[test]
fn the_steady_stream_still_works_and_is_reported_as_text() {
    let [dialer, listener] = measure(&["--seconds", "1", "--bitrate", "1000"]);
    let text = String::from_utf8(dialer.stdout).unwrap();
    assert!(
        text.contains("to listener:") && text.contains("loss"),
        "{text}"
    );
    let done = String::from_utf8(listener.stderr).unwrap();
    assert!(done.contains("% loss on the way here"), "{done}");
}
