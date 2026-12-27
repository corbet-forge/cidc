//! `render/fetch.sh` and `render/git-auth.sh` run by bash against a local server, under `set -eu` as every step runs it.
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
    get_of("", url)
}

/// [`get`] in a job of the forge `forge`.
fn get_of(forge: &str, url: &str) -> (Output, String) {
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
        .env("GITHUB_SERVER_URL", forge)
        .env_remove("CCID_FORGE_HOSTS")
        .env("XDG_CACHE_HOME", directory.path())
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

/// One server that records the head of each request it answers.
fn recording(host: &str, answer: String) -> (String, std::sync::mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "http://{host}:{}/file",
        listener.local_addr().unwrap().port()
    );
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut head = String::new();
        for line in BufReader::new(stream.try_clone().unwrap()).lines() {
            let line = line.unwrap();
            if line.is_empty() {
                break;
            }
            head.push_str(&line);
            head.push('\n');
        }
        send.send(head).unwrap();
        stream.write_all(answer.as_bytes()).unwrap();
    });
    (url, receive)
}

#[test]
fn a_token_is_sent_to_its_host_and_not_on_to_another() {
    let (other, elsewhere) = recording("localhost", WHOLE.to_owned());
    let (first, here) = recording(
        "127.0.0.1",
        format!("HTTP/1.1 302 Found\r\nLocation: {other}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
    );
    let directory = tempfile::tempdir().unwrap();
    let script = format!(
        "set -eu\n{}\nccid_token_get hidden \"$1\" \"$2\" --noproxy '*'\n",
        include_str!("fetch.sh")
    );
    let result = Command::new("bash")
        .args(["-c", &script, "step"])
        .arg(directory.path().join("file"))
        .arg(&first)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(here.recv().unwrap().contains("Authorization: token hidden"));
    assert!(!elsewhere.recv().unwrap().contains("Authorization"));
}

#[test]
fn git_gets_the_header_in_its_environment_after_what_is_there() {
    let script = format!(
        "set -eu\n{}\nccid_authorized hidden git config --get-all http.extraHeader\nenv | grep -c hidden || true\n",
        include_str!("git-auth.sh")
    );
    let result = Command::new("bash")
        .args(["-c", &script])
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "http.extraHeader")
        .env("GIT_CONFIG_VALUE_0", "X-Runner: kept")
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "X-Runner: kept\nAuthorization: token hidden\n0\n"
    );
}

/// The arguments of `line` that name a token and go to a program: every process of the machine can read those.
pub(super) fn token_in_arguments(line: &str) -> bool {
    if line.trim_start().starts_with('#') {
        return false;
    }
    // What stands in single quotes is not expanded by this shell.
    let expanded: String = line.split('\'').step_by(2).collect::<Vec<_>>().join("''");
    if expanded.contains("extraHeader=Authorization") || expanded.contains("-H \"Authorization") {
        return true;
    }
    expanded
        .split(['|', ';', '&', '(', ')', '{', '`'])
        .any(|command| {
            let mut words = command.split_whitespace().skip_while(|word| {
                matches!(*word, "if" | "then" | "do" | "else" | "!" | "exec") || word.contains('=')
            });
            let program = words.next().unwrap_or_default();
            // The shell functions of the second line hand their arguments to curl or git.
            matches!(
                program,
                "curl" | "git" | "env" | "gitauth" | "send_once" | "ccid_get"
            ) && words.any(|word| word.contains('$') && word.contains("TOKEN"))
        })
}

#[test]
fn no_rendered_text_gives_a_token_to_a_program_as_an_argument() {
    assert!(token_in_arguments(
        "fetch() { git -c \"http.extraHeader=Authorization: token $CCID_FORGE_TOKEN\" fetch; }"
    ));
    assert!(token_in_arguments("x=$(curl -u \"u:$SYNC_TOKEN\" x)"));
    assert!(!token_in_arguments(
        "printf '%s' \"$SYNC_TOKEN\" | curl -H @- x"
    ));
    let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut read = 0;
    for directory in [
        "src/render",
        "src/render/pipeline",
        "../../tests/it/fixtures/pipeline",
    ] {
        for entry in std::fs::read_dir(here.join(directory)).unwrap() {
            let path = entry.unwrap().path();
            let text = match path.extension().and_then(|extension| extension.to_str()) {
                Some("sh" | "yml") => std::fs::read_to_string(&path).unwrap(),
                _ => continue,
            };
            read += 1;
            for line in text.lines() {
                assert!(!token_in_arguments(line), "{}: {line}", path.display());
                assert!(
                    !line.trim_start().starts_with("set -x"),
                    "{}",
                    path.display()
                );
            }
        }
    }
    assert!(read >= 12, "{read}");
}

