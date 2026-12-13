//! 1回の実行で通った行だけでコーパスを作り直す。保存するのは選択の並びだけ。
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::library::{PTEST_DIR, reject_link};
use crate::protocol::{Command, Reply};
use crate::run::{self, Deprecation, Reporter, RunOptions, Status, Summary, TestOutcome};
use crate::store::temporary_file;
use ptest_core::check::RunFile;
use ptest_core::problem::{Problem, ProblemKind};
use ptest_core::xxh64::{hex, xxh64};

type Input = Vec<i64>;
const CAPACITY: usize = 128;
const MAX_CHOICES: usize = 131072;
const REPLAY_LIMIT: usize = 32;
const INPUT_BYTES: u64 = 64 * 1024 * 1024;

fn check_size(bytes: u64) -> io::Result<()> {
    if bytes > INPUT_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "探索の保存データが 64 MiB を超えています",
        ));
    }
    Ok(())
}

fn remaining(limit: Duration, elapsed: Duration) -> Duration {
    limit.saturating_sub(elapsed)
}

fn allocation(limit: Duration, elapsed: Duration, tests: usize) -> Duration {
    limit.min(elapsed + remaining(limit, elapsed) / u32::try_from(tests).unwrap_or(u32::MAX))
}

/// 試行の開始通知から次の入力要求または反例の受信までにだけ timeout を適用する。
/// 大きな選択列の転送や縮小候補の準備は探索全体の時間枠だけを使う。
pub(crate) fn trial_deadline(reply: &Reply, now: Instant, timeout: Duration) -> Option<Instant> {
    if matches!(reply, Reply::Trial { .. }) {
        now.checked_add(timeout)
    } else {
        None
    }
}

#[derive(Default, Clone, Copy)]
pub struct Stats {
    pub trials: u64,
    pub discarded: u64,
    pub corpus: usize,
    pub saved: bool,
}

pub(crate) struct Campaign<'a> {
    root: &'a Path,
    elapsed: &'a (dyn Fn() -> Duration + Sync),
    duration: Duration,
    searches: Mutex<HashMap<String, Search>>,
    storage_failed: AtomicBool,
}

impl Campaign<'_> {
    pub fn expired(&self) -> bool {
        (self.elapsed)() >= self.duration
    }

    pub fn begin(&self, id: &str, rounds: usize) -> io::Result<()> {
        let mut search = Search::load(self.root, id).inspect_err(|_| {
            self.storage_failed.store(true, Ordering::SeqCst);
        })?;
        search.limit = allocation(self.duration, (self.elapsed)(), rounds);
        self.searches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_owned(), search);
        Ok(())
    }

    pub fn storage_failed(&self) -> bool {
        self.storage_failed.load(Ordering::SeqCst)
    }

    pub fn update<T>(&self, id: &str, step: impl FnOnce(&mut Search) -> T) -> T {
        let mut searches = self.searches.lock().unwrap_or_else(|e| e.into_inner());
        step(
            searches
                .get_mut(id)
                .expect("試行中の探索は結果が届くまで保持する"),
        )
    }

    pub fn input(
        &self,
        id: &str,
        choices: Option<Input>,
        hits: &[u32],
        discarded: bool,
    ) -> Command {
        self.update(id, |search| {
            if let Some(input) = choices {
                search.record(input, hits, discarded);
            }
            // 縮小の候補はワーカーが決めるので、時間だけを返す。
            let choices = if search.found { None } else { search.next() };
            Command::Input {
                remaining: remaining(search.limit, (self.elapsed)()),
                choices,
            }
        })
    }
}

struct Results<'a> {
    campaign: &'a Campaign<'a>,
    report: &'a mut dyn FnMut(&TestOutcome, Stats),
    reported: HashSet<String>,
    untried: usize,
    error: Option<Problem>,
}

