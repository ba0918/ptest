#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod arena;
mod args;
mod code;
mod live;
mod output;
mod style;

use std::io::{IsTerminal, Write};
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use args::{AcceptArgs, Command, Format, ListArgs, MutateArgs, RunArgs};
use ptest_core::problem::{Problem, ProblemKind};
use ptest_runner::mutate::{self, MutantOutcome, MutantStatus, MutateOptions, MutateReporter};
use ptest_runner::run::{self, Deprecation, Reporter, RunOptions, Status, TestOutcome};
use ptest_runner::worker::OutputSink;

/// 失敗したテストがあったときの終了コード。
const EXIT_TEST_FAILED: u8 = 1;

/// 実行前のエラーで終わるとき、または実行を中止したときの終了コード。
const EXIT_PRE_RUN_ERROR: u8 = 2;

fn main() -> ExitCode {
    // スレッドを1つも作らないうちに行う(起動し直すと、このプロセスで行ったことは消える)
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    arena::use_one_arena_under_address_space_limit();
    let raw: Vec<_> = std::env::args_os().skip(1).collect();
    match args::parse(&raw) {
        Ok(Command::List(list)) => run_list(&list),
        Ok(Command::Run(run)) => run_run(&run),
        Ok(Command::Mutate(mutate)) => run_mutate(&mutate),
        Ok(Command::Accept(accept)) => run_accept(&accept),
        Ok(Command::Help) => {
            write_all(&mut std::io::stdout().lock(), &format!("{}\n", args::USAGE));
            ExitCode::SUCCESS
        }
        Err(error) => {
            let problem = Problem::new(ProblemKind::Usage, error.message, Vec::new());
            report_problems(&[problem], error.format);
            ExitCode::from(EXIT_PRE_RUN_ERROR)
        }
    }
}

/// プロジェクトのルート(カレントディレクトリ)。取得できなければ設定の誤り。
fn project_root() -> Result<PathBuf, Problem> {
    std::env::current_dir().map_err(|error| {
        let message = format!(
            "カレントディレクトリを取得できません({error})。プロジェクトのルートで実行してください。"
        );
        Problem::new(ProblemKind::Config, message, Vec::new())
    })
}

fn cpu_count() -> NonZeroUsize {
    std::thread::available_parallelism().unwrap_or(NonZeroUsize::MIN)
}

fn run_list(args: &ListArgs) -> ExitCode {
    let root = match project_root() {
        Ok(root) => root,
        Err(problem) => {
            report_problems(&[problem], args.format);
            return ExitCode::from(EXIT_PRE_RUN_ERROR);
        }
    };
    match ptest_core::list_tests(&root, cpu_count(), &args.paths, args.filter.as_deref()) {
        Ok(tests) => {
            let text: String = match args.format {
                Format::Jsonl => tests.iter().map(|t| output::test_line(t) + "\n").collect(),
                Format::Text => tests.iter().map(output::test_text).collect(),
            };
            write_all(&mut std::io::stdout().lock(), &text);
            ExitCode::SUCCESS
        }
        Err(problems) => {
            report_problems(&problems, args.format);
            ExitCode::from(EXIT_PRE_RUN_ERROR)
        }
    }
}

