//! テストが `process_headers()` の値を付けて、同じマシンの php-fpm に送ったリクエストの記録が、同じアプリを
//! `php -S` で動かしたときと同じになる。

use std::collections::BTreeMap;
use std::process::Command;
use std::time::{Duration, Instant};

use crate::fpm::{self, CLIENT, Fpm, Options, STATIC_2};
use crate::problems::NOT_WRITTEN;
use crate::project::{Project, read_tree};
use crate::server_cases::{CONTAINER, ROUTER, ROUTES, start};

/// `/left`、`/right`、どちらも通らない `/none` を、値を付けて呼ぶテスト。
const TESTS: &str = "#[Test]\nfunction left(): void { assert_eq('left', \\Client\\call('/left', \\Ptest\\process_headers())); }\n#[Test]\nfunction right(): void { assert_eq('right', \\Client\\call('/right', \\Ptest\\process_headers())); }\n#[Test]\nfunction none(): void { assert_eq('none', \\Client\\call('/none', \\Ptest\\process_headers())); }\n";

fn project(tests: &str) -> Project {
    Project::new(CONTAINER)
        .file("client.php", CLIENT)
        .file("src/routes.php", ROUTES)
        .file("public/index.php", ROUTER)
        .tests(
            "app",
            &format!("require_once __DIR__ . '/../client.php';\n{tests}"),
        )
}

/// 拡張と `ptest.share` を `php-fpm -d` で渡して起動する。
fn start_fpm(project: &Project, pool: &[&str]) -> Fpm {
    Fpm::start(
        project.root(),
        &Options {
            pool,
            settings: &fpm::instrumented(project.root()),
            ini: None,
        },
    )
}

