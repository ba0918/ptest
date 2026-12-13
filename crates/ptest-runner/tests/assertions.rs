//! 検証の関数、片付け、入れ物を、書き出したライブラリを読み込んだ php で確かめる。
//! テストの中の状態は、ライブラリの内部の入口(`Ptest\Internal\Runtime`)で直接作る。

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

const PRELUDE: &str = r#"
use Ptest\Internal\{Phase, Runtime};
use function Ptest\{assert_eq, assert_false, assert_ne, assert_no_exception, assert_null, assert_same,
    assert_throws, assert_true, cleanup, context, fail};

function out(mixed $value): void
{
    echo json_encode($value, JSON_INVALID_UTF8_SUBSTITUTE | JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES), "\n";
}

/** `$body` をテスト本体として実行し、記録された失敗などを返す。 */
function in_test(callable $body): array
{
    $test = Runtime::begin();
    $test->phase = Phase::Body;
    $thrown = null;
    $returned = null;
    try {
        $returned = $body();
    } catch (\Throwable $error) {
        $thrown = $error::class;
    }
    Runtime::end();
    return [
        'failures' => $test->failures,
        'thrown' => $thrown,
        'returned' => $returned,
    ];
}

/**
 * 値の組それぞれについて、assert_eq が成功したら true、検証の失敗だけを記録したら false。
 * それ以外(検証の失敗でない例外など)は、その内容の文字列にする。
 */
function eq_results(array $pairs): array
{
    $results = [];
    foreach ($pairs as $name => [$expected, $actual]) {
        $result = in_test(static fn () => assert_eq($expected, $actual));
        $kinds = array_column($result['failures'], 'kind');
        $results[$name] = match (true) {
            $kinds === [] && $result['thrown'] === null => true,
            $kinds === ['assertion'] && $result['thrown'] === \Ptest\AssertionFailed::class => false,
            default => json_encode([$kinds, $result['thrown']]),
        };
    }
    return $results;
}
"#;

struct Php {
    _dir: tempfile::TempDir,
    script: PathBuf,
}

/// ライブラリを書き出し、`declarations`(ファイルの最上位に書く宣言)と `main` を実行する。
fn php(declarations: &str, main: &str) -> Php {
    let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
    let library = ptest_runner::library::export(dir.path()).expect("ライブラリを書き出せる");
    let entry = library.join("ptest.php");
    let script = dir.path().join("script.php");
    let entry = entry.to_str().expect("一時ディレクトリのパスは UTF-8");
    fs::write(
        &script,
        format!("<?php\ndeclare(strict_types=1);\nrequire '{entry}';\n{PRELUDE}\n{declarations}\n{main}\n"),
    )
    .expect("スクリプトを書ける");
    Php { _dir: dir, script }
}

impl Php {
    /// 標準出力の各行を JSON として読む。
    fn lines(&self) -> Vec<Value> {
        self.lines_with(&[])
    }

    /// `lines` と同じく、php に `options` を付けて実行する。
    fn lines_with(&self, options: &[&str]) -> Vec<Value> {
        let output = Command::new("php")
            .args(options)
            .arg(&self.script)
            .output()
            .expect("php を起動できる");
        let stdout = String::from_utf8(output.stdout).expect("標準出力は UTF-8");
        assert!(
            output.status.success(),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        stdout
            .lines()
            .map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}")))
            .collect()
    }

    fn line(&self) -> Value {
        let mut lines = self.lines();
        assert_eq!(lines.len(), 1, "{lines:?}");
        lines.remove(0)
    }
}

/// 値の組の名前ごとの結果のうち、`expected` と違うもの。
fn unexpected(results: &Value, expected: bool) -> Vec<String> {
    results
        .as_object()
        .expect("結果は名前ごとのオブジェクト")
        .iter()
        .filter(|(_, v)| v.as_bool() != Some(expected))
        .map(|(k, _)| k.clone())
        .collect()
}

