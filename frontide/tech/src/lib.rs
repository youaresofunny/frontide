#![deny(missing_docs)]
//! Deterministic tech graph loader and research queue for the FRONTIDE framework.
//!
//! The tech system is intentionally data-driven: graphs load from canonical
//! definitions (RON/YAML) into hashed identifiers so that replays can assert
//! identical unlock sequences across platforms. Effects are expressed as tags;
//! gameplay plugins decide how those tags influence units, buildings, and
//! abilities.

use anyhow::{anyhow, ensure, Context, Result};
use blake3::Hasher;
use frontide_core::time::SimTick;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet, VecDeque};

const MIN_RESEARCH_TIME: u32 = 1;

fn hash_str_to_u64(input: &str) -> u64 {
    let mut hasher = Hasher::new();
    hasher.update(input.as_bytes());
    let bytes = hasher.finalize();
    u64::from_le_bytes(bytes.as_bytes()[0..8].try_into().unwrap())
}

/// Unique identifier for a tech node. Derived deterministically from the node's string id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TechId(u64);

impl TechId {
    fn new(id: &str) -> Self {
        Self(hash_str_to_u64(id))
    }

    /// Convert to the raw integer representation.
    pub fn raw(self) -> u64 {
        self.0
    }

    /// Construct a `TechId` from a raw hashed value.
    pub fn from_raw(raw: u64) -> Self {
        Self(raw)
    }
}

/// Unique identifier for a tech tag. Derived from the tag string to keep effects data-driven.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TechTagId(u64);

impl TechTagId {
    fn new(tag: &str) -> Self {
        Self(hash_str_to_u64(tag))
    }

    /// Construct a tag identifier from an authoring label.
    pub fn from_label(label: &str) -> Self {
        Self::new(label)
    }

    /// Raw hashed representation of the tag identifier.
    pub fn raw(self) -> u64 {
        self.0
    }
}

/// Identifier for a resource referenced by tech costs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TechResourceId(u64);

impl TechResourceId {
    fn new(resource: &str) -> Self {
        Self(hash_str_to_u64(resource))
    }
}

fn is_kebab_case(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !id.starts_with('-')
        && !id.ends_with('-')
        && !id.contains("--")
}

/// Serializable tech graph definition. Authoring tools emit this format; the engine converts it
/// into a hashed `TechGraph` at load time.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TechGraphDefinition {
    /// Optional semantic version for authoring tools.
    #[serde(default = "default_version")]
    pub version: u32,
    /// All tech nodes in the graph.
    pub nodes: Vec<TechNodeDefinition>,
}

impl TechGraphDefinition {
    /// Parse a graph definition from a RON string.
    pub fn from_ron_str(input: &str) -> Result<Self> {
        ron::de::from_str(input).context("parsing tech graph definition (ron)")
    }

    /// Parse a graph definition from a YAML string.
    pub fn from_yaml_str(input: &str) -> Result<Self> {
        serde_yaml::from_str(input).context("parsing tech graph definition (yaml)")
    }
}

fn default_version() -> u32 {
    1
}

/// Serializable tech node definition.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TechNodeDefinition {
    /// Unique kebab-case identifier.
    pub id: String,
    /// Optional display name for UI use. Not used by the core runtime.
    #[serde(default)]
    pub name: Option<String>,
    /// Ticks required to complete research.
    #[serde(default = "default_research_time")]
    pub research_time: u32,
    /// List of prereq node identifiers.
    #[serde(default)]
    pub prerequisites: Vec<String>,
    /// Tech tags granted on completion.
    #[serde(default)]
    pub grants: Vec<String>,
    /// Resource costs charged when research begins.
    #[serde(default)]
    pub costs: Vec<TechCostDefinition>,
}

fn default_research_time() -> u32 {
    MIN_RESEARCH_TIME
}

/// Serializable cost entry within a tech node.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TechCostDefinition {
    /// Resource identifier to charge when research begins.
    pub resource: String,
    /// Amount of the resource required.
    pub amount: u32,
}

