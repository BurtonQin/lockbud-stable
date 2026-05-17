#![feature(rustc_private)]

extern crate rustc_driver;
extern crate rustc_hir;
extern crate rustc_interface;
extern crate rustc_middle;
extern crate rustc_public;
extern crate rustc_trait_selection;

mod analysis;

use std::collections::{HashMap, HashSet};
use std::env;
use std::io::Read;
use std::ops::ControlFlow;
use std::process::ExitCode;

use analysis::resource::analysis::{CrateResourceFlow, ResourceIdentityAnalysis};
use analysis::resource::operation::{ResourceMethodCall, ResourceOperation, ResourceOperationKind};
use analysis::resource::resource::{
    AtomicKind, ChannelKind, ResourceId, ResourceKind, ResourceOrigin,
};
use analysis::unstable::SyncAdts;

use rustc_middle::ty::TyCtxt;
use rustc_public::mir::mono::Instance;
use rustc_public::{CompilerError, run, run_with_tcx};

use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;

#[derive(Debug, Deserialize)]
struct Request {
    id: u64,
    method: String,

    #[serde(default)]
    params: serde_json::Value,
}

#[derive(Debug, Serialize)]
struct Response {
    id: u64,
    ok: bool,

    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<serde_json::Value>,

    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Debug, Serialize)]
struct SyncAdtView {
    name: String,
    def_path: String,
}

struct RequestEnvelope {
    request: Request,
    response_tx: std::sync::mpsc::Sender<Response>,
}

