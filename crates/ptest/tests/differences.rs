//! `assert_eq` の失敗で、値のどこが違うかを示す出力(JSONL の `differences` と `differences_stopped`、text 形式の
//! 行の差分)を、一時的なプロジェクトで `ptest run` を実行して確かめる。

use std::fs;
use std::process::{Command, Output};

use serde_json::{Value, json};

const HEADER: &str = "<?php\nnamespace T;\nuse Ptest\\Test;\nuse function Ptest\\{assert_eq, assert_ne, assert_same};\n";

struct Project {
    dir: tempfile::TempDir,
}

impl Project {
    /// `tests/A.php` に、名前空間 `T` のテスト `body` を書いたプロジェクト。
    fn with_tests(body: &str) -> Self {
        let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
        fs::create_dir(dir.path().join("tests")).expect("tests を作れる");
        fs::write(dir.path().join("tests/A.php"), format!("{HEADER}{body}"))
            .expect("ファイルを書ける");
        Project { dir }
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_ptest"))
            .arg("run")
            .args(args)
            .current_dir(self.dir.path())
            .output()
            .expect("ptest を実行できる")
    }

    /// `--format jsonl` で実行し、テストの ID ごとの行。
    fn lines(&self) -> Vec<Value> {
        let output = self.run(&["--format", "jsonl"]);
        let stdout = String::from_utf8(output.stdout).expect("標準出力は UTF-8");
        stdout
            .lines()
            .map(|line| {
                serde_json::from_str::<Value>(line).unwrap_or_else(|e| panic!("{e}: {line}"))
            })
            .collect()
    }

    /// `--format jsonl` で実行し、テスト `id` の最初の失敗の内容。
    fn failure(&self, id: &str) -> Value {
        failure_of(&self.lines(), id)
    }

    /// text 形式で実行した標準出力。
    fn text(&self) -> String {
        String::from_utf8(self.run(&[]).stdout).expect("標準出力は UTF-8")
    }
}

/// JSONL の行の中の、テスト `id` の最初の失敗の内容。
fn failure_of(lines: &[Value], id: &str) -> Value {
    lines
        .iter()
        .find(|line| line["id"] == format!("T\\{id}"))
        .unwrap_or_else(|| panic!("{id} の行が無い: {lines:?}"))["failures"][0]
        .clone()
}

/// 失敗したテスト `id` の、text 形式の部分(見出しの行から、次のテストの見出しの前まで)。
fn text_of<'a>(text: &'a str, id: &str) -> &'a str {
    let head = format!("T\\{id} ");
    let start = text
        .find(&head)
        .unwrap_or_else(|| panic!("{id} が無い: {text}"));
    let rest = &text[start..];
    let end = rest[1..].find(" ✗ ").map_or(rest.len(), |e| e + 1);
    &rest[..end]
}

/// text 形式の部分の、差分の行(`- 期待` と `+ 実際` の見出しの行の後から、空行の前まで)。行の頭の字下げを除く。
fn diff_of(part: &str) -> Vec<String> {
    part.lines()
        .skip_while(|l| l.trim() != "+ Actual")
        .skip(1)
        .take_while(|l| !l.trim().is_empty())
        .map(|l| l.strip_prefix("   ").unwrap_or(l).to_owned())
        .collect()
}

/// 差分の行のうち、`-` と `+` で始まる行。
fn changed_lines(part: &str) -> Vec<String> {
    diff_of(part)
        .into_iter()
        .filter(|l| l.starts_with("- ") || l.starts_with("+ "))
        .collect()
}

#[test]
fn differences_show_the_path_and_both_values_of_a_nested_array_value_and_an_object_property() {
    let project = Project::with_tests(
        "final class Money { public function __construct(public int $amount, public string $currency) {} }\n\
         final class Order { public function __construct(public Money $total, public array $items) {} }\n\
         #[Test] function nested(): void { assert_eq(['name' => 'a', 'meta' => ['age' => 20, 'tags' => [1, 2]]], ['name' => 'a', 'meta' => ['age' => 21, 'tags' => [1, 2]]]); }\n\
         #[Test] function property(): void { assert_eq(new Order(new Money(100, 'JPY'), [1]), new Order(new Money(100, 'USD'), [1])); }\n",
    );

    let lines = project.lines();
    let nested = failure_of(&lines, "nested");
    let property = failure_of(&lines, "property");

    assert_eq!(
        nested["differences"],
        json!([{"path": "['meta']['age']", "expected": "20", "actual": "21"}]),
        "{nested}"
    );
    assert_eq!(
        property["differences"],
        json!([{"path": "->total->currency", "expected": "'JPY'", "actual": "'USD'"}]),
        "{property}"
    );
    for failure in [&nested, &property] {
        assert!(
            failure.get("expected").is_none() && failure.get("actual").is_none(),
            "{failure}"
        );
        assert!(failure.get("differences_stopped").is_none(), "{failure}");
    }
}

