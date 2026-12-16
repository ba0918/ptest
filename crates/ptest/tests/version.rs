//! ptest のバージョンを書いた場所が、正本(リポジトリの直下の `Cargo.toml` の `[workspace.package]` の
//! `version`)と同じ値であることを確かめる。実際のファイルを読む。

use std::fs;
use std::path::{Path, PathBuf};

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(relative: &str) -> String {
    fs::read_to_string(repository().join(relative))
        .unwrap_or_else(|e| panic!("{relative} を読めない: {e}"))
}

/// TOML の `section` の表の、`key = "値"` の値。表の見出しは `[section]` の行だけを見る。
fn toml_string(text: &str, section: &str, key: &str) -> Option<String> {
    let mut inside = section.is_empty();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            inside = line == format!("[{section}]");
            continue;
        }
        if !inside {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        if name.trim() == key {
            return Some(value.trim().trim_matches('"').to_owned());
        }
    }
    None
}

/// 正本のバージョン。
fn canonical() -> String {
    toml_string(&read("Cargo.toml"), "workspace.package", "version")
        .expect("Cargo.toml の [workspace.package] に version がある")
}

/// crate の `Cargo.toml` の `[package]` のバージョン。`version.workspace = true` なら正本の値。
fn crate_version(name: &str) -> String {
    let text = read(&format!("crates/{name}/Cargo.toml"));
    match toml_string(&text, "package", "version.workspace") {
        Some(value) if value == "true" => canonical(),
        _ => toml_string(&text, "package", "version")
            .unwrap_or_else(|| panic!("crates/{name}/Cargo.toml にバージョンが無い")),
    }
}

/// 変更履歴のバージョンの見出しのうち、一番新しいもの(ファイルの中で最初のもの)。見出しが無ければ `None`。
/// `## ` で始まる行は、`## [Unreleased]` か `## [x.y.z]`(後ろに日付などが続いてよい)でなければならない。
fn latest_changelog_version(text: &str) -> Result<Option<String>, String> {
    let mut latest = None;
    for line in text.lines() {
        let Some(heading) = line.strip_prefix("## ") else {
            continue;
        };
        if heading.trim_end() == "[Unreleased]" {
            continue;
        }
        let version = heading
            .strip_prefix('[')
            .and_then(|rest| rest.split_once(']'))
            .map(|(version, _)| version)
            .filter(|version| is_version(version))
            .ok_or_else(|| format!("変更履歴の見出しの形が違う: {line}"))?;
        if latest.is_none() {
            latest = Some(version.to_owned());
        }
    }
    Ok(latest)
}

fn is_version(text: &str) -> bool {
    let parts: Vec<&str> = text.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// 変更履歴が正本と食い違っていなければ `Ok`。
fn check_changelog(text: &str, canonical: &str) -> Result<(), String> {
    match latest_changelog_version(text)? {
        Some(version) if version != canonical => Err(format!(
            "変更履歴の一番新しい見出し {version} が、正本 {canonical} と違う"
        )),
        _ => Ok(()),
    }
}

#[test]
fn every_crate_the_extension_header_and_apm_yml_have_the_canonical_version() {
    let canonical = canonical();
    for name in ["ptest-core", "ptest-runner", "ptest"] {
        assert_eq!(crate_version(name), canonical, "crates/{name}");
    }
    let header = read("ext/php_ptest.h");
    let extension = header
        .lines()
        .find_map(|line| line.strip_prefix("#define PHP_PTEST_VERSION "))
        .map(|value| value.trim().trim_matches('"').to_owned());
    assert_eq!(extension, Some(canonical.clone()), "ext/php_ptest.h");
    let apm = read("apm.yml");
    let apm = apm.lines().find_map(|line| {
        line.strip_prefix("version:")
            .map(|value| value.trim().trim_matches(['"', '\'']).to_owned())
    });
    assert_eq!(apm, Some(canonical.clone()), "apm.yml");
    assert_eq!(env!("CARGO_PKG_VERSION"), canonical, "ptest の本体");
}

#[test]
fn latest_version_heading_of_the_changelog_is_the_canonical_version() {
    assert_eq!(check_changelog(&read("CHANGELOG.md"), &canonical()), Ok(()));
}

#[test]
fn changelog_without_a_version_heading_is_not_compared() {
    let text = "# 変更履歴\n\n## [Unreleased]\n\n- 何か\n";

    assert_eq!(check_changelog(text, "0.1.0"), Ok(()));
}

#[test]
fn changelog_whose_first_version_heading_is_the_canonical_version_passes() {
    let text = "## [Unreleased]\n\n## [0.2.0] - 2027-01-01\n\n## [0.1.0] - 2026-12-01\n";

    assert_eq!(check_changelog(text, "0.2.0"), Ok(()));
}

#[test]
fn changelog_whose_first_version_heading_differs_fails() {
    let text = "## [Unreleased]\n\n## [0.1.0] - 2026-12-01\n";

    assert!(check_changelog(text, "0.2.0").is_err());
}

#[test]
fn changelog_with_a_heading_of_another_form_fails() {
    for heading in [
        "## 0.2.0",
        "## [未リリース]",
        "## [v0.2.0]",
        "## Unreleased",
    ] {
        let text = format!("## [Unreleased]\n\n{heading}\n");

        assert!(check_changelog(&text, "0.2.0").is_err(), "{heading}");
    }
}
