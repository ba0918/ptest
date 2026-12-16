use super::*;

/// php の設定ファイルを読む php(`ptest mutate` がワーカーに使うのと同じ形)で、拡張を足して `args` を実行し、
/// 標準出力を返す。
fn php_with_ptest(args: &[&str]) -> String {
    let output = Command::new(fixture("php-with-ptest"))
        .env("PTEST_TEST_EXTENSION", support::extension())
        .args(args)
        .output()
        .expect("php を起動できる");
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// `source` を計装の対象 `lib.php` にして、`script` を実行する(`ptest.mutate=1`)。
fn run_switched(source: &str, script: &str) -> String {
    run_switched_with(php_n, source, script)
}

/// 準備ファイルと `auto_prepend_file` が、shutdown 関数と、終わりまで残るオブジェクトのデストラクタで、
/// 目印 `<名前>-<pid>` を作るプロジェクト。
fn shutdown_project(body: &str) -> Project {
    let prepend = "<?php\n\
        register_shutdown_function(function () { file_put_contents(getenv('MARKS') . '/prepend-shutdown-' . getmypid(), ''); });\n\
        final class PrependKeeper { public function __destruct() { file_put_contents(getenv('MARKS') . '/prepend-destruct-' . getmypid(), ''); } }\n\
        $GLOBALS['prepend_keeper'] = new PrependKeeper();\n";
    let project = child_project().file(
        "src/flags.php",
        "<?php\nfunction dying_flag() {\n    return 2 + 2;\n}\nfunction exiting_flag() {\n    return 3 + 3;\n}\n",
    );
    let prepend_path = project.root().join("prepend.php");
    project
        .file("prepend.php", prepend)
        .file(
            "ptest.toml",
            &format!(
                "php = \"{}\"\nbootstrap = \"tests/bootstrap.php\"\n",
                write_php_with_prepend(&prepend_path).display()
            ),
        )
        .file(
            "tests/bootstrap.php",
            &format!(
                "<?php\n\
                 file_put_contents(getenv('MARKS') . '/bootstrap-' . getmypid(), '');\n\
                 {CHILD_HELPERS}\
                 require __DIR__ . '/../src/flags.php';\n\
                 register_shutdown_function(function () {{ file_put_contents(getenv('MARKS') . '/shutdown-' . getmypid(), ''); }});\n\
                 final class Keeper {{ public function __destruct() {{ file_put_contents(getenv('MARKS') . '/destruct-' . getmypid(), ''); }} }}\n\
                 $GLOBALS['keeper'] = new Keeper();\n"
            ),
        )
        .tests("Ends", body)
}

#[test]
fn an_enabled_mutant_makes_its_operator_work_as_the_replacement() {
    let source = "<?php
function add($a, $b) {
    return $a + $b;
}
function less($a, $b) {
    return $a < $b;
}
function both($a, $b) {
    return $a && $b;
}
";
    // 番号: + が 1、< が 2 と 3(<= と >=)、&& の条件 $a が 4 と 5(true と false)、$b が 6 と 7
    let script = r#"
        $show = fn() => json_encode([add(2, 3), less(2, 2), less(3, 2), both(true, false), both(false, true)]);
        $out = [];
        foreach ([0, 1, 2, 3, 4, 5, 6, 7] as $n) { \Ptest\Internal\Coverage::mutant($n); $out[] = $show(); }
        echo implode("\n", $out), "\n";
    "#;
    assert_eq!(
        run_switched(source, script),
        "[5,false,false,false,false]\n\
         [-1,false,false,false,false]\n\
         [5,true,false,false,false]\n\
         [5,true,true,false,false]\n\
         [5,false,false,false,true]\n\
         [5,false,false,false,false]\n\
         [5,false,false,true,false]\n\
         [5,false,false,false,false]\n"
    );
}

#[test]
fn an_error_of_the_replacement_operator_is_reported_where_the_operator_is() {
    let source = "<?php
function times($a, $b) {
    return $a
        * $b;
}
";
    let script = r#"
        \Ptest\Internal\Coverage::mutant(1);
        try { times(1, 0); } catch (\DivisionByZeroError $e) {
            echo basename($e->getFile()), ':', $e->getLine(), ' ', count($e->getTrace()), ' ', $e->getTrace()[0]['function'], "\n";
        }
    "#;
    assert_eq!(run_switched(source, script), "lib.php:4 1 times\n");
}

#[test]
fn an_enabled_mutant_compares_the_value_of_a_variable_that_holds_a_reference() {
    let source = "<?php
function by_reference(&$a) {
    return $a === null;
}
function kept() {
    static $x = 1;
    return $x !== 1;
}
function shared() {
    $y = 2;
    $f = function () use (&$y) { return $y === 2; };
    return $f();
}
";
    // 番号: by_reference の === が 1、kept の !== が 2、shared の === が 3
    let script = r#"
        $out = [];
        foreach ([0, 1, 2, 3] as $n) {
            \Ptest\Internal\Coverage::mutant($n);
            $v = null;
            $out[] = json_encode([by_reference($v), kept(), shared()]);
        }
        echo implode("\n", $out), "\n";
    "#;
    assert_eq!(
        run_switched(source, script),
        "[true,false,true]\n\
         [false,false,true]\n\
         [true,true,true]\n\
         [true,false,false]\n"
    );
}

#[test]
fn a_signal_handler_that_throws_between_an_operand_and_its_operator_leaves_inactive_mutants_as_written()
 {
    let source = "<?php
function caught($a, $b) {
    try {
        $x = $a * late($b);
    } catch (\\RuntimeException $e) {
        $x = 'caught';
    }
    return [$x, $a * $b];
}
function escaping($a, $b) {
    return $a * late($b);
}
";
    // 番号: caught の * が 1 と 2、escaping の * が 3。
    // late() が送ったシグナルのハンドラは、もう一度シグナルを送る。2つめのハンドラは、late() の結果を
    // 包む呼び出しの直後(* の命令の前)に実行され、例外を投げる。
    let script = r#"
        pcntl_async_signals(true);
        $handled = 0;
        pcntl_signal(SIGUSR1, function () use (&$handled) {
            $handled++;
            if ($handled % 2 === 1) { posix_kill(getmypid(), SIGUSR1); return; }
            throw new \RuntimeException('signal');
        });
        function late($b) { posix_kill(getmypid(), SIGUSR1); return $b; }
        $out = [];
        foreach ([0, 2] as $n) {
            \Ptest\Internal\Coverage::mutant($n);
            $row = caught(6, 3);
            try { escaping(6, 3); } catch (\RuntimeException $e) { $row[] = 'escaped'; }
            $row[] = caught(6, 3)[1];
            $out[] = json_encode($row);
        }
        echo implode("\n", $out), " ", $handled, "\n";
    "#;
    assert_eq!(
        run_switched_with(php_with_ptest, source, script),
        "[\"caught\",18,\"escaped\",18]\n[\"caught\",2,\"escaped\",2] 12\n"
    );
}

#[test]
fn shutdown_functions_and_destructors_of_the_parent_never_run_in_a_child_however_it_ends() {
    // dies と exits は、それぞれの mutant を有効にした子の中でだけ、fatal error と exit() を起こす。passes は、
    // どちらの mutant のテストでもあり、子の中で shutdown 関数を登録する
    let project = shutdown_project(&format!(
        "#[Test]\nfunction passes(): void {{ {MARK_IN_CHILD} \\dying_flag(); \\exiting_flag(); if (\\in_child()) {{ register_shutdown_function(function () {{ file_put_contents(getenv('MARKS') . '/test-shutdown-' . getmypid(), ''); }}); }} assert_true(true); }}\n\
         #[Test]\nfunction dies(): void {{ {MARK_IN_CHILD} if (\\dying_flag() !== 4) {{ ini_set('memory_limit', '4M'); $kept = str_repeat('x', 16 * 1024 * 1024); }} assert_true(true); }}\n\
         #[Test]\nfunction exits(): void {{ {MARK_IN_CHILD} if (\\exiting_flag() !== 6) {{ exit(3); }} assert_true(true); }}\n"
    ));
    let run = project.mutate(&["src/flags.php", "--verbose"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert!(run.failed_tests().is_empty(), "{}", run.stdout);
    let crashed = run
        .mutants()
        .into_iter()
        .filter(|m| m["killed_kind"] == "crash")
        .count();
    assert_eq!(crashed, 2, "{}", run.stdout);
    let children: Vec<String> = marks_named(&project, "child-")
        .iter()
        .map(|name| name.trim_start_matches("child-").to_owned())
        .collect();
    assert!(!children.is_empty(), "{children:?}");
    for prefix in [
        "shutdown-",
        "destruct-",
        "prepend-shutdown-",
        "prepend-destruct-",
        "test-shutdown-",
    ] {
        for name in marks_named(&project, prefix) {
            let pid = name.trim_start_matches(prefix);
            assert!(
                !children.iter().any(|child| child == pid),
                "{name} が子で作られた"
            );
        }
    }
    // 親は終わるときに、自分の shutdown 関数を実行する
    assert!(!marks_named(&project, "shutdown-").is_empty());
}

/// `return $a() && $b();` の関数の条件の mutant の `(original, replacement, status)`。
fn condition_states(run: &Run) -> Vec<(String, String, String)> {
    let mut states: Vec<(String, String, String)> = run
        .mutants()
        .iter()
        .map(|m| {
            (
                m["original"].as_str().expect("文字列").to_owned(),
                m["replacement"].as_str().expect("文字列").to_owned(),
                m["status"].as_str().expect("文字列").to_owned(),
            )
        })
        .collect();
    states.sort();
    states
}

fn state(original: &str, replacement: &str, status: &str) -> (String, String, String) {
    (
        original.to_owned(),
        replacement.to_owned(),
        status.to_owned(),
    )
}

#[test]
fn condition_mutants_survive_until_the_tests_try_the_pairs_where_one_condition_decides() {
    let source = "<?php\nfunction both($a, $b) {\n    return $a() && $b();\n}\n";
    let call = |a: bool, b: bool| {
        let expected = if a && b {
            "assert_true"
        } else {
            "assert_false"
        };
        format!("{expected}(\\both(fn() => {a}, fn() => {b}));\n")
    };
    let project = source_project("both", source).tests(
        "Both",
        &format!(
            "#[Test]\nfunction pairs(): void {{\n{}}}\n",
            call(true, true)
        ),
    );
    let run = project.mutate(&["src/both.php", "--verbose"]);
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(
        condition_states(&run),
        vec![
            state("$a()", "false", "killed"),
            state("$a()", "true", "survived"),
            state("$b()", "false", "killed"),
            state("$b()", "true", "survived"),
        ]
    );
    let project = project.tests(
        "Both",
        &format!(
            "#[Test]\nfunction pairs(): void {{\n{}{}{}}}\n",
            call(true, true),
            call(false, true),
            call(true, false)
        ),
    );
    let run = project.mutate(&["src/both.php", "--verbose"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.summary()["killed"], 4, "{}", run.stdout);
}

#[test]
fn a_condition_whose_value_php_knows_at_compile_time_is_switched() {
    let project = source_project(
        "folded",
        "<?php\nclass K {\n    const ON = true;\n    static function on($x) {\n        return self::ON && $x;\n    }\n}\n\
         function yes($x) {\n    return true && $x;\n}\n\
         function no($x) {\n    return false || $x;\n}\n\
         function sized($x) {\n    return \\PHP_INT_SIZE and $x;\n}\n\
         function negated($x) {\n    return !false && $x;\n}\n\
         function empty_list($x) {\n    return [] || $x;\n}\n",
    )
    .tests(
        "Folded",
        "#[Test]\nfunction follows(): void {\n\
         foreach (['\\K::on', '\\yes', '\\no', '\\sized', '\\negated', '\\empty_list'] as $f) {\n\
         assert_true($f(true));\n\
         assert_false($f(false));\n\
         }\n}\n",
    );
    let run = project.mutate(&["src/folded.php", "--verbose"]);
    // $x の2件と、左の値を逆にする1件は killed。左の値をそのままにする mutant(左がリテラルの true と false
    // には作らない)は、元と同じに働くので survived
    let mut survived: Vec<(String, String)> = run
        .mutants()
        .iter()
        .filter(|m| m["status"] == "survived")
        .map(|m| {
            (
                m["original"].as_str().expect("文字列").to_owned(),
                m["replacement"].as_str().expect("文字列").to_owned(),
            )
        })
        .collect();
    survived.sort();
    assert_eq!(
        survived,
        vec![
            ("!false".to_owned(), "true".to_owned()),
            ("[]".to_owned(), "false".to_owned()),
            ("\\PHP_INT_SIZE".to_owned(), "true".to_owned()),
            ("self::ON".to_owned(), "true".to_owned()),
        ],
        "{}",
        run.stdout
    );
    assert_eq!(run.summary()["killed"], 18, "{}", run.stdout);
}

#[test]
fn the_two_replacements_of_less_than_get_different_states() {
    let project = source_project(
        "cmp",
        "<?php\nfunction below($a, $b) {\n    return $a < $b;\n}\n",
    )
    .tests(
        "Cmp",
        "#[Test]\nfunction ordered(): void { assert_true(\\below(1, 2)); assert_false(\\below(3, 2)); }\n",
    );
    let run = project.mutate(&["src/cmp.php", "--verbose"]);
    let mut states: Vec<(String, String)> = run
        .mutants()
        .iter()
        .map(|m| {
            (
                m["replacement"].as_str().expect("文字列").to_owned(),
                m["status"].as_str().expect("文字列").to_owned(),
            )
        })
        .collect();
    states.sort();
    // 1 <= 2 と 3 <= 2 は元と同じ(survived)、1 >= 2 は false(killed)
    assert_eq!(
        states,
        vec![
            ("$a <= $b".to_owned(), "survived".to_owned()),
            ("$a >= $b".to_owned(), "killed".to_owned()),
        ]
    );
}
