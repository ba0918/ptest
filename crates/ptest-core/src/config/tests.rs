use super::*;
use std::fs;

const CPUS: NonZeroUsize = NonZeroUsize::new(6).unwrap();

fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("tests")).unwrap();
    dir
}

#[test]
fn defaults_apply_without_a_config_file() {
    let dir = project();

    let config = load(dir.path(), CPUS).unwrap();

    assert_eq!(
        config,
        Config {
            tests: vec![PathBuf::from("tests")],
            sources: vec![PathBuf::from("src")],
            sources_exclude: Vec::new(),
            php: "php".to_owned(),
            bootstrap: None,
            extension: None,
            workers: CPUS,
            timeout_secs: NonZeroU64::new(60).unwrap(),
            record_wait_secs: NonZeroU64::new(1).unwrap(),
            fail_on_warning: true,
            mutate_conditions: true,
            isolate_files: false,
            spin: Spin::Auto,
            pbt_runs: NonZeroU64::new(100).unwrap(),
            affected_watch: Vec::new(),
            containers: Vec::new(),
            browser: None,
        }
    );
}

#[test]
fn the_former_mutate_items_are_unknown_items() {
    for text in ["preload = false\n", "allow_inherited_connections = true\n"] {
        let dir = project();
        write_config(&dir, text);

        let problems = problems(&dir);

        assert_eq!(problems.len(), 1, "{text}: {problems:?}");
        assert!(config_problem_at(1)(&problems[0]), "{text}: {problems:?}");
        assert!(
            problems[0].message.contains("unknown key"),
            "{text}: {problems:?}"
        );
    }
}

#[test]
fn mutate_conditions_reads_true_and_false() {
    for (text, expected) in [("true", true), ("false", false)] {
        let dir = project();
        write_config(&dir, &format!("mutate_conditions = {text}\n"));

        let config = load(dir.path(), CPUS).unwrap();

        assert_eq!(config.mutate_conditions, expected, "{text}");
    }
}

#[test]
fn mutate_conditions_other_than_a_boolean_is_a_config_error() {
    for text in ["\"false\"", "0", "[]"] {
        let dir = project();
        write_config(&dir, &format!("mutate_conditions = {text}\n"));

        let problems = problems(&dir);

        assert_eq!(problems.len(), 1, "{text}: {problems:?}");
        assert!(config_problem_at(1)(&problems[0]), "{text}: {problems:?}");
    }
}

#[test]
fn isolate_files_reads_true_and_false_and_rejects_anything_else() {
    for (text, expected) in [("true", true), ("false", false)] {
        let dir = project();
        write_config(&dir, &format!("isolate_files = {text}\n"));

        let config = load(dir.path(), CPUS).unwrap();

        assert_eq!(config.isolate_files, expected, "{text}");
    }
    for text in ["1", "\"true\"", "[true]"] {
        let dir = project();
        write_config(&dir, &format!("isolate_files = {text}\n"));

        let problems = problems(&dir);

        assert_eq!(problems.len(), 1, "{text}: {problems:?}");
        assert!(config_problem_at(1)(&problems[0]), "{text}: {problems:?}");
    }
}

#[test]
fn sources_exclude_reads_an_array_of_strings_and_rejects_anything_else() {
    let dir = project();
    write_config(&dir, "sources_exclude = [\"src/a\", \"src/**/b_*.php\"]\n");

    let config = load(dir.path(), CPUS).unwrap();

    assert_eq!(config.sources_exclude, ["src/a", "src/**/b_*.php"]);
    for text in ["\"src/a\"", "true", "[1]"] {
        let dir = project();
        write_config(&dir, &format!("sources_exclude = {text}\n"));

        let problems = problems(&dir);

        assert_eq!(problems.len(), 1, "{text}: {problems:?}");
        assert!(config_problem_at(1)(&problems[0]), "{text}: {problems:?}");
    }
}

#[test]
fn spin_accepts_auto_on_and_off() {
    for (text, expected) in [("auto", Spin::Auto), ("on", Spin::On), ("off", Spin::Off)] {
        let dir = project();
        write_config(&dir, &format!("spin = \"{text}\"\n"));

        let config = load(dir.path(), CPUS).unwrap();

        assert_eq!(config.spin, expected, "{text}");
    }
}

