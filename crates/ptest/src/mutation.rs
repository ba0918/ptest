//! `ptest mutate` と `ptest accept` の実行と確認済み記録の照合。
use crate::args::{AcceptArgs, Format, MutateArgs};
use crate::{
    CommandResult, EXIT_TEST_FAILED, StderrSink, code, cpu_count, live, output, project_root,
    style, tell_duplicate_sources, tell_short_tag_files, write_all,
};
use ptest_core::coverage::CoveragePlan;
use ptest_core::mutation::Chosen;
use ptest_core::problem::{Notice, Problem, ProblemKind};
use ptest_runner::coverage::{Prepared, Reports, Setup, prepare};
use ptest_runner::judged::{self, FunctionKey, JudgedFunction, JudgedMutant};
use ptest_runner::mutate::{self, MutantOutcome, MutantStatus, MutateOptions, MutateReporter};
use ptest_runner::run::TestOutcome;
use ptest_runner::share::Share;
use ptest_runner::watching::Watching;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

/// `ptest accept`。
pub(super) fn accept(args: &AcceptArgs) -> CommandResult {
    let Some(reason) = args.reason.as_deref().filter(|r| !r.is_empty()) else {
        return Err(vec![Problem::new(
            ProblemKind::Usage,
            "Use --reason to explain why the mutant cannot be killed.",
            Vec::new(),
        )]);
    };
    let root = project_root().map_err(|p| vec![p])?;
    let plan = ptest_core::plan_accept(&root, cpu_count())?;
    let (_, chosen) = prepare_selection(&root, &plan.coverage, &plan.config, None, &[], &args.ids)
        .map_err(|p| vec![p])?;
    let mut records = ptest_core::accepted::load(&root).map_err(|p| vec![p])?;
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
    ptest_core::accepted::save(&root, &records).map_err(|p| vec![p])?;
    let text: String = recorded
        .iter()
        .map(|id| match args.format {
            Format::Jsonl => output::record_line(id, reason, "recorded") + "\n",
            Format::Text => format!("{id}\n"),
        })
        .collect();
    write_all(&mut std::io::stdout().lock(), &text);
    Ok(ExitCode::SUCCESS)
}

fn prepare_selection(
    root: &Path,
    plan: &CoveragePlan,
    config: &ptest_core::config::Config,
    load_extension: Option<&std::ffi::OsStr>,
    paths: &[PathBuf],
    ids: &[String],
) -> Result<(Prepared, Vec<Chosen>), Problem> {
    let prepared = prepare(&Setup {
        root,
        plan,
        php: &config.php,
        load_extension,
        processes: cpu_count().get(),
        mutate: true,
    })?;
    let left_out = left_out_targets(plan, &prepared.left_out);
    let chosen = ptest_core::mutation::select(root, plan, &left_out, paths, ids)?;
    Ok((prepared, chosen))
}

/// 計装の対象のうち、php が構文を受け付けず外したファイルの位置。
fn left_out_targets(plan: &CoveragePlan, left_out: &[PathBuf]) -> Vec<usize> {
    let left_out: HashSet<_> = left_out.iter().collect();
    plan.targets
        .iter()
        .enumerate()
        .filter(|(_, target)| left_out.contains(&target.path))
        .map(|(index, _)| index)
        .collect()
}

/// 絞り込みの無い実行が、全ての mutant を判定したファイル(出力に使う形のパス)。
fn wholly_judged(plan: &CoveragePlan, left_out: &HashSet<PathBuf>) -> HashSet<String> {
    plan.targets
        .iter()
        .filter(|target| target.mutations.is_some() && !left_out.contains(&target.path))
        .map(|target| ptest_core::problem::path_text(&target.path))
        .collect()
}

/// 選んだ mutant と、それがあるファイル。
fn mutant_of(
    plan: &CoveragePlan,
    chosen: Chosen,
) -> (&ptest_core::mutation::Mutant, &ptest_core::coverage::Target) {
    let target = &plan.targets[chosen.target];
    let mutations = &target
        .mutations
        .as_ref()
        .expect("selected mutants belong to files with a mutant list")
        .0;
    (&mutations.mutants[chosen.mutant], target)
}

