import { useState } from 'react';
import { Button } from '../../../../components/Button';
import styles from './index.module.scss';

export function PluginSettingField(
  props: Readonly<{
    label: string;
    is_set: boolean;
    can_clear?: boolean;
    status_text?: string;
    instructions?: string;
    download_url?: string;
    placeholder?: string;
    secret?: boolean;
    busy: boolean;
    onSave: (value: string | null) => Promise<boolean>;
    onDirtyChange?: (dirty: boolean) => void;
  }>,
) {
  const [value, setValue] = useState('');
  const show_clear = props.can_clear ?? props.is_set;

  async function save(next: string | null) {
    if (await props.onSave(next)) {
      setValue('');
      props.onDirtyChange?.(false);
    }
  }

  return (
    <div className={styles.setting_group}>
      <div className={styles.setting_field}>
        <label>
          <span className={styles.field_header}>
            {props.label}{' '}
            <small>{props.status_text ?? (props.is_set ? '已设置' : '未设置')}</small>
          </span>
          <input
            aria-label={props.label}
            autoComplete="off"
            disabled={props.busy}
            onChange={(event) => {
              setValue(event.target.value);
              props.onDirtyChange?.(event.target.value.length > 0);
            }}
            placeholder={
              props.placeholder ??
              (props.secret && props.is_set ? '留空保持原值' : '输入新值')
            }
            type={props.secret ? 'password' : 'text'}
            value={value}
          />
        </label>
        <Button disabled={props.busy || !value.trim()} onClick={() => void save(value)}>
          保存
        </Button>
        {show_clear && (
          <Button disabled={props.busy} onClick={() => void save(null)}>
            清除
          </Button>
        )}
      </div>
      {(props.instructions || props.download_url) && (
        <div className={styles.field_help}>
          {props.instructions && <p>{props.instructions}</p>}
          {props.download_url && (
            <a href={props.download_url} rel="noreferrer" target="_blank">
              下载地址：{props.download_url}
            </a>
          )}
        </div>
      )}
    </div>
  );
}
