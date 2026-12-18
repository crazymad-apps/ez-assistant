//! 外部渠道连接用例。Runtime 只落账连接配置并发布变化事件；凭据是否可用由 Host 在调用前
//! 真实连通平台确认，连接生命周期也由 Host 依据本模块的权威列表对齐。

use assistant_protocol::{
    AssistantChannelId, AssistantChannelPlatform, AssistantId, RuntimeEvent, SecretValue,
};

use super::{AssistantRuntime, assistant::lookup_assistant, now_ms};
use crate::{
    AssistantLookup, ChannelInsertConflict, NewAssistantChannel, RuntimeError, RuntimeResult,
    StoreErrorKind, StoredAssistantChannel,
};

impl AssistantRuntime {
    /// 读取本用户域的全部连接，或某个助理的连接；结果含凭据，只供 Host 使用。
    ///
    /// # Errors
    /// Runtime 未运行或 Store 不可用时失败。
    pub async fn assistant_channels(
        &self,
        assistant_id: Option<&AssistantId>,
    ) -> RuntimeResult<Vec<StoredAssistantChannel>> {
        self.ensure_running()?;
        let mut channels = self
            .store
            .assistant_channels()
            .await
            .map_err(|source| RuntimeError::from_store("read assistant channels", source))?;
        if let Some(assistant_id) = assistant_id {
            channels.retain(|channel| &channel.assistant_id == assistant_id);
        }
        channels.sort_by_key(|channel| channel.created_at_ms);
        Ok(channels)
    }

    /// 保存一条 Host 已用真实平台连通确认过的连接，并通知客户端重读该助理的连接列表。
    ///
    /// 唯一约束（同助理同平台、同平台应用）由 Store 在单次写入中检查，并发重复提交只有一条成功。
    ///
    /// # Errors
    /// 助理不存在或删除中、违反唯一约束、Store 不可用时失败。
    pub async fn add_assistant_channel(
        &self,
        assistant_id: AssistantId,
        platform: AssistantChannelPlatform,
        app_id: String,
        app_secret: SecretValue,
    ) -> RuntimeResult<StoredAssistantChannel> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        if app_id.trim().is_empty() || app_secret.expose().trim().is_empty() {
            return Err(RuntimeError::InvalidRequest {
                reason: "channel app id and secret are required",
            });
        }
        lookup_assistant(
            self.store.as_ref(),
            AssistantLookup::Id(assistant_id.clone()),
        )
        .await?
        .ok_or(RuntimeError::AssistantNotFound)?;
        let channel_id = crate::id::generate("channel")
            .ok()
            .and_then(|id| AssistantChannelId::new(id).ok())
            .ok_or(RuntimeError::InternalStateUnavailable {
                component: "assistant channel identity",
            })?;
        let stored = self
            .store
            .insert_assistant_channel(NewAssistantChannel {
                channel_id,
                assistant_id: assistant_id.clone(),
                platform,
                app_id: app_id.trim().to_owned(),
                app_secret,
                created_at_ms: now_ms()?,
            })
            .await
            .map_err(|source| {
                match (
                    source.kind(),
                    ChannelInsertConflict::from_store_message(source.message()),
                ) {
                    (StoreErrorKind::Conflict, Some(conflict)) => {
                        RuntimeError::AssistantChannelConflict(conflict)
                    }
                    (StoreErrorKind::Conflict, None) => RuntimeError::AssistantDeleting,
                    _ => RuntimeError::from_store("insert assistant channel", source),
                }
            })?;
        self.publish(RuntimeEvent::AssistantChannelsChanged { assistant_id });
        Ok(stored)
    }

    /// 停用连接（断开）；行、凭据、主人绑定、联系人与接待数据都保留，重新连接后恢复。
    /// 已停用时原样返回，重复断开不改变状态。
    ///
    /// # Errors
    /// 连接不存在或 Store 不可用时失败。
    pub async fn stop_assistant_channel(
        &self,
        channel_id: AssistantChannelId,
    ) -> RuntimeResult<StoredAssistantChannel> {
        self.set_channel_activation(channel_id, true, None).await
    }

    /// 恢复已停用的连接，可同时更新应用凭据；Host 须先用该凭据真实连通平台。换用其他钉钉应用时主人需要
    /// 重新配对，联系人与记录保留。
    ///
    /// # Errors
    /// 连接不存在或 Store 不可用时失败。
    pub async fn resume_assistant_channel(
        &self,
        channel_id: AssistantChannelId,
        credentials: Option<(String, SecretValue)>,
    ) -> RuntimeResult<StoredAssistantChannel> {
        self.set_channel_activation(channel_id, false, credentials)
            .await
    }

    async fn set_channel_activation(
        &self,
        channel_id: AssistantChannelId,
        stop: bool,
        credentials: Option<(String, SecretValue)>,
    ) -> RuntimeResult<StoredAssistantChannel> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let current = self
            .assistant_channels(None)
            .await?
            .into_iter()
            .find(|channel| channel.channel_id == channel_id)
            .ok_or(RuntimeError::AssistantChannelNotFound)?;
        if stop && current.stopped_at_ms.is_some() {
            return Ok(current);
        }
        let now = now_ms()?;
        let updated = self
            .store
            .set_assistant_channel_activation(crate::ChannelActivation {
                channel_id,
                stopped_at_ms: stop.then_some(now),
                credentials,
                updated_at_ms: now,
            })
            .await
            .map_err(
                |source| match ChannelInsertConflict::from_store_message(source.message()) {
                    Some(conflict) => RuntimeError::AssistantChannelConflict(conflict),
                    None => RuntimeError::from_store("update assistant channel activation", source),
                },
            )?
            .ok_or(RuntimeError::AssistantChannelNotFound)?;
        self.subscriptions.wake();
        self.publish(RuntimeEvent::AssistantChannelsChanged {
            assistant_id: updated.assistant_id.clone(),
        });
        Ok(updated)
    }

    /// Host 的连接状态（易失）变化后调用，只发布事件让客户端重读快照，不改变任何持久事实。
    pub fn notify_assistant_channel_status(&self, assistant_id: AssistantId) {
        self.publish(RuntimeEvent::AssistantChannelsChanged { assistant_id });
    }
}

