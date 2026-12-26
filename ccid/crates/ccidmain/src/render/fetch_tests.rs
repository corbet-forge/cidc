//! `render/fetch.sh` run by bash against a local server, under `set -eu` as every step runs it.
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    process::{Command, Output},
};

/// Request n gets `answers[n]`, then the connection closes. Returns the address and the number served.
fn server(
    answers: &'static [&'static str],
) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/file", listener.local_addr().unwrap());
    let served = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = served.clone();
    std::thread::spawn(move || {
        for answer in answers {
            let (mut stream, _) = listener.accept().unwrap();
            for line in BufReader::new(stream.try_clone().unwrap()).lines() {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            stream.write_all(answer.as_bytes()).unwrap();
        }
    });
    (url, served)
}

fn get(url: &str) -> (Output, String) {
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("file");
    let script = format!(
        "set -eu\n{}\nccid_get \"$1\" \"$2\" -H 'Authorization: token hidden' --noproxy '*'\n",
        include_str!("fetch.sh")
    );
    let result = Command::new("bash")
        .args(["-c", &script, "step"])
        .arg(&output)
        .arg(url)
        .env("CCID_RETRY_PAUSE", "0")
        .output()
        .unwrap();
    (result, std::fs::read_to_string(&output).unwrap_or_default())
}

const BROKEN: &str = "HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\nhalf";
const BUSY: &str =
    "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
const ABSENT: &str = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
const WHOLE: &str = "HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\n0123456789";

#[test]
fn a_broken_transfer_and_a_busy_server_are_tried_again() {
    let (url, served) = server(&[BROKEN, BUSY, WHOLE]);
    let (result, body) = get(&url);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(body, "0123456789");
    assert_eq!(served.load(std::sync::atomic::Ordering::SeqCst), 3);
}

#[test]
fn a_refusal_ends_in_one_line_without_a_credential() {
    let (url, served) = server(&[ABSENT, WHOLE]);
    let secret = url.replace("http://", "http://user:hidden@") + "?token=hidden";
    let (result, _) = get(&secret);
    let said = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success());
    assert_eq!(
        said.lines().last().unwrap(),
        format!("download of {url} failed after 1 attempt(s): HTTP 404")
    );
    assert!(!said.contains("hidden"), "{said}");
    assert_eq!(served.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[test]
fn the_attempts_end() {
    let (url, served) = server(&[BUSY, BUSY, BUSY, BUSY, BUSY, WHOLE]);
    let (result, _) = get(&url);
    assert!(!result.status.success());
    assert_eq!(served.load(std::sync::atomic::Ordering::SeqCst), 5);
}