/// Immutable runtime tech graph constructed from a [`TechGraphDefinition`].
#[derive(Debug, Clone)]
pub struct TechGraph {
    version: u32,
    graph_hash: u64,
    nodes: Vec<TechNode>,
    index_by_id: HashMap<TechId, usize>,
}

impl TechGraph {
    /// Build a graph from a definition object.
    pub fn from_definition(mut def: TechGraphDefinition) -> Result<Self> {
        ensure!(
            !def.nodes.is_empty(),
            "tech graph requires at least one node"
        );

        // Sort nodes by id to keep hashing canonical.
        def.nodes.sort_by(|a, b| a.id.cmp(&b.id));

        let mut nodes = Vec::with_capacity(def.nodes.len());
        let mut seen_ids = HashSet::new();

        for node in def.nodes.iter_mut() {
            ensure!(
                is_kebab_case(&node.id),
                "tech node id '{}' must be kebab-case",
                node.id
            );
            ensure!(
                seen_ids.insert(node.id.clone()),
                "duplicate tech node id '{}'",
                node.id
            );

            if node.research_time == 0 {
                node.research_time = MIN_RESEARCH_TIME;
            }

            node.prerequisites.sort();
            node.grants.sort();
            node.costs.sort_by(|a, b| a.resource.cmp(&b.resource));

            for prereq in &node.prerequisites {
                ensure!(
                    is_kebab_case(prereq),
                    "prerequisite '{}' for tech '{}' must be kebab-case",
                    prereq,
                    node.id
                );
            }
            for tag in &node.grants {
                ensure!(
                    is_kebab_case(tag),
                    "tech tag '{}' for tech '{}' must be kebab-case",
                    tag,
                    node.id
                );
            }
            for cost in &node.costs {
                ensure!(
                    is_kebab_case(&cost.resource),
                    "cost resource '{}' for tech '{}' must be kebab-case",
                    cost.resource,
                    node.id
                );
                ensure!(
                    cost.amount > 0,
                    "cost amount must be positive for tech '{}'",
                    node.id
                );
            }

            let tech_id = TechId::new(&node.id);
            let prereq_ids = node
                .prerequisites
                .iter()
                .map(|p| TechId::new(p))
                .collect::<Vec<_>>();
            let grant_ids = node
                .grants
                .iter()
                .map(|g| TechTagId::new(g))
                .collect::<Vec<_>>();
            let costs = node
                .costs
                .iter()
                .map(|c| TechCost {
                    resource: TechResourceId::new(&c.resource),
                    resource_id: c.resource.clone(),
                    amount: c.amount,
                })
                .collect::<Vec<_>>();

            nodes.push(TechNode {
                id: tech_id,
                id_str: node.id.clone(),
                name: node.name.clone(),
                research_time: node.research_time,
                prerequisites: prereq_ids,
                prerequisite_strs: node.prerequisites.clone(),
                grants: grant_ids,
                grant_tags: node.grants.clone(),
                costs,
            });
        }

        let index_by_id = nodes
            .iter()
            .enumerate()
            .map(|(idx, node)| (node.id, idx))
            .collect::<HashMap<_, _>>();

        // Validate prerequisites exist.
        for node in &nodes {
            for prereq in &node.prerequisites {
                ensure!(
                    index_by_id.contains_key(prereq),
                    "tech '{}' references missing prerequisite '{}'",
                    node.id_str,
                    find_original_id(&nodes, *prereq).unwrap_or("<unknown>")
                );
            }
        }

        // Cycle detection via Kahn's algorithm.
        ensure!(
            topological_order(&nodes, &index_by_id).is_some(),
            "tech graph contains a cycle"
        );

        let graph_hash = compute_graph_hash(def.version, &nodes);

        Ok(Self {
            version: def.version,
            graph_hash,
            nodes,
            index_by_id,
        })
    }

    /// Load a graph from a textual format (RON or JSON) using serde.
    pub fn from_ron_str(input: &str) -> Result<Self> {
        let def: TechGraphDefinition =
            ron::de::from_str(input).context("parsing tech graph definition")?;
        Self::from_definition(def)
    }

