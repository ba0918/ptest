//! `ptest mutate` と `ptest accept` の実行と確認済み記録の照合。
use crate::args::{AcceptArgs, Format, MutateArgs};
use crate::{
    EXIT_PRE_RUN_ERROR, EXIT_TEST_FAILED, StderrSink, code, cpu_count, live, output, project_root,
    report_problems, style, tell_short_tag_files, write_all,
};
use ptest_core::problem::{Problem, ProblemKind};
use ptest_runner::mutate::{self, MutantOutcome, MutantStatus, MutateOptions, MutateReporter};
use ptest_runner::run::TestOutcome;
use ptest_runner::watching::Watching;
use std::collections::{HashMap, HashSet};
use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

/// `ptest accept`。
pub(super) fn accept(args: &AcceptArgs) -> ExitCode {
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
    let mut by_id = HashMap::new();
    for chosen in chosen {
        let (mutant, _) = mutant_of(&plan.coverage, chosen);
        by_id.entry(mutant.id.as_str()).or_insert(chosen);
    }
    records.retain(|r| !by_id.contains_key(r.id.as_str()));
    // 同じ ID が複数回指定されても、最初の位置で一度だけ出力する。
    let mut recorded = Vec::new();
    for id in &args.ids {
        if let Some(chosen) = by_id.remove(id.as_str()) {
            records.push(ptest_core::accepted::Record {
                id: id.clone(),
                reason: reason.to_owned(),
                function_hash: function_hash(&plan.coverage, chosen).to_owned(),
            });
            recorded.push(id.as_str());
        }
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
    let left_out: HashSet<_> = left_out.iter().collect();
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
) -> &str {
    let (mutant, target) = mutant_of(plan, chosen);
    target
        .mutations
        .as_ref()
        .and_then(|(m, _)| m.functions.get(mutant.unit))
        .map(|f| f.hash.as_str())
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
                    .get(lines.partition_point(|&line| line < f.start_line))
                    .is_some_and(|&line| line <= f.end_line)
            }),
    }
}

/// `ptest mutate`。
pub(super) fn mutate(args: &MutateArgs) -> ExitCode {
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
    let watching = terminal.then(|| Arc::new(Watching::default()));
    let live = watching.clone().map(|w| {
        // 親の行に出す、mutant の場所と置き換え
        let mutants = chosen
            .iter()
            .map(|c| {
                let (mutant, target) = mutant_of(&plan.coverage, *c);
                format!(
                    "{}:{}  {} → {}",
                    ptest_core::problem::path_text(&target.path),
                    mutant.line,
                    mutant.operator,
                    mutant.replacement_operator
                )
            })
            .collect();
        let live = live::Live::start(paint, ("killed", "survived"), w, mutants);
        live.set_total(chosen.len());
        Arc::new(live)
    });
    let mut records_by_id = HashMap::new();
    for record in &records {
        records_by_id.entry(record.id.as_str()).or_insert(record);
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
        records: records_by_id,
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
            watch: watching,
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
    if !records.is_empty() && args.ids.is_empty() && args.since.is_none() {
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
    records: HashMap<&'a str, &'a ptest_core::accepted::Record>,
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

    fn confirmation(
        &self,
        chosen: ptest_core::mutation::Chosen,
        status: MutantStatus,
    ) -> Confirmation<'_> {
        let (mutant, _) = mutant_of(self.plan, chosen);
        match self.records.get(mutant.id.as_str()) {
            None => Confirmation::Absent,
            Some(record) if status != MutantStatus::Survived => Confirmation::Unneeded(record),
            Some(record) if record.function_hash != function_hash(self.plan, chosen) => {
                Confirmation::Stale(record)
            }
            Some(_) => Confirmation::Accepted,
        }
    }
}

enum Confirmation<'a> {
    Absent,
    Unneeded(&'a ptest_core::accepted::Record),
    Stale(&'a ptest_core::accepted::Record),
    Accepted,
}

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

    fn decided(&mut self, chosen: usize, status: MutantStatus) {
        if let Some(live) = &self.live {
            let survived = status == MutantStatus::Survived
                && !matches!(
                    self.confirmation(self.chosen[chosen], status),
                    Confirmation::Accepted
                );
            live.finished(status == MutantStatus::Killed, survived);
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
        match self.confirmation(chosen, outcome.status) {
            Confirmation::Absent => {}
            Confirmation::Unneeded(record) => self.record(record, "unneeded"),
            Confirmation::Stale(record) => self.record(record, "stale"),
            Confirmation::Accepted => {
                self.summary.accepted += 1;
                if self.verbose {
                    self.write_mutant(outcome, "accepted");
                }
                return;
            }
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
            tests: outcome.tests.clone(),
            tests_total: outcome.tests_total,
            also_in_load: outcome.also_in_load,
            unexecuted: outcome.unexecuted,
            tests_not_reaching: (!outcome.not_reaching.is_empty()).then(|| {
                outcome
                    .not_reaching
                    .iter()
                    .take(mutate::TESTS_SHOWN)
                    .cloned()
                    .collect()
            }),
            tests_not_reaching_total: (!outcome.not_reaching.is_empty())
                .then_some(outcome.not_reaching.len()),
            killed_by: outcome.killed_by.as_ref().map(|(id, _)| id.clone()),
            killed_kind: outcome.killed_by.as_ref().map(|(_, kind)| *kind),
            place: output::MutantPlace {
                operator: mutant.place.operator,
                original: mutant.operator.clone(),
                replacement: mutant.replacement_operator.clone(),
                wrapped: mutant.place.wrapped.clone(),
            },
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
