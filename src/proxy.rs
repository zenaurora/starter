//! Starter's proxy interface. Only display data crosses from the worker to GPUI.
//! Node definitions, subscription addresses and the Keychain key stay private.
//! The launcher, menu bar and panel all send the same typed commands.

mod concord;
mod diagnostics;
mod dns;
pub use diagnostics::{Check, Exit, Report, SERVICES, ServiceResult};
pub use dns::Dns;
mod examples;
mod groups;
pub use examples::Example;
mod geography;
pub use geography::{regions, sites};
pub use groups::{MemberSource, Region};
mod journal;
pub use journal::{Failure, Journal, Note};
mod lan;
mod node;
pub use lan::{Lan, USERNAME};
pub use node::{NodeDetails, NodeDraft, Protocol};
mod plan;
mod policy;
pub use plan::Plan;
mod profile;
pub use policy::{Group, GroupKind, Match, Probe, Rule};
mod ruleset;
pub use ruleset::{Behavior, RuleSet, SetSource};
mod routing;
mod runtime;
pub use routing::{Routing, RoutingAction};
mod source;
pub use source::{Metadata, Quota, Refresh};
mod speed;
pub use speed::Benchmark;
mod subscription;
mod system;
mod traffic;
mod transfer;
pub use system::run_helper;
pub use traffic::{Bytes, Connection, Day, SAMPLES, Traffic};
pub use transfer::Format;
mod vault;
mod worker;
pub use subscription::SubscriptionFilter;
pub(crate) use subscription::sensitive_text;
pub use worker::{Controller, start};

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Run {
    #[default]
    Off,
    /// A loopback mixed listener for clients with their own proxy settings.
    Local,
    /// The same listener, plus a reversible macOS proxy lease.
    System,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Rule,
    Global,
    Direct,
}

impl Mode {
    pub const ALL: [Self; 3] = [Self::Rule, Self::Global, Self::Direct];

    pub fn label(self) -> &'static str {
        match self {
            Self::Rule => "规则",
            Self::Global => "全局",
            Self::Direct => "直连",
        }
    }
}