    /// Load a graph from a YAML string.
    pub fn from_yaml_str(input: &str) -> Result<Self> {
        let def: TechGraphDefinition =
            serde_yaml::from_str(input).context("parsing tech graph definition (yaml)")?;
        Self::from_definition(def)
    }

    /// Graph semantic version (authoring metadata).
    pub fn version(&self) -> u32 {
        self.version
    }

    /// Hash of the graph contents (BLAKE3 truncated to u64).
    pub fn hash(&self) -> u64 {
        self.graph_hash
    }

    /// Lookup a node by hashed id.
    pub fn node(&self, id: TechId) -> Option<&TechNode> {
        self.index_by_id
            .get(&id)
            .and_then(|idx| self.nodes.get(*idx))
    }

    /// Lookup a node by its string identifier.
    pub fn node_by_str(&self, id: &str) -> Option<&TechNode> {
        let key = TechId::new(id);
        self.node(key)
    }

    /// Iterator over all nodes in canonical order.
    pub fn nodes(&self) -> impl Iterator<Item = &TechNode> {
        self.nodes.iter()
    }
}

fn compute_graph_hash(version: u32, nodes: &[TechNode]) -> u64 {
    let mut hasher = Hasher::new();
    hasher.update(&version.to_le_bytes());
    for node in nodes {
        hasher.update(node.id_str.as_bytes());
        hasher.update(&node.research_time.to_le_bytes());
        for prereq in &node.prerequisite_strs {
            hasher.update(prereq.as_bytes());
        }
        for tag in &node.grant_tags {
            hasher.update(tag.as_bytes());
        }
        for cost in &node.costs {
            hasher.update(cost.resource_id.as_bytes());
            hasher.update(&cost.amount.to_le_bytes());
        }
    }
    let digest = hasher.finalize();
    u64::from_le_bytes(digest.as_bytes()[0..8].try_into().unwrap())
}

fn find_original_id(nodes: &[TechNode], id: TechId) -> Option<&str> {
    nodes
        .iter()
        .find(|node| node.id == id)
        .map(|node| node.id_str.as_str())
}

fn topological_order(
    nodes: &[TechNode],
    index_by_id: &HashMap<TechId, usize>,
) -> Option<Vec<TechId>> {
    let mut in_degree = vec![0usize; nodes.len()];
    let mut dependents: HashMap<TechId, Vec<TechId>> = HashMap::new();
    for node in nodes {
        let idx = *index_by_id.get(&node.id)?;
        in_degree[idx] = node.prerequisites.len();
        for prereq in &node.prerequisites {
            dependents.entry(*prereq).or_default().push(node.id);
        }
    }

    let mut queue = VecDeque::new();
    for (idx, node) in nodes.iter().enumerate() {
        if in_degree[idx] == 0 {
            queue.push_back(node.id);
        }
    }

    let mut order = Vec::with_capacity(nodes.len());
    while let Some(id) = queue.pop_front() {
        order.push(id);
        if let Some(list) = dependents.get(&id) {
            for dependent in list {
                let dep_idx = *index_by_id.get(dependent)?;
                in_degree[dep_idx] -= 1;
                if in_degree[dep_idx] == 0 {
                    queue.push_back(*dependent);
                }
            }
        }
    }

    if order.len() == nodes.len() {
        Some(order)
    } else {
        None
    }
}

/// Runtime representation of a tech node.
#[derive(Debug, Clone)]
pub struct TechNode {
    id: TechId,
    id_str: String,
    name: Option<String>,
    research_time: u32,
    prerequisites: Vec<TechId>,
    prerequisite_strs: Vec<String>,
    grants: Vec<TechTagId>,
    grant_tags: Vec<String>,
    costs: Vec<TechCost>,
}

impl TechNode {
    /// Hashed identifier.
    pub fn id(&self) -> TechId {
        self.id
    }

    /// Original string identifier.
    pub fn id_str(&self) -> &str {
        &self.id_str
    }

    /// Optional UI label.
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// Research duration in ticks.
    pub fn research_time(&self) -> u32 {
        self.research_time
    }

    /// Prerequisite tech identifiers.
    pub fn prerequisites(&self) -> &[TechId] {
        &self.prerequisites
    }

