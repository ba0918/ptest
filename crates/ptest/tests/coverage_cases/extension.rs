use super::*;

/// 拡張の確認の問い合わせに、`fields`(読み込まれているか、バージョン、ZTS か、SAPI、CLI で OPcache が有効か、
/// 拡張のディレクトリ)と、決まった php の種類の欄(API の番号、デバッグ版か、CPU、libc)を答え、それ以外は拡張を
/// 読み込んだ php を起動するスクリプトにする。
fn answer_probe(project: &Project, fields: [&str; 6]) {
    let all: Vec<String> = fields
        .iter()
        .chain(["20250925", "0", "x86_64", "glibc"].iter())
        .map(|f| format!("'{f}'"))
        .collect();
    let answer = format!(
        "printf '\\000ptest-extension-probe{}' {}",
        "\\000%s".repeat(all.len()) + "\\000",
        all.join(" ")
    );
    php_script(
        project,
        &format!("case \"$*\" in *ptest-extension-probe*) {answer}; exit 0 ;; esac"),
        &project.php().display().to_string(),
        &project.logs.path().join("answering.log"),
    );
}

/// リポジトリの `ext/php_ptest.h` に書かれた、拡張のバージョン。
fn extension_version() -> String {
    let header =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ext/php_ptest.h"))
            .expect("拡張のヘッダを読める");
    header
        .lines()
        .find_map(|line| line.strip_prefix("#define PHP_PTEST_VERSION \""))
        .and_then(|rest| rest.strip_suffix('"'))
        .expect("バージョンが書かれている")
        .to_owned()
}

/// 最初のワーカー、作り直したワーカー、`#[Isolated]` のプロセスのそれぞれで `body_of_each` を実行するテスト。
fn in_every_kind_of_worker(body_of_each: &str) -> String {
    format!(
        "#[Test] function a_first(): void {{ {body_of_each} }}\n\
         #[Test] function b_crashes(): void {{ exit(3); }}\n\
         #[Test] function c_respawned(): void {{ {body_of_each} }}\n\
         #[Test, Isolated] function d_alone(): void {{ {body_of_each} }}\n"
    )
}

/// ptest の拡張を読み込んでいない php(設定の `php` が `php`)で、`extension` に `path` を書いたプロジェクト。
fn project_with_extension_file(path: &str, tests: &str) -> Project {
    Project::new()
        .file(
            "ptest.toml",
            &format!("php = \"php\"\nextension = '{path}'\n"),
        )
        .file("src/twice.php", TWICE)
        .tests("A", tests)
}

#[test]
fn php_without_the_extension_stops_coverage_before_the_run_and_tells_how_to_install_it() {
    let project = Project::new()
        .file("ptest.toml", "php = \"php\"\n")
        .file("src/twice.php", TWICE)
        .tests("A", USES_TWICE);

    let covered = project.coverage();
    let plain = project.plain();

    assert_extension_error(&covered, "ptest-install");
    let message = covered.lines[0]["message"].as_str().expect("文字列");
    assert!(message.contains("extension"), "{message}");
    assert!(!project.root().join(".ptest/instrumented").exists());
    plain.assert_passed(1);
}

#[test]
fn error_without_the_extension_names_the_operation_but_not_the_extension_directory() {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .tests("A", USES_TWICE);
    let directory = "/opt/php-extensions-of-this-php";
    answer_probe(&project, ["0", "", "0", "cli", "0", directory]);

    for (args, operation) in [
        (&["run", "--coverage"][..], "ptest run --coverage"),
        (&["run", "--affected"][..], "ptest run --affected"),
        (&["mutate"][..], "ptest mutate"),
        (&["fuzz", "--duration", "1s"][..], "ptest fuzz"),
    ] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ptest"));
        command.args(args).args(["--format", "jsonl"]);

        let run = project.run_command(command, &[]);

        assert_extension_error(&run, operation);
        let message = run.lines[0]["message"].as_str().expect("文字列");
        assert!(!message.contains(directory), "{message}");
        for part in ["extension", "ptest-install", "ptest list", "ptest coverage"] {
            assert!(message.contains(part), "{operation}: {part}: {message}");
        }
        assert!(
            !message.contains("--coverage には") || operation == "ptest run --coverage",
            "{message}"
        );
    }
}

