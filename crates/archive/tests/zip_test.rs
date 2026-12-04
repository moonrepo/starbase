mod utils;

use ::zip::write::SimpleFileOptions;
use ::zip::{CompressionMethod, ZipWriter};
use starbase_archive::Archiver;
use starbase_archive::zip::*;
use starbase_sandbox::{create_empty_sandbox, create_sandbox};
use starbase_utils::fs;
use std::io::Write;
use std::path::Path;

// This can be used to create a zip file with a single
// entry that could be malicious (e.g. with entry "../leak.txt"
// that on unsecure extraction, could cause relative directory
// path traversal outside the destination for extraction)
fn create_malicious_zip_common(
    archive_path: &Path,
    entry_path: &Path,
    entry_content: &[u8],
    method: CompressionMethod,
) {
    let file = std::fs::File::create(archive_path).unwrap();
    let mut writer = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(method);
    let entry_path_str = entry_path.to_str().unwrap();

    writer.start_file(entry_path_str, options).unwrap();
    writer.write_all(entry_content).unwrap();
    writer.finish().unwrap();
}

mod zip {
    use super::*;

    generate_tests!(
        "out.zip",
        |file| Ok(ZipPacker::new(fs::create_file(file)?)),
        |dir, file| ZipUnpacker::new(dir, fs::open_file(file)?)
    );

    fn create_malicious_zip_plain(archive_path: &Path, entry_path: &Path, entry_content: &[u8]) {
        create_malicious_zip_common(
            archive_path,
            entry_path,
            entry_content,
            CompressionMethod::Stored,
        );
    }

    generate_relative_path_traversal_tests!("malicious.zip", create_malicious_zip_plain);
}

mod zip_deflate {
    use super::*;

    generate_tests!(
        "out.zip",
        |file| Ok(ZipPacker::with_compression(
            fs::create_file(file)?,
            CompressionMethod::Deflated
        )),
        |dir, file| ZipUnpacker::new(dir, fs::open_file(file)?)
    );

    fn create_malicious_zip_deflated(archive_path: &Path, entry_path: &Path, entry_content: &[u8]) {
        create_malicious_zip_common(
            archive_path,
            entry_path,
            entry_content,
            CompressionMethod::Deflated,
        );
    }

    generate_relative_path_traversal_tests!("malicious.zip", create_malicious_zip_deflated);
}

#[cfg(unix)]
mod zip_unpack {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    enum Entry<'a> {
        // Raw unix mode, including the file type bits
        File(&'a str, u32),
        Symlink(&'a str, &'a str),
    }

    fn unpack_entries(
        entries: &[Entry],
        prefix: Option<&str>,
    ) -> (starbase_sandbox::Sandbox, PathBuf) {
        let sandbox = create_empty_sandbox();
        let archive = sandbox.path().join("entries.zip");
        let mut writer = ZipWriter::new(std::fs::File::create(&archive).unwrap());

        for entry in entries {
            match entry {
                Entry::File(path, mode) => {
                    // Set the raw attributes, since `unix_permissions` drops
                    // the setuid, setgid, and sticky bits
                    let options = SimpleFileOptions::default()
                        .compression_method(CompressionMethod::Stored)
                        .external_attributes(mode << 16);

                    writer.start_file(*path, options).unwrap();
                    writer.write_all(b"data").unwrap();
                }
                Entry::Symlink(path, target) => {
                    writer
                        .add_symlink(*path, *target, SimpleFileOptions::default())
                        .unwrap();
                }
            }
        }

        writer.finish().unwrap();

        let output = sandbox.path().join("out");
        let mut archiver = Archiver::new(&output, &archive);

        if let Some(prefix) = prefix {
            archiver.set_prefix(prefix);
        }

        archiver.unpack_from_ext().unwrap();

        (sandbox, output)
    }

    fn get_mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    #[test]
    fn removes_group_and_other_write_access() {
        let (_sandbox, output) = unpack_entries(
            &[
                Entry::File("world.sh", 0o100777),
                Entry::File("group.txt", 0o100664),
                Entry::File("private.txt", 0o100600),
            ],
            None,
        );

        assert_eq!(get_mode(&output.join("world.sh")), 0o755);
        assert_eq!(get_mode(&output.join("group.txt")), 0o644);
        assert_eq!(get_mode(&output.join("private.txt")), 0o600);
    }

    #[test]
    fn removes_setuid_setgid_and_sticky_bits() {
        let (_sandbox, output) = unpack_entries(
            &[
                Entry::File("setuid.sh", 0o104755),
                Entry::File("setgid.sh", 0o102755),
                Entry::File("sticky.sh", 0o101755),
            ],
            None,
        );

        assert_eq!(get_mode(&output.join("setuid.sh")), 0o755);
        assert_eq!(get_mode(&output.join("setgid.sh")), 0o755);
        assert_eq!(get_mode(&output.join("sticky.sh")), 0o755);
    }

    #[test]
    fn creates_symlinks_within_the_output_dir() {
        let (_sandbox, output) = unpack_entries(
            &[
                Entry::File("tool-1.0/lib/cli.js", 0o100755),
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

    #[test]
    fn skips_symlinks_pointing_outside_the_output_dir() {
        let (sandbox, output) = unpack_entries(
            &[
                Entry::Symlink("absolute", "/etc/passwd"),
                Entry::Symlink("parent", "../outside"),
                Entry::Symlink("nested/parent", "../../outside"),
                // `inner` may itself be a symlink to a parent directory
                Entry::Symlink("nested/chained", "inner/../../outside"),
                Entry::File("kept.txt", 0o100644),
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
        assert!(!sandbox.path().join("outside").exists());
    }

    #[test]
    fn doesnt_write_through_an_unpacked_symlink() {
        let (sandbox, output) = unpack_entries(
            &[
                Entry::Symlink("lib", "lib-1.0"),
                Entry::File("lib/injected.txt", 0o100644),
            ],
            None,
        );

        assert!(output.join("lib").symlink_metadata().unwrap().is_symlink());
        assert!(!output.join("lib-1.0/injected.txt").exists());
        assert!(!sandbox.path().join("injected.txt").exists());
    }
}
