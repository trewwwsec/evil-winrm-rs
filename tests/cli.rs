//! CLI automation failures must still produce one usable JSON result.
use std::{
    io::Write,
    process::{Command, Stdio},
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

fn invoke(flags: &[&str], password: &[u8]) -> std::process::Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_evil-winrm-rs"));
    command
        .args([
            "-i",
            "127.0.0.1",
            "-u",
            "fixture",
            "--password-stdin",
            "--json",
            "--command",
            "Get-Date",
        ])
        .args(flags)
        .env("NO_PROXY", "127.0.0.1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    child.stdin.take().unwrap().write_all(password).unwrap();
    child.wait_with_output().unwrap()
}
#[test]
fn stdin_eof_and_invalid_proxy_return_json_without_a_prompt_or_secret() {
    for (flags, password, message) in [
        (vec![], &b""[..], "stdin contained no password line"),
        (
            vec!["--proxy", "ftp://user:proxy-secret@example.test"],
            &b"stdin-secret\n"[..],
            "proxy",
        ),
    ] {
        let output = invoke(&flags, password);
        assert_eq!(output.status.code(), Some(1));
        let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(json["success"], false);
        assert_eq!(json["exit_code"], 1);
        assert!(json["error"].as_str().unwrap().contains(message));
        assert!(json.get("error_code").is_none());
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            !combined.contains("stdin-secret")
                && !combined.contains("proxy-secret")
                && !combined.contains("Password:")
        );
        assert!(!combined.contains('\x1b'));
    }
}
#[test]
fn automation_flags_require_one_command() {
    for flag in ["--json", "--exit-code"] {
        let output = Command::new(env!("CARGO_BIN_EXE_evil-winrm-rs"))
            .args(["-i", "127.0.0.1", flag])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&output.stderr).contains("--command"));
    }
}

#[tokio::test]
async fn reports_connection_stages_without_leaking_credentials() {
    // Keep a socket bound but not listening so the refusal can't race a port reuse.
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let port = socket.local_addr().unwrap().port();
    assert_connection_error(port, "basic", false, "TCP connection", "tcp_connect").await;
    #[cfg(feature = "credssp")]
    assert_connection_error(port, "credssp", true, "TCP connection", "tcp_connect").await;

    for (auth, tls, expected, code) in [
        ("basic", true, "TLS handshake", "tls_handshake"),
        ("basic", false, "WinRM authentication", "authentication"),
        #[cfg(feature = "credssp")]
        ("credssp", true, "TLS handshake", "tls_handshake"),
    ] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let reply = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            if tls {
                let mut header = [0; 5];
                stream.read_exact(&mut header).await.unwrap();
                let size = u16::from_be_bytes([header[3], header[4]]) as usize;
                stream.read_exact(&mut vec![0; size]).await.unwrap();
                stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                    .await
                    .unwrap();
            } else {
                let mut reader = BufReader::new(&mut stream);
                let mut body_size = 0;
                loop {
                    let mut header = String::new();
                    assert_ne!(reader.read_line(&mut header).await.unwrap(), 0);
                    if header == "\r\n" {
                        break;
                    }
                    if let Some((name, value)) = header.split_once(':')
                        && name.eq_ignore_ascii_case("content-length")
                    {
                        body_size = value.trim().parse().unwrap();
                    }
                }
                reader.read_exact(&mut vec![0; body_size]).await.unwrap();
                stream
                    .write_all(
                        b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 12\r\nConnection: close\r\n\r\nstdin-secret",
                    )
                    .await
                    .unwrap();
            }
        });
        assert_connection_error(port, auth, tls, expected, code).await;
        tokio::time::timeout(std::time::Duration::from_secs(3), reply)
            .await
            .expect("client did not contact the loopback fixture")
            .unwrap();
    }
}

async fn assert_connection_error(
    port: u16,
    auth: &'static str,
    tls: bool,
    expected: &str,
    code: &str,
) {
    let output = tokio::task::spawn_blocking(move || {
        let port = port.to_string();
        let mut flags = vec![
            "--auth",
            auth,
            "--port",
            &port,
            "--connect-timeout",
            "2",
            "--operation-timeout",
            "2",
        ];
        if tls {
            flags.push("--ssl");
        }
        invoke(&flags, b"stdin-secret\n")
    })
    .await
    .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["success"], false);
    assert_eq!(report["exit_code"], 1);
    assert_eq!(report["error_code"], code, "{report}");
    let error = report["error"].as_str().unwrap();
    assert!(error.contains(expected), "{error}");
    let scheme = if tls { "https" } else { "http" };
    assert!(
        error.contains(&format!("{scheme}://127.0.0.1:{port}")),
        "{error}"
    );
    assert!(!error.contains("stdin-secret"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("stdin-secret"));
}