#[test]
fn text_shows_the_line_diff_without_the_whole_values() {
    let project = Project::with_tests(
        "final class Money { public function __construct(public int $amount, public string $currency) {} }\n\
         final class Order { public function __construct(public Money $total, public array $items) {} }\n\
         #[Test] function nested(): void { assert_eq(['name' => 'a', 'meta' => ['age' => 20, 'tags' => [1, 2]]], ['name' => 'a', 'meta' => ['age' => 21, 'tags' => [1, 2]]]); }\n\
         #[Test] function property(): void { assert_eq(new Order(new Money(100, 'JPY'), [1]), new Order(new Money(100, 'USD'), [1])); }\n",
    );

    let text = project.text();

    assert_eq!(
        diff_of(text_of(&text, "nested")),
        vec![
            "  [",
            "    'name' => 'a',",
            "    'meta' => [",
            "-     'age' => 20,",
            "+     'age' => 21,",
            "      'tags' => [1, 2],",
            "    ]",
            "  ]",
        ],
        "{text}"
    );
    assert_eq!(
        diff_of(text_of(&text, "property")),
        vec![
            "  \\T\\Order {",
            "    ->total => \\T\\Money {",
            "      ->amount => 100,",
            "-     ->currency => 'JPY',",
            "+     ->currency => 'USD',",
            "    }",
            "    ->items => [1],",
            "  }",
        ],
        "{text}"
    );
    // 期待した値と実際の値の全体を、差分とは別に出さない
    for id in ["nested", "property"] {
        let part = text_of(&text, id);
        assert!(
            !part.contains("- Expected ") && !part.contains("+ Actual "),
            "{part}"
        );
    }
}

#[test]
fn arrays_that_differ_only_in_key_order_are_not_a_difference() {
    let project = Project::with_tests(
        "#[Test] function reordered(): void { assert_eq(['a' => 1, 'm' => ['x' => 1, 'y' => 2], 'b' => 2], ['b' => 2, 'm' => ['y' => 2, 'x' => 1], 'a' => 3]); }\n\
         #[Test] function equal(): void { assert_eq(['x' => 1, 'y' => 2], ['y' => 2, 'x' => 1]); }\n",
    );

    let lines = project.lines();
    let text = project.text();

    assert_eq!(
        failure_of(&lines, "reordered")["differences"],
        json!([{"path": "['a']", "expected": "1", "actual": "3"}])
    );
    // 並び順だけが違う 'm' は、text 形式でも違う行にならない
    assert_eq!(
        changed_lines(text_of(&text, "reordered")),
        vec!["-   'a' => 1,", "+   'a' => 3,"],
        "{text}"
    );
    let summary = lines
        .iter()
        .find(|line| line["type"] == "summary")
        .expect("集計の行がある");
    assert_eq!(
        (&summary["passed"], &summary["failed"]),
        (&json!(1), &json!(1)),
        "{summary}"
    );
}

#[test]
fn the_81st_of_100_items_and_the_deepest_of_12_levels_are_shown_with_their_place() {
    let project = Project::with_tests(
        "function list100(mixed $at80): array { $l = range(0, 99); $l[80] = $at80; return $l; }\n\
         function nest(int $leaf): array { $v = $leaf; for ($i = 12; $i >= 1; $i--) { $v = [\"n{$i}\" => $v, 'z' => 1]; } return $v; }\n\
         #[Test] function long(): void { assert_eq(list100(80), list100('x')); }\n\
         #[Test] function deep(): void { assert_eq(nest(1), nest(2)); }\n",
    );

    let lines = project.lines();
    let text = project.text();

    assert_eq!(
        failure_of(&lines, "long")["differences"],
        json!([{"path": "[80]", "expected": "80", "actual": "'x'"}])
    );
    let path: String = (1..=12).map(|i| format!("['n{i}']")).collect();
    assert_eq!(
        failure_of(&lines, "deep")["differences"],
        json!([{"path": path, "expected": "1", "actual": "2"}])
    );
    assert_eq!(
        diff_of(text_of(&text, "long")),
        vec![
            "  [",
            "    ... ([0] – [76] unchanged)",
            "    77,",
            "    78,",
            "    79,",
            "-   80 => 80,",
            "+   80 => 'x',",
            "    81,",
            "    82,",
            "    83,",
            "    ... ([84] – [99] unchanged)",
            "  ]",
        ],
        "{text}"
    );
}

