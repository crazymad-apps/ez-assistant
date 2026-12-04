//! 钉钉机器人来信解析：把平台推送的 `data` JSON 转成平台无关的来信描述。
//!
//! 字段形状以 F01 M0 实测为准：单聊 `conversationType` 为 `"1"`；`picture` 与 `file` 的媒体在
//! `content.downloadCode`；`richText` 是按序排列的文字项与图片项；回复某条消息时 `text` 带
//! `isReplyMsg` 与 `repliedMsg`。解析只读取需要的字段，未知字段忽略。

use serde_json::Value;

use crate::channels::platform::{Incoming, Item};

pub(crate) fn parse(data: &str) -> Option<Incoming> {
    let value: Value = serde_json::from_str(data).ok()?;
    let message_id = value["msgId"].as_str()?.to_owned();
    let content = &value["content"];
    let msgtype = value["msgtype"].as_str().unwrap_or_default();
    let mut quote = None;
    let items = match msgtype {
        "text" => {
            let text = &value["text"];
            if text["isReplyMsg"].as_bool() == Some(true) {
                let replied = &text["repliedMsg"];
                if let Some(id) = replied["msgId"].as_str() {
                    let quoted = replied["content"]["text"]
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| match replied["msgType"].as_str() {
                            Some("picture") => "[图片]".to_owned(),
                            Some("file") => "[文件]".to_owned(),
                            _ => String::new(),
                        });
                    quote = Some((id.to_owned(), quoted));
                }
            }
            vec![Item::Text(
                text["content"].as_str().unwrap_or_default().to_owned(),
            )]
        }
        "picture" => vec![Item::Image {
            resource: content["downloadCode"].as_str()?.to_owned(),
        }],
        "file" => vec![Item::File {
            resource: content["downloadCode"].as_str()?.to_owned(),
            name: content["fileName"]
                .as_str()
                .unwrap_or("钉钉文件")
                .to_owned(),
        }],
        "richText" => content["richText"]
            .as_array()?
            .iter()
            .filter_map(
                |item| match (item["type"].as_str(), item["text"].as_str()) {
                    (Some("picture"), _) => item["downloadCode"].as_str().map(|code| Item::Image {
                        resource: code.to_owned(),
                    }),
                    (_, Some(text)) => Some(Item::Text(text.to_owned())),
                    _ => None,
                },
            )
            .collect(),
        other => vec![Item::Unsupported(other.to_owned())],
    };
    Some(Incoming {
        message_id,
        single_chat: value["conversationType"].as_str() == Some("1"),
        sender_account: value["senderStaffId"].as_str().map(str::to_owned),
        sender_name: value["senderNick"].as_str().unwrap_or_default().to_owned(),
        items,
        quote,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn base(msgtype: &str, body: Value) -> String {
        let mut value = json!({
            "msgId": "msg-1", "conversationType": "1", "senderStaffId": "staff-1",
            "senderNick": "主人", "msgtype": msgtype,
        });
        for (key, item) in body.as_object().unwrap() {
            value[key] = item.clone();
        }
        value.to_string()
    }

    #[test]
    fn text_and_reply_keep_quote_from_platform() {
        let parsed = parse(&base(
            "text",
            json!({"text": {"content": "测试回复", "isReplyMsg": true,
                "repliedMsg": {"msgId": "msg-0", "msgType": "text", "content": {"text": "你好"}}}}),
        ))
        .unwrap();
        assert_eq!(parsed.items, vec![Item::Text("测试回复".into())]);
        assert_eq!(parsed.quote, Some(("msg-0".into(), "你好".into())));
        assert_eq!(
            parsed.plain_text(),
            None,
            "quoted text is not a pairing code"
        );
        assert!(parsed.single_chat);
        assert_eq!(parsed.sender_account.as_deref(), Some("staff-1"));
    }

    #[test]
    fn media_and_rich_text_keep_platform_order() {
        let picture = parse(&base(
            "picture",
            json!({"content": {"downloadCode": "d1", "pictureDownloadCode": "p1"}}),
        ))
        .unwrap();
        assert_eq!(
            picture.items,
            vec![Item::Image {
                resource: "d1".into()
            }]
        );
        let file = parse(&base(
            "file",
            json!({"content": {"downloadCode": "d2", "fileName": "报价.xlsx"}}),
        ))
        .unwrap();
        assert_eq!(
            file.items,
            vec![Item::File {
                resource: "d2".into(),
                name: "报价.xlsx".into()
            }]
        );
        let rich = parse(&base(
            "richText",
            json!({"content": {"richText": [
                {"type": "picture", "downloadCode": "d3", "pictureDownloadCode": "p3"},
                {"text": "\n"}, {"text": "图文发送测试"}]}}),
        ))
        .unwrap();
        assert_eq!(
            rich.items,
            vec![
                Item::Image {
                    resource: "d3".into()
                },
                Item::Text("\n".into()),
                Item::Text("图文发送测试".into()),
            ]
        );
    }

    #[test]
    fn group_and_unknown_types_are_recognized() {
        let mut group: Value = serde_json::from_str(&base("audio", json!({}))).unwrap();
        group["conversationType"] = json!("2");
        let parsed = parse(&group.to_string()).unwrap();
        assert!(!parsed.single_chat);
        assert_eq!(parsed.items, vec![Item::Unsupported("audio".into())]);
        assert!(parse("{}").is_none());
    }
}
