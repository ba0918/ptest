//! 影響が無くても選ぶテスト(前回失敗したテスト、seed を保存した PBT のテスト、計装されないまま実行された
//! ファイルがあった実行のテスト)と、選ばないテスト(`#[Skip]`)、選んだテストに効くオプション。

use super::*;

/// `data/expected.txt`(テストのディレクトリと `sources` の外にあり、見張らないファイル)の内容が `ok` の
/// ときだけ成功するテスト `T\A\reads` と、`twice()` を通るテスト `T\B\a` のプロジェクト。
fn data_project(data: &str) -> Project {
    let project = Project::new();
    project
        .file("data/expected.txt", data)
        .file("src/twice.php", TWICE)
        .tests(
            "A",
            "#[Test] function reads(): void { assert_eq('ok', trim(file_get_contents(__DIR__ . '/../data/expected.txt'))); }\n",
        )
        .tests("B", USES_TWICE);
    project
}

#[test]
fn a_failed_case_selects_only_that_listed_case_but_all_cases_from_a_provider() {
    let project = Project::new();
    project
        .file("data/value", "ok")
        .file("src/twice.php", TWICE)
        .tests(
            "A",
            r#"
        function checkValue(bool $check): void {
            assert_true(!$check || file_get_contents(__DIR__ . '/../data/value') === 'ok');
        }
        #[Test] #[Cases(['first' => [false], 'bad[key]' => [true]])]
        function listed(bool $check): void { checkValue($check); }
        function rows(): array { return [[true], [false]]; }
        #[Test] #[CasesFrom('rows')]
        function provided(bool $check): void { checkValue($check); }
        #[Test] function providedMore(): void { assert_true(true); }
    "#,
        );
    project.coverage();
    project.file("data/value", "ng");
    assert_eq!(project.run(&[]).code, Some(1));
    project.file("data/value", "ok");

    let run = project.affected();
    run.assert_selection(
        2,
        &[
            "T\\A\\listed[bad[key]]",
            "T\\A\\provided[0]",
            "T\\A\\provided[1]",
        ],
    );
    project.affected().assert_selected(&[]);
}

#[test]
fn a_test_failed_in_the_last_run_without_coverage_is_selected_until_it_passes() {
    let project = data_project("ok");
    project.coverage();
    project.file("data/expected.txt", "ng");
    assert_eq!(project.run(&[]).code, Some(1));

    let run = project.affected();
    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.affected()["full_reason"], Value::Null, "{}", run.stdout);
    assert_eq!(run.ran(), BTreeSet::from(["T\\A\\reads".to_owned()]));

    project.file("data/expected.txt", "ok");
    assert_eq!(project.run(&[]).code, Some(0));
    project.affected().assert_selected(&[]);
}

/// 準備ファイルで `file` の stream wrapper を差し替えるプロジェクトの、準備ファイル。
const REPLACING_BOOTSTRAP: &str = r#"<?php
spl_autoload_register(static function (string $class): void {
    $file = __DIR__ . '/src/' . $class . '.php';
    if (is_file($file)) {
        require $file;
    }
});

final class PassingWrapper
{
    /** @var resource|null */
    public $context;
    /** @var resource|false */
    private $handle = false;
    private string $path = '';

    public static function register(): void
    {
        stream_wrapper_unregister('file');
        stream_wrapper_register('file', self::class);
    }

    private static function native(callable $step): mixed
    {
        stream_wrapper_restore('file');
        try {
            return $step();
        } finally {
            self::register();
        }
    }

    public function stream_open(string $path, string $mode, int $options, ?string &$opened): bool
    {
        $this->path = $path;
        $this->handle = self::native(static fn () => @fopen($path, $mode));
        return $this->handle !== false;
    }

    public function stream_read(int $count): string|false { return fread($this->handle, $count); }
    public function stream_write(string $data): int|false { return fwrite($this->handle, $data); }
    public function stream_eof(): bool { return feof($this->handle); }
    public function stream_close(): void { fclose($this->handle); }
    public function stream_flush(): bool { return fflush($this->handle); }
    public function stream_tell(): int|false { return ftell($this->handle); }
    public function stream_seek(int $offset, int $whence): bool { return fseek($this->handle, $offset, $whence) === 0; }
    public function stream_stat(): array|false { $path = $this->path; return self::native(static fn () => @stat($path)); }
    public function stream_set_option(int $option, int $arg1, ?int $arg2): bool { return false; }
    public function stream_lock(int $operation): bool { return true; }
    public function url_stat(string $path, int $flags): array|false
    {
        return self::native(static fn () => ($flags & STREAM_URL_STAT_LINK) !== 0 ? @lstat($path) : @stat($path));
    }
}

