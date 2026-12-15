import { describe, expect, it, vi } from 'vitest';
import { AssistantStore } from '../../src/features/assistants/AssistantStore';
import { NavigationStore } from '../../src/stores/NavigationStore';

function editing() {
  const store = new AssistantStore(new NavigationStore(), () => {});
  store.openDialog({ kind: 'edit', id: 'A' });
  return store;
}

describe('助理设置页离开确认', () => {
  it('没有修改时直接离开', () => {
    const store = editing();
    expect(store.selected).toBe('A');
    store.select('B');
    expect(store.settings).toBeNull();
    expect(store.selected).toBe('B');
  });

  it.each([
    ['切换助理', (store: AssistantStore) => store.select('B'), () => 'B'],
    ['切换模式', (store: AssistantStore) => store.setMode('collaboration'), () => 'A'],
  ])('有修改时%s先确认，放弃后才继续', (_, leave, selected) => {
    const store = editing();
    store.setSettingsDirty(true);
    leave(store);
    expect(store.settings).not.toBeNull();
    expect([store.selected, store.mode]).toEqual(['A', 'assistant']);
    store.resolveLeave(false);
    expect(store.settings_dirty).toBe(true);
    leave(store);
    store.resolveLeave(true);
    expect(store.settings).toBeNull();
    expect(store.selected).toBe(selected());
  });

  it('助理在别处被删除时关闭设置页', () => {
    const store = editing();
    store.setSettingsDirty(true);
    store.leaveSettings(vi.fn());
    store.remove('A', true);
    expect([store.settings, store.pending_leave, store.deleted]).toEqual([null, null, 'A']);
  });
});
