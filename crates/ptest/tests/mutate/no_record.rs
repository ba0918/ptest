//! 応答を返した後の処理のために別のプロセスの記録が返らず、テストは成功した mutant は、killed でも survived でもなく
//! `no_record` になる。

use super::processes::process_project;
use super::*;
use crate::fpm::{self, CLIENT, Fpm, Options, STATIC_2};

/// `more()` が true になる(`>` が `<=` になる)mutant だけが、応答の後の処理を変える。
const MORE: &str =
    "<?php\nnamespace App;\n\nfunction more(int $n): bool\n{\n    return $n > 5;\n}\n";

/// 応答を返した後で、mutant のときだけ、記録を書き出さずに終わる。
const DIES: &str = "if (\\App\\more(1)) {\n    posix_kill(getmypid(), SIGKILL);\n}\n";

/// 応答だけを検証するテスト。
const ANSWERS: &str = "#[Test]\nfunction answers(): void { assert_eq('ok', \\Client\\call('/', \\Ptest\\process_headers())); }\n";

/// 応答 `answer`(PHP の式)を返した後に `after` を実行する php-fpm のアプリ。
fn project(answer: &str, after: &str, tests: &str) -> Project {
    process_project("")
        .file("client.php", CLIENT)
        .file("src/more.php", MORE)
        .file(
            "public/index.php",
            &format!("<?php\nrequire __DIR__ . '/../src/more.php';\necho {answer};\nfastcgi_finish_request();\n{after}"),
        )
        .tests(
            "after",
            &format!("require_once __DIR__ . '/../client.php';\nrequire_once __DIR__ . '/../src/more.php';\n{tests}"),
        )
}

fn start(project: &Project) -> Fpm {
    Fpm::start(
        project.root(),
        &Options {
            pool: STATIC_2,
            settings: &fpm::instrumented(project.root()),
            ini: None,
        },
    )
}

/// `>` を `<=` にする mutant の行。
fn negated(run: &Run) -> Value {
    run.mutants()
        .into_iter()
        .find(|m| m["replacement"] == "$n <= 5")
        .unwrap_or_else(|| panic!("{}{}", run.stdout, run.stderr))
        .clone()
}

/// その mutant の状態と、killed にしたテストと失敗の種別。
fn verdict(run: &Run) -> (String, Value, Value) {
    let mutant = negated(run);
    (
        mutant["status"].as_str().expect("文字列").to_owned(),
        mutant["killed_by"].clone(),
        mutant["killed_kind"].clone(),
    )
}

fn no_record() -> (String, Value, Value) {
    ("no_record".to_owned(), Value::Null, Value::Null)
}