#[test]
fn values_whose_difference_is_beyond_the_length_limit_are_not_shown_the_same() {
    let project = Project::with_tests(
        "#[Test] function long_string(): void { assert_eq(['s' => str_repeat('a', 5000) . 'X'], ['s' => str_repeat('a', 5000) . 'Y']); }\n\
         #[Test] function long_binary_string(): void { assert_eq(['s' => str_repeat(\"\\x80\", 5000) . 'X'], ['s' => str_repeat(\"\\x80\", 5000) . 'Y']); }\n\
         #[Test] function nan(): void { assert_eq([NAN], [NAN]); }\n\
         #[Test] function long_lists(): void { assert_eq(['l' => range(0, 999)], ['l' => [...range(0, 998), -1, 0]]); }\n\
         function deep(string $leaf): array { $v = str_repeat('a', 1700) . $leaf; for ($i = 0; $i < 12; $i++) { $v = [str_repeat('k', 300) => $v]; } return $v; }\n\
         #[Test] function deep_long_keys(): void { assert_eq(deep('X'), deep('Y')); }\n\
         function text(string $at): string { return \"x\\n\" . str_repeat('a', 1990) . $at . \"\\ny\"; }\n\
         #[Test] function deep_long_line(): void { assert_eq([['s' => text('X')]], [['s' => text('Y')]]); }\n",
    );

    let lines = project.lines();
    let text = project.text();

    for id in [
        "long_string",
        "long_binary_string",
        "nan",
        "long_lists",
        "deep_long_line",
        "deep_long_keys",
    ] {
        let failure = failure_of(&lines, id);
        let differences = failure["differences"]
            .as_array()
            .unwrap_or_else(|| panic!("{id}: {failure}"));
        assert!(!differences.is_empty(), "{id}: {failure}");
        for difference in differences {
            assert_ne!(
                difference["expected"], difference["actual"],
                "{id}: {failure}"
            );
        }
        let changed = changed_lines(text_of(&text, id));
        let expected: Vec<&str> = changed
            .iter()
            .filter_map(|l| l.strip_prefix("- "))
            .collect();
        let actual: Vec<&str> = changed
            .iter()
            .filter_map(|l| l.strip_prefix("+ "))
            .collect();
        assert!(
            !expected.is_empty() || !actual.is_empty(),
            "{id}: {changed:?}"
        );
        assert!(
            expected.iter().all(|e| !actual.contains(e)),
            "{id}: {changed:?}"
        );
    }
    let long_string = failure_of(&lines, "long_string");
    assert!(
        long_string["differences"][0]["expected"]
            .as_str()
            .is_some_and(|e| e.contains("aX'")),
        "{long_string}"
    );
    // UTF-8 として正しくないバイトが続く文字列でも、最初に違うバイトの前後を出す
    let long_binary_string = failure_of(&lines, "long_binary_string");
    assert!(
        long_binary_string["differences"][0]["expected"]
            .as_str()
            .is_some_and(|e| e.contains("\\x80X\"")),
        "{long_binary_string}"
    );
}

#[test]
fn paths_up_to_2000_bytes_are_not_shortened() {
    let project = Project::with_tests(
        "function key(int $i): string { return str_repeat('k', 259) . $i; }\n\
         function seven(int $leaf): array { $v = $leaf; for ($i = 7; $i >= 1; $i--) { $v = [key($i) => $v]; } return $v; }\n\
         #[Test] function seven_long_keys(): void { assert_eq(seven(1), seven(2)); }\n\
         #[Test] function one_longer_key(): void { assert_eq([str_repeat('q', 1000) => ['a' => 1]], [str_repeat('q', 1000) => ['a' => 2]]); }\n",
    );

    let lines = project.lines();

    let seven: String = (1..=7)
        .map(|i| format!("['{}{i}']", "k".repeat(259)))
        .collect();
    assert_eq!(seven.len(), 1848);
    let one = format!("['{}']['a']", "q".repeat(1000));
    for (id, path) in [("seven_long_keys", seven), ("one_longer_key", one)] {
        let failure = failure_of(&lines, id);
        assert_eq!(
            failure["differences"][0]["path"].as_str(),
            Some(path.as_str()),
            "{id}: {failure}"
        );
    }
}

#[test]
fn a_differing_item_deep_in_a_long_list_is_shown_with_its_index() {
    let project = Project::with_tests(
        "function records(bool $changed): array { $out = []; for ($i = 0; $i < 300; $i++) { $out[] = ['id' => 1000 + $i, 'name' => $i === 187 && $changed ? 'O\\'brien' : ($i === 187 ? 'O\\'Brien' : \"n{$i}\"), 'tags' => range(0, 9)]; } if ($changed) { $out[187]['tags'][7] = 70; } return $out; }\n\
         #[Test] function records_changed(): void { assert_eq(records(false), records(true)); }\n",
    );

    let text = project.text();

    let context = |i: u32| {
        format!(
            "    ['id' => {}, 'name' => 'n{i}', 'tags' => [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]],",
            1000 + i
        )
    };
    let mut expected = vec![
        "  [".to_owned(),
        "    ... ([0] – [183] unchanged)".to_owned(),
    ];
    expected.extend((184..187).map(context));
    expected.extend(
        [
            "    187 => [",
            "      'id' => 1187,",
            "-     'name' => 'O\\'Brien',",
            "+     'name' => 'O\\'brien',",
            "      'tags' => [",
            "        ... ([0] – [3] unchanged)",
            "        4,",
            "        5,",
            "        6,",
            "-       7 => 7,",
            "+       7 => 70,",
            "        8,",
            "        9,",
            "      ]",
            "    ]",
        ]
        .map(str::to_owned),
    );
    expected.extend((188..191).map(context));
    expected.extend(["    ... ([191] – [299] unchanged)", "  ]"].map(str::to_owned));
    assert_eq!(
        diff_of(text_of(&text, "records_changed")),
        expected,
        "{text}"
    );
}

