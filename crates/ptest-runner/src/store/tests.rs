use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;

use super::*;
use ptest_core::affected::shape::FunctionShape;
use ptest_core::affected::version::{SourceEntry, TestEntry};

fn at(file: &str, line: u32) -> Location {
    Location {
        file: PathBuf::from(file),
        line,
    }
}

fn entry(version: &str, lines: &[(u32, u32)]) -> Entry {
    Entry {
        version: version.to_owned(),
        marked: version == "marked",
        lines: lines.to_vec(),
        sides: Vec::new(),
    }
}

fn sample() -> Compact {
    let mut tests = BTreeMap::new();
    tests.insert(
        "T\\a".to_owned(),
        entry("00ff", &[(0, 3), (0, 70000), (1, 1)]),
    );
    tests.insert("T\\b[x\n]y]".to_owned(), entry("marked", &[]));
    tests.insert("T\\c".to_owned(), entry("00ff", &[(1, 2)]));
    let mut provided = BTreeMap::new();
    provided.insert(
        "T\\c".to_owned(),
        Outside {
            version: "00ee".to_owned(),
            lines: vec![(2, 9)],
        },
    );
    Compact {
        test_file: PathBuf::from(OsString::from_vec(b"tests/a\n\xff.php".to_vec())),
        paths: vec![
            PathBuf::from("src/a.php"),
            PathBuf::from("src/b c.php"),
            PathBuf::from("../shared/c.php"),
        ],
        tests,
        loads: BTreeMap::from([
            ("00ee".to_owned(), vec![(0, 1)]),
            ("00ff".to_owned(), vec![(1, 5)]),
        ]),
        provided,
        labels: BTreeMap::from([("T\\c".to_owned(), vec!["0".to_owned(), "x]".to_owned()])]),
    }
}

#[test]
fn saved_coverage_is_read_back_as_it_was() {
    let coverage = sample();

    assert_eq!(decode_compact(&encode_compact(&coverage)), Some(coverage));
}

#[test]
fn saved_coverage_cut_short_or_changed_anywhere_is_not_read() {
    let bytes = encode_compact(&sample());

    for end in 0..bytes.len() {
        assert_eq!(decode_compact(&bytes[..end]), None, "{end}");
    }
    for at in 0..bytes.len() {
        let mut changed = bytes.clone();
        changed[at] ^= 0x10;
        assert_eq!(decode_compact(&changed), None, "{at}");
    }
}

#[test]
fn saved_version_is_read_back_as_it_was_and_named_by_its_content() {
    let mut version = Version {
        ptest: "0.1.0".to_owned(),
        php: "8.5.13-dev".to_owned(),
        ..Version::default()
    };
    version.sources.insert(
        PathBuf::from("src/a.php"),
        SourceEntry {
            outside: 7,
            functions: vec![FunctionShape {
                name: "A::f".to_owned(),
                first: 3,
                last: 9,
                body: 11,
                recorded: true,
                statements: vec![1, 2, 200],
                branches: vec![0, 3],
            }],
            outside_statements: vec![12],
            outside_branches: vec![1, 2],
            names: vec!["a".to_owned()],
        },
    );
    version.tests.insert(
        PathBuf::from("tests/A.php"),
        TestEntry {
            hash: 5,
            test_file: true,
            names: Vec::new(),
        },
    );
    version.watched.insert(PathBuf::from("composer.lock"), None);
    version.watched.insert(PathBuf::from("ptest.toml"), Some(3));

    let (name, bytes) = encode_version(&version);

    assert_eq!(decode_version(&bytes), Some(version.clone()));
    version.php = "8.5.14".to_owned();
    assert_ne!(encode_version(&version).0, name);
}

#[test]
fn lines_given_out_of_order_or_twice_are_written_so_that_they_are_read_back() {
    let mut tests = BTreeMap::new();
    tests.insert(
        "T\\a".to_owned(),
        entry("01", &[(0, 5), (1, 2), (0, 3), (0, 3)]),
    );
    let coverage = Compact {
        test_file: PathBuf::from("tests/a.php"),
        paths: vec![PathBuf::from("src/a.php"), PathBuf::from("src/b.php")],
        tests,
        ..Compact::default()
    };

    let read = decode_compact(&encode_compact(&coverage)).map(|c| c.expand().tests);

    let mut expected = BTreeMap::new();
    expected.insert(
        "T\\a".to_owned(),
        vec![at("src/a.php", 3), at("src/a.php", 5), at("src/b.php", 2)],
    );
    assert_eq!(read, Some(expected));
}

#[test]
fn saving_replaces_a_link_without_writing_to_its_target() {
    let dir = tempfile::tempdir().unwrap();
    let coverage = sample();
    let outside = tempfile::NamedTempFile::new().unwrap();
    fs::write(outside.path(), b"keep").unwrap();
    let name = file_name(&coverage.test_file);
    std::os::unix::fs::symlink(outside.path(), dir.path().join(name)).unwrap();
    save(dir.path(), &coverage).unwrap();
    assert_eq!(fs::read(outside.path()).unwrap(), b"keep");
    assert_eq!(load(dir.path(), &coverage.test_file), coverage);
}

#[test]
fn temporary_file_of_a_write_that_failed_is_removed() {
    let dir = tempfile::tempdir().unwrap();
    let coverage = sample();
    let name = file_name(&coverage.test_file);
    // 名前を替える先がディレクトリなので、rename が失敗する
    fs::create_dir(dir.path().join(&name)).unwrap();

    assert!(save(dir.path(), &coverage).is_err());

    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn coverage_of_another_test_file_or_one_that_cannot_be_read_is_taken_as_absent() {
    let dir = tempfile::tempdir().unwrap();
    let coverage = sample();
    save(dir.path(), &coverage).unwrap();
    let other = Path::new("tests/other.php");
    fs::copy(
        dir.path().join(file_name(&coverage.test_file)),
        dir.path().join(file_name(other)),
    )
    .unwrap();
    fs::write(dir.path().join(file_name(Path::new("tests/bad.php"))), b"x").unwrap();

    assert_eq!(load(dir.path(), &coverage.test_file), coverage);
    assert_eq!(load(dir.path(), other).tests, BTreeMap::new());
    assert_eq!(
        load(dir.path(), Path::new("tests/bad.php")).tests,
        BTreeMap::new()
    );
}
