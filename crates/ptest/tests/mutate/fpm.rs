//! php-fpm のサーバー越しのテストの mutant が、プロセスが2つ以上の `php -S` と同じ判定になり、プロセスが1つのときは
//! mutant を実行せずに止まる。

use super::processes::{
    CALC, LOOPING_WHEN_MUTATED, ROUTER, TESTS, answering_first, coverage_of, judge,
    only_values_of_the_current_run_make_a_mutant_active, process_project, replaying_project,
    sending_values_of_others, start_server, values_without_the_token_of_the_run_leave_no_record,
    verdicts,
};
use super::*;
use crate::fpm::{self, CLIENT, Fpm, Options, STATIC_2};
use crate::records::FORGE;

/// `client.php` でサーバーに送る `call_app()`。
const IN_ANY_SERVER: &str = "require_once __DIR__ . '/../client.php';\nfunction call_app(string $name, array $args): mixed {\n    $query = http_build_query(['name' => $name, 'args' => json_encode($args)]);\n    return json_decode(\\Client\\call(\"/call?{$query}\", \\Ptest\\process_headers()), true);\n}\n";

fn calc_project() -> Project {
    process_project("timeout = 20\n")
        .file("client.php", CLIENT)
        .file("src/calc.php", CALC)
        .file("public/index.php", ROUTER)
        .tests("app", &format!("{IN_ANY_SERVER}{TESTS}"))
}

fn start_fpm(project: &Project, pool: &[&str]) -> Fpm {
    start_fpm_with(project, pool, &[])
}

fn start_fpm_with(project: &Project, pool: &[&str], settings: &[&str]) -> Fpm {
    let mut all = fpm::instrumented(project.root());
    all.extend(settings.iter().map(|s| (*s).to_owned()));
    Fpm::start(
        project.root(),
        &Options {
            pool,
            settings: &all,
            ini: None,
        },
    )
}

/// 同じプロジェクトの、プロセスが2つの `php -S` での判定。
fn judged_by_php_s(project: &Project) -> Vec<Value> {
    let _server = start_server(project, Some(2));
    let judged = judge(project);
    assert!(
        judged.iter().any(|m| m["killed_kind"] == "timeout"),
        "{judged:?}"
    );
    judged
}

#[test]
fn verdicts_of_mutants_run_by_php_fpm_are_those_of_php_s() {
    if !fpm::available() {
        return;
    }
    let project = calc_project();
    let expected = judged_by_php_s(&project);

    let _fpm = start_fpm(&project, STATIC_2);

    assert_eq!(judge(&project), expected);
}

#[test]
fn a_time_limit_fixed_by_the_pool_does_not_replace_the_one_of_a_mutant() {
    if !fpm::available() {
        return;
    }
    let project = calc_project();
    let expected = judged_by_php_s(&project);

    // プールの php_admin_value は、アプリの ini_set() では変えられない
    let _fpm = start_fpm(
        &project,
        &[
            "pm = static",
            "pm.max_children = 2",
            "php_admin_value[max_execution_time] = 0",
        ],
    );

    assert_eq!(judge(&project), expected);
}

#[test]
fn a_value_issued_by_an_earlier_run_does_not_change_the_time_limit_fixed_by_the_pool() {
    if !fpm::available() {
        return;
    }
    let project = replaying_project();
    let _fpm = start_fpm(
        &project,
        &[
            "pm = static",
            "pm.max_children = 2",
            "php_admin_value[max_execution_time] = 77",
        ],
    );

    only_values_of_the_current_run_make_a_mutant_active(&project);
}

#[test]
fn a_request_to_php_fpm_without_the_token_of_the_run_leaves_no_record() {
    if !fpm::available() {
        return;
    }
    let project = sending_values_of_others();
    let _fpm = start_fpm(&project, &["pm = static", "pm.max_children = 1"]);

    values_without_the_token_of_the_run_leave_no_record(&project);
}

