//! 一覧の画面。

use super::*;

/// `path` を開いた一覧の、直下の表の行。
fn children(page: &Page) -> Vec<Vec<String>> {
    page.one("<section class=\"pane kids\"", "</section>")
        .rows()
}

fn worst(page: &Page) -> Vec<Vec<String>> {
    page.one("<section class=\"pane worst\"", "</section>")
        .rows()
}

fn head(page: &Page) -> String {
    page.one("<div class=\"fhead\"", "</div>").text()
}

fn names(rows: &[Vec<String>]) -> Vec<&str> {
    rows.iter().map(|row| row[0].as_str()).collect()
}

/// 名前の一覧の列(`<span>` と `<i>` に分かれた1つのパス)を、空白なしにする。
fn joined(rows: &[Vec<String>]) -> Vec<String> {
    rows.iter().map(|row| row[0].replace(' ', "")).collect()
}

/// `lines` 行のうち `covered` 行を `function 名前_hit` に、残りを `名前_miss` に持つソース。
fn source(name: &str, covered: usize, lines: usize) -> String {
    let statements = |count: usize| "    $a = 1;\n".repeat(count);
    format!(
        "<?php\nfunction {name}_hit($a) {{\n{}}}\nfunction {name}_miss($a) {{\n{}}}\n",
        statements(covered),
        statements(lines - covered)
    )
}

/// `files`(パス、通った行、全ての行)を持ち、`_hit` を全て呼ぶテストのあるプロジェクト。
fn sized(files: &[(&str, usize, usize)]) -> Project {
    let mut project = Project::new();
    let mut calls = String::new();
    for (index, (path, covered, lines)) in files.iter().enumerate() {
        project = project.file(path, source(&format!("f{index}"), *covered, *lines));
        calls.push_str(&format!(
            "require_once __DIR__ . '/../{path}'; \\f{index}_hit(1);\n"
        ));
    }
    let project = project.tests(
        "All",
        &format!("#[Test]\nfunction all(): void {{ {calls} assert_eq(1, 1); }}\n"),
    );
    project.cover();
    project
}

#[test]
fn the_first_list_opens_the_only_top_directory_and_links_lead_down_and_back_up() {
    let project = sized(&[
        ("src/Http/Controllers/A.php", 1, 2),
        ("src/Http/B.php", 1, 1),
        ("src/c.php", 1, 1),
    ]);
    let dashboard = project.dashboard();
    let first = dashboard.page("/");
    assert_eq!(names(&children(&first)), ["Http/", "c.php"]);
    assert_eq!(first.0, dashboard.page("/?dir=src").0);
    assert_eq!(names(&children(&dashboard.page("/?dir="))), ["src/"]);

    let follow = |page: &Page, label: &str| {
        let link = page
            .0
            .split("<a ")
            .find(|a| a.contains(label))
            .and_then(|a| a.split("href=\"").nth(1))
            .and_then(|a| a.split('"').next())
            .unwrap_or_else(|| panic!("{label} のリンクが無い"));
        dashboard.page(&unescape(link))
    };
    let http = follow(&first, ">Http/<");
    assert_eq!(names(&children(&http)), ["Controllers/", "B.php"]);
    let controllers = follow(&http, ">Controllers/<");
    let file = follow(&controllers, ">A.php<");
    assert_eq!(file.lines("unc").len(), 1);
    assert_eq!(follow(&file, ">Controllers/<").0, controllers.0);
    assert_eq!(follow(&file, ">Http/<").0, http.0);
    assert_eq!(follow(&file, ">src/<").0, first.0);
    assert_eq!(follow(&file, ">Files<").0, first.0);
}

#[test]
fn several_top_directories_open_the_project_root() {
    let project = Project::new()
        .file("ptest.toml", "sources = [\"src\", \"lib\"]\n")
        .file("src/a.php", source("a", 1, 1))
        .file("lib/b.php", source("b", 0, 2))
        .tests(
            "A",
            "require_once __DIR__ . '/../src/a.php';\n#[Test]\nfunction a(): void { \\a_hit(1); assert_eq(1, 1); }\n",
        );
    let dashboard = project.cover().dashboard();

    assert_eq!(names(&children(&dashboard.page("/"))), ["lib/", "src/"]);
}

