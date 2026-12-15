//! 稳定设备登记用例。旧主控的 PC 输出托管已随旧主控在 v0.34.0 F03 移除。

use assistant_protocol::{AssistantId, DeviceId};

use super::{AssistantRuntime, now_ms};
use crate::{
    AssistantLookup, DeviceAssignment, DeviceLifecycle, DeviceNameChange, DeviceRevocation,
    DeviceRevocationResult, NewPairedDevice, PairedDevice, RuntimeError, RuntimeResult,
};

const MAX_DEVICE_DISPLAY_NAME_BYTES: usize = 128;

impl AssistantRuntime {
    pub(crate) fn device_names(
        &self,
    ) -> RuntimeResult<std::collections::HashMap<DeviceId, String>> {
        Ok(self
            .devices
            .read()
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "device registry",
            })?
            .iter()
            .filter(|(_, device)| device.lifecycle == DeviceLifecycle::Paired)
            .map(|(device_id, device)| (device_id.clone(), device.display_name.clone()))
            .collect())
    }

    pub async fn register_paired_device(
        &self,
        device: NewPairedDevice,
    ) -> RuntimeResult<PairedDevice> {
        let _operation = self.operation_gate.read().await;
        let _device_mutation = self.device_mutation_gate.lock().await;
        self.ensure_running()?;
        validate_display_name(&device.display_name)?;
        if let Some(assistant) = &device.assistant_id {
            self.ensure_device_owner(assistant).await?;
        }
        let stored = self
            .store
            .register_paired_device(device)
            .await
            .map_err(|source| RuntimeError::from_store("register paired device", source))?;
        self.devices
            .write()
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "device registry",
            })?
            .insert(stored.device_id.clone(), stored.clone());
        Ok(stored)
    }

    pub async fn rename_paired_device(
        &self,
        device_id: DeviceId,
        display_name: String,
    ) -> RuntimeResult<PairedDevice> {
        let _operation = self.operation_gate.read().await;
        let _device_mutation = self.device_mutation_gate.lock().await;
        self.ensure_running()?;
        validate_display_name(&display_name)?;
        let stored = self
            .store
            .rename_device(DeviceNameChange {
                device_id: device_id.clone(),
                display_name: display_name.clone(),
                changed_at_ms: now_ms()?,
            })
            .await
            .map_err(|source| RuntimeError::from_store("rename device", source))?;
        self.devices
            .write()
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "device registry",
            })?
            .insert(device_id.clone(), stored.clone());
        let sessions = self
            .sessions
            .read()
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "session registry",
            })?
            .values()
            .cloned()
            .collect::<Vec<_>>();
        for session in sessions {
            let mut state = session.lock_state()?;
            if let Some(hosting) = state.pc_output_hosting.as_mut()
                && hosting.device_id == device_id
            {
                hosting.device_name = display_name.clone();
            }
        }
        Ok(stored)
    }

    pub async fn revoke_paired_device(
        &self,
        device_id: DeviceId,
    ) -> RuntimeResult<DeviceRevocationResult> {
        let _operation = self.operation_gate.read().await;
        let _device_mutation = self.device_mutation_gate.lock().await;
        self.ensure_running()?;
        let result = self
            .store
            .revoke_device(DeviceRevocation {
                device_id: device_id.clone(),
                revoked_at_ms: now_ms()?,
            })
            .await
            .map_err(|source| RuntimeError::from_store("revoke device", source))?;
        self.devices
            .write()
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "device registry",
            })?
            .insert(device_id, result.device.clone());
        for session_id in &result.cleared_session_ids {
            let session = self.session(session_id).await?;
            session.lock_state()?.pc_output_hosting = None;
            self.publish(assistant_protocol::RuntimeEvent::SessionChanged {
                session_id: session_id.clone(),
            });
        }
        Ok(result)
    }

    /// v0.37.0：把已配对终端加入助理（`Some`）或移出（`None`）。
    ///
    /// 在设备变更门内读取当前归属：已属于另一个助理时拒绝，要求先移出；相同值为 no-op。
    ///
    /// # Errors
    /// 助理不存在或正在删除、终端未配对或已属于其他助理时失败。
    pub async fn assign_paired_device(
        &self,
        device_id: DeviceId,
        assistant_id: Option<AssistantId>,
    ) -> RuntimeResult<PairedDevice> {
        let _operation = self.operation_gate.read().await;
        let _device_mutation = self.device_mutation_gate.lock().await;
        self.ensure_running()?;
        let current = self
            .paired_device(&device_id)?
            .ok_or(RuntimeError::InvalidRequest {
                reason: "device is not paired",
            })?;
        if let Some(target) = &assistant_id {
            self.ensure_device_owner(target).await?;
            if current
                .assistant_id
                .as_ref()
                .is_some_and(|owner| owner != target)
            {
                return Err(RuntimeError::DeviceAssignedElsewhere);
            }
        }
        let stored = self
            .store
            .assign_device(DeviceAssignment {
                device_id: device_id.clone(),
                assistant_id,
                changed_at_ms: now_ms()?,
            })
            .await
            .map_err(|source| RuntimeError::from_store("assign device", source))?;
        self.devices
            .write()
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "device registry",
            })?
            .insert(device_id, stored.clone());
        Ok(stored)
    }

    /// 终端只能归属存在且未在删除的助理。
    async fn ensure_device_owner(&self, assistant: &AssistantId) -> RuntimeResult<()> {
        super::assistant::lookup_assistant(
            self.store.as_ref(),
            AssistantLookup::Id(assistant.clone()),
        )
        .await?
        .ok_or(RuntimeError::AssistantNotFound)?;
        Ok(())
    }

    pub fn paired_device(&self, device_id: &DeviceId) -> RuntimeResult<Option<PairedDevice>> {
        Ok(self
            .devices
            .read()
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "device registry",
            })?
            .get(device_id)
            .filter(|device| device.lifecycle == DeviceLifecycle::Paired)
            .cloned())
    }

    /// Returns the durable registration regardless of its current lifecycle.
    ///
    /// Authentication uses this lookup to verify proof of possession before revealing that a
    /// formerly paired credential has been revoked. Business input paths must use
    /// [`Self::paired_device`] instead.
    pub fn registered_device(&self, device_id: &DeviceId) -> RuntimeResult<Option<PairedDevice>> {
        Ok(self
            .devices
            .read()
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "device registry",
            })?
            .get(device_id)
            .cloned())
    }

    /// 终端来信并入所属助理的主人私聊，并像主人在桌面发消息一样转交、打断当前执行。
    ///
    /// # Errors
    /// 终端未配对、未归属或所属助理已不可用时返回 [`RuntimeError::DeviceUnassigned`]。
    pub async fn accept_device_message(
        self: &std::sync::Arc<Self>,
        inbound: crate::DeviceInbound,
    ) -> RuntimeResult<assistant_protocol::AssistantChatMessage> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let assistant = self
            .paired_device(&inbound.device_id)?
            .and_then(|device| device.assistant_id)
            .ok_or(RuntimeError::DeviceUnassigned)?;
        super::assistant::lookup_assistant(
            self.store.as_ref(),
            AssistantLookup::Id(assistant.clone()),
        )
        .await?
        .ok_or(RuntimeError::DeviceUnassigned)?;
        let (layout, files) = super::assistant_chat::chat_layout(vec![
            assistant_protocol::AssistantChatInputPart::Text { text: inbound.text },
        ])?;
        let receipt = assistant_protocol::IdempotencyKey::new(format!(
            "dev_{}_{}",
            inbound.device_id, inbound.client_input_id
        ))
        .map_err(|_| RuntimeError::InvalidRequest {
            reason: "device input id is too long",
        })?;
        self.append_owner_message(
            assistant,
            None,
            None,
            crate::ChatReceipt::Owner(receipt),
            layout,
            files,
            None,
            Some(crate::ChatChannel {
                platform: assistant_protocol::AssistantChannelPlatform::Device,
                remote_message_id: None,
                device_id: Some(inbound.device_id),
            }),
        )
        .await
    }

    /// 各助理已归属、仍处于配对状态的终端（ID 与名称），供系统提示词使用。
    pub(super) fn assistant_terminals(
        &self,
    ) -> std::collections::BTreeMap<AssistantId, Vec<(DeviceId, String)>> {
        let mut terminals = std::collections::BTreeMap::<_, Vec<_>>::new();
        if let Ok(devices) = self.devices.read() {
            for device in devices.values() {
                if let (DeviceLifecycle::Paired, Some(owner)) =
                    (device.lifecycle, device.assistant_id.as_ref())
                {
                    terminals
                        .entry(owner.clone())
                        .or_default()
                        .push((device.device_id.clone(), device.display_name.clone()));
                }
            }
        }
        terminals
    }

    /// 归属该助理、仍处于配对状态的终端。注册表不可用时视为没有终端。
    pub(crate) fn assistant_devices(&self, assistant: &AssistantId) -> Vec<DeviceId> {
        self.devices.read().map_or_else(
            |_| Vec::new(),
            |devices| {
                devices
                    .values()
                    .filter(|d| {
                        d.lifecycle == DeviceLifecycle::Paired
                            && d.assistant_id.as_ref() == Some(assistant)
                    })
                    .map(|d| d.device_id.clone())
                    .collect()
            },
        )
    }

    pub fn registered_devices(&self) -> RuntimeResult<Vec<PairedDevice>> {
        Ok(self
            .devices
            .read()
            .map_err(|_| RuntimeError::InternalStateUnavailable {
                component: "device registry",
            })?
            .values()
            .cloned()
            .collect())
    }
}

fn validate_display_name(value: &str) -> RuntimeResult<()> {
    if value.trim().is_empty() || value.len() > MAX_DEVICE_DISPLAY_NAME_BYTES {
        return Err(RuntimeError::InvalidRequest {
            reason: "device display name must be non-empty and within 128 bytes",
        });
    }
    Ok(())
}
