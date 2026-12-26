//! `lab evaluate`: whether each active lesson's metric changed after adoption.
//!
//! Agent-session metrics are measured per session and tested within strata
//! of comparable sessions (same source and role). The subagents below one
//! root session share its task, so they are not independent: they form one
//! session group, the unit counted and moved by the test. Without such
//! groups, a finding rule is tested by the exact stratified hypergeometric
//! test on per-session indicators and a numeric session field by the van
//! Elteren test; with them, both by a stratified cluster permutation test.
//! Check runs repeat the same backlog and are not independent observations,
//! so they are described by the findings introduced since adoption, and
//! judged only through intervals between clean, measured runs on consecutive
//! commits: findings introduced per new unit of checked text, compared by the
//! exact conditional binomial test.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::check::{Item, Measure, Run};
use crate::config::EvaluateConfig;
use crate::finding::Finding;
use crate::lessons::{AdoptedAt, Bound, Lesson, Metric, Status};
use crate::retro::{self, Session};
use crate::stats;

pub const SCHEMA: &str = "rf.evaluation/2";

/// A metric rule with this prefix is a numeric field of `rf.session/1`.
pub const SESSION_FIELD: &str = "session.";

/// `sessions_needed` searches no further than this.
const NEEDED_LIMIT: u64 = 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    /// Fewer than `min_sessions` observations on a side. Check runs without
    /// measured intervals (`Method::Descriptive`) stay here: they are
    /// described by `introduced`.
    Collecting,
    /// Lower after adoption: `p_lower < alpha/2`.
    Improved,
    /// Higher after adoption.
    Worse,
    /// Enough data, and neither direction is shown.
    Inconclusive,
    /// This metric cannot show an effect; `reason` says why.
    Unmeasurable,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Collecting => "collecting",
            Self::Improved => "improved",
            Self::Worse => "worse",
            Self::Inconclusive => "inconclusive",
            Self::Unmeasurable => "unmeasurable",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Unit {
    /// One agent session: `rf.evaluation/1` records.
    Session,
    /// A root session, or the subagents below one root session.
    #[serde(rename = "session-group")]
    SessionGroup,
    Run,
    /// The text between two clean, measured check runs on consecutive commits.
    Interval,
}

impl Unit {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::SessionGroup => "session group",
            Self::Run => "run",
            Self::Interval => "interval",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Method {
    StratifiedHypergeometric,
    VanElteren,
    /// Check runs: introduced findings, without a test or verdict.
    Descriptive,
    /// Check-run intervals: introduced findings per new unit, the after
    /// side's count binomial given the total and the share of new units.
    ConditionalBinomial,
    /// Whole session groups permuted between the sides (agent sessions
    /// with subagents).
    ClusterPermutation,
    /// Post-adoption session groups checked against declarative SLA bounds,
    /// without requiring a pre-adoption baseline.
    PostAdoptionBound,
}

/// One side of the adoption date.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Side {
    /// Observations: session groups, sessions (version 1), check runs or
    /// check-run intervals.
    pub n: usize,
    /// The agent sessions in the `n` session groups; `None` for other units.
    #[serde(default)]
    pub sessions: Option<usize>,
    /// Sessions with at least one finding of the rule.
    pub positives: Option<u64>,
    /// `positives` per session (per check run for check-run metrics).
    pub rate: Option<f64>,
    pub mean: Option<f64>,
    pub median: Option<f64>,
    /// Check-run intervals: the findings introduced in them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub findings: Option<u64>,
    /// Check-run intervals: the new units of checked text in them; `rate`
    /// is `findings` per new unit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_units: Option<u64>,
}

/// A stratum that contributes to the test: observations before and after.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stratum {
    pub source: String,
    pub role: String,
    pub before: usize,
    pub after: usize,
}

/// An `rf.evaluation/2` record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Evaluation {
    pub schema: String,
    pub lesson: String,
    pub lesson_status: Status,
    /// `tool:rule`.
    pub metric: Option<String>,
    pub unit: Option<Unit>,
    pub method: Option<Method>,
    pub verdict: Verdict,
    pub reason: Option<String>,
    pub adopted: Option<String>,
    pub before: Side,
    pub after: Side,
    pub p_lower: Option<f64>,
    pub p_upper: Option<f64>,
    pub strata: Vec<Stratum>,
    /// Observations left out because their stratum has none on the other side.
    pub excluded: usize,
    /// Estimated clean observations after adoption still needed to show a
    /// decrease, in the evaluation's unit.
    pub sessions_needed: Option<u64>,
    pub min_sessions: usize,
    pub alpha: f64,
    pub baseline_days: u32,
    /// Check-run metrics: findings introduced since adoption.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub introduced: Option<Introduced>,
    /// Check-run intervals: the `rf.measure/1` unit they count, such as
    /// `citing-sentence`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measure: Option<String>,
    /// Agent-session post-adoption SLA bounds, when declared on the lesson.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound: Option<Bound>,
}

/// Findings of the metric's rule in the latest complete check run beyond
/// their message and data's count in the first complete run on or after
/// adoption, or in the reviewed run when the lesson records a later review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Introduced {
    /// The first complete run on or after adoption, or the reviewed run
    /// (its `at`, UTC).
    pub since: String,
    /// That run's date in the project's time zone.
    #[serde(default)]
    pub since_date: Option<String>,
    /// The latest complete run.
    pub latest: String,
    /// Its file name, which `lab lesson review` records.
    #[serde(default)]
    pub latest_run: String,
    /// The file name of the lesson's last reviewed run, when `since` is it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed: Option<String>,
    /// The sum of `added`.
    pub count: usize,
    pub findings: Vec<IntroducedFinding>,
    /// Required checks whose recorded version differs between the `since`
    /// run and the latest one, with `[old, new]`: the checker update alone
    /// can add or remove findings. Unknown versions are never a change.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub version_changed: BTreeMap<String, [String; 2]>,
}

impl Introduced {
    /// "the first complete run after adoption, on 2026-11-10 (adopted
    /// 2026-11-03)": the run's local date, and the adoption date when the
    /// run came later, since violations written in between count as backlog.
    pub fn since_text(&self, adopted: Option<&str>) -> String {
        let date = self.since_date.as_deref().unwrap_or(&self.since);
        if self.reviewed.is_some() {
            return format!("the reviewed run of {date}");
        }
        match adopted {
            Some(a) if a != date => {
                format!("the first complete run after adoption, on {date} (adopted {a})")
            }
            _ => format!("the first complete run after adoption, on {date}"),
        }
    }

    /// "the checker version changed since that run (claims 0.1.0 → 0.2.0)",
    /// when it did.
    pub fn version_text(&self) -> Option<String> {
        if self.version_changed.is_empty() {
            return None;
        }
        let changes: Vec<String> = self
            .version_changed
            .iter()
            .map(|(check, [old, new])| format!("{check} {old} → {new}"))
            .collect();
        Some(format!(
            "the checker version changed since that run ({}), so the update alone can add or \
             remove findings; `lab check --at` on that run's commit shows what today's checker \
             finds there",
            changes.join(", ")
        ))
    }
}

/// A message and data with more findings in the latest run than in the
/// `since` run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntroducedFinding {
    pub message: String,
    /// Findings beyond the `since` run's count of this message and data.
    pub added: usize,
    /// Where the new findings are: the latest run's subjects for this key
    /// whose fingerprint the `since` run lacks (or all, when none does),
    /// at most ten.
    pub subjects: Vec<String>,
    /// Subjects left out of `subjects`.
    #[serde(default)]
    pub more: usize,
}

impl Evaluation {
    fn new(lesson: &Lesson, settings: &EvaluateConfig) -> Self {
        Self {
            schema: SCHEMA.into(),
            lesson: lesson.meta.id.clone(),
            lesson_status: lesson.meta.status,
            metric: lesson
                .meta
                .metric
                .as_ref()
                .map(|m| format!("{}:{}", m.tool, m.rule)),
            unit: None,
            method: None,
            verdict: Verdict::Unmeasurable,
            reason: None,
            adopted: lesson.meta.adopted.clone(),
            before: Side::default(),
            after: Side::default(),
            p_lower: None,
            p_upper: None,
            strata: Vec::new(),
            excluded: 0,
            sessions_needed: None,
            min_sessions: settings.min_sessions,
            alpha: settings.alpha,
            baseline_days: settings.baseline_days,
            introduced: None,
            measure: None,
            bound: lesson.meta.bound.clone(),
        }
    }

    fn unmeasurable(mut self, why: impl Into<String>) -> Self {
        self.verdict = Verdict::Unmeasurable;
        self.reason = Some(why.into());
        self
    }

    /// A check-run lesson: described by `introduced`, judged over intervals.
    pub fn is_check_run(&self) -> bool {
        matches!(self.unit, Some(Unit::Run | Unit::Interval))
    }

    /// The measure in the plural, each summed unit in turn, as in
    /// `citing-sentences+uncited-sentences`.
    pub fn measure_plural(&self) -> String {
        let measure = self.measure.as_deref().unwrap_or("unit");
        let mut out = String::with_capacity(measure.len() + 2);
        for (i, unit) in measure.split('+').enumerate() {
            if i > 0 {
                out.push('+');
            }
            out.push_str(unit);
            out.push('s');
        }
        out
    }

    /// How many findings were introduced since when, and any checker
    /// version change since then.
    fn introduced_text(&self, i: &Introduced) -> String {
        let mut out = format!(
            "{} introduced since {}",
            i.count,
            i.since_text(self.adopted.as_deref())
        );
        if let Some(v) = i.version_text() {
            let _ = write!(out, "; {v}");
        }
        out
    }

    /// One line of `lab evaluate` text output.
    pub fn line(&self) -> String {
        let mut out = self.lesson.clone();
        match (&self.metric, self.unit) {
            (Some(m), Some(u)) => {
                let _ = write!(out, " ({m}, {}s): ", u.as_str());
            }
            (Some(m), None) => {
                let _ = write!(out, " ({m}): ");
            }
            (None, _) => out.push_str(": "),
        }
        let (b, a) = (&self.before, &self.after);
        if self.unit.is_some() && (b.n > 0 || a.n > 0) {
            let unit = self.unit.map_or("", Unit::as_str);
            let post_only = self.method == Some(Method::PostAdoptionBound) && b.n == 0;
            if self.unit == Some(Unit::Interval) {
                let per = |s: &Side| num(s.rate.map(|r| r * 100.0));
                let _ = write!(
                    out,
                    "{} → {} introduced per 100 new {}",
                    per(b),
                    per(a),
                    self.measure_plural()
                );
            } else if b.rate.is_some() || a.rate.is_some() {
                let pct = |s: &Side| {
                    s.rate
                        .map_or_else(|| "-".into(), |r| format!("{:.1}%", r * 100.0))
                };
                if post_only {
                    let _ = write!(out, "{} of sessions", pct(a));
                } else {
                    let _ = write!(out, "{} → {} of sessions", pct(b), pct(a));
                }
            } else if self.method == Some(Method::VanElteren)
                || (self.method == Some(Method::PostAdoptionBound)
                    && (b.median.is_some() || a.median.is_some()))
            {
                if post_only {
                    let _ = write!(out, "median {}, mean {}", num(a.median), num(a.mean));
                } else {
                    let _ = write!(
                        out,
                        "median {} → {}, mean {} → {}",
                        num(b.median),
                        num(a.median),
                        num(b.mean),
                        num(a.mean)
                    );
                }
            } else {
                let _ = write!(out, "{} → {} per {unit}", num(b.mean), num(a.mean));
            }
            if post_only {
                let _ = write!(out, " (n {}", a.n);
            } else {
                let _ = write!(out, " (n {} → {}", b.n, a.n);
            }
            if let (Some(fb), Some(ub), Some(fa), Some(ua)) =
                (b.findings, b.new_units, a.findings, a.new_units)
            {
                let _ = write!(out, " {unit}s: {fb} in {ub} → {fa} in {ua} new units");
            }
            if let (Some(sb), Some(sa)) = (b.sessions, a.sessions) {
                if post_only {
                    let _ = write!(out, " {unit}s from {sa} sessions");
                } else {
                    let _ = write!(out, " {unit}s from {sb} → {sa} sessions");
                }
            }
            if self.excluded > 0 {
                let _ = write!(out, "; {} in unmatched strata left out", self.excluded);
            }
            if let Some(i) = &self.introduced {
                let _ = write!(out, "; {}", self.introduced_text(i));
            }
            out.push(')');
            if let (Some(lo), Some(up)) = (self.p_lower, self.p_upper) {
                let _ = write!(out, ", p↓ {} p↑ {}", p_value(lo), p_value(up));
            }
            out.push_str(": ");
        } else if let Some(i) = &self.introduced {
            // No interval counts, as after a checker update: the introduced
            // findings still need review.
            let _ = write!(out, "{}: ", self.introduced_text(i));
        }
        out.push_str(self.verdict.as_str());
        if let Some(r) = &self.reason {
            let _ = write!(out, " ({r})");
        }
        if let Some(m) = self.sessions_needed
            && matches!(self.verdict, Verdict::Collecting | Verdict::Inconclusive)
        {
            let unit = self.unit.map_or("session", Unit::as_str);
            let _ = write!(
                out,
                "; about {m} more clean {unit}(s) in the baseline's mix would show a decrease"
            );
        }
        out
    }

    /// The introduced findings, one indented line each, for manual review.
    pub fn introduced_lines(&self) -> Vec<String> {
        let Some(i) = &self.introduced else {
            return Vec::new();
        };
        i.findings
            .iter()
            .map(|f| {
                let mut at = f.subjects.join(", ");
                if f.more > 0 {
                    let _ = write!(at, ", {} more", f.more);
                }
                format!("  +{} {} [{at}]", f.added, f.message)
            })
            .collect()
    }
}

fn num(v: Option<f64>) -> String {
    match v {
        None => "-".into(),
        Some(v) if v.abs() >= 1000.0 || v.fract() == 0.0 => format!("{v:.0}"),
        Some(v) => format!("{v:.2}"),
    }
}

/// A p-value at a precision the tests support.
pub fn p_value(p: f64) -> String {
    if p < 0.001 {
        "<0.001".into()
    } else if p < 0.01 {
        format!("{p:.3}")
    } else {
        format!("{p:.2}")
    }
}

/// `p=0.004`, or `p<0.001`.
pub fn p_label(p: f64) -> String {
    let v = p_value(p);
    if v.starts_with('<') {
        format!("p{v}")
    } else {
        format!("p={v}")
    }
}

/// Everything a lesson is measured against.
pub struct Inputs<'a> {
    /// Stored check runs, oldest first.
    pub runs: &'a [Run],
    /// Configured check names.
    pub configured: &'a [&'a str],
    /// Agent-session findings (`rf.finding/1` from agentprof).
    pub findings: &'a [Finding],
    /// Whether the configured agent-session findings file existed and was read.
    pub agent_findings_read: bool,
    /// Agent sessions, or why they could not be read.
    pub sessions: Result<&'a [Session], &'a str>,
    pub settings: &'a EvaluateConfig,
    /// The distinct committer times, ascending, of the commits a replay can
    /// check, as it dates their runs; `None` when git history cannot be read.
    /// Called only when a lesson needs them.
    pub commit_times: &'a dyn Fn() -> Option<&'a [jiff::Timestamp]>,
}

/// The adoption boundary (calendar date or RFC 3339 instant) and the start of
/// the before-window.
#[derive(Debug, Clone, Copy)]
enum Window {
    Date {
        adopted: jiff::civil::Date,
        /// `None` when `baseline_days` is 0: the window has no start.
        start: Option<jiff::civil::Date>,
    },
    Timestamp {
        adopted: jiff::Timestamp,
        /// `None` when `baseline_days` is 0: the window has no start.
        start: Option<jiff::Timestamp>,
    },
}

impl Window {
    fn new(adopted: AdoptedAt, baseline_days: u32) -> Self {
        match adopted {
            AdoptedAt::Date(adopted) => {
                let start = (baseline_days > 0)
                    .then(|| {
                        adopted
                            .checked_sub(jiff::Span::new().days(i64::from(baseline_days)))
                            .ok()
                    })
                    .flatten();
                Self::Date { adopted, start }
            }
            AdoptedAt::Timestamp(adopted) => {
                let start = (baseline_days > 0)
                    .then(|| {
                        adopted
                            .checked_sub(jiff::SignedDuration::from_hours(
                                i64::from(baseline_days) * 24,
                            ))
                            .ok()
                    })
                    .flatten();
                Self::Timestamp { adopted, start }
            }
        }
    }

    /// Where an observation stamped `at` falls: `Some(false)` before adoption
    /// and inside the before-window, `Some(true)` on or after adoption.
    fn side_at(
        self,
        at: &str,
        date_of: &impl Fn(&str) -> Option<jiff::civil::Date>,
    ) -> Option<bool> {
        match self {
            Self::Date { adopted, start } => {
                let d = date_of(at)?;
                if d >= adopted {
                    Some(true)
                } else if start.is_none_or(|w| d >= w) {
                    Some(false)
                } else {
                    None
                }
            }
            Self::Timestamp { adopted, start } => {
                let t = at.parse::<jiff::Timestamp>().ok()?;
                self.side_timestamp(t, adopted, start)
            }
        }
    }

    fn side_timestamp(
        self,
        t: jiff::Timestamp,
        adopted: jiff::Timestamp,
        start: Option<jiff::Timestamp>,
    ) -> Option<bool> {
        if t >= adopted {
            Some(true)
        } else if start.is_none_or(|w| t >= w) {
            Some(false)
        } else {
            None
        }
    }

    /// Where a commit at `t` falls relative to this window.
    fn side_commit(
        self,
        t: jiff::Timestamp,
        date_of: &impl Fn(&str) -> Option<jiff::civil::Date>,
    ) -> Option<bool> {
        match self {
            Self::Date { .. } => self.side_at(&t.to_string(), date_of),
            Self::Timestamp { adopted, start } => self.side_timestamp(t, adopted, start),
        }
    }

    /// Whether a commit at `t` predates adoption (regardless of `baseline_days`).
    fn predates_commit(
        self,
        t: jiff::Timestamp,
        date_of: &impl Fn(&str) -> Option<jiff::civil::Date>,
    ) -> bool {
        match self {
            Self::Date { adopted, .. } => date_of(&t.to_string()).is_some_and(|d| d < adopted),
            Self::Timestamp { adopted, .. } => t < adopted,
        }
    }
}

/// Measures one lesson. Observational: other changes in the same period can
/// explain a difference.
pub fn evaluate(
    lesson: &Lesson,
    inputs: &Inputs,
    date_of: impl Fn(&str) -> Option<jiff::civil::Date>,
) -> Evaluation {
    let e = Evaluation::new(lesson, inputs.settings);
    let Some(metric) = lesson.meta.metric.as_ref() else {
        return e.unmeasurable("no metric");
    };
    let Some(adopted_raw) = lesson.meta.adopted.as_deref() else {
        return e.unmeasurable("no adoption date");
    };
    let Some(adopted) = AdoptedAt::parse(adopted_raw) else {
        return e.unmeasurable("no adoption date");
    };
    let window = Window::new(adopted, inputs.settings.baseline_days);
    let place = |at: &str| window.side_at(at, &date_of);

    if let Some(path) = metric.rule.strip_prefix(SESSION_FIELD) {
        return sessions(
            e,
            metric,
            Some(path),
            lesson.meta.bound.as_ref(),
            inputs,
            place,
        );
    }
    let mut rule_reported_by_check = false;
    let mut required: BTreeSet<&str> = BTreeSet::new();
    for item in inputs.runs.iter().flat_map(|r| r.items.iter()) {
        if item.finding.tool == metric.tool
            && !item.finding.rule.starts_with(SESSION_FIELD)
            && inputs.configured.contains(&item.check.as_str())
        {
            required.insert(item.check.as_str());
            if item.finding.rule == metric.rule {
                rule_reported_by_check = true;
            }
        }
    }
    let has_session_source = inputs.findings.iter().any(|f| f.tool == metric.tool)
        || (lesson.meta.bound.is_some()
            && metric.tool == "agentprof"
            && inputs.agent_findings_read);
    let fallback_to_check_runs = !required.is_empty()
        && !has_session_source
        && !(lesson.meta.bound.is_some() && metric.tool == "agentprof");
    if rule_reported_by_check || fallback_to_check_runs {
        if lesson.meta.bound.is_some() {
            return e.unmeasurable(
                "post-adoption bounds apply only to agent-session metrics, not check-run metrics",
            );
        }
        let reviewed = lesson.meta.reviewed.as_deref();
        return check_runs(
            e,
            metric,
            &required,
            inputs,
            reviewed,
            window,
            adopted_raw,
            &date_of,
        );
    }
    if has_session_source {
        return sessions(e, metric, None, lesson.meta.bound.as_ref(), inputs, place);
    }
    e.unmeasurable(format!(
        "no configured check or agent session has reported a `{}` finding",
        metric.tool
    ))
}

