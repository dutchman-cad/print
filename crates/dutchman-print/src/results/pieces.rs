use super::{output, parts};
use std::io::Read as _;

/// Bounded local piece metadata; no slicing or printer reads.
pub(crate) async fn read(path: std::path::PathBuf, plate: u32) -> Option<u32> {
    tokio::task::spawn_blocking(move || {
        if std::fs::metadata(&path).ok()?.len() > 128 << 20 {
            return None;
        }
        let count = if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("3mf"))
        {
            let mut zip = output::open_zip(&path).ok()?;
            let count = {
                let entry = zip.by_name(&format!("Metadata/plate_{plate}.gcode")).ok()?;
                if entry.size() <= 128 << 20 {
                    parts::counts(entry.take(128 << 20)).ok()?.parts
                } else {
                    None
                }
            };
            match count {
                Some(count) => count,
                None => {
                    drop(zip);
                    if output::sliced_plates(&path).ok()?.len() != 1 {
                        return None;
                    }
                    parts::plated(&path, &path).1?
                }
            }
        } else {
            parts::counts(std::fs::File::open(&path).ok()?.take(128 << 20))
                .ok()?
                .parts?
        };
        u32::try_from(count)
            .ok()
            .filter(|n| *n > 0 && *n <= 100_000)
    })
    .await
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;
    #[tokio::test]
    async fn counts_the_selected_plate_and_refuses_missing_or_oversized_metadata() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("plates.3mf");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        for (plate, objects) in [(1, "[{},{}]"), (2, "[{},{},{}]")] {
            zip.start_file(
                format!("Metadata/plate_{plate}.gcode"),
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            writeln!(zip, "; objects_info = {{\"objects\":{objects}}}").unwrap();
        }
        zip.finish().unwrap();
        assert_eq!(read(path.clone(), 1).await, Some(2));
        assert_eq!(read(path.clone(), 2).await, Some(3));
        assert_eq!(read(path, 3).await, None);
        let gcode = root.path().join("part.gcode");
        std::fs::write(&gcode, b"; objects_info = {\"objects\":[{},{}]}\nG28\n").unwrap();
        assert_eq!(read(gcode.clone(), 1).await, Some(2));
        std::fs::File::create(&gcode)
            .unwrap()
            .set_len((128 << 20) + 1)
            .unwrap();
        assert_eq!(read(gcode, 1).await, None);
    }
}