#[test]
fn numbers_are_the_sums_of_what_ptest_coverage_reports_per_file() {
    let project = gate()
        .file("src/deep/a.php", GATE.replace("gate", "deep_a").replace("other", "deep_b"))
        .file("src/deep/er/b.php", GATE.replace("gate", "deep_c").replace("other", "deep_d"))
        .tests(
            "Deep",
            "require_once __DIR__ . '/../src/deep/a.php';\n\
             #[Test]\nfunction both(): void { \\deep_a(1); \\deep_a(0); \\deep_b(1); assert_eq(1, 1); }\n",
        );
    project.cover();
    let mut total = [0; 4];
    let mut per_file = BTreeMap::new();
    for path in ["src/gate.php", "src/deep/a.php", "src/deep/er/b.php"] {
        let lines = project.coverage(path);
        let of = |key: &str| lines[0][key].as_u64().expect("数がある");
        let counts = [
            of("lines_covered"),
            of("lines_total"),
            of("branches_covered"),
            of("branches_total"),
        ];
        per_file.insert(path, counts);
        for (sum, count) in total.iter_mut().zip(counts) {
            *sum += count;
        }
    }
    assert_eq!(total, [6, 12, 3, 6]);

    let page = project.dashboard().page("/");

    assert_eq!(
        head(&page),
        "src/ 3 files lines 50.0% (6/12) branches 50.0% (3/6)"
    );
    let deep = &children(&page)[0];
    assert_eq!(deep[..2], ["deep/", "2"]);
    let sum = |at: usize| per_file["src/deep/a.php"][at] + per_file["src/deep/er/b.php"][at];
    assert_eq!([sum(0), sum(1), sum(2), sum(3)], [4, 8, 2, 4]);
    assert_eq!(deep[3..5], ["50.0%", "50.0%"]);
    let rows = worst(&page);
    assert_eq!(joined(&rows), ["deep/er/b.php", "gate.php"]);
    let gate = per_file["src/gate.php"];
    assert_eq!(rows[1][1], (gate[1] - gate[0]).to_string());
    assert_eq!(rows[1][2], format!("of {}", gate[1]));
    assert_eq!(rows[1][5], (gate[3] - gate[2]).to_string());
    assert_eq!(rows[1][6], format!("of {}", gate[3]));
}

#[test]
fn percentages_round_like_the_summary() {
    let project = sized(&[("src/a/x.php", 1999, 2000), ("src/b/x.php", 1, 2001)]);
    let page = project.dashboard().page("/");

    let shown: Vec<String> = children(&page).iter().map(|row| row[3].clone()).collect();
    assert_eq!(shown, ["99.9%", "0.1%"]);
}

#[test]
fn a_directory_without_anything_to_count_shows_a_dash() {
    let project = gate().file("src/Empty/a.php", "<?php\ninterface Nothing {}\n");
    let page = project.cover().dashboard().page("/");

    assert_eq!(children(&page)[0][3..5], ["–", "–"]);
}

#[test]
fn the_most_uncovered_files_come_first_then_by_path_up_to_fifty() {
    let mut files: Vec<(String, usize, usize)> = (0..55)
        .map(|n| (format!("src/d{:02}/f.php", 54 - n), 1, 3))
        .collect();
    files.push(("src/most.php".to_owned(), 0, 9));
    files.push(("src/full.php".to_owned(), 5, 5));
    let files: Vec<(&str, usize, usize)> =
        files.iter().map(|(p, c, t)| (p.as_str(), *c, *t)).collect();
    let project = sized(&files);
    let page = project.dashboard().page("/");

    let expected: Vec<String> = std::iter::once("most.php".to_owned())
        .chain((0..49).map(|n| format!("d{n:02}/f.php")))
        .collect();
    assert_eq!(joined(&worst(&page)), expected);
}

#[test]
fn the_filter_matches_the_path_from_the_root_under_the_open_directory_in_path_order() {
    let project = sized(&[
        ("src/Http/Controllers/B.php", 0, 1),
        ("src/Http/Controllers/A.php", 1, 1),
        ("src/Http/Kernel.php", 0, 9),
        ("src/controllers/c.php", 0, 2),
    ]);
    let dashboard = project.dashboard();
    let filtered = |target: &str| joined(&worst(&dashboard.page(target)));

    assert_eq!(
        filtered("/?dir=src&filter=controllers"),
        [
            "Http/Controllers/A.php",
            "Http/Controllers/B.php",
            "controllers/c.php"
        ]
    );
    assert_eq!(
        filtered("/?dir=src/Http&filter=controllers%2F"),
        ["Controllers/A.php", "Controllers/B.php"]
    );
    assert_eq!(filtered("/?dir=src/Http&filter=SRC/http/k"), ["Kernel.php"]);
    // 当たらないファイルを送って、ブラウザーで隠しているのではない
    let sent = dashboard.page("/?dir=src&filter=controllers").0;
    assert!(sent.contains("A.php") && !sent.contains("Kernel.php"));
    let none = dashboard.page("/?dir=src&filter=nowhere%3Cb%3E");
    assert!(worst(&none).is_empty());
    none.assert_has("nowhere<b>");
    assert!(!none.0.contains("nowhere<b>"));
}

