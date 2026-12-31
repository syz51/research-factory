//! The lessons ledger: one Markdown file per lesson with YAML frontmatter.
//!
//! A lesson records something that went well (`good`) or badly (`bad`), the
//! practice that follows from it, the evidence, and optionally the finding rule
//! whose frequency shows whether the practice works. Lessons move through
//! `observed → proposed → adopted → verified`, or to `retired`; every change is
//! appended to the file's History section.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// A practice that worked and should be kept.
    Good,
    /// A failure or waste to avoid.
    Bad,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, clap::ValueEnum,
)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// Seen at least once; not yet assessed.
    Observed,
    /// Assessed and worth adopting; not yet in the workflow.
    Proposed,
    /// In the workflow; `lab brief` shows its rule to every session.
    Adopted,
    /// Adopted, and later evidence showed it helps.
    Verified,
    /// No longer applies, or did not help.
    Retired,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Observed => "observed",
            Self::Proposed => "proposed",
            Self::Adopted => "adopted",
            Self::Verified => "verified",
            Self::Retired => "retired",
        }
    }

    /// Whether the rule is part of the current workflow.
    pub fn active(self) -> bool {
        matches!(self, Self::Adopted | Self::Verified)
    }
}

/// The finding rule whose frequency measures a lesson.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Metric {
    pub tool: String,
    pub rule: String,
}

impl std::str::FromStr for Metric {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s.split_once(':') {
            Some((tool, rule)) if !tool.is_empty() && !rule.is_empty() => Ok(Self {
                tool: tool.into(),
                rule: rule.into(),
            }),
            _ => Err(format!("metric must be `tool:rule`, got `{s}`")),
        }
    }
}

/// When a lesson was adopted: a calendar date (`YYYY-MM-DD`, project time zone)
/// or an RFC 3339 instant (`jiff::Timestamp`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdoptedAt {
    Date(jiff::civil::Date),
    Timestamp(jiff::Timestamp),
}

impl AdoptedAt {
    /// Parses either `YYYY-MM-DD` or an RFC 3339 timestamp (offset required).
    pub fn parse(s: &str) -> Option<Self> {
        if valid_date(s) {
            return s.parse::<jiff::civil::Date>().ok().map(Self::Date);
        }
        if s.contains('[') {
            return None;
        }
        s.parse::<jiff::Timestamp>().ok().map(Self::Timestamp)
    }

    /// The adoption calendar date in `tz`.
    pub fn date_in(self, tz: &jiff::tz::TimeZone) -> jiff::civil::Date {
        match self {
            Self::Date(d) => d,
            Self::Timestamp(t) => t.to_zoned_datetime(tz.clone()).date(),
        }
    }
}

/// Optional declarative post-adoption SLA bounds on an agent-session metric.
///
/// Evaluated over post-adoption session groups once at least `min_sessions`
/// groups exist, without requiring a pre-adoption baseline.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bound {
    /// Upper bound on the post-adoption session median (`session.<field>` only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_median: Option<f64>,
    /// Lower bound on the post-adoption session median (`session.<field>` only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_median: Option<f64>,
    /// Upper bound on the post-adoption session mean (`session.<field>` only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_mean: Option<f64>,
    /// Lower bound on the post-adoption session mean (`session.<field>` only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_mean: Option<f64>,
    /// Upper bound on the post-adoption share of sessions with the finding (0..=1; finding rules only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_rate: Option<f64>,
    /// Lower bound on the post-adoption share of sessions with the finding (0..=1; finding rules only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_rate: Option<f64>,
}

impl Bound {
    /// Validates the bound values and their compatibility with `metric`.
    pub fn validate(&self, metric: Option<&Metric>) -> Result<(), String> {
        let Some(metric) = metric else {
            return Err("`bound` needs `metric`".into());
        };
        let is_session_field = metric.rule.starts_with(crate::evaluate::SESSION_FIELD);
        self.validate_for_kind(is_session_field)
    }