#[test]
fn spin_other_than_auto_on_and_off_is_a_config_error() {
    for text in ["\"fast\"", "\"On\"", "true", "1"] {
        let dir = project();
        write_config(&dir, &format!("spin = {text}\n"));

        let problems = problems(&dir);

        assert_eq!(problems.len(), 1, "{text}: {problems:?}");
        assert!(config_problem_at(1)(&problems[0]), "{text}: {problems:?}");
    }
}

#[test]
fn spin_auto_is_on_while_twice_the_workers_fit_in_the_cores() {
    assert!(Spin::Auto.enabled(1, 2));
    assert!(Spin::Auto.enabled(5, 10));
    assert!(!Spin::Auto.enabled(6, 10));
    assert!(!Spin::Auto.enabled(1, 1));
    assert!(!Spin::Auto.enabled(10, 10));
}

#[test]
fn spin_on_and_off_do_not_depend_on_workers_or_cores() {
    assert!(Spin::On.enabled(10, 1));
    assert!(!Spin::Off.enabled(1, 64));
}

fn write_config(dir: &tempfile::TempDir, text: &str) {
    fs::write(dir.path().join(CONFIG_FILE), text).unwrap();
}

#[test]
fn written_items_override_defaults_and_the_rest_stay_default() {
    let dir = project();
    write_config(&dir, "php = \"php8.5\"\nworkers = 3\nrecord_wait = 30\n");

    let config = load(dir.path(), CPUS).unwrap();

    assert_eq!(config.php, "php8.5");
    assert_eq!(config.workers, NonZeroUsize::new(3).unwrap());
    assert_eq!(config.record_wait_secs, NonZeroU64::new(30).unwrap());
    assert_eq!(config.tests, vec![PathBuf::from("tests")]);
    assert_eq!(config.timeout_secs, NonZeroU64::new(60).unwrap());
}

fn problems(dir: &tempfile::TempDir) -> Vec<Problem> {
    load(dir.path(), CPUS).unwrap_err()
}

fn config_problem_at(line: u32) -> impl Fn(&Problem) -> bool {
    move |p| {
        p.kind == ProblemKind::Config
            && p.locations
                == vec![Location {
                    file: PathBuf::from(CONFIG_FILE),
                    line,
                }]
    }
}

#[test]
fn invalid_toml_is_a_config_error() {
    let dir = project();
    write_config(&dir, "workers = 3\nphp = = \"php\"\n");

    let problems = problems(&dir);

    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(config_problem_at(2)(&problems[0]), "{problems:?}");
}

#[test]
fn unknown_item_is_a_config_error() {
    let dir = project();
    write_config(&dir, "php = \"php\"\ntest = [\"tests\"]\n");

    let problems = problems(&dir);

    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(config_problem_at(2)(&problems[0]), "{problems:?}");
    assert!(problems[0].message.contains("test"), "{problems:?}");
}

#[test]
fn counts_require_positive_integers_and_report_the_offending_key() {
    let dir = project();
    for key in ["workers", "timeout", "record_wait", "pbt_runs"] {
        for value in ["0", "-1", "1.5", "\"many\""] {
            let setting = format!("{key} = {value}");
            write_config(&dir, &setting);
            let problems = problems(&dir);
            assert_eq!(problems.len(), 1, "{setting}: {problems:?}");
            assert!(
                config_problem_at(1)(&problems[0]),
                "{setting}: {problems:?}"
            );
            assert!(problems[0].message.contains(key), "{setting}: {problems:?}");
        }
    }
}

#[test]
fn required_paths_depend_on_whether_instrumented_code_will_run() {
    let dir = project();
    write_config(&dir, "sources = ['missing']\nextension = 'missing.so'\n");
    load_for(dir.path(), CPUS, Purpose::Plain).unwrap();
    let plan = load_for(dir.path(), CPUS, Purpose::Instrument).unwrap_err();
    assert_eq!(plan.len(), 1);
    assert!(config_problem_at(1)(&plan[0]));
    let run = load_for(dir.path(), CPUS, Purpose::InstrumentedRun).unwrap_err();
    assert_eq!(run.len(), 2);
    assert!(config_problem_at(1)(&run[0]));
    assert!(config_problem_at(2)(&run[1]));
}

#[test]
fn missing_tests_directory_is_a_config_error() {
    let dir = tempfile::tempdir().unwrap();

    let problems = problems(&dir);

    assert_eq!(problems.len(), 1, "{problems:?}");
    assert_eq!(problems[0].kind, ProblemKind::Config);
    assert!(problems[0].message.contains("tests"), "{problems:?}");
}