const VALUE_CLASSES: &str = r#"
final class Money { public function __construct(public int $amount) {} }
final class Other { public function __construct(public int $amount) {} }
class Base { private int $secret; public function __construct(int $secret) { $this->secret = $secret; } }
final class Child extends Base { private int $own; public function __construct(int $secret, int $own) { parent::__construct($secret); $this->own = $own; } }
final class Lazy { public int $value; }
final class Node { public ?Node $next = null; public function __construct(public int $value) {} }
#[\AllowDynamicProperties]
final class Bag {}
enum Suit { case Hearts; case Spades; }
final class Deferred { public function __construct(public int $value) {} }
function ghost(int $value): Deferred { return (new ReflectionClass(Deferred::class))->newLazyGhost(static function (Deferred $o) use ($value): void { $o->__construct($value); }); }
function proxy(int $value): Deferred { return (new ReflectionClass(Deferred::class))->newLazyProxy(static fn (): Deferred => new Deferred($value)); }
"#;

#[test]
fn comparing_shared_branches_keeps_only_the_active_path() {
    let result = php(
        "",
        r#"
ini_set('memory_limit', '32M');
$value = [];
for ($i = 0; $i < 17; ++$i) {
    $value = [$value, $value];
}
$array = [&$value];
out(eq_results([[$array, $array]]));
"#,
    )
    .line();
    assert_eq!(result, serde_json::json!([true]));
}

#[test]
fn a_reference_to_a_deep_array_with_long_keys_fits_in_memory() {
    let result = php(
        "",
        r#"
ini_set('memory_limit', '32M');
$key = str_repeat('x', 8192);
$value = [];
for ($i = 0; $i < 128; ++$i) {
    $value = [$key => $value];
}
$array = [&$value];
out(eq_results([[$array, $array]]));
"#,
    )
    .line();
    assert_eq!(result, serde_json::json!([true]));
}

#[test]
fn recursive_arrays_compare_the_other_entries_too() {
    let results = php(
        "",
        r#"
ini_set('memory_limit', '32M');
$a['self'] =& $a;
$b['self'] =& $b;
$a['value'] = $b['value'] = 1;
out(eq_results([[$a, $b]]));
$b['value'] = 2;
out(eq_results([[$a, $b]]));
"#,
    )
    .lines();
    assert_eq!(
        results,
        [serde_json::json!([true]), serde_json::json!([false])]
    );
}

#[test]
fn recursive_arrays_that_branch_back_to_themselves_compare_in_bounded_time() {
    let results = php(
        "",
        r#"
ini_set('memory_limit', '32M');
set_time_limit(10);
$a = ['value' => 1];
$a['left'] =& $a;
$a['right'] =& $a;
$b = ['value' => 1];
$b['left'] =& $b;
$b['right'] =& $b;
out(eq_results([[$a, $b]]));
$b['value'] = 2;
out(eq_results([[$a, $b]]));
"#,
    )
    .lines();
    assert_eq!(
        results,
        [serde_json::json!([true]), serde_json::json!([false])]
    );
}

#[test]
fn long_singleton_chains_fit_in_memory_and_still_compare_keys_and_values() {
    let result = php(
        "",
        r#"
ini_set('memory_limit', '32M');
$value = 1;
for ($i = 0; $i < 50000; ++$i) {
    $value = [$value];
}
$a['self'] =& $a;
$b['self'] =& $b;
out(eq_results([[$value, $value], [$a, $b], [[1], ['x' => 1]], [[1], [true]]]));
"#,
    )
    .line();
    assert_eq!(result, serde_json::json!([true, true, false, false]));
}

#[test]
fn arrays_deeper_than_the_untracked_depth_still_compare_every_level() {
    let results = php(
        "",
        r#"
$a = 1;
$b = 1;
for ($i = 0; $i < 200; ++$i) {
    $a = ['next' => $a, 'i' => $i];
    $b = ['next' => $b, 'i' => $i];
}
out(eq_results([[$a, $b]]));
$c = 2;
for ($i = 0; $i < 200; ++$i) {
    $c = ['next' => $c, 'i' => $i];
}
out(eq_results([[$a, $c]]));
"#,
    )
    .lines();
    assert_eq!(
        results,
        [serde_json::json!([true]), serde_json::json!([false])]
    );
}