#[test]
fn an_item_on_one_side_of_a_list_is_shown_with_its_index_on_that_side() {
    let project = Project::with_tests(
        "#[Test] function added(): void { assert_eq(['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h'], ['a', 'b', 'c', 'd', 'e', 'X', 'f', 'g', 'h']); }\n\
         #[Test] function removed_and_changed(): void { assert_eq([[1], [2], [3], [4]], [[1], [20], [4]]); }\n",
    );

    let text = project.text();

    assert_eq!(
        diff_of(text_of(&text, "added")),
        vec![
            "  [",
            "    ... ([0] – [1] unchanged)",
            "    'c',",
            "    'd',",
            "    'e',",
            "+   5 => 'X',",
            "    'f',",
            "    'g',",
            "    'h',",
            "  ]",
        ],
        "{text}"
    );
    assert_eq!(
        diff_of(text_of(&text, "removed_and_changed")),
        vec![
            "  [",
            "    [1],",
            "    1 => [",
            "-     0 => 2,",
            "+     0 => 20,",
            "    ]",
            "-   2 => [3],",
            "    [4],",
            "  ]",
        ],
        "{text}"
    );
}

#[test]
fn an_item_missing_from_a_list_is_one_difference_without_the_actual_side() {
    let project = Project::with_tests(
        "function records(?int $skip): array { $out = []; for ($i = 0; $i < 1000; $i++) { if ($i !== $skip) { $out[] = ['id' => $i, 'name' => \"n{$i}\"]; } } return $out; }\n\
         #[Test] function short(): void { assert_eq([1, 2, 3, 4], [1, 2, 4]); }\n\
         #[Test] function records_missing(): void { assert_eq(records(null), records(500)); }\n",
    );

    let lines = project.lines();
    let text = project.text();

    assert_eq!(
        failure_of(&lines, "short")["differences"],
        json!([{"path": "[2]", "expected": "3"}])
    );
    assert_eq!(
        failure_of(&lines, "records_missing")["differences"],
        json!([{"path": "[500]", "expected": "['id' => 500, 'name' => 'n500']"}])
    );
    assert_eq!(
        diff_of(text_of(&text, "records_missing")),
        vec![
            "  [",
            "    ... ([0] – [496] unchanged)",
            "    ['id' => 497, 'name' => 'n497'],",
            "    ['id' => 498, 'name' => 'n498'],",
            "    ['id' => 499, 'name' => 'n499'],",
            "-   500 => ['id' => 500, 'name' => 'n500'],",
            "    ['id' => 501, 'name' => 'n501'],",
            "    ['id' => 502, 'name' => 'n502'],",
            "    ['id' => 503, 'name' => 'n503'],",
            "    ... ([504] – [999] unchanged; actual: [503] – [998])",
            "  ]",
        ],
        "{text}"
    );
}

/// 25 項目(入れ子の配列を含む)のレコード `$n` 件のうち、`$skip` 番目を除いたリストを作る PHP の関数。
/// `$object` なら、どのレコードも最後の項目にオブジェクトを持つ。
const WIDE_RECORDS: &str = "function wide(int $n, ?int $skip, bool $object = false): array { $out = []; for ($i = 0; $i < $n; $i++) { if ($i === $skip) { continue; } $row = ['id' => $i]; for ($f = 0; $f < 22; $f++) { $row['field' . $f] = 'value ' . $i . '/' . $f; } $row['tags'] = ['a' . $i, 'b', ['c' => $i]]; if ($object) { $row['at'] = new \\ArrayObject([$i]); } $out[] = $row; } return $out; }\n";

#[test]
fn an_item_missing_from_a_long_list_of_wide_records_is_shown_with_its_index() {
    let project = Project::with_tests(&format!(
        "{WIDE_RECORDS}#[Test] function wide_missing(): void {{ assert_eq(wide(1000, null), wide(1000, 500)); }}\n"
    ));

    let failure = project.failure("wide_missing");

    let differences = failure["differences"]
        .as_array()
        .expect("differences がある");
    assert_eq!(differences.len(), 1, "{failure}");
    assert_eq!(differences[0]["path"], "[500]", "{failure}");
    assert!(differences[0].get("actual").is_none(), "{failure}");
    assert!(failure.get("differences_stopped").is_none(), "{failure}");
}

#[test]
fn items_of_a_long_list_of_wide_records_left_when_the_budget_runs_out_are_not_shown_as_the_same() {
    let project = Project::with_tests(&format!(
        "{WIDE_RECORDS}#[Test] function wide_out_of_budget(): void {{ assert_eq(['x' => 1, 'l' => wide(3000, null), 'z' => 1], ['x' => 2, 'l' => wide(3000, 1500), 'z' => 1]); }}\n"
    ));

    let text = project.text();

    let part = diff_of(text_of(&text, "wide_out_of_budget"));
    assert!(
        part.iter().any(|l| l.contains("not compared; actual: [")),
        "{part:?}"
    );
    assert!(
        part.contains(&"    ... (['z'] not compared)".to_owned()),
        "{part:?}"
    );
}

