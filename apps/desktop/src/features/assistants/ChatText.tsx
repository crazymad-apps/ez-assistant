import type { AssistantChatPart } from '@ez-assistant/protocol';
import { MarkdownContent } from '../../components/MarkdownContent';
import { useAppearance } from '../../stores/AppearanceContext';
import styles from './assistant.module.scss';

/**
 * 私聊与群聊正文。助理回复按 Markdown 渲染（模型难免直接输出 Markdown）；主人自己输入的
 * 文字保持原样，避免把星号、井号等字符当成格式。聊天不解析本地文件引用。
 */
export function ChatText({ text, markdown }: { text: string; markdown: boolean }) {
  const theme = useAppearance().preset;
  if (!markdown) return <div className={styles.plain}>{text}</div>;
  return <div className={styles.rich}><MarkdownContent theme={theme} text={text} /></div>;
}

/**
 * 一次发布中相邻的多段文字合成一个气泡，段间空一行：它们属于同一条消息，
 * 共用复制与引用，不应看起来像另一条消息。图片和文件仍按原顺序单独展示。
 */
export function mergeTextParts(parts: readonly AssistantChatPart[]): AssistantChatPart[] {
  const merged: AssistantChatPart[] = [];
  for (const part of parts) {
    const last = merged.at(-1);
    if (part.type === 'text' && last?.type === 'text') merged[merged.length - 1] = { ...last, text: last.text + '\n\n' + part.text };
    else merged.push(part);
  }
  return merged;
}
