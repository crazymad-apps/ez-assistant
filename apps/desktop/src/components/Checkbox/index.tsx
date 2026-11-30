import type { ComponentProps } from 'react';
import styles from './index.module.scss';

type CheckboxProps = Omit<ComponentProps<'input'>, 'type'> & { variant?: 'checkbox' | 'switch' };

/** 保留原生表单、label 和键盘行为，外观由应用主题绘制。 */
export function Checkbox({ className, variant = 'checkbox', ...props }: CheckboxProps) {
  return (
    <input
      {...props}
      type="checkbox"
      data-variant={variant}
      className={[styles.checkbox, className].filter(Boolean).join(' ')}
    />
  );
}