/// 選んだ mutant を含む関数の中身のハッシュ。
fn function_hash(plan: &CoveragePlan, chosen: Chosen) -> &str {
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
    plan: &CoveragePlan,
    chosen: Chosen,
    changes: &HashMap<PathBuf, ptest_core::since::Changed>,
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

/// `ptest mutate`。結果と、テストが php のスレッドを作ったか(エラーで終わった場合も)を返す。スレッドの
/// 知らせは、呼び出し側が、判定の報告とエラーを出した後に出す。
pub(super) fn mutate(args: &MutateArgs) -> (CommandResult, bool) {
    let mut reports = None;
    let result = mutate_reporting(args, &mut reports);
    let thread = reports.is_some_and(|r: Reports| {
        // 止めたワーカーの標準エラー出力の、まだ読まれていない知らせを読み終えるのを待つ
        if result.is_err() {
            r.settle();
        }
        r.thread()
    });
    (result, thread)
}

/// [`mutate`]。拡張の知らせを受けるものを、作った時点で `reports` に置く。
fn mutate_reporting(args: &MutateArgs, reports: &mut Option<Reports>) -> CommandResult {
    let started = std::time::Instant::now();
    if !cfg!(unix) {
        let problem = Problem::new(
            ProblemKind::Usage,
            "ptest mutate requires an OS with fork support (e.g. Linux or macOS).",
            Vec::new(),
        );
        return Err(vec![problem]);
    }
    let root = project_root().map_err(|p| vec![p])?;
    let plan = ptest_core::plan_mutate(&root, cpu_count(), &args.paths)?;
    tell_short_tag_files(&plan.coverage.short_tag_files);
    tell_duplicate_sources(args.format, &plan.duplicate_sources);
    let share = Share::acquire(&root, &plan.config.containers).map_err(|p| vec![p])?;
    let (prepared, mut chosen) = prepare_selection(
        &root,
        &plan.coverage,
        &plan.config,
        plan.extension.load.as_deref(),
        &args.paths,
        &args.ids,
    )
    .map_err(|p| vec![p])?;
    let unfiltered = args.paths.is_empty() && args.ids.is_empty() && args.since.is_none();
    let left_out: HashSet<PathBuf> = prepared.left_out.iter().cloned().collect();
    *reports = Some(prepared.process.reports.clone());
    let placed = share.place(&prepared).map_err(|p| vec![p])?;
    let processes = Arc::new(share.settings(
        &placed,
        plan.extension.load.as_deref(),
        plan.config.record_wait_secs,
    ));
    if let Some(commit) = &args.since {
        let changes = ptest_core::since::changes(&root, commit).map_err(|p| vec![p])?;
        chosen.retain(|c| in_changed_function(&plan.coverage, *c, &changes));
    }
    let records = ptest_core::accepted::load(&root).map_err(|p| vec![p])?;
    // 実行中の表示は、text 形式で標準出力が端末のときだけ出す
    let terminal = args.format == Format::Text && std::io::stdout().is_terminal();
    let paint = style::Paint { color: terminal };
    let watching = terminal.then(|| Arc::new(Watching::default()));
    let mut reporter = MutateOutput::new(
        args,
        &plan.coverage,
        &chosen,
        &records,
        paint,
        watching.clone(),
    );
    // 対象の mutant が0件なら、通過記録を取る実行もしない
    if !chosen.is_empty() {
        let options = MutateOptions {
            root: &root,
            config: &plan.config,
            php: &plan.php,
            workers: args.workers.unwrap_or(plan.config.workers),
            output: Arc::new(StderrSink {
                live: reporter.live.clone(),
            }),
            plan: &plan.coverage,
            process: prepared.process,
            processes,
            chosen: &chosen,
            watch: watching,
            seed: crate::run_seed(args.seed),
            seed_fixed: matches!(args.seed, crate::args::SeedOption::Fixed(_)),
        };
        let ran = mutate::run(&options, &plan.files, &mut reporter);
        if let Some(live) = &reporter.live {
            live.finish();
        }
        let ran = ran.map_err(|p| vec![p])?;
        reporter.summary.tests_failed = ran.tests_failed;
        reporter.summary.workers = ran.workers;
    }
    // 判定した関数の無い、絞り込んだ実行では、保存するものが無い。絞り込みの無い実行は、mutant の無い
    // プロジェクトでも、実行したことを残す
    let judged = reporter.judged(plan.config.mutate_conditions);
    if unfiltered || !judged.is_empty() {
        let whole = if unfiltered {
            wholly_judged(&plan.coverage, &left_out)
        } else {
            HashSet::new()
        };
        // 全体を判定したファイルの、この実行に無い関数は、もう無いか、mutant を持たない。ただし、この実行が対象に
        // しなかった条件の mutant だけを持つことがある
        let gone = |key: &FunctionKey, conditions: bool| {
            let judged =
                whole.contains(&key.file) && (plan.config.mutate_conditions || !conditions);
            unfiltered && (judged || !root.join(&key.file).exists())
        };
        let all = unfiltered && left_out.is_empty();
        judged::save(&root, judged, all, gone).map_err(|p| vec![p])?;
    }
    reporter.report_missing(&root, args, &records);
    if chosen.is_empty()
        && let Some(live) = &reporter.live
    {
        live.finish();
    }
    let mut summary = reporter.summary;
    summary.browser_tests_not_run = plan.browser_tests_not_run;
    summary.duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let out = match args.format {
        Format::Jsonl => output::mutate_summary_line(&summary) + "\n",
        Format::Text => output::mutate_summary_text(paint, &summary),
    };
    write_all(&mut std::io::stdout().lock(), &out);
    Ok(if summary.survived > 0 || summary.tests_failed > 0 {
        ExitCode::from(EXIT_TEST_FAILED)
    } else {
        ExitCode::SUCCESS
    })
}

/// `ptest mutate` の結果を、分かった時点で出し、状態ごとに数える。
struct MutateOutput<'a> {
    format: Format,
    verbose: bool,
    plan: &'a CoveragePlan,
    chosen: &'a [Chosen],
    summary: output::MutateSummary,
    /// 確認済みの記録。
    records: HashMap<&'a str, &'a ptest_core::accepted::Record>,
    paint: style::Paint,
    /// mutant と失敗の場所の前後のコードを読むファイル。
    sources: code::Sources,
    /// 実行中の表示(text 形式で、標準出力が端末のときだけ)。
    live: Option<Arc<live::Live>>,
    /// `killed` でない mutant([`Chosen`] の位置の順)と、`not_reaching` の件数。`not_reaching` は出す分だけを持つ。
    remaining: BTreeMap<usize, (MutantOutcome, usize)>,
}