/// `ptest accept`。
fn run_accept(args: &AcceptArgs) -> ExitCode {
    let fail = |problems: &[Problem]| {
        report_problems(problems, args.format);
        ExitCode::from(EXIT_PRE_RUN_ERROR)
    };
    let Some(reason) = args.reason.as_deref().filter(|r| !r.is_empty()) else {
        return fail(&[Problem::new(
            ProblemKind::Usage,
            "--reason に、killed にできないと判断した理由を書いてください。",
            Vec::new(),
        )]);
    };
    let root = match project_root() {
        Ok(root) => root,
        Err(problem) => return fail(&[problem]),
    };
    let plan = match ptest_core::plan_accept(&root, cpu_count()) {
        Ok(plan) => plan,
        Err(problems) => return fail(&problems),
    };
    let prepared = match ptest_runner::coverage::prepare(&ptest_runner::coverage::Setup {
        root: &root,
        plan: &plan.coverage,
        php: &plan.config.php,
        load_extension: None,
        processes: cpu_count().get(),
        mutate: true,
    }) {
        Ok(prepared) => prepared,
        Err(problem) => return fail(&[problem]),
    };
    let left_out = left_out_targets(&plan.coverage, &prepared.left_out);
    let chosen = match ptest_core::mutation::select(
        &root,
        &plan.coverage.targets,
        &left_out,
        &[],
        &args.ids,
    ) {
        Ok(chosen) => chosen,
        Err(problem) => return fail(&[problem]),
    };
    let mut records = match ptest_core::accepted::load(&root) {
        Ok(records) => records,
        Err(problem) => return fail(&[problem]),
    };
    let mut recorded: Vec<String> = Vec::new();
    for id in &args.ids {
        if recorded.contains(id) {
            continue;
        }
        let Some(hash) = chosen.iter().find_map(|c| {
            (mutant_of(&plan.coverage, *c).0.id == *id).then(|| function_hash(&plan.coverage, *c))
        }) else {
            continue;
        };
        records.retain(|r| r.id != *id);
        records.push(ptest_core::accepted::Record {
            id: id.clone(),
            reason: reason.to_owned(),
            function_hash: hash,
        });
        recorded.push(id.clone());
    }
    if let Err(problem) = ptest_core::accepted::save(&root, &records) {
        return fail(&[problem]);
    }
    let text: String = recorded
        .iter()
        .map(|id| match args.format {
            Format::Jsonl => output::record_line(id, reason, "recorded") + "\n",
            Format::Text => format!("{id}\n"),
        })
        .collect();
    write_all(&mut std::io::stdout().lock(), &text);
    ExitCode::SUCCESS
}

/// 計装の対象のうち、php が構文を受け付けず外したファイルの位置。
fn left_out_targets(plan: &ptest_core::coverage::CoveragePlan, left_out: &[PathBuf]) -> Vec<usize> {
    plan.targets
        .iter()
        .enumerate()
        .filter(|(_, target)| left_out.contains(&target.path))
        .map(|(index, _)| index)
        .collect()
}

/// 選んだ mutant と、それがあるファイル。
fn mutant_of(
    plan: &ptest_core::coverage::CoveragePlan,
    chosen: ptest_core::mutation::Chosen,
) -> (&ptest_core::mutation::Mutant, &ptest_core::coverage::Target) {
    let target = &plan.targets[chosen.target];
    let mutations = &target
        .mutations
        .as_ref()
        .expect("選んだ mutant のファイルは mutant の一覧を持つ")
        .0;
    (&mutations.mutants[chosen.mutant], target)
}

/// 選んだ mutant を含む関数の中身のハッシュ。
fn function_hash(
    plan: &ptest_core::coverage::CoveragePlan,
    chosen: ptest_core::mutation::Chosen,
) -> String {
    let (mutant, target) = mutant_of(plan, chosen);
    target
        .mutations
        .as_ref()
        .and_then(|(m, _)| m.functions.get(mutant.unit))
        .map(|f| f.hash.clone())
        .unwrap_or_default()
}

/// 選んだ mutant を含む関数が、`--since` の差分で変わったか。
fn in_changed_function(
    plan: &ptest_core::coverage::CoveragePlan,
    chosen: ptest_core::mutation::Chosen,
    changes: &std::collections::HashMap<PathBuf, ptest_core::since::Changed>,
) -> bool {
    let (mutant, target) = mutant_of(plan, chosen);
    match changes.get(&target.real) {
        None => false,
        Some(ptest_core::since::Changed::All) => true,
        Some(ptest_core::since::Changed::Lines(lines)) => target
            .mutations
            .as_ref()
            .and_then(|(m, _)| m.functions.get(mutant.unit))
            .is_some_and(|f| {
                lines
                    .iter()
                    .any(|line| (f.start_line..=f.end_line).contains(line))
            }),
    }
}