fn main() -> ExitCode {
    let rustc_args: Vec<String> = env::args().collect();
    match run_with_tcx!(&rustc_args, long_session) {
        Ok(_) | Err(CompilerError::Skipped | CompilerError::Interrupted(_)) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

fn long_session(tcx: TyCtxt<'_>) -> ControlFlow<()> {
    let local_crate = rustc_public::local_crate();
    let crate_name = local_crate.name;

    if !should_analyze_crate(&crate_name) {
        return ControlFlow::Continue(());
    }

    eprintln!("[lockbud] starting live session for crate `{}`", crate_name);

    let (request_tx, request_rx) = std::sync::mpsc::channel::<RequestEnvelope>();

    let server_thread = spawn_tcp_server("127.0.0.1:7878", request_tx);

    let mut session = LiveSession::new(tcx);

    loop {
        match request_rx.recv() {
            Ok(envelope) => {
                let should_exit = envelope.request.method == "exit";

                let response = session.handle_request(envelope.request);
                let _ = envelope.response_tx.send(response);

                if should_exit {
                    eprintln!("[lockbud] exiting live session");
                    break;
                }
            }

            Err(err) => {
                eprintln!("[lockbud] request channel closed: {err}");
                break;
            }
        }
    }

    let _ = server_thread.join();

    ControlFlow::Continue(())
}

fn spawn_tcp_server(
    addr: &str,
    request_tx: std::sync::mpsc::Sender<RequestEnvelope>,
) -> std::thread::JoinHandle<()> {
    let addr = addr.to_string();

    std::thread::spawn(move || {
        eprintln!("[lockbud] TCP server binding {addr}");

        let listener =
            TcpListener::bind(&addr).unwrap_or_else(|err| panic!("failed to bind {addr}: {err}"));

        eprintln!("[lockbud] TCP server listening on {addr}");

        for stream_result in listener.incoming() {
            let mut stream = match stream_result {
                Ok(stream) => stream,
                Err(err) => {
                    eprintln!("[lockbud] accept error: {err}");
                    continue;
                }
            };

            eprintln!("[lockbud] client connected");

            let reader_stream = match stream.try_clone() {
                Ok(s) => s,
                Err(err) => {
                    eprintln!("[lockbud] stream clone error: {err}");
                    continue;
                }
            };

            let reader = BufReader::new(reader_stream);

            for line_result in reader.lines() {
                let line = match line_result {
                    Ok(line) => {
                        eprintln!("[lockbud] read socket line: {line:?}");
                        line
                    }
                    Err(err) => {
                        eprintln!("[lockbud] socket read error: {err}");
                        break;
                    }
                };

                if line.trim().is_empty() {
                    continue;
                }

                let request: Request = match serde_json::from_str(&line) {
                    Ok(request) => request,
                    Err(err) => {
                        let response = Response {
                            id: 0,
                            ok: false,
                            result: None,
                            error: Some(format!("invalid JSON request: {err}; input={line:?}")),
                        };

                        write_response(&mut stream, response);
                        continue;
                    }
                };

                let should_exit = request.method == "exit";

                let (response_tx, response_rx) = std::sync::mpsc::channel::<Response>();

                let envelope = RequestEnvelope {
                    request,
                    response_tx,
                };

                if request_tx.send(envelope).is_err() {
                    let response = Response {
                        id: 0,
                        ok: false,
                        result: None,
                        error: Some("compiler session is gone".to_string()),
                    };

                    write_response(&mut stream, response);
                    return;
                }

                match response_rx.recv() {
                    Ok(response) => {
                        write_response(&mut stream, response);
                    }
                    Err(err) => {
                        eprintln!("[lockbud] response receive error: {err}");
                        break;
                    }
                }

                if should_exit {
                    eprintln!("[lockbud] TCP server received exit");
                    return;
                }
            }

            eprintln!("[lockbud] client disconnected");
        }
    })
}

fn write_response(stream: &mut std::net::TcpStream, response: Response) {
    match serde_json::to_string(&response) {
        Ok(line) => {
            let _ = writeln!(stream, "{line}");
            let _ = stream.flush();
        }
        Err(err) => {
            let fallback = Response {
                id: response.id,
                ok: false,
                result: None,
                error: Some(format!("failed to serialize response: {err}")),
            };

            if let Ok(line) = serde_json::to_string(&fallback) {
                let _ = writeln!(stream, "{line}");
                let _ = stream.flush();
            }
        }
    }
}

struct LiveSession<'tcx> {
    tcx: TyCtxt<'tcx>,
    // Later add caches here.
    // sync_adts_cache: Option<Vec<SyncAdtView>>,
    // body_cache: HashMap<DefId, BodySummary>,
    // resource_cache: HashMap<FunctionId, ResourceSummary>,
}

impl<'tcx> LiveSession<'tcx> {
    fn new(tcx: TyCtxt<'tcx>) -> Self {
        Self { tcx }
    }

    fn handle_request(&mut self, request: Request) -> Response {
        match request.method.as_str() {
            "ping" => Response {
                id: request.id,
                ok: true,
                result: Some(serde_json::json!("pong")),
                error: None,
            },

            "sync_adts" => self.handle_sync_adts(request.id),

            "exit" => Response {
                id: request.id,
                ok: true,
                result: Some(serde_json::json!("bye")),
                error: None,
            },

            other => Response {
                id: request.id,
                ok: false,
                result: None,
                error: Some(format!("unknown method `{other}`")),
            },
        }
    }

    fn handle_sync_adts(&mut self, id: u64) -> Response {
        let Some(sync_adts) = SyncAdts::collect(self.tcx) else {
            return Response {
                id,
                ok: true,
                result: Some(serde_json::json!([])),
                error: None,
            };
        };

        let views: Vec<SyncAdtView> = sync_adts
            .sync_adts
            .into_iter()
            .map(|adt| {
                // Replace these fields with your real SyncAdt structure.
                SyncAdtView {
                    name: format!("{:?}", adt),
                    def_path: format!("{:?}", adt),
                }
            })
            .collect();

        Response {
            id,
            ok: true,
            result: Some(serde_json::to_value(views).unwrap()),
            error: None,
        }
    }
}

fn main_single() -> ExitCode {
    let rustc_args: Vec<String> = env::args().collect();
    match run_with_tcx!(&rustc_args, run_resource_plugin) {
        Ok(_) | Err(CompilerError::Skipped | CompilerError::Interrupted(_)) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

#[allow(dead_code)]
fn run_ctx_demo<'tcx>(tcx: TyCtxt<'tcx>) -> ControlFlow<()> {
    if let Some(sync_adts) = SyncAdts::collect(tcx) {
        for (sync_adt, sync_kind) in sync_adts.sync_adts {
            eprintln!("{:?} -> {:?}", sync_adt, sync_kind);
        }
    }
    ControlFlow::Continue(())
}

fn run_resource_plugin(tcx: TyCtxt<'_>) -> ControlFlow<()> {
    let local_crate = rustc_public::local_crate();
    let crate_name = local_crate.name;
    if !should_analyze_crate(&crate_name) {
        return ControlFlow::Continue(());
    }

    let mono_items = collect_local_instances();
    if mono_items.is_empty() {
        return ControlFlow::Continue(());
    }
    if let Some(sync_adts) = SyncAdts::collect(tcx) {
        for sync_adt in sync_adts.sync_adts {
            eprintln!("{:?}", sync_adt);
        }
    }

    let analysis = ResourceIdentityAnalysis::new();
    let flow = analysis.analyze_crate(&mono_items);
    emit_resource_report(&crate_name, &flow);

    ControlFlow::Continue(())
}

fn should_analyze_crate(crate_name: &str) -> bool {
    AnalysisScope::from_env().allows(crate_name)
}

fn normalize_crate_name(name: &str) -> String {
    name.replace('-', "_")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AnalysisScopeKind {
    Workspace,
    LocalOnly,
    All,
    Custom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AnalysisScopeBase {
    Workspace,
    LocalOnly,
}

#[derive(Clone, Debug)]
struct AnalysisScope {
    kind: AnalysisScopeKind,
    custom_base: AnalysisScopeBase,
    local_targets: HashSet<String>,
    third_party_allowlist: HashSet<String>,
    workspace_roots: Vec<String>,
}

impl AnalysisScope {
    fn from_env() -> Self {
        Self {
            kind: env_scope_kind(),
            custom_base: env_scope_base(),
            local_targets: env_crate_list(&[
                "LOCKBUD_LOCAL_CRATE",
                "LOCKBUD_TARGET_CRATE",
                "TARGET_CRATE_NAME",
            ]),
            third_party_allowlist: env_crate_list(&[
                "LOCKBUD_THIRD_PARTY_ALLOWLIST",
                "LOCKBUD_ALLOWLIST",
            ]),
            workspace_roots: env_path_list(&["LOCKBUD_WORKSPACE_ROOTS", "LOCKBUD_WORKSPACE_ROOT"]),
        }
    }

    fn allows(&self, crate_name: &str) -> bool {
        match self.kind {
            AnalysisScopeKind::Workspace => self.is_workspace_crate(crate_name),
            AnalysisScopeKind::LocalOnly => self.is_local_crate(crate_name),
            AnalysisScopeKind::All => true,
            AnalysisScopeKind::Custom => {
                let base_allows = match self.custom_base {
                    AnalysisScopeBase::Workspace => self.is_workspace_crate(crate_name),
                    AnalysisScopeBase::LocalOnly => self.is_local_crate(crate_name),
                };
                base_allows || self.is_allowlisted_third_party(crate_name)
            }
        }
    }

    fn is_local_crate(&self, crate_name: &str) -> bool {
        let normalized = normalize_crate_name(crate_name);
        if !self.local_targets.is_empty() {
            self.local_targets.contains(&normalized)
        } else {
            is_cargo_primary_package()
        }
    }

    fn is_workspace_crate(&self, crate_name: &str) -> bool {
        self.is_local_crate(crate_name) || self.manifest_dir_is_in_workspace()
    }

    fn is_allowlisted_third_party(&self, crate_name: &str) -> bool {
        self.third_party_allowlist
            .contains(&normalize_crate_name(crate_name))
    }

    fn manifest_dir_is_in_workspace(&self) -> bool {
        let Ok(manifest_dir) = env::var("CARGO_MANIFEST_DIR") else {
            return false;
        };
        self.workspace_roots
            .iter()
            .any(|root| manifest_dir == *root || manifest_dir.starts_with(&format!("{root}/")))
    }
}

fn env_scope_kind() -> AnalysisScopeKind {
    match env::var("LOCKBUD_ANALYSIS_SCOPE")
        .or_else(|_| env::var("LOCKBUD_SCOPE"))
        .unwrap_or_else(|_| "workspace".to_string())
        .to_ascii_lowercase()
        .as_str()
    {
        "local" | "local-only" | "local_only" => AnalysisScopeKind::LocalOnly,
        "all" => AnalysisScopeKind::All,
        "custom" => AnalysisScopeKind::Custom,
        _ => AnalysisScopeKind::Workspace,
    }
}

fn env_scope_base() -> AnalysisScopeBase {
    match env::var("LOCKBUD_ANALYSIS_BASE")
        .or_else(|_| env::var("LOCKBUD_SCOPE_BASE"))
        .unwrap_or_else(|_| "workspace".to_string())
        .to_ascii_lowercase()
        .as_str()
    {
        "local" | "local-only" | "local_only" => AnalysisScopeBase::LocalOnly,
        _ => AnalysisScopeBase::Workspace,
    }
}

fn env_crate_list(keys: &[&str]) -> HashSet<String> {
    keys.iter()
        .filter_map(|key| env::var(key).ok())
        .flat_map(|value| split_env_list(&value).into_iter())
        .map(|name| normalize_crate_name(&name))
        .filter(|name| !name.is_empty())
        .collect()
}

fn env_path_list(keys: &[&str]) -> Vec<String> {
    keys.iter()
        .filter_map(|key| env::var(key).ok())
        .flat_map(|value| split_env_list(&value).into_iter())
        .map(trim_trailing_slashes)
        .filter(|path| !path.is_empty())
        .collect()
}

fn split_env_list(value: &str) -> Vec<String> {
    value
        .split([',', ';'])
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(ToString::to_string)
        .collect()
}

fn trim_trailing_slashes(path: String) -> String {
    let trimmed = path.trim_end_matches('/').to_string();
    if trimmed.is_empty() { path } else { trimmed }
}

fn is_cargo_primary_package() -> bool {
    env::var("CARGO_PRIMARY_PACKAGE").is_ok_and(|value| value == "1")
}

#[cfg(test)]
mod scope_tests {
    use super::*;

    fn scope(
        kind: AnalysisScopeKind,
        custom_base: AnalysisScopeBase,
        local_targets: &[&str],
        third_party_allowlist: &[&str],
    ) -> AnalysisScope {
        AnalysisScope {
            kind,
            custom_base,
            local_targets: local_targets
                .iter()
                .map(|name| normalize_crate_name(name))
                .collect(),
            third_party_allowlist: third_party_allowlist
                .iter()
                .map(|name| normalize_crate_name(name))
                .collect(),
            workspace_roots: Vec::new(),
        }
    }

    #[test]
    fn local_only_scope_uses_local_targets() {
        let scope = scope(
            AnalysisScopeKind::LocalOnly,
            AnalysisScopeBase::Workspace,
            &["my-crate"],
            &[],
        );

        assert!(scope.allows("my_crate"));
        assert!(!scope.allows("dependency"));
    }

    #[test]
    fn all_scope_includes_third_party() {
        let scope = scope(
            AnalysisScopeKind::All,
            AnalysisScopeBase::Workspace,
            &["my-crate"],
            &[],
        );

        assert!(scope.allows("my_crate"));
        assert!(scope.allows("dependency"));
    }

    #[test]
    fn custom_scope_combines_base_and_allowlist() {
        let scope = scope(
            AnalysisScopeKind::Custom,
            AnalysisScopeBase::LocalOnly,
            &["my-crate"],
            &["third-party"],
        );

        assert!(scope.allows("my_crate"));
        assert!(scope.allows("third_party"));
        assert!(!scope.allows("other_dependency"));
    }
}

fn collect_local_instances() -> Vec<Instance> {
    // for local_item in rustc_public::all_local_items() {
    //     let is_collectible = if let Ok(instance) = Instance::try_from(local_item)
    //         && instance.has_body()
    //     {
    //         true
    //     } else {
    //         false
    //     };
    //     eprintln!("{:?}: {}", local_item.trimmed_name(), is_collectible);
    // }
    rustc_public::all_local_items()
        .into_iter()
        .filter_map(|item| Instance::try_from(item).ok())
        .filter(|instance| instance.has_body())
        .collect()
}

fn emit_resource_report(crate_name: &str, flow: &CrateResourceFlow) {
    let operation_count: usize = flow
        .flows
        .values()
        .map(|local_flow| local_flow.operations.len())
        .sum();
    let escape_count: usize = flow
        .flows
        .values()
        .map(|local_flow| local_flow.escapes.len())
        .sum();
    let warning_count: usize = flow
        .flows
        .values()
        .map(|local_flow| local_flow.warnings.len())
        .sum();

    if operation_count == 0 && escape_count == 0 && warning_count == 0 {
        emit_async_analysis_gap_if_relevant(crate_name, flow);
        return;
    }

    eprintln!(
        "lockbud-resource: crate={crate_name} functions={} operations={operation_count} escapes={escape_count} warnings={warning_count}",
        flow.flows.len()
    );

    for (function, local_flow) in &flow.flows {
        if local_flow.operations.is_empty()
            && local_flow.escapes.is_empty()
            && local_flow.warnings.is_empty()
        {
            continue;
        }

        eprintln!("lockbud-resource: function={function}");
        let operations = unique_report_operations(&local_flow.operations);
        for operation in &operations {
            eprintln!(
                "  op={:?} span={} resources=[{}]",
                operation.kind,
                operation_span(operation),
                format_resources(operation.resources.iter())
            );
        }
        emit_double_lock_findings(&operations);
        for escape in &local_flow.escapes {
            let span = escape
                .span
                .clone()
                .unwrap_or_else(|| loc_fallback(&escape.loc));
            eprintln!(
                "  escape={:?} span={} resource={}",
                escape.kind,
                span,
                format_resource(&escape.resource)
            );
        }
        for warning in &local_flow.warnings {
            eprintln!("  warning={warning:?}");
        }
    }

    emit_inter_method_struct_findings(flow);
    emit_channel_findings(flow);
    emit_async_analysis_gap_if_relevant(crate_name, flow);
}

fn emit_async_analysis_gap_if_relevant(crate_name: &str, flow: &CrateResourceFlow) {
    if !crate_looks_async(crate_name) {
        return;
    }
    let operation_count: usize = flow
        .flows
        .values()
        .map(|local_flow| local_flow.operations.len())
        .sum();
    if operation_count != 0 {
        return;
    }

    eprintln!(
        "lockbud-resource: finding={{\"AsyncAnalysisIncomplete\":{{\"bug_kind\":\"AsyncAnalysisIncomplete\",\"possibility\":\"Unknown\",\"diagnosis\":{{\"crate\":\"{}\",\"reason\":\"rustc_public did not expose analyzable coroutine bodies, so tokio mutex/channel/select waits could not be lowered to resource operations\"}},\"explanation\":\"Async deadlock detection needs coroutine MIR: awaited tokio mutex locks, channel sends/receives, and select branches must be represented as wait operations before Lockbud can build the async dependency graph\"}}}}",
        json_escape(crate_name),
    );
}

fn crate_looks_async(crate_name: &str) -> bool {
    crate_name.contains("tokio") || manifest_contains("tokio")
}

fn manifest_contains(needle: &str) -> bool {
    let Ok(dir) = env::var("CARGO_MANIFEST_DIR") else {
        return false;
    };
    std::fs::read_to_string(std::path::Path::new(&dir).join("Cargo.toml"))
        .is_ok_and(|manifest| manifest.contains(needle))
}

fn unique_report_operations(operations: &[ResourceOperation]) -> Vec<ResourceOperation> {
    let mut seen = HashSet::new();
    let mut unique = Vec::new();
    for operation in operations {
        let key = format!(
            "{:?}|{}|{}",
            operation.kind,
            operation_span(operation),
            format_resources(operation.resources.iter())
        );
        if seen.insert(key) {
            unique.push(operation.clone());
        }
    }
    unique
}

fn format_resources<'a>(resources: impl Iterator<Item = &'a ResourceId>) -> String {
    let mut labels: Vec<_> = resources.map(format_resource).collect();
    labels.sort();
    labels.join(", ")
}

fn format_resource(resource: &ResourceId) -> String {
    format!(
        "#{:?}:{}:{}",
        resource.key.0,
        resource_report_type(resource, None),
        format_origin(&resource.origin())
    )
}

fn emit_double_lock_findings(operations: &[ResourceOperation]) {
    let mut held: Vec<(ResourceId, &ResourceOperation)> = Vec::new();
    for operation in operations {
        match operation.kind {
            ResourceOperationKind::Lock
            | ResourceOperationKind::TryLock
            | ResourceOperationKind::RwRead
            | ResourceOperationKind::RwWrite => {
                for resource in &operation.resources {
                    if let Some((_, first)) = held.iter().find(|(held, first)| {
                        held == resource
                            && is_double_lock_pair(resource, &first.kind, &operation.kind)
                    }) {
                        eprintln!(
                            "  finding={{\"DoubleLock\":{{\"bug_kind\":\"DoubleLock\",\"possibility\":\"Definitely\",\"diagnosis\":{{\"first_lock_type\":\"{}\",\"first_lock_span\":\"{}\",\"second_lock_type\":\"{}\",\"second_lock_span\":\"{}\",\"callchains\":[]}},\"explanation\":\"The first lock is not released when acquiring the second lock\"}}}}",
                            json_escape(&resource_report_type(resource, Some(&first.kind))),
                            json_escape(&operation_span(first)),
                            json_escape(&resource_report_type(resource, Some(&operation.kind))),
                            json_escape(&operation_span(operation)),
                        );
                    }
                    held.push((resource.clone(), operation));
                }
            }
            ResourceOperationKind::UnlockByDrop => {
                held.retain(|(held_resource, _)| !operation.resources.contains(held_resource));
            }
            _ => {}
        }
    }
}

fn emit_inter_method_struct_findings(flow: &CrateResourceFlow) {
    let mut emitted = HashSet::new();
    for (caller, caller_flow) in &flow.flows {
        for call in &caller_flow.method_calls {
            let Some(callee_flow) = flow.flows.get(&call.callee) else {
                continue;
            };
            let held = held_locks_at_call(&caller_flow.operations, call);
            if held.is_empty() {
                continue;
            }

            for callee_op in lock_operations(&callee_flow.operations) {
                for resource in &callee_op.resources {
                    let Some(first) = held.get(resource) else {
                        continue;
                    };
                    if !is_struct_field_resource(resource) {
                        continue;
                    }
                    if !is_double_lock_pair(resource, &first.kind, &callee_op.kind) {
                        continue;
                    }

                    let key = format!(
                        "{}|{}|{}|{}|{}",
                        caller,
                        call.callee,
                        resource.key.0,
                        operation_span(first),
                        operation_span(callee_op)
                    );
                    if !emitted.insert(key) {
                        continue;
                    }

                    eprintln!(
                        "lockbud-resource: finding={{\"DoubleLock\":{{\"bug_kind\":\"DoubleLock\",\"possibility\":\"{}\",\"diagnosis\":{{\"first_lock_type\":\"{}\",\"first_lock_span\":\"{}\",\"second_lock_type\":\"{}\",\"second_lock_span\":\"{}\",\"callchains\":[[[\"{}\"]]],\"caller\":\"{}\",\"callee\":\"{}\",\"resource\":\"{}\"}},\"explanation\":\"A shared-reference method holds a struct-field lock while calling another method that may acquire the same field resource\"}}}}",
                        if is_self_receiver(call) {
                            "Definitely"
                        } else {
                            "Possibly"
                        },
                        json_escape(&resource_report_type(resource, Some(&first.kind))),
                        json_escape(&operation_span(first)),
                        json_escape(&resource_report_type(resource, Some(&callee_op.kind))),
                        json_escape(&operation_span(callee_op)),
                        json_escape(&method_call_span(call)),
                        json_escape(caller),
                        json_escape(&call.callee),
                        json_escape(&format_origin(&resource.origin())),
                    );
                }
            }
        }
    }

    emit_lock_order_cycle_findings(flow);
}

#[derive(Clone)]
struct LockOrderEdge {
    function: String,
    from: ResourceId,
    to: ResourceId,
    from_op: ResourceOperation,
    to_op: ResourceOperation,
}

fn emit_lock_order_cycle_findings(flow: &CrateResourceFlow) {
    let mut by_adt: HashMap<String, Vec<LockOrderEdge>> = HashMap::new();
    for (function, local_flow) in &flow.flows {
        let locks: Vec<_> = lock_operations(&local_flow.operations)
            .filter(|operation| operation.resources.iter().any(is_struct_field_resource))
            .cloned()
            .collect();

        for pair in locks.windows(2) {
            let left = &pair[0];
            let right = &pair[1];
            for from in left
                .resources
                .iter()
                .filter(|resource| is_struct_field_resource(resource))
            {
                for to in right
                    .resources
                    .iter()
                    .filter(|resource| is_struct_field_resource(resource))
                {
                    if from == to {
                        continue;
                    }
                    if let Some(adt) = resource_adt(from)
                        && resource_adt(to).as_deref() == Some(&adt)
                    {
                        by_adt.entry(adt).or_default().push(LockOrderEdge {
                            function: function.clone(),
                            from: from.clone(),
                            to: to.clone(),
                            from_op: left.clone(),
                            to_op: right.clone(),
                        });
                    }
                }
            }
        }
    }

    let mut emitted = HashSet::new();
    for (adt, edges) in by_adt {
        if let Some(cycle) = find_lock_order_cycle(&edges) {
            let cycle_key = cycle
                .iter()
                .map(|edge| format!("{}>{}", edge.from.key.0, edge.to.key.0))
                .collect::<Vec<_>>()
                .join("|");
            if !emitted.insert(format!("{adt}|{cycle_key}")) {
                continue;
            }

            let order = cycle
                .iter()
                .map(|edge| {
                    format!(
                        "{{\"method\":\"{}\",\"first_lock_type\":\"{}\",\"first_lock_span\":\"{}\",\"second_lock_type\":\"{}\",\"second_lock_span\":\"{}\",\"order\":\"{} -> {}\"}}",
                        json_escape(&edge.function),
                        json_escape(&resource_report_type(&edge.from, Some(&edge.from_op.kind))),
                        json_escape(&operation_span(&edge.from_op)),
                        json_escape(&resource_report_type(&edge.to, Some(&edge.to_op.kind))),
                        json_escape(&operation_span(&edge.to_op)),
                        json_escape(&format_origin(&edge.from.origin())),
                        json_escape(&format_origin(&edge.to.origin())),
                    )
                })
                .collect::<Vec<_>>()
                .join(",");

            eprintln!(
                "lockbud-resource: finding={{\"LockOrderCycle\":{{\"bug_kind\":\"LockOrderCycle\",\"possibility\":\"Possibly\",\"diagnosis\":{{\"adt\":\"{}\",\"cycle\":[{}]}},\"explanation\":\"Shared-reference methods acquire struct-field resources in a cyclic order; concurrent calls on the same instance may deadlock\"}}}}",
                json_escape(&adt),
                order
            );
        }
    }
}

#[derive(Clone)]
struct ChannelOpEvidence {
    function: String,
    operation: ResourceOperation,
    held_locks: HashMap<ResourceId, ResourceOperation>,
}

fn emit_channel_findings(flow: &CrateResourceFlow) {
    let mut channel_ops: HashMap<ResourceId, Vec<ChannelOpEvidence>> = HashMap::new();

    for (function, local_flow) in &flow.flows {
        let operations = unique_report_operations(&local_flow.operations);
        for operation in &operations {
            if !is_channel_wait_operation(&operation.kind) {
                continue;
            }
            for channel in operation
                .resources
                .iter()
                .filter(|resource| matches!(resource.kind(), ResourceKind::Channel(_)))
            {
                channel_ops
                    .entry(channel.clone())
                    .or_default()
                    .push(ChannelOpEvidence {
                        function: function.clone(),
                        operation: operation.clone(),
                        held_locks: held_locks_at_operation(&operations, operation)
                            .into_iter()
                            .map(|(resource, op)| (resource, op.clone()))
                            .collect(),
                    });
            }
        }
    }

    emit_channel_orphan_findings(&channel_ops);
    emit_sync_channel_order_findings(&channel_ops);
    emit_channel_lock_findings(&channel_ops);
}

fn emit_channel_orphan_findings(channel_ops: &HashMap<ResourceId, Vec<ChannelOpEvidence>>) {
    let mut emitted = HashSet::new();
    for (channel, operations) in channel_ops {
        let has_send = operations
            .iter()
            .any(|evidence| evidence.operation.kind == ResourceOperationKind::Send);
        if has_send {
            continue;
        }
        for recv in operations
            .iter()
            .filter(|evidence| evidence.operation.kind == ResourceOperationKind::Recv)
        {
            let key = format!(
                "orphan|{}|{}",
                channel.key.0,
                operation_span(&recv.operation)
            );
            if !emitted.insert(key) {
                continue;
            }
            eprintln!(
                "lockbud-resource: finding={{\"ChannelRecvWithoutSend\":{{\"bug_kind\":\"ChannelRecvWithoutSend\",\"possibility\":\"Definitely\",\"diagnosis\":{{\"channel\":\"{}\",\"channel_type\":\"{}\",\"recv_span\":\"{}\",\"recv_function\":\"{}\",\"blocking_operation\":\"Recv\"}},\"explanation\":\"A blocking receive is executed on a channel for which this crate contains no matching send operation; if a sender endpoint remains alive, the receive can wait forever\"}}}}",
                json_escape(&format_origin(&channel.origin())),
                json_escape(&resource_report_type(channel, Some(&recv.operation.kind))),
                json_escape(&operation_span(&recv.operation)),
                json_escape(&recv.function),
            );
        }
    }
}

fn emit_sync_channel_order_findings(channel_ops: &HashMap<ResourceId, Vec<ChannelOpEvidence>>) {
    let mut emitted = HashSet::new();
    for (channel, operations) in channel_ops {
        if !matches!(
            channel.kind(),
            ResourceKind::Channel(ChannelKind::StdSyncMpsc)
        ) {
            continue;
        }
        let mut ordered = operations.clone();
        ordered.sort_by_key(|evidence| loc_sort_key(&evidence.operation.loc));
        let mut seen_recv = false;
        for evidence in ordered {
            match evidence.operation.kind {
                ResourceOperationKind::Recv | ResourceOperationKind::TryRecv => {
                    seen_recv = true;
                }
                ResourceOperationKind::Send if !seen_recv => {
                    let key = format!(
                        "sync-send-before-recv|{}|{}",
                        channel.key.0,
                        operation_span(&evidence.operation)
                    );
                    if !emitted.insert(key) {
                        continue;
                    }
                    eprintln!(
                        "lockbud-resource: finding={{\"SyncChannelSendBeforeRecv\":{{\"bug_kind\":\"SyncChannelSendBeforeRecv\",\"possibility\":\"Possibly\",\"diagnosis\":{{\"channel\":\"{}\",\"channel_type\":\"{}\",\"send_span\":\"{}\",\"send_function\":\"{}\",\"blocking_operation\":\"Send\",\"known_prior_recv\":false}},\"explanation\":\"A send on a synchronous channel appears before any receive on the same channel. This is definitely blocking for zero-capacity sync_channel(0), and may block for bounded channels when the buffer is full\"}}}}",
                        json_escape(&format_origin(&channel.origin())),
                        json_escape(&resource_report_type(
                            channel,
                            Some(&evidence.operation.kind)
                        )),
                        json_escape(&operation_span(&evidence.operation)),
                        json_escape(&evidence.function),
                    );
                }
                _ => {}
            }
        }
    }
}

fn emit_channel_lock_findings(channel_ops: &HashMap<ResourceId, Vec<ChannelOpEvidence>>) {
    let mut emitted_waits = HashSet::new();
    let mut emitted_cycles = HashSet::new();

    for (channel, operations) in channel_ops {
        for wait in operations.iter().filter(|evidence| {
            is_blocking_channel_operation(&evidence.operation.kind)
                && !evidence.held_locks.is_empty()
        }) {
            for (lock, lock_op) in &wait.held_locks {
                let key = format!(
                    "held-wait|{}|{}|{}",
                    channel.key.0,
                    lock.key.0,
                    operation_span(&wait.operation)
                );
                if emitted_waits.insert(key) {
                    eprintln!(
                        "lockbud-resource: finding={{\"LockHeldAcrossChannelWait\":{{\"bug_kind\":\"LockHeldAcrossChannelWait\",\"possibility\":\"Possibly\",\"diagnosis\":{{\"lock_type\":\"{}\",\"lock_span\":\"{}\",\"channel\":\"{}\",\"channel_type\":\"{}\",\"wait_kind\":\"{:?}\",\"wait_span\":\"{}\",\"function\":\"{}\"}},\"explanation\":\"A blocking channel operation is reached while a lock guard is still live. If the matching sender or receiver needs the same lock, the program can deadlock\"}}}}",
                        json_escape(&resource_report_type(lock, Some(&lock_op.kind))),
                        json_escape(&operation_span(lock_op)),
                        json_escape(&format_origin(&channel.origin())),
                        json_escape(&resource_report_type(channel, Some(&wait.operation.kind))),
                        wait.operation.kind,
                        json_escape(&operation_span(&wait.operation)),
                        json_escape(&wait.function),
                    );
                }

                for peer in operations.iter().filter(|peer| {
                    peer.operation.kind != wait.operation.kind && peer.held_locks.contains_key(lock)
                }) {
                    let mut wait_pair = [
                        operation_span(&wait.operation),
                        operation_span(&peer.operation),
                    ];
                    wait_pair.sort();
                    let cycle_key = format!(
                        "channel-lock-cycle|{}|{}|{}|{}",
                        channel.key.0, lock.key.0, wait_pair[0], wait_pair[1]
                    );
                    if !emitted_cycles.insert(cycle_key) {
                        continue;
                    }
                    let peer_lock = peer.held_locks.get(lock).unwrap_or(lock_op);
                    eprintln!(
                        "lockbud-resource: finding={{\"ChannelLockCycle\":{{\"bug_kind\":\"ChannelLockCycle\",\"possibility\":\"Possibly\",\"diagnosis\":{{\"channel\":\"{}\",\"channel_type\":\"{}\",\"lock_type\":\"{}\",\"first_wait\":{{\"function\":\"{}\",\"kind\":\"{:?}\",\"span\":\"{}\",\"held_lock_span\":\"{}\"}},\"peer_wait\":{{\"function\":\"{}\",\"kind\":\"{:?}\",\"span\":\"{}\",\"held_lock_span\":\"{}\"}}}},\"explanation\":\"Both sides of a channel dependency can be reached while holding the same lock. If either side waits for the other, the lock prevents progress\"}}}}",
                        json_escape(&format_origin(&channel.origin())),
                        json_escape(&resource_report_type(channel, Some(&wait.operation.kind))),
                        json_escape(&resource_report_type(lock, Some(&lock_op.kind))),
                        json_escape(&wait.function),
                        wait.operation.kind,
                        json_escape(&operation_span(&wait.operation)),
                        json_escape(&operation_span(lock_op)),
                        json_escape(&peer.function),
                        peer.operation.kind,
                        json_escape(&operation_span(&peer.operation)),
                        json_escape(&operation_span(peer_lock)),
                    );
                }
            }
        }
    }
}

fn held_locks_at_operation<'a>(
    operations: &'a [ResourceOperation],
    target: &ResourceOperation,
) -> HashMap<ResourceId, &'a ResourceOperation> {
    let mut events: Vec<_> = operations
        .iter()
        .filter(|operation| loc_sort_key(&operation.loc) <= loc_sort_key(&target.loc))
        .collect();
    events.sort_by_key(|operation| loc_sort_key(&operation.loc));

    let mut held = HashMap::new();
    for operation in events {
        if std::ptr::eq(operation, target)
            || (operation.kind == target.kind
                && operation_span(operation) == operation_span(target)
                && operation.resources == target.resources)
        {
            break;
        }
        match operation.kind {
            ResourceOperationKind::Lock
            | ResourceOperationKind::TryLock
            | ResourceOperationKind::RwRead
            | ResourceOperationKind::RwWrite => {
                for resource in &operation.resources {
                    held.entry(resource.clone()).or_insert(operation);
                }
            }
            ResourceOperationKind::UnlockByDrop => {
                for resource in &operation.resources {
                    held.remove(resource);
                }
            }
            _ => {}
        }
    }
    held
}

fn is_channel_wait_operation(kind: &ResourceOperationKind) -> bool {
    matches!(
        kind,
        ResourceOperationKind::ChannelCreate
            | ResourceOperationKind::Send
            | ResourceOperationKind::Recv
            | ResourceOperationKind::TryRecv
    )
}

fn is_blocking_channel_operation(kind: &ResourceOperationKind) -> bool {
    matches!(
        kind,
        ResourceOperationKind::Send | ResourceOperationKind::Recv
    )
}

fn find_lock_order_cycle(edges: &[LockOrderEdge]) -> Option<Vec<LockOrderEdge>> {
    for start in edges {
        let mut path = vec![start.clone()];
        if dfs_lock_cycle(edges, &start.to, &start.from, &mut path) {
            return Some(path);
        }
    }
    None
}

fn dfs_lock_cycle(
    edges: &[LockOrderEdge],
    current: &ResourceId,
    target: &ResourceId,
    path: &mut Vec<LockOrderEdge>,
) -> bool {
    if current == target {
        return true;
    }
    if path.len() > edges.len() {
        return false;
    }

    for edge in edges.iter().filter(|edge| &edge.from == current) {
        if path
            .iter()
            .any(|seen| seen.from == edge.from && seen.to == edge.to)
        {
            continue;
        }
        path.push(edge.clone());
        if dfs_lock_cycle(edges, &edge.to, target, path) {
            return true;
        }
        path.pop();
    }
    false
}

fn held_locks_at_call<'a>(
    operations: &'a [ResourceOperation],
    call: &ResourceMethodCall,
) -> HashMap<ResourceId, &'a ResourceOperation> {
    let mut events: Vec<_> = operations
        .iter()
        .filter(|operation| loc_sort_key(&operation.loc) <= loc_sort_key(&call.loc))
        .collect();
    events.sort_by_key(|operation| loc_sort_key(&operation.loc));

    let mut held = HashMap::new();
    for operation in events {
        match operation.kind {
            ResourceOperationKind::Lock
            | ResourceOperationKind::TryLock
            | ResourceOperationKind::RwRead
            | ResourceOperationKind::RwWrite => {
                for resource in &operation.resources {
                    held.entry(resource.clone()).or_insert(operation);
                }
            }
            ResourceOperationKind::UnlockByDrop => {
                for resource in &operation.resources {
                    held.remove(resource);
                }
            }
            _ => {}
        }
    }
    held
}

