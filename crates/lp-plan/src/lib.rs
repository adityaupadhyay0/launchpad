//! Planning (PLN): turn a work request into an intent hypothesis (PLN-10), executable
//! acceptance criteria (PLN-09), steps, an allowed scope, and, when the request is
//! ambiguous, clarifying questions instead of guesses (PLN-03, HUM-06).

use lp_model::{Mode, ModelGateway, ModelRequest, Router, Stage, Usage};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// What someone asked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkRequest {
    /// Work item id, e.g. `WI-0007`.
    pub id: String,
    /// One-line title.
    pub title: String,
    /// Details as written by the requester.
    pub description: String,
}

/// The inferred goal, stated as a hypothesis with its evidence (PLN-10).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Intent {
    /// What the requester is trying to achieve.
    pub goal: String,
    /// What the inference rests on.
    #[serde(default)]
    pub evidence: Vec<String>,
    /// Material uncertainty, if any.
    #[serde(default)]
    pub uncertainty: Option<String>,
}

/// An acceptance criterion (PLN-09).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Criterion {
    /// `AC-1`, `AC-2`, ... in order.
    pub id: String,
    /// The criterion.
    pub text: String,
}

/// One implementation step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    /// What to do.
    pub description: String,
    /// Files expected to change (relative paths).
    #[serde(default)]
    pub files: Vec<String>,
}

/// Risk of the change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    /// Local and reversible.
    Low,
    /// Moderate.
    Medium,
    /// Broad or hard to reverse.
    High,
}

/// A plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// Intent hypothesis.
    pub intent: Intent,
    /// Acceptance criteria.
    #[serde(default)]
    pub acceptance: Vec<Criterion>,
    /// Steps.
    #[serde(default)]
    pub steps: Vec<Step>,
    /// Allowed path patterns for the change (`dir/`, `*.ext`, or exact paths).
    #[serde(default)]
    pub scope: Vec<String>,
    /// Risk.
    pub risk: Risk,
    /// Clarifying questions; non-empty means "do not start yet".
    #[serde(default)]
    pub questions: Vec<String>,
}

/// Planning errors.
#[derive(Debug, Error)]
pub enum PlanError {
    /// The model call failed.
    #[error(transparent)]
    Model(#[from] lp_model::ModelError),
    /// The model's answer is not a valid plan, even after one repair attempt.
    #[error("invalid plan: {0}")]
    Invalid(String),
}

/// Result of planning, with the usage of every model call made.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Planned {
    /// The plan.
    pub plan: Plan,
    /// Usage per call, in order.
    pub usage: Vec<Usage>,
}

/// The planning prompt. Must contain, in order: a first line
/// `You are planning a software change. Do not edit any files.`; the request as
/// `Work item {id}: {title}` and the description; the repository summary under a line
/// `Repository:`; and the instruction to answer with one JSON object with keys
/// `intent` {`goal`, `evidence`, `uncertainty`}, `acceptance` [{`id`, `text`}], `steps`
/// [{`description`, `files`}], `scope`, `risk` (`low`|`medium`|`high`) and `questions`,
/// asking questions instead of guessing when the request is ambiguous.
pub fn plan_prompt(request: &WorkRequest, repo_summary: &str) -> String {
    // PLN-03, PLN-09, PLN-10, HUM-06
    format!(
        "You are planning a software change. Do not edit any files. Shell and terminal commands \
         are blocked: never call the Bash or terminal tool; use your file viewing and searching \
         tools to read files.\n\n\
         Work item {id}: {title}\n\
         {description}\n\n\
         Repository:\n\
         {repo_summary}\n\n\
         Answer with one JSON object with keys:\n\
         - `intent`: {{\"goal\": string, \"evidence\": [string], \"uncertainty\": string | null}}\n\
         - `acceptance`: [{{\"id\": \"AC-1\", \"text\": string}}, ...]\n\
         - `steps`: [{{\"description\": string, \"files\": [string]}}, ...]\n\
         - `scope`: [string] (relative path patterns: `dir/` for everything under a directory, `*.ext` for a file type anywhere, globs such as `crates/*/Cargo.toml` or `src/**/*.rs`, or exact paths)\n\
         - `risk`: \"low\" | \"medium\" | \"high\"\n\
         - `questions`: [string]\n\n\
         Read the code before asking anything you could find out yourself. Ask in `questions` only \
         what the requester must decide (the work cannot reasonably go ahead without it); for a smaller \
         uncertainty, choose the most reasonable option and state it as an assumption in \
         `intent.uncertainty`.\n\
         Your final message must be only that JSON object.",
        id = request.id,
        title = request.title,
        description = request.description,
    )
}