/// `ptest mutate`。
fn run_mutate(args: &MutateArgs) -> ExitCode {
    let started = std::time::Instant::now();
    if !cfg!(unix) {
        let problem = Problem::new(
            ProblemKind::Usage,
            "ptest mutate は fork ができる OS(Linux、macOS など)でだけ使えます。",
            Vec::new(),
        );
        report_problems(&[problem], args.format);
        return ExitCode::from(EXIT_PRE_RUN_ERROR);
    }
    let root = match project_root() {
        Ok(root) => root,
        Err(problem) => {
            report_problems(&[problem], args.format);
            return ExitCode::from(EXIT_PRE_RUN_ERROR);
        }
    };
    let plan = match ptest_core::plan_mutate(&root, cpu_count(), &args.paths) {
        Ok(plan) => plan,
        Err(problems) => {
            report_problems(&problems, args.format);
            return ExitCode::from(EXIT_PRE_RUN_ERROR);
        }
    };
    tell_short_tag_files(&plan.coverage);
    let prepared = match ptest_runner::coverage::prepare(&ptest_runner::coverage::Setup {
        root: &root,
        plan: &plan.coverage,
        php: &plan.config.php,
        load_extension: plan.extension.load.as_deref(),
        processes: cpu_count().get(),
        mutate: true,
    }) {
        Ok(prepared) => prepared,
        Err(problem) => {
            report_problems(&[problem], args.format);
            return ExitCode::from(EXIT_PRE_RUN_ERROR);
        }
    };
    let left_out = left_out_targets(&plan.coverage, &prepared.left_out);
    let chosen = match ptest_core::mutation::select(
        &root,
        &plan.coverage.targets,
        &left_out,
        &args.paths,
        &args.ids,
    ) {
        Ok(chosen) => chosen,
        Err(problem) => {
            report_problems(&[problem], args.format);
            return ExitCode::from(EXIT_PRE_RUN_ERROR);
        }
    };
    let chosen = match &args.since {
        None => chosen,
        Some(commit) => match ptest_core::since::changes(&root, commit) {
            Ok(changes) => chosen
                .into_iter()
                .filter(|c| in_changed_function(&plan.coverage, *c, &changes))
                .collect(),
            Err(problem) => {
                report_problems(&[problem], args.format);
                return ExitCode::from(EXIT_PRE_RUN_ERROR);
            }
        },
    };
    let records = match ptest_core::accepted::load(&root) {
        Ok(records) => records,
        Err(problem) => {
            report_problems(&[problem], args.format);
            return ExitCode::from(EXIT_PRE_RUN_ERROR);
        }
    };
    // 実行中の表示は、text 形式で標準出力が端末のときだけ出す
    let terminal = args.format == Format::Text && std::io::stdout().is_terminal();
    let paint = style::Paint { color: terminal };
    let live = terminal.then(|| Arc::new(live::Live::start(paint, "killed", "survived")));
    if let Some(live) = &live {
        live.set_total(chosen.len());
    }
    let mut reporter = MutateOutput {
        format: args.format,
        verbose: args.verbose,
        plan: &plan.coverage,
        chosen: &chosen,
        summary: output::MutateSummary {
            mutants: chosen.len(),
            ..output::MutateSummary::default()
        },
        records: &records,
        paint,
        sources: code::Sources::default(),
        live: live.clone(),
    };
    // 対象の mutant が0件なら、通過記録を取る実行もしない
    if !chosen.is_empty() {
        let options = MutateOptions {
            root: &root,
            config: &plan.config,
            php: &plan.php,
            workers: args.workers.unwrap_or(plan.config.workers),
            output: Arc::new(StderrSink { live: live.clone() }),
            plan: &plan.coverage,
            process: prepared.process,
            chosen: &chosen,
            watch: live.is_some(),
        };
        let ran = mutate::run(&options, &plan.files, &mut reporter);
        if let Some(live) = &live {
            live.finish();
        }
        match ran {
            Ok(ran) => {
                reporter.summary.tests_failed = ran.tests_failed;
                reporter.summary.workers = ran.workers;
            }
            Err(problem) => {
                report_problems(&[problem], args.format);
                return ExitCode::from(EXIT_PRE_RUN_ERROR);
            }
        }
    }
    // 絞り込みが無い実行と、パスだけの実行では、対象のファイルにあるはずの、もう無い mutant の記録を出す
    if args.ids.is_empty() && args.since.is_none() {
        let scope: Vec<PathBuf> = args
            .paths
            .iter()
            .filter_map(|path| std::fs::canonicalize(root.join(path)).ok())
            .collect();
        let ids: std::collections::HashSet<&str> = chosen
            .iter()
            .map(|c| mutant_of(&plan.coverage, *c).0.id.as_str())
            .collect();
        for record in &records {
            if ids.contains(record.id.as_str()) {
                continue;
            }
            let in_scope = scope.is_empty()
                || ptest_core::mutation::path_of_id(&record.id).is_some_and(|path| {
                    std::fs::canonicalize(root.join(path))
                        .is_ok_and(|real| scope.iter().any(|s| real.starts_with(s)))
                });
            if in_scope {
                reporter.record(record, "missing");
            }
        }
    }
    if let Some(live) = &live {
        live.finish();
    }
    let mut summary = reporter.summary;
    summary.duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let out = match args.format {
        Format::Jsonl => output::mutate_summary_line(&summary) + "\n",
        Format::Text => output::mutate_summary_text(paint, &summary),
    };
    write_all(&mut std::io::stdout().lock(), &out);
    if summary.survived > 0 || summary.tests_failed > 0 {
        ExitCode::from(EXIT_TEST_FAILED)
    } else {
        ExitCode::SUCCESS
    }
}

