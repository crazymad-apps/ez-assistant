import { useLayoutEffect, type ButtonHTMLAttributes, type ComponentPropsWithoutRef, type RefObject } from 'react';
import { Button } from '../Button';
import { Icon } from '../Icon';
import { Tooltip } from '../Tooltip';
import composerStyles from './index.module.scss';

export { composerStyles };

/** 受控的消息草稿，外部持有 ref 以处理引用聚焦、光标和输入法。行高与高度边界由样式统一。 */
export function ComposerTextarea({
  ref,
  value,
  ...props
}: ComponentPropsWithoutRef<'textarea'> & { ref: RefObject<HTMLTextAreaElement | null>; value: string }) {
  useLayoutEffect(() => {
    const input = ref.current;
    if (!input) return;
    input.style.height = 'auto';
    input.style.height = input.scrollHeight + 'px';
  }, [ref, value]);

  return <textarea {...props} className={composerStyles.textarea} ref={ref} rows={2} value={value} />;
}

/** 附件来源和上传流程由各会话入口负责。 */
export function ComposerAttachmentButton(props: Pick<ButtonHTMLAttributes<HTMLButtonElement>, 'onClick' | 'disabled'>) {
  return (
    <Tooltip content="添加附件">
      <Button {...props} aria-label="添加附件" className={composerStyles.round_button} iconOnly variant="text">
        <Icon name="plus" size={17} />
      </Button>
    </Tooltip>
  );
}

export function ComposerAttachmentCard(props: Readonly<{
  name: string;
  state: 'selected' | 'uploading' | 'uploaded' | 'failed';
  status: string;
  error?: string;
  on_open: () => void;
  on_remove: () => void;
  on_retry?: () => void;
  retry_disabled?: boolean;
}>) {
  return (
    <div data-state={props.state} title={props.error || props.name}>
      <button type="button" className={composerStyles.attachment_body} aria-label={`查看附件 ${props.name}`} onClick={props.on_open}>
        <Icon name="paperclip" size={14} />
        <span>{props.name}</span>
        <small>{props.status}</small>
      </button>
      {props.on_retry && (
        <button type="button" className={composerStyles.attachment_remove} aria-label={`重试上传 ${props.name}`}
          title="重试上传" disabled={props.retry_disabled} onClick={props.on_retry}>
          <Icon name="refresh" size={13} />
        </button>
      )}
      <button type="button" className={composerStyles.attachment_remove} aria-label={`移除附件 ${props.name}`}
        title={props.state === 'uploading' ? '取消上传' : '移除附件'} onClick={props.on_remove}>
        <Icon name="x" size={13} />
      </button>
    </div>
  );
}

/** 主按钮沿用调用方提供的可访问名称、可用状态及操作标记。 */
export function ComposerPrimaryButton({
  action = 'send', ...props
}: Omit<ButtonHTMLAttributes<HTMLButtonElement>, 'children'> & { action?: string }) {
  const sending = action === 'send';
  return (
    <button {...props} type="button" className={composerStyles.primary_button} data-action={action}>
      <Icon name={sending ? 'arrow-down' : 'stop'} size={sending ? 20 : 28} />
    </button>
  );
}
