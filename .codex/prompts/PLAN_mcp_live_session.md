Below is a Codex-ready overnight PLAN. Save it as something like:

```bash
.codex/prompts/PLAN_mcp_live_session.md
```

---

# PLAN: Restructure lockbud into MCP-style Live Session Server + Query Client

## Goal

Restructure `lockbud` from a one-shot `rustc_public` MIR analyzer into an **agent-friendly live analysis system**.

The new architecture must support:

1. A long-lived backend session that keeps `TyCtxt` alive during one crate analysis.
2. A client/query layer that talks to the backend using JSON protocol, later MCP-compatible.
3. Cached analysis facts and derived results stored in session context.
4. Diagnostics designed for both agents and humans.
5. All existing test/demo crates under `toys/*` must pass.
6. `reth/*` analysis path must still work or degrade gracefully with clear errors.

---

# 0. Current Problem

Current lockbud is approximately:

```rust
fn main() -> ExitCode {
    let rustc_args: Vec<String> = env::args().collect();
    match run_with_tcx!(&rustc_args, long_session) {
        Ok(_) | Err(CompilerError::Skipped | CompilerError::Interrupted(_)) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}
```

This is still tied to one compiler invocation.

The new design should turn this compiler callback into a **live backend session**:

```text
rustc creates TyCtxt
        ↓
lockbud starts backend session
        ↓
agent/client sends JSON queries
        ↓
backend performs on-demand rustc_public MIR analysis
        ↓
backend caches results in session context
        ↓
client receives structured diagnostics/facts
        ↓
exit command releases TyCtxt
```

---

# 1. Target Architecture

Implement this architecture:

```text
crates/
  lockbud-protocol/
    Request/Response schema
    diagnosis schema
    fact schema
    JSON serialization

  lockbud-session/
    LiveSession<'tcx>
    session context
    cache
    query dispatch
    rustc_public MIR analysis entrypoints

  lockbud-server/
    TCP JSONL server first
    later MCP-compatible transport
    owns request routing but never touches TyCtxt directly

  lockbud-client/
    CLI client to send JSON queries
    interactive REPL mode
    one-shot query mode

  lockbud-driver/
    rustc_public plugin / run_with_tcx entry
```

If current project layout is simpler, implement these as Rust modules first:

```text
src/protocol.rs
src/session.rs
src/server.rs
src/client.rs
src/diagnostic.rs
src/cache.rs
```

Then split into crates later only if needed.

---

# 2. Hard Invariants

Codex must preserve these invariants:

## 2.1 `TyCtxt` Ownership

Only the compiler callback thread may touch `TyCtxt`.

Allowed:

```text
LiveSession<'tcx> owns TyCtxt<'tcx>
LiveSession handles requests synchronously
Server thread sends RequestEnvelope over channel
```

Forbidden:

```text
moving TyCtxt into TCP thread
storing TyCtxt in global static
returning rustc_public/rustc_middle objects to client
serializing raw DefId/TyCtxt/Ty
```

## 2.2 External Protocol Must Use Stable JSON

All responses must be JSON-serializable stable views:

```text
FunctionId
TypeId
ResourceId
OpId
SpanView
DiagnosticView
FactView
```

Do not expose raw compiler internals directly.

## 2.3 Human Logs vs Protocol Output

Use:

```text
stderr/eprintln! for logs
TCP stream for JSON responses
```

Do not mix human logs into JSON responses.

---

# 3. Protocol Design

Create `protocol.rs`.

## 3.1 Request

```rust
#[derive(Debug, Clone, Deserialize)]
pub struct Request {
    pub id: u64,
    pub method: String,

    #[serde(default)]
    pub params: serde_json::Value,
}
```

## 3.2 Response

```rust
#[derive(Debug, Clone, Serialize)]
pub struct Response {
    pub id: u64,
    pub ok: bool,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ProtocolError>,
}
```

## 3.3 ProtocolError

```rust
#[derive(Debug, Clone, Serialize)]
pub struct ProtocolError {
    pub code: String,
    pub message: String,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
}
```

Use stable error codes:

```text
unknown_method
invalid_params
analysis_failed
crate_skipped
function_not_found
type_not_found
internal_error
unsupported_query
```

## 3.4 RequestEnvelope

