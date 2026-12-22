import { afterEach, describe, expect, it, vi } from "vitest";
import { randomUuid } from "../../src/platform/randomUuid";

const UUID_V4 = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;

describe("randomUuid", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("优先使用安全上下文的 crypto.randomUUID", () => {
    const mock = vi.fn(() => "11111111-2222-4333-8444-555555555555");
    vi.stubGlobal("crypto", { randomUUID: mock, getRandomValues: vi.fn() });

    expect(randomUuid()).toBe("11111111-2222-4333-8444-555555555555");
    expect(mock).toHaveBeenCalledTimes(1);
  });

  it("非安全 HTTP 上下文缺少 randomUUID 时回退到 getRandomValues 生成标准 UUID v4", () => {
    const realGetRandomValues = globalThis.crypto.getRandomValues.bind(globalThis.crypto);
    vi.stubGlobal("crypto", { getRandomValues: realGetRandomValues });

    const first = randomUuid();
    const second = randomUuid();

    expect(first).toMatch(UUID_V4);
    expect(second).toMatch(UUID_V4);
    expect(first).not.toBe(second);
  });

  it("缺少 Web Crypto 时仍返回非空唯一标识", () => {
    vi.stubGlobal("crypto", undefined);

    const value = randomUuid();

    expect(value.length).toBeGreaterThan(8);
  });
});