impl Reporter for Results<'_> {
    fn total(&mut self, _: usize) {}
    fn deprecation(&mut self, _: &Deprecation) {}

    fn test(&mut self, outcome: &TestOutcome) {
        let mut outcome = outcome.clone();
        outcome.seed = None;
        self.reported.insert(outcome.id.clone());
        let mut stats = Stats::default();
        let search = self
            .campaign
            .searches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&outcome.id);
        if let Some(search) = search {
            stats = search.stats;
            if !self.campaign.storage_failed() && stats.trials > 0 {
                match search.save(self.campaign.root, &outcome.id) {
                    Ok(()) => {
                        stats.corpus = search.saved().len();
                        stats.saved = search.found;
                    }
                    Err(error) => {
                        self.campaign.storage_failed.store(true, Ordering::SeqCst);
                        self.error = Some(Problem::new(
                            ProblemKind::Internal,
                            format!(
                                "{} の入力を .ptest/fuzz/ に保存できません({error})。書き込み権限を確認してください。",
                                outcome.id
                            ),
                            vec![],
                        ));
                    }
                }
            }
        }
        if outcome.status == Status::Passed && stats.trials == stats.discarded {
            self.untried += 1;
            outcome.status = Status::NotRun;
        }
        (self.report)(&outcome, stats);
    }

    fn stop_reason(&mut self) -> Option<Problem> {
        self.error.take()
    }
}

pub fn run(
    options: &RunOptions<'_>,
    files: &[RunFile],
    elapsed: impl Fn() -> Duration + Sync,
    duration: Duration,
    report: &mut dyn FnMut(&TestOutcome, Stats),
) -> Result<Summary, Problem> {
    let campaign = Campaign {
        root: options.root,
        elapsed: &elapsed,
        duration,
        searches: Mutex::default(),
        storage_failed: AtomicBool::new(false),
    };
    let mut results = Results {
        campaign: &campaign,
        report,
        reported: HashSet::new(),
        untried: 0,
        error: None,
    };
    let mut summary = run::execute(options, files, &mut results, Some(&campaign))?;
    for file in files {
        for test in &file.tests {
            if !results.reported.contains(&test.id) {
                (results.report)(
                    &TestOutcome {
                        id: test.id.clone(),
                        name: test.name.clone(),
                        file: file.path.clone(),
                        line: test.line,
                        status: Status::NotRun,
                        duration_ms: 0.0,
                        worker: None,
                        failures: vec![],
                        output: None,
                        skip_reason: None,
                        seed: None,
                        property: None,
                    },
                    Stats::default(),
                );
            }
        }
    }
    summary.passed -= results.untried;
    summary.not_run = summary.total - summary.skipped - summary.failed - summary.passed;
    summary.duration_ms = elapsed().as_secs_f64() * 1000.0;
    Ok(summary)
}

pub(crate) struct Search {
    limit: Duration,
    stats: Stats,
    found: bool,
    failure: Option<Input>,
    retry: bool,
    retrying: bool,
    replay: VecDeque<Input>,
    seen: HashSet<u32>,
    corpus: Vec<Input>,
    size: usize,
    step: usize,
}

impl Search {
    fn new(failure: Option<Input>, corpus: Vec<Input>) -> Self {
        Self {
            limit: Duration::ZERO,
            stats: Stats::default(),
            found: false,
            retry: failure.is_some(),
            failure,
            retrying: false,
            replay: corpus.into_iter().take(REPLAY_LIMIT).collect(),
            seen: HashSet::new(),
            corpus: Vec::new(),
            size: 0,
            step: 0,
        }
    }

    pub fn started(&mut self, trial: u64) {
        self.stats.trials = trial;
    }

    pub fn best(&mut self, input: Input) {
        self.found = true;
        self.failure = Some(input);
    }

