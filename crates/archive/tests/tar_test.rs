mod utils;

use starbase_archive::Archiver;
use starbase_archive::codecs::*;
use starbase_archive::tar::*;
use starbase_sandbox::{create_empty_sandbox, create_sandbox};
use starbase_utils::fs;
use std::fs::File;
use std::path::{Path, PathBuf};

// This can be used to create a tar file with a single
// entry that could be malicious (e.g. with entry "../leak.txt"
// that on unsecure extraction, could cause relative directory
// path traversal outside the destination for extraction)
fn create_malicious_tar_common<W: std::io::Write>(
    archive_writer: W,
    entry_path: &Path,
    entry_content: &[u8],
) {
    let mut builder = binstall_tar::Builder::new(archive_writer);
    let mut header = binstall_tar::Header::new_gnu();

    // Setting entry path manually (instead of using Header::set_path() as
    // that method doesn't allow setting malicious paths e.g.
    // ../../leak.txt that can help in testing zip slip attacks)
    header.set_size(entry_content.len() as u64);

    let entry_path_bytes = entry_path.to_str().unwrap().as_bytes();
    let header_bytes = header.as_mut_bytes();

    const GNU_TAR_NAME_LIMIT: usize = 100;
    let len = entry_path_bytes.len().min(GNU_TAR_NAME_LIMIT);
    header_bytes[..len].copy_from_slice(&entry_path_bytes[..len]);
    header.set_cksum();

    // Add content against the entry
    builder.append(&header, entry_content).unwrap();
    builder.finish().unwrap();
}

mod tar {
    use super::*;

    generate_tests!(
        "out.tar",
        |file| Ok(TarPacker::new(fs::create_file(file)?)),
        |dir, file| Ok(TarUnpacker::new(dir, fs::open_file(file)?))
    );

    fn create_malicious_tar_plain(archive_path: &Path, entry_path: &Path, entry_content: &[u8]) {
        let file = File::create(archive_path).unwrap();
        create_malicious_tar_common(file, entry_path, entry_content);
    }

    generate_relative_path_traversal_tests!("malicious.tar", create_malicious_tar_plain);
}

mod tar_gz {
    use super::*;

    generate_tests!(
        "out.tar.gz",
        |file| Ok(TarPacker::new(Gz::new(fs::create_file(file)?))),
        |dir, file| Ok(TarUnpacker::new(dir, Gz::new(fs::open_file(file)?)))
    );

    fn create_malicious_tar_gz(archive_path: &Path, entry_path: &Path, entry_content: &[u8]) {
        let file = File::create(archive_path).unwrap();
        let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
        create_malicious_tar_common(encoder, entry_path, entry_content);
    }

    generate_relative_path_traversal_tests!("malicious.tar.gz", create_malicious_tar_gz);
}

mod tar_xz {
    use super::*;

    generate_tests!(
        "out.tar.xz",
        |file| Ok(TarPacker::new(Xz::new(fs::create_file(file)?))),
        |dir, file| Ok(TarUnpacker::new(dir, Xz::new(fs::open_file(file)?)))
    );

    fn create_malicious_tar_xz(archive_path: &Path, entry_path: &Path, entry_content: &[u8]) {
        let file = File::create(archive_path).unwrap();

        // 6 suggested as a good default by the XzEncoderd doc
        const COMPRESSION_LEVEL: u32 = 6;
        let encoder = liblzma::write::XzEncoder::new(file, COMPRESSION_LEVEL);

        create_malicious_tar_common(encoder, entry_path, entry_content);
    }

    generate_relative_path_traversal_tests!("malicious.tar.xz", create_malicious_tar_xz);
}

mod tar_zstd {
    use super::*;

    generate_tests!(
        "out.tar.zst",
        |file| Ok(TarPacker::new(Zstd::new(fs::create_file(file)?))),
        |dir, file| Ok(TarUnpacker::new(dir, Zstd::new(fs::open_file(file)?)))
    );

    fn create_malicious_tar_zstd(archive_path: &Path, entry_path: &Path, entry_content: &[u8]) {
        let file = File::create(archive_path).unwrap();

        const ZSTD_DEFAULT_COMPRESSION_LEVEL: i32 = 3;
        let encoder = zstd::stream::Encoder::new(file, ZSTD_DEFAULT_COMPRESSION_LEVEL)
            .unwrap()
            .auto_finish();

        create_malicious_tar_common(encoder, entry_path, entry_content);
    }

    generate_relative_path_traversal_tests!("malicious.tar.zst", create_malicious_tar_zstd);
}

mod tar_bz2 {
    use super::*;

    generate_tests!(
        "out.tar.bz2",
        |file| Ok(TarPacker::new(Bz2::new(fs::create_file(file)?))),
        |dir, file| Ok(TarUnpacker::new(dir, Bz2::new(fs::open_file(file)?)))
    );

