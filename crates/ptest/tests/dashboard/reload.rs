//! 起動したままのサーバーの、読み込み直したページが、起動し直したサーバーの返すものと同じこと。

use super::*;
use std::collections::BTreeSet;

const ONE: &str = "<?php
function one($a) {
    $b = $a + 1;
    return $a > 3 ? $b : $a - 1;
}
function other($a) {
    return $a * 2;
}
";
const TWO: &str = "<?php
namespace Two;
class Two {
    public function run($a) {
        if ($a > 0 && $a < 9) {
            return $a + 5;
        }
        return 0;
    }
    public function idle($a) { return $a - 2; }
}
";
const THREE: &str = "<?php
function three($a) {
    foreach ([1, 2] as $i) { $a += $i; }
    return $a;
}
";

/// ソースが3つ、テストのファイルが2つで、`One` のテストは `src/one.php` と `src/deep/two.php` を通る。
fn small() -> Project {
    Project::new()
        .file("src/one.php", ONE)
        .file("src/deep/two.php", TWO)
        .file("src/deep/er/three.php", THREE)
        .tests(
            "One",
            "require_once __DIR__ . '/../src/one.php';\nrequire_once __DIR__ . '/../src/deep/two.php';\n\
             #[Test]\nfunction first(): void { \\one(1); assert_eq(4, \\other(2)); }\n\
             #[Test]\nfunction second(): void { \\one(5); (new \\Two\\Two)->run(3); assert_true(true); }\n",
        )
        .tests(
            "Three",
            "require_once __DIR__ . '/../src/deep/er/three.php';\nrequire_once __DIR__ . '/../src/deep/two.php';\n\
             #[Test]\nfunction third(): void { \\three(1); (new \\Two\\Two)->run(0); assert_true(true); }\n",
        )
}

/// 応答の、URL、状態、中身。
type Answers = Vec<(String, u16, String)>;

/// 一覧から辿れる一覧とファイルの画面の全てと、その行、分岐、mutant を選んだときの応答。ファイルごとに、画面、
/// 選んだものの順に取る。
fn crawl(dashboard: &Dashboard) -> Answers {
    let mut answers = Answers::new();
    let mut seen = BTreeSet::new();
    let mut waiting = vec!["/?filter=o".to_owned(), "/".to_owned()];
    while let Some(target) = waiting.pop() {
        if !seen.insert(target.clone()) {
            continue;
        }
        let response = dashboard.get(&target);
        let page = Page(response.body);
        if let Some(path) = target.strip_prefix("/file?path=") {
            for query in page.attributes("data-select") {
                waiting.push(format!("/detail?path={path}&{query}"));
            }
            for line in page.states() {
                waiting.push(format!("/detail?path={path}&line={}", line.0));
            }
        }
        if !target.starts_with("/detail") {
            waiting.extend(
                page.attributes("href")
                    .into_iter()
                    .filter(|url| url.starts_with("/?") || url.starts_with("/file?"))
                    .map(|url| url.split('#').next().unwrap_or("").to_owned()),
            );
        }
        answers.push((target, response.status, page.0));
    }
    answers
}

/// 起動したままのサーバーと、比べたときの記録。
struct Reloads<'p> {
    project: &'p Project,
    dashboard: Dashboard,
    last: Answers,
}

impl<'p> Reloads<'p> {
    fn of(project: &'p Project) -> Self {
        let dashboard = project.dashboard();
        let last = crawl(&dashboard);
        Reloads {
            project,
            dashboard,
            last,
        }
    }