/// `limit.php` は、mutant を有効にしたリクエストで初めて読み込まれ、次のリクエストでは OPcache から実行される。
#[test]
fn code_opcache_keeps_from_a_request_with_a_mutant_reads_the_time_limit_fixed_by_the_pool_later() {
    if !fpm::available() {
        return;
    }
    let project = replaying_project()
        .file(
            "public/limit.php",
            "<?php\nreturn ini_get('max_execution_time');\n",
        )
        .file(
            "public/index.php",
            "<?php\nrequire __DIR__ . '/../src/plus.php';\n$cached = opcache_is_script_cached(__DIR__ . '/limit.php') ? 'cached' : 'compiled';\necho \\plus(2), ' ', $cached, ' ', require __DIR__ . '/limit.php';\n",
        )
        .tests(
            "replays",
            "#[Test]\nfunction adds(): void {\n    if (getmypid() !== TEST_PARENT_PID) {\n        file_put_contents(getenv('MARKS') . '/served', \\Client\\call('/', \\Ptest\\process_headers()) . \"\\n\" . \\Client\\call('/', []) . \"\\n\", FILE_APPEND);\n    }\n    assert_eq(3, \\plus(2));\n}\n",
        );
    let _fpm = start_fpm(
        &project,
        &[
            "pm = static",
            "pm.max_children = 2",
            "php_admin_value[max_execution_time] = 77",
        ],
    );

    let run = project.mutate(&["src/plus.php", "--workers", "1"]);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    // mutant を有効にした子と、その失敗を確かめる mutant なしの子が、2行ずつ書く
    let served = fs::read_to_string(project.marks().join("served")).expect("子が書いた");
    let lines: Vec<&str> = served.lines().collect();
    assert!(lines[0].starts_with("1 compiled "), "{served}");
    assert_eq!(lines[1..], ["3 cached 77"; 3], "{served}");
}

fn stops_before_any_mutant(project: &Project, pool: &[&str], settings: &[&str]) -> Run {
    let _fpm = start_fpm_with(project, pool, settings);

    let run = project.mutate(&["src/calc.php", "--workers", "1", "--verbose"]);

    run.assert_error("process");
    // 実行せずに決まる no_tests の行だけが出る
    assert!(
        run.mutants().iter().all(|m| m["status"] == "no_tests"),
        "{pool:?}: {}",
        run.stdout
    );
    assert_eq!(run.of_type("summary"), Vec::<&Value>::new(), "{pool:?}");
    assert!(
        run.stdout.contains("pm.start_servers") && !run.stdout.contains("PHP_CLI_SERVER_WORKERS"),
        "{pool:?}: {}",
        run.stdout
    );
    run
}

#[test]
fn a_pool_with_one_process_running_a_mutant_operator_stops_before_any_mutant() {
    if !fpm::available() {
        return;
    }
    let project = calc_project();
    for pool in [
        &["pm = static", "pm.max_children = 1"][..],
        &[
            "pm = dynamic",
            "pm.max_children = 1",
            "pm.start_servers = 1",
            "pm.min_spare_servers = 1",
            "pm.max_spare_servers = 1",
        ],
        &["pm = ondemand", "pm.max_children = 1"],
        // 上限は 8 でも、始めは1つしか動いていない
        &[
            "pm = dynamic",
            "pm.max_children = 8",
            "pm.start_servers = 1",
            "pm.min_spare_servers = 1",
            "pm.max_spare_servers = 1",
        ],
    ] {
        stops_before_any_mutant(&project, pool, &[]);
    }
}

#[test]
fn a_pool_whose_processes_cannot_be_counted_stops_before_any_mutant() {
    if !fpm::available() {
        return;
    }
    let run = stops_before_any_mutant(
        &calc_project(),
        STATIC_2,
        &["disable_functions=fpm_get_status"],
    );

    // プロセスを増やしても直らないので、数を読めない原因も案内する
    assert!(run.stdout.contains("fpm_get_status"), "{}", run.stdout);
}