#[test]
fn a_mutant_whose_work_after_the_response_outlives_record_wait_is_neither_killed_nor_survived() {
    if !fpm::available() {
        return;
    }
    // テストの時間から決まる上限時間は 2 秒以上になり、既定の record_wait(1 秒)では記録が間に合わない
    let project = project(
        "'ok'",
        "while (\\App\\more(1)) {\n}\n",
        &ANSWERS.replace("{ assert", "{ usleep(140000); assert"),
    );
    let _fpm = start(&project);

    let run = project.mutate(&["--workers", "1"]);

    assert_eq!(verdict(&run), no_record(), "{}", run.stdout);
    let keys = negated(&run);
    let keys = keys.as_object().expect("オブジェクト");
    assert!(!keys.contains_key("killed_by") && !keys.contains_key("killed_kind"));
    let summary = run.summary();
    let counts: Vec<u64> = [
        "killed",
        "survived",
        "no_record",
        "accepted",
        "excluded_tests",
        "load_only",
        "no_tests",
    ]
    .iter()
    .map(|key| summary[key].as_u64().expect("件数"))
    .collect();
    assert_eq!(summary["no_record"], 1, "{}", run.stdout);
    assert_eq!(summary["mutants"], counts.iter().sum::<u64>());

    let id = negated(&run)["id"].as_str().expect("文字列").to_owned();
    let accepted = project.accept(&[&id, "--reason", "r"]);
    assert_eq!(accepted.code, Some(0), "{}", accepted.stdout);

    // survived が無いので、終了コードは 0
    let run = project.mutate(&["--id", &id, "--workers", "1"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(verdict(&run), no_record(), "{}", run.stdout);
    assert_eq!(run.summary()["accepted"], 0);
    assert_eq!(run.of_type("record"), Vec::<&Value>::new());

    let text = Command::new(env!("CARGO_BIN_EXE_ptest"))
        .args(["mutate", "--id", &id, "--workers", "1"])
        .current_dir(project.root())
        .env("XDEBUG_MODE", "off")
        .output()
        .expect("ptest を起動できる");
    let text = String::from_utf8(text.stdout).expect("UTF-8");
    let shown = text
        .lines()
        .filter(|l| l.contains("no_record") && l.contains("src/more.php:6"));
    assert_eq!(shown.count(), 1, "{text}");
    assert!(
        text.contains("record_wait") && text.contains("time limit"),
        "{text}"
    );
}

#[test]
fn a_missing_record_is_judged_the_same_across_isolated_files() {
    if !fpm::available() {
        return;
    }
    let config = "isolate_files = true\n";
    let project = project("'ok'", DIES, ANSWERS);
    let written = fs::read_to_string(project.root().join("ptest.toml")).expect("読める");
    let project = project
        .file("ptest.toml", &format!("{config}{written}"))
        .tests(
            "before",
            "require_once __DIR__ . '/../src/more.php';\n#[Test]\nfunction weak(): void { \\App\\more(1); assert_true(true); }\n",
        )
        .tests(
            "later",
            "require_once __DIR__ . '/../src/more.php';\n#[Test]\nfunction weak(): void { \\App\\more(1); assert_true(true); }\n",
        );
    let _fpm = start(&project);

    let run = project.mutate(&["--workers", "1", "--verbose"]);
    assert_eq!(verdict(&run), no_record(), "{}{}", run.stdout, run.stderr);

    // 後のファイルのテストが失敗すれば、killed になる
    let project = project.tests(
        "later",
        "require_once __DIR__ . '/../src/more.php';\n#[Test]\nfunction checks(): void { assert_false(\\App\\more(1)); }\n",
    );
    let run = project.mutate(&["--workers", "1", "--verbose"]);
    assert_eq!(
        verdict(&run),
        (
            "killed".to_owned(),
            "T\\later\\checks".into(),
            "assertion".into()
        ),
        "{}{}",
        run.stdout,
        run.stderr
    );
}

#[test]
fn a_later_failing_test_kills_a_mutant_whose_record_did_not_return_for_a_passing_test() {
    if !fpm::available() {
        return;
    }
    let project = project(
        "'ok'",
        DIES,
        &format!("{ANSWERS}#[Test]\nfunction later(): void {{ assert_false(\\App\\more(1)); }}\n"),
    );
    let _fpm = start(&project);

    let run = project.mutate(&["--workers", "1", "--verbose"]);

    assert_eq!(
        verdict(&run),
        (
            "killed".to_owned(),
            "T\\after\\later".into(),
            "assertion".into()
        ),
        "{}",
        run.stdout
    );
    assert_eq!(run.summary()["no_record"], 0);
}

#[test]
fn a_failing_test_whose_record_did_not_return_either_kills_the_mutant_by_crash() {
    if !fpm::available() {
        return;
    }
    let project = project("\\App\\more(1) ? 'bad' : 'ok'", DIES, ANSWERS);
    let _fpm = start(&project);

    let run = project.mutate(&["--workers", "1", "--verbose"]);

    assert_eq!(
        verdict(&run),
        (
            "killed".to_owned(),
            "T\\after\\answers".into(),
            "crash".into()
        ),
        "{}",
        run.stdout
    );
}

#[test]
fn a_failing_test_whose_record_returned_kills_the_mutant() {
    if !fpm::available() {
        return;
    }
    let project = project("\\App\\more(1) ? 'bad' : 'ok'", "", ANSWERS);
    let _fpm = start(&project);

    let run = project.mutate(&["--workers", "1", "--verbose"]);

    assert_eq!(
        verdict(&run),
        (
            "killed".to_owned(),
            "T\\after\\answers".into(),
            "assertion".into()
        ),
        "{}",
        run.stdout
    );
}

#[test]
fn a_record_missing_without_the_mutant_too_stops_the_mutate() {
    if !fpm::available() {
        return;
    }
    // mutant のリクエストの後は、どのリクエストも、応答は正しいのに記録を書き出さない
    let project = project(
        "'ok'",
        "$broken = __DIR__ . '/broken';\nif (\\App\\more(1)) {\n    touch($broken);\n}\nif (file_exists($broken)) {\n    posix_kill(getmypid(), SIGKILL);\n}\n",
        ANSWERS,
    );
    let _fpm = start(&project);

    let run = project.mutate(&["--workers", "1", "--verbose"]);

    run.assert_error("process");
    assert_eq!(run.of_type("summary"), Vec::<&Value>::new());
    assert!(
        run.mutants().iter().all(|m| m["status"] != "no_record"),
        "{}",
        run.stdout
    );
}

#[test]
fn a_property_test_whose_trials_pass_without_the_record_leaves_the_mutant_undecided() {
    if !fpm::available() {
        return;
    }
    let project = project(
        "'ok'",
        DIES,
        "#[Test]\n#[\\Ptest\\Runs(3)]\nfunction answers(\\Ptest\\Draw $d): void { $d->int(); assert_eq('ok', \\Client\\call('/', \\Ptest\\process_headers())); }\n",
    );
    let _fpm = start(&project);

    let run = project.mutate(&["--workers", "1", "--verbose"]);

    assert_eq!(verdict(&run), no_record(), "{}", run.stdout);
}