    /// 今のページが、起動し直したサーバーのもの(起動できなければ、そのエラーの文面)と同じことを確かめる。前に
    /// 比べたときからページが変わったかを返す。
    fn compare(&mut self, context: &str) -> bool {
        let now = crawl(&self.dashboard);
        let mut child = self
            .project
            .command(&["dashboard"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("ptest を起動できる");
        let mut stdout = BufReader::new(child.stdout.take().expect("標準出力がある"));
        let mut url = String::new();
        stdout.read_line(&mut url).expect("標準出力を読める");
        if url.is_empty() {
            let mut error = String::new();
            let mut stderr = child.stderr.take().expect("標準エラー出力がある");
            stderr.read_to_string(&mut error).expect("読める");
            child.wait().expect("終わる");
            assert!(error.starts_with("error["), "{context}: {error}");
            for (target, status, body) in &now {
                assert_eq!(*status, 500, "{context}: {target}\n{error}");
                let shown = Page(body.clone()).text();
                let words = error.split_whitespace().collect::<Vec<_>>().join(" ");
                assert!(
                    shown.contains(&words),
                    "{context}: {target}\n{error}\n{shown}"
                );
            }
        } else {
            let port = url
                .trim_end()
                .trim_end_matches('/')
                .rsplit(':')
                .next()
                .and_then(|port| port.parse().ok())
                .expect("番号がある");
            let fresh = Dashboard {
                child,
                port,
                stop_line: String::new(),
                rest: stdout,
            };
            let wanted = crawl(&fresh);
            for (got, wanted) in now.iter().zip(&wanted) {
                assert_eq!(got.0, wanted.0, "{context}");
                assert!(
                    got == wanted,
                    "{context}: {}\n起動したまま {} {}\n起動し直し {} {}",
                    got.0,
                    got.1,
                    got.2,
                    wanted.1,
                    wanted.2
                );
            }
            assert_eq!(now.len(), wanted.len(), "{context}");
        }
        let changed = now != self.last;
        self.last = now;
        changed
    }

    /// `act` をした後のページが、前と変わり、起動し直したサーバーのものと同じことを確かめる。
    fn changes(&mut self, context: &str, act: impl FnOnce(&Project)) {
        act(self.project);
        assert!(self.compare(context), "{context}: ページが変わらない");
    }

    /// `act` をした後のページが、前と同じで、起動し直したサーバーのものと同じことを確かめる。
    fn keeps(&mut self, context: &str, act: impl FnOnce(&Project)) {
        act(self.project);
        assert!(!self.compare(context), "{context}: ページが変わった");
    }

    fn errors(&mut self, context: &str, kind: &str, act: impl FnOnce(&Project)) {
        self.changes(context, act);
        let page = Page(self.last[0].2.clone());
        page.assert_has(&format!("error[{kind}]"));
    }
}

impl Project {
    fn remove(&self, relative: &str) {
        fs::remove_file(self.root.join(relative)).expect("消せる");
    }

    /// 内容を変えずに、時刻を今にする。
    fn touch(&self, relative: &str) {
        let file = fs::File::options()
            .append(true)
            .open(self.root.join(relative));
        file.and_then(|file| file.set_modified(SystemTime::now()))
            .expect("時刻を変えられる");
    }

    fn succeeds(&self, args: &[&str]) {
        let run = self.run(args);
        assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    }

    /// `.ptest/` の下の、計装済みコード以外の保存のファイル。
    fn stored(&self) -> BTreeSet<PathBuf> {
        let dirs = [
            ptest_runner::store::dir(&self.root),
            ptest_runner::judged::dir(&self.root),
        ];
        dirs.iter()
            .filter_map(|dir| fs::read_dir(dir).ok())
            .flatten()
            .map(|entry| entry.expect("読める").path())
            .collect()
    }

    /// `ptest mutate` の結果にある、`survived` の mutant の ID。
    fn survivor(&self) -> Option<String> {
        self.run(&["mutate", "--format", "jsonl"])
            .lines
            .iter()
            .find(|line| line["type"] == "mutant" && line["status"] == "survived")
            .and_then(|line| line["id"].as_str().map(str::to_owned))
    }
}

#[test]
fn edits_of_sources_and_tests_show_what_a_restarted_server_shows() {
    let project = small();
    project.cover().mutate(&[]);
    let mut reloads = Reloads::of(&project);

    reloads.changes("編集", |p| p.replace("src/one.php", "$a - 1", "$a - 3"));
    reloads.changes("関数を足す", |p| {
        p.replace(
            "src/deep/two.php",
            "    public function idle",
            "    public function more($a) { return $a + 8; }\n    public function idle",
        );
    });
    reloads.changes("関数を消す", |p| p.write("src/deep/two.php", TWO));
    reloads.changes("足す", |p| {
        p.write(
            "src/deep/new.php",
            "<?php\nfunction added() { return 1; }\n",
        );
    });
    reloads.changes("消す", |p| p.remove("src/deep/two.php"));
    reloads.changes("戻す", |p| p.write("src/deep/two.php", TWO));
    reloads.changes("続けて編集", |p| {
        p.write("src/one.php", ONE);
        p.remove("src/deep/new.php");
    });
    reloads.keeps("時刻だけ", |p| p.touch("src/one.php"));
    reloads.keeps("テストのファイルの時刻だけ", |p| {
        p.touch("tests/One.php")
    });

    reloads.changes("テストを消す", |p| {
        p.replace(
            "tests/One.php",
            "#[Test]\nfunction second",
            "function second",
        );
    });
    reloads.changes("テストを戻す", |p| {
        p.replace(
            "tests/One.php",
            "\nfunction second",
            "\n#[Test]\nfunction second",
        );
    });
    reloads.changes("テストを足す", |p| {
        let text = fs::read_to_string(p.root.join("tests/Three.php")).expect("読める");
        let added = "#[Test]\nfunction fourth(): void { assert_true(true); }\n";
        p.write("tests/Three.php", text + added);
    });
    reloads.changes("テストのファイルを消す", |p| {
        p.remove("tests/One.php")
    });

    reloads.errors("構文エラー", "syntax", |p| {
        p.replace("src/one.php", "return $a * 2;", "return $a * 2");
    });
    reloads.changes("構文エラーを直す", |p| p.write("src/one.php", ONE));
    reloads.errors(
        "テストのディレクトリと同じ名前",
        "duplicate_name",
        |p| {
            p.write(
                "src/deep/same.php",
                "<?php\nnamespace T\\Three;\nfunction third() {}\n",
            );
        },
    );
    reloads.changes("同じ名前の宣言の行を動かす", |p| {
        p.replace("src/deep/same.php", "\nfunction", "\n\nfunction");
    });
    reloads.changes("同じ名前をもう1度宣言する", |p| {
        p.replace(
            "src/deep/same.php",
            "function third() {}\n",
            "if (true) {\n    function third() {}\n} else {\n    function third() {}\n}\n",
        );
    });
    reloads.changes("同じ名前を直す", |p| {
        p.write(
            "src/deep/same.php",
            "<?php\nnamespace T\\Three;\nfunction x() {}\n",
        );
    });
    reloads.errors("テストの構文エラー", "syntax", |p| {
        p.replace(
            "tests/Three.php",
            "assert_true(true); }\n#",
            "assert_true(true) }\n#",
        );
    });
    reloads.changes("テストの構文エラーを直す", |p| {
        p.replace(
            "tests/Three.php",
            "assert_true(true) }\n#",
            "assert_true(true); }\n#",
        );
    });
}

#[test]
fn a_save_right_before_a_reload_is_shown_by_the_next_reload() {
    let project = small();
    let dashboard = project.cover().dashboard();
    let mut last = "$a - 1".to_owned();
    for digit in (2..10).cycle().take(40) {
        let next = format!("$a - {digit}");
        project.replace("src/one.php", &last, &next);
        dashboard.get("/");
        // 大きさも変わらない編集を、読み込み直した直後に続ける
        let again = format!("$a - {}", digit % 9 + 1);
        project.replace("src/one.php", &next, &again);
        dashboard.file("src/one.php").assert_has(&again);
        last = again;
    }
}

#[test]
fn runs_with_coverage_show_what_a_restarted_server_shows() {
    let project = small();
    project.cover();
    let mut reloads = Reloads::of(&project);

    reloads.compare("何も変えない");
    reloads.project.succeeds(&["run", "--coverage"]);
    reloads.compare("全てを実行し直す");
    reloads.changes("編集して影響のあるテストを実行する", |p| {
        p.replace("src/one.php", "$a > 3", "$a > 0");
        p.succeeds(&["run", "--affected"]);
    });
    reloads.changes("テストを変えて一部を実行する", |p| {
        p.replace("tests/Three.php", "->run(0)", "->run(2)");
        p.succeeds(&["run", "--coverage", "--filter", "third"]);
    });
    reloads.changes("編集と mutate と実行を続ける", |p| {
        p.replace("src/deep/two.php", "$a + 5", "$a + 6");
        p.mutate(&["src/deep/two.php"]);
        p.succeeds(&["run", "--coverage"]);
    });
}

#[test]
fn mutation_results_and_accepted_records_show_what_a_restarted_server_shows() {
    let project = small();
    project.cover();
    let without = project.stored();
    let mut reloads = Reloads::of(&project);

    reloads.changes("結果の無いファイル", |p| {
        p.mutate(&["src/one.php"]);
    });
    reloads.changes("別のファイル", |p| {
        p.mutate(&["src/deep/two.php"]);
    });
    let older = project.stored();
    // 同じファイルの前の関数の mutant が増えると、後の関数の mutant の ID の番号が変わり得る
    reloads.changes("関数の本体の編集", |p| {
        p.replace("src/one.php", "$b = $a + 1;", "$b = $a + 1 + 2 * $a;");
    });
    reloads.changes("実行し直し", |p| {
        p.mutate(&["src/one.php"]);
    });
    reloads.changes("新しい結果のファイルを消す", |p| {
        for path in p.stored().difference(&older) {
            fs::remove_file(path).expect("消せる");
        }
    });
    reloads.changes("編集を戻す", |p| p.write("src/one.php", ONE));

    let id = project.survivor().expect("survived がある");
    reloads.compare("全体の mutate");
    reloads.changes("確認済みにする", |p| {
        p.succeeds(&["accept", &id, "--reason", "same"]);
    });
    let accepted = ptest_core::accepted::FILE;
    let text = fs::read_to_string(project.root.join(accepted)).expect("読める");
    reloads.errors("確認済みの記録を壊す", "accepted", |p| {
        p.write(accepted, "broken")
    });
    reloads.changes("確認済みの記録を直す", |p| {
        p.write(accepted, &text)
    });
    reloads.changes("確認済みの記録を消す", |p| p.remove(accepted));

    reloads.changes("待たせられるテストを足す", |p| {
        let text = fs::read_to_string(p.root.join("tests/Three.php")).expect("読める");
        let added = "#[Test]\nfunction waits(): void {\n    if (getenv('MARK')) { touch(getenv('MARK')); sleep(9); }\n    assert_true(true);\n}\n";
        p.write("tests/Three.php", text + added);
    });
    reloads.keeps("実行の中止", |p| {
        let marks = tempfile::tempdir().expect("一時ディレクトリを作れる");
        let mark = marks.path().join("mark");
        let child = p
            .command(&["mutate"])
            .env("MARK", &mark)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .expect("ptest を起動できる");
        let run = Dashboard::of(child);
        let waiting = Instant::now();
        while !mark.exists() {
            assert!(
                waiting.elapsed() < Duration::from_secs(20),
                "テストを始めない"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_ne!(run.stop("INT").0, Some(0));
    });
    reloads.changes("結果を全て消す", |p| {
        for path in p.stored().difference(&without) {
            fs::remove_file(path).expect("消せる");
        }
    });
}

/// 保存した直後のファイルとして読み直されない古さになるまで待つ。
fn settle() {
    std::thread::sleep(Duration::from_millis(200));
}

#[test]
fn result_files_removed_one_after_another_take_their_mutants_with_them() {
    let project = small();
    project.cover();
    let before = project.stored();
    project.mutate(&["src/one.php"]);
    let with_one = project.stored();
    project.mutate(&["src/deep/two.php"]);
    let with_two = project.stored();
    settle();
    let mut reloads = Reloads::of(&project);
    let remove = |paths: &BTreeSet<PathBuf>, but: &BTreeSet<PathBuf>| {
        for path in paths.difference(but) {
            fs::remove_file(path).expect("消せる");
        }
    };

    reloads.changes("1つ目の結果を消す", |_| remove(&with_one, &before));
    reloads.changes("2つ目の結果を消す", |_| {
        remove(&with_two, &with_one)
    });
    reloads.changes("実行し直す", |p| {
        p.mutate(&["src/one.php"]);
    });
}

#[test]
fn an_older_result_file_put_back_as_the_latest_one_is_removed_shows_the_one_between() {
    let project = small();
    let before = project.cover().stored();
    let aside = tempfile::tempdir().expect("一時ディレクトリを作れる");
    let copy = |path: &Path| aside.path().join(path.file_name().expect("名前がある"));
    // 同じ関数の結果を、確認を足しながら3回保存する。前の結果のファイルは、次の実行が消すので、写しておく
    let mut results = Vec::new();
    for (from, to) in [
        (" \\one(1);", " \\one(1);"),
        (" \\one(1);", " assert_eq(0, \\one(1));"),
        (" \\one(5);", " assert_eq(6, \\one(5));"),
    ] {
        project.replace("tests/One.php", from, to);
        project.mutate(&["src/one.php"]);
        let path = (project.stored().into_iter())
            .find(|path| {
                !before.contains(path) && path.starts_with(ptest_runner::judged::dir(&project.root))
            })
            .expect("結果がある");
        fs::copy(&path, copy(&path)).expect("写せる");
        results.push(path);
    }
    let restore = |path: &Path| {
        fs::copy(copy(path), path).expect("戻せる");
    };
    project.cover();
    restore(&results[1]);
    settle();
    let mut reloads = Reloads::of(&project);

    reloads.changes(
        "最新の結果を消して、最も古い結果を戻す",
        |_| {
            fs::remove_file(&results[2]).expect("消せる");
            restore(&results[0]);
        },
    );
    reloads.changes("間の結果も消す", |_| {
        fs::remove_file(&results[1]).expect("消せる");
    });
}

#[test]
fn stored_files_broken_removed_and_restored_show_what_a_restarted_server_shows() {
    let project = small();
    project.cover().mutate(&["src/one.php"]);
    project.replace("src/one.php", "$a - 1", "$a - 4");
    project.mutate(&["src/one.php"]);
    project.succeeds(&["run", "--affected"]);
    let mut reloads = Reloads::of(&project);
    let aside = tempfile::tempdir().expect("一時ディレクトリを作れる");
    let aside = aside.path().join("aside");

    let mut changed = 0;
    for path in project.stored() {
        let name = path.display();
        let good = fs::read(&path).expect("読める");
        for (what, bad) in [
            ("切る", good[..good.len() / 2].to_vec()),
            ("空にする", Vec::new()),
            ("別の内容", b"junk".to_vec()),
        ] {
            fs::write(&path, bad).expect("書ける");
            changed += usize::from(reloads.compare(&format!("{name}: {what}")));
            fs::write(&path, &good).expect("書ける");
            reloads.compare(&format!("{name}: {what}: 直す"));
        }
        fs::rename(&path, &aside).expect("移せる");
        changed += usize::from(reloads.compare(&format!("{name}: 消す")));
        fs::rename(&aside, &path).expect("戻せる");
        reloads.compare(&format!("{name}: 戻す"));
    }
    assert!(changed > 8, "{changed}");
}

#[test]
fn changes_of_the_configuration_and_links_show_what_a_restarted_server_shows() {
    let project = small()
        .file(
            "elsewhere/link.php",
            "<?php\nfunction linked($a) { return $a + 1; }\n",
        )
        .file(
            "elsewhere/turned.php",
            "<?php\nfunction turned($a) { return $a - 1; }\n",
        )
        .file("tests/bootstrap.php", "<?php\n")
        .file("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n");
    project.cover().mutate(&[]);
    let mut reloads = Reloads::of(&project);
    let link = |to: &'static str| {
        move |p: &Project| {
            let at = p.root.join("src/link.php");
            let _ignored = fs::remove_file(&at);
            std::os::unix::fs::symlink(to, at).expect("リンクを作れる");
        }
    };

    reloads.changes("リンクを足す", link("../elsewhere/link.php"));
    reloads.changes("リンクの先を変える", link("../elsewhere/turned.php"));
    reloads.changes("リンクの先を編集する", |p| {
        p.replace("elsewhere/turned.php", "- 1", "- 2 + 3");
    });
    reloads.changes("リンクを消す", |p| p.remove("src/link.php"));
    reloads.changes("条件の mutant を外す", |p| {
        p.write(
            "ptest.toml",
            "bootstrap = \"tests/bootstrap.php\"\nmutate_conditions = false\n",
        );
    });
    reloads.changes("除外する", |p| {
        p.write(
            "ptest.toml",
            "sources_exclude = [\"src/deep/er\", \"src/x*\"]\n",
        );
    });
    reloads.keeps("除外に当たるファイルを足す", |p| {
        p.write("src/x1.php", "<?php\nfunction x1() { return 1; }\n");
    });
    reloads.errors("設定を壊す", "config", |p| {
        p.write("ptest.toml", "x = php \n")
    });
    reloads.changes("設定を直す", |p| {
        p.write("ptest.toml", "bootstrap = \"tests/bootstrap.php\"\n");
    });
    project.write("tests/bootstrap.php", "<?php\nfunction boot() {}\n");
    reloads.compare("bootstrap を編集する");
}

#[test]
fn a_browser_test_directory_removed_and_restored_shows_what_a_restarted_server_shows() {
    let project = small()
        .file("public/index.php", "<?php\n")
        .file("ptest.toml", "[browser]\ndirectory = \"tests/Browser\"\n");
    let directory = project.root.join("tests/Browser");
    fs::create_dir(&directory).expect("ディレクトリを作れる");
    project.cover();
    let mut reloads = Reloads::of(&project);

    reloads.errors(
        "ブラウザテストのディレクトリを消す",
        "config",
        |_| {
            fs::remove_dir(&directory).expect("消せる");
        },
    );
    reloads.changes(
        "ブラウザテストのディレクトリを戻す",
        |_| {
            fs::create_dir(&directory).expect("ディレクトリを作れる");
        },
    );
}

/// `bin/php.sh` を php として使う設定。
fn scripted() -> String {
    format!("php = \"{}\"\n", fixture("scripted-php").display())
}

/// php のバージョンを切り替えるラッパー。`bin/version` があると、そのバージョンを名乗り、`src/legacy.php` を
/// コンパイルできない。ラッパーのコマンドのファイルは変わらない。
fn switching() -> Project {
    let php = fixture("php-with-ptest");
    small()
        .file("ptest.toml", scripted())
        .file("src/legacy.php", "<?php\nfunction legacy() { return 1; }\n")
        .file(
            "bin/php.sh",
            format!(
                "php=\"{}\"\n[ -e bin/version ] || exec \"$php\" \"$@\"\ncase \"$*\" in\n\
                 *ptest-php-version*) printf '\\000ptest-php-version\\000%s\\n\\000' \"$(cat bin/version)\" ;;\n\
                 *' -l '*)\n  \"$php\" \"$@\" | sed 's/^No syntax errors detected in \\(.*legacy.php\\)$/Errors parsing \\1/'\n\
                 case \"$*\" in *legacy.php*) exit 255 ;; esac ;;\n*) exec \"$php\" \"$@\" ;;\nesac\n",
                php.display()
            ),
        )
}

/// 今の php と、minor 版の同じ別の patch 版と、別の minor 版。
fn other_versions() -> [String; 2] {
    let run = Command::new(fixture("php-with-ptest"))
        .args(["-r", "echo PHP_MINOR_VERSION;"])
        .env("PTEST_TEST_EXTENSION", support::extension())
        .output()
        .expect("php を実行できる");
    let minor = String::from_utf8(run.stdout).expect("UTF-8");
    let other = if minor.ends_with('5') { 6 } else { 5 };
    let minor = if minor.ends_with('5') { 5 } else { 6 };
    [format!("8.{minor}.99"), format!("8.{other}.0")]
}

#[test]
fn a_php_switched_behind_its_command_is_noticed_with_the_next_change() {
    type Act = fn(&Project);
    let acts: [(&str, Act); 4] = [
        ("ソースの編集", |p| {
            p.replace("src/one.php", "$a - 1", "$a - 6")
        }),
        ("構文エラーになる編集", |p| {
            p.replace("src/one.php", "return $a * 2;", "return $a * 2");
        }),
        ("カバレッジ", |p| {
            let cov = |p: &Path| p.extension().is_some_and(|e| e == "cov");
            let path = p.stored().into_iter().find(|p| cov(p)).expect("記録がある");
            fs::write(path, "junk").expect("書ける");
        }),
        ("mutate の結果", |p| {
            let last = p
                .stored()
                .into_iter()
                .find(|p| p.extension().is_some_and(|e| e == "json"));
            fs::remove_file(last.expect("結果がある")).expect("消せる");
        }),
    ];
    for version in other_versions() {
        for (what, act) in acts {
            let project = switching();
            project.cover().mutate(&["src/one.php"]);
            let mut reloads = Reloads::of(&project);
            reloads.last[0]
                .2
                .contains("legacy.php")
                .then_some(())
                .expect("legacy.php がある");

            reloads.changes(&format!("{version}: {what}"), |p| {
                p.write("bin/version", &version);
                act(p);
            });

            assert!(
                !reloads.last[0].2.contains("legacy.php"),
                "{version}: {what}"
            );
            // 前の php に戻したときも、替わった後の構文の結果を使わない
            reloads.changes(&format!("{version}: {what}: 戻す"), |p| {
                p.remove("bin/version");
                p.write("src/one.php", ONE);
                p.write("src/more.php", "<?php\nfunction more() { return 1; }\n");
            });
            assert!(
                reloads.last[0].2.contains("legacy.php"),
                "{version}: {what}"
            );
        }
    }
}

/// `sources` に、`src` と、その下の、`elsewhere` へのリンクと、普通のディレクトリを書く。
fn with_linked_sources(project: Project, php: &str) -> Project {
    let project = project
        .file("elsewhere/notes.txt", "")
        .file("src/zone/z.php", "<?php\nfunction z() { return 1; }\n")
        .file(
            "ptest.toml",
            format!("{php}sources = [\"src\", \"src/linked\", \"src/zone\"]\n"),
        );
    std::os::unix::fs::symlink("../elsewhere", project.root.join("src/linked"))
        .expect("リンクを作れる");
    project
}

const LINKED: &str = "<?php\nfunction linked($a) { return $a + 1; }\n";

#[test]
fn files_in_a_configured_directory_that_is_a_link_below_another_one_are_followed() {
    let project = with_linked_sources(small(), "");
    project.cover();
    let mut reloads = Reloads::of(&project);

    reloads.changes("リンクの先に足す", |p| {
        p.write("elsewhere/added.php", LINKED)
    });
    assert!(reloads.last.iter().any(|(url, ..)| url.contains("linked")));
    reloads.changes("リンクの先を編集する", |p| {
        p.write("elsewhere/added.php", LINKED.replace("+ 1", "+ 1 + 2"));
    });
    reloads.changes("リンクの先から消す", |p| {
        p.remove("elsewhere/added.php")
    });
}

/// 全体を作り直すと、起動する php が替わったことに気付くので、替えてもページが変わらなければ、作り直していない。
#[test]
fn a_reload_without_a_change_does_not_rebuild_a_project_with_a_linked_directory() {
    let project = with_linked_sources(switching(), &scripted());
    project.write("elsewhere/there.php", LINKED);
    project.cover();
    // 保存した直後の記録は次のリクエストで読み直されるので、起動の前に待つ
    settle();
    let dashboard = project.dashboard();
    dashboard.page("/?filter=legacy").assert_has("legacy.php");

    let [version, _] = other_versions();
    project.write("bin/version", version);

    dashboard.page("/?filter=legacy").assert_has("legacy.php");
}

const HELPER: &str = "<?php\nfunction helper($a) { return $a + 1; }\n";

/// 通すテストの無い `src/helper.php` が、他のソースと並んであるもの。
fn with_helper() -> Project {
    small().file("src/helper.php", HELPER)
}

fn link(project: &Project, to: &str, at: &str) {
    let at = project.root.join(at);
    fs::create_dir_all(at.parent().expect("親がある")).expect("ディレクトリを作れる");
    std::os::unix::fs::symlink(to, at).expect("リンクを作れる");
}

#[test]
fn a_source_linked_from_the_test_directory_is_not_a_duplicate_of_itself() {
    let project = with_helper();
    project.cover();
    let mut reloads = Reloads::of(&project);

    link(&project, "../src/helper.php", "tests/helper.php");
    // `ptest coverage` は、エラーにせず、ソースとして出す
    project.coverage("src/helper.php");
    reloads.compare("テストのディレクトリにリンクを足す");

    reloads.dashboard.file("src/helper.php");
}

#[test]
fn a_source_directory_replaced_by_a_file_is_an_error_until_it_is_a_directory_again() {
    let project = small().file("ptest.toml", "sources = [\"src\", \"src/zone\"]\n");
    let zone = project.root.join("src/zone");
    fs::create_dir(&zone).expect("ディレクトリを作れる");
    project.cover();
    let mut reloads = Reloads::of(&project);

    reloads.errors("ファイルにする", "config", |_| {
        fs::remove_dir(&zone).expect("消せる");
        fs::write(&zone, "").expect("書ける");
    });
    reloads.changes("ディレクトリに戻す", |_| {
        fs::remove_file(&zone).expect("消せる");
        fs::create_dir(&zone).expect("ディレクトリを作れる");
    });
}

#[test]
fn a_source_that_becomes_the_default_bootstrap_is_no_longer_shown() {
    let project = with_helper();
    project.cover();
    let mut reloads = Reloads::of(&project);
    let status = |reloads: &Reloads| reloads.dashboard.get("/file?path=src/helper.php").status;
    assert_eq!(status(&reloads), 200);

    reloads.changes("既定の準備ファイルを足す", |p| {
        link(p, "../src/helper.php", "vendor/autoload.php");
    });
    assert_eq!(status(&reloads), 404);
    reloads.changes("既定の準備ファイルを消す", |p| {
        p.remove("vendor/autoload.php");
    });
    assert_eq!(status(&reloads), 200);
}

#[test]
fn a_configuration_that_appears_as_a_broken_link_is_an_error() {
    let project = small();
    project.cover();
    project.remove("ptest.toml");
    let mut reloads = Reloads::of(&project);

    reloads.errors("リンク切れの設定を足す", "config", |p| {
        link(p, "missing.toml", "ptest.toml");
    });
    reloads.changes("消す", |p| p.remove("ptest.toml"));
}

/// 毎回同じ順に出る乱数(xorshift64)。
struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit as u64) as usize
    }