/// プロセスが入れ替わる瞬間に当たるのはまれなので、php-fpm を動かさずに、その瞬間の記録を与える。
#[test]
fn only_a_static_pool_that_was_seen_running_two_processes_may_be_counted_as_one() {
    let project = process_project("timeout = 20\n")
        .file("src/calc.php", CALC)
        .tests(
            "app",
            &format!("{FORGE}require_once __DIR__ . '/../src/calc.php';\n#[Test]\nfunction picks(): void {{\n    forge_record('web', array_values(\\Ptest\\process_headers())[0], sapi: 'fpm-fcgi', operators: implode(',', range(1, 20)), server: file_get_contents(__DIR__ . '/../server'));\n    assert_eq(5, \\App\\pick(true, 4));\n}}\n"),
        );
    for (server, stops) in [
        ("workers 1\npool static\nactive 2\n", false),
        ("workers 1\npool static\nactive 9\n", false),
        ("workers 1\npool static\nactive 1\n", true),
        ("workers 1\npool dynamic\nactive 2\n", true),
        ("workers 1\npool ondemand\nactive 2\n", true),
        // 種類か、同時に処理中だったプロセスの数の最大を読めないとき
        ("workers 1\n", true),
        ("workers 1\npool static\n", true),
        ("workers 1\nactive 2\n", true),
        ("workers 2\npool static\nactive 1\n", false),
        ("workers 2\npool dynamic\nactive 1\n", false),
        ("workers 2\npool ondemand\nactive 1\n", false),
        ("workers 2\n", false),
    ] {
        fs::write(project.root().join("server"), server).expect("書ける");

        let run = project.mutate(&["src/calc.php", "--workers", "1", "--verbose"]);

        if stops {
            run.assert_error("process");
            assert!(
                run.mutants().iter().all(|m| m["status"] == "no_tests"),
                "{server}: {}",
                run.stdout
            );
        } else {
            assert_eq!(run.summary()["killed"], 1, "{server}: {}", run.stdout);
        }
    }
}

#[test]
fn a_static_pool_replacing_its_processes_runs_the_mutants_to_the_end() {
    if !fpm::available() {
        return;
    }
    // 2つのリクエストが互いを待つので、同時に処理中のプロセスが2つになる
    let project = calc_project()
        .file(
            "public/index.php",
            &ROUTER.replace(
                "if ($path === '/call') {",
                "if ($path === '/meet') {\n    touch($_GET['mine']);\n    for ($i = 0; $i < 1000 && !file_exists($_GET['other']); $i++) {\n        usleep(10000);\n        clearstatcache();\n    }\n    echo 'met';\n} elseif ($path === '/call') {",
            ),
        )
        .file(
            "meet.php",
            "<?php\nrequire __DIR__ . '/client.php';\necho \\Client\\call('/meet?' . http_build_query(['mine' => $argv[1], 'other' => $argv[2]]), []);\n",
        )
        .tests(
            "record",
            "require_once __DIR__ . '/../client.php';\n#[Test]\nfunction reads_the_record(): void {\n    \\Client\\call('/call?name=pick&args=[true,4]', \\Ptest\\process_headers());\n    for ($i = 0; $i < 1000 && ($found = glob(getcwd() . '/.ptest/share/web/*.out')) === []; $i++) {\n        usleep(10000);\n    }\n    file_put_contents(getenv('MARKS') . '/record', preg_replace('/\\nkeys .*/s', '', file_get_contents($found[0])));\n    assert_true(true);\n}\n",
        );
    let _fpm = start_fpm(
        &project,
        &["pm = static", "pm.max_children = 2", "pm.max_requests = 3"],
    );
    let marks = [project.root().join("met-1"), project.root().join("met-2")];
    let meet = |mine: &Path, other: &Path| {
        std::process::Command::new("php")
            .arg(project.root().join("meet.php"))
            .args([mine, other])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("起動できる")
    };
    let both = [meet(&marks[0], &marks[1]), meet(&marks[1], &marks[0])];
    for client in both {
        let output = client.wait_with_output().expect("終わる");
        assert_eq!(output.stdout, b"met");
    }

    let run = project.mutate(&["src/calc.php", "--workers", "1", "--verbose"]);

    assert_eq!(run.of_type("error"), Vec::<&Value>::new(), "{}", run.stdout);
    assert!(
        run.summary()["killed"].as_u64() >= Some(1),
        "{}",
        run.stdout
    );
    let record = fs::read_to_string(project.marks().join("record")).expect("テストが書いた");
    for field in ["pool static", "active 2"] {
        assert!(
            record.lines().any(|line| line == field),
            "{field}: {record}"
        );
    }
}