/// Check-run findings introduced since adoption, and a verdict from the
/// intervals between clean, measured runs.
///
/// A run counts when every configured check that has reported a non-`session.*`
/// finding for the metric's tool ran to completion in it, so a failed or
/// partial (`--only`) run is not mistaken for a clean one.
///
/// Findings are keyed by message and data (the rule is the metric's), not by
/// fingerprint, whose file path makes moved text look new; a checker's data
/// usually holds the sentence, which tells two violations with one message
/// apart. A finding is introduced when the latest complete run has more
/// findings with its key than the first complete run on or after adoption,
/// which holds the violations written before that run. A review (`lab lesson
/// review`) moves that run to the reviewed one, so findings that cannot be
/// fixed, such as those in append-only files, stop counting once reviewed.
/// The baseline plays no part, so a finding stays introduced after
/// `lab baseline set` accepts it.
///
/// The verdict compares findings introduced per new unit of checked text
/// (see `intervals`). Without measured intervals the runs are only
/// described: the means per run before and after adoption are kept as
/// context, since they move with checker scope and backlog work, and the
/// verdict stays `collecting` with `Method::Descriptive`.
#[allow(clippy::too_many_arguments)]
fn check_runs(
    mut e: Evaluation,
    metric: &Metric,
    required: &BTreeSet<&str>,
    inputs: &Inputs,
    reviewed: Option<&str>,
    window: Window,
    adopted_label: &str,
    date_of: impl Fn(&str) -> Option<jiff::civil::Date>,
) -> Evaluation {
    let place = |at: &str| window.side_at(at, &date_of);
    e.unit = Some(Unit::Run);
    e.method = Some(Method::Descriptive);
    let (mut before, mut after) = (Vec::new(), Vec::new());
    // The first and the latest complete run since adoption, and the reviewed
    // one, found by its file name.
    let mut first: Option<&Run> = None;
    let mut reviewed_run: Option<&Run> = None;
    let mut last: Option<&Run> = None;
    let mut observed = false;
    // Complete live runs, in stored order, for `introduced`'s version check.
    let mut history: Vec<&Run> = Vec::new();
    // Clean runs in which every required check measured the lesson's unit,
    // with what they measured: the last one on each commit.
    let choice = UnitChoice::of(metric);
    let mut by_commit: BTreeMap<&str, (usize, Measured)> = BTreeMap::new();
    for (index, run) in inputs.runs.iter().enumerate() {
        let complete = required
            .iter()
            .all(|name| run.header.checks.iter().any(|c| c.name == *name && c.ran()));
        if !complete {
            continue;
        }
        let count = metric_items(run, metric, required).len();
        observed |= count > 0;
        // A replayed run (`lab check --at`) checks past text again with
        // today's checkers: an interval end, but not a run of the history
        // that `introduced` and the means describe.
        let live = !run.header.replayed;
        if live {
            history.push(run);
        }
        match place(&run.header.at).filter(|_| live) {
            Some(true) => {
                after.push(count as f64);
                first.get_or_insert(run);
                if reviewed.is_some_and(|r| run.name() == r) {
                    reviewed_run = Some(run);
                }
                last = Some(run);
            }
            Some(false) => before.push(count as f64),
            None => {}
        }
        if let (Some(commit), Some(false)) = (run.header.commit.as_deref(), run.header.dirty) {
            let m = measured(run, &metric.tool, choice, required);
            if m.len() == required.len() {
                by_commit.insert(commit, (index, m));
            }
        }
    }
    e.before = describe(&before);
    e.after = describe(&after);
    if !observed {
        return e.unmeasurable(format!(
            "no complete check run has reported `{}:{}`",
            metric.tool, metric.rule
        ));
    }
    e.verdict = Verdict::Collecting;
    // A missing reviewed run (deleted, or not a complete run since adoption)
    // falls back to the adoption baseline, which shows more, not less.
    let mut note = String::new();
    if let (Some(first), Some(last)) = (first, last) {
        if let (Some(r), None) = (reviewed, reviewed_run) {
            note = format!(
                "; the reviewed run `{r}` is not a stored complete run since adoption, \
                 so findings count from the first one"
            );
        }
        let first = reviewed_run.unwrap_or(first);
        let mut found = introduced(
            &metric_items(first, metric, required),
            &metric_items(last, metric, required),
        );
        found.since = first.header.at.clone();
        found.since_date = date_of(&first.header.at).map(|d| d.to_string());
        found.latest = last.header.at.clone();
        found.latest_run = last.name();
        found.reviewed = reviewed_run.map(Run::name);
        found.version_changed = version_changed(&history, first, last, required);
        e.introduced = Some(found);
    }

    let mut ends: Vec<(usize, Measured)> = by_commit.into_values().collect();
    ends.sort_by(|(a, _), (b, _)| {
        let at = |i: usize| inputs.runs[i].header.at.as_str();
        at(*a).cmp(at(*b)).then(a.cmp(b))
    });
    // The interval end stored last, whose versions are the current
    // checkers': a replay is stored after the live runs it predates.
    let newest = ends
        .iter()
        .enumerate()
        .max_by_key(|(_, (i, _))| *i)
        .map(|(at, _)| at);
    let stored: Vec<usize> = ends.iter().map(|(i, _)| *i).collect();
    let points: Vec<(&Run, Measured)> = ends
        .into_iter()
        .map(|(i, m)| (&inputs.runs[i], m))
        .collect();
    let min = inputs.settings.min_sessions;
    // An interval across a change of a check's unit is left out, since its
    // counts do not compare, and so is one across a change of a required
    // checker's version; both are counted.
    struct Interval {
        side: bool,
        /// The required checks' units, joined by `+`.
        unit: String,
        found: u64,
        new_units: u64,
        /// The stored indexes of its runs, earlier end first.
        runs: [usize; 2],
    }
    let mut intervals: Vec<Interval> = Vec::new();
    let mut version_changes = 0;
    let mut unit_changes = 0;
    let versions = known_versions(points.iter().map(|(run, _)| *run), required);
    for (i, pair) in points.windows(2).enumerate() {
        let ((r0, m0), (r1, m1)) = (&pair[0], &pair[1]);
        let Some(side) = place(&r1.header.at) else {
            continue;
        };
        let same_unit = m1.iter().all(|(check, u)| m0[check].unit == u.unit);
        if !same_unit {
            unit_changes += 1;
            continue;
        }
        let new_units = new_units(m0, m1);
        if new_units == 0 {
            continue;
        }
        if conflicts(&versions[i + 1], &versions[i]) {
            version_changes += 1;
            continue;
        }
        let unit: BTreeSet<&str> = m1.values().map(|u| u.unit).collect();
        let found = introduced_count(
            &metric_items(r0, metric, required),
            &metric_items(r1, metric, required),
        );
        let unit = unit.into_iter().collect::<Vec<_>>().join("+");
        intervals.push(Interval {
            side,
            unit,
            found,
            new_units,
            runs: [stored[i], stored[i + 1]],
        });
    }
    if version_changes > 0 {
        let _ = write!(
            note,
            "; {version_changes} interval(s) across a checker version change left out"
        );
    }
    if unit_changes > 0 {
        let _ = write!(
            note,
            "; {unit_changes} interval(s) across a change of unit left out"
        );
    }
    // Only the latest unit counts: a checker that renamed or changed its
    // unit gets a baseline again from runs in the new unit. Only the current
    // checker versions count too, those of the interval end stored last: an
    // update can change what a unit counts under the same name. Both ends of
    // an interval must match. A run without a recorded version, as one stored
    // before lab 0.9.0, takes the first one a run stored after it records,
    // since its checker was no newer; a check no later run records matches
    // any version.
    let filled = stored_versions(inputs.runs, required);
    let current = newest.map(|at| &filled[stored[at]]);
    let Some((unit, current)) = intervals
        .last()
        .zip(current)
        .map(|(i, c)| (i.unit.clone(), c))
    else {
        let why = if e.introduced.is_some() {
            "descriptive: no measured interval yet"
        } else {
            "no complete check run since adoption"
        };
        e.reason = Some(format!(
            "{why}; a verdict needs {min} or more intervals with new units on each side, \
             between clean runs (no uncommitted changes) on consecutive commits whose checks \
             print `rf.measure/1` (`--measure`){note}"
        ));
        return e;
    };
    let mut sides = [IntervalSide::default(); 2];
    let mut other_unit = 0;
    // Per side: before, after.
    let mut other_version = [0; 2];
    for i in &intervals {
        if i.unit != unit {
            other_unit += 1;
            continue;
        }
        if i.runs.iter().any(|&r| conflicts(&filled[r], current)) {
            other_version[usize::from(i.side)] += 1;
            continue;
        }
        let s = &mut sides[usize::from(i.side)];
        s.n += 1;
        s.findings += i.found;
        s.new_units += i.new_units;
    }
    if other_unit > 0 {
        let _ = write!(
            note,
            "; {other_unit} interval(s) measured in another unit than `{unit}` left out"
        );
    }
    if let [before, after] = other_version
        && before + after > 0
    {
        let named: Vec<String> = current.iter().map(|(c, v)| format!("{c} {v}")).collect();
        let _ = write!(
            note,
            "; {} interval(s) ({before} before adoption, {after} after) measured with another \
             checker version than the current one ({}) left out, which a replay of their \
             commits measures again",
            before + after,
            named.join(", ")
        );
    }
    let [b, a] = sides;
    e.unit = Some(Unit::Interval);
    e.method = Some(Method::ConditionalBinomial);
    e.measure = Some(unit);
    e.before = b.side();
    e.after = a.side();
    if b.n < min {
        // A before-interval ends at a run in the before-window. A replay
        // dates a run by its commit, so a replay can end one only at a
        // commit in the window, or start one before a stored run there.
        // Without git history, the advice stays.
        let times = (inputs.commit_times)();
        let replayable = times.is_none_or(|times| {
            times
                .iter()
                .any(|&t| window.side_commit(t, &date_of) == Some(false))
                || points
                    .iter()
                    .any(|(run, _)| place(&run.header.at) == Some(false))
        });
        let advice = if replayable {
            " (`lab check --at` can replay commits before adoption)".to_string()
        } else {
            let span = match inputs.settings.baseline_days {
                0 => format!("any time before {adopted_label}"),
                1 => format!("the day before {adopted_label}"),
                days => format!("the {days} days before {adopted_label}"),
            };
            let earlier = if times.is_some_and(|times| {
                times
                    .first()
                    .is_some_and(|&t| window.predates_commit(t, &date_of))
            }) {
                "; earlier commits exist, which a larger `baseline_days` would include"
            } else {
                ""
            };
            format!(
                ", and no commit predates adoption in the before-window ({span}), so no \
                 replay can supply one{earlier}"
            )
        };
        e.reason = Some(format!(
            "no baseline: {} of {min} measured intervals before adoption, {} of {min} after; \
             the rate after adoption has nothing to compare with yet{advice}{note}",
            b.n, a.n
        ));
        return e;
    }
    if a.n < min {
        e.reason = Some(format!(
            "{} of {min} measured intervals after adoption, {} of {min} before{note}",
            a.n, b.n
        ));
        return e;
    }
    let share = a.new_units as f64 / (a.new_units + b.new_units) as f64;
    let (lo, up) = stats::conditional_binomial(a.findings, a.findings + b.findings, share);
    e.p_lower = Some(lo);
    e.p_upper = Some(up);
    let half = inputs.settings.alpha / 2.0;
    e.verdict = if lo < half {
        Verdict::Improved
    } else if up < half {
        Verdict::Worse
    } else {
        Verdict::Inconclusive
    };
    // A verdict has no reason, but a missing reviewed run is still said.
    e.reason = note.strip_prefix("; ").map(Into::into);
    e
}

/// The required checks whose version changed between `since` and `latest`,
/// two of `history` (complete live runs in stored order), with `[old, new]`.
/// As for intervals, each run takes the last known version up to it; a check
/// with none known at `since` takes the first one known after it, since a
/// change can show only from there. A check known on one side only is no
/// change.
fn version_changed(
    history: &[&Run],
    since: &Run,
    latest: &Run,
    required: &BTreeSet<&str>,
) -> BTreeMap<String, [String; 2]> {
    let at = |run: &Run| history.iter().position(|r| std::ptr::eq(*r, run));
    let (Some(i), Some(j)) = (at(since), at(latest)) else {
        return BTreeMap::new();
    };
    let known = known_versions(history[..=j].iter().copied(), required);
    let mut old = known[i].clone();
    for later in &known[i..=j] {
        for (check, v) in later {
            old.entry(check).or_insert(v);
        }
    }
    old.into_iter()
        .filter_map(|(check, old)| {
            let new = known[j][check];
            (old != new).then(|| (check.to_string(), [old.to_string(), new.to_string()]))
        })
        .collect()
}

/// For each stored run, in stored order, each required check's version: the
/// one the run records, or else the first one a run stored after it records.
/// A replay is stored after the live runs it predates, so stored order, not
/// time, says which checker was no newer.
fn stored_versions<'r>(
    runs: &'r [Run],
    required: &BTreeSet<&str>,
) -> Vec<BTreeMap<&'r str, &'r str>> {
    let mut next: BTreeMap<&'r str, &'r str> = BTreeMap::new();
    let mut out: Vec<_> = runs
        .iter()
        .rev()
        .map(|run| {
            for c in &run.header.checks {
                if let Some(v) = c.version.as_deref()
                    && required.contains(c.name.as_str())
                {
                    next.insert(c.name.as_str(), v);
                }
            }
            next.clone()
        })
        .collect();
    out.reverse();
    out
}

/// At each interval end, the last known version of each required check up
/// to it. An interval crosses a version change when a check has a known
/// version at both ends and they differ, so an unknown version, as in runs
/// stored before lab 0.9.0, neither forms a change nor hides one between the
/// known versions around it.
fn known_versions<'r>(
    runs: impl IntoIterator<Item = &'r Run>,
    required: &BTreeSet<&str>,
) -> Vec<BTreeMap<&'r str, &'r str>> {
    let mut known: BTreeMap<&'r str, &'r str> = BTreeMap::new();
    runs.into_iter()
        .map(|run| {
            for c in run
                .header
                .checks
                .iter()
                .filter(|c| required.contains(c.name.as_str()))
            {
                if let Some(v) = &c.version {
                    known.insert(c.name.as_str(), v.as_str());
                }
            }
            known.clone()
        })
        .collect()
}

/// Whether two sets of known versions differ for a check both know.
fn conflicts(a: &BTreeMap<&str, &str>, b: &BTreeMap<&str, &str>) -> bool {
    a.iter()
        .any(|(check, v)| b.get(check).is_some_and(|w| w != v))
}

/// The units a check-run lesson counts, by the metric's tool and rule, joined
/// by `+`. A rule listed here counts only its units, summed: a check that
/// does not print each of them, such as claimcheck before 0.2.0, measures
/// nothing for the rule. Their keys join, so a sentence in both units of one
/// run, as claimcheck keys one text cited in one place and uncited in
/// another, counts once, as a repeated sentence does within one unit.
/// `uncited-claim` fires only on prose sentences that do not cite, outside
/// blockquotes, which is what claimcheck 0.4.0 and later count as
/// `uncited-sentence`. `evidence-label` fires on prose paragraphs that cite
/// or claim, so it counts both units; `citing-sentence` also counts cited
/// table rows, where the rule never fires, and no unit counts uncited
/// blockquote sentences, where it does.
const RULE_UNITS: &[(&str, &str, &str)] = &[
    ("claimcheck", "uncited-claim", "uncited-sentence"),
    (
        "claimcheck",
        "evidence-label",
        "citing-sentence+uncited-sentence",
    ),
];

/// The unit a tool's other rules count when its check prints several units.
const TOOL_UNITS: &[(&str, &str)] = &[("claimcheck", "citing-sentence")];

/// Which `rf.measure/1` unit a lesson's metric counts.
#[derive(Debug, Clone, Copy)]
struct UnitChoice {
    /// The rule's own units (`RULE_UNITS`), the only ones it counts.
    rule: Option<&'static str>,
    /// The tool's unit (`TOOL_UNITS`) among several a check printed.
    tool: Option<&'static str>,
}

impl UnitChoice {
    fn of(metric: &Metric) -> Self {
        Self {
            rule: RULE_UNITS
                .iter()
                .find(|(tool, rule, _)| *tool == metric.tool && *rule == metric.rule)
                .map(|&(_, _, unit)| unit),
            tool: TOOL_UNITS
                .iter()
                .find(|(tool, _)| *tool == metric.tool)
                .map(|&(_, unit)| unit),
        }
    }
}

/// The units one check measured for a tool in one run, in the units the
/// lesson counts, merged over the `rf.measure/1` records in them.
#[derive(Debug)]
struct Units<'r> {
    /// The unit, or several summed, joined by `+`.
    unit: &'r str,
    count: u64,
    /// `None` when a record has no keys.
    keys: Option<BTreeSet<&'r str>>,
}

/// Per required check, its units.
type Measured<'r> = BTreeMap<&'r str, Units<'r>>;

/// What each required check measured for `tool` in `run`, in the units
/// `choice` gives: the rule's own units, summed; otherwise the one unit the
/// check printed, or among several the tool's unit. A check that did not
/// print each of those units, or printed several and the tool has none, is
/// missing, so the run ends no interval. Record order plays no part.
fn measured<'r>(
    run: &'r Run,
    tool: &str,
    choice: UnitChoice,
    required: &BTreeSet<&str>,
) -> Measured<'r> {
    let mut by_check: BTreeMap<&str, Vec<&Measure>> = BTreeMap::new();
    for m in run
        .measures
        .iter()
        .filter(|m| m.measure.tool == tool && required.contains(m.check.as_str()))
    {
        by_check
            .entry(m.check.as_str())
            .or_default()
            .push(&m.measure);
    }
    let mut out: Measured = BTreeMap::new();
    for (check, records) in by_check {
        let units: BTreeSet<&str> = records.iter().map(|m| m.unit.as_str()).collect();
        let (unit, summed) = match (choice.rule, choice.tool) {
            (Some(unit), _) => (unit, true),
            (None, _) if units.len() == 1 => (records[0].unit.as_str(), false),
            (None, Some(unit)) => (unit, false),
            (None, None) => continue,
        };
        // Only a rule's name is split: a checker's own unit may hold a `+`.
        let wanted = |u: &str| {
            if summed {
                unit.split('+').any(|w| w == u)
            } else {
                u == unit
            }
        };
        let present = if summed {
            unit.split('+').all(|w| units.contains(w))
        } else {
            units.contains(unit)
        };
        if !present {
            continue;
        }
        let mut u = Units {
            unit,
            count: 0,
            keys: Some(BTreeSet::new()),
        };
        for m in records.into_iter().filter(|m| wanted(&m.unit)) {
            u.count += m.count;
            match (&mut u.keys, &m.keys) {
                (Some(keys), Some(more)) => keys.extend(more.iter().map(String::as_str)),
                (keys, None) => *keys = None,
                (None, Some(_)) => {}
            }
        }
        out.insert(check, u);
    }
    out
}

/// New units from `earlier` to `later`: per check, the keys `later` has and
/// `earlier` lacks, or without keys on both sides the count's increase.
fn new_units(earlier: &Measured, later: &Measured) -> u64 {
    later
        .iter()
        .map(|(check, l)| {
            let e = &earlier[check];
            match (&e.keys, &l.keys) {
                (Some(ek), Some(lk)) => lk.difference(ek).count() as u64,
                _ => l.count.saturating_sub(e.count),
            }
        })
        .sum()
}

