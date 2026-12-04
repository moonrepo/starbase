#[macro_export]
macro_rules! generate_tests {
    ($filename:expr_2021, $packer:expr_2021, $unpacker:expr_2021) => {
        fn file_contents_match(a: &Path, b: &Path) -> bool {
            std::fs::read_to_string(a).unwrap() == std::fs::read_to_string(b).unwrap()
        }

        #[test]
        fn file() {
            let sandbox = create_sandbox("archives");

            // Pack
            let input = sandbox.path();
            let archive = sandbox.path().join($filename);

            let mut archiver = Archiver::new(input, &archive);
            archiver.add_source_file("file.txt", None);
            archiver.pack($packer).unwrap();

            assert!(archive.exists());
            assert_ne!(archive.metadata().unwrap().len(), 0);

            // Unpack
            let output = sandbox.path().join("out");

            let archiver = Archiver::new(&output, &archive);
            archiver.unpack($unpacker).unwrap();

            assert!(output.exists());
            assert!(output.join("file.txt").exists());

            // Compare
            assert!(file_contents_match(
                &input.join("file.txt"),
                &output.join("file.txt")
            ));
        }

        #[test]
        fn file_via_glob() {
            let sandbox = create_sandbox("archives");

            // Pack
            let input = sandbox.path();
            let archive = sandbox.path().join($filename);

            let mut archiver = Archiver::new(input, &archive);
            archiver.add_source_glob("file.*");
            archiver.pack($packer).unwrap();

            assert!(archive.exists());
            assert_ne!(archive.metadata().unwrap().len(), 0);

            // Unpack
            let output = sandbox.path().join("out");

            let archiver = Archiver::new(&output, &archive);
            archiver.unpack($unpacker).unwrap();

            assert!(output.exists());
            assert!(output.join("file.txt").exists());

            // Compare
            assert!(file_contents_match(
                &input.join("file.txt"),
                &output.join("file.txt")
            ));
        }

        #[test]
        fn file_with_prefix() {
            let sandbox = create_sandbox("archives");

            // Pack
            let input = sandbox.path();
            let archive = sandbox.path().join($filename);

            let mut archiver = Archiver::new(input, &archive);
            archiver.add_source_file("file.txt", None);
            archiver.set_prefix("some/prefix");
            archiver.pack($packer).unwrap();

            assert!(archive.exists());
            assert_ne!(archive.metadata().unwrap().len(), 0);

            // Unpack
            let output = sandbox.path().join("out");

            let archiver = Archiver::new(&output, &archive);
            archiver.unpack($unpacker).unwrap();

            assert!(output.exists());
            assert!(output.join("some/prefix/file.txt").exists());

            // Compare
            assert!(file_contents_match(
                &input.join("file.txt"),
                &output.join("some/prefix/file.txt")
            ));
        }

        #[test]
        fn file_via_glob_with_prefix() {
            let sandbox = create_sandbox("archives");

            // Pack
            let input = sandbox.path();
            let archive = sandbox.path().join($filename);

            let mut archiver = Archiver::new(input, &archive);
            archiver.add_source_glob("file.*");
            archiver.set_prefix("some/prefix");
            archiver.pack($packer).unwrap();

            assert!(archive.exists());
            assert_ne!(archive.metadata().unwrap().len(), 0);

            // Unpack
            let output = sandbox.path().join("out");

            let archiver = Archiver::new(&output, &archive);
            archiver.unpack($unpacker).unwrap();

            assert!(output.exists());
            assert!(output.join("some/prefix/file.txt").exists());

            // Compare
            assert!(file_contents_match(
                &input.join("file.txt"),
                &output.join("some/prefix/file.txt")
            ));
        }

        #[test]
        fn file_with_prefix_thats_removed_when_unpacked() {
            let sandbox = create_sandbox("archives");

            // Pack
            let input = sandbox.path();
            let archive = sandbox.path().join($filename);

            let mut archiver = Archiver::new(input, &archive);
            archiver.add_source_file("file.txt", None);
            archiver.set_prefix("some/prefix");
            archiver.pack($packer).unwrap();

            assert!(archive.exists());
            assert_ne!(archive.metadata().unwrap().len(), 0);

            // Unpack
            let output = sandbox.path().join("out");

            let mut archiver = Archiver::new(&output, &archive);
            archiver.set_prefix("some/prefix");
            archiver.unpack($unpacker).unwrap();

            assert!(output.exists());
            assert!(output.join("file.txt").exists());

            // Compare
            assert!(file_contents_match(
                &input.join("file.txt"),
                &output.join("file.txt")
            ));
        }

        #[test]
        fn file_with_prefix_that_doesnt_match_when_unpacked() {
            let sandbox = create_sandbox("archives");

            // Pack
            let input = sandbox.path();
            let archive = sandbox.path().join($filename);

            let mut archiver = Archiver::new(input, &archive);
            archiver.add_source_file("file.txt", None);
            archiver.pack($packer).unwrap();

            // Unpack
            let output = sandbox.path().join("out");

            let mut archiver = Archiver::new(&output, &archive);
            archiver.set_prefix("missing/prefix");
            archiver.unpack($unpacker).unwrap();

            // Paths are kept as-is
            assert!(output.join("file.txt").exists());
            assert!(file_contents_match(
                &input.join("file.txt"),
                &output.join("file.txt")
            ));
        }

        #[test]
        fn file_with_star_prefix_thats_removed_when_unpacked() {
            let sandbox = create_sandbox("archives");

            // Pack
            let input = sandbox.path();
            let archive = sandbox.path().join($filename);

            let mut archiver = Archiver::new(input, &archive);
            archiver.add_source_file("file.txt", None);
            archiver.set_prefix("tool-v1.2.3");
            archiver.pack($packer).unwrap();

            assert!(archive.exists());
            assert_ne!(archive.metadata().unwrap().len(), 0);

            // Unpack, stripping the wrapper folder without knowing its name
            let output = sandbox.path().join("out");

            let mut archiver = Archiver::new(&output, &archive);
            archiver.set_prefix("*");
            archiver.unpack($unpacker).unwrap();

            assert!(output.exists());
            assert!(output.join("file.txt").exists());

            // Compare
            assert!(file_contents_match(
                &input.join("file.txt"),
                &output.join("file.txt")
            ));
        }

        #[test]
        fn file_with_partial_star_prefix_thats_removed_when_unpacked() {
            let sandbox = create_sandbox("archives");

            // Pack
            let input = sandbox.path();
            let archive = sandbox.path().join($filename);

            let mut archiver = Archiver::new(input, &archive);
            archiver.add_source_file("file.txt", None);
            archiver.set_prefix("tool-v1.2.3");
            archiver.pack($packer).unwrap();

            assert!(archive.exists());
            assert_ne!(archive.metadata().unwrap().len(), 0);

            // Unpack, stripping the wrapper folder knowing only its shape
            let output = sandbox.path().join("out");

            let mut archiver = Archiver::new(&output, &archive);
            archiver.set_prefix("tool-*");
            archiver.unpack($unpacker).unwrap();

            assert!(output.exists());
            assert!(output.join("file.txt").exists());

            // Compare
            assert!(file_contents_match(
                &input.join("file.txt"),
                &output.join("file.txt")
            ));
        }

        #[test]
        fn nested_file_and_preserves_path() {
            let sandbox = create_sandbox("archives");

            // Pack
            let input = sandbox.path();
            let archive = sandbox.path().join($filename);

            let mut archiver = Archiver::new(input, &archive);
            archiver.add_source_file("folder/nested/other.txt", None);
            archiver.pack($packer).unwrap();

            assert!(archive.exists());
            assert_ne!(archive.metadata().unwrap().len(), 0);

            // Unpack
            let output = sandbox.path().join("out");

            let archiver = Archiver::new(&output, &archive);
            archiver.unpack($unpacker).unwrap();

            assert!(output.exists());
            assert!(output.join("folder/nested/other.txt").exists());

            // Compare
            assert!(file_contents_match(
                &input.join("folder/nested/other.txt"),
                &output.join("folder/nested/other.txt")
            ));
        }

        #[test]
        fn file_and_dir_explicitly() {
            let sandbox = create_sandbox("archives");

            // Pack
            let input = sandbox.path();
            let archive = sandbox.path().join($filename);

            let mut archiver = Archiver::new(input, &archive);
            archiver.add_source_file("folder/nested", None);
            archiver.add_source_file("file.txt", None);
            archiver.pack($packer).unwrap();

            assert!(archive.exists());
            assert_ne!(archive.metadata().unwrap().len(), 0);

            // Unpack
            let output = sandbox.path().join("out");

            let archiver = Archiver::new(&output, &archive);
            archiver.unpack($unpacker).unwrap();

            assert!(output.exists());
            assert!(output.join("file.txt").exists());
            assert!(output.join("folder/nested/other.txt").exists());
            assert!(!output.join("folder/nested.txt").exists()); // Should not exist!

            // Compare
            assert!(file_contents_match(
                &input.join("file.txt"),
                &output.join("file.txt")
            ));
            assert!(file_contents_match(
                &input.join("folder/nested/other.txt"),
                &output.join("folder/nested/other.txt")
            ));
        }

        #[test]
        fn dir() {
            let sandbox = create_sandbox("archives");

            // Pack
            let input = sandbox.path();
            let archive = sandbox.path().join($filename);

            let mut archiver = Archiver::new(input, &archive);
            archiver.add_source_file("folder", None);
            archiver.pack($packer).unwrap();

            assert!(archive.exists());
            assert_ne!(archive.metadata().unwrap().len(), 0);

            // Unpack
            let output = sandbox.path().join("out");

            let archiver = Archiver::new(&output, &archive);
            archiver.unpack($unpacker).unwrap();

            assert!(output.exists());
            assert!(output.join("folder/nested.txt").exists());
            assert!(output.join("folder/nested/other.txt").exists());

            // Compare
            assert!(file_contents_match(
                &input.join("folder/nested.txt"),
                &output.join("folder/nested.txt")
            ));
            assert!(file_contents_match(
                &input.join("folder/nested/other.txt"),
                &output.join("folder/nested/other.txt")
            ));
        }

        #[test]
        fn dir_via_glob() {
            let sandbox = create_sandbox("archives");

            // Pack
            let input = sandbox.path();
            let archive = sandbox.path().join($filename);

            let mut archiver = Archiver::new(input, &archive);
            archiver.add_source_glob("folder/**/*.txt");
            archiver.pack($packer).unwrap();

            assert!(archive.exists());
            assert_ne!(archive.metadata().unwrap().len(), 0);

            // Unpack
            let output = sandbox.path().join("out");

            let archiver = Archiver::new(&output, &archive);
            archiver.unpack($unpacker).unwrap();

            assert!(output.exists());
            assert!(output.join("folder/nested.txt").exists());
            assert!(output.join("folder/nested/other.txt").exists());

            // Compare
            assert!(file_contents_match(
                &input.join("folder/nested.txt"),
                &output.join("folder/nested.txt")
            ));
            assert!(file_contents_match(
                &input.join("folder/nested/other.txt"),
                &output.join("folder/nested/other.txt")
            ));
        }

        #[test]
        fn dir_with_prefix() {
            let sandbox = create_sandbox("archives");

            // Pack
            let input = sandbox.path();
            let archive = sandbox.path().join($filename);

            let mut archiver = Archiver::new(input, &archive);
            archiver.add_source_file("folder", None);
            archiver.set_prefix("some/prefix");
            archiver.pack($packer).unwrap();

            assert!(archive.exists());
            assert_ne!(archive.metadata().unwrap().len(), 0);

            // Unpack
            let output = sandbox.path().join("out");

            let archiver = Archiver::new(&output, &archive);
            archiver.unpack($unpacker).unwrap();

            assert!(output.exists());
            assert!(output.join("some/prefix/folder/nested.txt").exists());
            assert!(output.join("some/prefix/folder/nested/other.txt").exists());

            // Compare
            assert!(file_contents_match(
                &input.join("folder/nested.txt"),
                &output.join("some/prefix/folder/nested.txt")
            ));
            assert!(file_contents_match(
                &input.join("folder/nested/other.txt"),
                &output.join("some/prefix/folder/nested/other.txt")
            ));
        }

        #[test]
        fn dir_via_glob_with_prefix() {
            let sandbox = create_sandbox("archives");

            // Pack
            let input = sandbox.path();
            let archive = sandbox.path().join($filename);

            let mut archiver = Archiver::new(input, &archive);
            archiver.add_source_glob("folder/**/*.txt");
            archiver.set_prefix("some/prefix");
            archiver.pack($packer).unwrap();

            assert!(archive.exists());
            assert_ne!(archive.metadata().unwrap().len(), 0);

            // Unpack
            let output = sandbox.path().join("out");

            let archiver = Archiver::new(&output, &archive);
            archiver.unpack($unpacker).unwrap();

            assert!(output.exists());
            assert!(output.join("some/prefix/folder/nested.txt").exists());
            assert!(output.join("some/prefix/folder/nested/other.txt").exists());

            // Compare
            assert!(file_contents_match(
                &input.join("folder/nested.txt"),
                &output.join("some/prefix/folder/nested.txt")
            ));
            assert!(file_contents_match(
                &input.join("folder/nested/other.txt"),
                &output.join("some/prefix/folder/nested/other.txt")
            ));
        }

        #[test]
        fn dir_with_prefix_thats_removed_when_unpacked() {
            let sandbox = create_sandbox("archives");

            // Pack
            let input = sandbox.path();
            let archive = sandbox.path().join($filename);

            let mut archiver = Archiver::new(input, &archive);
            archiver.add_source_file("folder", None);
            archiver.set_prefix("some/prefix");
            archiver.pack($packer).unwrap();

            assert!(archive.exists());
            assert_ne!(archive.metadata().unwrap().len(), 0);

            // Unpack
            let output = sandbox.path().join("out");

            let mut archiver = Archiver::new(&output, &archive);
            archiver.set_prefix("some/prefix");
            archiver.unpack($unpacker).unwrap();

            assert!(output.exists());
            assert!(output.join("folder/nested.txt").exists());
            assert!(output.join("folder/nested/other.txt").exists());

            // Compare
            assert!(file_contents_match(
                &input.join("folder/nested.txt"),
                &output.join("folder/nested.txt")
            ));
            assert!(file_contents_match(
                &input.join("folder/nested/other.txt"),
                &output.join("folder/nested/other.txt")
            ));
        }

        #[test]
        fn dir_with_star_prefix_thats_removed_when_unpacked() {
            let sandbox = create_sandbox("archives");

            // Pack
            let input = sandbox.path();
            let archive = sandbox.path().join($filename);

            let mut archiver = Archiver::new(input, &archive);
            archiver.add_source_file("folder", None);
            archiver.set_prefix("some/prefix");
            archiver.pack($packer).unwrap();

            assert!(archive.exists());
            assert_ne!(archive.metadata().unwrap().len(), 0);

            // Unpack, stripping the wrapper folders without knowing their names
            let output = sandbox.path().join("out");

            let mut archiver = Archiver::new(&output, &archive);
            archiver.set_prefix("*/*");
            archiver.unpack($unpacker).unwrap();

            assert!(output.exists());
            assert!(output.join("folder/nested.txt").exists());
            assert!(output.join("folder/nested/other.txt").exists());

            // Compare
            assert!(file_contents_match(
                &input.join("folder/nested.txt"),
                &output.join("folder/nested.txt")
            ));
            assert!(file_contents_match(
                &input.join("folder/nested/other.txt"),
                &output.join("folder/nested/other.txt")
            ));
        }

        #[test]
        fn dir_with_negated_glob() {
            let sandbox = create_sandbox("archives");

            // Pack
            let input = sandbox.path();
            let archive = sandbox.path().join($filename);

            let mut archiver = Archiver::new(input, &archive);
            archiver.add_source_glob("folder/**/*.txt");
            archiver.add_source_glob("!folder/nested.txt");
            archiver.pack($packer).unwrap();

            assert!(archive.exists());
            assert_ne!(archive.metadata().unwrap().len(), 0);

            // Unpack
            let output = sandbox.path().join("out");

            let archiver = Archiver::new(&output, &archive);
            archiver.unpack($unpacker).unwrap();

            assert!(output.exists());
            assert!(!output.join("file.txt").exists());
            assert!(!output.join("folder/nested.txt").exists());
            assert!(output.join("folder/nested/other.txt").exists());

            // Compare
            assert!(file_contents_match(
                &input.join("folder/nested/other.txt"),
                &output.join("folder/nested/other.txt")
            ));
        }
    };
}