    /// Human-readable prerequisite ids.
    pub fn prerequisite_ids(&self) -> &[String] {
        &self.prerequisite_strs
    }

    /// Tags granted upon completion.
    pub fn grant_tags(&self) -> &[String] {
        &self.grant_tags
    }

    /// Hashed tags for deterministic lookups.
    pub fn grant_tag_ids(&self) -> &[TechTagId] {
        &self.grants
    }

    /// Resource costs charged when research begins.
    pub fn costs(&self) -> &[TechCost] {
        &self.costs
    }
}

/// Resource cost entry for a tech node.
#[derive(Debug, Clone)]
pub struct TechCost {
    resource: TechResourceId,
    resource_id: String,
    amount: u32,
}

impl TechCost {
    /// Hashed resource identifier.
    pub fn resource(&self) -> TechResourceId {
        self.resource
    }

    /// Authoring resource identifier.
    pub fn resource_id(&self) -> &str {
        &self.resource_id
    }

    /// Amount to charge.
    pub fn amount(&self) -> u32 {
        self.amount
    }
}

/// Convenience helper to expose the graph hash for external callers.
pub fn tech_graph_hash(graph: &TechGraph) -> u64 {
    graph.hash()
}

/// Convenience helper to expose the research queue state hash.
pub fn research_queue_hash(queue: &ResearchQueue) -> u64 {
    queue.state_hash()
}

/// Completion event emitted when a research item finishes.
#[derive(Debug, Clone)]
pub struct ResearchCompletion {
    /// Hashed tech identifier that finished.
    pub tech: TechId,
    /// Authoring identifier for UI or logging.
    pub tech_id: String,
    /// Hashed tags unlocked by the tech.
    pub tags: Vec<TechTagId>,
    /// Authoring tag identifiers for data consumers.
    pub tag_ids: Vec<String>,
    /// Simulation tick when the research completed.
    pub completed_at: SimTick,
}

/// Result of enqueuing a tech for research.
#[derive(Debug, Clone)]
pub struct EnqueuedTech {
    /// Hashed tech identifier being researched.
    pub tech: TechId,
    /// Authoring identifier for display.
    pub tech_id: String,
    /// Resource costs that should be reserved.
    pub costs: Vec<TechCost>,
    /// Total ticks required to finish research.
    pub research_time: u32,
}

#[derive(Debug, Clone)]
struct ResearchProgress {
    tech: TechId,
    tech_id: String,
    remaining: u32,
}

impl PartialEq for ResearchProgress {
    fn eq(&self, other: &Self) -> bool {
        self.tech == other.tech
    }
}

impl Eq for ResearchProgress {}

impl PartialOrd for ResearchProgress {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ResearchProgress {
    fn cmp(&self, other: &Self) -> Ordering {
        self.tech.raw().cmp(&other.tech.raw())
    }
}

/// Deterministic research queue. Maintains unlocked tags and ensures prerequisites are respected.
#[derive(Debug, Clone)]
pub struct ResearchQueue {
    unlocked: HashSet<TechId>,
    active: Option<ResearchProgress>,
    pending: Vec<ResearchProgress>,
    queued: HashSet<TechId>,
}

impl ResearchQueue {
    fn insert_pending_sorted(&mut self, progress: ResearchProgress) {
        let pos = self
            .pending
            .binary_search_by(|candidate| candidate.cmp(&progress))
            .unwrap_or_else(|idx| idx);
        self.pending.insert(pos, progress);
    }

    fn pop_next_pending(&mut self) -> Option<ResearchProgress> {
        if self.pending.is_empty() {
            None
        } else {
            Some(self.pending.remove(0))
        }
    }

    /// Create a queue with an initial set of unlocked tech ids.
    pub fn new(initial_unlocked: impl IntoIterator<Item = TechId>) -> Self {
        let mut queue = Self {
            unlocked: HashSet::new(),
            active: None,
            pending: Vec::new(),
            queued: HashSet::new(),
        };
        for tech in initial_unlocked {
            queue.unlocked.insert(tech);
        }
        queue
    }

