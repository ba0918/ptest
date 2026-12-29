//! 起動、終わり方、応える範囲、結果の読み直し。

use super::*;
use std::net::TcpListener;

#[test]
fn it_prints_the_url_and_how_to_stop_and_serves_the_list_there() {
    let project = gate();
    let dashboard = project.cover().dashboard();
    assert!(
        dashboard.stop_line.contains("Ctrl-C"),
        "{}",
        dashboard.stop_line
    );

    let response = dashboard.get("/");

    assert_eq!(response.status, 200);
    assert!(
        response.head.contains("Content-Type: text/html"),
        "{}",
        response.head
    );
    Page(response.body).assert_has("gate.php");
}

#[test]
fn it_exits_with_success_on_sigint_and_sigterm() {
    let project = gate();
    project.cover();
    for signal in ["INT", "TERM"] {
        assert_eq!(project.dashboard().stop(signal), (Some(0), String::new()));
    }
}

#[test]
fn a_signal_before_the_url_is_printed_also_exits_with_success() {
    let project = gate();
    project.cover();
    // 起動の途中で待たせておく php
    project.write("slow-php", "#!/bin/sh\n: > \"$0.started\"\nexec sleep 5\n");
    let php = project.root.join("slow-php");
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    fs::set_permissions(&php, mode).expect("実行できるようにする");
    project.write("ptest.toml", format!("php = \"{}\"\n", php.display()));
    let started = project.root.join("slow-php.started");
    for signal in ["INT", "TERM"] {
        let child = project
            .command(&["dashboard"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("ptest を起動できる");
        let dashboard = Dashboard::of(child);
        let waiting = Instant::now();
        while !started.exists() {
            assert!(
                waiting.elapsed() < Duration::from_secs(20),
                "php を起動しない"
            );
            std::thread::sleep(Duration::from_millis(5));
        }

        assert_eq!(dashboard.stop(signal), (Some(0), String::new()), "{signal}");

        fs::remove_file(&started).expect("消せる");
    }
}

#[test]
fn port_selects_the_port_and_a_port_in_use_is_an_error_without_a_fallback() {
    let project = gate();
    project.cover();
    let taken = TcpListener::bind("127.0.0.1:0").expect("待ち受けられる");
    let port = taken.local_addr().expect("番号がある").port().to_string();

    let run = project.run(&["dashboard", "--port", &port]);

    assert_eq!((run.code, run.stdout.as_str()), (Some(2), ""));
    assert!(run.stderr.starts_with("error["), "{}", run.stderr);
    assert!(run.stderr.contains(&port), "{}", run.stderr);

    drop(taken);
    let dashboard = project.dashboard_with(&["--port", &port]);
    assert_eq!(dashboard.port.to_string(), port);
    assert_eq!(dashboard.get("/").status, 200);
}

#[test]
fn arguments_it_does_not_have_are_usage_errors() {
    let project = gate();
    project.cover();
    for args in [
        &["--port", "abc"][..],
        &["--port", "70000"],
        &["--port", "0"],
        &["--port", "-1"],
        &["--port"],
        &["--format", "jsonl"],
        &["--filter", "x"],
        &["src"],
    ] {
        let run = project.run(&[&["dashboard"], args].concat());
        assert_eq!(run.code, Some(2), "{args:?}");
        // 形式の指定は、引数の誤りの出し方にだけ効く(他のサブコマンドと同じ)
        assert!(
            run.stderr.starts_with("error[usage]") || run.stdout.contains("\"kind\":\"usage\""),
            "{args:?} {}{}",
            run.stdout,
            run.stderr
        );
    }
}

#[test]
fn errors_before_the_start_are_the_ones_of_ptest_coverage() {
    let project = gate();
    let none = project.run(&["dashboard"]);
    assert_eq!((none.code, none.stdout.as_str()), (Some(2), ""));
    assert!(
        none.stderr.starts_with("error[no_coverage]"),
        "{}",
        none.stderr
    );

    project.cover();
    project.write("src/broken.php", "<?php\nfunction (");
    let run = project.run(&["dashboard"]);
    assert_eq!((run.code, run.stdout.as_str()), (Some(2), ""));
    assert_eq!(run.stderr, project.run(&["coverage", "src"]).stderr);
}

#[test]
fn it_needs_no_extension_and_the_missing_extension_message_says_so() {
    let project = gate();
    project.cover();
    project.write("ptest.toml", "php = \"php\"\n");

    let mutate = project.run(&["mutate"]);
    assert_eq!(mutate.code, Some(2));
    assert!(
        mutate
            .stderr
            .contains("ptest list, ptest coverage and ptest dashboard work without the extension."),
        "{}",
        mutate.stderr
    );

    assert_eq!(project.dashboard().get("/").status, 200);
}

#[test]
fn it_answers_only_requests_whose_host_is_the_address_it_listens_on() {
    let project = gate();
    let dashboard = project.cover().dashboard();
    let port = dashboard.port;
    for target in ["/", "/file?path=src/gate.php", "/style.css", "/nothing"] {
        for host in [
            String::new(),
            "Host: example.com\r\n".to_owned(),
            format!("Host: example.com:{port}\r\n"),
            "Host: 127.0.0.1\r\n".to_owned(),
            format!("Host: 127.0.0.1:{}\r\n", port ^ 1),
            format!("Host: 127.0.0.1:{port}\r\nHost: example.com\r\n"),
        ] {
            let response = dashboard.request(&format!("GET {target} HTTP/1.1\r\n{host}\r\n"));
            assert_eq!(
                (response.status, response.body.as_str()),
                (403, ""),
                "{target} {host}"
            );
        }
    }
    for host in [format!("LOCALHOST:{port}"), format!("127.0.0.1:{port}")] {
        let response = dashboard.request(&format!("GET / HTTP/1.1\r\nhost: {host}\r\n\r\n"));
        assert_eq!(response.status, 200, "{host}");
    }
}

/// `head` を送り、`ends` ならそこで送るのを終えたときの応答。
fn answer_to(dashboard: &Dashboard, head: &str, ends: bool) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", dashboard.port)).expect("つながる");
    stream.write_all(head.as_bytes()).expect("書ける");
    if ends {
        stream
            .shutdown(std::net::Shutdown::Write)
            .expect("送るのを終えられる");
    }
    let mut answer = String::new();
    stream.read_to_string(&mut answer).expect("応答を読める");
    answer
}

#[test]
fn a_request_without_a_complete_header_block_of_a_limited_size_gets_no_page() {
    let project = gate();
    let dashboard = project.cover().dashboard();
    let start = format!(
        "GET /file?path=src/gate.php HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n",
        dashboard.port
    );
    let long = format!("X-Long: {}\r\n", "a".repeat(40 * 1024));

    for (head, ends, status) in [
        (start.clone(), true, "400"),
        (format!("{start}Accept: text"), true, "400"),
        (format!("{start}{long}"), false, "431"),
        (format!("{start}{long}\r\n"), false, "431"),
        (
            format!("{start}{long}Host: example.com\r\n\r\n"),
            false,
            "431",
        ),
        (
            "GET /file?path=src/gate.php HTTP/1.1\r\n".to_owned(),
            true,
            "403",
        ),
    ] {
        let answer = answer_to(&dashboard, &head, ends);
        assert!(
            answer.starts_with(&format!("HTTP/1.1 {status} ")),
            "{head:.120}\n{answer:.200}"
        );
        assert!(answer.ends_with("\r\n\r\n"), "{answer:.200}");
    }
}

#[test]
fn it_listens_only_on_the_loopback_address() {
    let project = gate();
    let dashboard = project.cover().dashboard();

    let listening: Vec<String> = ["/proc/net/tcp", "/proc/net/tcp6"]
        .iter()
        .filter_map(|table| fs::read_to_string(table).ok())
        .flat_map(|table| {
            let port = format!(":{:04X}", dashboard.port);
            table
                .lines()
                .map(|line| {
                    line.split_whitespace()
                        .map(str::to_owned)
                        .collect::<Vec<_>>()
                })
                .filter(|cells| cells.len() > 3 && cells[3] == "0A" && cells[1].ends_with(&port))
                .map(|cells| cells[1].clone())
                .collect::<Vec<_>>()
        })
        .collect();

    assert_eq!(listening, [format!("0100007F:{:04X}", dashboard.port)]);
}

#[test]
fn only_files_that_are_instrumented_now_are_served() {
    let project = gate()
        .file("ptest.toml", "sources_exclude = [\"src/hidden\"]\n")
        .file(".env", "SECRET=1\n")
        .file(
            "src/hidden/a.php",
            "<?php\nfunction hidden_secret() { return 1; }\n",
        )
        .file("src/notes.txt", "SECRET\n")
        .file(
            "src/gone.php",
            "<?php\nfunction gone_secret() { return 1; }\n",
        );
    project.cover();
    let dashboard = project.dashboard();
    assert_eq!(dashboard.get("/file?path=src/gone.php").status, 200);
    fs::remove_file(project.root.join("src/gone.php")).expect("消せる");

    let absolute = project.root.join(".env").display().to_string();
    for path in [
        ".env",
        "src/../.env",
        "src/../src/gate.php",
        "./src/gate.php",
        "/src/gate.php",
        "src%2F..%2F.env",
        "src%252Fgate.php",
        &absolute,
        "src/hidden/a.php",
        "src/notes.txt",
        "src/gone.php",
        "tests/Gate.php",
        "src",
        "",
    ] {
        for target in [
            format!("/file?path={path}"),
            format!("/detail?path={path}&line=1"),
        ] {
            let response = dashboard.get(&target);
            assert_eq!(response.status, 404, "{target}");
            assert!(!response.body.contains("SECRET"), "{target}");
            assert!(!response.body.contains("_secret"), "{target}");
        }
    }
    for target in [
        "/.env",
        "/../.env",
        "/src/gate.php",
        "/file",
        "/?dir=src/hidden",
        "/?dir=..",
    ] {
        assert_eq!(dashboard.get(target).status, 404, "{target}");
    }
}

#[test]
fn a_file_excluded_through_another_name_after_the_start_is_no_longer_served() {
    let (file, detail) = ("/file?path=src/b.php", "/detail?path=src/b.php&line=2");
    for pattern in ["src/legacy.inc", "src/**/*.inc"] {
        let project = gate()
            .file("ptest.toml", format!("sources_exclude = [\"{pattern}\"]\n"))
            .file("src/b.php", "<?php\nfunction b() { return 1; }\n");
        project.cover();
        // 書いた直後のファイルは変わったものとして扱うので、結果を使い回すようになるまで待つ
        std::thread::sleep(Duration::from_millis(150));
        let dashboard = project.dashboard();
        let alias = project.root.join("src/legacy.inc");
        for order in [[detail, file], [file, detail]] {
            dashboard.page("/").assert_has("b.php");
            for target in order {
                assert_eq!(dashboard.get(target).status, 200, "{pattern} {target}");
            }

            std::os::unix::fs::symlink("b.php", &alias).expect("リンクを作れる");

            for target in order {
                assert_eq!(dashboard.get(target).status, 404, "{pattern} {target}");
            }
            dashboard.page("/").assert_lacks("b.php");
            fs::remove_file(&alias).expect("消せる");
        }
        assert_eq!(dashboard.get(detail).status, 200, "{pattern}");
    }
}

#[test]
fn a_link_to_a_directory_pointed_at_a_source_after_the_start_excludes_it() {
    let link = |to: &str, at: &Path| std::os::unix::fs::symlink(to, at).expect("リンクを作れる");
    // `sources` の外の、向きを変えるリンクと、その前と後の先
    for (first, turned, before, after) in [
        ("../alias", "alias", "outside/dir", "src/b.php"),
        // リンクの先のリンク
        ("../outside/two", "outside/three", "dir", "../src/b.php"),
        // 途中のディレクトリがリンクで、その先に、ソースと同じ名前のディレクトリがある
        ("../via/b.php", "via", "outside/v", "src"),
    ] {
        let project = gate()
            .file("ptest.toml", "sources_exclude = [\"src/**/*.inc\"]\n")
            .file("src/b.php", "<?php\nfunction b() { return 1; }\n")
            .file("outside/dir/keep.txt", "")
            .file("outside/v/b.php/keep.txt", "");
        link("three", &project.root.join("outside/two"));
        let turned = project.root.join(turned);
        link(before, &turned);
        link(first, &project.root.join("src/legacy.inc"));
        project.cover();
        // 書いた直後のファイルは変わったものとして扱うので、結果を使い回すようになるまで待つ
        std::thread::sleep(Duration::from_millis(150));
        let dashboard = project.dashboard();
        let targets = ["/detail?path=src/b.php&line=2", "/file?path=src/b.php"];
        for target in targets {
            assert_eq!(dashboard.get(target).status, 200, "{first} {target}");
        }

        fs::remove_file(&turned).expect("消せる");
        link(after, &turned);

        for target in targets {
            assert_eq!(dashboard.get(target).status, 404, "{first} {target}");
        }
        dashboard.page("/").assert_lacks("b.php");
    }
}

#[test]
fn a_directory_dated_in_the_future_does_not_hide_a_new_exclusion() {
    let project = gate()
        .file("ptest.toml", "sources_exclude = [\"src/**/*.inc\"]\n")
        .file("src/b.php", "<?php\nfunction b() { return 1; }\n");
    project.cover();
    let sub = project.root.join("src");
    let tomorrow = SystemTime::now() + Duration::from_secs(86400);
    let date = || {
        let dir = fs::File::open(&sub).expect("開ける");
        dir.set_modified(tomorrow).expect("時刻を変えられる");
    };
    date();
    // 書いた直後のファイルは変わったものとして扱うので、結果を使い回すようになるまで待つ
    std::thread::sleep(Duration::from_millis(150));
    let dashboard = project.dashboard();
    let targets = ["/detail?path=src/b.php&line=2", "/file?path=src/b.php"];
    for target in targets {
        assert_eq!(dashboard.get(target).status, 200, "{target}");
    }

    std::os::unix::fs::symlink("b.php", sub.join("legacy.inc")).expect("リンクを作れる");
    date();

    for target in targets {
        assert_eq!(dashboard.get(target).status, 404, "{target}");
    }
}

/// ページを作っている間に、決まった所で `php` を止められるプロジェクト。止めるためのファイルは、プロジェクトの
/// ディレクトリの状態を変えないように、外に置く。
struct Held {
    project: Project,
    control: tempfile::TempDir,
}

impl Held {
    fn new(source: &str, text: &str) -> Held {
        let held = Held {
            project: gate().file(source, text),
            control: tempfile::tempdir().expect("一時ディレクトリを作れる"),
        };
        let php = held.project.root.join("held-php");
        // `hold-1` がある間に呼ばれたら、それが無くなるまで待つ。`hold-2` も同じ
        held.project.write(
            "held-php",
            format!(
                "#!/bin/sh\nfor n in 1 2; do\n  if [ -e \"{control}/hold-$n\" ]; then\n    \
                 : > \"{control}/held-$n\"\n    while [ -e \"{control}/hold-$n\" ]; do sleep 0.01; done\n    \
                 break\n  fi\ndone\nexec \"{php}\" \"$@\"\n",
                control = held.control.path().display(),
                php = fixture("php-with-ptest").display(),
            ),
        );
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
        fs::set_permissions(&php, mode).expect("実行できるようにする");
        held.project.write(
            "ptest.toml",
            format!(
                "php = \"{}\"\nsources_exclude = [\"src/*.inc\"]\n",
                php.display()
            ),
        );
        held
    }

    /// 次のリクエストでページを作り直させ、ソースを探す前に `before` を、探して読んだ後の `php -l` の前に `after` を
    /// 行う。
    fn build(&self, dashboard: &Dashboard, before: impl FnOnce(), after: impl FnOnce()) {
        let other = "<?php\nfunction other() { return 1; }\n";
        self.project.write("src/other.php", other);
        std::thread::sleep(Duration::from_millis(150));
        let at = |name: &str| self.control.path().join(name);
        let wait_for = |path: &Path| {
            let waiting = Instant::now();
            while !path.exists() {
                assert!(
                    waiting.elapsed() < Duration::from_secs(20),
                    "php を起動しない"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        fs::write(at("hold-1"), "").expect("書ける");
        std::thread::scope(|scope| {
            let request = scope.spawn(|| dashboard.get("/"));
            wait_for(&at("held-1"));
            before();
            fs::write(at("hold-2"), "").expect("書ける");
            fs::remove_file(at("hold-1")).expect("消せる");
            wait_for(&at("held-2"));
            after();
            fs::remove_file(at("hold-2")).expect("消せる");
            request.join().expect("応答がある");
        });
    }
}

#[test]
fn a_change_undone_while_the_page_was_being_made_does_not_stay_in_it() {
    // ページを作る間に移すものと、移す先と、元に戻した後の `src/sub/b.php` の応答
    for (from, to, status) in [
        ("src/sub", "aside", 200),
        ("src/legacy.inc", "aside", 404),
        ("aside.inc", "src/legacy.inc", 200),
    ] {
        let held = Held::new("src/sub/b.php", "<?php\nfunction b() { return 1; }\n");
        let project = &held.project;
        let at = |name: &str| project.root.join(name);
        if from.ends_with(".inc") {
            std::os::unix::fs::symlink(at("src/sub/b.php"), at(from)).expect("リンクを作れる");
        }
        project.cover();
        let dashboard = project.dashboard();

        held.build(
            &dashboard,
            || fs::rename(at(from), at(to)).expect("移せる"),
            || fs::rename(at(to), at(from)).expect("戻せる"),
        );

        for target in [
            "/file?path=src/sub/b.php",
            "/detail?path=src/sub/b.php&line=2",
        ] {
            assert_eq!(dashboard.get(target).status, status, "{from} {target}");
        }
    }
}

#[test]
fn a_source_broken_only_while_php_compiled_it_is_shown_again_once_restored() {
    let whole = "<?php\nfunction b() { return 1; }\n";
    let held = Held::new("src/b.php", "<?php\nfunction b() { return 0; }\n");
    let project = &held.project;
    project.cover();
    let dashboard = project.dashboard();

    project.write("src/b.php", whole);
    held.build(
        &dashboard,
        || (),
        || project.write("src/b.php", "<?php\nfunction b() { return 1 }\n"),
    );
    project.write("src/b.php", whole);

    dashboard.page("/").assert_has("b.php");
    assert_eq!(dashboard.get("/file?path=src/b.php").status, 200);
}

#[test]
fn serving_every_kind_of_page_writes_nothing() {
    let project = gate();
    project.cover().mutate(&[]);
    let before = project.contents();

    let dashboard = project.dashboard();
    dashboard.page("/");
    dashboard.file("src/gate.php");
    dashboard.detail("src/gate.php", "line=3");
    assert_eq!(project.contents(), before);

    // 変わったものを作り直すときも、php のバージョンの確認を含めて、何も書かない
    project.write("src/added.php", "<?php\nfunction added() { return 1; }\n");
    let edited = project.contents();
    dashboard.page("/").assert_has("added.php");
    dashboard.stop("INT");
    assert_eq!(project.contents(), edited);
}

#[test]
fn a_reload_shows_newly_covered_lines_and_newly_added_files() {
    let project = gate();
    let dashboard = project.cover().dashboard();
    assert!(dashboard.file("src/gate.php").lines("unc").contains(&6));

    project.replace(
        "tests/Gate.php",
        "'pos', \\gate(1));",
        "'pos', \\gate(1)); assert_eq('neg', \\gate(0));",
    );
    project.write("src/new.php", "<?php\nfunction added() { return 1; }\n");
    project.cover();

    assert!(dashboard.file("src/gate.php").lines("cov").contains(&6));
    dashboard.page("/").assert_has("new.php");
}

#[test]
fn an_error_after_the_start_is_shown_until_it_is_fixed() {
    let project = gate();
    let dashboard = project.cover().dashboard();
    let good = dashboard.file("src/gate.php").0;

    project.replace("src/gate.php", "return $a;", "return $a");
    for target in ["/", "/file?path=src/gate.php"] {
        let page = Page(dashboard.get(target).body);
        page.assert_has("error[syntax]");
        page.assert_has("src/gate.php");
    }
    project.replace("src/gate.php", "return $a", "return $a;");
    assert_eq!(dashboard.file("src/gate.php").0, good);

    let coverage = project.root.join(".ptest/coverage");
    let aside = project.root.join(".ptest/aside");
    fs::rename(&coverage, &aside).expect("移せる");
    Page(dashboard.get("/").body).assert_has("error[no_coverage]");
    fs::rename(&aside, &coverage).expect("移せる");
    assert_eq!(dashboard.file("src/gate.php").0, good);
}

#[test]
fn an_idle_connection_does_not_block_others() {
    let project = gate();
    let dashboard = project.cover().dashboard();
    let _idle = TcpStream::connect(("127.0.0.1", dashboard.port)).expect("つながる");

    assert_eq!(dashboard.get("/").status, 200);
}