/// 保存したカバレッジのファイルの中身と、`left()` だけを変えた後に `--affected` が選んだテスト。終わったら、
/// どちらも元に戻す。
fn recorded(project: &Project) -> (Vec<u8>, Vec<String>) {
    let _ignored = std::fs::remove_dir_all(project.root().join(".ptest/coverage"));
    project.ptest(&["run", "--coverage"]).assert_passed(3);
    let saved = read_tree(&project.root().join(".ptest/coverage"));
    assert!(!saved.is_empty());
    let (old, new) = ("return 'left';", "return 'le' . 'ft';");
    project.edit("src/routes.php", old, new);
    let run = project.ptest(&["run", "--affected", "--verbose"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    project.edit("src/routes.php", new, old);
    (saved, run.ran())
}

#[test]
fn coverage_and_affected_are_the_same_as_php_s_in_every_kind_of_pool() {
    if !fpm::available() {
        return;
    }
    let project = project(TESTS);
    let server = start(&project, Some(2));
    let expected = recorded(&project);
    drop(server);
    assert_eq!(expected.1, ["T\\app\\left"]);

    for pool in [
        STATIC_2,
        &[
            "pm = dynamic",
            "pm.max_children = 4",
            "pm.start_servers = 1",
            "pm.min_spare_servers = 1",
            "pm.max_spare_servers = 2",
        ],
        &["pm = ondemand", "pm.max_children = 2"],
        // リクエスト1つごとに、プロセスが入れ替わる
        &["pm = static", "pm.max_children = 2", "pm.max_requests = 1"],
    ] {
        let _fpm = start_fpm(&project, pool);
        assert_eq!(recorded(&project), expected, "{pool:?}");
    }
}

#[test]
fn settings_in_an_ini_file_of_php_work_as_those_on_the_command_line() {
    if !fpm::available() {
        return;
    }
    let project = project(TESTS);
    let server = start(&project, Some(2));
    let expected = recorded(&project);
    drop(server);

    let _fpm = Fpm::start(
        project.root(),
        &Options {
            pool: STATIC_2,
            settings: &[],
            ini: Some(&fpm::instrumented(project.root()).join("\n")),
        },
    );

    assert_eq!(recorded(&project), expected);
}

#[test]
fn a_request_is_recorded_when_variables_order_leaves_the_server_variables_empty() {
    if !fpm::available() {
        return;
    }
    let project = project(
        "#[Test]\nfunction left(): void { assert_eq('left0', \\Client\\call('/left', \\Ptest\\process_headers())); }\n",
    )
    .file(
        "public/index.php",
        "<?php\nrequire __DIR__ . '/../src/routes.php';\necho \\App\\left(), count($_SERVER);\n",
    );
    let mut settings = fpm::instrumented(project.root());
    settings.push("variables_order=GPC".to_owned());
    let _fpm = Fpm::start(
        project.root(),
        &Options {
            pool: STATIC_2,
            settings: &settings,
            ini: None,
        },
    );

    project.ptest(&["run", "--coverage"]).assert_passed(1);

    assert_eq!(
        project.saved_lines("T\\app\\left", "src/routes.php"),
        [6, 7, 18, 19]
    );
}

#[test]
fn a_request_to_php_fpm_without_the_extension_or_the_share_stops_the_run() {
    if !fpm::available() {
        return;
    }
    let project = project(TESTS);
    for settings in [
        vec![fpm::share(&project.root().join(".ptest/share/web"))],
        vec![fpm::extension()],
    ] {
        let _fpm = Fpm::start(
            project.root(),
            &Options {
                pool: STATIC_2,
                settings: &settings,
                ini: None,
            },
        );

        project.ptest(&["run"]).assert_passed(3);
        for mode in ["--coverage", "--affected"] {
            let run = project.ptest(&["run", mode, "--verbose"]);
            run.assert_stopped("process");
            assert_eq!(run.ran(), Vec::<String>::new(), "{settings:?} {mode}");
        }
    }
}

/// サーバーからの応答の全体(ヘッダーと本文)。`headers` は、送る `X-Ptest` の値。
fn response(project: &Project, path: &str, value: Option<&str>) -> String {
    let headers = value.map_or("[]".to_owned(), |v| format!("['X-Ptest' => '{v}']"));
    let output = Command::new("php")
        .args([
            "-r",
            &format!("require 'client.php'; echo \\Client\\raw('{path}', {headers});"),
        ])
        .env("XDEBUG_MODE", "off")
        .current_dir(project.root())
        .output()
        .expect("php を起動できる");
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).expect("UTF-8")
}

/// `web` のサーバーの書き出しの、`.ptest/share/` からの相対パス。
fn outputs(shared: &BTreeMap<String, Vec<u8>>) -> Vec<&String> {
    shared
        .keys()
        .filter(|p| p.starts_with("web/") && p.ends_with(".out"))
        .collect()
}

#[test]
fn a_plain_run_changes_neither_the_responses_nor_the_share() {
    if !fpm::available() {
        return;
    }
    // 計装する実行で受け取った値を残し、計装しない実行と、実行の外で送り直す
    let project = project(
        "#[Test]\nfunction left(): void {\n    $headers = \\Ptest\\process_headers();\n    if ($headers !== []) {\n        file_put_contents(getcwd() . '/value', $headers['X-Ptest']);\n    } else {\n        file_put_contents(getcwd() . '/plain', \\Client\\raw('/visible', []));\n    }\n    assert_eq('left', \\Client\\call('/left', $headers));\n}\n",
    );
    let bare = Fpm::start(
        project.root(),
        &Options {
            pool: &["pm = static", "pm.max_children = 1"],
            settings: &[],
            ini: None,
        },
    );
    let expected = response(&project, "/visible", None);
    assert!(expected.ends_with("hidden"), "{expected}");
    drop(bare);

    // プロセス1つのプールで、計装済みコードをコンパイルしたプロセスに、計装しないリクエストも届ける
    let _fpm = start_fpm(&project, &["pm = static", "pm.max_children = 1"]);
    project.ptest(&["run", "--coverage"]).assert_passed(1);
    let value = std::fs::read_to_string(project.root().join("value")).expect("テストが書いた");
    let shared = project.shared();

    project.ptest(&["run"]).assert_passed(1);
    let plain = std::fs::read_to_string(project.root().join("plain")).expect("テストが書いた");

    assert_eq!(plain, expected);
    assert_eq!(response(&project, "/visible", Some(&value)), expected);
    assert_eq!(project.shared(), shared);
    assert_eq!(outputs(&shared), Vec::<&String>::new());
}

/// 設定の誤りの原因。
#[derive(Clone, Copy)]
enum Cause {
    OnlyInThePool,
    NotWritable,
}

impl Cause {
    /// この原因のログの行と案内にだけある語。
    fn words(self) -> &'static str {
        match self {
            Cause::OnlyInThePool => "pool configuration",
            Cause::NotWritable => "write to",
        }
    }
}