    /// Returns true if a tech is already unlocked.
    pub fn is_unlocked(&self, tech: TechId) -> bool {
        self.unlocked.contains(&tech)
    }

    /// Returns true if a tech is queued or in progress.
    pub fn is_queued(&self, tech: TechId) -> bool {
        self.queued.contains(&tech) || self.active.as_ref().map(|p| p.tech) == Some(tech)
    }

    /// Enqueue a tech for research. Returns the associated costs and total research time so that
    /// callers can reserve resources.
    pub fn enqueue(&mut self, tech: TechId, graph: &TechGraph) -> Result<EnqueuedTech> {
        ensure!(
            !self.is_unlocked(tech),
            "tech '{}' already unlocked",
            graph.node(tech).map(|n| n.id_str()).unwrap_or("<unknown>")
        );
        ensure!(
            !self.is_queued(tech),
            "tech '{}' already queued",
            graph.node(tech).map(|n| n.id_str()).unwrap_or("<unknown>")
        );
        let node = graph
            .node(tech)
            .ok_or_else(|| anyhow!("tech id {:?} not found in graph", tech.raw()))?;

        for prereq in node.prerequisites() {
            ensure!(
                self.unlocked.contains(prereq),
                "tech '{}' requires '{}' which is not unlocked",
                node.id_str(),
                graph
                    .node(*prereq)
                    .map(|n| n.id_str())
                    .unwrap_or("<unknown>")
            );
        }

        let progress = ResearchProgress {
            tech,
            tech_id: node.id_str().to_owned(),
            remaining: node.research_time().max(1),
        };

        if self.active.is_none() {
            self.active = Some(progress);
        } else {
            self.insert_pending_sorted(progress);
        }
        self.queued.insert(tech);

        Ok(EnqueuedTech {
            tech,
            tech_id: node.id_str().to_owned(),
            costs: node.costs().to_vec(),
            research_time: node.research_time(),
        })
    }

    fn start_next_internal(&mut self) -> Option<TechId> {
        if let Some(progress) = self.pop_next_pending() {
            let tech = progress.tech;
            self.active = Some(progress);
            Some(tech)
        } else {
            self.active = None;
            None
        }
    }

    /// Advance research by a number of ticks. Returns completed techs in order of completion.
    pub fn advance(
        &mut self,
        ticks: u32,
        graph: &TechGraph,
        current_tick: SimTick,
    ) -> Result<Vec<ResearchCompletion>> {
        if ticks == 0 {
            return Ok(Vec::new());
        }
        let mut completions = Vec::new();
        let mut remaining_ticks = ticks;
        let mut elapsed: u64 = 0;

        while remaining_ticks > 0 {
            let mut active = match self.active.take() {
                Some(progress) => progress,
                None => break,
            };
            let used = remaining_ticks.min(active.remaining);
            remaining_ticks -= used;
            active.remaining -= used;
            elapsed += used as u64;

            if active.remaining == 0 {
                let completion_tick = SimTick(current_tick.0 + elapsed.saturating_sub(1));
                let completion = self.finish_active(active, graph, completion_tick)?;
                completions.push(completion);
                self.start_next_internal();
            } else {
                self.active = Some(active);
                break;
            }
        }

        Ok(completions)
    }

    fn find_pending_index(&self, tech: TechId) -> Option<usize> {
        self.pending
            .iter()
            .position(|progress| progress.tech == tech)
    }

    /// Force the queue to start the next pending item if idle, returning the tech id that became active.
    pub fn start_next(&mut self, now: SimTick) -> Option<TechId> {
        let _ = now;
        if self.active.is_some() {
            self.active.as_ref().map(|progress| progress.tech)
        } else {
            self.start_next_internal()
        }
    }

    /// Advance the queue by a single tick.
    pub fn tick(&mut self, graph: &TechGraph, now: SimTick) -> Result<Vec<ResearchCompletion>> {
        self.advance(1, graph, now)
    }

