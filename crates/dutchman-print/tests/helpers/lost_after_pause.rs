//! A relay in front of a simulated Duet (DSF). It stops accepting connections once it has
//! reported a confirmed pause, as a printer does that drops off the network at that moment.
use std::{net::SocketAddr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
};

pub struct Relay {
    pub url: String,
    address: SocketAddr,
    printer: String,
    task: JoinHandle<()>,
}
impl Relay {
    /// Relays to `printer`, an `http://` address, until a pause that went through here is confirmed.
    pub async fn new(printer: &str) -> Self {
        let printer = printer.trim_start_matches("http://");
        let (printer, path) = printer.split_once('/').unwrap_or((printer, ""));
        let printer = printer.to_owned();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        Self {
            url: format!("http://{address}/{path}"),
            address,
            task: tokio::spawn(relay(listener, printer.clone(), true)),
            printer,
        }
    }
    /// Waits until the relay refuses connections, then accepts them again for good. Panics if
    /// no pause was confirmed.
    pub async fn reconnect(&mut self) {
        tokio::time::timeout(Duration::from_secs(30), &mut self.task)
            .await
            .unwrap()
            .unwrap();
        let listener = TcpListener::bind(self.address).await.unwrap();
        self.task = tokio::spawn(relay(listener, self.printer.clone(), false));
    }
}
impl Drop for Relay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn relay(listener: TcpListener, printer: String, leave: bool) {
    let mut paused = false;
    loop {
        let (mut client, _) = listener.accept().await.unwrap();
        let Some(request) = request(&mut client).await else {
            continue;
        };
        let mut upstream = TcpStream::connect(&printer).await.unwrap();
        upstream.write_all(&request).await.unwrap();
        let mut reply = Vec::new();
        upstream.read_to_end(&mut reply).await.unwrap();
        paused |= request.ends_with(b"\r\n\r\nM25");
        if leave && paused && String::from_utf8_lossy(&reply).contains("\"status\":\"paused\"") {
            // Closed before the reply goes out, so the next command cannot connect. A process
            // that another test is starting holds a copy of the listener until it runs its
            // program, so wait until the address refuses.
            let address = listener.local_addr().unwrap();
            drop(listener);
            while TcpStream::connect(address).await.is_ok() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            let _ = client.write_all(&reply).await;
            let _ = client.shutdown().await;
            return;
        }
        let _ = client.write_all(&reply).await;
        let _ = client.shutdown().await;
    }
}

/// Reads one request and asks the printer to close the connection after its reply.
async fn request(client: &mut TcpStream) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    loop {
        if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&bytes[..end]).to_ascii_lowercase();
            let length: usize = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .map_or(0, |value| value.trim().parse().unwrap());
            if bytes.len() >= end + 4 + length {
                let line = bytes.windows(2).position(|w| w == b"\r\n").unwrap() + 2;
                bytes.splice(line..line, *b"Connection: close\r\n");
                return Some(bytes);
            }
        }
        if client.read_buf(&mut bytes).await.ok()? == 0 {
            return None;
        }
    }
}
