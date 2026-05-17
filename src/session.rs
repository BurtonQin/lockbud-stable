use rustc_middle::ty::TyCtxt;
use rustc_public::CrateDef;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::analysis::unstable::SyncAdts;
use crate::cache::{AnalysisCache, FactCache};
use crate::diagnostic::{
    AgentHint, Confidence, DiagnosticView, EvidenceView, Severity, SpanView, SuggestedQuery,
};
use crate::protocol::{err, ok, Request, Response};

pub struct LiveSession<'tcx> {
    tcx: TyCtxt<'tcx>,
    context: SessionContext,
    exiting: bool,
}

pub struct SessionContext {
    pub crate_name: String,
    pub cache: AnalysisCache,
    pub facts: FactCache,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncAdtView {
    pub type_id: String,
    pub name: String,
    pub def_path: String,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub span: Option<SpanView>,

    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FunctionView {
    pub function_id: String,
    pub name: String,
    pub def_path: String,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub span: Option<SpanView>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TypeView {
    pub type_id: String,
    pub name: String,
    pub def_path: String,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub span: Option<SpanView>,
}

impl<'tcx> LiveSession<'tcx> {
    pub fn new(tcx: TyCtxt<'tcx>, crate_name: String) -> Self {
        Self {
            tcx,
            context: SessionContext {
                crate_name,
                cache: AnalysisCache::default(),
                facts: FactCache::default(),
            },
            exiting: false,
        }
    }

    pub fn is_exiting(&self) -> bool {
        self.exiting
    }

    pub fn handle_request(&mut self, request: Request) -> Response {
        match request.method.as_str() {
            "ping" => ok(request.id, json!("pong")),
            "session.info" => self.handle_session_info(request.id),
            "sync_adts" => self.handle_sync_adts(request.id),
            "function.search" => self.handle_function_search(request.id, request.params),
            "diagnostics.run" => self.handle_diagnostics_run(request.id, request.params),
            "cache.summary" => self.handle_cache_summary(request.id),
            "mcp.tools" => self.handle_mcp_tools(request.id),
            "exit" => {
                self.exiting = true;
                ok(request.id, json!("bye"))
            }
            other => err(
                request.id,
                "unknown_method",
                format!("unknown method `{other}`"),
                None,
            ),
        }
    }

    fn handle_session_info(&self, id: u64) -> Response {
        ok(
            id,
            json!({
                "crate_name": self.context.crate_name,
                "crate_id": self.context.crate_name,
                "backend": "rustc_public",
                "mode": "live_tcx",
                "capabilities": [
                    "ping",
                    "exit",
                    "session.info",
                    "sync_adts",
                    "function.search",
                    "diagnostics.run",
                    "cache.summary",
                    "mcp.tools"
                ]
            }),
        )
    }

    fn handle_sync_adts(&mut self, id: u64) -> Response {
        if let Some(cached) = &self.context.facts.sync_adts {
            return ok(id, json!({ "items": cached }));
        }

        match self.collect_sync_adts_view() {
            Ok(views) => {
                self.context.facts.sync_adts = Some(views.clone());
                ok(id, json!({ "items": views }))
            }
            Err(response) => response,
        }
    }

    fn collect_sync_adts_view(&mut self) -> Result<Vec<SyncAdtView>, Response> {
        let Some(sync_adts) = SyncAdts::collect(self.tcx) else {
            return Ok(Vec::new());
        };

        Ok(sync_adts
            .sync_adts
            .into_iter()
            .map(|(adt, _sync_kind)| {
                // TODO: Replace debug-derived IDs with stable rustc_public def paths.
                let debug = format!("{adt:?}");
                SyncAdtView {
                    type_id: format!("type:{debug}"),
                    name: debug.clone(),
                    def_path: debug,
                    span: None,
                    reason: "ADT matched by SyncAdts::collect".to_string(),
                }
            })
            .collect())
    }

    fn handle_function_search(&mut self, id: u64, params: serde_json::Value) -> Response {
        let query = match params.get("query").and_then(serde_json::Value::as_str) {
            Some(query) => query.to_ascii_lowercase(),
            None => {
                return err(
                    id,
                    "invalid_params",
                    "function.search requires params.query",
                    None,
                );
            }
        };

        let functions = self.function_index();
        let items: Vec<_> = functions
            .iter()
            .filter(|function| {
                function.name.to_ascii_lowercase().contains(&query)
                    || function.def_path.to_ascii_lowercase().contains(&query)
            })
            .cloned()
            .collect();

        ok(id, json!({ "items": items }))
    }

    fn function_index(&mut self) -> &[FunctionView] {
        if self.context.facts.function_index.is_none() {
            let items = rustc_public::all_local_items()
                .into_iter()
                .filter_map(|item| {
                    let name = item.trimmed_name();
                    let def_path = name.to_string();
                    if name.is_empty() {
                        return None;
                    }
                    Some(FunctionView {
                        function_id: format!("fn:{def_path}"),
                        name: name.rsplit("::").next().unwrap_or(&name).to_string(),
                        def_path,
                        span: None,
                    })
                })
                .collect();
            self.context.facts.function_index = Some(items);
        }

        self.context
            .facts
            .function_index
            .as_deref()
            .expect("function index is initialized")
    }

    fn handle_diagnostics_run(&mut self, id: u64, params: serde_json::Value) -> Response {
        let analysis = params
            .get("analysis")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("sync_adts");

        if analysis != "sync_adts" {
            return err(
                id,
                "unsupported_query",
                format!("unsupported analysis `{analysis}`"),
                Some(json!({ "supported": ["sync_adts"] })),
            );
        }

        if !self.context.cache.diagnostics.contains_key(analysis) {
            if self.context.facts.sync_adts.is_none()
                && let Err(response) = self.collect_sync_adts_for_cache()
            {
                return response;
            }
            let diagnostics = self.sync_adt_diagnostics();
            self.context
                .cache
                .diagnostics
                .insert(analysis.to_string(), diagnostics);
        }

        ok(
            id,
            json!({
                "diagnostics": self.context.cache.diagnostics.get(analysis).cloned().unwrap_or_default()
            }),
        )
    }

    fn collect_sync_adts_for_cache(&mut self) -> Result<(), Response> {
        match self.collect_sync_adts_view() {
            Ok(views) => {
                self.context.facts.sync_adts = Some(views);
                Ok(())
            }
            Err(response) => Err(response),
        }
    }

    fn sync_adt_diagnostics(&self) -> Vec<DiagnosticView> {
        self.context
            .facts
            .sync_adts
            .as_deref()
            .unwrap_or_default()
            .iter()
            .enumerate()
            .map(|(index, item)| DiagnosticView {
                id: format!("diag:sync_adt:{index}"),
                kind: "sync_adt".to_string(),
                severity: Severity::Info,
                confidence: Confidence::Must,
                title: "ADT implements Sync".to_string(),
                summary: format!(
                    "Type {} implements Sync and may be shared across threads.",
                    item.name
                ),
                primary_span: item.span.clone(),
                evidence: vec![EvidenceView {
                    label: "sync-type".to_string(),
                    span: item.span.clone(),
                    message: "This ADT was collected by SyncAdts::collect.".to_string(),
                }],
                agent_hints: vec![AgentHint {
                    kind: "next_query".to_string(),
                    message: "Inspect methods of this type that take &self and access synchronization resources.".to_string(),
                    suggested_queries: vec![SuggestedQuery {
                        method: "function.search".to_string(),
                        params: json!({ "query": item.name }),
                        reason: "Find methods associated with this Sync ADT.".to_string(),
                    }],
                }],
            })
            .collect()
    }

    fn handle_cache_summary(&self, id: u64) -> Response {
        let sync_count = self
            .context
            .facts
            .sync_adts
            .as_ref()
            .map_or(0, Vec::len);
        let function_count = self
            .context
            .facts
            .function_index
            .as_ref()
            .map_or(0, Vec::len);
        let type_count = self
            .context
            .facts
            .type_index
            .as_ref()
            .map_or(0, Vec::len);

        ok(
            id,
            json!({
                "facts": {
                    "functions": function_count,
                    "types": type_count,
                    "sync_adts": sync_count
                },
                "analyses": {
                    "sync_adts": {
                        "computed": self.context.facts.sync_adts.is_some(),
                        "items": sync_count
                    }
                }
            }),
        )
    }

    fn handle_mcp_tools(&self, id: u64) -> Response {
        ok(
            id,
            json!({
                "tools": [
                    {
                        "name": "lockbud_session_info",
                        "method": "session.info",
                        "description": "Return live lockbud session information."
                    },
                    {
                        "name": "lockbud_sync_adts",
                        "method": "sync_adts",
                        "description": "Return ADTs in the current crate that implement Sync."
                    },
                    {
                        "name": "lockbud_run_diagnostics",
                        "method": "diagnostics.run",
                        "description": "Run a named lockbud analysis and return agent-friendly diagnostics."
                    }
                ]
            }),
        )
    }
}
