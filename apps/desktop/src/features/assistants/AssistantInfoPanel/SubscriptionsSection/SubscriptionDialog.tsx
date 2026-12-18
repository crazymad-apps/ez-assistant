import { useId, useState, type FormEvent } from 'react';
import type { SubscriptionSnapshot } from '@ez-assistant/protocol';
import { Button } from '../../../../components/Button';
import { Dialog } from '../../../../components/Dialog';
import { SelectionPopover } from '../../../../components/SelectionPopover';
import { TextInput } from '../../../../components/TextInput';
import { failureMessage } from '../../AssistantStore';
import dialogStyles from '../../assistant.module.scss';
import styles from './index.module.scss';

export type SubscriptionDraft = Pick<SubscriptionSnapshot, 'name' | 'instructions' | 'interval_minutes'>;

const PRESETS = ['1', '5', '15', '60'];
const INTERVALS = [
  ...PRESETS.map((value) => ({ value, label: `${value} 分钟` })),
  { value: 'custom', label: '自定义' },
];
/** 与 Runtime 的允许范围一致，最长一天。 */
const MAX_INTERVAL = 1440;

/** 新建与编辑订阅共用；`save` 失败时抛出，原因显示在弹窗内。 */
export function SubscriptionDialog({
  initial,
  on_close,
  save,
}: {
  initial: SubscriptionSnapshot | null;
  on_close(): void;
  save(configuration: SubscriptionDraft): Promise<void>;
}) {
  const field_id = useId();
  const [name, setName] = useState(initial?.name ?? '');
  const [instructions, setInstructions] = useState(initial?.instructions ?? '');
  const [interval, setInterval] = useState(String(initial?.interval_minutes ?? 5));
  const [custom, setCustom] = useState(!PRESETS.includes(interval));
  const [picker, setPicker] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const minutes = Number(interval);
  const interval_valid = Number.isInteger(minutes) && minutes >= 1 && minutes <= MAX_INTERVAL;
  const can_save = !busy && Boolean(name.trim()) && interval_valid;
  const title = initial ? '编辑订阅' : '新建订阅';

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (!can_save) return;
    setBusy(true);
    setError('');
    try {
      await save({
        name: name.trim(),
        instructions: instructions.trim() || undefined,
        interval_minutes: minutes,
      });
    } catch (cause) {
      setError(failureMessage(cause));
      setBusy(false);
    }
  }

  return (
    <Dialog
      aria_label={title}
      backdrop_class_name={dialogStyles.backdrop}
      dialog_class_name={dialogStyles.dialog}
      on_close={() => !busy && on_close()}
      dismissible={!busy}
    >
      <h2>{title}</h2>
      <form className={styles.form} onSubmit={(event) => void submit(event)}>
        <label className={styles.field} htmlFor={field_id + '-name'}>
          <span>名称</span>
          <TextInput
            id={field_id + '-name'}
            autoFocus
            maxLength={80}
            placeholder="如：库存告警"
            disabled={busy}
            value={name}
            onChange={(event) => setName(event.target.value)}
          />
        </label>
        <label className={styles.field} htmlFor={field_id + '-instructions'}>
          <span>处理说明</span>
          <textarea
            id={field_id + '-instructions'}
            className={styles.instructions}
            rows={4}
            placeholder="哪些情况要提醒、怎么说，如：低于 10 件时提醒我，其余不用说（可选）"
            disabled={busy}
            value={instructions}
            onChange={(event) => setInstructions(event.target.value)}
          />
        </label>
        <div className={styles.field}>
          <span>最短送达间隔</span>
          <div className={styles.interval}>
            <SelectionPopover
              aria_label="最短送达间隔"
              trigger_variant="field"
              content_width="trigger"
              disabled={busy}
              options={INTERVALS}
              selected={custom ? 'custom' : interval}
              open={picker}
              on_open_change={setPicker}
              on_select={(value) => {
                setCustom(value === 'custom');
                if (value !== 'custom') setInterval(value);
                setPicker(false);
              }}
            />
            {custom && (
              <label>
                <TextInput
                  type="number"
                  inputMode="numeric"
                  aria-label="自定义间隔（分钟）"
                  aria-invalid={!interval_valid}
                  min={1}
                  max={MAX_INTERVAL}
                  step={1}
                  placeholder={`1–${MAX_INTERVAL}`}
                  disabled={busy}
                  value={interval}
                  onChange={(event) => setInterval(event.target.value)}
                />
                分钟
              </label>
            )}
          </div>
          {!interval_valid && <small role="alert">请输入 1 到 {MAX_INTERVAL} 之间的整数。</small>}
          <small>间隔内收到的事件会合并成一条送达。间隔越短，提醒越及时，用量也越多。</small>
        </div>
        {error && (
          <p role="alert" className={styles.error}>
            {error}
          </p>
        )}
        <footer>
          <Button type="button" disabled={busy} onClick={on_close}>
            取消
          </Button>
          <Button type="submit" variant="primary" disabled={!can_save}>
            {busy ? '正在保存…' : initial ? '保存' : '创建'}
          </Button>
        </footer>
      </form>
    </Dialog>
  );
}