    /// Validates the bound values for either a numeric `session.<field>` metric
    /// (`is_session_field = true`) or a finding-rule metric (`false`).
    pub fn validate_for_kind(&self, is_session_field: bool) -> Result<(), String> {
        let fields = [
            ("max_median", self.max_median),
            ("min_median", self.min_median),
            ("max_mean", self.max_mean),
            ("min_mean", self.min_mean),
            ("max_rate", self.max_rate),
            ("min_rate", self.min_rate),
        ];
        if fields.iter().all(|(_, v)| v.is_none()) {
            return Err(
                "`bound` must set at least one limit (`max_median`, `min_median`, `max_mean`, \
                 `min_mean`, `max_rate`, `min_rate`)"
                    .into(),
            );
        }
        for (name, value) in fields {
            if let Some(v) = value
                && !v.is_finite()
            {
                return Err(format!("`bound.{name}` must be a finite number, got `{v}`"));
            }
        }
        let has_numeric = self.max_median.is_some()
            || self.min_median.is_some()
            || self.max_mean.is_some()
            || self.min_mean.is_some();
        let has_rate = self.max_rate.is_some() || self.min_rate.is_some();
        if is_session_field {
            if has_rate {
                return Err(
                    "`bound.max_rate`/`min_rate` applies to finding rules, not `session.<field>` \
                     metrics; use `max_median`/`min_median`/`max_mean`/`min_mean`"
                        .into(),
                );
            }
            if let (Some(lo), Some(hi)) = (self.min_median, self.max_median)
                && lo > hi
            {
                return Err(format!(
                    "`bound.min_median` ({lo}) must be at most `max_median` ({hi})"
                ));
            }
            if let (Some(lo), Some(hi)) = (self.min_mean, self.max_mean)
                && lo > hi
            {
                return Err(format!(
                    "`bound.min_mean` ({lo}) must be at most `max_mean` ({hi})"
                ));
            }
        } else {
            if has_numeric {
                return Err("`bound` on a finding rule only supports `max_rate`/`min_rate`".into());
            }
            for (name, value) in [("max_rate", self.max_rate), ("min_rate", self.min_rate)] {
                if let Some(v) = value
                    && !(0.0..=1.0).contains(&v)
                {
                    return Err(format!("`bound.{name}` must be between 0 and 1, got `{v}`"));
                }
            }
            if let (Some(lo), Some(hi)) = (self.min_rate, self.max_rate)
                && lo > hi
            {
                return Err(format!(
                    "`bound.min_rate` ({lo}) must be at most `max_rate` ({hi})"
                ));
            }
        }
        Ok(())
    }

    /// Human-readable summary of all declared limits, e.g. `median <= 2, mean <= 4.5`.
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        if let Some(v) = self.min_median {
            parts.push(format!("median >= {}", fmt_num(v)));
        }
        if let Some(v) = self.max_median {
            parts.push(format!("median <= {}", fmt_num(v)));
        }
        if let Some(v) = self.min_mean {
            parts.push(format!("mean >= {}", fmt_num(v)));
        }
        if let Some(v) = self.max_mean {
            parts.push(format!("mean <= {}", fmt_num(v)));
        }
        if let Some(v) = self.min_rate {
            parts.push(format!("rate >= {}", fmt_pct(v)));
        }
        if let Some(v) = self.max_rate {
            parts.push(format!("rate <= {}", fmt_pct(v)));
        }
        parts.join(", ")
    }
}

fn fmt_num(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{v:.0}")
    } else {
        format!("{v}")
    }
}