fn lock_operations(operations: &[ResourceOperation]) -> impl Iterator<Item = &ResourceOperation> {
    operations.iter().filter(|operation| {
        matches!(
            operation.kind,
            ResourceOperationKind::Lock
                | ResourceOperationKind::TryLock
                | ResourceOperationKind::RwRead
                | ResourceOperationKind::RwWrite
        )
    })
}

fn is_struct_field_resource(resource: &ResourceId) -> bool {
    matches!(resource.origin(), ResourceOrigin::StructField { .. })
}

fn method_call_span(call: &ResourceMethodCall) -> String {
    call.span.clone().unwrap_or_else(|| loc_fallback(&call.loc))
}

fn is_self_receiver(call: &ResourceMethodCall) -> bool {
    call.receiver
        .as_ref()
        .and_then(|receiver| receiver.field_path_from_self(1))
        .is_some_and(|path| path.0.is_empty())
}

fn resource_adt(resource: &ResourceId) -> Option<String> {
    match &resource.origin() {
        ResourceOrigin::StructField { adt_path, .. } => Some(adt_path.clone()),
        _ => None,
    }
}

fn loc_sort_key(loc: &analysis::resource::place::MirLocation) -> (usize, usize) {
    (loc.block_id, loc.inst_id.unwrap_or(usize::MAX))
}