/// `ptest mutate` の結果を、分かった時点で出し、状態ごとに数える。
struct MutateOutput<'a> {
    format: Format,
    verbose: bool,
    plan: &'a ptest_core::coverage::CoveragePlan,
    chosen: &'a [ptest_core::mutation::Chosen],
    summary: output::MutateSummary,
    /// 確認済みの記録。
    records: &'a [ptest_core::accepted::Record],
    paint: style::Paint,
    /// mutant と失敗の場所の前後のコードを読むファイル。
    sources: code::Sources,
    /// 実行中の表示(text 形式で、標準出力が端末のときだけ)。
    live: Option<Arc<live::Live>>,
}

impl MutateOutput<'_> {
    fn record(&self, record: &ptest_core::accepted::Record, state: &str) {
        let text = match self.format {
            Format::Jsonl => output::record_line(&record.id, &record.reason, state) + "\n",
            Format::Text => output::record_text(self.paint, &record.id, &record.reason, state),
        };
        self.print(&text);
    }

    /// 標準出力に出す。実行中の表示があれば、その上に出す。
    fn print(&self, text: &str) {
        match &self.live {
            Some(live) => live.print(text),
            None => write_all(&mut std::io::stdout().lock(), text),
        }
    }

    /// survived の mutant のうち、確認済みの記録があり、関数が変わっていないもの(accepted)か。
    fn accepted(&self, chosen: ptest_core::mutation::Chosen) -> bool {
        let (mutant, _) = mutant_of(self.plan, chosen);
        self.records
            .iter()
            .find(|r| r.id == mutant.id)
            .is_some_and(|r| r.function_hash == function_hash(self.plan, chosen))
    }
}

/// 出力の `tests` に入れるテストの ID の数の上限。
const MUTANT_TESTS_SHOWN: usize = 10;