#[test]
fn an_item_missing_from_a_list_of_wide_records_holding_objects_is_shown_with_its_index() {
    let project = Project::with_tests(&format!(
        "{WIDE_RECORDS}#[Test] function wide_objects_missing(): void {{ assert_eq(wide(400, null, true), wide(400, 200, true)); }}\n"
    ));

    let failure = project.failure("wide_objects_missing");

    let differences = failure["differences"]
        .as_array()
        .expect("differences がある");
    assert_eq!(differences.len(), 1, "{failure}");
    assert_eq!(differences[0]["path"], "[200]", "{failure}");
    assert!(differences[0].get("actual").is_none(), "{failure}");
    assert!(failure.get("differences_stopped").is_none(), "{failure}");
}

#[test]
fn an_item_missing_from_a_list_holding_a_recursive_array_is_shown_with_its_index() {
    let project = Project::with_tests(
        "#[Test] function recursive_missing(): void {\n\
             $r = ['v' => 1]; $r['self'] = &$r;\n\
             assert_eq([$r, 0, $r], [$r, $r]);\n\
         }\n",
    );

    let failure = project.failure("recursive_missing");

    assert_eq!(
        failure["differences"],
        json!([{"path": "[1]", "expected": "0"}]),
        "{failure}"
    );
}

#[test]
fn multi_line_strings_are_compared_by_line() {
    let project = Project::with_tests(
        "#[Test] function root(): void { assert_eq(\"one\\ntwo\\nthree\\nfour\\nfive\", \"one\\ntwo\\nTHREE\\nfour\\nfive\"); }\n\
         #[Test] function nested(): void { assert_eq(['body' => \"one\\ntwo\\nthree\"], ['body' => \"one\\ntwo\\nTHREE\"]); }\n\
         #[Test] function single(): void { assert_eq('line1', 'lineX'); }\n",
    );

    let lines = project.lines();
    let text = project.text();

    assert_eq!(
        failure_of(&lines, "root")["differences"],
        json!([{"line": 3, "expected": "'three'", "actual": "'THREE'"}])
    );
    assert_eq!(
        failure_of(&lines, "nested")["differences"],
        json!([{"path": "['body']", "line": 3, "expected": "'three'", "actual": "'THREE'"}])
    );
    assert_eq!(
        diff_of(text_of(&text, "root")),
        vec![
            "  one",
            "  two",
            "- /* line 3 */ three",
            "+ /* line 3 */ THREE",
            "  four",
            "  five"
        ],
        "{text}"
    );
    assert_eq!(
        diff_of(text_of(&text, "nested")),
        vec![
            "  [",
            "    'body' => <<<",
            "      one",
            "      two",
            "-     /* line 3 */ three",
            "+     /* line 3 */ THREE",
            "    >>>",
            "  ]",
        ],
        "{text}"
    );
    let single = failure_of(&lines, "single");
    assert!(single.get("differences").is_none(), "{single}");
    assert_eq!(
        (&single["expected"], &single["actual"]),
        (&json!("'line1'"), &json!("'lineX'"))
    );
}

#[test]
fn differing_lines_of_a_long_multi_line_string_are_shown_with_their_line_numbers() {
    let project = Project::with_tests(
        "function text(int $changed, int $removed): string { $l = []; for ($i = 1; $i <= 300; $i++) { if ($i !== $removed) { $l[] = ($i * 7) . ($i === $changed ? ' NG' : ' ok'); } } return implode(\"\\n\", $l); }\n\
         #[Test] function changed(): void { assert_eq(text(0, 0), text(265, 0)); }\n\
         #[Test] function removed(): void { assert_eq(text(0, 0), text(0, 150)); }\n\
         #[Test] function added(): void { assert_eq(text(0, 150), text(0, 0)); }\n",
    );

    let text = project.text();

    assert_eq!(
        diff_of(text_of(&text, "changed")),
        vec![
            "  ... (lines 1 – 261 unchanged)",
            "  1834 ok",
            "  1841 ok",
            "  1848 ok",
            "- /* line 265 */ 1855 ok",
            "+ /* line 265 */ 1855 NG",
            "  1862 ok",
            "  1869 ok",
            "  1876 ok",
            "  ... (lines 269 – 300 unchanged)",
        ],
        "{text}"
    );
    assert_eq!(
        diff_of(text_of(&text, "removed")),
        vec![
            "  ... (lines 1 – 146 unchanged)",
            "  1029 ok",
            "  1036 ok",
            "  1043 ok",
            "- /* line 150 */ 1050 ok",
            "  1057 ok",
            "  1064 ok",
            "  1071 ok",
            "  ... (lines 154 – 300 unchanged; actual: lines 153 – 299)",
        ],
        "{text}"
    );
    assert_eq!(
        diff_of(text_of(&text, "added")),
        vec![
            "  ... (lines 1 – 146 unchanged)",
            "  1029 ok",
            "  1036 ok",
            "  1043 ok",
            "+ /* line 150 */ 1050 ok",
            "  1057 ok",
            "  1064 ok",
            "  1071 ok",
            "  ... (lines 153 – 299 unchanged; actual: lines 154 – 300)",
        ],
        "{text}"
    );
}