fn is_double_lock_pair(
    resource: &ResourceId,
    first: &ResourceOperationKind,
    second: &ResourceOperationKind,
) -> bool {
    match resource.kind() {
        ResourceKind::Mutex => true,
        ResourceKind::RwLock => !matches!(
            (first, second),
            (ResourceOperationKind::RwRead, ResourceOperationKind::RwRead)
        ),
        _ => true,
    }
}

fn operation_span(operation: &ResourceOperation) -> String {
    operation
        .span
        .clone()
        .unwrap_or_else(|| loc_fallback(&operation.loc))
}

fn loc_fallback(loc: &analysis::resource::place::MirLocation) -> String {
    format!("bb{}:{:?}", loc.block_id, loc.inst_id)
}

fn resource_report_type(
    resource: &ResourceId,
    operation: Option<&ResourceOperationKind>,
) -> String {
    let origin = resource.origin();
    let ty = resource_origin_type(&origin);
    let inner = ty
        .and_then(protected_data_type)
        .unwrap_or_else(|| "unknown".to_string());
    let family = ty.map(lock_family).unwrap_or("Resource");

    match (&resource.kind(), operation) {
        (ResourceKind::Mutex, _) => format!("{family}Mutex({inner})"),
        (ResourceKind::RwLock, Some(ResourceOperationKind::RwRead)) => {
            format!("{family}Read({inner})")
        }
        (ResourceKind::RwLock, Some(ResourceOperationKind::RwWrite)) => {
            format!("{family}Write({inner})")
        }
        (ResourceKind::RwLock, _) => format!("{family}RwLock({inner})"),
        (ResourceKind::Atomic(kind), _) => format_atomic_type(kind, ty, &inner),
        (ResourceKind::Channel(kind), _) => format!("{kind:?}Channel"),
        _ => format!("{:?}", resource.kind()),
    }
}