impl AssistantRuntime {
    /// 把配对成功的平台账号设为主人，替换原主人；配对码由 Host 校验，Runtime 只落账。
    ///
    /// # Errors
    /// 连接不存在或 Store 不可用时失败。
    pub async fn bind_channel_owner(
        &self,
        channel_id: AssistantChannelId,
        account: String,
        display_name: String,
    ) -> RuntimeResult<StoredAssistantChannel> {
        let now = now_ms()?;
        let owner = crate::ChannelOwnerBinding {
            account,
            display_name,
            bound_at_ms: now,
        };
        self.set_owner(channel_id, Some(owner), now).await
    }

    /// 解除主人；原账号此后按非主人处理。
    ///
    /// # Errors
    /// 连接不存在或 Store 不可用时失败。
    pub async fn clear_channel_owner(
        &self,
        channel_id: AssistantChannelId,
    ) -> RuntimeResult<StoredAssistantChannel> {
        self.set_owner(channel_id, None, now_ms()?).await
    }

    async fn set_owner(
        &self,
        channel_id: AssistantChannelId,
        owner: Option<crate::ChannelOwnerBinding>,
        now: i64,
    ) -> RuntimeResult<StoredAssistantChannel> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let stored = self
            .store
            .set_channel_owner(channel_id, owner, now)
            .await
            .map_err(|source| RuntimeError::from_store("set assistant channel owner", source))?
            .ok_or(RuntimeError::AssistantChannelNotFound)?;
        self.publish(RuntimeEvent::AssistantChannelsChanged {
            assistant_id: stored.assistant_id.clone(),
        });
        Ok(stored)
    }

    /// Host 下载附件前的预判，与 [`Self::accept_channel_message`] 使用同一规则：绑定的主人账号是
    /// 主人；连接在用且开启接待时，其余本组织账号是联系人；其他不接纳。
    ///
    /// # Errors
    /// 连接不存在或 Store 不可用时失败。
    pub async fn classify_channel_sender(
        &self,
        channel_id: &AssistantChannelId,
        account: &str,
    ) -> RuntimeResult<crate::ChannelSenderClass> {
        let channel = self
            .assistant_channels(None)
            .await?
            .into_iter()
            .find(|channel| &channel.channel_id == channel_id)
            .ok_or(RuntimeError::AssistantChannelNotFound)?;
        Ok(classify(&channel, account))
    }

    /// 助理接待过的联系人，最近来信在前。
    ///
    /// # Errors
    /// 助理不存在、删除中或 Store 不可用时失败。
    pub async fn list_assistant_contacts(
        &self,
        request: assistant_protocol::ListAssistantContactsRequest,
    ) -> RuntimeResult<assistant_protocol::ListAssistantContactsResult> {
        self.ensure_running()?;
        lookup_assistant(
            self.store.as_ref(),
            AssistantLookup::Id(request.assistant_id.clone()),
        )
        .await?
        .ok_or(RuntimeError::AssistantNotFound)?;
        let channels = self.assistant_channels(Some(&request.assistant_id)).await?;
        let contacts = self
            .store
            .assistant_contacts(request.assistant_id)
            .await
            .map_err(|source| RuntimeError::from_store("read assistant contacts", source))?;
        Ok(assistant_protocol::ListAssistantContactsResult {
            contacts: contacts
                .into_iter()
                .filter_map(|contact| {
                    let platform = channels
                        .iter()
                        .find(|channel| channel.channel_id == contact.channel_id)?
                        .platform;
                    Some(assistant_protocol::AssistantContactSnapshot {
                        contact_id: contact.contact_id,
                        channel_id: contact.channel_id,
                        platform,
                        display_name: contact.display_name,
                        last_message_at_ms: contact.last_message_at_ms,
                        group_reception: contact.group_reception,
                    })
                })
                .collect(),
        })
    }

    /// 替换接待设置，通知客户端重读连接列表。已在等待主人确认的事项不受影响。
    ///
    /// # Errors
    /// 连接不存在、设置无效或 Store 不可用时失败。
    pub async fn update_channel_reception(
        &self,
        channel_id: AssistantChannelId,
        reception: assistant_protocol::AssistantChannelReception,
    ) -> RuntimeResult<StoredAssistantChannel> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        if !crate::storage::valid_assistant_capabilities(&reception.permissions) {
            return Err(RuntimeError::InvalidRequest {
                reason: "invalid reception permissions",
            });
        }
        // 与助理模型／能力变更共用同一写入门禁，确保在途 Run 准备重新核对接待方式与权限交集。
        let _binding = self.model_binding_gate.write().await;
        let stored = self
            .store
            .set_channel_reception(channel_id, reception, now_ms()?)
            .await
            .map_err(|source| RuntimeError::from_store("set channel reception", source))?
            .ok_or(RuntimeError::AssistantChannelNotFound)?;
        drop(_binding);
        self.subscriptions.wake();
        self.publish(RuntimeEvent::AssistantChannelsChanged {
            assistant_id: stored.assistant_id.clone(),
        });
        Ok(stored)
    }

    /// 联系人的接待会话：带联系人的主控，首次来信时建立，此后同一联系人的来信都进入它。
    pub(super) async fn ensure_reception_session(
        &self,
        assistant: &crate::StoredAssistant,
        contact: &crate::StoredAssistantContact,
    ) -> RuntimeResult<assistant_protocol::SessionId> {
        let _gate = self.reception_gate.lock().await;
        if let Some(existing) = self
            .reception_session_id(&contact.assistant_id, &contact.contact_id)
            .await?
        {
            return Ok(existing);
        }
        let session_id = crate::id::generate("reception")
            .ok()
            .and_then(|id| assistant_protocol::SessionId::new(id).ok())
            .ok_or(RuntimeError::InternalStateUnavailable {
                component: "reception session identity",
            })?;
        self.create_owned_session(
            assistant_protocol::CreateSessionRequest {
                title: Some(format!("接待 {}", contact.display_name)),
                workspace_id: None,
                model_selection: assistant.item.assistant.model_selection.clone(),
            },
            crate::SessionRole::Controller,
            "接待会话",
            None,
            Some(super::assistant_work::NewWorkSession {
                session_id: session_id.clone(),
                owner: contact.assistant_id.clone(),
                specialist: None,
                contact_id: Some(contact.contact_id.clone()),
            }),
        )
        .await?;
        Ok(session_id)
    }

    /// 登记一个有人 @ 了助理的群，并返回是否启用。平台没有给出群名时保留已有的。
    ///
    /// # Errors
    /// 连接不存在或 Store 不可用时失败。
    pub async fn register_channel_group(
        &self,
        channel_id: &AssistantChannelId,
        account: &str,
        name: &str,
    ) -> RuntimeResult<crate::ChannelGroup> {
        let _operation = self.operation_gate.read().await;
        let channel = self
            .assistant_channels(None)
            .await?
            .into_iter()
            .find(|channel| &channel.channel_id == channel_id)
            .ok_or(RuntimeError::AssistantChannelNotFound)?;
        let existing = self.channel_contact(&channel, account).await?;
        // 把机器人拉进群就是为了使用，新群默认启用；已登记的群保留原设置。
        let reception = assistant_protocol::AssistantChannelReception {
            enabled: true,
            ..Default::default()
        };
        let group = self
            .save_channel_contact(&channel, account, name, Some(reception))
            .await?;
        if existing.as_ref().map(|e| &e.display_name) != Some(&group.display_name) {
            self.publish(RuntimeEvent::AssistantContactsChanged {
                assistant_id: channel.assistant_id.clone(),
            });
        }
        Ok(crate::ChannelGroup {
            enabled: group_enabled(&channel, &group),
            assistant_id: channel.assistant_id,
            contact_id: group.contact_id,
            display_name: group.display_name,
        })
    }

    /// 替换一个群的接待设置，返回该助理最新的联系人与群列表。
    ///
    /// # Errors
    /// 群不存在、设置无效或 Store 不可用时失败。
    pub async fn update_group_reception(
        &self,
        request: assistant_protocol::UpdateAssistantGroupReceptionRequest,
    ) -> RuntimeResult<assistant_protocol::ListAssistantContactsResult> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        if !crate::storage::valid_assistant_capabilities(&request.reception.permissions) {
            return Err(RuntimeError::InvalidRequest {
                reason: "invalid reception permissions",
            });
        }
        // 与渠道接待设置相同，确保在途 Run 准备重新核对接待方式与权限交集。
        let binding = self.model_binding_gate.write().await;
        let group = self
            .store
            .set_group_reception(request.contact_id, request.reception, now_ms()?)
            .await
            .map_err(|source| RuntimeError::from_store("set group reception", source))?
            .ok_or(RuntimeError::InvalidRequest {
                reason: "group does not exist",
            })?;
        drop(binding);
        self.subscriptions.wake();
        self.publish(RuntimeEvent::AssistantContactsChanged {
            assistant_id: group.assistant_id.clone(),
        });
        self.list_assistant_contacts(assistant_protocol::ListAssistantContactsRequest {
            assistant_id: group.assistant_id,
        })
        .await
    }

    /// 群内是否已有这条平台消息的记录；没有时由 Host 读取被引用的原文。
    ///
    /// # Errors
    /// Store 不可用时失败。
    pub async fn has_group_message(
        &self,
        group: &crate::ChannelGroup,
        platform: AssistantChannelPlatform,
        remote_message_id: &str,
    ) -> RuntimeResult<bool> {
        self.store
            .chat_messages(
                group.assistant_id.clone(),
                crate::ChatRead::ChannelMessage {
                    platform,
                    remote_message_id: remote_message_id.to_owned(),
                    contact: Some(group.contact_id.clone()),
                },
            )
            .await
            .map(|messages| !messages.is_empty())
            .map_err(|source| RuntimeError::from_store("read quoted chat message", source))
    }

    async fn channel_contact(
        &self,
        channel: &StoredAssistantChannel,
        account: &str,
    ) -> RuntimeResult<Option<crate::StoredAssistantContact>> {
        Ok(self
            .store
            .assistant_contacts(channel.assistant_id.clone())
            .await
            .map_err(|source| RuntimeError::from_store("read assistant contacts", source))?
            .into_iter()
            .find(|c| c.channel_id == channel.channel_id && c.account == account))
    }

    /// 登记或更新联系人或群。平台没有给出名称时保留已有的，避免一次查询失败覆盖真实名称。
    async fn save_channel_contact(
        &self,
        channel: &StoredAssistantChannel,
        account: &str,
        name: &str,
        group_reception: Option<assistant_protocol::AssistantChannelReception>,
    ) -> RuntimeResult<crate::StoredAssistantContact> {
        // 名称会写入交给助理的来信首行，不能带换行。
        let mut name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        if name.is_empty() {
            let kind = if group_reception.is_some() {
                "群"
            } else {
                "用户"
            };
            name = self.channel_contact(channel, account).await?.map_or_else(
                || format!("{}{kind}", channel.platform.label()),
                |contact| contact.display_name,
            );
        }
        let contact_id = crate::id::generate("contact")
            .ok()
            .and_then(|id| assistant_protocol::AssistantContactId::new(id).ok())
            .ok_or(RuntimeError::InternalStateUnavailable {
                component: "contact identity",
            })?;
        self.store
            .upsert_assistant_contact(crate::NewAssistantContact {
                contact_id,
                channel_id: channel.channel_id.clone(),
                account: account.to_owned(),
                display_name: name,
                at_ms: now_ms()?,
                group_reception,
            })
            .await
            .map_err(|source| RuntimeError::from_store("save assistant contact", source))
    }

    /// 接纳一条外部来信。身份只认数据库中绑定的主人账号与接待设置，昵称、正文与引用都不参与
    /// 判定：主人来信进入主人私聊；连接在用且开启接待时，其余本组织账号作为联系人，首次来信建立
    /// 联系人与接待会话，来信进入该联系人的私聊并交给接待会话；其他来信不接纳。群来信只看该群是否启用，
    /// 进入该群的接待会话。
    ///
    /// 以 `ch_<连接>_<平台消息 ID>` 作为来信回执，平台重复推送返回首次保存的消息；保存后与
    /// 内置来信走同一转交路径（介入主控或接待会话）。被引用的若是同一段私聊中经同一平台收到的
    /// 来信则设为 IM 引用，否则把平台给出的原文作为首个文字项。
    ///
    /// # Errors
    /// 连接不存在、助理删除中、附件已失效或 Store 不可用时失败。
    pub async fn accept_channel_message(
        self: &std::sync::Arc<Self>,
        inbound: crate::ChannelInbound,
    ) -> RuntimeResult<crate::ChannelAcceptance> {
        let _operation = self.operation_gate.read().await;
        self.ensure_running()?;
        let channel = self
            .assistant_channels(None)
            .await?
            .into_iter()
            .find(|channel| channel.channel_id == inbound.channel_id)
            .ok_or(RuntimeError::AssistantChannelNotFound)?;
        let class = classify(&channel, &inbound.sender_account);
        let group = match &inbound.group_account {
            Some(account) => {
                let group = self.channel_contact(&channel, account).await?;
                let Some(group) = group.filter(|group| group_enabled(&channel, group)) else {
                    return Ok(crate::ChannelAcceptance::NotOwner);
                };
                Some(group)
            }
            None if class == crate::ChannelSenderClass::Ignored => {
                return Ok(crate::ChannelAcceptance::NotOwner);
            }
            None => None,
        };
        let assistant = lookup_assistant(
            self.store.as_ref(),
            AssistantLookup::Id(channel.assistant_id.clone()),
        )
        .await?
        .ok_or(RuntimeError::AssistantNotFound)?;
        let sender = match class {
            crate::ChannelSenderClass::Owner(_) => None,
            _ => Some(
                self.save_channel_contact(
                    &channel,
                    &inbound.sender_account,
                    &inbound.sender_name,
                    None,
                )
                .await?,
            ),
        };
        // 群来信归属到群并另记发言人；发言人只登记联系人，首次私聊时才建立自己的接待会话。
        let (contact, speaker) = match group {
            Some(group) => (Some(group), sender.map(|sender| sender.contact_id)),
            None => (sender, None),
        };
        if let Some(contact) = &contact {
            self.ensure_reception_session(&assistant, contact).await?;
        }
        let contact = contact.map(|contact| contact.contact_id);
        let mut parts = inbound.parts;
        let mut reply_to = None;
        if let Some(quote) = inbound.quote {
            let quoted = self
                .store
                .chat_messages(
                    channel.assistant_id.clone(),
                    crate::ChatRead::ChannelMessage {
                        platform: channel.platform,
                        remote_message_id: quote.remote_message_id,
                        contact: contact.clone(),
                    },
                )
                .await
                .map_err(|source| RuntimeError::from_store("read quoted chat message", source))?
                .pop();
            match quoted {
                Some(message) => reply_to = Some(message.message_id),
                None if !quote.text.trim().is_empty() => parts.insert(
                    0,
                    assistant_protocol::AssistantChatInputPart::Text {
                        text: format!("「引用」{}", quote.text.trim()),
                    },
                ),
                None => {}
            }
        }
        let (layout, files) = super::assistant_chat::chat_layout(parts)?;
        let receipt = assistant_protocol::IdempotencyKey::new(format!(
            "ch_{}_{}",
            channel.channel_id, inbound.remote_message_id
        ))
        .map_err(|_| RuntimeError::InvalidRequest {
            reason: "channel message id is too long",
        })?;
        let message = self
            .append_owner_message(
                channel.assistant_id,
                contact,
                speaker,
                crate::ChatReceipt::Owner(receipt),
                layout,
                files,
                reply_to,
                Some(crate::ChatChannel {
                    platform: channel.platform,
                    remote_message_id: Some(inbound.remote_message_id),
                    device_id: None,
                }),
            )
            .await?;
        Ok(crate::ChannelAcceptance::Accepted(Box::new(message)))
    }
}

fn group_enabled(channel: &StoredAssistantChannel, group: &crate::StoredAssistantContact) -> bool {
    channel.stopped_at_ms.is_none() && group.group_reception.as_ref().is_some_and(|r| r.enabled)
}

/// 主人按绑定账号判定；联系人要求连接在用、开启接待，且不是主人。
fn classify(channel: &StoredAssistantChannel, account: &str) -> crate::ChannelSenderClass {
    if channel
        .owner
        .as_ref()
        .is_some_and(|owner| owner.account == account)
    {
        return crate::ChannelSenderClass::Owner(channel.assistant_id.clone());
    }
    if channel.stopped_at_ms.is_none() && channel.reception.enabled {
        return crate::ChannelSenderClass::Contact(channel.assistant_id.clone());
    }
    crate::ChannelSenderClass::Ignored
}