fn fmt_pct(v: f64) -> String {
    let pct = v * 100.0;
    let rounded = (pct * 10.0).round() / 10.0;
    if (pct - rounded).abs() < 1e-9 {
        format!("{pct:.1}%")
    } else {
        format!("{pct}%")
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Meta {
    pub id: String,
    pub title: String,
    pub kind: Kind,
    pub status: Status,
    /// What the lesson changes: workflow, tool, instruction, experiment, writing, ...
    pub scope: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// The practice, as one imperative sentence an agent can follow.
    pub rule: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metric: Option<Metric>,
    /// Optional post-adoption SLA bounds on an agent-session metric.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound: Option<Bound>,
    pub created: String,
    pub updated: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adopted: Option<String>,
    /// Check-run lessons: the file name of the stored check run whose
    /// introduced findings were reviewed; `lab evaluate` counts introduced
    /// findings from that run on. Cleared when the lesson is adopted again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed: Option<String>,
    /// Pointers: `path:line`, session ids, finding fingerprints, URLs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Lesson {
    pub path: PathBuf,
    pub meta: Meta,
    pub body: String,
}

pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

fn valid_date(s: &str) -> bool {
    s.len() == 10 && s.parse::<jiff::civil::Date>().is_ok()
}

impl Lesson {
    pub fn parse(path: &Path, text: &str) -> Result<Self, String> {
        let where_ = path.display();
        let rest = text
            .strip_prefix("---\n")
            .ok_or_else(|| format!("{where_}: missing YAML frontmatter"))?;
        let end = rest
            .find("\n---\n")
            .ok_or_else(|| format!("{where_}: unterminated frontmatter"))?;
        let meta: Meta =
            yaml_serde::from_str(&rest[..end]).map_err(|e| format!("{where_}: {e}"))?;
        let body = rest[end + 5..].to_string();
        let lesson = Self {
            path: path.to_path_buf(),
            meta,
            body,
        };
        lesson.validate()?;
        Ok(lesson)
    }

    fn validate(&self) -> Result<(), String> {
        let m = &self.meta;
        let where_ = self.path.display();
        let stem = self.path.file_stem().map(|s| s.to_string_lossy());
        if !valid_id(&m.id) {
            return Err(format!(
                "{where_}: id `{}` must be lowercase-hyphenated",
                m.id
            ));
        }
        if stem.as_deref() != Some(m.id.as_str()) {
            return Err(format!("{where_}: id `{}` must match the file name", m.id));
        }
        for (field, value) in [("title", &m.title), ("rule", &m.rule), ("scope", &m.scope)] {
            if value.trim().is_empty() {
                return Err(format!("{where_}: `{field}` must not be empty"));
            }
        }
        for (field, value) in [("created", &m.created), ("updated", &m.updated)] {
            if !valid_date(value) {
                return Err(format!(
                    "{where_}: `{field}` must be YYYY-MM-DD, got `{value}`"
                ));
            }
        }
        if let Some(v) = &m.adopted
            && AdoptedAt::parse(v).is_none()
        {
            return Err(format!(
                "{where_}: `adopted` must be YYYY-MM-DD or an RFC 3339 timestamp, got `{v}`"
            ));
        }
        if let Some(bound) = &m.bound {
            bound
                .validate(m.metric.as_ref())
                .map_err(|e| format!("{where_}: {e}"))?;
        }
        if let Some(r) = &m.reviewed
            && (!r.ends_with(".jsonl") || r.contains(['/', '\\']))
        {
            return Err(format!(
                "{where_}: `reviewed` must be a check run's file name, got `{r}`"
            ));
        }
        if m.status.active() && m.adopted.is_none() {
            return Err(format!(
                "{where_}: an {} lesson needs `adopted`",
                m.status.as_str()
            ));
        }
        Ok(())
    }

    pub fn render(&self) -> Result<String, String> {
        let yaml = yaml_serde::to_string(&self.meta).map_err(|e| e.to_string())?;
        Ok(format!("---\n{yaml}---\n{}", self.body))
    }

    /// Changes the status, stamps the dates, and appends a History line.
    /// When transitioning into `adopted` from a non-active status, `adopted`
    /// overrides the default calendar `date` (accepting `YYYY-MM-DD` or RFC 3339).
    pub fn transition(
        &mut self,
        to: Status,
        note: &str,
        date: &str,
        adopted: Option<&str>,
    ) -> Result<(), String> {
        if note.trim().is_empty() {
            return Err("a status change needs a note saying why".into());
        }
        let from = self.meta.status;
        if from == to {
            return Err(format!("`{}` is already {}", self.meta.id, to.as_str()));
        }
        if to == Status::Verified && !from.active() {
            return Err("only an adopted lesson can be verified".into());
        }
        if adopted.is_some() && (to != Status::Adopted || from.active()) {
            return Err(
                "`adopted` can only be set when adopting a lesson from a non-active status".into(),
            );
        }
        if !valid_date(date) {
            return Err(format!("`updated` must be YYYY-MM-DD, got `{date}`"));
        }
        if let Some(a) = adopted
            && AdoptedAt::parse(a).is_none()
        {
            return Err(format!(
                "`adopted` must be YYYY-MM-DD or an RFC 3339 timestamp, got `{a}`"
            ));
        }
        // Status moves forward. Two moves back are allowed: a retired lesson
        // reopens at any status, and a verified lesson returns to adopted when
        // later evidence no longer shows it helps. Any other way back goes
        // through `retired`, so the history says the lesson was given up.
        let back = to < from
            && from != Status::Retired
            && !(from == Status::Verified && to == Status::Adopted);
        if back {
            return Err(format!(
                "`{}` cannot move back from {} to {}; retire it, then reopen it at {}",
                self.meta.id,
                from.as_str(),
                to.as_str(),
                to.as_str()
            ));
        }
        self.meta.status = to;
        self.meta.updated = date.into();
        // Adoption starts the period `lab evaluate` measures, so a lesson that
        // is adopted again after being retired gets the new date. Moving back
        // from verified to adopted keeps it.
        if to == Status::Adopted && !from.active() {
            self.meta.adopted = Some(adopted.unwrap_or(date).into());
            self.meta.reviewed = None;
        }
        self.append_history(&format!(
            "{date}: {} → {}. {}",
            from.as_str(),
            to.as_str(),
            note.trim()
        ));
        self.validate()
    }

    /// Whether this lesson can take a review with this note.
    pub fn reviewable(&self, note: &str) -> Result<(), String> {
        if note.trim().is_empty() {
            return Err("a review needs a note saying what was found".into());
        }
        if !self.meta.status.active() {
            return Err(format!(
                "`{}` is {}; only an adopted or verified lesson is reviewed",
                self.meta.id,
                self.meta.status.as_str()
            ));
        }
        Ok(())
    }

    /// Records that the introduced findings up to the stored check run named
    /// `run` were reviewed, and appends a History line.
    pub fn review(
        &mut self,
        run: &str,
        summary: &str,
        note: &str,
        date: &str,
    ) -> Result<(), String> {
        self.reviewable(note)?;
        self.meta.reviewed = Some(run.into());
        self.meta.updated = date.into();
        self.append_history(&format!("{date}: reviewed {summary}. {}", note.trim()));
        self.validate()
    }

    fn append_history(&mut self, line: &str) {
        if !self.body.contains("\n## History\n") && !self.body.starts_with("## History\n") {
            if !self.body.ends_with('\n') && !self.body.is_empty() {
                self.body.push('\n');
            }
            self.body.push_str("\n## History\n\n");
        } else if !self.body.ends_with('\n') {
            self.body.push('\n');
        }
        let _ = writeln!(self.body, "- {line}");
    }
}

/// Loads every `*.md` lesson except `README.md`. A missing directory is empty.
pub fn load(dir: &Path) -> Result<Vec<Lesson>, String> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", dir.display())),
    };
    let mut paths = Vec::new();
    for entry in entries {
        let p = entry.map_err(|e| format!("{}: {e}", dir.display()))?.path();
        if p.extension().is_some_and(|x| x == "md")
            && p.file_name().is_some_and(|n| n != "README.md")
        {
            paths.push(p);
        }
    }
    paths.sort();
    let mut lessons = Vec::new();
    let mut errors = Vec::new();
    for path in paths {
        match std::fs::read_to_string(&path)
            .map_err(|e| format!("{}: {e}", path.display()))
            .and_then(|text| Lesson::parse(&path, &text))
        {
            Ok(lesson) => lessons.push(lesson),
            Err(e) => errors.push(e),
        }
    }
    if errors.is_empty() {
        Ok(lessons)
    } else {
        Err(errors.join("\n"))
    }
}