/// A fixed node does not follow the default selector when it is switched.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Target {
    Direct,
    Reject,
    Selected,
    Node(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppRule {
    pub path: PathBuf,
    pub target: Target,
    /// A paused binding still owns its selection, but doesn't participate
    /// in routing. Older profiles have only a path and a target.
    #[serde(default)]
    pub paused: bool,
    /// Optional loopback-only mixed port. A client can explicitly opt in
    /// even if its requests are attributed to a separate system process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

impl AppRule {
    /// Concord exposes this name in connection snapshots and bind faults.
    /// It deliberately contains no application path or user-selected label.
    const LISTENER_PREFIX: &'static str = "starter-app-";

    fn listener_port(name: &str) -> Option<u16> {
        name.strip_prefix(Self::LISTENER_PREFIX)?.parse().ok()
    }

    pub fn new(path: impl Into<PathBuf>, target: Target) -> Self {
        Self {
            path: path.into(),
            target,
            paused: false,
            port: None,
        }
    }

    pub fn name(&self) -> String {
        self.path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preferences {
    #[serde(default)]
    pub probe: Probe,
    #[serde(default)]
    pub dns: Dns,
    pub mode: Mode,
    pub port: u16,
    pub selected: Option<String>,
    pub rules: Vec<AppRule>,
    #[serde(default)]
    pub network_rules: Vec<Rule>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rule_sets: Vec<RuleSet>,
    #[serde(default)]
    pub groups: Vec<Group>,
    /// IDs are retained across refresh, restore and reordering.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub disabled: std::collections::BTreeSet<String>,
    pub unmatched: Target,
    pub auto_start: bool,
    #[serde(default)]
    pub menu_speed: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            mode: Mode::Rule,
            probe: Probe::default(),
            dns: Dns::default(),
            port: 17890,
            selected: None,
            rules: Vec::new(),
            network_rules: Vec::new(),
            rule_sets: Vec::new(),
            groups: Vec::new(),
            disabled: Default::default(),
            unmatched: Target::Direct,
            auto_start: false,
            menu_speed: false,
        }
    }
}

impl Preferences {
    fn app_listeners(&self) -> impl Iterator<Item = (u16, &AppRule)> {
        self.rules
            .iter()
            .filter(|r| !r.paused)
            .filter_map(|r| r.port.map(|port| (port, r)))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub id: String,
    pub name: String,
    pub protocol: String,
    pub source: String,
    /// Stable subscription ID, never derived from the editable label in GPUI.
    pub source_id: Option<String>,
    /// Policy groups also appear in the picker and have no endpoint.
    pub details: Option<NodeDetails>,
    /// Positive milliseconds, or a nonpositive Concord timeout/failure code.
    pub latency: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub plan: Option<std::sync::Arc<Plan>>,
    pub meta: Metadata,
    pub id: String,
    pub label: String,
    pub count: usize,
    pub can_update: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// Changes only after a configuration write succeeds. Background speed
    /// updates should never be mistaken for an editor's save acknowledgement.
    pub revision: u64,
    pub routes: Vec<std::sync::Arc<Routing>>,
    pub protected: SubscriptionFilter,
    pub recovery_pending: bool,
    pub lan: Option<Lan>,
    pub benchmark: Option<Benchmark>,
    pub measuring: bool,
    pub reports: std::collections::BTreeMap<String, Report>,
    pub run: Run,
    pub prefs: Preferences,
    pub nodes: Vec<Node>,
    pub unavailable: std::collections::BTreeSet<String>,
    /// Redundant endpoint IDs only. Credentials never leave the worker.
    pub duplicates: std::collections::BTreeSet<String>,
    pub sources: Vec<Source>,
    pub testing: bool,
    pub busy: bool,
    pub message: Option<String>,
    pub error: Option<String>,
}

impl Snapshot {
    pub fn selected(&self) -> Option<&Node> {
        let id = self.prefs.selected.as_ref()?;
        self.nodes.iter().find(|node| &node.id == id)
    }

    pub fn target_label(&self, target: &Target) -> &str {
        match target {
            Target::Direct => "直连",
            Target::Reject => "拦截",
            Target::Selected => "当前节点",
            Target::Node(id) => self
                .nodes
                .iter()
                .find(|n| n.id == *id)
                .map_or("节点已失效", |node| node.name.as_str()),
        }
    }
}

/// Intentionally no Debug. Text may contain passwords or a subscription token.
#[derive(Clone)]
pub enum Import {
    Text(String),
    File(PathBuf),
}

/// A filtered list is captured at click time. An empty selection must
/// never turn into a request to probe the user's entire library.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DelayTargets {
    All,
    Only(Vec<String>),
}

#[derive(Clone)]
pub enum BatchAction {
    Pause,
    Resume,
    AddTo(String),
    Remove { replacement: Option<String> },
}

#[derive(Clone)]
pub enum Command {
    Run(Run),
    Mode(Mode),
    Select(String),
    Port(u16),
    AutoStart(bool),
    MenuSpeed(bool),
    Probe(Probe),
    Dns(Dns),
    Routing {
        revision: u64,
        action: RoutingAction,
    },
    Lan(bool),
    Route(AppRule),
    ApplyExamples {
        revision: u64,
        bindings: Vec<(Example, PathBuf)>,
    },
    SaveRule(Option<usize>, Rule),
    SaveSet(String, Behavior, SetSource),
    DeleteSet(String),
    MoveRule(usize, usize),
    DeleteRule(usize),
    SaveGroup(Group),
    Batch(Vec<String>, BatchAction),
    SaveNode(Box<NodeDraft>),
    DeleteNode(String),
    DeleteGroup(String),
    RemoveRule(PathBuf),
    Unmatched(Target),
    Import(Import),
    Export(Format, PathBuf),
    Restore(PathBuf),
    Update(Option<String>),
    ApplyPlan {
        id: String,
        plan: std::sync::Arc<Plan>,
        use_match: bool,
        allow_remote: bool,
    },
    EditSource {
        id: String,
        label: String,
        refresh: Refresh,
        /// The original secret never needs to be returned to the editor.
        replacement_url: Option<String>,
    },
    Delete(String),
    Test(DelayTargets),
    Speed(String),
    Diagnose(Vec<String>, Check),
    CancelTest,
    WatchConnections(bool),
    CloseConnections(Vec<u64>),
    ClearTraffic,
    ClearDiagnostics,
}

#[cfg(test)]
mod loopback;
