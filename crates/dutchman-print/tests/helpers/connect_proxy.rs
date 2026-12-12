use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub async fn spawn(target: Option<String>, status: u16, stall: bool) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut header = Vec::new();
        while !header.ends_with(b"\r\n\r\n") {
            header.push(socket.read_u8().await.unwrap());
            assert!(header.len() < 8192);
        }
        assert!(header.starts_with(b"CONNECT "));
        if stall {
            tokio::time::sleep(std::time::Duration::from_secs(6)).await;
            return;
        }
        socket
            .write_all(format!("HTTP/1.1 {status} Result\r\n\r\n").as_bytes())
            .await
            .unwrap();
        if let Some(target) = target {
            let mut upstream = tokio::net::TcpStream::connect(target).await.unwrap();
            let _ = tokio::io::copy_bidirectional(&mut socket, &mut upstream).await;
        }
    });
    format!("http://proxy-user:proxy-password@{address}")
}