#[test]
fn deeply_nested_arrays_compare_within_a_small_memory_margin() {
    // 入れ子の段ごとに再帰する呼び出しの枠は memory_limit に数える。枠が大きいと、メモリの残りが少ない
    // テストで、深い配列の比較がメモリを使い切った(3 万段で約 30 MiB 使っていた)
    let results = php(
        "",
        r#"
function nested(int $last): array {
    $value = $last;
    for ($i = 0; $i < 30000; ++$i) {
        $value = ['k' => $value, 'z' => 1];
    }
    return $value;
}
$expected = nested(0);
$actual = nested(1);
$same = nested(0);
ini_set('memory_limit', (string) (memory_get_usage(true) + (24 << 20)));
out(eq_results([[$expected, $same], [$expected, $actual]]));
"#,
    )
    // Xdebug を読み込むと、再帰が C のスタックも使い、この深さでは先にそちらが尽きる
    .lines_with(&["-n"]);
    assert_eq!(results, [serde_json::json!([true, false])]);
}

#[test]
fn long_chains_of_objects_compare_without_exhausting_the_stack() {
    // Xdebug を読み込むと、関数の呼び出し1つあたりに使う C のスタックが増える(ptest のワーカーは
    // develop のモードを外して動かす)。比べる1段ごとの呼び出しが多いと、この長さで php が落ちた
    let results = php(
        "final class Link { public function __construct(public int $value, public ?Link $next = null) {} }",
        r#"
function chain(int $length, int $last): Link {
    $link = new Link($last);
    for ($i = 1; $i < $length; ++$i) {
        $link = new Link($i, $link);
    }
    return $link;
}
out(eq_results([[chain(9000, 0), chain(9000, 0)]]));
out(eq_results([[chain(9000, 0), chain(9000, 1)]]));
"#,
    )
    .lines_with(&["-d", "xdebug.mode=off"]);
    assert_eq!(
        results,
        [serde_json::json!([true]), serde_json::json!([false])]
    );
}

#[test]
fn values_of_the_confirmations_are_equal() {
    let results = php(
        VALUE_CLASSES,
        r#"
$cycle = function (int $value): Node { $node = new Node($value); $node->next = $node; return $node; };
$lazy = new Lazy();
$set = new Lazy(); $set->value = 1;
$closure = static fn () => 1;
$bag1 = new Bag(); $bag1->x = 1; $bag2 = new Bag(); $bag2->x = 1;
out(eq_results([
    'int' => [1, 1],
    'array order' => [['a' => 1, 'b' => 2], ['b' => 2, 'a' => 1]],
    'nested array order' => [['x' => ['a' => 1, 'b' => [1, 2]]], ['x' => ['b' => [1, 2], 'a' => 1]]],
    'value object' => [new Money(100), new Money(100)],
    'string' => ['a', 'a'],
    'null' => [null, null],
    'float' => [1.5, 1.5],
    'private and parent private' => [new Child(1, 2), new Child(1, 2)],
    'dynamic properties' => [$bag1, $bag2],
    'both uninitialized' => [new Lazy(), new Lazy()],
    'cycle' => [$cycle(1), $cycle(1)],
    'same closure' => [$closure, $closure],
    'date' => [new DateTimeImmutable('2020-01-01 00:00:00', new DateTimeZone('UTC')), new DateTimeImmutable('2020-01-01 09:00:00', new DateTimeZone('Asia/Tokyo'))],
    'enum' => [Suit::Hearts, Suit::Hearts],
    'object in array' => [[new Money(1)], [new Money(1)]],
    'lazy ghosts' => [ghost(1), ghost(1)],
    'lazy proxies' => [proxy(1), proxy(1)],
    'lazy ghost and object' => [ghost(1), new Deferred(1)],
]));
"#,
    )
    .line();

    assert_eq!(unexpected(&results, true), Vec::<String>::new());
}

#[test]
fn values_of_the_counterexamples_are_not_equal() {
    let results = php(
        VALUE_CLASSES,
        r#"
$cycle = function (int $value): Node { $node = new Node($value); $node->next = $node; return $node; };
$set = new Lazy(); $set->value = 1;
$bag1 = new Bag(); $bag1->x = 1; $bag2 = new Bag(); $bag2->y = 1;
out(eq_results([
    'int and string' => [1, '1'],
    'zero and string' => [0, 'a'],
    'list order' => [[1, 2], [2, 1]],
    'int and float' => [1, 1.0],
    'null and false' => [null, false],
    'missing key' => [['a' => 1], ['a' => 1, 'b' => null]],
    'other class' => [new Money(100), new Other(100)],
    'other amount' => [new Money(100), new Money(200)],
    'parent private differs' => [new Child(1, 2), new Child(9, 2)],
    'own private differs' => [new Child(1, 2), new Child(1, 9)],
    'dynamic properties differ' => [$bag1, $bag2],
    'one uninitialized' => [new Lazy(), $set],
    'cycle differs' => [$cycle(1), $cycle(2)],
    'other closure' => [static fn () => 1, static fn () => 1],
    'other date' => [new DateTimeImmutable('2020-01-01'), new DateTimeImmutable('2020-01-02')],
    'date classes' => [new DateTimeImmutable('2020-01-01'), new DateTime('2020-01-01')],
    'enum' => [Suit::Hearts, Suit::Spades],
    'array and object' => [['amount' => 1], new Money(1)],
    'lazy ghosts' => [ghost(1), ghost(2)],
    'lazy proxies' => [proxy(1), proxy(2)],
    'lazy ghost and object' => [ghost(1), new Deferred(2)],
]));
"#,
    )
    .line();

    assert_eq!(unexpected(&results, false), Vec::<String>::new());
}

