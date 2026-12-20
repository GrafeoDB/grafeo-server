#![cfg(all(unix, feature = "http"))]
//! The server stops cleanly on SIGTERM, which `docker stop` and Kubernetes
//! send to a container's PID 1.

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[test]
fn sigterm_shuts_the_server_down_cleanly() {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_grafeo-server"));
    for (key, _) in std::env::vars() {
        if key.starts_with("GRAFEO_") {
            cmd.env_remove(key);
        }
    }
    let mut child = cmd
        .args(["--port", "0", "--log-level", "info"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let (lines_tx, lines) = mpsc::channel();
    let stdout = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if lines_tx.send(line).is_err() {
                break;
            }
        }
    });

    let deadline = Instant::now() + Duration::from_secs(30);
    let mut output = Vec::new();
    while !output
        .iter()
        .any(|line: &String| line.contains("Grafeo Server ready"))
    {
        let wait = deadline.saturating_duration_since(Instant::now());
        match lines.recv_timeout(wait) {
            Ok(line) => output.push(line),
            Err(_) => {
                child.kill().ok();
                panic!("the server did not get ready: {output:#?}");
            }
        }
    }
    // The ready line comes just before the server waits for the signal.
    std::thread::sleep(Duration::from_millis(300));
    let pid = child.id().to_string();
    assert!(
        Command::new("kill")
            .args(["-TERM", &pid])
            .status()
            .unwrap()
            .success()
    );

    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > deadline {
            child.kill().ok();
            panic!("the server ignored SIGTERM");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    reader.join().unwrap();
    output.extend(lines.try_iter());
    assert!(status.success(), "{status}: {output:#?}");
    assert!(
        output
            .iter()
            .any(|line| line.contains("Grafeo Server shut down")),
        "{output:#?}"
    );
}