    /// Pause a research item, returning `true` if it was in progress or pending.
    pub fn pause(&mut self, tech: TechId, now: SimTick) -> bool {
        let _ = now;
        if let Some(active) = self.active.take() {
            if active.tech == tech {
                self.insert_pending_sorted(active);
                return true;
            } else {
                self.active = Some(active);
            }
        }
        if let Some(idx) = self.find_pending_index(tech) {
            let progress = self.pending.remove(idx);
            self.insert_pending_sorted(progress);
            return true;
        }
        false
    }

    /// Resume a paused research item, moving it to the active slot if possible.
    pub fn resume(&mut self, tech: TechId, now: SimTick) -> bool {
        let _ = now;
        if self.active.as_ref().map(|progress| progress.tech) == Some(tech) {
            return true;
        }
        if let Some(idx) = self.find_pending_index(tech) {
            let progress = self.pending.remove(idx);
            if let Some(current) = self.active.take() {
                self.insert_pending_sorted(current);
            }
            self.active = Some(progress);
            return true;
        }
        false
    }

    /// Compute a deterministic hash representing the queue state.
    pub fn state_hash(&self) -> u64 {
        let mut unlocked: Vec<u64> = self.unlocked.iter().map(|id| id.raw()).collect();
        unlocked.sort_unstable();

        let mut hasher = Hasher::new();
        hasher.update(&(unlocked.len() as u64).to_le_bytes());
        for id in unlocked {
            hasher.update(&id.to_le_bytes());
        }

        match &self.active {
            Some(active) => {
                hasher.update(&active.tech.raw().to_le_bytes());
                hasher.update(&active.remaining.to_le_bytes());
            }
            None => {
                hasher.update(&0u64.to_le_bytes());
                hasher.update(&0u32.to_le_bytes());
            }
        }

        hasher.update(&(self.pending.len() as u64).to_le_bytes());
        for progress in &self.pending {
            hasher.update(&progress.tech.raw().to_le_bytes());
            hasher.update(&progress.remaining.to_le_bytes());
        }

        let digest = hasher.finalize();
        u64::from_le_bytes(digest.as_bytes()[0..8].try_into().unwrap())
    }

