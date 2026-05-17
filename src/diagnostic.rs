use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticView {
    pub id: String,
    pub kind: String,
    pub severity: Severity,
    pub confidence: Confidence,
    pub title: String,
    pub summary: String,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub primary_span: Option<SpanView>,

    #[serde(default)]
    pub evidence: Vec<EvidenceView>,

    #[serde(default)]
    pub agent_hints: Vec<AgentHint>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    Must,
    May,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvidenceView {
    pub label: String,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub span: Option<SpanView>,

    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentHint {
    pub kind: String,
    pub message: String,

    #[serde(default)]
    pub suggested_queries: Vec<SuggestedQuery>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SuggestedQuery {
    pub method: String,

    #[serde(default)]
    pub params: serde_json::Value,

    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpanView {
    pub file: String,
    pub line: usize,
    pub column: usize,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_line: Option<usize>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_column: Option<usize>,
}