/// Writes a new lesson file; never overwrites.
pub fn create(dir: &Path, meta: Meta, body: &str) -> Result<PathBuf, String> {
    if !valid_id(&meta.id) {
        return Err(format!("id `{}` must be lowercase-hyphenated", meta.id));
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = dir.join(format!("{}.md", meta.id));
    let mut lesson = Lesson {
        path: path.clone(),
        meta,
        body: if body.trim().is_empty() {
            "\nWhat happened, why it matters, and how the rule follows from the evidence.\n".into()
        } else {
            format!("\n{}\n", body.trim())
        },
    };
    let created = lesson.meta.created.clone();
    let status = lesson.meta.status;
    lesson.append_history(&format!("{created}: recorded as {}.", status.as_str()));
    lesson.validate()?;
    write_new(&path, &lesson.render()?)?;
    Ok(path)
}

fn write_new(path: &Path, text: &str) -> Result<(), String> {
    use std::io::Write as _;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => {
                format!("{} exists; refusing to overwrite", path.display())
            }
            _ => format!("{}: {e}", path.display()),
        })?;
    file.write_all(text.as_bytes())
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// Acquires an exclusive lock on `<state_dir>/lab/lessons.lock` around lesson
/// read-modify-write operations so concurrent `lab lesson set`/`review` calls
/// cannot race or lose history entries without leaving a lock file in the
/// tracked `lessons/` directory.
pub fn lock(project: &crate::config::Project) -> Result<crate::archive::FileLock, String> {
    crate::archive::acquire_lock(
        &project.state_dir.join("lab").join("lessons.lock"),
        std::time::Duration::from_secs(30),
    )
}

