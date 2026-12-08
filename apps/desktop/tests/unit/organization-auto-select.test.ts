import { afterEach, describe, expect, it } from 'vitest';
import { automaticOrganization } from '../../src/features/runtime-access/ApplicationConnectionStore';

const selection = (...ids: string[]) => ({
  selection_token: 'token',
  organizations: ids.map((id) => ({ id, name: '组织 ' + id })),
});

afterEach(() => localStorage.clear());

describe('登录后自动进入组织', () => {
  it('记住的组织仍在列表中时直接进入', () => {
    localStorage.setItem('ez-assistant:last-organizations', JSON.stringify({ alice: 'b' }));
    expect(automaticOrganization(selection('a', 'b'), ' alice ')).toBe('b');
  });

  it('只有一个组织时直接进入', () => {
    expect(automaticOrganization(selection('a'), 'alice')).toBe('a');
  });

  it('没有记住、记住的组织已不在或记录损坏时由用户选择', () => {
    expect(automaticOrganization(selection('a', 'b'), 'alice')).toBeUndefined();
    localStorage.setItem('ez-assistant:last-organizations', JSON.stringify({ alice: 'gone', bob: 'a' }));
    expect(automaticOrganization(selection('a', 'b'), 'alice')).toBeUndefined();
    localStorage.setItem('ez-assistant:last-organizations', '{');
    expect(automaticOrganization(selection('a', 'b'), 'bob')).toBeUndefined();
  });
});
