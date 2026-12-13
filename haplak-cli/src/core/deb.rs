//! Writing a Debian package (`.deb`), bytes in and bytes out, so `haplak package` works on
//! any OS. A `.deb` is an `ar` archive of three members: `debian-binary` (the format's
//! version), `control.tar.gz` (what the package is, and its maintainer scripts) and
//! `data.tar.gz` (its files, from `/`). Every timestamp is fixed, so the same inputs give
//! the same bytes.

use flate2::Compression;
use flate2::write::GzEncoder;
use std::io::Write;

/// The timestamp of every file and archive member: 2026-01-01T00:00:00Z.
pub const MTIME: u64 = 1_767_225_600;

/// A file in the package: its path from `/` (`usr/bin/shop`), its mode, and its bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    pub mode: u32,
    pub bytes: Vec<u8>,
}

impl Entry {
    pub fn new(path: impl Into<String>, mode: u32, bytes: impl Into<Vec<u8>>) -> Entry {
        Entry { path: path.into(), mode, bytes: bytes.into() }
    }
}

/// What `control` says about the package.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Control {
    pub package: String,
    pub version: String,
    /// The Debian architecture (`amd64`, `arm64`).
    pub arch: String,
    pub maintainer: String,
    /// The first line is the summary; any others, the long description.
    pub description: String,
    pub depends: Vec<String>,
}

impl Control {
    /// The `control` file, with `installed` KiB as its `Installed-Size`.
    pub fn text(&self, installed: u64) -> String {
        let mut lines = description_lines(&self.description);
        let mut out = format!(
            "Package: {}\nVersion: {}\nArchitecture: {}\nMaintainer: {}\nInstalled-Size: {installed}\nSection: web\nPriority: optional\n",
            self.package, self.version, self.arch, self.maintainer
        );
        if !self.depends.is_empty() {
            out.push_str(&format!("Depends: {}\n", self.depends.join(", ")));
        }
        out.push_str(&format!("Description: {}\n", lines.remove(0)));
        for l in lines {
            out.push_str(&format!(" {l}\n"));
        }
        out
    }
}

/// A description's lines as `control` holds them: the summary, then each further line, a
/// blank one as `.`.
fn description_lines(description: &str) -> Vec<String> {
    let mut lines = description.lines();
    let mut out = vec![lines.next().unwrap_or("").trim().to_string()];
    out.extend(lines.map(|l| if l.trim().is_empty() { ".".to_string() } else { l.trim_end().to_string() }));
    out
}

/// The package: `control`, the maintainer scripts (`postinst` and the like, by name), and
/// the files.
pub fn deb(control: &Control, scripts: &[(&str, String)], files: &[Entry]) -> Vec<u8> {
    let installed = files.iter().map(|f| f.bytes.len() as u64).sum::<u64>().div_ceil(1024);
    let mut control_files = vec![Entry::new("control", 0o644, control.text(installed))];
    for (name, text) in scripts {
        control_files.push(Entry::new(*name, 0o755, text.as_bytes()));
    }
    let mut out = b"!<arch>\n".to_vec();
    ar_member(&mut out, "debian-binary", b"2.0\n");
    ar_member(&mut out, "control.tar.gz", &gzip(&tar(&control_files, false)));
    ar_member(&mut out, "data.tar.gz", &gzip(&tar(files, true)));
    out
}

/// One `ar` member: a 60-byte header, then the bytes, padded to an even length.
fn ar_member(out: &mut Vec<u8>, name: &str, bytes: &[u8]) {
    let header = format!("{:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n", name, MTIME, 0, 0, "100644", bytes.len());
    debug_assert_eq!(header.len(), 60);
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(bytes);
    if bytes.len() % 2 == 1 {
        out.push(b'\n');
    }
}

/// A gzip stream, with no file name or timestamp in its header.
fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut gz = GzEncoder::new(Vec::new(), Compression::best());
    gz.write_all(bytes).expect("writing to memory");
    gz.finish().expect("writing to memory")
}

/// A tar archive (ustar) of `files`, as `./path`, owned by root. With `dirs`, each
/// directory on the way to a file comes first, as dpkg expects of `data.tar`.
fn tar(files: &[Entry], dirs: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut made: Vec<String> = Vec::new();
    if dirs {
        tar_header(&mut out, "./", 0o755, 0, b'5');
    }
    for f in files {
        if dirs {
            let parts: Vec<&str> = f.path.split('/').collect();
            for i in 1..parts.len() {
                let dir = format!("./{}/", parts[..i].join("/"));
                if !made.contains(&dir) {
                    tar_header(&mut out, &dir, 0o755, 0, b'5');
                    made.push(dir);
                }
            }
        }
        tar_header(&mut out, &format!("./{}", f.path), f.mode, f.bytes.len() as u64, b'0');
        out.extend_from_slice(&f.bytes);
        out.resize(out.len().div_ceil(512) * 512, 0);
    }
    out.resize(out.len() + 1024, 0); // two empty blocks end it
    out
}

