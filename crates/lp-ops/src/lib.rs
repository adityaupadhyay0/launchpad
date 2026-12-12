//! The operation schema (INT-10): every Launchpad capability is declared once
//! here, and the CLI, MCP server and HTTP API are generated from this registry,
//! so all surfaces always expose identical capabilities.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

/// What an operation does to the world (INT-14).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    /// Reads state only.
    ReadOnly,
    /// Produces a plan or proposal; never changes anything outside Launchpad's own records.
    PlanOnly,
    /// Changes state; always governed.
    SideEffect,
}

/// The declaration of one operation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OperationSpec {
    /// Dotted name, `group.action`, lowercase `[a-z_]` segments, e.g. `profile.show`.
    pub name: String,
    /// One-line summary shown in help, MCP tool descriptions and OpenAPI.
    pub summary: String,
    /// Effect class.
    pub effect: Effect,
    /// JSON Schema of the input object.
    pub input_schema: Value,
    /// JSON Schema of the output.
    pub output_schema: Value,
    /// Optional decision class for governance (GOV-01).
    #[serde(default)]
    pub decision_class: Option<String>,
}

/// Registry errors.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RegistryError {
    /// The name is not `group.action` with lowercase `[a-z_]` segments.
    #[error("invalid operation name `{0}`")]
    InvalidName(String),
    /// The name is already registered.
    #[error("duplicate operation `{0}`")]
    Duplicate(String),
    /// `input_schema` is not a JSON object with `"type": "object"`.
    #[error("operation `{0}` input schema must be a JSON object schema")]
    InvalidInputSchema(String),
}

/// All operations, kept sorted by name.
#[derive(Debug, Clone, Default)]
pub struct Registry {
    ops: Vec<OperationSpec>,
}

impl Registry {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add an operation, keeping the list sorted by name.
    pub fn register(&mut self, spec: OperationSpec) -> Result<(), RegistryError> {
        if !is_valid_name(&spec.name) {
            return Err(RegistryError::InvalidName(spec.name));
        }
        if !is_object_schema(&spec.input_schema) {
            return Err(RegistryError::InvalidInputSchema(spec.name));
        }
        match self.ops.binary_search_by(|o| o.name.cmp(&spec.name)) {
            Ok(_) => Err(RegistryError::Duplicate(spec.name)),
            Err(idx) => {
                self.ops.insert(idx, spec);
                Ok(())
            }
        }
    }

    /// Look up an operation by name.
    pub fn get(&self, name: &str) -> Option<&OperationSpec> {
        self.ops
            .binary_search_by(|o| o.name.as_str().cmp(name))
            .ok()
            .map(|idx| &self.ops[idx])
    }

    /// All operations, sorted by name.
    pub fn list(&self) -> &[OperationSpec] {
        &self.ops
    }

