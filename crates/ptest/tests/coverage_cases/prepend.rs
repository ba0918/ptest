use super::*;

/// テストの中の `ini_get('auto_prepend_file')` が `expected` であることを確かめるテスト(`--coverage` の有無で
/// 同じ結果になれば、値が同じである)。
fn prepend_setting_test(expected: &str) -> String {
    format!(
        "#[Test] function prepend_setting(): void {{ assert_eq('{expected}', ini_get('auto_prepend_file')); }}\n"
    )
}

/// 本体が php に、`auto_prepend_file` の設定を足していないこと(`php-args.log` に書かれた、ptest が渡した
/// 引数で見る)。
fn assert_no_prepend_setting_added(project: &Project) {
    let workers = php_runs(project, "worker.php");
    assert!(!workers.is_empty());
    for worker in &workers {
        assert!(!worker.contains("auto_prepend_file"), "{worker}");
    }
}

/// 設定の `php` を、`-d auto_prepend_file=<prepend>` を付けて php を起動するスクリプトにする。`extra` は php に
/// 渡す引数を足す。
fn use_auto_prepend(project: &Project, prepend: &str, extra: &str) {
    wrap_php(
        project,
        &format!("set -- {extra} -d auto_prepend_file='{prepend}' \"$@\""),
    );
}

#[test]
fn source_files_that_the_auto_prepend_file_of_the_user_loads_run_instrumented() {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .file(
            "src/conf.php",
            "<?php\nreturn function (): int {\n    return 1;\n};\n",
        )
        .file(
            "prepend.php",
            "<?php\nrequire_once __DIR__ . '/src/twice.php';\n$GLOBALS['conf'] = require __DIR__ . '/src/conf.php';\n",
        )
        .tests(
            "A",
            "#[Test] function declared(): void { assert_eq(4, \\twice(2)); }\n\
             #[Test] function returned(): void { assert_eq(1, ($GLOBALS['conf'])()); }\n",
        );
    let prepend = project.root().join("prepend.php");
    let project = project.tests("S", &prepend_setting_test(&prepend.display().to_string()));
    wrap_php(
        &project,
        &format!("set -- -d auto_prepend_file='{}' \"$@\"", prepend.display()),
    );

    let plain = project.plain();
    let run = project.coverage();

    plain.assert_passed(3);
    run.assert_passed(3);
    assert_no_prepend_setting_added(&project);
    assert_eq!(
        run.covered("T\\A\\declared"),
        vec![place("src/twice.php", 4)]
    );
    assert_eq!(
        run.covered("T\\A\\returned"),
        vec![place("src/conf.php", 3)]
    );
}

#[test]
fn php_whose_user_settings_enable_opcache_for_the_cli_is_an_extension_error_and_gets_no_opcache_setting()
 {
    let project = Project::new().file("src/twice.php", TWICE).tests(
        "A",
        "#[Test] function a(): void { require __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2)); }\n",
    );
    log_php_arguments(&project);
    let ini = project.logs.path().join("ini");
    let user_cache = project.logs.path().join("user-cache");
    fs::create_dir_all(&ini).expect("作れる");
    fs::create_dir_all(&user_cache).expect("作れる");
    fs::write(
        ini.join("zz-user.ini"),
        format!(
            "opcache.enable=1\nopcache.enable_cli=1\nopcache.file_cache={}\nopcache.file_cache_only=0\nopcache.file_update_protection=0\n",
            user_cache.display()
        ),
    )
    .expect("書ける");
    let scan = format!(":{}", ini.display());

    let run = project.run(&["--coverage"], &[("PHP_INI_SCAN_DIR", &scan)]);

    assert_extension_error(&run, "opcache.enable_cli");
    assert_no_opcache_setting_added(&project);
    assert_eq!(
        fs::read_dir(&user_cache).expect("読める").count(),
        0,
        "利用者のキャッシュの置き場に書かれた"
    );
    // この設定の php は、--coverage でなければ利用者の置き場に書く(上の確認が、置き場を見ていることの確かめ)
    project
        .run(&[], &[("PHP_INI_SCAN_DIR", &scan)])
        .assert_passed(1);
    assert!(fs::read_dir(&user_cache).expect("読める").count() > 0);
}

#[test]
fn auto_prepend_file_of_the_user_that_runs_source_code_gets_the_same_result_with_coverage() {
    let project = Project::new()
        .file("src/conf.php", CONF)
        .file(
            "prepend.php",
            "<?php\n$GLOBALS['conf'] = require __DIR__ . '/src/conf.php';\n$GLOBALS['value'] = ($GLOBALS['conf'])();\n",
        )
        .tests(
            "A",
            "#[Test] function a(): void { $f = require __DIR__ . '/../src/conf.php'; assert_eq(1, $f()); assert_eq(1, $GLOBALS['value']); }\n",
        );
    let prepend = project.root().join("prepend.php");
    let project = project.tests("S", &prepend_setting_test(&prepend.display().to_string()));
    use_auto_prepend(&project, &prepend.display().to_string(), "");

    let plain = project.plain();
    let run = project.coverage();

    plain.assert_passed(2);
    run.assert_passed(2);
    assert_no_prepend_setting_added(&project);
    assert_eq!(run.covered("T\\A\\a"), vec![place("src/conf.php", 3)]);
}