    fn of<'t, T: ?Sized>(&mut self, items: &[&'t T]) -> &'t T {
        items[self.below(items.len())]
    }
}

/// 乱数で選んだ操作を1つして、その名前を返す。
fn act(project: &Project, random: &mut Random, aside: &Path) -> String {
    let sources = [
        ("src/one.php", ONE),
        ("src/deep/two.php", TWO),
        ("src/deep/er/three.php", THREE),
    ];
    let (path, text) = sources[random.below(sources.len())];
    let at = project.root.join(path);
    let digit = random.below(9) + 1;
    let what = match random.below(16) {
        0..3 => {
            let edited = text.replace("return $a", &format!("return $a + {digit}"));
            project.write(path, edited);
            "編集"
        }
        3 => {
            project.write(
                path,
                format!("{text}function more_{digit}($a) {{ return $a - {digit}; }}\n"),
            );
            "関数を足す"
        }
        4 if at.exists() => {
            project.remove(path);
            "消す"
        }
        5 if at.exists() => {
            project.touch(path);
            "時刻だけ"
        }
        6 if random.below(2) == 0 => {
            project.write(path, format!("{text}function ("));
            "構文エラー"
        }
        7 => {
            let body = random.of(&["\\three(1);", "\\three(2); \\three(3);", ""]);
            project.write(
                "tests/Extra.php",
                format!(
                    "{}require_once __DIR__ . '/../src/deep/er/three.php';\n#[Test]\nfunction extra_{digit}(): void {{ {body} assert_true(true); }}\n",
                    HEADER.replace("namespace T;", "namespace T\\Extra;")
                ),
            );
            "テストの編集"
        }
        8 | 9 => {
            let args = random.of(&[
                &["run", "--coverage"][..],
                &["run", "--coverage", "--filter", "first"],
                &["run", "--affected"],
            ]);
            // ソースが無いときと構文エラーのときは失敗する
            project.run(args);
            args[args.len() - 1]
        }
        10 | 11 => {
            project.run(random.of(&[&["mutate", "src/one.php"][..], &["mutate", "src/deep"]]));
            "mutate"
        }
        12 => {
            let accepted = project.root.join(ptest_core::accepted::FILE);
            if accepted.exists() {
                fs::remove_file(accepted).expect("消せる");
                "確認済みの記録を消す"
            } else if let Some(id) = project.survivor() {
                project.run(&["accept", &id, "--reason", "same"]);
                "確認済みにする"
            } else {
                "survived が無い"
            }
        }
        13 | 14 => {
            let stored: Vec<PathBuf> = project.stored().into_iter().collect();
            if aside.exists() {
                let to = fs::read_to_string(aside.with_extension("name")).expect("読める");
                fs::rename(aside, to).expect("戻せる");
                "保存のファイルを戻す"
            } else if let Some(path) = stored.get(random.below(stored.len().max(1))) {
                fs::write(aside.with_extension("name"), path.display().to_string())
                    .expect("書ける");
                fs::rename(path, aside).expect("移せる");
                "保存のファイルを消す"
            } else {
                "保存が無い"
            }
        }
        _ => {
            for (path, text) in sources {
                project.write(path, text);
            }
            "全て戻す"
        }
    };
    format!("{what} {path}")
}

#[test]
fn a_long_random_sequence_of_changes_never_differs_from_a_restarted_server() {
    let project = small();
    project.cover().mutate(&[]);
    let aside = tempfile::tempdir().expect("一時ディレクトリを作れる");
    let aside = aside.path().join("aside");
    let mut random = Random(0x9E37_79B9_7F4A_7C15);
    let mut reloads = Reloads::of(&project);
    let mut done: Vec<String> = Vec::new();
    let mut changed = 0;
    for step in 0..110 {
        for _ in 0..random.of(&[&1, &1, &2, &3]).to_owned() {
            done.push(act(&project, &mut random, &aside));
        }
        done.push(format!("({step})"));
        let recent = done[done.len().saturating_sub(12)..].join("、");
        changed += usize::from(reloads.compare(&recent));
    }
    assert!(
        changed > 50,
        "ページが変わったのは {changed} 回だけ: {done:?}"
    );
}
