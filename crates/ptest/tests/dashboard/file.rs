//! ファイルの画面と、選んだものの詳細。

use super::*;

#[test]
fn every_line_is_shown_with_the_state_ptest_coverage_reports() {
    let project = gate();
    project.cover();
    let report = project.coverage("src/gate.php");
    let of = |key: &str| report[0][key].as_u64().expect("数がある") as usize;
    let uncovered: Vec<u64> = report
        .iter()
        .filter(|l| l["type"] == "line")
        .filter_map(|l| l["line"].as_u64())
        .collect();
    assert_eq!(uncovered, [6, 9]);

    let page = project.dashboard().file("src/gate.php");

    let numbers: Vec<u32> = page.states().into_iter().map(|(n, _)| n).collect();
    assert_eq!(numbers, (1..=10).collect::<Vec<_>>());
    assert_eq!(page.lines("unc"), [6, 9]);
    assert_eq!(page.lines("cov").len(), of("lines_covered"));
    assert_eq!(page.lines("none").len(), 10 - of("lines_total"));
    let shown = page.all("<div class=\"ln ", "</div>");
    assert_eq!(shown[5].text(), "6 × return 'neg' ; uncovered line");
    assert_eq!(shown[2].text(), "3 ✓ if ( $a > 0 ) {");
    assert_eq!(shown[4].text(), "5 }");
    page.assert_has("lines 50.0% (2/4)");
    page.assert_has("branches 50.0% (1/2)");
}

#[test]
fn adjacent_uncovered_lines_share_one_label() {
    let project = gate();
    project.replace(
        "src/gate.php",
        "    return 'neg';",
        "    $b = 1;\n    return 'neg';",
    );
    let page = project.cover().dashboard().file("src/gate.php");

    assert_eq!(page.lines("unc"), [6, 7, 10]);
    assert_eq!(page.text().matches("2 uncovered lines").count(), 1);
    let labels = page.all("<b>", "</b>");
    let labels: Vec<String> = labels
        .iter()
        .map(Page::text)
        .filter(|t| t.contains("uncovered line"))
        .collect();
    assert_eq!(labels, ["2 uncovered lines", "uncovered line"]);
}

#[test]
fn uncovered_sides_are_shown_on_the_line_of_their_branch() {
    let project = gate().file(
        "src/more.php",
        "<?php\nfunction more($a, $b) {\n    return $a\n        ? ($b ?? 'x')\n        : ($a || $b);\n}\n",
    ).tests(
        "More",
        "require_once __DIR__ . '/../src/more.php';\n#[Test]\nfunction m(): void { assert_eq(2, \\more(1, 2)); }\n",
    );
    project.cover();
    let reported: Vec<(u64, String)> = project
        .coverage("src/more.php")
        .iter()
        .filter(|l| l["type"] == "branch")
        .map(|l| {
            (
                l["line"].as_u64().expect("行がある"),
                format!(
                    "{} {}",
                    l["kind"].as_str().expect("種類"),
                    l["code"].as_str().expect("コード")
                ),
            )
        })
        .collect();
    assert_eq!(reported.len(), 4, "{reported:?}");

    let page = project.dashboard().file("src/more.php");

    let notes = page.notes("br");
    assert_eq!(
        notes,
        [
            (3, "ternary branch not covered: false $a other side: 1 test".to_owned()),
            (4, "coalesce branch not covered: null $b other side: 1 test".to_owned()),
            (5, "|| branch not covered: right operand evaluated, right operand not evaluated $b never reached".to_owned()),
        ]
    );
    let marks: Vec<bool> = page
        .all("<div class=\"note br\"", "</div>")
        .iter()
        .map(|n| n.0.contains("\"g both\""))
        .collect();
    assert_eq!(marks, [false, false, true]);
}