/// Rewrites an existing lesson atomically through a unique temporary file and rename.
pub fn save(lesson: &Lesson) -> Result<(), String> {
    let rendered = lesson.render()?;
    crate::archive::write_atomically(&lesson.path, rendered.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(id: &str) -> Meta {
        Meta {
            id: id.into(),
            title: "Dedupe before adding a source".into(),
            kind: Kind::Bad,
            status: Status::Observed,
            scope: "workflow".into(),
            tags: vec!["literature".into()],
            rule: "Run `papers seen` before allocating a catalogue number.".into(),
            metric: Some("papers:registry-duplicate".parse().unwrap()),
            bound: None,
            created: "2026-11-07".into(),
            updated: "2026-11-07".into(),
            adopted: None,
            reviewed: None,
            evidence: vec!["references.md:3013".into()],
        }
    }

    #[test]
    fn create_load_and_transition_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = create(
            dir.path(),
            meta("dedupe-first"),
            "Two keys named one paper.",
        )
        .unwrap();
        assert!(
            create(dir.path(), meta("dedupe-first"), "").is_err(),
            "never overwrites"
        );
        let mut lessons = load(dir.path()).unwrap();
        assert_eq!(lessons.len(), 1);
        let lesson = &mut lessons[0];
        assert_eq!(lesson.meta, meta("dedupe-first"));
        assert!(
            lesson
                .transition(Status::Verified, "x", "2026-11-08", None)
                .is_err()
        );
        lesson
            .transition(Status::Adopted, "agreed in review", "2026-11-08", None)
            .unwrap();
        assert_eq!(lesson.meta.adopted.as_deref(), Some("2026-11-08"));
        save(lesson).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("- 2026-11-07: recorded as observed."));
        assert!(text.contains("- 2026-11-08: observed → adopted. agreed in review"));
        assert_eq!(load(dir.path()).unwrap()[0].meta.status, Status::Adopted);
    }

    #[test]
    fn status_moves_back_only_from_verified_or_retired() {
        let mut l = Lesson {
            path: PathBuf::from("x.md"),
            meta: meta("x"),
            body: String::new(),
        };
        l.transition(Status::Proposed, "a", "2026-11-01", None)
            .unwrap();
        let err = l
            .transition(Status::Observed, "b", "2026-11-02", None)
            .unwrap_err();
        assert!(
            err.contains("cannot move back from proposed to observed"),
            "{err}"
        );
        l.transition(Status::Adopted, "c", "2026-11-03", None)
            .unwrap();
        for to in [Status::Observed, Status::Proposed] {
            assert!(l.transition(to, "d", "2026-11-04", None).is_err());
        }
        l.transition(Status::Verified, "e", "2026-11-05", None)
            .unwrap();
        assert!(
            l.transition(Status::Proposed, "f", "2026-11-06", None)
                .is_err()
        );
        // Later evidence no longer shows it helps: back to adopted, same date.
        l.transition(Status::Adopted, "g", "2026-11-07", None)
            .unwrap();
        assert_eq!(l.meta.adopted.as_deref(), Some("2026-11-03"));
        // Given up, then reopened at the start.
        l.transition(Status::Retired, "h", "2026-11-08", None)
            .unwrap();
        l.transition(Status::Observed, "i", "2026-11-09", None)
            .unwrap();
        assert_eq!(l.meta.status, Status::Observed);
    }

    #[test]
    fn a_review_is_recorded_and_cleared_by_readoption() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = meta("checked");
        m.status = Status::Adopted;
        m.adopted = Some("2026-11-01".into());
        let path = create(dir.path(), m, "").unwrap();
        let mut l = load(dir.path()).unwrap().remove(0);
        assert!(
            l.review(
                "20261105T000000.000Z.jsonl",
                "2 finding(s)",
                " ",
                "2026-11-06"
            )
            .is_err()
        );
        l.review(
            "20261105T000000.000Z.jsonl",
            "2 finding(s)",
            "both in sealed lines",
            "2026-11-06",
        )
        .unwrap();
        save(&l).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("reviewed: 20261105T000000.000Z.jsonl\n"),
            "{text}"
        );
        assert!(
            text.contains("- 2026-11-06: reviewed 2 finding(s). both in sealed lines\n"),
            "{text}"
        );
        let mut l = load(dir.path()).unwrap().remove(0);
        assert_eq!(
            l.meta.reviewed.as_deref(),
            Some("20261105T000000.000Z.jsonl")
        );
        l.transition(Status::Retired, "superseded", "2026-11-07", None)
            .unwrap();
        assert!(
            l.review("20261107T000000.000Z.jsonl", "1", "x", "2026-11-07")
                .is_err()
        );
        l.transition(Status::Adopted, "again", "2026-11-08", None)
            .unwrap();
        assert_eq!(l.meta.reviewed, None);
        let bad = text.replace(
            "reviewed: 20261105T000000.000Z.jsonl",
            "reviewed: ../x.jsonl",
        );
        assert!(
            Lesson::parse(&path, &bad)
                .unwrap_err()
                .contains("`reviewed` must be a check run's file name")
        );
    }

    #[test]
    fn readoption_restarts_the_measured_period() {
        let dir = tempfile::tempdir().unwrap();
        create(dir.path(), meta("again"), "").unwrap();
        let lesson = &mut load(dir.path()).unwrap()[0];
        lesson
            .transition(Status::Adopted, "a", "2026-01-01", None)
            .unwrap();
        lesson
            .transition(Status::Retired, "b", "2026-02-01", None)
            .unwrap();
        lesson
            .transition(Status::Adopted, "c", "2026-06-01", None)
            .unwrap();
        assert_eq!(lesson.meta.adopted.as_deref(), Some("2026-06-01"));
    }

    #[test]
    fn validation_errors_name_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wrong-name.md");
        let mut lesson = Lesson {
            path: path.clone(),
            meta: meta("other"),
            body: String::new(),
        };
        std::fs::write(&path, lesson.render().unwrap()).unwrap();
        let err = load(dir.path()).unwrap_err();
        assert!(
            err.contains("wrong-name.md") && err.contains("match the file name"),
            "{err}"
        );
        lesson.meta.id = "wrong-name".into();
        lesson.meta.status = Status::Adopted;
        std::fs::write(&path, lesson.render().unwrap()).unwrap();
        assert!(load(dir.path()).unwrap_err().contains("needs `adopted`"));
    }

    #[test]
    fn ids_and_metrics_are_checked() {
        assert!(valid_id("a-b-2"));
        assert!(!valid_id("A-b") && !valid_id("a--b") && !valid_id("-a") && !valid_id(""));
        assert!("papers".parse::<Metric>().is_err());
        assert!("a:b".parse::<Metric>().is_ok());
    }

    #[test]
    fn adopted_accepts_calendar_dates_and_rfc3339_timestamps() {
        assert!(matches!(
            AdoptedAt::parse("2026-11-07"),
            Some(AdoptedAt::Date(_))
        ));
        let utc = AdoptedAt::parse("2026-11-07T14:30:00Z").unwrap();
        let offset = AdoptedAt::parse("2026-11-07T23:30:00+09:00").unwrap();
        assert_eq!(utc, offset);
        assert!(matches!(
            AdoptedAt::parse("2026-11-07T14:30:00.250Z"),
            Some(AdoptedAt::Timestamp(_))
        ));

        let tokyo = jiff::tz::TimeZone::get("Asia/Tokyo").unwrap();
        let late_utc = AdoptedAt::parse("2026-11-06T17:00:00Z").unwrap();
        assert_eq!(late_utc.date_in(&tokyo).to_string(), "2026-11-07");
        assert_eq!(
            late_utc.date_in(&jiff::tz::TimeZone::UTC).to_string(),
            "2026-11-06"
        );

        for bad in [
            "2026-11-7",
            "2026-11-07T14:30:00",
            "2026-11-07T14:30:00+09:00[Asia/Tokyo]",
            "not-a-date",
        ] {
            assert!(AdoptedAt::parse(bad).is_none(), "{bad} should fail");
        }

        // YAML frontmatter round-trips RFC 3339 `adopted`.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("midday.md");
        let raw = "---\nid: midday\ntitle: Mid-day rule\nkind: bad\nstatus: adopted\n\
                   scope: workflow\nrule: Do the thing.\ncreated: 2026-11-07\n\
                   updated: 2026-11-07\nadopted: 2026-11-07T14:30:00+09:00\n---\n\nBody.\n";
        let mut parsed = Lesson::parse(&path, raw).unwrap();
        assert_eq!(
            parsed.meta.adopted.as_deref(),
            Some("2026-11-07T14:30:00+09:00")
        );
        let reparsed = Lesson::parse(&path, &parsed.render().unwrap()).unwrap();
        assert_eq!(reparsed.meta, parsed.meta);

        // Moving verified -> adopted keeps the RFC 3339 adoption timestamp, and
        // rejects overriding it.
        parsed
            .transition(Status::Verified, "worked", "2026-11-15", None)
            .unwrap();
        assert!(
            parsed
                .transition(
                    Status::Adopted,
                    "recheck",
                    "2026-11-16",
                    Some("2026-11-16T00:00:00Z")
                )
                .is_err()
        );
        parsed
            .transition(Status::Adopted, "recheck", "2026-11-16", None)
            .unwrap();
        assert_eq!(
            parsed.meta.adopted.as_deref(),
            Some("2026-11-07T14:30:00+09:00")
        );

        // Failed transition with an invalid `adopted` timestamp leaves the lesson untouched.
        let mut untouched = Lesson {
            path: dir.path().join("untouched.md"),
            meta: meta("untouched"),
            body: "\nBody.\n".into(),
        };
        let before_meta = untouched.meta.clone();
        let before_body = untouched.body.clone();
        assert!(
            untouched
                .transition(Status::Adopted, "adopt", "2026-11-08", Some("not-a-time"))
                .is_err()
        );
        assert_eq!(untouched.meta, before_meta);
        assert_eq!(untouched.body, before_body);

        // `created` and `updated` stay YYYY-MM-DD.
        let bad_created = raw.replace("created: 2026-11-07", "created: 2026-11-07T14:30:00Z");
        assert!(
            Lesson::parse(&path, &bad_created)
                .unwrap_err()
                .contains("`created` must be YYYY-MM-DD")
        );
    }

    #[test]
    fn bound_validation_and_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sla.md");
        let numeric = "---\nid: sla\ntitle: Keep rereads low\nkind: bad\nstatus: adopted\n\
                       scope: workflow\nrule: Read sections.\nmetric:\n  tool: agentprof\n  \
                       rule: session.file_rereads\nbound:\n  min_median: 0\n  max_median: 2\n  \
                       max_mean: 4.5\ncreated: 2026-11-07\nupdated: 2026-11-07\n\
                       adopted: 2026-11-07T09:00:00Z\n---\n\nBody.\n";
        let parsed = Lesson::parse(&path, numeric).unwrap();
        let bound = parsed.meta.bound.as_ref().unwrap();
        assert_eq!(bound.describe(), "median >= 0, median <= 2, mean <= 4.5");
        let reparsed = Lesson::parse(&path, &parsed.render().unwrap()).unwrap();
        assert_eq!(reparsed.meta, parsed.meta);

        let rate = "---\nid: sla\ntitle: Keep rereads low\nkind: bad\nstatus: adopted\n\
                    scope: workflow\nrule: Read sections.\nmetric:\n  tool: agentprof\n  \
                    rule: file-reread\nbound:\n  max_rate: 0.1\ncreated: 2026-11-07\n\
                    updated: 2026-11-07\nadopted: 2026-11-07\n---\n\nBody.\n";
        let parsed_rate = Lesson::parse(&path, rate).unwrap();
        assert_eq!(
            parsed_rate.meta.bound.as_ref().unwrap().describe(),
            "rate <= 10.0%"
        );

        let cases = [
            (
                numeric.replace(
                    "bound:\n  min_median: 0\n  max_median: 2\n  max_mean: 4.5",
                    "bound: {}",
                ),
                "at least one limit",
            ),
            (
                numeric.replace(
                    "metric:\n  tool: agentprof\n  rule: session.file_rereads\n",
                    "",
                ),
                "`bound` needs `metric`",
            ),
            (
                numeric.replace("max_mean: 4.5", "max_rate: 0.2"),
                "applies to finding rules",
            ),
            (
                rate.replace("max_rate: 0.1", "max_median: 2"),
                "only supports `max_rate`/`min_rate`",
            ),
            (
                rate.replace("max_rate: 0.1", "max_rate: 1.5"),
                "between 0 and 1",
            ),
            (
                numeric.replace(
                    "min_median: 0\n  max_median: 2",
                    "min_median: 5\n  max_median: 2",
                ),
                "must be at most",
            ),
            (
                numeric.replace("max_mean: 4.5", "max_mean: .inf"),
                "finite number",
            ),
            (
                rate.replace("max_rate: 0.1", "min_rate: 0.3\n  max_rate: 0.1"),
                "must be at most",
            ),
        ];
        for (doc, want) in cases {
            let err = Lesson::parse(&path, &doc).unwrap_err();
            assert!(err.contains(want), "expected {want:?}, got: {err}");
        }
    }

    #[test]
    fn concurrent_locked_lesson_writes_never_lose_history_or_fail_io() {
        let dir = tempfile::tempdir().unwrap();
        let project = crate::config::Project::discover(dir.path(), None).unwrap();
        let lessons_dir = project.lessons_dir();
        create(&lessons_dir, meta("concurrent-1"), "Body.").unwrap();

        std::thread::scope(|s| {
            for i in 0..20 {
                let p = &project;
                let d = &lessons_dir;
                s.spawn(move || {
                    let _guard = lock(p).unwrap();
                    let mut all = load(d).unwrap();
                    let lesson = all
                        .iter_mut()
                        .find(|l| l.meta.id == "concurrent-1")
                        .unwrap();
                    lesson.append_history(&format!("2026-12-30: note-{i}"));
                    save(lesson).unwrap();
                });
            }
        });

        let all = load(&lessons_dir).unwrap();
        let lesson = all.iter().find(|l| l.meta.id == "concurrent-1").unwrap();
        for i in 0..20 {
            assert!(
                lesson.body.contains(&format!("note-{i}")),
                "lost note-{i} in:\n{}",
                lesson.body
            );
        }
        assert!(!lessons_dir.join(".lessons.lock").exists());
        assert!(project.state_dir.join("lab").join("lessons.lock").exists());
    }
}
