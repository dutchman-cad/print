//! Bounded, read-only diagnostic subprocesses. Never retain unbounded output.
use std::{path::Path, process::Stdio, time::Duration};
use tokio::io::AsyncReadExt as _;

pub(super) async fn run(program: &Path, args: &[&str]) -> Result<String, ()> {
    let mut command = tokio::process::Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command.spawn().map_err(|_| ())?;
    #[cfg(unix)]
    let mut group = crate::slicer::SlicerGroup::new(&child);
    let out = child.stdout.take().ok_or(())?;
    let err = child.stderr.take().ok_or(())?;
    let result = tokio::time::timeout(Duration::from_secs(3), async {
        async fn capture(reader: impl tokio::io::AsyncRead + Unpin) -> Result<Vec<u8>, ()> {
            let mut bytes = Vec::new();
            reader
                .take(65537)
                .read_to_end(&mut bytes)
                .await
                .map_err(|_| ())?;
            if bytes.len() > 65536 {
                Err(())
            } else {
                Ok(bytes)
            }
        }
        let (out, err) = tokio::join!(capture(out), capture(err));
        let (mut bytes, err) = (out?, err?);
        if bytes.len().saturating_add(err.len()) > 65536 {
            return Err(());
        }
        bytes.push(b'\n');
        bytes.extend(err);
        let status = child.wait().await.map_err(|_| ())?;
        Ok((status, bytes))
    })
    .await;
    match result {
        Ok(Ok((status, bytes))) => {
            #[cfg(unix)]
            group.release(); // wait reaped the leader; its ID may now be reused.
            if status.success() {
                String::from_utf8(bytes).map_err(|_| ())
            } else {
                Err(())
            }
        }
        _ => {
            #[cfg(unix)]
            group.kill();
            let _ = tokio::time::timeout(Duration::from_secs(1), child.kill()).await;
            Err(())
        }
    }
}
