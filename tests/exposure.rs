//! The server binds to loopback by default and refuses a non-loopback address
//! without credentials, unless `--allow-unauthenticated` is given.

use std::sync::{Mutex, OnceLock};

use clap::Parser;
use grafeo_server::config::Config;

/// Serializes the in-process parses: `config` below removes the `GRAFEO_*`
/// environment variables while parsing, so two tests must not interleave.
fn env_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Parses args with the `GRAFEO_*` environment removed: clap reads those for
/// every flag, so a variable set in the test runner's environment would
/// otherwise change the parse (the subprocess tests strip them for the child).
#[allow(unsafe_code)] // env mutation is unsafe in edition 2024; see the SAFETY note below
fn config(args: &[&str]) -> Config {
    let _guard = env_lock().lock().unwrap();
    // clap reads GRAFEO_* env vars for every flag, so a variable set in the
    // environment running the tests would change what is parsed here. The
    // subprocess tests strip the same variables for the child process.
    let saved: Vec<(String, String)> = std::env::vars()
        .filter(|(key, _)| key.starts_with("GRAFEO_"))
        .collect();
    // SAFETY: the lock keeps the removal and the restore in one critical
    // section, so no other test reads the environment in between.
    for (key, _) in &saved {
        unsafe { std::env::remove_var(key) };
    }
    let parsed =
        Config::try_parse_from(std::iter::once("grafeo-server").chain(args.iter().copied()));
    for (key, value) in saved {
        unsafe { std::env::set_var(key, value) };
    }
    parsed.unwrap()
}

#[test]
fn the_default_host_is_loopback() {
    let c = config(&[]);
    assert_eq!(c.host, "127.0.0.1");
    assert!(c.check_exposure(false).is_ok());
}

#[test]
fn a_network_address_without_credentials_is_refused() {
    for host in ["0.0.0.0", "::", "192.168.1.5"] {
        let err = config(&["--host", host]).check_exposure(false).unwrap_err();
        assert!(err.contains("--allow-unauthenticated"), "{host}: {err}");
        assert!(err.contains("127.0.0.1"), "{host}: {err}");
    }
}

#[test]
fn credentials_or_the_flag_allow_a_network_address() {
    assert!(config(&["--host", "0.0.0.0"]).check_exposure(true).is_ok());
    assert!(
        config(&["--host", "0.0.0.0", "--allow-unauthenticated"])
            .check_exposure(false)
            .is_ok()
    );
}

#[test]
fn every_loopback_address_passes() {
    for host in ["127.0.0.1", "127.0.0.2", "::1"] {
        assert!(
            config(&["--host", host]).check_exposure(false).is_ok(),
            "{host}"
        );
    }
}

/// The binary applies the rule at start-up: it exits with an error before
/// binding anything.
#[test]
fn the_binary_refuses_to_start_exposed_without_credentials() {
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_grafeo-server"));
    for (key, _) in std::env::vars() {
        if key.starts_with("GRAFEO_") {
            cmd.env_remove(key);
        }
    }
    let out = cmd
        .args(["--host", "0.0.0.0", "--port", "0", "--log-level", "error"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("--allow-unauthenticated"), "{text}");
}

#[cfg(feature = "gwp")]
#[test]
fn gwp_sessions_are_limited_by_default() {
    assert_eq!(config(&[]).gwp_max_sessions, 1000);
    assert_eq!(config(&["--gwp-max-sessions", "0"]).gwp_max_sessions, 0);
}

#[cfg(feature = "bolt")]
#[test]
fn bolt_sessions_are_limited_by_default() {
    assert_eq!(config(&[]).bolt_max_sessions, 1000);
    assert_eq!(config(&["--bolt-max-sessions", "0"]).bolt_max_sessions, 0);
}

/// Next to HTTP, the GWP and Bolt listeners open only when asked for, so the
/// standard build serves only its HTTP port unless `--gwp` or `--bolt` is given.
#[cfg(all(feature = "http", feature = "gwp"))]
#[test]
fn gwp_opens_next_to_http_only_when_asked() {
    assert!(!config(&[]).serves_gwp());
    assert!(config(&["--gwp"]).serves_gwp());
}

#[cfg(all(feature = "http", feature = "bolt"))]
#[test]
fn bolt_opens_next_to_http_only_when_asked() {
    assert!(!config(&[]).serves_bolt());
    assert!(config(&["--bolt"]).serves_bolt());
}

/// #83: `--read-only` on a data directory without a database refuses to start
/// with a clear error and exit code 2 (it panicked with 101), and creates
/// nothing there.
#[test]
fn read_only_without_a_database_refuses_to_start_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_grafeo-server"));
    for (key, _) in std::env::vars() {
        if key.starts_with("GRAFEO_") {
            cmd.env_remove(key);
        }
    }
    let out = cmd
        .args([
            "--read-only",
            "--port",
            "0",
            "--log-level",
            "error",
            "--data-dir",
        ])
        .arg(dir.path())
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.status.code(), Some(2), "{text}");
    assert!(text.contains("without --read-only"), "{text}");
    assert!(!text.contains("panicked"), "{text}");
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        0,
        "nothing created"
    );
}