#[test]
fn php_with_another_version_of_the_extension_or_not_the_cli_or_thread_safe_stops_coverage_before_the_run()
 {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .tests("A", USES_TWICE);
    let version = extension_version();
    let version = version.as_str();
    for (fields, condition) in [
        (["1", "9.9.9", "0", "cli", "0", "/x"], "9.9.9"),
        (["1", version, "0", "cgi-fcgi", "0", "/x"], "cgi-fcgi"),
        (["1", version, "1", "cli", "0", "/x"], "ZTS"),
        (["1", version, "0", "cli", "1", "/x"], "opcache.enable_cli"),
    ] {
        answer_probe(&project, fields);

        let run = project.coverage();

        assert_extension_error(&run, condition);
        assert!(run.covered.is_empty());
    }
    // 同じスクリプトで、正しい答えなら実行される(上の答えのバージョンが、この ptest の求めるものである確かめ)
    answer_probe(&project, ["1", version, "0", "cli", "0", "/x"]);
    project.coverage().assert_passed(1);
}

#[test]
fn extension_in_the_extension_directory_is_loaded_by_ptest_and_neither_way_shows_a_warning() {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .tests("A", USES_TWICE)
        .tests("B", "#[Test, Isolated] function alone(): void { require_once __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2)); }\n");

    // 利用者の設定で読み込まれている php
    let loaded = project.coverage();

    loaded.assert_passed(2);
    assert_eq!(loaded.stderr, "");
    assert_eq!(loaded.covered("T\\A\\a"), vec![place("src/twice.php", 4)]);

    let dir = project.logs.path().join("ext");
    fs::create_dir_all(&dir).expect("作れる");
    fs::copy(support::extension(), dir.join("ptest.so")).expect("写せる");
    let check = Command::new("php")
        .arg("-d")
        .arg(format!("extension_dir={}", dir.display()))
        .arg("-m")
        .output()
        .expect("php を起動できる");
    let text = String::from_utf8_lossy(&check.stdout).into_owned()
        + &String::from_utf8_lossy(&check.stderr);
    if !check.status.success() || text.contains("Warning") {
        eprintln!(
            "この php は extension_dir を差し替えると他の拡張を読み込めないので、拡張のディレクトリにあるだけの場合を飛ばす: {text}"
        );
        return;
    }
    let log = project.logs.path().join("in-dir.log");
    php_script(
        &project,
        "",
        &format!("php -d extension_dir='{}'", dir.display()),
        &log,
    );

    let in_dir = project.coverage();

    in_dir.assert_passed(2);
    assert_eq!(in_dir.stderr, "");
    assert_eq!(
        in_dir.covered("T\\B\\alone"),
        vec![place("src/twice.php", 4)]
    );
    let workers: Vec<String> = fs::read_to_string(&log)
        .expect("読める")
        .lines()
        .filter(|l| l.contains("worker.php"))
        .map(str::to_owned)
        .collect();
    assert!(workers.len() >= 2, "{workers:?}");
    for worker in &workers {
        assert!(
            worker.starts_with("-d extension=ptest -d ptest.map="),
            "{worker}"
        );
    }
}

#[test]
fn php_that_a_test_starts_during_a_coverage_run_gets_the_same_result_as_without_coverage() {
    let project = Project::new().file("src/twice.php", TWICE);
    let child = format!(
        "#[Test] function starts_php(): void {{\n\
         $code = 'require \"src/twice.php\"; echo json_encode([extension_loaded(\"ptest\"), class_exists(\"Ptest\\\\Internal\\\\Coverage\"), ini_get(\"ptest.map\"), ini_get(\"ptest.records\"), twice(2)]);';\n\
         $out = shell_exec(escapeshellarg('{}') . ' -r ' . escapeshellarg($code));\n\
         fail((string) $out);\n\
         }}\n",
        project.php().display()
    );
    let project = project.tests("A", &child);

    let plain = project.plain();
    let covered = project.coverage();

    let message = |run: &Run| run.failures()["T\\A\\starts_php"]["failures"][0]["message"].clone();
    assert_eq!(
        message(&plain),
        "[true,false,\"\",\"0\",4]",
        "{}",
        plain.stdout
    );
    assert_eq!(message(&plain), message(&covered), "{}", covered.stderr);
}