#[test]
fn unknown_item_and_missing_tests_directory_are_both_reported() {
    let dir = project();
    write_config(&dir, "tests = [\"tests\", \"spec\"]\nbogus = 1\n");

    let problems = problems(&dir);

    assert_eq!(problems.len(), 2, "{problems:?}");
    assert!(config_problem_at(1)(&problems[0]), "{problems:?}");
    assert!(problems[0].message.contains("spec"), "{problems:?}");
    assert!(config_problem_at(2)(&problems[1]), "{problems:?}");
    assert!(problems[1].message.contains("bogus"), "{problems:?}");
}

#[test]
fn written_bootstrap_that_does_not_exist_is_a_config_error() {
    let dir = project();
    write_config(&dir, "bootstrap = \"tests/bootstrap.php\"\n");

    let problems = problems(&dir);

    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(config_problem_at(1)(&problems[0]), "{problems:?}");
}

#[test]
fn missing_default_bootstrap_means_no_bootstrap() {
    let dir = project();

    let config = load(dir.path(), CPUS).unwrap();

    assert_eq!(config.bootstrap, None);
}

#[test]
fn existing_default_bootstrap_is_used() {
    let dir = project();
    fs::create_dir(dir.path().join("vendor")).unwrap();
    fs::write(dir.path().join("vendor/autoload.php"), "<?php\n").unwrap();

    let config = load(dir.path(), CPUS).unwrap();

    assert_eq!(config.bootstrap, Some(PathBuf::from("vendor/autoload.php")));
}

#[test]
fn unreadable_config_file_is_a_config_error() {
    use std::os::unix::fs::PermissionsExt;
    let dir = project();
    write_config(&dir, "php = \"php\"\n");
    let file = dir.path().join(CONFIG_FILE);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read(&file).is_ok() {
        // 権限を無視できる利用者(root など)では、この状況を作れない
        return;
    }

    let problems = problems(&dir);

    assert_eq!(problems.len(), 1, "{problems:?}");
    assert_eq!(problems[0].kind, ProblemKind::Config);
}

#[test]
fn config_file_that_is_a_dangling_link_is_a_config_error() {
    let dir = project();
    std::os::unix::fs::symlink(
        dir.path().join("missing.toml"),
        dir.path().join(CONFIG_FILE),
    )
    .unwrap();

    let problems = problems(&dir);

    assert_eq!(problems.len(), 1, "{problems:?}");
    assert_eq!(problems[0].kind, ProblemKind::Config);
}

#[test]
fn containers_are_read_with_name_share_and_paths() {
    let dir = project();
    write_config(
        &dir,
        "[[containers]]\nname = \"api\"\nshare = \"/ptest\"\npaths = { \"src\" = \"/app/src\", \"lib/x\" = \"/opt/x\" }\n\n[[containers]]\nname = \"web\"\nshare = \".ptest/share\"\n",
    );

    let config = load(dir.path(), CPUS).unwrap();

    assert_eq!(
        config.containers,
        vec![
            Container {
                name: "api".to_owned(),
                share: PathBuf::from("/ptest"),
                paths: vec![
                    (PathBuf::from("lib/x"), PathBuf::from("/opt/x")),
                    (PathBuf::from("src"), PathBuf::from("/app/src")),
                ],
            },
            Container {
                name: "web".to_owned(),
                share: PathBuf::from(".ptest/share"),
                paths: Vec::new(),
            },
        ]
    );
}

#[test]
fn no_containers_by_default() {
    let dir = project();

    let config = load(dir.path(), CPUS).unwrap();

    assert!(config.containers.is_empty());
}