impl<'a> MutateOutput<'a> {
    fn new(
        args: &MutateArgs,
        plan: &'a CoveragePlan,
        chosen: &'a [Chosen],
        records: &'a [ptest_core::accepted::Record],
        paint: style::Paint,
        watching: Option<Arc<Watching>>,
    ) -> Self {
        let live = watching.map(|w| {
            // 親の行に出す、mutant の場所と置き換え
            let mutants = chosen
                .iter()
                .map(|c| {
                    let (mutant, target) = mutant_of(plan, *c);
                    // 条件のソースは複数行のことがあるので、空白をまとめた `original` を出す
                    let operator = match mutant.kind {
                        ptest_core::mutation::MutantKind::Condition => &mutant.original,
                        _ => &mutant.operator,
                    };
                    format!(
                        "{}:{}  {operator} → {}",
                        ptest_core::problem::path_text(&target.path),
                        mutant.line,
                        mutant.replacement_operator
                    )
                })
                .collect();
            let live = live::Live::start(paint, ("killed", "survived"), w, mutants);
            live.set_total(chosen.len());
            Arc::new(live)
        });
        let mut records_by_id = HashMap::new();
        for record in records {
            records_by_id.entry(record.id.as_str()).or_insert(record);
        }
        Self {
            format: args.format,
            verbose: args.verbose,
            plan,
            chosen,
            summary: output::MutateSummary {
                mutants: chosen.len(),
                ..output::MutateSummary::default()
            },
            records: records_by_id,
            paint,
            sources: code::Sources::default(),
            live,
            remaining: BTreeMap::new(),
        }
    }

    /// 全ての mutant を対象にした関数ごとの結果。一部の mutant だけを対象にした関数は入れない。
    /// `conditions` は、設定の `mutate_conditions`。
    fn judged(&self, conditions: bool) -> Vec<JudgedFunction<'_>> {
        let mut judged: BTreeMap<(usize, usize), (usize, Vec<JudgedMutant<'_>>)> = BTreeMap::new();
        for (index, chosen) in self.chosen.iter().enumerate() {
            let (mutant, _) = mutant_of(self.plan, *chosen);
            let (count, remaining) = judged.entry((chosen.target, mutant.unit)).or_default();
            *count += 1;
            let outcome = self.remaining.get(&index);
            remaining.extend(outcome.map(|outcome| judged_mutant(mutant, outcome)));
        }
        let mut functions = Vec::new();
        let mut current = None;
        for ((index, unit), (count, mutants)) in judged {
            let target = &self.plan.targets[index];
            let Some((mutations, _)) = &target.mutations else {
                continue;
            };
            // ファイルごとに1回だけ数える
            if current.as_ref().is_none_or(|(at, _, _)| *at != index) {
                let mut totals = vec![0; mutations.functions.len()];
                for mutant in &mutations.mutants {
                    totals[mutant.unit] += 1;
                }
                current = Some((index, totals, mutations.ordinals()));
            }
            let Some((_, totals, ordinals)) = &current else {
                continue;
            };
            if totals[unit] == count {
                let function = &mutations.functions[unit];
                functions.push(JudgedFunction {
                    key: FunctionKey {
                        file: ptest_core::problem::path_text(&target.path),
                        name: function.name.clone(),
                        ordinal: ordinals[unit],
                    },
                    hash: function.hash.clone(),
                    conditions,
                    mutants,
                });
            }
        }
        functions
    }

