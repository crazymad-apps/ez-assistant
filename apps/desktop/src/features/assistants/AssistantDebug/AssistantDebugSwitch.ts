import { action, makeObservable, observable } from 'mobx';

const PREFERENCE_KEY = 'ez-assistant:assistant-debug';

/**
 * 开发者开关「助理调试」：只决定入口是否显示，不是安全边界。保存在本机 `localStorage`，
 * 读写失败时只在本次页面内生效（与系统通知开关相同）。
 */
export class AssistantDebugSwitch {
  enabled = false;
  error_message = '';

  readonly #onStorage = (event: StorageEvent) => {
    if (event.key === PREFERENCE_KEY || event.key === null) this.setEnabled(event.newValue === 'true', false);
  };

  constructor() {
    makeObservable(this, {
      enabled: observable,
      error_message: observable,
      setEnabled: action,
    });
    try {
      this.enabled = localStorage.getItem(PREFERENCE_KEY) === 'true';
    } catch {
      /* 存储受限时默认关闭。 */
    }
    window.addEventListener('storage', this.#onStorage);
  }

  setEnabled(enabled: boolean, persist = true): void {
    this.enabled = enabled;
    this.error_message = '';
    if (!persist) return;
    try {
      localStorage.setItem(PREFERENCE_KEY, String(enabled));
    } catch {
      this.error_message = '开关未能保存，本次页面内仍然有效。';
    }
  }

  dispose(): void {
    window.removeEventListener('storage', this.#onStorage);
  }
}