#[test]
#[allow(unsafe_code)] // see config(): the lock makes the mutation safe here
fn in_process_parse_ignores_grafeo_env_vars() {
    // SAFETY: every mutation happens under env_lock(), and config() takes the
    // same lock while it strips and restores the variables, so no parse ever
    // sees GRAFEO_HOST and no restore can interleave with the removal.
    {
        let _guard = env_lock().lock().unwrap();
        unsafe { std::env::set_var("GRAFEO_HOST", "0.0.0.0") };
    }
    let c = config(&[]);
    {
        let _guard = env_lock().lock().unwrap();
        unsafe { std::env::remove_var("GRAFEO_HOST") };
    }
    assert_eq!(c.host, "127.0.0.1");
}

/// Empty configured credentials are not credentials: `--host 0.0.0.0
/// --auth-user '' --auth-password ''` must still be refused, since a Basic
/// `:` header would authenticate against the empty pair.
#[test]
fn empty_credentials_do_not_satisfy_the_exposure_check() {
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_grafeo-server"));
    for (key, _) in std::env::vars() {
        if key.starts_with("GRAFEO_") {
            cmd.env_remove(key);
        }
    }
    let out = cmd
        .args([
            "--host",
            "0.0.0.0",
            "--port",
            "0",
            "--auth-user",
            "",
            "--auth-password",
            "",
            "--log-level",
            "error",
        ])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// `--cors-origins` is checked at startup: `*` stands alone (with other
/// origins it panicked when the CORS layer was built), and every origin must
/// be a valid header value. The error names the flag.
#[test]
fn cors_origins_are_checked_before_the_server_starts() {
    for ok in [
        &[][..],
        &["--cors-origins", "*"][..],
        &["--cors-origins", "https://a.example,http://localhost:5173"][..],
    ] {
        assert!(config(ok).check_cors_origins().is_ok(), "{ok:?}");
    }
    for bad in [
        &["--cors-origins", "https://a.example,*"][..],
        &["--cors-origins", "*,https://a.example"][..],
        &["--cors-origins", "https://a.example\u{7f}"][..],
    ] {
        let err = config(bad).check_cors_origins().unwrap_err();
        assert!(err.contains("--cors-origins"), "{bad:?}: {err}");
    }
}

/// The binary with the `GRAFEO_*` environment of the test runner removed.
fn server() -> std::process::Command {
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_grafeo-server"));
    for (key, _) in std::env::vars() {
        if key.starts_with("GRAFEO_") {
            cmd.env_remove(key);
        }
    }
    cmd
}

fn output_text(out: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// Compose forwards `GRAFEO_AUTH_TOKEN=${GRAFEO_AUTH_TOKEN:-}`: an empty value is
/// no credential, so the image refuses to start (it started healthy with a token
/// store and refused every request), names the variable, and opens no database.
#[test]
fn an_empty_token_variable_is_refused_before_any_database_opens() {
    let dir = tempfile::tempdir().unwrap();
    let out = server()
        .env("GRAFEO_AUTH_TOKEN", "")
        .env("GRAFEO_AUTH_USER", "")
        .env("GRAFEO_AUTH_PASSWORD", "")
        .args(["--host", "0.0.0.0", "--port", "0", "--data-dir"])
        .arg(dir.path())
        .output()
        .unwrap();
    let text = output_text(&out);
    assert_eq!(out.status.code(), Some(2), "{text}");
    assert!(text.contains("GRAFEO_AUTH_TOKEN"), "{text}");
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        0,
        "nothing opened"
    );
}

/// A token store is credentials: every request then needs one of its tokens.
#[cfg(feature = "auth")]
#[test]
fn a_token_store_counts_as_credentials() {
    let c = config(&["--host", "0.0.0.0", "--token-store-path", "tokens.json"]);
    assert!(c.has_credentials());
    assert!(c.check_exposure(c.has_credentials()).is_ok());
}

/// An empty variable is unset before clap checks which flags need which:
/// `GRAFEO_AUTH_PASSWORD=` alone asked for --auth-user, `GRAFEO_TLS_CERT=`
/// alone for --tls-key, and `GRAFEO_PORT=` was no number.
#[test]
fn an_empty_variable_asks_for_no_other_flag() {
    let out = server()
        .env("GRAFEO_AUTH_PASSWORD", "")
        .env("GRAFEO_TLS_CERT", "")
        .env("GRAFEO_PORT", "")
        .args(["--host", "0.0.0.0", "--log-level", "error"])
        .output()
        .unwrap();
    let text = output_text(&out);
    // Past the parse: the exposure check refuses, as without the variables.
    assert_eq!(out.status.code(), Some(2), "{text}");
    assert!(text.contains("--allow-unauthenticated"), "{text}");
}

/// A stop ends at the shutdown timeout, and a second for the databases, while
/// a query still runs: the runtime waited for the query without a limit, so
/// `docker stop` ended in a kill.
#[cfg(unix)]
#[test]
fn a_stop_does_not_wait_for_a_running_query() {
    use std::io::Write;
    use std::time::{Duration, Instant};
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut child = server()
        .args(["--port", &port.to_string(), "--shutdown-timeout", "1"])
        .args(["--query-timeout", "0", "--log-level", "error"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut stream = (0..100)
        .find_map(|_| {
            std::thread::sleep(Duration::from_millis(100));
            std::net::TcpStream::connect(("127.0.0.1", port)).ok()
        })
        .expect("the server listens");
    // Runs well past the timeout (over 29 s in a debug build)
    let body = r#"{"query":"FOR x IN range(1, 300000000) FILTER x % 7 = 99 RETURN count(x) AS c"}"#;
    write!(
        stream,
        "POST /query HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(500));

    let stopped = Instant::now();
    std::process::Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    let status = child.wait().unwrap();
    assert!(status.success(), "{status}");
    assert!(
        stopped.elapsed() < Duration::from_secs(5),
        "the stop took {:?}",
        stopped.elapsed()
    );
}

/// A log level the filter cannot read is refused with a message; the logger it
/// built dropped every line, so the server exited 2 without a word.
#[test]
fn a_bad_log_level_is_said() {
    let out = server()
        .env_remove("RUST_LOG")
        .args(["--port", "0", "--log-level", "verbose"])
        .output()
        .unwrap();
    let text = output_text(&out);
    assert_eq!(out.status.code(), Some(2), "{text}");
    assert!(text.contains("--log-level"), "{text}");
}

/// A build without TLS refuses the TLS flags, where it served plain HTTP.
#[cfg(not(feature = "tls"))]
#[test]
fn tls_flags_need_a_tls_build() {
    let out = server()
        .args([
            "--port",
            "0",
            "--tls-cert",
            "cert.pem",
            "--tls-key",
            "key.pem",
        ])
        .output()
        .unwrap();
    let text = output_text(&out);
    assert_eq!(out.status.code(), Some(2), "{text}");
    assert!(text.contains("`tls` feature"), "{text}");
}

/// A port in use is an error that names it, not a panic.
#[cfg(feature = "http")]
#[test]
fn a_port_in_use_is_said() {
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port().to_string();
    let out = server()
        .args(["--port", &port, "--log-level", "error"])
        .output()
        .unwrap();
    let text = output_text(&out);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains(&format!("port {port}")), "{text}");
    assert!(!text.contains("panicked"), "{text}");
}

#[test]
fn localhost_is_a_host() {
    let c = config(&["--host", "localhost"]);
    assert!(c.check_exposure(false).is_ok());
    assert!(c.host_ip().unwrap().is_loopback());
}