impl MutateReporter for MutateOutput<'_> {
    fn failed(&mut self, outcome: &TestOutcome) {
        let text = match self.format {
            Format::Jsonl => output::run_test_line(outcome) + "\n",
            Format::Text => output::failed_test_text(self.paint, &mut self.sources, outcome),
        };
        self.print(&text);
    }

    fn notice(&mut self, notice: &mutate::Notice) {
        let text = match self.format {
            Format::Jsonl => output::notice_line(notice) + "\n",
            Format::Text => output::notice_text(self.paint, notice),
        };
        self.print(&text);
    }

    fn workers(&mut self, count: usize) {
        if let Some(live) = &self.live {
            live.set_workers(count);
        }
    }

    fn busy(&mut self, worker: usize, busy: Option<mutate::Busy>) {
        let Some(live) = &self.live else {
            return;
        };
        match busy {
            None => live.idle(worker),
            Some(mutate::Busy::Test(id)) => live.started(worker, id),
            Some(mutate::Busy::Mutant(index)) => {
                let (mutant, target) = mutant_of(self.plan, self.chosen[index]);
                live.started(
                    worker,
                    format!(
                        "{}:{}  {} → {}",
                        ptest_core::problem::path_text(&target.path),
                        mutant.line,
                        mutant.operator,
                        mutant.replacement_operator
                    ),
                );
            }
        }
    }

    fn decided(&mut self, chosen: usize, status: MutantStatus) {
        if let Some(live) = &self.live {
            let survived = status == MutantStatus::Survived && !self.accepted(self.chosen[chosen]);
            live.finished(None, None, status == MutantStatus::Killed, survived);
        }
    }

    fn repeated(&mut self, outcome: &TestOutcome, isolated: bool) {
        self.summary.tests_fail_when_repeated += 1;
        let text = match self.format {
            Format::Jsonl => output::run_test_line(outcome) + "\n",
            Format::Text => {
                output::repeated_test_text(self.paint, &mut self.sources, outcome, isolated)
            }
        };
        self.print(&text);
    }

    fn mutant(&mut self, outcome: &MutantOutcome) {
        let chosen = self.chosen[outcome.chosen];
        let (mutant, _) = mutant_of(self.plan, chosen);
        let record = self.records.iter().find(|r| r.id == mutant.id);
        let mut accepted = false;
        match (outcome.status, record) {
            (MutantStatus::Survived, Some(record)) => {
                if record.function_hash == function_hash(self.plan, chosen) {
                    accepted = true;
                } else {
                    self.record(record, "stale");
                }
            }
            (_, Some(record)) => self.record(record, "unneeded"),
            (_, None) => {}
        }
        if accepted {
            self.summary.accepted += 1;
            if self.verbose {
                self.write_mutant(outcome, "accepted");
            }
            return;
        }
        let status = match outcome.status {
            MutantStatus::Killed => {
                self.summary.killed += 1;
                "killed"
            }
            MutantStatus::Survived => {
                self.summary.survived += 1;
                "survived"
            }
            MutantStatus::ExcludedTests => {
                self.summary.excluded_tests += 1;
                "excluded_tests"
            }
            MutantStatus::LoadOnly => {
                self.summary.load_only += 1;
                "load_only"
            }
            MutantStatus::NoTests => {
                self.summary.no_tests += 1;
                "no_tests"
            }
        };
        if outcome.status == MutantStatus::Killed && !self.verbose {
            return;
        }
        self.write_mutant(outcome, status);
    }
}

impl MutateOutput<'_> {
    fn write_mutant(&mut self, outcome: &MutantOutcome, status: &'static str) {
        let (mutant, target) = mutant_of(self.plan, self.chosen[outcome.chosen]);
        let line = output::MutantLine {
            id: mutant.id.clone(),
            status,
            file: ptest_core::problem::path_text(&target.path),
            line: mutant.line,
            function: mutant.function.clone(),
            original: mutant.original.clone(),
            replacement: mutant.replacement.clone(),
            tests: outcome
                .tests
                .iter()
                .take(MUTANT_TESTS_SHOWN)
                .cloned()
                .collect(),
            tests_total: outcome.tests.len(),
            also_in_load: outcome.also_in_load,
            unexecuted: outcome.unexecuted,
            tests_not_reaching: (!outcome.not_reaching.is_empty()).then(|| {
                outcome
                    .not_reaching
                    .iter()
                    .take(MUTANT_TESTS_SHOWN)
                    .cloned()
                    .collect()
            }),
            tests_not_reaching_total: (!outcome.not_reaching.is_empty())
                .then_some(outcome.not_reaching.len()),
            killed_by: outcome.killed_by.as_ref().map(|(id, _)| id.clone()),
            killed_kind: outcome.killed_by.as_ref().map(|(_, kind)| *kind),
        };
        let text = match self.format {
            Format::Jsonl => output::mutant_line(&line) + "\n",
            // --verbose で増える killed と accepted は件数が多いので、前後のコードを添えない
            Format::Text => output::mutant_text(
                self.paint,
                &mut self.sources,
                &line,
                &target.real,
                !matches!(status, "killed" | "accepted"),
            ),
        };
        self.print(&text);
    }
}

/// 短い開始タグ `<?` があるので計装しなかったファイルがあれば、件数と最初のファイルを標準エラー出力に1行出す。
fn tell_short_tag_files(plan: &ptest_core::coverage::CoveragePlan) {
    if let Some(first) = plan.short_tag_files.first() {
        let line = format!(
            "ptest: PHP のコードの外に短い開始タグ <? があるファイル {} 件を計装しませんでした(最初のファイル: {})。\
             そのファイルの行は、カバレッジと mutant の対象になりません\n",
            plan.short_tag_files.len(),
            ptest_core::problem::path_text(first)
        );
        write_all(&mut std::io::stderr().lock(), &line);
    }
}

