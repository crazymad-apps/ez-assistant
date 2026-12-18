//! 正式应用记忆状态及其 Store 业务命令。
//!
//! `agent-memory` 只描述可复用的模型记忆领域；时间、来源、修订与 CAS 属于
//! Assistant Runtime 的产品状态，因此在本模块包装而不下沉到领域 crate。

use std::{collections::BTreeMap, num::NonZeroUsize, sync::Arc};

use agent_memory::{
    MemoryPropertyValue, PinnedMemoryDraft, PinnedMemoryEntry, PinnedMemoryFuture, PinnedMemoryId,
    PinnedMemoryLimits, PinnedMemoryPatch, PinnedMemorySnapshot, PinnedMemorySnapshotInput,
    PinnedMemoryStore, PinnedMemoryStoreError,
};
use assistant_protocol::{AssistantContactId, AssistantId, SessionId};
use tokio_util::sync::CancellationToken;

use crate::{RuntimeStore, StoreError, StoreErrorKind};

pub const MAX_PERSONA_BYTES: usize = 32 * 1024;
/// 协作模式没有自定义全局身份时使用。
pub(crate) const DEFAULT_IDENTITY: &str = "You are EZ Assistant.";

pub fn pinned_memory_limits() -> PinnedMemoryLimits {
    PinnedMemoryLimits {
        max_entries: nonzero(256),
        max_id_bytes: nonzero(128),
        max_category_bytes: nonzero(128),
        max_content_bytes: nonzero(16 * 1024),
        max_attributes_per_entry: nonzero(32),
        max_attribute_key_bytes: nonzero(128),
        max_attribute_string_bytes: nonzero(4 * 1024),
        max_description_bytes: nonzero(4 * 1024),
        max_snapshot_bytes: nonzero(128 * 1024),
    }
}

/// 分身记忆只记一位联系人或一个群的事，且每次接待都带上，上限小于其他范围。
const CONTACT_MAX_ENTRIES: usize = 64;
const CONTACT_MAX_SNAPSHOT_BYTES: usize = 32 * 1024;

fn nonzero(value: usize) -> NonZeroUsize {
    NonZeroUsize::new(value).expect("memory limit is non-zero")
}

/// 创建 Pinned Memory 时记录的不可变来源。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PinnedMemoryCreatedBy {
    User,
    AgentTool { session_id: SessionId },
}

/// Runtime Store 中一条带产品元数据的 Pinned Memory。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredPinnedMemory {
    pub entry: PinnedMemoryEntry,
    pub created_by: PinnedMemoryCreatedBy,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub revision: u64,
}

/// 单例 Persona 的当前权威投影。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PersonaSnapshot {
    pub enabled: bool,
    pub content: String,
    pub revision: u64,
    pub updated_at_ms: i64,
}

/// 一条 Pinned Memory 所属的范围。
///
/// 全局记忆由协作模式写入、所有助理只读；助理私有记忆在该助理与主人的聊天中可写，
/// 委托办理与自行办理的分身只读；分身记忆属于助理的一位联系人或一个群，只由对应分身读写。
/// 各范围各自维护集合修订号与容量，互不影响。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PinnedMemoryScope {
    Global,
    Assistant(AssistantId),
    Contact {
        assistant_id: AssistantId,
        contact_id: AssistantContactId,
    },
}

impl PinnedMemoryScope {
    /// 该范围的条目与快照上限；工具写入、主人命令与提示词渲染共用。
    pub fn limits(&self) -> PinnedMemoryLimits {
        match self {
            Self::Contact { .. } => contact_memory_limits(),
            Self::Global | Self::Assistant(_) => pinned_memory_limits(),
        }
    }
}

/// 分身记忆的上限：条数与快照小于其他范围，单条限制相同。
pub fn contact_memory_limits() -> PinnedMemoryLimits {
    PinnedMemoryLimits {
        max_entries: nonzero(CONTACT_MAX_ENTRIES),
        max_snapshot_bytes: nonzero(CONTACT_MAX_SNAPSHOT_BYTES),
        ..pinned_memory_limits()
    }
}

/// 某个范围内记忆的当前权威快照。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PinnedMemoryCollection {
    pub revision: u64,
    pub memories: Vec<StoredPinnedMemory>,
}

/// 写入检查为宿主的范围说明预留的字节数；正式说明都在数百字节内。
const SNAPSHOT_DESCRIPTION_RESERVE: usize = 1024;

