use std::{io::Write, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    process::Command,
    time::timeout,
};

#[tokio::test]
async fn reject_forged_version_name_before_login() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let status_reply = async {
        let (mut connection, _) = listener.accept().await.unwrap();
        let mut handshake = [0; 19];
        connection.read_exact(&mut handshake).await.unwrap();
        let status = br#"{"version":{"protocol":777,"name":"26.3 fixture"}}"#;
        connection
            .write_all(&[(status.len() + 2) as u8, 0, status.len() as u8])
            .await
            .unwrap();
        connection.write_all(status).await.unwrap();
    };
    let report = serde_json::json!({
        "version": {"name": "forged", "protocol": 777},
        "port": port, "account":"EmoWalk",
        "walk": {"before":{"x":0,"y":4,"z":0}, "after":{"x":0,"y":4,"z":1}},
        "reconnect": {"x":0,"y":4,"z":1}
    });
    let path = std::env::temp_dir().join(format!(
        "emo-probe-verify-{}-{port}.json",
        std::process::id()
    ));
    std::fs::File::create_new(&path)
        .unwrap()
        .write_all(&serde_json::to_vec(&report).unwrap())
        .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_emo-minecraft-probe"));
    command
        .args(["verify", &port.to_string(), "EmoWalk"])
        .arg(&path)
        .kill_on_drop(true);
    let run = timeout(Duration::from_secs(8), async {
        tokio::join!(status_reply, command.output())
    })
    .await;
    std::fs::remove_file(path).unwrap();
    let (_, output) = run.expect("status and verify must finish within eight seconds");
    let output = output.unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(
        error.contains("server version differs from the report"),
        "{error}"
    );
    assert!(error.contains("26.3 fixture") && error.contains("forged"));
}
