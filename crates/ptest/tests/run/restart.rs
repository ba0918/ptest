use super::*;

#[test]
fn worker_that_ends_after_receiving_the_instruction_and_before_the_start_is_run_again_on_a_new_worker()
 {
    let project = Project::new().tests(
        "A",
        "#[Test] function first(): void { file_put_contents('pids', getmypid() . \"\\n\", FILE_APPEND); assert_true(true); }\n\
         #[Test] function target(): void { file_put_contents('pids', getmypid() . \"\\n\", FILE_APPEND); echo 'target'; fail('x'); }\n",
    );
    use_worker_hook(&project, &dies_on_receiving("target", 1));

    let (lines, code) = project.jsonl(&["--verbose"]);

    assert_eq!(test_line(&lines, "T\\A\\first")["status"], "passed");
    let target = test_line(&lines, "T\\A\\target");
    assert_eq!(kinds(target), vec!["assertion"]);
    assert_eq!(target["output"], "target");
    let summary = consistent_summary(&lines);
    assert_eq!(summary["total"], 2);
    assert_eq!(summary["workers"], 1);
    let pids = fs::read_to_string(project.dir.path().join("pids")).expect("書かれている");
    let pids: Vec<&str> = pids.lines().collect();
    assert_eq!(pids.len(), 2);
    assert_ne!(pids[0], pids[1], "新しいワーカーで実行されていない");
    assert_eq!(code, Some(1));
}

#[test]
fn worker_that_ends_again_before_the_start_on_the_new_worker_stops_the_run() {
    let project = Project::new().tests(
        "A",
        "#[Test] function first(): void { fail('先'); }\n\
         #[Test] function target(): void { assert_true(true); }\n",
    );
    use_worker_hook(&project, &dies_on_receiving("target", 2));

    let (lines, code) = project.jsonl(&[]);

    assert_eq!(lines[0]["id"], "T\\A\\first");
    let errors = of_type(&lines, "error");
    assert_eq!(errors.len(), 1, "{lines:?}");
    assert_eq!(errors[0]["kind"], "internal");
    let message = errors[0]["message"].as_str().expect("文字列");
    assert!(message.contains("T\\A\\target"), "{message}");
    assert!(of_type(&lines, "summary").is_empty());
    let deaths = fs::read_to_string(project.dir.path().join("deaths")).expect("書かれている");
    assert_eq!(deaths, "2");
    assert_eq!(code, Some(2));
}

#[test]
fn worker_whose_end_separator_does_not_arrive_is_started_again_and_the_next_test_has_its_own_output()
 {
    // テストが印を立てると、ワーカーは、そのテストの終わりの区切りを書かない
    let project = Project::new().tests(
        "A",
        "#[Test] function drops(): void { file_put_contents('pids', getmypid() . \"\\n\", FILE_APPEND); $GLOBALS['drop_end'] = true; echo 'dropped'; fail('x'); }\n\
         #[Test] function next(): void { file_put_contents('pids', getmypid() . \"\\n\", FILE_APPEND); echo 'next'; fail('x'); }\n",
    );
    use_worker_hook(
        &project,
        "function fwrite($stream, string $data, ?int $length = null): int|false {\n\
           if (!empty($GLOBALS['drop_end']) && preg_match('/^\\0ptest:[0-9a-f]+:end\\n$/', $data) === 1) {\n\
             $GLOBALS['drop_end'] = false;\n\
             return strlen($data);\n\
           }\n\
           return \\fwrite($stream, $data, $length);\n\
         }\n",
    );

    let (lines, code) = project.jsonl(&[]);

    let drops = test_line(&lines, "T\\A\\drops");
    assert_eq!(kinds(drops), vec!["assertion"]);
    assert_eq!(drops["output"], "dropped");
    assert_eq!(test_line(&lines, "T\\A\\next")["output"], "next");
    assert_eq!(consistent_summary(&lines)["workers"], 1);
    let pids = fs::read_to_string(project.dir.path().join("pids")).expect("書かれている");
    let pids: Vec<&str> = pids.lines().collect();
    assert_eq!(pids.len(), 2);
    assert_ne!(pids[0], pids[1], "同じワーカーで続けた");
    assert_eq!(code, Some(1));
}

#[test]
fn reply_of_a_worker_that_cannot_be_decoded_fails_the_running_test_at_once_and_the_run_goes_on() {
    let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
    fs::create_dir(dir.path().join("tests")).expect("作れる");
    fs::write(dir.path().join("ptest.toml"), "timeout = 30\n").expect("書ける");
    fs::write(
        dir.path().join("tests/a.php"),
        "<?php\nnamespace T;\nuse Ptest\\Test;\nuse function Ptest\\assert_true;\n\
         #[Test] function a_garbles(): void {\n\
         $channel = (new \\ReflectionProperty(\\Ptest\\Internal\\Worker::class, 'channel'))->getValue();\n\
         $socket = (new \\ReflectionProperty($channel, 'socket'))->getValue($channel);\n\
         fwrite($socket, \"\\x00\\x00\\x00\\x05hello\");\n\
         assert_true(true);\n\
         }\n\
         #[Test] function b_after(): void { assert_true(true); }\n",
    )
    .expect("書ける");

    let started = std::time::Instant::now();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_ptest"))
        .args(["run", "--format", "jsonl", "--verbose", "--workers", "1"])
        .current_dir(dir.path())
        .output()
        .expect("ptest を起動できる");

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(1), "{stdout}");
    let lines: Vec<serde_json::Value> = stdout
        .lines()
        .map(|l| serde_json::from_str(l).expect("JSON"))
        .collect();
    let garbles = lines
        .iter()
        .find(|l| l["id"] == "T\\a_garbles")
        .expect("a_garbles の結果がある");
    assert_eq!(garbles["status"], "failed", "{stdout}");
    assert_eq!(garbles["failures"][0]["kind"], "crash", "{stdout}");
    assert!(
        garbles["failures"][0]["message"]
            .as_str()
            .expect("文字列")
            .contains("reply was unreadable"),
        "{stdout}"
    );
    let summary = lines.last().expect("行がある");
    assert_eq!(summary["passed"], 1, "{stdout}");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
}
