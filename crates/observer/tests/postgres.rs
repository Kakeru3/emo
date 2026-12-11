use persistence::{Commit, Message, Scope, Source, Store, digest};
use std::{
    env,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    process::{Child, Command, Stdio},
    time::{Duration, SystemTime},
};

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn get(addr: &str, path: &str) -> (u16, Vec<u8>) {
    let mut socket = TcpStream::connect(addr).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(
        socket,
        "GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut bytes = Vec::new();
    socket.read_to_end(&mut bytes).unwrap();
    let end = bytes.windows(4).position(|p| p == b"\r\n\r\n").unwrap() + 4;
    let status = std::str::from_utf8(&bytes[..end])
        .unwrap()
        .split_ascii_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (status, bytes[end..].to_vec())
}

#[test]
#[ignore = "requires a disposable PostgreSQL database"]
fn browser_routes_read_scope_evidence_and_bounded_pages() {
    let url = env::var("EMO_TEST_DATABASE_URL").unwrap();
    let agent = format!(
        "observer-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let scope = Scope {
        agent_id: &agent,
        branch_id: "view",
    };
    let mut store = Store::connect(&url).unwrap();
    store.init().unwrap();
    let writer = store.acquire(scope).unwrap();
    let input = b"{\"observation\":{\"note\":\"<script> & nested\"}}";
    let source = Source {
        world_id: "world",
        world_epoch: 2,
        world_boot_id: "boot",
        source_id: "eye",
        source_boot_id: "eye-1",
        source_seq: 1,
    };
    store.ingest(writer, "input1", source, input).unwrap();
    let state1 = b"{\"level\":{\"numbers\":[1,2,3]}}";
    let messages = [
        Message {
            id: "pending",
            payload: b"one",
        },
        Message {
            id: "unknown",
            payload: b"two",
        },
        Message {
            id: "confirmed",
            payload: b"three",
        },
    ];
    store
        .commit(
            writer,
            Commit {
                id: "first",
                expected_revision: 0,
                state: state1,
                digest: digest(state1),
                inputs: &["input1"],
                messages: &messages,
            },
        )
        .unwrap();
    store.claim(writer, "unknown").unwrap();
    store.claim(writer, "confirmed").unwrap();
    store.confirm(writer, "confirmed", b"\x00\xe3\xff").unwrap();
    let blob: Vec<u8> = (0..150_000).map(|n| (n % 251) as u8).collect();
    store
        .commit(
            writer,
            Commit {
                id: "second",
                expected_revision: 1,
                state: &blob,
                digest: digest(&blob),
                inputs: &[],
                messages: &[],
            },
        )
        .unwrap();
    let other = store
        .acquire(Scope {
            branch_id: "other",
            ..scope
        })
        .unwrap();
    store
        .commit(
            other,
            Commit {
                id: "other",
                expected_revision: 0,
                state: b"separate",
                digest: digest(b"separate"),
                inputs: &[],
                messages: &[Message {
                    id: "only-other-branch",
                    payload: b"outside",
                }],
            },
        )
        .unwrap();

    let mut server = Server(
        Command::new(env!("CARGO_BIN_EXE_emo-observer"))
            .args(["--agent", &agent, "--branch", "view", "--port", "0"])
            .env("EMO_DATABASE_URL", &url)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut address = String::new();
    BufReader::new(server.0.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    let addr = address.trim().strip_prefix("http://127.0.0.1:").unwrap();
    let addr = format!("127.0.0.1:{addr}");
    let html = |path| {
        let (status, body) = get(&addr, path);
        assert_eq!(status, 200, "{path}");
        String::from_utf8(body).unwrap()
    };
    let page = html("/");
    assert!(page.contains("revision 2"));
    assert!(page.contains("次のバイト範囲"));
    assert!(page.len() < 170_000);
    let first = html("/revision?rev=1");
    for expected in [
        "PENDING",
        "UNKNOWN",
        "CONFIRMED",
        "/data/receipt/confirmed",
        "/data/input/input1",
    ] {
        assert!(first.contains(expected));
    }
    assert!(html("/data/input/input1").contains("&lt;script&gt;"));
    assert!(html("/history").contains("/revision?rev=1"));
    assert!(html("/compare?left=1&right=2").contains("SHA-256 が異なります"));
    assert!(html("/compare?left=2&right=2").contains("SHA-256 は一致します"));
    assert_eq!(get(&addr, "/export/state/2"), (200, blob));
    assert_eq!(get(&addr, "/export/input/input1"), (200, input.to_vec()));
    assert_eq!(
        get(&addr, "/export/receipt/confirmed"),
        (200, vec![0, 227, 255])
    );
    assert_eq!(get(&addr, "/export/command/only-other-branch").0, 404);
    assert_eq!(get(&addr, "/export/receipt/unknown").0, 404);
    assert_eq!(get(&addr, "/data/state/2?offset=160000").0, 400);
    assert_eq!(get(&addr, "/revision?rev=-1").0, 400);
    assert_eq!(get(&addr, "/revision?rev=3").0, 404);
    // Generate a second page of revisions and operations after the observer started.
    let names: Vec<_> = (0..25).map(|i| format!("extra-{i:02}")).collect();
    let many: Vec<_> = names
        .iter()
        .map(|s| Message {
            id: s,
            payload: b"",
        })
        .collect();
    for rev in 3..=26 {
        store
            .commit(
                writer,
                Commit {
                    id: &format!("c{rev}"),
                    expected_revision: rev - 1,
                    state: b"new",
                    digest: digest(b"new"),
                    inputs: &[],
                    messages: if rev == 26 { &many } else { &[] },
                },
            )
            .unwrap();
    }
    assert!(html("/history").contains("/history?before=3"));
    assert!(html("/history?before=3").contains("/revision?rev=1"));
    let current = html("/");
    assert!(current.contains("revision 26"));
    assert!(current.contains("after=extra-23"));
    assert!(!current.contains("extra-24"));
    assert!(html("/revision?rev=26&after=extra-23").contains("/data/command/extra-24"));
}