```rust
pub struct RequestEnvelope {
    pub request: Request,
    pub response_tx: std::sync::mpsc::Sender<Response>,
}
```

---

# 4. Required Methods

Implement these methods first.

## 4.1 `ping`

Input:

```json
{"id":1,"method":"ping"}
```

Output:

```json
{"id":1,"ok":true,"result":"pong"}
```

## 4.2 `session.info`

Returns crate/session info.

Output shape:

```json
{
  "crate_name": "manual_impl_sync",
  "crate_id": "manual_impl_sync",
  "backend": "rustc_public",
  "mode": "live_tcx",
  "capabilities": [
    "sync_adts",
    "function.search",
    "diagnostics.run"
  ]
}
```

## 4.3 `sync_adts`

Current existing analysis.

Output shape:

```json
{
  "items": [
    {
      "type_id": "type:manual_impl_sync::Foo",
      "name": "Foo",
      "def_path": "manual_impl_sync::Foo",
      "span": {
        "file": "src/lib.rs",
        "line": 10,
        "column": 1
      },
      "reason": "ADT implements Sync"
    }
  ]
}
```

If span is unavailable, use `null`.

## 4.4 `function.search`

Input:

```json
{
  "id": 2,
  "method": "function.search",
  "params": {
    "query": "lock"
  }
}
```

Output:

```json
{
  "items": [
    {
      "function_id": "fn:crate::path::foo",
      "name": "foo",
      "def_path": "crate::path::foo",
      "span": {}
    }
  ]
}
```

If this is hard, implement a stub returning empty list first, but keep schema stable.

## 4.5 `diagnostics.run`

Input:

```json
{
  "id": 3,
  "method": "diagnostics.run",
  "params": {
    "analysis": "sync_adts",
    "scope": "crate"
  }
}
```

Output:

```json
{
  "diagnostics": [
    {
      "id": "diag:sync_adts:1",
      "kind": "sync_adt",
      "severity": "info",
      "confidence": "must",
      "title": "ADT implements Sync",
      "summary": "Type Foo implements Sync and may be shared across threads.",
      "primary_span": {},
      "evidence": [],
      "agent_hints": []
    }
  ]
}
```

## 4.6 `cache.summary`

Return cache status:

```json
{
  "facts": {
    "functions": 120,
    "types": 42,
    "sync_adts": 8
  },
  "analyses": {
    "sync_adts": {
      "computed": true,
      "items": 8
    }
  }
}
```

## 4.7 `exit`

Must terminate backend gracefully.

---

# 5. Backend Server

Replace stdin-based reader with TCP JSONL.

Create `server.rs`.

## 5.1 TCP Server

Implement:

```rust
pub fn spawn_tcp_server(
    addr: &str,
    request_tx: std::sync::mpsc::Sender<RequestEnvelope>,
) -> std::thread::JoinHandle<()>;
```

Behavior:

```text
bind 127.0.0.1:7878
accept clients
read one JSON request per line
send request to compiler thread
wait for response
write one JSON response per line
continue until exit
```

Important:

```text
TCP server thread does not touch TyCtxt
TCP server thread only parses JSON and writes JSON
```

## 5.2 Port Config

Read port from env var:

```text
LOCKBUD_SERVER_ADDR
```

Default:

```text
127.0.0.1:7878
```

Example:

```bash
LOCKBUD_SERVER_ADDR=127.0.0.1:7879 cargo ...
```

## 5.3 Address Already in Use

If bind fails, print a clear error:

```text
[lockbud] failed to bind 127.0.0.1:7878: address already in use
```

Return gracefully or panic with clear message for now.

---

# 6. Live Session

Create `session.rs`.

## 6.1 LiveSession

```rust
pub struct LiveSession<'tcx> {
    tcx: TyCtxt<'tcx>,
    context: SessionContext,
}
```

## 6.2 SessionContext

```rust
pub struct SessionContext {
    pub crate_name: String,
    pub cache: AnalysisCache,
    pub facts: FactCache,
}
```

## 6.3 FactCache

Start simple:

```rust
#[derive(Default)]
pub struct FactCache {
    pub sync_adts: Option<Vec<SyncAdtView>>,
    pub function_index: Option<Vec<FunctionView>>,
    pub type_index: Option<Vec<TypeView>>,
}
```