/// 变更后的集合渲染进系统提示词时是否仍在快照上限内。
///
/// 快照上限原本只在生成提示词时检查；超出后该范围的会话无法创建或压缩。写入时按最长
/// 的外层标签和预留的说明长度预先渲染一次，超出即拒绝写入。删除与找不到目标的替换
/// 不会变大，交给 Store 按原规则处理。
pub(crate) fn snapshot_fits(
    limits: &PinnedMemoryLimits,
    current: &[StoredPinnedMemory],
    mutation: &PinnedMemoryMutation,
) -> bool {
    let mut entries: Vec<PinnedMemoryEntry> =
        current.iter().map(|memory| memory.entry.clone()).collect();
    match mutation {
        PinnedMemoryMutation::Create { entry, .. } => entries.push(entry.clone()),
        PinnedMemoryMutation::Replace { entry, .. } => {
            let Some(slot) = entries.iter_mut().find(|existing| existing.id == entry.id) else {
                return true;
            };
            *slot = entry.clone();
        }
        PinnedMemoryMutation::Delete { .. } => return true,
    }
    PinnedMemorySnapshot::render_as(
        "assistant_memories",
        PinnedMemorySnapshotInput {
            description: "x".repeat(SNAPSHOT_DESCRIPTION_RESERVE),
            entries,
        },
        limits,
    )
    .is_ok()
}

/// Session 创建一次性读取的 Persona 与 Pinned 一致快照。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MemoryContextSnapshot {
    pub persona: PersonaSnapshot,
    pub pinned_collection_revision: u64,
    pub pinned_memories: Vec<StoredPinnedMemory>,
    /// 助理私有记忆；只在助理与主人的聊天及分身中由 Runtime 额外读取，其他会话为空。
    pub assistant_memories: Vec<StoredPinnedMemory>,
    /// 本联系人或群的分身记忆；只在分身中读取。
    pub contact_memories: Vec<StoredPinnedMemory>,
    /// 分身会话：助理记忆只读、改动需申请，提示词说明随之不同。
    pub reception: bool,
}

/// 分身对助理记忆提出的变更类型。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MemoryRequestAction {
    Create,
    Update,
    Delete,
}

impl MemoryRequestAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Update => "update",
            Self::Delete => "delete",
        }
    }
}

/// 修改或删除申请提出时目标条目的原文与修订，批准时据此判断是否已变化。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MemoryRequestTarget {
    pub memory_id: PinnedMemoryId,
    pub original_category: String,
    pub original_content: String,
    pub original_revision: u64,
}

/// 新增或修改申请建议的分类与正文。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MemoryProposal {
    pub category: String,
    pub content: String,
}

/// 一条待主人处理的助理记忆变更申请；处理后删除。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredMemoryRequest {
    pub request_id: String,
    pub assistant_id: AssistantId,
    pub contact_id: AssistantContactId,
    pub source_session_id: SessionId,
    pub action: MemoryRequestAction,
    pub target: Option<MemoryRequestTarget>,
    pub proposal: Option<MemoryProposal>,
    pub reason: String,
    pub created_at_ms: i64,
}

impl StoredMemoryRequest {
    /// 同一联系人、同一动作、同一目标与同一内容视为重复申请。
    pub fn same_change(&self, other: &Self) -> bool {
        self.assistant_id == other.assistant_id
            && self.contact_id == other.contact_id
            && self.action == other.action
            && self.target.as_ref().map(|t| &t.memory_id)
                == other.target.as_ref().map(|t| &t.memory_id)
            && self.proposal == other.proposal
    }
}

/// 每位联系人最多保留的待处理申请数。
pub const MAX_PENDING_MEMORY_REQUESTS_PER_CONTACT: usize = 20;

/// 登记申请的结果。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MemoryRequestSubmission {
    Created(StoredMemoryRequest),
    /// 已有相同的待处理申请，不重复登记。
    Existing(StoredMemoryRequest),
    /// 该联系人的待处理申请已达上限。
    LimitReached,
}

/// 主人处理申请：驳回只删除申请；应用时在助理范围执行变更并删除申请，二者同一事务。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MemoryRequestResolution {
    Reject,
    Apply(PinnedMemoryMutation),
}

/// 使用期望修订号替换单例 Persona。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PersonaMutation {
    pub expected_revision: u64,
    pub enabled: bool,
    pub content: String,
    pub updated_at_ms: i64,
}

/// Pinned Memory 的原子 CAS 变更。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PinnedMemoryMutation {
    Create {
        entry: PinnedMemoryEntry,
        created_by: PinnedMemoryCreatedBy,
        expected_collection_revision: u64,
        changed_at_ms: i64,
    },
    Replace {
        entry: PinnedMemoryEntry,
        expected_revision: u64,
        changed_at_ms: i64,
    },
    Delete {
        id: PinnedMemoryId,
        expected_revision: u64,
        changed_at_ms: i64,
    },
}