fn resource_origin_type(origin: &ResourceOrigin) -> Option<&str> {
    match origin {
        ResourceOrigin::Static { ty, .. }
        | ResourceOrigin::Local { ty, .. }
        | ResourceOrigin::Argument { ty, .. }
        | ResourceOrigin::Allocation { ty, .. }
        | ResourceOrigin::Unknown { ty, .. } => Some(ty),
        ResourceOrigin::StructField { field_ty, .. } => Some(field_ty),
        ResourceOrigin::Channel { ty, .. } => Some(ty),
    }
}

fn lock_family(ty: &str) -> &'static str {
    if ty.contains("parking_lot") {
        "ParkingLot"
    } else if ty.contains("spin") {
        "Spin"
    } else if ty.contains("tokio::sync") {
        "Tokio"
    } else if ty.contains("std::sync") {
        "Std"
    } else {
        "Custom"
    }
}

fn protected_data_type(ty: &str) -> Option<String> {
    let generic_types = generic_type_arguments(ty);
    generic_types.last().map(|arg| pretty_type(arg))
}

fn format_atomic_type(kind: &AtomicKind, ty: Option<&str>, fallback_inner: &str) -> String {
    if let Some(ty) = ty
        && let Some(head) = type_head_name(ty)
        && let Some(name) = head.rsplit("::").next()
    {
        return name.to_string();
    }
    match kind {
        AtomicKind::Bool => "AtomicBool".to_string(),
        AtomicKind::I8 => "AtomicI8".to_string(),
        AtomicKind::I16 => "AtomicI16".to_string(),
        AtomicKind::I32 => "AtomicI32".to_string(),
        AtomicKind::I64 => "AtomicI64".to_string(),
        AtomicKind::Isize => "AtomicIsize".to_string(),
        AtomicKind::U8 => "AtomicU8".to_string(),
        AtomicKind::U16 => "AtomicU16".to_string(),
        AtomicKind::U32 => "AtomicU32".to_string(),
        AtomicKind::U64 => "AtomicU64".to_string(),
        AtomicKind::Usize => "AtomicUsize".to_string(),
        AtomicKind::Ptr => format!("AtomicPtr({fallback_inner})"),
        AtomicKind::Unknown => format!("Atomic({fallback_inner})"),
    }
}

