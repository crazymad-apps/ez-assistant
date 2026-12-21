import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { observer } from 'mobx-react-lite';
import type { ConversationOwner, MessageCardSummary } from '@ez-assistant/protocol';
import { useRootStore } from '../../../stores/RootStoreContext';
import { MessageCardView } from '../MessageCardView';
import styles from './index.module.scss';

export type MessageCardsQuery = Readonly<{
  owner: ConversationOwner;
  run_id: string | null;
  message_ids: readonly string[];
  exclude_message_ids?: readonly string[];
}>;

export type MessageCardsState = Readonly<{
  cards: readonly MessageCardSummary[];
  error: boolean;
  has_more: boolean;
  retry: () => void;
  loadMore: () => void;
}>;

const EMPTY_CARDS: readonly MessageCardSummary[] = [];

/** 订阅当前轮次或消息段的持久化卡片列表；需在 observer 组件内调用以响应推送变更。 */
export function useMessageCards(query: MessageCardsQuery | null): MessageCardsState {
  const root = useRootStore();
  const client = root.runtime_client;
  const revision = root.projection.message_cards_changed;
  const stale = root.projection.is_stale;
  const key = query
    ? JSON.stringify([query.owner, query.run_id, query.message_ids, client?.ui_client_instance_id])
    : '';
  const [state, setState] = useState<{ key: string; cards: MessageCardSummary[]; next: number | null; error: boolean }>(
    { key, cards: [], next: null, error: false },
  );
  const [page, setPage] = useState(0);
  const active_request = useRef<AbortController | null>(null);
  const load = useCallback(
    (after: number | null) => {
      if (!key || !client || stale) return;
      active_request.current?.abort();
      const request = new AbortController();
      active_request.current = request;
      const [target, run, messages] = JSON.parse(key) as [ConversationOwner, string | null, string[]];
      void client
        .command(
          {
            type: 'list_message_cards',
            payload: { owner: target, run_ids: run ? [run] : [], message_ids: messages, after, limit: 100 },
          },
          { signal: request.signal },
        )
        .then((result) => {
          if (!Array.isArray(result.payload.cards)) throw new Error('卡片响应无效');
          if (!request.signal.aborted)
            setState((old) => ({
              key,
              cards:
                after !== null && old.key === key
                  ? [
                      ...old.cards,
                      ...result.payload.cards.filter(
                        (card) => !old.cards.some((previous) => previous.card_id === card.card_id),
                      ),
                    ]
                  : result.payload.cards,
              next: result.payload.next,
              error: false,
            }));
        })
        .catch(() => {
          if (!request.signal.aborted)
            setState((old) => ({
              key,
              cards: old.key === key ? old.cards : [],
              next: old.key === key ? old.next : null,
              error: true,
            }));
        });
    },
    [client, key, stale],
  );
  useEffect(() => {
    if (!key) return;
    load(null);
    return () => active_request.current?.abort();
  }, [key, load, revision, page]);
  const excluded_key = query?.exclude_message_ids?.length ? JSON.stringify(query.exclude_message_ids) : '';
  const raw_cards = key && state.key === key ? state.cards : EMPTY_CARDS;
  const cards = useMemo(() => {
    if (!excluded_key || raw_cards.length === 0) return raw_cards;
    const excluded = new Set(JSON.parse(excluded_key) as string[]);
    return raw_cards.filter((card) => !excluded.has(card.anchor_message_id));
  }, [excluded_key, raw_cards]);
  const error = Boolean(key) && state.key === key && state.error;
  const next = key && state.key === key ? state.next : null;
  const retry = useCallback(() => setPage((value) => value + 1), []);
  const loadMore = useCallback(() => {
    if (next !== null) load(next);
  }, [load, next]);
  return {
    cards,
    error,
    has_more: next !== null,
    retry,
    loadMore,
  };
}

/** 只查询已显示轮次；保留独立列表组件便于单独挂载与测试。 */
export const MessageCards = observer(function MessageCards({
  owner,
  run_id,
  message_ids,
}: {
  owner: ConversationOwner;
  run_id: string | null;
  message_ids: readonly string[];
}) {
  const { cards, error, has_more, retry, loadMore } = useMessageCards({ owner, run_id, message_ids });
  if (!cards.length && !error) return null;
  return (
    <div className={styles.cards}>
      {cards.map((card) => (
        <MessageCardView key={card.card_id} card={card} owner={owner} />
      ))}
      {error && (
        <p role="alert">
          卡片读取失败。
          <button type="button" onClick={retry}>
            重试
          </button>
        </p>
      )}
      {has_more && (
        <button type="button" onClick={loadMore}>
          加载更多卡片
        </button>
      )}
    </div>
  );
});