    fn create_malicious_tar_bz2(archive_path: &Path, entry_path: &Path, entry_content: &[u8]) {
        let file = File::create(archive_path).unwrap();
        let encoder = bzip2::write::BzEncoder::new(file, bzip2::Compression::default());

        create_malicious_tar_common(encoder, entry_path, entry_content);
    }

    generate_relative_path_traversal_tests!("malicious.tar.bz2", create_malicious_tar_bz2);
}

mod tar_z {
    use super::*;

    generate_tests!(
        "out.tar.Z",
        |file| Ok(TarPacker::new(Z::new(fs::create_file(file)?))),
        |dir, file| Ok(TarUnpacker::new(dir, Z::new(fs::open_file(file)?)))
    );

    fn create_malicious_tar_z(archive_path: &Path, entry_path: &Path, entry_content: &[u8]) {
        let file = File::create(archive_path).unwrap();

        // The encoder writes the final code and buffered bytes on drop
        create_malicious_tar_common(Z::new(file), entry_path, entry_content);
    }

    generate_relative_path_traversal_tests!("malicious.tar.Z", create_malicious_tar_z);

    #[test]
    fn unpacks_archive_created_by_system_compress() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/__fixtures__/compress/contents.tar.Z");
        let sandbox = create_empty_sandbox();
        let output = sandbox.path().join("out");

        let archiver = Archiver::new(&output, &fixture);
        let (ext, _) = archiver.unpack_from_ext().unwrap();

        assert_eq!(ext, "tar.Z");
        assert!(output.join("file.txt").exists());
        assert!(output.join("folder/nested.txt").exists());
        assert!(output.join("folder/nested/other.txt").exists());

        // Compare against a literal: the fixture tarball holds the
        // original LF content, while git checks `file.txt` out with
        // CRLF line endings on Windows
        assert_eq!(std::fs::read(output.join("file.txt")).unwrap(), b"file\n");
    }

    #[test]
    fn unpacks_via_aliased_extensions() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/__fixtures__/compress/contents.tar.Z");

        for alias in ["tar.z", "taZ", "tZ"] {
            let sandbox = create_empty_sandbox();
            let archive = sandbox.path().join(format!("bundle.{alias}"));
            let output = sandbox.path().join("out");

            std::fs::copy(&fixture, &archive).unwrap();

            let archiver = Archiver::new(&output, &archive);
            let (ext, _) = archiver.unpack_from_ext().unwrap();

            assert_eq!(ext, alias);
            assert!(
                output.join("file.txt").exists(),
                "expected file.txt when unpacking .{alias}"
            );
        }
    }
}

#[cfg(unix)]
mod tar_permissions {
    use super::*;
    use binstall_tar::{Builder, EntryType, Header};
    use std::os::unix::fs::PermissionsExt;

    fn append_entry(builder: &mut Builder<File>, path: &str, mode: u32) {
        let mut header = Header::new_gnu();
        header.set_mode(mode);

        if path.ends_with('/') {
            header.set_entry_type(EntryType::Directory);
            header.set_size(0);
            builder
                .append_data(&mut header, path, std::io::empty())
                .unwrap();
        } else {
            header.set_entry_type(EntryType::Regular);
            header.set_size(4);
            builder
                .append_data(&mut header, path, &b"data"[..])
                .unwrap();
        }
    }

    fn unpack_entries(entries: &[(&str, u32)]) -> (starbase_sandbox::Sandbox, PathBuf) {
        let sandbox = create_empty_sandbox();
        let archive = sandbox.path().join("perms.tar");
        let mut builder = Builder::new(File::create(&archive).unwrap());

        for (path, mode) in entries {
            append_entry(&mut builder, path, *mode);
        }

        builder.finish().unwrap();

        let output = sandbox.path().join("out");

        Archiver::new(&output, &archive).unpack_from_ext().unwrap();

        (sandbox, output)
    }

    fn get_mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    #[test]
    fn removes_group_and_other_write_access() {
        let (_sandbox, output) = unpack_entries(&[
            ("shared/", 0o777),
            ("shared/world.sh", 0o777),
            ("group.txt", 0o664),
            ("private.txt", 0o600),
        ]);

        assert_eq!(get_mode(&output.join("shared")), 0o755);
        assert_eq!(get_mode(&output.join("shared/world.sh")), 0o755);
        assert_eq!(get_mode(&output.join("group.txt")), 0o644);
        assert_eq!(get_mode(&output.join("private.txt")), 0o600);
    }

    #[test]
    fn removes_setuid_setgid_and_sticky_bits() {
        let (_sandbox, output) = unpack_entries(&[
            ("sticky/", 0o1777),
            ("setuid.sh", 0o4755),
            ("setgid.sh", 0o2755),
        ]);

        assert_eq!(get_mode(&output.join("sticky")), 0o755);
        assert_eq!(get_mode(&output.join("setuid.sh")), 0o755);
        assert_eq!(get_mode(&output.join("setgid.sh")), 0o755);
    }
}

