use std::{
    net::{Ipv4Addr, SocketAddrV4},
    num::NonZeroU16,
    time::Duration,
};

use eyre::{Result, WrapErr, ensure, eyre};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

pub const PROTOCOL: i32 = 777;

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Version {
    pub name: String,
    pub protocol: i32,
}

#[derive(Deserialize)]
struct Status {
    version: Version,
}

fn parse_varint(bytes: &[u8]) -> Result<(usize, usize)> {
    let mut result = 0;
    for (i, &b) in bytes.iter().take(5).enumerate() {
        ensure!(i != 4 || b <= 7, "invalid positive VarInt");
        result |= usize::from(b & 127) << (i * 7);
        if b & 128 == 0 {
            return Ok((result, i + 1));
        }
    }
    Err(eyre!("truncated or invalid VarInt"))
}

fn decode_status(body: &[u8]) -> Result<Version> {
    let (id, offset) = parse_varint(body)?;
    ensure!(id == 0, "unexpected status packet ID {id}");
    let (length, prefix) = parse_varint(&body[offset..])?;
    let json = &body[offset + prefix..];
    ensure!(json.len() == length, "status JSON length mismatch");
    let status: Status = serde_json::from_slice(json)?;
    ensure!(
        status.version.protocol == PROTOCOL,
        "expected protocol {PROTOCOL}, observed {}",
        status.version.protocol
    );
    Ok(status.version)
}

pub async fn read(port: NonZeroU16) -> Result<Version> {
    timeout(Duration::from_secs(5), async {
        let mut stream =
            TcpStream::connect(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port.get())).await?;
        // Framed handshake for 777, host length 9, port (network byte order), status intention;
        // followed by the framed status request with ID zero.
        let mut request = b"\x10\x00\x89\x06\x09127.0.0.1".to_vec();
        request.extend(port.get().to_be_bytes());
        request.extend([1, 1, 0]);
        stream.write_all(&request).await?;
        let mut prefix = Vec::with_capacity(5);
        loop {
            let byte = stream.read_u8().await?;
            prefix.push(byte);
            if byte < 128 {
                break;
            }
            ensure!(prefix.len() < 5, "invalid status packet length");
        }
        let (length, _) = parse_varint(&prefix)?;
        ensure!(length <= 1 << 20, "oversized status response");
        let mut body = vec![0; length];
        stream.read_exact(&mut body).await?;
        decode_status(&body)
    })
    .await
    .wrap_err("5-second status deadline exceeded")?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn require_complete_protocol_777_status() {
        let json = br#"{"version":{"protocol":777,"name":"26.3"}}"#;
        let mut data = vec![0, json.len() as u8];
        data.extend(json);
        assert_eq!(decode_status(&data).unwrap().protocol, 777);
        let at = data.windows(3).position(|s| s == b"777").unwrap();
        data[at] = b'1';
        assert!(decode_status(&data).is_err());
        data.push(0);
        assert!(decode_status(&data).is_err());
        assert!(parse_varint(&[128; 5]).is_err());
        assert!(parse_varint(&[255, 255, 255, 255, 8]).is_err());
        assert!(parse_varint(&[128]).is_err());
    }
}