/// `src/Many/` の下に `count` 個の空のファイルと、`src/one/` に1つのファイルを持つプロジェクト。
fn many(count: usize) -> Project {
    let project = sized(&[("src/one/a.php", 1, 2)]).file("src/Many/Sub/x.php", "<?php\n");
    for n in 0..count {
        project.write(
            &format!("src/Many/F{n:04}.php"),
            format!("<?php\nfunction m{n}() {{ return 1; }}\n"),
        );
    }
    project
}

#[test]
fn long_lists_are_split_into_pages_of_two_hundred() {
    let project = many(3000);
    let dashboard = project.dashboard();

    let first = dashboard.page("/?dir=src/Many");
    let rows = children(&first);
    assert_eq!(rows.len(), 200);
    assert_eq!(names(&rows)[..2], ["Sub/", "F0000.php"]);
    first.assert_has("1–200 of 3,001");
    let next = first
        .0
        .split("<a ")
        .find(|a| a.contains(">Next<"))
        .and_then(|a| a.split('"').nth(1))
        .expect("次のページがある")
        .to_owned();
    let second = children(&dashboard.page(&unescape(&next)));
    assert_eq!((second.len(), second[0][0].as_str()), (200, "F0199.php"));
    let last = children(&dashboard.page("/?dir=src/Many&page=16"));
    assert_eq!((last.len(), last[0][0].as_str()), (1, "F2999.php"));

    let filtered = dashboard.page("/?dir=src&filter=many/f");
    assert_eq!(worst(&filtered).len(), 200);
    filtered.assert_has("1–200 of 3,000");
}

#[test]
fn the_size_of_a_list_does_not_depend_on_files_elsewhere() {
    let size = |count| many(count).dashboard().page("/?dir=src/one").0.len();
    assert_eq!(size(30), size(300));
}

#[test]
fn every_page_tells_when_results_were_recorded_and_what_is_missing() {
    let project = gate();
    let dashboard = project.cover().dashboard();
    for target in ["/", "/file?path=src/gate.php"] {
        let page = dashboard.page(target);
        page.assert_has("Coverage recorded");
        assert_eq!(page.attributes("datetime").len(), 1);
        page.assert_has("No mutation results. Run ptest mutate");
        page.assert_lacks("Tests without usable saved coverage");
        page.assert_has("Files");
    }

    project.mutate(&[]);
    project.write(
        "tests/More.php",
        "<?php\nnamespace T\\More;\n#[\\Ptest\\Test]\nfunction a() {}\n#[\\Ptest\\Test]\nfunction b() {}\n",
    );
    for target in ["/", "/file?path=src/gate.php"] {
        let page = dashboard.page(target);
        page.assert_has("Mutants recorded");
        assert_eq!(page.attributes("datetime").len(), 2);
        page.assert_lacks("No mutation results");
        page.assert_has("Tests without usable saved coverage: 2.");
        page.assert_has("ptest run --coverage");
    }
}

#[test]
fn files_changed_since_they_were_recorded_have_no_numbers_and_are_left_out_of_the_percentages() {
    let project = gate()
        .file(
            "src/deep/a.php",
            GATE.replace("gate", "deep_a").replace("other", "deep_b"),
        )
        .tests(
            "Deep",
            "require_once __DIR__ . '/../src/deep/a.php';\n\
             #[Test]\nfunction one(): void { \\deep_a(1); assert_eq(1, 1); }\n",
        );
    project.cover().mutate(&[]);
    let dashboard = project.dashboard();
    let before = children(&dashboard.page("/"));
    project.replace("src/deep/a.php", "'pos'", "'positive'");

    let page = dashboard.page("/");

    assert_eq!(
        head(&page).split(" survived").next(),
        Some(
            "src/ 2 files lines 50.0% (2/4) branches 50.0% (1/2) 1 changed file not in the percentages"
        )
    );
    let deep = &children(&page)[0];
    assert!(
        deep[0].contains("deep/") && deep[0].contains("1 changed"),
        "{deep:?}"
    );
    assert_eq!(deep[3..5], ["–", "–"]);
    assert_eq!(joined(&worst(&page)), ["gate.php"]);
    let inside = children(&dashboard.page("/?dir=src/deep"));
    assert_eq!(inside[0][..2], ["a.php", "changed"]);
    // `deep_a` の結果は古く、mutant の無い `deep_b` だけが残る
    assert_ne!(before[0].last(), deep.last());
}
