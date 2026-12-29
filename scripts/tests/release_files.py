"""Stand-ins for the release files that other scripts build."""

import hashlib
from pathlib import Path


def add_installers(packaging, root: Path, version: str) -> None:
    """Stand-ins that begin and end like the real installers."""
    image = b"\x7fELF\2\1\1\0AI\x02 synthetic"
    data = {"Windows program": b"MZ synthetic", "disk image": b"synthetic" + b"koly".ljust(512, b"\0"),
            "Debian package": b"!<arch>\ndebian-binary   synthetic", "AppImage": image,
            "AppImage update file": b"zsync: 0.6.2\nSHA-1: " + hashlib.sha1(image).hexdigest().encode()
                                    + b"\n\nblocks"}
    for name, kind in packaging.installers(version).items():
        path = root / "dist" / name
        path.write_bytes(data[kind])
        path.with_name(name + ".sha256").write_bytes(packaging.checksum_line(path))