fn format_origin(origin: &ResourceOrigin) -> String {
    match origin {
        ResourceOrigin::Static { def_path, .. } => format!("static({def_path})"),
        ResourceOrigin::StructField {
            adt_path,
            field_path,
            ..
        } => format!("field({adt_path}::{field_path:?})"),
        ResourceOrigin::Local { function, loc, ty } => format!(
            "local({function}@bb{}:{:?}:{})",
            loc.block_id,
            loc.inst_id,
            short_type(ty)
        ),
        ResourceOrigin::Argument {
            function,
            local,
            ty,
        } => format!("arg({function}::{local}:{})", short_type(ty)),
        ResourceOrigin::Allocation {
            function,
            loc,
            allocator,
            ..
        } => format!(
            "allocation({function}@bb{}:{:?}:{allocator:?})",
            loc.block_id, loc.inst_id
        ),
        ResourceOrigin::Channel {
            function,
            loc,
            channel_kind,
            ..
        } => format!(
            "channel({function}@bb{}:{:?}:{channel_kind:?})",
            loc.block_id, loc.inst_id
        ),
        ResourceOrigin::Unknown { reason, ty } => {
            format!("unknown({}:{})", reason, short_type(ty))
        }
    }
}

fn short_type(ty: &str) -> String {
    if let Some(name) = type_head_name(ty) {
        if let Some(inner) = protected_data_type(ty)
            && (name.contains("Mutex") || name.contains("RwLock"))
        {
            return format!("{name}<{inner}>");
        }
        return name.to_string();
    }
    pretty_primitive_type(ty).unwrap_or_else(|| {
        const MAX_LEN: usize = 80;
        if ty.len() <= MAX_LEN {
            ty.to_string()
        } else {
            format!("{}...", &ty[..MAX_LEN])
        }
    })
}