PassingWrapper::register();
"#;

#[test]
fn tests_covered_in_a_run_where_a_file_was_read_through_a_stream_wrapper_are_selected_again() {
    let project = Project::new();
    project
        .file("ptest.toml", "bootstrap = \"bootstrap.php\"\n")
        .file("bootstrap.php", REPLACING_BOOTSTRAP)
        .file(
            "src/Locked.php",
            "<?php\nfinal class Locked\n{\n    public function value(): int\n    {\n        return 1;\n    }\n}\n",
        )
        .tests(
            "A",
            "#[Test] function locked(): void { assert_eq(1, (new \\Locked())->value()); }\n",
        )
        .tests("B", "#[Test] function plain(): void { assert_true(true); }\n");
    let covered = project.coverage();
    assert!(
        covered.stderr.contains("stream wrapper"),
        "{}",
        covered.stderr
    );

    project
        .affected()
        .assert_selected(&["T\\A\\locked", "T\\B\\plain"]);
}

/// `data/limit.txt` の数より小さい数だけを引く PBT のテスト `T\P\below` と、`twice()` を通るテスト `T\B\a`
/// のプロジェクト。
fn pbt_project(limit: &str) -> Project {
    let project = Project::new();
    project
        .file("data/limit.txt", limit)
        .file("src/twice.php", TWICE)
        .tests(
            "P",
            "#[Test] function below(\\Ptest\\Draw $d): void {\n\
             $limit = (int) trim(file_get_contents(__DIR__ . '/../data/limit.txt'));\n\
             assert_true($d->int(0, 1000, 'x') < $limit);\n\
             }\n",
        )
        .tests("B", USES_TWICE);
    project
}

#[test]
fn a_pbt_test_with_a_saved_seed_is_selected_without_a_change() {
    let project = pbt_project("2000");
    project.coverage();
    project.file("data/limit.txt", "0");
    assert_eq!(project.run(&[]).code, Some(1));
    // --seed の実行は保存した seed を消さないので、失敗の記録だけが消える
    project.file("data/limit.txt", "2000");
    assert_eq!(project.run(&["--seed", "0000000000000001"]).code, Some(0));

    project.affected().assert_selected(&["T\\P\\below"]);
}

#[test]
fn a_seed_given_to_affected_decides_the_inputs_of_the_selected_pbt_test() {
    let project = pbt_project("0");
    assert_eq!(project.run(&["--coverage"]).code, Some(1));
    let seed = "00000000deadbeef";

    let selected = project.run(&["--affected", "--seed", seed]);
    let plain = project.run(&["--seed", seed]);

    let property = |run: &Run| {
        run.lines
            .iter()
            .find(|l| l["type"] == "test" && l["id"] == "T\\P\\below")
            .map(|l| l["property"].clone())
            .unwrap_or_else(|| panic!("{}{}", run.stdout, run.stderr))
    };
    assert_eq!(selected.code, Some(1), "{}", selected.stdout);
    assert_eq!(property(&selected)["seed"], seed, "{}", selected.stdout);
    assert_eq!(property(&selected), property(&plain));
}

#[test]
fn skipped_tests_are_never_selected_and_unselected_tests_are_not_reported() {
    let project = Project::new();
    project
        .file("src/twice.php", TWICE)
        .tests("A", USES_TWICE)
        .tests(
            "S",
            "#[Test, Skip('後で')] function later(): void { assert_true(true); }\n",
        );

    let run = project.affected();

    run.assert_full();
    assert_eq!(run.ran(), BTreeSet::from(["T\\A\\a".to_owned()]));
    assert_eq!(run.summary()["skipped"], 0, "{}", run.stdout);
    assert_eq!(run.affected()["candidates"], 2, "{}", run.stdout);
    assert_eq!(run.affected()["selected"], 1, "{}", run.stdout);

    let again = project.affected();
    again.assert_selected(&[]);
    assert_eq!(
        again.lines.iter().filter(|l| l["type"] == "test").count(),
        0,
        "{}",
        again.stdout
    );
}

#[test]
fn selected_counts_the_tests_left_unrun_by_fail_fast() {
    let project = Project::new();
    project.tests(
        "A",
        "#[Test] function first(): void { assert_true(false); }\n\
         #[Test] function second(): void { assert_true(true); }\n",
    );

    let run = project.run(&["--affected", "--fail-fast", "--workers", "1"]);

    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.affected()["selected"], 2, "{}", run.stdout);
    assert_eq!(run.summary()["not_run"], 1, "{}", run.stdout);
}