    /// None は新規生成。保存分の後、生成と変異を交互に試す。
    fn next(&mut self) -> Option<Input> {
        self.retrying = std::mem::take(&mut self.retry);
        if self.retrying {
            return self.failure.clone();
        }
        if let Some(input) = self.replay.pop_front() {
            return Some(input);
        }
        let step = self.step;
        self.step += 1;
        if step.is_multiple_of(2) || self.corpus.is_empty() {
            return None;
        }
        let turn = step / 2;
        let mut input = self.corpus[turn % self.corpus.len()].clone();
        if input.is_empty() {
            return None;
        }
        let round = turn / self.corpus.len();
        let len = input.len();
        let choice = &mut input[round % len];
        let bit = (round / len) % 63;
        *choice ^= 1 << bit;
        Some(input)
    }

    fn record(&mut self, input: Input, hits: &[u32], discarded: bool) {
        self.stats.discarded += u64::from(discarded);
        if self.retrying && !discarded {
            self.failure = None;
        }
        let before = self.seen.len();
        self.seen.extend(hits);
        if self.seen.len() > before
            && self.corpus.len() < CAPACITY
            && self.size + input.len() <= MAX_CHOICES
        {
            self.size += input.len();
            self.corpus.push(input);
        }
    }

    fn path(root: &Path, id: &str) -> PathBuf {
        root.join(PTEST_DIR)
            .join("fuzz")
            .join(format!("{}.json", hex(xxh64(id.as_bytes()))))
    }