#[test]
fn container_errors_are_config_errors_at_their_lines() {
    for (text, line, word) in [
        ("[[containers]]\nshare = \"/ptest\"\n", 1, "name"),
        ("[[containers]]\nname = \"api\"\n", 1, "share"),
        (
            "[[containers]]\nname = \"api\"\nshare = \"/a\"\n[[containers]]\nname = \"api\"\nshare = \"/b\"\n",
            5,
            "api",
        ),
        ("[[containers]]\nname = \"a/b\"\nshare = \"/a\"\n", 2, "a/b"),
        (
            "[[containers]]\nname = \"_local\"\nshare = \"/a\"\n",
            2,
            "_local",
        ),
        (
            "[[containers]]\nname = \"api\"\nshare = \"/a\"\nport = 8080\n",
            4,
            "port",
        ),
        ("[[containers]]\nname = 3\nshare = \"/a\"\n", 2, "name"),
        (
            "[[containers]]\nname = \"api\"\nshare = \"/a\"\npaths = { \"src\" = 1 }\n",
            4,
            "paths",
        ),
        ("containers = \"api\"\n", 1, "containers"),
        ("[[containers]]\nname = \"api\"\nshare = \"\"\n", 3, "share"),
        (
            "[[containers]]\nname = \"api\"\nshare = \"/a\"\npaths = { \"src\" = \"/app/src\", \"lib\" = \"app/lib\" }\n",
            4,
            "app/lib",
        ),
    ] {
        let dir = project();
        write_config(&dir, text);

        let problems = problems(&dir);

        assert_eq!(problems.len(), 1, "{text}: {problems:?}");
        assert!(
            config_problem_at(line)(&problems[0]),
            "{text}: {problems:?}"
        );
        assert!(problems[0].message.contains(word), "{text}: {problems:?}");
    }
}

#[test]
fn container_names_that_cannot_be_directory_names_are_config_errors() {
    for name in ["", ".", "..", "a\\u0000b", "x/"] {
        let dir = project();
        write_config(
            &dir,
            &format!("[[containers]]\nname = \"{name}\"\nshare = \"/a\"\n"),
        );

        let problems = problems(&dir);

        assert_eq!(problems.len(), 1, "{name:?}: {problems:?}");
        assert!(config_problem_at(2)(&problems[0]), "{name:?}: {problems:?}");
    }
}

/// ひな形の、値を書いた行(`# ` で始まり `## ` で始まらない行)のコメントを外したもの。
fn uncommented_template() -> String {
    TEMPLATE
        .lines()
        .filter_map(|line| line.strip_prefix("# "))
        .map(|line| format!("{line}\n"))
        .collect()
}

#[test]
fn every_line_of_the_template_is_a_comment() {
    for line in TEMPLATE.lines().filter(|line| !line.trim().is_empty()) {
        assert!(line.starts_with('#'), "{line}");
    }
}

#[test]
fn template_with_its_value_lines_uncommented_reads_as_the_defaults() {
    let dir = project();
    fs::create_dir_all(dir.path().join("vendor")).unwrap();
    fs::write(dir.path().join("vendor/autoload.php"), "<?php\n").unwrap();
    let without_file = load(dir.path(), CPUS).unwrap();
    fs::write(dir.path().join(CONFIG_FILE), uncommented_template()).unwrap();

    let with_template = load(dir.path(), CPUS).unwrap();

    assert_eq!(with_template, without_file);
}

#[test]
fn template_writes_the_value_of_every_item_that_has_one_and_names_the_others() {
    let written: Vec<String> = uncommented_template()
        .lines()
        .filter_map(|line| line.split_once(" = ").map(|(key, _)| key.to_owned()))
        .collect();

    let without_value = [Key::Workers, Key::Extension, Key::Containers, Key::Browser];
    for key in Key::ALL {
        if without_value.contains(&key) {
            assert!(!written.iter().any(|w| w == key.name()), "{}", key.name());
            assert!(TEMPLATE.contains(key.name()), "{}", key.name());
        } else {
            assert!(written.iter().any(|w| w == key.name()), "{}", key.name());
        }
    }
}

#[test]
fn browser_defaults_are_serial_and_confined_to_the_test_tree() {
    let dir = project();
    fs::create_dir_all(dir.path().join("tests/Browser")).unwrap();
    write_config(&dir, "[browser]\n");
    let b = load(dir.path(), CPUS).unwrap().browser.unwrap();
    assert_eq!(b.workers.get(), 1);
    assert_eq!(b.public, PathBuf::from("public"));
    assert!(b.allow_origins.is_empty());
    for invalid in [
        "directory='src'",
        "workers=0",
        "allow_origins=['https://example.org/path']",
        "allow_origins=['http://localhost:70000']",
        "allow_origins=['http://localhost:+80']",
    ] {
        write_config(&dir, &format!("[browser]\n{invalid}"));
        assert!(load(dir.path(), CPUS).is_err(), "{invalid}");
    }
}