fn run_run(args: &RunArgs) -> ExitCode {
    let root = match project_root() {
        Ok(root) => root,
        Err(problem) => {
            report_problems(&[problem], args.format);
            return ExitCode::from(EXIT_PRE_RUN_ERROR);
        }
    };
    let plan = match ptest_core::plan_run(
        &root,
        cpu_count(),
        &args.paths,
        args.filter.as_deref(),
        args.coverage,
    ) {
        Ok(plan) => plan,
        Err(problems) => {
            report_problems(&problems, args.format);
            return ExitCode::from(EXIT_PRE_RUN_ERROR);
        }
    };
    if let Some(coverage) = &plan.coverage {
        tell_short_tag_files(coverage);
    }
    // 実行中の表示は、text 形式で標準出力が端末のときだけ出す
    let terminal = args.format == Format::Text && std::io::stdout().is_terminal();
    let paint = style::Paint { color: terminal };
    let live = terminal.then(|| Arc::new(live::Live::start(paint, "成功", "失敗")));
    let options = RunOptions {
        root: &root,
        config: &plan.config,
        php: &plan.php,
        workers: args.workers.unwrap_or(plan.config.workers),
        preparation: cpu_count(),
        fail_fast: args.fail_fast,
        output: Arc::new(StderrSink { live: live.clone() }),
        coverage: plan.coverage.as_ref(),
        load_extension: plan.extension.as_ref().and_then(|e| e.load.as_deref()),
        watch: live.is_some(),
    };
    let mut jsonl = JsonlReporter {
        verbose: args.verbose,
    };
    let mut text = TextReporter {
        verbose: args.verbose,
        paint,
        live: live.clone(),
        files: Vec::new(),
        file_index: std::collections::HashMap::new(),
        failed: Vec::new(),
        deprecations: Vec::new(),
    };
    let reporter: &mut dyn Reporter = match args.format {
        Format::Jsonl => &mut jsonl,
        Format::Text => &mut text,
    };
    let result = run::run(&options, &plan.files, reporter);
    if let Some(live) = &live {
        live.finish();
    }
    match result {
        Ok(summary) => {
            let out = match args.format {
                Format::Jsonl => output::summary_line(&summary) + "\n",
                Format::Text => text.finish(&summary),
            };
            write_all(&mut std::io::stdout().lock(), &out);
            if summary.failed > 0 {
                ExitCode::from(EXIT_TEST_FAILED)
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(problem) => {
            if args.format == Format::Text {
                write_all(&mut std::io::stdout().lock(), &text.failures());
            }
            report_problems(&[problem], args.format);
            ExitCode::from(EXIT_PRE_RUN_ERROR)
        }
    }
}

/// ワーカーの標準出力と標準エラー出力を、出た時点で ptest の標準エラー出力に流す。実行中の表示があり、標準
/// エラー出力も端末なら、表示の上に出す。
struct StderrSink {
    live: Option<Arc<live::Live>>,
}

impl OutputSink for StderrSink {
    fn write(&self, worker: usize, bytes: &[u8]) {
        match &self.live {
            Some(live) if std::io::stderr().is_terminal() => live.print_stderr(worker, bytes),
            _ => {
                let mut stderr = std::io::stderr().lock();
                let _ignored = stderr.write_all(bytes).and_then(|()| stderr.flush());
            }
        }
    }
}

/// JSONL の行を、届いた時点で標準出力に出す。
struct JsonlReporter {
    verbose: bool,
}

impl Reporter for JsonlReporter {
    fn total(&mut self, _total: usize) {}

    fn test(&mut self, outcome: &TestOutcome) {
        if outcome.status == Status::Failed || self.verbose {
            write_all(
                &mut std::io::stdout().lock(),
                &(output::run_test_line(outcome) + "\n"),
            );
        }
    }

    fn deprecation(&mut self, deprecation: &Deprecation) {
        if self.verbose {
            write_all(
                &mut std::io::stdout().lock(),
                &(output::deprecation_line(deprecation) + "\n"),
            );
        }
    }
}

/// text 形式で出す。失敗したテストは最後にまとめて出し、標準出力が端末なら実行中の表示を出す。
struct TextReporter {
    verbose: bool,
    paint: style::Paint,
    /// 実行中の表示(標準出力が端末のときだけ)。
    live: Option<Arc<live::Live>>,
    /// 結果が届いたテストファイルごとの件数。届いた順。
    files: Vec<output::FileCount>,
    /// テストファイル(出力に使う形)から `files` の位置。
    file_index: std::collections::HashMap<PathBuf, usize>,
    failed: Vec<TestOutcome>,
    deprecations: Vec<Deprecation>,
}

impl TextReporter {
    /// それまでに出た deprecation(`--verbose` のとき)と、失敗したテスト。実行を中止したときも出す。
    fn failures(&self) -> String {
        let mut text = String::new();
        if self.verbose && !self.deprecations.is_empty() {
            text.push('\n');
            for deprecation in &self.deprecations {
                text.push_str(&output::deprecation_text(self.paint, deprecation));
            }
        }
        if !self.failed.is_empty() {
            text.push_str(&output::failures_rule(self.paint));
            let mut sources = code::Sources::default();
            for outcome in &self.failed {
                text.push_str(&output::failed_test_text(self.paint, &mut sources, outcome));
            }
        }
        text
    }

    /// 実行が終わった後に出す内容: ファイルの行、失敗の詳細、集計。
    fn finish(&self, summary: &run::Summary) -> String {
        let mut text = String::from("\n");
        text.push_str(&output::files_text(self.paint, &self.files));
        text.push_str(&self.failures());
        text.push_str(&output::summary_text(self.paint, summary));
        text
    }

    /// テスト1件の結果を、そのファイルの件数に足す。
    fn count(&mut self, outcome: &TestOutcome) {
        let index = *self
            .file_index
            .entry(outcome.file.clone())
            .or_insert_with(|| {
                self.files.push(output::FileCount {
                    path: ptest_core::problem::path_text(&outcome.file),
                    tests: 0,
                    failed: 0,
                    skipped: 0,
                });
                self.files.len() - 1
            });
        let file = &mut self.files[index];
        file.tests += 1;
        match outcome.status {
            Status::Failed | Status::FailsWhenRepeated => file.failed += 1,
            Status::Skipped => file.skipped += 1,
            Status::Passed => {}
        }
    }
}

impl Reporter for TextReporter {
    fn total(&mut self, total: usize) {
        if let Some(live) = &self.live {
            live.set_total(total);
        }
    }

    fn workers(&mut self, count: usize) {
        if let Some(live) = &self.live {
            live.set_workers(count);
        }
    }

    fn started(&mut self, worker: usize, id: &str) {
        if let Some(live) = &self.live {
            live.started(worker, id.to_owned());
        }
    }

    fn test(&mut self, outcome: &TestOutcome) {
        if let Some(live) = &self.live {
            live.finished(
                outcome.worker,
                Some(&outcome.id),
                outcome.status == Status::Passed,
                outcome.status == Status::Failed,
            );
        }
        if self.verbose {
            let line = output::test_status_text(self.paint, outcome);
            match &self.live {
                Some(live) => live.print(&line),
                None => write_all(&mut std::io::stdout().lock(), &line),
            }
        }
        self.count(outcome);
        if outcome.status == Status::Failed {
            self.failed.push(outcome.clone());
        }
    }

    fn deprecation(&mut self, deprecation: &Deprecation) {
        self.deprecations.push(deprecation.clone());
    }
}

/// 実行前のエラーを出す。JSONL は標準出力に、text は標準エラー出力に出す。
fn report_problems(problems: &[Problem], format: Format) {
    match format {
        Format::Jsonl => {
            let text: String = problems
                .iter()
                .map(|p| output::error_line(p) + "\n")
                .collect();
            write_all(&mut std::io::stdout().lock(), &text);
        }
        Format::Text => {
            let text: String = problems.iter().map(output::error_text).collect();
            write_all(&mut std::io::stderr().lock(), &text);
        }
    }
}

/// 書き込みに失敗しても(パイプが閉じられたなど)、出力先が無いので何もしない。
fn write_all(out: &mut impl Write, text: &str) {
    let _ignored = out.write_all(text.as_bytes()).and_then(|()| out.flush());
}