## 6.4 AnalysisCache

```rust
#[derive(Default)]
pub struct AnalysisCache {
    pub diagnostics: std::collections::HashMap<String, Vec<DiagnosticView>>,
}
```

## 6.5 Request Dispatch

Implement:

```rust
impl<'tcx> LiveSession<'tcx> {
    pub fn handle_request(&mut self, request: Request) -> Response {
        match request.method.as_str() {
            "ping" => ...
            "session.info" => ...
            "sync_adts" => ...
            "function.search" => ...
            "diagnostics.run" => ...
            "cache.summary" => ...
            "exit" => ...
            other => unknown_method(other)
        }
    }
}
```

No method should panic. Convert errors to `Response { ok: false, error: ... }`.

---

# 7. Diagnostics Protocol

Create `diagnostic.rs`.

## 7.1 DiagnosticView

```rust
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
```

## 7.2 Severity

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Warning,
    Error,
}
```

## 7.3 Confidence

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    Must,
    May,
    Unknown,
}
```

## 7.4 EvidenceView

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvidenceView {
    pub label: String,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub span: Option<SpanView>,

    pub message: String,
}
```

## 7.5 AgentHint

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentHint {
    pub kind: String,
    pub message: String,

    #[serde(default)]
    pub suggested_queries: Vec<SuggestedQuery>,
}
```

## 7.6 SuggestedQuery

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SuggestedQuery {
    pub method: String,

    #[serde(default)]
    pub params: serde_json::Value,

    pub reason: String,
}
```

## 7.7 SpanView

```rust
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
```

If stable span extraction is not available, use `None`.

---

# 8. Make SyncAdts Agent-Friendly

Current output uses:

```rust
format!("{:?}", adt)
```

Replace with structured view where possible:

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncAdtView {
    pub type_id: String,
    pub name: String,
    pub def_path: String,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub span: Option<SpanView>,

    pub reason: String,
}
```

If only debug info is available, still use:

```rust
type_id: format!("type:{:?}", adt)
name: format!("{:?}", adt)
def_path: format!("{:?}", adt)
reason: "ADT matched by SyncAdts::collect"
```

But leave TODO comments to improve stable IDs.

---

# 9. Client Query CLI

Create or update:

```text
src/bin/lockbud_client.rs
```

Must support:

```bash
cargo run --bin lockbud_client -- 127.0.0.1:7878 ping
cargo run --bin lockbud_client -- 127.0.0.1:7878 session.info
cargo run --bin lockbud_client -- 127.0.0.1:7878 sync_adts
cargo run --bin lockbud_client -- 127.0.0.1:7878 diagnostics.run '{"analysis":"sync_adts","scope":"crate"}'
cargo run --bin lockbud_client -- 127.0.0.1:7878 cache.summary
cargo run --bin lockbud_client -- 127.0.0.1:7878 exit
```

Output pretty JSON.

Also create REPL if time permits:

```bash
cargo run --bin lockbud_repl -- 127.0.0.1:7878
```

Input examples:

```text
ping
session.info
sync_adts
diagnostics.run {"analysis":"sync_adts","scope":"crate"}
cache.summary
exit
```

---

# 10. MCP Compatibility Layer

Do not fully implement official MCP if too much for one night.

But design methods so they can be mapped to MCP tools later.

Create a capability list:

```json
{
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
}
```

Implement method:

```text
mcp.tools
```

Output:

```json
{
  "tools": [...]
}
```

This gives an MCP-like tool registry without forcing full MCP transport immediately.

---

# 11. Cache and Facts in Context

## 11.1 In-Memory Cache

Must cache at least:

```text
sync_adts result
diagnostics.run sync_adts result
function index if implemented
```

Pattern:

```rust
fn handle_sync_adts(&mut self, id: u64) -> Response {
    if let Some(cached) = &self.context.facts.sync_adts {
        return ok(id, json!({ "items": cached }));
    }

    let views = self.collect_sync_adts_view();
    self.context.facts.sync_adts = Some(views.clone());
    ok(id, json!({ "items": views }))
}
```

## 11.2 Cache Summary

`cache.summary` must prove cache is working.

Before `sync_adts`:

```json
"sync_adts": {"computed": false}
```