fn type_head_name(ty: &str) -> Option<&str> {
    ty.split_once("name: \"")
        .and_then(|(_, after_name)| after_name.split_once('"').map(|(name, _)| name))
}

fn pretty_type(ty: &str) -> String {
    if let Some(primitive) = pretty_primitive_type(ty) {
        return primitive;
    }
    if let Some(name) = type_head_name(ty) {
        let short = name.rsplit("::").next().unwrap_or(name);
        let args = generic_type_arguments(ty);
        if args.is_empty() {
            short.to_string()
        } else {
            let rendered: Vec<_> = args.iter().map(|arg| pretty_type(arg)).collect();
            format!("{short}<{}>", rendered.join(", "))
        }
    } else {
        const MAX_LEN: usize = 80;
        if ty.len() <= MAX_LEN {
            ty.to_string()
        } else {
            format!("{}...", &ty[..MAX_LEN])
        }
    }
}

fn pretty_primitive_type(ty: &str) -> Option<String> {
    let primitives = [
        ("RigidTy(Bool)", "bool"),
        ("RigidTy(Char)", "char"),
        ("RigidTy(Str)", "str"),
        ("RigidTy(Int(I8))", "i8"),
        ("RigidTy(Int(I16))", "i16"),
        ("RigidTy(Int(I32))", "i32"),
        ("RigidTy(Int(I64))", "i64"),
        ("RigidTy(Int(I128))", "i128"),
        ("RigidTy(Int(Isize))", "isize"),
        ("RigidTy(Uint(U8))", "u8"),
        ("RigidTy(Uint(U16))", "u16"),
        ("RigidTy(Uint(U32))", "u32"),
        ("RigidTy(Uint(U64))", "u64"),
        ("RigidTy(Uint(U128))", "u128"),
        ("RigidTy(Uint(Usize))", "usize"),
        ("RigidTy(Float(F32))", "f32"),
        ("RigidTy(Float(F64))", "f64"),
        ("RigidTy(Tuple([]))", "()"),
    ];
    primitives.iter().find_map(|(needle, label)| {
        if ty.contains(needle) {
            Some((*label).to_string())
        } else {
            None
        }
    })
}