/// プロセス1つの php-fpm が、ここまでに処理したリクエストで php のログに出したもの。プロセスの出力は php-fpm の
/// マスターが順に写すので、`/log` のリクエストで目印を出させ、それが写されるまで待つ。
fn log_so_far(project: &Project, fpm: &Fpm) -> String {
    let mark = format!("mark-{}-end", fpm.stderr().len());
    response(project, &format!("/log?mark={mark}"), None);
    let started = Instant::now();
    loop {
        let log = fpm.stderr();
        if log.contains(&mark) {
            return log;
        }
        assert!(started.elapsed() < Duration::from_secs(10), "{log}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// `ptest.share` を使えない php-fpm(プロセス1つ)で、`--coverage` の実行が止まって2つの原因を案内し、php-fpm の
/// 標準エラー出力(php のログ)に、値の付いたリクエストを受けたときだけ、プロセスごとに1回だけ、`cause` の原因が
/// 出る。応答は変わらない。
fn tells_the_setup_mistake_once(project: &Project, fpm: &Fpm, cause: Cause) {
    let told = || {
        let log = log_so_far(project, fpm);
        let count = |cause: Cause| log.lines().filter(|l| l.contains(cause.words())).count();
        let other = match cause {
            Cause::OnlyInThePool => Cause::NotWritable,
            Cause::NotWritable => Cause::OnlyInThePool,
        };
        assert_eq!(count(other), 0, "{log}");
        count(cause)
    };
    let untagged = response(project, "/left", None);
    assert!(untagged.ends_with("left"), "{untagged}");
    assert_eq!(told(), 0, "{}", fpm.stderr());

    let run = project.ptest(&["run", "--coverage"]);

    run.assert_stopped("process");
    assert!(
        run.stdout.contains(Cause::OnlyInThePool.words())
            && run.stdout.contains(Cause::NotWritable.words()),
        "{}",
        run.stdout
    );
    let in_the_run = std::fs::read_to_string(project.root().join("raw")).expect("テストが書いた");
    assert_eq!(in_the_run, untagged);
    for _ in 0..2 {
        assert_eq!(response(project, "/left", Some("value-1")), untagged);
    }
    assert_eq!(told(), 1, "{}", fpm.stderr());
}

/// [`KEEPS_THE_RESPONSE`] のテストと、`/log` で php のログに目印を出すサーバー。
fn keeping_the_response() -> Project {
    project(KEEPS_THE_RESPONSE).file(
        "public/index.php",
        &ROUTER.replace(
            "    default => 'none',\n",
            "    '/log' => error_log($_GET['mark']),\n    default => 'none',\n",
        ),
    )
}

/// 受け取った応答の全体を `raw` に残すテスト。
const KEEPS_THE_RESPONSE: &str = "#[Test]\nfunction left(): void {\n    file_put_contents(getcwd() . '/raw', \\Client\\raw('/left', \\Ptest\\process_headers()));\n    assert_true(true);\n}\n";

#[test]
fn a_share_set_only_in_the_pool_is_told_once_in_the_log_and_in_the_guidance() {
    if !fpm::available() {
        return;
    }
    let project = keeping_the_response();
    let pool = format!(
        "php_admin_value[ptest.share] = {}",
        project.root().join(".ptest/share/web").display()
    );
    let fpm = Fpm::start(
        project.root(),
        &Options {
            pool: &["pm = static", "pm.max_children = 1", &pool],
            settings: &[fpm::extension()],
            ini: None,
        },
    );

    tells_the_setup_mistake_once(&project, &fpm, Cause::OnlyInThePool);
}

#[test]
fn a_share_in_the_pool_has_no_effect_when_php_fpm_started_with_another() {
    if !fpm::available() {
        return;
    }
    let project = project(TESTS);
    let other = project.root().join("other");
    std::fs::create_dir(&other).expect("ディレクトリを作れる");
    let pool = format!("php_admin_value[ptest.share] = {}", other.display());
    let _fpm = start_fpm(&project, &["pm = static", "pm.max_children = 2", &pool]);

    project.ptest(&["run", "--coverage"]).assert_passed(3);

    assert!(
        !project
            .saved_lines("T\\app\\left", "src/routes.php")
            .is_empty()
    );
}

/// ptest は置き場に書けるが、php-fpm は権限が `mode` のディレクトリから、置き場の対応表へのリンクを読むだけにする。
fn a_share_with_the_permissions_is_told_once(mode: u32) {
    if !fpm::available() {
        return;
    }
    let project = keeping_the_response();
    let locked = project.root().join("locked");
    std::fs::create_dir(&locked).expect("ディレクトリを作れる");
    std::os::unix::fs::symlink(
        project.root().join(".ptest/share/web/map"),
        locked.join("map"),
    )
    .expect("リンクを作れる");
    let set_mode = |mode: u32| {
        std::fs::set_permissions(&locked, std::os::unix::fs::PermissionsExt::from_mode(mode))
            .expect("権限を変えられる");
    };
    set_mode(mode);
    let mut pool = vec!["pm = static", "pm.max_children = 1"];
    if fpm::is_root() {
        // root のプロセスは権限に関係なく書けるので、プールを別の利用者で動かし、プロジェクトのファイルを
        // 読めるようにする(一時ディレクトリは、作った利用者しか入れない)
        pool.push("user = nobody");
        let above = project.root().parent().expect("一時ディレクトリの下にある");
        std::fs::set_permissions(above, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .expect("権限を変えられる");
    }
    let fpm = Fpm::start(
        project.root(),
        &Options {
            pool: &pool,
            settings: &[fpm::extension(), fpm::share(&locked)],
            ini: None,
        },
    );

    tells_the_setup_mistake_once(&project, &fpm, Cause::NotWritable);
    // 一時ディレクトリを消せるように戻す
    set_mode(0o755);
}

#[test]
fn a_share_the_pool_cannot_write_to_is_told_once_in_the_log_and_in_the_guidance() {
    a_share_with_the_permissions_is_told_once(0o555);
}

#[test]
fn a_share_the_pool_cannot_enter_is_told_once_in_the_log_and_in_the_guidance() {
    a_share_with_the_permissions_is_told_once(0o000);
}

/// 記録を待つ間に、値を付けたリクエストの記録の書き込みが、空きの無いファイルシステムで失敗する。1つの tmpfs を
/// 満杯にするので、条件ごとのテストに分けずに、順に確かめる。
#[test]
fn a_record_php_fpm_cannot_write_for_want_of_space_is_named_as_the_cause() {
    if !fpm::available() {
        return;
    }
    let Some(small) = fpm::small_tmpfs() else {
        return;
    };
    let kept = tempfile::tempdir().expect("一時ディレクトリを作れる");
    let many: String = (0..3000).map(|n| format!("    $a = {n};\n")).collect();
    for (free, finish, log) in [
        // 1バイトも書けない
        (0, "", "catch_workers_output = yes"),
        // 記録の始めの1ページだけを書ける。応答を返した後なので、php のログもどこにも出ない
        (
            4096,
            "fastcgi_finish_request();\n",
            "catch_workers_output = no",
        ),
    ] {
        let raw = kept.path().join("raw");
        let left = kept.path().join("left");
        let project = Project::under(&small, CONTAINER)
            .file("client.php", CLIENT)
            .file(
                "src/many.php",
                &format!("<?php\nnamespace App;\n\nfunction many(): string\n{{\n{many}    return 'many';\n}}\n"),
            )
            .file(
                "public/index.php",
                &format!("<?php\nrequire __DIR__ . '/../src/many.php';\necho \\App\\many();\n{finish}"),
            )
            .tests(
                "app",
                &format!(
                    "require_once __DIR__ . '/../client.php';\n#[Test]\nfunction many(): void {{\n    $headers = \\Ptest\\process_headers();\n    if ($headers !== []) {{\n        $file = fopen(getcwd() . '/filler', 'w');\n        for ($written = 0; $written < {max} && @fwrite($file, str_repeat('x', 4096)) === 4096; $written += 4096) {{\n        }}\n        ftruncate($file, fstat($file)['size'] - {free});\n        fclose($file);\n        clearstatcache();\n        file_put_contents('{}', disk_free_space(getcwd()));\n    }}\n    file_put_contents('{}', \\Client\\raw('/', $headers));\n    assert_true(true);\n}}\n",
                    left.display(),
                    raw.display(),
                    max = fpm::SMALL_TMPFS_MAX
                ),
            );
        let mut pool = STATIC_2.to_vec();
        pool.push(log);
        let fpm = start_fpm(&project, &pool);
        project.ptest(&["run"]).assert_passed(1);
        let expected = std::fs::read(&raw).expect("テストが書いた");

        let run = project.ptest(&["run", "--coverage"]);

        run.assert_stopped("process");
        assert!(run.stdout.contains(NOT_WRITTEN), "{log}: {}", run.stdout);
        assert_eq!(std::fs::read(&raw).expect("テストが書いた"), expected);
        assert_eq!(
            std::fs::read_to_string(&left).expect("テストが書いた"),
            free.to_string()
        );
        drop(fpm);
    }
}
