use super::*;

/// `add()` の mutant が killed になり、準備ファイルが `server` への接続を開いたままにするプロジェクト。
/// テストを実行した子は、目印 `child-<pid>` を作る。
fn connecting_project(server: &Server, config: &str) -> Project {
    source_project("arith", ARITH)
        .file(
            "tests/bootstrap.php",
            &format!(
                "<?php\nfile_put_contents(getenv('MARKS') . '/bootstrap-' . getmypid() . '-' . uniqid(), '');\nrequire __DIR__ . '/../src/arith.php';\n$GLOBALS['conn'] = stream_socket_client('tcp://{}');\n",
                server.address()
            ),
        )
        .file(
            "ptest.toml",
            &format!("bootstrap = \"tests/bootstrap.php\"\n{config}"),
        )
        .tests(
            "Conn",
            &format!("#[Test]\nfunction adds(): void {{ {MARK_CHILD} assert_eq(5, \\add(2, 3)); }}\n"),
        )
}

#[test]
fn a_connection_the_bootstrap_leaves_open_neither_stops_the_run_nor_is_told_about() {
    let server = Server::new();
    let project = connecting_project(&server, "");
    let run = project.mutate(&["src/arith.php", "--verbose"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert!(run.of_type("error").is_empty(), "{}", run.stdout);
    assert!(run.of_type("notice").is_empty(), "{}", run.stdout);
    assert_eq!(run.summary()["killed"], 1, "{}", run.stdout);
}

#[test]
fn a_connection_opened_in_setup_and_closed_in_cleanup_does_not_stop_the_run() {
    let server = Server::new();
    let project = source_project("arith", ARITH).tests(
        "Conn",
        &format!(
            "#[BeforeEach]\nfunction open(): void {{ $c = stream_socket_client('tcp://{}'); \\Ptest\\cleanup(function () use ($c) {{ fclose($c); }}); }}\n\
             #[Test]\nfunction adds(): void {{ assert_eq(5, \\add(2, 3)); }}\n",
            server.address()
        ),
    );
    let run = project.mutate(&["src/arith.php"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
}

#[test]
fn a_file_the_bootstrap_leaves_open_does_not_stop_the_run() {
    let project = source_project("arith", ARITH)
        .file(
            "tests/bootstrap.php",
            "<?php\nrequire __DIR__ . '/../src/arith.php';\n$GLOBALS['db'] = new \\PDO('sqlite:' . getenv('MARKS') . '/db.sqlite');\n$GLOBALS['log'] = fopen(getenv('MARKS') . '/log', 'a');\n",
        )
        .tests(
            "Files",
            "#[Test]\nfunction adds(): void { assert_eq(5, \\add(2, 3)); }\n",
        );
    let run = project.mutate(&["src/arith.php"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
}

#[test]
fn a_parent_with_a_connection_its_bootstrap_left_open_is_started_again_after_a_child_crashes() {
    let server = Server::new();
    let project = crashing_project(&server, true, "");
    let run = project.mutate(&["--workers", "1", "--verbose"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert!(run.of_type("notice").is_empty(), "{}", run.stdout);
    assert!(run.of_type("error").is_empty(), "{}", run.stdout);
    assert_eq!(
        run.mutant_of("step")["killed_kind"],
        "crash",
        "{}",
        run.stdout
    );
    assert!(
        marks_named(&project, "bootstrap-").len() > 1,
        "{}",
        run.stderr
    );
}

#[test]
fn a_parent_without_open_connections_is_not_started_again_after_a_child_crashes() {
    let server = Server::new();
    let project = crashing_project(&server, false, "");
    let run = project.mutate(&["--workers", "1", "--verbose"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(
        run.mutant_of("step")["killed_kind"],
        "crash",
        "{}",
        run.stdout
    );
    assert_eq!(
        marks_named(&project, "bootstrap-").len(),
        1,
        "{}",
        run.stderr
    );
}

#[test]
fn a_parent_with_a_connection_a_test_left_open_is_started_again_after_a_child_crashes() {
    let server = Server::new();
    let open = format!(
        "if (!isset($GLOBALS['conn'])) {{ $GLOBALS['conn'] = stream_socket_client('tcp://{}'); }}",
        server.address()
    );
    let project = crashing_project(&server, false, &open);
    let run = project.mutate(&["--workers", "1", "--verbose"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(
        run.mutant_of("step")["killed_kind"],
        "crash",
        "{}",
        run.stdout
    );
    assert!(
        marks_named(&project, "bootstrap-").len() > 1,
        "{}",
        run.stderr
    );
}

#[test]
fn allow_inherited_connections_is_an_unknown_item_like_any_other() {
    for item in ["allow_inherited_connections = true\n", "bogus = true\n"] {
        let run = weak_project()
            .file(
                "ptest.toml",
                &format!("bootstrap = \"tests/bootstrap.php\"\n{item}"),
            )
            .mutate(&[]);
        run.assert_error("config");
        let message = run.of_type("error")[0]["message"].as_str().expect("文字列");
        assert!(message.contains("unknown key"), "{item}: {message}");
    }
}
