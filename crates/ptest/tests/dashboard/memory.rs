//! 使い終わったメモリを OS に返すこと。

use super::*;

/// 起動して落ち着いた後の RSS の、起動中の最大の RSS に対する割合の上限(%)。デバッグビルドで、CPU を 1 個か 10 個にして
/// 測ると、返していれば 33〜34、返さなければ 94〜100 だった。
const MOST_PERCENT: u64 = 65;

/// 返すのを待つ上限。返すのは、作り終えた約 1 秒後である。
const WAIT: Duration = Duration::from_secs(60);

#[test]
fn memory_used_only_while_starting_is_returned_to_the_system() {
    let project = Project::new().tests(
        "One",
        "#[Test]\nfunction runs(): void { require_once __DIR__ . '/../src/f0.php'; assert_eq(0, \\S0\\f(0)); }\n",
    );
    for at in 0..4000 {
        let functions: String = (0..12)
            .map(|n| {
                format!(
                    "function f{n}(int $a): int\n{{\n    if ($a > {n} && $a < 100) {{\n        return $a + {n};\n    }}\n    return {at} * $a;\n}}\n"
                )
            })
            .collect();
        project.write(
            &format!("src/d{}/f{at}.php", at / 100),
            format!("<?php\nnamespace S{at};\n{functions}"),
        );
    }
    project.write(
        "src/f0.php",
        "<?php\nnamespace S0;\nfunction f(int $a): int { return $a; }\n",
    );
    // 解析のスレッドの数が少なくても、作っている間だけ使うメモリが多くなるようにする
    let sums = "$a + 1, ".repeat(60_000);
    project.write(
        "src/large.php",
        format!("<?php\nnamespace L;\nfunction all(int $a): array {{ return [{sums}]; }}\n"),
    );
    project.cover();
    let dashboard = project.dashboard();
    let memory = |name: &str| -> u64 {
        let status = fs::read_to_string(format!("/proc/{}/status", dashboard.child.id()));
        let status = status.expect("プロセスの状態を読める");
        let line = status
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .expect("値がある");
        line.trim_start_matches(':')
            .trim()
            .trim_end_matches(" kB")
            .parse()
            .expect("数")
    };

    let most = memory("VmHWM");
    let started = Instant::now();
    let mut now = memory("VmRSS");
    while now * 100 > most * MOST_PERCENT && started.elapsed() < WAIT {
        std::thread::sleep(Duration::from_millis(100));
        now = memory("VmRSS");
    }

    assert!(now * 100 <= most * MOST_PERCENT, "{now} kB / {most} kB");
}