#[test]
fn php_that_loads_the_extension_through_its_settings_runs_without_coverage_as_one_that_does_not() {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .tests(
            "A",
            &format!("{USES_TWICE}#[Test] function fails(): void {{ assert_eq(5, 2 + 2); }}\n#[Test, Isolated] function alone(): void {{ assert_true(true); }}\n"),
        );
    let runs = |php: &str, log: &str| {
        let log = project.logs.path().join(log);
        php_script(&project, "", php, &log);
        let run = project.plain();
        let workers: Vec<String> = fs::read_to_string(&log)
            .expect("読める")
            .lines()
            .filter(|l| l.contains("worker.php"))
            .map(str::to_owned)
            .collect();
        (run, workers)
    };

    let (without, without_args) = runs("php", "without");
    let (with, with_args) = runs(&project.php().display().to_string(), "with");

    assert_eq!(without.results(), with.results());
    assert_eq!(without.code, with.code);
    assert_eq!(without.stderr, with.stderr);
    assert_eq!(without_args, with_args);
    assert_eq!(with_args.len(), 2, "{with_args:?}");
}

#[test]
fn extension_file_of_the_config_is_loaded_into_every_kind_of_worker_of_a_coverage_run() {
    let absolute = support::extension().display().to_string();
    for path in [absolute.as_str(), ".ptest/ext/ptest.so"] {
        let project = project_with_extension_file(
            path,
            &in_every_kind_of_worker(
                "require_once __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2));",
            ),
        );
        let placed = project.root().join(".ptest/ext");
        fs::create_dir_all(&placed).expect("作れる");
        fs::copy(support::extension(), placed.join("ptest.so")).expect("写せる");

        let run = project.coverage();

        assert_eq!(
            run.summary()["passed"],
            3,
            "{path}: {}{}",
            run.stdout,
            run.stderr
        );
        for id in ["T\\A\\a_first", "T\\A\\c_respawned", "T\\A\\d_alone"] {
            assert_eq!(
                run.covered(id),
                vec![place("src/twice.php", 4)],
                "{path}: {id}"
            );
        }
    }
}

#[test]
fn extension_file_of_the_config_is_not_loaded_into_any_worker_of_a_run_without_coverage() {
    let project = project_with_extension_file(
        &support::extension().display().to_string(),
        &in_every_kind_of_worker("assert_false(extension_loaded('ptest'));"),
    );

    let run = project.plain();

    assert_eq!(run.summary()["passed"], 3, "{}{}", run.stdout, run.stderr);
}

#[test]
fn missing_extension_file_stops_a_coverage_run_before_it_naming_the_path_but_not_a_run_without_coverage()
 {
    let project = project_with_extension_file(
        "missing/ptest.so",
        "#[Test] function a(): void { assert_true(true); }\n",
    );

    let covered = project.coverage();
    let plain = project.plain();

    assert_eq!(
        covered.code,
        Some(2),
        "{}{}",
        covered.stdout,
        covered.stderr
    );
    assert!(
        covered.lines.iter().all(|l| l["type"] == "error"),
        "{}",
        covered.stdout
    );
    assert!(
        covered.lines.iter().any(|l| l["message"]
            .as_str()
            .is_some_and(|m| m.contains("missing/ptest.so"))),
        "{}",
        covered.stdout
    );
    plain.assert_passed(1);
}

#[test]
fn extension_file_of_the_config_is_not_loaded_again_when_the_php_settings_load_the_extension() {
    let project = Project::new()
        .file(
            "ptest.toml",
            &format!(
                "php = \"{}\"\nextension = '{}'\n",
                fixture("php-with-ptest").display(),
                support::extension().display()
            ),
        )
        .file("src/twice.php", TWICE)
        .tests("A", USES_TWICE);

    let run = project.coverage();

    run.assert_passed(1);
    assert_eq!(run.stderr, "");
    assert_eq!(run.covered("T\\A\\a"), vec![place("src/twice.php", 4)]);
}