    fn finish_active(
        &mut self,
        progress: ResearchProgress,
        graph: &TechGraph,
        completed_at: SimTick,
    ) -> Result<ResearchCompletion> {
        let node = graph
            .node(progress.tech)
            .ok_or_else(|| anyhow!("completed tech not found in graph"))?;
        self.unlocked.insert(progress.tech);
        self.queued.remove(&progress.tech);

        Ok(ResearchCompletion {
            tech: progress.tech,
            tech_id: progress.tech_id,
            tags: node.grant_tag_ids().to_vec(),
            tag_ids: node.grant_tags().to_vec(),
            completed_at,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn simple_graph() -> TechGraph {
        let def = TechGraphDefinition {
            version: 1,
            nodes: vec![
                TechNodeDefinition {
                    id: "core".into(),
                    name: None,
                    research_time: 4,
                    prerequisites: vec![],
                    grants: vec!["core-tag".into()],
                    costs: vec![],
                },
                TechNodeDefinition {
                    id: "advanced".into(),
                    name: None,
                    research_time: 6,
                    prerequisites: vec!["core".into()],
                    grants: vec!["advanced-tag".into()],
                    costs: vec![TechCostDefinition {
                        resource: "flux".into(),
                        amount: 10,
                    }],
                },
            ],
        };
        TechGraph::from_definition(def).unwrap()
    }

    #[test]
    fn rejects_cycles() {
        let def = TechGraphDefinition {
            version: 1,
            nodes: vec![
                TechNodeDefinition {
                    id: "a".into(),
                    name: None,
                    research_time: 4,
                    prerequisites: vec!["b".into()],
                    grants: vec![],
                    costs: vec![],
                },
                TechNodeDefinition {
                    id: "b".into(),
                    name: None,
                    research_time: 4,
                    prerequisites: vec!["a".into()],
                    grants: vec![],
                    costs: vec![],
                },
            ],
        };
        let err = TechGraph::from_definition(def).unwrap_err();
        assert!(err.to_string().contains("cycle"), "unexpected error: {err}");
    }

    #[test]
    fn graph_hash_stable_for_order() {
        let graph_a = simple_graph();
        let graph_b = simple_graph();
        assert_eq!(graph_a.hash(), graph_b.hash());
    }

    #[test]
    fn queue_respects_prerequisites() {
        let graph = simple_graph();
        let mut queue = ResearchQueue::new([]);
        let advanced = TechId::new("advanced");
        let err = queue.enqueue(advanced, &graph).unwrap_err();
        assert!(err.to_string().contains("requires"));

        let core = TechId::new("core");
        queue.enqueue(core, &graph).unwrap();
        let completions = queue.advance(4, &graph, SimTick(0)).expect("advance core");
        assert_eq!(completions.len(), 1);
        assert_eq!(completions[0].tech_id, "core");
        assert_eq!(completions[0].completed_at, SimTick(3));
        queue.enqueue(advanced, &graph).unwrap();
    }

    #[test]
    fn queue_completes_multiple_items() {
        let graph = simple_graph();
        let mut queue = ResearchQueue::new([TechId::new("core")]);
        queue.enqueue(TechId::new("advanced"), &graph).unwrap();
        let completions = queue
            .advance(6, &graph, SimTick(32))
            .expect("advance research");
        assert_eq!(completions.len(), 1);
        assert_eq!(completions[0].tech_id, "advanced");
        assert_eq!(completions[0].completed_at, SimTick(37));
        assert!(queue.is_unlocked(TechId::new("advanced")));
    }

    #[test]
    fn queue_state_hash_changes_over_time() {
        let graph = simple_graph();
        let mut queue = ResearchQueue::new([]);
        let core = TechId::new("core");
        queue.enqueue(core, &graph).unwrap();
        let initial = queue.state_hash();

        queue.advance(2, &graph, SimTick(0)).unwrap();
        let mid = queue.state_hash();
        assert_ne!(initial, mid);

        queue.advance(2, &graph, SimTick(2)).unwrap();
        let final_hash = queue.state_hash();
        assert_ne!(mid, final_hash);
    }

    #[test]
    fn queue_pause_and_resume_active() {
        let graph = simple_graph();
        let mut queue = ResearchQueue::new([TechId::new("core")]);
        let advanced = TechId::new("advanced");
        queue.enqueue(advanced, &graph).unwrap();
        assert!(queue.pause(advanced, SimTick(0)));
        assert!(queue.resume(advanced, SimTick(0)));
        let completions = queue.advance(6, &graph, SimTick(10)).unwrap();
        assert_eq!(completions.len(), 1);
        assert_eq!(completions[0].tech, advanced);
    }

    fn branch_graph() -> TechGraph {
        let def = TechGraphDefinition {
            version: 1,
            nodes: vec![
                TechNodeDefinition {
                    id: "root".into(),
                    name: None,
                    research_time: 1,
                    prerequisites: vec![],
                    grants: vec![],
                    costs: vec![],
                },
                TechNodeDefinition {
                    id: "alpha".into(),
                    name: None,
                    research_time: 2,
                    prerequisites: vec!["root".into()],
                    grants: vec![],
                    costs: vec![],
                },
                TechNodeDefinition {
                    id: "beta".into(),
                    name: None,
                    research_time: 2,
                    prerequisites: vec!["root".into()],
                    grants: vec![],
                    costs: vec![],
                },
            ],
        };
        TechGraph::from_definition(def).unwrap()
    }

    #[test]
    fn queue_prefers_lowest_id_when_selecting_next() {
        let graph = branch_graph();
        let root = TechId::new("root");
        let alpha = TechId::new("alpha");
        let beta = TechId::new("beta");
        let mut queue = ResearchQueue::new([root]);

        let (first, second) = if alpha.raw() > beta.raw() {
            (alpha, beta)
        } else {
            (beta, alpha)
        };

        queue.enqueue(first, &graph).unwrap();
        queue.enqueue(second, &graph).unwrap();

        let research_time = graph
            .node(first)
            .map(|node| node.research_time())
            .unwrap_or(1);
        queue
            .advance(research_time, &graph, SimTick(0))
            .expect("advance first tech");

        let active = queue.start_next(SimTick(research_time as u64)).unwrap();
        assert_eq!(active, second);
    }
}