    fn load(root: &Path, id: &str) -> io::Result<Self> {
        reject_link(&root.join(PTEST_DIR))?;
        reject_link(&root.join(PTEST_DIR).join("fuzz"))?;
        let path = Self::path(root, id);
        let meta = match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::new(None, vec![])),
            other => other?,
        };
        if !meta.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "探索の保存先が通常のファイルではありません",
            ));
        }
        check_size(meta.len())?;
        let mut bytes = Vec::new();
        fs::File::open(path)?
            .take(INPUT_BYTES + 1)
            .read_to_end(&mut bytes)?;
        check_size(bytes.len() as u64)?;
        let (name, failure, corpus): (String, Option<Input>, Vec<Input>) =
            serde_json::from_slice(&bytes)?;
        if name != id
            || corpus.len() > CAPACITY
            || corpus.iter().map(Vec::len).sum::<usize>() > MAX_CHOICES
            || failure.iter().chain(&corpus).flatten().any(|&n| n < 0)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "テストの ID または保存した入力が不正です",
            ));
        }
        Ok(Self::new(failure, corpus))
    }

    /// 次の実行で試し直す入力。今回試せなかった保存分を先に置く。保存しても読み直さない分は書かない。
    fn saved(&self) -> Vec<&Input> {
        let mut size = 0;
        self.replay
            .iter()
            .chain(&self.corpus)
            .filter(|input| {
                let fits = size + input.len() <= MAX_CHOICES;
                if fits {
                    size += input.len();
                }
                fits
            })
            .take(REPLAY_LIMIT)
            .collect()
    }

    fn save(&self, root: &Path, id: &str) -> io::Result<()> {
        let parent = root.join(PTEST_DIR);
        let dir = parent.join("fuzz");
        let target = Self::path(root, id);
        reject_link(&parent)?;
        reject_link(&dir)?;
        let corpus = self.saved();
        if self.failure.is_none() && corpus.is_empty() {
            return if target.try_exists()? {
                fs::remove_file(target)
            } else {
                Ok(())
            };
        }
        let bytes = serde_json::to_vec(&(id, &self.failure, &corpus))?;
        check_size(bytes.len() as u64)?;
        fs::create_dir_all(&dir)?;
        let (temporary, mut file) = temporary_file(&dir)?;
        let written = file
            .write_all(&bytes)
            .and_then(|()| fs::rename(&temporary, target));
        if written.is_err() {
            let _ignored = fs::remove_file(temporary);
        }
        written
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generating_the_next_input_is_outside_both_trial_timeouts() {
        use crate::protocol::Reply;
        let start = std::time::Instant::now();
        let timeout = Duration::from_secs(1);
        let first = Reply::Trial { run: 1, outputs: 0 };
        let completed = Reply::NextInput {
            choices: Some(vec![1]),
            hits: vec![1],
            discarded: false,
        };
        let next = Reply::Trial { run: 2, outputs: 1 };
        assert_eq!(
            trial_deadline(&first, start, timeout),
            Some(start + timeout)
        );
        assert_eq!(
            trial_deadline(&completed, start + Duration::from_millis(999), timeout),
            None
        );
        let later = start + Duration::from_secs(3);
        assert_eq!(trial_deadline(&next, later, timeout), Some(later + timeout));
    }

    #[test]
    fn preparation_and_earlier_tests_consume_the_same_budget() {
        let s = Duration::from_secs;
        assert_eq!(allocation(s(30), s(6), 2), s(18));
        assert_eq!(allocation(s(30), s(9), 1), s(30));
        assert_eq!(remaining(s(18), s(17)), s(1));
        assert_eq!(remaining(s(18), s(18)), Duration::ZERO);
        assert_eq!(remaining(s(18), s(19)), Duration::ZERO);
    }

    #[test]
    fn replay_is_ordered_and_mutation_only_uses_new_hits_this_time() {
        let mut search = Search::new(Some(vec![9]), vec![vec![3], vec![7]]);
        assert_eq!(search.next(), Some(vec![9]));
        search.record(vec![9], &[10], true);
        assert_eq!(search.failure, Some(vec![9]));
        assert_eq!(search.next(), Some(vec![3]));
        search.record(vec![3], &[10], false);
        assert_eq!(search.next(), Some(vec![7]));
        search.record(vec![7], &[10, 12], false);
        assert_eq!(search.corpus, [vec![9], vec![7]]);
        assert_eq!(search.next(), None);
        assert_eq!(search.next(), Some(vec![8]));
        assert_eq!(search.next(), None);
        assert_eq!(search.next(), Some(vec![6]));
    }

    #[test]
    fn untried_saved_inputs_are_kept_ahead_of_new_ones_within_the_replay_limit() {
        let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
        let saved: Vec<Input> = (0..5).map(|i| vec![i]).collect();
        let mut search = Search::new(None, saved);
        assert_eq!(search.next(), Some(vec![0]));
        search.record(vec![0], &[1], false);
        assert_eq!(search.next(), Some(vec![1]));
        search.record(vec![1], &[2], false);
        search.save(dir.path(), "A").expect("保存できる");
        let again = Search::load(dir.path(), "A").expect("保存した入力を読める");
        assert_eq!(
            Vec::from(again.replay),
            [vec![2], vec![3], vec![4], vec![0], vec![1]]
        );

        let mut many = Search::new(None, vec![]);
        for i in 0..200 {
            many.record(vec![i.into()], &[i], false);
        }
        assert_eq!(many.saved().len(), REPLAY_LIMIT);
        let mut large = Search::new(None, vec![vec![0; MAX_CHOICES], vec![1]]);
        large.replay.push_back(vec![2]);
        assert_eq!(large.saved(), [&vec![0; MAX_CHOICES]]);
    }

    #[test]
    fn saved_inputs_are_bounded_and_success_removes_only_the_replayed_failure() {
        let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
        let mut search = Search::new(Some(vec![42]), vec![]);
        for i in 0..200 {
            search.record(vec![i.into()], &[i], false);
        }
        search.save(dir.path(), "A").expect("保存できる");
        assert_eq!(
            Search::load(dir.path(), "B")
                .expect("別のテストは未保存")
                .next(),
            None
        );
        let mut again = Search::load(dir.path(), "A").expect("保存した入力を読める");
        assert_eq!(again.next(), Some(vec![42]));
        again.record(vec![42], &[22], false);
        assert_eq!(again.failure, None);
        assert_eq!(again.replay.len(), REPLAY_LIMIT);
        assert_eq!(search.corpus.len(), CAPACITY);
        again.save(dir.path(), "A").expect("保存できる");
        assert_eq!(
            Search::load(dir.path(), "A")
                .expect("再保存した入力を読める")
                .failure,
            None
        );
    }
}