After `sync_adts`:

```json
"sync_adts": {"computed": true, "items": N}
```

## 11.3 Optional Disk Cache

If time permits, add:

```text
.lockbud/session/<crate_name>/facts.json
.lockbud/session/<crate_name>/diagnostics.json
```

But do not block on this. In-memory session cache is required; disk cache is optional for this phase.

---

# 12. Existing Tests and Toys

Must not break existing one-shot usage.

If existing `run_demo.sh toys/xxx` expects old output, add compatibility mode:

```text
LOCKBUD_MODE=oneshot
LOCKBUD_MODE=server
```

Default for overnight can be:

```text
LOCKBUD_MODE=server
```

But if tests currently rely on one-shot, preserve:

```text
LOCKBUD_MODE=oneshot
```

Suggested behavior:

```rust
let mode = std::env::var("LOCKBUD_MODE").unwrap_or_else(|_| "server".to_string());

match mode.as_str() {
    "server" => long_session(tcx),
    "oneshot" => old_analysis(tcx),
    _ => ...
}
```

---

# 13. Test Matrix

Codex must run and fix issues until these pass.

## 13.1 Compile

```bash
cargo check
cargo test
```

## 13.2 Client Compile

```bash
cargo check --bin lockbud_client
```

If REPL exists:

```bash
cargo check --bin lockbud_repl
```

## 13.3 Protocol Smoke Test

Start a toy crate live session in one terminal/process.

Then run:

```bash
cargo run --bin lockbud_client -- 127.0.0.1:7878 ping
cargo run --bin lockbud_client -- 127.0.0.1:7878 session.info
cargo run --bin lockbud_client -- 127.0.0.1:7878 mcp.tools
cargo run --bin lockbud_client -- 127.0.0.1:7878 sync_adts
cargo run --bin lockbud_client -- 127.0.0.1:7878 diagnostics.run '{"analysis":"sync_adts","scope":"crate"}'
cargo run --bin lockbud_client -- 127.0.0.1:7878 cache.summary
cargo run --bin lockbud_client -- 127.0.0.1:7878 exit
```

## 13.4 Toys

Run every toy except if current infrastructure explicitly excludes one.

```bash
for d in toys/*; do
  if [ -d "$d" ]; then
    echo "==== $d ===="
    ./run_demo.sh "$d" || exit 1
  fi
done
```

If `run_demo.sh` takes names rather than paths, adapt:

```bash
for d in toys/*; do
  name=$(basename "$d")
  ./run_demo.sh "toys/$name" || exit 1
done
```

## 13.5 reth

Must verify the reth path.

If full reth analysis is too expensive, at minimum:

```text
1. cargo metadata path works
2. target crate selection works
3. server starts for selected reth crate
4. session.info works
5. ping works
6. graceful error for unsupported heavy analyses
```

Do not fake success. If reth cannot complete, return structured error:

```json
{
  "code": "analysis_failed",
  "message": "reth analysis did not complete",
  "details": {
    "crate": "reth_transaction_pool",
    "phase": "sync_adts",
    "stderr_tail": "..."
  }
}
```

---

# 14. Implementation Order

Codex should follow this exact order.

## Step 1: Extract protocol types

Create protocol structs:

```text
Request
Response
ProtocolError
RequestEnvelope
```

Make everything compile.

Verification:

```bash
cargo check
```

## Step 2: Implement TCP server

Replace stdin/stdout channel logic with TCP JSONL.

Verification:

```bash
cargo check
```

## Step 3: Implement LiveSession dispatch

Support:

```text
ping
exit
session.info
```

Verification with client or manual `nc`.

## Step 4: Implement client

Add `lockbud_client`.

Verification:

```bash
cargo run --bin lockbud_client -- 127.0.0.1:7878 ping
```

## Step 5: Move `sync_adts` into session cache

Add:

```text
SyncAdtView
FactCache.sync_adts
handle_sync_adts
```

Verification:

```bash
cargo run --bin lockbud_client -- 127.0.0.1:7878 sync_adts
cargo run --bin lockbud_client -- 127.0.0.1:7878 cache.summary
```

## Step 6: Add diagnostics schema

Add:

```text
DiagnosticView
EvidenceView
AgentHint
SuggestedQuery
Severity
Confidence
SpanView
```

