#![cfg(unix)]
use super::*;
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    sync::mpsc,
};

/// A local server that answers request n with `answers[n]` (raw bytes) and closes, and reports the `Range` of each.
fn server(answers: Vec<Vec<u8>>) -> (String, mpsc::Receiver<Option<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/file", listener.local_addr().unwrap());
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        for answer in answers {
            let (mut stream, _) = listener.accept().unwrap();
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
            let mut range = None;
            for line in &mut lines {
                let line = line.unwrap();
                if line.is_empty() {
                    break;
                }
                if let Some(value) = line.strip_prefix("Range: ") {
                    range = Some(value.to_owned());
                }
            }
            send.send(range).unwrap();
            stream.write_all(&answer).unwrap();
        }
    });
    (url, receive)
}

fn answer(status: &str, announced: usize, body: &str) -> Vec<u8> {
    format!("HTTP/1.1 {status}\r\nContent-Length: {announced}\r\nConnection: close\r\n\r\n{body}")
        .into_bytes()
}

fn read(url: &str, output: &Path, resume: bool) -> Result<(), String> {
    let environment: Environment = [
        ("PATH", std::env::var_os("PATH").unwrap()),
        ("CCID_RETRY_PAUSE", "0".into()),
    ]
    .into_iter()
    .map(|(name, value)| (name.into(), value))
    .collect();
    fetch(&Get {
        url,
        output,
        resume,
        args: &["--noproxy", "*"],
        environment: Some(&environment),
        wait: false,
    })
}

#[test]
fn a_server_that_is_not_there_is_waited_for_when_the_job_needs_it() {
    let port = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let url = format!("http://127.0.0.1:{port}/file");
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("file");
    // Asked once it is given up as before.
    let error = read(&url, &output, false).unwrap_err();
    assert!(error.ends_with("curl exit 7"), "{error}");
    let server = std::thread::spawn(move || {
        // Longer than all the attempts of a caller that does not wait.
        std::thread::sleep(Duration::from_millis(1500));
        let listener = TcpListener::bind(("127.0.0.1", port)).unwrap();
        // The forge's version may be asked too: every request is answered, until the file was.
        loop {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 0 && !line.ends_with("\r\n\r\n") {}
            stream.write_all(&answer("200 OK", 2, "ok")).unwrap();
            if line.contains("/file") {
                break;
            }
        }
    });
    let environment: Environment = [("PATH", std::env::var_os("PATH").unwrap())]
        .into_iter()
        .map(|(name, value)| (name.into(), value))
        .collect();
    let mut environment = environment;
    environment.insert("CCID_RETRY_PAUSE".into(), "0".into());
    // Not our forge: even a caller that waits gives up after the attempts.
    let error = fetch(&Get {
        url: "http://127.0.0.1:1/file",
        output: &output,
        resume: false,
        args: &["--noproxy", "*"],
        environment: Some(&environment),
        wait: true,
    })
    .unwrap_err();
    assert!(error.contains("after 5 attempt(s)"), "{error}");
    environment.insert("GITHUB_SERVER_URL".into(), url.as_str().into());
    fetch(&Get {
        url: &url,
        output: &output,
        resume: false,
        args: &["--noproxy", "*"],
        environment: Some(&environment),
        wait: true,
    })
    .unwrap();
    assert_eq!(fs::read_to_string(&output).unwrap(), "ok");
    server.join().unwrap();
}

#[test]
fn a_transfer_that_breaks_off_is_tried_again_from_the_start() {
    let (url, ranges) = server(vec![
        answer("200 OK", 10, "abcd"),
        answer("200 OK", 10, "0123456789"),
    ]);
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("file");
    read(&url, &output, false).unwrap();
    assert_eq!(fs::read_to_string(&output).unwrap(), "0123456789");
    assert_eq!(ranges.try_iter().collect::<Vec<_>>(), [None, None]);
}