#[macro_export]
macro_rules! generate_relative_path_traversal_tests {
    ($archive_filename:expr, $archive_factory:path) => {
        #[test]
        fn ignores_entries_causing_relative_path_traversal() {
            let malicious_entry_path = Path::new("../leak.txt");
            let content = b"this file should not exist on extraction";

            // Create malicious archive
            let sandbox = create_empty_sandbox();
            let archive_path = sandbox.path().join($archive_filename);
            $archive_factory(&archive_path, malicious_entry_path, content);

            // Attempt to unpack inside out directory
            let output = sandbox.path().join("out");
            let archiver = Archiver::new(&output, &archive_path);
            archiver.unpack_from_ext().unwrap();

            // Verify that after extraction zip slip (relative path
            // traversal) hasn't occured.
            //
            // (i.e. entry ../leak.txt extracted inside
            // <sandbox-path>/out/ should not have created the file
            // <sandbox-path>/leak.txt)
            let leaked_path = sandbox.path().join("leak.txt");

            assert!(output.exists());
            assert!(
                !leaked_path.exists(),
                "VULNERABILITY: Format {} leaked content to {}!",
                $archive_filename,
                leaked_path.display()
            );
        }

        #[test]
        fn allows_entries_with_parent_dir_in_middle() {
            let malicious_entry_path = Path::new("a/../b/valid.txt");
            let content = b"this file should exist on extraction";

            // Create archive
            let sandbox = create_empty_sandbox();
            let archive_path = sandbox.path().join($archive_filename);
            $archive_factory(&archive_path, malicious_entry_path, content);

            // Attempt to unpack inside out directory
            let output = sandbox.path().join("out");
            let archiver = Archiver::new(&output, &archive_path);
            archiver.unpack_from_ext().unwrap();

            let valid_path = sandbox.path().join("out/b/valid.txt");

            assert!(output.exists());
            assert!(valid_path.exists());
        }
    };
}