Implement:

```text
diagnostics.run {"analysis":"sync_adts"}
```

Verification:

```bash
cargo run --bin lockbud_client -- 127.0.0.1:7878 diagnostics.run '{"analysis":"sync_adts","scope":"crate"}'
```

## Step 7: Add `mcp.tools`

Return MCP-like tool metadata.

Verification:

```bash
cargo run --bin lockbud_client -- 127.0.0.1:7878 mcp.tools
```

## Step 8: Preserve old mode if needed

Add `LOCKBUD_MODE=oneshot` if current demos depend on old one-shot output.

Verification:

```bash
LOCKBUD_MODE=oneshot ./run_demo.sh toys/<some_toy>
```

## Step 9: Run all toys

Fix compile/runtime issues.

## Step 10: Test reth path

Do best effort. Must not leave broken behavior.

---

# 15. Expected Final API Examples

## `ping`

Request:

```json
{"id":1,"method":"ping","params":{}}
```

Response:

```json
{"id":1,"ok":true,"result":"pong"}
```

## `session.info`

Response:

```json
{
  "id": 2,
  "ok": true,
  "result": {
    "crate_name": "manual_impl_sync",
    "backend": "rustc_public",
    "mode": "live_tcx",
    "capabilities": [
      "ping",
      "exit",
      "session.info",
      "sync_adts",
      "diagnostics.run",
      "cache.summary",
      "mcp.tools"
    ]
  }
}
```

## `sync_adts`

Response:

```json
{
  "id": 3,
  "ok": true,
  "result": {
    "items": [
      {
        "type_id": "type:manual_impl_sync::Foo",
        "name": "Foo",
        "def_path": "manual_impl_sync::Foo",
        "span": null,
        "reason": "ADT implements Sync"
      }
    ]
  }
}
```

## `diagnostics.run`

Response:

```json
{
  "id": 4,
  "ok": true,
  "result": {
    "diagnostics": [
      {
        "id": "diag:sync_adt:0",
        "kind": "sync_adt",
        "severity": "info",
        "confidence": "must",
        "title": "ADT implements Sync",
        "summary": "Type Foo implements Sync and may be shared across threads.",
        "primary_span": null,
        "evidence": [
          {
            "label": "sync-type",
            "span": null,
            "message": "This ADT was collected by SyncAdts::collect."
          }
        ],
        "agent_hints": [
          {
            "kind": "next_query",
            "message": "Inspect methods of this type that take &self and access synchronization resources.",
            "suggested_queries": [
              {
                "method": "function.search",
                "params": {
                  "query": "Foo"
                },
                "reason": "Find methods associated with this Sync ADT."
              }
            ]
          }
        ]
      }
    ]
  }
}
```

---

# 16. Definition of Done

The task is done only when:

```text
[ ] cargo check passes
[ ] cargo test passes, or failures are unrelated and documented
[ ] TCP JSONL server starts inside rustc_public callback
[ ] lockbud_client can call ping/session.info/sync_adts/cache.summary/exit
[ ] sync_adts result is cached in LiveSession context
[ ] diagnostics.run returns agent-friendly diagnostics
[ ] mcp.tools returns tool metadata
[ ] existing toys/* still pass or have documented structured failures
[ ] reth path is tested; if not fully passing, failure is structured and documented
[ ] no TyCtxt leaves compiler thread
[ ] no protocol JSON is printed to stderr
```

---

# 17. Non-Goals for This Overnight Task

Do **not** spend time on:

```text
full official MCP implementation
multi-crate live session orchestration
perfect stable DefPath extraction
persistent disk cache unless easy
full reth deep analysis if too slow
GUI/editor integration
```

Focus on:

```text
live server
query protocol
session cache
agent-friendly diagnostics
passing existing demos
```

---

# 18. Final Note for Codex

Prioritize a working vertical slice over a perfect abstraction.

The minimum useful result is:

```text
run rustc_public plugin
keep TyCtxt alive
client sends sync_adts
server computes/caches result
client receives structured JSON
client sends diagnostics.run
server returns agent-friendly diagnosis
client sends exit
server shuts down cleanly
```

Once this is stable, deeper lockbud analyses can be migrated method-by-method into the same session/query architecture.