#[test]
fn auto_prepend_file_of_the_user_runs_once_in_every_process_before_the_bootstrap_with_coverage() {
    let log = "file_put_contents(dirname(__DIR__) . '/order.log', '%s ' . getmypid() . \"\\n\", FILE_APPEND);";
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .file(
            "prepend.php",
            &format!(
                "<?php\n{}\n",
                log.replace("dirname(__DIR__)", "__DIR__")
                    .replace("%s", "prepend")
            ),
        )
        .file("ptest.toml", "")
        .file(
            "tests/bootstrap.php",
            &format!("<?php\n{}\n", log.replace("%s", "bootstrap")),
        );
    let prepend = project.root().join("prepend.php");
    // テストファイルを1つにする(ワーカーが1つだけ起動して作り直され、#[Isolated] のプロセスが1つ起動する)
    let project = project.tests(
        "A",
        &format!(
            "#[Test] function crashes(): void {{ exit(3); }}\n\
             #[Test] function after(): void {{ require_once __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2)); }}\n\
             #[Test, Isolated] function alone(): void {{ require_once __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2)); }}\n{}",
            prepend_setting_test(&prepend.display().to_string())
        ),
    );
    use_auto_prepend(&project, &prepend.display().to_string(), "");
    let toml = fs::read_to_string(project.root().join("ptest.toml")).expect("読める");
    fs::write(
        project.root().join("ptest.toml"),
        format!("{toml}bootstrap = \"tests/bootstrap.php\"\n"),
    )
    .expect("書ける");

    let run = project.coverage();

    assert_eq!(run.summary()["passed"], 3, "{}{}", run.stdout, run.stderr);
    assert_no_prepend_setting_added(&project);
    let text = fs::read_to_string(project.root().join("order.log")).expect("読める");
    let mut by_process: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in text.lines() {
        let (what, pid) = line.split_once(' ').expect("2つの欄");
        by_process
            .entry(pid.to_owned())
            .or_default()
            .push(what.to_owned());
    }
    // 最初のワーカー、作り直したワーカー、#[Isolated] のプロセス
    assert_eq!(by_process.len(), 3, "{text}");
    for (pid, order) in &by_process {
        assert_eq!(
            order,
            &vec!["prepend".to_owned(), "bootstrap".to_owned()],
            "{pid}: {text}"
        );
    }
    assert_eq!(run.covered("T\\A\\after"), vec![place("src/twice.php", 4)]);
    assert_eq!(run.covered("T\\A\\alone"), vec![place("src/twice.php", 4)]);
}

#[test]
fn relative_auto_prepend_file_is_found_through_the_include_path_with_coverage() {
    let project = Project::new()
        .file("src/conf.php", CONF)
        .file(
            "lib/prepend.php",
            "<?php\n$GLOBALS['conf'] = require dirname(__DIR__) . '/src/conf.php';\n$GLOBALS['where'] = __FILE__;\n",
        )
        .tests(
            "A",
            "#[Test] function a(): void { assert_eq(1, ($GLOBALS['conf'])()); assert_eq(realpath(__DIR__ . '/../lib/prepend.php'), $GLOBALS['where']); }\n",
        )
        .tests("S", &prepend_setting_test("prepend.php"));
    let lib = project.root().join("lib");
    use_auto_prepend(
        &project,
        "prepend.php",
        &format!("-d include_path='.:{}'", lib.display()),
    );

    let plain = project.plain();
    let run = project.coverage();

    plain.assert_passed(2);
    run.assert_passed(2);
    assert_no_prepend_setting_added(&project);
    assert_eq!(run.covered("T\\A\\a"), vec![place("src/conf.php", 3)]);
}

#[test]
fn missing_auto_prepend_file_stops_the_run_with_and_without_coverage_with_the_message_of_php() {
    let project = Project::new()
        .file("src/conf.php", CONF)
        .tests("A", "#[Test] function a(): void { assert_true(true); }\n");
    use_auto_prepend(&project, "no-such-prepend.php", "");

    let plain = project.plain();
    let run = project.coverage();

    for run in [&plain, &run] {
        let error = stopped(run);
        let message = error["message"].as_str().expect("文字列");
        assert!(
            message.contains("Failed opening required 'no-such-prepend.php'"),
            "{message}"
        );
    }
    run.assert_no_ptest_paths();
    assert_no_prepend_setting_added(&project);
}
