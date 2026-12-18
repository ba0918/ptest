use std::collections::HashSet;
use std::path::Path;

use ptest_core::affected::shape::references;
use ptest_core::check::RunFile;
use ptest_core::coverage::{CoveragePlan, Fingerprint};
use serde_json::{Value, json};

use crate::run::{Reporter, Status, TestOutcome};

pub struct Source<'a> {
    pub bytes: usize,
    pub compare: Option<(&'a str, &'a RunFile)>,
}

struct Failure {
    previous: Option<ptest_core::affected::version::Version>,
    outcome: TestOutcome,
    hits: Vec<u32>,
    browser: Option<Value>,
}

pub(crate) struct Diagnostics<'a> {
    source: Source<'a>,
    root: &'a Path,
    plan: &'a CoveragePlan,
    pending: Vec<Failure>,
    comparison: Option<Value>,
    passed: Option<HashSet<u32>>,
}

impl<'a> Diagnostics<'a> {
    pub fn new(source: Source<'a>, root: &'a Path, plan: &'a CoveragePlan) -> Self {
        Self {
            source,
            root,
            plan,
            pending: vec![],
            comparison: None,
            passed: None,
        }
    }

    pub fn receive(
        &mut self,
        reporter: &mut dyn Reporter,
        outcome: TestOutcome,
        hits: &[u32],
        browser: Option<Value>,
    ) {
        if self.source.compare.is_some_and(|(id, _)| id == outcome.id) {
            self.resolve(outcome.status, hits);
        }
        if outcome.status == Status::Failed {
            let previous = crate::store::version_of(self.root, &outcome.file, &outcome.id);
            self.pending.push(Failure {
                outcome,
                hits: hits.to_vec(),
                browser,
                previous,
            });
        } else {
            reporter.test(&outcome);
        }
        if self.source.compare.is_none() || self.comparison.is_some() {
            self.flush(reporter);
        }
    }

    pub fn missing(&self) -> Option<&'a RunFile> {
        self.source
            .compare
            .filter(|_| !self.pending.is_empty() && self.comparison.is_none())
            .map(|(_, f)| f)
    }

    pub fn resolve(&mut self, status: Status, hits: &[u32]) {
        let Some((id, _)) = self.source.compare else {
            return;
        };
        let mut info = json!({"id":id,"status":status.as_str()});
        match status {
            Status::Passed => self.passed = Some(hits.iter().copied().collect()),
            Status::Failed | Status::FailsWhenRepeated => info["reason"] = "test_failed".into(),
            Status::Skipped => info["reason"] = "skipped".into(),
            Status::NotRun => {
                info["status"] = "skipped".into();
                info["reason"] = "fail_fast".into();
            }
        }
        self.comparison = Some(info);
    }

    pub fn flush(&mut self, reporter: &mut dyn Reporter) {
        for failure in self.pending.drain(..) {
            let mut data = functions(self.plan, &failure, self.passed.as_ref(), self.source.bytes);
            if let Some(info) = &self.comparison {
                data["compare"] = info.clone();
            }
            if let Some(browser) = failure.browser {
                data["browser"] = browser;
            }
            reporter.diagnosed(&failure.outcome, data);
        }
    }
}

struct Candidate {
    value: Value,
    calls: Vec<String>,
    rank: u8,
}

fn functions(
    plan: &CoveragePlan,
    failure: &Failure,
    passed: Option<&HashSet<u32>>,
    limit: usize,
) -> Value {
    let previous = &failure.previous;
    let hits: HashSet<_> = failure.hits.iter().copied().collect();
    let mut candidates = vec![];
    for target in &plan.targets {
        let Ok(index) = plan
            .sources
            .binary_search_by_key(&&target.path, |s| &s.path)
        else {
            continue;
        };
        let shape = &plan.sources[index].shape;
        let text = std::cell::OnceCell::new();
        let mut analysis = None;
        for (f, &range) in shape.functions.iter().zip(&shape.declarations) {
            let mut unique = false;
            let mut lines = vec![];
            for offset in &f.statements {
                let line = f.first + offset;
                if let Some(key) = target.keys.key(line)
                    && hits.contains(&key)
                {
                    unique |= passed.is_some_and(|p| !p.contains(&key));
                    lines.push(line);
                }
            }
            lines.dedup();
            if lines.is_empty() {
                continue;
            }
            let Some(source) = text.get_or_init(|| {
                std::fs::read_to_string(&target.real)
                    .ok()
                    .filter(|s| Fingerprint::of(s.as_bytes()) == target.original)
            }) else {
                break;
            };
            let Some(snippet) = source.get(range.0 as usize..range.1 as usize) else {
                continue;
            };
            let analyze = analysis.get_or_insert_with(|| references(source));
            let (calls, constants) = analyze(range, &f.name);
            let changed = previous.as_ref().is_some_and(|v| {
                !v.sources.get(&target.path).is_some_and(|s| {
                    s.functions
                        .iter()
                        .any(|old| old.name == f.name && old.body == f.body)
                })
            });
            candidates.push(Candidate{
                value:json!({"file":ptest_core::problem::path_text(&target.path),"name":f.name,"lines":lines,"source":snippet,"constants":constants}),
                calls,rank:if unique{0}else if changed{3}else{4},
            });
        }
    }
    for distance in 1..=2 {
        let names: HashSet<_> = candidates
            .iter()
            .filter(|c| c.rank == distance - 1)
            .filter_map(|c| c.value["name"].as_str().map(str::to_ascii_lowercase))
            .collect();
        for c in &mut candidates {
            if c.rank > distance && c.calls.iter().any(|name| names.contains(name)) {
                c.rank = distance;
            }
        }
    }
    candidates.sort_by_key(|c| c.rank);
    let total = candidates.len();
    let mut functions = vec![];
    let mut remaining = limit.saturating_sub(2);
    for c in candidates {
        let bytes = c.value.to_string().len() + usize::from(!functions.is_empty());
        if bytes <= remaining {
            remaining -= bytes;
            functions.push(c.value);
        }
    }
    json!({"functions":functions,"omitted":total-functions.len()})
}