#[test]
fn a_server_that_is_not_there_is_waited_for_unless_there_is_something_else() {
    let port = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let url = format!("http://127.0.0.1:{port}/file");
    // With something else to go on it is given up after the usual attempts.
    let directory = tempfile::tempdir().unwrap();
    let script = format!(
        "set -eu\n{}\nccid_fallback=1\nccid_get \"$1\" \"$2\" --noproxy '*'\n",
        include_str!("fetch.sh")
    );
    let result = Command::new("bash")
        .args(["-c", &script, "step"])
        .arg(directory.path().join("file"))
        .arg(&url)
        .env("CCID_RETRY_PAUSE", "0")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success(), "{said}");
    assert!(said.contains("after 5 attempt(s): HTTP 000"), "{said}");
    let server = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let listener = TcpListener::bind(("127.0.0.1", port)).unwrap();
        // The forge's health may be asked too: every request is answered, until the file was.
        loop {
            let (mut stream, _) = listener.accept().unwrap();
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
            let asked = lines.next().unwrap().unwrap();
            for line in lines {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            stream.write_all(WHOLE.as_bytes()).unwrap();
            if asked.contains("/file") {
                break;
            }
        }
    });
    let (result, body) = get_of(&url, &url);
    let said = String::from_utf8_lossy(&result.stderr);
    assert!(result.status.success(), "{said}");
    assert!(said.contains("waiting"), "{said}");
    assert_eq!(body, "0123456789");
    server.join().unwrap();
}

#[test]
fn a_silenced_request_still_says_that_it_waits() {
    let directory = tempfile::tempdir().unwrap();
    let script = format!(
        "set -eu\n{}\nsleep() {{ exit 3; }}\nGITHUB_SERVER_URL=http://127.0.0.1:1\nccid_get \"$1\" http://127.0.0.1:1/file --noproxy '*' 2>/dev/null\n",
        include_str!("fetch.sh")
    );
    let result = Command::new("bash")
        .args(["-c", &script, "step"])
        .arg(directory.path().join("file"))
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&result.stderr);
    assert!(said.contains("waiting"), "{said}");
}

#[test]
fn an_edge_that_says_the_forge_is_away_is_waited_out_and_a_forge_that_answers_is_not() {
    // Six rounds of a 502 for the file and for the forge's health: more than the bounded attempts, then the file.
    let mut answers = vec![BUSY_EDGE; 12];
    answers.push(WHOLE);
    let (url, _) = server(answers.leak());
    let (result, body) = get_of(&url, &url);
    let said = String::from_utf8_lossy(&result.stderr);
    assert!(result.status.success(), "{said}");
    assert!(said.contains("HTTP 502"), "{said}");
    assert_eq!(body, "0123456789");
    // The forge answers for itself: the 502 is this request's own and the attempts are counted.
    let (url, served) = server([BUSY_EDGE, HEALTH].repeat(5).leak());
    let (result, _) = get_of(&url, &url);
    let said = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success(), "{said}");
    assert!(said.contains("after 5 attempt(s): HTTP 502"), "{said}");
    assert_eq!(served.load(std::sync::atomic::Ordering::SeqCst), 10);
}

#[test]
fn a_server_that_is_not_our_forge_has_the_bounded_attempts() {
    let (result, _) = get_of("https://forge.invalid", "http://127.0.0.1:1/file");
    let said = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success(), "{said}");
    assert!(
        said.contains("127.0.0.1:1/file failed after 5 attempt(s)"),
        "{said}"
    );
}

const BUSY_EDGE: &str =
    "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
const HEALTH: &str =
    "HTTP/1.1 200 OK\r\nContent-Length: 17\r\nConnection: close\r\n\r\n{\"status\":\"pass\"}";

/// A broken file is continued where the server can; a server which answers the whole file to a range is asked anew.
#[test]
fn a_broken_file_is_continued_or_read_anew() {
    const REST: &str = "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 4-9/10\r\nContent-Length: 6\r\nConnection: close\r\n\r\n456789";
    const BEGUN: &str = "HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\n0123";
    let cases: [(&'static [&'static str], usize); 2] =
        [(&[BEGUN, REST], 2), (&[BEGUN, WHOLE, WHOLE], 3)];
    for (answers, asked) in cases {
        let (url, served) = server(answers);
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("file");
        let script = format!(
            "set -eu\n{}\nccid_get \"$1\" \"$2\" --continue-at - --noproxy '*'\n",
            include_str!("fetch.sh")
        );
        let result = Command::new("bash")
            .args(["-c", &script, "step"])
            .arg(&output)
            .arg(&url)
            .env("CCID_RETRY_PAUSE", "0")
            .env("GITHUB_SERVER_URL", "")
            .env_remove("CCID_FORGE_HOSTS")
            .env("XDG_CACHE_HOME", directory.path())
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(std::fs::read_to_string(&output).unwrap(), "0123456789");
        assert_eq!(served.load(std::sync::atomic::Ordering::SeqCst), asked);
    }
}