mod tar_links {
    use super::*;
    use binstall_tar::{Builder, EntryType, Header};
    use starbase_sandbox::Sandbox;

    enum Entry<'a> {
        File(&'a str),
        Symlink(&'a str, &'a str),
        HardLink(&'a str, &'a str),
    }

    fn unpack_entries(sandbox: &Sandbox, entries: &[Entry], prefix: Option<&str>) -> PathBuf {
        let archive = sandbox.path().join("links.tar");
        let mut builder = Builder::new(File::create(&archive).unwrap());

        for entry in entries {
            let mut header = Header::new_gnu();
            header.set_mode(0o644);

            match entry {
                Entry::File(path) => {
                    header.set_entry_type(EntryType::Regular);
                    header.set_size(4);
                    builder
                        .append_data(&mut header, path, &b"data"[..])
                        .unwrap();
                }
                Entry::Symlink(path, target) => {
                    header.set_entry_type(EntryType::Symlink);
                    header.set_size(0);
                    builder.append_link(&mut header, path, target).unwrap();
                }
                Entry::HardLink(path, target) => {
                    header.set_entry_type(EntryType::Link);
                    header.set_size(0);
                    builder.append_link(&mut header, path, target).unwrap();
                }
            }
        }

        builder.finish().unwrap();

        let output = sandbox.path().join("out");
        let mut archiver = Archiver::new(&output, &archive);

        if let Some(prefix) = prefix {
            archiver.set_prefix(prefix);
        }

        archiver.unpack_from_ext().unwrap();

        output
    }

    #[test]
    fn creates_hard_links_within_the_output_dir() {
        let sandbox = create_empty_sandbox();
        let output = unpack_entries(
            &sandbox,
            &[
                Entry::File("tool-1.0/lib/real.txt"),
                Entry::HardLink("tool-1.0/bin/link.txt", "tool-1.0/lib/real.txt"),
            ],
            Some("tool-1.0"),
        );

        assert_eq!(std::fs::read(output.join("bin/link.txt")).unwrap(), b"data");

        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;

            assert_eq!(
                std::fs::metadata(output.join("lib/real.txt"))
                    .unwrap()
                    .nlink(),
                2
            );
        }
    }

    #[test]
    fn skips_hard_links_to_files_outside_the_output_dir() {
        let sandbox = create_empty_sandbox();
        sandbox.create_file("secret.txt", "secret");

        let output = unpack_entries(
            &sandbox,
            &[
                // Relative to the current working directory (the crate root)
                Entry::HardLink("cwd.txt", "Cargo.toml"),
                Entry::HardLink("parent.txt", "../secret.txt"),
                Entry::HardLink(
                    "absolute.txt",
                    sandbox.path().join("secret.txt").to_str().unwrap(),
                ),
                Entry::HardLink("missing.txt", "missing.txt"),
                Entry::File("kept.txt"),
            ],
            None,
        );

        for name in ["cwd.txt", "parent.txt", "absolute.txt", "missing.txt"] {
            assert!(!output.join(name).exists(), "{name} should not exist");
        }

        assert!(output.join("kept.txt").exists());
        assert_eq!(
            std::fs::read_to_string(sandbox.path().join("secret.txt")).unwrap(),
            "secret"
        );
    }

    #[cfg(unix)]
    #[test]
    fn creates_symlinks_within_the_output_dir() {
        let sandbox = create_empty_sandbox();
        let output = unpack_entries(
            &sandbox,
            &[
                Entry::File("tool-1.0/lib/cli.js"),
                Entry::Symlink("tool-1.0/bin/tool", "../lib/cli.js"),
                Entry::Symlink("tool-1.0/lib/alias.js", "./cli.js"),
            ],
            Some("tool-1.0"),
        );

        let link = output.join("bin/tool");

        assert!(link.symlink_metadata().unwrap().is_symlink());
        assert_eq!(
            std::fs::read_link(&link).unwrap(),
            PathBuf::from("../lib/cli.js")
        );
        assert_eq!(std::fs::read(&link).unwrap(), b"data");
        assert_eq!(std::fs::read(output.join("lib/alias.js")).unwrap(), b"data");
    }

    #[cfg(unix)]
    #[test]
    fn skips_symlinks_pointing_outside_the_output_dir() {
        let sandbox = create_empty_sandbox();
        let output = unpack_entries(
            &sandbox,
            &[
                Entry::Symlink("absolute", "/etc/passwd"),
                Entry::Symlink("parent", "../outside"),
                Entry::Symlink("nested/parent", "../../outside"),
                // `inner` may itself be a symlink to a parent directory
                Entry::Symlink("nested/chained", "inner/../../outside"),
                Entry::File("kept.txt"),
            ],
            None,
        );

        for name in ["absolute", "parent", "nested/parent", "nested/chained"] {
            assert!(
                output.join(name).symlink_metadata().is_err(),
                "{name} should not exist"
            );
        }

        assert!(output.join("kept.txt").exists());
    }
}