fn generic_type_arguments(ty: &str) -> Vec<String> {
    let Some(args_start) = ty.find("GenericArgs([") else {
        return Vec::new();
    };
    let mut args = Vec::new();
    let mut depth_paren = 0usize;
    let mut depth_bracket = 0usize;
    let mut depth_brace = 0usize;
    let mut entry_start = args_start + "GenericArgs([".len();
    let bytes = ty.as_bytes();
    let mut idx = entry_start;
    while idx < bytes.len() {
        match bytes[idx] as char {
            '(' => depth_paren += 1,
            ')' => depth_paren = depth_paren.saturating_sub(1),
            '[' => depth_bracket += 1,
            ']' if depth_paren == 0 && depth_bracket == 0 && depth_brace == 0 => {
                push_type_arg(&mut args, &ty[entry_start..idx]);
                break;
            }
            ']' => depth_bracket = depth_bracket.saturating_sub(1),
            '{' => depth_brace += 1,
            '}' => depth_brace = depth_brace.saturating_sub(1),
            ',' if depth_paren == 0 && depth_bracket == 0 && depth_brace == 0 => {
                push_type_arg(&mut args, &ty[entry_start..idx]);
                entry_start = idx + 1;
            }
            _ => {}
        }
        idx += 1;
    }
    args
}

fn push_type_arg(args: &mut Vec<String>, entry: &str) {
    let entry = entry.trim();
    if let Some(inner) = entry
        .strip_prefix("Type(")
        .and_then(|arg| arg.strip_suffix(')'))
    {
        args.push(inner.to_string());
    }
}

fn json_escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            ch if ch.is_control() => escaped.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => escaped.push(ch),
        }
    }
    escaped
}