#[test]
fn a_pool_with_one_process_running_no_target_mutant_does_not_stop() {
    if !fpm::available() {
        return;
    }
    let project = calc_project()
        .file("src/spare.php", "<?php\nfunction spare(int $a): int\n{\n    return $a + 1;\n}\n")
        .tests(
            "spare",
            "require_once __DIR__ . '/../src/spare.php';\n#[Test]\nfunction spares(): void { assert_eq(2, \\spare(1)); }\n",
        );
    let _fpm = start_fpm(&project, &["pm = static", "pm.max_children = 1"]);

    let run = project.mutate(&["src/spare.php", "--workers", "1"]);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.summary()["killed"], 1, "{}", run.stdout);
}

#[test]
fn coverage_and_mutate_alternate_on_php_fpm_kept_running() {
    if !fpm::available() {
        return;
    }
    let project = calc_project();
    let kept = start_fpm(&project, STATIC_2);
    let coverage = coverage_of(&project);
    let judged = judge(&project);
    let coverage_again = coverage_of(&project);
    let judged_again = judge(&project);
    drop(kept);

    let fresh = start_fpm(&project, STATIC_2);
    assert_eq!(coverage_of(&project), coverage);
    drop(fresh);
    let _fresh = start_fpm(&project, STATIC_2);
    assert_eq!(judge(&project), judged);
    assert_eq!(coverage_again, coverage);
    assert_eq!(judged_again, judged);
}

#[test]
fn work_after_the_response_of_php_fpm_does_not_change_the_verdicts_within_record_wait() {
    if !fpm::available() {
        return;
    }
    let project = answering_first("record_wait = 3\n", "    sleep(2);\n");
    let _fpm = start_fpm(&project, STATIC_2);

    let run = project.mutate(&["src/late.php", "--workers", "1", "--verbose"]);

    assert_eq!(
        verdicts(&run),
        [
            (6, "killed".to_owned(), "assertion".to_owned()),
            (11, "survived".to_owned(), String::new()),
        ],
        "{}",
        run.stdout
    );
}

#[test]
fn a_mutant_whose_work_after_the_response_of_php_fpm_is_cut_by_the_time_limit_survives() {
    if !fpm::available() {
        return;
    }
    let project = answering_first("record_wait = 3\n", LOOPING_WHEN_MUTATED);
    let fpm = start_fpm_with(&project, STATIC_2, &["log_errors=1"]);

    let run = project.mutate(&["src/late.php", "--workers", "1", "--verbose"]);

    assert!(
        fpm.stderr().contains("Maximum execution time"),
        "{}{}",
        run.stdout,
        fpm.stderr()
    );
    let cut = verdicts(&run)
        .into_iter()
        .filter(|(line, _, _)| *line == 16)
        .collect::<Vec<_>>();
    assert!(!cut.is_empty(), "{}", run.stdout);
    assert!(
        cut.iter().all(|(_, status, _)| status == "survived"),
        "{}",
        run.stdout
    );
}
