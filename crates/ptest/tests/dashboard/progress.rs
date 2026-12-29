//! 起動の間の進み具合。

use super::*;

/// 端末の大きさ。
const ROWS: u16 = 24;
const COLS: u16 = 80;

/// 通すテストが1件あり、`files` 個のソースのあるプロジェクト。
fn project(files: usize) -> Project {
    let project = Project::new().tests(
        "One",
        "#[Test]\nfunction runs(): void { require_once __DIR__ . '/../src/f0.php'; assert_eq(0, \\S\\f0()); }\n",
    );
    for at in 0..files {
        project.write(
            &format!("src/f{at}.php"),
            format!("<?php\nnamespace S;\nfunction f{at}(): int {{ return {at}; }}\n"),
        );
    }
    project.cover();
    project
}

/// 進み具合の行の、処理した数と総数。書いた順。
fn counts(text: &str) -> Vec<(String, String)> {
    text.split("Building the dashboard: ")
        .skip(1)
        .map(|rest| {
            let (counts, _) = rest.split_once(" files").expect("行の終わりがある");
            let (done, total) = counts.split_once(" / ").expect("総数がある");
            (done.to_owned(), total.to_owned())
        })
        .collect()
}

#[test]
fn a_terminal_shows_the_progress_in_one_line_that_is_gone_before_the_url() {
    let project = project(1200);
    let mut before_reload = None;

    let ran = pty::run_watched(project.command(&["dashboard"]), ROWS, COLS, |text, pid| {
        if before_reload.is_some() || !text.contains("Press Ctrl-C to stop.") {
            return;
        }
        before_reload = Some(text.to_owned());
        let port = text.split_once("127.0.0.1:").expect("URL がある").1;
        let port = port.split_once('/').expect("URL の終わりがある").0;
        project.write(
            "src/added.php",
            "<?php\nfunction added(): int { return 1; }\n",
        );
        let page = request(
            port.parse().expect("ポートの番号"),
            "/?dir=src&filter=added",
        );
        assert!(page.contains("1 file under"), "{page}");
        terminate(pid);
    });

    let before_reload = before_reload.expect("URL が出る");
    let (before_url, _) = before_reload
        .split_once("Dashboard: ")
        .expect("URL の行がある");
    let counts = counts(before_url);
    assert!(!counts.is_empty(), "{before_url:?}");
    for (done, total) in &counts {
        let number = |text: &str| text.replace(',', "").parse::<usize>().expect("数");
        assert!(number(done) <= number(total));
        // ソースとテストのファイル
        assert_eq!(total, "1,201");
    }
    assert!(!before_url.contains('\n'), "{before_url:?}");
    let screen = ran.screen();
    assert_eq!(screen.len(), 2, "{screen:?}");
    assert!(screen[0].starts_with("Dashboard: http://127.0.0.1:"));
    assert_eq!(screen[1], "Press Ctrl-C to stop.");
    assert_eq!(ran.text(), before_reload, "起動した後は出さない");
    assert_eq!(ran.status.code(), Some(0));
}

#[test]
fn an_error_before_the_start_follows_no_remains_of_the_progress() {
    let project = project(1);
    project.write("src/broken.php", "<?php\nfunction (");
    let mut command = project.command(&["dashboard"]);
    command.env("NO_COLOR", "1");

    let ran = pty::run(command, ROWS, COLS);

    assert!(!counts(&ran.text()).is_empty(), "{}", ran.text());
    let alone = project.run(&["dashboard"]);
    let expected: Vec<&str> = alone.stderr.trim_end().lines().map(str::trim_end).collect();
    assert_eq!(ran.screen(), expected);
    assert_eq!((ran.status.code(), alone.code), (Some(2), Some(2)));
}

#[test]
fn without_a_terminal_standard_error_stays_empty() {
    let project = project(1);
    let mut child = project
        .command(&["dashboard"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("ptest を起動できる");
    let mut stdout = BufReader::new(child.stdout.take().expect("標準出力がある"));
    let mut lines = [String::new(), String::new()];
    for line in &mut lines {
        stdout.read_line(line).expect("標準出力を読める");
    }

    terminate(child.id());
    let ended = child.wait_with_output().expect("終わりを待てる");

    assert!(
        lines[0].starts_with("Dashboard: http://127.0.0.1:"),
        "{lines:?}"
    );
    assert_eq!(lines[1], "Press Ctrl-C to stop.\n");
    let mut rest = String::new();
    stdout.read_to_string(&mut rest).expect("標準出力を読める");
    assert_eq!((rest.as_str(), &*ended.stderr), ("", &b""[..]));
    assert_eq!(ended.status.code(), Some(0));
}

fn terminate(pid: u32) {
    let sent = Command::new("kill")
        .args(["-s", "TERM", &pid.to_string()])
        .status();
    assert!(sent.expect("kill を実行できる").success());
}

fn request(port: u16, target: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("つながる");
    write!(
        stream,
        "GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
    )
    .expect("書ける");
    let mut text = String::new();
    stream.read_to_string(&mut text).expect("応答を読める");
    text
}