/// 一次 Pinned Memory 变更后的条目与集合修订。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PinnedMemoryMutationResult {
    /// Create/Replace 返回最新条目；Delete 成功后为 `None`。
    pub memory: Option<StoredPinnedMemory>,
    pub collection_revision: u64,
}

/// 绑定调用方 Session 与一个记忆范围的 Pinned Memory 工具 Store。
///
/// 工具只能看见并修改该范围内的领域条目：助理聊天绑定私有记忆，全局记忆只经系统提示词
/// 只读可见；来源、时间、revision 与 CAS 仍由 Runtime 统一管理。
pub struct RuntimePinnedMemoryStore {
    store: Arc<dyn RuntimeStore>,
    session_id: SessionId,
    scope: PinnedMemoryScope,
    limits: PinnedMemoryLimits,
}

impl RuntimePinnedMemoryStore {
    pub(crate) fn new(
        store: Arc<dyn RuntimeStore>,
        session_id: SessionId,
        scope: PinnedMemoryScope,
    ) -> Self {
        Self {
            store,
            session_id,
            limits: scope.limits(),
            scope,
        }
    }

    async fn collection(&self) -> Result<PinnedMemoryCollection, PinnedMemoryStoreError> {
        self.store
            .load_pinned_collection(self.scope.clone())
            .await
            .map_err(map_store_error)
    }
}

impl PinnedMemoryStore for RuntimePinnedMemoryStore {
    fn list(
        &self,
        cancellation: CancellationToken,
    ) -> PinnedMemoryFuture<'_, Vec<PinnedMemoryEntry>> {
        Box::pin(async move {
            ensure_not_cancelled(&cancellation)?;
            Ok(self
                .collection()
                .await?
                .memories
                .into_iter()
                .map(|stored| stored.entry)
                .collect())
        })
    }

    fn pin(
        &self,
        draft: PinnedMemoryDraft,
        cancellation: CancellationToken,
    ) -> PinnedMemoryFuture<'_, PinnedMemoryEntry> {
        Box::pin(async move {
            ensure_not_cancelled(&cancellation)?;
            draft.validate(&self.limits).map_err(validation_error)?;
            let collection = self.collection().await?;
            if collection.memories.len() >= self.limits.max_entries.get() {
                return Err(PinnedMemoryStoreError::CapacityExceeded {
                    message: "entry limit reached".to_owned(),
                });
            }
            let entry = PinnedMemoryEntry {
                id: allocate_memory_id()?,
                category: draft.category,
                content: draft.content,
                attributes: draft.attributes,
            };
            let mutation = PinnedMemoryMutation::Create {
                entry: entry.clone(),
                created_by: PinnedMemoryCreatedBy::AgentTool {
                    session_id: self.session_id.clone(),
                },
                expected_collection_revision: collection.revision,
                changed_at_ms: crate::runtime::now_ms().map_err(runtime_error)?,
            };
            if !snapshot_fits(&self.limits, &collection.memories, &mutation) {
                return Err(snapshot_full());
            }
            let result = self
                .store
                .mutate_pinned_memory(self.scope.clone(), mutation)
                .await
                .map_err(map_store_error)?;
            Ok(result.memory.map_or(entry, |memory| memory.entry))
        })
    }

    fn update(
        &self,
        id: PinnedMemoryId,
        patch: PinnedMemoryPatch,
        cancellation: CancellationToken,
    ) -> PinnedMemoryFuture<'_, PinnedMemoryEntry> {
        Box::pin(async move {
            ensure_not_cancelled(&cancellation)?;
            patch.validate(&self.limits).map_err(validation_error)?;
            let collection = self.collection().await?;
            let stored = collection
                .memories
                .iter()
                .find(|memory| memory.entry.id == id)
                .cloned()
                .ok_or_else(|| PinnedMemoryStoreError::NotFound { id: id.clone() })?;
            let entry = apply_patch(stored.entry, patch);
            entry.validate(&self.limits).map_err(validation_error)?;
            let mutation = PinnedMemoryMutation::Replace {
                entry: entry.clone(),
                expected_revision: stored.revision,
                changed_at_ms: crate::runtime::now_ms().map_err(runtime_error)?,
            };
            if !snapshot_fits(&self.limits, &collection.memories, &mutation) {
                return Err(snapshot_full());
            }
            let result = self
                .store
                .mutate_pinned_memory(self.scope.clone(), mutation)
                .await
                .map_err(map_store_error)?;
            Ok(result.memory.map_or(entry, |memory| memory.entry))
        })
    }

    fn unpin(
        &self,
        id: PinnedMemoryId,
        cancellation: CancellationToken,
    ) -> PinnedMemoryFuture<'_, PinnedMemoryEntry> {
        Box::pin(async move {
            ensure_not_cancelled(&cancellation)?;
            let stored = self
                .collection()
                .await?
                .memories
                .into_iter()
                .find(|memory| memory.entry.id == id)
                .ok_or_else(|| PinnedMemoryStoreError::NotFound { id: id.clone() })?;
            self.store
                .mutate_pinned_memory(
                    self.scope.clone(),
                    PinnedMemoryMutation::Delete {
                        id,
                        expected_revision: stored.revision,
                        changed_at_ms: crate::runtime::now_ms().map_err(runtime_error)?,
                    },
                )
                .await
                .map_err(map_store_error)?;
            Ok(stored.entry)
        })
    }
}