#[test]
fn assert_ne_fails_on_equal_values_and_passes_on_different_ones() {
    let result = php(
        VALUE_CLASSES,
        r#"
out([
    'equal' => in_test(static fn () => assert_ne(new Money(1), new Money(1)))['failures'] !== [],
    'different' => in_test(static fn () => assert_ne(1, '1'))['failures'] === [],
]);
"#,
    )
    .line();

    assert_eq!(result["equal"], true);
    assert_eq!(result["different"], true);
}

#[test]
fn assert_same_compares_instances_and_otherwise_strict_identity() {
    let result = php(
        VALUE_CLASSES,
        r#"
$money = new Money(1);
$passes = static fn (callable $body): bool => in_test($body)['failures'] === [];
out([
    'same instance' => $passes(static fn () => assert_same($money, $money)),
    'equal instances' => $passes(static fn () => assert_same(new Money(1), new Money(1))),
    'same int' => $passes(static fn () => assert_same(1, 1)),
    'int and float' => $passes(static fn () => assert_same(1, 1.0)),
]);
"#,
    )
    .line();

    assert_eq!(result["same instance"], true);
    assert_eq!(result["equal instances"], false);
    assert_eq!(result["same int"], true);
    assert_eq!(result["int and float"], false);
}

#[test]
fn assert_true_false_and_null_accept_only_that_exact_value() {
    let result = php(
        "",
        r#"
$passes = static fn (callable $body): bool => in_test($body)['failures'] === [];
out([
    'true' => $passes(static fn () => assert_true(true)),
    'one' => $passes(static fn () => assert_true(1)),
    'false' => $passes(static fn () => assert_false(false)),
    'zero' => $passes(static fn () => assert_false(0)),
    'null' => $passes(static fn () => assert_null(null)),
    'empty string' => $passes(static fn () => assert_null('')),
    'no exception' => $passes(static fn () => assert_no_exception()),
    'fail' => $passes(static fn () => fail('理由')),
]);
"#,
    )
    .line();

    let expected = serde_json::json!({
        "true": true, "one": false, "false": true, "zero": false,
        "null": true, "empty string": false, "no exception": true, "fail": false,
    });
    assert_eq!(result, expected);
}

#[test]
fn caught_assertion_failure_stays_recorded() {
    let result = php(
        "",
        r#"
out(in_test(static function (): void {
    try {
        assert_eq(1, 2);
    } catch (\Throwable) {
    }
}));
"#,
    )
    .line();

    assert_eq!(result["thrown"], Value::Null);
    let failures = result["failures"].as_array().unwrap();
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0]["kind"], "assertion");
}

#[test]
fn failure_record_has_the_call_site_values_and_trace_without_ptest_functions() {
    let result = php(
        "function helper(): void\n{\n    assert_eq(['a' => 1], ['a' => 2], 'メッセージ');\n}\n",
        "out(in_test(static fn () => helper()));\n",
    )
    .line();

    assert_eq!(result["thrown"], "Ptest\\AssertionFailed");
    let failure = &result["failures"][0];
    assert_eq!(failure["kind"], "assertion");
    assert!(
        failure["message"].as_str().unwrap().contains("メッセージ"),
        "{failure}"
    );
    assert!(
        failure["file"].as_str().unwrap().ends_with("script.php"),
        "{failure}"
    );
    // helper() の中の assert_eq の行
    let line = failure["line"].as_u64().unwrap();
    let trace = failure["trace"].as_array().unwrap();
    assert_eq!(trace[0]["line"].as_u64(), Some(line), "{failure}");
    assert_eq!(trace[0]["function"], "helper");
    assert!(
        trace
            .iter()
            .all(|frame| frame["file"].as_str().unwrap().ends_with("script.php")),
        "{failure}"
    );
    assert_eq!(
        failure["differences"],
        serde_json::json!([{"path": "['a']", "expected": "1", "actual": "2"}])
    );
}