#[test]
fn code_is_coloured_by_its_syntax_without_anything_from_outside() {
    let project = gate().file(
        "src/colours.php",
        "<?php\n// a comment\n/* two\nlines */\nfunction colours(int $a): string {\n    return \"text\" . $a . 12;\n}\n",
    );
    let page = project.cover().dashboard().file("src/colours.php");

    for wanted in [
        "<span class=\"tk\">function</span>",
        "<span class=\"tf\">colours</span>",
        "<span class=\"tk\">int</span>",
        "<span class=\"tv\">$a</span>",
        "<span class=\"ts\">&quot;text&quot;</span>",
        "<span class=\"tn\">12</span>",
        "<span class=\"tc\">// a comment</span>",
        "<span class=\"tc\">/* two</span>",
        "<span class=\"tc\">lines */</span>",
    ] {
        assert!(page.0.contains(wanted), "{wanted}\n{}", page.0);
    }
    assert!(
        !page.0.contains("http://") && !page.0.contains("https://") && !page.0.contains("//cdn")
    );
    for asset in ["src=\"", "stylesheet\" href=\""] {
        for rest in page.0.split(asset).skip(1) {
            assert!(
                rest.starts_with('/') && !rest.starts_with("//"),
                "{rest:.60}"
            );
        }
    }
}

#[test]
fn source_text_is_never_interpreted_as_html() {
    let project = gate().file(
        "src/odd.php",
        b"<?php\nfunction odd() {\n    return '</script><b id=\"x\">&amp;\xff';\n}\n?>\n<h1>inline</h1>\n",
    );
    let page = project.cover().dashboard().file("src/odd.php");

    let shown = page.all("<div class=\"ln ", "</div>");
    assert_eq!(
        shown[2].text(),
        "3 × return '</script><b id=\"x\">&amp;\u{fffd}' ; uncovered line"
    );
    assert_eq!(shown[5].text(), "6 <h1>inline</h1>");
    assert!(!page.0.contains("<h1>inline"));
}

#[test]
fn files_with_unusual_line_ends_and_no_code_are_shown() {
    let project = gate()
        .file(
            "src/crlf.php",
            GATE.replace("gate", "g2")
                .replace("other", "o2")
                .replace('\n', "\r\n"),
        )
        .file("src/empty.php", "<?php\n");
    let dashboard = project.cover().dashboard();

    let page = dashboard.file("src/crlf.php");
    assert_eq!(page.lines("unc"), [3, 4, 6, 9]);
    assert!(!page.0.contains('\r'));
    dashboard.file("src/empty.php").assert_has("empty.php");
}

/// `gate` を呼ぶテストが `count` 件ある、`gate()` のプロジェクト。
fn called_often(count: usize) -> Project {
    let mut project = gate();
    let tests: String = (0..count)
        .map(|n| format!("#[Test]\nfunction t{n:03}(): void {{ assert_eq('pos', \\gate(1)); }}\n"))
        .collect();
    project = project.tests(
        "Many",
        &format!("require_once __DIR__ . '/../src/gate.php';\n{tests}"),
    );
    project
}

fn listed(detail: &Page) -> Vec<String> {
    detail
        .all("<li>", "</li>")
        .iter()
        .map(|li| li.text().replace(' ', ""))
        .collect()
}

#[test]
fn selecting_shows_the_tests_which_are_not_in_the_page() {
    let project = called_often(120);
    project.cover().mutate(&["src/gate.php"]);
    let dashboard = project.dashboard();
    let page = dashboard.file("src/gate.php");
    assert!(!page.0.contains("T\\") && !page.0.contains("t001") && !page.0.contains("positive"));

    let line = dashboard.detail("src/gate.php", "line=3");
    line.assert_has("Line 3, covered");
    line.assert_has("(121");
    let expected: Vec<String> = std::iter::once("T\\Gate\\positive".to_owned())
        .chain((0..99).map(|n| format!("T\\Many\\t{n:03}")))
        .collect();
    assert_eq!(listed(&line), expected);

    let side = page.attributes("data-select");
    let branch = side
        .iter()
        .find(|s| s.starts_with("branch="))
        .expect("分岐がある");
    let branch = dashboard.detail("src/gate.php", branch);
    branch.assert_has("Line 3, if branch not covered: false");
    branch.assert_has("$a > 0");
    branch.assert_has("Tests covering the other branch (121");
    assert_eq!(listed(&branch), expected[..10]);

    let mutant = side
        .iter()
        .find(|s| s.starts_with("mutant="))
        .expect("mutant がある");
    let mutant = dashboard.detail("src/gate.php", &mutant.replace('&', "%26"));
    mutant.assert_has("Line 3, survived mutant - $a > 0 + $a >= 0");
    mutant.assert_has("Tests that reached it (121");
    assert_eq!(listed(&mutant), expected[..10]);
}