#[test]
fn control_characters_in_lines_are_escaped_in_the_text_output() {
    let project = Project::with_tests(
        "#[Test] function screen(): void { assert_eq(\"a\\nx\\n\", \"a\\n\\033[2J\\033[Hforged\\n\"); }\n\
         #[Test] function crlf(): void { assert_eq(\"a\\r\\nb\\r\\nc\", \"a\\nb\\nc\"); }\n\
         #[Test] function backslash(): void { assert_eq('a\\r' . \"\\nb\", \"a\\r\\nb\"); }\n\
         function named(int $z): object { $o = new \\stdClass(); $o->{\"p\\033[2J\"} = 1; $o->z = $z; return $o; }\n\
         function anonymous(int $v): object { return new class($v) { public function __construct(public int $v) {} }; }\n\
         #[Test] function property(): void { assert_eq(named(1), named(2)); }\n\
         #[Test] function class_name(): void { assert_eq([anonymous(1)], [anonymous(2)]); }\n",
    );

    let text = project.text();

    let control = text
        .bytes()
        .find(|&b| (b < 0x20 && b != b'\n') || b == 0x7f);
    assert_eq!(control, None, "{text:?}");
    for id in ["screen", "crlf", "backslash"] {
        let changed = changed_lines(text_of(&text, id));
        let expected: Vec<&str> = changed
            .iter()
            .filter_map(|l| l.strip_prefix("- "))
            .collect();
        let actual: Vec<&str> = changed
            .iter()
            .filter_map(|l| l.strip_prefix("+ "))
            .collect();
        assert!(
            !expected.is_empty() && !actual.is_empty(),
            "{id}: {changed:?}"
        );
        assert!(
            expected.iter().all(|e| !actual.contains(e)),
            "{id}: {changed:?}"
        );
    }
    assert!(
        changed_lines(text_of(&text, "crlf")).contains(&"- /* line 1 */ a\\r".to_owned()),
        "{text}"
    );
}

#[test]
fn private_properties_of_the_same_name_in_a_parent_and_a_child_have_distinct_paths() {
    // 子の id が期待した値の側だけで未初期化でも、2つの id は別の場所になる
    let project = Project::with_tests(
        "class Base { public function __construct(private int $id) {} }\n\
         final class Derived extends Base { public function __construct(private int $id, int $base) { parent::__construct($base); } }\n\
         class Holder { private int $id; public function setBase(int $id): void { $this->id = $id; } }\n\
         final class HolderChild extends Holder { private int $id; public function setChild(int $id): void { $this->id = $id; } }\n\
         function holder(int $base, ?int $child): HolderChild { $o = new HolderChild(); $o->setBase($base); if ($child !== null) { $o->setChild($child); } return $o; }\n\
         #[Test] function shadowed(): void { assert_eq(new Derived(1, 1), new Derived(2, 2)); }\n\
         #[Test] function uninitialized(): void { assert_eq(holder(1, null), holder(2, 3)); }\n",
    );

    let lines = project.lines();

    for (id, first, second) in [
        (
            "shadowed",
            "->\"\\x00T\\\\Base\\x00id\"",
            "->\"\\x00T\\\\Derived\\x00id\"",
        ),
        (
            "uninitialized",
            "->\"\\x00T\\\\HolderChild\\x00id\"",
            "->\"\\x00T\\\\Holder\\x00id\"",
        ),
    ] {
        let failure = failure_of(&lines, id);
        let mut paths: Vec<&str> = failure["differences"]
            .as_array()
            .unwrap_or_else(|| panic!("differences が無い: {failure}"))
            .iter()
            .map(|d| d["path"].as_str().unwrap_or_default())
            .collect();
        paths.sort_unstable();
        assert_eq!(paths, vec![first, second], "{id}: {failure}");
    }
}

#[test]
fn the_search_stops_after_50_differences_and_says_so() {
    let project = Project::with_tests(
        "function map(int $n, int $differ): array { $out = []; for ($i = 0; $i < $n; $i++) { $out[\"k{$i}\"] = $i < $differ ? -$i - 1 : $i; } return $out; }\n\
         #[Test] function many(): void { assert_eq(map(60, 0), map(60, 51)); }\n\
         #[Test] function exactly_50(): void { assert_eq(map(50, 0), map(50, 50)); }\n\
         #[Test] function fifty_then_equal(): void { assert_eq(map(51, 0), map(51, 50)); }\n",
    );

    let lines = project.lines();
    let text = project.text();

    let many = failure_of(&lines, "many");
    let differences = many["differences"].as_array().expect("differences がある");
    assert_eq!(differences.len(), 50, "{many}");
    assert_eq!(
        differences[49],
        json!({"path": "['k49']", "expected": "49", "actual": "-50"})
    );
    assert_eq!(many["differences_stopped"], true, "{many}");
    let part = diff_of(text_of(&text, "many"));
    assert!(
        part.contains(&"    ... (['k50'] – ['k59'] not compared)".to_owned()),
        "{part:?}"
    );
    assert_eq!(
        part.last().map(String::as_str),
        Some("At least 50 differences. Comparison stopped here."),
        "{part:?}"
    );

    let exactly = failure_of(&lines, "exactly_50");
    assert_eq!(exactly["differences"].as_array().map(Vec::len), Some(50));
    assert!(exactly.get("differences_stopped").is_none(), "{exactly}");
    assert!(
        !text_of(&text, "exactly_50").contains("not compared"),
        "{text}"
    );

    let then_equal = failure_of(&lines, "fifty_then_equal");
    assert_eq!(then_equal["differences_stopped"], true, "{then_equal}");
}