/// Intervals on one side of adoption.
#[derive(Debug, Clone, Copy, Default)]
struct IntervalSide {
    n: usize,
    findings: u64,
    new_units: u64,
}

impl IntervalSide {
    fn side(self) -> Side {
        Side {
            n: self.n,
            rate: (self.new_units > 0).then_some(self.findings as f64 / self.new_units as f64),
            findings: Some(self.findings),
            new_units: Some(self.new_units),
            ..Side::default()
        }
    }
}

/// A run's findings of the metric's rule from the required checks.
fn metric_items<'r>(run: &'r Run, metric: &Metric, required: &BTreeSet<&str>) -> Vec<&'r Item> {
    run.items
        .iter()
        .filter(|i| {
            required.contains(i.check.as_str())
                && i.finding.tool == metric.tool
                && i.finding.rule == metric.rule
        })
        .collect()
}

/// Subjects kept per introduced key.
const INTRODUCED_SUBJECTS: usize = 10;

/// What introduced findings are counted by: message and data.
fn finding_key(i: &Item) -> (String, String) {
    (
        i.finding.message.clone(),
        i.finding
            .data
            .as_ref()
            .map(|d| d.to_string())
            .unwrap_or_default(),
    )
}

/// `introduced(first, last).count`, without the subjects.
fn introduced_count(first: &[&Item], last: &[&Item]) -> u64 {
    let mut net: BTreeMap<(String, String), i64> = BTreeMap::new();
    for i in first {
        *net.entry(finding_key(i)).or_default() -= 1;
    }
    for i in last {
        *net.entry(finding_key(i)).or_default() += 1;
    }
    net.values().map(|&n| n.max(0) as u64).sum()
}

/// The findings of `last` beyond their key's count in `first`, keyed by
/// message and data.
fn introduced(first: &[&Item], last: &[&Item]) -> Introduced {
    let key = finding_key;
    let mut base: BTreeMap<(String, String), usize> = BTreeMap::new();
    for i in first {
        *base.entry(key(i)).or_default() += 1;
    }
    let old: BTreeSet<&str> = first.iter().map(|i| i.fingerprint.as_str()).collect();
    let mut now: BTreeMap<(String, String), Vec<&Item>> = BTreeMap::new();
    for i in last {
        now.entry(key(i)).or_default().push(i);
    }
    let mut findings: Vec<IntroducedFinding> = now
        .into_iter()
        .filter_map(|(k, items)| {
            let added = items
                .len()
                .saturating_sub(base.get(&k).copied().unwrap_or(0));
            if added == 0 {
                return None;
            }
            // Where the new ones are: subjects with a fingerprint the first
            // run lacks (a moved copy also has one), else every subject.
            let new: Vec<&Item> = items
                .iter()
                .copied()
                .filter(|i| !old.contains(i.fingerprint.as_str()))
                .collect();
            let shown = if new.is_empty() { &items } else { &new };
            Some(IntroducedFinding {
                message: k.0,
                added,
                subjects: shown
                    .iter()
                    .take(INTRODUCED_SUBJECTS)
                    .map(|i| i.finding.subject.clone())
                    .collect(),
                more: shown.len().saturating_sub(INTRODUCED_SUBJECTS),
            })
        })
        .collect();
    findings.sort_by(|a, b| b.added.cmp(&a.added).then(a.message.cmp(&b.message)));
    Introduced {
        since: String::new(),
        since_date: None,
        latest: String::new(),
        latest_run: String::new(),
        reviewed: None,
        count: findings.iter().map(|f| f.added).sum(),
        findings,
        version_changed: BTreeMap::new(),
    }
}