fn allocate_memory_id() -> Result<PinnedMemoryId, PinnedMemoryStoreError> {
    let value = crate::id::generate("pm").map_err(|_| PinnedMemoryStoreError::Io {
        message: "secure memory id generation failed".to_owned(),
    })?;
    PinnedMemoryId::new(value).map_err(validation_error)
}

fn apply_patch(mut entry: PinnedMemoryEntry, patch: PinnedMemoryPatch) -> PinnedMemoryEntry {
    if let Some(category) = patch.category {
        entry.category = category;
    }
    if let Some(content) = patch.content {
        entry.content = content;
    }
    if let Some(attributes) = patch.attributes {
        entry.attributes = attributes;
    }
    entry
}

fn ensure_not_cancelled(token: &CancellationToken) -> Result<(), PinnedMemoryStoreError> {
    if token.is_cancelled() {
        Err(PinnedMemoryStoreError::Cancelled)
    } else {
        Ok(())
    }
}

/// 模型据此整理旧条目后重试，不把超出部分写到其他范围。
fn snapshot_full() -> PinnedMemoryStoreError {
    PinnedMemoryStoreError::CapacityExceeded {
        message: "memory size limit reached; merge or remove older entries first".to_owned(),
    }
}

fn validation_error(error: impl std::fmt::Display) -> PinnedMemoryStoreError {
    PinnedMemoryStoreError::InvalidInput {
        message: error.to_string(),
    }
}

fn runtime_error(error: impl std::fmt::Display) -> PinnedMemoryStoreError {
    PinnedMemoryStoreError::Io {
        message: error.to_string(),
    }
}

fn map_store_error(error: StoreError) -> PinnedMemoryStoreError {
    match error.kind() {
        StoreErrorKind::Conflict => PinnedMemoryStoreError::Io {
            message: "pinned memory changed concurrently; retry the operation".to_owned(),
        },
        StoreErrorKind::InvalidData => PinnedMemoryStoreError::Corrupt {
            message: error.message().to_owned(),
        },
        StoreErrorKind::InvalidInput => PinnedMemoryStoreError::InvalidInput {
            message: error.message().to_owned(),
        },
        _ => PinnedMemoryStoreError::Io {
            message: error.message().to_owned(),
        },
    }
}

pub(crate) fn protocol_attributes(
    attributes: &BTreeMap<String, MemoryPropertyValue>,
) -> BTreeMap<String, assistant_protocol::MemoryAttributeValue> {
    attributes
        .iter()
        .map(|(key, value)| {
            let value = match value {
                MemoryPropertyValue::String(value) => {
                    assistant_protocol::MemoryAttributeValue::String(value.clone())
                }
                MemoryPropertyValue::Number(value) => {
                    assistant_protocol::MemoryAttributeValue::Number(value.to_string())
                }
            };
            (key.clone(), value)
        })
        .collect()
}

pub(crate) fn domain_attributes(
    attributes: BTreeMap<String, assistant_protocol::MemoryAttributeValue>,
) -> Result<BTreeMap<String, MemoryPropertyValue>, PinnedMemoryStoreError> {
    attributes
        .into_iter()
        .map(|(key, value)| {
            let value = match value {
                assistant_protocol::MemoryAttributeValue::String(value) => {
                    MemoryPropertyValue::String(value)
                }
                assistant_protocol::MemoryAttributeValue::Number(value) => {
                    let number = value
                        .parse::<serde_json::Number>()
                        .map_err(validation_error)?;
                    MemoryPropertyValue::Number(number)
                }
            };
            Ok((key, value))
        })
        .collect()
}