    fn report_missing(
        &self,
        root: &Path,
        args: &MutateArgs,
        records: &[ptest_core::accepted::Record],
    ) {
        // 絞り込みが無い実行と、パスだけの実行では、対象のファイルにあるはずの、もう無い mutant の記録を出す
        if records.is_empty() || !args.ids.is_empty() || args.since.is_some() {
            return;
        }
        let scope: Vec<PathBuf> = args
            .paths
            .iter()
            .filter_map(|path| std::fs::canonicalize(root.join(path)).ok())
            .collect();
        let ids: HashSet<&str> = self
            .chosen
            .iter()
            .map(|c| mutant_of(self.plan, *c).0.id.as_str())
            .collect();
        for record in records {
            if ids.contains(record.id.as_str()) {
                continue;
            }
            let in_scope = scope.is_empty()
                || ptest_core::mutation::path_of_id(&record.id).is_some_and(|path| {
                    std::fs::canonicalize(root.join(path)).is_ok_and(|real| {
                        !self.plan.excluded.contains(&real)
                            && scope.iter().any(|s| self.plan.is_selected_by(&real, s))
                    })
                });
            if in_scope {
                self.record(record, "missing");
            }
        }
    }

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

    fn confirmation(&self, chosen: Chosen, status: MutantStatus) -> Confirmation<'_> {
        let (mutant, _) = mutant_of(self.plan, chosen);
        match self.records.get(mutant.id.as_str()) {
            None => Confirmation::Absent,
            // 判定できていないので、記録が要るかどうかも分からない
            Some(_) if status == MutantStatus::NoRecord => Confirmation::Absent,
            Some(record) if status != MutantStatus::Survived => Confirmation::Unneeded(record),
            Some(record) if record.function_hash != function_hash(self.plan, chosen) => {
                Confirmation::Stale(record)
            }
            Some(_) => Confirmation::Accepted,
        }
    }
}

/// 保存する、`mutant` の結果 `outcome`。
fn judged_mutant<'a>(
    mutant: &'a ptest_core::mutation::Mutant,
    (outcome, not_reaching_total): &'a (MutantOutcome, usize),
) -> JudgedMutant<'a> {
    JudgedMutant {
        id: mutant.id.as_str().into(),
        status: status_text(outcome.status).into(),
        line: mutant.line,
        original: mutant.original.as_str().into(),
        replacement: mutant.replacement.as_str().into(),
        tests: outcome.tests.as_slice().into(),
        tests_total: outcome.tests_total,
        also_in_load: outcome.also_in_load,
        unexecuted: outcome.unexecuted,
        tests_not_reaching: outcome.not_reaching.as_slice().into(),
        tests_not_reaching_total: *not_reaching_total,
    }
}

/// JSONL の `status` の値。
fn status_text(status: MutantStatus) -> &'static str {
    match status {
        MutantStatus::Killed => "killed",
        MutantStatus::Survived => "survived",
        MutantStatus::NoRecord => "no_record",
        MutantStatus::ExcludedTests => "excluded_tests",
        MutantStatus::LoadOnly => "load_only",
        MutantStatus::NoTests => "no_tests",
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

    fn notice(&mut self, notice: &Notice) {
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

    fn files(&mut self, count: usize) {
        if let Some(live) = &self.live {
            live.count_files(count);
        }
    }

    fn file_done(&mut self) {
        if let Some(live) = &self.live {
            live.file_done();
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

    fn mutant(&mut self, mut outcome: MutantOutcome) {
        self.report_mutant(&outcome);
        if outcome.status != MutantStatus::Killed {
            let not_reaching = outcome.not_reaching.len();
            outcome.not_reaching.truncate(mutate::TESTS_SHOWN);
            outcome.not_reaching.shrink_to_fit();
            self.remaining
                .insert(outcome.chosen, (outcome, not_reaching));
        }
    }
}

impl MutateOutput<'_> {
    /// `outcome` を数えて、要るものを出す。
    fn report_mutant(&mut self, outcome: &MutantOutcome) {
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
        let count = match outcome.status {
            MutantStatus::Killed => &mut self.summary.killed,
            MutantStatus::Survived => &mut self.summary.survived,
            MutantStatus::NoRecord => &mut self.summary.no_record,
            MutantStatus::ExcludedTests => &mut self.summary.excluded_tests,
            MutantStatus::LoadOnly => &mut self.summary.load_only,
            MutantStatus::NoTests => &mut self.summary.no_tests,
        };
        *count += 1;
        if outcome.status == MutantStatus::Killed && !self.verbose {
            return;
        }
        self.write_mutant(outcome, status_text(outcome.status));
    }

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
