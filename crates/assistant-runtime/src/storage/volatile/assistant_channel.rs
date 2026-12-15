//! 易失 Store 中的外部渠道连接；唯一约束与 Host SQLite 表一致。
use super::*;
use crate::{ChannelInsertConflict, NewAssistantChannel, StoredAssistantChannel};

impl VolatileRuntimeStore {
    pub(super) fn assistant_channels_inner(
        &self,
    ) -> Result<Vec<StoredAssistantChannel>, StoreError> {
        Ok(self.lock()?.channels.values().cloned().collect())
    }

    pub(super) fn insert_assistant_channel_inner(
        &self,
        new: NewAssistantChannel,
    ) -> Result<StoredAssistantChannel, StoreError> {
        let mut state = self.lock()?;
        if !state
            .assistants
            .get(&new.assistant_id)
            .is_some_and(|(a, _)| !a.deleting)
        {
            return Err(conflict("assistant is missing or being deleted"));
        }
        for existing in state.channels.values() {
            if existing.platform == new.platform && existing.assistant_id == new.assistant_id {
                return Err(conflict(ChannelInsertConflict::PLATFORM_MESSAGE));
            }
            if existing.platform == new.platform && existing.app_id == new.app_id {
                return Err(conflict(ChannelInsertConflict::APP_MESSAGE));
            }
        }
        let stored = StoredAssistantChannel {
            channel_id: new.channel_id,
            assistant_id: new.assistant_id,
            platform: new.platform,
            app_id: new.app_id,
            app_secret: new.app_secret,
            owner: None,
            stopped_at_ms: None,
            reception: Default::default(),
            created_at_ms: new.created_at_ms,
            updated_at_ms: new.created_at_ms,
        };
        state
            .channels
            .insert(stored.channel_id.clone(), stored.clone());
        Ok(stored)
    }

    pub(super) fn set_channel_owner_inner(
        &self,
        id: &assistant_protocol::AssistantChannelId,
        owner: Option<crate::ChannelOwnerBinding>,
        updated_at_ms: i64,
    ) -> Result<Option<StoredAssistantChannel>, StoreError> {
        let mut state = self.lock()?;
        Ok(state.channels.get_mut(id).map(|channel| {
            channel.owner = owner;
            channel.updated_at_ms = updated_at_ms;
            channel.clone()
        }))
    }

    pub(super) fn set_channel_reception_inner(
        &self,
        id: &assistant_protocol::AssistantChannelId,
        reception: assistant_protocol::AssistantChannelReception,
        updated_at_ms: i64,
    ) -> Result<Option<StoredAssistantChannel>, StoreError> {
        let mut state = self.lock()?;
        Ok(state.channels.get_mut(id).map(|channel| {
            channel.reception = reception;
            channel.updated_at_ms = updated_at_ms;
            channel.clone()
        }))
    }

    pub(super) fn upsert_assistant_contact_inner(
        &self,
        new: crate::NewAssistantContact,
    ) -> Result<crate::StoredAssistantContact, StoreError> {
        let mut state = self.lock()?;
        let assistant_id = state
            .channels
            .get(&new.channel_id)
            .map(|channel| channel.assistant_id.clone())
            .ok_or_else(|| conflict("assistant channel is missing"))?;
        if let Some(existing) = state
            .contacts
            .values_mut()
            .find(|c| c.channel_id == new.channel_id && c.account == new.account)
        {
            existing.display_name = new.display_name;
            existing.updated_at_ms = new.at_ms;
            let mut contact = existing.clone();
            contact.reception_session_id = state
                .sessions
                .values()
                .find(|s| {
                    s.assistant_id.as_ref() == Some(&contact.assistant_id)
                        && s.role == SessionRole::Controller
                        && s.contact_id.as_ref() == Some(&contact.contact_id)
                })
                .map(|s| s.session_id.clone());
            return Ok(contact);
        }
        let contact = crate::StoredAssistantContact {
            contact_id: new.contact_id,
            channel_id: new.channel_id,
            assistant_id,
            account: new.account,
            display_name: new.display_name,
            created_at_ms: new.at_ms,
            updated_at_ms: new.at_ms,
            last_message_at_ms: None,
            reception_session_id: None,
            group_reception: new.group_reception,
        };
        state
            .contacts
            .insert(contact.contact_id.clone(), contact.clone());
        Ok(contact)
    }

    pub(super) fn set_group_reception_inner(
        &self,
        id: &assistant_protocol::AssistantContactId,
        reception: assistant_protocol::AssistantChannelReception,
        updated_at_ms: i64,
    ) -> Result<Option<crate::StoredAssistantContact>, StoreError> {
        let mut state = self.lock()?;
        Ok(state
            .contacts
            .get_mut(id)
            .filter(|contact| contact.group_reception.is_some())
            .map(|contact| {
                contact.group_reception = Some(reception);
                contact.updated_at_ms = updated_at_ms;
                contact.clone()
            }))
    }

    pub(super) fn assistant_contacts_inner(
        &self,
        assistant_id: &assistant_protocol::AssistantId,
    ) -> Result<Vec<crate::StoredAssistantContact>, StoreError> {
        let state = self.lock()?;
        let mut contacts: Vec<_> = state
            .contacts
            .values()
            .filter(|c| &c.assistant_id == assistant_id)
            .cloned()
            .map(|mut contact| {
                contact.last_message_at_ms = state
                    .chat_messages
                    .iter()
                    .filter(|m| m.message.contact_id.as_ref() == Some(&contact.contact_id))
                    .map(|m| m.message.created_at_ms)
                    .max();
                contact.reception_session_id = state
                    .sessions
                    .values()
                    .find(|s| {
                        s.assistant_id.as_ref() == Some(&contact.assistant_id)
                            && s.role == SessionRole::Controller
                            && s.contact_id.as_ref() == Some(&contact.contact_id)
                    })
                    .map(|s| s.session_id.clone());
                contact
            })
            .collect();
        contacts
            .sort_by_key(|c| std::cmp::Reverse(c.last_message_at_ms.unwrap_or(c.created_at_ms)));
        Ok(contacts)
    }

    pub(super) fn set_assistant_channel_activation_inner(
        &self,
        activation: crate::ChannelActivation,
    ) -> Result<Option<StoredAssistantChannel>, StoreError> {
        let mut state = self.lock()?;
        if let Some((app_id, _)) = &activation.credentials
            && let Some(current) = state.channels.get(&activation.channel_id)
            && state.channels.values().any(|other| {
                other.channel_id != current.channel_id
                    && other.platform == current.platform
                    && &other.app_id == app_id
            })
        {
            return Err(conflict(ChannelInsertConflict::APP_MESSAGE));
        }
        Ok(state
            .channels
            .get_mut(&activation.channel_id)
            .map(|channel| {
                channel.stopped_at_ms = activation.stopped_at_ms;
                if let Some((app_id, secret)) = activation.credentials {
                    if channel.app_id != app_id
                        && channel.platform
                            == assistant_protocol::AssistantChannelPlatform::DingTalk
                    {
                        channel.owner = None;
                    }
                    channel.app_id = app_id;
                    channel.app_secret = secret;
                }
                channel.updated_at_ms = activation.updated_at_ms;
                channel.clone()
            }))
    }
}