#[test]
fn a_checked_download_continues_where_it_broke_off() {
    let (url, ranges) = server(vec![
        answer("200 OK", 10, "0123"),
        b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 4-9/10\r\nContent-Length: 6\r\nConnection: close\r\n\r\n456789".to_vec(),
    ]);
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("file");
    read(&url, &output, true).unwrap();
    assert_eq!(fs::read_to_string(&output).unwrap(), "0123456789");
    assert_eq!(
        ranges.try_iter().collect::<Vec<_>>(),
        [None, Some("bytes=4-".into())]
    );
}

#[test]
fn a_server_that_will_not_continue_gets_a_fresh_request() {
    let (url, ranges) = server(vec![
        answer("200 OK", 10, "0123456789"),
        answer("200 OK", 10, "0123456789"),
    ]);
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("file");
    fs::write(&output, "0123").unwrap();
    read(&url, &output, true).unwrap();
    assert_eq!(fs::read_to_string(&output).unwrap(), "0123456789");
    assert_eq!(
        ranges.try_iter().collect::<Vec<_>>(),
        [Some("bytes=4-".into()), None]
    );
}

#[test]
fn a_refusal_is_not_repeated_and_names_no_credential() {
    let (url, ranges) = server(vec![answer("404 Not Found", 0, "")]);
    let secret = url.replace("http://", "http://user:hidden@") + "?token=hidden";
    let directory = tempfile::tempdir().unwrap();
    let error = read(&secret, &directory.path().join("file"), false).unwrap_err();
    assert_eq!(
        error,
        format!("download of {url} failed after 1 attempt(s): HTTP 404, curl exit 22")
    );
    assert_eq!(ranges.try_iter().count(), 1);
}

#[test]
fn a_busy_server_is_asked_again_until_the_attempts_end() {
    let (url, ranges) = server(
        vec![answer("503 Service Unavailable", 0, ""); 2]
            .into_iter()
            .chain(vec![answer("429 Too Many Requests", 0, ""); 3])
            .collect(),
    );
    let directory = tempfile::tempdir().unwrap();
    let error = read(&url, &directory.path().join("file"), false).unwrap_err();
    assert!(
        error.ends_with("after 5 attempt(s): HTTP 429, curl exit 22"),
        "{error}"
    );
    assert_eq!(ranges.try_iter().count(), 5);
}

/// One server that answers every request with `answer` and reports the `Authorization` header it got.
fn headers(host: &str, answer: Vec<u8>) -> (String, mpsc::Receiver<Option<String>>) {
    let listener = TcpListener::bind((host, 0)).unwrap();
    let url = format!(
        "http://{host}:{}/file",
        listener.local_addr().unwrap().port()
    );
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut authorization = None;
        for line in BufReader::new(stream.try_clone().unwrap()).lines() {
            let line = line.unwrap();
            if line.is_empty() {
                break;
            }
            if let Some(value) = line.strip_prefix("Authorization: ") {
                authorization = Some(value.to_owned());
            }
        }
        send.send(authorization).unwrap();
        stream.write_all(&answer).unwrap();
    });
    (url, receive)
}

#[test]
fn a_credential_of_the_configuration_stays_with_the_host_it_was_given_for() {
    let (elsewhere, second) = headers("127.0.0.1", answer("200 OK", 4, "file"));
    let redirect = format!(
        "HTTP/1.1 302 Found\r\nLocation: {elsewhere}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    let (url, first) = headers("localhost", redirect.into_bytes());
    let folder = tempfile::tempdir().unwrap();
    let output = folder.path().join("file");
    let environment: Environment = [("PATH".into(), std::env::var_os("PATH").unwrap())]
        .into_iter()
        .collect();
    fetch_with_config(
        &Get {
            url: &url,
            output: &output,
            resume: false,
            args: &["--noproxy", "*"],
            environment: Some(&environment),
            wait: false,
        },
        "header = \"Authorization: token abc\"\n",
    )
    .unwrap();
    assert_eq!(first.recv().unwrap().as_deref(), Some("token abc"));
    assert_eq!(second.recv().unwrap(), None);
    assert_eq!(fs::read_to_string(output).unwrap(), "file");
}