fn describe(values: &[f64]) -> Side {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let n = sorted.len();
    Side {
        n,
        sessions: None,
        positives: None,
        rate: None,
        findings: None,
        new_units: None,
        mean: (n > 0).then(|| sorted.iter().sum::<f64>() / n as f64),
        median: (n > 0).then(|| {
            if n % 2 == 1 {
                sorted[n / 2]
            } else {
                (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0
            }
        }),
    }
}

fn indicator_side(values: &[f64]) -> Side {
    let positives = values.iter().filter(|&&v| v > 0.0).count() as u64;
    Side {
        n: values.len(),
        sessions: None,
        positives: Some(positives),
        rate: (!values.is_empty()).then_some(positives as f64 / values.len() as f64),
        mean: None,
        median: None,
        findings: None,
        new_units: None,
    }
}

/// A session group within a stratum: the subagents below one root session
/// (`Tree`, the root's id), or a root session on its own (`Own`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Group<'a> {
    Tree(&'a str),
    Own(&'a str),
}

/// One session group: its side of adoption and its sessions' values.
type Members = (bool, Vec<f64>);

/// A stratum's session groups.
type Groups<'a> = BTreeMap<Group<'a>, Members>;

/// Rounds of the cluster permutation test; its smallest p-value is
/// `1 / (ROUNDS + 1)`, far below any `alpha / 2` in use.
const ROUNDS: u32 = 20_000;

/// Fixed so that `lab evaluate` gives the same p-values on the same data.
const SEED: u64 = 0x5EED_1E55_0000_0001;

fn earlier_time(a: &str, b: &str) -> bool {
    match (a.parse::<jiff::Timestamp>(), b.parse::<jiff::Timestamp>()) {
        (Ok(ta), Ok(tb)) => ta < tb,
        _ => a < b,
    }
}

fn format_bound_breach(label: &str, op: &str, observed: f64, limit: f64) -> String {
    let obs_s = num(Some(observed));
    let lim_s = num(Some(limit));
    if obs_s == lim_s || obs_s.parse::<f64>().ok() == lim_s.parse::<f64>().ok() {
        format!("{label} {observed} {op} {limit}")
    } else {
        format!("{label} {obs_s} {op} {lim_s}")
    }
}

fn format_rate_breach(op: &str, observed: f64, limit: f64) -> String {
    let obs_s = format!("{:.1}%", observed * 100.0);
    let lim_s = format!("{:.1}%", limit * 100.0);
    if obs_s == lim_s {
        format!("rate {}% {op} {}%", observed * 100.0, limit * 100.0)
    } else {
        format!("rate {obs_s} {op} {lim_s}")
    }
}

fn check_bound(bound: &Bound, after: &Side) -> Vec<String> {
    let mut breaches = Vec::new();
    if let (Some(v), Some(lo)) = (after.median, bound.min_median)
        && v < lo
    {
        breaches.push(format_bound_breach("median", "<", v, lo));
    }
    if let (Some(v), Some(hi)) = (after.median, bound.max_median)
        && v > hi
    {
        breaches.push(format_bound_breach("median", ">", v, hi));
    }
    if let (Some(v), Some(lo)) = (after.mean, bound.min_mean)
        && v < lo
    {
        breaches.push(format_bound_breach("mean", "<", v, lo));
    }
    if let (Some(v), Some(hi)) = (after.mean, bound.max_mean)
        && v > hi
    {
        breaches.push(format_bound_breach("mean", ">", v, hi));
    }
    if let (Some(v), Some(lo)) = (after.rate, bound.min_rate)
        && v < lo
    {
        breaches.push(format_rate_breach("<", v, lo));
    }
    if let (Some(v), Some(hi)) = (after.rate, bound.max_rate)
        && v > hi
    {
        breaches.push(format_rate_breach(">", v, hi));
    }
    breaches
}

/// Per-session evaluation in session groups: a finding rule as a 0/1
/// indicator per session (`field` is `None`), or a numeric field of the
/// session record.
///
/// The subagents below one root session share its task, so they form one
/// group, on the side of adoption where the root started; any other session
/// is a group of its own. Groups are the units counted against
/// `min_sessions`. When `bound` is set, post-adoption groups are checked
/// against the declared SLA bounds without requiring a pre-adoption baseline.
/// Otherwise, when every comparable group is a single session the exact tests
/// apply; with multi-session groups, the cluster permutation test moves whole
/// groups.
fn sessions(
    mut e: Evaluation,
    metric: &Metric,
    field: Option<&str>,
    bound: Option<&Bound>,
    inputs: &Inputs,
    place: impl Fn(&str) -> Option<bool>,
) -> Evaluation {
    e.unit = Some(Unit::SessionGroup);
    if let Some(bound) = bound
        && let Err(why) = bound.validate_for_kind(field.is_some())
    {
        return e.unmeasurable(why);
    }
    let sessions = match inputs.sessions {
        Ok(s) => s,
        Err(why) => return e.unmeasurable(format!("sessions file unreadable: {why}")),
    };
    let flagged: BTreeSet<&str> = inputs
        .findings
        .iter()
        .filter(|f| f.tool == metric.tool && f.rule == metric.rule)
        .map(|f| f.subject.as_str())
        .collect();
    let by_id = retro::by_id(sessions);
    let root = |s| retro::root_of(&by_id, s);
    // A tree's start: its root's, or its earliest member's when the file
    // does not have the root.
    let mut tree_start: BTreeMap<(&str, &str), &str> = BTreeMap::new();
    for s in sessions {
        if let (Some(r), Some(start)) = (root(s), s.start.as_deref()) {
            let key = (s.source.as_str(), r);
            let known = by_id.get(&key).and_then(|r| r.start.as_deref());
            let entry = tree_start.entry(key).or_insert(known.unwrap_or(start));
            if known.is_none() && earlier_time(start, entry) {
                *entry = start;
            }
        }
    }
    // (source, role) → group → (side, its sessions' values)
    let mut strata: BTreeMap<(&str, &str), Groups> = BTreeMap::new();
    let mut dated = 0;
    let mut dated_after = 0;
    for s in sessions {
        let (group, start) = match root(s) {
            Some(r) => (
                Group::Tree(r),
                tree_start.get(&(s.source.as_str(), r)).copied(),
            ),
            None => (Group::Own(s.id.as_str()), s.start.as_deref()),
        };
        let Some(after) = start.and_then(&place) else {
            continue;
        };
        dated += 1;
        if after {
            dated_after += 1;
        }
        let value = match field {
            None => f64::from(u8::from(flagged.contains(s.subject().as_str()))),
            Some(path) => match s.field(path) {
                Some(v) => v,
                None => continue,
            },
        };
        strata
            .entry((s.source.as_str(), s.role()))
            .or_default()
            .entry(group)
            .or_insert((after, Vec::new()))
            .1
            .push(value);
    }
    let count = |groups: &Groups, after: bool| groups.values().filter(|(a, _)| *a == after).count();
    let groups_in = |after: bool| -> usize { strata.values().map(|g| count(g, after)).sum() };
    let (groups_before, groups_after) = (groups_in(false), groups_in(true));
    let min = inputs.settings.min_sessions;

    if let Some(bound) = bound {
        e.method = Some(Method::PostAdoptionBound);
        e.excluded = 0;
        e.strata = strata
            .iter()
            .map(|((source, role), g)| Stratum {
                source: (*source).into(),
                role: (*role).into(),
                before: count(g, false),
                after: count(g, true),
            })
            .collect();
        let all_values = |after: bool| -> Vec<f64> {
            strata
                .values()
                .flat_map(|g| g.values())
                .filter(|(a, _)| *a == after)
                .flat_map(|(_, v)| v.iter().copied())
                .collect()
        };
        let (before_vals, after_vals) = (all_values(false), all_values(true));
        let side = |v: &[f64], n: usize| -> Side {
            let s = match field {
                None => indicator_side(v),
                Some(_) => describe(v),
            };
            Side {
                n,
                sessions: Some(v.len()),
                ..s
            }
        };
        e.before = side(&before_vals, groups_before);
        e.after = side(&after_vals, groups_after);
        if let Some(path) = field
            && groups_after == 0
            && dated_after > 0
        {
            return e.unmeasurable(format!(
                "metric never observed in post-adoption sessions: no session has a numeric `{path}`"
            ));
        }
        if groups_after < min {
            e.verdict = Verdict::Collecting;
            e.reason = Some(format!(
                "{groups_after} of {min} session groups after adoption (bound: {})",
                bound.describe()
            ));
            return e;
        }
        let breaches = check_bound(bound, &e.after);
        if !breaches.is_empty() {
            e.verdict = Verdict::Worse;
            e.reason = Some(format!(
                "post-adoption bound breached: {}",
                breaches.join(", ")
            ));
        } else {
            e.verdict = Verdict::Inconclusive;
            e.reason = Some(format!("within post-adoption bound ({})", bound.describe()));
        }
        return e;
    }

    let contributing: Vec<(&(&str, &str), &Groups)> = strata
        .iter()
        .filter(|(_, g)| count(g, false) > 0 && count(g, true) > 0)
        .collect();
    // Only strata with groups on both sides are compared; when none has,
    // the lesson is still collecting.
    e.excluded =
        groups_before + groups_after - contributing.iter().map(|(_, g)| g.len()).sum::<usize>();
    e.strata = contributing
        .iter()
        .map(|((source, role), g)| Stratum {
            source: (*source).into(),
            role: (*role).into(),
            before: count(g, false),
            after: count(g, true),
        })
        .collect();
    // Every session's value on one side of the contributing strata.
    let values = |after: bool| -> Vec<f64> {
        contributing
            .iter()
            .flat_map(|(_, g)| g.values())
            .filter(|(a, _)| *a == after)
            .flat_map(|(_, v)| v.iter().copied())
            .collect()
    };
    let (before, after) = (values(false), values(true));
    let side = |v: &[f64], after: bool| -> Side {
        let s = match field {
            None => indicator_side(v),
            Some(_) => describe(v),
        };
        Side {
            n: contributing.iter().map(|(_, g)| count(g, after)).sum(),
            sessions: Some(v.len()),
            ..s
        }
    };
    e.before = side(&before, false);
    e.after = side(&after, true);
    let clustered = contributing
        .iter()
        .any(|(_, g)| g.values().any(|(_, v)| v.len() > 1));
    e.method = Some(match (clustered, field) {
        (true, _) => Method::ClusterPermutation,
        (false, None) => Method::StratifiedHypergeometric,
        (false, Some(_)) => Method::VanElteren,
    });
    let half = inputs.settings.alpha / 2.0;
    let any_value = strata
        .values()
        .flat_map(|g| g.values())
        .any(|(_, v)| !v.is_empty());

    if let Some(path) = field
        && !any_value
    {
        return e.unmeasurable(if dated == 0 {
            "no comparable baseline sessions".to_string()
        } else {
            format!(
                "metric never observed in comparable sessions: no session has a numeric `{path}`"
            )
        });
    }
    if groups_before == 0 {
        return e.unmeasurable("no comparable baseline sessions");
    }
    if groups_before < min {
        return e.unmeasurable(format!(
            "no comparable baseline: only {groups_before} session group(s) before adoption, fewer than {min}"
        ));
    }
    let positive = |v: &[f64]| v.iter().any(|&x| x > 0.0);
    if field.is_none()
        && !strata
            .values()
            .flat_map(|g| g.values())
            .any(|(_, v)| positive(v))
    {
        return e.unmeasurable("metric never observed in comparable sessions");
    }
    // Unstratified, over every dated group: the finding may so far occur
    // only in strata that have no group after adoption yet. A group without
    // the finding in any session is a clean group.
    let positive_groups = |after: bool| -> u64 {
        strata
            .values()
            .flat_map(|g| g.values())
            .filter(|(a, v)| *a == after && positive(v))
            .count() as u64
    };
    let pooled = stats::Counts {
        before: groups_before as u64,
        before_positive: positive_groups(false),
        after: groups_after as u64,
        after_positive: positive_groups(true),
    };
    // Rule metrics: how many more clean groups would show a decrease, or
    // why none can.
    let needed = |mut e: Evaluation| -> Evaluation {
        if field.is_some() {
            return e;
        }
        e.sessions_needed = stats::sessions_needed(pooled, half, NEEDED_LIMIT);
        if e.sessions_needed == Some(0) {
            // The pooled estimate already shows a decrease that the
            // stratified test does not: it has no count to offer.
            e.sessions_needed = None;
            return e;
        }
        if e.sessions_needed.is_none() {
            let why = if pooled.before_positive == 0 {
                "no finding in the sessions before adoption, so a decrease cannot be shown"
            } else {
                "too rare to show a decrease"
            };
            e = e.unmeasurable(why);
        }
        e
    };
    if e.before.n < min || e.after.n < min {
        e.verdict = Verdict::Collecting;
        e.reason = Some(if contributing.is_empty() {
            "no (source, role) stratum has sessions both before and after adoption yet".into()
        } else {
            format!(
                "{} of {min} session groups after adoption, {} of {min} before, in comparable strata",
                e.after.n, e.before.n
            )
        });
        return needed(e);
    }
    let tied = "the field has the same value in every comparable session";
    let (lo, up) = if clustered {
        // Scores: the indicator, or a field's rank within its stratum
        // scaled by `1/(N+1)` as in the van Elteren test.
        let mut clusters = Vec::new();
        let mut varies = field.is_none();
        for (_, g) in &contributing {
            let all: Vec<f64> = g.values().flat_map(|(_, v)| v.iter().copied()).collect();
            let scores = match field {
                None => all.clone(),
                Some(_) => {
                    varies |= all.iter().any(|&v| v != all[0]);
                    let n = all.len() as f64;
                    stats::midranks(&all)
                        .into_iter()
                        .map(|r| r / (n + 1.0))
                        .collect()
                }
            };
            let mut next = scores.into_iter();
            clusters.push(
                g.values()
                    .map(|(after, v)| stats::Cluster {
                        after: *after,
                        sum: next.by_ref().take(v.len()).sum(),
                        count: v.len(),
                    })
                    .collect::<Vec<_>>(),
            );
        }
        if !varies {
            return e.unmeasurable(tied);
        }
        stats::cluster_permutation(&clusters, ROUNDS, SEED)
    } else {
        let sides = |g: &Groups, after: bool| -> Vec<f64> {
            g.values()
                .filter(|(a, _)| *a == after)
                .flat_map(|(_, v)| v.iter().copied())
                .collect()
        };
        match field {
            None => stats::stratified_hypergeometric(
                &contributing
                    .iter()
                    .map(|(_, g)| {
                        let (b, a) = (sides(g, false), sides(g, true));
                        let positives = |v: &[f64]| v.iter().filter(|&&x| x > 0.0).count() as u64;
                        stats::Counts {
                            before: b.len() as u64,
                            before_positive: positives(&b),
                            after: a.len() as u64,
                            after_positive: positives(&a),
                        }
                    })
                    .collect::<Vec<_>>(),
            ),
            Some(_) => {
                let samples: Vec<stats::Samples> = contributing
                    .iter()
                    .map(|(_, g)| stats::Samples {
                        before: sides(g, false),
                        after: sides(g, true),
                    })
                    .collect();
                match stats::van_elteren(&samples) {
                    Some((_, lo, up)) => (lo, up),
                    None => return e.unmeasurable(tied),
                }
            }
        }
    };
    e.p_lower = Some(lo);
    e.p_upper = Some(up);
    if lo < half {
        e.verdict = Verdict::Improved;
        e
    } else if up < half {
        e.verdict = Verdict::Worse;
        e
    } else {
        e.verdict = Verdict::Inconclusive;
        needed(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::{
        CheckOutcome, ITEM_SCHEMA, Item, MEASURE_ITEM_SCHEMA, Measure, MeasureItem, RUN_SCHEMA,
        RunHeader,
    };
    use crate::finding::{self, Severity};
    use crate::lessons::{Kind, Meta};

    fn lesson(metric: &str, adopted: &str) -> Lesson {
        Lesson {
            path: "l.md".into(),
            meta: Meta {
                id: "l".into(),
                title: "t".into(),
                kind: Kind::Bad,
                status: Status::Adopted,
                scope: "workflow".into(),
                tags: vec![],
                rule: "r".into(),
                metric: Some(metric.parse().unwrap()),
                bound: None,
                created: "2026-01-01".into(),
                updated: adopted.into(),
                adopted: Some(adopted.into()),
                reviewed: None,
                evidence: vec![],
            },
            body: String::new(),
        }
    }

    fn utc_date(s: &str) -> Option<jiff::civil::Date> {
        s.parse::<jiff::Timestamp>()
            .ok()
            .map(|t| t.to_zoned_datetime(jiff::tz::TimeZone::UTC).date())
    }

    fn session(source: &str, role: &str, id: &str, start: &str, extra: &str) -> Session {
        let line = format!(
            r#"{{"schema":"rf.session/1","source":"{source}","id":"{id}","role":"{role}","start":"{start}"{extra}}}"#
        );
        Session::parse(&line).unwrap()
    }

    fn agent_finding(subject: &str) -> Finding {
        let mut f = Finding::lab("file-reread", Severity::Warn, subject, "m".into());
        f.tool = "agentprof".into();
        f
    }

    /// `n` sessions of one stratum on `date`, the first `positive` of them flagged.
    fn batch(
        sessions: &mut Vec<Session>,
        findings: &mut Vec<Finding>,
        (source, role): (&str, &str),
        date: &str,
        n: usize,
        positive: usize,
    ) {
        for i in 0..n {
            let id = format!("{source}-{role}-{date}-{i}");
            sessions.push(session(source, role, &id, &format!("{date}T12:00:00Z"), ""));
            if i < positive {
                findings.push(agent_finding(&format!("{source}:{id}")));
            }
        }
    }

    fn run_eval(
        l: &Lesson,
        sessions: &[Session],
        findings: &[Finding],
        cfg: &EvaluateConfig,
    ) -> Evaluation {
        let inputs = Inputs {
            runs: &[],
            configured: &[],
            findings,
            agent_findings_read: true,
            sessions: Ok(sessions),
            settings: cfg,
            commit_times: &|| None,
        };
        evaluate(l, &inputs, utc_date)
    }

    #[test]
    fn stratified_rule_metric_matches_the_exact_test() {
        let (mut s, mut f) = (Vec::new(), Vec::new());
        batch(&mut s, &mut f, ("claude", "main"), "2026-10-01", 100, 10);
        batch(&mut s, &mut f, ("claude", "main"), "2026-11-05", 20, 0);
        batch(&mut s, &mut f, ("codex", "subagent"), "2026-10-02", 40, 2);
        batch(&mut s, &mut f, ("codex", "subagent"), "2026-11-06", 30, 6);
        // A stratum seen only before adoption is excluded.
        batch(&mut s, &mut f, ("t3", "main"), "2026-10-03", 7, 7);
        let e = run_eval(
            &lesson("agentprof:file-reread", "2026-11-01"),
            &s,
            &f,
            &EvaluateConfig::default(),
        );
        assert_eq!(e.method, Some(Method::StratifiedHypergeometric));
        assert!((e.p_lower.unwrap() - 0.7935927405628815).abs() < 1e-9);
        assert!((e.p_upper.unwrap() - 0.39732582580895653).abs() < 1e-9);
        assert_eq!(e.verdict, Verdict::Inconclusive);
        assert_eq!(e.excluded, 7);
        assert_eq!(e.strata.len(), 2);
        assert_eq!((e.before.n, e.before.positives), (140, Some(12)));
        assert_eq!((e.after.n, e.after.positives), (50, Some(6)));
        assert!(e.sessions_needed.is_some());
        let json = serde_json::to_string(&e).unwrap();
        assert!(
            json.contains(r#""schema":"rf.evaluation/2""#)
                && json.contains(r#""method":"stratified-hypergeometric""#),
            "{json}"
        );
    }

    #[test]
    fn few_sessions_are_collecting_not_improved() {
        // 0 of 12 after vs 10 of 1000 before: the old mean comparison called this an improvement.
        let (mut s, mut f) = (Vec::new(), Vec::new());
        batch(&mut s, &mut f, ("claude", "main"), "2026-10-01", 1000, 10);
        batch(&mut s, &mut f, ("claude", "main"), "2026-11-02", 12, 0);
        let l = lesson("agentprof:file-reread", "2026-11-01");
        let cfg = EvaluateConfig {
            min_sessions: 20,
            ..EvaluateConfig::default()
        };
        let e = run_eval(&l, &s, &f, &cfg);
        assert_eq!(e.verdict, Verdict::Collecting, "{e:?}");
        assert!(
            e.reason
                .as_deref()
                .unwrap()
                .starts_with("12 of 20 session groups after"),
            "{e:?}"
        );
        assert_eq!(e.sessions_needed, Some(433));
        assert!(
            e.line().contains("about 433 more clean session group(s)"),
            "{}",
            e.line()
        );
        // With enough sessions the test still finds no evidence.
        let e = run_eval(&l, &s, &f, &EvaluateConfig::default());
        assert_eq!(e.verdict, Verdict::Inconclusive);
        assert!(e.p_lower.unwrap() > 0.5);
        // Many clean sessions do show it.
        batch(&mut s, &mut f, ("claude", "main"), "2026-11-03", 500, 0);
        let e = run_eval(&l, &s, &f, &EvaluateConfig::default());
        assert_eq!(e.verdict, Verdict::Improved, "{e:?}");
        assert_eq!(e.sessions_needed, None);
    }

    /// `n` subagents of `parent` on `date`, the first `positive` of them flagged.
    fn children(
        sessions: &mut Vec<Session>,
        findings: &mut Vec<Finding>,
        parent: &str,
        date: &str,
        n: usize,
        positive: usize,
    ) {
        for i in 0..n {
            let id = format!("{parent}-{date}-{i}");
            let extra = format!(r#","parent_id":"{parent}""#);
            sessions.push(session(
                "claude",
                "subagent",
                &id,
                &format!("{date}T12:00:00Z"),
                &extra,
            ));
            if i < positive {
                findings.push(agent_finding(&format!("claude:{id}")));
            }
        }
    }

    /// The same sessions with no parent: each one its own group, as before
    /// session groups.
    fn ungrouped(s: &[Session]) -> Vec<Session> {
        s.iter()
            .map(|x| {
                let mut x = x.clone();
                x.parent_id = None;
                x
            })
            .collect()
    }

    #[test]
    fn one_parents_subagents_count_as_one_session_group() {
        // The masters case: every finding after adoption comes from one
        // parent's subagents. 500 clean subagents of other parents form the
        // baseline, and 6 of 12 children of one parent are positive after.
        let (mut s, mut f) = (Vec::new(), Vec::new());
        for i in 0..500 {
            children(&mut s, &mut f, &format!("p{i}"), "2026-10-01", 1, 0);
        }
        children(&mut s, &mut f, "cluster", "2026-11-03", 12, 6);
        let l = lesson("agentprof:file-reread", "2026-11-01");
        let e = run_eval(&l, &s, &f, &EvaluateConfig::default());
        assert_eq!(e.unit, Some(Unit::SessionGroup));
        assert_eq!((e.before.n, e.before.sessions), (500, Some(500)));
        assert_eq!((e.after.n, e.after.sessions), (1, Some(12)));
        assert_eq!((e.after.positives, e.after.rate), (Some(6), Some(0.5)));
        assert_eq!(e.strata[0].after, 1);
        // One group after adoption is too few to call anything; with a clean
        // baseline no decrease can be shown either.
        assert_eq!(e.verdict, Verdict::Unmeasurable, "{e:?}");
        let line = e.line();
        assert!(
            line.contains(
                "0.0% → 50.0% of sessions (n 500 → 1 session groups from 500 → 12 sessions"
            ),
            "{line}"
        );
        let json = serde_json::to_string(&e).unwrap();
        assert!(
            json.contains(r#""schema":"rf.evaluation/2""#)
                && json.contains(r#""unit":"session-group""#)
                && json.contains(r#""sessions":12"#),
            "{json}"
        );
        // Counted per session, as before session groups, the burst is `worse`.
        let e = run_eval(&l, &ungrouped(&s), &f, &EvaluateConfig::default());
        assert_eq!((e.after.n, e.after.positives), (12, Some(6)));
        assert_eq!(e.verdict, Verdict::Worse, "{e:?}");
    }

    #[test]
    fn a_burst_in_one_group_is_tested_by_moving_whole_groups() {
        let (mut s, mut f) = (Vec::new(), Vec::new());
        for i in 0..100 {
            children(
                &mut s,
                &mut f,
                &format!("p{i}"),
                "2026-10-01",
                1,
                usize::from(i == 0),
            );
        }
        for i in 0..9 {
            children(&mut s, &mut f, &format!("q{i}"), "2026-11-02", 1, 0);
        }
        children(&mut s, &mut f, "burst", "2026-11-03", 12, 6);
        let l = lesson("agentprof:file-reread", "2026-11-01");
        let e = run_eval(&l, &s, &f, &EvaluateConfig::default());
        assert_eq!(e.method, Some(Method::ClusterPermutation));
        assert_eq!((e.after.n, e.after.sessions), (10, Some(21)));
        // The burst lands after adoption in about 10 of 110 random splits.
        let up = e.p_upper.unwrap();
        assert!((0.06..0.13).contains(&up), "{e:?}");
        assert_eq!(e.verdict, Verdict::Inconclusive, "{e:?}");
        // The same data give the same p-values.
        assert_eq!(
            run_eval(&l, &s, &f, &EvaluateConfig::default()).p_upper,
            Some(up)
        );
        let e = run_eval(&l, &ungrouped(&s), &f, &EvaluateConfig::default());
        assert_eq!(e.verdict, Verdict::Worse, "{e:?}");
    }

    /// Adds one side's sessions and findings on a date.
    type Fill = fn(&mut Vec<Session>, &mut Vec<Finding>, &str);

    #[test]
    fn a_different_mix_of_group_sizes_alone_is_not_a_change() {
        // 5% of sessions have the finding on both sides; only the group
        // sizes differ (review of research-factory-45).
        let l = lesson("agentprof:file-reread", "2026-11-01");
        let singles: Fill = |s, f, date| {
            for i in 0..300 {
                children(
                    s,
                    f,
                    &format!("s{date}{i}"),
                    date,
                    1,
                    usize::from(i % 20 == 0),
                );
            }
        };
        let bursts: Fill = |s, f, date| {
            for i in 0..20 {
                children(
                    s,
                    f,
                    &format!("b{date}{i}"),
                    date,
                    10,
                    usize::from(i % 2 == 0),
                );
            }
        };
        for (first, second) in [(singles, bursts), (bursts, singles)] {
            let (mut s, mut f) = (Vec::new(), Vec::new());
            first(&mut s, &mut f, "2026-10-01");
            second(&mut s, &mut f, "2026-11-02");
            let e = run_eval(&l, &s, &f, &EvaluateConfig::default());
            assert_eq!(e.method, Some(Method::ClusterPermutation));
            assert_eq!(e.before.rate, e.after.rate, "{e:?}");
            assert_eq!(e.verdict, Verdict::Inconclusive, "{e:?}");
        }

        // A skewed field with the same distribution per session on both
        // sides: nine 1s and one 100 in every ten sessions.
        let value = |i: usize| if i % 10 == 9 { 100.0 } else { 1.0 };
        let mut s = Vec::new();
        for i in 0..100 {
            s.push(session(
                "claude",
                "subagent",
                &format!("b{i}"),
                "2026-10-01T00:00:00Z",
                &format!(r#","total":{{"tokens":{{"output":{}}}}}"#, value(i)),
            ));
        }
        for g in 0..12 {
            for i in 0..10 {
                s.push(session(
                    "claude",
                    "subagent",
                    &format!("a{g}-{i}"),
                    "2026-11-02T00:00:00Z",
                    &format!(
                        r#","total":{{"tokens":{{"output":{}}}}},"parent_id":"g{g}""#,
                        value(i)
                    ),
                ));
            }
        }
        let l = lesson("agentprof:session.total.tokens.output", "2026-11-01");
        let e = run_eval(&l, &s, &[], &EvaluateConfig::default());
        assert_eq!(e.method, Some(Method::ClusterPermutation));
        assert_eq!((e.after.n, e.after.sessions), (12, Some(120)));
        assert_eq!(e.verdict, Verdict::Inconclusive, "{e:?}");
    }

    #[test]
    fn a_tree_is_one_group_on_its_roots_side() {
        let (mut s, mut f) = (Vec::new(), Vec::new());
        // Root main session M started before adoption; its subagent A, and
        // A's five subagents, started after it. All six are one group, before.
        s.push(session("claude", "main", "M", "2026-10-31T23:00:00Z", ""));
        children(&mut s, &mut f, "M", "2026-11-02", 1, 1);
        children(&mut s, &mut f, "M-2026-11-02-0", "2026-11-02", 5, 5);
        // Other subagents, whose parents the file does not have.
        for i in 0..3 {
            children(&mut s, &mut f, &format!("q{i}"), "2026-10-20", 1, 0);
            children(&mut s, &mut f, &format!("r{i}"), "2026-11-03", 2, 0);
        }
        let l = lesson("agentprof:file-reread", "2026-11-01");
        let cfg = EvaluateConfig {
            min_sessions: 1,
            ..EvaluateConfig::default()
        };
        let e = run_eval(&l, &s, &f, &cfg);
        let sub = e.strata.iter().find(|x| x.role == "subagent").unwrap();
        assert_eq!((sub.before, sub.after), (4, 3), "{e:?}");
        assert_eq!((e.before.sessions, e.before.positives), (Some(9), Some(6)));
        assert_eq!((e.after.sessions, e.after.positives), (Some(6), Some(0)));
        assert_eq!(
            e.excluded, 1,
            "M's main stratum has no group after adoption"
        );
    }

    #[test]
    fn a_root_is_a_group_apart_from_its_subagents_in_one_stratum() {
        // Without roles, a parent and its children share the `unknown` stratum.
        let line = |id: &str, parent: Option<&str>| {
            let p = parent
                .map(|p| format!(r#","parent_id":"{p}""#))
                .unwrap_or_default();
            Session::parse(&format!(
                r#"{{"schema":"rf.session/1","source":"codex","id":"{id}","start":"2026-11-02T00:00:00Z"{p}}}"#
            ))
            .unwrap()
        };
        let mut s = vec![
            line("P", None),
            line("c1", Some("P")),
            line("c2", Some("P")),
        ];
        s.push(line("x", None));
        s[0].start = Some("2026-10-02T00:00:00Z".into());
        s[3].start = Some("2026-10-03T00:00:00Z".into());
        let f = vec![agent_finding("codex:c1")];
        let l = lesson("agentprof:file-reread", "2026-11-01");
        let cfg = EvaluateConfig {
            min_sessions: 1,
            ..EvaluateConfig::default()
        };
        let e = run_eval(&l, &s, &f, &cfg);
        // P and x before; P's subagents c1 and c2 form one group, on P's
        // side: three groups, none after adoption.
        assert!(e.strata.is_empty(), "{e:?}");
        assert_eq!(e.excluded, 3, "{e:?}");
    }

    #[test]
    fn version_1_records_still_parse() {
        // A `last.json` written by lab 0.3.
        let v1 = r#"{"schema":"rf.evaluation/1","lesson":"read-by-section","lesson_status":"adopted","metric":"agentprof:file-reread","unit":"session","method":"stratified-hypergeometric","verdict":"collecting","reason":"3 of 10 sessions after adoption, 540 of 10 before, in comparable strata","adopted":"2026-11-07","before":{"n":540,"positives":5,"rate":0.009259259259259259,"mean":null,"median":null},"after":{"n":3,"positives":0,"rate":0.0,"mean":null,"median":null},"p_lower":null,"p_upper":null,"strata":[{"source":"claude","role":"main","before":540,"after":3}],"excluded":12,"sessions_needed":295,"min_sessions":10,"alpha":0.05,"baseline_days":90}"#;
        let e: Evaluation = serde_json::from_str(v1).unwrap();
        assert_eq!((e.unit, e.before.sessions), (Some(Unit::Session), None));
    }

    #[test]
    fn cluster_permutation_matches_the_exact_test_without_clusters() {
        // Singletons in one stratum: the permutation distribution is the
        // hypergeometric one, up to Monte Carlo error.
        let cluster = |after, positive| stats::Cluster {
            after,
            sum: f64::from(u8::from(positive)),
            count: 1,
        };
        let mut c: Vec<_> = (0..40).map(|i| cluster(false, i < 2)).collect();
        c.extend((0..30).map(|i| cluster(true, i < 6)));
        let (lo, up) = stats::cluster_permutation(&[c], ROUNDS, SEED);
        let (elo, eup) = stats::stratified_hypergeometric(&[stats::Counts {
            before: 40,
            before_positive: 2,
            after: 30,
            after_positive: 6,
        }]);
        assert!(
            (lo - elo).abs() < 0.01 && (up - eup).abs() < 0.01,
            "{lo} {up} vs {elo} {eup}"
        );
    }

    #[test]
    fn strata_without_both_sides_are_collecting() {
        let (mut s, mut f) = (Vec::new(), Vec::new());
        batch(&mut s, &mut f, ("claude", "unknown"), "2026-10-01", 100, 50);
        batch(&mut s, &mut f, ("claude", "main"), "2026-11-02", 100, 0);
        let l = lesson("agentprof:file-reread", "2026-11-01");
        let e = run_eval(&l, &s, &f, &EvaluateConfig::default());
        assert_eq!(e.verdict, Verdict::Collecting, "{e:?}");
        assert_eq!((e.before.n, e.after.n, e.excluded), (0, 0, 200));
        assert!(e.strata.is_empty());
        assert!(e.p_lower.is_none());
        assert!(
            e.reason
                .as_deref()
                .unwrap()
                .starts_with("no (source, role) stratum"),
            "{e:?}"
        );
        // The pooled estimate says none are needed; that is not shown.
        assert_eq!(e.sessions_needed, None);
    }

    #[test]
    fn baseline_window_and_unmeasurable_reasons() {
        let (mut s, mut f) = (Vec::new(), Vec::new());
        batch(&mut s, &mut f, ("claude", "main"), "2025-01-01", 100, 10);
        batch(&mut s, &mut f, ("claude", "main"), "2026-11-02", 30, 0);
        let l = lesson("agentprof:file-reread", "2026-11-01");
        let e = run_eval(&l, &s, &f, &EvaluateConfig::default());
        assert_eq!(e.verdict, Verdict::Unmeasurable);
        assert_eq!(e.reason.as_deref(), Some("no comparable baseline sessions"));
        let all = EvaluateConfig {
            baseline_days: 0,
            ..EvaluateConfig::default()
        };
        assert_ne!(run_eval(&l, &s, &f, &all).verdict, Verdict::Unmeasurable);

        // Never observed on either side.
        let (mut s, mut f) = (Vec::new(), Vec::new());
        batch(&mut s, &mut f, ("claude", "main"), "2026-10-01", 50, 0);
        batch(&mut s, &mut f, ("claude", "main"), "2026-11-02", 50, 0);
        f.push({
            let mut x = agent_finding("claude:elsewhere");
            x.rule = "other-rule".into();
            x
        });
        let e = run_eval(&l, &s, &f, &EvaluateConfig::default());
        assert_eq!(
            e.reason.as_deref(),
            Some("metric never observed in comparable sessions")
        );

        let e = evaluate(
            &l,
            &Inputs {
                runs: &[],
                configured: &[],
                findings: &f,
                agent_findings_read: true,
                sessions: Err("sessions.jsonl: not found"),
                settings: &EvaluateConfig::default(),
                commit_times: &|| None,
            },
            utc_date,
        );
        assert_eq!(
            e.reason.as_deref(),
            Some("sessions file unreadable: sessions.jsonl: not found")
        );
        let mut none = l.clone();
        none.meta.metric = None;
        assert_eq!(
            run_eval(&none, &s, &f, &EvaluateConfig::default())
                .reason
                .as_deref(),
            Some("no metric")
        );
    }

    #[test]
    fn session_fields_use_van_elteren() {
        let before = [5., 7., 7., 9., 12., 15., 15., 20., 22., 30.];
        let after = [3., 4., 7., 8., 9., 10., 11.];
        let mut s = Vec::new();
        for (i, v) in before.iter().enumerate() {
            s.push(session(
                "claude",
                "main",
                &format!("b{i}"),
                "2026-10-01T00:00:00Z",
                &format!(r#","total":{{"tokens":{{"output":{v}}}}}"#),
            ));
        }
        for (i, v) in after.iter().enumerate() {
            s.push(session(
                "claude",
                "main",
                &format!("a{i}"),
                "2026-11-02T00:00:00Z",
                &format!(r#","total":{{"tokens":{{"output":{v}}}}}"#),
            ));
        }
        // Missing and null fields skip the session.
        s.push(session(
            "claude",
            "main",
            "x",
            "2026-11-02T00:00:00Z",
            r#","total":{"tokens":{"output":null}}"#,
        ));
        s.push(session("claude", "main", "y", "2026-11-02T00:00:00Z", ""));
        let cfg = EvaluateConfig {
            min_sessions: 5,
            ..EvaluateConfig::default()
        };
        let l = lesson("agentprof:session.total.tokens.output", "2026-11-01");
        let e = run_eval(&l, &s, &[], &cfg);
        assert_eq!(e.method, Some(Method::VanElteren));
        assert!(
            (e.p_lower.unwrap() - 0.03498618267703823).abs() < 1e-6,
            "{e:?}"
        );
        assert_eq!(
            e.verdict,
            Verdict::Inconclusive,
            "0.035 is not below alpha/2"
        );
        assert_eq!((e.before.n, e.after.n), (10, 7));
        assert_eq!((e.before.median, e.after.median), (Some(13.5), Some(8.0)));
        let loose = EvaluateConfig {
            alpha: 0.1,
            ..cfg.clone()
        };
        assert_eq!(run_eval(&l, &s, &[], &loose).verdict, Verdict::Improved);
        let typo = lesson("agentprof:session.total.tokens.outptu", "2026-11-01");
        let e = run_eval(&typo, &s, &[], &cfg);
        assert_eq!(e.verdict, Verdict::Unmeasurable);
        assert!(e.reason.unwrap().contains("never observed"));
    }

    /// A run of the named checks; each has `rules` quote-not-found findings
    /// and either completed (`ran`) or failed.
    fn run_checks(at: &str, checks: &[(&str, usize, bool)]) -> Run {
        let mut items = Vec::new();
        let mut outcomes = Vec::new();
        for &(name, rules, ran) in checks {
            let findings: Vec<Finding> = (0..rules)
                .map(|i| {
                    let mut f = Finding::lab(
                        "quote-not-found",
                        Severity::Error,
                        &format!("{name}.md:{i}"),
                        format!("m{i}"),
                    );
                    f.tool = "claimcheck".into();
                    f
                })
                .collect();
            let fps = finding::fingerprints(&findings);
            items.extend(
                findings
                    .into_iter()
                    .zip(fps)
                    .map(|(finding, fingerprint)| Item {
                        schema: ITEM_SCHEMA.into(),
                        check: name.into(),
                        fingerprint,
                        finding,
                    }),
            );
            outcomes.push(CheckOutcome {
                name: name.into(),
                command: vec![],
                exit: Some(if ran { 1 } else { 2 }),
                status: if ran { "ok" } else { "failed" }.into(),
                findings: rules,
                unparsed: 0,
                duration_ms: 0,
                version: None,
                uncommitted_inputs: Vec::new(),
            });
        }
        Run {
            path: "x".into(),
            header: RunHeader {
                schema: RUN_SCHEMA.into(),
                at: at.into(),
                commit: None,
                dirty: None,
                replayed: false,
                checks: outcomes,
            },
            items,
            measures: Vec::new(),
        }
    }

    fn run(at: &str, rules: usize, ran: bool) -> Run {
        run_checks(at, &[("claims", rules, ran)])
    }

    #[test]
    fn partial_runs_are_not_counted_and_unconfigured_checks_not_required() {
        let l = lesson("claimcheck:quote-not-found", "2026-11-03");
        let cfg = EvaluateConfig {
            min_sessions: 2,
            ..EvaluateConfig::default()
        };
        let both = |at: &str| run_checks(at, &[("docs", 2, true), ("thesis", 2, true)]);
        let docs_only = |at: &str| run_checks(at, &[("docs", 0, true)]);
        let runs = vec![
            both("2026-11-01T00:00:00Z"),
            both("2026-11-02T00:00:00Z"),
            docs_only("2026-11-04T00:00:00Z"),
            docs_only("2026-11-05T00:00:00Z"),
        ];
        let eval = |configured: &[&str]| {
            evaluate(
                &l,
                &Inputs {
                    runs: &runs,
                    configured,
                    findings: &[],
                    agent_findings_read: false,
                    sessions: Err("none"),
                    settings: &cfg,
                    commit_times: &|| None,
                },
                utc_date,
            )
        };
        // `thesis` reports the tool, so a run without it is partial, not clean.
        let e = eval(&["docs", "thesis"]);
        assert_eq!(
            (e.before.n, e.after.n, e.verdict),
            (2, 0, Verdict::Collecting)
        );
        let reason = e.reason.unwrap();
        assert!(
            reason.starts_with("no complete check run since adoption; a verdict needs 2"),
            "{reason}"
        );
        assert_eq!(e.introduced, None);
        // Once `thesis` is no longer configured, it is not required.
        let e = eval(&["docs"]);
        assert_eq!((e.before.n, e.after.n), (2, 2));
        assert_eq!((e.before.mean, e.after.mean), (Some(2.0), Some(0.0)));
        // Fewer findings per run is not a verdict: runs repeat the backlog.
        assert_eq!(e.verdict, Verdict::Collecting);
        assert_eq!(e.introduced.as_ref().map(|i| i.count), Some(0));
    }

    /// A complete `claims` run with source-text-missing findings at
    /// (subject, message, sentence); the sentence goes in the data, as
    /// claimcheck's does.
    fn run_with(at: &str, findings: &[(&str, &str, &str)]) -> Run {
        let findings: Vec<Finding> = findings
            .iter()
            .map(|&(subject, message, sentence)| {
                let mut f = Finding::lab(
                    "source-text-missing",
                    Severity::Warn,
                    subject,
                    message.into(),
                );
                f.tool = "claimcheck".into();
                f.data = Some(serde_json::json!({ "sentence": sentence }));
                f
            })
            .collect();
        let fps = finding::fingerprints(&findings);
        let mut run = run("x", 0, true);
        run.header.at = at.into();
        run.path = format!("{at}.jsonl").into();
        run.items = findings
            .into_iter()
            .zip(fps)
            .map(|(finding, fingerprint)| Item {
                schema: ITEM_SCHEMA.into(),
                check: "claims".into(),
                fingerprint,
                finding,
            })
            .collect();
        run
    }

    fn eval_runs(runs: &[Run]) -> Evaluation {
        eval_reviewed(runs, None)
    }

    fn eval_reviewed(runs: &[Run], reviewed: Option<&str>) -> Evaluation {
        let cfg = EvaluateConfig {
            min_sessions: 2,
            ..EvaluateConfig::default()
        };
        let mut l = lesson("claimcheck:source-text-missing", "2026-11-03");
        l.meta.reviewed = reviewed.map(Into::into);
        evaluate(
            &l,
            &Inputs {
                runs,
                configured: &["claims"],
                findings: &[],
                agent_findings_read: false,
                sessions: Err("none"),
                settings: &cfg,
                commit_times: &|| None,
            },
            utc_date,
        )
    }

    const OLD: &str = "references 1, 484 have no source text";
    const NEW: &str = "reference 786 has no source text";

    #[test]
    fn a_review_moves_the_introduced_count_to_the_reviewed_run() {
        let runs = vec![
            run_with("2026-11-03T00:00:00Z", &[("a.md:3", OLD, "s3")]),
            run_with(
                "2026-11-04T00:00:00Z",
                &[("a.md:3", OLD, "s3"), ("log.md:9", NEW, "n9")],
            ),
            run_with(
                "2026-11-05T00:00:00Z",
                &[
                    ("a.md:3", OLD, "s3"),
                    ("log.md:9", NEW, "n9"),
                    ("b.md:1", OLD, "s1"),
                ],
            ),
        ];
        // Without a review both later findings count.
        assert_eq!(eval_runs(&runs).introduced.unwrap().count, 2);
        // Reviewed through the run of 4 November: only b.md:1 is new.
        let e = eval_reviewed(&runs, Some("2026-11-04T00:00:00Z.jsonl"));
        let i = e.introduced.clone().unwrap();
        assert_eq!(
            (i.since.as_str(), i.reviewed.as_deref(), i.count),
            (
                "2026-11-04T00:00:00Z",
                Some("2026-11-04T00:00:00Z.jsonl"),
                1
            )
        );
        assert_eq!(i.latest_run, "2026-11-05T00:00:00Z.jsonl");
        assert_eq!(e.introduced_lines(), vec![format!("  +1 {OLD} [b.md:1]")]);
        let line = e.line();
        assert!(
            line.contains("1 introduced since the reviewed run of 2026-11-04)"),
            "{line}"
        );
        let back: Evaluation = serde_json::from_str(&serde_json::to_string(&e).unwrap()).unwrap();
        assert_eq!(back, e);
        // Reviewed through the latest run: nothing introduced.
        let i = eval_reviewed(&runs, Some("2026-11-05T00:00:00Z.jsonl"))
            .introduced
            .unwrap();
        assert_eq!((i.since.as_str(), i.count), ("2026-11-05T00:00:00Z", 0));
        // Runs that share a second are told apart by their file names: a run
        // stored after the reviewed one still counts.
        let at = "2026-11-05T00:00:00Z";
        let mut tied = [
            run_with(at, &[("a.md:3", OLD, "s3")]),
            run_with(at, &[("a.md:3", OLD, "s3"), ("log.md:9", NEW, "n9")]),
        ];
        tied[1].path = format!("{at}-1.jsonl").into();
        let i = eval_reviewed(&tied, Some("2026-11-05T00:00:00Z.jsonl"))
            .introduced
            .unwrap();
        assert_eq!((i.reviewed.is_some(), i.count), (true, 1));
        // A reviewed run that is no longer stored falls back to adoption.
        let e = eval_reviewed(&runs, Some("gone.jsonl"));
        let i = e.introduced.clone().unwrap();
        assert_eq!(
            (i.since.as_str(), i.reviewed, i.count),
            ("2026-11-03T00:00:00Z", None, 2)
        );
        assert!(
            e.reason.unwrap().contains(
                "the reviewed run `gone.jsonl` is not a stored complete run since adoption"
            )
        );
    }

    #[test]
    fn check_runs_count_findings_introduced_since_adoption_by_message_and_data() {
        let runs = vec![
            // Before adoption: no part in the count.
            run_with("2026-11-01T00:00:00Z", &[("a.md:1", NEW, "n")]),
            // The first run since adoption holds the earlier violations.
            run_with(
                "2026-11-03T00:00:00Z",
                &[("a.md:3", OLD, "s3"), ("a.md:9", OLD, "s9")],
            ),
            // A finding added and fixed between runs is not in the latest run.
            run_with(
                "2026-11-04T00:00:00Z",
                &[
                    ("a.md:3", OLD, "s3"),
                    ("a.md:9", OLD, "s9"),
                    ("c.md:1", "gone", "g"),
                ],
            ),
            // Both OLD sentences moved to a new file; NEW appears in two
            // sentences; OLD in a new sentence.
            run_with(
                "2026-11-05T00:00:00Z",
                &[
                    ("moved/a.md:3", OLD, "s3"),
                    ("moved/a.md:9", OLD, "s9"),
                    ("b.md:2", OLD, "s2"),
                    ("b.md:5", NEW, "n5"),
                    ("d.md:1", NEW, "n1"),
                ],
            ),
        ];
        let e = eval_runs(&runs);
        assert_eq!(
            (e.verdict, e.method, e.unit),
            (
                Verdict::Collecting,
                Some(Method::Descriptive),
                Some(Unit::Run)
            )
        );
        assert_eq!((e.before.n, e.after.n), (1, 3));
        let i = e.introduced.clone().unwrap();
        assert_eq!(
            (
                i.since.as_str(),
                i.since_date.as_deref(),
                i.latest.as_str(),
                i.count
            ),
            (
                "2026-11-03T00:00:00Z",
                Some("2026-11-03"),
                "2026-11-05T00:00:00Z",
                3
            )
        );
        let subjects: Vec<(&str, usize, Vec<&str>)> = i
            .findings
            .iter()
            .map(|f| {
                (
                    f.message.as_str(),
                    f.added,
                    f.subjects.iter().map(String::as_str).collect(),
                )
            })
            .collect();
        assert_eq!(
            subjects,
            [
                (NEW, 1, vec!["d.md:1"]),
                (NEW, 1, vec!["b.md:5"]),
                (OLD, 1, vec!["b.md:2"]),
            ]
        );
        let line = e.line();
        assert!(
            line.contains(
                "3 introduced since the first complete run after adoption, on 2026-11-03)"
            ),
            "{line}"
        );
        assert!(
            line.contains("collecting (descriptive: no measured interval yet; a verdict needs 2"),
            "{line}"
        );
        assert_eq!(
            e.introduced_lines(),
            vec![
                format!("  +1 {NEW} [d.md:1]"),
                format!("  +1 {NEW} [b.md:5]"),
                format!("  +1 {OLD} [b.md:2]"),
            ]
        );
        let json = serde_json::to_string(&e).unwrap();
        let back: Evaluation = serde_json::from_str(&json).unwrap();
        assert_eq!(back, e);
    }

    #[test]
    fn a_moved_finding_adds_nothing_but_a_fix_plus_a_new_one_counts() {
        let first = run_with("2026-11-03T00:00:00Z", &[("a.md:1", OLD, "s1")]);
        // The same sentence moved to a new file: a new fingerprint, the same key.
        let moved = run_with("2026-11-04T00:00:00Z", &[("new/a.md:1", OLD, "s1")]);
        assert_ne!(first.items[0].fingerprint, moved.items[0].fingerprint);
        let e = eval_runs(&[first, moved]);
        assert_eq!(e.introduced.as_ref().unwrap().count, 0);
        assert!(e.introduced_lines().is_empty());
        assert!(e.line().contains("0 introduced since"), "{}", e.line());
        // One violation fixed and another with the same message written:
        // the net count is unchanged, but the new sentence is introduced.
        let e = eval_runs(&[
            run_with("2026-11-03T00:00:00Z", &[("a.md:1", OLD, "s1")]),
            run_with("2026-11-04T00:00:00Z", &[("b.md:7", OLD, "s7")]),
        ]);
        assert_eq!(e.introduced_lines(), vec![format!("  +1 {OLD} [b.md:7]")]);
    }

    #[test]
    fn introduced_subjects_name_the_new_findings_and_are_capped() {
        let mut first = Vec::new();
        let mut last = Vec::new();
        let subjects: Vec<String> = (0..30).map(|i| format!("doc.md:{i}")).collect();
        for (i, s) in subjects.iter().enumerate() {
            // One sentence repeated: the same key 30 times in the backlog.
            if i < 7 {
                first.push((s.as_str(), OLD, "same"));
            }
            last.push((s.as_str(), OLD, "same"));
        }
        last.push(("new.md:99", OLD, "same"));
        let e = eval_runs(&[
            run_with("2026-11-03T00:00:00Z", &first),
            run_with("2026-11-04T00:00:00Z", &last),
        ]);
        let f = &e.introduced.as_ref().unwrap().findings[0];
        assert_eq!(f.added, 24);
        // The 23 duplicates in doc.md and new.md all have new fingerprints;
        // ten are kept and the rest counted.
        assert_eq!((f.subjects.len(), f.more), (10, 14));
        // The new file is named even behind a long backlog of one message.
        let e = eval_runs(&[
            run_with("2026-11-03T00:00:00Z", &last[..30]),
            run_with("2026-11-04T00:00:00Z", &last),
        ]);
        assert_eq!(
            e.introduced_lines(),
            vec![format!("  +1 {OLD} [new.md:99]")]
        );
    }

    #[test]
    fn a_rule_no_check_run_reported_is_unmeasurable_and_a_late_first_run_is_named() {
        let e = eval_runs(&[
            run("2026-11-01T00:00:00Z", 2, true), // quote-not-found, another rule
            run("2026-11-04T00:00:00Z", 1, true),
        ]);
        assert_eq!(e.verdict, Verdict::Unmeasurable);
        assert_eq!(
            e.reason.as_deref(),
            Some("no complete check run has reported `claimcheck:source-text-missing`")
        );
        // Adopted 2026-11-03; the first run after it is a week later.
        let e = eval_runs(&[
            run_with("2026-11-10T00:00:00Z", &[("a.md:1", OLD, "s1")]),
            run_with("2026-11-11T00:00:00Z", &[("a.md:1", OLD, "s1")]),
        ]);
        assert!(
            e.line().contains("on 2026-11-10 (adopted 2026-11-03)"),
            "{}",
            e.line()
        );
    }

    fn measure_item(unit: &str, count: u64, keys: Option<&[&str]>) -> MeasureItem {
        MeasureItem {
            schema: MEASURE_ITEM_SCHEMA.into(),
            check: "claims".into(),
            measure: Measure {
                schema: "rf.measure/1".into(),
                tool: "claimcheck".into(),
                unit: unit.into(),
                count,
                keys: keys.map(|k| k.iter().map(|k| (*k).to_string()).collect()),
            },
        }
    }

    /// Clean, measured `claims` runs, one per commit: (date, citing
    /// sentences so far, findings so far, each with its own sentence).
    fn measured_runs(steps: &[(&str, u64, usize)]) -> Vec<Run> {
        steps
            .iter()
            .enumerate()
            .map(|(i, &(day, units, found))| {
                let sentences: Vec<String> = (0..found).map(|k| format!("s{k}")).collect();
                let findings: Vec<(&str, &str, &str)> = sentences
                    .iter()
                    .map(|s| ("a.md:1", OLD, s.as_str()))
                    .collect();
                let mut run = run_with(&format!("{day}T00:00:00Z"), &findings);
                run.path = format!("{day}-{i}.jsonl").into();
                run.header.commit = Some(format!("c{i}"));
                run.header.dirty = Some(false);
                run.measures = vec![measure_item("citing-sentence", units, None)];
                run
            })
            .collect()
    }

    fn eval_min(runs: &[Run], min_sessions: usize) -> Evaluation {
        eval_metric(runs, "claimcheck:source-text-missing", min_sessions)
    }

    fn eval_metric(runs: &[Run], metric: &str, min_sessions: usize) -> Evaluation {
        eval_commits(runs, metric, min_sessions, 90, None)
    }

    /// As [`eval_metric`], with `baseline_days` and the commits a replay
    /// could check.
    fn eval_commits(
        runs: &[Run],
        metric: &str,
        min_sessions: usize,
        baseline_days: u32,
        commits: Option<&[jiff::civil::Date]>,
    ) -> Evaluation {
        let cfg = EvaluateConfig {
            min_sessions,
            baseline_days,
            ..EvaluateConfig::default()
        };
        let ts: Option<Vec<jiff::Timestamp>> = commits.map(|ds| {
            ds.iter()
                .map(|d| format!("{d}T00:00:00Z").parse().unwrap())
                .collect()
        });
        evaluate(
            &lesson(metric, "2026-11-03"),
            &Inputs {
                runs,
                configured: &["claims"],
                findings: &[],
                agent_findings_read: false,
                sessions: Err("none"),
                settings: &cfg,
                commit_times: &|| ts.as_deref(),
            },
            utc_date,
        )
    }

    /// Three intervals of 100 new sentences on each side of adoption
    /// (2026-11-03), with `before` and `after` findings introduced in each.
    fn three_and_three(before: usize, after: usize) -> Vec<Run> {
        measured_runs(&three_and_three_steps(before, after))
    }

    fn three_and_three_steps(before: usize, after: usize) -> Vec<(&'static str, u64, usize)> {
        let mut steps = Vec::new();
        let mut found = 0;
        for (i, day) in ["2026-10-01", "2026-10-02", "2026-10-03", "2026-10-04"]
            .into_iter()
            .enumerate()
        {
            found += if i == 0 { 0 } else { before };
            steps.push((day, 100 * i as u64, found));
        }
        for (i, day) in ["2026-11-03", "2026-11-04", "2026-11-05"]
            .into_iter()
            .enumerate()
        {
            found += after;
            steps.push((day, 400 + 100 * i as u64, found));
        }
        steps
    }

    #[test]
    fn a_verifying_run_changes_no_interval() {
        // A check of a merged head repeats the run before it, at the commit
        // that adds that run: the same units and findings, at another commit.
        // lab 0.23.0 stores no such run; one stored earlier counts the same.
        let steps = three_and_three_steps(10, 3);
        let verified: Vec<_> = steps.iter().flat_map(|&s| [s, s]).collect();
        let without = eval_min(&measured_runs(&steps), 3);
        let with = eval_min(&measured_runs(&verified), 3);
        let sides =
            |e: &Evaluation| [&e.before, &e.after].map(|s| (s.n, s.findings, s.new_units, s.rate));
        assert_eq!(sides(&with), sides(&without));
        assert_eq!(
            sides(&without),
            [
                (3, Some(30), Some(300), Some(0.1)),
                (3, Some(9), Some(300), Some(0.03))
            ]
        );
        assert_eq!(
            (with.verdict, with.p_lower, with.p_upper),
            (without.verdict, without.p_lower, without.p_upper)
        );
        assert_eq!(
            with.introduced.map(|i| i.count),
            without.introduced.map(|i| i.count)
        );
    }

    #[test]
    fn interleaved_dirty_runs_leave_denominators_unchanged() {
        // Interleaved dirty runs (with stripped measure.keys, duplicate runs on
        // the same commit, and dirty runs on unrelated commits) never change
        // `lab evaluate` interval denominators or verdicts, for both count-based
        // and key-based clean measures.
        let steps = three_and_three_steps(10, 3);
        let sides =
            |e: &Evaluation| [&e.before, &e.after].map(|s| (s.n, s.findings, s.new_units, s.rate));
        for with_keys in [false, true] {
            let mut clean = measured_runs(&steps);
            if with_keys {
                for run in &mut clean {
                    let count = run.measures[0].measure.count;
                    let keys: Vec<String> = (0..count).map(|k| format!("{k:016x}")).collect();
                    run.measures[0].measure.keys = Some(keys);
                }
            }
            let mut with_dirty = Vec::new();
            for (i, run) in clean.iter().enumerate() {
                let mut copy = run_with(&run.header.at, &[]);
                copy.path = run.path.clone();
                copy.header = RunHeader {
                    schema: run.header.schema.clone(),
                    at: run.header.at.clone(),
                    commit: run.header.commit.clone(),
                    dirty: run.header.dirty,
                    replayed: run.header.replayed,
                    checks: run.header.checks.clone(),
                };
                copy.items = run.items.clone();
                copy.measures = run.measures.clone();
                with_dirty.push(copy);

                // Insert two back-to-back dirty runs after every clean run, with
                // stripped measure.keys and inflated unit counts / extra findings.
                for dup in 0..2 {
                    let mut dirty = run_with(
                        &format!("{}T0{}:00:00Z", &run.header.at[..10], dup + 1),
                        &[("dirty.md:1", NEW, "extra dirty finding")],
                    );
                    dirty.path = format!("dirty-{i}-{dup}.jsonl").into();
                    dirty.header.commit = run.header.commit.clone();
                    dirty.header.dirty = Some(true);
                    dirty.measures = vec![measure_item("citing-sentence", 9999 + i as u64, None)];
                    with_dirty.push(dirty);
                }
            }
            let without = eval_min(&clean, 3);
            let with = eval_min(&with_dirty, 3);
            assert_eq!(sides(&with), sides(&without), "with_keys={with_keys}");
            assert_eq!(
                sides(&without),
                [
                    (3, Some(30), Some(300), Some(0.1)),
                    (3, Some(9), Some(300), Some(0.03))
                ]
            );
            assert_eq!(
                (with.verdict, with.p_lower, with.p_upper),
                (without.verdict, without.p_lower, without.p_upper)
            );
        }
    }

    #[test]
    fn fewer_findings_per_new_sentence_after_adoption_is_improved() {
        let e = eval_min(&three_and_three(10, 0), 3);
        assert_eq!(
            (e.unit, e.method, e.measure.as_deref()),
            (
                Some(Unit::Interval),
                Some(Method::ConditionalBinomial),
                Some("citing-sentence")
            )
        );
        assert_eq!(
            (
                e.before.n,
                e.before.findings,
                e.before.new_units,
                e.before.rate
            ),
            (3, Some(30), Some(300), Some(0.1))
        );
        assert_eq!(
            (e.after.n, e.after.findings, e.after.new_units),
            (3, Some(0), Some(300))
        );
        // Binomial(30, 1/2): P(X ≤ 0) = 2^-30.
        assert!((e.p_lower.unwrap() - 0.5f64.powi(30)).abs() < 1e-15);
        assert_eq!((e.verdict, e.reason.as_deref()), (Verdict::Improved, None));
        // The introduced findings are still described.
        assert_eq!(e.introduced.as_ref().map(|i| i.count), Some(0));
        let line = e.line();
        assert!(
            line.contains("10 → 0 introduced per 100 new citing-sentences (n 3 → 3 intervals: 30 in 300 → 0 in 300 new units"),
            "{line}"
        );
    }

    #[test]
    fn more_findings_per_new_sentence_after_adoption_is_worse() {
        let e = eval_min(&three_and_three(0, 10), 3);
        assert_eq!(e.verdict, Verdict::Worse);
        assert!((e.p_upper.unwrap() - 0.5f64.powi(30)).abs() < 1e-15);
        assert_eq!(e.introduced.as_ref().map(|i| i.count), Some(20));
    }

    #[test]
    fn the_same_rate_on_both_sides_is_inconclusive() {
        let e = eval_min(&three_and_three(1, 1), 3);
        assert_eq!(e.verdict, Verdict::Inconclusive);
        // Binomial(6, 1/2): P(X ≤ 3) = P(X ≥ 3) = 42/64.
        assert!((e.p_lower.unwrap() - 42.0 / 64.0).abs() < 1e-12);
        assert!((e.p_upper.unwrap() - 42.0 / 64.0).abs() < 1e-12);
    }

    #[test]
    fn intervals_after_adoption_alone_name_the_missing_baseline() {
        let runs = three_and_three(1, 1);
        let e = eval_min(&runs[3..], 3);
        assert_eq!(
            (e.verdict, e.method, e.before.n, e.after.n),
            (Verdict::Collecting, Some(Method::ConditionalBinomial), 0, 3)
        );
        let reason = e.reason.unwrap();
        assert!(
            reason.starts_with(
                "no baseline: 0 of 3 measured intervals before adoption, 3 of 3 after"
            ),
            "{reason}"
        );
        // Too few after adoption is collecting too.
        let e = eval_min(&runs, 4);
        assert_eq!(e.verdict, Verdict::Collecting);
        assert_eq!(
            e.reason.as_deref(),
            Some(
                "no baseline: 3 of 4 measured intervals before adoption, 3 of 4 after; the rate after adoption has nothing to compare with yet (`lab check --at` can replay commits before adoption)"
            )
        );
        let mut runs = runs;
        // One more commit before adoption, with sentences of its own.
        runs[0].measures[0].measure.count = 50;
        runs.insert(0, measured_runs(&[("2026-09-30", 0, 0)]).remove(0));
        runs[0].header.commit = Some("early".into());
        let e = eval_min(&runs, 4);
        assert_eq!(e.before.n, 4);
        assert_eq!(
            e.reason.as_deref(),
            Some("3 of 4 measured intervals after adoption, 4 of 4 before")
        );
    }

    #[test]
    fn a_baseline_without_commits_before_adoption_gets_no_replay_advice() {
        let metric = "claimcheck:source-text-missing";
        let dates = |ds: &[&str]| ds.iter().map(|d| d.parse().unwrap()).collect::<Vec<_>>();
        // Three intervals after adoption (2026-11-03), all their runs on or
        // after it.
        let mut runs = three_and_three(1, 1).split_off(3);
        runs[0].header.at = "2026-11-03T00:00:00Z".into();
        let late = dates(&["2026-11-03", "2026-11-05"]);
        let e = eval_commits(&runs, metric, 3, 90, Some(&late));
        assert_eq!(
            e.reason.as_deref(),
            Some(
                "no baseline: 0 of 3 measured intervals before adoption, 3 of 3 after; the rate \
                 after adoption has nothing to compare with yet, and no commit predates adoption \
                 in the before-window (the 90 days before 2026-11-03), so no replay can supply one"
            )
        );
        // A commit before the window does not help either, but a larger
        // window would include it; without a window, it does help.
        let old = dates(&["2026-07-01", "2026-11-04"]);
        let e = eval_commits(&runs, metric, 3, 90, Some(&old));
        assert!(
            e.reason.as_deref().unwrap().ends_with(
                "(the 90 days before 2026-11-03), so no replay can supply one; earlier commits \
                 exist, which a larger `baseline_days` would include"
            ),
            "{:?}",
            e.reason
        );
        let advice = "(`lab check --at` can replay commits before adoption)";
        let e = eval_commits(&runs, metric, 3, 0, Some(&old));
        assert!(
            e.reason.as_deref().unwrap().ends_with(advice),
            "{:?}",
            e.reason
        );
        let e = eval_commits(&runs, metric, 3, 0, Some(&late));
        assert!(
            e.reason
                .as_deref()
                .unwrap()
                .ends_with("(any time before 2026-11-03), so no replay can supply one"),
            "{:?}",
            e.reason
        );
        let e = eval_commits(&runs, metric, 3, 1, Some(&late));
        assert!(
            e.reason
                .as_deref()
                .unwrap()
                .contains("(the day before 2026-11-03)"),
            "{:?}",
            e.reason
        );
        // A commit on the day before adoption is in the window; so is any
        // commit when git history cannot be read.
        let eve = dates(&["2026-11-02"]);
        for commits in [Some(eve.as_slice()), None] {
            let e = eval_commits(&runs, metric, 3, 90, commits);
            assert!(
                e.reason.as_deref().unwrap().ends_with(advice),
                "{commits:?}"
            );
        }
        // A stored run in the window can end a before-interval that starts
        // at a replay of an older commit, from outside the window.
        let runs = three_and_three(1, 1).split_off(3);
        assert_eq!(runs[0].header.at, "2026-10-04T00:00:00Z");
        let e = eval_commits(&runs, metric, 3, 90, Some(&old));
        assert!(
            e.reason.as_deref().unwrap().ends_with(advice),
            "{:?}",
            e.reason
        );
    }

    #[test]
    fn replayed_runs_are_interval_ends_but_not_the_introduced_history() {
        // Live runs from c5 on; c0 to c4 replayed later, so stored after them.
        let mut runs = three_and_three(10, 0);
        let mut replayed: Vec<Run> = runs.drain(..5).collect();
        let live_only = eval_min(&runs, 2);
        assert_eq!((live_only.before.n, live_only.after.n), (0, 1));
        for r in &mut replayed {
            r.header.replayed = true;
        }
        runs.extend(replayed);
        let e = eval_min(&runs, 3);
        assert_eq!((e.before.n, e.after.n), (3, 3));
        assert_eq!((e.verdict, e.reason.as_deref()), (Verdict::Improved, None));
        // `introduced` runs from the first live run since adoption to the
        // latest live one, not to the replay of c4 stored after them.
        let found = e.introduced.unwrap();
        assert_eq!(
            (found.since.as_str(), found.latest_run.as_str()),
            ("2026-11-04T00:00:00Z", "2026-11-05-6.jsonl")
        );
    }

    #[test]
    fn introduced_names_a_checker_version_change_without_changing_its_count() {
        // The runs after adoption are the last three: `since` is runs[4] and
        // the latest runs[6].
        let with = |since: Option<&str>, latest: Option<&str>| {
            let mut runs = three_and_three(1, 1);
            for (r, v) in [(4, since), (6, latest)] {
                for c in &mut runs[r].header.checks {
                    c.version = v.map(Into::into);
                }
            }
            eval_min(&runs, 3)
        };
        let plain = with(None, None).introduced.unwrap();
        let e = with(Some("claimcheck 0.1.0"), Some("claimcheck 0.2.0"));
        // No interval counts across the update, yet the line names the
        // introduced findings and the change.
        assert_eq!((e.before.n, e.after.n), (0, 0));
        let i = e.introduced.as_ref().unwrap();
        assert_eq!(
            i.version_changed,
            BTreeMap::from([(
                "claims".to_string(),
                [
                    "claimcheck 0.1.0".to_string(),
                    "claimcheck 0.2.0".to_string()
                ]
            )])
        );
        assert_eq!((i.count, &i.findings), (plain.count, &plain.findings));
        assert!(
            e.line().contains(
                "; the checker version changed since that run (claims claimcheck 0.1.0 → \
                 claimcheck 0.2.0), so the update alone can add or remove findings"
            ),
            "{}",
            e.line()
        );
        let json = serde_json::to_string(&e).unwrap();
        assert!(
            json.contains(
                r#""version_changed":{"claims":["claimcheck 0.1.0","claimcheck 0.2.0"]}"#
            ),
            "{json}"
        );
        // An unknown version on either side, or equal versions, is no change,
        // and the field is left out.
        for (since, latest) in [
            (None, Some("claimcheck 0.2.0")),
            (Some("claimcheck 0.2.0"), None),
            (Some("claimcheck 0.2.0"), Some("claimcheck 0.2.0")),
        ] {
            let e = with(since, latest);
            let i = e.introduced.as_ref().unwrap();
            assert!(i.version_changed.is_empty(), "{since:?} {latest:?}");
            assert_eq!(i.count, plain.count);
            assert!(!e.line().contains("version changed"), "{}", e.line());
            assert!(
                !serde_json::to_string(&e)
                    .unwrap()
                    .contains("version_changed")
            );
        }
        // Runs stored before lab 0.9.0 have no version: a change recorded
        // between `since` and the latest run still shows.
        let mut runs = three_and_three(1, 1);
        for (r, v) in [(5, "v1"), (6, "v2")] {
            for c in &mut runs[r].header.checks {
                c.version = Some(v.into());
            }
        }
        let e = eval_min(&runs, 3);
        assert_eq!(
            e.introduced.unwrap().version_changed,
            BTreeMap::from([("claims".to_string(), ["v1".to_string(), "v2".to_string()])])
        );
        // After a review, versions count from the reviewed run.
        let mut runs = three_and_three(1, 1);
        for (r, v) in [(4, "v1"), (5, "v2"), (6, "v2")] {
            for c in &mut runs[r].header.checks {
                c.version = Some(v.into());
            }
        }
        let flagged = eval_min(&runs, 3).introduced.unwrap();
        assert_eq!(flagged.version_changed.len(), 1);
        let mut l = lesson("claimcheck:source-text-missing", "2026-11-03");
        l.meta.reviewed = Some(runs[5].name());
        let cfg = EvaluateConfig {
            min_sessions: 3,
            ..EvaluateConfig::default()
        };
        let e = evaluate(
            &l,
            &Inputs {
                runs: &runs,
                configured: &["claims"],
                findings: &[],
                agent_findings_read: false,
                sessions: Err("none"),
                settings: &cfg,
                commit_times: &|| None,
            },
            utc_date,
        );
        let i = e.introduced.unwrap();
        assert_eq!(i.reviewed.as_deref(), Some(runs[5].name().as_str()));
        assert!(i.version_changed.is_empty());
    }

    fn with_versions(versions: [Option<&str>; 7]) -> Vec<Run> {
        let mut runs = three_and_three(10, 0);
        for (r, v) in runs.iter_mut().zip(versions) {
            for c in &mut r.header.checks {
                c.version = v.map(Into::into);
            }
        }
        runs
    }

    #[test]
    fn intervals_across_a_checker_version_change_are_left_out() {
        // c0 and c1 were stored before versions were recorded: unknown, so
        // they cross no change, and take v1, the version of the next run
        // stored, against the current v2.
        let v = |s| Some(s);
        let runs = with_versions([None, None, v("v1"), v("v1"), v("v2"), v("v2"), v("v2")]);
        let e = eval_min(&runs, 1);
        assert_eq!(e.after.new_units, Some(200));
        assert_eq!((e.before.n, e.after.n), (0, 2));
        assert_eq!(e.verdict, Verdict::Collecting);
        assert_eq!(
            e.reason.as_deref(),
            Some(
                "no baseline: 0 of 1 measured intervals before adoption, 2 of 1 after; the rate \
                 after adoption has nothing to compare with yet (`lab check --at` can replay \
                 commits before adoption); 1 interval(s) across a checker version change left \
                 out; 3 interval(s) (3 before adoption, 0 after) measured with another checker \
                 version than the current one (claims v2) left out, which a replay of their \
                 commits measures again"
            )
        );
        // An unknown version between v1 and v2 does not hide the change: it
        // is counted in the interval that reaches v2.
        let runs = with_versions([v("v1"), v("v1"), v("v1"), v("v1"), None, v("v2"), v("v2")]);
        let e = eval_min(&runs, 1);
        assert_eq!((e.before.n, e.after.n), (0, 1));
        assert!(
            e.reason
                .as_deref()
                .unwrap()
                .contains("; 1 interval(s) across a checker version change left out;"),
            "{:?}",
            e.reason
        );
        // A change in a check the metric does not need changes nothing.
        let mut runs = three_and_three(10, 0);
        for (i, r) in runs.iter_mut().enumerate() {
            let mut other = r.header.checks[0].clone();
            other.name = "other".into();
            other.version = Some(format!("v{i}"));
            r.header.checks.push(other);
        }
        let e = eval_min(&runs, 3);
        assert_eq!((e.before.n, e.after.n, e.reason), (3, 3, None));
    }

    #[test]
    fn only_intervals_in_the_latest_checker_version_count() {
        // v1 before adoption, v2 after it: an update that may have changed
        // what the unit counts under its name. The v1 rate does not pool
        // with the v2 one, so the v2 side has no baseline yet.
        let v = |s| Some(s);
        let runs = with_versions([
            v("v1"),
            v("v1"),
            v("v1"),
            v("v1"),
            v("v2"),
            v("v2"),
            v("v2"),
        ]);
        let e = eval_min(&runs, 2);
        assert_eq!((e.before.n, e.after.n), (0, 2));
        assert_eq!(e.verdict, Verdict::Collecting);
        assert_eq!(
            e.reason.as_deref(),
            Some(
                "no baseline: 0 of 2 measured intervals before adoption, 2 of 2 after; the rate \
                 after adoption has nothing to compare with yet (`lab check --at` can replay \
                 commits before adoption); 1 interval(s) across a checker version change left \
                 out; 3 interval(s) (3 before adoption, 0 after) measured with another checker \
                 version than the current one (claims v2) left out, which a replay of their \
                 commits measures again"
            )
        );
        // Replayed with v2, the baseline is back.
        let runs = with_versions([v("v2"); 7]);
        let e = eval_min(&runs, 2);
        assert_eq!((e.before.n, e.after.n, e.reason), (3, 3, None));
        // Updated to v2 after live v1 runs on every commit, then the
        // commits before adoption replayed: the replays are stored last, so
        // v2 is current, though live v1 runs come later in time. The v1
        // intervals after adoption are left out until a replay or live v2
        // runs measure them again.
        let mut runs = with_versions([v("v1"); 7]);
        let mut replays = with_versions([v("v2"); 7]);
        replays.truncate(4);
        for (i, r) in replays.iter_mut().enumerate() {
            r.header.replayed = true;
            r.path = format!("replay-{i}.jsonl").into();
        }
        runs.extend(replays);
        let e = eval_min(&runs, 2);
        assert_eq!((e.before.n, e.after.n), (3, 0));
        assert_eq!(
            e.reason.as_deref(),
            Some(
                "0 of 2 measured intervals after adoption, 3 of 2 before; 1 interval(s) across \
                 a checker version change left out; 2 interval(s) (0 before adoption, 2 after) \
                 measured with another checker version than the current one (claims v2) left \
                 out, which a replay of their commits measures again"
            )
        );
        // Runs stored before lab 0.9.0 take the version of the next run
        // stored, so they count beside it.
        let runs = with_versions([None, None, None, None, None, None, v("v2")]);
        let e = eval_min(&runs, 3);
        assert_eq!((e.before.n, e.after.n, e.reason), (3, 3, None));
        // Stored order, not time, gives an unknown version: after runs
        // stored before lab 0.9.0 and live v1 runs, c2 replayed with v2. The
        // unknown runs take v1, the next stored version, not the replay's.
        let mut runs = with_versions([None, None, None, None, v("v1"), v("v1"), v("v1")]);
        let mut replay = with_versions([v("v2"); 7]).swap_remove(2);
        replay.header.replayed = true;
        replay.path = "replay-2.jsonl".into();
        runs.push(replay);
        let e = eval_min(&runs, 1);
        assert_eq!((e.before.n, e.after.n), (0, 0));
        // A dirty run records a version too: v1, stored between the unknown
        // runs and the v2 ones, which the unknown runs take.
        let mut runs = with_versions([None, None, None, None, v("v2"), v("v2"), v("v2")]);
        let mut dirty = with_versions([v("v1"); 7]).swap_remove(3);
        dirty.header.dirty = Some(true);
        dirty.path = "dirty-3.jsonl".into();
        runs.insert(4, dirty);
        let e = eval_min(&runs, 1);
        assert_eq!((e.before.n, e.after.n), (0, 2));
        // The run stored last records no version, as when its version
        // command failed: no current version is known, so any matches, and
        // only the interval across v1 → v2 is left out.
        let mut runs = with_versions([
            v("v1"),
            v("v1"),
            v("v2"),
            v("v2"),
            v("v2"),
            v("v2"),
            v("v2"),
        ]);
        let mut replay = with_versions([None; 7]).swap_remove(0);
        replay.header.replayed = true;
        replay.path = "replay-0.jsonl".into();
        runs.push(replay);
        let e = eval_min(&runs, 1);
        assert_eq!((e.before.n, e.after.n), (2, 3));
    }

    #[test]
    fn only_the_last_clean_measured_run_on_each_commit_counts() {
        let mut runs = three_and_three(1, 1);
        // An earlier run on c3, a dirty run, a run without a commit and an
        // unmeasured run, all full of findings: none forms an interval.
        let noisy = |at: &str| {
            let sentences: Vec<String> = (0..50).map(|k| format!("x{k}")).collect();
            let f: Vec<(&str, &str, &str)> = sentences
                .iter()
                .map(|s| ("b.md:1", NEW, s.as_str()))
                .collect();
            let mut r = run_with(at, &f);
            r.header.commit = Some("c3".into());
            r.header.dirty = Some(false);
            r.measures = vec![measure_item("citing-sentence", 5000, None)];
            r
        };
        let early = noisy("2026-10-03T12:00:00Z");
        let mut dirty = noisy("2026-10-03T13:00:00Z");
        dirty.header.commit = Some("c9".into());
        dirty.header.dirty = Some(true);
        let mut old = noisy("2026-10-03T14:00:00Z");
        (old.header.commit, old.header.dirty) = (None, None);
        let mut unmeasured = noisy("2026-10-03T15:00:00Z");
        unmeasured.header.commit = Some("c8".into());
        unmeasured.measures.clear();
        // A commit with no new sentences is left out.
        let mut same = measured_runs(&[("2026-11-05", 600, 6)]).remove(0);
        same.header.at = "2026-11-05T01:00:00Z".into();
        same.header.commit = Some("c-same".into());
        for (i, r) in [early, dirty, old, unmeasured].into_iter().enumerate() {
            runs.insert(3 + i, r);
        }
        runs.push(same);
        let e = eval_min(&runs, 3);
        assert_eq!(
            (e.before.n, e.before.findings, e.before.new_units),
            (3, Some(3), Some(300))
        );
        assert_eq!(
            (e.after.n, e.after.findings, e.after.new_units),
            (3, Some(3), Some(300))
        );
        assert_eq!(e.verdict, Verdict::Inconclusive);
    }

    #[test]
    fn keys_count_text_that_replaced_deleted_text_as_new() {
        let run = |keys: &[&str]| {
            let mut r = run_with("2026-11-04T00:00:00Z", &[]);
            r.measures = vec![measure_item(
                "citing-sentence",
                keys.len() as u64,
                Some(keys),
            )];
            r
        };
        let required: BTreeSet<&str> = ["claims"].into();
        let choice = UnitChoice::of(&"claimcheck:source-text-missing".parse().unwrap());
        let (a, b) = (run(&["aa", "bb"]), run(&["aa", "cc"]));
        let (ma, mb) = (
            measured(&a, "claimcheck", choice, &required),
            measured(&b, "claimcheck", choice, &required),
        );
        assert_eq!(new_units(&ma, &mb), 1);
        // Without keys on both sides, only the count's increase is new.
        let mut c = run(&["aa", "cc"]);
        c.measures[0].measure.keys = None;
        let mc = measured(&c, "claimcheck", choice, &required);
        assert_eq!(new_units(&ma, &mc), 0);
        assert!(measured(&c, "othertool", choice, &required).is_empty());
    }

    #[test]
    fn only_intervals_in_the_latest_unit_count() {
        let mut runs = three_and_three(1, 1);
        // The checker renamed its unit after the fourth run.
        for r in &mut runs[..4] {
            r.measures[0].measure.unit = "sentence".into();
        }
        let e = eval_min(&runs, 3);
        assert_eq!(
            (e.verdict, e.measure.as_deref(), e.before.n, e.after.n),
            (Verdict::Collecting, Some("citing-sentence"), 0, 2)
        );
        let reason = e.reason.unwrap();
        assert!(
            reason.starts_with("no baseline: 0 of 3")
                && reason.ends_with(
                    "; 1 interval(s) across a change of unit left out; \
                     3 interval(s) measured in another unit than `citing-sentence` left out"
                ),
            "{reason}"
        );
    }

    /// `runs` with every finding under `rule` and, after each run's
    /// `citing-sentence` record, an `uncited-sentence` one counting `uncited`.
    fn with_uncited(mut runs: Vec<Run>, rule: &str, uncited: &[u64]) -> Vec<Run> {
        for (r, &n) in runs.iter_mut().zip(uncited) {
            for item in &mut r.items {
                item.finding.rule = rule.into();
            }
            r.measures.push(measure_item("uncited-sentence", n, None));
        }
        runs
    }

    fn eval_rule(runs: &[Run], rule: &str) -> Evaluation {
        eval_metric(runs, &format!("claimcheck:{rule}"), 3)
    }

    #[test]
    fn the_metric_rule_picks_the_unit_when_a_check_prints_several() {
        // Citing sentences grow by 100 a run; uncited ones by 10 before
        // adoption and 1000 after.
        let uncited = [0, 10, 20, 30, 1030, 2030, 3030];
        for (rule, unit, units) in [
            ("uncited-claim", "uncited-sentence", (30, 3000)),
            (
                "evidence-label",
                "citing-sentence+uncited-sentence",
                (330, 3300),
            ),
            ("source-text-missing", "citing-sentence", (300, 300)),
        ] {
            let runs = with_uncited(three_and_three(1, 1), rule, &uncited);
            let e = eval_rule(&runs, rule);
            assert_eq!(e.measure.as_deref(), Some(unit), "{rule}");
            assert_eq!(
                (e.before.n, e.after.n, e.before.new_units, e.after.new_units),
                (3, 3, Some(units.0), Some(units.1)),
                "{rule}"
            );
        }
        // Runs with only `citing-sentence`, as from claimcheck before 0.2.0,
        // still form intervals for other rules, but none for a rule with
        // its own unit.
        let mut runs = with_uncited(three_and_three(1, 1), "uncited-claim", &uncited);
        for r in &mut runs {
            r.measures.pop();
        }
        let e = eval_rule(&runs, "uncited-claim");
        assert_eq!((e.measure, e.unit), (None, Some(Unit::Run)));
        let e = eval_min(&three_and_three(1, 1), 3);
        assert_eq!(
            (e.measure.as_deref(), e.before.n, e.after.n),
            (Some("citing-sentence"), 3, 3)
        );
        // A switch to the rule's unit starts a new baseline: the intervals
        // in the older unit are left out.
        let mut runs = with_uncited(three_and_three(1, 1), "uncited-claim", &uncited);
        for r in &mut runs[..3] {
            r.measures.pop();
        }
        let e = eval_rule(&runs, "uncited-claim");
        assert_eq!(
            (e.measure.as_deref(), e.before.n, e.after.n),
            (Some("uncited-sentence"), 0, 3)
        );
    }

    #[test]
    fn evidence_label_counts_cited_paragraphs_as_new_units() {
        // Commits that add only cited paragraphs without labels: citing
        // sentences grow, uncited ones do not, and evidence-label fires.
        let runs = with_uncited(three_and_three(1, 1), "evidence-label", &[5; 7]);
        let e = eval_rule(&runs, "evidence-label");
        assert_eq!(
            e.measure.as_deref(),
            Some("citing-sentence+uncited-sentence")
        );
        assert_eq!(
            (e.before.n, e.after.n, e.after.findings, e.after.new_units),
            (3, 3, Some(3), Some(300))
        );
        assert!(
            e.line()
                .contains("per 100 new citing-sentences+uncited-sentences "),
            "{}",
            e.line()
        );
        // Counted in uncited sentences alone, as uncited-claim is, such
        // intervals have no new units and drop out with their findings.
        let runs = with_uncited(three_and_three(1, 1), "uncited-claim", &[5; 7]);
        let e = eval_rule(&runs, "uncited-claim");
        assert_eq!((e.measure, e.unit), (None, Some(Unit::Run)));
        // A check that prints only one of the summed units, either one,
        // measures nothing for the rule.
        for drop in [0, 1] {
            let mut runs = with_uncited(three_and_three(1, 1), "evidence-label", &[5; 7]);
            for r in &mut runs {
                r.measures.remove(drop);
            }
            let e = eval_rule(&runs, "evidence-label");
            assert_eq!((e.measure, e.unit), (None, Some(Unit::Run)), "{drop}");
        }
    }

    #[test]
    fn summed_units_join_shared_keys_and_count_without_keys_on_either() {
        let required: BTreeSet<&str> = ["claims"].into();
        let choice = UnitChoice::of(&"claimcheck:evidence-label".parse().unwrap());
        let run = |citing: Option<&[&str]>, uncited: Option<&[&str]>, counts: (u64, u64)| {
            let mut r = run_with("2026-11-04T00:00:00Z", &[]);
            r.measures = vec![
                measure_item("citing-sentence", counts.0, citing),
                measure_item("uncited-sentence", counts.1, uncited),
            ];
            r
        };
        // One text cited in one place and uncited in another has one key in
        // both units: the counts add, the key counts once, and the uncited
        // copy is not new.
        let a = run(Some(&["aa"]), Some(&[]), (1, 0));
        let b = run(Some(&["aa"]), Some(&["aa"]), (1, 1));
        let (ma, mb) = (
            measured(&a, "claimcheck", choice, &required),
            measured(&b, "claimcheck", choice, &required),
        );
        let u = &mb["claims"];
        assert_eq!((u.unit, u.count), ("citing-sentence+uncited-sentence", 2));
        assert_eq!(u.keys.as_ref().map(BTreeSet::len), Some(1));
        assert_eq!(new_units(&ma, &mb), 0);
        // A record without keys makes the sum keyless, so new units are the
        // summed count's increase.
        let c = run(Some(&["aa", "bb"]), None, (2, 4));
        let mc = measured(&c, "claimcheck", choice, &required);
        assert_eq!(mc["claims"].keys, None);
        assert_eq!(new_units(&mb, &mc), 4);
    }

    #[test]
    fn the_unit_choice_ignores_record_order_and_keeps_keys_apart() {
        let required: BTreeSet<&str> = ["claims"].into();
        // A sentence that gained a citation moves from one unit to the other
        // with the same key; each unit keeps its own keys.
        let run = |citing: &[&str], uncited: &[&str], reversed: bool| {
            let mut r = run_with("2026-11-04T00:00:00Z", &[]);
            r.measures = vec![
                measure_item("citing-sentence", citing.len() as u64, Some(citing)),
                measure_item("uncited-sentence", uncited.len() as u64, Some(uncited)),
            ];
            if reversed {
                r.measures.reverse();
            }
            r
        };
        let (a, b) = (
            run(&["aa"], &["bb"], false),
            run(&["aa", "bb"], &["cc"], true),
        );
        // Summed, the units share no key, so a sentence that moved from one
        // to the other is not new.
        for (metric, new) in [
            ("claimcheck:uncited-claim", 1),
            ("claimcheck:source-text-missing", 1),
            ("claimcheck:evidence-label", 1),
        ] {
            let choice = UnitChoice::of(&metric.parse().unwrap());
            let (ma, mb) = (
                measured(&a, "claimcheck", choice, &required),
                measured(&b, "claimcheck", choice, &required),
            );
            assert_eq!(new_units(&ma, &mb), new, "{metric}");
        }
        // A tool without a unit of its own measures nothing in a run whose
        // check printed several units, whatever their order.
        let mut c = run(&["aa"], &["bb"], true);
        for m in &mut c.measures {
            m.measure.tool = "othertool".into();
        }
        let choice = UnitChoice::of(&"othertool:x".parse().unwrap());
        assert!(measured(&c, "othertool", choice, &required).is_empty());
        c.measures.pop();
        assert_eq!(
            measured(&c, "othertool", choice, &required)["claims"].unit,
            "uncited-sentence"
        );
    }

    #[test]
    fn a_missing_reviewed_run_is_named_beside_a_verdict() {
        let cfg = EvaluateConfig {
            min_sessions: 3,
            ..EvaluateConfig::default()
        };
        let mut l = lesson("claimcheck:source-text-missing", "2026-11-03");
        l.meta.reviewed = Some("gone.jsonl".into());
        let runs = three_and_three(10, 0);
        let e = evaluate(
            &l,
            &Inputs {
                runs: &runs,
                configured: &["claims"],
                findings: &[],
                agent_findings_read: false,
                sessions: Err("none"),
                settings: &cfg,
                commit_times: &|| None,
            },
            utc_date,
        );
        assert_eq!(e.verdict, Verdict::Improved);
        assert!(
            e.reason
                .as_deref()
                .is_some_and(|r| r.starts_with("the reviewed run `gone.jsonl` is not a stored")),
            "{:?}",
            e.reason
        );
    }

    #[test]
    fn rfc3339_adopted_separates_same_day_sessions_and_baseline_window() {
        let cfg = EvaluateConfig {
            min_sessions: 3,
            baseline_days: 1,
            ..EvaluateConfig::default()
        };
        let mut s = Vec::new();
        let mut f = Vec::new();
        // Outside 24h before-window relative to 2026-11-07T14:30:00Z.
        s.push(session(
            "claude",
            "main",
            "too-old",
            "2026-11-06T14:29:59Z",
            "",
        ));
        f.push(agent_finding("claude:too-old"));
        // Inside 24h before-window on the prior day and earlier the same day
        // (including non-Z offset 21:00+09:00 == 12:00Z).
        for (id, at) in [
            ("b0", "2026-11-06T14:30:00Z"),
            ("b1", "2026-11-07T08:00:00Z"),
            ("b2", "2026-11-07T21:00:00+09:00"),
            ("b3", "2026-11-07T14:29:59Z"),
        ] {
            s.push(session("claude", "main", id, at, ""));
            f.push(agent_finding(&format!("claude:{id}")));
        }
        // On or after adoption instant (exact boundary + afternoon + non-Z offset).
        for (id, at) in [
            ("a0", "2026-11-07T14:30:00Z"),
            ("a1", "2026-11-07T15:00:00Z"),
            ("a2", "2026-11-07T23:45:00+09:00"),
            ("a3", "2026-11-07T20:00:00Z"),
        ] {
            s.push(session("claude", "main", id, at, ""));
        }

        // With RFC 3339 adoption, same-day morning sessions are cleanly in `before`.
        let ts_lesson = lesson("agentprof:file-reread", "2026-11-07T14:30:00Z");
        let e = run_eval(&ts_lesson, &s, &f, &cfg);
        assert_eq!(e.before.n, 4);
        assert_eq!(e.after.n, 4);
        assert_eq!(e.before.positives, Some(4));
        assert_eq!(e.after.positives, Some(0));
        assert_eq!(e.verdict, Verdict::Improved);

        // Equivalent offset on `adopted` yields the exact same split.
        let offset_lesson = lesson("agentprof:file-reread", "2026-11-07T23:30:00+09:00");
        let e_offset = run_eval(&offset_lesson, &s, &f, &cfg);
        assert_eq!((e_offset.before.n, e_offset.after.n), (4, 4));
        assert_eq!(e_offset.verdict, Verdict::Improved);

        // Backwards compatibility: calendar date lumps all same-day sessions into `after`,
        // leaving only the 2 sessions on 2026-11-06 before adoption (< min 3).
        let date_lesson = lesson("agentprof:file-reread", "2026-11-07");
        let e_date = run_eval(&date_lesson, &s, &f, &cfg);
        assert_eq!(e_date.before.n, 2);
        assert_eq!(e_date.after.n, 7);
        assert_eq!(e_date.verdict, Verdict::Unmeasurable);
    }

    #[test]
    fn rfc3339_adopted_places_subagent_tree_by_root_start_and_handles_check_runs() {
        let cfg = EvaluateConfig {
            min_sessions: 1,
            baseline_days: 90,
            ..EvaluateConfig::default()
        };
        let s = vec![
            // Root starts before 14:30Z; subagent starts after 14:30Z -> tree is `before`.
            session("claude", "main", "r-before", "2026-11-07T10:00:00Z", ""),
            session(
                "claude",
                "subagent",
                "sub-after",
                "2026-11-07T16:00:00Z",
                r#","parent_id":"r-before""#,
            ),
            // Root starts after 14:30Z -> tree is `after`.
            session("claude", "main", "r-after", "2026-11-07T15:00:00Z", ""),
            session(
                "claude",
                "subagent",
                "sub2",
                "2026-11-07T15:05:00Z",
                r#","parent_id":"r-after""#,
            ),
        ];
        let f = vec![agent_finding("claude:sub-after")];
        let e = run_eval(
            &lesson("agentprof:file-reread", "2026-11-07T14:30:00Z"),
            &s,
            &f,
            &cfg,
        );
        // Both main and subagent strata have 1 before and 1 after.
        assert_eq!((e.before.n, e.after.n), (2, 2));
        assert_eq!(e.before.positives, Some(1));
        assert_eq!(e.after.positives, Some(0));

        // Same-day earlier commit before RFC 3339 adoption still gets replay advice.
        let mut runs = three_and_three(1, 1).split_off(3);
        runs[0].header.at = "2026-11-03T15:00:00Z".into();
        let commits: Vec<jiff::Timestamp> = vec![
            "2026-11-03T09:00:00Z".parse().unwrap(),
            "2026-11-03T15:00:00Z".parse().unwrap(),
        ];
        let cfg_runs = EvaluateConfig {
            min_sessions: 3,
            baseline_days: 90,
            ..EvaluateConfig::default()
        };
        let e_runs = evaluate(
            &lesson("claimcheck:source-text-missing", "2026-11-03T14:00:00Z"),
            &Inputs {
                runs: &runs,
                configured: &["claims"],
                findings: &[],
                agent_findings_read: false,
                sessions: Err("none"),
                settings: &cfg_runs,
                commit_times: &|| Some(&commits),
            },
            utc_date,
        );
        assert!(
            e_runs
                .reason
                .as_deref()
                .unwrap()
                .contains("can replay commits before adoption"),
            "{:?}",
            e_runs.reason
        );
    }

    #[test]
    fn post_adoption_bound_evaluates_day1_session_field_without_baseline() {
        let cfg = EvaluateConfig {
            min_sessions: 3,
            ..EvaluateConfig::default()
        };
        let mut l = lesson("agentprof:session.rereads", "2026-11-07T09:00:00Z");
        l.meta.bound = Some(Bound {
            max_median: Some(2.0),
            max_mean: Some(3.0),
            ..Bound::default()
        });

        // 0 post-adoption sessions: collecting, NOT unmeasurable.
        let e0 = run_eval(&l, &[], &[], &cfg);
        assert_eq!(e0.method, Some(Method::PostAdoptionBound));
        assert_eq!(e0.verdict, Verdict::Collecting);
        assert!(
            e0.reason
                .as_deref()
                .unwrap()
                .contains("0 of 3 session groups after adoption"),
            "{:?}",
            e0.reason
        );

        // Fewer than min_sessions: stays collecting even if early values exceed bound.
        let early = vec![
            session(
                "claude",
                "main",
                "s1",
                "2026-11-07T10:00:00Z",
                r#","rereads":10"#,
            ),
            session(
                "claude",
                "main",
                "s2",
                "2026-11-07T11:00:00Z",
                r#","rereads":10"#,
            ),
        ];
        let e2 = run_eval(&l, &early, &[], &cfg);
        assert_eq!(e2.verdict, Verdict::Collecting);
        assert_eq!(e2.after.n, 2);

        // Multi-session subagent trees count by group against min_sessions.
        let clustered = vec![
            session(
                "claude",
                "main",
                "r1",
                "2026-11-07T10:00:00Z",
                r#","rereads":1"#,
            ),
            session(
                "claude",
                "subagent",
                "sub1",
                "2026-11-07T10:05:00Z",
                r#","parent_id":"r1","rereads":1"#,
            ),
            session(
                "claude",
                "subagent",
                "sub2",
                "2026-11-07T10:10:00Z",
                r#","parent_id":"r1","rereads":1"#,
            ),
        ];
        // 3 sessions in 2 strata/groups (1 main group + 1 subagent tree group) < 3.
        let ec = run_eval(&l, &clustered, &[], &cfg);
        assert_eq!(ec.after.n, 2);
        assert_eq!(ec.after.sessions, Some(3));
        assert_eq!(ec.verdict, Verdict::Collecting);

        // Exact boundary equality passes (within bound, inconclusive, no signal spam).
        let ok = vec![
            session(
                "claude",
                "main",
                "s1",
                "2026-11-07T10:00:00Z",
                r#","rereads":2"#,
            ),
            session(
                "claude",
                "main",
                "s2",
                "2026-11-07T11:00:00Z",
                r#","rereads":2"#,
            ),
            session(
                "claude",
                "main",
                "s3",
                "2026-11-07T12:00:00Z",
                r#","rereads":5"#,
            ),
        ];
        let e_ok = run_eval(&l, &ok, &[], &cfg);
        assert_eq!(e_ok.verdict, Verdict::Inconclusive);
        assert_eq!(e_ok.after.median, Some(2.0));
        assert_eq!(e_ok.after.mean, Some(3.0));
        assert_eq!(e_ok.excluded, 0);
        assert!(
            e_ok.reason
                .as_deref()
                .unwrap()
                .contains("within post-adoption bound"),
            "{:?}",
            e_ok.reason
        );
        let line = e_ok.line();
        assert!(
            line.contains("median 2, mean 3 (n 3 session groups from 3 sessions)"),
            "{line}"
        );

        // Breaching the bound produces Verdict::Worse and names each breach.
        let bad = vec![
            session(
                "claude",
                "main",
                "s1",
                "2026-11-07T10:00:00Z",
                r#","rereads":3"#,
            ),
            session(
                "claude",
                "main",
                "s2",
                "2026-11-07T11:00:00Z",
                r#","rereads":4"#,
            ),
            session(
                "claude",
                "main",
                "s3",
                "2026-11-07T12:00:00Z",
                r#","rereads":5"#,
            ),
        ];
        let e_bad = run_eval(&l, &bad, &[], &cfg);
        assert_eq!(e_bad.verdict, Verdict::Worse);
        assert!(
            e_bad
                .reason
                .as_deref()
                .unwrap()
                .contains("median 4 > 2, mean 4 > 3"),
            "{:?}",
            e_bad.reason
        );

        // Lower bounds (e.g. cache hit ratio) catch drops below the SLA floor.
        let mut floor = lesson("agentprof:session.cache_hit", "2026-11-07T09:00:00Z");
        floor.meta.bound = Some(Bound {
            min_median: Some(0.8),
            min_mean: Some(0.75),
            ..Bound::default()
        });
        let low = vec![
            session(
                "claude",
                "main",
                "s1",
                "2026-11-07T10:00:00Z",
                r#","cache_hit":0.5"#,
            ),
            session(
                "claude",
                "main",
                "s2",
                "2026-11-07T11:00:00Z",
                r#","cache_hit":0.6"#,
            ),
            session(
                "claude",
                "main",
                "s3",
                "2026-11-07T12:00:00Z",
                r#","cache_hit":0.7"#,
            ),
        ];
        let e_low = run_eval(&floor, &low, &[], &cfg);
        assert_eq!(e_low.verdict, Verdict::Worse);
        assert!(
            e_low
                .reason
                .as_deref()
                .unwrap()
                .contains("median 0.60 < 0.80, mean 0.60 < 0.75"),
            "{:?}",
            e_low.reason
        );

        // Missing numeric field on post-adoption sessions is unmeasurable.
        let missing_field = vec![session("claude", "main", "s1", "2026-11-07T10:00:00Z", "")];
        let e_missing = run_eval(&l, &missing_field, &[], &cfg);
        assert_eq!(e_missing.verdict, Verdict::Unmeasurable);
        assert!(
            e_missing
                .reason
                .as_deref()
                .unwrap()
                .contains("no session has a numeric `rereads`"),
            "{:?}",
            e_missing.reason
        );

        // Near-integer breach does not print contradictory `mean 2.00 > 2`.
        let near = vec![
            session(
                "claude",
                "main",
                "s1",
                "2026-11-07T10:00:00Z",
                r#","rereads":2"#,
            ),
            session(
                "claude",
                "main",
                "s2",
                "2026-11-07T11:00:00Z",
                r#","rereads":2"#,
            ),
            session(
                "claude",
                "main",
                "s3",
                "2026-11-07T12:00:00Z",
                r#","rereads":2.003"#,
            ),
        ];
        let mut near_lesson = lesson("agentprof:session.rereads", "2026-11-07T09:00:00Z");
        near_lesson.meta.bound = Some(Bound {
            max_mean: Some(2.0),
            ..Bound::default()
        });
        let e_near = run_eval(&near_lesson, &near, &[], &cfg);
        assert_eq!(e_near.verdict, Verdict::Worse);
        assert!(
            e_near.reason.as_deref().unwrap().contains("mean 2.001 > 2"),
            "{:?}",
            e_near.reason
        );

        // JSON round-trip preserves `method: "post-adoption-bound"` and `bound`.
        let json = serde_json::to_string(&e_bad).unwrap();
        assert!(json.contains(r#""method":"post-adoption-bound""#), "{json}");
        assert!(json.contains(r#""max_median":2.0"#), "{json}");
        let round: Evaluation = serde_json::from_str(&json).unwrap();
        assert_eq!(round, e_bad);
    }

    #[test]
    fn post_adoption_bound_on_finding_rule_and_check_run_guard() {
        let cfg = EvaluateConfig {
            min_sessions: 4,
            ..EvaluateConfig::default()
        };
        let mut l = lesson("agentprof:file-reread", "2026-11-07T09:00:00Z");
        l.meta.bound = Some(Bound {
            max_rate: Some(0.1),
            ..Bound::default()
        });
        // 1 session before adoption (< min_sessions), 4 after, 0 findings anywhere.
        let s = vec![
            session("claude", "main", "b0", "2026-11-07T08:00:00Z", ""),
            session("claude", "main", "a0", "2026-11-07T10:00:00Z", ""),
            session("claude", "main", "a1", "2026-11-07T11:00:00Z", ""),
            session("claude", "main", "a2", "2026-11-07T12:00:00Z", ""),
            session("claude", "main", "a3", "2026-11-07T13:00:00Z", ""),
        ];
        // Clean Day-1 repo with empty findings passes the rate bound instead of
        // being marked unmeasurable.
        let e_clean = run_eval(&l, &s, &[], &cfg);
        assert_eq!(e_clean.method, Some(Method::PostAdoptionBound));
        assert_eq!(e_clean.verdict, Verdict::Inconclusive);
        assert_eq!(e_clean.before.n, 1);
        assert_eq!(e_clean.after.n, 4);
        assert_eq!(e_clean.after.rate, Some(0.0));

        // One flagged post-adoption session gives 25% > 10% -> Worse.
        let f = vec![agent_finding("claude:a2")];
        let e_breach = run_eval(&l, &s, &f, &cfg);
        assert_eq!(e_breach.verdict, Verdict::Worse);
        assert!(
            e_breach
                .reason
                .as_deref()
                .unwrap()
                .contains("rate 25.0% > 10.0%"),
            "{:?}",
            e_breach.reason
        );

        // Without a readable agent_findings file, or with a mistyped/check tool that has
        // never reported a finding, a rate bound is unmeasurable instead of passing at 0%.
        let e_unread = evaluate(
            &l,
            &Inputs {
                runs: &[],
                configured: &[],
                findings: &[],
                agent_findings_read: false,
                sessions: Ok(&s),
                settings: &cfg,
                commit_times: &|| None,
            },
            utc_date,
        );
        assert_eq!(e_unread.verdict, Verdict::Unmeasurable);

        let mut typo_tool = lesson("claimcheck:never-fired", "2026-11-07T09:00:00Z");
        typo_tool.meta.bound = Some(Bound {
            max_rate: Some(0.1),
            ..Bound::default()
        });
        let e_typo = run_eval(&typo_tool, &s, &[], &cfg);
        assert_eq!(e_typo.verdict, Verdict::Unmeasurable);

        // Declaring a bound on a check-run metric reports a clear unmeasurable error.
        let mut check_lesson = lesson("claimcheck:source-text-missing", "2026-11-03");
        check_lesson.meta.bound = Some(Bound {
            max_rate: Some(0.1),
            ..Bound::default()
        });
        let runs = three_and_three(1, 1);
        let e_check = evaluate(
            &check_lesson,
            &Inputs {
                runs: &runs,
                configured: &["claims"],
                findings: &[],
                agent_findings_read: false,
                sessions: Err("none"),
                settings: &cfg,
                commit_times: &|| None,
            },
            utc_date,
        );
        assert_eq!(e_check.verdict, Verdict::Unmeasurable);
        assert!(
            e_check
                .reason
                .as_deref()
                .unwrap()
                .contains("apply only to agent-session metrics"),
            "{:?}",
            e_check.reason
        );
    }

    fn custom_check_run(at: &str, check: &str, tool: &str, rule: &str, subjects: &[&str]) -> Run {
        let findings: Vec<Finding> = subjects
            .iter()
            .enumerate()
            .map(|(i, subject)| {
                let mut f = Finding::lab(rule, Severity::Warn, subject, format!("msg {i}"));
                f.tool = tool.into();
                f
            })
            .collect();
        let fps = finding::fingerprints(&findings);
        let items: Vec<Item> = findings
            .into_iter()
            .zip(fps)
            .map(|(finding, fingerprint)| Item {
                schema: ITEM_SCHEMA.into(),
                check: check.into(),
                fingerprint,
                finding,
            })
            .collect();
        Run {
            path: format!("{at}.jsonl").into(),
            header: RunHeader {
                schema: RUN_SCHEMA.into(),
                at: at.into(),
                commit: None,
                dirty: None,
                replayed: false,
                checks: vec![CheckOutcome {
                    name: check.into(),
                    command: vec![],
                    exit: Some(0),
                    status: "ok".into(),
                    findings: items.len(),
                    unparsed: 0,
                    duration_ms: 0,
                    version: None,
                    uncommitted_inputs: Vec::new(),
                }],
            },
            items,
            measures: Vec::new(),
        }
    }

    #[test]
    fn check_run_with_other_agentprof_rule_does_not_hijack_session_rules() {
        let cfg = EvaluateConfig {
            min_sessions: 4,
            ..EvaluateConfig::default()
        };
        let mut s = Vec::new();
        let mut f = Vec::new();
        for i in 0..8 {
            let id = format!("b{i}");
            s.push(session(
                "antigravity",
                "main",
                &id,
                "2026-10-15T12:00:00Z",
                "",
            ));
            let mut finding = Finding::lab(
                "tool-error-streak",
                Severity::Warn,
                &format!("antigravity:{id}"),
                "repeated tool error".into(),
            );
            finding.tool = "agentprof".into();
            f.push(finding);
        }
        for i in 0..8 {
            let id = format!("a{i}");
            s.push(session(
                "antigravity",
                "main",
                &id,
                "2026-11-05T12:00:00Z",
                "",
            ));
        }

        // Case 1: `loop-a-sla` emits `(tool="agentprof", rule="session.tools.run_command.errors")`.
        let runs_with_session_rule = vec![
            custom_check_run(
                "2026-11-02T00:00:00Z",
                "loop-a-sla",
                "agentprof",
                "session.tools.run_command.errors",
                &["antigravity:b0"],
            ),
            custom_check_run(
                "2026-11-04T00:00:00Z",
                "loop-a-sla",
                "agentprof",
                "session.tools.run_command.errors",
                &["antigravity:a0"],
            ),
        ];
        let l = lesson("agentprof:tool-error-streak", "2026-11-01");
        let e = evaluate(
            &l,
            &Inputs {
                runs: &runs_with_session_rule,
                configured: &["loop-a-sla"],
                findings: &f,
                agent_findings_read: true,
                sessions: Ok(&s),
                settings: &cfg,
                commit_times: &|| None,
            },
            utc_date,
        );
        assert_eq!(e.unit, Some(Unit::SessionGroup), "{e:?}");
        assert_eq!(e.method, Some(Method::StratifiedHypergeometric), "{e:?}");
        assert_eq!((e.before.n, e.before.positives), (8, Some(8)), "{e:?}");
        assert_eq!((e.after.n, e.after.positives), (8, Some(0)), "{e:?}");
        assert_eq!(e.verdict, Verdict::Improved, "{e:?}");

        // Case 2: `loop-a-sla` emits a non-`session.*` agentprof rule (`custom-sla-rule`),
        // which still must not hijack `agentprof:tool-error-streak`.
        let runs_with_other_rule = vec![custom_check_run(
            "2026-11-04T00:00:00Z",
            "loop-a-sla",
            "agentprof",
            "custom-sla-rule",
            &["antigravity:a0"],
        )];
        let e_other = evaluate(
            &l,
            &Inputs {
                runs: &runs_with_other_rule,
                configured: &["loop-a-sla"],
                findings: &f,
                agent_findings_read: true,
                sessions: Ok(&s),
                settings: &cfg,
                commit_times: &|| None,
            },
            utc_date,
        );
        assert_eq!(e_other.unit, Some(Unit::SessionGroup), "{e_other:?}");
        assert_eq!(e_other.verdict, Verdict::Improved, "{e_other:?}");

        // Case 3: Day-1 post-adoption rate bound on `agentprof:tool-error-streak` with
        // empty findings still routes to `sessions()` instead of being rejected as a
        // check-run metric, both when the check emits a `session.*` rule and when it
        // emits a different non-`session.*` rule (non-empty `required`).
        let mut bounded = lesson("agentprof:tool-error-streak", "2026-11-01");
        bounded.meta.bound = Some(Bound {
            max_rate: Some(0.1),
            ..Bound::default()
        });
        for runs in [&runs_with_session_rule, &runs_with_other_rule] {
            let e_bound = evaluate(
                &bounded,
                &Inputs {
                    runs,
                    configured: &["loop-a-sla"],
                    findings: &[],
                    agent_findings_read: true,
                    sessions: Ok(&s),
                    settings: &cfg,
                    commit_times: &|| None,
                },
                utc_date,
            );
            assert_eq!(
                e_bound.method,
                Some(Method::PostAdoptionBound),
                "{e_bound:?}"
            );
            assert_eq!(e_bound.verdict, Verdict::Inconclusive, "{e_bound:?}");
            assert_eq!(e_bound.after.rate, Some(0.0), "{e_bound:?}");
        }

        // Case 4: Bounded `agentprof` lesson with unreadable agent-session inputs is
        // not misclassified as a check-run metric when a check reported another rule.
        let e_unread = evaluate(
            &bounded,
            &Inputs {
                runs: &runs_with_other_rule,
                configured: &["loop-a-sla"],
                findings: &[],
                agent_findings_read: false,
                sessions: Ok(&s),
                settings: &cfg,
                commit_times: &|| None,
            },
            utc_date,
        );
        assert_eq!(e_unread.verdict, Verdict::Unmeasurable, "{e_unread:?}");
        assert_eq!(
            e_unread.reason.as_deref(),
            Some("no configured check or agent session has reported a `agentprof` finding"),
            "{e_unread:?}"
        );

        let e_no_sessions = evaluate(
            &bounded,
            &Inputs {
                runs: &runs_with_other_rule,
                configured: &["loop-a-sla"],
                findings: &[],
                agent_findings_read: true,
                sessions: Err("sessions.jsonl: not found"),
                settings: &cfg,
                commit_times: &|| None,
            },
            utc_date,
        );
        assert_eq!(
            e_no_sessions.verdict,
            Verdict::Unmeasurable,
            "{e_no_sessions:?}"
        );
        assert_eq!(
            e_no_sessions.reason.as_deref(),
            Some("sessions file unreadable: sessions.jsonl: not found"),
            "{e_no_sessions:?}"
        );
    }

    #[test]
    fn check_run_reporting_exact_tool_and_rule_still_routes_to_check_runs() {
        let cfg = EvaluateConfig {
            min_sessions: 2,
            ..EvaluateConfig::default()
        };
        let s = vec![
            session("antigravity", "main", "b0", "2026-10-15T12:00:00Z", ""),
            session("antigravity", "main", "a0", "2026-11-05T12:00:00Z", ""),
        ];
        let mut agent_f = Finding::lab(
            "tool-error-streak",
            Severity::Warn,
            "antigravity:b0",
            "repeated tool error".into(),
        );
        agent_f.tool = "agentprof".into();

        // `custom-check` emits the exact `(agentprof, custom-sla-rule)`; `loop-a-sla`
        // only emitted a `session.*` finding and did not run in `custom-check`'s runs.
        let runs = vec![
            custom_check_run(
                "2026-11-02T00:00:00Z",
                "loop-a-sla",
                "agentprof",
                "session.tools.run_command.errors",
                &["antigravity:b0"],
            ),
            custom_check_run(
                "2026-11-03T00:00:00Z",
                "custom-check",
                "agentprof",
                "custom-sla-rule",
                &["s1"],
            ),
            custom_check_run(
                "2026-11-04T00:00:00Z",
                "custom-check",
                "agentprof",
                "custom-sla-rule",
                &["s1", "s2"],
            ),
        ];

        let l = lesson("agentprof:custom-sla-rule", "2026-11-03");
        let e = evaluate(
            &l,
            &Inputs {
                runs: &runs,
                configured: &["loop-a-sla", "custom-check"],
                findings: &[agent_f.clone()],
                agent_findings_read: true,
                sessions: Ok(&s),
                settings: &cfg,
                commit_times: &|| None,
            },
            utc_date,
        );
        assert_eq!(e.unit, Some(Unit::Run), "{e:?}");
        assert_eq!(e.method, Some(Method::Descriptive), "{e:?}");
        assert_eq!(e.verdict, Verdict::Collecting, "{e:?}");
        assert_eq!(e.after.n, 2, "{e:?}");
        assert_eq!(e.introduced.as_ref().map(|i| i.count), Some(1), "{e:?}");

        // Post-adoption bounds are still rejected when a check reports the exact `(tool, rule)`.
        let mut bounded = l;
        bounded.meta.bound = Some(Bound {
            max_rate: Some(0.1),
            ..Bound::default()
        });
        let e_bound = evaluate(
            &bounded,
            &Inputs {
                runs: &runs,
                configured: &["loop-a-sla", "custom-check"],
                findings: &[agent_f],
                agent_findings_read: true,
                sessions: Ok(&s),
                settings: &cfg,
                commit_times: &|| None,
            },
            utc_date,
        );
        assert_eq!(e_bound.verdict, Verdict::Unmeasurable, "{e_bound:?}");
        assert!(
            e_bound
                .reason
                .as_deref()
                .unwrap()
                .contains("apply only to agent-session metrics"),
            "{e_bound:?}"
        );
    }
}
