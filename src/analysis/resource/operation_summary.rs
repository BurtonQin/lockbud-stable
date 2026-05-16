use super::handle::AccessMode;
use super::resource::Confidence;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperationSummary {
    pub function: FunctionPattern,
    pub effect: OperationEffect,
    pub confidence: Confidence,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OperationEffect {
    Acquire {
        resource: ArgSelector,
        mode: AccessMode,
        output: OutputSelector,
        blocking: BlockingKind,
    },
    Release {
        handle: ArgSelector,
    },
    AtomicLoad {
        resource: ArgSelector,
        ordering: Option<ArgSelector>,
    },
    AtomicStore {
        resource: ArgSelector,
        value: ArgSelector,
        ordering: Option<ArgSelector>,
    },
    AtomicRmw {
        resource: ArgSelector,
        ordering: Option<ArgSelector>,
    },
    Wait {
        condvar: ArgSelector,
        guard: ArgSelector,
        output: OutputSelector,
    },
    Notify {
        condvar: ArgSelector,
    },
    Send {
        sender: ArgSelector,
    },
    Receive {
        receiver: ArgSelector,
        output: OutputSelector,
    },
    Spawn {
        closure: ArgSelector,
        output: OutputSelector,
    },
    Join {
        handle: ArgSelector,
    },
    PropagateHandle {
        input: ArgSelector,
        output: OutputSelector,
    },
    MapHandle {
        input: ArgSelector,
        output: OutputSelector,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockingKind {
    Blocking,
    Try,
    Timed,
    Async,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArgSelector {
    SelfRef,
    Arg(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutputSelector {
    Direct,
    ResultOk,
    OptionSome,
    TupleField(usize),
    StructField(String),
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FunctionPattern {
    ExactDefPath(String),
    ExactDefId(String),
    MethodName {
        receiver_type: String,
        method: String,
    },
    HeuristicName(String),
}