/// A 512-byte ustar header.
fn tar_header(out: &mut Vec<u8>, path: &str, mode: u32, size: u64, kind: u8) {
    assert!(path.len() < 100, "{path}: too long for a tar header");
    let mut h = [0u8; 512];
    let mut put = |at: usize, len: usize, value: &[u8]| h[at..at + value.len().min(len)].copy_from_slice(&value[..value.len().min(len)]);
    put(0, 100, path.as_bytes());
    put(100, 8, format!("{mode:07o}\0").as_bytes());
    put(108, 8, b"0000000\0");
    put(116, 8, b"0000000\0");
    put(124, 12, format!("{size:011o}\0").as_bytes());
    put(136, 12, format!("{MTIME:011o}\0").as_bytes());
    put(148, 8, b"        ");
    put(156, 1, &[kind]);
    put(257, 8, b"ustar\x0000");
    put(265, 32, b"root");
    put(297, 32, b"root");
    let sum: u32 = h.iter().map(|&b| b as u32).sum();
    h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    out.extend_from_slice(&h);
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn sample() -> Vec<u8> {
        let control = Control {
            package: "shop".into(),
            version: "0.1.0".into(),
            arch: "amd64".into(),
            maintainer: "Shop's makers <ops@shop.example>".into(),
            description: "shop, one node of its cluster\nA Haplak app.\n\nBuilt by haplak package.".into(),
            depends: vec!["haplak-mux".into()],
        };
        let files = [Entry::new("usr/bin/shop", 0o755, b"#!/bin/sh\necho shop\n".to_vec()), Entry::new("usr/lib/systemd/system/shop.service", 0o644, b"[Unit]\n".to_vec())];
        deb(&control, &[("postinst", "#!/bin/sh\nexit 0\n".into())], &files)
    }

    #[test]
    fn an_ar_archive_of_three_members() {
        let d = sample();
        assert!(d.starts_with(b"!<arch>\ndebian-binary   1767225600  0     0     100644  4         `\n2.0\n"));
        assert!(d.windows(16).any(|w| w == b"control.tar.gz  "));
        assert!(d.windows(16).any(|w| w == b"data.tar.gz     "));
        assert_eq!(sample(), d, "the same bytes every time");
    }

    #[test]
    fn the_control_file() {
        let c = Control { package: "shop".into(), version: "1.2.3".into(), arch: "arm64".into(), maintainer: "m".into(), description: "one\ntwo\n\nthree".into(), depends: vec![] };
        assert_eq!(c.text(7), "Package: shop\nVersion: 1.2.3\nArchitecture: arm64\nMaintainer: m\nInstalled-Size: 7\nSection: web\nPriority: optional\nDescription: one\n two\n .\n three\n");
    }

    #[test]
    fn tar_headers_and_padding() {
        let t = tar(&[Entry::new("usr/bin/x", 0o755, vec![1, 2, 3])], true);
        let names: Vec<String> = t.chunks(512).filter(|b| b[257..262] == *b"ustar").map(|b| String::from_utf8_lossy(&b[..100]).trim_end_matches('\0').to_string()).collect();
        assert_eq!(names, ["./", "./usr/", "./usr/bin/", "./usr/bin/x"]);
        assert_eq!(t.len() % 512, 0);
        assert_eq!(t.len(), 512 * 4 + 512 + 1024, "four headers, the file's block, two empty blocks");
    }

    /// dpkg-deb agrees, where it's installed.
    #[test]
    fn dpkg_deb_reads_it() {
        if std::process::Command::new("dpkg-deb").arg("--version").output().is_err() {
            eprintln!("skipped: no dpkg-deb");
            return;
        }
        let path = std::env::temp_dir().join(format!("haplak-deb-{}.deb", std::process::id()));
        std::fs::write(&path, sample()).unwrap();
        let run = |arg: &str| {
            let o = std::process::Command::new("dpkg-deb").arg(arg).arg(&path).output().unwrap();
            assert!(o.status.success(), "dpkg-deb {arg}: {}", String::from_utf8_lossy(&o.stderr));
            String::from_utf8_lossy(&o.stdout).into_owned()
        };
        let info = run("--info");
        assert!(info.contains("Package: shop") && info.contains("Depends: haplak-mux") && info.contains("postinst"), "{info}");
        let contents = run("--contents");
        assert!(contents.contains("-rwxr-xr-x root/root") && contents.contains("./usr/bin/shop"), "{contents}");
        assert!(contents.contains("./usr/lib/systemd/system/shop.service"), "{contents}");
        let _ = std::fs::remove_file(&path);
    }
}