#[test]
fn selecting_something_no_test_reached_shows_it_without_tests() {
    let project = gate().file(
        "src/idle.php",
        "<?php\nfunction idle($a) {\n    return $a ? 1 : 2;\n}\n",
    );
    let dashboard = project.cover().dashboard();

    for (path, query, wanted) in [
        ("src/gate.php", "line=6", "Line 6, uncovered return 'neg' ;"),
        ("src/gate.php", "line=5", "Line 5, not executable }"),
        (
            "src/idle.php",
            "branch=0",
            "Line 3, ternary branch not covered: true, false $a",
        ),
    ] {
        let detail = dashboard.detail(path, query);
        assert_eq!(detail.text(), wanted);
        assert!(listed(&detail).is_empty());
    }
    for query in [
        "line=0",
        "line=99",
        "branch=7",
        "branch=x",
        "mutant=none",
        "",
    ] {
        let response = dashboard.get(&format!("/detail?path=src/gate.php&{query}"));
        assert_eq!(response.status, 404, "{query}");
    }
}

#[test]
fn a_selection_made_on_an_outdated_page_asks_for_a_reload() {
    let project = gate();
    let dashboard = project.cover().dashboard();
    let version = dashboard
        .file("src/gate.php")
        .attributes("data-version")
        .remove(0);
    let query = format!("line=3&version={version}");
    dashboard
        .detail("src/gate.php", &query)
        .assert_has("Line 3, covered");

    project.replace("src/gate.php", "<?php\n", "<?php\n\n");

    let response = dashboard.get(&format!("/detail?path=src/gate.php&{query}"));
    assert_eq!(response.status, 404);
    Page(response.body).assert_has("Reload the page");
}

#[test]
fn a_selection_made_before_the_results_changed_asks_for_a_reload() {
    let project = gate();
    let dashboard = project.cover().dashboard();
    let select = |line: u32, version: &str| {
        dashboard.get(&format!(
            "/detail?path=src/gate.php&line={line}&version={version}"
        ))
    };
    let version = || {
        dashboard
            .file("src/gate.php")
            .attributes("data-version")
            .remove(0)
    };
    let uncovered = version();
    Page(select(6, &uncovered).body).assert_has("Line 6, uncovered");

    project.cover();
    assert_eq!(select(6, &uncovered).status, 200, "同じ結果");

    project.replace("tests/Gate.php", "\\gate(1));", "\\gate(1)); \\gate(0);");
    project.cover();
    let response = select(6, &uncovered);
    assert_eq!(response.status, 404);
    Page(response.body).assert_has("Reload the page");
    let covered = version();
    Page(select(6, &covered).body).assert_has("Line 6, covered");

    project.mutate(&["src/gate.php"]);
    assert_eq!(select(6, &covered).status, 404);
    assert_eq!(select(6, &version()).status, 200);
}

#[test]
fn functions_and_the_strip_summarise_the_whole_file() {
    let project = gate();
    let page = project.cover().dashboard().file("src/gate.php");

    let rows = page.one("<table class=\"outline\"", "</table>").rows();
    assert_eq!(rows, [["gate", "1", "1"], ["other", "1", ""]]);
    let strip = page.one("<nav class=\"strip\"", "</nav>");
    assert_eq!(
        strip.attributes("title"),
        ["Lines 3–4 covered", "Line 6 uncovered", "Line 9 uncovered"]
    );
    assert!(strip.0.contains("top:50.00%;height:10.00%"), "{}", strip.0);
    page.one("<section class=\"legend\"", "</section>")
        .assert_has("not executable");
}