#[test]
fn only_comparing_assertions_have_expected_and_actual() {
    let lines = php(
        "",
        r#"
foreach ([
    static fn () => assert_eq(1, 2),
    static fn () => assert_ne(1, 1),
    static fn () => assert_same(1, 2),
    static fn () => assert_true(false),
    static fn () => assert_false(true),
    static fn () => assert_null(1),
    static fn () => assert_throws(\RuntimeException::class, static fn () => null),
    static fn () => fail('x'),
] as $body) {
    $failure = in_test($body)['failures'][0];
    out([array_key_exists('expected', $failure), array_key_exists('actual', $failure)]);
}
"#,
    )
    .lines();

    let has: Vec<bool> = lines.iter().map(|l| l[0] == true && l[1] == true).collect();
    assert_eq!(
        has,
        vec![true, true, true, false, false, false, false, false]
    );
}

#[test]
fn assert_throws_returns_the_exception_of_the_class_or_a_subclass() {
    let result = php(
        "",
        r#"
$result = in_test(static function (): string {
    $error = assert_throws(\LogicException::class, static fn () => throw new \InvalidArgumentException('中身'));
    return $error::class . ':' . $error->getMessage();
});
out($result);
"#,
    )
    .line();

    assert_eq!(result["failures"], serde_json::json!([]));
    assert_eq!(result["returned"], "InvalidArgumentException:中身");
}

#[test]
fn assert_throws_fails_when_nothing_or_another_class_is_thrown() {
    let lines = php(
        "",
        r#"
out(in_test(static fn () => assert_throws(\LogicException::class, static fn () => null)));
out(in_test(static fn () => assert_throws(\LogicException::class, static fn () => throw new \RuntimeException('別'))));
"#,
    )
    .lines();

    for line in &lines {
        assert_eq!(line["failures"].as_array().unwrap().len(), 1, "{line}");
        assert_eq!(line["failures"][0]["kind"], "assertion");
        assert_eq!(line["thrown"], "Ptest\\AssertionFailed");
    }
    let other = lines[1]["failures"][0]["message"].as_str().unwrap();
    assert!(
        other.contains("RuntimeException") && other.contains("別"),
        "{other}"
    );
}

#[test]
fn assertion_failure_inside_assert_throws_is_an_assertion_failure_not_the_expected_exception() {
    let result = php(
        "",
        "out(in_test(static fn () => assert_throws(\\Throwable::class, static fn () => assert_eq(1, 2))));\n",
    )
    .line();

    assert_eq!(result["failures"].as_array().unwrap().len(), 1);
    assert_eq!(result["failures"][0]["kind"], "assertion");
    assert_eq!(result["thrown"], "Ptest\\AssertionFailed");
}

#[test]
fn cleanup_and_context_outside_a_test_are_errors() {
    let result = php(
        "final class Box { public int $value = 0; }\n",
        r#"
$errors = [];
foreach ([static fn () => cleanup(static fn () => null), static fn () => context(Box::class)] as $call) {
    try {
        $call();
        $errors[] = null;
    } catch (\Throwable $error) {
        $errors[] = $error::class;
    }
}
out($errors);
"#,
    )
    .line();

    // どちらも何かを投げる(投げるクラスは仕様が定めていない)
    let errors = result.as_array().unwrap();
    assert_eq!(errors.len(), 2);
    assert!(errors.iter().all(Value::is_string), "{result}");
}

#[test]
fn context_is_one_instance_per_class_within_a_test_and_new_in_the_next() {
    let result = php(
        "final class Box { public int $value = 0; }\n",
        r#"
$first = in_test(static function (): array {
    context(Box::class)->value = 5;
    return [context(Box::class)->value, context('\Box') === context(Box::class)];
})['returned'];
$second = in_test(static fn () => context(Box::class)->value)['returned'];
$anonymous = in_test(static function (): bool {
    $class = (new class { public int $n = 0; })::class;
    context($class)->n = 3;
    return context($class)->n === 3;
})['returned'];
out([$first, $second, $anonymous]);
"#,
    )
    .line();

    assert_eq!(result, serde_json::json!([[5, true], 0, true]));
}