    /// The Foundations operations (build-order step 1). Exactly these, with these effects:
    ///
    /// | name | effect |
    /// |---|---|
    /// | `ops.list` | read_only |
    /// | `workflows.list` | read_only |
    /// | `workflows.show` | read_only |
    /// | `profile.show` | read_only |
    /// | `profile.validate` | read_only |
    /// | `profile.propose_change` | plan_only |
    /// | `profile.apply_change` | side_effect |
    /// | `governance.check` | read_only |
    /// | `ledger.append` | side_effect |
    /// | `ledger.runs` | read_only |
    /// | `ledger.verify` | read_only |
    /// | `change.verify` | read_only |
    /// | `evidence.check` | read_only |
    /// | `repo.observe` | read_only |
    /// | `work.do` | side_effect |
    ///
    /// Each input schema is an object schema; summaries are one line and non-empty.
    pub fn builtin() -> Self {
        let mut registry = Self::new();
        let specs = [
            builtin_spec(
                "ops.list",
                "List all registered operations.",
                Effect::ReadOnly,
                serde_json::json!({"type": "object", "properties": {}, "required": []}),
            ),
            builtin_spec(
                "workflows.list",
                "List available workflows.",
                Effect::ReadOnly,
                serde_json::json!({"type": "object", "properties": {}, "required": []}),
            ),
            builtin_spec(
                "workflows.show",
                "Show one workflow.",
                Effect::ReadOnly,
                serde_json::json!({
                    "type": "object",
                    "properties": {
                        "name": {"type": "string"}
                    },
                    "required": ["name"]
                }),
            ),
            builtin_spec(
                "profile.show",
                "Show the current deployment profile.",
                Effect::ReadOnly,
                path_schema(),
            ),
            builtin_spec(
                "profile.validate",
                "Validate a deployment profile.",
                Effect::ReadOnly,
                path_schema(),
            ),
            builtin_spec(
                "profile.propose_change",
                "Propose a change to the deployment profile.",
                Effect::PlanOnly,
                serde_json::json!({
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"},
                        "change": {"type": "object"}
                    },
                    "required": ["path", "change"]
                }),
            ),
            builtin_spec(
                "profile.apply_change",
                "Apply an authorized change to the deployment profile.",
                Effect::SideEffect,
                serde_json::json!({
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"},
                        "proposal": {"type": "object"}
                    },
                    "required": ["path", "proposal"]
                }),
            ),
            builtin_spec(
                "governance.check",
                "Check whether an action is authorized under governance rules.",
                Effect::ReadOnly,
                serde_json::json!({
                    "type": "object",
                    "properties": {
                        "action": {"type": "string"}
                    },
                    "required": ["action"]
                }),
            ),
            builtin_spec(
                "ledger.append",
                "Append a new entry to the hash-chained cost ledger.",
                Effect::SideEffect,
                serde_json::json!({
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"},
                        "entry": {"type": "object"}
                    },
                    "required": ["path", "entry"]
                }),
            ),
            builtin_spec(
                "ledger.runs",
                "List recorded runs.",
                Effect::ReadOnly,
                serde_json::json!({
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "default": ".launchpad/ledger.jsonl"}
                    },
                    "required": []
                }),
            ),
            builtin_spec(
                "ledger.verify",
                "Verify the integrity of the hash-chained cost ledger.",
                Effect::ReadOnly,
                path_schema(),
            ),
            builtin_spec(
                "change.verify",
                "Verify a change between two revisions.",
                Effect::ReadOnly,
                path_schema(),
            ),
            builtin_spec(
                "evidence.check",
                "Check an evidence bundle for completeness and validity.",
                Effect::ReadOnly,
                path_schema(),
            ),
            builtin_spec(
                "repo.observe",
                "Observe a repository read-only and produce an assessment.",
                Effect::ReadOnly,
                serde_json::json!({
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "default": "."},
                        "max_commits": {"type": "integer"}
                    },
                    "required": []
                }),
            ),
            builtin_spec(
                "work.do",
                "Do a work item using a workflow (default: change).",
                Effect::SideEffect,
                serde_json::json!({
                    "type": "object",
                    "properties": {
                        "title": {"type": "string"},
                        "description": {"type": "string"},
                        "id": {"type": "string"},
                        "workflow": {"type": "string"},
                        "worker": {"type": "string"},
                        "build": {"type": "string"},
                        "test": {"type": "string"},
                        "plan_only": {"type": "boolean"},
                        "no_plan": {"type": "boolean"},
                        "max_attempts": {"type": "integer"}
                    },
                    "required": ["title"]
                }),
            ),
            builtin_spec(
                "workflows.describe",
                "Describe a workflow at a level of detail: sentence, steps, details or source.",
                Effect::ReadOnly,
                serde_json::json!({"type": "object", "properties": {"name": {"type": "string"}, "text": {"type": "string"}, "level": {"type": "string", "enum": ["sentence", "steps", "details", "source"]}}, "required": []}),
            ),
            builtin_spec(
                "workflows.diff",
                "Say in plain words what changes between two versions of a workflow.",
                Effect::ReadOnly,
                serde_json::json!({"type": "object", "properties": {"before": {"type": "string", "description": "TOML text or a workflow name"}, "after": {"type": "string", "description": "TOML text or a workflow name"}}, "required": ["before", "after"]}),
            ),
            builtin_spec(
                "workflows.lint",
                "Check workflow text: errors and warnings, without failing.",
                Effect::ReadOnly,
                serde_json::json!({"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]}),
            ),
            builtin_spec(
                "workflows.save",
                "Save a valid workflow to .launchpad/workflows/ and say what changed.",
                Effect::SideEffect,
                serde_json::json!({"type": "object", "properties": {"text": {"type": "string"}, "force": {"type": "boolean"}}, "required": ["text"]}),
            ),
            builtin_spec(
                "workflows.export",
                "Export a workflow as a Claude skill, AGENTS.md, Cursor rules or an MCP prompt.",
                Effect::ReadOnly,
                serde_json::json!({"type": "object", "properties": {"name": {"type": "string"}, "format": {"type": "string", "enum": ["claude-skill", "agents-md", "cursor-rules", "mcp-prompt"]}}, "required": ["name", "format"]}),
            ),
            builtin_spec(
                "workflows.proposed",
                "List proposed workflows waiting for a person to accept them.",
                Effect::ReadOnly,
                serde_json::json!({"type": "object", "properties": {}, "required": []}),
            ),
            builtin_spec(
                "workflows.accept",
                "Accept a proposed workflow into .launchpad/workflows/.",
                Effect::SideEffect,
                serde_json::json!({"type": "object", "properties": {"name": {"type": "string"}, "force": {"type": "boolean"}}, "required": ["name"]}),
            ),
            builtin_spec(
                "workflows.import",
                "Understand a skill as an editable workflow; nothing is saved.",
                Effect::SideEffect,
                serde_json::json!({"type": "object", "properties": {"text": {"type": "string"}, "source": {"type": "string"}}, "required": ["text"]}),
            ),
            builtin_spec(
                "work.begin",
                "Begin agent-driven work: a worktree on lp/<id> and the workflow's stages to follow.",
                Effect::SideEffect,
                serde_json::json!({
                    "type": "object",
                    "properties": {
                        "title": {"type": "string"},
                        "description": {"type": "string", "description": "What done means; numbered lines become acceptance criteria."},
                        "id": {"type": "string"},
                        "workflow": {"type": "string", "description": "Workflow name; default: the one this repository's record recommends."},
                        "base": {"type": "string"},
                        "agent": {"type": "string"}
                    },
                    "required": ["title"]
                }),
            ),
            builtin_spec(
                "work.check",
                "Check the agent's edits against the current stage; on a pass the next stage begins.",
                Effect::SideEffect,
                serde_json::json!({
                    "type": "object",
                    "properties": {"id": {"type": "string"}, "agent": {"type": "string"}},
                    "required": ["id"]
                }),
            ),
            builtin_spec(
                "work.status",
                "Show agent-driven work: stage, attempts, proof and what to do next.",
                Effect::ReadOnly,
                serde_json::json!({
                    "type": "object",
                    "properties": {"id": {"type": "string"}},
                    "required": ["id"]
                }),
            ),
            builtin_spec(
                "work.abandon",
                "Abandon agent-driven work: remove its worktree and record it as failed.",
                Effect::SideEffect,
                serde_json::json!({
                    "type": "object",
                    "properties": {"id": {"type": "string"}, "agent": {"type": "string"}},
                    "required": ["id"]
                }),
            ),
            builtin_spec(
                "learn.scorecard",
                "Summarise recorded runs per workflow and model.",
                Effect::ReadOnly,
                serde_json::json!({"type": "object", "properties": {}, "required": []}),
            ),
            builtin_spec(
                "learn.postmortem",
                "Build a blameless postmortem for a recorded run.",
                Effect::ReadOnly,
                serde_json::json!({
                    "type": "object",
                    "properties": {"run_id": {"type": "string"}},
                    "required": ["run_id"]
                }),
            ),
            builtin_spec(
                "learn.lessons",
                "Derive recurring-failure lessons from recorded runs.",
                Effect::ReadOnly,
                serde_json::json!({"type": "object", "properties": {}, "required": []}),
            ),
            builtin_spec(
                "learn.classes",
                "Classify repository work, mine workflow stats, and recommend workflows per class.",
                Effect::ReadOnly,
                serde_json::json!({"type": "object", "properties": {}, "required": []}),
            ),
            builtin_spec(
                "release.plan",
                "Plan the next release from conventional commits since the last tag.",
                Effect::ReadOnly,
                serde_json::json!({"type": "object", "properties": {}, "required": []}),
            ),
            builtin_spec(
                "runs.list",
                "List recorded and in-progress runs in the repository.",
                Effect::ReadOnly,
                serde_json::json!({"type": "object", "properties": {}, "required": []}),
            ),
            builtin_spec(
                "runs.show",
                "Show one run, its plan, attempts, proof, events, and next action.",
                Effect::ReadOnly,
                serde_json::json!({
                    "type": "object",
                    "properties": {"id": {"type": "string"}},
                    "required": ["id"]
                }),
            ),
            builtin_spec(
                "insights.run",
                "X-ray the repository from git history: inferred teams, where time goes, agent readiness per area, work that can move to agents, practices worth spreading, and a plan.",
                Effect::ReadOnly,
                serde_json::json!({
                    "type": "object",
                    "properties": {
                        "days": {"type": "integer", "minimum": 1},
                        "names": {"type": "boolean"}
                    },
                    "required": []
                }),
            ),
            builtin_spec(
                "style.learn",
                "The house style learned from the code: each convention with how settled it is, examples, exceptions and the areas that do it differently; questions where the code disagrees with itself. Rust today.",
                Effect::ReadOnly,
                serde_json::json!({
                    "type": "object",
                    "properties": {},
                    "required": []
                }),
            ),
            builtin_spec(
                "style.check",
                "Check changes against the house style the team confirmed in .launchpad/conventions.toml: the lines added since `base` (default the last commit), or every file with all_files. Deterministic, no model. Also reports agent context sections that are out of date or edited by hand.",
                Effect::ReadOnly,
                serde_json::json!({
                    "type": "object",
                    "properties": {
                        "base": {"type": "string"},
                        "all_files": {"type": "boolean"}
                    },
                    "required": []
                }),
            ),
            builtin_spec(
                "orchestration.show",
                "How the team works as Launchpad runs it: the orchestration's layers (defaults, teams, areas) and, for a path, each setting in force with the layer that set it, and the checks that run there.",
                Effect::ReadOnly,
                serde_json::json!({
                    "type": "object",
                    "properties": {"path": {"type": "string"}},
                    "required": []
                }),
            ),
            builtin_spec(
                "decisions.verify",
                "The record of decisions about how the team works (.launchpad/decisions.jsonl) and whether its hash chain is intact.",
                Effect::ReadOnly,
                serde_json::json!({"type": "object", "properties": {}, "required": []}),
            ),
            builtin_spec(
                "intents.check",
                "The team's intents (what changes in each area are for) and the ones that need a person: drafts, intents no test holds, and intents whose tests changed after they were confirmed.",
                Effect::ReadOnly,
                serde_json::json!({"type": "object", "properties": {}, "required": []}),
            ),
            builtin_spec(
                "team.measures",
                "Whether the team is faster, not just busier, measured on changes and never on people: trusted changes per week, follow-up fixes per change, the share checked against the house style, newcomer time to a first safe change.",
                Effect::ReadOnly,
                serde_json::json!({
                    "type": "object",
                    "properties": {"days": {"type": "integer", "minimum": 1}},
                    "required": []
                }),
            ),
            builtin_spec(
                "org.model",
                "The organisation as Launchpad models it from git and people.toml: teams and what they own, where the code couples teams and whether their people meet in it (barriers and bridges), areas one person knows, predictions tested on recent history, the levels of intelligence with their costs, and the findings that act on it.",
                Effect::ReadOnly,
                serde_json::json!({
                    "type": "object",
                    "properties": {
                        "days": {"type": "integer", "minimum": 1},
                        "names": {"type": "boolean"},
                        "goal": {"type": "string", "enum": ["solo", "team", "organisation"]}
                    },
                    "required": []
                }),
            ),
        ];
        for spec in specs {
            let _ = registry.register(spec);
        }
        registry
    }

    /// MCP `tools/list` entries. For each operation, in order:
    /// `{"name": <name with '.' replaced by '_'>, "description": <summary>,
    ///   "inputSchema": <input_schema>, "outputSchema": <output_schema>,
    ///   "annotations": {"readOnlyHint": <effect == read_only>,
    ///                   "destructiveHint": <effect == side_effect>,
    ///                   "idempotentHint": <effect != side_effect>}}`
    pub fn to_mcp_tools(&self) -> Vec<Value> {
        self.ops
            .iter()
            .map(|op| {
                let mut tool = serde_json::json!({
                    "name": op.name.replace('.', "_"),
                    "description": op.summary,
                    "inputSchema": op.input_schema,
                    "outputSchema": op.output_schema,
                    "annotations": {
                        "readOnlyHint": op.effect == Effect::ReadOnly,
                        "destructiveHint": op.effect == Effect::SideEffect,
                        "idempotentHint": op.effect != Effect::SideEffect,
                    }
                });
                if let Some(dc) = &op.decision_class
                    && let Some(obj) = tool.as_object_mut()
                {
                    obj.insert(
                        "x-launchpad-decision-class".to_string(),
                        Value::String(dc.clone()),
                    );
                }
                tool
            })
            .collect()
    }

    /// An OpenAPI 3.1 document: `openapi` = "3.1.0", `info.title` = "Launchpad API",
    /// and one path per operation, `/v1/ops/<name>`, with a single `post` whose
    /// `operationId` is the name with '.' replaced by '_', `summary` is the summary,
    /// `x-launchpad-effect` is the effect in snake_case, the request body schema is
    /// the input schema and the 200 response schema is the output schema.
    pub fn to_openapi(&self) -> Value {
        let mut paths = serde_json::Map::new();
        for op in &self.ops {
            let effect = serde_json::to_value(op.effect).unwrap_or(Value::Null);
            let path = format!("/v1/ops/{}", op.name);
            let mut post = serde_json::json!({
                "operationId": op.name.replace('.', "_"),
                "summary": op.summary,
                "x-launchpad-effect": effect,
                "requestBody": {
                    "required": true,
                    "content": {
                        "application/json": {
                            "schema": op.input_schema
                        }
                    }
                },
                "responses": {
                    "200": {
                        "description": "Success",
                        "content": {
                            "application/json": {
                                "schema": op.output_schema
                            }
                        }
                    }
                }
            });
            if let Some(dc) = &op.decision_class
                && let Some(obj) = post.as_object_mut()
            {
                obj.insert(
                    "x-launchpad-decision-class".to_string(),
                    Value::String(dc.clone()),
                );
            }
            let entry = serde_json::json!({ "post": post });
            paths.insert(path, entry);
        }
        serde_json::json!({
            "openapi": "3.1.0",
            "info": {
                "title": "Launchpad API",
                "version": "0.1.0"
            },
            "paths": paths
        })
    }
}

fn is_valid_name(name: &str) -> bool {
    let Some((group, action)) = name.split_once('.') else {
        return false;
    };
    !group.is_empty()
        && !action.is_empty()
        && group.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
        && action.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
}

fn is_object_schema(schema: &Value) -> bool {
    schema
        .as_object()
        .is_some_and(|obj| obj.get("type").and_then(Value::as_str) == Some("object"))
}

fn path_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "path": {"type": "string"}
        },
        "required": ["path"]
    })
}

fn builtin_spec(name: &str, summary: &str, effect: Effect, input_schema: Value) -> OperationSpec {
    let decision_class = match name {
        "work.do" | "work.begin" | "work.check" | "work.abandon" => Some("code.change".into()),
        "ledger.append" => Some("ledger.write".into()),
        "profile.apply_change" => Some("profile.change".into()),
        _ => None,
    };
    OperationSpec {
        name: name.into(),
        summary: summary.into(),
        effect,
        input_schema,
        output_schema: serde_json::json!({"type": "object"}),
        decision_class,
    }
}