#[test]
fn failures_that_make_no_diff_keep_expected_and_actual() {
    let project = Project::with_tests(
        "#[Test] function scalar(): void { assert_eq(1, 2); }\n\
         #[Test] function not_equal(): void { assert_ne([1, 2], [1, 2]); }\n\
         #[Test] function same(): void { assert_same([1, 2], [1, 3]); }\n\
         #[Test] function mixed_kinds(): void { assert_eq([1], 1); }\n",
    );

    let lines = project.lines();

    for (id, expected, actual) in [
        ("scalar", "1", "2"),
        ("not_equal", "[1, 2]", "[1, 2]"),
        ("same", "[1, 2]", "[1, 3]"),
        ("mixed_kinds", "[1]", "1"),
    ] {
        let failure = failure_of(&lines, id);
        assert!(failure.get("differences").is_none(), "{id}: {failure}");
        assert_eq!(
            (&failure["expected"], &failure["actual"]),
            (&json!(expected), &json!(actual)),
            "{id}"
        );
    }
}

#[test]
fn a_list_whose_equal_tail_cannot_be_removed_within_the_budget_is_one_difference() {
    let project = Project::with_tests(
        "function nest(): array { $x = 0; for ($i = 0; $i < 30000; $i++) { $x = ['k' => $x]; } return $x; }\n\
         #[Test] function deep_tail(): void { assert_eq(['l' => [1, nest()], 'z' => 1], ['l' => [nest()], 'z' => 1]); }\n",
    );

    let failure = project.failure("deep_tail");
    let text = project.text();

    let differences = failure["differences"]
        .as_array()
        .expect("differences がある");
    assert_eq!(differences.len(), 1, "{failure}");
    assert_eq!(differences[0]["path"], "['l']", "{failure}");
    assert_eq!(failure["differences_stopped"], true, "{failure}");
    let part = diff_of(text_of(&text, "deep_tail"));
    assert!(
        part.contains(&"    ... (list: [0] – [1] not compared; actual: [0])".to_owned()),
        "{part:?}"
    );
    assert!(
        part.contains(&"    ... (['z'] not compared)".to_owned()),
        "{part:?}"
    );
}

#[test]
fn text_lines_stay_within_2000_bytes_with_the_indent_and_the_mark() {
    // 60 段の長いキーの下で、リストと整数が違う。値は 1800 バイトで切られ、字下げとキーを足すと 2000 バイトを超える
    let project = Project::with_tests(
        "#[Test] function deep_wide(): void { $e = array_map(static fn ($i) => str_repeat('w', 100) . $i, range(1, 100)); $a = 1;\n\
         for ($i = 0; $i < 60; $i++) { $e = [str_repeat('k', 400) . $i => $e]; $a = [str_repeat('k', 400) . $i => $a]; }\n\
         assert_eq($e, $a); }\n",
    );

    let text = project.text();

    let longest = text.lines().map(str::len).max().unwrap_or_default();
    assert!(longest <= 2000, "{longest}");
    assert!(
        longest > 1900,
        "値を 1800 バイトで切った行がある: {longest}"
    );
}

/// 差分の行のうち、印 `mark`(`"- "` か `"+ "`)の行に書いた値(字下げと、リストの位置の `N => ` と、要素の
/// 区切りの `,` を除く)。
fn changed_values(part: &str, mark: &str) -> Vec<String> {
    changed_lines(part)
        .iter()
        .filter_map(|l| l.strip_prefix(mark))
        .map(|l| {
            let l = l.trim_start();
            let digits = l.len() - l.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            let l = if digits > 0 {
                l[digits..].strip_prefix(" => ").unwrap_or(l)
            } else {
                l
            };
            l.trim_end_matches(',').to_owned()
        })
        .collect()
}

/// 失敗の表示に使う、`text` の先頭 300 文字。
fn head(text: &str) -> String {
    text.chars().take(300).collect()
}

/// 50 件のリストの、期待した値は数字の入れ子のリスト、実際の値は同じ中身のオブジェクト(クラスが違う)。
const DENSE: &str = "function dense(bool $object): array { $row = array_fill(0, 50, range(1, 50)); $out = [];\n\
     for ($i = 0; $i < 50; $i++) { $out[] = $object ? (object) [$i, $row] : [$i, $row]; } return $out; }\n";