#[test]
fn context_of_a_class_whose_constructor_needs_arguments_throws() {
    let result = php(
        "final class NeedsArgument { public function __construct(public int $n) {} }\n",
        "out(in_test(static fn () => context(NeedsArgument::class)));\n",
    )
    .line();

    assert_eq!(result["thrown"], "ArgumentCountError");
}

#[test]
fn expected_and_actual_are_php_like_and_cut_short() {
    let lines = php(
        VALUE_CLASSES,
        r#"
$cycle = new Node(1); $cycle->next = $cycle;
$deep = []; for ($i = 0; $i < 20; $i++) { $deep = [$deep]; }
foreach ([
    ['list' => [1, 'a'], 'map' => ['k' => true]],
    new Money(100),
    $cycle,
    str_repeat('x', 100000),
    range(1, 1000),
    $deep,
    "改行\nと\xE9",
] as $value) {
    $failure = in_test(static fn () => assert_eq($value, null))['failures'][0];
    out($failure['expected']);
}
"#,
    )
    .lines();

    let texts: Vec<&str> = lines.iter().map(|l| l.as_str().unwrap()).collect();
    assert!(texts[0].contains("list"), "{}", texts[0]);
    assert!(
        texts[1].contains("Money") && texts[1].contains("100"),
        "{}",
        texts[1]
    );
    assert!(texts[2].contains("Node"), "{}", texts[2]);
    for text in &texts[3..6] {
        assert!(text.len() < 30000, "{}", text.len());
    }
    // UTF-8 として正しくないバイトも、置き換え文字にせずに読める形で書く
    assert!(texts[6].contains("改行"), "{}", texts[6]);
    assert!(!texts[6].contains('\u{FFFD}'), "{}", texts[6]);
}

#[test]
fn exception_from_initializing_a_lazy_object_is_thrown_by_assert_eq() {
    let result = php(
        VALUE_CLASSES,
        r#"
$broken = (new ReflectionClass(Deferred::class))->newLazyGhost(static function (): void { throw new RuntimeException('init'); });
out(in_test(static fn () => assert_eq($broken, ghost(1))));
"#,
    )
    .line();

    assert_eq!(result["thrown"], "RuntimeException");
    assert_eq!(result["failures"], serde_json::json!([]));
}

#[test]
fn nested_assertion_in_a_lazy_initializer_does_not_change_the_outer_difference() {
    let results = php(
        VALUE_CLASSES,
        r#"
foreach ([false, true] as $nested) {
    $ghost = (new ReflectionClass(Deferred::class))->newLazyGhost(
        static function (Deferred $object) use ($nested): void {
            if ($nested) {
                try { assert_eq([1], [2]); } catch (\Ptest\AssertionFailed) {}
            }
            $object->value = 1;
        }
    );
    // 先頭の値を表示する途中で別の差分を作っても、後続の値を省略する位置は同じ。
    $wide = array_fill(0, 80, str_repeat("\xff", 100));
    $result = in_test(static fn () => assert_eq([$ghost, ...array_fill(0, 49, $wide)], []));
    $outer = end($result['failures']);
    out([count($result['failures']), array_map('strlen', array_column($outer['differences'], 'expected'))]);
}
"#,
    )
    .lines();
    assert_eq!(results[0][0], 1);
    assert_eq!(results[1][0], 2);
    let widths = results[0][1].as_array().unwrap();
    assert!(widths.last().unwrap().as_u64().unwrap() < widths[1].as_u64().unwrap());
    assert_eq!(results[0][1], results[1][1]);
}

#[test]
fn expected_and_actual_show_lazy_objects_with_their_initialized_values() {
    let result = php(
        VALUE_CLASSES,
        "out(in_test(static fn () => assert_eq([1, ghost(31415)], [2, proxy(27182)])));\n",
    )
    .line();

    let failure = &result["failures"][0];
    assert_eq!(
        failure["differences"][1],
        serde_json::json!({"path": "[1]->value", "expected": "31415", "actual": "27182"}),
        "{failure}"
    );
}