/// Parse and validate a plan from model text (via `lp_model::extract_json`). Rules, first
/// failure wins, messages exactly:
/// - no JSON object → `"no JSON object found"`; JSON not a plan → `"not a plan: {serde error}"`;
/// - `"intent.goal is empty"`;
/// - with no questions: `"no acceptance criteria"`, `"no steps"`;
/// - acceptance ids must be `AC-1`, `AC-2`, ... in order → `"acceptance ids must be AC-1..AC-n in order"`;
/// - every scope pattern must be relative: no leading `/` or `\`, no `:`, no `..` → `"scope pattern escapes the repository: {p}"`.
pub fn parse_plan(text: &str) -> Result<Plan, PlanError> {
    let val = lp_model::extract_json(text)
        .ok_or_else(|| PlanError::Invalid("no JSON object found".to_string()))?;
    let plan: Plan =
        serde_json::from_value(val).map_err(|e| PlanError::Invalid(format!("not a plan: {e}")))?;

    if plan.intent.goal.trim().is_empty() {
        return Err(PlanError::Invalid("intent.goal is empty".to_string()));
    }

    if plan.questions.is_empty() {
        if plan.acceptance.is_empty() {
            return Err(PlanError::Invalid("no acceptance criteria".to_string()));
        }
        if plan.steps.is_empty() {
            return Err(PlanError::Invalid("no steps".to_string()));
        }
    }

    for (i, c) in plan.acceptance.iter().enumerate() {
        if c.id != format!("AC-{}", i + 1) {
            return Err(PlanError::Invalid(
                "acceptance ids must be AC-1..AC-n in order".to_string(),
            ));
        }
    }

    for p in &plan.scope {
        if p.starts_with('/')
            || p.starts_with('\\')
            || p.contains(':')
            || p.split(['/', '\\']).any(|seg| seg == "..")
        {
            return Err(PlanError::Invalid(format!(
                "scope pattern escapes the repository: {p}"
            )));
        }
    }

    Ok(plan)
}

/// Call the planning model; if it refuses for quota, try the implementation models in order
/// (they may draw on another quota pool).
fn complete_with_fallback(
    gateway: &dyn ModelGateway,
    router: &Router,
    req: ModelRequest,
) -> Result<lp_model::ModelResponse, lp_model::ModelError> {
    let mut req = req;
    let mut tried = vec![req.model.clone()];
    loop {
        match gateway.complete(&req) {
            Err(e) if e.is_quota() => {
                let Some(next) = router.implement.iter().find(|m| !tried.contains(m)) else {
                    return Err(e);
                };
                req.model = next.clone();
                tried.push(next.clone());
            }
            other => return other,
        }
    }
}

/// A second failure is `Invalid`. Usage of each call is returned in order.
/// Produce a plan with one model call (stage `Plan`, `ReadOnly`, model from the router,
/// timeout 300 s, no workdir). If the answer does not parse, make exactly one repair call
/// whose prompt is the original prompt followed by a blank line and
/// `Your previous answer was invalid: {error}. Answer again with only the JSON object.`
pub fn make_plan(
    gateway: &dyn ModelGateway,
    router: &Router,
    request: &WorkRequest,
    repo_summary: &str,
) -> Result<Planned, PlanError> {
    // MOD-02
    let prompt = plan_prompt(request, repo_summary);
    let req = ModelRequest {
        stage: Stage::Plan,
        model: router.model_for(Stage::Plan, 0).to_string(),
        prompt: prompt.clone(),
        mode: Mode::ReadOnly,
        workdir: None,
        timeout_s: 300,
    };

    let resp = complete_with_fallback(gateway, router, req.clone())?;
    let mut usage = vec![resp.usage];

    match parse_plan(&resp.text) {
        Ok(plan) => Ok(Planned { plan, usage }),
        Err(PlanError::Invalid(err)) => {
            let repair_prompt = format!(
                "{prompt}\n\nYour previous answer was invalid: {err}. Answer again with only the JSON object."
            );
            let repair_req = ModelRequest {
                prompt: repair_prompt,
                model: resp.model.clone(),
                ..req
            };
            let repair_resp = gateway.complete(&repair_req)?;
            usage.push(repair_resp.usage);
            let plan = parse_plan(&repair_resp.text).map_err(|e| match e {
                PlanError::Invalid(msg) => {
                    let head: String = repair_resp.text.chars().take(400).collect();
                    PlanError::Invalid(format!(
                        "{msg}; status {}, denied actions {:?}; the answer began: {head:?}",
                        repair_resp.status, repair_resp.denied_actions
                    ))
                }
                other => other,
            })?;
            Ok(Planned { plan, usage })
        }
        Err(e) => Err(e),
    }
}

/// True when the plan asks questions (HUM-06): the request must go back to a human.
pub fn needs_clarification(plan: &Plan) -> bool {
    !plan.questions.is_empty()
}

/// Build a plan directly from a work request's description without calling a model (UX-06).
pub fn plan_from_description(request: &WorkRequest) -> Plan {
    let mut acceptance = Vec::new();
    for line in request.description.lines() {
        let trimmed = line.trim();
        let text = if let Some(rest) = trimmed.strip_prefix("- ") {
            Some(rest.trim())
        } else if let Some((prefix, rest)) = trimmed.split_once('.') {
            if !prefix.is_empty() && prefix.chars().all(|c| c.is_ascii_digit()) {
                Some(rest.trim())
            } else {
                None
            }
        } else {
            None
        };
        if let Some(text) = text
            && !text.is_empty()
        {
            acceptance.push(Criterion {
                id: format!("AC-{}", acceptance.len() + 1),
                text: text.to_string(),
            });
        }
    }
    if acceptance.is_empty() {
        acceptance.push(Criterion {
            id: "AC-1".to_string(),
            text: request.title.clone(),
        });
    }

    Plan {
        intent: Intent {
            goal: request.title.clone(),
            evidence: Vec::new(),
            uncertainty: None,
        },
        acceptance,
        steps: vec![Step {
            description: "implement the work item as described".to_string(),
            files: Vec::new(),
        }],
        scope: Vec::new(),
        risk: Risk::Low,
        questions: Vec::new(),
    }
}