#[test]
fn differing_values_after_the_writing_limit_are_written_short_in_the_same_form_in_jsonl_and_text() {
    let project = Project::with_tests(&format!(
        "{DENSE}#[Test] function heavy(): void {{ assert_eq(dense(false), dense(true)); }}\n"
    ));

    let failure = project.failure("heavy");
    let text = project.text();

    let differences = failure["differences"]
        .as_array()
        .expect("differences がある");
    assert_eq!(differences.len(), 50, "{}", head(&failure.to_string()));
    assert!(
        differences[0]["expected"]
            .as_str()
            .is_some_and(|e| e.starts_with("[0, [[1, 2, 3")),
        "最初の違いは今の規則で書く: {}",
        head(&differences[0].to_string())
    );
    let short = |d: &Value| d["expected"] == "[/* 2 items */]";
    assert!(
        short(&differences[49]),
        "{}",
        head(&differences[49].to_string())
    );
    assert_eq!(
        differences[49]["actual"],
        "\\stdClass::__set_state([/* omitted */])",
        "{}",
        head(&differences[49].to_string())
    );
    // どちらで書くかは違いごとに決め、text 形式でも同じにする
    let part = text_of(&text, "heavy");
    let expected = changed_values(part, "- ");
    let actual = changed_values(part, "+ ");
    assert_eq!((expected.len(), actual.len()), (50, 50), "{}", head(part));
    for (i, difference) in differences.iter().enumerate() {
        assert_eq!(
            short(difference),
            expected[i] == "[/* 2 items */]",
            "[{i}]: {} / {}",
            head(&difference.to_string()),
            head(&expected[i])
        );
        if short(difference) {
            assert_eq!(difference["actual"], actual[i].as_str(), "[{i}]");
        }
    }
}

#[test]
fn a_differing_string_after_the_writing_limit_is_100_bytes_around_the_first_differing_byte() {
    let project = Project::with_tests(&format!(
        "{DENSE}#[Test] function strings(): void {{ $e = array_slice(dense(false), 0, 5); $a = array_slice(dense(true), 0, 5);\n\
         for ($i = 0; $i < 10; $i++) {{ $e[] = str_repeat('a', 70000) . 'X' . str_repeat('b', 3000); $a[] = str_repeat('a', 70000) . 'Y' . str_repeat('b', 3000); }}\n\
         assert_eq($e, $a); }}\n"
    ));

    let failure = project.failure("strings");
    let text = project.text();

    let differences = failure["differences"]
        .as_array()
        .expect("differences がある");
    assert_eq!(differences.len(), 15, "{}", head(&failure.to_string()));
    let part = text_of(&text, "strings");
    let expected = changed_values(part, "- ");
    let actual = changed_values(part, "+ ");
    // 引用符の中の部分(前後の注記を除く)
    let quoted = |v: &str| -> String {
        let from = v.find('\'').map_or(0, |p| p + 1);
        let to = v.rfind('\'').unwrap_or(v.len());
        v[from..to].to_owned()
    };
    // 5 件のクラスの違う重い値で上限を使い切った後の、10 件の文字列の違い(長さの同じ 64 KiB を超える文字列は、
    // 違いを探すときに最初に違うバイトの位置を記録し、表示はそれを使う)
    for (difference, (e, a)) in differences[5..]
        .iter()
        .zip(expected[5..].iter().zip(&actual[5..]))
    {
        for (side, written, mark) in [("expected", e, 'X'), ("actual", a, 'Y')] {
            let value = difference[side].as_str().expect("値がある");
            let string = quoted(value);
            assert_eq!(string.len(), 100, "{}", head(value));
            assert!(string.contains(mark), "最初に違うバイトが見える: {value}");
            assert_eq!(written, value, "text 形式でも同じ書き方");
        }
    }
}

#[test]
fn arrays_shared_by_reference_and_recursive_arrays_show_each_side_in_every_place() {
    let project = Project::with_tests(
        "#[Test] function shared(): void {\n\
             $x = ['v' => 1]; $y = ['v' => 2];\n\
             assert_eq(['a' => &$x, 'b' => &$x], ['a' => &$y, 'b' => &$y]);\n\
         }\n\
         #[Test] function recursive(): void {\n\
             $e = []; $e['self'] = &$e; $e['value'] = 1;\n\
             $a = []; $a['self'] = &$a; $a['value'] = 2;\n\
             assert_eq($e, $a);\n\
         }\n",
    );

    let shared = project.failure("shared");
    assert_eq!(
        shared["differences"],
        json!([
            {"path": "['a']['v']", "expected": "1", "actual": "2"},
            {"path": "['b']['v']", "expected": "1", "actual": "2"},
        ]),
        "{shared}"
    );
    let text = project.text();
    let recursive = text_of(&text, "recursive");
    let actual: Vec<String> = changed_lines(recursive)
        .into_iter()
        .filter(|l| l.starts_with("+ "))
        .collect();
    // 循環して同じ組に戻った所は比べないが、実際の値の側は実際の値で書く
    assert!(
        actual
            .iter()
            .any(|l| l.contains("['self' => ") && l.contains("'value' => 2")),
        "{recursive}"
    );
    assert!(
        actual.iter().all(|l| !l.contains("'value' => 1")),
        "{recursive}"
    );
}
